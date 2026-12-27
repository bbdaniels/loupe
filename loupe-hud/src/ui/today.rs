//! The Today tab's views (slice V5), built by hand from the plain values of
//! [`crate::today::daily`] and [`crate::today::preview`]: TodayView's date
//! navigator and DailyNoteSection (its header, quick capture, the note's
//! structured preview and "Open in window").
//!
//! SwiftUI makes the view again each time the tab is chosen, which resets
//! `dayOffset`, the open headings, the capture and the scroll; [`appeared`]
//! does the same. In between, the section's header and its capture field are
//! drawn once and changed in place, so the field keeps the keyboard, and the
//! rows wrap by themselves as the panel is resized.
//! `.textSelection(.enabled)` is selectable labels, one row at a time.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBox, NSButton, NSColor, NSControlTextEditingDelegate,
    NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSImage, NSImageSymbolConfiguration, NSImageView, NSKernAttributeName,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSScrollView, NSStackView, NSStackViewDistribution,
    NSStrikethroughStyleAttributeName, NSTextField, NSTextFieldDelegate, NSView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSEdgeInsets, NSNotification, NSNumber, NSObject, NSObjectProtocol, NSString};

use super::button::{button_row, symbol_on_baseline, Stands, Symbol};
use super::kit::{slide, standing, Faded, Placed};
pub(super) use super::kit::{filled, rule};
use super::header::{add, app_font, code, label, scrolling, spacer, summary};
use super::markdown::{add_line_spacing, inline_markdown, pin_width, stack, text_field, wide_column};
use crate::header::scale::{AppFont, Weight};
use crate::markdown::inline::LinkLook;
use crate::platform::defaults::UserDefaults;
use crate::platform::logger::{Level, Logger, Privacy};
use crate::platform::main_thread;
use crate::shell::SUBSYSTEM;
use crate::today::daily::{self, FileNoteStore};
use crate::today::preview::{self, Row};
use crate::today::TODAY_DIVIDER_OPACITY;
use crate::vault::access::Defaults;
use crate::vault::service::VaultProjectService;

// MARK: - Shared drawing (the note window, the editor and the Ask tab use these)

/// `.primary.opacity(a)`.
pub(super) fn primary(a: f64) -> Retained<NSColor> {
    NSColor::labelColor().faded(a)
}

/// `.secondary.opacity(a)`.
pub(super) fn secondary(a: f64) -> Retained<NSColor> {
    NSColor::secondaryLabelColor().faded(a)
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

/// An SF Symbol on the baseline of the text beside it.
fn symbol_beside_text(mtm: MainThreadMarker, name: &str, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<Symbol> {
    symbol_on_baseline(mtm, &symbol(name, size, weight), size, weight, color)
}

/// `HStack(spacing:) { Image; Text }` in one color, as a plain button.
#[allow(clippy::too_many_arguments)]
fn symbol_text_button(
    mtm: MainThreadMarker,
    name: &str,
    size: f64,
    spacing: f64,
    text: &str,
    font: &NSFont,
    color: &NSColor,
    press: impl Fn() + 'static,
) -> Retained<NSStackView> {
    let row = button_row(mtm, spacing, text, press);
    add(&row, &symbol_view(mtm, name, size, regular(), color));
    add(&row, &label(mtm, text, font, color));
    for o in [NSLayoutConstraintOrientation::Horizontal, NSLayoutConstraintOrientation::Vertical] {
        row.setHuggingPriority_forOrientation(751.0, o);
    }
    row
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

/// A horizontal stack whose spacers take the slack.
pub(super) fn row_stack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, false, spacing);
    s.setDistribution(NSStackViewDistribution::Fill);
    s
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
    title: RefCell<Option<Retained<NSTextField>>>,
    today_button: RefCell<Option<Retained<NSStackView>>>,
    scroll: RefCell<Option<Retained<NSScrollView>>>,
    section: RefCell<Option<Retained<NSStackView>>>,
    header: RefCell<Option<SectionHeader>>,
    /// The section's views as last drawn, top to bottom.
    placed: RefCell<Vec<Placed>>,
    /// `capture`, while its field is not drawn.
    draft: RefCell<String>,
    capture_row: RefCell<Option<Retained<NSView>>>,
    capture_field: RefCell<Option<Retained<NSTextField>>>,
    send_button: RefCell<Option<Retained<NSButton>>>,
}

/// The section's header, drawn once.
struct SectionHeader {
    view: Retained<NSView>,
    chevron: Retained<NSImageView>,
    summary: Retained<NSTextField>,
}

define_class!(
    // The Today tab's capture field and its state.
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
                let weak = Weak::from_retained(&self.retain());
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
        /// The field's Return and the send button: `append()`.
        #[unsafe(method(capture:))]
        fn capture(&self, _sender: Option<&AnyObject>) {
            self.append();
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
            title: RefCell::new(None),
            today_button: RefCell::new(None),
            scroll: RefCell::new(None),
            section: RefCell::new(None),
            header: RefCell::new(None),
            placed: RefCell::new(vec![]),
            draft: RefCell::new(String::new()),
            capture_row: RefCell::new(None),
            capture_field: RefCell::new(None),
            send_button: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
    }

    /// `f` on this tab, for a button it holds.
    fn action(&self, f: impl Fn(&TodayTarget) + 'static) -> impl Fn() + 'static {
        let weak = Weak::from_retained(&self.retain());
        move || {
            if let Some(t) = weak.load() {
                f(&t);
            }
        }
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

    /// The section header's click.
    fn toggle_section(&self) {
        let collapsed = !self.ivars().collapsed.get();
        self.ivars().collapsed.set(collapsed);
        UserDefaults::standard().set_bool(daily::COLLAPSED_KEY, collapsed);
        self.folded();
    }

    /// `toggleHeading`.
    fn toggle_heading(&self, id: &str) {
        {
            let mut e = self.ivars().expanded.borrow_mut();
            if !e.remove(id) {
                e.insert(id.to_string());
            }
        }
        self.folded();
    }

    /// `openInFloatingWindow`.
    fn open_in_window(&self) {
        let Some(path) = daily::note_path(vault_path().as_deref(), self.shown_date()) else { return };
        super::note::open_note(self.mtm(), daily::window_note(&path, daily::modification_date(&path)));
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
        self.ivars().draft.borrow_mut().clear();
        if let Some(f) = self.ivars().capture_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        self.ivars().collapsed.set(UserDefaults::standard().bool(daily::COLLAPSED_KEY));
        self.show_send();
        self.show_navigator();
        self.load(true);
        if let Some(scroll) = self.ivars().scroll.borrow().as_ref() {
            super::kit::scroll_to(scroll, 0.0);
        }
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
            empty_field(&field);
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
        let chevron = |name: &str, label: &str, by: i64| {
            let s = symbol_beside_text(mtm, name, daily::CHEVRON_SIZE * k, semibold(), &secondary(0.5));
            s.stand(Stands::Center, None);
            s.on_press(label, self.action(move |t| t.move_to(t.ivars().day_offset.get() + by)));
            s
        };
        add(&row, &chevron(daily::PREVIOUS_SYMBOL, "Previous day", -1));
        let title = label(mtm, &daily::header_string(self.date()), &app_font(AppFont::Small, k), &primary(1.0));
        add(&row, &title);
        add(&row, &chevron(daily::NEXT_SYMBOL, "Next day", 1));
        let today = symbol_text_button(
            mtm,
            daily::TODAY_SYMBOL,
            daily::CHEVRON_SIZE * k,
            daily::TODAY_BUTTON_SPACING,
            daily::TODAY_TEXT,
            &medium_caption(),
            &NSColor::systemBlueColor(),
            self.action(|t| t.move_to(0)),
        );
        today.setHidden(self.is_today());
        add(&row, &today);
        add(&row, &spacer(mtm));
        *self.ivars().title.borrow_mut() = Some(title);
        *self.ivars().today_button.borrow_mut() = Some(today);
        filled(mtm, &row, &NSColor::textBackgroundColor().faded(daily::NAV_FILL_OPACITY), daily::BAR_PADDING)
    }

    /// The section's header: the chevron, "DAILY NOTE", the line count, on
    /// the text background at 0.18; a click collapses or opens it.
    fn section_header(&self, mtm: MainThreadMarker) -> SectionHeader {
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        let chevron = symbol_view(mtm, daily::section_chevron(false), daily::CHEVRON_SIZE * k, semibold(), &secondary(0.6));
        add(&row, &chevron);
        let title_font = super::markdown::family_font(AppFont::Caption.family(), AppFont::Caption.size(k), semibold());
        let title = label(mtm, "", &title_font, &secondary(0.75));
        title.setAttributedStringValue(&super::kit::natural_lines(&styled(
            &daily::section_title_shown(),
            &secondary(0.75),
            &title_font,
            Some(0.5),
            false,
        )));
        add(&row, &title);
        add(&row, &spacer(mtm));
        let summary = label(mtm, "", &code(daily::SUMMARY_SIZE * k, Weight::Regular), &secondary(0.55));
        add(&row, &summary);
        let bar = filled(mtm, &row, &NSColor::textBackgroundColor().faded(daily::HEADER_FILL_OPACITY), daily::BAR_PADDING);
        let press = button_row(mtm, 0.0, daily::SECTION_TITLE, self.action(|t| t.toggle_section()));
        add(&press, &bar);
        SectionHeader { view: as_view(&press), chevron, summary }
    }

    /// The header's chevron and line count as the state has them.
    fn show_header(&self) {
        let header = self.ivars().header.borrow();
        let Some(h) = header.as_ref() else { return };
        h.chevron.setImage(Some(&symbol(daily::section_chevron(self.ivars().collapsed.get()), daily::CHEVRON_SIZE * scale(), semibold())));
        h.summary.setStringValue(&NSString::from_str(&preview::summary(self.ivars().content.borrow().as_deref())));
    }

    /// `captureField`: ⊕, the field (Return appends), the send button while
    /// it is not empty. Drawn once and left where it is by a redraw, so
    /// that it keeps the keyboard.
    fn capture_row(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        if let Some(v) = self.ivars().capture_row.borrow().as_ref() {
            return v.clone();
        }
        let k = scale();
        let row = row_stack(mtm, daily::BAR_SPACING);
        add(&row, &symbol_view(mtm, daily::CAPTURE_SYMBOL, daily::CAPTURE_SYMBOL_SIZE * k, regular(), &secondary(0.6)));
        let field = NSTextField::textFieldWithString(&NSString::from_str(&self.ivars().draft.borrow()), mtm);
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
        send.setHidden(self.ivars().draft.borrow().is_empty());
        add(&row, &send);
        let b = filled(mtm, &row, &NSColor::textBackgroundColor().faded(daily::CAPTURE_FILL_OPACITY), daily::BAR_PADDING);
        let v = as_view(&b);
        *self.ivars().capture_field.borrow_mut() = Some(field);
        *self.ivars().send_button.borrow_mut() = Some(send);
        *self.ivars().capture_row.borrow_mut() = Some(v.clone());
        v
    }

    /// The capture row out of the section, its text kept.
    fn drop_capture(&self) {
        if let Some(f) = self.ivars().capture_field.borrow_mut().take() {
            *self.ivars().draft.borrow_mut() = f.stringValue().to_string();
        }
        *self.ivars().send_button.borrow_mut() = None;
        *self.ivars().capture_row.borrow_mut() = None;
    }

    /// The section drawn again from the state: the header and the capture
    /// row change where they are, and what is under them is made again.
    fn rebuild(&self) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(section) = self.ivars().section.borrow().clone() else { return };
        self.show_header();
        let open = !self.ivars().collapsed.get();
        let capture = open && self.shows_capture();
        let mut placed: Vec<Placed> = vec![];
        let mut stays: Vec<Retained<NSView>> = vec![];
        if let Some(h) = self.ivars().header.borrow().as_ref() {
            placed.push(Placed { key: "header".into(), view: h.view.clone() });
            stays.push(h.view.clone());
        }
        if !capture {
            self.drop_capture();
        }
        stays.extend(self.ivars().capture_row.borrow().clone());
        for v in section.arrangedSubviews().to_vec() {
            if !stays.iter().any(|s| std::ptr::eq(&**s, &*v)) {
                section.removeArrangedSubview(&v);
                v.removeFromSuperview();
            }
        }
        if capture {
            let row = self.capture_row(mtm);
            if unsafe { row.superview() }.is_none() {
                add(&section, &row);
            }
            placed.push(Placed { key: "capture".into(), view: row });
        }
        if open {
            for (key, view) in self.note_views(mtm) {
                add(&section, &view);
                placed.push(Placed { key, view });
            }
        }
        *self.ivars().placed.borrow_mut() = placed;
    }

    /// [`Self::rebuild`] in `withAnimation(.easeInOut(duration: 0.15))`.
    fn folded(&self) {
        let Some(section) = self.ivars().section.borrow().clone() else { return };
        let before = standing(&section, &self.ivars().placed.borrow());
        self.rebuild();
        let after = self.ivars().placed.borrow().clone();
        slide(self.mtm(), &section, before, &after, daily::FOLD_SECONDS);
    }

    /// The structured preview, or the text that there is no note, then
    /// "Open in window": each view under the name it keeps. The rows under
    /// an open heading are indented 12, the preamble's are not.
    fn note_views(&self, mtm: MainThreadMarker) -> Vec<(String, Retained<NSView>)> {
        let k = scale();
        let side = daily::BAR_PADDING.0;
        let content = self.ivars().content.borrow().clone();
        let sections = preview::sections(preview::rows(content.as_deref()));
        let mut out: Vec<(String, Retained<NSView>)> = vec![];
        if sections.is_empty() {
            let empty = label(mtm, daily::EMPTY_TEXT, &app_font(AppFont::Caption, k), &secondary(0.7));
            out.push(("empty".into(), inset(mtm, &empty, side, daily::EMPTY_TOP)));
        }
        let mut place = |key: String, view: Retained<NSView>, left: f64| {
            let top = if out.is_empty() { daily::ROWS_TOP } else { daily::ROW_SPACING };
            out.push((key, inset(mtm, &view, left, top)));
        };
        let expanded = self.ivars().expanded.borrow().clone();
        for s in &sections {
            let (open, left) = match &s.heading {
                Some((text, level)) => {
                    let open = expanded.contains(&s.id);
                    place(s.id.clone(), self.heading_row(mtm, &s.id, text, *level, open, !s.rows.is_empty()), side);
                    (open, side + daily::EXPANDED_INDENT)
                }
                None => (true, side),
            };
            for (i, r) in s.rows.iter().enumerate().filter(|_| open) {
                place(format!("{}:{i}", s.id), row_view(mtm, r), left);
            }
        }
        out.push(("open".into(), self.open_button(mtm)));
        out
    }

    /// A heading row: its chevron (hidden with nothing under it) and its
    /// text; a click opens or closes it when something is under it.
    fn heading_row(&self, mtm: MainThreadMarker, id: &str, text: &str, level: usize, open: bool, children: bool) -> Retained<NSView> {
        let k = scale();
        let shown = preview::prettified(text);
        let row = if children {
            let id = id.to_string();
            button_row(mtm, daily::BAR_SPACING, &shown, self.action(move |t| t.toggle_heading(&id)))
        } else {
            row_stack(mtm, daily::BAR_SPACING)
        };
        row.setAlignment(NSLayoutAttribute::FirstBaseline);
        // Swift's `Spacer(minLength: 0)` after the text, and its spacing.
        row.setEdgeInsets(NSEdgeInsets { top: daily::HEADING_TOP, left: 0.0, bottom: 0.0, right: daily::BAR_SPACING });
        let chevron = symbol_beside_text(mtm, preview::heading_chevron(open), daily::CHEVRON_SIZE * k, semibold(), &secondary(preview::chevron_opacity(children)));
        chevron.stand(Stands::Center, Some(daily::CHEVRON_WIDTH));
        add(&row, &chevron);
        let font = super::header::sans(preview::heading_size(level) * k, Weight::Semibold);
        let s = inline_markdown(&shown, &font, &primary(1.0), LinkLook::Accent);
        let field = text_field(mtm, &s, None);
        // The text of a button: a click on it is the button's.
        field.setSelectable(false);
        add(&row, &field);
        as_view(&row)
    }

    /// `openButton`: "Open in window", in the accent color.
    fn open_button(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let k = scale();
        let b = symbol_text_button(
            mtm,
            daily::OPEN_SYMBOL,
            daily::OPEN_SYMBOL_SIZE * k,
            daily::OPEN_BUTTON_SPACING,
            daily::OPEN_TEXT,
            &app_font(AppFont::Caption, k),
            &NSColor::controlAccentColor(),
            self.action(|t| t.open_in_window()),
        );
        let v = stack(mtm, true, 0.0);
        v.setEdgeInsets(NSEdgeInsets { top: daily::OPEN_PADDING.0, left: daily::BAR_PADDING.0, bottom: daily::OPEN_PADDING.1, right: daily::BAR_PADDING.0 });
        add(&v, &b);
        as_view(&v)
    }
}

/// The field emptied; the keyboard stays with it if it was there.
pub(super) fn empty_field(field: &NSTextField) {
    let typing = field.currentEditor().is_some();
    field.setStringValue(&NSString::from_str(""));
    if let (true, None, Some(window)) = (typing, field.currentEditor(), field.window()) {
        window.makeFirstResponder(Some(field));
    }
}

/// `.font(.caption.weight(.medium))` in the app's caption family.
fn medium_caption() -> Retained<NSFont> {
    super::markdown::family_font(AppFont::Caption.family(), AppFont::Caption.size(scale()), unsafe { objc2_app_kit::NSFontWeightMedium })
}

/// `view` with `top` above it, `left` before it and the section's side
/// padding after it.
fn inset(mtm: MainThreadMarker, view: &NSView, left: f64, top: f64) -> Retained<NSView> {
    let s = wide_column(mtm, 0.0);
    s.setEdgeInsets(NSEdgeInsets { top, left, bottom: 0.0, right: daily::BAR_PADDING.0 });
    add(&s, view);
    as_view(&s)
}

/// One preview row: a bullet (its checkbox or "•", indented by its level,
/// dimmed and struck through when checked) or prose (2 points of line
/// spacing).
fn row_view(mtm: MainThreadMarker, r: &Row) -> Retained<NSView> {
    let k = scale();
    let font = app_font(AppFont::Caption, k);
    match r {
        Row::Bullet { text, checked, indent } => {
            let row = row_stack(mtm, daily::BAR_SPACING);
            row.setAlignment(NSLayoutAttribute::FirstBaseline);
            row.setEdgeInsets(NSEdgeInsets { top: 0.0, left: preview::bullet_indent(*indent), bottom: 0.0, right: 0.0 });
            match preview::bullet_symbol(*checked) {
                Some(name) => {
                    let marker = symbol_beside_text(mtm, name, daily::CHECKBOX_SIZE * k, regular(), &secondary(0.6));
                    marker.stand(Stands::Leading, Some(daily::MARKER_WIDTH));
                    add(&row, &marker);
                }
                None => {
                    let marker = label(mtm, "•", &font, &secondary(0.6));
                    pin_width(&marker, daily::MARKER_WIDTH);
                    add(&row, &marker);
                }
            }
            let color = primary(preview::bullet_opacity(*checked));
            let s = inline_markdown(&preview::prettified(text), &font, &color, LinkLook::Accent);
            if *checked == Some(true) {
                let all = objc2_foundation::NSRange::new(0, s.length());
                unsafe { s.addAttribute_value_range(NSStrikethroughStyleAttributeName, &NSNumber::new_isize(1), all) };
            }
            add(&row, &text_field(mtm, &s, None));
            as_view(&row)
        }
        Row::Prose(text) => {
            let s = inline_markdown(&preview::prettified(text), &font, &primary(0.85), LinkLook::Accent);
            add_line_spacing(&s, daily::PROSE_LINE_SPACING);
            as_view(&text_field(mtm, &s, None))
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
    let section = wide_column(mtm, 0.0);
    let header = target.section_header(mtm);
    add(&section, &header.view);
    *target.ivars().header.borrow_mut() = Some(header);
    *target.ivars().section.borrow_mut() = Some(section.clone());
    let scroll = scrolling(mtm, &section);
    add(&root, &scroll);
    *target.ivars().scroll.borrow_mut() = Some(scroll);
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
/// capture's text kept.
pub(super) fn rescaled(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    with_today(|t| {
        t.drop_capture();
        root(mtm, t)
    })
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
        "today daily note: views={} placed=[{}] text=\"{}\"",
        section.arrangedSubviews().count(),
        target.ivars().placed.borrow().iter().map(|p| p.key.clone()).collect::<Vec<_>>().join(","),
        summary(&section)
    ));
    // The capture field with the keyboard, in a window not shown: the section
    // drawn again and the field emptied leave it there.
    let window = super::shell::make_window(mtm, &crate::today::note::window_spec());
    window.setContentView(Some(&view));
    if let Some(field) = target.ivars().capture_field.borrow().clone() {
        window.makeFirstResponder(Some(&field));
        if let Some(e) = field.currentEditor() {
            e.setString(&NSString::from_str("a made-up line"));
        }
        target.rebuild();
        let (kept, text) = (field.currentEditor().is_some(), field.stringValue());
        empty_field(&field);
        out.push(format!("today capture: redrawn keyboard={kept} text=\"{text}\" emptied keyboard={} text=\"{}\"", field.currentEditor().is_some(), field.stringValue()));
    }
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
    window.close();
    out
}
