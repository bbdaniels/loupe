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
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBox, NSButton, NSClickGestureRecognizer, NSColor, NSControlSize, NSControlTextEditingDelegate,
    NSFont, NSFontWeight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSImage,
    NSLayoutAttribute, NSMenu, NSMenuItem, NSPopUpButton, NSPopover, NSPopoverBehavior,
    NSProgressIndicator, NSProgressIndicatorStyle, NSScrollView, NSStackView, NSStackViewDistribution,
    NSTextField, NSTextFieldDelegate, NSUserInterfaceItemIdentification, NSView, NSViewController,
};
use objc2_app_kit::{NSAnimationContext, NSAutoresizingMaskOptions, NSEvent, NSEventMask, NSEventType};
use objc2_foundation::{NSEdgeInsets, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRectEdge, NSSize, NSString};
use objc2_quartz_core::{kCAMediaTimingFunctionEaseInEaseOut, CAMediaTimingFunction};

use super::markdown::{custom_box, divider, family_font, highlighted_text, pin_size, stack, symbol_image};
use crate::header::info::{self, CookieRow};
use crate::header::launch::{self, LaunchEffects, LaunchRequest};
use crate::header::relative::abbreviated;
use crate::header::scale::{AppFont, Weight};
use crate::header::sessions_tab::{self as st, Body, HistoryRow, RecencyBucket, ResumeCheck};
use crate::header::tabs::{self, FixedTab, SLOT_HEIGHT, SLOT_WIDTH};
use crate::header::usage::{Band, PopoverBody, UsageSnapshot, SEGMENT_COUNT};
use crate::header::{DIVIDER_OPACITY, ITEM_SPACING};
use crate::markdown::layout::Tint;
use crate::platform::defaults::UserDefaults;
use crate::platform::main_thread;
use crate::platform::usage::PlatformUsage;
use crate::procs::gate::SessionHost;
use crate::sessions::filing::ClaudeSessionRecords;
use crate::sessions::history::SessionSearchResult;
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

pub(super) fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor) -> Retained<NSTextField> {
    let f = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    f.setFont(Some(font));
    f.setTextColor(Some(color));
    f.setSelectable(false);
    f
}

/// A one-line label truncated at the tail.
pub(super) fn line(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor) -> Retained<NSTextField> {
    let f = label(mtm, text, font, color);
    f.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    f.setMaximumNumberOfLines(1);
    f.setContentCompressionResistancePriority_forOrientation(
        250.0,
        objc2_app_kit::NSLayoutConstraintOrientation::Horizontal,
    );
    f
}

/// A wrapping label at most `width` wide.
pub(super) fn wrapping(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, width: f64) -> Retained<NSTextField> {
    let f = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    f.setFont(Some(font));
    f.setTextColor(Some(color));
    f.setSelectable(false);
    f.setPreferredMaxLayoutWidth(width);
    f
}

/// A chip: `text` padded 4 by 1 on `fill`, corners of 3.
pub(super) fn chip(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, fill: &NSColor) -> Retained<NSBox> {
    let b = custom_box(mtm, Tint::Clear, None, 0.0, 3.0);
    b.setFillColor(fill);
    b.setContentViewMargins(NSSize::new(4.0, 1.0));
    let l = label(mtm, text, font, color);
    let v: &NSView = &l;
    b.setContentView(Some(v));
    b.sizeToFit();
    b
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

pub(super) fn add(stack: &NSStackView, view: &NSView) {
    stack.addArrangedSubview(view);
}

/// A flexible empty view (SwiftUI's `Spacer()`).
pub(super) fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let v = NSView::new(mtm);
    v.setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Horizontal);
    v.setContentHuggingPriority_forOrientation(1.0, objc2_app_kit::NSLayoutConstraintOrientation::Vertical);
    v
}

/// What the header reads from the services; the selftest gives samples.
pub struct HeaderServices {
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
    /// What the last list's resume and delete tags index.
    rows: Vec<SessionInfo>,
}

pub struct Ivars {
    services: RefCell<Option<HeaderServices>>,
    active: Cell<FixedTab>,
    tab_slots: RefCell<Vec<(FixedTab, Retained<NSBox>, Retained<NSButton>)>>,
    meter: RefCell<Option<Retained<NSStackView>>>,
    body: RefCell<Option<Retained<NSStackView>>>,
    bodies: RefCell<Option<TabBodies>>,
    sessions_view: RefCell<Option<Retained<NSStackView>>>,
    sessions_list: RefCell<Option<Retained<NSStackView>>>,
    search_field: RefCell<Option<Retained<NSTextField>>>,
    search_extras: RefCell<Option<Retained<NSStackView>>>,
    cookie_field: RefCell<Option<Retained<NSTextField>>>,
    popover: RefCell<Option<Retained<NSPopover>>>,
    /// The open info popover's Remote Control row, which follows the server.
    server_row: RefCell<Option<ServerRow>>,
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

    impl HeaderTarget {
        /// The slot's button action: reached only by an accessibility
        /// press, since [`TabPressView`] takes the pointer's.
        #[unsafe(method(tabClicked:))]
        fn tab_clicked(&self, sender: &NSButton) {
            if let Some(tab) = FixedTab::ALL.get(sender.tag() as usize) {
                self.select(*tab);
            }
        }

        /// `>_`: `terminalService.launchClaudeInProjects()`.
        #[unsafe(method(launchClicked:))]
        fn launch_clicked(&self, _sender: Option<&AnyObject>) {
            self.launch_in_projects(false);
        }

        /// The right-click menu: tag 0 the iMac, 1 this MacBook.
        #[unsafe(method(launchOn:))]
        fn launch_on(&self, sender: &NSMenuItem) {
            self.launch_in_projects(sender.tag() == 1);
        }

        #[unsafe(method(usageClicked:))]
        fn usage_clicked(&self, sender: &NSClickGestureRecognizer) {
            let Some(view) = sender.view() else { return };
            let mtm = self.mtm();
            let content = usage_popover_content(mtm, self, &self.snapshot());
            self.show_popover(&content, &view);
        }

        #[unsafe(method(usageRefresh:))]
        fn usage_refresh(&self, _sender: Option<&AnyObject>) {
            if let Some(Some(usage)) = self.ivars().services.borrow().as_ref().map(|s| s.usage.clone()) {
                usage.refresh_now();
            }
        }

        #[unsafe(method(infoClicked:))]
        fn info_clicked(&self, sender: &NSButton) {
            let mtm = self.mtm();
            let content = info_popover_content(mtm, self, &InfoInputs::read(&self.snapshot()));
            self.show_popover(&content, sender);
        }

        /// `screenCoverService.cover()`.
        #[unsafe(method(coverClicked:))]
        fn cover_clicked(&self, _sender: Option<&AnyObject>) {
            super::cover::cover();
        }

        #[unsafe(method(resumeClicked:))]
        fn resume_clicked(&self, sender: &NSButton) {
            let session = self.ivars().ui.borrow().rows.get(sender.tag() as usize).cloned();
            if let Some(s) = session {
                self.resume(s);
            }
        }

        #[unsafe(method(deleteClicked:))]
        fn delete_clicked(&self, sender: &NSMenuItem) {
            let session = self.ivars().ui.borrow().rows.get(sender.tag() as usize).cloned();
            let history = self.ivars().services.borrow().as_ref().and_then(|s| s.history.clone());
            if let (Some(s), Some(h)) = (session, history) {
                std::thread::spawn(move || h.delete_session(&s.id));
            }
        }

        /// A press anywhere on a section header; the header's identifier
        /// is its bucket's index.
        #[unsafe(method(sectionToggled:))]
        fn section_toggled(&self, sender: &NSClickGestureRecognizer) {
            let Some(index) = sender.view().map(|v| v.identifier().map(|i| i.to_string()).unwrap_or_default()) else { return };
            let Some(b) = index.parse::<usize>().ok().and_then(|i| RecencyBucket::ALL.get(i)).copied() else { return };
            {
                let mut ui = self.ivars().ui.borrow_mut();
                if !ui.collapsed.remove(&b) {
                    ui.collapsed.insert(b);
                }
            }
            self.rebuild_sessions();
        }

        #[unsafe(method(showAllToggled:))]
        fn show_all_toggled(&self, sender: &NSButton) {
            let Some(b) = RecencyBucket::ALL.get(sender.tag() as usize).copied() else { return };
            {
                let mut ui = self.ivars().ui.borrow_mut();
                if !ui.show_all.remove(&b) {
                    ui.show_all.insert(b);
                }
            }
            self.rebuild_sessions();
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
        fn tab_toggled(&self, sender: &objc2_app_kit::NSSwitch) {
            let Some(tab) = FixedTab::ALL.get(sender.tag() as usize).copied() else { return };
            let mut d = UserDefaults::standard();
            tabs::set_hidden(&mut d, tab, sender.state() == 0);
            self.rebuild_tab_strip();
        }

        /// The Launch section's picker: tag is the mode's index in ALL.
        #[unsafe(method(permissionPicked:))]
        fn permission_picked(&self, sender: &NSPopUpButton) {
            let Some(item) = sender.selectedItem() else { return };
            let Some(mode) = LaunchPermissionMode::ALL.get(item.tag() as usize) else { return };
            use crate::vault::access::Defaults;
            UserDefaults::standard().set_string(LaunchPermissionMode::DEFAULTS_KEY, mode.raw_value());
        }

        /// The Remote Control switch: `server.setEnabled($0)`.
        #[unsafe(method(remoteControlToggled:))]
        fn remote_control_toggled(&self, sender: &objc2_app_kit::NSSwitch) {
            super::remote_server::set_enabled(sender.state() == 1);
        }

        /// Save: what was typed, through the secrets vault.
        #[unsafe(method(cookieSave:))]
        fn cookie_save(&self, _sender: Option<&AnyObject>) {
            let typed = self.ivars().cookie_field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default();
            let Some(typed) = info::cookie_to_save(&typed) else { return };
            if let Some(Some(usage)) = self.ivars().services.borrow().as_ref().map(|s| s.usage.clone()) {
                usage.set_cookie(typed);
            }
            self.close_popover();
        }

        /// Remove: `deleteCookie()` then `cookieDidChange()`.
        #[unsafe(method(cookieRemove:))]
        fn cookie_remove(&self, _sender: Option<&AnyObject>) {
            if let Some(Some(usage)) = self.ivars().services.borrow().as_ref().map(|s| s.usage.clone()) {
                usage.set_cookie("");
            }
            self.close_popover();
        }

        #[unsafe(method(openGitHub:))]
        fn open_github(&self, _sender: Option<&AnyObject>) {
            use crate::terminal::Workspace;
            crate::platform::workspace::AppKitWorkspace.open(info::GITHUB_URL);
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
            sessions_list: RefCell::new(None),
            search_field: RefCell::new(None),
            search_extras: RefCell::new(None),
            cookie_field: RefCell::new(None),
            popover: RefCell::new(None),
            server_row: RefCell::new(None),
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
        match self.ivars().services.borrow().as_ref().and_then(|s| s.usage.clone()) {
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
                NSColor::controlAccentColor().colorWithAlphaComponent(tabs::ACTIVE_FILL_OPACITY)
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
        self.show_body();
    }

    /// The panel's width changed at the same scale: the wrapped text laid
    /// out again at the new width.
    fn reflowed(&self) {
        if self.ivars().active.get() == FixedTab::History {
            self.rebuild_sessions();
        }
        super::today::reflowed();
        super::ask::reflowed();
    }

    /// The tab strip again, after a tab was hidden or shown.
    fn rebuild_tab_strip(&self) {
        let Some(strip) = self.ivars().tab_slots.borrow().first().and_then(|(_, s, _)| unsafe { s.superview() }) else { return };
        let Some(strip) = strip.downcast::<NSStackView>().ok() else { return };
        fill_tab_strip(self.mtm(), self, &strip, &current_tabs());
        let visible = current_tabs();
        if !visible.contains(&self.ivars().active.get()) {
            if let Some(first) = visible.first() {
                self.select(*first);
            }
        }
    }

    /// The active tab's body in the body container.
    fn show_body(&self) {
        let Some(body) = self.ivars().body.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&body);
        let view: Retained<NSView> = match self.ivars().active.get() {
            // Each body's `onAppear`, each time its tab is shown. Only the
            // selftest builds the header without the bodies.
            FixedTab::Vault => match self.ivars().bodies.borrow().as_ref().map(|b| b.projects.clone()) {
                Some(v) => {
                    super::projects::appeared();
                    v
                }
                None => NSView::new(mtm),
            },
            FixedTab::History => {
                let v = self.sessions_view();
                Retained::into_super(v)
            }
            FixedTab::Today => match self.ivars().bodies.borrow().as_ref().map(|b| b.today.clone()) {
                Some(v) => {
                    super::today::appeared();
                    v
                }
                None => NSView::new(mtm),
            },
            FixedTab::Ask => match self.ivars().bodies.borrow().as_ref().map(|b| b.ask.clone()) {
                Some(v) => {
                    super::ask::appeared();
                    v
                }
                None => NSView::new(mtm),
            },
        };
        add(&body, &view);
        view.widthAnchor().constraintEqualToAnchor(&body.widthAnchor()).setActive(true);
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

    /// The tab body for the history's state now.
    fn rebuild_sessions(&self) {
        let Some(view) = self.ivars().sessions_view.borrow().clone() else { return };
        let mtm = self.mtm();
        let scale = self.ivars().scale.get();
        let state = self.history_state().unwrap_or_default();
        let home = crate::procs::home_dir();
        let projects = self.ivars().services.borrow().as_ref().map(|s| s.projects.clone());
        let search_text = self.ivars().ui.borrow().search_text.clone();
        let rows = {
            let guard = projects.as_ref().map(|p| p.lock().unwrap_or_else(|e| e.into_inner()));
            let folder_for = |id: &str, cwd: &str| guard.as_ref().and_then(|g| g.folder_for_session(Some(id), cwd));
            // The filing is primed when the history's refresh files them.
            st::history_rows(&state.sessions, &search_text, &state.search_results, guard.is_some(), &home, &folder_for)
        };
        let secs = st::sections(rows, crate::vault::now(), Zone::Local);
        match st::body(state.is_loading, state.sessions.len(), secs.len()) {
            b @ (Body::Loading | Body::Empty) => {
                // The search bar goes with the list.
                *self.ivars().sessions_list.borrow_mut() = None;
                clear(&view);
                add(&view, &empty_body(mtm, b == Body::Loading, scale));
            }
            Body::List { no_matches } => {
                if self.ivars().sessions_list.borrow().is_none() {
                    clear(&view);
                    let (bar, field, extras) = search_bar(mtm, self, scale);
                    field.setStringValue(&NSString::from_str(&search_text));
                    *self.ivars().search_field.borrow_mut() = Some(field);
                    *self.ivars().search_extras.borrow_mut() = Some(extras);
                    add(&view, &bar);
                    add(&view, &divider(mtm, 0.3, 1.0));
                    let list = stack(mtm, true, 0.0);
                    list.setAlignment(NSLayoutAttribute::Width);
                    *self.ivars().sessions_list.borrow_mut() = Some(list.clone());
                    add(&view, &list);
                }
                self.refresh_search_extras(state.is_searching, !search_text.is_empty());
                let list = self.ivars().sessions_list.borrow().clone().expect("made above");
                clear(&list);
                if no_matches {
                    add(&list, &centered(mtm, &label(mtm, st::NO_MATCHES_TEXT, &app_font(AppFont::Small, scale), &NSColor::secondaryLabelColor())));
                } else {
                    let (content, ids) = {
                        let ui = self.ivars().ui.borrow();
                        sections_view(mtm, self, &secs, &state.search_results, &ui.collapsed, &ui.show_all, &ui.feedback, scale)
                    };
                    self.ivars().ui.borrow_mut().rows = ids;
                    add(&list, &scrolling(mtm, &content));
                }
            }
        }
    }

    /// The spinner while searching and the clear button while there is text.
    fn refresh_search_extras(&self, searching: bool, has_text: bool) {
        let Some(extras) = self.ivars().search_extras.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&extras);
        if searching {
            add(&extras, &spinner(mtm));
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
                self.feedback(&session.id, st::CHECKING_IMAC);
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

    /// The row's feedback for three seconds.
    fn feedback(&self, id: &str, text: &str) {
        self.ivars().ui.borrow_mut().feedback.insert(id.to_string(), text.to_string());
        self.rebuild_sessions();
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
                        t.rebuild_sessions();
                    }
                });
            }),
        );
    }

    fn refresh_meter(&self) {
        let Some(meter) = self.ivars().meter.borrow().clone() else { return };
        fill_meter(self.mtm(), &meter, &self.snapshot(), self.ivars().scale.get());
    }

    fn show_popover(&self, content: &NSView, anchor: &NSView) {
        let mtm = self.mtm();
        self.close_popover();
        let vc = NSViewController::new(mtm);
        vc.setView(content);
        let p = NSPopover::new(mtm);
        p.setBehavior(NSPopoverBehavior::Transient);
        p.setContentViewController(Some(&vc));
        p.setContentSize(content.fittingSize());
        p.showRelativeToRect_ofView_preferredEdge(anchor.bounds(), anchor, NSRectEdge::MaxY);
        *self.ivars().popover.borrow_mut() = Some(p);
    }

    fn close_popover(&self) {
        if let Some(p) = self.ivars().popover.borrow_mut().take() {
            unsafe { p.performClose(None) };
        }
        *self.ivars().cookie_field.borrow_mut() = None;
        *self.ivars().server_row.borrow_mut() = None;
    }

    /// `@EnvironmentObject server`: the open popover's row redrawn from the
    /// server's state now, and the popover resized to fit its status line.
    fn refresh_server_row(&self) {
        let Some(row) = self.ivars().server_row.borrow().clone() else { return };
        let server = super::remote_server::state();
        fill_server_row(&row, &server);
        if let Some(p) = self.ivars().popover.borrow().as_ref() {
            if let Some(view) = p.contentViewController().map(|vc| vc.view()) {
                view.layoutSubtreeIfNeeded();
                p.setContentSize(view.fittingSize());
            }
        }
    }

    /// The cookie row's Save follows the field.
    fn refresh_popover_controls(&self) {
        let Some(field) = self.ivars().cookie_field.borrow().clone() else { return };
        let enabled = matches!(info::cookie_row(false, &field.stringValue().to_string()), CookieRow::Entry { save_enabled: true });
        if let Some(save) = unsafe { field.superview() }.and_then(|s| s.viewWithTag(COOKIE_SAVE_TAG)) {
            if let Ok(b) = save.downcast::<NSButton>() {
                b.setEnabled(enabled);
            }
        }
    }
}

const COOKIE_SAVE_TAG: isize = 7001;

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
        match r.scale {
            Some(k) => {
                super::hud_tip::set_scale(k);
                with_header(|t| t.rescaled(&root, k));
            }
            None => {
                with_header(|t| t.reflowed());
            }
        }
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

/// The session history changed (any thread): the Sessions tab follows.
pub fn history_changed() {
    main_thread::post(Box::new(|| {
        with_header(|t| {
            if t.ivars().active.get() == FixedTab::History {
                t.rebuild_sessions();
            }
        });
    }));
}

/// The usage service changed (any thread): the meter follows.
pub fn usage_changed() {
    main_thread::post(Box::new(|| {
        with_header(|t| t.refresh_meter());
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
    struct HeaderRow;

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
                has_gestures: !v.gestureRecognizers().is_empty(),
                is_tab_press: v.isKindOfClass(TabPressView::class()),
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
    fn new(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
        let this: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let s: Retained<NSStackView> = Retained::into_super(this);
        s.setOrientation(objc2_app_kit::NSUserInterfaceLayoutOrientation::Horizontal);
        s.setAlignment(NSLayoutAttribute::CenterY);
        s.setSpacing(spacing);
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
    let off = NSColor::secondaryLabelColor().colorWithAlphaComponent(crate::header::usage::EMPTY_SEGMENT_OPACITY);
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

    let meter = stack(mtm, false, 5.0);
    meter.setEdgeInsets(NSEdgeInsets { top: 3.0, left: 4.0, bottom: 3.0, right: 4.0 });
    fill_meter(mtm, &meter, snapshot, scale);
    let click = unsafe {
        NSClickGestureRecognizer::initWithTarget_action(NSClickGestureRecognizer::alloc(mtm), Some(target.any()), Some(sel!(usageClicked:)))
    };
    meter.addGestureRecognizer(&click);
    *target.ivars().meter.borrow_mut() = Some(meter.clone());
    add(&row, &meter);

    let term = text_button(mtm, ">_", &app_font(AppFont::Code, scale), &NSColor::secondaryLabelColor(), target.any(), sel!(launchClicked:));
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

    let small = AppFont::Small.size(scale);
    let info_b = symbol_button(mtm, "info.circle", small, &NSColor::secondaryLabelColor(), target.any(), sel!(infoClicked:));
    super::hud_tip::hud_tip(mtm, &info_b, launch::INFO_TIP);
    add(&row, &info_b);
    let lock = symbol_button(mtm, "lock.fill", small, &NSColor::secondaryLabelColor(), target.any(), sel!(coverClicked:));
    super::hud_tip::hud_tip(mtm, &lock, launch::COVER_TIP);
    add(&row, &lock);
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
            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor().colorWithAlphaComponent(0.5)));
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
    let bar = custom_box(mtm, Tint::Clear, None, 0.0, 0.0);
    bar.setFillColor(&NSColor::textBackgroundColor().colorWithAlphaComponent(0.3));
    bar.setContentViewMargins(NSSize::new(14.0, 6.0));
    let v: &NSView = &row;
    bar.setContentView(Some(v));
    (bar, field, extras)
}

/// The sections in a vertical stack padded 10 sideways, and the sessions
/// in tag order.
#[allow(clippy::too_many_arguments)]
fn sections_view(
    mtm: MainThreadMarker,
    target: &HeaderTarget,
    secs: &[(RecencyBucket, Vec<HistoryRow>)],
    results: &HashMap<String, SessionSearchResult>,
    collapsed: &HashSet<RecencyBucket>,
    show_all: &HashSet<RecencyBucket>,
    feedback: &HashMap<String, String>,
    scale: f64,
) -> (Retained<NSStackView>, Vec<SessionInfo>) {
    let content = stack(mtm, true, 0.0);
    content.setAlignment(NSLayoutAttribute::Width);
    content.setEdgeInsets(NSEdgeInsets { top: 0.0, left: 10.0, bottom: 0.0, right: 10.0 });
    let mut ids = vec![];
    let now = crate::vault::now();
    for (bucket, rows) in secs {
        let bi = RecencyBucket::ALL.iter().position(|b| b == bucket).unwrap_or(0) as isize;
        let is_collapsed = collapsed.contains(bucket);
        let (title, count, chevron, tip) = st::section_header(bucket.title(), rows.len(), is_collapsed);
        // The header: chevron, the uppercase title, the count when
        // collapsed; padded 4 sideways, 10 above and 4 below. Swift's
        // `.contentShape(Rectangle())`, `.onTapGesture` and `.hudTip` sit
        // on the whole row, so the row is the one control: a press or a
        // hover anywhere on it, its empty width included, toggles or tips.
        let head = stack(mtm, false, 4.0);
        head.setEdgeInsets(NSEdgeInsets { top: 10.0, left: 4.0, bottom: 4.0, right: 4.0 });
        let chev_image = symbol_image(chevron, Some(9.0 * scale)).unwrap_or_else(NSImage::new);
        let chev = objc2_app_kit::NSImageView::imageViewWithImage(&chev_image, mtm);
        // Swift tints: chevron `.secondary.opacity(0.5)`, title 0.7, count 0.6.
        chev.setContentTintColor(Some(&NSColor::secondaryLabelColor().colorWithAlphaComponent(0.5)));
        add(&head, &chev);
        add(&head, &label(mtm, &title, &sans(AppFont::Caption.size(scale), Weight::Semibold), &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.7)));
        if let Some(c) = count {
            add(&head, &chip(mtm, &c, &code(10.0 * scale, Weight::Regular), &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.6), &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.1)));
        }
        add(&head, &spacer(mtm));
        head.setIdentifier(Some(&NSString::from_str(&bi.to_string())));
        let click = unsafe {
            NSClickGestureRecognizer::initWithTarget_action(NSClickGestureRecognizer::alloc(mtm), Some(target.any()), Some(sel!(sectionToggled:)))
        };
        head.addGestureRecognizer(&click);
        super::hud_tip::hud_tip(mtm, &head, tip);
        add(&content, &head);
        if is_collapsed {
            continue;
        }
        let shown = st::visible_count(rows.len(), show_all.contains(bucket));
        for r in rows.iter().take(shown) {
            let tag = ids.len() as isize;
            ids.push(r.session.clone());
            let row = detail_row(mtm, target, r, results.get(&r.session.id), feedback.get(&r.session.id), tag, now, scale);
            add(&content, &row);
            add(&content, &divider(mtm, 0.3, 1.0));
        }
        if let Some(title) = st::show_all_title(rows.len(), show_all.contains(bucket)) {
            let b = text_button(mtm, &title, &sans(11.0 * scale, Weight::Regular), &NSColor::controlAccentColor(), target.any(), sel!(showAllToggled:));
            b.setTag(bi);
            add(&content, &b);
        }
    }
    (content, ids)
}

/// SessionDetailRow: the worktree chip and preview; the search snippet;
/// the short id, project chip, iMac chip and the time; then the feedback
/// or `>_`. Mac rows have Delete Session on right-click.
#[allow(clippy::too_many_arguments)]
fn detail_row(
    mtm: MainThreadMarker,
    target: &HeaderTarget,
    r: &HistoryRow,
    result: Option<&SessionSearchResult>,
    feedback: Option<&String>,
    tag: isize,
    now: f64,
    scale: f64,
) -> Retained<NSStackView> {
    let s = &r.session;
    let row = stack(mtm, false, 6.0);
    row.setEdgeInsets(NSEdgeInsets { top: 5.0, left: 0.0, bottom: 5.0, right: 0.0 });
    let col = stack(mtm, true, 2.0);
    let top = stack(mtm, false, 4.0);
    let tiny_code = code(10.0 * scale, Weight::Regular);
    if let Some(wt) = s.worktree_name() {
        let c = chip(mtm, &wt, &tiny_code, &NSColor::systemPurpleColor(), &NSColor::systemPurpleColor().colorWithAlphaComponent(0.15));
        super::hud_tip::hud_tip(mtm, &c, &st::worktree_tip(&wt));
        add(&top, &c);
    }
    add(&top, &line(mtm, &s.preview, &sans(12.5 * scale, Weight::Regular), &NSColor::secondaryLabelColor()));
    add(&col, &top);
    if let Some(snippet) = result.map(|r| r.snippet.as_str()).filter(|t| !t.is_empty()) {
        let f = line(mtm, snippet, &sans(11.0 * scale, Weight::Regular), &NSColor::controlAccentColor().colorWithAlphaComponent(0.8));
        f.setMaximumNumberOfLines(2);
        f.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        if let Some(cell) = f.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
        add(&col, &f);
    }
    let meta = stack(mtm, false, 4.0);
    add(&meta, &label(mtm, &st::short_id(&s.id), &tiny_code, &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.5)));
    {
        let op = st::project_chip_opacity(r.is_unclaimed);
        let c = chip(mtm, &r.project, &tiny_code, &NSColor::secondaryLabelColor().colorWithAlphaComponent(op), &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.1));
        super::hud_tip::hud_tip(mtm, &c, &st::project_tip(&r.project, r.is_unclaimed));
        add(&meta, &c);
    }
    if s.host == SessionHost::IMac {
        let c = chip(mtm, st::IMAC_CHIP, &tiny_code, &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.6), &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.1));
        super::hud_tip::hud_tip(mtm, &c, st::IMAC_CHIP_TIP);
        add(&meta, &c);
    }
    add(&meta, &spacer(mtm));
    add(&meta, &label(mtm, &abbreviated(s.timestamp, now), &tiny_code, &NSColor::secondaryLabelColor().colorWithAlphaComponent(0.5)));
    add(&col, &meta);
    add(&row, &col);
    add(&row, &spacer(mtm));
    match feedback {
        Some(text) => add(&row, &label(mtm, text, &sans(10.0 * scale, Weight::Regular), &NSColor::systemGreenColor())),
        None => {
            // Swift's white `>_` on a borderless button.
            let b = text_button(mtm, ">_", &code(9.0 * scale, Weight::Semibold), &NSColor::whiteColor(), target.any(), sel!(resumeClicked:));
            b.setTag(tag);
            super::hud_tip::hud_tip(mtm, &b, st::RESUME_TIP);
            add(&row, &b);
        }
    }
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
        unsafe { item.setTarget(Some(target.any())) };
        item.setTag(tag);
        menu.addItem(&item);
        unsafe { row.setMenu(Some(&menu)) };
    }
    row
}

/// `content` in a vertical scroll view, pinned to its top and width.
pub(super) fn scrolling(mtm: MainThreadMarker, content: &NSView) -> Retained<NSScrollView> {
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setDocumentView(Some(content));
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    let clip = scroll.contentView();
    content.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
    content.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
    content.trailingAnchor().constraintEqualToAnchor(&clip.trailingAnchor()).setActive(true);
    scroll
}

// MARK: - The popovers

/// UsagePopover, 260 wide: "Usage" and the refresh button, then the body.
fn usage_popover_content(mtm: MainThreadMarker, target: &HeaderTarget, s: &UsageSnapshot) -> Retained<NSStackView> {
    let width = crate::header::usage::POPOVER_WIDTH;
    let v = stack(mtm, true, 12.0);
    v.setEdgeInsets(NSEdgeInsets { top: 14.0, left: 14.0, bottom: 14.0, right: 14.0 });
    let head = stack(mtm, false, 8.0);
    add(&head, &label(mtm, "Usage", &sans(13.0, Weight::Semibold), &NSColor::labelColor()));
    add(&head, &spacer(mtm));
    if s.is_loading {
        add(&head, &spinner(mtm));
    } else {
        let b = symbol_button(mtm, "arrow.clockwise", 11.0, &NSColor::labelColor(), target.any(), sel!(usageRefresh:));
        b.setToolTip(Some(&NSString::from_str("Refresh now")));
        add(&head, &b);
    }
    add(&v, &head);
    head.widthAnchor().constraintEqualToConstant(width).setActive(true);
    let caption = sans(11.0, Weight::Regular);
    match s.popover(crate::vault::now()) {
        PopoverBody::NoCookie => {
            add(&v, &label(mtm, crate::header::usage::NO_COOKIE_TITLE, &sans(12.0, Weight::Medium), &NSColor::labelColor()));
            add(&v, &wrapping(mtm, crate::header::usage::NO_COOKIE_TEXT, &caption, &NSColor::secondaryLabelColor(), width));
        }
        PopoverBody::Error(e) => add(&v, &wrapping(mtm, &e, &caption, &NSColor::systemOrangeColor(), width)),
        PopoverBody::Loading => add(&v, &label(mtm, crate::header::usage::LOADING, &caption, &NSColor::secondaryLabelColor())),
        PopoverBody::Usage { warning, rows, overage, updated } => {
            if let Some(w) = warning {
                add(&v, &wrapping(mtm, &w, &caption, &NSColor::systemOrangeColor(), width));
            }
            for r in rows {
                let block = stack(mtm, true, 3.0);
                let top = stack(mtm, false, 6.0);
                add(&top, &label(mtm, &r.label, &sans(12.0, Weight::Medium), &NSColor::labelColor()));
                add(&top, &spacer(mtm));
                add(&top, &label(mtm, &r.percent, &code(11.0, Weight::Regular), &band_color(r.tint)));
                add(&block, &top);
                top.widthAnchor().constraintEqualToConstant(width).setActive(true);
                // The bar: the band's color over the secondary color at 0.2.
                let track = custom_box(mtm, Tint::Secondary(0.2), None, 0.0, 2.0);
                pin_size(&track, NSSize::new(width, 4.0));
                let fill = custom_box(mtm, Tint::Clear, None, 0.0, 2.0);
                fill.setFillColor(&band_color(r.tint));
                fill.setFrame(NSRect::new(objc2_foundation::NSPoint::new(0.0, 0.0), NSSize::new(width * r.fraction, 4.0)));
                track.addSubview(&fill);
                add(&block, &track);
                add(&block, &label(mtm, &r.reset, &sans(10.0, Weight::Regular), &NSColor::secondaryLabelColor()));
                add(&v, &block);
            }
            if let Some(o) = overage {
                add(&v, &label(mtm, &o, &caption, &NSColor::secondaryLabelColor()));
            }
            if let Some(u) = updated {
                add(&v, &label(mtm, &u, &sans(10.0, Weight::Regular), &NSColor::tertiaryLabelColor()));
            }
        }
    }
    v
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
    glyph: Retained<objc2_app_kit::NSImageView>,
    status: Retained<NSTextField>,
    switch: Retained<objc2_app_kit::NSSwitch>,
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
fn server_row(mtm: MainThreadMarker, target: &HeaderTarget, server: &RemoteControlServer, width: f64) -> Retained<NSStackView> {
    let row = stack(mtm, false, 8.0);
    let img = symbol_image(info::REMOTE_CONTROL_SYMBOL, Some(11.0));
    let glyph = match img {
        Some(img) => objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm),
        None => objc2_app_kit::NSImageView::new(mtm),
    };
    pin_size(&glyph, NSSize::new(14.0, 14.0));
    add(&row, &glyph);
    let text = stack(mtm, true, 1.0);
    add(&text, &label(mtm, info::REMOTE_CONTROL, &sans(12.0, Weight::Regular), &NSColor::labelColor()));
    let status = wrapping(mtm, &server.status(), &sans(10.0, Weight::Regular), &NSColor::secondaryLabelColor(), width - 80.0);
    add(&text, &status);
    add(&row, &text);
    add(&row, &spacer(mtm));
    let sw = objc2_app_kit::NSSwitch::new(mtm);
    sw.setControlSize(NSControlSize::Mini);
    unsafe {
        sw.setTarget(Some(target.any()));
        sw.setAction(Some(sel!(remoteControlToggled:)));
    }
    add(&row, &sw);
    let views = ServerRow { glyph, status, switch: sw };
    fill_server_row(&views, server);
    *target.ivars().server_row.borrow_mut() = Some(views);
    row
}

fn section_title(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    label(mtm, text, &sans(12.0, Weight::Semibold), &NSColor::labelColor())
}

/// InfoPopover, 320 wide, padded 14: the title, Requirements, Tabs,
/// Launch, Claude.ai Usage, Features and the GitHub link, divided.
fn info_popover_content(mtm: MainThreadMarker, target: &HeaderTarget, inp: &InfoInputs) -> Retained<NSStackView> {
    let width = info::WIDTH - 2.0 * info::PADDING;
    let v = stack(mtm, true, 12.0);
    v.setEdgeInsets(NSEdgeInsets { top: info::PADDING, left: info::PADDING, bottom: info::PADDING, right: info::PADDING });
    add(&v, &label(mtm, info::TITLE, &sans(15.0, Weight::Semibold), &NSColor::labelColor()));
    add(&v, &divider(mtm, 1.0, width));

    let req = stack(mtm, true, 6.0);
    add(&req, &section_title(mtm, info::REQUIREMENTS));
    for r in info::status_rows(inp.cli, inp.fira) {
        let row = stack(mtm, false, 8.0);
        if let Some(img) = symbol_image(r.symbol, Some(12.0)) {
            let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&named_color(r.color)));
            pin_size(&iv, NSSize::new(14.0, 14.0));
            add(&row, &iv);
        }
        let l = label(mtm, r.label, &sans(12.0, Weight::Medium), &NSColor::labelColor());
        l.widthAnchor().constraintEqualToConstant(90.0).setActive(true);
        add(&row, &l);
        add(&row, &label(mtm, r.detail, &sans(11.0, Weight::Regular), &NSColor::secondaryLabelColor()));
        add(&req, &row);
    }
    add(&v, &req);
    add(&v, &divider(mtm, 1.0, width));

    let tabs_s = stack(mtm, true, 6.0);
    add(&tabs_s, &section_title(mtm, info::TABS));
    for (i, tab) in FixedTab::ALL.iter().enumerate() {
        let (md, has_switch) = info::tab_row(*tab);
        let row = stack(mtm, false, 8.0);
        let text = format!("{md} {}", tab.detail());
        add(&row, &highlighted_text(mtm, &text, &sans(11.0, Weight::Regular), &NSColor::labelColor(), width - 50.0));
        add(&row, &spacer(mtm));
        if has_switch {
            let sw = objc2_app_kit::NSSwitch::new(mtm);
            sw.setControlSize(NSControlSize::Mini);
            sw.setState(if inp.hidden.contains(tab.raw_value()) { 0 } else { 1 });
            sw.setTag(i as isize);
            unsafe {
                sw.setTarget(Some(target.any()));
                sw.setAction(Some(sel!(tabToggled:)));
            }
            add(&row, &sw);
        }
        add(&tabs_s, &row);
    }
    add(&v, &tabs_s);
    add(&v, &divider(mtm, 1.0, width));

    // Launch: the permission mode picker and the Remote Control server's
    // row, whose glyph color carries its state.
    let launch_s = stack(mtm, true, 6.0);
    add(&launch_s, &section_title(mtm, info::LAUNCH));
    let row = stack(mtm, false, 8.0);
    add(&row, &label(mtm, info::PERMISSION_MODE, &sans(11.0, Weight::Regular), &NSColor::labelColor()));
    let picker = NSPopUpButton::new(mtm);
    picker.setPullsDown(false);
    for (i, m) in LaunchPermissionMode::ALL.iter().enumerate() {
        picker.addItemWithTitle(&NSString::from_str(m.title()));
        if let Some(item) = picker.lastItem() {
            item.setTag(i as isize);
            if let Some(img) = symbol_image(m.symbol(), Some(11.0)) {
                item.setImage(Some(&img));
            }
        }
    }
    picker.selectItemWithTag(LaunchPermissionMode::ALL.iter().position(|m| *m == inp.mode).unwrap_or(0) as isize);
    picker.setControlSize(NSControlSize::Small);
    unsafe {
        picker.setTarget(Some(target.any()));
        picker.setAction(Some(sel!(permissionPicked:)));
    }
    add(&row, &picker);
    add(&launch_s, &row);
    add(&launch_s, &server_row(mtm, target, &inp.server, width));
    add(&v, &launch_s);
    add(&v, &divider(mtm, 1.0, width));

    let usage_s = stack(mtm, true, 6.0);
    add(&usage_s, &section_title(mtm, info::USAGE));
    match info::cookie_row(inp.has_cookie, "") {
        CookieRow::Configured => {
            let row = stack(mtm, false, 8.0);
            if let Some(img) = symbol_image("checkmark.circle.fill", Some(12.0)) {
                let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
                iv.setContentTintColor(Some(&NSColor::systemGreenColor()));
                add(&row, &iv);
            }
            add(&row, &label(mtm, info::COOKIE_CONFIGURED, &sans(11.0, Weight::Regular), &NSColor::labelColor()));
            add(&row, &spacer(mtm));
            add(&row, &text_button(mtm, info::COOKIE_REMOVE, &sans(11.0, Weight::Regular), &NSColor::systemRedColor(), target.any(), sel!(cookieRemove:)));
            add(&usage_s, &row);
        }
        CookieRow::Entry { save_enabled } => {
            add(&usage_s, &wrapping(mtm, info::COOKIE_EXPLANATION, &sans(11.0, Weight::Regular), &NSColor::secondaryLabelColor(), width));
            let row = stack(mtm, false, 8.0);
            // A secure field: what is typed is never shown or read back.
            let field = objc2_app_kit::NSSecureTextField::new(mtm);
            field.setPlaceholderString(Some(&NSString::from_str(info::COOKIE_PLACEHOLDER)));
            field.setFont(Some(&code(11.0, Weight::Regular)));
            unsafe { field.setDelegate(Some(ProtocolObject::from_ref(target))) };
            add(&row, &field);
            let save = unsafe {
                NSButton::buttonWithTitle_target_action(&NSString::from_str(info::COOKIE_SAVE), Some(target.any()), Some(sel!(cookieSave:)), mtm)
            };
            save.setControlSize(NSControlSize::Small);
            save.setEnabled(save_enabled);
            save.setTag(COOKIE_SAVE_TAG);
            add(&row, &save);
            add(&usage_s, &row);
            *target.ivars().cookie_field.borrow_mut() = Some(Retained::into_super(field));
        }
    }
    add(&v, &usage_s);
    add(&v, &divider(mtm, 1.0, width));

    let feats = stack(mtm, true, 6.0);
    add(&feats, &section_title(mtm, info::FEATURES));
    for (symbol, md) in info::FEATURE_ROWS {
        let row = stack(mtm, false, 8.0);
        if let Some(img) = symbol_image(symbol, Some(11.0)) {
            let iv = objc2_app_kit::NSImageView::imageViewWithImage(&img, mtm);
            iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            pin_size(&iv, NSSize::new(14.0, 14.0));
            add(&row, &iv);
        }
        add(&row, &highlighted_text(mtm, md, &sans(11.0, Weight::Regular), &NSColor::labelColor(), width - 22.0));
        add(&feats, &row);
    }
    let toggle = super::dancing_text::dancing_text_toggle(mtm, &UserDefaults::standard());
    add(&feats, &toggle);
    add(&v, &feats);
    add(&v, &divider(mtm, 1.0, width));

    let links = stack(mtm, false, 12.0);
    add(&links, &text_button(mtm, "GitHub", &sans(11.0, Weight::Regular), &NSColor::linkColor(), target.any(), sel!(openGitHub:)));
    add(&v, &links);
    v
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
    if let Some(first) = visible.first() {
        if !visible.contains(&target.ivars().active.get()) {
            target.ivars().active.set(*first);
        }
    }
    let root = stack(mtm, true, 0.0);
    root.setAlignment(NSLayoutAttribute::Width);
    // The header sits in the title bar strip (.fullSizeContentView).
    add(&root, &header_bar(mtm, target, visible, &target.snapshot()));
    let d = divider(mtm, DIVIDER_OPACITY, 1.0);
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

/// HUDContentView's section header (`.contentShape(Rectangle())`,
/// `.onTapGesture`, `.hudTip` on the whole HStack): the first section
/// collapsed, so its count shows, laid out 380 wide; then the header hit
/// at the middle of each of its parts (chevron, title, count, the empty
/// width). Each press must land in the header and on no control of its
/// own, so the header's recognizer takes it; the header carries the one
/// tip's tracking area.
fn section_header_probe(mtm: MainThreadMarker, target: &HeaderTarget, now: f64) -> String {
    let secs = sample_rows(now);
    let Some((first, _)) = secs.first() else { return "sessions section header: no sections".into() };
    let collapsed: HashSet<RecencyBucket> = [*first].into();
    let (list, _) = sections_view(mtm, target, &secs, &HashMap::new(), &collapsed, &HashSet::new(), &HashMap::new(), 1.0);
    list.setFrameSize(NSSize::new(380.0, 600.0));
    list.layoutSubtreeIfNeeded();
    let Some(head) = list.arrangedSubviews().iter().find(|v| v.identifier().is_some()) else {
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
    let holds = parts.len() == 4 && parts.iter().all(|p| p == "1") && head.gestureRecognizers().count() == 1 && head.trackingAreas().count() == 1;
    format!(
        "sessions section header: parts toggle the section=[{}] recognizers={} tip areas={} holds={holds}",
        parts.join(","),
        head.gestureRecognizers().count(),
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
    let (list, ids) = sections_view(mtm, &target, &sample_rows(now), &HashMap::new(), &HashSet::new(), &HashSet::new(), &HashMap::new(), 1.0);
    lines.push(format!("sessions tab: rows={} text=\"{}\"", ids.len(), summary(&list)));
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
    if let Some(row) = target.ivars().server_row.borrow().as_ref() {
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
