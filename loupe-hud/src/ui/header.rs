//! The panel's header and its tab bodies (slice V3), built by hand from the
//! plain values of [`crate::header`]: HUDContentView's header row (the tab
//! strip, UsageBadge, `>_` and its right-click menu, the info and lock
//! buttons), the Sessions tab (SessionHistoryView, TimeSectionView,
//! SessionDetailRow), UsagePopover and InfoPopover.
//!
//! The panel is header, divider at 0.5, then the active tab's body. The
//! Projects body is VaultTabView (slice V4, [`super::projects`]); the Today
//! and Ask bodies are TodayTabView and AskTabView (slice V5,
//! [`super::today`] and [`super::ask`]).
//!
//! Where SwiftUI draws what AppKit cannot draw alike, the nearest AppKit is
//! used and the difference named where it is made (and listed as deferred
//! in the slice's report).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSBox, NSButton, NSColor, NSControlSize, NSControlTextEditingDelegate,
    NSFont, NSFontWeight, NSFontWeightBold, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSImage, NSImageScaling, NSImageView,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSMenu, NSMenuItem, NSPopUpButton, NSPopover, NSPopoverBehavior,
    NSPopoverDelegate, NSProgressIndicator, NSProgressIndicatorStyle, NSStackView, NSStackViewDistribution, NSSwitch,
    NSTextField, NSTextFieldBezelStyle, NSTextFieldDelegate, NSUserInterfaceLayoutOrientation, NSView, NSViewController,
};
use objc2_app_kit::{NSAnimationContext, NSAttributedStringNSStringDrawing, NSWindowButton, NSAutoresizingMaskOptions, NSEvent, NSEventMask, NSEventType};
use objc2_foundation::{
    NSEdgeInsets, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect, NSRectEdge, NSSize, NSString,
};
use objc2_quartz_core::{kCAMediaTimingFunctionEaseInEaseOut, CAMediaTimingFunction};

pub(super) use super::kit::{add, chip, label, line, scrolling, spacer, wrapping};
use super::kit::{
    filled, held, natural_lines, padded, rule, scroll_to, slide, standing, text_piece, Faded, Place, Placed, PRESSED_OPACITY,
};
use super::markdown::{custom_box, family_font, inline_markdown, pin_size, pin_width, stack, symbol_image};
use super::projects::{symbol, symbol_view};
use crate::header::info::{self, CookieRow};
use crate::header::launch::{self, LaunchEffects, LaunchRequest};
use crate::header::popover::{self, Press, Which};
use crate::header::scale::{AppFont, Weight};
use crate::header::sessions_tab::{self as st, Body, HistoryRow, Item, RecencyBucket, ResumeCheck, RowItem};
use crate::header::tabs::{self, FixedTab, SLOT_HEIGHT, SLOT_WIDTH};
use crate::header::usage::{Band, PopoverBody, UsageSnapshot, SEGMENT_COUNT};
use crate::header::{DIVIDER_OPACITY, ITEM_SPACING};
use crate::markdown::inline::LinkLook;
use crate::markdown::layout::Tint;
use crate::platform::defaults::UserDefaults;
use crate::platform::main_thread;
use crate::platform::usage::PlatformUsage;
use crate::procs::gate::SessionHost;
use crate::sessions::filing::ClaudeSessionRecords;
use crate::sessions::host::GateLive;
use crate::sessions::refresh::SessionHistory;
use crate::sessions::scan::SessionInfo;
use crate::system::remote_control::{LaunchPermissionMode, RemoteControlServer};
use crate::vault::service::VaultProjectService;
use crate::vault::Zone;

// MARK: - Fonts and colors

fn weight(w: Weight) -> NSFontWeight {
    unsafe {
        match w {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
        }
    }
}

pub(super) fn app_font(f: AppFont, scale: f64) -> Retained<NSFont> {
    family_font(f.family(), f.size(scale), weight(f.weight()))
}

/// `.custom("Fira Sans", size:)` or Fira Code, at a weight.
pub(super) fn sans(size: f64, w: Weight) -> Retained<NSFont> {
    family_font(AppFont::Body.family(), size, weight(w))
}

pub(super) fn code(size: f64, w: Weight) -> Retained<NSFont> {
    family_font(AppFont::Code.family(), size, weight(w))
}

fn bold_sans(size: f64) -> Retained<NSFont> {
    family_font(AppFont::Body.family(), size, unsafe { NSFontWeightBold })
}

fn band_color(b: Band) -> Retained<NSColor> {
    match b {
        Band::Secondary => NSColor::secondaryLabelColor(),
        Band::Green => NSColor::systemGreenColor(),
        Band::Orange => NSColor::systemOrangeColor(),
        Band::Red => NSColor::systemRedColor(),
    }
}

fn named_color(name: &str) -> Retained<NSColor> {
    match name {
        "green" => NSColor::systemGreenColor(),
        "orange" => NSColor::systemOrangeColor(),
        "red" => NSColor::systemRedColor(),
        "blue" => NSColor::systemBlueColor(),
        "purple" => NSColor::systemPurpleColor(),
        "yellow" => NSColor::systemYellowColor(),
        _ => NSColor::secondaryLabelColor(),
    }
}

pub(super) fn symbol_button(
    mtm: MainThreadMarker,
    symbol: &str,
    size: f64,
    color: &NSColor,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let image = symbol_image(symbol, Some(size)).unwrap_or_else(|| NSImage::new());
    let b = unsafe { NSButton::buttonWithImage_target_action(&image, Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setContentTintColor(Some(color));
    b
}

pub(super) fn text_button(
    mtm: MainThreadMarker,
    text: &str,
    font: &NSFont,
    color: &NSColor,
    target: &AnyObject,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(text), Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setAttributedTitle(&super::piece(text, color, font));
    b
}

fn spinner(mtm: MainThreadMarker) -> Retained<NSProgressIndicator> {
    let p = NSProgressIndicator::new(mtm);
    p.setStyle(NSProgressIndicatorStyle::Spinning);
    p.setControlSize(NSControlSize::Small);
    p.setIndeterminate(true);
    unsafe { p.startAnimation(None) };
    p
}

pub(super) fn clear(stack: &NSStackView) {
    for v in stack.arrangedSubviews().to_vec() {
        stack.removeArrangedSubview(&v);
        v.removeFromSuperview();
    }
}

/// How long after a redraw a control in use held back it is tried again.
const HELD_RETRY_SECONDS: f64 = 0.1;

/// What the header reads from the services; the selftest gives samples.
pub struct HeaderServices {
    /// Nothing is scanned when a tab is shown (`--render`).
    pub read_only: bool,
    pub launch: Arc<dyn LaunchEffects>,
    pub gate_live: Arc<GateLive>,
    pub usage: Option<Arc<PlatformUsage>>,
    pub history: Option<Arc<SessionHistory>>,
    pub projects: Arc<Mutex<VaultProjectService>>,
}

/// TimeSectionView's and SessionDetailRow's `@State`, kept across rebuilds.
#[derive(Default)]
struct SessionsUi {
    search_text: String,
    /// Bumped by each keystroke: a debounced search fires only if no later
    /// keystroke came (Swift cancels its task).
    search_generation: u64,
    collapsed: HashSet<RecencyBucket>,
    show_all: HashSet<RecencyBucket>,
    /// Session id → the row's feedback text ("Opened!", "Still running").
    feedback: HashMap<String, String>,
}

/// What the Sessions tab's body holds now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    Loading,
    Empty,
    NoMatches,
    List,
}

/// The Sessions tab's views, kept from one redraw to the next.
#[derive(Default)]
struct SessionsViews {
    shown: Option<Shown>,
    /// Under the search bar: "No matches", or the scroll view.
    list: Option<Retained<NSStackView>>,
    /// The scrolled column, and what each of its views shows.
    column: Option<Retained<NSStackView>>,
    drawn: Vec<(Item, Placed)>,
    /// Whether the search bar has its spinner and its clear button.
    extras: Option<(bool, bool)>,
}

/// `.task(id: filingSignature)`: what the sessions were last filed against.
#[derive(Default)]
struct Filing {
    signature: Option<[f64; 4]>,
    running: bool,
}

pub struct Ivars {
    services: RefCell<Option<HeaderServices>>,
    active: Cell<FixedTab>,
    tab_slots: RefCell<Vec<(FixedTab, Retained<NSBox>, Retained<NSButton>)>>,
    meter: RefCell<Option<Retained<NSStackView>>>,
    body: RefCell<Option<Retained<NSStackView>>>,
    bodies: RefCell<Option<TabBodies>>,
    sessions_view: RefCell<Option<Retained<NSStackView>>>,
    sessions: RefCell<SessionsViews>,
    filing: RefCell<Filing>,
    /// A redraw of the list waits for the pointer or a menu.
    held: Cell<bool>,
    search_field: RefCell<Option<Retained<NSTextField>>>,
    search_extras: RefCell<Option<Retained<NSStackView>>>,
    cookie_field: RefCell<Option<Retained<NSTextField>>>,
    popover: RefCell<Option<(Which, Retained<NSPopover>)>>,
    /// The last popover closed, and when ([`popover::press`]).
    closed: Cell<Option<(Which, f64)>>,
    /// The usage popover's column, and the info popover's views that change.
    usage_column: RefCell<Option<Retained<NSStackView>>>,
    info_views: RefCell<Option<InfoViews>>,
    ui: RefCell<SessionsUi>,
    scale: Cell<f64>,
    /// TabBar's `draggingTab`, with where its slot sat when the drag began.
    dragging: Cell<Option<(FixedTab, NSPoint)>>,
}

define_class!(
    // The header's buttons, the Sessions tab's rows and search field, and
    // the popovers' controls.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudHeaderTarget"]
    #[ivars = Ivars]
    pub struct HeaderTarget;

    unsafe impl NSObjectProtocol for HeaderTarget {}

    unsafe impl NSControlTextEditingDelegate for HeaderTarget {
        /// The search field's `onChange`: an empty field searches "" now,
        /// anything else after 0.3 s unless overtaken.
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, n: &NSNotification) {
            let is_search = n.object().is_some_and(|o| {
                self.ivars().search_field.borrow().as_ref().is_some_and(|f| std::ptr::eq(&*o as *const AnyObject, &**f as *const NSTextField as *const AnyObject))
            });
            if is_search {
                self.search_changed();
            } else {
                // The cookie field: Save is enabled only with text.
                self.refresh_popover_controls();
            }
        }
    }

    unsafe impl NSTextFieldDelegate for HeaderTarget {}

    unsafe impl NSPopoverDelegate for HeaderTarget {
        #[unsafe(method(popoverWillClose:))]
        fn popover_will_close(&self, n: &NSNotification) {
            let which = n.object();
            let is_open = self.ivars().popover.borrow().as_ref().is_some_and(|(_, p)| {
                which.as_ref().is_some_and(|w| std::ptr::eq(Retained::as_ptr(w).cast::<NSPopover>(), &**p))
            });
            if is_open {
                self.popover_closes();
            }
        }
    }

    impl HeaderTarget {
        /// The slot's button action: reached only by an accessibility
        /// press, since [`TabPressView`] takes the pointer's.
        #[unsafe(method(tabClicked:))]
        fn tab_clicked(&self, sender: &NSButton) {
            if let Some(tab) = FixedTab::ALL.get(sender.tag() as usize) {
                self.select(*tab);
            }
        }

        /// The right-click menu: tag 0 the iMac, 1 this MacBook.
        #[unsafe(method(launchOn:))]
        fn launch_on(&self, sender: &NSMenuItem) {
            self.launch_in_projects(sender.tag() == 1);
        }

        /// Delete Session: the menu item carries the session's id.
        #[unsafe(method(deleteClicked:))]
        fn delete_clicked(&self, sender: &NSMenuItem) {
            let id = sender.representedObject().and_then(|o| o.downcast::<NSString>().ok()).map(|s| s.to_string());
            let history = self.ivars().services.borrow().as_ref().and_then(|s| s.history.clone());
            if let (Some(id), Some(h)) = (id, history) {
                std::thread::spawn(move || h.delete_session(&id));
            }
        }

        #[unsafe(method(clearSearch:))]
        fn clear_search(&self, _sender: Option<&AnyObject>) {
            if let Some(f) = self.ivars().search_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(""));
            }
            self.search_changed();
        }

        /// The Tabs section's switches: tag is the tab's index in ALL.
        #[unsafe(method(tabToggled:))]
        fn tab_toggled(&self, sender: &NSSwitch) {
            let Some(tab) = FixedTab::ALL.get(sender.tag() as usize).copied() else { return };
            let mut d = UserDefaults::standard();
            let hidden = sender.state() == 0;
            tabs::set_hidden(&mut d, tab, hidden);
            if let Some(v) = self.ivars().info_views.borrow().as_ref() {
                v.tabs.iter().filter(|r| r.tab == tab).for_each(|r| r.dress(hidden));
            }
            self.rebuild_tab_strip();
        }

        /// The Launch section's picker: tag is the mode's index in ALL.
        #[unsafe(method(permissionPicked:))]
        fn permission_picked(&self, sender: &NSPopUpButton) {
            let Some(item) = sender.selectedItem() else { return };
            let Some(mode) = LaunchPermissionMode::ALL.get(item.tag() as usize) else { return };
            use crate::vault::access::Defaults;
            UserDefaults::standard().set_string(LaunchPermissionMode::DEFAULTS_KEY, mode.raw_value());
            if let Some(v) = self.ivars().info_views.borrow().as_ref() {
                dress_mode(&v.mode, *mode);
            }
        }

        /// The Remote Control switch: `server.setEnabled($0)`.
        #[unsafe(method(remoteControlToggled:))]
        fn remote_control_toggled(&self, sender: &NSSwitch) {
            super::remote_server::set_enabled(sender.state() == 1);
        }

        /// Save: what was typed, through the secrets vault.
        #[unsafe(method(cookieSave:))]
        fn cookie_save(&self, _sender: Option<&AnyObject>) {
            let typed = self.ivars().cookie_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
            let Some(typed) = info::cookie_to_save(&typed) else { return };
            if let Some(usage) = self.usage() {
                usage.set_cookie(typed);
            }
            // `cookieText = ""`; the row turns to "Cookie configured" when
            // the service has it ([`Self::refresh_popover`]).
            if let Some(f) = self.ivars().cookie_field.borrow().as_ref() {
                f.setStringValue(&NSString::from_str(""));
            }
            self.refresh_popover_controls();
        }
    }
);

impl HeaderTarget {
    fn new(mtm: MainThreadMarker, services: Option<HeaderServices>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            services: RefCell::new(services),
            active: Cell::new(FixedTab::DEFAULT),
            tab_slots: RefCell::new(vec![]),
            meter: RefCell::new(None),
            body: RefCell::new(None),
            bodies: RefCell::new(None),
            sessions_view: RefCell::new(None),
            sessions: RefCell::default(),
            filing: RefCell::default(),
            held: Cell::new(false),
            search_field: RefCell::new(None),
            search_extras: RefCell::new(None),
            cookie_field: RefCell::new(None),
            popover: RefCell::new(None),
            closed: Cell::new(None),
            usage_column: RefCell::new(None),
            info_views: RefCell::new(None),
            ui: RefCell::new(SessionsUi::default()),
            scale: Cell::new(1.0),
            dragging: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
    }

    fn snapshot(&self) -> UsageSnapshot {
        match self.usage() {
            Some(u) => u.snapshot(),
            None => UsageSnapshot {
                has_cookie: false,
                usage: None,
                is_stale: false,
                last_fetched: None,
                error_message: None,
                is_loading: false,
            },
        }
    }

    /// A press let go on `view`; `down` is when it began.
    fn clicked(&self, click: &Click, view: &NSView, down: f64) {
        let mtm = self.mtm();
        match click {
            Click::Usage => self.toggle_popover(Which::Usage, view, down, || {
                Retained::into_super(usage_popover_content(mtm, self, &self.snapshot()))
            }),
            Click::Info => self.toggle_popover(Which::Info, view, down, || {
                Retained::into_super(info_popover_content(mtm, self, &InfoInputs::read(&self.snapshot())))
            }),
            // `terminalService.launchClaudeInProjects()`.
            Click::Launch => self.launch_in_projects(false),
            // `screenCoverService.cover()`.
            Click::Cover => super::cover::cover(),
            Click::Resume(s) => self.resume((**s).clone()),
            Click::Section(b) => self.folded(|ui| {
                if !ui.collapsed.remove(b) {
                    ui.collapsed.insert(*b);
                }
            }),
            Click::ShowAll(b) => self.folded(|ui| {
                if !ui.show_all.remove(b) {
                    ui.show_all.insert(*b);
                }
            }),
            Click::RefreshUsage => {
                if let Some(usage) = self.usage() {
                    usage.refresh_now();
                }
            }
            // `deleteCookie()` then `cookieDidChange()`.
            Click::RemoveCookie => {
                if let Some(usage) = self.usage() {
                    usage.set_cookie("");
                }
            }
            Click::GitHub => {
                use crate::terminal::Workspace;
                crate::platform::workspace::AppKitWorkspace.open(info::GITHUB_URL);
            }
        }
    }

    fn usage(&self) -> Option<Arc<PlatformUsage>> {
        self.ivars().services.borrow().as_ref().and_then(|s| s.usage.clone())
    }

    fn launch_in_projects(&self, on_this_mac: bool) {
        let fx = self.ivars().services.borrow().as_ref().map(|s| s.launch.clone());
        if let Some(fx) = fx {
            launch::launch_claude_in_projects(fx, on_this_mac);
        }
    }

    fn select(&self, tab: FixedTab) {
        if !crate::header::tabs::shows_anew(self.ivars().active.get(), tab) {
            return;
        }
        self.ivars().active.set(tab);
        self.restyle_tab_slots();
        self.show_body();
    }

    fn restyle_tab_slots(&self) {
        let active = self.ivars().active.get();
        for (tab, slot, button) in self.ivars().tab_slots.borrow().iter() {
            let on = *tab == active;
            let fill = if on {
                NSColor::controlAccentColor().faded(tabs::ACTIVE_FILL_OPACITY)
            } else {
                NSColor::clearColor()
            };
            slot.setFillColor(&fill);
            // The asset is dimmed, not tinted (`opacity(active ? 1.0 :
            // 0.55)`); a symbol, the asset's fallback among them, is tinted.
            let is_asset = button.image().is_some_and(|i| !i.isTemplate());
            if is_asset {
                button.setAlphaValue(if on { 1.0 } else { tabs::INACTIVE_ASSET_OPACITY });
            } else {
                let color = if on { NSColor::labelColor() } else { NSColor::secondaryLabelColor() };
                button.setContentTintColor(Some(&color));
            }
        }
    }

    fn tab_slot(&self, tab: FixedTab) -> Option<Retained<NSBox>> {
        self.ivars().tab_slots.borrow().iter().find(|(t, _, _)| *t == tab).map(|(_, s, _)| s.clone())
    }

    /// DragGesture's first `onChanged`: `draggingTab = tab`, drawn at 0.6
    /// and above its neighbors (`zIndex(1)`).
    fn begin_drag(&self, tab: FixedTab) {
        let Some(slot) = self.tab_slot(tab) else { return };
        self.ivars().dragging.set(Some((tab, slot.frame().origin)));
        slot.setAlphaValue(tabs::DRAGGING_OPACITY);
        slot.setWantsLayer(true);
        if let Some(layer) = slot.layer() {
            layer.setZPosition(1.0);
        }
    }

    /// `dragOffset = value.translation.width`: the slot follows the
    /// pointer sideways (`offset(x:)`), outside the stack's layout.
    fn drag_to(&self, dx: f64) {
        let Some((tab, origin)) = self.ivars().dragging.get() else { return };
        if let Some(slot) = self.tab_slot(tab) {
            slot.setFrameOrigin(NSPoint::new(origin.x + dx, origin.y));
        }
    }

    /// `onEnded`: the slots moved, rounded; the order rewritten and saved
    /// (`tabOrder`) when it moves, the strip reordered over 0.18 s eased
    /// in and out. As Swift's, `draggingTab = nil` and `dragOffset = 0` sit
    /// outside the `withAnimation`, so the dragged slot drops its offset at
    /// once and only the reorder slides.
    fn end_drag(&self, dx: f64) {
        let Some((tab, origin)) = self.ivars().dragging.take() else { return };
        if let Some(slot) = self.tab_slot(tab) {
            slot.setAlphaValue(1.0);
            if let Some(layer) = slot.layer() {
                layer.setZPosition(0.0);
            }
            slot.setFrameOrigin(origin);
        }
        let slots = tabs::slots_for_drag(dx);
        if slots == 0 {
            return;
        }
        let mut d = UserDefaults::standard();
        let Some(order) = tabs::move_tab(&tabs::ordered_tabs(&d), &tabs::hidden_tabs(&d), tab, slots) else { return };
        tabs::set_order(&mut d, &order);
        self.reorder_tab_strip();
    }

    /// The strip's slots put in the saved order, the move animated
    /// (`withAnimation(.easeInOut(duration: 0.18))`).
    fn reorder_tab_strip(&self) {
        let visible = current_tabs();
        let Some(strip) = self.ivars().tab_slots.borrow().first().and_then(|(_, s, _)| unsafe { s.superview() }) else { return };
        let Some(strip) = strip.downcast::<NSStackView>().ok() else { return };
        let mut slots = std::mem::take(&mut *self.ivars().tab_slots.borrow_mut());
        slots.sort_by_key(|(t, _, _)| visible.iter().position(|v| v == t).unwrap_or(usize::MAX));
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(tabs::REORDER_ANIMATION);
        ctx.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseInEaseOut })));
        ctx.setAllowsImplicitAnimation(true);
        for (i, (_, slot, _)) in slots.iter().enumerate() {
            strip.removeArrangedSubview(slot);
            strip.insertArrangedSubview_atIndex(slot, i as isize);
        }
        strip.layoutSubtreeIfNeeded();
        NSAnimationContext::endGrouping();
        *self.ivars().tab_slots.borrow_mut() = slots;
    }

    /// The panel's font scale changed: the header row and each tab built
    /// again at it (SwiftUI draws every view again with the new
    /// `fontScale`).
    fn rescaled(&self, root: &NSStackView, scale: f64) {
        let mtm = self.mtm();
        self.ivars().scale.set(scale);
        // Made again at the scale when it is next shown, from its own state.
        *self.ivars().sessions_view.borrow_mut() = None;
        *self.ivars().sessions.borrow_mut() = SessionsViews::default();
        if let Some(old) = root.arrangedSubviews().iter().next() {
            root.removeArrangedSubview(&old);
            old.removeFromSuperview();
            root.insertArrangedSubview_atIndex(&header_bar(mtm, self, &current_tabs(), &self.snapshot()), 0);
        }
        if let Some(b) = self.ivars().bodies.borrow_mut().as_mut() {
            if let Some(v) = super::projects::rescaled(mtm) {
                b.projects = v;
            }
            if let Some(v) = super::today::rescaled(mtm) {
                b.today = v;
            }
            if let Some(v) = super::ask::rescaled(mtm) {
                b.ask = v;
            }
        }
        // The same view at another scale: it has not appeared again.
        self.place_body(false);
    }

    /// The panel's width changed at the same scale: the wrapped text laid
    /// out again at the new width.
    fn reflowed(&self) {
        if self.ivars().active.get() == FixedTab::History {
            self.rebuild_sessions();
        }
    }

    /// The tab strip again, after a tab was hidden or shown.
    fn rebuild_tab_strip(&self) {
        let Some(strip) = self.ivars().tab_slots.borrow().first().and_then(|(_, s, _)| unsafe { s.superview() }) else { return };
        let Some(strip) = strip.downcast::<NSStackView>().ok() else { return };
        // Hiding the tab that is shown leaves it shown, as Swift does.
        fill_tab_strip(self.mtm(), self, &strip, &current_tabs());
    }

    /// The active tab's body in the body container, each time its tab is
    /// shown.
    fn show_body(&self) {
        self.place_body(true);
    }

    /// [`Self::show_body`], running the body's `onAppear` only when it
    /// `appears`.
    fn place_body(&self, appears: bool) {
        let Some(body) = self.ivars().body.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&body);
        let view: Retained<NSView> = match self.ivars().active.get() {
            // Each body's `onAppear`, each time its tab is shown. Only the
            // selftest builds the header without the bodies.
            FixedTab::Vault => match self.ivars().bodies.borrow().as_ref().map(|b| b.projects.clone()) {
                Some(v) => {
                    if appears {
                        super::projects::appeared();
                    }
                    v
                }
                None => NSView::new(mtm),
            },
            FixedTab::History => {
                if appears {
                    self.sessions_appear();
                }
                let v = self.sessions_view();
                Retained::into_super(v)
            }
            FixedTab::Today => match self.ivars().bodies.borrow().as_ref().map(|b| b.today.clone()) {
                Some(v) => {
                    if appears {
                        super::today::appeared();
                    }
                    v
                }
                None => NSView::new(mtm),
            },
            FixedTab::Ask => match self.ivars().bodies.borrow().as_ref().map(|b| b.ask.clone()) {
                Some(v) => {
                    if appears {
                        super::ask::appeared();
                    }
                    v
                }
                None => NSView::new(mtm),
            },
        };
        add(&body, &view);
    }

    /// SessionHistoryView, made once; its list is rebuilt on each change.
    fn sessions_view(&self) -> Retained<NSStackView> {
        if let Some(v) = self.ivars().sessions_view.borrow().clone() {
            self.rebuild_sessions();
            return v;
        }
        let v = stack(self.mtm(), true, 0.0);
        v.setAlignment(NSLayoutAttribute::Width);
        *self.ivars().sessions_view.borrow_mut() = Some(v.clone());
        self.rebuild_sessions();
        v
    }

    fn history_state(&self) -> Option<crate::sessions::refresh::HistoryState> {
        self.ivars().services.borrow().as_ref().and_then(|s| s.history.as_ref().map(|h| h.state()))
    }

    /// The Sessions tab is shown: Swift makes a new view, with no search,
    /// every section open and at the top, whose `onAppear` scans the history.
    fn sessions_appear(&self) {
        let iv = self.ivars();
        let searched = {
            let mut ui = iv.ui.borrow_mut();
            let searched = !ui.search_text.is_empty();
            // A search still waiting out its debounce is overtaken.
            let search_generation = ui.search_generation + 1;
            *ui = SessionsUi { search_generation, ..SessionsUi::default() };
            searched
        };
        if let Some(f) = iv.search_field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(""));
        }
        let scroll = iv.sessions.borrow().column.as_ref().and_then(|c| c.enclosingScrollView());
        if let Some(s) = scroll {
            scroll_to(&s, 0.0);
        }
        iv.filing.borrow_mut().signature = None;
        let history = iv.services.borrow().as_ref().filter(|s| !s.read_only).and_then(|s| s.history.clone());
        if let Some(h) = history {
            std::thread::spawn(move || {
                if searched {
                    h.search("");
                }
                h.refresh();
            });
        }
    }

    /// `.task(id: filingSignature)`: every session filed (its claim, then the
    /// index's directories, then its start directory) when an input changed,
    /// off the main thread, and the list drawn again with the projects' names.
    fn file_sessions(&self, state: &crate::sessions::refresh::HistoryState, projects: &Arc<Mutex<VaultProjectService>>, home: &str) {
        let mut filing = self.ivars().filing.borrow_mut();
        if filing.running {
            return;
        }
        let signature = st::filing_signature(
            state.sessions.len(),
            state.tallies.generation,
            crate::sessions::filing::claims_signature(home),
            projects.lock().unwrap_or_else(|e| e.into_inner()).filing_generation(),
        );
        if filing.signature == Some(signature) {
            return;
        }
        *filing = Filing { signature: Some(signature), running: true };
        let sessions = crate::projects::filing::history_to_file(&state.sessions);
        let (projects, counts, home) = (projects.clone(), state.tallies.counts.clone(), home.to_string());
        std::thread::spawn(move || {
            VaultProjectService::prime_filing_shared(&projects, sessions, counts, &home);
            main_thread::post(Box::new(|| {
                with_header(|t| {
                    t.ivars().filing.borrow_mut().running = false;
                    t.sessions_changed();
                });
            }));
        });
    }

    /// The Sessions tab follows a change of what it shows, when it is the one
    /// shown; while a control is pressed or a menu open, the redraw waits.
    fn sessions_changed(&self) {
        if self.ivars().active.get() != FixedTab::History {
            return;
        }
        let window = self.ivars().sessions_view.borrow().as_ref().and_then(|v| v.window());
        if !window.is_some_and(|w| super::projects::control_in_use(&w)) {
            return self.rebuild_sessions();
        }
        if !self.ivars().held.replace(true) {
            main_thread::post_after(
                HELD_RETRY_SECONDS,
                Box::new(|| {
                    with_header(|t| {
                        t.ivars().held.set(false);
                        t.sessions_changed();
                    });
                }),
            );
        }
    }

    /// The tab body for the history's state now. Views that show what they
    /// showed stay where they are, and the scroll with them.
    fn rebuild_sessions(&self) {
        let Some(view) = self.ivars().sessions_view.borrow().clone() else { return };
        let mtm = self.mtm();
        let scale = self.ivars().scale.get();
        let state = self.history_state().unwrap_or_default();
        let home = crate::procs::home_dir();
        let projects = self.ivars().services.borrow().as_ref().map(|s| s.projects.clone());
        let search_text = self.ivars().ui.borrow().search_text.clone();
        if let Some(p) = &projects {
            self.file_sessions(&state, p, &home);
        }
        let rows = {
            let guard = projects.as_ref().map(|p| p.lock().unwrap_or_else(|e| e.into_inner()));
            // None while the session is not filed yet.
            let folder_for = |id: &str, cwd: &str| {
                let g = guard.as_ref()?;
                g.tab_project(Some(id), cwd).map(|_| g.folder_for_session(Some(id), cwd))
            };
            st::history_rows(&state.sessions, &search_text, &state.search_results, &home, &folder_for)
        };
        let now = crate::vault::now();
        let secs = st::sections(rows, now, Zone::Local);
        let no_matches = match st::body(state.is_loading, state.sessions.len(), secs.len()) {
            b @ (Body::Loading | Body::Empty) => {
                let shown = if b == Body::Loading { Shown::Loading } else { Shown::Empty };
                if self.ivars().sessions.borrow().shown != Some(shown) {
                    // The search bar goes with the list.
                    *self.ivars().sessions.borrow_mut() = SessionsViews { shown: Some(shown), ..Default::default() };
                    clear(&view);
                    add(&view, &empty_body(mtm, b == Body::Loading, scale));
                }
                return;
            }
            Body::List { no_matches } => no_matches,
        };
        let list = self.ivars().sessions.borrow().list.clone();
        let list = list.unwrap_or_else(|| {
            clear(&view);
            let (bar, field, extras) = search_bar(mtm, self, scale);
            field.setStringValue(&NSString::from_str(&search_text));
            *self.ivars().search_field.borrow_mut() = Some(field);
            *self.ivars().search_extras.borrow_mut() = Some(extras);
            add(&view, &bar);
            add(&view, &rule(mtm, 0.3));
            let list = stack(mtm, true, 0.0);
            list.setAlignment(NSLayoutAttribute::Width);
            add(&view, &list);
            *self.ivars().sessions.borrow_mut() = SessionsViews { list: Some(list.clone()), ..Default::default() };
            list
        });
        self.refresh_search_extras(state.is_searching, !search_text.is_empty());
        if no_matches {
            if self.ivars().sessions.borrow().shown != Some(Shown::NoMatches) {
                {
                    let mut s = self.ivars().sessions.borrow_mut();
                    s.shown = Some(Shown::NoMatches);
                    s.column = None;
                    s.drawn.clear();
                }
                clear(&list);
                add(&list, &centered(mtm, &label(mtm, st::NO_MATCHES_TEXT, &app_font(AppFont::Small, scale), &NSColor::secondaryLabelColor())));
            }
            return;
        }
        let items = {
            let ui = self.ivars().ui.borrow();
            st::items(&secs, &state.search_results, &ui.collapsed, &ui.show_all, &ui.feedback, now, snippet_width(scale))
        };
        if self.ivars().sessions.borrow().column.is_none() {
            let column = sessions_column(mtm);
            clear(&list);
            add(&list, &scrolling(mtm, &column));
            let mut s = self.ivars().sessions.borrow_mut();
            s.shown = Some(Shown::List);
            s.column = Some(column);
        }
        self.fill_column(items);
    }

    /// The column's views for `items`, top to bottom: each that shows what it
    /// showed is kept, the others are made, and the list stays where it was
    /// scrolled to.
    fn fill_column(&self, items: Vec<Item>) {
        let (column, old) = {
            let mut s = self.ivars().sessions.borrow_mut();
            let Some(column) = s.column.clone() else { return };
            if s.drawn.len() == items.len() && s.drawn.iter().zip(&items).all(|(d, i)| d.0 == *i) {
                return;
            }
            (column, std::mem::take(&mut s.drawn))
        };
        let (mtm, scale) = (self.mtm(), self.ivars().scale.get());
        let scroll = column.enclosingScrollView();
        let at = scroll.as_ref().map_or(0.0, |s| s.contentView().bounds().origin.y);
        let mut old: HashMap<String, (Item, Placed)> = old.into_iter().map(|d| (d.1.key.clone(), d)).collect();
        let drawn: Vec<(Item, Placed)> = items
            .into_iter()
            .map(|item| {
                let key = item.key();
                match old.remove(&key) {
                    Some(d) if d.0 == item => d,
                    gone => {
                        if let Some((_, p)) = gone {
                            take_out(&column, &p.view);
                        }
                        let view = item_view(mtm, self, &item, scale);
                        add(&column, &view);
                        (item, Placed { key, view })
                    }
                }
            })
            .collect();
        for (_, p) in old.into_values() {
            take_out(&column, &p.view);
        }
        // A view made now was put at the end; each goes to its place.
        let mut order = column.arrangedSubviews().to_vec();
        for (i, (_, p)) in drawn.iter().enumerate() {
            let is_it = |v: &Retained<NSView>| std::ptr::eq(&**v, &*p.view);
            if order.get(i).is_some_and(is_it) {
                continue;
            }
            if let Some(from) = order.iter().position(is_it) {
                let v = order.remove(from);
                order.insert(i, v);
            }
            column.removeArrangedSubview(&p.view);
            column.insertArrangedSubview_atIndex(&p.view, i as isize);
        }
        self.ivars().sessions.borrow_mut().drawn = drawn;
        if let Some(s) = scroll.filter(|_| at > 0.0) {
            s.layoutSubtreeIfNeeded();
            scroll_to(&s, at);
        }
    }

    /// `withAnimation(.easeInOut(duration: 0.15))` around a section folded or
    /// shown whole.
    fn folded(&self, change: impl FnOnce(&mut SessionsUi)) {
        change(&mut self.ivars().ui.borrow_mut());
        self.slid(|| self.rebuild_sessions());
    }

    /// `redraw`, then the rows moved from where they stood.
    fn slid(&self, redraw: impl FnOnce()) {
        let placed = || self.ivars().sessions.borrow().drawn.iter().map(|d| d.1.clone()).collect::<Vec<_>>();
        let Some(column) = self.ivars().sessions.borrow().column.clone() else { return redraw() };
        let before = standing(&column, &placed());
        redraw();
        slide(self.mtm(), &column, before, &placed(), st::SECTION_ANIMATION);
    }

    /// The spinner while searching and the clear button while there is text.
    fn refresh_search_extras(&self, searching: bool, has_text: bool) {
        let Some(extras) = self.ivars().search_extras.borrow().clone() else { return };
        if self.ivars().sessions.borrow_mut().extras.replace((searching, has_text)) == Some((searching, has_text)) {
            return;
        }
        let mtm = self.mtm();
        clear(&extras);
        // An empty one would hold the field off the edge by its spacing.
        extras.setHidden(!searching && !has_text);
        if searching {
            // `.scaleEffect(0.5).frame(width: 12, height: 12)`.
            let frame = NSView::new(mtm);
            pin_size(&frame, NSSize::new(12.0, 12.0));
            let s = spinner(mtm);
            s.setFrame(NSRect::new(NSPoint::new(-2.0, -2.0), NSSize::new(16.0, 16.0)));
            frame.addSubview(&s);
            add(&extras, &frame);
        }
        if has_text {
            let b = symbol_button(mtm, "xmark.circle.fill", 11.0 * self.ivars().scale.get(), &NSColor::secondaryLabelColor(), self.any(), sel!(clearSearch:));
            super::hud_tip::hud_tip(mtm, &b, st::CLEAR_SEARCH_TIP);
            add(&extras, &b);
        }
    }

    fn search_changed(&self) {
        let text = self.ivars().search_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
        let generation = {
            let mut ui = self.ivars().ui.borrow_mut();
            ui.search_text = text.clone();
            ui.search_generation += 1;
            ui.search_generation
        };
        let history = self.ivars().services.borrow().as_ref().and_then(|s| s.history.clone());
        match st::search_step(&text) {
            st::SearchStep::ClearNow => {
                if let Some(h) = history {
                    std::thread::spawn(move || h.search(""));
                }
            }
            st::SearchStep::AfterDebounce(q) => {
                main_thread::post_after(
                    st::SEARCH_DEBOUNCE,
                    Box::new(move || {
                        let current = with_header(|t| t.ivars().ui.borrow().search_generation).unwrap_or(0);
                        if current != generation {
                            return;
                        }
                        if let Some(h) = history {
                            std::thread::spawn(move || h.search(&q));
                        }
                    }),
                );
            }
        }
        self.rebuild_sessions();
    }

    /// SessionDetailRow's `resume()`.
    fn resume(&self, session: SessionInfo) {
        let Some((fx, gate_live)) = self.ivars().services.borrow().as_ref().map(|s| (s.launch.clone(), s.gate_live.clone())) else { return };
        let project = st::resume_project_name(&session);
        match session.host {
            SessionHost::Mac => {
                let dir = ClaudeSessionRecords::dir(&fx.home());
                let live = ClaudeSessionRecords::read_live(std::path::Path::new(&dir), &ClaudeSessionRecords::is_running);
                match st::mac_resume_check(&session.id, &live) {
                    ResumeCheck::Refuse(m) => self.feedback(&session.id, m),
                    ResumeCheck::Launch => self.launch_resume(fx, &session, &project),
                }
            }
            SessionHost::IMac => {
                // It stays until the gate answers.
                self.say(&session.id, st::CHECKING_IMAC);
                std::thread::spawn(move || {
                    let live = gate_live.fetch(SessionHost::IMac);
                    main_thread::post(Box::new(move || {
                        with_header(|t| match st::imac_resume_check(&project, &session.id, live.as_deref()) {
                            ResumeCheck::Refuse(m) => t.feedback(&session.id, m),
                            ResumeCheck::Launch => t.launch_resume(fx, &session, &project),
                        });
                    }));
                });
            }
        }
    }

    fn launch_resume(&self, fx: Arc<dyn LaunchEffects>, session: &SessionInfo, project: &str) {
        let mut r = LaunchRequest::new(project, &session.project_path);
        r.resume = Some(session.id.clone());
        r.host = session.host;
        let opened = launch::launch_claude_session(fx, r);
        self.feedback(&session.id, st::launch_feedback(opened));
    }

    /// The row's feedback, until another.
    fn say(&self, id: &str, text: &str) {
        self.ivars().ui.borrow_mut().feedback.insert(id.to_string(), text.to_string());
        self.sessions_changed();
    }

    /// The row's feedback for three seconds.
    fn feedback(&self, id: &str, text: &str) {
        self.say(id, text);
        let id = id.to_string();
        let shown = text.to_string();
        main_thread::post_after(
            st::FEEDBACK_SECONDS,
            Box::new(move || {
                with_header(|t| {
                    let gone = {
                        let mut ui = t.ivars().ui.borrow_mut();
                        // A later feedback keeps its own three seconds.
                        if ui.feedback.get(&id) == Some(&shown) {
                            ui.feedback.remove(&id);
                            true
                        } else {
                            false
                        }
                    };
                    if gone {
                        t.sessions_changed();
                    }
                });
            }),
        );
    }

    fn refresh_meter(&self) {
        let Some(meter) = self.ivars().meter.borrow().clone() else { return };
        fill_meter(self.mtm(), &meter, &self.snapshot(), self.ivars().scale.get());
    }

    /// `showPopover.toggle()`: the popover under `anchor` shown, or closed.
    fn toggle_popover(&self, which: Which, anchor: &NSView, down: f64, content: impl FnOnce() -> Retained<NSView>) {
        let open = self.ivars().popover.borrow().as_ref().filter(|(_, p)| p.isShown()).map(|(w, _)| *w);
        match popover::press(which, open, self.ivars().closed.get(), down) {
            Press::Stay => return,
            Press::Close => return self.close_popover(),
            Press::Open => self.close_popover(),
        }
        let content = content();
        let mtm = self.mtm();
        let vc = NSViewController::new(mtm);
        vc.setView(&content);
        let p = NSPopover::new(mtm);
        p.setBehavior(NSPopoverBehavior::Transient);
        p.setContentViewController(Some(&vc));
        p.setContentSize(content.fittingSize());
        p.setDelegate(Some(ProtocolObject::from_ref(self)));
        // Below its button, whichever way up the button's view is.
        let below = if anchor.isFlipped() { NSRectEdge::MaxY } else { NSRectEdge::MinY };
        p.showRelativeToRect_ofView_preferredEdge(anchor.bounds(), anchor, below);
        *self.ivars().popover.borrow_mut() = Some((which, p));
    }

    fn close_popover(&self) {
        let open = self.ivars().popover.borrow().as_ref().map(|(_, p)| p.clone());
        if let Some(p) = open {
            unsafe { p.performClose(None) };
        }
    }

    /// The open popover closes, by its button or by a click elsewhere.
    fn popover_closes(&self) {
        let iv = self.ivars();
        let Some((which, _)) = iv.popover.borrow_mut().take() else { return };
        iv.closed.set(Some((which, uptime())));
        *iv.cookie_field.borrow_mut() = None;
        *iv.usage_column.borrow_mut() = None;
        *iv.info_views.borrow_mut() = None;
    }

    /// The open popover as large as what it says now.
    fn fit_popover(&self) {
        let open = self.ivars().popover.borrow().as_ref().map(|(_, p)| p.clone());
        let Some(p) = open else { return };
        if let Some(view) = p.contentViewController().map(|vc| vc.view()) {
            view.layoutSubtreeIfNeeded();
            p.setContentSize(view.fittingSize());
        }
    }

    /// `@EnvironmentObject server`: the open popover's row redrawn from the
    /// server's state now, and the popover resized to fit its status line.
    fn refresh_server_row(&self) {
        let Some(views) = self.ivars().info_views.borrow().clone() else { return };
        fill_server_row(&views.server, &super::remote_server::state());
        self.fit_popover();
    }

    /// `@EnvironmentObject usageService`: the open popover follows the
    /// service, the usage popover whole and the info popover's cookie row when
    /// a cookie came or went (else what is being typed there stays).
    fn refresh_popover(&self) {
        let mtm = self.mtm();
        let snapshot = self.snapshot();
        let column = self.ivars().usage_column.borrow().clone();
        if let Some(column) = column {
            fill_usage_popover(mtm, &column, &snapshot);
            self.fit_popover();
        }
        let info = self.ivars().info_views.borrow().clone();
        if let Some(v) = info.filter(|v| v.has_cookie != snapshot.has_cookie) {
            fill_cookie_section(mtm, self, &v.cookie, snapshot.has_cookie);
            *self.ivars().info_views.borrow_mut() = Some(InfoViews { has_cookie: snapshot.has_cookie, ..v });
            self.fit_popover();
        }
    }

    /// The cookie row's Save follows the field.
    fn refresh_popover_controls(&self) {
        let Some(field) = self.ivars().cookie_field.borrow().clone() else { return };
        let enabled = matches!(info::cookie_row(false, &field.stringValue().to_string()), CookieRow::Entry { save_enabled: true });
        if let Some(save) = unsafe { field.superview() }.and_then(|s| s.viewWithTag(COOKIE_SAVE_TAG)) {
            if let Ok(b) = save.downcast::<NSButton>() {
                dress_save(&b, enabled);
            }
        }
    }
}

const COOKIE_SAVE_TAG: isize = 7001;

/// Now, on the clock an event's time is read from.
fn uptime() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// A view gone from a column, with what held it there.
fn take_out(column: &NSStackView, view: &NSView) {
    column.removeArrangedSubview(view);
    view.removeFromSuperview();
}

thread_local! {
    static HEADER: RefCell<Option<Retained<HeaderTarget>>> = const { RefCell::new(None) };
    /// The panel's font scale and width now. Swift starts the scale at 1
    /// (`@State fontScale = 1.0`) until the first geometry change.
    static PANEL: Cell<(f64, f64)> = const { Cell::new((1.0, crate::header::scale::REFERENCE_WIDTH)) };
    /// The panel content's root, the frame change observer on it, and
    /// whether a resize is already posted for this turn of the run loop.
    static ROOT: RefCell<Option<Retained<NSStackView>>> = const { RefCell::new(None) };
    static RESIZE_OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
    static RESIZE_POSTED: Cell<bool> = const { Cell::new(false) };
}

/// The panel's font scale now (`@Environment(\.fontScale)`).
pub(super) fn panel_scale() -> f64 {
    PANEL.with(|p| p.get().0)
}

/// The panel's width now, at which the tabs wrap their text.
pub(super) fn panel_width() -> f64 {
    PANEL.with(|p| p.get().1)
}

/// `onGeometryChange(for: width)`: the root's frame changed. The views are
/// rebuilt once a turn of the run loop, after AppKit's layout, never during
/// it: at a new scale everything, at a new width only the wrapped text.
fn root_frame_changed(mtm: MainThreadMarker) {
    if RESIZE_POSTED.with(|p| p.replace(true)) {
        return;
    }
    main_thread::post_local(mtm, move || {
        RESIZE_POSTED.with(|p| p.set(false));
        let Some(root) = ROOT.with(|r| r.borrow().clone()) else { return };
        let width = root.frame().size.width;
        let (scale, old_width) = PANEL.with(|p| p.get());
        let r = crate::header::scale::resized(scale, old_width, width);
        if !r.reflow && r.scale.is_none() {
            return;
        }
        PANEL.with(|p| p.set((r.scale.unwrap_or(scale), width)));
        let place = Place::of(&root);
        match r.scale {
            Some(k) => {
                super::hud_tip::set_scale(k);
                with_header(|t| t.rescaled(&root, k));
            }
            None => {
                with_header(|t| t.reflowed());
            }
        }
        place.restore(&root);
    });
}

fn with_header<R>(f: impl FnOnce(&HeaderTarget) -> R) -> Option<R> {
    let t = HEADER.with(|h| h.borrow().clone())?;
    Some(f(&t))
}

/// `tab` shown, as a click on it shows it.
pub(super) fn show_tab(tab: FixedTab) {
    with_header(|t| t.select(tab));
}

/// The usage popover's and the info popover's contents for the panel's
/// header as it is now, neither shown. The Remote Control row reads only
/// whether its launchd agent is installed: whether it runs is launchctl's to
/// say, which a run that only reads does not call.
pub(super) fn popover_contents(mtm: MainThreadMarker) -> Option<(Retained<NSView>, Retained<NSView>)> {
    with_header(|t| {
        let snapshot = t.snapshot();
        let mut inputs = InfoInputs::read(&snapshot);
        inputs.server.is_enabled = crate::system::remote_control::plist_path(&crate::procs::home_dir()).exists();
        let usage = usage_popover_content(mtm, t, &snapshot);
        let info = info_popover_content(mtm, t, &inputs);
        (Retained::into_super(usage), Retained::into_super(info))
    })
}

/// The session history or the vault's projects changed (any thread): the
/// Sessions tab follows, once for the changes of one turn.
pub fn history_changed() {
    static POSTED: AtomicBool = AtomicBool::new(false);
    if POSTED.swap(true, Ordering::SeqCst) {
        return;
    }
    main_thread::post(Box::new(|| {
        POSTED.store(false, Ordering::SeqCst);
        with_header(|t| t.sessions_changed());
    }));
}

/// The usage service changed (any thread): the meter and an open popover
/// follow.
pub fn usage_changed() {
    main_thread::post(Box::new(|| {
        with_header(|t| {
            t.refresh_meter();
            t.refresh_popover();
        });
    }));
}

fn current_tabs() -> Vec<FixedTab> {
    let d = UserDefaults::standard();
    tabs::visible_tabs(&tabs::ordered_tabs(&d), &tabs::hidden_tabs(&d))
}

// MARK: - The header row

define_class!(
    // The header row, which is also Swift's `WindowDragArea` behind it: a
    // press that no control in front takes moves the panel, and a double
    // click zooms it ([`crate::header::drag_area`]).
    #[unsafe(super(NSStackView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudHeaderRow"]
    pub(super) struct HeaderRow;

    impl HeaderRow {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let Some(window) = self.window() else { return };
            match crate::header::drag_area::press(event.clickCount()) {
                crate::header::drag_area::Press::Zoom => window.performZoom(None),
                crate::header::drag_area::Press::Drag => window.performWindowDragWithEvent(event),
            }
        }

        /// The view hit when it or a view above it up to the row takes the
        /// press; otherwise the row, as the drag area behind.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.map(|hit| self.press_target(hit))
        }
    }
);

impl HeaderRow {
    /// The view hit, or the row when nothing between them takes the press.
    fn press_target(&self, hit: Retained<NSView>) -> Retained<NSView> {
        let me: &NSView = self.as_ref();
        let mut chain = vec![];
        let mut at = Some(hit.clone());
        while let Some(v) = at {
            if std::ptr::eq(&*v, me) {
                break;
            }
            chain.push(crate::header::drag_area::HitView {
                is_control: v.isKindOfClass(objc2_app_kit::NSControl::class()),
                is_pressed: v.isKindOfClass(TabPressView::class()) || v.isKindOfClass(PressRow::class()),
            });
            at = unsafe { v.superview() };
        }
        if crate::header::drag_area::moves_window(&chain) {
            me.retain()
        } else {
            hit
        }
    }

    /// A horizontal stack, as [`stack`] makes one.
    pub(super) fn new(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
        let this: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let s: Retained<NSStackView> = Retained::into_super(this);
        s.setOrientation(objc2_app_kit::NSUserInterfaceLayoutOrientation::Horizontal);
        s.setAlignment(NSLayoutAttribute::CenterY);
        s.setSpacing(spacing);
        s
    }
}

/// What a click on a [`PressRow`] does.
#[derive(Clone)]
enum Click {
    Usage,
    Info,
    Launch,
    Cover,
    Section(RecencyBucket),
    ShowAll(RecencyBucket),
    Resume(Box<SessionInfo>),
    RefreshUsage,
    RemoveCookie,
    GitHub,
}

define_class!(
    // A SwiftUI button of the header, the Sessions tab or a popover: a row
    // whose views only draw. A click is a press let go on it, the first one
    // too, and VoiceOver's press does the same.
    #[unsafe(super(NSStackView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudHeaderPressRow"]
    #[ivars = Click]
    struct PressRow;

    impl PressRow {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            let me: &NSView = self.as_ref();
            hit.map(|_| me.retain())
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            // A section's header has a tap, not a button's look.
            let opacity = if matches!(self.ivars(), Click::Section(_)) { 1.0 } else { PRESSED_OPACITY };
            let (click, down) = (self.ivars().clone(), event.timestamp());
            let me: Retained<NSView> = AsRef::<NSView>::as_ref(self).retain();
            if held(&me, opacity) {
                with_header(|t| t.clicked(&click, &me, down));
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            let click = self.ivars().clone();
            let me: Retained<NSView> = AsRef::<NSView>::as_ref(self).retain();
            main_thread::post_local(self.mtm(), move || {
                with_header(|t| t.clicked(&click, &me, uptime()));
            });
            true
        }
    }
);

impl PressRow {
    fn new(mtm: MainThreadMarker, click: Click, spacing: f64, name: &str) -> Retained<NSStackView> {
        let this = Self::alloc(mtm).set_ivars(click);
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let s: Retained<NSStackView> = Retained::into_super(this);
        s.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        s.setAlignment(NSLayoutAttribute::CenterY);
        s.setSpacing(spacing);
        s.setDistribution(NSStackViewDistribution::Fill);
        s.setAccessibilityElement(true);
        s.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
        s.setAccessibilityLabel(Some(&NSString::from_str(name)));
        s
    }
}

define_class!(
    // A tab slot's press: TabBar's `onTapGesture` and its
    // `DragGesture(minimumDistance: 6)`, laid over the slot's icon. A press
    // that moves 6 points is a drag that reorders; one that does not is a
    // tap that switches the tab. Swift's tabs are not buttons for the same
    // reason (a button's press competed with the drag), so this view takes
    // the press and the icon under it only draws.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudTabPressView"]
    #[ivars = Cell<FixedTab>]
    struct TabPressView;

    impl TabPressView {
        /// The HUD panel does not take focus before a click (it is a
        /// non-activating panel), and a SwiftUI gesture acts on the first.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, down: &NSEvent) {
            self.track(down);
        }
    }
);

impl TabPressView {
    fn new(mtm: MainThreadMarker, tab: FixedTab) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(tab));
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// The press followed until the button is let go, in the window's
    /// coordinates (a drag's translation, as DragGesture's).
    fn track(&self, down: &NSEvent) {
        let Some(window) = self.window() else { return };
        let tab = self.ivars().get();
        let start = down.locationInWindow();
        let mut dragging = false;
        loop {
            let Some(e) = window.nextEventMatchingMask(NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp) else {
                break;
            };
            let p = e.locationInWindow();
            let (dx, dy) = (p.x - start.x, p.y - start.y);
            if e.r#type() == NSEventType::LeftMouseUp {
                if dragging {
                    with_header(|t| t.end_drag(dx));
                } else {
                    with_header(|t| t.select(tab));
                }
                break;
            }
            if !dragging && tabs::is_drag(dx, dy) {
                dragging = true;
                with_header(|t| t.begin_drag(tab));
            }
            if dragging {
                with_header(|t| t.drag_to(dx));
            }
        }
    }
}

/// The press view laid over a slot's icon, filling it.
fn press_over(mtm: MainThreadMarker, button: &NSButton, tab: FixedTab) -> Retained<TabPressView> {
    let press = TabPressView::new(mtm, tab);
    press.setFrame(button.bounds());
    press.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    button.addSubview(&press);
    press
}

/// TabBar: a slot per visible tab, 28 by 24, the active one on the accent
/// color at 0.12. A tap switches tabs and a sideways drag of 6 points or
/// more reorders them ([`TabPressView`]). Projects wears the
/// LoupeLogo asset, 15 points times the font scale, from the bundle's
/// Resources (slice B1); outside a bundle its slot shows its SF symbol.
fn fill_tab_strip(mtm: MainThreadMarker, target: &HeaderTarget, strip: &NSStackView, visible: &[FixedTab]) {
    clear(strip);
    let scale = target.ivars().scale.get();
    let mut slots = vec![];
    for tab in visible {
        let slot = custom_box(mtm, Tint::Clear, None, 0.0, tabs::SLOT_CORNER_RADIUS);
        let logo = tab.asset_icon().and_then(crate::assets::asset).and_then(super::bundle_image);
        let b = match logo {
            // `Image(asset).resizable().scaledToFit().frame(15 * scale)`.
            Some(image) => {
                image.setSize(NSSize::new(tabs::ASSET_ICON_SIZE * scale, tabs::ASSET_ICON_SIZE * scale));
                let b = unsafe { NSButton::buttonWithImage_target_action(&image, Some(target.any()), Some(sel!(tabClicked:)), mtm) };
                b.setBordered(false);
                b
            }
            None => symbol_button(mtm, tab.icon(), AppFont::Caption.size(scale), &NSColor::secondaryLabelColor(), target.any(), sel!(tabClicked:)),
        };
        b.setTag(FixedTab::ALL.iter().position(|t| t == tab).unwrap_or(0) as isize);
        let press = press_over(mtm, &b, *tab);
        super::hud_tip::hud_tip(mtm, &press, tab.help());
        let v: &NSView = &b;
        slot.setContentView(Some(v));
        pin_size(&slot, NSSize::new(SLOT_WIDTH, SLOT_HEIGHT));
        add(strip, &slot);
        slots.push((*tab, slot, b));
    }
    *target.ivars().tab_slots.borrow_mut() = slots;
    target.restyle_tab_slots();
}

/// UsageBadge's label: ten segments, then the warning when stale, padded
/// 4 by 3.
fn fill_meter(mtm: MainThreadMarker, meter: &NSStackView, s: &UsageSnapshot, scale: f64) {
    clear(meter);
    let segments = stack(mtm, false, crate::header::usage::SEGMENT_GAP * scale);
    let filled = s.filled();
    let on = band_color(s.tint());
    let off = NSColor::secondaryLabelColor().faded(crate::header::usage::EMPTY_SEGMENT_OPACITY);
    for i in 0..SEGMENT_COUNT {
        let seg = custom_box(mtm, Tint::Clear, None, 0.0, crate::header::usage::SEGMENT_RADIUS * scale);
        seg.setFillColor(if i < filled { &on } else { &off });
        pin_size(
            &seg,
            NSSize::new(crate::header::usage::SEGMENT_WIDTH * scale, crate::header::usage::SEGMENT_HEIGHT * scale),
        );
        add(&segments, &seg);
    }
    add(meter, &segments);
    if s.shows_warning() {
        if let Some(img) = symbol_image("exclamationmark.triangle.fill", Some(AppFont::Caption.size(scale))) {
            let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            add(meter, &iv);
        }
    }
    meter.setToolTip(Some(&NSString::from_str(&s.tooltip(crate::vault::now()))));
}

/// The header row: tabs (the flexible element), the meter, `>_`, info and
/// lock, 8 apart, padded 14 by 2. Its tooltips are the HUD chip
/// ([`super::hud_tip`]) but the meter's, which is `.help` in Swift; its
/// empty space moves the window ([`HeaderRow`], Swift's WindowDragArea).
fn header_bar(mtm: MainThreadMarker, target: &HeaderTarget, visible: &[FixedTab], snapshot: &UsageSnapshot) -> Retained<NSStackView> {
    let scale = target.ivars().scale.get();
    // `.background(WindowDragArea())`: the row is the drag area.
    let row = HeaderRow::new(mtm, ITEM_SPACING);
    row.setEdgeInsets(NSEdgeInsets { top: 2.0, left: 14.0, bottom: 2.0, right: 14.0 });
    row.setDistribution(NSStackViewDistribution::Fill);

    let strip = stack(mtm, false, 0.0);
    fill_tab_strip(mtm, target, &strip, visible);
    add(&row, &strip);
    add(&row, &spacer(mtm));

    let meter = PressRow::new(mtm, Click::Usage, 5.0, "Usage");
    meter.setEdgeInsets(NSEdgeInsets { top: 3.0, left: 4.0, bottom: 3.0, right: 4.0 });
    fill_meter(mtm, &meter, snapshot, scale);
    *target.ivars().meter.borrow_mut() = Some(meter.clone());
    add(&row, &meter);

    let term = PressRow::new(mtm, Click::Launch, 0.0, "New Claude session");
    add(&term, &label(mtm, ">_", &app_font(AppFont::Code, scale), &NSColor::secondaryLabelColor()));
    super::hud_tip::hud_tip(mtm, &term, launch::NEW_SESSION_TIP);
    let menu = NSMenu::new(mtm);
    for (i, title) in [launch::NEW_ON_IMAC, launch::NEW_ON_MACBOOK].iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(launchOn:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(target.any())) };
        item.setTag(i as isize);
        menu.addItem(&item);
    }
    unsafe { term.setMenu(Some(&menu)) };
    add(&row, &term);

    for (symbol, click, tip) in [("info.circle", Click::Info, launch::INFO_TIP), ("lock.fill", Click::Cover, launch::COVER_TIP)] {
        let b = PressRow::new(mtm, click, 0.0, tip);
        add(&b, &symbol_view(mtm, symbol, AppFont::Small.size(scale), unsafe { NSFontWeightRegular }, &NSColor::secondaryLabelColor()));
        super::hud_tip::hud_tip(mtm, &b, tip);
        add(&row, &b);
    }
    row
}

pub(super) fn centered(mtm: MainThreadMarker, view: &NSView) -> Retained<NSStackView> {
    let s = stack(mtm, true, 0.0);
    s.setAlignment(NSLayoutAttribute::CenterX);
    add(&s, &spacer(mtm));
    add(&s, view);
    add(&s, &spacer(mtm));
    s
}

// MARK: - The Sessions tab

/// "Loading sessions..." under a small spinner, or the clock and "No
/// sessions found".
fn empty_body(mtm: MainThreadMarker, loading: bool, scale: f64) -> Retained<NSStackView> {
    let s = stack(mtm, true, 0.0);
    s.setAlignment(NSLayoutAttribute::CenterX);
    add(&s, &spacer(mtm));
    let small = app_font(AppFont::Small, scale);
    if loading {
        add(&s, &spinner(mtm));
        s.setCustomSpacing_afterView(8.0, &s.arrangedSubviews().to_vec()[1]);
        add(&s, &label(mtm, st::LOADING_TEXT, &small, &NSColor::secondaryLabelColor()));
    } else {
        if let Some(img) = symbol_image(st::EMPTY_SYMBOL, Some(28.0)) {
            let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor().faded(0.5)));
            add(&s, &iv);
            s.setCustomSpacing_afterView(6.0, &iv);
        }
        add(&s, &label(mtm, st::EMPTY_TEXT, &small, &NSColor::secondaryLabelColor()));
    }
    add(&s, &spacer(mtm));
    s
}

/// The search bar: magnifier, the plain field, then the spinner and the
/// clear button, padded 14 by 6 on the text background at 0.3.
fn search_bar(mtm: MainThreadMarker, target: &HeaderTarget, scale: f64) -> (Retained<NSBox>, Retained<NSTextField>, Retained<NSStackView>) {
    let row = stack(mtm, false, 6.0);
    if let Some(img) = symbol_image("magnifyingglass", Some(11.0 * scale)) {
        let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
        iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        add(&row, &iv);
    }
    let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
    field.setPlaceholderString(Some(&NSString::from_str(st::SEARCH_PLACEHOLDER)));
    field.setFont(Some(&app_font(AppFont::Small, scale)));
    field.setBezeled(false);
    field.setBordered(false);
    field.setDrawsBackground(false);
    field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
    unsafe { field.setDelegate(Some(ProtocolObject::from_ref(target))) };
    add(&row, &field);
    let extras = stack(mtm, false, 6.0);
    add(&row, &extras);
    let bar = filled(mtm, &row, &NSColor::textBackgroundColor().faded(0.3), (14.0, 6.0));
    (bar, field, extras)
}

/// `.fixedSize` across: the view is as wide as what it shows.
fn as_wide_as_shown(view: &NSView) {
    let across = NSLayoutConstraintOrientation::Horizontal;
    if let Some(s) = view.downcast_ref::<NSStackView>() {
        s.setHuggingPriority_forOrientation(751.0, across);
        s.arrangedSubviews().iter().for_each(|v| v.setContentHuggingPriority_forOrientation(751.0, across));
    }
    view.setContentHuggingPriority_forOrientation(751.0, across);
    view.setContentCompressionResistancePriority_forOrientation(751.0, across);
}

/// `chip`, cut at its end where the row is too narrow for it.
fn cut_short(chip: &NSBox) {
    for v in chip.subviews().iter() {
        if let Some(l) = v.downcast_ref::<NSTextField>() {
            l.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
            l.setContentCompressionResistancePriority_forOrientation(490.0, NSLayoutConstraintOrientation::Horizontal);
        }
    }
}

/// The list's column, padded 10 sideways.
fn sessions_column(mtm: MainThreadMarker) -> Retained<NSStackView> {
    let column = stack(mtm, true, 0.0);
    column.setAlignment(NSLayoutAttribute::Width);
    column.setEdgeInsets(NSEdgeInsets { top: 0.0, left: 10.0, bottom: 0.0, right: 10.0 });
    column
}

/// Between a row's texts and its button: the `HStack`'s spacing of 6 on each
/// side of a `Spacer()` at its least, 8.
const ROW_GAP: f64 = 20.0;

fn resume_font(scale: f64) -> Retained<NSFont> {
    code(9.0 * scale, Weight::Semibold)
}

/// The width a search snippet wraps at: the panel's, less the column's and
/// the row's padding, the gap and the button.
fn snippet_width(scale: f64) -> f64 {
    beside(">_", &resume_font(scale))
}

/// The width a row's texts have beside `end`.
fn beside(end: &str, font: &NSFont) -> f64 {
    let end = text_piece(end, &NSColor::whiteColor(), font, None).size().width.ceil();
    panel_width() - 2.0 * (10.0 + 4.0) - ROW_GAP - end
}

/// One view of the list.
fn item_view(mtm: MainThreadMarker, target: &HeaderTarget, item: &Item, scale: f64) -> Retained<NSView> {
    match item {
        Item::Header { bucket, title, count, chevron, tip } => {
            Retained::into_super(section_header(mtm, *bucket, title, count.as_deref(), chevron, tip, scale))
        }
        Item::Row(r) => Retained::into_super(detail_row(mtm, target, r, scale)),
        Item::Rule(_) => Retained::into_super(rule(mtm, 0.3)),
        Item::ShowAll { bucket, title } => {
            let b = PressRow::new(mtm, Click::ShowAll(*bucket), 0.0, title);
            add(&b, &label(mtm, title, &sans(11.0 * scale, Weight::Regular), &NSColor::controlAccentColor()));
            as_wide_as_shown(&b);
            let s = stack(mtm, true, 0.0);
            s.setAlignment(NSLayoutAttribute::CenterX);
            s.setEdgeInsets(NSEdgeInsets { top: 4.0, left: 0.0, bottom: 4.0, right: 0.0 });
            add(&s, &b);
            Retained::into_super(s)
        }
    }
}

/// A section's header: chevron, the uppercase title, the count when folded;
/// padded 4 sideways, 10 above and 4 below. Swift's
/// `.contentShape(Rectangle())`, `.onTapGesture` and `.hudTip` sit on the
/// whole row, so the row is the one control: a press or a hover anywhere on
/// it, its empty width included, toggles or tips.
fn section_header(
    mtm: MainThreadMarker,
    bucket: RecencyBucket,
    title: &str,
    count: Option<&str>,
    chevron: &str,
    tip: &str,
    scale: f64,
) -> Retained<NSStackView> {
    let secondary = NSColor::secondaryLabelColor();
    let head = PressRow::new(mtm, Click::Section(bucket), 4.0, bucket.title());
    head.setEdgeInsets(NSEdgeInsets { top: 10.0, left: 4.0, bottom: 4.0, right: 4.0 });
    // Swift tints: chevron `.secondary.opacity(0.5)`, title 0.7, count 0.6.
    add(&head, &symbol_view(mtm, chevron, 9.0 * scale, unsafe { NSFontWeightSemibold }, &secondary.faded(0.5)));
    add(&head, &label(mtm, title, &sans(AppFont::Caption.size(scale), Weight::Semibold), &secondary.faded(0.7)));
    if let Some(c) = count {
        add(&head, &chip(mtm, c, &code(10.0 * scale, Weight::Regular), &secondary.faded(0.6), &secondary.faded(0.1)));
    }
    add(&head, &spacer(mtm));
    super::hud_tip::hud_tip(mtm, &head, tip);
    head
}

/// SessionDetailRow: the worktree chip and preview; the search snippet;
/// the short id, project chip, iMac chip and the age; then the feedback
/// or `>_`. Mac rows have Delete Session on right-click.
///
/// Swift asks for an italic unclaimed chip, which Fira Code has no face for:
/// it draws upright, only dimmer (seen in its pictures, 2026-12-27).
fn detail_row(mtm: MainThreadMarker, target: &HeaderTarget, r: &RowItem, scale: f64) -> Retained<NSStackView> {
    let s = &r.row.session;
    let secondary = NSColor::secondaryLabelColor();
    let row = stack(mtm, false, 6.0);
    row.setEdgeInsets(NSEdgeInsets { top: 5.0, left: 4.0, bottom: 5.0, right: 4.0 });
    row.setDistribution(NSStackViewDistribution::Fill);
    let col = stack(mtm, true, 2.0);
    col.setAlignment(NSLayoutAttribute::Width);
    // It takes what the button leaves.
    col.setHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let top = stack(mtm, false, 4.0);
    top.setDistribution(NSStackViewDistribution::Fill);
    let tiny_code = code(10.0 * scale, Weight::Regular);
    if let Some(wt) = s.worktree_name() {
        let c = chip(mtm, &wt, &tiny_code, &NSColor::systemPurpleColor(), &NSColor::systemPurpleColor().faded(0.15));
        cut_short(&c);
        super::hud_tip::hud_tip(mtm, &c, &st::worktree_tip(&wt));
        add(&top, &c);
    }
    add(&top, &line(mtm, &s.preview, &sans(12.5 * scale, Weight::Regular), &secondary));
    add(&col, &top);
    let said = sans(10.0 * scale, Weight::Regular);
    if let Some((text, width)) = &r.snippet {
        let width = r.feedback.as_ref().map_or(*width, |f| beside(f, &said));
        let f = wrapping(mtm, text, &sans(11.0 * scale, Weight::Regular), &NSColor::controlAccentColor().faded(0.8), width);
        f.setMaximumNumberOfLines(2);
        if let Some(cell) = f.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
        f.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
        add(&col, &f);
    }
    let meta = stack(mtm, false, 4.0);
    add(&meta, &label(mtm, &st::short_id(&s.id), &tiny_code, &secondary.faded(0.5)));
    let project = {
        let op = st::project_chip_opacity(r.row.is_unclaimed);
        chip(mtm, &r.row.project, &tiny_code, &secondary.faded(op), &secondary.faded(0.1))
    };
    cut_short(&project);
    super::hud_tip::hud_tip(mtm, &project, &st::project_tip(&r.row.project, r.row.is_unclaimed));
    add(&meta, &project);
    if s.host == SessionHost::IMac {
        let c = chip(mtm, st::IMAC_CHIP, &tiny_code, &secondary.faded(0.6), &secondary.faded(0.1));
        super::hud_tip::hud_tip(mtm, &c, st::IMAC_CHIP_TIP);
        add(&meta, &c);
    }
    let gap = spacer(mtm);
    gap.widthAnchor().constraintGreaterThanOrEqualToConstant(8.0).setActive(true);
    add(&meta, &gap);
    let age = label(mtm, &r.age, &tiny_code, &secondary.faded(0.5));
    as_wide_as_shown(&age);
    add(&meta, &age);
    add(&col, &meta);
    add(&row, &col);
    row.setCustomSpacing_afterView(ROW_GAP, &col);
    let end: Retained<NSView> = match &r.feedback {
        Some(text) => Retained::into_super(Retained::into_super(label(mtm, text, &said, &NSColor::systemGreenColor()))),
        None => {
            // Swift's white `>_` on a borderless button.
            let b = PressRow::new(mtm, Click::Resume(Box::new(s.clone())), 0.0, "Resume");
            add(&b, &label(mtm, ">_", &resume_font(scale), &NSColor::whiteColor()));
            super::hud_tip::hud_tip(mtm, &b, st::RESUME_TIP);
            Retained::into_super(b)
        }
    };
    as_wide_as_shown(&end);
    add(&row, &end);
    if st::can_delete(s.host) {
        let menu = NSMenu::new(mtm);
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(st::DELETE_TITLE),
                Some(sel!(deleteClicked:)),
                &NSString::from_str(""),
            )
        };
        item.setImage(NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("trash"), None).as_deref());
        unsafe {
            item.setTarget(Some(target.any()));
            item.setRepresentedObject(Some(&NSString::from_str(&s.id)));
        }
        menu.addItem(&item);
        unsafe { row.setMenu(Some(&menu)) };
    }
    row
}

// MARK: - The popovers

/// A popover's column: `width` wide, its padding included.
fn popover_column(mtm: MainThreadMarker, width: f64, padding: f64, spacing: f64) -> Retained<NSStackView> {
    let v = stack(mtm, true, spacing);
    v.setAlignment(NSLayoutAttribute::Width);
    v.setEdgeInsets(NSEdgeInsets { top: padding, left: padding, bottom: padding, right: padding });
    pin_width(&v, width);
    v
}

/// Laid out once, so that `fittingSize` counts wrapped text at the width it
/// is given.
fn settled(v: &NSStackView) {
    v.setFrameSize(v.fittingSize());
    v.layoutSubtreeIfNeeded();
}

/// An `HStack` whose `Spacer()` pushes what follows it to the end.
fn across(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, false, spacing);
    s.setDistribution(NSStackViewDistribution::Fill);
    s
}

/// UsagePopover, 260 wide: "Usage" and the refresh button, then the body.
/// It follows the service while it is open.
fn usage_popover_content(mtm: MainThreadMarker, target: &HeaderTarget, s: &UsageSnapshot) -> Retained<NSStackView> {
    use crate::header::usage::{POPOVER_PADDING, POPOVER_WIDTH};
    let v = popover_column(mtm, POPOVER_WIDTH, POPOVER_PADDING, 12.0);
    // The title's line is a point higher than SwiftUI's, all above its text.
    v.setEdgeInsets(NSEdgeInsets { top: POPOVER_PADDING - 1.0, ..v.edgeInsets() });
    fill_usage_popover(mtm, &v, s);
    settled(&v);
    *target.ivars().usage_column.borrow_mut() = Some(v.clone());
    v
}

fn fill_usage_popover(mtm: MainThreadMarker, v: &NSStackView, s: &UsageSnapshot) {
    use crate::header::usage::{self, POPOVER_PADDING, POPOVER_WIDTH};
    clear(v);
    let width = POPOVER_WIDTH - 2.0 * POPOVER_PADDING;
    let secondary = NSColor::secondaryLabelColor();
    let head = across(mtm, 8.0);
    add(&head, &label(mtm, "Usage", &sans(13.0, Weight::Semibold), &NSColor::labelColor()));
    add(&head, &spacer(mtm));
    if s.is_loading {
        // Swift's button is disabled and shows this.
        add(&head, &spinner(mtm));
    } else {
        // A borderless button's own color is the secondary one.
        let b = PressRow::new(mtm, Click::RefreshUsage, 0.0, "Refresh now");
        let arrow = symbol_view(mtm, "arrow.clockwise", 11.0, unsafe { NSFontWeightRegular }, &secondary);
        // No higher than the title, whose line sets the row's height.
        arrow.setImageScaling(NSImageScaling::ScaleNone);
        arrow.heightAnchor().constraintEqualToConstant(14.0).setActive(true);
        add(&b, &arrow);
        b.setToolTip(Some(&NSString::from_str("Refresh now")));
        add(&head, &b);
    }
    add(v, &head);
    let caption = sans(11.0, Weight::Regular);
    let (warning, rows, overage, updated) = match s.popover(crate::vault::now()) {
        PopoverBody::NoCookie => {
            let none = stack(mtm, true, 6.0);
            add(&none, &label(mtm, usage::NO_COOKIE_TITLE, &caption, &secondary));
            add(&none, &wrapping(mtm, usage::NO_COOKIE_TEXT, &caption, &secondary, width));
            return add(v, &none);
        }
        PopoverBody::Error(e) => return add(v, &wrapping(mtm, &e, &caption, &NSColor::systemRedColor(), width)),
        PopoverBody::Loading => return add(v, &label(mtm, usage::LOADING, &caption, &secondary)),
        PopoverBody::Usage { warning, rows, overage, updated } => (warning, rows, overage, updated),
    };
    let body = stack(mtm, true, 10.0);
    body.setAlignment(NSLayoutAttribute::Width);
    if let Some(w) = warning {
        // The triangle and the text, padded 8 on orange at 0.12.
        let orange = NSColor::systemOrangeColor();
        let said = across(mtm, 5.0);
        said.setAlignment(NSLayoutAttribute::Top);
        let sign = symbol_view(mtm, "exclamationmark.triangle.fill", 10.0, unsafe { NSFontWeightRegular }, &orange);
        as_wide_as_shown(&sign);
        // As high as SwiftUI lays the symbol out.
        sign.setImageScaling(NSImageScaling::ScaleNone);
        sign.heightAnchor().constraintEqualToConstant(13.0).setActive(true);
        let room = width - 2.0 * 8.0 - 5.0 - sign.fittingSize().width;
        add(&said, &sign);
        add(&said, &wrapping(mtm, &w, &sans(10.0, Weight::Regular), &orange, room));
        let banner = custom_box(mtm, Tint::Clear, None, 0.0, 5.0);
        banner.setFillColor(&orange.faded(0.12));
        padded(&banner, &said, 8.0, 8.0);
        add(&body, &banner);
    }
    for r in rows {
        let block = stack(mtm, true, 3.0);
        block.setAlignment(NSLayoutAttribute::Width);
        let top = across(mtm, 8.0);
        add(&top, &label(mtm, &r.label, &caption, &NSColor::labelColor()));
        add(&top, &spacer(mtm));
        add(&top, &label(mtm, &r.percent, &code(11.0, Weight::Medium), &band_color(r.tint)));
        add(&block, &top);
        // The bar: the band's color over the secondary color at 0.2.
        let track = custom_box(mtm, Tint::Secondary(0.2), None, 0.0, 2.0);
        track.heightAnchor().constraintEqualToConstant(4.0).setActive(true);
        let fill = custom_box(mtm, Tint::Clear, None, 0.0, 2.0);
        fill.setFillColor(&band_color(r.tint));
        fill.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width * r.fraction, 4.0)));
        track.addSubview(&fill);
        add(&block, &track);
        add(&block, &label(mtm, &r.reset, &sans(9.0, Weight::Regular), &secondary));
        add(&body, &block);
    }
    if let Some(percent) = overage {
        add(&body, &rule(mtm, 1.0));
        let row = across(mtm, 8.0);
        add(&row, &label(mtm, usage::OVERAGE, &caption, &secondary));
        add(&row, &spacer(mtm));
        match percent {
            Some(p) => add(&row, &label(mtm, &p, &code(11.0, Weight::Regular), &NSColor::labelColor())),
            None => add(&row, &label(mtm, "enabled", &caption, &secondary)),
        }
        add(&body, &row);
    }
    if let Some(u) = updated {
        if let Some(last) = body.arrangedSubviews().lastObject() {
            body.setCustomSpacing_afterView(10.0 + 4.0, &last);
        }
        add(&body, &label(mtm, &u, &sans(10.0, Weight::Regular), &secondary));
    }
    add(v, &body);
}

/// What InfoPopover reads when it opens.
pub struct InfoInputs {
    pub cli: bool,
    pub fira: bool,
    pub hidden: std::collections::BTreeSet<String>,
    pub mode: LaunchPermissionMode,
    pub has_cookie: bool,
    /// The Remote Control server's state.
    pub server: RemoteControlServer,
}

/// The Remote Control row's views that follow the server.
#[derive(Clone)]
struct ServerRow {
    glyph: Retained<NSImageView>,
    status: Retained<NSTextField>,
    switch: Retained<NSSwitch>,
}

/// The open info popover's views that change under it.
#[derive(Clone)]
struct InfoViews {
    server: ServerRow,
    /// The permission mode's symbol.
    mode: Retained<NSImageView>,
    tabs: Vec<TabRow>,
    /// The Claude.ai Usage section, and whether it was filled for a cookie.
    cookie: Retained<NSStackView>,
    has_cookie: bool,
}

/// A Tabs row's icon and label, dimmed while the tab is hidden.
#[derive(Clone)]
struct TabRow {
    tab: FixedTab,
    icon: Retained<NSImageView>,
    label: Retained<NSTextField>,
}

impl TabRow {
    fn dress(&self, hidden: bool) {
        let (icon, text) = info::tab_row_opacities(hidden);
        self.icon.setContentTintColor(Some(&NSColor::secondaryLabelColor().faded(icon)));
        // `.secondary` hidden, `.primary` shown.
        let color = if hidden { NSColor::secondaryLabelColor().faded(text) } else { NSColor::labelColor() };
        self.label.setAttributedStringValue(&text_piece(&info::tab_row(self.tab).0, &color, &bold_sans(12.0), None));
    }
}

/// The mode's symbol, 11 semibold in the mode's color.
fn dress_mode(glyph: &NSImageView, mode: LaunchPermissionMode) {
    glyph.setImage(Some(&symbol(mode.symbol(), 11.0, unsafe { NSFontWeightSemibold })));
    glyph.setContentTintColor(Some(&named_color(mode.color_name())));
}

/// The glyph's color, the status line and the switch (`isOn`, disabled
/// while `isBusy`).
fn fill_server_row(row: &ServerRow, server: &RemoteControlServer) {
    row.glyph.setContentTintColor(Some(&named_color(info::server_color(server.pid, server.is_enabled))));
    row.status.setStringValue(&NSString::from_str(&server.status()));
    row.switch.setState(if server.is_on() { 1 } else { 0 });
    row.switch.setEnabled(!server.is_busy);
}

/// Called by the server's driver on every change.
pub(super) fn remote_control_changed() {
    if let Some(t) = HEADER.with(|h| h.borrow().clone()) {
        t.refresh_server_row();
    }
}

impl InfoInputs {
    fn read(s: &UsageSnapshot) -> Self {
        let d = UserDefaults::standard();
        let families: Vec<String> = objc2_app_kit::NSFontManager::sharedFontManager(MainThreadMarker::new().expect("main thread"))
            .availableFontFamilies()
            .to_vec()
            .iter()
            .map(|f| f.to_string())
            .collect();
        InfoInputs {
            cli: info::cli_found(&crate::procs::home_dir(), &info::file_exists),
            fira: info::fira_found(&families),
            hidden: tabs::hidden_tabs(&d),
            mode: LaunchPermissionMode::current(&d),
            has_cookie: s.has_cookie,
            server: super::remote_server::state(),
        }
    }
}

/// LaunchSection's Remote Control row: the glyph (11 semibold, 14 wide),
/// the name over the status line (Fira 12 and 10, spacing 1, the status
/// wrapping), a spacer and a mini switch.
fn server_row(mtm: MainThreadMarker, target: &HeaderTarget, server: &RemoteControlServer, width: f64) -> (Retained<NSStackView>, ServerRow) {
    let row = across(mtm, 8.0);
    let glyph = in_its_frame(symbol_view(mtm, info::REMOTE_CONTROL_SYMBOL, 11.0, unsafe { NSFontWeightSemibold }, &NSColor::secondaryLabelColor()));
    add(&row, &glyph);
    let text = stack(mtm, true, 1.0);
    add(&text, &label(mtm, info::REMOTE_CONTROL, &sans(12.0, Weight::Regular), &NSColor::labelColor()));
    let status = wrapping(mtm, &server.status(), &sans(10.0, Weight::Regular), &NSColor::secondaryLabelColor(), width - 82.0);
    add(&text, &status);
    add(&row, &text);
    add(&row, &spacer(mtm));
    let switch = mini_switch(mtm, target, sel!(remoteControlToggled:));
    add(&row, &switch);
    let views = ServerRow { glyph, status, switch };
    fill_server_row(&views, server);
    (row, views)
}

fn mini_switch(mtm: MainThreadMarker, target: &HeaderTarget, action: objc2::runtime::Sel) -> Retained<NSSwitch> {
    let sw = NSSwitch::new(mtm);
    sw.setControlSize(NSControlSize::Mini);
    unsafe {
        sw.setTarget(Some(target.any()));
        sw.setAction(Some(action));
    }
    as_wide_as_shown(&sw);
    sw
}

/// A section of the info popover under its title.
fn info_section(mtm: MainThreadMarker, title: &str, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, true, spacing);
    s.setAlignment(NSLayoutAttribute::Width);
    add(&s, &label(mtm, title, &sans(12.0, Weight::Semibold), &NSColor::secondaryLabelColor()));
    s
}

/// `.frame(width: 14)`: a symbol centered in it at its own size, past its
/// edges if it is wider.
fn in_its_frame(iv: Retained<NSImageView>) -> Retained<NSImageView> {
    iv.setImageScaling(NSImageScaling::ScaleNone);
    pin_width(&iv, 14.0);
    iv
}

fn row_symbol(mtm: MainThreadMarker, name: &str, size: f64, color: &NSColor) -> Retained<NSImageView> {
    in_its_frame(symbol_view(mtm, name, size, unsafe { NSFontWeightRegular }, color))
}

/// InfoPopover, 320 wide, padded 14: the title, Requirements, Tabs,
/// Launch, Claude.ai Usage, Features and the GitHub link, divided.
fn info_popover_content(mtm: MainThreadMarker, target: &HeaderTarget, inp: &InfoInputs) -> Retained<NSStackView> {
    let width = info::WIDTH - 2.0 * info::PADDING;
    let secondary = NSColor::secondaryLabelColor();
    let v = popover_column(mtm, info::WIDTH, info::PADDING, info::SECTION_SPACING);
    let section = |s: &NSStackView| {
        add(&v, &rule(mtm, 1.0));
        add(&v, s);
    };
    add(&v, &label(mtm, info::TITLE, &sans(15.0, Weight::Semibold), &NSColor::labelColor()));

    let req = info_section(mtm, info::REQUIREMENTS, info::ROW_SPACING);
    for r in info::status_rows(inp.cli, inp.fira) {
        let row = across(mtm, 8.0);
        add(&row, &row_symbol(mtm, r.symbol, 12.0, &named_color(r.color)));
        let l = label(mtm, r.label, &sans(12.0, Weight::Medium), &NSColor::labelColor());
        pin_width(&l, 90.0);
        add(&row, &l);
        add(&row, &label(mtm, r.detail, &sans(11.0, Weight::Regular), &secondary));
        add(&req, &row);
    }
    section(&req);

    let tabs_s = info_section(mtm, info::TABS, info::TAB_ROW_SPACING);
    let mut tab_rows = vec![];
    for (i, tab) in FixedTab::ALL.iter().enumerate() {
        let hidden = inp.hidden.contains(tab.raw_value());
        let row = across(mtm, 8.0);
        let icon = match tab.asset_icon().and_then(crate::assets::asset).and_then(super::bundle_image) {
            // The gem's shape alone (`.renderingMode(.template)`).
            Some(image) => {
                image.setTemplate(true);
                image.setSize(NSSize::new(14.0, 14.0));
                NSImageView::imageViewWithImage(&image, mtm)
            }
            None => symbol_view(mtm, tab.icon(), 11.0, unsafe { NSFontWeightRegular }, &secondary),
        };
        let icon = in_its_frame(icon);
        icon.heightAnchor().constraintEqualToConstant(14.0).setActive(true);
        add(&row, &icon);
        let (name, has_switch) = info::tab_row(*tab);
        let name = label(mtm, &name, &bold_sans(12.0), &NSColor::labelColor());
        as_wide_as_shown(&name);
        add(&row, &name);
        add(&row, &line(mtm, tab.detail(), &sans(11.0, Weight::Regular), &secondary.faded(0.7)));
        let gap = spacer(mtm);
        gap.widthAnchor().constraintGreaterThanOrEqualToConstant(8.0).setActive(true);
        add(&row, &gap);
        if has_switch {
            let sw = mini_switch(mtm, target, sel!(tabToggled:));
            sw.setState(if hidden { 0 } else { 1 });
            sw.setTag(i as isize);
            add(&row, &sw);
        }
        add(&tabs_s, &row);
        let shown = TabRow { tab: *tab, icon, label: name };
        shown.dress(hidden);
        tab_rows.push(shown);
    }
    section(&tabs_s);

    // Launch: the permission mode, whose symbol's color is its cue, and the
    // Remote Control server's row, whose glyph's color carries its state.
    let launch_s = info_section(mtm, info::LAUNCH, info::ROW_SPACING);
    let row = across(mtm, 8.0);
    let mode = in_its_frame(NSImageView::new(mtm));
    dress_mode(&mode, inp.mode);
    add(&row, &mode);
    let name = label(mtm, info::PERMISSION_MODE, &sans(12.0, Weight::Regular), &NSColor::labelColor());
    as_wide_as_shown(&name);
    add(&row, &name);
    add(&row, &spacer(mtm));
    let picker = NSPopUpButton::new(mtm);
    picker.setPullsDown(false);
    for (i, m) in LaunchPermissionMode::ALL.iter().enumerate() {
        picker.addItemWithTitle(&NSString::from_str(m.title()));
        if let Some(item) = picker.lastItem() {
            item.setTag(i as isize);
        }
    }
    picker.selectItemWithTag(LaunchPermissionMode::ALL.iter().position(|m| *m == inp.mode).unwrap_or(0) as isize);
    unsafe {
        picker.setTarget(Some(target.any()));
        picker.setAction(Some(sel!(permissionPicked:)));
    }
    add(&row, &picker);
    add(&launch_s, &row);
    let (row, server) = server_row(mtm, target, &inp.server, width);
    add(&launch_s, &row);
    section(&launch_s);

    let cookie = stack(mtm, true, info::ROW_SPACING);
    cookie.setAlignment(NSLayoutAttribute::Width);
    fill_cookie_section(mtm, target, &cookie, inp.has_cookie);
    section(&cookie);

    let feats = info_section(mtm, info::FEATURES, info::ROW_SPACING);
    for (symbol, md) in info::FEATURE_ROWS {
        let row = across(mtm, 8.0);
        row.setAlignment(NSLayoutAttribute::Top);
        // `.padding(.top, 2)`.
        let icon = custom_box(mtm, Tint::Clear, None, 0.0, 0.0);
        let glyph = row_symbol(mtm, symbol, 11.0, &secondary);
        glyph.heightAnchor().constraintEqualToConstant(14.0).setActive(true);
        icon.addSubview(&glyph);
        glyph.setTranslatesAutoresizingMaskIntoConstraints(false);
        glyph.topAnchor().constraintEqualToAnchor_constant(&icon.topAnchor(), 2.0).setActive(true);
        glyph.leadingAnchor().constraintEqualToAnchor(&icon.leadingAnchor()).setActive(true);
        pin_size(&icon, NSSize::new(14.0, 16.0));
        add(&row, &icon);
        let (font, ink) = (sans(12.0, Weight::Regular), NSColor::labelColor());
        let text = wrapping(mtm, "", &font, &ink, width - 22.0);
        text.setAttributedStringValue(&natural_lines(&inline_markdown(md, &font, &ink, LinkLook::Accent)));
        add(&row, &text);
        add(&feats, &row);
    }
    add(&feats, &super::dancing_text::dancing_text_toggle(mtm, &UserDefaults::standard()));
    section(&feats);

    let links = across(mtm, 12.0);
    let link = PressRow::new(mtm, Click::GitHub, 8.0, info::GITHUB);
    add(&link, &symbol_view(mtm, "link", 11.0, unsafe { NSFontWeightRegular }, &NSColor::linkColor()));
    add(&link, &label(mtm, info::GITHUB, &sans(11.0, Weight::Regular), &NSColor::linkColor()));
    add(&links, &link);
    add(&links, &spacer(mtm));
    section(&links);

    *target.ivars().info_views.borrow_mut() =
        Some(InfoViews { server, mode, tabs: tab_rows, cookie, has_cookie: inp.has_cookie });
    settled(&v);
    v
}

/// ClaudeAICookieSection: "Cookie configured" and Remove, or the
/// explanation, a field and Save.
fn fill_cookie_section(mtm: MainThreadMarker, target: &HeaderTarget, s: &NSStackView, has_cookie: bool) {
    clear(s);
    *target.ivars().cookie_field.borrow_mut() = None;
    let secondary = NSColor::secondaryLabelColor();
    add(s, &label(mtm, info::USAGE, &sans(12.0, Weight::Semibold), &secondary));
    let small = sans(11.0, Weight::Regular);
    match info::cookie_row(has_cookie, "") {
        CookieRow::Configured => {
            let row = across(mtm, 8.0);
            add(&row, &row_symbol(mtm, "checkmark.circle.fill", 12.0, &NSColor::systemGreenColor()));
            add(&row, &label(mtm, info::COOKIE_CONFIGURED, &sans(12.0, Weight::Regular), &NSColor::labelColor()));
            add(&row, &spacer(mtm));
            let remove = PressRow::new(mtm, Click::RemoveCookie, 0.0, info::COOKIE_REMOVE);
            add(&remove, &label(mtm, info::COOKIE_REMOVE, &small, &NSColor::systemRedColor()));
            add(&row, &remove);
            add(s, &row);
        }
        CookieRow::Entry { save_enabled } => {
            let width = info::WIDTH - 2.0 * info::PADDING;
            add(s, &wrapping(mtm, info::COOKIE_EXPLANATION, &small, &secondary, width));
            let row = across(mtm, 6.0);
            // `.roundedBorder`, and what is typed can be read, as in Swift.
            let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
            field.setBezelStyle(NSTextFieldBezelStyle::RoundedBezel);
            field.setPlaceholderString(Some(&NSString::from_str(info::COOKIE_PLACEHOLDER)));
            field.setFont(Some(&code(10.0, Weight::Regular)));
            field.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
            if let Some(cell) = field.cell() {
                cell.setScrollable(true);
                cell.setWraps(false);
            }
            unsafe { field.setDelegate(Some(ProtocolObject::from_ref(target))) };
            add(&row, &field);
            let save = text_button(mtm, info::COOKIE_SAVE, &small, &secondary, target.any(), sel!(cookieSave:));
            save.setTag(COOKIE_SAVE_TAG);
            as_wide_as_shown(&save);
            dress_save(&save, save_enabled);
            add(&row, &save);
            add(s, &row);
            *target.ivars().cookie_field.borrow_mut() = Some(field);
        }
    }
}

/// Save, faded while there is nothing to save.
fn dress_save(save: &NSButton, enabled: bool) {
    save.setEnabled(enabled);
    let color = NSColor::secondaryLabelColor().faded(if enabled { 1.0 } else { 0.5 });
    save.setAttributedTitle(&super::piece(info::COOKIE_SAVE, &color, &sans(11.0, Weight::Regular)));
}

// MARK: - The panel's content

/// The panel's content view: the header, its divider and the active tab's
/// body. `bodies` are the tabs built by their own slices.
pub fn panel_content(mtm: MainThreadMarker, services: HeaderServices, bodies: TabBodies) -> Retained<NSView> {
    let target = HeaderTarget::new(mtm, Some(services));
    let root = build_root(mtm, &target, Some(bodies), &current_tabs());
    HEADER.with(|h| *h.borrow_mut() = Some(target));
    observe_width(mtm, &root);
    root
}

/// The root posts its frame changes; each one is [`root_frame_changed`].
fn observe_width(mtm: MainThreadMarker, root: &NSView) {
    let Ok(stack) = root.retain().downcast::<NSStackView>() else { return };
    root.setPostsFrameChangedNotifications(true);
    let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| root_frame_changed(mtm));
    let token = unsafe {
        objc2_foundation::NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(objc2_app_kit::NSViewFrameDidChangeNotification),
            Some(root.as_ref()),
            Some(&objc2_foundation::NSOperationQueue::mainQueue()),
            &block,
        )
    };
    ROOT.with(|r| *r.borrow_mut() = Some(stack));
    RESIZE_OBSERVER.with(|o| *o.borrow_mut() = Some(token));
}

/// The tab bodies built by their own slices: the Projects body
/// ([`super::projects::projects_view`]), the Today body
/// ([`super::today::today_view`]) and the Ask body ([`super::ask::ask_view`]).
pub struct TabBodies {
    pub projects: Retained<NSView>,
    pub today: Retained<NSView>,
    pub ask: Retained<NSView>,
}

fn build_root(mtm: MainThreadMarker, target: &HeaderTarget, bodies: Option<TabBodies>, visible: &[FixedTab]) -> Retained<NSView> {
    target.ivars().scale.set(panel_scale());
    *target.ivars().bodies.borrow_mut() = bodies;
    let root = stack(mtm, true, 0.0);
    root.setAlignment(NSLayoutAttribute::Width);
    // The header sits in the title bar strip (.fullSizeContentView).
    add(&root, &header_bar(mtm, target, visible, &target.snapshot()));
    let d = rule(mtm, DIVIDER_OPACITY);
    add(&root, &d);
    let body = stack(mtm, true, 0.0);
    body.setAlignment(NSLayoutAttribute::Width);
    *target.ivars().body.borrow_mut() = Some(body.clone());
    add(&root, &body);
    target.show_body();
    Retained::into_super(root)
}

// MARK: - Selftest

fn texts(view: &NSView, out: &mut Vec<String>) {
    if let Ok(f) = view.retain().downcast::<NSTextField>() {
        let s = f.stringValue().to_string();
        if !s.is_empty() {
            out.push(s);
        }
    }
    if let Ok(b) = view.retain().downcast::<NSButton>() {
        let s = b.title().to_string();
        if !s.is_empty() {
            out.push(s);
        }
    }
    for sub in view.subviews().to_vec() {
        texts(&sub, out);
    }
}

pub(super) fn summary(view: &NSView) -> String {
    let mut out = vec![];
    texts(view, &mut out);
    out.join(" | ")
}

/// Sample sessions, made up: two today on the Mac and the iMac, one older.
fn sample_rows(now: f64) -> Vec<(RecencyBucket, Vec<HistoryRow>)> {
    let s = |id: &str, path: &str, preview: &str, t: f64, host| SessionInfo {
        id: id.into(),
        project_path: path.into(),
        project_name: crate::procs::last_path_component(path),
        preview: preview.into(),
        timestamp: t,
        file_path: format!("/sample/{id}.jsonl"),
        host,
    };
    let rows = vec![
        HistoryRow { session: s("aaaaaaaa-1111", "/Users/sample/Projects/alpha", "Port the header", now - 120.0, SessionHost::Mac), project: "Alpha".into(), is_unclaimed: false },
        HistoryRow { session: s("bbbbbbbb-2222", "/Users/sample/Projects/beta", "Check the iMac", now - 3600.0, SessionHost::IMac), project: "beta".into(), is_unclaimed: true },
        HistoryRow { session: s("cccccccc-3333", "/Users/sample/Projects/alpha", "An older one", now - 40.0 * 86_400.0, SessionHost::Mac), project: "Alpha".into(), is_unclaimed: false },
    ];
    st::sections(rows, now, Zone::Local)
}

/// StripHostingTests.testAHeaderButtonInsideTheTitleBarStripGetsTheClick
/// on the real header: the HUD's header row laid 29 points tall at the top
/// of StripHostingTests' window ([`super::shell::strip_panel`]), then the
/// frame view hit-tested at the middle of each of its controls (each tab,
/// the meter, `>_`, info, lock). Each must take its own click, inside a
/// title-bar strip taller than the header ([`spec::strip_holds`]); the
/// title bar's own view or the drag area taking one fails.
fn header_strip_probe(mtm: MainThreadMarker, target: &HeaderTarget, sample: &UsageSnapshot) -> String {
    use crate::shell::panel::{self as spec, StripHit};
    let panel = super::shell::strip_panel(mtm);
    // As the HUD's panel has them; shown, they lie over the tabs.
    for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = panel.standardWindowButton(kind) {
            b.setHidden(true);
        }
    }
    let Some(content) = panel.contentView() else { return "header in title-bar strip: no content view".into() };
    let Some(frame_view) = (unsafe { content.superview() }) else { return "header in title-bar strip: no frame view".into() };
    let size = content.bounds().size;
    let bar = header_bar(mtm, target, &FixedTab::ALL, sample);
    bar.setFrame(NSRect::new(NSPoint::new(0.0, size.height - spec::header::HEIGHT), NSSize::new(size.width, spec::header::HEIGHT)));
    content.addSubview(&bar);
    bar.layoutSubtreeIfNeeded();
    let mut controls: Vec<(String, Retained<NSView>)> = vec![];
    for (tab, _, b) in target.ivars().tab_slots.borrow().iter() {
        if let Some(press) = b.subviews().iter().find(|v| v.isKindOfClass(TabPressView::class())) {
            controls.push((format!("{tab:?}"), press));
        }
    }
    if let Some(m) = target.ivars().meter.borrow().as_ref() {
        let v: &NSView = m;
        controls.push(("meter".into(), v.retain()));
    }
    let items = bar.arrangedSubviews();
    for (name, i) in [(">_", 3), ("info", 4), ("lock", 5)] {
        if i < items.count() {
            controls.push((name.into(), items.objectAtIndex(i)));
        }
    }
    let frame = panel.frame();
    let layout = panel.contentLayoutRect();
    let mut all = !controls.is_empty();
    let hits: Vec<String> = controls
        .iter()
        .map(|(name, v)| {
            let b = v.bounds();
            let mid = NSPoint::new(b.origin.x + b.size.width / 2.0, b.origin.y + b.size.height / 2.0);
            let hit = frame_view.hitTest(frame_view.convertPoint_fromView(mid, Some(v)));
            let kind = match hit.as_deref() {
                None => StripHit::Nothing,
                Some(h) if std::ptr::eq(h, &*content) => StripHit::ContentView,
                Some(h) if h.isDescendantOf(v) => StripHit::Control,
                Some(_) => StripHit::Other,
            };
            all &= spec::strip_holds(frame.size.height, layout.size.height, kind);
            format!("{name}:{kind:?}")
        })
        .collect();
    panel.close();
    format!(
        "header in title-bar strip: titleBar={} hits=[{}] holds={all}",
        frame.size.height - layout.size.height,
        hits.join(",")
    )
}

/// The Sessions tab's column, drawn from `secs` with nothing said.
fn sample_list(mtm: MainThreadMarker, target: &HeaderTarget, secs: &[(RecencyBucket, Vec<HistoryRow>)], collapsed: &HashSet<RecencyBucket>) -> Retained<NSStackView> {
    let column = sessions_column(mtm);
    *target.ivars().sessions.borrow_mut() = SessionsViews { column: Some(column.clone()), ..Default::default() };
    let none = HashMap::new();
    target.fill_column(st::items(secs, &HashMap::new(), collapsed, &HashSet::new(), &none, crate::vault::now(), 300.0));
    column
}

/// The list in a window that is never shown, scrolled 40 points: a redraw in
/// which one row says something new and a section folds keeps the scroll and
/// every other view, and each view is where a list drawn anew has it.
fn kept_rows_probe(mtm: MainThreadMarker, target: &HeaderTarget, now: f64) -> String {
    let secs = sample_rows(now);
    let column = sample_list(mtm, target, &secs, &HashSet::new());
    let scroll = scrolling(mtm, &column);
    let panel = super::shell::strip_panel(mtm);
    panel.setContentView(Some(&scroll));
    panel.setContentSize(NSSize::new(380.0, 100.0));
    scroll.layoutSubtreeIfNeeded();
    scroll_to(&scroll, 40.0);
    let views = || column.arrangedSubviews().to_vec();
    let before = views();
    let older: HashSet<_> = [RecencyBucket::Older].into();
    let said = HashMap::from([("aaaaaaaa-1111".to_string(), "Opened!".to_string())]);
    target.slid(|| target.fill_column(st::items(&secs, &HashMap::new(), &older, &HashSet::new(), &said, now, 300.0)));
    let kept = views().iter().filter(|v| before.iter().any(|b| std::ptr::eq(&**b, &***v))).count();
    let at = scroll.contentView().bounds().origin.y;
    let tops = |c: &NSStackView| {
        c.layoutSubtreeIfNeeded();
        c.arrangedSubviews().iter().map(|v| super::kit::from_top(c, &v).round()).collect::<Vec<_>>()
    };
    let (now_at, drawn) = (tops(&column), target.ivars().sessions.borrow().drawn.len());
    let anew = sessions_column(mtm);
    target.ivars().sessions.borrow_mut().column = Some(anew.clone());
    target.ivars().sessions.borrow_mut().drawn.clear();
    target.fill_column(st::items(&secs, &HashMap::new(), &older, &HashSet::new(), &said, now, 300.0));
    let plain = scrolling(mtm, &anew);
    panel.setContentView(Some(&plain));
    plain.layoutSubtreeIfNeeded();
    let same = tops(&anew) == now_at;
    panel.close();
    format!("sessions list redrawn: views={drawn} kept={kept} scrolled to={at} in place={same}")
}

/// HUDContentView's section header (`.contentShape(Rectangle())`,
/// `.onTapGesture`, `.hudTip` on the whole HStack): the first section
/// collapsed, so its count shows, laid out 380 wide; then the header hit
/// at the middle of each of its parts (chevron, title, count, the empty
/// width). Each press must land on the header itself; the header carries the one
/// tip's tracking area.
fn section_header_probe(mtm: MainThreadMarker, target: &HeaderTarget, now: f64) -> String {
    let secs = sample_rows(now);
    let Some((first, _)) = secs.first() else { return "sessions section header: no sections".into() };
    let collapsed: HashSet<RecencyBucket> = [*first].into();
    let list = sample_list(mtm, target, &secs, &collapsed);
    list.setFrameSize(NSSize::new(380.0, 600.0));
    list.layoutSubtreeIfNeeded();
    let Some(head) = list.arrangedSubviews().iter().find(|v| v.isKindOfClass(PressRow::class())) else {
        return "sessions section header: no header".into();
    };
    let me: &NSView = &head;
    let parts: Vec<String> = head
        .subviews()
        .iter()
        .map(|part| {
            let f = part.frame();
            let at = list.convertPoint_fromView(NSPoint::new(f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0), Some(&head));
            let hit = list.hitTest(at);
            let in_head = hit.as_deref().is_some_and(|h| h.isDescendantOf(me));
            let control = hit.as_deref().is_some_and(|h| h.isKindOfClass(objc2_app_kit::NSControl::class()) && !h.isKindOfClass(NSTextField::class()));
            ((in_head && !control) as u8).to_string()
        })
        .collect();
    let holds = parts.len() == 4 && parts.iter().all(|p| p == "1") && head.acceptsFirstMouse(None) && head.trackingAreas().count() == 1;
    format!(
        "sessions section header: parts toggle the section=[{}] first click={} tip areas={} holds={holds}",
        parts.join(","),
        head.acceptsFirstMouse(None),
        head.trackingAreas().count()
    )
}

/// Each V3 view built off screen from sample values (no service runs, no
/// secret is read), one line each.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let target = HeaderTarget::new(mtm, None);
    let now = crate::vault::now();
    let sample = UsageSnapshot {
        has_cookie: true,
        usage: Some(crate::account::usage_models::UsageResponse {
            seven_day: Some(crate::account::usage_models::UsageWindow { utilization: 42.0, resets_at: Some(now + 2.0 * 86_400.0) }),
            ..Default::default()
        }),
        is_stale: false,
        last_fetched: Some(now - 60.0),
        error_message: None,
        is_loading: false,
    };
    let mut lines = vec![];
    let bar = header_bar(mtm, &target, &FixedTab::ALL, &sample);
    lines.push(format!(
        "header: tabs={} meter=\"{}\" items={} text=\"{}\"",
        target.ivars().tab_slots.borrow().len(),
        sample.meter_summary(),
        bar.arrangedSubviews().count(),
        summary(&bar)
    ));
    // Each slot's press view over its icon; the drag itself is not run,
    // since its end saves the order in the app's defaults.
    let pressed = target
        .ivars()
        .tab_slots
        .borrow()
        .iter()
        .filter(|(_, _, b)| b.subviews().iter().any(|v| v.isKindOfClass(TabPressView::class())))
        .count();
    lines.push(format!("tab strip: press views={pressed}"));
    // The row laid out at the reference width and pressed at the middle of
    // each item: only the empty space (the spacer) moves the window.
    bar.setFrameSize(NSSize::new(420.0, 29.0));
    bar.layoutSubtreeIfNeeded();
    let moves: Vec<String> = bar
        .arrangedSubviews()
        .iter()
        .map(|v| {
            let f = v.frame();
            let at = NSPoint::new(f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0);
            let me: &NSView = bar.as_ref();
            let hit = bar.hitTest(at);
            (hit.is_some_and(|h| std::ptr::eq(&*h, me)) as u8).to_string()
        })
        .collect();
    lines.push(format!("header drag area: moves the window by item=[{}]", moves.join(",")));
    lines.push(header_strip_probe(mtm, &target, &sample));
    let list = sample_list(mtm, &target, &sample_rows(now), &HashSet::new());
    lines.push(format!("sessions tab: views={} text=\"{}\"", list.arrangedSubviews().count(), summary(&list)));
    lines.push(kept_rows_probe(mtm, &target, now));
    lines.push(section_header_probe(mtm, &target, now));
    let (search, _, _) = search_bar(mtm, &target, 1.0);
    lines.push(format!("sessions search bar: placeholder=\"{}\" views={}", st::SEARCH_PLACEHOLDER, search.subviews().count()));
    for loading in [true, false] {
        lines.push(format!("sessions empty body: loading={loading} text=\"{}\"", summary(&empty_body(mtm, loading, 1.0))));
    }
    lines.push(format!("usage popover: text=\"{}\"", summary(&usage_popover_content(mtm, &target, &sample))));
    let none = UsageSnapshot { has_cookie: false, usage: None, ..sample.clone() };
    lines.push(format!("usage popover, no cookie: text=\"{}\"", summary(&usage_popover_content(mtm, &target, &none))));
    // A made-up server state: the selftest never starts the server, so no
    // launchd agent is loaded or unloaded.
    let mut server = RemoteControlServer::new();
    server.is_enabled = true;
    server.pid = Some(4242);
    server.live_sessions = 1;
    let inp = InfoInputs { cli: true, fira: false, hidden: Default::default(), mode: LaunchPermissionMode::Inherit, has_cookie: false, server };
    let info_v = info_popover_content(mtm, &target, &inp);
    if let Some(row) = target.ivars().info_views.borrow().as_ref().map(|v| &v.server) {
        lines.push(format!(
            "remote control row: status=\"{}\" switch on={} enabled={}",
            row.status.stringValue(),
            row.switch.state() == 1,
            row.switch.isEnabled()
        ));
    }
    lines.push(format!("info popover: sections={} text=\"{}\"", info_v.arrangedSubviews().count(), summary(&info_v)));
    let root = build_root(mtm, &target, None, &FixedTab::ALL);
    lines.push(format!("panel content: active={} views={}", target.ivars().active.get().raw_value(), root.subviews().count()));
    // The header row built again at a wider panel's scale (the live
    // observer is not attached: the selftest root is never resized).
    if let Ok(stack) = root.downcast::<NSStackView>() {
        let k = crate::header::scale::scale_for_width(504.0);
        target.rescaled(&stack, k);
        let first = stack.arrangedSubviews().iter().next().map(|v| summary(&v)).unwrap_or_default();
        lines.push(format!("panel rescaled: scale={:.2} header=\"{}\"", target.ivars().scale.get(), first));
    }
    // Tracking areas only: no hover is simulated, so no chip is shown.
    lines.push(format!("hud tips: tipped views={}", super::hud_tip::tipped_count()));
    lines
}
