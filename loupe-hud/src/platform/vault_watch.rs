//! The Projects tab's watch on the vault (VaultProjectService.swift's
//! `watch` and `startFallback`): an FSEvents stream over the vault, whose
//! batches go through [`watch::needs_rescan`], and a dispatch timer that
//! asks for a rescan every 60 seconds whatever FSEvents says. Both deliver
//! on the main queue.

use std::ffi::{c_void, CStr, CString};

use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSString};

use super::cf::{bridge, CFTypeRef};
use super::logger::{Level, Logger};
use super::main_thread::{self, DispatchQueue};
use crate::vault::project::watch;

type FSEventStreamRef = *mut c_void;
type FSEventStreamCallback =
    extern "C" fn(stream: FSEventStreamRef, info: *mut c_void, count: usize, paths: *mut c_void, flags: *const u32, ids: *const u64);

#[repr(C)]
struct FSEventStreamContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

/// `kFSEventStreamEventIdSinceNow`.
const SINCE_NOW: u64 = u64::MAX;
const CREATE_FLAG_USE_CF_TYPES: u32 = 0x01;
const CREATE_FLAG_FILE_EVENTS: u32 = 0x10;

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: *const c_void,
        callback: FSEventStreamCallback,
        context: *const FSEventStreamContext,
        paths: CFTypeRef,
        since_when: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, queue: *const DispatchQueue);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
}

struct Info {
    root: String,
    on_rescan: Box<dyn Fn()>,
}

extern "C" fn changed(_s: FSEventStreamRef, info: *mut c_void, count: usize, paths: *mut c_void, flags: *const u32, _ids: *const u64) {
    if info.is_null() || paths.is_null() {
        return;
    }
    let info = unsafe { &*(info as *const Info) };
    // UseCFTypes: the paths are a CFArray of CFStrings.
    let array: Option<Retained<NSArray<NSString>>> = unsafe { Retained::retain(paths as *mut NSArray<NSString>) };
    let Some(array) = array else { return };
    let changed: Vec<String> = array.iter().map(|s| s.to_string()).collect();
    let flag_list: Vec<u32> = (0..count).map(|i| unsafe { *flags.add(i) }).collect();
    if watch::needs_rescan(&changed, &flag_list, &info.root) {
        (info.on_rescan)();
    }
}

/// `realpath(path)`; None when it does not resolve.
fn realpath(path: &str) -> Option<String> {
    let c = CString::new(path).ok()?;
    let p = unsafe { libc::realpath(c.as_ptr(), std::ptr::null_mut()) };
    if p.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { libc::free(p as *mut c_void) };
    Some(s)
}

/// The FSEvents stream. Dropping it stops, invalidates and releases it.
pub struct VaultStream {
    stream: FSEventStreamRef,
    info: *mut Info,
}

impl VaultStream {
    /// Watches `vault` (one second latency, file events, since now) and
    /// calls `on_rescan` on the main queue when a batch needs a rescan.
    /// None, with the error logged, when FSEvents refuses the path.
    pub fn start(vault: &str, on_rescan: Box<dyn Fn()>) -> Option<Self> {
        // Swift's vault is a URL: FSEvents and realpath get its path.
        let vault = watch::url_path(vault);
        let info = Box::into_raw(Box::new(Info { root: watch::watched_root(vault, realpath), on_rescan }));
        let context = FSEventStreamContext {
            version: 0,
            info: info as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let paths = NSArray::from_retained_slice(&[NSString::from_str(vault)]);
        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                changed,
                &context,
                bridge(&*paths),
                SINCE_NOW,
                1.0,
                CREATE_FLAG_FILE_EVENTS | CREATE_FLAG_USE_CF_TYPES,
            )
        };
        if stream.is_null() {
            drop(unsafe { Box::from_raw(info) });
            Logger::new("com.bbdaniels.loupe.hud", "VaultProjectService")
                .log_public(Level::Error, &format!("could not watch the vault at {vault}"));
            return None;
        }
        unsafe {
            FSEventStreamSetDispatchQueue(stream, main_thread::main_queue());
            FSEventStreamStart(stream);
        }
        Some(Self { stream, info })
    }

    /// The root batches are compared against.
    pub fn root(&self) -> &str {
        unsafe { &(*self.info).root }
    }
}

impl Drop for VaultStream {
    fn drop(&mut self) {
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            drop(Box::from_raw(self.info));
        }
    }
}

// MARK: - The fallback timer

#[repr(C)]
pub struct DispatchSourceType {
    _private: [u8; 0],
}

unsafe extern "C" {
    static _dispatch_source_type_timer: DispatchSourceType;
    fn dispatch_source_create(kind: *const DispatchSourceType, handle: usize, mask: usize, queue: *const DispatchQueue) -> *mut c_void;
    fn dispatch_source_set_timer(source: *mut c_void, start: u64, interval: u64, leeway: u64);
    fn dispatch_source_set_event_handler_f(source: *mut c_void, handler: extern "C" fn(*mut c_void));
    fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
    fn dispatch_set_finalizer_f(object: *mut c_void, finalizer: extern "C" fn(*mut c_void));
    fn dispatch_resume(object: *mut c_void);
    fn dispatch_source_cancel(source: *mut c_void);
    fn dispatch_release(object: *mut c_void);
    fn dispatch_time(when: u64, delta: i64) -> u64;
}

/// `VaultProjectService.fallbackInterval`.
pub const FALLBACK_INTERVAL: f64 = 60.0;
/// The timer's leeway, five seconds.
pub const FALLBACK_LEEWAY: f64 = 5.0;

type Tick = Box<dyn Fn()>;

extern "C" fn tick(ctx: *mut c_void) {
    let f = unsafe { &*(ctx as *const Tick) };
    f()
}

extern "C" fn finalize(ctx: *mut c_void) {
    if !ctx.is_null() {
        drop(unsafe { Box::from_raw(ctx as *mut Tick) });
    }
}

/// A repeating dispatch timer on the main queue (Swift's
/// `DispatchSource.makeTimerSource(queue: .main)`): first fire one interval
/// from now. Dropping it cancels it.
pub struct MainQueueTimer {
    source: *mut c_void,
}

impl MainQueueTimer {
    pub fn start(interval: f64, leeway: f64, on_tick: Tick) -> Self {
        let ns = |s: f64| (s * 1e9) as u64;
        unsafe {
            let source = dispatch_source_create(&raw const _dispatch_source_type_timer, 0, 0, main_thread::main_queue());
            dispatch_set_context(source, Box::into_raw(Box::new(on_tick)) as *mut c_void);
            dispatch_set_finalizer_f(source, finalize);
            dispatch_source_set_event_handler_f(source, tick);
            dispatch_source_set_timer(source, dispatch_time(0, ns(interval) as i64), ns(interval), ns(leeway));
            dispatch_resume(source);
            Self { source }
        }
    }

    /// The vault's 60 second fallback rescan.
    pub fn vault_fallback(on_tick: Tick) -> Self {
        Self::start(FALLBACK_INTERVAL, FALLBACK_LEEWAY, on_tick)
    }
}

impl Drop for MainQueueTimer {
    fn drop(&mut self) {
        unsafe {
            dispatch_source_cancel(self.source);
            dispatch_release(self.source);
        }
    }
}
