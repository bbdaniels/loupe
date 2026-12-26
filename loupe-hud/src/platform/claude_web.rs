//! The hidden WebKit view behind the claude.ai fetch
//! (LoupeHUD/Services/ClaudeWebFetcher.swift): the real
//! [`crate::account::claude_web::WebPage`] and the fetcher that holds the
//! `userInitiated` activity around [`crate::account::claude_web::json`].
//!
//! Swift's fetcher is a main-actor singleton awaited from async code. Here
//! the web view, its panel and its delegate live in a main-thread
//! thread-local (one per app, as `ClaudeWebFetcher.shared` is), and
//! [`WebKitPage`] is called from a background thread: each step hops to the
//! main thread and then waits on a channel for WebKit's completion. Called
//! on the main thread it fails with [`ClaudeWebError::WebKit`] rather than
//! wait on a completion that only the main thread could deliver.

use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBackingStoreType, NSPanel, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask};
use objc2_foundation::{
    NSActivityOptions, NSDate, NSDictionary, NSError, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires,
    NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookieSecure, NSHTTPCookieValue, NSMutableURLRequest, NSNotification,
    NSNumber, NSObject, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL,
};
use objc2_web_kit::{
    WKContentWorld, WKNavigation, WKNavigationDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};

use super::logger::{Level, Logger};
use super::main_thread;
use crate::account::claude_web::{
    self, ClaudeWebError, WebPage, COOKIE_DOMAIN, COOKIE_LIFETIME, COOKIE_NAME, FETCH_SCRIPT, MAX_ATTEMPTS,
    OFFSCREEN_ORIGIN, ORIGIN, PANEL_SIZE, PRIME_ACCEPT, PRIME_TIMEOUT, USER_AGENT,
};
use crate::account::usage_service::UsageFetcher;

fn logger() -> Logger {
    Logger::new("com.bbdaniels.loupe.hud", "ClaudeWebFetcher")
}

/// `kCGDesktopIconWindowLevelKey`.
const DESKTOP_ICON_WINDOW_LEVEL_KEY: i32 = 18;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowLevelForKey(key: i32) -> i32;
}

type LoadResult = Result<(), ClaudeWebError>;

/// The main thread's web view.
struct Page {
    web_view: Retained<WKWebView>,
    panel: Retained<NSPanel>,
    _delegate: Retained<Delegate>,
    primed: bool,
    /// Swift's `loadContinuation`.
    load: Option<mpsc::Sender<LoadResult>>,
    /// Stands in for cancelling Swift's `loadTimeoutWork`: a timeout acts
    /// only on the load it was scheduled for.
    load_generation: u64,
}

thread_local! {
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

define_class!(
    // The web view's navigation delegate and the panel's window delegate.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudClaudeWebDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            // Swift hops through `Task { @MainActor }`; so does this.
            main_thread::post(Box::new(|| resume_load(Ok(()))));
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            let e = ClaudeWebError::WebKit(error.localizedDescription().to_string());
            main_thread::post(Box::new(move || resume_load(Err(e))));
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            let e = ClaudeWebError::WebKit(error.localizedDescription().to_string());
            main_thread::post(Box::new(move || resume_load(Err(e))));
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        /// The self-healing offscreen pin: whatever moves the panel onto a
        /// visible screen, it is snapped back.
        #[unsafe(method(windowDidMove:))]
        fn window_did_move(&self, _notification: &NSNotification) {
            main_thread::post(Box::new(enforce_offscreen));
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

fn offscreen() -> NSPoint {
    NSPoint::new(OFFSCREEN_ORIGIN.0, OFFSCREEN_ORIGIN.1)
}

fn enforce_offscreen() {
    PAGE.with_borrow(|page| {
        let Some(page) = page else { return };
        if page.panel.frame().origin != offscreen() {
            page.panel.setFrameOrigin(offscreen());
        }
    })
}

fn resume_load(result: LoadResult) {
    let waiter = PAGE.with_borrow_mut(|page| page.as_mut().and_then(|p| p.load.take()));
    if let Some(w) = waiter {
        let _ = w.send(result);
    }
}

/// `ensureWebView()`.
fn ensure_on_main(mtm: MainThreadMarker) {
    if PAGE.with_borrow(|p| p.is_some()) {
        return;
    }
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    unsafe {
        // Persists cf_clearance across polls.
        config.setWebsiteDataStore(&WKWebsiteDataStore::defaultDataStore(mtm));
        config.defaultWebpagePreferences().setAllowsContentJavaScript(true);
    }
    // A real, non-zero frame so the challenge script's timers run.
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PANEL_SIZE.0, PANEL_SIZE.1));
    let web_view = unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &config) };
    let delegate = Delegate::new(mtm);
    unsafe {
        web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        web_view.setCustomUserAgent(Some(&NSString::from_str(USER_AGENT)));
    }
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    panel.setContentView(Some(&web_view));
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setRestorable(false);
    panel.setHidesOnDeactivate(false);
    panel.setExcludedFromWindowsMenu(true);
    panel.setFloatingPanel(false);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setWorksWhenModal(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::Transient
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenNone
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::CanJoinAllSpaces,
    );
    // One below the desktop icons, so even a misfire stays under every window.
    panel.setLevel(unsafe { CGWindowLevelForKey(DESKTOP_ICON_WINDOW_LEVEL_KEY) } as isize - 1);
    panel.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // Parked offscreen but never ordered out, so WebKit keeps running.
    panel.setFrameOrigin(offscreen());
    panel.orderBack(None);
    PAGE.with_borrow_mut(|p| {
        *p = Some(Page { web_view, panel, _delegate: delegate, primed: false, load: None, load_generation: 0 })
    });
    logger().log(Level::Info, "Hidden WKWebView created for claude.ai fetches");
}

fn off_main() -> Result<(), ClaudeWebError> {
    if main_thread::is_main() {
        return Err(ClaudeWebError::WebKit("the claude.ai fetch waits on WebKit and cannot run on the main thread".into()));
    }
    Ok(())
}

/// What `recv` means when the main thread dropped the sender unanswered.
fn answered<T>(rx: mpsc::Receiver<Result<T, ClaudeWebError>>) -> Result<T, ClaudeWebError> {
    rx.recv().unwrap_or(Err(ClaudeWebError::NoContext))
}

/// The real [`WebPage`]. `attempts` counts the script runs of the current
/// fetch, for the log lines Swift writes inside its retry loop.
#[derive(Debug, Default)]
pub struct WebKitPage {
    attempts: u32,
}

impl WebPage for WebKitPage {
    fn ensure(&mut self) -> Result<(), ClaudeWebError> {
        off_main()?;
        main_thread::sync(ensure_on_main);
        Ok(())
    }

    fn inject_cookie(&mut self, session_key: &str) -> Result<(), ClaudeWebError> {
        off_main()?;
        let key = session_key.to_owned();
        let (tx, rx) = mpsc::channel::<LoadResult>();
        main_thread::sync(move |_mtm| {
            let store = PAGE.with_borrow(|p| {
                p.as_ref().map(|p| unsafe { p.web_view.configuration().websiteDataStore().httpCookieStore() })
            });
            let Some(store) = store else { return tx.send(Err(ClaudeWebError::NoContext)).unwrap_or(()) };
            let domain = NSString::from_str(COOKIE_DOMAIN);
            let path = NSString::from_str("/");
            let name = NSString::from_str(COOKIE_NAME);
            let value = NSString::from_str(&key);
            let secure = NSNumber::new_bool(true);
            let expires = NSDate::dateWithTimeIntervalSinceNow(COOKIE_LIFETIME.as_secs_f64());
            let properties = unsafe {
                NSDictionary::from_slices(
                    &[NSHTTPCookieDomain, NSHTTPCookiePath, NSHTTPCookieName, NSHTTPCookieValue, NSHTTPCookieSecure, NSHTTPCookieExpires],
                    &[&*domain as &AnyObject, &path, &name, &value, &secure, &expires],
                )
            };
            let Some(cookie) = (unsafe { NSHTTPCookie::cookieWithProperties(&properties) }) else {
                return tx.send(Err(ClaudeWebError::NoContext)).unwrap_or(());
            };
            let done = RcBlock::new(move || {
                let _ = tx.send(Ok(()));
            });
            unsafe { store.setCookie_completionHandler(&cookie, Some(&done)) };
        });
        answered(rx)
    }

    fn prime(&mut self) -> Result<(), ClaudeWebError> {
        off_main()?;
        let (tx, rx) = mpsc::channel::<LoadResult>();
        let started = main_thread::sync(move |_mtm| {
            PAGE.with_borrow_mut(|page| {
                let Some(page) = page.as_mut() else { return Err(ClaudeWebError::NoContext) };
                if page.primed {
                    return Ok(false);
                }
                let url = NSURL::URLWithString(&NSString::from_str(&format!("{ORIGIN}/")))
                    .ok_or(ClaudeWebError::NoContext)?;
                let request = NSMutableURLRequest::requestWithURL(&url);
                request.setValue_forHTTPHeaderField(Some(&NSString::from_str(PRIME_ACCEPT)), &NSString::from_str("Accept"));
                let generation = GENERATION.get() + 1;
                GENERATION.set(generation);
                page.load = Some(tx);
                page.load_generation = generation;
                main_thread::post_after(
                    PRIME_TIMEOUT.as_secs_f64(),
                    Box::new(move || {
                        let waiter = PAGE.with_borrow_mut(|p| {
                            p.as_mut().filter(|p| p.load_generation == generation).and_then(|p| p.load.take())
                        });
                        if let Some(w) = waiter {
                            let _ = w.send(Err(ClaudeWebError::Timeout));
                        }
                    }),
                );
                unsafe { page.web_view.loadRequest(&request) };
                Ok(true)
            })
        })?;
        if !started {
            return Ok(());
        }
        answered(rx)?;
        main_thread::sync(|_mtm| PAGE.with_borrow_mut(|p| p.as_mut().map(|p| p.primed = true)));
        Ok(())
    }

    fn run_script(&mut self, target: &str) -> Result<Option<String>, ClaudeWebError> {
        off_main()?;
        self.attempts += 1;
        let target = target.to_owned();
        let (tx, rx) = mpsc::channel::<Result<Option<String>, ClaudeWebError>>();
        main_thread::sync(move |mtm| {
            let Some(web_view) = PAGE.with_borrow(|p| p.as_ref().map(|p| p.web_view.clone())) else {
                return tx.send(Err(ClaudeWebError::NoContext)).unwrap_or(());
            };
            let key = NSString::from_str("target");
            let value = NSString::from_str(&target);
            let arguments = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[&*value as &AnyObject]);
            let done = RcBlock::new(move |raw: *mut AnyObject, error: *mut NSError| {
                if let Some(error) = unsafe { error.as_ref() } {
                    let _ = tx.send(Err(ClaudeWebError::WebKit(error.localizedDescription().to_string())));
                    return;
                }
                // `raw as? String`.
                let text = unsafe { raw.as_ref() }.and_then(|o| o.downcast_ref::<NSString>()).map(|s| s.to_string());
                let _ = tx.send(Ok(text));
            });
            unsafe {
                web_view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(FETCH_SCRIPT),
                    Some(&arguments),
                    None,
                    &WKContentWorld::pageWorld(mtm),
                    Some(&done),
                )
            };
        });
        answered(rx)
    }

    fn sleep(&mut self, d: Duration) {
        logger().log(
            Level::Info,
            &format!("Cloudflare not cleared (attempt {}/{MAX_ATTEMPTS}); waiting {}s", self.attempts, d.as_secs()),
        );
        std::thread::sleep(d);
    }
}

/// `ClaudeWebFetcher.json(path:sessionKey:)`: the retry loop over the web
/// view, inside a `userInitiated` activity so App Nap and timer throttling
/// do not stall the offscreen challenge script.
#[derive(Debug, Default)]
pub struct ClaudeWebFetcher {
    page: WebKitPage,
}

impl UsageFetcher for ClaudeWebFetcher {
    fn json(&mut self, path: &str, session_key: &str) -> Result<Vec<u8>, ClaudeWebError> {
        let info = NSProcessInfo::processInfo();
        let activity =
            info.beginActivityWithOptions_reason(NSActivityOptions::UserInitiated, &NSString::from_str("claude.ai usage fetch"));
        self.page.attempts = 0;
        let result = claude_web::json(&mut self.page, path, session_key);
        match &result {
            Ok(_) if self.page.attempts > 1 => {
                logger().log(Level::Info, &format!("claude.ai fetch cleared after {} attempts", self.page.attempts))
            }
            Err(ClaudeWebError::CloudflareChallenge) => {
                logger().log(Level::Error, &format!("Cloudflare challenge unresolved after {MAX_ATTEMPTS} attempts"))
            }
            _ => {}
        }
        unsafe { info.endActivity(&activity) };
        result
    }
}
