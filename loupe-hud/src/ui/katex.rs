//! MathBlockView and KaTeXView (MarkdownBlocks.swift): display math drawn
//! by KaTeX in a WKWebView, which reports its height through the
//! "sizeChange" script message and, as a fallback, the page's
//! `document.body.scrollHeight` once it finishes loading. The page, the
//! messages and the reload rule are `crate::markdown::katex`.
//!
//! KaTeX 0.16.11 comes from jsDelivr, as in Swift, so the math draws only
//! when the network answers; offline the block stays 44 points of empty
//! background (as in Swift).

use std::cell::RefCell;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSBox, NSBoxType, NSColor, NSLayoutConstraint, NSTitlePosition, NSView};
use objc2_foundation::{
    NSArray, NSError, NSObjectNSKeyValueCoding, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
    WKWebViewConfiguration,
};

use crate::markdown::katex::{self, LastLoad, Scheme};

pub struct CoordinatorIvars {
    last: RefCell<LastLoad>,
    /// MathBlockView's `contentHeight`: the box's height constraint.
    height: RefCell<Option<Retained<NSLayoutConstraint>>>,
}

define_class!(
    // KaTeXView.Coordinator: the size messages and the load fallback.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudKaTeXCoordinator"]
    #[ivars = CoordinatorIvars]
    pub struct Coordinator;

    unsafe impl NSObjectProtocol for Coordinator {}

    unsafe impl WKScriptMessageHandler for Coordinator {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let body = unsafe { message.body() };
            let Some(text) = body.downcast_ref::<NSString>() else { return };
            if let Some(h) = katex::parse_size_message(&text.to_string()) {
                self.set_height_later(h);
            }
        }
    }

    unsafe impl WKNavigationDelegate for Coordinator {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            let weak = Weak::from_retained(&self.retain());
            let block = RcBlock::new(move |result: *mut AnyObject, _error: *mut NSError| {
                // `result as? CGFloat`: any number.
                let value = unsafe { result.as_ref() }
                    .and_then(|r| r.downcast_ref::<NSNumber>())
                    .map(|n| n.doubleValue());
                if let Some(h) = katex::measured_height(value) {
                    if let Some(c) = weak.load() {
                        c.set_height_later(h);
                    }
                }
            });
            unsafe {
                web_view.evaluateJavaScript_completionHandler(&NSString::from_str(katex::MEASURE_SCRIPT), Some(&block))
            };
        }
    }
);

impl Coordinator {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm)
            .set_ivars(CoordinatorIvars { last: RefCell::new(LastLoad::default()), height: RefCell::new(None) });
        unsafe { msg_send![super(this), init] }
    }

    /// Swift's `DispatchQueue.main.async { heightBinding.wrappedValue = h }`
    /// hops to the main queue so SwiftUI state is not written during a view
    /// update. WebKit already calls both callbacks on the main thread and
    /// a constraint has no such rule, so the height is set at once.
    fn set_height_later(&self, h: f64) {
        if let Some(constraint) = self.ivars().height.borrow().as_ref() {
            constraint.setConstant(h);
        }
    }

    pub fn height(&self) -> Option<f64> {
        self.ivars().height.borrow().as_ref().map(|c| c.constant())
    }
}

/// The view's color scheme: dark when its appearance best matches dark aqua.
pub(super) fn scheme_of(view: &NSView) -> Scheme {
    let names = unsafe { NSArray::from_slice(&[NSAppearanceNameDarkAqua, NSAppearanceNameAqua]) };
    let best = view.effectiveAppearance().bestMatchFromAppearancesWithNames(&names);
    if best.is_some_and(|b| unsafe { &*b == NSAppearanceNameDarkAqua }) {
        Scheme::Dark
    } else {
        Scheme::Light
    }
}

fn load(web_view: &WKWebView, expression: &str, font_size: f64, scheme: Scheme) {
    let html = katex::html(expression, font_size, scheme);
    unsafe { web_view.loadHTMLString_baseURL(&NSString::from_str(&html), None) };
}

pub struct MathIvars {
    coordinator: Retained<Coordinator>,
    web_view: Retained<WKWebView>,
    expression: String,
    /// False for the selftest, which stays off the network.
    load_page: bool,
}

define_class!(
    // MathBlockView: the web view in its rounded box, holding the
    // coordinator (the web view's navigation delegate is weak).
    #[unsafe(super(NSBox, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudMathBlockView"]
    #[ivars = MathIvars]
    pub struct MathBlockView;

    impl MathBlockView {
        /// SwiftUI calls `updateNSView` with the new `colorScheme` when the
        /// appearance changes, and KaTeXView reloads the page in the new
        /// text color; this is that call.
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_appearance(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            let scheme = scheme_of(self);
            let page = self.coordinator().ivars().last.borrow_mut().reload_for_scheme(scheme);
            if let (Some(html), true) = (page, self.ivars().load_page) {
                unsafe { self.web_view().loadHTMLString_baseURL(&NSString::from_str(&html), None) };
            }
        }
    }
);

impl MathBlockView {
    pub fn coordinator(&self) -> &Coordinator {
        &self.ivars().coordinator
    }
    pub fn web_view(&self) -> &WKWebView {
        &self.ivars().web_view
    }
    pub fn expression(&self) -> &str {
        &self.ivars().expression
    }
}

/// MathBlockView for `expression`: the window background at 0.4, a
/// hairline border of secondary at 0.15, corners of 6, the full `width`,
/// 44 points high until the page reports its height. `load_page` false
/// builds it without loading the page (the selftest stays off the network).
pub fn math_block(mtm: MainThreadMarker, expression: &str, scale: f64, width: f64, load_page: bool) -> Retained<MathBlockView> {
    let coordinator = Coordinator::new(mtm);
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    unsafe {
        config
            .userContentController()
            .addScriptMessageHandler_name(ProtocolObject::from_ref(&*coordinator), &NSString::from_str(katex::HANDLER_NAME))
    };
    let (w, h) = katex::WEB_VIEW_SIZE;
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
    let web_view = unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &config) };
    unsafe { web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*coordinator))) };
    unsafe { web_view.setValue_forKey(Some(&NSNumber::new_bool(false)), &NSString::from_str("drawsBackground")) };

    let this = MathBlockView::alloc(mtm).set_ivars(MathIvars {
        coordinator: coordinator.clone(),
        web_view: web_view.clone(),
        expression: expression.to_string(),
        load_page,
    });
    let view: Retained<MathBlockView> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    view.setBoxType(NSBoxType::Custom);
    view.setTitlePosition(NSTitlePosition::NoTitle);
    view.setFillColor(&NSColor::windowBackgroundColor().colorWithAlphaComponent(katex::BACKGROUND_OPACITY));
    view.setBorderColor(&NSColor::secondaryLabelColor().colorWithAlphaComponent(katex::BORDER_OPACITY));
    view.setBorderWidth(katex::BORDER_WIDTH);
    view.setCornerRadius(katex::CORNER_RADIUS);
    view.setContentViewMargins(NSSize::new(0.0, 0.0));
    view.setContentView(Some(&web_view));
    view.widthAnchor().constraintEqualToConstant(width).setActive(true);
    let height = view.heightAnchor().constraintEqualToConstant(katex::INITIAL_HEIGHT);
    height.setActive(true);
    *coordinator.ivars().height.borrow_mut() = Some(height);

    let font_size = katex::FONT_SIZE * scale;
    let scheme = scheme_of(&view);
    if load_page {
        // makeNSView loads once; the first updateNSView finds the
        // coordinator's "", 0, dark and loads again (a Swift oddity, kept).
        load(&web_view, expression, font_size, scheme);
    }
    if coordinator.ivars().last.borrow_mut().update(expression, font_size, scheme) && load_page {
        load(&web_view, expression, font_size, scheme);
    }
    view
}

/// The selftest's line: built, never loaded.
pub fn selftest_line(mtm: MainThreadMarker) -> String {
    let expression = "\\frac{a}{b}";
    let view = math_block(mtm, expression, 1.0, 380.0, false);
    let scheme = scheme_of(&view);
    format!(
        "view markdown.math: {} webView={} height={:?} htmlBytes={} scheme={scheme:?} loaded=false",
        view.class().name().to_string_lossy(),
        view.web_view().class().name().to_string_lossy(),
        view.coordinator().height(),
        katex::html(view.expression(), katex::FONT_SIZE, scheme).len(),
    )
}
