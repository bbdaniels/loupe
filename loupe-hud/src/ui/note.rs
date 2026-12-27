//! The floating note window (slice V5), built by hand from the plain values
//! of [`crate::today::note`]: FloatingNoteWindowManager.swift's panel, one
//! a file, and NoteContentView.swift's toolbar (the edit and preview
//! picker, the title, the save status, "Open in Obsidian"), its editor with
//! the autosave a second after the last change, its preview and its save
//! error.
//!
//! Where AppKit cannot draw what SwiftUI draws alike, the nearest AppKit is
//! used and the difference named where it is made (listed as deferred in
//! the slice's report): the `.segmented` picker is an NSSegmentedControl,
//! `TextEditor` is a plain NSTextView, and `.help` is AppKit's tool tip.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSApplication, NSColor, NSControlSize, NSFont, NSImage, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSPanel, NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSSegmentDistribution, NSSegmentSwitchTracking, NSSegmentedControl,
    NSStackView, NSTextDelegate, NSTextField, NSTextView, NSTextViewDelegate, NSView, NSWindowWillCloseNotification,
};
use objc2_foundation::{NSArray, NSEdgeInsets, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSOperationQueue, NSSize, NSString};

use super::kit::Faded;
use super::header::{add, clear, code, label, line, scrolling, sans, spacer, summary, HeaderRow};
use super::markdown::{pin_size, pin_width, stack, wide_column, MarkdownView};
use super::today::{as_view, regular, row_stack, rule, symbol, symbol_button, symbol_view, tip};
use crate::header::scale::Weight;
use crate::markdown::blocks::SystemImageEnv;
use crate::platform::defaults::UserDefaults;
use crate::platform::timers::RunLoopTimer;
use crate::platform::workspace::AppKitWorkspace;
use crate::terminal::Workspace;
use crate::today::note::{self as plain, NoteModel};
use crate::vault::access::{NoteFile, VaultSettings};

pub struct Ivars {
    note: NoteFile,
    model: RefCell<NoteModel>,
    panel: RefCell<Option<Retained<NSPanel>>>,
    picker: RefCell<Option<Retained<NSSegmentedControl>>>,
    status: RefCell<Option<Retained<NSStackView>>>,
    body: RefCell<Option<Retained<NSStackView>>>,
    error_row: RefCell<Option<Retained<NSStackView>>>,
    error: RefCell<Option<Retained<NSTextField>>>,
    text_view: RefCell<Option<Retained<NSTextView>>>,
    /// The preview, while it is shown.
    preview: RefCell<Option<MarkdownView>>,
    /// `autoSaveTask`: the autosave waiting for its second.
    autosave: RefCell<Option<RunLoopTimer>>,
    /// Whether the window is built for the selftest (no file is written).
    offline: Cell<bool>,
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}

impl Drop for Ivars {
    fn drop(&mut self) {
        if let Some(t) = self.autosave.get_mut().take() {
            t.cancel();
        }
        if let Some(o) = self.observer.get_mut().take() {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
    }
}

define_class!(
    // One note window's controls and its editor's delegate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudNoteTarget"]
    #[ivars = Ivars]
    pub struct NoteTarget;

    unsafe impl NSObjectProtocol for NoteTarget {}

    unsafe impl NSTextDelegate for NoteTarget {
        /// The editor's binding: the text taken and the autosave started
        /// again.
        #[unsafe(method(textDidChange:))]
        fn text_did_change(&self, _n: &NSNotification) {
            let Some(text) = self.ivars().text_view.borrow().as_ref().map(|t| t.string().to_string()) else { return };
            let generation = self.ivars().model.borrow_mut().edited(text);
            self.schedule_autosave(generation);
            self.show_status();
        }
    }

    unsafe impl NSTextViewDelegate for NoteTarget {}

    impl NoteTarget {
        #[unsafe(method(modeChanged:))]
        fn mode_changed(&self, sender: &NSSegmentedControl) {
            self.ivars().model.borrow_mut().is_editing = sender.selectedSegment() == 0;
            self.show_body();
        }

        #[unsafe(method(openInObsidian:))]
        fn open_in_obsidian(&self, _sender: Option<&AnyObject>) {
            let vaults = VaultSettings::load_from_defaults(&UserDefaults::standard());
            if let Some(url) = plain::obsidian_url(vaults.first().map(|v| v.name.as_str()), &self.ivars().note.relative_path) {
                AppKitWorkspace.open(&url);
            }
        }
    }
);

impl NoteTarget {
    fn new(mtm: MainThreadMarker, note: NoteFile, model: NoteModel) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            note,
            model: RefCell::new(model),
            panel: RefCell::new(None),
            picker: RefCell::new(None),
            status: RefCell::new(None),
            body: RefCell::new(None),
            error_row: RefCell::new(None),
            error: RefCell::new(None),
            text_view: RefCell::new(None),
            preview: RefCell::new(None),
            autosave: RefCell::new(None),
            offline: Cell::new(false),
            observer: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(&self.ivars().note.path)
    }

    /// `scheduleAutoSave()`: the earlier wait cancelled, the save a second
    /// after this change unless another comes first.
    fn schedule_autosave(&self, generation: u64) {
        if let Some(t) = self.ivars().autosave.borrow_mut().take() {
            t.cancel();
        }
        let weak = Weak::from_retained(&self.retain());
        let timer = RunLoopTimer::once(self.mtm(), plain::AUTOSAVE_DELAY, move || {
            if let Some(t) = weak.load() {
                t.autosave_fired(generation);
            }
        });
        *self.ivars().autosave.borrow_mut() = Some(timer);
    }

    /// `saveContent()` for the latest change.
    fn autosave_fired(&self, generation: u64) {
        let due = self.ivars().model.borrow().due(generation);
        let Some(text) = due else { return };
        let result = if self.ivars().offline.get() { Ok(()) } else { plain::save(&self.path(), &text) };
        self.ivars().model.borrow_mut().saved(&text, result);
        self.show_status();
        self.show_error();
    }

    /// The preview's checkbox: the markdown view wrote the file; the text
    /// and the saved text both take it, and the preview draws the blocks that
    /// changed again where they are.
    fn checkbox_changed(&self, text: String) {
        self.ivars().model.borrow_mut().checkbox_changed(text);
        self.show_status();
        let weak = Weak::from_retained(&self.retain());
        // Drawn again after the click that changed it has returned.
        crate::platform::main_thread::post_local(self.mtm(), move || {
            let Some(t) = weak.load() else { return };
            let content = t.ivars().model.borrow().content.clone();
            if let Some(p) = t.ivars().preview.borrow().as_ref() {
                p.update(t.mtm(), &content, &SystemImageEnv { defaults: &UserDefaults::standard() });
            };
        });
    }

    // MARK: Views

    /// The toolbar: the picker, the title, the status, the Obsidian button.
    /// It is in the title bar's strip, and its empty space moves the window
    /// and zooms it on a double click, as the panel's header row does.
    fn toolbar(&self, mtm: MainThreadMarker) -> Retained<NSStackView> {
        let row = HeaderRow::new(mtm, plain::TOOLBAR_SPACING);
        row.setEdgeInsets(NSEdgeInsets {
            top: plain::TOOLBAR_PADDING.1,
            left: plain::TOOLBAR_PADDING.0,
            bottom: plain::TOOLBAR_PADDING.1,
            right: plain::TOOLBAR_PADDING.0,
        });
        let images: Vec<Retained<NSImage>> =
            [plain::EDIT_SYMBOL, plain::PREVIEW_SYMBOL].iter().map(|n| symbol(n, NSFont::systemFontSize(), regular())).collect();
        let refs: Vec<&NSImage> = images.iter().map(|i| &**i).collect();
        let picker = unsafe {
            NSSegmentedControl::segmentedControlWithImages_trackingMode_target_action(
                &NSArray::from_slice(&refs),
                NSSegmentSwitchTracking::SelectOne,
                Some(self.as_ref()),
                Some(sel!(modeChanged:)),
                mtm,
            )
        };
        picker.setSelectedSegment(if self.ivars().model.borrow().is_editing { 0 } else { 1 });
        // SwiftUI draws the picker at the end of its frame, after the space of
        // its empty label.
        picker.setSegmentDistribution(NSSegmentDistribution::FillEqually);
        pin_width(&picker, plain::MODE_PICKER_CONTROL_WIDTH);
        let holder = row_stack(mtm, 0.0);
        let side = (plain::MODE_PICKER_WIDTH - plain::MODE_PICKER_CONTROL_WIDTH - plain::MODE_PICKER_LEADING, plain::MODE_PICKER_LEADING);
        holder.setEdgeInsets(NSEdgeInsets { top: 0.0, left: side.1, bottom: 0.0, right: side.0 });
        pin_width(&holder, plain::MODE_PICKER_WIDTH);
        add(&holder, &picker);
        add(&row, &holder);
        add(&row, &line(mtm, &plain::window_title(&self.ivars().note.name), &sans(plain::TITLE_SIZE, Weight::Medium), &NSColor::labelColor()));
        add(&row, &spacer(mtm));
        let status = stack(mtm, false, 4.0);
        add(&row, &status);
        let obsidian = symbol_button(
            mtm,
            plain::OPEN_IN_OBSIDIAN_SYMBOL,
            plain::OBSIDIAN_SYMBOL_SIZE,
            regular(),
            &NSColor::secondaryLabelColor(),
            self.as_ref(),
            sel!(openInObsidian:),
        );
        tip(&obsidian, plain::OPEN_IN_OBSIDIAN_TIP);
        add(&row, &obsidian);
        *self.ivars().picker.borrow_mut() = Some(picker);
        *self.ivars().status.borrow_mut() = Some(status);
        row
    }

    /// "Saving..." with a spinner while the text is not saved, "Saved" once
    /// it is and is not empty, nothing for an empty note.
    fn show_status(&self) {
        let Some(status) = self.ivars().status.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&status);
        let text = self.ivars().model.borrow().status();
        let font = sans(plain::STATUS_SIZE, Weight::Regular);
        if text == Some(plain::SAVING_TEXT) {
            let spinner = NSProgressIndicator::new(mtm);
            spinner.setStyle(NSProgressIndicatorStyle::Spinning);
            // `.scaleEffect(0.5)` in a 12 point frame: the small control.
            spinner.setControlSize(NSControlSize::Small);
            spinner.setIndeterminate(true);
            unsafe { spinner.startAnimation(None) };
            pin_size(&spinner, NSSize::new(plain::SPINNER_FRAME, plain::SPINNER_FRAME));
            add(&status, &spinner);
        }
        if let Some(t) = text {
            add(&status, &label(mtm, t, &font, &NSColor::secondaryLabelColor()));
        }
    }

    fn show_error(&self) {
        let error = self.ivars().model.borrow().save_error.clone();
        if let Some(e) = self.ivars().error.borrow().as_ref() {
            e.setStringValue(&NSString::from_str(error.as_deref().unwrap_or("")));
        }
        if let Some(r) = self.ivars().error_row.borrow().as_ref() {
            r.setHidden(error.is_none());
        }
    }

    /// The editor or the preview, as the picker has it.
    fn show_body(&self) {
        let Some(body) = self.ivars().body.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&body);
        *self.ivars().text_view.borrow_mut() = None;
        *self.ivars().preview.borrow_mut() = None;
        let (editing, content) = {
            let m = self.ivars().model.borrow();
            (m.is_editing, m.content.clone())
        };
        if editing {
            add(&body, &self.editor(mtm, &content));
        } else {
            add(&body, &self.preview(mtm, &content));
        }
    }

    /// `TextEditor` in Fira Code 14, padded 8.
    fn editor(&self, mtm: MainThreadMarker, content: &str) -> Retained<NSView> {
        let scroll = NSTextView::scrollableTextView(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        if let Some(tv) = scroll.documentView().and_then(|v| v.downcast::<NSTextView>().ok()) {
            tv.setRichText(false);
            tv.setAllowsUndo(true);
            tv.setUsesFindBar(true);
            tv.setIncrementalSearchingEnabled(true);
            tv.setDrawsBackground(false);
            tv.setFont(Some(&code(plain::EDITOR_FONT_SIZE, Weight::Regular)));
            tv.setTextColor(Some(&NSColor::labelColor()));
            tv.setString(&NSString::from_str(content));
            tv.setDelegate(Some(ProtocolObject::from_ref(self)));
            *self.ivars().text_view.borrow_mut() = Some(tv);
        }
        let holder = stack(mtm, true, 0.0);
        holder.setAlignment(NSLayoutAttribute::Width);
        let p = plain::EDITOR_PADDING;
        holder.setEdgeInsets(NSEdgeInsets { top: p, left: p, bottom: p, right: p });
        scroll.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
        add(&holder, &scroll);
        as_view(&holder)
    }

    /// `ScrollView { ObsidianMarkdownView }` padded 12 by 8; a checkbox
    /// flipped there comes back through [`Self::checkbox_changed`].
    fn preview(&self, mtm: MainThreadMarker, content: &str) -> Retained<NSView> {
        let weak = Weak::from_retained(&self.retain());
        let on_change: Rc<dyn Fn(String)> = Rc::new(move |text| {
            if let Some(t) = weak.load() {
                t.checkbox_changed(text);
            }
        });
        let defaults = UserDefaults::standard();
        let env = SystemImageEnv { defaults: &defaults };
        let load_math = !self.ivars().offline.get();
        let markdown = MarkdownView::new(mtm, content, &self.ivars().note.path, &env, on_change, 1.0, load_math);
        let padded = wide_column(mtm, 0.0);
        padded.setEdgeInsets(NSEdgeInsets {
            top: plain::PREVIEW_PADDING.1,
            left: plain::PREVIEW_PADDING.0,
            bottom: plain::PREVIEW_PADDING.1,
            right: plain::PREVIEW_PADDING.0,
        });
        add(&padded, &markdown.view);
        *self.ivars().preview.borrow_mut() = Some(markdown);
        let scroll: Retained<NSScrollView> = scrolling(mtm, &padded);
        scroll.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
        as_view(&scroll)
    }

    /// The save error: the triangle and the text in red, `.caption`, in
    /// the middle, the text wrapping when it is long.
    fn error_row(&self, mtm: MainThreadMarker) -> Retained<NSStackView> {
        let row = row_stack(mtm, 8.0);
        row.setEdgeInsets(NSEdgeInsets { top: 0.0, left: plain::ERROR_PADDING.0, bottom: plain::ERROR_PADDING.1, right: plain::ERROR_PADDING.0 });
        let red = NSColor::systemRedColor();
        add(&row, &spacer(mtm));
        add(&row, &symbol_view(mtm, plain::ERROR_SYMBOL, NSFont::systemFontSize(), regular(), &red));
        // `.caption`: the 10 point system font.
        let text = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        text.setFont(Some(&NSFont::systemFontOfSize(10.0)));
        text.setTextColor(Some(&red));
        text.setSelectable(false);
        text.setContentHuggingPriority_forOrientation(500.0, NSLayoutConstraintOrientation::Horizontal);
        text.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
        add(&row, &text);
        add(&row, &spacer(mtm));
        *self.ivars().error.borrow_mut() = Some(text);
        row
    }

    /// NoteContentView's column.
    fn content(&self, mtm: MainThreadMarker) -> Retained<NSStackView> {
        let col = stack(mtm, true, 0.0);
        col.setAlignment(NSLayoutAttribute::Width);
        add(&col, &self.toolbar(mtm));
        add(&col, &rule(mtm, plain::DIVIDER_OPACITY));
        let body = stack(mtm, true, 0.0);
        body.setAlignment(NSLayoutAttribute::Width);
        body.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
        add(&col, &body);
        let error = self.error_row(mtm);
        add(&col, &error);
        *self.ivars().body.borrow_mut() = Some(body);
        *self.ivars().error_row.borrow_mut() = Some(error);
        self.show_status();
        self.show_error();
        self.show_body();
        col
    }
}

/// The window for `note`, built and not shown.
fn build(mtm: MainThreadMarker, note: NoteFile, model: NoteModel, offline: bool) -> Retained<NoteTarget> {
    let target = NoteTarget::new(mtm, note, model);
    target.ivars().offline.set(offline);
    let panel = super::shell::make_window(mtm, &plain::window_spec());
    let col = target.content(mtm);
    panel.setContentView(Some(&col));
    panel.setTitle(&NSString::from_str(&plain::window_title(&target.ivars().note.name)));
    panel.center();
    if !offline {
        let _ = panel.setFrameAutosaveName(&NSString::from_str(&plain::autosave_name(&target.ivars().note.path)));
    }
    panel.setBackgroundColor(Some(&NSColor::windowBackgroundColor().faded(plain::BACKGROUND_ALPHA)));
    *target.ivars().panel.borrow_mut() = Some(panel);
    target
}

// MARK: - The manager

thread_local! {
    /// The open windows, by the path of the note each shows.
    static WINDOWS: RefCell<HashMap<String, Retained<NoteTarget>>> = RefCell::new(HashMap::new());
}

fn activate(mtm: MainThreadMarker) {
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// `openWindow(for:)`: the note in its own floating window, or the window
/// already showing it brought forward.
pub fn open_note(mtm: MainThreadMarker, note: NoteFile) {
    if let Some(t) = WINDOWS.with(|w| w.borrow().get(&note.path).cloned()) {
        if let Some(panel) = t.ivars().panel.borrow().as_ref() {
            panel.makeKeyAndOrderFront(None);
        }
        activate(mtm);
        return;
    }
    let model = NoteModel::loaded(plain::load(std::path::Path::new(&note.path)));
    let path = note.path.clone();
    let target = build(mtm, note, model, false);
    let Some(panel) = target.ivars().panel.borrow().clone() else { return };
    // `willClose`: the window forgotten and (`onDisappear`) a waiting
    // autosave cancelled, so an edit in its last second is not saved (kept).
    let key = path.clone();
    let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
        if let Some(t) = WINDOWS.with(|w| w.borrow_mut().remove(&key)) {
            if let Some(timer) = t.ivars().autosave.borrow_mut().take() {
                timer.cancel();
            }
        }
    });
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowWillCloseNotification),
            Some(panel.as_ref()),
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    *target.ivars().observer.borrow_mut() = Some(observer);
    WINDOWS.with(|w| w.borrow_mut().insert(path, target));
    panel.makeKeyAndOrderFront(None);
    activate(mtm);
}

/// The window's content for `note`, for `--render`: the file is read, its
/// window is neither shown nor remembered, nothing is written back and no
/// math page is loaded.
pub(super) fn content_to_draw(mtm: MainThreadMarker, note: NoteFile) -> Option<(Retained<NoteTarget>, Retained<NSView>)> {
    let model = NoteModel::loaded(plain::load(std::path::Path::new(&note.path)));
    let target = build(mtm, note, model, true);
    let view = target.ivars().panel.borrow().as_ref().and_then(|p| p.contentView())?;
    Some((target, view))
}

// MARK: - Selftest

/// A window for a made-up note built off screen (not shown, nothing
/// written): the preview, then the editor after an edit.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let note = NoteFile::new("2026-01-02.md", "/tmp/loupe-selftest/Daily Notes/2026-01-02.md", "Daily Notes/2026-01-02.md", false, None, None);
    let model = NoteModel::loaded(Ok("# A made-up note\n\n- [ ] a task\n".to_string()));
    let target = build(mtm, note, model, true);
    let mut out = vec![];
    let Some(panel) = target.ivars().panel.borrow().clone() else { return out };
    let text = |p: &NSPanel| p.contentView().map(|v| summary(&v)).unwrap_or_default();
    out.push(format!(
        "note window: title=\"{}\" width={} visible={} segment={} text=\"{}\"",
        panel.title(),
        panel.contentRectForFrameRect(panel.frame()).size.width,
        panel.isVisible(),
        target.ivars().picker.borrow().as_ref().map(|p| p.selectedSegment()).unwrap_or(-1),
        text(&panel)
    ));
    // Its checkbox flipped: the same scroll view, the new text.
    let scroll = target.ivars().body.borrow().as_ref().map(|b| b.arrangedSubviews().objectAtIndex(0));
    target.checkbox_changed("# A made-up note\n\n- [x] a task\n".into());
    if let Some(p) = target.ivars().preview.borrow().as_ref() {
        p.update(mtm, &target.ivars().model.borrow().content, &SystemImageEnv { defaults: &UserDefaults::standard() });
    }
    out.push(format!(
        "note checkbox: same_scroll_view={} status=\"{}\"",
        target.ivars().body.borrow().as_ref().map(|b| b.arrangedSubviews().objectAtIndex(0)) == scroll,
        summary(&target.ivars().status.borrow().clone().expect("status")),
    ));
    if let Some(p) = target.ivars().picker.borrow().clone() {
        p.setSelectedSegment(0);
        // What `modeChanged:` does for the first segment.
        target.ivars().model.borrow_mut().is_editing = true;
        target.show_body();
    }
    if let Some(tv) = target.ivars().text_view.borrow().clone() {
        tv.setString(&NSString::from_str("# A made-up note, edited\n"));
    }
    let generation = target.ivars().model.borrow_mut().edited("# A made-up note, edited\n".into());
    target.show_status();
    let saving = summary(&target.ivars().status.borrow().clone().expect("status"));
    target.autosave_fired(generation);
    out.push(format!(
        "note editor: editing={} before=\"{saving}\" after=\"{}\" text=\"{}\"",
        target.ivars().text_view.borrow().is_some(),
        summary(&target.ivars().status.borrow().clone().expect("status")),
        text(&panel)
    ));
    panel.close();
    out
}
