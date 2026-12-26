//! What both programs' selftests share: running the main run loop until a
//! callback comes, and the "ok" and "FAIL" lines. loupe-hud's
//! `--selftest-platform` ([`super::selftest`]) and loupe-launcher's
//! `--selftest` (`crate::launcher::appkit`) each make their own [`Report`];
//! nothing here holds state between calls.

use std::time::{Duration, Instant};

use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};

/// Runs the main run loop until `done` or `limit` passes; whether `done`.
pub fn pump_until(limit: Duration, done: impl Fn() -> bool) -> bool {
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

/// One line per check; the failures are counted for the exit code.
#[derive(Debug, Default)]
pub struct Report {
    pub failures: i32,
}

impl Report {
    /// A read, printed as it came.
    pub fn info(&self, name: &str, detail: impl std::fmt::Display) {
        println!("ok    {name}: {detail}");
    }
    pub fn check(&mut self, name: &str, passed: bool, detail: impl std::fmt::Display) {
        if passed {
            println!("ok    {name}: {detail}");
        } else {
            self.failures += 1;
            println!("FAIL  {name}: {detail}");
        }
    }
}
