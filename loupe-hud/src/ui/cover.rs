//! The screen cover, slice V6: `ScreenCoverView` built by hand in AppKit
//! (LoupeHUD/Views/ScreenCover/ScreenCoverView.swift), its `CoverWindow`s,
//! and the real [`CoverSystem`] that runs S7's [`ScreenCover`] state
//! machine (LoupeHUD/Services/ScreenCoverService.swift). Every number and
//! text is [`crate::cover`]; the system calls are
//! [`crate::platform::cover`].
//!
//! One controller lives on the main thread: the state machine and the
//! system it drives. Every entry (the menu, the header's cover button, a
//! timer, the tap's posts, the monitors, the observers, the
//! authentication reply, a change of the agents or of Reduce Motion) goes
//! through `dispatch_quiet`, which runs it on the controller and then
//! refreshes the views, as SwiftUI redraws on each change it observes. An entry that arrives while
//! the controller is already running (a notification posted from inside
//! an action) is run on the next main queue turn instead, as SwiftUI's
//! own state changes would land after the current one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua,
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSCursor, NSFont, NSFontWeightMedium,
    NSFontWeightRegular, NSScreen, NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWorkspace, NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetBytesPerRow,
    CGBitmapContextGetData, CGColorRenderingIntent, CGImageByteOrderInfo, CGColorSpace, CGContext, CGDataProvider, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSNotification, NSNumber, NSOperationQueue, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{
    kCAAlignmentCenter, kCAGradientLayerRadial, kCAFilterTrilinear, kCAGravityResizeAspect, kCAMediaTimingFunctionEaseInEaseOut,
    CABasicAnimation, CACurrentMediaTime, CAGradientLayer, CALayer, CATextLayer, CAMediaTiming, CAMediaTimingFunction,
    CATransaction,
};

use crate::cover::view::{self as cv, Line, PulseStart, Tone, Weight};
use crate::cover::window::{self as cw, ShownViews};
use crate::platform::cover::{
    shielding_window_level, AuthContext, CoverEvent, CoverObservers, EventTap, InputMonitors, SleepAssertion,
};
use crate::platform::defaults::UserDefaults;
use crate::platform::main_thread;
use crate::platform::timers::{RunLoopTimer, TimerModes};
use crate::sessions::agent::AgentSession;
use crate::system::screen_cover::{
    self as sc, timing, CoverSystem, CoverWake, LocalEvent, ScreenCover, TimerId, WindowLevel,
};
use crate::terminal::agents::AgentsService;

define_class!(
    /// `CoverWindow`: borderless, yet it may become key so the local
    /// monitor sees the keyboard.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudCoverWindow"]
    pub struct CoverWindow;

    impl CoverWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

// MARK: - The view

/// One window's `ScreenCoverView`: a layer-backed view holding the black
/// ground, the accent glow, the breathing gem and the text lines, laid out
/// once for its screen's size (a screen change rebuilds the windows).
pub struct CoverView {
    pub view: Retained<NSView>,
    is_primary: bool,
    size: NSSize,
    glow_layer: Retained<CAGradientLayer>,
    /// The gem's accessibility element ("Loupe"), drawn by the two layers
    /// below: AppKit manages a layer-backed view's own layer, so the
    /// shadows and the breath ride plain sublayers of the root layer.
    gem_element: Retained<NSView>,
    gem_container: Retained<CALayer>,
    gem: Retained<CALayer>,
    labels: Vec<Retained<NSTextField>>,
    glow: cv::Glow,
    signature: Option<String>,
    /// What the gem shows: the asset in grays, or, when the bundle has no
    /// LoupeGem.png (a binary run outside a bundle) or it does not decode,
    /// the "◆" the status item falls back to.
    pub gem_is_image: bool,
    /// When the breath's phase was set running (`startBreathing`, on
    /// appear, unless Reduce Motion was on), in Core Animation's time; a
    /// breath resumed after Reduce Motion is turned off again starts from
    /// here, so it is where Swift's still running phase is.
    breath_began: Option<f64>,
}

/// What a refresh reads, from the service and the agents.
pub struct CoverContent {
    pub lock_message: String,
    pub agents: Vec<AgentSession>,
    pub status: cv::CoverStatus,
}

fn tone_color(tone: Tone) -> Retained<NSColor> {
    match tone {
        Tone::White(a) => NSColor::colorWithWhite_alpha(1.0, a),
        Tone::Yellow(a) => NSColor::systemYellowColor().colorWithAlphaComponent(a),
        Tone::Red(a) => NSColor::systemRedColor().colorWithAlphaComponent(a),
    }
}

fn line_font(line: &Line) -> Retained<NSFont> {
    let weight = unsafe {
        match line.weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
        }
    };
    if line.monospaced {
        NSFont::monospacedSystemFontOfSize_weight(line.size, weight)
    } else {
        NSFont::systemFontOfSize_weight(line.size, weight)
    }
}

fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The breath's four animations, two on the container and two on the gem.
const BREATH_KEYS: [&str; 4] = ["breathOpacity", "breathOffset", "breathShadowOpacity", "breathShadowRadius"];

/// `Image("LoupeGem").grayscale(1)`: the bundle's LoupeGem.png decoded, drawn into an
/// sRGB premultiplied RGBA bitmap, its pixels turned to grays by
/// [`cv::grayscale_rgba`], and the bitmap made an image again. None when the
/// PNG does not decode.
fn grayscale_gem() -> Option<CFRetained<CGImage>> {
    let png = crate::assets::png(cv::GEM_IMAGE)?;
    let data = CFData::from_bytes(&png);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    let image = unsafe {
        CGImage::with_png_data_provider(Some(&provider), std::ptr::null(), true, CGColorRenderingIntent::RenderingIntentDefault)
    }?;
    let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    if width == 0 || height == 0 {
        return None;
    }
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // R, G, B, A bytes in that order, alpha premultiplied.
    let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    let context = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, Some(&space), info) }?;
    CGContext::draw_image(
        Some(&context),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width as f64, height as f64)),
        Some(&image),
    );
    let bytes = CGBitmapContextGetData(Some(&context)) as *mut u8;
    if bytes.is_null() {
        return None;
    }
    let row = CGBitmapContextGetBytesPerRow(Some(&context));
    for y in 0..height {
        // SAFETY: the context owns `height` rows of `row` bytes, each with
        // `width` four byte pixels at its start, and nothing else touches
        // them until the image is made.
        let pixels = unsafe { std::slice::from_raw_parts_mut(bytes.add(y * row), width * 4) };
        cv::grayscale_rgba(pixels);
    }
    CGBitmapContextCreateImage(Some(&context))
}

/// One breathing property: `from` at breath 0 to `to` at breath 1.
/// Swift's breath is a sine of a linear phase with a 12 s period, starting
/// at half and rising; here one 6 s ease from empty to full, reversed and
/// repeated, with a bezier close to the sine's half wave, started 3 s in so
/// it too begins at half and rising, at `began` (Core Animation's time).
fn breath_animation(key: &str, from: f64, to: f64, began: f64) -> Retained<CABasicAnimation> {
    let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    unsafe {
        anim.setFromValue(Some(&NSNumber::new_f64(from)));
        anim.setToValue(Some(&NSNumber::new_f64(to)));
    }
    anim.setDuration(cv::BREATH_PERIOD / 2.0);
    anim.setAutoreverses(true);
    anim.setRepeatCount(f32::INFINITY);
    anim.setTimeOffset(cv::BREATH_PERIOD / 4.0);
    anim.setBeginTime(began);
    anim.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(0.37, 0.0, 0.63, 1.0)));
    anim.setRemovedOnCompletion(false);
    anim
}

impl CoverView {
    /// The view for a screen of `size`, unshown.
    pub fn new(mtm: MainThreadMarker, size: NSSize, scale: f64, is_primary: bool) -> CoverView {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        view.setWantsLayer(true);
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        // `.environment(\.colorScheme, .dark)` and `.isModal`.
        if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
            view.setAppearance(Some(&dark));
        }
        unsafe {
            let _: () = msg_send![&*view, setAccessibilityModal: Bool::YES];
        }
        let root = view.layer().expect("a layer-backed view has a layer");
        root.setBackgroundColor(Some(&NSColor::blackColor().CGColor()));

        // The glow: `.plusLighter` over pure black is the plain blend, so the
        // gradient is a plain sublayer.
        let layout = cv::layout(size.width, size.height);
        let glow_layer = CAGradientLayer::new();
        glow_layer.setFrame(frame);
        glow_layer.setType(unsafe { kCAGradientLayerRadial });
        glow_layer.setStartPoint(CGPoint::new(0.5, 0.5));
        let (w, h) = (size.width.max(1.0), size.height.max(1.0));
        glow_layer.setEndPoint(CGPoint::new(0.5 + layout.glow_radius / w, 0.5 + layout.glow_radius / h));
        let accent = NSColor::controlAccentColor();
        // The stops at full glow; the glow itself is the layer's opacity,
        // which scales every stop's alpha alike.
        let stops = cv::glow_stops(1.0);
        let colors: Vec<_> = stops.iter().map(|(alpha, _)| accent.colorWithAlphaComponent(*alpha).CGColor()).collect();
        let objects: Vec<&AnyObject> =
            colors.iter().map(|c| unsafe { &*((&**c) as *const _ as *const AnyObject) }).collect();
        let locations: Vec<Retained<NSNumber>> = stops.iter().map(|(_, at)| NSNumber::new_f64(*at)).collect();
        let location_refs: Vec<&NSNumber> = locations.iter().map(|n| &**n).collect();
        unsafe {
            glow_layer.setColors(Some(&NSArray::from_slice(&objects)));
            glow_layer.setLocations(Some(&NSArray::from_slice(&location_refs)));
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        glow_layer.setOpacity(cv::GLOW_REST as f32);
        CATransaction::commit();
        root.addSublayer(&glow_layer);

        // The gem: the black shadow on the container, the accent shadow on
        // the gem, as Swift's two `.shadow`s stack.
        let paw = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(layout.paw_size, layout.paw_size));
        let gem_element = NSView::initWithFrame(NSView::alloc(mtm), paw);
        unsafe {
            let _: () = msg_send![&*gem_element, setAccessibilityElement: Bool::YES];
            let _: () = msg_send![&*gem_element, setAccessibilityLabel: &*NSString::from_str(cv::GEM_ACCESSIBILITY_LABEL)];
        }
        view.addSubview(&gem_element);
        let gem_container = CALayer::new();
        gem_container.setFrame(paw);
        let gem = CALayer::new();
        gem.setFrame(paw);
        gem.setContentsScale(scale);
        // `.resizable().interpolation(.high)`: scaled to the frame, aspect
        // kept, and shrunk through mipmaps (trilinear) so the large PNG does
        // not alias as a plain linear filter would.
        let image = grayscale_gem();
        let gem_is_image = image.is_some();
        match image {
            Some(image) => unsafe {
                let contents: &AnyObject = &*((&*image) as *const CGImage as *const AnyObject);
                gem.setContents(Some(contents));
                gem.setContentsGravity(kCAGravityResizeAspect);
                gem.setMinificationFilter(kCAFilterTrilinear);
            },
            None => {
                // The status item's fallback glyph, in the grays the
                // grayscale gem would show.
                let glyph = CATextLayer::new();
                glyph.setContentsScale(scale);
                let font_size = layout.paw_size * 0.8;
                glyph.setFontSize(font_size);
                glyph.setFrame(NSRect::new(
                    NSPoint::new(0.0, (layout.paw_size - font_size * 1.2) / 2.0),
                    NSSize::new(layout.paw_size, font_size * 1.2),
                ));
                glyph.setForegroundColor(Some(&NSColor::colorWithWhite_alpha(0.85, 1.0).CGColor()));
                glyph.setAlignmentMode(unsafe { kCAAlignmentCenter });
                unsafe { glyph.setString(Some(&NSString::from_str("◆"))) };
                gem.addSublayer(&glyph);
            }
        }
        gem_container.addSublayer(&gem);
        root.addSublayer(&gem_container);

        let labels = (0..if is_primary { 3 } else { 1 })
            .map(|_| {
                let field = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
                field.setSelectable(false);
                field.setPreferredMaxLayoutWidth(layout.max_width);
                view.addSubview(&field);
                field
            })
            .collect();

        let mut this = CoverView {
            view,
            is_primary,
            size,
            glow_layer,
            gem_element,
            gem_container,
            gem,
            labels,
            glow: cv::Glow::default(),
            signature: None,
            gem_is_image,
            breath_began: None,
        };
        // `onAppear { startBreathing() }`: the phase runs unless Reduce
        // Motion is on now.
        let reduce = reduce_motion();
        if !reduce {
            this.breath_began = Some(this.gem_container.convertTime_fromLayer(CACurrentMediaTime(), None));
        }
        this.style_gem(reduce);
        this
    }

    /// Reduce Motion changed while the view is up: the breath stills at
    /// half, or resumes when its phase was set running.
    pub fn reduce_motion_changed(&mut self) {
        for key in BREATH_KEYS {
            let key = NSString::from_str(key);
            self.gem_container.removeAnimationForKey(&key);
            self.gem.removeAnimationForKey(&key);
        }
        self.style_gem(reduce_motion());
    }

    /// The gem's shadows, opacity and offset, breathing when
    /// [`cv::gem_breathes`] (else still at half breath).
    fn style_gem(&mut self, reduce_motion: bool) {
        let rest = cv::gem_look(cv::breathe(0.0, true));
        let (container, gem) = (&self.gem_container, &self.gem);
        let black = NSColor::blackColor().CGColor();
        let accent = NSColor::controlAccentColor().CGColor();
        // SwiftUI's y runs down, a layer's up.
        container.setShadowColor(Some(&black));
        container.setShadowOpacity(rest.black_shadow.opacity as f32);
        container.setShadowRadius(rest.black_shadow.radius / 2.0);
        container.setShadowOffset(CGSize::new(0.0, -rest.black_shadow.y));
        container.setOpacity(rest.opacity as f32);
        gem.setShadowColor(Some(&accent));
        gem.setShadowOpacity(rest.accent_shadow.opacity as f32);
        gem.setShadowRadius(rest.accent_shadow.radius / 2.0);
        gem.setShadowOffset(CGSize::new(0.0, -rest.accent_shadow.y));
        let (true, Some(began)) = (cv::gem_breathes(self.breath_began.is_some(), reduce_motion), self.breath_began) else {
            return;
        };
        let (empty, full) = (cv::gem_look(0.0), cv::gem_look(1.0));
        let [opacity, offset, shadow_opacity, shadow_radius] = BREATH_KEYS.map(NSString::from_str);
        container.addAnimation_forKey(&breath_animation("opacity", empty.opacity, full.opacity, began), Some(&opacity));
        container.addAnimation_forKey(
            &breath_animation("transform.translation.y", -empty.offset_y, -full.offset_y, began),
            Some(&offset),
        );
        gem.addAnimation_forKey(
            &breath_animation("shadowOpacity", empty.accent_shadow.opacity, full.accent_shadow.opacity, began),
            Some(&shadow_opacity),
        );
        gem.addAnimation_forKey(
            &breath_animation("shadowRadius", empty.accent_shadow.radius / 2.0, full.accent_shadow.radius / 2.0, began),
            Some(&shadow_radius),
        );
    }

    /// The lines this view shows for `content`.
    pub fn lines(&self, content: &CoverContent) -> Vec<Line> {
        if self.is_primary {
            cv::primary_lines(&content.lock_message, &content.agents, &content.status).to_vec()
        } else {
            vec![cv::secondary_line(&content.lock_message)]
        }
    }

    /// Sets the text and lays the stack out: the gem, `unit`, then the
    /// lines (`unit * 0.55` apart on the primary screen, the status line in
    /// its 22 pt slot), the whole centered at 44% of the height.
    pub fn refresh(&mut self, content: &CoverContent) {
        let layout = cv::layout(self.size.width, self.size.height);
        let lines = self.lines(content);
        let mut heights = Vec::with_capacity(lines.len());
        for (field, line) in self.labels.iter().zip(&lines) {
            field.setStringValue(&NSString::from_str(&line.text));
            field.setFont(Some(&line_font(line)));
            field.setTextColor(Some(&tone_color(line.tone)));
            field.setAlignment(if line.centered { NSTextAlignment::Center } else { NSTextAlignment::Natural });
            let fit = field.sizeThatFits(NSSize::new(layout.max_width, f64::MAX / 4.0));
            let is_status = self.is_primary && heights.len() == 2;
            heights.push((fit.width.min(layout.max_width), fit.height, if is_status { cv::STATUS_LINE_HEIGHT } else { fit.height }));
        }
        let spacing = if self.is_primary { layout.primary_spacing } else { 0.0 };
        let content_height: f64 =
            heights.iter().map(|h| h.2).sum::<f64>() + spacing * (heights.len().saturating_sub(1)) as f64;
        let total = layout.paw_size + layout.unit + content_height;
        // Top-down, then into the unflipped view's bottom-up frame.
        let mut top = layout.center_y - total / 2.0;
        let flip = |top: f64, height: f64| self.size.height - top - height;
        let gem_frame = NSRect::new(
            NSPoint::new(layout.center_x - layout.paw_size / 2.0, flip(top, layout.paw_size)),
            NSSize::new(layout.paw_size, layout.paw_size),
        );
        self.gem_element.setFrame(gem_frame);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.gem_container.setFrame(gem_frame);
        CATransaction::commit();
        top += layout.paw_size + layout.unit;
        for (field, (width, height, slot)) in self.labels.iter().zip(heights) {
            let y = top + (slot - height) / 2.0;
            field.setFrame(NSRect::new(NSPoint::new(layout.center_x - width / 2.0, flip(y, height)), NSSize::new(width, height)));
            top += slot + spacing;
        }

        // `startBreathing`'s glow on the first look, `onChange(of:
        // activitySignature)`'s pulse after.
        let signature = cv::activity_signature(&content.agents);
        match &self.signature {
            None => {
                let needs = cv::needs_input_count(&content.agents);
                self.set_glow(cv::initial_glow(content.status.last_error.as_deref(), needs), None);
            }
            Some(old) if *old != signature => self.pulse(),
            Some(_) => {}
        }
        self.signature = Some(signature);
    }

    fn set_glow(&self, glow: f64, over: Option<f64>) {
        CATransaction::begin();
        match over {
            Some(duration) => {
                CATransaction::setAnimationDuration(duration);
                CATransaction::setAnimationTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe {
                    kCAMediaTimingFunctionEaseInEaseOut
                })));
            }
            None => CATransaction::setDisableActions(true),
        }
        self.glow_layer.setOpacity(glow as f32);
        CATransaction::commit();
    }

    fn pulse(&mut self) {
        match self.glow.pulse(reduce_motion()) {
            PulseStart::Rest => self.set_glow(cv::GLOW_REST, None),
            PulseStart::Rise { generation } => {
                self.set_glow(1.0, Some(cv::PULSE_RISE));
                let view = Retained::as_ptr(&self.view) as usize;
                main_thread::post_after(cv::PULSE_RISE, Box::new(move || dispatch_quiet(move |_, s| s.settle(view, generation))));
            }
        }
    }

    fn settle(&self, generation: u64) {
        if let Some((glow, over)) = self.glow.settle(generation) {
            self.set_glow(glow, Some(over));
        }
    }

    /// The selftest's one line: what the view holds.
    pub fn summary(&self, content: &CoverContent) -> String {
        let texts: Vec<String> = self.labels.iter().map(|f| f.stringValue().to_string()).collect();
        let _ = content;
        format!(
            "{} {}x{}, gem {} at {:.0} pt, glow {:.2}, lines {:?}",
            if self.is_primary { "primary" } else { "secondary" },
            self.size.width,
            self.size.height,
            if self.gem_is_image { "image" } else { "◆" },
            self.gem_container.frame().size.width,
            self.glow_layer.opacity(),
            texts
        )
    }
}

// MARK: - The system

/// `ScreenCoverService`'s AppKit half.
pub struct AppCoverSystem {
    mtm: MainThreadMarker,
    agents: Arc<AgentsService>,
    windows: Vec<Retained<CoverWindow>>,
    /// The windows' views: live ones, and those still fading out, which
    /// keep redrawing until they are ordered out, as Swift's hosting views
    /// keep observing the service through the fade.
    views: ShownViews<CoverView>,
    level: WindowLevel,
    tap: Option<EventTap>,
    monitors: InputMonitors,
    observers: CoverObservers,
    sleep: SleepAssertion,
    timers: HashMap<TimerId, RunLoopTimer>,
    next_timer: TimerId,
    contexts: HashMap<u64, AuthContext>,
    /// The Reduce Motion observer's token, held for the app's life.
    _reduce_motion: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl AppCoverSystem {
    fn new(mtm: MainThreadMarker, agents: Arc<AgentsService>) -> Self {
        AppCoverSystem {
            mtm,
            agents,
            windows: Vec::new(),
            views: ShownViews::default(),
            level: WindowLevel::Shield,
            tap: None,
            monitors: InputMonitors::default(),
            observers: CoverObservers::default(),
            sleep: SleepAssertion::default(),
            timers: HashMap::new(),
            next_timer: 0,
            contexts: HashMap::new(),
            _reduce_motion: None,
        }
    }

    fn settle(&self, view: usize, generation: u64) {
        if let Some(v) = self.views.iter().find(|v| Retained::as_ptr(&v.view) as usize == view) {
            v.settle(generation);
        }
    }

    fn refresh(&mut self, cover: &ScreenCover) {
        if self.views.is_empty() {
            return;
        }
        let content = content(cover, &self.agents);
        for v in self.views.iter_mut() {
            v.refresh(&content);
        }
    }

    /// `accessibilityReduceMotion` changed: SwiftUI rereads it on redraw.
    fn reduce_motion_changed(&mut self) {
        for v in self.views.iter_mut() {
            v.reduce_motion_changed();
        }
    }
}

fn content(cover: &ScreenCover, agents: &AgentsService) -> CoverContent {
    let defaults = UserDefaults::standard();
    CoverContent {
        lock_message: sc::lock_message(&defaults),
        agents: agents.state().agents.clone(),
        status: cv::CoverStatus {
            is_authenticating: cover.is_authenticating,
            last_error: cover.last_error.clone(),
            requires_authentication: sc::requires_authentication(&defaults),
        },
    }
}

/// One `NSAnimationContext.runAnimationGroup`: every window's alpha to
/// `alpha`, eased in and out, then `done` once.
fn fade(windows: &[&NSWindow], alpha: f64, duration: f64, done: Option<&block2::DynBlock<dyn Fn()>>) {
    NSAnimationContext::beginGrouping();
    let ctx = NSAnimationContext::currentContext();
    ctx.setDuration(duration);
    ctx.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseInEaseOut })));
    ctx.setCompletionHandler(done);
    for window in windows {
        window.animator().setAlphaValue(alpha);
    }
    NSAnimationContext::endGrouping();
}

impl CoverSystem for AppCoverSystem {
    fn check_accessibility(&mut self, prompt: bool) -> bool {
        if prompt {
            crate::platform::accessibility::prompt_for_trust();
        }
        crate::platform::accessibility::is_trusted()
    }

    fn is_trusted(&self) -> bool {
        crate::platform::accessibility::is_trusted()
    }

    fn screen_count(&self) -> usize {
        NSScreen::screens(self.mtm).count()
    }

    fn build_windows(&mut self, level: WindowLevel) -> usize {
        self.level = level;
        let shielding = shielding_window_level();
        for (index, screen) in NSScreen::screens(self.mtm).iter().enumerate() {
            let spec = cw::spec(index, level, shielding);
            let frame = screen.frame();
            let window: Retained<CoverWindow> = unsafe {
                msg_send![
                    CoverWindow::alloc(self.mtm),
                    initWithContentRect: frame,
                    styleMask: NSWindowStyleMask(spec.style_mask as usize),
                    backing: NSBackingStoreType::Buffered,
                    defer: false,
                    screen: &*screen
                ]
            };
            // Rust owns the window; it is ordered out, never closed.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setFrame_display(frame, true);
            window.setLevel(spec.level);
            window.setCollectionBehavior(NSWindowCollectionBehavior(spec.collection_behavior as usize));
            window.setOpaque(spec.is_opaque);
            window.setBackgroundColor(Some(&NSColor::clearColor()));
            window.setHasShadow(spec.has_shadow);
            window.setRestorable(spec.is_restorable);
            window.setExcludedFromWindowsMenu(spec.excluded_from_windows_menu);
            window.setIgnoresMouseEvents(spec.ignores_mouse_events);

            let rect = window.contentLayoutRect();
            let view = CoverView::new(self.mtm, rect.size, screen.backingScaleFactor(), cw::is_primary(index));
            view.view.setFrame(rect);
            window.setContentView(Some(&view.view));

            window.setAlphaValue(spec.initial_alpha);
            window.orderFrontRegardless();
            fade(&[&window], 1.0, timing::FADE_IN, None);
            self.windows.push(window);
            self.views.push(view);
        }
        self.windows.len()
    }

    fn dismiss_windows(&mut self, animated: bool) {
        let dismissing = std::mem::take(&mut self.windows);
        let batch = self.views.dismiss(animated && !dismissing.is_empty());
        NSCursor::setHiddenUntilMouseMoves(false);
        let order_out = |windows: &[Retained<CoverWindow>]| {
            for w in windows {
                w.orderOut(None);
                w.setContentView(None);
            }
        };
        if !animated || dismissing.is_empty() {
            order_out(&dismissing);
            return;
        }
        let dismissing = Rc::new(dismissing);
        let mtm = self.mtm;
        let held = dismissing.clone();
        let done = RcBlock::new(move || {
            let held = held.clone();
            // Swift's asyncAfter(0.1) after the fade's completion.
            let _ = RunLoopTimer::once(mtm, cw::ORDER_OUT_DELAY, move || {
                order_out(&held);
                if let Some(batch) = batch {
                    dispatch_quiet(move |_, s| s.views.faded(batch));
                }
            });
        });
        let all: Vec<&NSWindow> = dismissing.iter().map(|w| &***w).collect();
        fade(&all, 0.0, timing::FADE_OUT, Some(&done));
    }

    fn set_window_level(&mut self, level: WindowLevel) {
        self.level = level;
        let raw = cw::raw_level(level, shielding_window_level());
        for w in &self.windows {
            w.setLevel(raw);
        }
    }

    fn conceal_cursor(&mut self) {
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm).activateIgnoringOtherApps(true);
        if let Some(first) = self.windows.first() {
            first.makeKeyWindow();
        }
        NSCursor::setHiddenUntilMouseMoves(true);
        main_thread::post(Box::new(|| NSCursor::setHiddenUntilMouseMoves(true)));
    }

    fn start_tap(&mut self) -> bool {
        if self.tap.is_some() {
            return true;
        }
        self.tap = EventTap::start(tap_input, tap_panic);
        self.tap.is_some()
    }

    fn stop_tap(&mut self) {
        if let Some(tap) = self.tap.take() {
            tap.stop();
        }
    }

    fn install_local_monitor(&mut self) {
        self.monitors.install_local(Rc::new(|event: LocalEvent| {
            let defaults = UserDefaults::standard();
            dispatch_now(|c, s| c.local_event(s, &defaults, event)).unwrap_or(false)
        }));
    }

    fn remove_local_monitor(&mut self) {
        self.monitors.remove_local();
    }

    fn install_panic_monitor(&mut self) {
        self.monitors.install_panic(Rc::new(|key: i64, flags: u64| {
            dispatch_quiet(move |c, s| c.global_key_down(s, key, flags));
        }));
    }

    fn remove_panic_monitor(&mut self) {
        self.monitors.remove_panic();
    }

    fn install_observers(&mut self) {
        if self.observers.count() > 0 {
            return;
        }
        self.observers.install(Rc::new(|event: CoverEvent| {
            dispatch_quiet(move |c, s| match event {
                CoverEvent::ScreenParametersChanged => c.screen_parameters_changed(s),
                CoverEvent::Returned => c.returned(s),
                CoverEvent::WillSleep => c.will_sleep(s),
                CoverEvent::SessionLost => c.session_lost(s),
            });
        }));
    }

    fn remove_observers(&mut self) {
        self.observers.remove();
    }

    fn prevent_sleep(&mut self, reason: &str) {
        self.sleep.prevent(reason);
    }

    fn release_sleep(&mut self) {
        self.sleep.release();
    }

    fn declare_user_activity(&mut self) {
        self.sleep.declare_user_activity();
    }

    fn start_agents(&mut self) {
        self.agents.start();
    }

    fn schedule(&mut self, after: f64, repeats: bool, wake: CoverWake) -> TimerId {
        self.next_timer += 1;
        let id = self.next_timer;
        let fire = move || {
            dispatch_quiet(move |c, s| {
                if !repeats {
                    s.timers.remove(&id);
                }
                c.wake(s, wake);
            })
        };
        let modes = if wake.default_mode_only() { TimerModes::Default } else { TimerModes::Common };
        let timer = RunLoopTimer::add(self.mtm, after, repeats, modes, None, fire);
        self.timers.insert(id, timer);
        id
    }

    fn cancel(&mut self, timer: TimerId) {
        if let Some(t) = self.timers.remove(&timer) {
            t.cancel();
        }
    }

    fn screen_is_locked(&self) -> bool {
        crate::platform::cover::screen_is_locked()
    }

    fn can_evaluate(&mut self, context: u64) -> Result<(), String> {
        let Some(auth) = AuthContext::new() else {
            return Err("LocalAuthentication is unavailable".to_string());
        };
        let answer = auth.can_evaluate();
        if answer.is_ok() {
            self.contexts.insert(context, auth);
        }
        answer
    }

    fn begin_evaluation(&mut self, context: u64, reason: &str) {
        let Some(auth) = self.contexts.get(&context) else { return };
        auth.evaluate(reason, move |granted| {
            dispatch_quiet(move |c, s| {
                s.contexts.remove(&context);
                c.evaluated(s, context, granted);
            })
        });
    }

    fn invalidate_context(&mut self, context: u64) {
        if let Some(auth) = self.contexts.remove(&context) {
            auth.invalidate();
        }
    }

    fn now(&self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
    }
}

/// The tap's `.loupeCoverInput`.
fn tap_input() {
    let defaults = UserDefaults::standard();
    dispatch_quiet(move |c, s| c.cover_input(s, &defaults));
}

/// The tap's `.loupeCoverPanic`.
fn tap_panic() {
    dispatch_quiet(|c, s| c.panic(s));
}

// MARK: - The controller

struct Controller {
    cover: ScreenCover,
    sys: AppCoverSystem,
}

thread_local! {
    static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

/// Runs `f` on the controller now and refreshes the views; None when there
/// is no controller or it is already running.
fn dispatch_now<R>(f: impl FnOnce(&mut ScreenCover, &mut AppCoverSystem) -> R) -> Option<R> {
    CONTROLLER.with(|c| {
        let mut guard = c.try_borrow_mut().ok()?;
        let ctl = guard.as_mut()?;
        let r = f(&mut ctl.cover, &mut ctl.sys);
        ctl.sys.refresh(&ctl.cover);
        Some(r)
    })
}

/// Runs `f` on the controller, now or, when it is already running, on the
/// next main queue turn.
fn dispatch_quiet(f: impl FnOnce(&mut ScreenCover, &mut AppCoverSystem) + 'static) {
    let busy = CONTROLLER.with(|c| c.try_borrow_mut().is_err());
    if !busy {
        dispatch_now(f);
        return;
    }
    if let Some(mtm) = MainThreadMarker::new() {
        main_thread::post_local(mtm, move || dispatch_quiet(f));
    }
}

/// `appState.screenCoverService`, made once with the agents service it
/// starts while covered.
pub fn install(mtm: MainThreadMarker, agents: Arc<AgentsService>) {
    CONTROLLER.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_some() {
            return;
        }
        // `@Published agents`: each change redraws the views, from the main
        // queue as SwiftUI's observation would.
        agents.on_change(Arc::new(|| main_thread::post(Box::new(|| dispatch_quiet(|_, _| {})))));
        let mut sys = AppCoverSystem::new(mtm, agents);
        sys._reduce_motion = Some(observe_reduce_motion());
        *c = Some(Controller { cover: ScreenCover::new(), sys });
    });
}

/// `@Environment(\.accessibilityReduceMotion)`, which SwiftUI keeps live.
fn observe_reduce_motion() -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let block = RcBlock::new(|_: NonNull<NSNotification>| dispatch_quiet(|_, s| s.reduce_motion_changed()));
    unsafe {
        NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    }
}

/// The menu's Toggle Screen Cover.
pub fn toggle() {
    dispatch_quiet(|c, s| c.toggle(s, &UserDefaults::standard()));
}

/// The header's cover button (`screenCover.cover()`).
pub fn cover() {
    dispatch_quiet(|c, s| c.cover(s));
}

/// `applicationWillTerminate`'s `forceUncover()`.
pub fn force_uncover() {
    dispatch_quiet(|c, s| c.force_uncover(s));
}

/// Whether the cover is up, for the menu's check mark.
pub fn is_covered() -> bool {
    CONTROLLER.with(|c| c.try_borrow().ok().and_then(|c| c.as_ref().map(|c| c.cover.is_covered))).unwrap_or(false)
}

// MARK: - The selftest

/// One line per view of this slice, each built off screen: no window is
/// made or ordered, no tap, monitor, observer or authentication context.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let content = CoverContent {
        lock_message: sc::DEFAULT_MESSAGE.to_string(),
        agents: Vec::new(),
        status: cv::CoverStatus::default(),
    };
    let size = NSSize::new(1440.0, 900.0);
    let mut lines = Vec::new();
    for is_primary in [true, false] {
        let mut view = CoverView::new(mtm, size, 2.0, is_primary);
        view.refresh(&content);
        lines.push(format!("cover view: {}", view.summary(&content)));
    }
    let spec = cw::spec(0, WindowLevel::Shield, shielding_window_level());
    lines.push(format!(
        "cover window spec: level {}, behavior {:#x}, ignores mouse {}, can become key {}",
        spec.level, spec.collection_behavior, spec.ignores_mouse_events, spec.can_become_key
    ));
    lines
}
