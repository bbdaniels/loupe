//! The app shell's AppKit (slice V1): every window, menu and status item of
//! LoupeHUDApp.swift, HUDPanelController.swift, AskBoxWatch.swift's panel
//! and Tooltip.swift, built from the plain values of [`crate::shell`].
//!
//! [`run`] is the helper as the Swift app runs it: the gem and its context
//! menu, the chevron, the hotkeys, the ask box under the gem and the
//! dictation light, the `loupe` links, the parent watch and the teardown,
//! in `system::launch`'s order. [`selftest_lines`] builds each window,
//! panel, view and menu without ordering any on screen and says what was
//! built, one line each.
//!
//! Where SwiftUI draws what AppKit cannot draw alike, the nearest AppKit is
//! used and the difference named where it is made (and listed as deferred
//! in the slice's report): the ask box's `.regularMaterial` is the popover
//! material, its link button a borderless button in the link color.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, ClassType, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSControlSize,
    NSEvent, NSEventMask, NSEventType, NSFont, NSFontWeightSemibold, NSImage, NSImageSymbolConfiguration, NSLayoutAttribute,
    NSMenu, NSMenuItem, NSPanel, NSScreen, NSScrollView, NSStackView, NSStackViewDistribution,
    NSStatusBar, NSStatusItem, NSTextField, NSTitlePosition, NSUserInterfaceLayoutOrientation,
    NSVariableStatusItemLength, NSSquareStatusItemLength, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowButton,
    NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSArray, NSDistributedNotificationCenter, NSEdgeInsets, NSMutableAttributedString, NSNotification,
    NSNotificationSuspensionBehavior, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};

use super::kit::Faded;
use super::{hud_background, piece};
use crate::askbox::ask_box::{self, Phase};
use crate::askbox::dictation::{self, DictationWatch, Update};
use crate::askbox::session::AskSession;
use crate::askbox::watch::{AskBoxWatch, BoxDisplay, FrontReaders, HttpHeliumList};
use crate::askbox::{SystemClock, UserInfo};
use crate::platform::accessibility::{AxWindowTitles, SystemPermissions};
use crate::platform::key_monitors;
use crate::platform::logger::{Level, Logger};
use crate::platform::main_thread;
use crate::platform::timers::RunLoopTimer;
use crate::system::menu_bar_hiding::MenuBarHiding;
use crate::platform::workspace::{AppKitWorkspace, WorkspaceFrontApp};
use crate::procs::classifier::ClassifiedWorker;
use crate::procs::gate::{GateRunner, SystemGate};
use crate::procs::host_procs::HostProcs;
use crate::procs::monitor::{self, ProcessControl, SystemControl};
use crate::procs::parent_watch;
use crate::header::launch::launch_claude_in_projects as launch_in_projects;
use crate::platform::launch::PlatformLaunch;
use crate::platform::usage::PlatformUsage;
use crate::sessions::host::GateLive;
use crate::sessions::refresh::{HistoryHooks, SessionHistory};
use crate::terminal::agents::{live_session_ids, reap_stale_at_launch};
use crate::vault::service::SessionToFile;
use crate::shell::menu::{self, Action, Entry, Hiding, Inputs, Item};
use crate::shell::panel::{self as spec, header, WindowSpec};
use crate::shell::{ask_box_view, status_items, tooltip, urls, SUBSYSTEM};
use crate::system::hotkeys::Shortcut;
use crate::system::launch::{self, LaunchSteps, TearDown};
use crate::system::panel::{toggle_action, PanelAction, Rect};
use crate::terminal::agents::{AgentsDeps, AgentsService};
use crate::vault::service::VaultProjectService;
use crate::vault::tab_filing::TabFiling;
use crate::vault::tree::SessionMenuEntry;
use crate::terminal::wezterm::{SystemWezTerm, BUNDLE_IDENTIFIER};
use crate::terminal::SystemPrograms;

// MARK: - Geometry

fn rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

fn ns_rect(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height))
}

// MARK: - Windows

/// A panel made and set as `spec` says. Never ordered front here.
pub fn make_window(mtm: MainThreadMarker, s: &WindowSpec) -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(s.content_size.0, s.content_size.1)),
        NSWindowStyleMask(s.style_mask as usize),
        NSBackingStoreType::Buffered,
        s.defer,
    );
    apply_spec(&panel, s);
    panel
}

/// Every setting of `spec` but the content size, style and `defer:` the
/// panel was made with (the inline editor's panel subclass is made apart).
pub fn apply_spec(panel: &NSPanel, s: &WindowSpec) {
    unsafe { panel.setReleasedWhenClosed(s.released_when_closed) };
    panel.setLevel(s.level);
    panel.setFloatingPanel(s.floating_panel);
    panel.setHidesOnDeactivate(s.hides_on_deactivate);
    panel.setAllowsToolTipsWhenApplicationIsInactive(s.tool_tips_when_inactive);
    panel.setCollectionBehavior(NSWindowCollectionBehavior(s.collection_behavior as usize));
    panel.setOpaque(s.opaque);
    panel.setHasShadow(s.has_shadow);
    panel.setTitlebarAppearsTransparent(s.titlebar_transparent);
    if s.title_hidden {
        panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    }
    if s.window_buttons_hidden {
        for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(b) = panel.standardWindowButton(kind) {
                b.setHidden(true);
            }
        }
    }
    panel.setMovableByWindowBackground(s.movable_by_background);
    if let Some((w, h)) = s.min_size {
        panel.setMinSize(NSSize::new(w, h));
    }
}

/// `HUDPanelController.createPanel`: the spec, the hud background and the
/// right third of the main screen (else the first) on every launch.
pub fn hud_panel(mtm: MainThreadMarker) -> Retained<NSPanel> {
    let panel = make_window(mtm, &spec::hud_panel());
    panel.setBackgroundColor(Some(&hud_background()));
    let main = NSScreen::mainScreen(mtm).map(|s| rect(s.visibleFrame()));
    let first = NSScreen::screens(mtm).iter().next().map(|s| rect(s.visibleFrame()));
    if let Some(f) = spec::launch_frame(main, first) {
        panel.setFrame_display(ns_rect(f), false);
    }
    panel
}

fn style_names(m: u64) -> String {
    super::style_names(NSWindowStyleMask(m as usize))
}

fn behavior_names(b: u64) -> String {
    super::behavior_names(NSWindowCollectionBehavior(b as usize))
}

/// The selftest's line for a window.
fn window_line(name: &str, panel: &NSPanel, content: &str) -> String {
    format!(
        "window {name}: level={} styleMask={:#x} ({}) collectionBehavior={:#x} ({}) visible={} content={content}",
        panel.level(),
        panel.styleMask().0,
        style_names(panel.styleMask().0 as u64),
        panel.collectionBehavior().0,
        behavior_names(panel.collectionBehavior().0 as u64),
        panel.isVisible(),
    )
}

fn class_name(o: &AnyObject) -> String {
    o.class().name().to_string_lossy().into_owned()
}

// MARK: - The title-bar strip

/// StripHostingTests' window: 380 by 420, titled, closable, resizable,
/// full size content, its titlebar transparent and title hidden, then its
/// frame set to 380 by 452. Never ordered front.
pub(super) fn strip_panel(mtm: MainThreadMarker) -> Retained<NSPanel> {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(380.0, 420.0)),
        NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitlebarAppearsTransparent(true);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setFrame_display(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(380.0, 452.0)), false);
    panel
}

/// StripHostingTests' fixture, built and probed without ordering it front:
/// a 380 by 420 panel, titled, closable, resizable, full size content, its
/// titlebar transparent and title hidden; a 25-point control at the
/// header's right end; then the frame set to 380 by 452 and the frame view
/// hit-tested in the info button's middle. Swift orders the window front
/// first; the selftest never does, so what AppKit lays out off screen is
/// what is probed.
pub fn strip_check(mtm: MainThreadMarker) -> String {
    let panel = strip_panel(mtm);
    let Some(content) = panel.contentView() else { return "window strip: no content view".into() };
    let size = content.bounds().size;
    let control = NSButton::new(mtm);
    control.setFrame(ns_rect(spec::header_control_frame(size.width, size.height)));
    content.addSubview(&control);
    let frame = panel.frame();
    let layout = panel.contentLayoutRect();
    let (x, y) = spec::strip_probe_point(frame.size.width, frame.size.height);
    let hit = unsafe { content.superview() }.and_then(|frame_view| frame_view.hitTest(NSPoint::new(x, y)));
    let kind = match hit.as_deref() {
        None => spec::StripHit::Nothing,
        Some(h) if std::ptr::eq(h, &*content) => spec::StripHit::ContentView,
        Some(h) if std::ptr::eq(h, Retained::as_ptr(&control).cast::<NSView>()) => spec::StripHit::Control,
        Some(_) => spec::StripHit::Other,
    };
    let holds = spec::strip_holds(frame.size.height, layout.size.height, kind);
    let line = window_line(
        "strip",
        &panel,
        &format!(
            "frame={}x{} titleBar={} hit={} ({kind:?}) holds={holds}",
            frame.size.width,
            frame.size.height,
            frame.size.height - layout.size.height,
            hit.as_deref().map_or_else(|| "none".to_string(), |h| class_name(h.as_ref())),
        ),
    );
    panel.close();
    line
}

// MARK: - The ask box

define_class!(
    // AskBoxView's ClickThroughHostingView: the first click acts even when
    // the app is not active, and a click anywhere but on a button closes
    // the box (SwiftUI's `.onTapGesture`, under which buttons keep theirs).
    #[unsafe(super(NSVisualEffectView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudAskBoxView"]
    pub struct AskBoxContent;

    impl AskBoxContent {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            let click = NSApplication::sharedApplication(self.mtm())
                .currentEvent()
                .is_some_and(|e| matches!(e.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseUp));
            match hit {
                // Neither a button nor the text's scroller: the box takes the
                // click.
                Some(h) if click && !h.isKindOfClass(NSButton::class()) && !h.isKindOfClass(objc2_app_kit::NSScroller::class()) => {
                    let me: &NSView = self;
                    Some(me.retain())
                }
                other => other,
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            close_box();
        }
    }
);

impl AskBoxContent {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn tone_color(t: ask_box_view::Tone) -> Retained<NSColor> {
    match t {
        ask_box_view::Tone::Blue => NSColor::systemBlueColor(),
        ask_box_view::Tone::Primary => NSColor::labelColor(),
        ask_box_view::Tone::Secondary => NSColor::secondaryLabelColor(),
    }
}

fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, width: Option<f64>) -> Retained<NSTextField> {
    let s = NSString::from_str(text);
    let field = match width {
        Some(_) => NSTextField::wrappingLabelWithString(&s, mtm),
        None => NSTextField::labelWithString(&s, mtm),
    };
    field.setFont(Some(font));
    field.setTextColor(Some(color));
    field.setSelectable(false);
    if let Some(w) = width {
        field.setPreferredMaxLayoutWidth(w);
    }
    field
}

fn vstack(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setSpacing(spacing);
    stack
}

/// The box's view for `phase`. `scroll` is the scroll view's height when
/// the text scrolls ([`ask_box_view::height`]).
fn box_view(mtm: MainThreadMarker, target: &ShellTarget, phase: &Phase, scroll: Option<f64>) -> Retained<AskBoxContent> {
    let t = ask_box_view::text(phase);
    let inner = ask_box_view::WIDTH - 2.0 * ask_box_view::PADDING;
    let view = AskBoxContent::new(mtm);
    // `.regularMaterial` has no AppKit twin; the popover material is the
    // nearest (a visible difference, deferred).
    view.setMaterial(NSVisualEffectMaterial::Popover);
    view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    view.setState(NSVisualEffectState::Active);
    view.setWantsLayer(true);
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![&*view, layer] };
    if let Some(layer) = layer {
        let _: () = unsafe { msg_send![&*layer, setCornerRadius: ask_box_view::CORNER_RADIUS] };
        let _: () = unsafe { msg_send![&*layer, setMasksToBounds: true] };
    }

    let column = vstack(mtm, ask_box_view::SPACING);
    column.setEdgeInsets(NSEdgeInsets {
        top: ask_box_view::PADDING,
        left: ask_box_view::PADDING,
        bottom: ask_box_view::PADDING,
        right: ask_box_view::PADDING,
    });
    column.setTranslatesAutoresizingMaskIntoConstraints(false);

    // The label row: the phase on the left, "Open session" on the right.
    let row = NSStackView::new(mtm);
    row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    row.setDistribution(NSStackViewDistribution::EqualSpacing);
    let semibold = NSFont::systemFontOfSize_weight(ask_box_view::LABEL_FONT_SIZE, unsafe { NSFontWeightSemibold });
    row.addArrangedSubview(&label(mtm, t.label, &semibold, &tone_color(t.label_tone), None));
    if t.shows_open_session {
        let open = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(""), Some(target), Some(sel!(askOpen:)), mtm)
        };
        open.setBordered(false);
        // SwiftUI's `.link` button style: here a borderless button in the
        // link color (a visible difference, deferred).
        open.setAttributedTitle(&piece(
            "Open session",
            &NSColor::linkColor(),
            &NSFont::systemFontOfSize(ask_box_view::LABEL_FONT_SIZE),
        ));
        row.addArrangedSubview(&open);
    }
    // The button pads its title 2 at each side, which SwiftUI's does not.
    let pad = if t.shows_open_session { 2.0 } else { 0.0 };
    row.widthAnchor().constraintEqualToConstant(inner + pad).setActive(true);
    column.addArrangedSubview(&row);

    let font = NSFont::systemFontOfSize(ask_box_view::TEXT_FONT_SIZE);
    let texts = vstack(mtm, ask_box_view::SPACING);
    if t.shows_question() {
        texts.addArrangedSubview(&label(mtm, &t.question, &font, &tone_color(t.question_tone), Some(inner)));
    }
    if let Some(answer) = &t.answer {
        texts.addArrangedSubview(&label(mtm, answer, &font, &NSColor::labelColor(), Some(inner)));
    }
    match scroll {
        None => column.addArrangedSubview(&texts),
        Some(h) => {
            let scroller = NSScrollView::new(mtm);
            scroller.setHasVerticalScroller(true);
            scroller.setDrawsBackground(false);
            let fit = texts.fittingSize();
            texts.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(inner, fit.height)));
            scroller.setDocumentView(Some(&texts));
            scroller.widthAnchor().constraintEqualToConstant(inner).setActive(true);
            scroller.heightAnchor().constraintEqualToConstant(h).setActive(true);
            // The stack view is flipped, so its top is at the origin: the
            // text starts at its top, as SwiftUI's ScrollView does.
            texts.scrollPoint(NSPoint::new(0.0, 0.0));
            column.addArrangedSubview(&scroller);
        }
    }

    if t.can_decide {
        let buttons = NSStackView::new(mtm);
        buttons.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        for (title, action) in [("Allow", sel!(askAllow:)), ("Deny", sel!(askDeny:))] {
            let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(target), Some(action), mtm) };
            b.setControlSize(NSControlSize::Small);
            buttons.addArrangedSubview(&b);
        }
        column.addArrangedSubview(&buttons);
    }

    view.addSubview(&column);
    column.leadingAnchor().constraintEqualToAnchor(&view.leadingAnchor()).setActive(true);
    column.trailingAnchor().constraintEqualToAnchor(&view.trailingAnchor()).setActive(true);
    column.topAnchor().constraintEqualToAnchor(&view.topAnchor()).setActive(true);
    column.bottomAnchor().constraintEqualToAnchor(&view.bottomAnchor()).setActive(true);
    view.widthAnchor().constraintEqualToConstant(ask_box_view::WIDTH).setActive(true);
    view
}

/// The view for `phase` at its height (`sizeThatFits`, capped, the text
/// scrolling past it), and that height and the scroll height.
fn sized_box_view(
    mtm: MainThreadMarker,
    target: &ShellTarget,
    phase: &Phase,
) -> (Retained<AskBoxContent>, ask_box_view::BoxHeight) {
    let view = box_view(mtm, target, phase, None);
    let fitting = view.fittingSize().height;
    let h = ask_box_view::height(fitting, ask_box_view::text(phase).can_decide);
    match h.scroll {
        None => (view, h),
        Some(_) => (box_view(mtm, target, phase, h.scroll), h),
    }
}

/// `AskBoxWatch.show`: the content made afresh, sized, placed under the
/// gem's window and ordered front without taking key; hidden for
/// `Phase::Hidden` or when there is no gem to sit under.
fn show_box(phase: &Phase) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some((target, anchor, panel)) = with_shell(|s| {
        let anchor = s.gem.as_ref().and_then(|g| g.button(mtm)).and_then(|b| b.window());
        let panel = s.ask_panel.get_or_insert_with(|| make_window(mtm, &ask_box_view::panel())).clone();
        (s.target.clone(), anchor, panel)
    }) else {
        return;
    };
    if !ask_box_view::shows(phase, anchor.is_some()) {
        panel.orderOut(None);
        return;
    }
    let anchor = anchor.expect("checked by shows");
    let (view, h) = sized_box_view(mtm, &target, phase);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    let v: &NSView = &view;
    panel.setContentView(Some(v));
    let screen = anchor.screen().map(|s| rect(s.visibleFrame()));
    let main = NSScreen::mainScreen(mtm).map(|s| rect(s.visibleFrame()));
    let frame = ask_box_view::frame(rect(anchor.frame()), screen, main, h.height);
    panel.setFrame_display(ns_rect(frame), true);
    panel.orderFrontRegardless();
}

/// The watch's display: AskBoxWatch shows from any thread (a reply comes
/// back on the gate's), so each phase is drawn on the main thread.
struct PostedDisplay;

impl BoxDisplay for PostedDisplay {
    fn show(&mut self, phase: &Phase) {
        let phase = phase.clone();
        main_thread::post(Box::new(move || show_box(&phase)));
    }
}

fn close_box() {
    if let Some(Some(watch)) = with_shell(|s| s.ask.clone()) {
        watch.close();
    }
}

/// The box for `phase` at its size, for `--render`, in no window. The target
/// its buttons call is returned with it: a control does not keep its target.
pub(super) fn box_to_draw(mtm: MainThreadMarker, phase: &Phase) -> (Retained<ShellTarget>, Retained<NSView>, NSSize) {
    let target = ShellTarget::new(mtm);
    let (view, h) = sized_box_view(mtm, &target, phase);
    let v: &NSView = &view;
    (target, v.retain(), NSSize::new(ask_box_view::WIDTH, h.height))
}

// MARK: - The tooltip chip

/// TooltipBubble: the Fira Sans caption at `scale` on one line, on the
/// window background at 0.96, padded 7 by 4, corners of 4. Its fade is
/// [`super::hud_tip`]'s.
pub fn tooltip_chip(mtm: MainThreadMarker, text: &str, scale: f64) -> Retained<NSBox> {
    let chip = NSBox::new(mtm);
    chip.setBoxType(NSBoxType::Custom);
    chip.setTitlePosition(NSTitlePosition::NoTitle);
    chip.setBorderWidth(0.0);
    chip.setCornerRadius(tooltip::CORNER_RADIUS);
    chip.setFillColor(&NSColor::windowBackgroundColor().faded(tooltip::BACKGROUND_OPACITY));
    chip.setContentViewMargins(NSSize::new(tooltip::PADDING.0, tooltip::PADDING.1));
    let font = super::header::app_font(crate::header::scale::AppFont::Caption, scale);
    let l = label(mtm, text, &font, &NSColor::labelColor(), None);
    l.setMaximumNumberOfLines(1);
    let v: &NSView = &l;
    chip.setContentView(Some(v));
    chip.sizeToFit();
    chip
}

// MARK: - The context menu

/// `twoLine(top, bottom, dim:)`.
fn two_line(t: &menu::TwoLine) -> Retained<NSMutableAttributedString> {
    let s = NSMutableAttributedString::new();
    let top_color = if t.dim { NSColor::secondaryLabelColor() } else { NSColor::labelColor() };
    s.appendAttributedString(&piece(&t.top, &top_color, &NSFont::menuFontOfSize(0.0)));
    if !t.bottom.is_empty() {
        s.appendAttributedString(&piece(
            &format!("\n{}", t.bottom),
            &NSColor::secondaryLabelColor(),
            &NSFont::menuFontOfSize(NSFont::smallSystemFontSize()),
        ));
    }
    s
}

fn menu_item(mtm: MainThreadMarker, item: &Item, tag: isize, target: &ShellTarget) -> Retained<NSMenuItem> {
    let action = item.action.map(|_| sel!(menuItem:));
    let m = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&item.title),
            action,
            &NSString::from_str(item.key),
        )
    };
    if let Some(t) = &item.two_line {
        m.setAttributedTitle(Some(&two_line(t)));
    }
    if item.action.is_some() {
        unsafe { m.setTarget(Some(target)) };
        m.setTag(tag);
    }
    m.setEnabled(item.enabled);
    m.setState(if item.on { objc2_app_kit::NSControlStateValueOn } else { objc2_app_kit::NSControlStateValueOff });
    if let Some(tip) = &item.tooltip {
        m.setToolTip(Some(&NSString::from_str(tip)));
    }
    m
}

/// The menu for `entries`; each item's tag is its index in the actions
/// returned with it. Items are enabled as `entries` says (no autoenabling:
/// Swift's headers and the footer are disabled by hand, its actions all
/// have a target).
fn build_menu(mtm: MainThreadMarker, entries: &[Entry], target: &ShellTarget) -> (Retained<NSMenu>, Vec<Action>) {
    let m = NSMenu::new(mtm);
    m.setAutoenablesItems(false);
    let mut actions = Vec::new();
    for e in entries {
        match e {
            Entry::Separator => m.addItem(&NSMenuItem::separatorItem(mtm)),
            Entry::Item(item) => {
                let tag = actions.len() as isize;
                if let Some(a) = item.action {
                    actions.push(a);
                }
                m.addItem(&menu_item(mtm, item, tag, target));
            }
        }
    }
    (m, actions)
}

fn menu_line(name: &str, m: &NSMenu) -> String {
    let mut titles = Vec::new();
    let mut separators = 0;
    for item in m.itemArray().iter() {
        if item.isSeparatorItem() {
            separators += 1;
        } else {
            let state = if item.isEnabled() { "" } else { " (disabled)" };
            titles.push(format!("{}{state}", item.title()));
        }
    }
    format!("menu {name}: items={} separators={separators} titles=[{}]", m.numberOfItems(), titles.join("; "))
}

// MARK: - The shell's state

#[derive(Clone, Copy, Debug)]
enum Hotkey {
    TogglePanel,
    RevealMenuBarItems,
}

struct Shell {
    target: Retained<ShellTarget>,
    /// The lights file's reader. It owns the panel, and its list is built
    /// with it but not shown.
    lights: Option<Retained<super::Target>>,
    panel: Option<Retained<NSPanel>>,
    gem: Option<Retained<NSStatusItem>>,
    gem_icons: (Option<Retained<NSImage>>, Option<Retained<NSImage>>),
    chevron: Option<Retained<NSStatusItem>>,
    hotkeys: Option<Rc<RefCell<crate::system::hotkeys::HotkeyService<Hotkey>>>>,
    agents: Option<Arc<AgentsService>>,
    ask: Option<Arc<AskBoxWatch>>,
    /// The session box's session, which the Ask tab reads and sends through.
    ask_session: Option<Arc<AskSession>>,
    ask_panel: Option<Retained<NSPanel>>,
    dictation: DictationWatch,
    dictation_timer: Option<RunLoopTimer>,
    observing: bool,
    parent: Option<parent_watch::Watch>,
    /// What the last menu's tags index.
    menu_actions: Vec<Action>,
    jobs: Vec<ClassifiedWorker>,
    orphans: Vec<ClassifiedWorker>,
    /// What the last menu's Open Sessions lines index.
    sessions: Vec<SessionMenuEntry>,
    /// `appState.vaultProjectService`: the vault's projects, which the menu
    /// files the live roster against. Started by `start_app_state`, off the
    /// main thread, and primed off it before each menu.
    projects: Arc<Mutex<VaultProjectService>>,
    /// The iMac's live roster through the gate, shared by the agents
    /// service, the launcher and the Sessions tab's resume check.
    gate_live: Option<Arc<GateLive>>,
    /// `appState.usageService`: polls from its making, as Swift's `init`.
    usage: Option<Arc<PlatformUsage>>,
    /// `appState.sessionHistoryService`, made by `connect_session_history`.
    history: Option<Arc<SessionHistory>>,
    /// VaultProjectService's `watch` and `startFallback` over the vault the
    /// service was started on (`watch_vault`).
    vault_watch: Option<crate::platform::vault_watch::VaultStream>,
    vault_fallback: Option<crate::platform::vault_watch::MainQueueTimer>,
    /// `appState.vaultIngestService`'s last snapshot, for the Vault tab, and
    /// its 30 s poll (`start_ingest`).
    ingest: Arc<Mutex<crate::vault::ingest::IngestSnapshot>>,
    ingest_timer: Option<RunLoopTimer>,
    hiding: Hiding,
}

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
    /// `--show`: the panel opens once, when the launch is done.
    static SHOW_AT_LAUNCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` on the shell's state. Never call AppKit that runs a nested
/// event loop (a menu, a modal alert) inside: take what it needs out first.
fn with_shell<R>(f: impl FnOnce(&mut Shell) -> R) -> Option<R> {
    SHELL.with(|s| s.borrow_mut().as_mut().map(f))
}

/// What the panel's header reads, once the status item made the services.
fn header_services(s: &Shell) -> Option<super::header::HeaderServices> {
    let gate_live = s.gate_live.clone()?;
    Some(super::header::HeaderServices {
        read_only: false,
        launch: Arc::new(PlatformLaunch { gate_live: gate_live.clone() }),
        gate_live,
        usage: s.usage.clone(),
        history: s.history.clone(),
        projects: s.projects.clone(),
    })
}

fn logger(category: &str) -> Logger {
    Logger::new(SUBSYSTEM, category)
}

fn beep() {
    objc2_app_kit::NSBeep();
}

define_class!(
    // The app delegate and the target of the gem, the chevron, the menu,
    // the ask box's buttons and the distributed notifications.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudShellTarget"]
    pub struct ShellTarget;

    unsafe impl NSObjectProtocol for ShellTarget {}

    unsafe impl NSApplicationDelegate for ShellTarget {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _n: &NSNotification) {
            let env: HashMap<String, String> = std::env::vars().collect();
            launch::did_finish_launching(&mut Launch { mtm: self.mtm() }, &SystemPermissions, &env);
            if SHOW_AT_LAUNCH.with(|s| s.replace(false)) {
                toggle_panel(self.mtm());
            }
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _n: &NSNotification) {
            launch::tear_down(&mut Down);
        }

        /// Files and `loupe` links opened with the helper.
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, list: &NSArray<NSURL>) {
            let all: Vec<String> =
                list.iter().filter_map(|u| u.absoluteString()).map(|s| s.to_string()).collect();
            let (files, links) = urls::split(&all);
            if !files.is_empty() {
                super::editor::open_urls(self.mtm(), &files);
            }
            if let Some(Some(agents)) = with_shell(|s| s.agents.clone()) {
                for url in links {
                    agents.open_session_link(&url);
                }
            }
        }
    }

    impl ShellTarget {
        #[unsafe(method(gemClicked:))]
        fn gem_clicked(&self, _sender: Option<&AnyObject>) {
            let event = NSApplication::sharedApplication(self.mtm()).currentEvent();
            let kind = match event.map(|e| e.r#type()) {
                Some(NSEventType::RightMouseUp) => status_items::ClickEvent::RightMouseUp,
                Some(_) => status_items::ClickEvent::Other,
                None => status_items::ClickEvent::None,
            };
            match status_items::gem_click(kind) {
                status_items::GemClick::ContextMenu => show_context_menu(self.mtm()),
                status_items::GemClick::TogglePanel => toggle_panel(self.mtm()),
            }
        }

        #[unsafe(method(chevronClicked:))]
        fn chevron_clicked(&self, _sender: Option<&AnyObject>) {
            reveal_menu_bar_items();
        }

        #[unsafe(method(menuItem:))]
        fn menu_item(&self, sender: &NSMenuItem) {
            menu_action(self.mtm(), sender.tag());
        }

        #[unsafe(method(askAllow:))]
        fn ask_allow(&self, _sender: Option<&AnyObject>) {
            if let Some(Some(w)) = with_shell(|s| s.ask.clone()) {
                w.decide(true);
            }
        }

        #[unsafe(method(askDeny:))]
        fn ask_deny(&self, _sender: Option<&AnyObject>) {
            if let Some(Some(w)) = with_shell(|s| s.ask.clone()) {
                w.decide(false);
            }
        }

        #[unsafe(method(askOpen:))]
        fn ask_open(&self, _sender: Option<&AnyObject>) {
            if let Some(Some(w)) = with_shell(|s| s.ask.clone()) {
                w.open();
            }
        }

        #[unsafe(method(askNote:))]
        fn ask_note(&self, n: &NSNotification) {
            let info = user_info(n);
            if let Some(Some(w)) = with_shell(|s| s.ask.clone()) {
                w.received(info.as_ref());
            }
        }

        #[unsafe(method(dictationNote:))]
        fn dictation_note(&self, n: &NSNotification) {
            let info = user_info(n);
            let now = crate::procs::now();
            if let Some(u) = with_shell(|s| s.dictation.received(info.as_ref(), now)) {
                apply_dictation(self.mtm(), u);
            }
        }
    }
);

impl ShellTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

/// A notification's userInfo as the watches read it: its string values.
fn user_info(n: &NSNotification) -> Option<UserInfo> {
    let dict = n.userInfo()?;
    let (keys, values) = dict.to_vecs();
    let mut info = UserInfo::new();
    for (k, v) in keys.iter().zip(values.iter()) {
        if let (Some(k), Some(v)) = (k.downcast_ref::<NSString>(), v.downcast_ref::<NSString>()) {
            info.insert(k.to_string(), serde_json::Value::String(v.to_string()));
        }
    }
    Some(info)
}

// MARK: - The vault watch

/// VaultProjectService's `watch(vault)` and `startFallback()`: an FSEvents
/// stream and the 60 second timer, each rescanning off the main thread and
/// then redrawing the Projects tab. A vault started again replaces both
/// (Swift's `stopWatching` first). Main thread only.
pub(super) fn watch_vault(vault: &str) {
    use crate::platform::vault_watch::{MainQueueTimer, VaultStream};
    let Some(projects) = with_shell(|s| s.projects.clone()) else { return };
    let rescan = move || {
        let projects = projects.clone();
        Box::new(move || {
            let projects = projects.clone();
            std::thread::spawn(move || {
                crate::projects::actions::rescan(&projects);
                super::projects::changed();
            });
        }) as Box<dyn Fn()>
    };
    let stream = VaultStream::start(vault, rescan());
    let timer = MainQueueTimer::vault_fallback(rescan());
    with_shell(|s| {
        s.vault_watch = stream;
        s.vault_fallback = Some(timer);
    });
}

// MARK: - The panel

/// `HUDPanelController.toggle`.
fn toggle_panel(mtm: MainThreadMarker) {
    // Made here, at the first toggle, as `show()` makes it; the toggle
    // then reads a panel not yet shown, which shows it.
    let Some(Some(panel)) = with_shell(|s| {
        let lights = s.lights.clone()?;
        let services = header_services(s);
        let projects_deps = super::projects::ProjectsDeps {
            projects: s.projects.clone(),
            agents: s.agents.clone(),
            history: s.history.clone(),
            fx: Arc::new(crate::platform::projects::PlatformProjects {
                agents: s.agents.clone(),
                gate_live: s.gate_live.clone(),
            }),
            read_only: false,
        };
        let today_deps = super::today::TodayDeps { projects: s.projects.clone(), read_only: false };
        let ask_deps = super::ask::AskDeps { session: s.ask_session.clone(), agents: s.agents.clone() };
        Some(spec::panel_to_show(&mut s.panel, || {
            // HUDContentView: the header, then the active tab's body, the
            // Projects tab first (VaultTabView). The lights list is
            // still built, and owns the panel, but is no longer shown.
            super::build_with(mtm, &lights, |body| match services {
                Some(services) => {
                    let bodies = super::header::TabBodies {
                        projects: super::projects::projects_view(mtm, projects_deps),
                        today: super::today::today_view(mtm, today_deps),
                        ask: super::ask::ask_view(mtm, ask_deps),
                    };
                    super::header::panel_content(mtm, services, bodies)
                }
                None => body.retain(),
            })
        }))
    }) else {
        return;
    };
    let visible = panel.isVisible();
    let on_space = panel.isOnActiveSpace();
    let uncovered = panel.occlusionState().contains(NSWindowOcclusionState::Visible);
    let action = toggle_action(visible, on_space, uncovered);
    logger(spec::PANEL_LOG_CATEGORY)
        .log_public(Level::Info, &spec::toggle_log_line(visible, on_space, uncovered, panel.isKeyWindow(), action));
    match action {
        PanelAction::Hide => panel.orderOut(None),
        PanelAction::Show => {
            panel.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
    }
}

// MARK: - Menu bar hiding

thread_local! {
    /// `menuBarHiding`. Swift makes it with the app delegate, which
    /// resolves MenuBarClientCore at launch; here it is made on first use,
    /// which is the chevron's making at launch.
    static HIDING: RefCell<Option<MenuBarHiding>> = const { RefCell::new(None) };
    /// Set by `onChange` while the state machine runs: `showChevron` reads
    /// the machine, so the chevron is redrawn once the call returns.
    static HIDING_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `MenuBarHiding()`: the real restrictor over MenuBarClientCore, the
/// standard defaults, the main bundle's identifier and the run loop's
/// timers.
fn make_hiding(mtm: MainThreadMarker) -> MenuBarHiding {
    use crate::system::menu_bar_hiding as mbh;
    // The restrictor's answers arrive on the main queue. One for a machine
    // that is gone is dropped, which invalidates a grant.
    let deliver: mbh::Deliver = Arc::new(|ticket, answer: mbh::SentAnswer| {
        let answer: mbh::Answer = answer.map(|r| r as Box<dyn mbh::MenuBarRestriction>);
        drive_hiding(move |h| h.answered(ticket, answer));
    });
    let restrictor = mbh::AssessmentModeRestrictor::new(
        crate::platform::menu_bar::ClientCore::resolve(),
        Arc::new(main_thread::DispatchMain),
        deliver,
        Box::new(mbh::menu_bar_agent_pid),
    );
    let clock = crate::platform::timers::RunLoopClock::new(mtm, Rc::new(|w| drive_hiding(move |h| h.wake(w))));
    let bundle = objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|b| b.to_string())
        .unwrap_or_else(|| mbh::DEFAULT_OWN_BUNDLE_IDENTIFIER.to_string());
    let mut h = MenuBarHiding::new(
        Box::new(restrictor),
        Box::new(crate::platform::defaults::UserDefaults::standard()),
        &bundle,
        Box::new(clock),
    );
    // `onChange = { showChevron() }`.
    h.on_change = Some(Box::new(|| HIDING_CHANGED.with(|c| c.set(true))));
    h
}

/// What the menu item and the chevron read of the machine now.
fn hiding_snapshot(h: &MenuBarHiding) -> Hiding {
    Hiding {
        is_available: h.is_available(),
        is_on: h.is_on(),
        is_remembered: h.is_remembered(),
        is_revealed: h.is_revealed(),
        last_error: h.last_error().map(str::to_string),
    }
}

/// Runs `f` on `menuBarHiding` (made if need be), then keeps the menu's
/// copy of its state and, when `onChange` fired, redraws the chevron. Never
/// called inside `with_shell`.
fn drive_hiding(f: impl FnOnce(&mut MenuBarHiding)) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let snapshot = HIDING.with(|cell| {
        let mut slot = cell.borrow_mut();
        let h = slot.get_or_insert_with(|| make_hiding(mtm));
        f(h);
        hiding_snapshot(h)
    });
    let changed = HIDING_CHANGED.with(|c| c.replace(false));
    with_shell(|s| {
        s.hiding = snapshot;
        if changed {
            if let Some(item) = &s.chevron {
                show_chevron(mtm, item, &s.hiding);
            }
        }
    });
}

/// `menuBarHiding.toggleReveal()`: the chevron and Ctrl+Opt+Cmd+B.
fn reveal_menu_bar_items() {
    drive_hiding(|h| h.toggle_reveal());
}

/// `showChevron`.
fn show_chevron(mtm: MainThreadMarker, item: &NSStatusItem, h: &Hiding) {
    let c = status_items::chevron_for(h);
    item.setVisible(c.visible);
    if let Some(button) = item.button(mtm) {
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(c.symbol),
            Some(&NSString::from_str(c.accessibility)),
        )
        .map(|image| {
            let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
                status_items::CHEVRON_POINT_SIZE,
                unsafe { NSFontWeightSemibold },
            );
            image.imageWithSymbolConfiguration(&config).unwrap_or(image)
        });
        if let Some(image) = &image {
            image.setTemplate(true);
        }
        button.setImage(image.as_deref());
        button.setToolTip(Some(&NSString::from_str(&c.tooltip)));
    }
}

// MARK: - The context menu, shown

/// `showContextMenu`: start the live roster, then, as Swift awaits
/// `primeLive` in a task before `presentContextMenu`, file it against the
/// vault's projects off the main thread (the filing runs git lookups), and
/// present the menu back on it.
fn show_context_menu(_mtm: MainThreadMarker) {
    let Some((Some(agents), projects, history)) = with_shell(|s| (s.agents.clone(), s.projects.clone(), s.history.clone()))
    else {
        return;
    };
    agents.start();
    let roster = agents.state().agents;
    std::thread::spawn(move || {
        let home = crate::procs::home_dir();
        // `transcriptCwdCounts`: the session history's tallies, which
        // `connect_session_history` keeps; before it exists, read straight
        // from the transcript index, opened read only.
        let counts = match &history {
            Some(h) => h.state().tallies.counts,
            None => crate::sessions::history::TranscriptIndex::open_read_only(
                &crate::sessions::history::TranscriptIndex::default_path(&home),
            )
            .cwd_counts(),
        };
        // Primed with the lock released across git, then read.
        VaultProjectService::prime_live_shared(&projects, &roster, &[], Vec::new(), counts, &home);
        let sessions = menu::session_entries(&projects.lock().unwrap_or_else(|e| e.into_inner()), &roster, crate::procs::now());
        main_thread::post(Box::new(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                present_context_menu(mtm, sessions);
            }
        }));
    });
}

/// `presentContextMenu`.
fn present_context_menu(mtm: MainThreadMarker, sessions: Vec<SessionMenuEntry>) {
    // A fresh scan, on the main thread, as Swift's `processMonitor.scan()`.
    let report = monitor::scan();
    let Some((gem, menu)) = with_shell(|s| {
        s.jobs = report.background_jobs().into_iter().cloned().collect();
        s.orphans = report.orphans().into_iter().cloned().collect();
        let entries = menu::build(&Inputs {
            sessions: &sessions,
            report: &report,
            now: crate::procs::now(),
            is_covered: super::cover::is_covered(),
            hiding: &s.hiding,
        });
        s.sessions = sessions;
        let (menu, actions) = build_menu(mtm, &entries, &s.target);
        s.menu_actions = actions;
        (s.gem.clone(), menu)
    }) else {
        return;
    };
    let Some(gem) = gem else { return };
    gem.setMenu(Some(&menu));
    if let Some(button) = gem.button(mtm) {
        unsafe { button.performClick(None) };
    }
    gem.setMenu(None);
}

fn menu_action(mtm: MainThreadMarker, tag: isize) {
    let Some(Some(action)) = with_shell(|s| s.menu_actions.get(tag as usize).copied()) else { return };
    let agents = with_shell(|s| s.agents.clone()).flatten();
    match action {
        // `terminalService.launchClaudeInProjects()`, on the iMac.
        Action::NewClaudeSession => {
            let Some(Some(gate_live)) = with_shell(|s| s.gate_live.clone()) else { return };
            launch_in_projects(Arc::new(PlatformLaunch { gate_live }), false);
        }
        // `openListedSession`: the line's session by id in the roster as it
        // is now; gone, or failing to open, beeps.
        Action::OpenListedSession(i) => {
            let Some(agents) = agents else { return };
            let Some(entries) = with_shell(|s| s.sessions.clone()) else { return };
            let roster = agents.state().agents;
            match menu::listed_session_click(&entries, i, &roster) {
                menu::SessionClick::Ignore => {}
                menu::SessionClick::Beep => beep(),
                menu::SessionClick::Open(j) => {
                    if !agents.open(&roster[j]) {
                        beep();
                    }
                }
            }
        }
        Action::AttachBackgroundJob(i) => {
            let Some(jobs) = with_shell(|s| s.jobs.clone()) else { return };
            let refs: Vec<&ClassifiedWorker> = jobs.iter().collect();
            let Some(short) = menu::background_job_click(&refs, i) else { return };
            if !agents.is_some_and(|a| a.open_id(short)) {
                beep();
            }
        }
        Action::CloseOrphan(i) => {
            let Some(Some(w)) = with_shell(|s| s.orphans.get(i).cloned()) else { return };
            close_orphan(mtm, w);
        }
        Action::ToggleScreenCover => super::cover::toggle(),
        // `menuBarHiding.toggle()`; the item is disabled while unavailable.
        Action::ToggleMenuBarHiding => drive_hiding(|h| h.toggle()),
    }
}

/// Never automatic: every close is the click plus this confirmation.
fn close_orphan(mtm: MainThreadMarker, w: ClassifiedWorker) {
    let Some(a) = menu::orphan_alert(&w) else { return };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(&a.message));
    alert.setInformativeText(&NSString::from_str(&a.informative));
    for b in a.buttons {
        alert.addButtonWithTitle(&NSString::from_str(b));
    }
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }
    std::thread::spawn(move || {
        for line in monitor::close(&SystemControl::new(), &w) {
            crate::log::notice("ClaudeProcessMonitor", &line);
        }
    });
}

// MARK: - Dictation

fn apply_dictation(mtm: MainThreadMarker, u: Update) {
    let Some((gem, icons)) = with_shell(|s| {
        if let Some(t) = s.dictation_timer.take() {
            t.cancel();
        }
        if let Some(after) = u.rearm_after {
            s.dictation_timer = Some(RunLoopTimer::once(mtm, after, move || {
                let now = crate::procs::now();
                if let Some(u) = with_shell(|s| s.dictation.update(now)) {
                    if let Some(mtm) = MainThreadMarker::new() {
                        apply_dictation(mtm, u);
                    }
                }
            }));
        }
        (s.gem.clone(), s.gem_icons.clone())
    }) else {
        return;
    };
    if let Some(listening) = u.changed {
        if let Some(button) = gem.as_ref().and_then(|g| g.button(mtm)) {
            let image = if listening { &icons.1 } else { &icons.0 };
            set_gem_image(&button, image.as_deref());
        }
        logger(status_items::MENU_BAR_LOG_CATEGORY).log_public(Level::Info, &status_items::dictation_log_line(listening));
    }
}

/// The gem's image: the Swift app's MenuBarIcon or MenuBarIconListening,
/// from the bundle's Resources (slice B1); a binary run outside a bundle
/// has neither, and the gem is the "◆".
fn set_gem_image(button: &NSButton, image: Option<&NSImage>) {
    match image {
        Some(image) => {
            button.setImage(Some(image));
            button.setTitle(&NSString::from_str(""));
        }
        None => button.setTitle(&NSString::from_str("◆")),
    }
}

/// `NSImage(named:)`, then `isTemplate` set as LoupeHUDApp.swift's
/// `gemIcons` sets it.
fn gem_icon(want: status_items::GemImage) -> Option<Retained<NSImage>> {
    let image = super::bundle_image(crate::assets::asset(want.name)?)?;
    image.setTemplate(want.template);
    Some(image)
}

// MARK: - The launch

/// `applicationDidFinishLaunching`'s steps on AppKit.
struct Launch {
    mtm: MainThreadMarker,
}

impl LaunchSteps for Launch {
    fn log_permissions(&mut self, line: &str) {
        logger(crate::procs::permission_report::CATEGORY).log_public(Level::Notice, line);
    }

    fn watch_parent(&mut self, pid: i32) {
        let watch = parent_watch::watch(pid, || {
            main_thread::post(Box::new(|| {
                launch::tear_down(&mut Down);
                std::process::exit(0);
            }));
        });
        with_shell(|s| s.parent = Some(watch));
    }

    /// `panelController = HUDPanelController(appState:)`: only the
    /// controller. The window is made at the first show ([`toggle_panel`]),
    /// as Swift's `show()` makes it.
    fn make_panel(&mut self) {}

    /// `setupStatusItem`: the gem, then the dictation light and the ask box.
    fn make_status_item(&mut self) {
        let mtm = self.mtm;
        let loupe = parent_watch::parent_pid(&std::env::vars().collect());
        let gate: Arc<dyn GateRunner> = Arc::new(SystemGate::new());
        let home = crate::procs::home_dir();
        let gate_live = GateLive::new(gate.clone());
        // `let usageService = UsageService()`, whose init starts polling.
        let usage = PlatformUsage::new(Arc::new(super::header::usage_changed));
        usage.start_polling();
        let agents = AgentsService::new(AgentsDeps {
            home: home.clone(),
            cli: Arc::new(SystemWezTerm::default()),
            workspace: Arc::new(AppKitWorkspace),
            programs: Arc::new(SystemPrograms),
            gate_live: gate_live.clone(),
            host_procs: HostProcs::new(gate.clone(), home),
            process_table: Arc::new(|| SystemControl::new().process_table()),
            loupe_launch: Arc::new(loupe_launch),
        });
        // `ScreenCoverService(agents: agentsService)`.
        super::cover::install(mtm, agents.clone());
        let session = AskSession::new(gate, Arc::new(SystemClock));
        let opener = agents.clone();
        let ask_session = session.clone();
        let ask = Arc::new(AskBoxWatch::new(
            loupe,
            session,
            Box::new(PostedDisplay),
            FrontReaders {
                front: Box::new(WorkspaceFrontApp),
                helium: Arc::new(HttpHeliumList::default()),
                titles: Arc::new(AxWindowTitles),
            },
            Box::new(move |url: &str| opener.open_session_link(url)),
        ));
        with_shell(|s| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
            s.gem_icons = (gem_icon(status_items::gem_image(false)), gem_icon(status_items::gem_image(true)));
            if let Some(button) = item.button(mtm) {
                set_gem_image(&button, s.gem_icons.0.as_deref());
                button.setToolTip(Some(&NSString::from_str(status_items::GEM_TOOLTIP)));
                unsafe {
                    button.setTarget(Some(&s.target));
                    button.setAction(Some(sel!(gemClicked:)));
                }
                button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
            }
            s.gem = Some(item);
            s.dictation = DictationWatch::new(loupe);
            s.agents = Some(agents);
            s.ask = Some(ask);
            s.ask_session = Some(ask_session);
            s.gate_live = Some(gate_live);
            s.usage = Some(usage);
            if !s.observing {
                // Delivered while the helper is in the background, as
                // Swift's `.deliverImmediately`.
                let center = NSDistributedNotificationCenter::defaultCenter();
                for (name, selector) in [(ask_box::NAME, sel!(askNote:)), (dictation::NAME, sel!(dictationNote:))] {
                    unsafe {
                        center.addObserver_selector_name_object_suspensionBehavior(
                            &s.target,
                            selector,
                            Some(&NSString::from_str(name)),
                            None,
                            NSNotificationSuspensionBehavior::DeliverImmediately,
                        );
                    }
                }
                s.observing = true;
            }
        });
    }

    fn make_chevron(&mut self) {
        let mtm = self.mtm;
        // The machine, so the chevron reads whether hiding is available.
        drive_hiding(|_| {});
        with_shell(|s| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            item.setAutosaveName(Some(&NSString::from_str(status_items::CHEVRON_AUTOSAVE_NAME)));
            if let Some(button) = item.button(mtm) {
                unsafe {
                    button.setTarget(Some(&s.target));
                    button.setAction(Some(sel!(chevronClicked:)));
                }
            }
            show_chevron(mtm, &item, &s.hiding);
            s.chevron = Some(item);
        });
    }

    /// `menuBarHiding.restore()`: hide, unless Ben turned it off.
    fn restore_menu_bar_hiding(&mut self) {
        drive_hiding(|h| h.restore());
    }

    fn register_panel_hotkey(&mut self) {
        with_shell(|s| {
            let service = s.hotkeys.get_or_insert_with(|| {
                key_monitors::service(|h: Hotkey| match h {
                    Hotkey::TogglePanel => {
                        if let Some(mtm) = MainThreadMarker::new() {
                            toggle_panel(mtm);
                        }
                    }
                    Hotkey::RevealMenuBarItems => reveal_menu_bar_items(),
                })
            });
            service.borrow_mut().register_panel(Hotkey::TogglePanel);
        });
    }

    fn register_menu_bar_hotkey(&mut self) {
        with_shell(|s| {
            if let Some(service) = &s.hotkeys {
                service.borrow_mut().register(Shortcut::MENU_BAR_ITEMS, Hotkey::RevealMenuBarItems);
            }
        });
    }

    /// `AppState.setup()`, in its order (`system::launch::setup`).
    fn start_app_state(&mut self) {
        launch::setup(&mut AppSetup);
    }
}

/// `AppState.setup()`'s steps as this shell runs them.
struct AppSetup;

impl launch::SetupSteps for AppSetup {
    /// `AgentsService.reapStaleAtLaunch()`: `claude rm` for each stale job,
    /// off the main thread.
    fn reap_stale_sessions(&mut self) {
        reap_stale_at_launch(crate::procs::home_dir());
    }

    fn start_agents(&mut self) {
        if let Some(Some(agents)) = with_shell(|s| s.agents.clone()) {
            agents.start();
        }
    }

    /// `vaultProjectService.start(vaultPath:)` on the vault the app opens
    /// (`VaultManager.loadVaultSettings`): read from the app's defaults, the
    /// vault set on the service at once, so the history's first titling pass
    /// files by it, and the folder scanned off the main thread; and
    /// `vaultIngestService.start(vaultPath:)`, its first refresh now and one
    /// every 30 s, each scanned off the main thread.
    fn start_vault_services(&mut self) {
        let Some(projects) = with_shell(|s| s.projects.clone()) else { return };
        let path = crate::vault::access::current_vault_path(&crate::platform::defaults::UserDefaults::standard(), |p| {
            Path::new(p).is_dir()
        });
        if path.is_none() {
            crate::vault::access::log_missing_vault(&crate::platform::defaults::UserDefaults::standard());
        }
        if let Some(mtm) = MainThreadMarker::new() {
            start_ingest(mtm, path.clone());
        }
        projects.lock().unwrap_or_else(|e| e.into_inner()).point_at(path.clone().map(std::path::PathBuf::from));
        std::thread::spawn(move || {
            crate::projects::actions::rescan(&projects);
            super::projects::changed();
            if let Some(path) = path {
                main_thread::post(Box::new(move || watch_vault(&path)));
            }
        });
    }

    /// `VaultManager.ensureDailyNote()` at launch: today's note made from
    /// the template if missing, off the main thread.
    fn ensure_daily_note(&mut self) {
        let Some(projects) = with_shell(|s| s.projects.clone()) else { return };
        super::today::ensure_daily_note(projects, crate::vault::now(), None);
    }

    /// `remoteControlServer.start()`: observe the launchd agent, and keep
    /// its permission mode in step with the picker.
    fn start_remote_control(&mut self) {
        if let Some(mtm) = MainThreadMarker::new() {
            super::remote_server::start(mtm);
        }
    }

    /// `sessionHistoryService.vaultProjects = vaultProjectService` and its
    /// `liveSessionIds`: the history files its sessions through the vault's
    /// projects and lists the live roster's sessions.
    fn connect_session_history(&mut self) {
        let Some((agents, projects)) = with_shell(|s| (s.agents.clone(), s.projects.clone())) else { return };
        let agents = agents.map(|a| Arc::downgrade(&a));
        let home = crate::procs::home_dir();
        let history = SessionHistory::new(
            &home.clone(),
            HistoryHooks {
                live_session_ids: Box::new(move || {
                    agents
                        .as_ref()
                        .and_then(|w| w.upgrade())
                        .map(|a| live_session_ids(&a.state().agents).into_iter().collect())
                        .unwrap_or_default()
                }),
                filed: Box::new(move |sessions, counts| {
                    let to_file = sessions
                        .iter()
                        .map(|s| SessionToFile { session_id: s.id.clone(), cwd: s.project_path.clone(), host: s.host })
                        .collect();
                    // Unlocked across git and the claims, then read.
                    VaultProjectService::prime_filing_shared(&projects, to_file, counts.clone(), &home);
                    let p = projects.lock().unwrap_or_else(|e| e.into_inner());
                    sessions
                        .iter()
                        .filter_map(|s| p.folder_for_session(Some(&s.id), &s.project_path).map(|f| (s.id.clone(), f)))
                        .collect()
                }),
                // The header's search and the Projects tab both read the
                // history (SwiftUI's two observers of the one object).
                changed: Box::new(|| {
                    super::header::history_changed();
                    super::projects::changed();
                }),
            },
        );
        with_shell(|s| s.history = Some(history.clone()));
        name_tabs(history);
    }

    /// `Task { await sessionHistoryService.refresh() }`, off the main thread.
    fn refresh_session_history(&mut self) {
        if let Some(Some(h)) = with_shell(|s| s.history.clone()) {
            std::thread::spawn(move || h.refresh());
        }
    }

    fn start_periodic_history_refresh(&mut self) {
        if let Some(Some(h)) = with_shell(|s| s.history.clone()) {
            h.start_periodic_refresh();
        }
    }

    /// `await SecretsVault.shared.unlock(); usageService.cookieDidChange()`.
    fn unlock_secrets_then_reread_cookie(&mut self) {
        if let Some(Some(u)) = with_shell(|s| s.usage.clone()) {
            u.unlock_then_reread();
        }
    }
}

/// `tabNames`: the filing kept primed for the tabs' names and colors, from
/// launch on.
static TAB_FILING: std::sync::OnceLock<Arc<TabFiling>> = std::sync::OnceLock::new();

/// `agentsService.tabProject`, `tabColor` and the filing behind them: each
/// tab is named for the project the panel files its session under, with the
/// panel hidden too.
fn name_tabs(history: Arc<SessionHistory>) {
    let Some((Some(agents), projects)) = with_shell(|s| (s.agents.clone(), s.projects.clone())) else { return };
    let roster = Arc::downgrade(&agents);
    let tallied = history.clone();
    let filing = TAB_FILING.get_or_init(|| {
        TabFiling::new(
            projects,
            Box::new(move || roster.upgrade().map(|a| a.state().agents).unwrap_or_default()),
            Box::new(move || tallied.tally_generation()),
            Box::new(move || history.tally_counts()),
            &crate::procs::home_dir(),
        )
    });
    agents.set_tab_dresser(Arc::new(|a| filing.dress(a)));
    agents.on_change(Arc::new(file_tabs));
    file_tabs();
}

/// Files the live sessions again when what they are filed against changed
/// (any thread; nothing before `name_tabs`).
pub(super) fn file_tabs() {
    if let Some(f) = TAB_FILING.get() {
        f.check();
    }
}

/// Loupe's running app (`NSRunningApplication`): pid and launch date.
fn loupe_launch() -> Option<(i32, f64)> {
    let apps = objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        BUNDLE_IDENTIFIER,
    ));
    let app = apps.iter().next()?;
    let launched = app.launchDate().map_or(0.0, |d| d.timeIntervalSince1970());
    Some((app.processIdentifier(), launched))
}

/// `VaultIngestService.start`: one refresh now and one every
/// [`INGEST_POLL_INTERVAL`] seconds, replacing any earlier timer. Each scan
/// runs on its own thread and the last to finish wins, as Swift's detached
/// tasks do.
fn start_ingest(mtm: MainThreadMarker, vault: Option<String>) {
    let Some(snapshot) = with_shell(|s| s.ingest.clone()) else { return };
    let refresh = move || {
        let (snapshot, vault) = (snapshot.clone(), vault.clone());
        std::thread::spawn(move || {
            let fresh = crate::vault::ingest::refresh(
                vault.as_deref().map(Path::new),
                &crate::procs::home_dir(),
                crate::vault::now(),
            );
            *snapshot.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
        });
    };
    refresh();
    let timer = RunLoopTimer::repeating(mtm, INGEST_POLL_INTERVAL, None, refresh);
    if let Some(Some(old)) = with_shell(|s| s.ingest_timer.replace(timer)) {
        old.cancel();
    }
}

/// `VaultIngestService.pollInterval`.
const INGEST_POLL_INTERVAL: f64 = 30.0;

/// `tearDown`.
struct Down;

impl TearDown for Down {
    fn force_uncover(&mut self) {
        super::cover::force_uncover();
    }

    fn unregister_hotkeys(&mut self) {
        with_shell(|s| {
            if let Some(service) = &s.hotkeys {
                service.borrow_mut().unregister();
            }
        });
    }

    /// `menuBarHiding.release()`: at quit, keep the setting for the next
    /// launch. A machine never made holds nothing, so none is made here.
    fn release_menu_bar_hiding(&mut self) {
        if HIDING.with(|h| h.borrow().is_some()) {
            drive_hiding(|h| h.release());
        }
    }
}

fn new_shell(mtm: MainThreadMarker, lights: Option<Retained<super::Target>>) -> Shell {
    Shell {
        target: ShellTarget::new(mtm),
        lights,
        panel: None,
        gem: None,
        gem_icons: (None, None),
        chevron: None,
        hotkeys: None,
        agents: None,
        ask: None,
        ask_session: None,
        ask_panel: None,
        dictation: DictationWatch::new(None),
        dictation_timer: None,
        observing: false,
        parent: None,
        menu_actions: Vec::new(),
        jobs: Vec::new(),
        orphans: Vec::new(),
        sessions: Vec::new(),
        projects: Arc::new(Mutex::new(VaultProjectService::shared_locator())),
        gate_live: None,
        usage: None,
        history: None,
        vault_watch: None,
        vault_fallback: None,
        ingest: Arc::new(Mutex::new(crate::vault::ingest::IngestSnapshot::default())),
        ingest_timer: None,
        // Until the chevron makes the machine: the stored choice, as
        // `isRemembered` reads it.
        hiding: Hiding {
            is_remembered: crate::system::menu_bar_hiding::is_remembered(
                &crate::platform::defaults::UserDefaults::standard(),
            ),
            ..Hiding::default()
        },
    }
}

/// The helper as the Swift app runs it. `show` opens the panel once when the
/// launch is done; the Swift app waits for the gem or the hotkey.
pub fn run(path: &Path, show: bool) {
    SHOW_AT_LAUNCH.with(|s| s.set(show));
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    super::main_menu::install(mtm);
    let lights = super::Target::new(mtm, path, false);
    // The lights file is polled as the `note` style polls it.
    let _timer = unsafe {
        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            1.0,
            &lights,
            sel!(poll:),
            None,
            true,
        )
    };
    let shell = new_shell(mtm, Some(lights));
    let delegate = shell.target.clone();
    SHELL.with(|s| *s.borrow_mut() = Some(shell));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}

// MARK: - The selftest

/// Each window, panel, view and menu of the shell, built and described, none
/// ordered on screen. The menu is built from [`menu::selftest_sample`], so
/// every section (Open Sessions, Background Jobs with an ended job, Orphans)
/// is made. The status items are described from their values and not made:
/// a made status item shows in the menu bar, which a selftest must not
/// change.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let mut lines = Vec::new();
    let target = ShellTarget::new(mtm);

    lines.push(strip_check(mtm));
    lines.push(super::main_menu::selftest_line(mtm));

    let ask = make_window(mtm, &ask_box_view::panel());
    let long = "A long reply. ".repeat(200);
    for (name, phase) in [
        ("reply", Phase::Reply { question: "What changed?".into(), text: "Two files.".into() }),
        (
            "approval",
            Phase::Approval { question: "Run the tests".into(), request: "Bash: cargo test".into(), id: Some("r1".into()) },
        ),
        ("long", Phase::Reply { question: "Explain".into(), text: long }),
        ("listening", Phase::Listening("what is".into())),
    ] {
        let (view, h) = sized_box_view(mtm, &target, &phase);
        let v: &NSView = &view;
        ask.setContentView(Some(v));
        let t = ask_box_view::text(&phase);
        lines.push(window_line(
            &format!("askBox.{name}"),
            &ask,
            &format!(
                "{} label={:?} openSession={} buttons={} height={} scroll={}",
                class_name(view.as_ref()),
                t.label,
                t.shows_open_session,
                if t.can_decide { "Allow,Deny" } else { "none" },
                h.height,
                h.scroll.map_or_else(|| "none".to_string(), |s| s.to_string()),
            ),
        ));
    }

    let chip = tooltip_chip(mtm, "Usage", 1.0);
    let size = chip.frame().size;
    // A header control of the 420 by 600 panel, in SwiftUI's top-left
    // coordinates.
    let control = Rect::new(420.0 - header::HORIZONTAL_PADDING - header::CONTROL_SIZE, header::VERTICAL_PADDING, 25.0, 25.0);
    let at = tooltip::position(control, (420.0, 600.0), (size.width, size.height));
    lines.push(format!(
        "view tooltip: {} size={}x{} at={:?} (in a 420x600 panel, for the control at {:?})",
        class_name(chip.as_ref()),
        size.width,
        size.height,
        at,
        (control.x, control.y),
    ));

    let now = crate::procs::now();
    let (report, sessions) = menu::selftest_sample(now);
    let hiding = Hiding::default();
    let entries = menu::build(&Inputs { sessions: &sessions, report: &report, now, is_covered: false, hiding: &hiding });
    let (m, actions) = build_menu(mtm, &entries, &target);
    lines.push(format!("{} actions={}", menu_line("gem", &m), actions.len()));

    let gem = status_items::gem_image(false);
    lines.push(format!(
        "statusItem gem: length=square toolTip={:?} image={} template={} assetFound={} sendsOn=leftMouseUp|rightMouseUp (not made)",
        status_items::GEM_TOOLTIP,
        gem.name,
        gem.template,
        gem_icon(gem).is_some(),
    ));
    let c = status_items::chevron_for(&hiding);
    lines.push(format!(
        "statusItem chevron: length=variable autosaveName={} visible={} symbol={} toolTip={:?} (not made)",
        status_items::CHEVRON_AUTOSAVE_NAME,
        c.visible,
        c.symbol,
        c.tooltip,
    ));
    ask.close();
    lines
}
