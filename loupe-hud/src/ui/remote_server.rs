//! RemoteControlServerService's `@MainActor` half
//! (LoupeHUD/Services/RemoteControlServerService.swift): the state machine
//! of [`crate::system::remote_control::RemoteControlServer`] kept on the main
//! thread, each [`Job`] it hands back (launchctl, `ps`, the plist) run on a
//! worker thread as Swift's `Task.detached`, and its result reported back on
//! the main thread, where the info popover's row follows it.
//!
//! [`start`] is `remoteControlServer.start()`: the 15 second poll (a
//! repeating timer in the default run loop mode, as `Timer.scheduledTimer`),
//! the `UserDefaults.didChangeNotification` observer that keeps the server's
//! permission mode in step with the picker, then the first sync and
//! refresh. It is called from `AppState.setup()` only; the selftest builds
//! the row from a made-up state and never starts the server, so no test or
//! selftest loads or unloads a real launchd agent.
//!
//! The os.Logger lines are not ported (as in the ported service).

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSUserDefaultsDidChangeNotification};

use crate::platform::main_thread;
use crate::platform::timers::{RunLoopTimer, TimerModes};
use crate::system::remote_control::{
    apply, observe, permission_mode_from_user_defaults, Job, LiveSystem, RemoteControlServer, RemoteControlSystem,
};

/// `pollInterval`.
pub const POLL_SECONDS: f64 = 15.0;

thread_local! {
    static SERVER: RefCell<RemoteControlServer> = RefCell::new(RemoteControlServer::new());
    static POLL: RefCell<Option<RunLoopTimer>> = const { RefCell::new(None) };
    static DEFAULTS_OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
}

/// The real machine, with the permission mode read through Foundation's
/// defaults (thread safe, so a worker may build one too).
fn live() -> LiveSystem {
    LiveSystem { permission_mode: Box::new(permission_mode_from_user_defaults) }
}

/// What the row shows now.
pub fn state() -> RemoteControlServer {
    SERVER.with(|s| s.borrow().clone())
}

/// `remoteControlServer.start()`. Called once, at launch.
pub fn start(mtm: MainThreadMarker) {
    if POLL.with(|p| p.borrow().is_some()) {
        return;
    }
    // The picker writes through the defaults, which posts this on every
    // write; the sync is a no-op unless the installed plist no longer
    // matches the definition.
    let block = RcBlock::new(|_: NonNull<NSNotification>| sync_with_permission_mode());
    let token = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSUserDefaultsDidChangeNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    DEFAULTS_OBSERVER.with(|o| *o.borrow_mut() = Some(token));
    let timer = RunLoopTimer::add(mtm, POLL_SECONDS, true, TimerModes::Default, None, || {
        let job = SERVER.with(|s| s.borrow_mut().refresh());
        run(job);
    });
    POLL.with(|p| *p.borrow_mut() = Some(timer));
    let jobs = SERVER.with(|s| s.borrow_mut().start(&live()));
    changed();
    jobs.into_iter().for_each(run);
}

/// The row's switch.
pub fn set_enabled(enabled: bool) {
    let job = SERVER.with(|s| s.borrow_mut().set_enabled(enabled, &live()));
    changed();
    job.into_iter().for_each(run);
}

fn sync_with_permission_mode() {
    let job = SERVER.with(|s| s.borrow_mut().sync_with_permission_mode(&live()));
    if job.is_some() {
        changed();
    }
    job.into_iter().for_each(run);
}

/// A report from a worker, applied to the state on the main thread.
type Report = Box<dyn FnOnce(&mut RemoteControlServer, &dyn RemoteControlSystem) -> Vec<Job> + Send>;

/// `job` on a worker thread, then its report on the main thread, then the
/// jobs that leads to.
fn run(job: Job) {
    std::thread::spawn(move || {
        let sys = live();
        let report: Report = match job {
            Job::ObserveForApply(change) => {
                let seen = observe(&sys);
                Box::new(move |s, _| s.observed_for_apply(change, seen).into_iter().collect())
            }
            Job::Apply(change) => {
                let outcome = apply(change, &sys);
                Box::new(move |s, sys| s.applied(change, outcome, sys))
            }
            Job::Refresh => {
                let seen = observe(&sys);
                Box::new(move |s, _| s.refreshed(seen).into_iter().collect())
            }
        };
        main_thread::post(Box::new(move || {
            let next = SERVER.with(|s| report(&mut s.borrow_mut(), &live()));
            changed();
            next.into_iter().for_each(run);
        }));
    });
}

/// `@Published`: the info popover's row follows.
fn changed() {
    super::header::remote_control_changed();
}
