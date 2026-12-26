//! `.hudTip(_:)` and `.hudTooltipLayer()` (Views/HUDPanel/Tooltip.swift):
//! the HUD's own hover chip in place of AppKit's tool tip, which Swift found
//! never fires in its panel. The hover timing, which chip shows and where
//! are [`crate::shell::tooltip`]'s; this file wires them to AppKit.
//!
//! Each tipped view gets a tracking area whose owner keeps its
//! [`HoverTip`]. Its window gets one layer over the content view, flipped
//! (top left origin, as SwiftUI's coordinates) and transparent to clicks
//! (`allowsHitTesting(false)`), holding the chip, which fades in and out
//! over 0.12 s eased in and out (the layer's `.animation(value: items)`).
//!
//! Kept from Swift: of every armed tip the last is shown. SwiftUI orders the
//! armed tips by the view tree; here they are in the order the tips were
//! attached, which follows the tree as the views are built top down (a
//! parent before its children, earlier rows before later ones).
//!
//! The chip's caption is Fira Sans at the header's current font scale.
//!
//! A rebuild replaces views where SwiftUI keeps them: SwiftUI's tip state
//! outlives a republish, but a new view's tracking area, made under a
//! still pointer, reports nothing until the pointer moves. So each new tip
//! is settled on the next turn of the run loop, once laid out
//! ([`tooltip::settle`]): under the pointer it arms at once if the rebuild
//! removed an armed tip from its window, else its hover begins. Each
//! window shows its own last armed tip ([`tooltip::shown_by_window`]).

use std::cell::{Cell, RefCell};

use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{define_class, AllocAnyThread, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAutoresizingMaskOptions, NSBox, NSEvent, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect};
use objc2_quartz_core::{kCAMediaTimingFunctionEaseInEaseOut, CAMediaTimingFunction};

use crate::platform::timers::RunLoopTimer;
use crate::shell::tooltip::{self, HoverTip};
use crate::system::panel::Rect;

pub struct OwnerIvars {
    tip: RefCell<HoverTip>,
    view: Weak<NSView>,
    /// Not yet settled after it was made.
    fresh: Cell<bool>,
    /// The window it was in when it last armed.
    armed_in: RefCell<Option<Weak<NSWindow>>>,
}

define_class!(
    // HUDTipModifier: one tipped view's `onHover` and `armed`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudTipOwner"]
    #[ivars = OwnerIvars]
    pub struct TipOwner;

    unsafe impl NSObjectProtocol for TipOwner {}

    impl TipOwner {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.hover(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.hover(false);
        }
    }
);

impl TipOwner {
    fn new(mtm: MainThreadMarker, text: &str, view: &NSView) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(OwnerIvars {
            tip: RefCell::new(HoverTip::new(text)),
            view: Weak::from(view),
            fresh: Cell::new(true),
            armed_in: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// `hoverTask?.cancel()`, then the 400 ms arm or `armed = false`.
    fn hover(&self, hovering: bool) {
        let ticket = self.ivars().tip.borrow_mut().hover(hovering);
        match ticket {
            Some(ticket) => {
                let weak = Weak::from(self);
                RunLoopTimer::once(self.mtm(), tooltip::DELAY, move || {
                    if let Some(o) = weak.load() {
                        o.ivars().tip.borrow_mut().fire(ticket);
                        o.note_window();
                        redraw(o.mtm());
                    }
                });
            }
            None => redraw(self.mtm()),
        }
    }

    /// Where an armed tip is, for [`settle`] to find once its view is gone.
    fn note_window(&self) {
        if self.ivars().tip.borrow().is_armed() {
            let w = self.ivars().view.load().and_then(|v| v.window());
            *self.ivars().armed_in.borrow_mut() = w.as_deref().map(Weak::from);
        }
    }

    /// Whether its view is alive and in a window.
    fn placed(&self) -> bool {
        self.ivars().view.load().is_some_and(|v| v.window().is_some())
    }
}

define_class!(
    // HUDTooltipLayer's overlay: flipped, and never hit (`allowsHitTesting(false)`).
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudTipLayer"]
    struct TipLayer;

    impl TipLayer {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

impl TipLayer {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

/// One window's layer and the chip it shows, with the chip's text.
struct Layer {
    window: Weak<NSWindow>,
    host: Retained<TipLayer>,
    chip: Option<(String, Retained<NSBox>)>,
}

thread_local! {
    static OWNERS: RefCell<Vec<Retained<TipOwner>>> = const { RefCell::new(Vec::new()) };
    static LAYERS: RefCell<Vec<Layer>> = const { RefCell::new(Vec::new()) };
    /// The font scale the chips are drawn at: 1 until the panel's live
    /// width sets it.
    static SCALE: Cell<f64> = const { Cell::new(1.0) };
    /// A settle is scheduled for the tips made this turn.
    static SETTLE_PENDING: Cell<bool> = const { Cell::new(false) };
}

/// `.hudTip(text)` on `view`. The owner lives as long as the view does (a
/// tracking area does not keep its owner).
pub fn hud_tip(mtm: MainThreadMarker, view: &NSView, text: &str) {
    let owner = TipOwner::new(mtm, text, view);
    let options =
        NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
    let any: &AnyObject = owner.as_ref();
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(any), None)
    };
    view.addTrackingArea(&area);
    // Owners of views gone are kept until the settle, which reads whether
    // they were armed.
    OWNERS.with(|o| o.borrow_mut().push(owner));
    if !SETTLE_PENDING.with(|p| p.replace(true)) {
        RunLoopTimer::once(mtm, 0.0, move || settle(mtm));
    }
}

/// The rebuild's aftermath ([`tooltip::settle`]): the armed tips it removed
/// are noted by window and dropped, then each new tip under the pointer is
/// armed at once or begins its hover.
fn settle(mtm: MainThreadMarker) {
    SETTLE_PENDING.with(|p| p.set(false));
    let (removed_armed_in, fresh): (Vec<Retained<NSWindow>>, Vec<Retained<TipOwner>>) = OWNERS.with(|o| {
        let mut o = o.borrow_mut();
        let mut removed = vec![];
        for x in o.iter() {
            if x.ivars().tip.borrow().is_armed() && !x.placed() {
                if let Some(w) = x.ivars().armed_in.borrow().as_ref().and_then(|w| w.load()) {
                    removed.push(w);
                }
                // A view out of every window gets no exit: it is disarmed.
                x.ivars().tip.borrow_mut().hover(false);
            }
        }
        o.retain(|x| x.ivars().view.load().is_some());
        let fresh = o.iter().filter(|x| x.ivars().fresh.replace(false)).cloned().collect();
        (removed, fresh)
    });
    let pointer = NSEvent::mouseLocation();
    for owner in fresh {
        let Some(view) = owner.ivars().view.load() else { continue };
        let Some(window) = view.window() else { continue };
        if !window.isVisible() {
            continue;
        }
        if let Some(c) = window.contentView() {
            c.layoutSubtreeIfNeeded();
        }
        let p = view.convertPoint_fromView(window.convertPointFromScreen(pointer), None);
        let r = view.visibleRect();
        let on = crate::projects::model::under_pointer((r.origin.x, r.origin.y), (r.size.width, r.size.height), (p.x, p.y), view.isFlipped());
        let here = removed_armed_in.iter().any(|w| std::ptr::eq(&**w, &*window));
        let text = owner.ivars().tip.borrow().text.clone();
        match tooltip::settle(on, here, &text) {
            tooltip::Settle::Wait => {}
            tooltip::Settle::ArmNow => {
                owner.ivars().tip.borrow_mut().arm_now();
                owner.note_window();
            }
            tooltip::Settle::Enter => owner.hover(true),
        }
    }
    redraw(mtm);
}

/// The scale the chips' caption is drawn at (the panel's, as it follows
/// its width).
pub fn set_scale(scale: f64) {
    SCALE.with(|s| s.set(scale));
}

/// How many tipped views are alive, for the selftest.
pub fn tipped_count() -> usize {
    OWNERS.with(|o| o.borrow().iter().filter(|x| x.ivars().view.load().is_some()).count())
}

/// A window by its address, for [`tooltip::shown_by_window`].
#[derive(Clone)]
struct WindowKey(Retained<NSWindow>);

impl PartialEq for WindowKey {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(&*self.0, &*other.0)
    }
}

/// `overlayPreferenceValue` in each window: the last armed tip of that
/// window shown in its layer, a layer with none fading its chip out.
fn redraw(mtm: MainThreadMarker) {
    let armed: Vec<(Option<WindowKey>, (String, Retained<NSView>))> = OWNERS.with(|o| {
        let mut o = o.borrow_mut();
        if !SETTLE_PENDING.with(|p| p.get()) {
            o.retain(|x| x.ivars().view.load().is_some());
        }
        o.iter()
            .filter(|x| x.ivars().tip.borrow().is_armed())
            .filter_map(|x| x.ivars().view.load().map(|v| (v.window().map(WindowKey), (x.ivars().tip.borrow().text.clone(), v))))
            .collect()
    });
    let shown = tooltip::shown_by_window(armed);
    for (w, _) in &shown {
        ensure_layer(mtm, &w.0);
    }
    LAYERS.with(|layers| {
        let mut layers = layers.borrow_mut();
        layers.retain(|l| l.window.load().is_some());
        for l in layers.iter_mut() {
            let mine = l.window.load().and_then(|lw| shown.iter().find(|(w, _)| std::ptr::eq(&*w.0, &*lw)));
            match mine {
                Some((_, (text, view))) => show(mtm, l, text, view),
                None => {
                    if let Some((_, chip)) = &l.chip {
                        fade(chip, 0.0);
                    }
                }
            }
        }
    });
}

/// The window's layer, made over its content view on first use.
fn ensure_layer(mtm: MainThreadMarker, window: &NSWindow) {
    let have = LAYERS.with(|l| l.borrow().iter().any(|x| x.window.load().is_some_and(|w| std::ptr::eq(&*w, window))));
    if have {
        return;
    }
    let Some(content) = window.contentView() else { return };
    let host = TipLayer::new(mtm);
    host.setFrame(content.bounds());
    host.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    content.addSubview_positioned_relativeTo(&host, NSWindowOrderingMode::Above, None);
    LAYERS.with(|l| l.borrow_mut().push(Layer { window: Weak::from(window), host, chip: None }));
}

/// PositionedTooltip: the chip for `text`, placed by the control's rect in
/// the layer, and faded in. A chip is not placed before it is measured.
fn show(mtm: MainThreadMarker, l: &mut Layer, text: &str, view: &NSView) {
    // The layer stays above anything added to the content view later.
    if let Some(content) = unsafe { l.host.superview() } {
        content.addSubview_positioned_relativeTo(&l.host, NSWindowOrderingMode::Above, None);
    }
    if l.chip.as_ref().map(|(t, _)| t.as_str()) != Some(text) {
        if let Some((_, old)) = l.chip.take() {
            old.removeFromSuperview();
        }
        let chip = super::shell::tooltip_chip(mtm, text, SCALE.with(|s| s.get()));
        chip.setAlphaValue(0.0);
        l.host.addSubview(&chip);
        l.chip = Some((text.to_string(), chip));
    }
    let Some((_, chip)) = &l.chip else { return };
    let r = l.host.convertRect_fromView(view.bounds(), Some(view));
    let bounds = l.host.bounds();
    let size = chip.frame().size;
    let rect = Rect { x: r.origin.x, y: r.origin.y, width: r.size.width, height: r.size.height };
    let Some((x, y)) = tooltip::position(rect, (bounds.size.width, bounds.size.height), (size.width, size.height)) else {
        return;
    };
    chip.setFrameOrigin(NSPoint::new(x, y));
    fade(chip, 1.0);
}

fn fade(chip: &NSBox, alpha: f64) {
    NSAnimationContext::beginGrouping();
    let ctx = NSAnimationContext::currentContext();
    ctx.setDuration(tooltip::FADE);
    ctx.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseInEaseOut })));
    chip.animator().setAlphaValue(alpha);
    NSAnimationContext::endGrouping();
}
