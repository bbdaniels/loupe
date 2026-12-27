//! The inline editor's panels (slice V5), built by hand from the plain values
//! of [`crate::today::editor`]: EditorPanelManager.swift's panel at the
//! mouse and EditorView.swift's text view, Cancel and Send.
//!
//! Where AppKit cannot draw what SwiftUI draws alike, the nearest AppKit is
//! used and the difference named where it is made (listed as deferred in
//! the slice's report): `.borderedProminent` is a push button tinted the
//! accent color, the error's `.callout` font is the 12 point system font,
//! and `.help` is AppKit's tool tip.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSColor, NSControlSize, NSEvent, NSEventModifierFlags, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSLayoutManager, NSMutableParagraphStyle, NSPanel, NSParagraphStyleAttributeName, NSProgressIndicator,
    NSProgressIndicatorStyle, NSScreen, NSScrollView, NSStackView, NSTextContainer, NSTextDelegate, NSTextField,
    NSTextStorage, NSTextView, NSTextViewDelegate, NSView, NSWindowStyleMask,
    NSWindowWillCloseNotification,
};
use objc2_foundation::{
    NSDictionary, NSEdgeInsets, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSOperationQueue,
    NSPoint, NSRange, NSRect, NSSize, NSString,
};

use super::header::{add, label};
use super::markdown::stack;
use super::today::{rule, spacer_min, tip};
use crate::askbox::edit_request::{self, EditRequest, Point, Rect, Size};
use crate::platform::logger::{Level, Logger};
use crate::platform::main_thread;
use crate::platform::workspace::AppKitWorkspace;
use crate::shell::SUBSYSTEM;
use crate::terminal::wezterm::SystemWezTerm;
use crate::terminal::Workspace;
use crate::today::editor::{self as plain, Command, EditorModel, SendOutcome, SendStep};

fn logger() -> Logger {
    Logger::new(SUBSYSTEM, "Editor")
}

/// `EditorPanelManager.font`.
fn editor_font() -> Retained<NSFont> {
    NSFont::systemFontOfSize(plain::FONT_SIZE)
}

/// `EditorPanelManager.paragraphStyle`.
fn paragraph_style() -> Retained<NSMutableParagraphStyle> {
    let style = NSMutableParagraphStyle::new();
    style.setLineSpacing(plain::LINE_SPACING);
    style
}

/// The font, the paragraph style and the text color, as the text view and
/// its typing take them.
fn text_attributes() -> Retained<NSDictionary<NSString, AnyObject>> {
    let font = editor_font();
    let style = paragraph_style();
    let color = NSColor::textColor();
    let keys = unsafe { [NSFontAttributeName, NSParagraphStyleAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 3] = [font.as_ref(), style.as_ref(), color.as_ref()];
    NSDictionary::from_slices(&keys, &values)
}

/// `textHeight`: the height `text` lays out to at the panel's width, in the
/// editor's font and line spacing, at least one line.
fn text_height(text: &str) -> f64 {
    let font = editor_font();
    let style = paragraph_style();
    let keys = unsafe { [NSFontAttributeName, NSParagraphStyleAttributeName] };
    let values: [&AnyObject; 2] = [font.as_ref(), style.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &values);
    let storage: Retained<NSTextStorage> =
        unsafe { msg_send![NSTextStorage::alloc(), initWithString: &*NSString::from_str(text), attributes: &*attrs] };
    let layout = NSLayoutManager::new();
    // The default line fragment padding is kept (see MEASURE_WIDTH).
    let container = NSTextContainer::initWithSize(NSTextContainer::alloc(), NSSize::new(plain::MEASURE_WIDTH, f64::MAX));
    layout.addTextContainer(&container);
    storage.addLayoutManager(&layout);
    layout.ensureLayoutForTextContainer(&container);
    plain::content_height(layout.usedRectForTextContainer(&container).size.height, font.boundingRectForFont().size.height)
}

define_class!(
    // `EditorPanel`: a floating panel that becomes key, so its text view
    // takes typing.
    #[unsafe(super(NSPanel, objc2_app_kit::NSWindow, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudEditorPanel"]
    pub struct EditorPanel;

    impl EditorPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            true
        }
    }
);

pub struct Ivars {
    /// This panel's number among those opened, which the paste's thread
    /// brings back.
    number: u64,
    file: String,
    model: RefCell<EditorModel>,
    panel: RefCell<Option<Retained<EditorPanel>>>,
    text_view: RefCell<Option<Retained<NSTextView>>>,
    error: RefCell<Option<Retained<NSTextField>>>,
    spinner: RefCell<Option<Retained<NSProgressIndicator>>>,
    send_button: RefCell<Option<Retained<NSButton>>>,
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

define_class!(
    // One panel's text view delegate and its buttons' target.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudEditorTarget"]
    #[ivars = Ivars]
    pub struct EditorTarget;

    unsafe impl NSObjectProtocol for EditorTarget {}

    unsafe impl NSTextDelegate for EditorTarget {
        /// The text as it is now; nothing is pushed back into the view.
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _n: &NSNotification) {
            if let Some(tv) = self.ivars().text_view.borrow().as_ref() {
                self.ivars().model.borrow_mut().text = tv.string().to_string();
            }
        }
    }

    unsafe impl NSTextViewDelegate for EditorTarget {
        /// Escape and Command-Return reach the text view before the buttons'
        /// shortcuts can, so they are answered here as well.
        #[unsafe(method(textView:doCommandBySelector:))]
        fn do_command(&self, _tv: &NSTextView, selector: Sel) -> bool {
            let mtm = self.mtm();
            let command_down = NSApplication::sharedApplication(mtm)
                .currentEvent()
                .is_some_and(|e| e.modifierFlags().contains(NSEventModifierFlags::Command));
            match plain::command(&selector.name().to_string_lossy(), command_down) {
                Command::Cancel => {
                    self.cancel();
                    true
                }
                Command::Send => {
                    self.send();
                    true
                }
                Command::Other => false,
            }
        }
    }

    impl EditorTarget {
        #[unsafe(method(cancelClicked:))]
        fn cancel_clicked(&self, _sender: Option<&AnyObject>) {
            self.cancel();
        }

        #[unsafe(method(sendClicked:))]
        fn send_clicked(&self, _sender: Option<&AnyObject>) {
            self.send();
        }
    }
);

impl EditorTarget {
    fn new(mtm: MainThreadMarker, request: &EditRequest, text: String) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            number: OPENED.with(|n| n.replace(n.get() + 1)),
            file: request.file.clone(),
            model: RefCell::new(EditorModel::new(request, text)),
            panel: RefCell::new(None),
            text_view: RefCell::new(None),
            error: RefCell::new(None),
            spinner: RefCell::new(None),
            send_button: RefCell::new(None),
            observer: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn cancel(&self) {
        close(&self.ivars().file);
    }

    /// `send(_:file:)`: the paste off the main thread; on success the panel
    /// closes and Loupe comes forward, else the error shows in it.
    fn send(&self) {
        let step = self.ivars().model.borrow_mut().begin_send();
        self.show_state();
        let SendStep::Paste { text, pane_id } = step else { return };
        let number = self.ivars().number;
        SENDING.with(|s| s.borrow_mut().insert(number, self.retain()));
        std::thread::spawn(move || {
            let error = plain::paste(&SystemWezTerm::default(), &text, pane_id);
            main_thread::post(Box::new(move || {
                if let Some(t) = SENDING.with(|s| s.borrow_mut().remove(&number)) {
                    t.finish(error);
                }
            }));
        });
    }

    /// The paste's result, back on the main thread. As in Swift, whose
    /// closure holds the model, Loupe comes forward (or the failure is
    /// logged) though the panel was closed meanwhile.
    fn finish(&self, error: Option<String>) {
        let outcome = self.ivars().model.borrow_mut().finish_send(error);
        self.show_state();
        match outcome {
            SendOutcome::Failed { log } => logger().log_public(Level::Error, &log),
            SendOutcome::Close => {
                close(&self.ivars().file);
                AppKitWorkspace.activate_loupe();
            }
        }
    }

    /// The error, the spinner and Send's enabled state as the model has them.
    fn show_state(&self) {
        let m = self.ivars().model.borrow();
        if let Some(e) = self.ivars().error.borrow().as_ref() {
            let text = m.error.clone().unwrap_or_default();
            e.setStringValue(&NSString::from_str(&text));
            tip(e, &text);
            e.setHidden(m.error.is_none());
        }
        if let Some(s) = self.ivars().spinner.borrow().as_ref() {
            s.setHidden(!m.sending);
        }
        if let Some(b) = self.ivars().send_button.borrow().as_ref() {
            b.setEnabled(!m.sending);
        }
    }
}

/// `EditorTextView.makeNSView`.
fn text_view(mtm: MainThreadMarker, target: &EditorTarget, text: &str) -> Retained<NSScrollView> {
    let scroll = NSTextView::scrollableTextView(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setHasHorizontalScroller(false);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);
    let Some(tv) = scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()) else { return scroll };
    tv.setRichText(false);
    tv.setImportsGraphics(false);
    tv.setUsesFindBar(true);
    tv.setIncrementalSearchingEnabled(true);
    tv.setAllowsUndo(true);
    tv.setContinuousSpellCheckingEnabled(true);
    tv.setAutomaticSpellingCorrectionEnabled(false);
    tv.setAutomaticQuoteSubstitutionEnabled(false);
    tv.setAutomaticDashSubstitutionEnabled(false);
    tv.setAutomaticTextReplacementEnabled(false);
    tv.setAutomaticLinkDetectionEnabled(false);
    tv.setSmartInsertDeleteEnabled(false);
    tv.setHorizontallyResizable(false);
    tv.setVerticallyResizable(true);
    tv.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);
    if let Some(c) = unsafe { tv.textContainer() } {
        c.setWidthTracksTextView(true);
        c.setLineFragmentPadding(0.0);
    }
    tv.setTextContainerInset(NSSize::new(plain::TEXT_INSET.0, plain::TEXT_INSET.1));
    let font = editor_font();
    tv.setFont(Some(&font));
    tv.setDefaultParagraphStyle(Some(&paragraph_style()));
    let attrs = text_attributes();
    unsafe { tv.setTypingAttributes(&attrs) };
    tv.setString(&NSString::from_str(text));
    if let Some(storage) = unsafe { tv.textStorage() } {
        let all = NSRange::new(0, storage.length());
        unsafe { storage.setAttributes_range(Some(&attrs), all) };
    }
    tv.setSelectedRange(NSRange::new(0, 0));
    tv.setDelegate(Some(ProtocolObject::from_ref(target)));
    *target.ivars().text_view.borrow_mut() = Some(tv);
    scroll
}

/// `EditorView`: the text, a divider, and the bar.
fn content(mtm: MainThreadMarker, target: &EditorTarget, text: &str) -> Retained<NSStackView> {
    let col = stack(mtm, true, 0.0);
    col.setAlignment(NSLayoutAttribute::Width);
    let scroll = text_view(mtm, target, text);
    scroll.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
    add(&col, &scroll);
    add(&col, &rule(mtm, 1.0));

    let bar = stack(mtm, false, plain::BAR_SPACING);
    bar.setEdgeInsets(NSEdgeInsets { top: 0.0, left: plain::BAR_SIDE_PADDING, bottom: 0.0, right: plain::BAR_SIDE_PADDING });
    bar.heightAnchor().constraintEqualToConstant(plain::BAR_HEIGHT - 1.0).setActive(true);
    // `.callout`: the 12 point system font.
    let error = label(mtm, "", &NSFont::systemFontOfSize(12.0), &NSColor::systemRedColor());
    error.setSelectable(true);
    error.setMaximumNumberOfLines(plain::ERROR_LINES as isize);
    error.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
    error.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
    add(&bar, &error);
    add(&bar, &spacer_min(mtm, 0.0));
    let spinner = NSProgressIndicator::new(mtm);
    spinner.setStyle(NSProgressIndicatorStyle::Spinning);
    spinner.setControlSize(NSControlSize::Small);
    spinner.setIndeterminate(true);
    unsafe { spinner.startAnimation(None) };
    add(&bar, &spinner);
    let cancel = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(plain::CANCEL_TEXT), Some(target.as_ref()), Some(sel!(cancelClicked:)), mtm)
    };
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    tip(&cancel, plain::CANCEL_TIP);
    add(&bar, &cancel);
    let send = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(plain::SEND_TEXT), Some(target.as_ref()), Some(sel!(sendClicked:)), mtm)
    };
    send.setKeyEquivalent(&NSString::from_str("\r"));
    send.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    // `.borderedProminent`: the accent color.
    send.setBezelColor(Some(&NSColor::controlAccentColor()));
    tip(&send, plain::SEND_TIP);
    add(&bar, &send);
    add(&col, &bar);

    *target.ivars().error.borrow_mut() = Some(error);
    *target.ivars().spinner.borrow_mut() = Some(spinner);
    *target.ivars().send_button.borrow_mut() = Some(send);
    target.show_state();
    col
}

/// The panel for `request` and its text, sized to the text and placed at the
/// mouse; not shown.
fn build(mtm: MainThreadMarker, request: &EditRequest, text: String) -> Retained<EditorTarget> {
    let spec = plain::window_spec();
    let panel: Retained<EditorPanel> = unsafe {
        msg_send![
            EditorPanel::alloc(mtm),
            initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(spec.content_size.0, spec.content_size.1)),
            styleMask: NSWindowStyleMask(spec.style_mask as usize),
            backing: NSBackingStoreType::Buffered,
            defer: spec.defer
        ]
    };
    super::shell::apply_spec(&panel, &spec);
    panel.setTitle(&NSString::from_str(&edit_request::title(&request.file)));
    let target = EditorTarget::new(mtm, request, text.clone());
    let view = content(mtm, &target, &text);
    let v: &NSView = &view;
    panel.setContentView(Some(v));

    let content_height = text_height(&text);
    let size = panel
        .frameRectForContentRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(plain::WIDTH, content_height)))
        .size;
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let screen = screens
        .iter()
        .find(|s| {
            let f = s.frame();
            plain::mouse_in_rect((mouse.x, mouse.y), (f.origin.x, f.origin.y, f.size.width, f.size.height))
        })
        .or_else(|| NSScreen::mainScreen(mtm));
    match screen.map(|s| s.visibleFrame()) {
        Some(v) => {
            let r = edit_request::frame(
                Size { width: size.width, height: size.height },
                Point { x: mouse.x, y: mouse.y },
                Rect { x: v.origin.x, y: v.origin.y, width: v.size.width, height: v.size.height },
            );
            panel.setFrame_display(NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height)), false);
        }
        None => {
            panel.setContentSize(NSSize::new(plain::WIDTH, content_height));
            panel.center();
        }
    }
    *target.ivars().panel.borrow_mut() = Some(panel);
    target
}

// MARK: - The manager

thread_local! {
    static OPENED: Cell<u64> = const { Cell::new(0) };
    /// The panels whose text is being pasted, open or closed, by number.
    static SENDING: RefCell<HashMap<u64, Retained<EditorTarget>>> = RefCell::new(HashMap::new());
    /// `panels`: the open panels, by the absolute path of the file each edits.
    static PANELS: RefCell<HashMap<String, Retained<EditorTarget>>> = RefCell::new(HashMap::new());
}

fn close(file: &str) {
    let target = PANELS.with(|p| p.borrow_mut().remove(file));
    if let Some(panel) = target.and_then(|t| t.ivars().panel.borrow().clone()) {
        panel.close();
    }
}

fn activate(mtm: MainThreadMarker) {
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// `open(urls:)`: each `.loupeedit` request is read, deleted and shown;
/// anything else is logged and left alone.
pub fn open_urls(mtm: MainThreadMarker, urls: &[String]) {
    for url in urls {
        let request = plain::request_path(url).and_then(|path| plain::take_request(&path));
        match request {
            Ok(r) => open_request(mtm, &r),
            Err(log) => logger().log_public(Level::Error, &log),
        }
    }
}

/// `open(_:)`: the request's text in a panel at the mouse, or the panel
/// already editing that file brought forward.
pub fn open_request(mtm: MainThreadMarker, request: &EditRequest) {
    if let Some(t) = PANELS.with(|p| p.borrow().get(&request.file).cloned()) {
        activate(mtm);
        if let Some(panel) = t.ivars().panel.borrow().as_ref() {
            panel.makeKeyAndOrderFront(None);
        }
        return;
    }
    let text = match plain::read_text(request) {
        Ok(t) => t,
        Err(log) => {
            logger().log_public(Level::Error, &log);
            objc2_app_kit::NSBeep();
            return;
        }
    };
    let target = build(mtm, request, text);
    let Some(panel) = target.ivars().panel.borrow().clone() else { return };
    let file = request.file.clone();
    let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
        PANELS.with(|p| p.borrow_mut().remove(&file));
    });
    let center = NSNotificationCenter::defaultCenter();
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWindowWillCloseNotification),
            Some(panel.as_ref()),
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    *target.ivars().observer.borrow_mut() = Some(observer);
    PANELS.with(|p| p.borrow_mut().insert(request.file.clone(), target.clone()));
    activate(mtm);
    panel.makeKeyAndOrderFront(None);
    // `DispatchQueue.main.async`: the text view takes the typing, from the
    // top.
    let weak = Weak::from_retained(&target);
    main_thread::post_local(mtm, move || {
        if let Some(t) = weak.load() {
            if let Some(tv) = t.ivars().text_view.borrow().as_ref() {
                if let Some(w) = tv.window() {
                    w.makeFirstResponder(Some(tv));
                }
                let _: () = unsafe { msg_send![&**tv, scrollToBeginningOfDocument: None::<&AnyObject>] };
            }
        }
    });
}

impl Drop for Ivars {
    fn drop(&mut self) {
        if let Some(o) = self.observer.get_mut().take() {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
    }
}

/// The panel's content over `text`, for `--render`: no window is shown, no
/// file is read or taken, and there is no pane to paste into.
pub(super) fn content_to_draw(mtm: MainThreadMarker, text: String) -> Option<(Retained<EditorTarget>, Retained<NSView>)> {
    let request = EditRequest { version: edit_request::CURRENT_VERSION, pane_id: -1, file: String::new(), shown: String::new(), remote: false };
    let target = build(mtm, &request, text);
    let view = target.ivars().panel.borrow().as_ref().and_then(|p| p.contentView())?;
    Some((target, view))
}

// MARK: - Selftest

/// A panel for a made-up request built off screen (no window is shown, no
/// paste runs), and an empty Send's error.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let request = EditRequest {
        version: 1,
        pane_id: 7,
        file: "/tmp/loupe-selftest/draft.edit.md".into(),
        shown: "~/draft.edit.md".into(),
        remote: false,
    };
    let text = "A made-up paragraph to edit.\nIts second line.".to_string();
    let target = build(mtm, &request, text);
    let mut out = vec![];
    let Some(panel) = target.ivars().panel.borrow().clone() else { return out };
    let tv_text = target.ivars().text_view.borrow().as_ref().map(|t| t.string().to_string()).unwrap_or_default();
    let send = target.ivars().send_button.borrow().clone();
    out.push(format!(
        "editor panel: title=\"{}\" content_width={} key={} visible={} lines={} send_key={:?} send_command={} text=\"{}\"",
        panel.title(),
        panel.contentRectForFrameRect(panel.frame()).size.width,
        panel.canBecomeKeyWindow(),
        panel.isVisible(),
        tv_text.lines().count(),
        send.as_ref().map(|b| b.keyEquivalent().to_string()).unwrap_or_default(),
        send.as_ref().is_some_and(|b| b.keyEquivalentModifierMask().contains(NSEventModifierFlags::Command)),
        super::header::summary(&panel.contentView().expect("content"))
    ));
    // An empty text: Send shows the error and pastes nothing.
    target.ivars().model.borrow_mut().text = "  \n ".into();
    target.send();
    let error = target.ivars().error.borrow().as_ref().map(|e| (e.stringValue().to_string(), e.isHidden()));
    out.push(format!("editor empty send: error={:?}", error));
    panel.close();
    out
}
