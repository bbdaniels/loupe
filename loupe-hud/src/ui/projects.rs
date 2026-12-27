//! The Projects tab's views (slice V4), built by hand from the plain values
//! of [`crate::projects`]: VaultTabView's header bar, the General row, the
//! recency sections and their headers, ProjectRowView, SessionLineView,
//! LostTreeLineView, HeaderLight, DueChip and NewProjectSheet.
//!
//! Every decision is the model's ([`crate::projects::model::build`]); this
//! file only turns a [`TabModel`] into views, keeps the view state Swift
//! keeps in `@State` (the search, the collapsed sections, the stopping
//! marks, the launch check marks, `today`, `folderLatestSession`), and
//! hands clicks to [`crate::projects::actions`] through the platform's
//! [`ProjectEffects`].
//!
//! SwiftUI redraws when a published value changes; here each service the
//! tab reads tells [`changed`] after each write (slice D1): the roster's
//! `on_change` (which also republishes every 2 seconds while it polls, so
//! the ages move as Swift's do on each republish), the iMac open wait's
//! `on_change`, the session history's `changed` hook, and every writer of
//! the vault service (the shell's start and watcher, this tab's start,
//! rescan and new project, the Today tab's daily note), which call
//! [`changed`] after the write since the service is a plain value behind a
//! lock. The list is rebuilt only when the model changed.
//! Where AppKit cannot draw what SwiftUI draws alike, the nearest AppKit is
//! used and the difference named where it is made. A fold or an unfold
//! moves the rows from where they were to where they are (SwiftUI's
//! `withAnimation`), and no redraw replaces a control being pressed or one
//! whose menu is open. `hudTip` is [`super::hud_tip`]'s chip; `.help` stays
//! AppKit's tool tip. The hover looks (the
//! light's ×, the launch button, the line washes and a lost line's ×) are
//! tracking areas whose looks the model decides; a rebuild restores the
//! looks under a still pointer, as SwiftUI's state survives a republish.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, AllocAnyThread, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSBackingStoreType, NSBox, NSButton, NSColor, NSControlTextEditingDelegate,
    NSFont, NSFontWeight, NSFontWeightBold, NSFontWeightRegular, NSFontWeightSemibold,
    NSImage, NSImageSymbolConfiguration, NSImageView, NSLayoutAttribute,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSMenu, NSMenuItem, NSPopUpButton, NSStackView, NSStackViewDistribution,
    NSAttributedStringNSStringDrawing, NSEvent, NSEventMask, NSEventType, NSMenuDidBeginTrackingNotification,
    NSMenuDidEndTrackingNotification, NSStrikethroughStyleAttributeName, NSTextFieldBezelStyle, NSWindowOrderingMode,
    NSTextField, NSTextFieldDelegate, NSTrackingArea,
    NSTrackingAreaOptions, NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowStyleMask, NSWorkspace,
};
use objc2_quartz_core::{kCAMediaTimingFunctionEaseInEaseOut, CABasicAnimation, CAMediaTiming, CAMediaTimingFunction};
use objc2_foundation::{
    NSAttributedString, NSEdgeInsets, NSNotification, NSNotificationCenter, NSNumber, NSObject,
    NSObjectProtocol, NSOperationQueue, NSPoint, NSRange, NSRect, NSSize, NSString,
};

use super::header::{add, app_font, chip, clear, code, label, line, scrolling, spacer, summary, wrapping};
use super::kit::{filled, rule, scroll_to, text_piece, Faded};
use super::markdown::{custom_box, pin_size, stack};
use crate::header::scale::AppFont;
use crate::lights::Light;
use crate::markdown::layout::Tint;
use crate::platform::defaults::UserDefaults;
use crate::platform::main_thread;
use crate::platform::workspace::AppKitWorkspace;
use crate::procs::gate::SessionHost;
use crate::procs::host_procs::StrayTree;
use crate::projects::actions::{self, ProjectEffects, Startup, Submit};
use crate::projects::filing;
use crate::projects::model::{
    self, DueChipModel, FoldModel, GeneralModel, Kept, LaunchModel, LineFrame, LostLineModel, Paint, PaneLook, ProjectRowModel,
    SectionModel, SessionLineModel, TabInputs, TabModel, AGE_PAINT, BAR_SYMBOL_PAINT, CHEVRON_PAINT,
    BUBBLE_INK_PAINT, COUNT_FILL, COUNT_PAINT, FOLD_PAINT, SECTION_TITLE_PAINT, STOP_MARK_PAINT,
};
use crate::projects::*;
use crate::sessions::agent::AgentSession;
use crate::sessions::refresh::SessionHistory;
use crate::terminal::agents::AgentsService;
use crate::terminal::Workspace;
use crate::vault::access::Defaults;
use crate::vault::service::VaultProjectService;
use crate::vault::tree::LiveSessionLine;

/// How soon a redraw skipped because the vault service was locked (a
/// filing or a scan merging) is tried again. Swift's main actor never meets
/// a held lock, so this has no Swift value; without it a change told while
/// the lock was held would be lost now that no poll follows it.
const LOCKED_RETRY_SECONDS: f64 = 0.25;

/// How long after a redraw a control in use held back it is tried again.
const HELD_RETRY_SECONDS: f64 = 0.1;

/// `.easeInOut(duration: 0.15)`, a section's or a project's fold.
const FOLD_SECONDS: f64 = 0.15;

// MARK: - Colors and fonts

fn paint(p: Paint) -> Retained<NSColor> {
    match p {
        Paint::Primary(a) => NSColor::labelColor().faded(a),
        Paint::Secondary(a) => NSColor::secondaryLabelColor().faded(a),
        Paint::System(c, a) => super::dot_color(c).faded(a),
        Paint::Rgb(rgb, a) => NSColor::colorWithSRGBRed_green_blue_alpha(
            rgb.r as f64 / 255.0,
            rgb.g as f64 / 255.0,
            rgb.b as f64 / 255.0,
            a,
        ),
    }
}

fn rgb_color(rgb: crate::vault::pane_color::Rgb) -> Retained<NSColor> {
    paint(Paint::Rgb(rgb, 1.0))
}

fn semibold() -> NSFontWeight {
    unsafe { NSFontWeightSemibold }
}

fn bold() -> NSFontWeight {
    unsafe { NSFontWeightBold }
}

fn regular() -> NSFontWeight {
    unsafe { NSFontWeightRegular }
}

/// `.font(.system(size:weight:))`.
fn system(size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    NSFont::systemFontOfSize_weight(size, weight)
}

/// The panel's font scale now, as the header reads it.
fn scale() -> f64 {
    super::header::panel_scale()
}

/// An SF Symbol at a point size and weight (`Image(systemName:)` under
/// `.font(.system(size:weight:))`).
fn symbol(name: &str, size: f64, weight: NSFontWeight) -> Retained<NSImage> {
    let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
    else {
        return NSImage::new();
    };
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, weight);
    image.imageWithSymbolConfiguration(&config).unwrap_or(image)
}

fn symbol_view(mtm: MainThreadMarker, name: &str, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<NSImageView> {
    let iv = NSImageView::imageViewWithImage(&symbol(name, size, weight), mtm);
    iv.setContentTintColor(Some(color));
    iv
}

#[allow(clippy::too_many_arguments)]
fn symbol_button(
    mtm: MainThreadMarker,
    name: &str,
    size: f64,
    weight: NSFontWeight,
    color: &NSColor,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    tag: isize,
) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithImage_target_action(&symbol(name, size, weight), Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setContentTintColor(Some(color));
    b.setTag(tag);
    b
}

/// Swift's `.help`, which stays AppKit's own tool tip; the `.hudTip` sites
/// call `hud_tip::hud_tip` instead.
fn tip(view: &NSView, text: &str) {
    view.setToolTip(Some(&NSString::from_str(text)));
}

/// A text in a color and font, struck through when `strike`.
fn styled(text: &str, color: &NSColor, font: &NSFont, strike: bool) -> Retained<NSAttributedString> {
    let s = text_piece(text, color, font, Some(NSLineBreakMode::ByTruncatingTail));
    if strike {
        let all = NSRange::new(0, s.length());
        unsafe { s.addAttribute_value_range(NSStrikethroughStyleAttributeName, &NSNumber::new_isize(1), all) };
    }
    Retained::into_super(s)
}

/// A horizontal stack whose spacers take the slack.
fn row_stack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, false, spacing);
    s.setDistribution(NSStackViewDistribution::Fill);
    s
}

/// `Spacer(minLength:)`.
fn spacer_min(mtm: MainThreadMarker, min: f64) -> Retained<NSView> {
    let s = spacer(mtm);
    s.widthAnchor().constraintGreaterThanOrEqualToConstant(min).setActive(true);
    s
}

/// `Circle().fill(color).frame(width: dot, height: dot)` centered in a
/// `width` by `height` frame.
fn dot(mtm: MainThreadMarker, color: &NSColor, size: f64, width: f64, height: f64) -> Retained<NSView> {
    dot_in(mtm, NSView::new(mtm), color, size, width, height)
}

/// [`dot`] in `holder`.
fn dot_in(mtm: MainThreadMarker, holder: Retained<NSView>, color: &NSColor, size: f64, width: f64, height: f64) -> Retained<NSView> {
    pin_size(&holder, NSSize::new(width, height));
    let b = custom_box(mtm, Tint::Clear, None, 0.0, size / 2.0);
    b.setFillColor(color);
    pin_size(&b, NSSize::new(size, size));
    center(&holder, &b);
    holder
}

/// `view` centered in `holder`.
fn center(holder: &NSView, view: &NSView) {
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    holder.addSubview(view);
    view.centerXAnchor().constraintEqualToAnchor(&holder.centerXAnchor()).setActive(true);
    view.centerYAnchor().constraintEqualToAnchor(&holder.centerYAnchor()).setActive(true);
}

define_class!(
    // A clickable stack, a plain SwiftUI button in the panel: what it holds
    // only draws, a click is a press let go on it, the first one too (the
    // panel does not take focus before a click), and VoiceOver's press does
    // the same.
    #[unsafe(super(NSStackView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudPressRow"]
    struct PressRow;

    impl PressRow {
        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            press(self)
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.map(|_| as_view(self))
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _down: &NSEvent) {
            track_press(self);
        }
    }
);

impl PressRow {
    /// A horizontal stack as [`row_stack`] makes one.
    fn new(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
        let this: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let s: Retained<NSStackView> = Retained::into_super(this);
        s.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        s.setAlignment(NSLayoutAttribute::CenterY);
        s.setSpacing(spacing);
        s.setDistribution(NSStackViewDistribution::Fill);
        s
    }
}

define_class!(
    // The same for a control placed by hand: a light.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudPressView"]
    struct PressView;

    impl PressView {
        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            press(self)
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.map(|_| as_view(self))
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _down: &NSEvent) {
            track_press(self);
        }
    }
);

impl PressView {
    fn new(mtm: MainThreadMarker) -> Retained<NSView> {
        let this: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: NSRect::ZERO] };
        Retained::into_super(this)
    }
}

/// How a plain button looks while the pointer holds it down.
const PRESSED_OPACITY: f64 = 0.7;

/// The pointer went down on `view`: dimmed while it is held there, and let
/// go on it, clicked.
fn track_press(view: &NSView) {
    let Some(window) = view.window() else { return };
    if with_projects(|t| t.click_on(view).is_none()).unwrap_or(true) {
        return;
    }
    let view = view.retain();
    let shown = view.alphaValue();
    let mut inside = true;
    view.setAlphaValue(shown * PRESSED_OPACITY);
    while let Some(e) = window.nextEventMatchingMask(NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp) {
        let p = view.convertPoint_fromView(e.locationInWindow(), None);
        inside = view.mouse_inRect(p, view.bounds());
        view.setAlphaValue(if inside { shown * PRESSED_OPACITY } else { shown });
        if e.r#type() == NSEventType::LeftMouseUp {
            break;
        }
    }
    view.setAlphaValue(shown);
    if inside {
        with_projects(|t| t.press(&view));
    }
}

/// VoiceOver's press on `view`, handled once the call has returned, since a
/// click may rebuild the list the view is in. False when nothing answers it
/// (a session that cannot be stopped).
fn press(view: &NSView) -> bool {
    let mtm = MainThreadMarker::from(view);
    if !with_projects(|t| t.click_on(view).is_some()).unwrap_or(false) {
        return false;
    }
    let view = view.retain();
    main_thread::post_local(mtm, move || {
        with_projects(|t| t.press(&view));
    });
    true
}

/// A view that is a button to VoiceOver, named `label`.
fn as_button(view: &NSView, label: &str) {
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
    view.setAccessibilityLabel(Some(&NSString::from_str(label)));
}

fn as_view<T: AsRef<NSView>>(v: &T) -> Retained<NSView> {
    v.as_ref().retain()
}

// MARK: - The state the views keep

/// What the tab reads and acts through.
pub struct ProjectsDeps {
    pub projects: Arc<Mutex<VaultProjectService>>,
    pub agents: Option<Arc<AgentsService>>,
    pub history: Option<Arc<SessionHistory>>,
    pub fx: Arc<dyn ProjectEffects + Send + Sync>,
    /// `--render`: the services are loaded already, so showing the tab reads
    /// them and starts none.
    pub read_only: bool,
}

/// A click on a view that is not a control.
#[derive(Clone, Debug)]
enum Click {
    Section(String),
    /// A first-level project's fold, and whether it is shown open.
    Fold(String, bool),
    Light(usize),
    Stop(usize),
    Open(usize),
}

/// What the pointer changes on a view (SwiftUI's `onHover` states).
#[derive(Clone, Debug)]
enum Hover {
    /// A session line's stop control: the dot (or, in a bubble, the tab's
    /// number), or the × while the pointer is on it and the session can be
    /// stopped (`dotHovering`).
    Stop { dot: Retained<NSView>, mark: Retained<NSView>, enabled: bool },
    /// A session or lost tree line (`hovering`): the panel darkened or the
    /// plain line washed, and a lost line's × brightened.
    Line { fill: Retained<NSBox>, pane: Option<PaneLook>, lost_stop: Option<Retained<NSButton>> },
    /// The launch button brightened (`launchHovering`), unless it shows the
    /// check mark.
    Launch { button: Retained<NSButton>, launched: bool },
}

/// A drawn row: its sessions' folders, None for General.
struct RowEntry {
    folders: Option<Vec<String>>,
}

/// One of the list's views, top to bottom, under a name it keeps from one
/// drawing to the next.
struct Placed {
    key: String,
    view: Retained<NSView>,
}

/// What the last rebuild's clicks index.
#[derive(Default)]
struct Tables {
    rows: Vec<RowEntry>,
    /// Each session line and the row it is under.
    lines: Vec<(SessionLineModel, usize)>,
    placed: Vec<Placed>,
    clicks: Vec<(Retained<NSView>, Click)>,
    /// Each tracking area, the view it tracks and the look it changes.
    hovers: Vec<(Retained<NSTrackingArea>, Retained<NSView>, Hover)>,
}

/// The new project sheet's window and controls.
struct Sheet {
    window: Retained<NSWindow>,
    name: Retained<NSTextField>,
    parent: Retained<NSPopUpButton>,
    error: Retained<NSTextField>,
    create: Retained<NSButton>,
    existing: HashSet<String>,
    vault: Option<PathBuf>,
    choices: Vec<(String, String)>,
}

impl Sheet {
    /// The window as high as what it says, as a SwiftUI sheet is.
    fn fit(&self) {
        if let Some(v) = self.window.contentView() {
            v.layoutSubtreeIfNeeded();
            self.window.setContentSize(NSSize::new(SHEET_WIDTH, v.fittingSize().height));
        }
    }
}

#[derive(Default)]
struct Observers(Vec<(Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>)>);

impl Drop for Observers {
    fn drop(&mut self) {
        for (center, o) in self.0.drain(..) {
            unsafe { center.removeObserver(o.as_ref()) };
        }
    }
}

pub struct Ivars {
    deps: Option<Arc<ProjectsDeps>>,
    search: RefCell<String>,
    collapsed: RefCell<BTreeSet<String>>,
    stopping: RefCell<HashSet<String>>,
    /// Project names whose launch button shows the check mark.
    launched: RefCell<HashSet<String>>,
    /// `VaultTabView.today`: set on appearing and on a day change, sleep or
    /// clock change, never read from the clock per row.
    today: Cell<f64>,
    folder_latest: RefCell<HashMap<String, f64>>,
    filing_signature: Cell<Option<u64>>,
    filing_in_flight: Cell<bool>,
    last: RefCell<Option<TabModel>>,
    tables: RefCell<Tables>,
    /// What each launch button and its menu, and each lost tree's ×, act on.
    launches: RefCell<Kept<LaunchModel>>,
    lost: RefCell<Kept<LostLineModel>>,
    /// A menu of this program is open.
    menu_open: Cell<bool>,
    /// A redraw waits for the pointer or the menu to let go of a control.
    held: Cell<bool>,
    /// Each drawn row's live sessions, read at the last tick (the light's
    /// and the lines' clicks choose among them).
    row_sessions: RefCell<Vec<Vec<AgentSession>>>,
    search_field: RefCell<Option<Retained<NSTextField>>>,
    clear_button: RefCell<Option<Retained<NSButton>>>,
    list: RefCell<Option<Retained<NSStackView>>>,
    sheet: RefCell<Option<Sheet>>,
    /// The services' listeners are added once.
    watching: Cell<bool>,
    /// A retry of a redraw the vault service's lock skipped is posted.
    retry_posted: Cell<bool>,
    observers: RefCell<Observers>,
}

define_class!(
    // The Projects tab's controls, clicks and text fields.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudProjectsTarget"]
    #[ivars = Ivars]
    pub struct ProjectsTarget;

    unsafe impl NSObjectProtocol for ProjectsTarget {}

    unsafe impl NSControlTextEditingDelegate for ProjectsTarget {
        /// The search field filters as typed (Swift binds it, with no
        /// debounce); the sheet's name field enables Create.
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, n: &NSNotification) {
            let Some(object) = n.object() else { return };
            let is = |f: Option<&Retained<NSTextField>>| {
                f.is_some_and(|f| std::ptr::eq(&*object as *const AnyObject, &**f as *const NSTextField as *const AnyObject))
            };
            if is(self.ivars().search_field.borrow().as_ref()) {
                let text = self.ivars().search_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
                *self.ivars().search.borrow_mut() = text;
                self.show_clear();
                self.refresh(false);
            } else if is(self.ivars().sheet.borrow().as_ref().map(|s| &s.name)) {
                self.sheet_controls();
            }
        }
    }

    unsafe impl NSTextFieldDelegate for ProjectsTarget {}

    impl ProjectsTarget {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.hover_event(event, true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            self.hover_event(event, false);
        }

        #[unsafe(method(clearSearch:))]
        fn clear_search(&self, _sender: Option<&AnyObject>) {
            if let Some(f) = self.ivars().search_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(""));
            }
            self.ivars().search.borrow_mut().clear();
            self.show_clear();
            self.refresh(false);
        }

        #[unsafe(method(newProject:))]
        fn new_project(&self, sender: Option<&NSButton>) {
            self.open_sheet(sender.and_then(|s| s.window()));
        }

        /// `projectService.refresh()`.
        #[unsafe(method(refreshProjects:))]
        fn refresh_projects(&self, _sender: Option<&AnyObject>) {
            if let Some(deps) = self.ivars().deps.clone() {
                rescan_then_redraw(deps.projects.clone());
            }
        }

        #[unsafe(method(launchClicked:))]
        fn launch_clicked(&self, sender: &NSButton) {
            self.launch(sender.tag() as usize, false);
        }

        /// The launch button's right-click menu: tag twice the button's, plus
        /// one for the MacBook.
        #[unsafe(method(launchOn:))]
        fn launch_on(&self, sender: &NSMenuItem) {
            let tag = sender.tag() as usize;
            self.launch(tag / 2, tag % 2 == 1);
        }

        #[unsafe(method(lostStop:))]
        fn lost_stop(&self, sender: &NSButton) {
            self.stop_lost(sender.tag() as usize);
        }

        #[unsafe(method(sheetCancel:))]
        fn sheet_cancel(&self, _sender: Option<&AnyObject>) {
            self.close_sheet();
        }

        #[unsafe(method(sheetCreate:))]
        fn sheet_create(&self, _sender: Option<&AnyObject>) {
            self.create_project();
        }
    }
);

impl ProjectsTarget {
    fn new(mtm: MainThreadMarker, deps: Option<ProjectsDeps>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            deps: deps.map(Arc::new),
            search: RefCell::new(String::new()),
            collapsed: RefCell::new(BTreeSet::new()),
            stopping: RefCell::new(HashSet::new()),
            launched: RefCell::new(HashSet::new()),
            today: Cell::new(crate::vault::now()),
            folder_latest: RefCell::new(HashMap::new()),
            filing_signature: Cell::new(None),
            filing_in_flight: Cell::new(false),
            last: RefCell::new(None),
            tables: RefCell::new(Tables::default()),
            launches: RefCell::new(Kept::default()),
            lost: RefCell::new(Kept::default()),
            menu_open: Cell::new(false),
            held: Cell::new(false),
            row_sessions: RefCell::new(Vec::new()),
            search_field: RefCell::new(None),
            clear_button: RefCell::new(None),
            list: RefCell::new(None),
            sheet: RefCell::new(None),
            watching: Cell::new(false),
            retry_posted: Cell::new(false),
            observers: RefCell::new(Observers::default()),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
    }

    fn show_clear(&self) {
        let empty = self.ivars().search.borrow().is_empty();
        if let Some(b) = self.ivars().clear_button.borrow().as_ref() {
            b.setHidden(empty);
        }
    }

    // MARK: Reading the services

    /// Reads the services and redraws the list when what it shows changed
    /// (always when `force`). The vault service is only ever tried: while a
    /// filing or a scan merges into it the redraw is tried again shortly.
    fn refresh(&self, force: bool) {
        self.redraw_list(force, false);
    }

    /// Whether a control of the list may be under a pressed pointer, or a
    /// menu is open: SwiftUI keeps a button through a republish, while a
    /// rebuild here would take it away mid-click.
    fn in_use(&self) -> bool {
        if self.ivars().menu_open.get() {
            return true;
        }
        if NSEvent::pressedMouseButtons() == 0 {
            return false;
        }
        let window = self.ivars().list.borrow().as_ref().and_then(|l| l.window());
        window.is_some_and(|w| {
            let (p, f) = (NSEvent::mouseLocation(), w.frame());
            w.isVisible()
                && (f.origin.x..=f.origin.x + f.size.width).contains(&p.x)
                && (f.origin.y..=f.origin.y + f.size.height).contains(&p.y)
        })
    }

    /// [`Self::refresh`]; `rescaled`, the list's controls are gone already,
    /// so nothing in use holds it back.
    fn redraw_list(&self, force: bool, rescaled: bool) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let (agents, lost_trees, waiting) = match &deps.agents {
            Some(a) => {
                let st = a.state();
                (st.agents, st.lost_trees, a.open_wait().waiting())
            }
            None => Default::default(),
        };
        let history = deps.history.as_ref().map(|h| h.state()).unwrap_or_default();
        let Ok(service) = deps.projects.try_lock() else {
            if !self.ivars().retry_posted.replace(true) {
                main_thread::post_after(
                    LOCKED_RETRY_SECONDS,
                    Box::new(move || {
                        with_projects(|t| {
                            t.ivars().retry_posted.set(false);
                            t.refresh(force);
                        });
                    }),
                );
            }
            return;
        };
        let home = crate::procs::home_dir();

        // `.task(id: filingSignature)`: file again when an input changed.
        let signature = filing::signature(
            history.sessions.len(),
            &agents,
            &lost_trees,
            history.tallies.generation,
            crate::sessions::filing::claims_signature(&home),
            service.filing_generation(),
        );
        if self.ivars().filing_signature.get() != Some(signature) && !self.ivars().filing_in_flight.get() {
            self.ivars().filing_signature.set(Some(signature));
            self.ivars().filing_in_flight.set(true);
            let projects = deps.projects.clone();
            let (agents, lost_cwds) = (agents.clone(), lost_trees.iter().map(|t| t.cwd.clone()).collect::<Vec<_>>());
            let (sessions, counts, home) = (history.sessions.clone(), history.tallies.counts.clone(), home.clone());
            std::thread::spawn(move || {
                // Locked only to start and merge, never across git.
                VaultProjectService::prime_live_shared(
                    &projects,
                    &agents,
                    &lost_cwds,
                    filing::history_to_file(&sessions),
                    counts,
                    &home,
                );
                let latest = filing::folder_latest_session(&projects.lock().unwrap_or_else(|e| e.into_inner()), &sessions);
                main_thread::post(Box::new(move || {
                    with_projects(|t| {
                        *t.ivars().folder_latest.borrow_mut() = latest;
                        t.ivars().filing_in_flight.set(false);
                        t.refresh(true);
                    });
                }));
            });
        }

        model::prune_stopping(&mut self.ivars().stopping.borrow_mut(), &agents, &lost_trees);
        let defaults = UserDefaults::standard();
        let opened = model::families(defaults.string(OPEN_FAMILIES_KEY).as_deref());
        let folded = model::families(defaults.string(FOLDED_FAMILIES_KEY).as_deref());
        let built = {
            let search = self.ivars().search.borrow();
            let collapsed = self.ivars().collapsed.borrow();
            let folder_latest = self.ivars().folder_latest.borrow();
            let stopping = self.ivars().stopping.borrow();
            model::build(&TabInputs {
                service: &service,
                agents: &agents,
                lost_trees: &lost_trees,
                search: &search,
                collapsed: &collapsed,
                opened: &opened,
                folded: &folded,
                today: self.ivars().today.get(),
                now: crate::vault::now(),
                folder_latest: &folder_latest,
                waiting: &waiting,
                stopping: &stopping,
                home: &home,
            })
        };
        let changed = self.ivars().last.borrow().as_ref() != Some(&built);
        if changed || force {
            if !rescaled && self.in_use() {
                if !self.ivars().held.replace(true) {
                    main_thread::post_after(HELD_RETRY_SECONDS, Box::new(redraw_held));
                }
            } else {
                self.rebuild(&built);
                *self.ivars().last.borrow_mut() = Some(built);
            }
        }
        // The rows' sessions at this tick, for the clicks.
        let sessions: Vec<Vec<AgentSession>> = self
            .ivars()
            .tables
            .borrow()
            .rows
            .iter()
            .map(|r| {
                let found = match &r.folders {
                    Some(f) => service.live_sessions_for_folders(f, &agents),
                    None => service.general_sessions(&agents),
                };
                found.into_iter().cloned().collect()
            })
            .collect();
        *self.ivars().row_sessions.borrow_mut() = sessions;
    }

    /// `onAppear`: start the service on the current vault when it has
    /// none, else rescan it; warm the roster; load the history when empty.
    /// Swift makes a new view each time the tab is chosen, so it starts with
    /// no search, every section open, and at the top.
    fn appeared(&self) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        self.start_over();
        self.ivars().today.set(crate::vault::now());
        if deps.read_only {
            self.refresh(true);
            return;
        }
        let current = crate::vault::access::current_vault_path(&UserDefaults::standard(), |p| Path::new(p).is_dir());
        let projects = deps.projects.clone();
        std::thread::spawn(move || {
            let started = {
                let mut p = projects.lock().unwrap_or_else(|e| e.into_inner());
                match actions::startup(p.vault_path(), current.as_deref().map(Path::new)) {
                    Startup::Start(path) => {
                        p.point_at(Some(path.clone()));
                        Some(path)
                    }
                    Startup::Refresh => None,
                }
            };
            actions::rescan(&projects);
            if let Some(path) = started {
                let vault = path.to_string_lossy().into_owned();
                main_thread::post(Box::new(move || super::shell::watch_vault(&vault)));
            }
            changed();
        });
        if let Some(a) = &deps.agents {
            a.start();
        }
        if let Some(h) = deps.history.clone() {
            if actions::history_needs_refresh(h.state().sessions.len()) {
                std::thread::spawn(move || h.refresh());
            }
        }
        self.refresh(true);
    }

    /// The view's own state as a new view has it.
    fn start_over(&self) {
        let iv = self.ivars();
        iv.search.borrow_mut().clear();
        iv.collapsed.borrow_mut().clear();
        if let Some(f) = iv.search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        self.show_clear();
        if let Some(scroll) = iv.list.borrow().as_ref().and_then(|l| l.enclosingScrollView()) {
            scroll_to(&scroll, 0.0);
        }
    }

    fn start_watching(&self, _mtm: MainThreadMarker) {
        if self.ivars().watching.replace(true) {
            return;
        }
        if let Some(deps) = self.ivars().deps.as_ref() {
            if let Some(a) = &deps.agents {
                a.on_change(Arc::new(redraw));
                a.open_wait().on_change(Arc::new(redraw));
            }
            // The history's `changed` hook calls [`changed`] (the shell's
            // `connect_session_history`), since a hook is set at its making.
        }
        let weak = Weak::from_retained(&self.retain());
        // `today = Date()` on a day change, a clock change and a wake.
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(t) = weak.load() {
                t.ivars().today.set(crate::vault::now());
                t.refresh(true);
            }
        });
        let weak = Weak::from_retained(&self.retain());
        let menu = RcBlock::new(move |n: NonNull<NSNotification>| {
            if let Some(t) = weak.load() {
                let began = unsafe { &*n.as_ref().name() == NSMenuDidBeginTrackingNotification };
                t.ivars().menu_open.set(began);
            }
        });
        let main = NSOperationQueue::mainQueue();
        let day_changed = NSString::from_str("NSCalendarDayChangedNotification");
        let pairs: [(Retained<NSNotificationCenter>, &NSString); 3] = unsafe {
            [
                (NSNotificationCenter::defaultCenter(), &day_changed),
                (NSNotificationCenter::defaultCenter(), objc2_foundation::NSSystemClockDidChangeNotification),
                (NSWorkspace::sharedWorkspace().notificationCenter(), objc2_app_kit::NSWorkspaceDidWakeNotification),
            ]
        };
        let mut observers = self.ivars().observers.borrow_mut();
        for (center, name) in pairs {
            let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&main), &block) };
            observers.0.push((center, o));
        }
        // On no queue, so each comes as the menu opens or closes.
        let center = NSNotificationCenter::defaultCenter();
        for name in unsafe { [NSMenuDidBeginTrackingNotification, NSMenuDidEndTrackingNotification] } {
            let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &menu) };
            observers.0.push((center.clone(), o));
        }
    }

    // MARK: Clicks

    /// What a click on `view` does, None when nothing.
    fn click_on(&self, view: &NSView) -> Option<Click> {
        self.ivars().tables.borrow().clicks.iter().find(|(v, _)| std::ptr::eq(&**v, view)).map(|(_, c)| c.clone())
    }

    /// A click on `view`, or VoiceOver's press of it.
    fn press(&self, view: &NSView) {
        match self.click_on(view) {
            Some(Click::Section(title)) => {
                model::toggle_section(&mut self.ivars().collapsed.borrow_mut(), &title);
                self.animated(|| self.refresh(true));
            }
            Some(Click::Fold(family, open)) => {
                let mut d = UserDefaults::standard();
                let mut opened = model::families(d.string(OPEN_FAMILIES_KEY).as_deref());
                let mut folded = model::families(d.string(FOLDED_FAMILIES_KEY).as_deref());
                model::toggle_family(&mut opened, &mut folded, &family, open);
                d.set_string(OPEN_FAMILIES_KEY, &model::families_text(&opened));
                d.set_string(FOLDED_FAMILIES_KEY, &model::families_text(&folded));
                self.animated(|| self.refresh(true));
            }
            Some(Click::Light(row)) => self.focus(row),
            Some(Click::Stop(line)) => self.stop_line(line),
            Some(Click::Open(line)) => self.open_line(line),
            None => {}
        }
    }

    /// A header light: the row's session that most needs Ben.
    fn focus(&self, row: usize) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let sessions = self.ivars().row_sessions.borrow().get(row).cloned().unwrap_or_default();
        let general = self.ivars().tables.borrow().rows.get(row).is_some_and(|r| r.folders.is_none());
        let refs: Vec<&AgentSession> = sessions.iter().collect();
        let now = crate::vault::now();
        if general {
            actions::focus_general(&*deps.fx, &refs, now);
        } else {
            actions::focus_row(&*deps.fx, &refs, now);
        }
    }

    fn open_line(&self, line: usize) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let Some((id, row)) = self.ivars().tables.borrow().lines.get(line).map(|(l, r)| (l.id.clone(), *r)) else { return };
        let sessions = self.ivars().row_sessions.borrow().get(row).cloned().unwrap_or_default();
        let refs: Vec<&AgentSession> = sessions.iter().collect();
        actions::open_line(&*deps.fx, &id, &refs);
    }

    /// The session line's ×: struck through at once, the stop off the main
    /// thread, and on failure the mark cleared and the alert shown.
    fn stop_line(&self, line: usize) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let Some(l) = self.ivars().tables.borrow().lines.get(line).map(|(l, _)| l.clone()) else { return };
        let (Some(sid), true) = (l.session_id.clone(), l.stop_enabled) else { return };
        self.ivars().stopping.borrow_mut().insert(l.id.clone());
        self.refresh(true);
        let fx = deps.fx.clone();
        std::thread::spawn(move || {
            if let Some(alert) = actions::stop_session(&*fx, &sid, l.is_imac, &l.name) {
                unmark_then_alert(l.id, alert);
            }
        });
    }

    fn stop_lost(&self, index: usize) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let Some(l) = self.ivars().lost.borrow().get(index).cloned() else { return };
        if l.stopping {
            return;
        }
        self.ivars().stopping.borrow_mut().insert(l.id.clone());
        self.refresh(true);
        let fx = deps.fx.clone();
        std::thread::spawn(move || {
            if let Some(alert) = actions::stop_tree(&*fx, &l.tree) {
                unmark_then_alert(l.id, alert);
            }
        });
    }

    /// `launch(cwd:onThisMac:)`: the launch, then the check mark for
    /// `LAUNCHED_SECONDS`.
    fn launch(&self, button: usize, on_this_mac: bool) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let Some(l) = self.ivars().launches.borrow().get(button).cloned() else { return };
        deps.fx.launch(&l.project_name, &l.cwd, &l.vault_folder, on_this_mac);
        self.ivars().launched.borrow_mut().insert(l.project_name.clone());
        self.refresh(true);
        main_thread::post_after(
            LAUNCHED_SECONDS,
            Box::new(move || {
                with_projects(|t| {
                    t.ivars().launched.borrow_mut().remove(&l.project_name);
                    t.refresh(true);
                });
            }),
        );
    }

    // MARK: The list

    fn rebuild(&self, m: &TabModel) {
        let Some(list) = self.ivars().list.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&list);
        *self.ivars().tables.borrow_mut() = Tables::default();
        self.ivars().launches.borrow_mut().redraw();
        self.ivars().lost.borrow_mut().redraw();
        let placed = self.views(mtm, m);
        for p in &placed {
            add(&list, &p.view);
        }
        self.ivars().tables.borrow_mut().placed = placed;
        self.restore_hover(&list);
    }

    /// `withAnimation(.easeInOut(duration: 0.15))` around `change`: the list
    /// redrawn, then each row that stays slides from where it was, each new
    /// one fades in, and each one gone fades out where it stood.
    fn animated(&self, change: impl FnOnce()) {
        let Some(list) = self.ivars().list.borrow().clone() else { return change() };
        list.layoutSubtreeIfNeeded();
        let before: Vec<(String, Retained<NSView>, f64, NSSize)> = self
            .ivars()
            .tables
            .borrow()
            .placed
            .iter()
            .map(|p| (p.key.clone(), p.view.clone(), from_top(&list, &p.view), p.view.frame().size))
            .collect();
        change();
        list.layoutSubtreeIfNeeded();
        let after: Vec<(String, Retained<NSView>)> =
            self.ivars().tables.borrow().placed.iter().map(|p| (p.key.clone(), p.view.clone())).collect();
        if after.iter().zip(&before).any(|(a, b)| std::ptr::eq(&*a.1, &*b.1)) {
            // Held back: nothing was redrawn.
            return;
        }
        for (key, view) in &after {
            match before.iter().find(|b| b.0 == *key) {
                // A layer's y runs up the screen, or down it in a flipped view.
                Some(b) => {
                    let down = b.2 - from_top(&list, view);
                    ease(view, "transform.translation.y", if list.isFlipped() { down } else { -down }, 0.0);
                }
                None => ease(view, "opacity", 0.0, 1.0),
            }
        }
        for (_, view, top, size) in before.into_iter().filter(|b| !after.iter().any(|a| a.0 == b.0)) {
            let y = if list.isFlipped() { top } else { list.bounds().size.height - top - size.height };
            view.setTranslatesAutoresizingMaskIntoConstraints(true);
            view.setFrame(NSRect::new(NSPoint::new(LIST_PAD_H, y), size));
            list.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
            ease(&view, "opacity", 1.0, 0.0);
            view.setAlphaValue(0.0);
            let gone = Weak::from_retained(&view);
            main_thread::post_after_local(self.mtm(), FOLD_SECONDS, move || {
                if let Some(v) = gone.load() {
                    v.removeFromSuperview();
                }
            });
        }
    }

    /// The looks of the views the pointer is already on, which their new
    /// tracking areas would not show until it moves
    /// ([`model::under_pointer`]).
    fn restore_hover(&self, list: &NSView) {
        let Some(window) = list.window() else { return };
        if !window.isVisible() {
            return;
        }
        list.layoutSubtreeIfNeeded();
        let in_window = window.convertPointFromScreen(NSEvent::mouseLocation());
        let tracked: Vec<(Retained<NSView>, Hover)> =
            self.ivars().tables.borrow().hovers.iter().map(|(_, v, h)| (v.clone(), h.clone())).collect();
        for (view, h) in tracked {
            let p = view.convertPoint_fromView(in_window, None);
            let r = view.visibleRect();
            if model::under_pointer((r.origin.x, r.origin.y), (r.size.width, r.size.height), (p.x, p.y), view.isFlipped()) {
                apply_hover(&h, true);
            }
        }
    }

    /// The list's views, top to bottom, with their clicks recorded.
    fn views(&self, mtm: MainThreadMarker, m: &TabModel) -> Vec<Placed> {
        let mut out = vec![];
        let mut place = |key: String, view: Retained<NSView>| out.push(Placed { key, view });
        let general = "general".to_string();
        if let (Some(g), None) = (&m.general, m.general_after) {
            place(general.clone(), self.general_row(mtm, g));
        }
        if let Some(text) = m.empty_text {
            place("empty".into(), empty_text(mtm, text));
        }
        for (i, s) in m.sections.iter().enumerate() {
            place(format!("section {}", s.title), self.section_header(mtm, s));
            for (j, r) in s.rows.iter().enumerate() {
                place(format!("project {}", r.name), self.project_row(mtm, r));
                if let (Some(g), 0, true) = (&m.general, i, m.general_after == Some(j + 1)) {
                    place(general.clone(), self.general_row(mtm, g));
                }
            }
        }
        out
    }

    fn record(&self, view: &NSView, c: Click) {
        self.ivars().tables.borrow_mut().clicks.push((view.retain(), c));
    }

    /// `onHover`: a tracking area over `view`, its bounds as laid out, live
    /// while the panel is not key (the HUD rarely is).
    fn track(&self, view: &NSView, h: Hover) {
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(self.any()),
                None,
            )
        };
        view.addTrackingArea(&area);
        self.ivars().tables.borrow_mut().hovers.push((area, view.retain(), h));
    }

    fn hover_event(&self, event: &NSEvent, inside: bool) {
        let Some(area) = event.trackingArea() else { return };
        let found = self
            .ivars()
            .tables
            .borrow()
            .hovers
            .iter()
            .find(|(a, _, _)| std::ptr::eq(&**a, &*area))
            .map(|(_, _, h)| h.clone());
        if let Some(h) = found {
            apply_hover(&h, inside);
        }
    }

    /// `sectionHeader`: chevron, uppercase title, count chip, one button.
    fn section_header(&self, mtm: MainThreadMarker, s: &SectionModel) -> Retained<NSView> {
        let k = scale();
        let row = PressRow::new(mtm, SECTION_SPACING);
        row.setEdgeInsets(NSEdgeInsets { top: SECTION_PAD_TOP, left: SECTION_PAD_H, bottom: SECTION_PAD_BOTTOM, right: SECTION_PAD_H });
        add(&row, &symbol_view(mtm, s.chevron, CHEVRON_SIZE * k, semibold(), &paint(CHEVRON_PAINT)));
        let title_font = super::markdown::family_font(AppFont::Caption.family(), AppFont::Caption.size(k), semibold());
        add(&row, &label(mtm, &s.label, &title_font, &paint(SECTION_TITLE_PAINT)));
        add(&row, &chip(mtm, &s.count.to_string(), &code(COUNT_SIZE * k, crate::header::scale::Weight::Regular), &paint(COUNT_PAINT), &paint(COUNT_FILL)));
        add(&row, &spacer(mtm));
        super::hud_tip::hud_tip(mtm, &row, s.tip);
        as_button(&row, &format!("{}, {}", s.label, s.count));
        self.record(&row, Click::Section(s.title.to_string()));
        as_view(&row)
    }

    /// `HeaderLight`: a 7 point dot padded 3, a click opening the session
    /// that most needs Ben.
    fn header_light(&self, mtm: MainThreadMarker, light: &Light, light_tip: Option<&str>, row: usize) -> Retained<NSView> {
        let side = HEADER_DOT + 2.0 * HEADER_DOT_PAD;
        let v = dot_in(mtm, PressView::new(mtm), &super::dot_color(light.color()), HEADER_DOT, side, side);
        if let Some(t) = light_tip {
            tip(&v, t);
        }
        as_button(&v, light_tip.unwrap_or_default());
        self.record(&v, Click::Light(row));
        v
    }

    /// `GeneralRowView`.
    fn general_row(&self, mtm: MainThreadMarker, g: &GeneralModel) -> Retained<NSView> {
        let k = scale();
        let row = self.push_row(RowEntry { folders: None });
        let col = stack(mtm, true, 0.0);
        col.setAlignment(NSLayoutAttribute::Width);
        let head = row_stack(mtm, ROW_SPACING);
        head.setEdgeInsets(NSEdgeInsets { top: GENERAL_VERTICAL, left: GENERAL_LEADING, bottom: GENERAL_VERTICAL, right: 0.0 });
        add(&head, &name_text(mtm, GENERAL_TITLE, ROW_NAME_SIZE * k, semibold()));
        if let Some(light) = &g.light {
            add(&head, &self.header_light(mtm, light, g.light_tip, row));
        }
        add(&head, &spacer(mtm));
        add(&col, &head);
        for l in &g.lines {
            add(&col, &self.session_line(mtm, l, row));
        }
        for l in &g.lost {
            add(&col, &self.lost_line(mtm, l));
        }
        as_view(&col)
    }

    fn push_row(&self, entry: RowEntry) -> usize {
        let mut t = self.ivars().tables.borrow_mut();
        t.rows.push(entry);
        t.rows.len() - 1
    }

    /// `ProjectRowView`: the header, then its lines and lost trees.
    fn project_row(&self, mtm: MainThreadMarker, r: &ProjectRowModel) -> Retained<NSView> {
        let k = scale();
        let row = self.push_row(RowEntry { folders: Some(r.badge_folders.clone()) });
        let col = stack(mtm, true, 0.0);
        col.setAlignment(NSLayoutAttribute::Width);
        let head = row_stack(mtm, ROW_SPACING);
        head.setEdgeInsets(NSEdgeInsets { top: r.vertical, left: r.leading, bottom: r.vertical, right: 0.0 });
        add(&head, &name_text(mtm, &r.name, ROW_NAME_SIZE * k, if r.semibold { semibold() } else { regular() }));
        if let Some(f) = &r.fold {
            add(&head, &self.fold(mtm, &r.name, f, k));
        }
        if let Some(light) = &r.light {
            add(&head, &self.header_light(mtm, light, r.light_tip, row));
        }
        if let Some(due) = &r.due {
            add(&head, &due_chip(mtm, due, k));
        }
        add(&head, &spacer(mtm));
        if let Some(age) = &r.age {
            add(&head, &label(mtm, age, &code(AGE_SIZE * k, crate::header::scale::Weight::Regular), &paint(AGE_PAINT)));
        }
        add(&head, &self.launch_button(mtm, &r.launch, k));
        add(&col, &head);
        for l in &r.lines {
            add(&col, &self.session_line(mtm, l, row));
        }
        for l in &r.lost {
            add(&col, &self.lost_line(mtm, l));
        }
        as_view(&col)
    }

    /// `ProjectRowView.Fold`'s control: the count of the sessions folded
    /// away, then the chevron, one click for both.
    fn fold(&self, mtm: MainThreadMarker, family: &str, f: &FoldModel, k: f64) -> Retained<NSView> {
        let s = PressRow::new(mtm, FOLD_SPACING);
        s.setEdgeInsets(NSEdgeInsets { top: FOLD_PAD_V, left: FOLD_PAD_H, bottom: FOLD_PAD_V, right: FOLD_PAD_H });
        let color = paint(FOLD_PAINT);
        if let Some(n) = f.count {
            add(&s, &label(mtm, &n.to_string(), &system(FOLD_COUNT_SIZE * k, semibold()), &color));
        }
        add(&s, &symbol_view(mtm, f.chevron, FOLD_CHEVRON_SIZE * k, semibold(), &color));
        // At its own width: the row's spacer takes the slack.
        s.setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
        super::hud_tip::hud_tip(mtm, &s, f.tip);
        as_button(&s, &f.label);
        self.record(&s, Click::Fold(family.to_string(), f.open));
        as_view(&s)
    }

    /// `magicLaunchButton`: a click starts on the iMac; the right-click
    /// menu chooses the machine.
    fn launch_button(&self, mtm: MainThreadMarker, l: &LaunchModel, k: f64) -> Retained<NSButton> {
        let kept = self.ivars().launches.borrow_mut().keep(l.clone());
        let launched = self.ivars().launched.borrow().contains(&l.project_name);
        let (name, color) = model::launch_symbol(launched, false);
        let b = symbol_button(mtm, name, CONTROL_SYMBOL_SIZE * k, semibold(), &paint(color), self.any(), sel!(launchClicked:), kept as isize);
        self.track(&b, Hover::Launch { button: b.retain(), launched });
        tip(&b, l.tip);
        let menu = NSMenu::new(mtm);
        for (i, title) in [LAUNCH_ON_IMAC, LAUNCH_ON_MACBOOK].iter().enumerate() {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(sel!(launchOn:)),
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(self.any())) };
            item.setTag((kept * 2 + i) as isize);
            menu.addItem(&item);
        }
        unsafe { b.setMenu(Some(&menu)) };
        b
    }

    /// `SessionLineView`: the name, the clock while it waits to open, and
    /// the machine, as one click; and outside it, in the space to its left,
    /// the light, which is the stop control.
    fn session_line(&self, mtm: MainThreadMarker, l: &SessionLineModel, row: usize) -> Retained<NSView> {
        let k = scale();
        let index = {
            let mut t = self.ivars().tables.borrow_mut();
            t.lines.push((l.clone(), row));
            t.lines.len() - 1
        };
        let on_panel = l.pane.is_some();
        let open = PressRow::new(mtm, LINE_SPACING);
        let font = system(LINE_NAME_SIZE * k, regular());
        let name = line(mtm, &l.name, &font, &paint(l.name_paint));
        name.setAttributedStringValue(&styled(&l.name, &paint(l.name_paint), &font, l.stopping));
        add(&open, &name);
        add(&open, &spacer_min(mtm, LINE_SPACER_MIN));
        if l.waiting {
            let clock = symbol_view(mtm, SYMBOL_CLOCK, LINE_META_SIZE * k, regular(), &paint(model::clock_paint(on_panel)));
            clock.setAccessibilityLabel(Some(&NSString::from_str(OPENS_WHEN_TURN_ENDS)));
            add(&open, &clock);
        }
        add(&open, &label(mtm, &l.machine, &code(LINE_META_SIZE * k, crate::header::scale::Weight::Regular), &paint(l.meta_paint)));
        tip(&open, l.tip);
        let spoken: Vec<&str> =
            [l.name.as_str()].into_iter().chain(l.waiting.then_some(OPENS_WHEN_TURN_ENDS)).chain([l.machine.as_str()]).collect();
        as_button(&open, &spoken.join(", "));
        self.record(&open, Click::Open(index));
        let (v, fill) = pane_line(mtm, &open, &l.frame, l.pane.as_ref());
        // The light over the line's left inset, its own size and no part of
        // the line's: its trailing edge short of the line, on the line's
        // middle.
        let stop = self.stop_light(mtm, l, index, k);
        stop.setTranslatesAutoresizingMaskIntoConstraints(false);
        v.addSubview(&stop);
        let (trailing, down) = model::light_place(&l.frame, on_panel);
        stop.trailingAnchor().constraintEqualToAnchor_constant(&v.leadingAnchor(), trailing).setActive(true);
        stop.centerYAnchor().constraintEqualToAnchor_constant(&v.centerYAnchor(), down).setActive(true);
        self.track(&v, Hover::Line { fill, pane: l.pane, lost_stop: None });
        v
    }

    /// The light: a bubble in the light's color with the tab's number in
    /// white, or a dot with no tab here. Under the pointer the × takes the
    /// number's or the dot's place (`showsClose`).
    fn stop_light(&self, mtm: MainThreadMarker, l: &SessionLineModel, index: usize, k: f64) -> Retained<NSView> {
        let side = BUBBLE_SIDE * k;
        let (stop, shown, mark) = match l.tab_number {
            Some(n) => {
                let (text, font, ink) = (n.to_string(), system(BUBBLE_NUMBER_SIZE * k, bold()), paint(BUBBLE_INK_PAINT));
                let number = label(mtm, &text, &font, &ink);
                let size = NSSize::new(model::bubble_width(styled(&text, &ink, &font, false).size().width, k), side);
                let stop = PressView::new(mtm);
                pin_size(&stop, size);
                let bubble = custom_box(mtm, Tint::Clear, None, 0.0, side / 2.0);
                bubble.setFillColor(&paint(l.dot));
                pin_size(&bubble, size);
                center(&stop, &bubble);
                center(&stop, &number);
                (stop, as_view(&number), symbol_view(mtm, SYMBOL_STOP, BUBBLE_STOP_SIZE * k, bold(), &paint(BUBBLE_INK_PAINT)))
            }
            None => {
                let stop = dot_in(mtm, PressView::new(mtm), &paint(l.dot), LIGHT_DOT, side, side);
                let shown = stop.subviews().firstObject().expect("the dot");
                (stop, shown, symbol_view(mtm, SYMBOL_STOP, LINE_STOP_SIZE * k, semibold(), &paint(STOP_MARK_PAINT)))
            }
        };
        mark.setHidden(true);
        center(&stop, &mark);
        tip(&stop, STOP_SESSION);
        as_button(&stop, &l.stop_label);
        stop.setAccessibilityEnabled(l.stop_enabled);
        if l.stop_enabled {
            self.record(&stop, Click::Stop(index));
        }
        self.track(&stop, Hover::Stop { dot: shown, mark: as_view(&mark), enabled: l.stop_enabled });
        stop
    }

    /// `LostTreeLineView`.
    fn lost_line(&self, mtm: MainThreadMarker, l: &LostLineModel) -> Retained<NSView> {
        let k = scale();
        let index = self.ivars().lost.borrow_mut().keep(l.clone());
        let r = row_stack(mtm, LINE_SPACING);
        add(&r, &dot(mtm, &paint(l.dot), LOST_DOT, LOST_DOT_FRAME, LOST_DOT));
        add(&r, &line(mtm, &l.command, &code(LOST_COMMAND_SIZE * k, crate::header::scale::Weight::Regular), &paint(l.command_paint)));
        add(&r, &spacer_min(mtm, LINE_SPACER_MIN));
        add(&r, &label(mtm, &l.meta, &code(LINE_META_SIZE * k, crate::header::scale::Weight::Regular), &paint(l.meta_paint)));
        let b = symbol_button(mtm, SYMBOL_STOP, LINE_STOP_SIZE * k, semibold(), &paint(l.stop_paint), self.any(), sel!(lostStop:), index as isize);
        b.widthAnchor().constraintEqualToConstant(LOST_STOP_FRAME).setActive(true);
        b.setEnabled(!l.stopping);
        tip(&b, STOP_TREE_TIP);
        add(&r, &b);
        let (v, fill) = pane_line(mtm, &r, &l.frame, l.pane.as_ref());
        self.track(&v, Hover::Line { fill, pane: l.pane, lost_stop: Some(b) });
        v.setAlphaValue(l.opacity);
        tip(&v, &l.tip);
        v
    }

    // MARK: The new project sheet

    fn open_sheet(&self, parent: Option<Retained<NSWindow>>) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let Some(parent) = parent else { return };
        if self.ivars().sheet.borrow().is_some() {
            return;
        }
        // The sheet reads the projects as they stand. A filing or a scan
        // holds the lock only to start and to merge, never across git or
        // the disk (`prime_live_shared`, `actions::rescan`), so this waits
        // at most on in-memory work, as Swift's main actor would.
        let (existing, candidates, vault) = {
            let p = deps.projects.lock().unwrap_or_else(|e| e.into_inner());
            (
                p.projects().iter().map(|q| q.name.to_lowercase()).collect::<HashSet<_>>(),
                crate::vault::tree::project_tree::parent_candidates(p.projects()),
                p.vault_path().map(Path::to_path_buf),
            )
        };
        let vault = vault.or_else(|| {
            crate::vault::access::current_vault_path(&UserDefaults::standard(), |p| Path::new(p).is_dir()).map(PathBuf::from)
        });
        let mtm = self.mtm();
        let sheet = new_project_sheet(mtm, self, actions::parent_choices(&candidates), existing, vault);
        parent.beginSheet_completionHandler(&sheet.window, None);
        sheet.window.makeFirstResponder(Some(&sheet.name));
        *self.ivars().sheet.borrow_mut() = Some(sheet);
        self.sheet_controls();
    }

    fn sheet_controls(&self) {
        if let Some(s) = self.ivars().sheet.borrow().as_ref() {
            s.create.setEnabled(actions::create_enabled(&s.name.stringValue().to_string()));
        }
    }

    fn close_sheet(&self) {
        let Some(s) = self.ivars().sheet.borrow_mut().take() else { return };
        if let Some(parent) = s.window.sheetParent() {
            parent.endSheet(&s.window);
        }
        s.window.orderOut(None);
    }

    /// `NewProjectSheet.create`, then `onCreate`: the new folder's row
    /// inserted at once, then a full rescan in the background.
    fn create_project(&self) {
        let Some(deps) = self.ivars().deps.clone() else { return };
        let outcome = {
            let sheet = self.ivars().sheet.borrow();
            let Some(s) = sheet.as_ref() else { return };
            let name = s.name.stringValue().to_string();
            let index = s.parent.indexOfSelectedItem().max(0) as usize;
            let parent = s.choices.get(index).map(|c| c.1.clone()).unwrap_or_default();
            s.error.setHidden(true);
            s.fit();
            let create = |vault: &Path, name: &str, parent: Option<&str>| {
                crate::vault::manager::create_project(vault, name, parent, crate::vault::now())
            };
            actions::submit(s.vault.as_deref(), &s.existing, &name, &parent, &create)
        };
        match outcome {
            Submit::Nothing => {}
            Submit::Error(text) => {
                if let Some(s) = self.ivars().sheet.borrow().as_ref() {
                    s.error.setStringValue(&NSString::from_str(&text));
                    s.error.setHidden(false);
                    s.fit();
                }
            }
            Submit::Created(folder) => {
                deps.projects.lock().unwrap_or_else(|e| e.into_inner()).insert_project(&folder);
                self.close_sheet();
                self.refresh(true);
                rescan_then_redraw(deps.projects.clone());
            }
        }
    }
}

/// The stop failed: the mark cleared and the list redrawn, then the alert
/// in the warning style, as Swift's (`run_alert` sets `.warning`), run on
/// the main thread while this one waits.
fn unmark_then_alert(id: String, alert: actions::Alert) {
    main_thread::post(Box::new(move || {
        with_projects(|t| {
            t.ivars().stopping.borrow_mut().remove(&id);
            t.refresh(true);
        });
    }));
    AppKitWorkspace.alert(alert.message, &alert.informative);
}

/// The pointer entered (`inside`) or left a tracked view: each look as
/// [`crate::projects::model`] decides it.
fn apply_hover(h: &Hover, inside: bool) {
    match h {
        Hover::Stop { dot, mark, enabled } => {
            let close = model::shows_close(inside, *enabled);
            mark.setHidden(!close);
            dot.setHidden(close);
        }
        Hover::Line { fill, pane, lost_stop } => {
            match model::line_fill(pane.as_ref(), inside) {
                Some(p) => fill.setFillColor(&paint(p)),
                None => fill.setFillColor(&NSColor::clearColor()),
            }
            if let Some(b) = lost_stop {
                b.setContentTintColor(Some(&paint(model::lost_stop_paint(pane.is_some(), inside))));
            }
        }
        Hover::Launch { button, launched } => {
            button.setContentTintColor(Some(&paint(model::launch_symbol(*launched, inside).1)));
        }
    }
}

fn rescan_then_redraw(projects: Arc<Mutex<VaultProjectService>>) {
    std::thread::spawn(move || {
        actions::rescan(&projects);
        changed();
    });
}

/// A row's name: DancingText, which follows its default and Reduce Motion.
fn name_text(mtm: MainThreadMarker, text: &str, size: f64, weight: NSFontWeight) -> Retained<NSView> {
    let v = super::dancing_text::dancing_text(mtm, text, size, weight, Box::new(UserDefaults::standard()));
    v.setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
    as_view(&v)
}

/// `DueChip`: Fira Code 10 on its tint at 0.12, the task and date as help.
fn due_chip(mtm: MainThreadMarker, d: &DueChipModel, k: f64) -> Retained<NSBox> {
    let c = chip(mtm, &d.text, &code(DUE_SIZE * k, crate::header::scale::Weight::Regular), &paint(d.text_paint), &paint(d.fill));
    tip(&c, &d.tip);
    c
}

/// "No projects." or "No matches", centered 40 below the top.
fn empty_text(mtm: MainThreadMarker, text: &str) -> Retained<NSView> {
    let s = stack(mtm, true, 0.0);
    s.setAlignment(NSLayoutAttribute::CenterX);
    s.setEdgeInsets(NSEdgeInsets { top: EMPTY_TOP, left: 0.0, bottom: 0.0, right: 0.0 });
    add(&s, &label(mtm, text, &app_font(AppFont::Small, scale()), &NSColor::secondaryLabelColor()));
    as_view(&s)
}

/// `paneLine`: the line on its session's panel (the pastel, the ink
/// outline and, while a tab shows it, the plate offset below and right),
/// else the plain line with its hover wash behind the whole line, at the
/// frame's insets. Returns the line and the box whose fill the pointer
/// changes ([`model::line_fill`]): the panel, or the plain line's wash.
fn pane_line(
    mtm: MainThreadMarker,
    content: &NSView,
    f: &LineFrame,
    pane: Option<&PaneLook>,
) -> (Retained<NSView>, Retained<NSBox>) {
    let wrapper = NSView::new(mtm);
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    let pin = |v: &NSView, leading: f64, top: f64, trailing: f64, bottom: f64| {
        v.leadingAnchor().constraintEqualToAnchor_constant(&wrapper.leadingAnchor(), leading).setActive(true);
        v.topAnchor().constraintEqualToAnchor_constant(&wrapper.topAnchor(), top).setActive(true);
        v.trailingAnchor().constraintEqualToAnchor_constant(&wrapper.trailingAnchor(), -trailing).setActive(true);
        v.bottomAnchor().constraintEqualToAnchor_constant(&wrapper.bottomAnchor(), -bottom).setActive(true);
    };
    let fill = if let Some(p) = pane {
        let panel = custom_box(mtm, Tint::Clear, None, 0.0, f.radius);
        panel.setFillColor(&rgb_color(p.fill));
        panel.setBorderColor(&rgb_color(model::INK));
        panel.setBorderWidth(model::PANE_OUTLINE);
        panel.setTranslatesAutoresizingMaskIntoConstraints(false);
        if let Some(plate_rgb) = p.plate {
            let plate = custom_box(mtm, Tint::Clear, None, 0.0, f.radius);
            plate.setFillColor(&rgb_color(plate_rgb));
            plate.setTranslatesAutoresizingMaskIntoConstraints(false);
            wrapper.addSubview(&plate);
            pin(&plate, f.leading + model::PLATE_OFFSET, f.top + model::PLATE_OFFSET, f.trailing - model::PLATE_OFFSET, f.bottom - model::PLATE_OFFSET);
        }
        wrapper.addSubview(&panel);
        pin(&panel, f.leading, f.top, f.trailing, f.bottom);
        panel
    } else {
        let wash = custom_box(mtm, Tint::Clear, None, 0.0, f.radius);
        wash.setFillColor(&NSColor::clearColor());
        wash.setTranslatesAutoresizingMaskIntoConstraints(false);
        wrapper.addSubview(&wash);
        pin(&wash, 0.0, 0.0, 0.0, 0.0);
        wash
    };
    wrapper.addSubview(content);
    pin(content, f.leading + f.inner_h, f.top + f.inner_v, f.trailing + f.inner_h, f.bottom + f.inner_v);
    (wrapper, fill)
}

// MARK: - The header bar

/// The bar: the search field and its clear button, new project, refresh,
/// on `textBackgroundColor` at 0.3; then the divider at 0.3.
fn header_bar(mtm: MainThreadMarker, target: &ProjectsTarget) -> Retained<NSBox> {
    let k = scale();
    let row = row_stack(mtm, BAR_SPACING);
    add(&row, &symbol_view(mtm, SYMBOL_SEARCH, BAR_SYMBOL_SIZE * k, regular(), &paint(BAR_SYMBOL_PAINT)));
    let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
    field.setPlaceholderString(Some(&NSString::from_str(SEARCH_PLACEHOLDER)));
    field.setFont(Some(&app_font(AppFont::Small, k)));
    field.setBezeled(false);
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
    field.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    unsafe { field.setDelegate(Some(ProtocolObject::from_ref(target))) };
    add(&row, &field);
    let secondary = paint(BAR_SYMBOL_PAINT);
    let clear_b = symbol_button(mtm, SYMBOL_CLEAR, BAR_SYMBOL_SIZE * k, regular(), &secondary, target.any(), sel!(clearSearch:), 0);
    super::hud_tip::hud_tip(mtm, &clear_b, CLEAR_SEARCH_TIP);
    clear_b.setHidden(true);
    add(&row, &clear_b);
    let new_b = symbol_button(mtm, SYMBOL_NEW_PROJECT, NEW_PROJECT_SYMBOL_SIZE * k, semibold(), &secondary, target.any(), sel!(newProject:), 0);
    super::hud_tip::hud_tip(mtm, &new_b, NEW_PROJECT_TIP);
    add(&row, &new_b);
    let refresh_b = symbol_button(mtm, SYMBOL_REFRESH, BAR_SYMBOL_SIZE * k, semibold(), &secondary, target.any(), sel!(refreshProjects:), 0);
    super::hud_tip::hud_tip(mtm, &refresh_b, REFRESH_TIP);
    add(&row, &refresh_b);
    *target.ivars().search_field.borrow_mut() = Some(field);
    *target.ivars().clear_button.borrow_mut() = Some(clear_b);
    filled(mtm, &row, &NSColor::textBackgroundColor().faded(BAR_BACKGROUND_OPACITY), (BAR_PAD_H, BAR_PAD_V))
}

/// The tab's root: the bar, the divider, the scrolling list.
fn root(mtm: MainThreadMarker, target: &ProjectsTarget) -> Retained<NSView> {
    let root = stack(mtm, true, 0.0);
    root.setAlignment(NSLayoutAttribute::Width);
    add(&root, &header_bar(mtm, target));
    add(&root, &rule(mtm, DIVIDER_OPACITY));
    let list = stack(mtm, true, 0.0);
    list.setAlignment(NSLayoutAttribute::Width);
    list.setEdgeInsets(NSEdgeInsets { top: 0.0, left: LIST_PAD_H, bottom: 0.0, right: LIST_PAD_H });
    *target.ivars().list.borrow_mut() = Some(list.clone());
    add(&root, &scrolling(mtm, &list));
    as_view(&root)
}

// MARK: - The new project sheet

/// `NewProjectSheet`: the headline, the name field (Return creates), the
/// parent picker, the note, the error, Cancel (Escape) and Create
/// (Return, off while the name is empty); padded 20, 360 wide.
fn new_project_sheet(
    mtm: MainThreadMarker,
    target: &ProjectsTarget,
    choices: Vec<(String, String)>,
    existing: HashSet<String>,
    vault: Option<PathBuf>,
) -> Sheet {
    let inner_width = SHEET_WIDTH - 2.0 * SHEET_PADDING;
    let col = stack(mtm, true, SHEET_SPACING);
    col.setEdgeInsets(NSEdgeInsets { top: SHEET_PADDING, left: SHEET_PADDING, bottom: SHEET_PADDING, right: SHEET_PADDING });
    // `.headline`: the system font, bold, at the body size.
    add(&col, &label(mtm, SHEET_TITLE, &NSFont::boldSystemFontOfSize(NSFont::systemFontSize()), &NSColor::labelColor()));
    let fields = stack(mtm, true, SHEET_INNER_SPACING);
    let name = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
    name.setPlaceholderString(Some(&NSString::from_str(SHEET_NAME_PLACEHOLDER)));
    name.widthAnchor().constraintEqualToConstant(inner_width).setActive(true);
    unsafe {
        name.setDelegate(Some(ProtocolObject::from_ref(target)));
        name.setTarget(Some(target.any()));
        name.setAction(Some(sel!(sheetCreate:)));
    }
    name.setBezelStyle(NSTextFieldBezelStyle::RoundedBezel);
    // `.onSubmit`: Return, not the end of editing (a Tab to the parent).
    if let Some(cell) = name.cell() {
        cell.setSendsActionOnEndEditing(false);
    }
    add(&fields, &name);
    let picker_row = row_stack(mtm, 8.0);
    picker_row.widthAnchor().constraintEqualToConstant(inner_width).setActive(true);
    add(&picker_row, &label(mtm, SHEET_PARENT_LABEL, &NSFont::systemFontOfSize(NSFont::systemFontSize()), &NSColor::labelColor()));
    let parent = NSPopUpButton::new(mtm);
    parent.setPullsDown(false);
    for (title, _) in &choices {
        parent.addItemWithTitle(&NSString::from_str(title));
    }
    parent.selectItemAtIndex(0);
    parent.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    add(&picker_row, &parent);
    add(&fields, &picker_row);
    // `.caption`, 10 points on macOS.
    let caption = NSFont::systemFontOfSize(10.0);
    add(&fields, &wrapping(mtm, SHEET_NOTE, &caption, &NSColor::secondaryLabelColor(), inner_width));
    add(&col, &fields);
    let error = wrapping(mtm, "", &caption, &NSColor::systemRedColor(), inner_width);
    error.setHidden(true);
    add(&col, &error);
    let buttons = row_stack(mtm, 8.0);
    buttons.widthAnchor().constraintEqualToConstant(inner_width).setActive(true);
    add(&buttons, &spacer(mtm));
    let cancel = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(SHEET_CANCEL), Some(target.any()), Some(sel!(sheetCancel:)), mtm)
    };
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    add(&buttons, &cancel);
    let create = unsafe {
        NSButton::buttonWithTitle_target_action(&NSString::from_str(SHEET_CREATE), Some(target.any()), Some(sel!(sheetCreate:)), mtm)
    };
    create.setKeyEquivalent(&NSString::from_str("\r"));
    add(&buttons, &create);
    add(&col, &buttons);
    let size = col.fittingSize();
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SHEET_WIDTH, size.height.max(1.0))),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setContentView(Some(&col));
    Sheet { window, name, parent, error, create, existing, vault, choices }
}

/// The sheet as it stands after a name already taken, for `--render`: its
/// target, kept while it is drawn, and its content.
pub(super) fn sheet_to_draw(mtm: MainThreadMarker) -> (Retained<ProjectsTarget>, Retained<NSView>) {
    let target = ProjectsTarget::new(mtm, None);
    let sheet = new_project_sheet(mtm, &target, actions::parent_choices(&["Alpha".into(), "Beta".into()]), HashSet::new(), None);
    let taken = crate::vault::manager::CreateProjectError::AlreadyExists("Alpha".into());
    sheet.name.setStringValue(&NSString::from_str("Alpha"));
    sheet.error.setStringValue(&NSString::from_str(&taken.to_string()));
    sheet.error.setHidden(false);
    sheet.fit();
    let view = sheet.window.contentView().expect("the sheet's content");
    *target.ivars().sheet.borrow_mut() = Some(sheet);
    (target, view)
}

// MARK: - The tab's entry points

thread_local! {
    static PROJECTS: RefCell<Option<Retained<ProjectsTarget>>> = const { RefCell::new(None) };
}

fn with_projects<R>(f: impl FnOnce(&ProjectsTarget) -> R) -> Option<R> {
    let t = PROJECTS.with(|p| p.borrow().clone())?;
    Some(f(&t))
}

/// The Projects tab, wired to the services: built once with the panel and
/// redrawn when they change.
pub fn projects_view(mtm: MainThreadMarker, deps: ProjectsDeps) -> Retained<NSView> {
    let target = ProjectsTarget::new(mtm, Some(deps));
    let view = root(mtm, &target);
    PROJECTS.with(|p| *p.borrow_mut() = Some(target.clone()));
    target.start_watching(mtm);
    // The header shows the tab, which runs `appeared`.
    view
}

/// The vault's projects or the history changed (any thread): the live
/// sessions are filed again if need be, and the tab reads again.
pub fn changed() {
    super::shell::file_tabs();
    redraw();
}

/// Something the tab shows changed (any thread): it reads again.
fn redraw() {
    main_thread::post(Box::new(|| {
        with_projects(|t| t.refresh(false));
    }));
}

/// The panel's font scale changed: the tab built again at it, the search
/// text kept (the header puts back the scroll, the focus and the selection,
/// [`super::kit::Place`]).
pub(super) fn rescaled(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    with_projects(|t| {
        let view = root(mtm, t);
        if let Some(f) = t.ivars().search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(&t.ivars().search.borrow()));
        }
        t.show_clear();
        t.redraw_list(true, true);
        view
    })
}

/// The redraw a pressed pointer or an open menu held back.
fn redraw_held() {
    with_projects(|t| {
        t.ivars().held.set(false);
        t.refresh(true);
    });
}

/// How far below the list's top `view` starts.
fn from_top(list: &NSView, view: &NSView) -> f64 {
    let (l, f) = (list.bounds(), view.frame());
    if list.isFlipped() {
        f.origin.y
    } else {
        l.size.height - f.origin.y - f.size.height
    }
}

/// `view`'s layer eased from one value of `key` to another over
/// [`FOLD_SECONDS`]; the view itself is where it ends.
fn ease(view: &NSView, key: &str, from: f64, to: f64) {
    if from == to {
        return;
    }
    view.setWantsLayer(true);
    let Some(layer) = view.layer() else { return };
    let key = NSString::from_str(key);
    let a = CABasicAnimation::animationWithKeyPath(Some(&key));
    unsafe {
        a.setFromValue(Some(NSNumber::new_f64(from).as_ref()));
        a.setToValue(Some(NSNumber::new_f64(to).as_ref()));
        a.setDuration(FOLD_SECONDS);
        a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(kCAMediaTimingFunctionEaseInEaseOut)));
    }
    layer.addAnimation_forKey(&a, Some(&key));
}

/// The sessions the tab shows are filed and drawn: nothing is being filed
/// and no redraw waits on the vault service's lock.
pub(super) fn settled() -> bool {
    with_projects(|t| {
        let iv = t.ivars();
        iv.filing_signature.get().is_some() && !iv.filing_in_flight.get() && !iv.retry_posted.get()
    })
    .unwrap_or(false)
}

/// The tab was selected (`onAppear`).
pub fn appeared() {
    with_projects(|t| t.appeared());
}

// MARK: - Selftest

/// A sample tab, made up: a General line, a project with a due task, a
/// session on its panel and a lost tree, and a child.
fn sample_model(now: f64) -> TabModel {
    let k = |light, has_window, cwd: Option<&str>, id: &str| LiveSessionLine {
        id: id.into(),
        session_id: Some(format!("{id}-sid")),
        name: format!("Sample {id}"),
        machine: "iMac".into(),
        is_imac: true,
        light,
        has_window,
        cwd: cwd.map(String::from),
        tab_number: has_window.then_some(12),
    };
    let none = BTreeSet::new();
    let tree = StrayTree {
        host: SessionHost::IMac,
        pid: 4242,
        start: 1,
        command: "npm run dev".into(),
        cwd: "/sample/Projects/alpha".into(),
        seconds: 720,
        processes: 3,
        state: "lost".into(),
        session_id: None,
        kind: "job".into(),
    };
    let launch = |name: &str| LaunchModel {
        project_name: name.into(),
        cwd: format!("/sample/Projects/{}", name.to_lowercase()),
        has_cwd: true,
        vault_folder: format!("/sample/vault/{name}"),
        tip: LAUNCH_TIP_CWD,
    };
    let pane = Some(crate::vault::pane_color::color("alpha"));
    let alpha = ProjectRowModel {
        name: "Alpha".into(),
        is_child: false,
        semibold: true,
        light: Some(Light::Attention),
        light_tip: Some(model::header_light_tip(&Light::Attention)),
        due: Some(model::due_chip(&crate::vault::active_tasks::NextDue { title: "Send the draft".into(), date: now + 86_400.0 }, now)),
        fold: Some(model::fold("Alpha", true, 1)),
        age: Some(model::relative_age(now - 3.0 * 86_400.0, now)),
        launch: launch("Alpha"),
        badge_folders: vec!["Alpha".into(), "Alpha Child".into()],
        leading: PARENT_LEADING,
        vertical: PARENT_VERTICAL,
        lines: vec![model::session_line(&k(Light::Attention, true, Some("/sample/Projects/alpha"), "a1"), PARENT_LEADING + LINE_INDENT, pane, &none, false)],
        lost: vec![model::lost_line(&tree, PARENT_LEADING + LINE_INDENT, pane, false)],
    };
    let child = ProjectRowModel {
        name: "Alpha Child".into(),
        is_child: true,
        semibold: false,
        light: None,
        light_tip: None,
        due: None,
        fold: None,
        age: Some("2w".into()),
        launch: launch("Alpha Child"),
        badge_folders: vec!["Alpha Child".into()],
        leading: CHILD_INSET,
        vertical: CHILD_VERTICAL,
        lines: vec![],
        lost: vec![],
    };
    let general = GeneralModel {
        light: Some(Light::Running),
        light_tip: Some(model::header_light_tip(&Light::Running)),
        lines: vec![model::session_line(&k(Light::Running, false, None, "g1"), GENERAL_LINE_INSET, None, &none, true)],
        lost: vec![],
    };
    TabModel {
        general: Some(general),
        general_after: None,
        empty_text: None,
        sections: vec![SectionModel {
            title: SECTION_TITLES[0],
            label: SECTION_TITLES[0].to_uppercase(),
            count: 2,
            collapsed: false,
            chevron: SYMBOL_EXPANDED,
            tip: COLLAPSE_TIP,
            rows: vec![alpha, child],
        }],
    }
}

/// The struck through text fields under `view`, by their text.
fn struck_names(view: &NSView) -> Vec<String> {
    let mut out = vec![];
    if let Ok(f) = view.retain().downcast::<NSTextField>() {
        let text = f.attributedStringValue();
        if text.length() > 0 {
            let mut range = objc2_foundation::NSRange::new(0, 1);
            let attrs = unsafe { text.attributesAtIndex_effectiveRange(0, &mut range) };
            let strike = attrs
                .objectForKey(unsafe { NSStrikethroughStyleAttributeName })
                .and_then(|o| o.downcast::<NSNumber>().ok())
                .map_or(0, |n| n.integerValue());
            if strike != 0 {
                out.push(text.string().to_string());
            }
        }
    }
    for sub in view.subviews().to_vec() {
        out.extend(struck_names(&sub));
    }
    out
}

/// A tracked view's look as drawn now, one phrase.
fn hover_look(h: &Hover) -> String {
    let color = |c: Option<Retained<NSColor>>| c.map(|c| format!("{:.2}", c.alphaComponent())).unwrap_or_else(|| "none".into());
    match h {
        Hover::Stop { dot, mark, enabled } => {
            format!("stop enabled={enabled} dot={} x={}", !dot.isHidden(), !mark.isHidden())
        }
        Hover::Line { fill, pane, lost_stop } => format!(
            "line panel={} fill_alpha={:.2} lost_x_alpha={}",
            pane.is_some(),
            fill.fillColor().alphaComponent(),
            lost_stop.as_ref().map(|b| color(b.contentTintColor())).unwrap_or_else(|| "-".into())
        ),
        Hover::Launch { button, launched } => format!("launch launched={launched} alpha={}", color(button.contentTintColor())),
    }
}

/// Each V4 view built off screen from sample values (no service runs, no
/// window is shown), one line each.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let target = ProjectsTarget::new(mtm, None);
    let now = crate::vault::now();
    let m = sample_model(now);
    let mut out = vec![];
    let bar = header_bar(mtm, &target);
    out.push(format!("projects bar: placeholder=\"{SEARCH_PLACEHOLDER}\" views={} text=\"{}\"", bar.subviews().count(), summary(&bar)));
    let general = target.general_row(mtm, m.general.as_ref().expect("sample general"));
    out.push(format!("projects general row: text=\"{}\"", summary(&general)));
    let section = target.section_header(mtm, &m.sections[0]);
    out.push(format!("projects section header: text=\"{}\"", summary(&section)));
    let alpha = &m.sections[0].rows[0];
    let row = target.project_row(mtm, alpha);
    out.push(format!(
        "projects row: name={} light={} due=\"{}\" age={} lines={} lost={} text=\"{}\"",
        alpha.name,
        alpha.light.as_ref().map(Light::name).unwrap_or("none"),
        alpha.due.as_ref().map(|d| d.text.as_str()).unwrap_or(""),
        alpha.age.as_deref().unwrap_or(""),
        alpha.lines.len(),
        alpha.lost.len(),
        summary(&row)
    ));
    for f in [alpha.fold.clone().expect("sample fold"), model::fold("Alpha", false, 3)] {
        let v = target.fold(mtm, "Alpha", &f, 1.0);
        out.push(format!("projects fold: open={} tip=\"{}\" label=\"{}\" text=\"{}\"", f.open, f.tip, f.label, summary(&v)));
    }
    let line = target.session_line(mtm, &alpha.lines[0], 0);
    out.push(format!("projects session line: pane={} plate={} text=\"{}\"", alpha.lines[0].pane.is_some(), alpha.lines[0].pane.and_then(|p| p.plate).is_some(), summary(&line)));
    let lost = target.lost_line(mtm, &alpha.lost[0]);
    out.push(format!("projects lost line: text=\"{}\"", summary(&lost)));
    let stopping = &m.general.as_ref().expect("sample general").lines[0];
    let stopping_view = target.session_line(mtm, stopping, 0);
    out.push(format!(
        "projects stopping line: struck={} text=\"{}\"",
        struck_names(&stopping_view).join(","),
        summary(&stopping_view)
    ));
    // Every tracked look, under the pointer and after it leaves.
    let hovers: Vec<Hover> = target.ivars().tables.borrow().hovers.iter().map(|(_, _, h)| h.clone()).collect();
    for h in &hovers {
        apply_hover(h, true);
        let under = hover_look(h);
        apply_hover(h, false);
        out.push(format!("projects hover: {under} / left: {}", hover_look(h)));
    }
    out.push(format!("projects empty: text=\"{}\"", summary(&empty_text(mtm, NO_PROJECTS))));
    let sheet = new_project_sheet(mtm, &target, actions::parent_choices(&["Alpha".into(), "Beta".into()]), HashSet::new(), None);
    out.push(format!(
        "projects new project sheet: width={} parents={} visible={} text=\"{}\"",
        sheet.window.frame().size.width,
        sheet.parent.numberOfItems(),
        sheet.window.isVisible(),
        sheet.window.contentView().map(|v| summary(&v)).unwrap_or_default()
    ));
    let before = sheet.window.frame().size.height;
    sheet.error.setStringValue(&NSString::from_str("Made up"));
    sheet.error.setHidden(false);
    sheet.fit();
    out.push(format!("projects new project sheet: grows for its error={}", sheet.window.frame().size.height > before));
    out.extend(fold_lines(mtm, &target, &m));
    let launch = target.launch_button(mtm, &alpha.launch, 1.0);
    out.push(format!("projects first click: launch={} line={}", launch.acceptsFirstMouse(None), PressRow::new(mtm, 0.0).acceptsFirstMouse(None)));
    for s in model::summary(&m) {
        out.push(format!("projects model {s}"));
    }
    out
}

/// The list in a window that is never shown: a section folded with its
/// animation leaves the rows that stay where a plain redraw puts them, and
/// a rebuilt tab keeps its scroll, its search and the typing in it.
fn fold_lines(mtm: MainThreadMarker, target: &ProjectsTarget, m: &TabModel) -> Vec<String> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(490.0, 160.0)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let view = root(mtm, target);
    window.setContentView(Some(&view));
    let mut folded = m.clone();
    folded.sections[0].rows.clear();
    let tops = || -> Vec<(String, f64)> {
        let list = target.ivars().list.borrow().clone().expect("the list");
        list.layoutSubtreeIfNeeded();
        target.ivars().tables.borrow().placed.iter().map(|p| (p.key.clone(), from_top(&list, &p.view))).collect()
    };
    target.rebuild(&folded);
    let plain = tops();
    target.rebuild(m);
    let open = tops();
    target.animated(|| target.rebuild(&folded));
    let mut out = vec![format!("projects fold animated: rows {} to {}, in place={}", open.len(), plain.len(), tops() == plain)];

    target.rebuild(m);
    view.layoutSubtreeIfNeeded();
    let field = target.ivars().search_field.borrow().clone().expect("the field");
    field.setStringValue(&NSString::from_str("alpha"));
    window.makeFirstResponder(Some(&field));
    if let Some(e) = field.currentEditor() {
        e.setSelectedRange(NSRange::new(2, 1));
    }
    let offset = || {
        let scroll = target.ivars().list.borrow().as_ref().and_then(|l| l.enclosingScrollView());
        scroll.map(|s| s.contentView().bounds().origin.y)
    };
    if let Some(s) = target.ivars().list.borrow().as_ref().and_then(|l| l.enclosingScrollView()) {
        scroll_to(&s, 20.0);
    }
    let place = super::kit::Place::of(&view);
    let again = root(mtm, target);
    let new_field = target.ivars().search_field.borrow().clone().expect("the field");
    new_field.setStringValue(&field.stringValue());
    window.setContentView(Some(&again));
    target.rebuild(m);
    place.restore(&again);
    let typing = new_field.currentEditor().map(|e| e.selectedRange());
    out.push(format!("projects resized: scroll={:?} selection={:?}", offset(), typing.map(|r| (r.location, r.length))));
    out
}
