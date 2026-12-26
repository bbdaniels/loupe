//! `loupe-hud --selftest-platform`: exercises each platform call that is
//! safe to make without showing a window, changing a setting or prompting,
//! and prints one line per check. A check that reads state (the grant, the
//! screens, the front app) prints what it read; a check that waits on the
//! run loop (the main-thread hop, the timers, FSEvents, Spotlight) fails if
//! its callback does not come in time. The exit code is the failure count.
//!
//! Not exercised, because each would show a window, change a setting or
//! prompt: the claude.ai web view (an offscreen panel), the sleep
//! assertion, the key monitors and hot key registration, the workspace's
//! open, activate and alerts, the Accessibility prompt and window moves.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};

use super::logger::{Level, Logger};
use super::{accessibility, carbon, cover, defaults, launcher, main_thread, timers, vault_watch};
use crate::launcher::app_index::DisplayNames;
use crate::launcher::hotkeys::CarbonHotKeys;
use crate::launcher::snapper::MAGNET;

/// Runs the main run loop until `done` or `limit` passes; whether `done`.
fn pump_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    let run_loop = NSRunLoop::currentRunLoop();
    while !done() {
        if start.elapsed() >= limit {
            return false;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.05);
        run_loop.runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
    }
    true
}

struct Report {
    failures: i32,
}

impl Report {
    fn info(&self, name: &str, detail: impl std::fmt::Display) {
        println!("ok    {name}: {detail}");
    }
    fn check(&mut self, name: &str, passed: bool, detail: impl std::fmt::Display) {
        if passed {
            println!("ok    {name}: {detail}");
        } else {
            self.failures += 1;
            println!("FAIL  {name}: {detail}");
        }
    }
}

pub fn run() -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        println!("FAIL  main thread: the selftest did not start on the main thread");
        return 1;
    };
    let mut r = Report { failures: 0 };

    // The main thread helper: a hop from a background thread, then a post.
    r.check("main thread", main_thread::is_main(), "the selftest runs on the main thread");
    let hopped = Arc::new(AtomicBool::new(false));
    let worker = {
        let hopped = hopped.clone();
        std::thread::spawn(move || {
            let was_main = main_thread::sync(|_mtm| main_thread::is_main());
            hopped.store(was_main, Ordering::SeqCst);
        })
    };
    let arrived = pump_until(Duration::from_secs(2), || worker.is_finished());
    let _ = worker.join();
    r.check("main thread hop", arrived && hopped.load(Ordering::SeqCst), "sync from a background thread ran on main");
    let posted = Arc::new(AtomicBool::new(false));
    let flag = posted.clone();
    main_thread::post_after(0.1, Box::new(move || flag.store(true, Ordering::SeqCst)));
    r.check(
        "main thread post",
        pump_until(Duration::from_secs(2), || posted.load(Ordering::SeqCst)),
        "a job posted 0.1 s ahead ran",
    );

    // UserDefaults, read only: the app's own domain and an unused suite.
    let standard = defaults::UserDefaults::standard();
    r.info(
        "defaults",
        format!("vaultPath = {:?}", crate::vault::access::Defaults::string(&standard, "vaultPath")),
    );
    match defaults::UserDefaults::suite("com.bbdaniels.loupe.hud.selftest") {
        Some(suite) => {
            let v = crate::vault::access::Defaults::bool_object(&suite, "unset");
            r.check("defaults suite", v.is_none(), format!("an unset key reads {v:?}"));
        }
        None => r.check("defaults suite", false, "Foundation refused the suite name"),
    }

    // os_log.
    Logger::new("com.bbdaniels.loupe.hud", "Selftest").log_public(Level::Info, "loupe-hud platform selftest");
    r.info("os_log", "wrote one info line to com.bbdaniels.loupe.hud, category Selftest");

    // Accessibility, without the prompt.
    let trusted = accessibility::is_trusted();
    r.info("accessibility", format!("trusted = {trusted}"));

    // The workspace and the screens.
    let (front_name, front_pid) = launcher::front_app();
    r.info("front app", format!("{front_name:?}, pid {front_pid:?}"));
    if trusted {
        if let Some(pid) = front_pid {
            r.info("window title", format!("{:?}", accessibility::window_title(pid)));
            let frame = accessibility::focused_window(pid)
                .and_then(|w| crate::launcher::window_mover::Window::frame(&w));
            r.info("focused window frame", format!("{frame:?}"));
        }
    }
    let screens = launcher::screens(mtm);
    r.check("screens", !screens.is_empty(), format!("{} screens, the first {:?}", screens.len(), screens.first()));
    let running = launcher::running_apps();
    r.check("running apps", !running.is_empty(), format!("{} running", running.len()));
    r.info("magnet", format!("running = {}", launcher::is_running(MAGNET)));
    let name = launcher::FinderNames.display_name("/Applications");
    r.check("display name", !name.is_empty(), format!("/Applications shows as {name:?}"));
    r.info("screen lock", format!("locked = {}", cover::screen_is_locked()));

    // Carbon: the application event handler, installed and removed (no
    // hot key is registered).
    let mut events = carbon::CarbonEvents::new(Box::new(|_| -9874));
    let status = events.install_handler();
    events.remove_handler();
    r.check("carbon handler", status == 0, format!("InstallEventHandler answered {status}"));

    // Timers on the main run loop.
    let fired = Rc::new(Cell::new(0));
    let f = fired.clone();
    let once = timers::RunLoopTimer::once(mtm, 0.1, move || f.set(f.get() + 1));
    r.check("run loop timer", pump_until(Duration::from_secs(2), || fired.get() == 1), "a 0.1 s timer fired once");
    drop(once);
    let ticks = Rc::new(Cell::new(0));
    let t = ticks.clone();
    let source = vault_watch::MainQueueTimer::start(0.1, 0.0, Box::new(move || t.set(t.get() + 1)));
    r.check("dispatch timer", pump_until(Duration::from_secs(2), || ticks.get() >= 2), "a 0.1 s source ticked twice");
    drop(source);

    // FSEvents on a fresh temporary folder: a new top-level folder asks
    // for a rescan.
    let dir = std::env::temp_dir().join(format!("loupe-hud-selftest-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let rescans = Rc::new(Cell::new(0));
    let n = rescans.clone();
    let stream = vault_watch::VaultStream::start(&dir.to_string_lossy(), Box::new(move || n.set(n.get() + 1)));
    match stream {
        Some(stream) => {
            // Let the stream settle before the change.
            pump_until(Duration::from_millis(300), || false);
            let _ = std::fs::create_dir(dir.join("Project"));
            let seen = pump_until(Duration::from_secs(5), || rescans.get() > 0);
            r.check("fsevents", seen, format!("a new folder under {} asked for a rescan", stream.root()));
        }
        None => r.check("fsevents", false, "FSEventStreamCreate failed"),
    }
    let _ = std::fs::remove_dir_all(&dir);

    // Spotlight: the Launcher's application query over /Applications.
    let gathered = Rc::new(Cell::new(None::<usize>));
    let g = gathered.clone();
    let query = launcher::SpotlightApps::start(&["/Applications".into()], move |paths| {
        if g.get().is_none() {
            g.set(Some(paths.len()))
        }
    });
    let done = pump_until(Duration::from_secs(10), || gathered.get().is_some());
    r.check("spotlight", done, format!("the application query gathered {:?} bundles", gathered.get()));
    drop(query);

    println!("{} failed", r.failures);
    r.failures
}
