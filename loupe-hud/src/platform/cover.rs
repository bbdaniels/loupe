//! The screen cover's system calls (LoupeHUD/Services/
//! ScreenCoverService.swift): `SleepAssertionBox`, `screenIsLocked`,
//! `CGShieldingWindowLevel`, the event tap on its own run-loop thread
//! ([`EventTap`]), `LAContext` ([`AuthContext`]), the NSEvent local and
//! panic monitors ([`InputMonitors`]) and the screen, workspace and
//! distributed observers ([`CoverObservers`]). The cover windows and their
//! view are `ui/cover.rs`, which joins these into the real
//! [`crate::system::screen_cover::CoverSystem`].

use objc2_foundation::NSString;

use super::cf::{bridge, Owned, CFTypeRef};
use super::logger::{Level, Logger};

type IOReturn = i32;
type AssertionId = u32;
const IO_RETURN_SUCCESS: IOReturn = 0;
/// `kIOPMAssertionLevelOn`.
const LEVEL_ON: u32 = 255;
/// `kIOPMUserActiveLocal`.
const USER_ACTIVE_LOCAL: u32 = 0;
/// `kIOPMAssertionTypeNoDisplaySleep`.
const NO_DISPLAY_SLEEP: &str = "NoDisplaySleepAssertion";

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPMAssertionCreateWithName(kind: CFTypeRef, level: u32, name: CFTypeRef, id: *mut AssertionId) -> IOReturn;
    fn IOPMAssertionDeclareUserActivity(name: CFTypeRef, kind: u32, id: *mut AssertionId) -> IOReturn;
    fn IOPMAssertionRelease(id: AssertionId) -> IOReturn;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
}

fn logger() -> Logger {
    Logger::new("com.bbdaniels.loupe.hud", "ScreenCover")
}

/// `SleepAssertionBox`: the no-display-sleep assertion, released on drop.
#[derive(Debug, Default)]
pub struct SleepAssertion {
    assertion: AssertionId,
    /// Kept and passed back on each declaration, as Swift does; never
    /// released (macOS lets the activity assertion time out on its own).
    activity: AssertionId,
    active: bool,
}

impl SleepAssertion {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn prevent(&mut self, reason: &str) {
        if self.active {
            return;
        }
        let kind = NSString::from_str(NO_DISPLAY_SLEEP);
        let name = NSString::from_str(reason);
        let result = unsafe { IOPMAssertionCreateWithName(bridge(&*kind), LEVEL_ON, bridge(&*name), &mut self.assertion) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("Display-sleep assertion failed: {result}"));
            return;
        }
        self.active = true;
    }

    /// The display assertion alone does not defeat the screensaver idle
    /// timer; declaring user activity does.
    pub fn declare_user_activity(&mut self) {
        let name = NSString::from_str("LoupeHUD screen cover");
        let result = unsafe { IOPMAssertionDeclareUserActivity(bridge(&*name), USER_ACTIVE_LOCAL, &mut self.activity) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("DeclareUserActivity failed: {result}"));
        }
    }

    pub fn release(&mut self) {
        if !self.active {
            return;
        }
        let result = unsafe { IOPMAssertionRelease(self.assertion) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("Failed to release display-sleep assertion: {result}"));
        }
        // Swift clears the flag even when the release failed.
        self.active = false;
    }
}

impl Drop for SleepAssertion {
    fn drop(&mut self) {
        self.release()
    }
}

/// `CGSSessionScreenIsLocked` in the current session's dictionary; false
/// when there is no session or the key is missing or not a boolean.
pub fn screen_is_locked() -> bool {
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    let Some(session) = (unsafe { Owned::from_create(session) }) else { return false };
    let key = NSString::from_str("CGSSessionScreenIsLocked");
    let value = unsafe { super::cf::CFDictionaryGetValue(session.as_ptr(), bridge(&*key)) };
    super::cf::as_bool(value).unwrap_or(false)
}

// MARK: - The shield level

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGShieldingWindowLevel() -> i32;
}

/// `CGShieldingWindowLevel()`: over everything, system dialogs too.
pub fn shielding_window_level() -> isize {
    unsafe { CGShieldingWindowLevel() as isize }
}

// MARK: - The event tap

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::system::screen_cover::{self as sc, TapAction, TapEventType};

type CGEventRef = *mut c_void;
type TapCallback = extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

/// `kCGSessionEventTap`, `kCGHeadInsertEventTap`, `kCGEventTapOptionDefault`.
const SESSION_EVENT_TAP: u32 = 1;
const HEAD_INSERT_EVENT_TAP: u32 = 0;
const TAP_OPTION_DEFAULT: u32 = 0;
/// `kCGKeyboardEventKeycode`.
const KEYBOARD_EVENT_KEYCODE: u32 = 9;
/// `QOS_CLASS_USER_INTERACTIVE`.
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> CFTypeRef;
    fn CGEventTapEnable(tap: CFTypeRef, enable: bool);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(allocator: CFTypeRef, port: CFTypeRef, order: isize) -> CFTypeRef;
    fn CFRunLoopGetCurrent() -> CFTypeRef;
    fn CFRunLoopAddSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRemoveSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    fn CFRunLoopRunInMode(mode: CFTypeRef, seconds: f64, return_after_source_handled: u8) -> i32;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    static kCFRunLoopCommonModes: CFTypeRef;
    static kCFRunLoopDefaultMode: CFTypeRef;
}

extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
}

/// The `CGEventType`s the callback acts on, by raw value.
fn tap_event_type(raw: u32) -> Option<TapEventType> {
    use TapEventType::*;
    [
        LeftMouseDown,
        LeftMouseUp,
        RightMouseDown,
        RightMouseUp,
        KeyDown,
        KeyUp,
        FlagsChanged,
        ScrollWheel,
        OtherMouseDown,
        OtherMouseUp,
        TapDisabledByTimeout,
        TapDisabledByUserInput,
    ]
    .into_iter()
    .find(|t| *t as u32 == raw)
}

/// `CoverTapContext`: the tap and the input throttle, owned by the tap
/// thread for its whole run and freed there when its run loop exits, so the
/// callback never reads a freed context. `on_input` and `on_panic` run on
/// the main queue (Swift posts `.loupeCoverInput` and `.loupeCoverPanic`
/// there).
struct TapContext {
    tap: CFTypeRef,
    last_input_post: f64,
    on_input: fn(),
    on_panic: fn(),
}

/// `coverTapCallback`: every event is swallowed.
extern "C" fn tap_callback(_proxy: *mut c_void, kind: u32, event: CGEventRef, refcon: *mut c_void) -> CGEventRef {
    let Some(kind) = tap_event_type(kind) else { return std::ptr::null_mut() };
    let ctx = refcon as *mut TapContext;
    let (key_code, flags) = if kind == TapEventType::KeyDown {
        unsafe { (CGEventGetIntegerValueField(event, KEYBOARD_EVENT_KEYCODE), CGEventGetFlags(event)) }
    } else {
        (0, 0)
    };
    let now = unsafe { CFAbsoluteTimeGetCurrent() };
    let last = if ctx.is_null() { None } else { Some(unsafe { &mut (*ctx).last_input_post }) };
    match sc::tap_decision(kind, key_code, flags, now, last) {
        TapAction::Reenable => {
            let tap = unsafe { (*ctx).tap };
            if !tap.is_null() {
                unsafe { CGEventTapEnable(tap, true) };
            }
        }
        TapAction::Panic => {
            // Without a context there is no handler to post to; Swift posts a
            // notification the service observes, which needs none.
            if !ctx.is_null() {
                let f = unsafe { (*ctx).on_panic };
                super::main_thread::post(Box::new(f));
            }
        }
        TapAction::Input => {
            let f = unsafe { (*ctx).on_input };
            super::main_thread::post(Box::new(f));
        }
        TapAction::Swallow => {}
    }
    std::ptr::null_mut()
}

struct SendPtr(*mut c_void);
// SAFETY: the context and the retained tap are handed to the tap thread,
// which alone touches the context until it frees it; a CFMachPort may be
// enabled and used as a run-loop source from any thread.
unsafe impl Send for SendPtr {}

/// The running tap: `eventTap` and `tapThread`.
pub struct EventTap {
    tap: CFTypeRef,
    cancelled: Arc<AtomicBool>,
}

impl EventTap {
    /// `CGEvent.tapCreate` on the session, at the head, with Swift's mask,
    /// and its thread started; None when the tap would not create.
    pub fn start(on_input: fn(), on_panic: fn()) -> Option<EventTap> {
        let ctx = Box::into_raw(Box::new(TapContext { tap: std::ptr::null(), last_input_post: 0.0, on_input, on_panic }));
        let tap = unsafe {
            CGEventTapCreate(
                SESSION_EVENT_TAP,
                HEAD_INSERT_EVENT_TAP,
                TAP_OPTION_DEFAULT,
                sc::tap_event_mask(),
                tap_callback,
                ctx as *mut c_void,
            )
        };
        if tap.is_null() {
            drop(unsafe { Box::from_raw(ctx) });
            logger().log_public(Level::Error, "Could not create event tap — force uncovering");
            return None;
        }
        unsafe { (*ctx).tap = tap };
        // The thread's own reference, released when it ends.
        unsafe { super::cf::CFRetain(tap) };
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let handed = (SendPtr(ctx as *mut c_void), SendPtr(tap as *mut c_void));
        let spawned = std::thread::Builder::new().name(sc::TAP_THREAD_NAME.to_string()).spawn(move || {
            let (ctx, tap) = handed;
            let (ctx, tap) = (ctx.0 as *mut TapContext, tap.0 as CFTypeRef);
            unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
            let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0) };
            if source.is_null() {
                drop(unsafe { Box::from_raw(ctx) });
                unsafe { super::cf::CFRelease(tap) };
                return;
            }
            let run_loop = unsafe { CFRunLoopGetCurrent() };
            unsafe {
                CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
            }
            while !stop.load(Ordering::SeqCst) {
                unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, 0) };
            }
            unsafe {
                CGEventTapEnable(tap, false);
                CFRunLoopRemoveSource(run_loop, source, kCFRunLoopCommonModes);
                super::cf::CFRelease(source);
                drop(Box::from_raw(ctx));
                super::cf::CFRelease(tap);
            }
        });
        if spawned.is_err() {
            // No thread took the context: nothing will run the tap, so it is
            // disabled and everything freed here.
            unsafe {
                CGEventTapEnable(tap, false);
                drop(Box::from_raw(ctx));
                super::cf::CFRelease(tap);
                super::cf::CFRelease(tap);
            }
            return None;
        }
        Some(EventTap { tap, cancelled })
    }

    /// `stopInputBlocking`'s half: the tap disabled now and its thread
    /// cancelled (it ends within its 0.25 s run-loop slice).
    pub fn stop(self) {
        drop(self)
    }
}

impl Drop for EventTap {
    fn drop(&mut self) {
        unsafe { CGEventTapEnable(self.tap, false) };
        self.cancelled.store(true, Ordering::SeqCst);
        unsafe { super::cf::CFRelease(self.tap) };
    }
}

// MARK: - LocalAuthentication

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ProtocolObject};
use objc2::msg_send;
use objc2_foundation::NSError;

#[link(name = "LocalAuthentication", kind = "framework")]
extern "C" {}

/// `LAPolicy.deviceOwnerAuthentication`: biometrics, a watch or the
/// password.
const DEVICE_OWNER_AUTHENTICATION: isize = 2;

/// One `LAContext`, with Swift's button titles.
pub struct AuthContext(Retained<AnyObject>);

impl AuthContext {
    /// `LAContext()`; None only when the framework's class is missing.
    pub fn new() -> Option<AuthContext> {
        let class = AnyClass::get(c"LAContext")?;
        let context: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
        let context = context?;
        unsafe {
            let _: () = msg_send![&*context, setLocalizedCancelTitle: &*NSString::from_str(sc::AUTH_CANCEL_TITLE)];
            let _: () = msg_send![&*context, setLocalizedFallbackTitle: &*NSString::from_str(sc::AUTH_FALLBACK_TITLE)];
        }
        Some(AuthContext(context))
    }

    /// `canEvaluatePolicy(.deviceOwnerAuthentication, error:)`; Err with
    /// the error's description ("unknown" without one).
    pub fn can_evaluate(&self) -> Result<(), String> {
        let mut error: *mut NSError = std::ptr::null_mut();
        let ok: Bool = unsafe {
            msg_send![&*self.0, canEvaluatePolicy: DEVICE_OWNER_AUTHENTICATION, error: &mut error as *mut *mut NSError]
        };
        if ok.as_bool() {
            return Ok(());
        }
        let description = unsafe { error.as_ref() }.map_or_else(|| "unknown".to_string(), |e| e.localizedDescription().to_string());
        logger().log_public(Level::Error, &format!("Authentication unavailable: {description}"));
        Err(description)
    }

    /// `evaluatePolicy(.deviceOwnerAuthentication, localizedReason:)`; its
    /// answer (false on any error) is handed to `answer` on the main queue.
    /// The reply comes on LocalAuthentication's own queue, so the main
    /// thread never waits for the dialog.
    pub fn evaluate(&self, reason: &str, answer: impl FnOnce(bool) + Send + 'static) {
        let answer = std::sync::Mutex::new(Some(answer));
        let reply = block2::RcBlock::new(move |success: Bool, _error: *mut NSError| {
            if let Some(answer) = answer.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let granted = success.as_bool();
                super::main_thread::post(Box::new(move || answer(granted)));
            }
        });
        unsafe {
            let _: () = msg_send![
                &*self.0,
                evaluatePolicy: DEVICE_OWNER_AUTHENTICATION,
                localizedReason: &*NSString::from_str(reason),
                reply: &*reply
            ];
        }
    }

    /// `invalidate()`: a pending dialog is dismissed and answers false.
    pub fn invalidate(&self) {
        unsafe {
            let _: () = msg_send![&*self.0, invalidate];
        }
    }
}

// MARK: - The NSEvent monitors

use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventType};

use crate::system::screen_cover::LocalEvent;

/// `installLocalInputMonitor` and `installPanicMonitor`.
#[derive(Default)]
pub struct InputMonitors {
    local: Option<Retained<AnyObject>>,
    panic: Option<Retained<AnyObject>>,
}

impl InputMonitors {
    /// Key down, the three mouse downs and the scroll wheel in this app;
    /// `handle` answers true when the event is consumed.
    pub fn install_local(&mut self, handle: Rc<dyn Fn(LocalEvent) -> bool>) {
        if self.local.is_some() {
            return;
        }
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let e = unsafe { event.as_ref() };
            let local = if e.r#type() == NSEventType::KeyDown {
                LocalEvent::KeyDown { key_code: e.keyCode() as i64, flags: e.modifierFlags().0 as u64 }
            } else if e.r#type() == NSEventType::ScrollWheel {
                LocalEvent::ScrollWheel
            } else {
                LocalEvent::MouseDown
            };
            if handle(local) { std::ptr::null_mut() } else { event.as_ptr() }
        });
        let mask = NSEventMask::KeyDown
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown
            | NSEventMask::ScrollWheel;
        self.local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    }

    pub fn remove_local(&mut self) {
        if let Some(m) = self.local.take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }

    /// Key down in other apps (the dialog): `handle` gets the key code and
    /// the modifier flags.
    pub fn install_panic(&mut self, handle: Rc<dyn Fn(i64, u64)>) {
        if self.panic.is_some() {
            return;
        }
        let block = RcBlock::new(move |event: NonNull<NSEvent>| {
            let e = unsafe { event.as_ref() };
            handle(e.keyCode() as i64, e.modifierFlags().0 as u64);
        });
        self.panic = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block);
    }

    pub fn remove_panic(&mut self) {
        if let Some(m) = self.panic.take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }
}

impl Drop for InputMonitors {
    fn drop(&mut self) {
        self.remove_local();
        self.remove_panic();
    }
}

// MARK: - The observers

use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace, NSWorkspaceScreensDidWakeNotification,
    NSWorkspaceSessionDidBecomeActiveNotification, NSWorkspaceSessionDidResignActiveNotification,
    NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue,
};

/// What an observer saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverEvent {
    /// `didChangeScreenParametersNotification`.
    ScreenParametersChanged,
    /// The screens woke, the session became active or the screen unlocked.
    Returned,
    /// `willSleepNotification`.
    WillSleep,
    /// The screen locked or the session resigned.
    SessionLost,
}

/// The distributed screen lock notifications.
pub const SCREEN_IS_LOCKED: &str = "com.apple.screenIsLocked";
pub const SCREEN_IS_UNLOCKED: &str = "com.apple.screenIsUnlocked";

/// `installObservers`: each observer on the main queue.
#[derive(Default)]
pub struct CoverObservers {
    tokens: Vec<(Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>)>,
}

impl CoverObservers {
    pub fn install(&mut self, handle: Rc<dyn Fn(CoverEvent)>) {
        let app = NSNotificationCenter::defaultCenter();
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let distributed: Retained<NSNotificationCenter> = Retained::into_super(NSDistributedNotificationCenter::defaultCenter());
        let locked = NSString::from_str(SCREEN_IS_LOCKED);
        let unlocked = NSString::from_str(SCREEN_IS_UNLOCKED);
        // Swift's order.
        let wanted: [(&Retained<NSNotificationCenter>, &NSString, CoverEvent); 7] = unsafe {
            [
                (&app, NSApplicationDidChangeScreenParametersNotification, CoverEvent::ScreenParametersChanged),
                (&workspace, NSWorkspaceScreensDidWakeNotification, CoverEvent::Returned),
                (&workspace, NSWorkspaceSessionDidBecomeActiveNotification, CoverEvent::Returned),
                (&workspace, NSWorkspaceWillSleepNotification, CoverEvent::WillSleep),
                (&distributed, &locked, CoverEvent::SessionLost),
                (&distributed, &unlocked, CoverEvent::Returned),
                (&workspace, NSWorkspaceSessionDidResignActiveNotification, CoverEvent::SessionLost),
            ]
        };
        let queue = NSOperationQueue::mainQueue();
        for (center, name, event) in wanted {
            let handle = handle.clone();
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| handle(event));
            let token = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&queue), &block) };
            self.tokens.push((center.clone(), token));
        }
    }

    pub fn remove(&mut self) {
        for (center, token) in self.tokens.drain(..) {
            unsafe { center.removeObserver(token.as_ref()) };
        }
    }

    pub fn count(&self) -> usize {
        self.tokens.len()
    }
}

impl Drop for CoverObservers {
    fn drop(&mut self) {
        self.remove();
    }
}
