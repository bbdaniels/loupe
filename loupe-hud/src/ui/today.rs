//! The Today tab's views (slice V5), built by hand from the plain values of
//! [`crate::today::daily`] and [`crate::today::preview`]: TodayView's date
//! navigator and DailyNoteSection (its header, quick capture, the note's
//! structured preview and "Open in window").
//!
//! SwiftUI makes the view again each time the tab is chosen, which resets
//! `dayOffset`, the open headings and the capture; [`appeared`] does the
//! same. Where AppKit cannot draw what SwiftUI draws alike, the nearest
//! AppKit is used and the difference named where it is made (listed as
//! deferred in the slice's report): the collapse animation and
//! `.textSelection(.enabled)` as selectable labels, one row at a time. The
//! text wraps at the panel's width now, laid out again as it is resized.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSCellImagePosition, NSClickGestureRecognizer, NSColor, NSControlTextEditingDelegate,
    NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSImage, NSImageSymbolConfiguration, NSImageView, NSKernAttributeName,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSStackView, NSStackViewDistribution,
    NSStrikethroughStyleAttributeName, NSTextField, NSTextFieldDelegate, NSView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSEdgeInsets, NSNotification, NSNumber, NSObject, NSObjectProtocol, NSSize, NSString};

use super::header::{add, app_font, clear, code, label, scrolling, spacer, summary};
use super::markdown::{add_line_spacing, custom_box, inline_markdown, pin_width, stack, text_field};
use crate::header::scale::{AppFont, Weight};
use crate::markdown::inline::LinkLook;
use crate::markdown::layout::Tint;
use crate::platform::defaults::UserDefaults;
use crate::platform::logger::{Level, Logger, Privacy};
use crate::platform::main_thread;
use crate::shell::SUBSYSTEM;
use crate::today::daily::{self, FileNoteStore};
use crate::today::preview::{self, Row, Section};
use crate::today::TODAY_DIVIDER_OPACITY;
use crate::vault::access::Defaults;
use crate::vault::service::VaultProjectService;

// MARK: - Shared drawing (the note window, the editor and the Ask tab use these)

/// `labelColor` and `secondaryLabelColor` are drawn at these alphas; SwiftUI's
/// `.primary.opacity(a)` multiplies them, while AppKit's
/// `colorWithAlphaComponent` replaces them, so the opacity is multiplied in
/// (as the Projects tab does).
const LABEL_ALPHA: f64 = 0.85;
const SECONDARY_ALPHA: f64 = 0.5;

/// `.primary.opacity(a)`.
pub(super) fn primary(a: f64) -> Retained<NSColor> {
    if a >= 1.0 {
        return NSColor::labelColor();
    }
    NSColor::labelColor().colorWithAlphaComponent(LABEL_ALPHA * a)
}

/// `.secondary.opacity(a)`.
pub(super) fn secondary(a: f64) -> Retained<NSColor> {
    NSColor::secondaryLabelColor().colorWithAlphaComponent(SECONDARY_ALPHA * a)
}

pub(super) fn semibold() -> NSFontWeight {
    unsafe { NSFontWeightSemibold }
}

pub(super) fn regular() -> NSFontWeight {
    unsafe { NSFontWeightRegular }
}

/// The panel's font scale now (`@Environment(\.fontScale)`).
pub(super) fn scale() -> f64 {
    super::header::panel_scale()
}

/// An SF Symbol at a point size and weight.
pub(super) fn symbol(name: &str, size: f64, weight: NSFontWeight) -> Retained<NSImage> {
    let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
    else {
        return NSImage::new();
    };
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight);
    image.imageWithSymbolConfiguration(&config).unwrap_or(image)
}

pub(super) fn symbol_view(mtm: MainThreadMarker, name: &str, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<NSImageView> {
    let iv = NSImageView::imageViewWithImage(&symbol(name, size, weight), mtm);
    iv.setContentTintColor(Some(color));
    iv
}

/// A borderless symbol button.
pub(super) fn symbol_button(
    mtm: MainThreadMarker,
    name: &str,
    size: f64,
    weight: NSFontWeight,
    color: &NSColor,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithImage_target_action(&symbol(name, size, weight), Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setContentTintColor(Some(color));
    b
}

/// A borderless button of a symbol and a title in one color (`HStack {
/// Image; Text }` in a plain button).
#[allow(clippy::too_many_arguments)]
pub(super) fn symbol_text_button(
    mtm: MainThreadMarker,
    name: &str,
    size: f64,
    text: &str,
    font: &NSFont,
    color: &NSColor,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let b = unsafe {
        NSButton::buttonWithTitle_image_target_action(
            &NSString::from_str(text),
            &symbol(name, size, regular()),
            Some(target),
            Some(action),
            mtm,
        )
    };
    b.setBordered(false);
    b.setImagePosition(NSCellImagePosition::ImageLeading);
    b.setContentTintColor(Some(color));
    b.setAttributedTitle(&super::piece(text, color, font));
    b
}

/// `.help(text)`: AppKit's tool tip.
pub(super) fn tip(view: &NSView, text: &str) {
    view.setToolTip(Some(&NSString::from_str(text)));
}

/// `Spacer(minLength:)`.
pub(super) fn spacer_min(mtm: MainThreadMarker, min: f64) -> Retained<NSView> {
    let s = spacer(mtm);
    s.widthAnchor().constraintGreaterThanOrEqualToConstant(min).setActive(true);
    s
}

/// `Divider().opacity(opacity)`, as long as its stack is wide (the stack
/// aligns its views to its width).
pub(super) fn rule(mtm: MainThreadMarker, opacity: f64) -> Retained<NSBox> {
    let d = NSBox::new(mtm);
    d.setBoxType(NSBoxType::Separator);
    d.setAlphaValue(opacity);
    d
}

/// A horizontal stack whose spacers take the slack.
pub(super) fn row_stack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, false, spacing);
    s.setDistribution(NSStackViewDistribution::Fill);
    s
}

/// `view` on a fill of `color`, padded `pad` (horizontal, vertical).
pub(super) fn filled(mtm: MainThreadMarker, view: &NSView, color: &NSColor, pad: (f64, f64)) -> Retained<NSBox> {
    let b = custom_box(mtm, Tint::Clear, None, 0.0, 0.0);
    b.setFillColor(color);
    b.setContentViewMargins(NSSize::new(pad.0, pad.1));
    b.setContentView(Some(view));
    b
}

pub(super) fn as_view<T: AsRef<NSView>>(v: &T) -> Retained<NSView> {
    v.as_ref().retain()
}

/// A text in a color and font, kerned `kern` and struck through when asked.
fn styled(text: &str, color: &NSColor, font: &NSFont, kern: Option<f64>, strike: bool) -> Retained<NSAttributedString> {
    let mut keys = unsafe { vec![NSForegroundColorAttributeName, NSFontAttributeName] };
    let mut values: Vec<Retained<AnyObject>> = vec![as_any(color), as_any(font)];
    if let Some(k) = kern {
        keys.push(unsafe { NSKernAttributeName });
        values.push(as_any(&*NSNumber::new_f64(k)));
    }
    if strike {
        keys.push(unsafe { NSStrikethroughStyleAttributeName });
        values.push(as_any(&*NSNumber::new_isize(1)));
    }
    let refs: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
    let attrs = NSDictionary::from_slices(&keys, &refs);
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(text), Some(&attrs)) }
}

fn as_any<T: objc2::Message + AsRef<AnyObject>>(o: &T) -> Retained<AnyObject> {
    o.as_ref().retain()
}

// MARK: - Layout the panel gives the tab

/// The width the rows wrap at: the panel's width now less the section's
/// 14 at each side.
fn rows_width() -> f64 {
    super::header::panel_width() - 2.0 * daily::BAR_PADDING.0
}

/// The log the note made is written to: Swift's `VaultManager` logger.
fn vault_logger() -> Logger {
    Logger::new(SUBSYSTEM, "VaultManager")
}

/// The vault the app opens, read from its defaults.
pub(super) fn vault_path() -> Option<PathBuf> {
    crate::vault::access::current_vault_path(&UserDefaults::standard(), |p| Path::new(p).is_dir()).map(PathBuf::from)
}

/// `vaultManager.ensureDailyNote(for: date, projects:)` off the main thread
/// (it may scan the vault): the note made when missing and the made note
/// logged, then `then` on the main thread whether or not one was made. The
/// launch (`AppState.setup`) and the tab both run it.
pub(super) fn ensure_daily_note(projects: Arc<Mutex<VaultProjectService>>, date: f64, then: Option<main_thread::Job>) {
    let Some(vault) = vault_path() else {
        if let Some(then) = then {
            main_thread::post(then);
        }
        return;
    };
    std::thread::spawn(move || {
        if let Some((_, count)) = daily::ensure(&vault, date, crate::vault::now(), &projects) {
            vault_logger().write(Level::Info, Privacy::Private, &daily::created_log_line(date, count));
            // The projects may have been scanned and published for it.
            super::projects::changed();
        }
        if let Some(then) = then {
            main_thread::post(then);
        }
    });
}

// MARK: - The state the views keep

/// What the tab reads and acts through.
pub struct TodayDeps {
    pub projects: Arc<Mutex<VaultProjectService>>,
    /// `--render`: a missing note is shown missing, never made.
    pub read_only: bool,
}

/// A click on a view that is not a control.
#[derive(Clone, Debug)]
enum Click {
    /// The section header: collapse or open.
    Header,
    /// A heading row with rows under it: open or close its section.
    Heading(String),
}

pub struct Ivars {
    deps: Option<Arc<TodayDeps>>,
    /// `TodayView.dayOffset`.
    day_offset: Cell<i64>,
    /// `@AppStorage("today.dailyNoteCollapsed")`.
    collapsed: Cell<bool>,
    /// `content`: the note shown, None without one.
    content: RefCell<Option<String>>,
    /// The date `content` was read for.
    content_date: Cell<Option<f64>>,
    /// `expandedHeadings`. Swift's comment says they reset with the date,
    /// but the section is not made again on a date change, so they are kept
    /// across it (kept); they reset when the tab is chosen.
    expanded: RefCell<BTreeSet<String>>,
    clicks: RefCell<Vec<(Retained<NSView>, Click)>>,
    title: RefCell<Option<Retained<NSTextField>>>,
    today_button: RefCell<Option<Retained<NSButton>>>,
    section: RefCell<Option<Retained<NSStackView>>>,
    capture_row: RefCell<Option<Retained<NSView>>>,
    capture_field: RefCell<Option<Retained<NSTextField>>>,
    send_button: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    // The Today tab's controls, clicks and capture field.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudTodayTarget"]
    #[ivars = Ivars]
    pub struct TodayTarget;

    unsafe impl NSObjectProtocol for TodayTarget {}

    unsafe impl NSControlTextEditingDelegate for TodayTarget {
        /// The send button shows while the capture is not empty.
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _n: &NSNotification) {
            // The capture changed, so SwiftUI draws the section again: past
            // midnight its date is no longer today and the field goes.
            // Drawn after the edit has returned, the field being removed.
            if !self.shows_capture() {
                let weak = objc2::rc::Weak::from_retained(&self.retain());
                crate::platform::main_thread::post_local(self.mtm(), move || {
                    if let Some(t) = weak.load() {
                        t.rebuild();
                    }
                });
                return;
            }
            self.show_send();
        }
    }

    unsafe impl NSTextFieldDelegate for TodayTarget {}

    impl TodayTarget {
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSClickGestureRecognizer) {
            let Some(view) = sender.view() else { return };
            let found = self.ivars().clicks.borrow().iter().find(|(v, _)| std::ptr::eq(&**v, &*view)).map(|(_, c)| c.clone());
            match found {
                Some(Click::Header) => {
                    let collapsed = !self.ivars().collapsed.get();
                    self.ivars().collapsed.set(collapsed);
                    UserDefaults::standard().set_bool(daily::COLLAPSED_KEY, collapsed);
                    self.rebuild();
                }
                Some(Click::Heading(id)) => {
                    {
                        let mut e = self.ivars().expanded.borrow_mut();
                        if !e.remove(&id) {
                            e.insert(id);
                        }
                    }
                    self.rebuild();
                }
                None => {}
            }
        }

        #[unsafe(method(previousDay:))]
        fn previous_day(&self, _sender: Option<&AnyObject>) {
            self.move_to(self.ivars().day_offset.get() - 1);
        }

        #[unsafe(method(nextDay:))]
        fn next_day(&self, _sender: Option<&AnyObject>) {
            self.move_to(self.ivars().day_offset.get() + 1);
        }

        #[unsafe(method(backToToday:))]
        fn back_to_today(&self, _sender: Option<&AnyObject>) {
            self.move_to(0);
        }

        /// The field's Return and the send button: `append()`.
        #[unsafe(method(capture:))]
        fn capture(&self, _sender: Option<&AnyObject>) {
            self.append();
        }

        #[unsafe(method(openInWindow:))]
        fn open_in_window(&self, _sender: Option<&AnyObject>) {
            let Some(path) = daily::note_path(vault_path().as_deref(), self.shown_date()) else { return };
            let Some(mtm) = MainThreadMarker::new() else { return };
            super::note::open_note(mtm, daily::window_note(&path, daily::modification_date(&path)));
        }
    }
);

impl TodayTarget {
    fn new(mtm: MainThreadMarker, deps: Option<TodayDeps>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            deps: deps.map(Arc::new),
            day_offset: Cell::new(0),
            collapsed: Cell::new(UserDefaults::standard().bool(daily::COLLAPSED_KEY)),
            content: RefCell::new(None),
            content_date: Cell::new(None),
            expanded: RefCell::new(BTreeSet::new()),
            clicks: RefCell::new(vec![]),
            title: RefCell::new(None),
            today_button: RefCell::new(None),
            section: RefCell::new(None),
            capture_row: RefCell::new(None),
            capture_field: RefCell::new(None),
            send_button: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
    }

    /// `selectedDate`.
    fn date(&self) -> f64 {
        daily::selected_date(crate::vault::now(), self.ivars().day_offset.get())
    }

    /// TodayView's `isToday`, for the navigator: the offset is zero.
    fn is_today(&self) -> bool {
        self.ivars().day_offset.get() == 0
    }

    /// The date the section was last drawn for (DailyNoteSection's `date`),
    /// which the capture and "Open in window" use; `selectedDate` before
    /// the first draw.
    fn shown_date(&self) -> f64 {
        self.ivars().content_date.get().unwrap_or_else(|| self.date())
    }

    /// DailyNoteSection's `isToday`: the date drawn is still today.
    fn shows_capture(&self) -> bool {
        daily::shows_capture(self.shown_date(), crate::vault::now())
    }

    fn record(&self, mtm: MainThreadMarker, view: &NSView, click: Click) {
        let g = unsafe {
            NSClickGestureRecognizer::initWithTarget_action(NSClickGestureRecognizer::alloc(mtm), Some(self.any()), Some(sel!(clicked:)))
        };
        view.addGestureRecognizer(&g);
        self.ivars().clicks.borrow_mut().push((view.retain(), click));
    }

    fn move_to(&self, offset: i64) {
        self.ivars().day_offset.set(offset);
        self.show_navigator();
        self.load(true);
    }

    /// The tab was chosen: SwiftUI's view is new, so the day, the open
    /// headings and the capture start over and the note is read.
    fn appeared(&self) {
        self.ivars().day_offset.set(0);
        self.ivars().expanded.borrow_mut().clear();
        if let Some(f) = self.ivars().capture_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        self.ivars().collapsed.set(UserDefaults::standard().bool(daily::COLLAPSED_KEY));
        self.show_send();
        self.show_navigator();
        self.load(true);
    }

    /// `.task(id: date)`: the note read; when there is none, the note made
    /// (`ensureDailyNote(for: date)`, for any date shown) and read again.
    fn load(&self, ensure: bool) {
        let date = self.date();
        let path = daily::note_path(vault_path().as_deref(), date);
        let content = daily::load(&FileNoteStore, path.as_deref());
        let missing = content.is_none();
        self.show(date, content);
        if missing && ensure {
            if let Some(deps) = self.ivars().deps.clone().filter(|d| !d.read_only) {
                ensure_daily_note(
                    deps.projects.clone(),
                    date,
                    Some(Box::new(move || {
                        with_today(|t| {
                            // Only when the tab still shows that day.
                            if t.ivars().content_date.get() == Some(date) && t.date() == date {
                                t.load(false);
                            }
                        });
                    })),
                );
            }
        }
    }

    fn show(&self, date: f64, content: Option<String>) {
        *self.ivars().content.borrow_mut() = content;
        self.ivars().content_date.set(Some(date));
        self.rebuild();
    }

    /// `append()`: the capture added, the field cleared, the note read
    /// again. The write's error is ignored (`try?`).
    fn append(&self) {
        let Some(field) = self.ivars().capture_field.borrow().clone() else { return };
        let date = self.shown_date();
        let path = daily::note_path(vault_path().as_deref(), date);
        let text = field.stringValue().to_string();
        if daily::append(&FileNoteStore, path.as_deref(), &text, date, crate::vault::now()) {
            field.setStringValue(&NSString::from_str(""));
            self.show_send();
            self.load(false);
        }
    }

    fn show_send(&self) {
        let empty = self.ivars().capture_field.borrow().as_ref().map(|f| f.stringValue().length() == 0).unwrap_or(true);
        if let Some(b) = self.ivars().send_button.borrow().as_ref() {
            b.setHidden(empty);
        }
    }

    fn show_navigator(&self) {
        if let Some(t) = self.ivars().title.borrow().as_ref() {
            t.setStringValue(&NSString::from_str(&daily::header_string(self.date())));
        }
        if let Some(b) = self.ivars().today_button.borrow().as_ref() {
            b.setHidden(self.is_today());
        }
    }

    // MARK: Views

    /// `dateNav`: ‹, the day, ›, "today" when away from it, on the text
    /// background at 0.3.
    fn navigator(&self, mtm: MainThreadMarker) -> Retained<NSBox> {
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        row.setAlignment(NSLayoutAttribute::FirstBaseline);
        let chevron = secondary(0.5);
        add(&row, &symbol_button(mtm, daily::PREVIOUS_SYMBOL, daily::CHEVRON_SIZE * k, semibold(), &chevron, self.any(), sel!(previousDay:)));
        let title = label(mtm, &daily::header_string(self.date()), &app_font(AppFont::Small, k), &primary(1.0));
        add(&row, &title);
        add(&row, &symbol_button(mtm, daily::NEXT_SYMBOL, daily::CHEVRON_SIZE * k, semibold(), &chevron, self.any(), sel!(nextDay:)));
        let today = symbol_text_button(
            mtm,
            daily::TODAY_SYMBOL,
            daily::CHEVRON_SIZE * k,
            daily::TODAY_TEXT,
            &medium_caption(),
            &NSColor::systemBlueColor(),
            self.any(),
            sel!(backToToday:),
        );
        today.setHidden(self.is_today());
        add(&row, &today);
        add(&row, &spacer(mtm));
        *self.ivars().title.borrow_mut() = Some(title);
        *self.ivars().today_button.borrow_mut() = Some(today);
        filled(mtm, &row, &NSColor::textBackgroundColor().colorWithAlphaComponent(daily::NAV_FILL_OPACITY), daily::BAR_PADDING)
    }

    /// The section's header: the chevron, "DAILY NOTE", the line count, on
    /// the text background at 0.18; a click collapses or opens it.
    fn section_header(&self, mtm: MainThreadMarker) -> Retained<NSBox> {
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        add(&row, &symbol_view(mtm, daily::section_chevron(self.ivars().collapsed.get()), daily::CHEVRON_SIZE * k, semibold(), &secondary(0.6)));
        let title_font = super::markdown::family_font(AppFont::Caption.family(), AppFont::Caption.size(k), semibold());
        let title = label(mtm, "", &title_font, &secondary(0.75));
        title.setAttributedStringValue(&styled(&daily::section_title_shown(), &secondary(0.75), &title_font, Some(0.5), false));
        add(&row, &title);
        add(&row, &spacer(mtm));
        let content = self.ivars().content.borrow().clone();
        add(&row, &label(mtm, &preview::summary(content.as_deref()), &code(daily::SUMMARY_SIZE * k, Weight::Regular), &secondary(0.55)));
        let b = filled(mtm, &row, &NSColor::textBackgroundColor().colorWithAlphaComponent(daily::HEADER_FILL_OPACITY), daily::BAR_PADDING);
        self.record(mtm, &b, Click::Header);
        b
    }

    /// `captureField`: ⊕, the field (Return appends), the send button while
    /// it is not empty; built once so a draft outlives a redraw.
    fn capture_row(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        if let Some(v) = self.ivars().capture_row.borrow().as_ref() {
            return v.clone();
        }
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        add(&row, &symbol_view(mtm, daily::CAPTURE_SYMBOL, daily::CAPTURE_SYMBOL_SIZE * k, regular(), &secondary(0.6)));
        let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        field.setPlaceholderString(Some(&NSString::from_str(daily::CAPTURE_PLACEHOLDER)));
        field.setFont(Some(&app_font(AppFont::Small, k)));
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        field.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(self)));
            field.setTarget(Some(self.any()));
            field.setAction(Some(sel!(capture:)));
        }
        if let Some(cell) = field.cell() {
            cell.setSendsActionOnEndEditing(false);
        }
        add(&row, &field);
        let send = symbol_button(mtm, daily::CAPTURE_SEND_SYMBOL, daily::CAPTURE_SEND_SIZE * k, regular(), &NSColor::controlAccentColor(), self.any(), sel!(capture:));
        super::hud_tip::hud_tip(mtm, &send, daily::CAPTURE_TIP);
        send.setHidden(true);
        add(&row, &send);
        let b = filled(mtm, &row, &NSColor::textBackgroundColor().colorWithAlphaComponent(daily::CAPTURE_FILL_OPACITY), daily::BAR_PADDING);
        let v = as_view(&b);
        *self.ivars().capture_field.borrow_mut() = Some(field);
        *self.ivars().send_button.borrow_mut() = Some(send);
        *self.ivars().capture_row.borrow_mut() = Some(v.clone());
        v
    }

    /// The section drawn again from the state.
    fn rebuild(&self) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(section) = self.ivars().section.borrow().clone() else { return };
        clear(&section);
        self.ivars().clicks.borrow_mut().clear();
        add(&section, &self.section_header(mtm));
        if self.ivars().collapsed.get() {
            return;
        }
        if self.shows_capture() {
            add(&section, &self.capture_row(mtm));
        }
        let content = self.ivars().content.borrow().clone();
        let sections = preview::sections(preview::rows(content.as_deref()));
        if sections.is_empty() {
            let k = scale();
            let empty = label(mtm, daily::EMPTY_TEXT, &app_font(AppFont::Caption, k), &secondary(0.7));
            add(&section, &padded(mtm, &empty, daily::BAR_PADDING.0, daily::EMPTY_TOP, 0.0));
        } else {
            add(&section, &self.rows_view(mtm, &sections));
        }
        add(&section, &self.open_button(mtm));
    }

    /// The structured preview: each heading, the rows under the open ones
    /// indented 12, the preamble's rows as they are.
    fn rows_view(&self, mtm: MainThreadMarker, sections: &[Section]) -> Retained<NSView> {
        let v = stack(mtm, true, daily::ROW_SPACING);
        v.setAlignment(NSLayoutAttribute::Width);
        let expanded = self.ivars().expanded.borrow().clone();
        for s in sections {
            match &s.heading {
                Some((text, level)) => {
                    let open = expanded.contains(&s.id);
                    add(&v, &self.heading_row(mtm, &s.id, text, *level, open, !s.rows.is_empty()));
                    if open {
                        let under = stack(mtm, true, daily::ROW_SPACING);
                        under.setAlignment(NSLayoutAttribute::Width);
                        under.setEdgeInsets(NSEdgeInsets { top: 0.0, left: daily::EXPANDED_INDENT, bottom: 0.0, right: 0.0 });
                        for r in &s.rows {
                            add(&under, &row_view(mtm, r, rows_width() - daily::EXPANDED_INDENT));
                        }
                        add(&v, &under);
                    }
                }
                None => {
                    for r in &s.rows {
                        add(&v, &row_view(mtm, r, rows_width()));
                    }
                }
            }
        }
        padded(mtm, &v, daily::BAR_PADDING.0, daily::ROWS_TOP, 0.0)
    }

    /// A heading row: its chevron (hidden with nothing under it) and its
    /// text; a click opens or closes it when something is under it.
    fn heading_row(&self, mtm: MainThreadMarker, id: &str, text: &str, level: usize, open: bool, children: bool) -> Retained<NSView> {
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        row.setAlignment(NSLayoutAttribute::FirstBaseline);
        row.setEdgeInsets(NSEdgeInsets { top: daily::HEADING_TOP, left: 0.0, bottom: 0.0, right: 0.0 });
        let chevron = symbol_view(mtm, preview::heading_chevron(open), daily::CHEVRON_SIZE * k, semibold(), &secondary(preview::chevron_opacity(children)));
        pin_width(&chevron, daily::CHEVRON_WIDTH);
        add(&row, &chevron);
        let font = super::header::sans(preview::heading_size(level) * k, Weight::Semibold);
        let s = inline_markdown(&preview::prettified(text), &font, &primary(1.0), LinkLook::Accent);
        add(&row, &text_field(mtm, &s, rows_width() - daily::CHEVRON_WIDTH - daily::BAR_SPACING, None));
        add(&row, &spacer_min(mtm, 0.0));
        let v = as_view(&row);
        if children {
            self.record(mtm, &v, Click::Heading(id.to_string()));
        }
        v
    }

    /// `openButton`: "Open in window", in the accent color.
    fn open_button(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let k = scale();
        let b = symbol_text_button(
            mtm,
            daily::OPEN_SYMBOL,
            daily::OPEN_SYMBOL_SIZE * k,
            daily::OPEN_TEXT,
            &app_font(AppFont::Caption, k),
            &NSColor::controlAccentColor(),
            self.any(),
            sel!(openInWindow:),
        );
        let v = stack(mtm, true, 0.0);
        v.setEdgeInsets(NSEdgeInsets { top: daily::OPEN_PADDING.0, left: daily::BAR_PADDING.0, bottom: daily::OPEN_PADDING.1, right: daily::BAR_PADDING.0 });
        add(&v, &b);
        as_view(&v)
    }
}

/// `.font(.caption.weight(.medium))` in the app's caption family.
fn medium_caption() -> Retained<NSFont> {
    super::markdown::family_font(AppFont::Caption.family(), AppFont::Caption.size(scale()), unsafe { objc2_app_kit::NSFontWeightMedium })
}

/// `view` padded at the sides and the top.
fn padded(mtm: MainThreadMarker, view: &NSView, side: f64, top: f64, bottom: f64) -> Retained<NSView> {
    let s = stack(mtm, true, 0.0);
    s.setAlignment(NSLayoutAttribute::Width);
    s.setEdgeInsets(NSEdgeInsets { top, left: side, bottom, right: side });
    add(&s, view);
    as_view(&s)
}

/// One preview row: a bullet (its checkbox or "•", indented by its level,
/// dimmed and struck through when checked) or prose (2 points of line
/// spacing).
fn row_view(mtm: MainThreadMarker, r: &Row, width: f64) -> Retained<NSView> {
    let k = scale();
    let font = app_font(AppFont::Caption, k);
    match r {
        Row::Bullet { text, checked, indent } => {
            let row = row_stack(mtm, daily::BAR_SPACING);
            row.setAlignment(NSLayoutAttribute::FirstBaseline);
            let lead = preview::bullet_indent(*indent);
            row.setEdgeInsets(NSEdgeInsets { top: 0.0, left: lead, bottom: 0.0, right: 0.0 });
            let marker: Retained<NSView> = match preview::bullet_symbol(*checked) {
                Some(name) => as_view(&symbol_view(mtm, name, daily::CHECKBOX_SIZE * k, regular(), &secondary(0.6))),
                None => as_view(&label(mtm, "•", &font, &secondary(0.6))),
            };
            let holder = stack(mtm, true, 0.0);
            pin_width(&holder, daily::MARKER_WIDTH);
            add(&holder, &marker);
            add(&row, &holder);
            let color = primary(preview::bullet_opacity(*checked));
            let s = inline_markdown(&preview::prettified(text), &font, &color, LinkLook::Accent);
            if *checked == Some(true) {
                let all = objc2_foundation::NSRange::new(0, s.length());
                unsafe { s.addAttribute_value_range(NSStrikethroughStyleAttributeName, &NSNumber::new_isize(1), all) };
            }
            add(&row, &text_field(mtm, &s, width - lead - daily::MARKER_WIDTH - daily::BAR_SPACING, None));
            add(&row, &spacer_min(mtm, 0.0));
            as_view(&row)
        }
        Row::Prose(text) => {
            let s = inline_markdown(&preview::prettified(text), &font, &primary(0.85), LinkLook::Accent);
            add_line_spacing(&s, daily::PROSE_LINE_SPACING);
            as_view(&text_field(mtm, &s, width, None))
        }
        // Headings are drawn by their section.
        Row::Heading { text, .. } => as_view(&label(mtm, text, &font, &primary(1.0))),
    }
}

/// The tab's root: the navigator, the divider, the scrolling section.
fn root(mtm: MainThreadMarker, target: &TodayTarget) -> Retained<NSView> {
    let root = stack(mtm, true, 0.0);
    root.setAlignment(NSLayoutAttribute::Width);
    add(&root, &target.navigator(mtm));
    add(&root, &rule(mtm, TODAY_DIVIDER_OPACITY));
    let section = stack(mtm, true, 0.0);
    section.setAlignment(NSLayoutAttribute::Width);
    *target.ivars().section.borrow_mut() = Some(section.clone());
    add(&root, &scrolling(mtm, &section));
    target.rebuild();
    as_view(&root)
}

// MARK: - The tab's entry points

thread_local! {
    static TODAY: RefCell<Option<Retained<TodayTarget>>> = const { RefCell::new(None) };
}

fn with_today<R>(f: impl FnOnce(&TodayTarget) -> R) -> Option<R> {
    let t = TODAY.with(|p| p.borrow().clone())?;
    Some(f(&t))
}

/// The Today tab, wired to the vault: built once with the panel; the header
/// shows it, which runs [`appeared`].
pub fn today_view(mtm: MainThreadMarker, deps: TodayDeps) -> Retained<NSView> {
    let target = TodayTarget::new(mtm, Some(deps));
    let view = root(mtm, &target);
    TODAY.with(|p| *p.borrow_mut() = Some(target));
    view
}

/// The tab was chosen (TodayView made again).
pub fn appeared() {
    with_today(|t| t.appeared());
}

/// The panel's font scale changed: the tab built again at it, the
/// capture's text kept (the field loses the keyboard focus).
pub(super) fn rescaled(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    with_today(|t| {
        let text = t.ivars().capture_field.borrow().as_ref().map(|f| f.stringValue());
        *t.ivars().capture_row.borrow_mut() = None;
        let view = root(mtm, t);
        // Built now when the section is collapsed, so the text is not lost.
        t.capture_row(mtm);
        if let (Some(text), Some(f)) = (text, t.ivars().capture_field.borrow().as_ref()) {
            f.setStringValue(&text);
        }
        t.show_send();
        view
    })
}

/// The panel's width changed: the rows' text wraps at the new width.
pub(super) fn reflowed() {
    with_today(|t| t.rebuild());
}

// MARK: - Selftest

/// A made-up note: a preamble line, a heading with a task, a done task and
/// prose, an empty heading.
const SAMPLE_NOTE: &str = "Morning pages.\n\n## Open Items\n- [ ] Write the [[Plan|plan]]\n- [x] Send the draft\n  - a sub point\nSome prose here.\n\n### Later\n";

pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let target = TodayTarget::new(mtm, None);
    target.ivars().collapsed.set(false);
    let view = root(mtm, &target);
    let date = target.date();
    target.show(date, Some(SAMPLE_NOTE.to_string()));
    let mut out = vec![];
    out.push(format!("today navigator: today_hidden={} text=\"{}\"", target.is_today(), summary(&view).lines().next().unwrap_or("")));
    // The first section opened, as a click opens it.
    target.ivars().expanded.borrow_mut().insert("sec-1".into());
    target.rebuild();
    let section = target.ivars().section.borrow().clone().expect("today section");
    out.push(format!(
        "today daily note: views={} clicks={} text=\"{}\"",
        section.arrangedSubviews().count(),
        target.ivars().clicks.borrow().len(),
        summary(&section)
    ));
    target.ivars().day_offset.set(-1);
    target.show_navigator();
    target.show(target.date(), None);
    out.push(format!(
        "today yesterday: capture={} today_button={} text=\"{}\"",
        section.arrangedSubviews().count() > 1
            && target.ivars().capture_row.borrow().as_ref().is_some_and(|c| section.arrangedSubviews().iter().any(|v| std::ptr::eq(&*v, &**c))),
        target.ivars().today_button.borrow().as_ref().is_some_and(|b| !b.isHidden()),
        summary(&section)
    ));
    target.ivars().collapsed.set(true);
    target.rebuild();
    out.push(format!("today collapsed: views={} text=\"{}\"", section.arrangedSubviews().count(), summary(&section)));
    out
}
