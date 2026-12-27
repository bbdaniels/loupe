//! DancingText, DancingTextToggle, GlyphDanceView and GlyphLayer
//! (DancingText.swift): the Balatro wave, one Core Animation layer per
//! glyph, each bobbing on its own phase, running only while LoupeHUD is
//! focused. Every number and rule is `crate::markdown::dancing`.
//!
//! DancingText itself is a container that holds its body (the glyph view
//! or the plain label) and swaps it the moment the "dancingText" default or
//! Reduce Motion changes, as SwiftUI's `@AppStorage` and
//! `accessibilityReduceMotion` redraw it.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityStaticTextRole, NSAppearanceCustomization,
    NSApplication, NSApplicationDidBecomeActiveNotification, NSApplicationDidResignActiveNotification,
    NSColor, NSControlSize, NSFont, NSFontAttributeName, NSFontWeight, NSLayoutConstraintOrientation, NSScreen,
    NSStackView, NSSwitch, NSTextField, NSUserInterfaceLayoutOrientation, NSView, NSWindowDidBecomeKeyNotification,
    NSWindowDidResignKeyNotification, NSWorkspace,
};
use objc2_core_foundation::{CFAttributedString, CFArray, CFRange, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGGlyph};
use objc2_core_text::{kCTFontAttributeName, CTFont, CTLine, CTLineBoundsOptions, CTLineTruncationType, CTRun};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObject, NSRect, NSSize,
    NSString,
};
use objc2_quartz_core::{
    kCAMediaTimingFunctionEaseInEaseOut, CABasicAnimation, CAFrameRateRange, CALayer, CAMediaTiming,
    CAMediaTimingFunction,
};

use crate::markdown::dancing::{self, BuiltFor, DanceStep};
use crate::platform::defaults::UserDefaults;
use crate::vault::access::Defaults;

#[derive(Clone)]
pub struct GlyphIvars {
    glyph: CGGlyph,
    font: CFRetained<CTFont>,
    color: CFRetained<CGColor>,
    origin: CGPoint,
}

define_class!(
    // GlyphLayer: one glyph, drawn in its run's own font.
    #[unsafe(super(CALayer, NSObject))]
    #[name = "LoupeHudGlyphLayer"]
    #[ivars = GlyphIvars]
    pub struct GlyphLayer;

    impl GlyphLayer {
        /// Core Animation copies a layer for its presentation tree through
        /// this.
        #[unsafe(method_id(initWithLayer:))]
        fn init_with_layer(this: Allocated<Self>, layer: &AnyObject) -> Retained<Self> {
            let other = layer.downcast_ref::<GlyphLayer>().expect("a GlyphLayer copies a GlyphLayer");
            let this = this.set_ivars(other.ivars().clone());
            unsafe { msg_send![super(this), initWithLayer: layer] }
        }

        #[unsafe(method(drawInContext:))]
        fn draw_in_context(&self, ctx: &CGContext) {
            let ivars = self.ivars();
            CGContext::set_fill_color_with_color(Some(ctx), Some(&ivars.color));
            let mut glyph = ivars.glyph;
            let mut origin = ivars.origin;
            unsafe { ivars.font.draw_glyphs(NonNull::from(&mut glyph), NonNull::from(&mut origin), 1, ctx) };
        }
    }
);

impl GlyphLayer {
    fn new(ivars: GlyphIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

/// Notification observers, each with its center, removed when they are
/// replaced and when the view goes (Swift's `deinit`).
#[derive(Default)]
pub struct Observers(Vec<(Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>)>);

impl Observers {
    fn clear(&mut self) {
        for (center, o) in self.0.drain(..) {
            unsafe { center.removeObserver(o.as_ref()) };
        }
    }
}

impl Drop for Observers {
    fn drop(&mut self) {
        self.clear();
    }
}

pub struct DanceIvars {
    text: RefCell<String>,
    font: RefCell<Retained<NSFont>>,
    built_for: RefCell<Option<BuiltFor>>,
    observers: RefCell<Observers>,
}

define_class!(
    // GlyphDanceView.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudGlyphDanceView"]
    #[ivars = DanceIvars]
    pub struct GlyphDanceView;

    impl GlyphDanceView {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            let font = font_key(&self.ivars().font.borrow());
            let text = self.ivars().text.borrow().clone();
            if dancing::needs_rebuild(self.ivars().built_for.borrow().as_ref(), &text, &font, self.bounds().size.width) {
                self.rebuild();
            }
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_appearance(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.rebuild();
        }

        /// A layer loses its animations when its view leaves the window.
        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.observe_focus();
            if self.window().is_some() {
                self.rebuild();
            }
        }

        /// GlyphDance's `sizeThatFits`: the ideal size; the width gives way
        /// to the proposal through the low compression resistance.
        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            let (w, h) = self.ideal_size();
            NSSize::new(w, h)
        }
    }
);

fn font_key(font: &NSFont) -> (String, f64) {
    (font.fontName().to_string(), font.pointSize())
}

fn ct_font(font: &NSFont) -> &CTFont {
    // NSFont and CTFont are toll free bridged.
    unsafe { &*(font as *const NSFont as *const CTFont) }
}

fn line_for(string: &str, font: &NSFont) -> CFRetained<CTLine> {
    let attrs = unsafe { NSDictionary::<NSString, AnyObject>::from_slices(&[NSFontAttributeName], &[font.as_ref()]) };
    let s = unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(string), Some(&attrs)) };
    // NSAttributedString and CFAttributedString are toll free bridged.
    let cf = unsafe { &*(Retained::as_ptr(&s) as *const CFAttributedString) };
    unsafe { CTLine::with_attributed_string(cf) }
}

fn line_width(line: &CTLine) -> f64 {
    unsafe { line.bounds_with_options(CTLineBoundsOptions(0)) }.size.width
}

impl GlyphDanceView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DanceIvars {
            text: RefCell::new(String::new()),
            font: RefCell::new(NSFont::systemFontOfSize(12.0)),
            built_for: RefCell::new(None),
            observers: RefCell::new(Observers::default()),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        view
    }

    pub fn set(&self, text: &str, font: &NSFont) {
        let same_font = font_key(&self.ivars().font.borrow()) == font_key(font);
        if *self.ivars().text.borrow() == text && same_font {
            return;
        }
        *self.ivars().text.borrow_mut() = text.to_string();
        *self.ivars().font.borrow_mut() = font.retain();
        self.setAccessibilityLabel(Some(&NSString::from_str(text)));
        self.invalidateIntrinsicContentSize();
        self.setNeedsLayout(true);
    }

    pub fn ideal_size(&self) -> (f64, f64) {
        let font = self.ivars().font.borrow();
        let line = line_for(&self.ivars().text.borrow(), &font);
        dancing::ideal_size(line_width(&line), font.ascender(), font.descender(), font.leading())
    }

    fn is_focused(&self) -> bool {
        let mtm = MainThreadMarker::from(self);
        match self.window() {
            None => dancing::is_focused(false, false, false),
            Some(w) => dancing::is_focused(true, w.isKeyWindow(), NSApplication::sharedApplication(mtm).isActive()),
        }
    }

    fn observe_focus(&self) {
        self.ivars().observers.borrow_mut().clear();
        let Some(window) = self.window() else { return };
        let mtm = MainThreadMarker::from(self);
        let center = NSNotificationCenter::defaultCenter();
        let app = NSApplication::sharedApplication(mtm);
        let weak = Weak::from_retained(&self.retain());
        let changed = RcBlock::new(move |_note: NonNull<NSNotification>| {
            if let Some(view) = weak.load() {
                view.update_dance();
            }
        });
        let pairs: [(&NSString, &AnyObject); 4] = unsafe {
            [
                (NSWindowDidBecomeKeyNotification, window.as_ref()),
                (NSWindowDidResignKeyNotification, window.as_ref()),
                (NSApplicationDidBecomeActiveNotification, app.as_ref()),
                (NSApplicationDidResignActiveNotification, app.as_ref()),
            ]
        };
        let main = objc2_foundation::NSOperationQueue::mainQueue();
        let mut observers = self.ivars().observers.borrow_mut();
        for (name, object) in pairs {
            let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), Some(object), Some(&main), &changed) };
            observers.0.push((center.clone(), o));
        }
    }

    fn glyph_layers(&self) -> Vec<Retained<CALayer>> {
        let Some(layer) = self.layer() else { return Vec::new() };
        unsafe { layer.sublayers() }.map(|a| a.to_vec()).unwrap_or_default()
    }

    /// Starts or stops the wave on every glyph to match focus.
    fn update_dance(&self) {
        let focused = self.is_focused();
        let key = NSString::from_str(dancing::ANIMATION_KEY);
        for (index, glyph_layer) in self.glyph_layers().iter().enumerate() {
            let has = unsafe { glyph_layer.animationForKey(&key) }.is_some();
            match dancing::dance_step(focused, has) {
                DanceStep::Add => glyph_layer.addAnimation_forKey(&bob(index), Some(&key)),
                DanceStep::Keep => {}
                DanceStep::Remove => glyph_layer.removeAnimationForKey(&key),
            }
        }
    }

    pub fn animated_count(&self) -> usize {
        let key = NSString::from_str(dancing::ANIMATION_KEY);
        self.glyph_layers().iter().filter(|l| unsafe { l.animationForKey(&key) }.is_some()).count()
    }

    pub fn glyph_count(&self) -> usize {
        self.glyph_layers().len()
    }

    fn rebuild(&self) {
        let Some(layer) = self.layer() else { return };
        for sub in self.glyph_layers() {
            sub.removeFromSuperlayer();
        }
        let text = self.ivars().text.borrow().clone();
        let font = self.ivars().font.borrow().clone();
        let bounds = self.bounds();
        *self.ivars().built_for.borrow_mut() =
            Some(BuiltFor { text: text.clone(), font: font_key(&font), width: bounds.size.width });
        if !dancing::builds_glyphs(bounds.size.width, &text) {
            return;
        }

        let mut line = line_for(&text, &font);
        if dancing::truncates(line_width(&line), bounds.size.width) {
            let token = line_for(dancing::TRUNCATION, &font);
            if let Some(t) = unsafe { line.truncated_line(bounds.size.width, CTLineTruncationType::End, Some(&token)) } {
                line = t;
            }
        }

        // labelColor resolved in this view's appearance.
        let color = RefCell::new(NSColor::labelColor().CGColor());
        {
            let resolve = RcBlock::new(|| *color.borrow_mut() = NSColor::labelColor().CGColor());
            self.effectiveAppearance().performAsCurrentDrawingAppearance(&resolve);
        }
        let color: CFRetained<CGColor> = color.into_inner().into();
        let mtm = MainThreadMarker::from(self);
        let scale = self
            .window()
            .map(|w| w.backingScaleFactor())
            .or_else(|| NSScreen::mainScreen(mtm).map(|s| s.backingScaleFactor()))
            .unwrap_or(2.0);
        let baseline = dancing::baseline(bounds.size.height, font.ascender(), font.descender());
        let focused = self.is_focused();
        let key = NSString::from_str(dancing::ANIMATION_KEY);

        let runs = unsafe { line.glyph_runs() };
        let runs: &CFArray<CTRun> = unsafe { runs.cast_unchecked() };
        let mut index = 0;
        for run in runs.iter() {
            let count = unsafe { run.glyph_count() };
            if count <= 0 {
                continue;
            }
            let n = count as usize;
            let mut glyphs = vec![0 as CGGlyph; n];
            let mut positions = vec![CGPoint::new(0.0, 0.0); n];
            let mut advances = vec![CGSize::new(0.0, 0.0); n];
            let all = CFRange { location: 0, length: 0 };
            unsafe {
                run.glyphs(all, NonNull::new(glyphs.as_mut_ptr()).unwrap());
                run.positions(all, NonNull::new(positions.as_mut_ptr()).unwrap());
                run.advances(all, NonNull::new(advances.as_mut_ptr()).unwrap());
            }
            // The run's own font: a fallback face when ours lacks the glyph.
            let attributes = unsafe { run.attributes() };
            let raw = unsafe { attributes.value(kCTFontAttributeName as *const _ as *const std::ffi::c_void) };
            let run_font: CFRetained<CTFont> = match NonNull::new(raw as *mut CTFont) {
                Some(p) => unsafe { CFRetained::retain(p) },
                None => unsafe { CFRetained::retain(NonNull::from(ct_font(&font))) },
            };
            let (ox, oy) = dancing::glyph_origin(baseline);
            for i in 0..n {
                let glyph_layer = GlyphLayer::new(GlyphIvars {
                    glyph: glyphs[i],
                    font: run_font.clone(),
                    color: color.clone(),
                    origin: CGPoint::new(ox, oy),
                });
                glyph_layer.setContentsScale(scale);
                let (x, y, w, h) = dancing::glyph_frame(positions[i].x, advances[i].width, bounds.size.height);
                glyph_layer.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
                glyph_layer.setNeedsDisplay();
                if focused {
                    glyph_layer.addAnimation_forKey(&bob(index), Some(&key));
                }
                layer.addSublayer(&glyph_layer);
                index += 1;
            }
        }
    }
}

fn bob(index: usize) -> Retained<CABasicAnimation> {
    let b = dancing::bob(index);
    let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(dancing::KEY_PATH)));
    unsafe {
        anim.setFromValue(Some(&NSNumber::new_f64(b.from)));
        anim.setToValue(Some(&NSNumber::new_f64(b.to)));
    }
    anim.setDuration(b.duration);
    anim.setAutoreverses(b.autoreverses);
    anim.setRepeatCount(b.repeat_count);
    anim.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe {
        kCAMediaTimingFunctionEaseInEaseOut
    })));
    anim.setBeginTime(b.begin_time);
    anim.setRemovedOnCompletion(b.removed_on_completion);
    let (minimum, maximum, preferred) = b.frame_rate;
    anim.setPreferredFrameRateRange(CAFrameRateRange { minimum, maximum, preferred });
    anim
}

/// DancingText's font: Fira Sans at `weight`, else the system font.
pub fn dancing_font(size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    super::markdown::family_font(dancing::FAMILY, size, weight)
}

thread_local! {
    static STILL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// From here on every text is the plain label, whatever the setting. A view
/// drawn into a bitmap (`--render`) draws no sublayer, so the glyph layers
/// would leave their text out; at rest the two look the same.
pub(super) fn hold_still() {
    STILL.with(|s| s.set(true));
}

pub struct TextIvars {
    text: String,
    font: Retained<NSFont>,
    /// Where `@AppStorage("dancingText")` reads.
    defaults: Box<dyn Defaults>,
    /// The body showing: Some(true) the glyph view, Some(false) the label.
    showing_dance: std::cell::Cell<Option<bool>>,
    observers: RefCell<Observers>,
}

define_class!(
    // DancingText: holds its body and rebuilds it when the default or
    // Reduce Motion changes.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudDancingTextView"]
    #[ivars = TextIvars]
    pub struct DancingTextView;
);

impl DancingTextView {
    /// The body showing now: the glyph view or the plain label.
    pub fn body(&self) -> Option<Retained<NSView>> {
        self.subviews().firstObject()
    }

    /// The body again when the default or Reduce Motion has moved.
    fn refresh(&self) {
        let ivars = self.ivars();
        let enabled = ivars.defaults.bool_object(dancing::DEFAULTS_KEY);
        let reduce_motion = STILL.with(|s| s.get()) || NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        if !dancing::body_changes(ivars.showing_dance.get(), enabled, reduce_motion) {
            return;
        }
        let dance = dancing::dances(enabled, reduce_motion);
        ivars.showing_dance.set(Some(dance));
        for old in self.subviews().to_vec() {
            old.removeFromSuperview();
        }
        let mtm = MainThreadMarker::from(self);
        let body: Retained<NSView> = if dance {
            let view = GlyphDanceView::new(mtm);
            view.set(&ivars.text, &ivars.font);
            // `.allowsHitTesting(false)` has no direct counterpart; the view
            // takes no mouse events of its own.
            view.setContentCompressionResistancePriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
            view.setContentHuggingPriority_forOrientation(750.0, NSLayoutConstraintOrientation::Horizontal);
            Retained::into_super(view)
        } else {
            Retained::into_super(Retained::into_super(plain_label(mtm, &ivars.text, &ivars.font)))
        };
        body.setTranslatesAutoresizingMaskIntoConstraints(false);
        self.addSubview(&body);
        for c in [
            body.leadingAnchor().constraintEqualToAnchor(&self.leadingAnchor()),
            body.trailingAnchor().constraintEqualToAnchor(&self.trailingAnchor()),
            body.topAnchor().constraintEqualToAnchor(&self.topAnchor()),
            body.bottomAnchor().constraintEqualToAnchor(&self.bottomAnchor()),
        ] {
            c.setActive(true);
        }
    }

    /// Any default written in the process, and the accessibility display
    /// options, which hold Reduce Motion.
    fn observe_changes(&self) {
        let weak = Weak::from_retained(&self.retain());
        let changed = RcBlock::new(move |_note: NonNull<NSNotification>| {
            if let Some(view) = weak.load() {
                view.refresh();
            }
        });
        let main = objc2_foundation::NSOperationQueue::mainQueue();
        let pairs: [(Retained<NSNotificationCenter>, &NSString); 2] = unsafe {
            [
                (NSNotificationCenter::defaultCenter(), objc2_foundation::NSUserDefaultsDidChangeNotification),
                (
                    NSWorkspace::sharedWorkspace().notificationCenter(),
                    objc2_app_kit::NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                ),
            ]
        };
        let mut observers = self.ivars().observers.borrow_mut();
        for (center, name) in pairs {
            let o = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&main), &changed) };
            observers.0.push((center, o));
        }
    }
}

/// DancingText: the glyph view when the default is on and Reduce Motion is
/// off, else a plain label on one line in the primary color; it follows
/// both as they change. `defaults` is where the default is read each time.
pub fn dancing_text(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    weight: NSFontWeight,
    defaults: Box<dyn Defaults>,
) -> Retained<DancingTextView> {
    let this = DancingTextView::alloc(mtm).set_ivars(TextIvars {
        text: text.to_string(),
        font: dancing_font(size, weight),
        defaults,
        showing_dance: std::cell::Cell::new(None),
        observers: RefCell::new(Observers::default()),
    });
    let view: Retained<DancingTextView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    view.refresh();
    view.observe_changes();
    view
}

fn plain_label(mtm: MainThreadMarker, text: &str, font: &NSFont) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(font));
    label.setTextColor(Some(&NSColor::labelColor()));
    label.setMaximumNumberOfLines(1);
    label.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    label
}

define_class!(
    // DancingTextToggle's binding: writes the "dancingText" default.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudDancingToggleTarget"]
    pub struct ToggleTarget;

    impl ToggleTarget {
        #[unsafe(method(toggle:))]
        fn toggle(&self, sender: &NSSwitch) {
            let on = sender.state() == objc2_app_kit::NSControlStateValueOn;
            let mut defaults = UserDefaults::standard();
            defaults.set_bool(dancing::DEFAULTS_KEY, on);
        }
    }
);

define_class!(
    // DancingTextToggle's row: holds its target, which the switch
    // references only weakly.
    #[unsafe(super(NSStackView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudDancingToggleView"]
    #[ivars = (Retained<ToggleTarget>, Retained<NSSwitch>)]
    pub struct ToggleView;
);

impl ToggleView {
    pub fn switch(&self) -> &NSSwitch {
        &self.ivars().1
    }
}

/// DancingTextToggle: the label, then a mini switch, as SwiftUI lays out
/// a switch Toggle; the label in Fira Sans 12.
pub fn dancing_text_toggle(mtm: MainThreadMarker, defaults: &dyn Defaults) -> Retained<ToggleView> {
    let label = NSTextField::labelWithString(&NSString::from_str(dancing::TOGGLE_LABEL), mtm);
    label.setFont(Some(&super::markdown::family_font(
        dancing::FAMILY,
        dancing::TOGGLE_FONT_SIZE,
        unsafe { objc2_app_kit::NSFontWeightRegular },
    )));
    let switch = NSSwitch::new(mtm);
    switch.setControlSize(NSControlSize::Mini);
    let on = defaults.bool_object(dancing::DEFAULTS_KEY).unwrap_or(true);
    switch.setState(if on { objc2_app_kit::NSControlStateValueOn } else { objc2_app_kit::NSControlStateValueOff });
    let target: Retained<ToggleTarget> = unsafe { msg_send![ToggleTarget::alloc(mtm), init] };
    unsafe {
        switch.setTarget(Some(&target));
        switch.setAction(Some(sel!(toggle:)));
    }
    let this = ToggleView::alloc(mtm).set_ivars((target, switch.clone()));
    let view: Retained<ToggleView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    view.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    view.addArrangedSubview(&label);
    view.addArrangedSubview(&switch);
    view
}

/// The selftest's fixed "dancingText" default; it reads only.
struct FixedDefault(Option<bool>);

impl Defaults for FixedDefault {
    fn bool(&self, _key: &str) -> bool {
        self.0.unwrap_or(false)
    }
    fn bool_object(&self, _key: &str) -> Option<bool> {
        self.0
    }
    fn set_bool(&mut self, _key: &str, _value: bool) {
        unreachable!("the selftest writes no default")
    }
    fn data(&self, _key: &str) -> Option<Vec<u8>> {
        None
    }
    fn set_data(&mut self, _key: &str, _value: Vec<u8>) {
        unreachable!("the selftest writes no default")
    }
    fn string(&self, _key: &str) -> Option<String> {
        None
    }
    fn set_string(&mut self, _key: &str, _value: &str) {
        unreachable!("the selftest writes no default")
    }
    fn remove(&mut self, _key: &str) {
        unreachable!("the selftest writes no default")
    }
}

/// The selftest's lines: each view built off screen, nothing clicked, no
/// default written.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let mut lines = Vec::new();
    let weight = unsafe { objc2_app_kit::NSFontWeightSemibold };
    let font = dancing_font(15.0, weight);
    let reduce_motion = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    // The default absent (on): the glyph view, unless Reduce Motion is on.
    let on_text = dancing_text(mtm, "Loupe project", 15.0, weight, Box::new(FixedDefault(None)));
    let on = on_text.body().expect("DancingText always holds a body");
    match on.downcast_ref::<GlyphDanceView>() {
        Some(view) => {
            let (w, h) = view.ideal_size();
            view.setFrame(NSRect::new(objc2_foundation::NSPoint::new(0.0, 0.0), NSSize::new(w, h)));
            view.layoutSubtreeIfNeeded();
            lines.push(format!(
                "view dancing.glyphs: {} font={} ideal={}x{} glyphs={} animated={} (no window, so at rest)",
                view.class().name().to_string_lossy(),
                font.fontName(),
                w,
                h,
                view.glyph_count(),
                view.animated_count(),
            ));
        }
        None => lines.push(format!(
            "view dancing.glyphs: {} (Reduce Motion is on, so plain text)",
            on.class().name().to_string_lossy()
        )),
    }
    // The default false: plain text on one line.
    let off_text = dancing_text(mtm, "Loupe project", 15.0, weight, Box::new(FixedDefault(Some(false))));
    let off = off_text.body().expect("DancingText always holds a body");
    let label = off.downcast_ref::<NSTextField>();
    lines.push(format!(
        "view dancing.plain: {} text={:?} lines={} reduceMotion={reduce_motion}",
        off.class().name().to_string_lossy(),
        label.map(|l| l.stringValue().to_string()).unwrap_or_default(),
        label.map(|l| l.maximumNumberOfLines()).unwrap_or(0),
    ));
    let toggle = dancing_text_toggle(mtm, &FixedDefault(None));
    lines.push(format!(
        "view dancing.toggle: {} switch={} on={} label={:?}",
        toggle.class().name().to_string_lossy(),
        toggle.switch().class().name().to_string_lossy(),
        toggle.switch().state() == objc2_app_kit::NSControlStateValueOn,
        dancing::TOGGLE_LABEL,
    ));
    lines
}
