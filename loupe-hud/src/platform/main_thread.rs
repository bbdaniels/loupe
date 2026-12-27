//! Running a closure on the main thread, through libdispatch's main queue
//! (Swift's `DispatchQueue.main`). AppKit objects are touched only there.

use std::any::Any;
use std::ffi::c_void;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

use objc2::MainThreadMarker;

#[repr(C)]
pub struct DispatchQueue {
    _private: [u8; 0],
}

type Work = extern "C" fn(*mut c_void);

unsafe extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_sync_f(queue: *const DispatchQueue, context: *mut c_void, work: Work);
    fn dispatch_async_f(queue: *const DispatchQueue, context: *mut c_void, work: Work);
    fn dispatch_after_f(when: u64, queue: *const DispatchQueue, context: *mut c_void, work: Work);
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn pthread_main_np() -> i32;
}

/// `DISPATCH_TIME_NOW`.
const DISPATCH_TIME_NOW: u64 = 0;

/// The main queue, for the C calls that take one (FSEvents, timers).
pub fn main_queue() -> *const DispatchQueue {
    &raw const _dispatch_main_q
}

/// This thread is the main thread.
pub fn is_main() -> bool {
    unsafe { pthread_main_np() != 0 }
}

/// Runs `f` on the main thread and returns its answer: inline when this is
/// the main thread (a sync hop from it would deadlock), else
/// `DispatchQueue.main.sync`. A panic in `f` resumes on the caller.
pub fn sync<R: Send, F: FnOnce(MainThreadMarker) -> R + Send>(f: F) -> R {
    if let Some(mtm) = MainThreadMarker::new() {
        return f(mtm);
    }
    struct Ctx<F, R> {
        f: Option<F>,
        out: Option<Result<R, Box<dyn Any + Send>>>,
    }
    extern "C" fn run<R, F: FnOnce(MainThreadMarker) -> R>(ctx: *mut c_void) {
        let ctx = unsafe { &mut *(ctx as *mut Ctx<F, R>) };
        // SAFETY: the main queue runs on the main thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let f = ctx.f.take().expect("run once");
        ctx.out = Some(catch_unwind(AssertUnwindSafe(|| f(mtm))));
    }
    let mut ctx = Ctx::<F, R> { f: Some(f), out: None };
    unsafe { dispatch_sync_f(main_queue(), &mut ctx as *mut _ as *mut c_void, run::<R, F>) };
    match ctx.out.expect("the main queue ran the closure") {
        Ok(r) => r,
        Err(p) => resume_unwind(p),
    }
}

pub type Job = Box<dyn FnOnce() + Send>;

extern "C" fn run_job(ctx: *mut c_void) {
    let job = unsafe { Box::from_raw(ctx as *mut Job) };
    // A panic must not unwind into libdispatch.
    if catch_unwind(AssertUnwindSafe(move || job())).is_err() {
        eprintln!("loupe-hud: a main queue job panicked");
    }
}

/// `DispatchQueue.main.async`.
pub fn post(job: Job) {
    let ctx = Box::into_raw(Box::new(job)) as *mut c_void;
    unsafe { dispatch_async_f(main_queue(), ctx, run_job) };
}

/// `DispatchQueue.main.async` from the main thread, for a job that holds
/// main thread objects (a view, a weak target): bound to the main thread
/// so it may ride the queue, and unbound when it runs there.
pub fn post_local(mtm: objc2::MainThreadMarker, job: impl FnOnce() + 'static) {
    post(bound_to_main(mtm, job));
}

/// [`post_after`], for such a job.
pub fn post_after_local(mtm: objc2::MainThreadMarker, seconds: f64, job: impl FnOnce() + 'static) {
    post_after(seconds, bound_to_main(mtm, job));
}

fn bound_to_main(_mtm: objc2::MainThreadMarker, job: impl FnOnce() + 'static) -> Job {
    /// A job made on the main thread and run (and so dropped) there only.
    struct Bound(Box<dyn FnOnce()>);
    // SAFETY: made on the main thread (the marker proves it) and only
    // touched again by the main queue's job, which runs on the main thread
    // and always runs, so the job is never used or dropped elsewhere.
    unsafe impl Send for Bound {}
    let bound = Bound(Box::new(job));
    Box::new(move || {
        assert!(objc2::MainThreadMarker::new().is_some(), "the main queue runs on the main thread");
        let bound = bound;
        (bound.0)()
    })
}

/// `DispatchQueue.main.asyncAfter(deadline: .now() + seconds)`.
pub fn post_after(seconds: f64, job: Job) {
    let ctx = Box::into_raw(Box::new(job)) as *mut c_void;
    let nanos = (seconds.max(0.0) * 1e9) as i64;
    unsafe { dispatch_after_f(dispatch_time(DISPATCH_TIME_NOW, nanos), main_queue(), ctx, run_job) };
}

/// The menu bar's main queue ([`crate::system::menu_bar_hiding::MainQueue`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct DispatchMain;

impl crate::system::menu_bar_hiding::MainQueue for DispatchMain {
    fn post(&self, job: Box<dyn FnOnce() + Send>) {
        post(job)
    }
    fn post_after(&self, seconds: f64, job: Box<dyn FnOnce() + Send>) {
        post_after(seconds, job)
    }
}
