//! The session box, the dictation light and the inline edit requests (slice
//! S5 of the parity checklist, /data/loupe-hud-probe/parity.md).
//!
//! Ported from, in helpers/LoupeHUD/Services:
//! - AskBox.swift: [`ask_box`] (`AskBox`: the box's state, the message, the
//!   brief, the gate's arguments and the reading of its answers, Helium's
//!   tab) and [`ask_log`] (`AskLog`, the record of exchanges)
//! - AskSession.swift: [`session`] (`AskSession`: the log on disk, the one
//!   sender, the delivery loop, Ben's verdict on a permission)
//! - AskBoxWatch.swift: [`watch`] (`AskBoxWatch`: what is in front, the
//!   hand off from the box to the session and back, Allow and Deny)
//! - DictationLight.swift: [`dictation`] (`DictationLight`, and the
//!   decisions of `DictationWatch`)
//! - EditRequest.swift: [`edit_request`]
//!
//! As in the earlier slices: decisions are plain functions over plain types,
//! effects sit behind small traits ([`crate::procs::gate::GateRunner`] for
//! the gate, [`Clock`] for the time and the pauses, the traits of
//! [`watch`] for what is in front and for the box itself), dates are
//! seconds since 1970 as `f64`.
//!
//! Not ported here, because each needs macOS interface code: the observers
//! of the distributed notifications (`DistributedNotificationCenter`), the
//! front app (`NSWorkspace`), the focused window's title (Accessibility),
//! the box's panel and view, and the dictation light's run loop timer. Their
//! inputs and outputs are the plain types here: a notification's userInfo is
//! a [`UserInfo`].

pub mod ask_box;
pub mod ask_log;
pub mod dictation;
pub mod edit_request;
pub mod session;
pub mod watch;

use serde_json::Value;
use std::sync::{Arc, Condvar, Mutex};

/// A distributed notification's userInfo, as `[AnyHashable: Any]`: Loupe
/// posts strings only.
pub type UserInfo = serde_json::Map<String, Value>;

/// `(info?["pid"] as? String).flatMap { Int32($0) }`. Swift's `Int32(_:)`
/// takes an optional sign and decimal digits, as Rust's `parse` does.
pub(crate) fn info_pid(info: &UserInfo) -> Option<i32> {
    info.get("pid").and_then(Value::as_str).and_then(|s| s.parse::<i32>().ok())
}

/// The time and the pauses of the delivery loop (`Date()` and
/// `Task.sleep`), so that a test runs fifteen minutes in none.
pub trait Clock: Send + Sync {
    /// Seconds since 1970.
    fn now(&self) -> f64;
    fn sleep(&self, secs: f64);
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> f64 {
        crate::procs::now()
    }
    fn sleep(&self, secs: f64) {
        if secs > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
        }
    }
}

/// A value being computed on another thread that any number of waiters can
/// read once it is there: the part of Swift's `Task<T, Never>` the box uses
/// (`await task.value`).
pub struct Pending<T> {
    cell: Arc<(Mutex<Option<T>>, Condvar)>,
}

impl<T> Clone for Pending<T> {
    fn clone(&self) -> Self {
        Pending { cell: self.cell.clone() }
    }
}

impl<T: Clone + Send + 'static> Pending<T> {
    /// `Task.detached { f() }`.
    pub fn spawn(f: impl FnOnce() -> T + Send + 'static) -> Self {
        let pending = Pending { cell: Arc::new((Mutex::new(None), Condvar::new())) };
        let cell = pending.cell.clone();
        std::thread::spawn(move || {
            let v = f();
            *cell.0.lock().unwrap() = Some(v);
            cell.1.notify_all();
        });
        pending
    }

    /// A value that is there already.
    pub fn ready(v: T) -> Self {
        Pending { cell: Arc::new((Mutex::new(Some(v)), Condvar::new())) }
    }

    /// `await task.value`: blocks until the value is there.
    pub fn wait(&self) -> T {
        let mut slot = self.cell.0.lock().unwrap();
        while slot.is_none() {
            slot = self.cell.1.wait(slot).unwrap();
        }
        slot.clone().unwrap()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::Clock;
    use crate::procs::gate::{GateRunner, SessionHost};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::time::Duration;

    /// A clock that moves only when the code under test sleeps, or by
    /// `step` on each reading.
    pub struct FakeClock {
        pub t: Mutex<f64>,
        pub step: f64,
        pub slept: Mutex<Vec<f64>>,
    }

    impl FakeClock {
        pub fn new(t: f64, step: f64) -> Self {
            FakeClock { t: Mutex::new(t), step, slept: Mutex::new(vec![]) }
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> f64 {
            let mut t = self.t.lock().unwrap();
            let v = *t;
            *t += self.step;
            v
        }
        fn sleep(&self, secs: f64) {
            self.slept.lock().unwrap().push(secs);
            *self.t.lock().unwrap() += secs;
        }
    }

    /// One run of the gate, as the fake recorded it.
    #[derive(Clone, Debug, PartialEq)]
    pub struct GateCall {
        pub host: SessionHost,
        pub args: Vec<String>,
        pub stdin: Option<String>,
        pub timeout: Duration,
    }

    /// A gate that answers from a script, by the first argument: each
    /// answer is used once, and the last one for a verb stays.
    pub struct ScriptedGate {
        pub answers: Mutex<Vec<(String, VecDeque<Option<(i32, Vec<u8>)>>)>>,
        pub calls: Mutex<Vec<GateCall>>,
    }

    impl ScriptedGate {
        pub fn new(script: &[(&str, Vec<Option<(i32, &str)>>)]) -> Self {
            let answers = script
                .iter()
                .map(|(verb, list)| {
                    let q = list.iter().map(|a| a.map(|(s, o)| (s, o.as_bytes().to_vec()))).collect();
                    (verb.to_string(), q)
                })
                .collect();
            ScriptedGate { answers: Mutex::new(answers), calls: Mutex::new(vec![]) }
        }
        pub fn calls(&self) -> Vec<GateCall> {
            self.calls.lock().unwrap().clone()
        }
        pub fn verbs(&self) -> Vec<String> {
            self.calls().into_iter().map(|c| c.args[0].clone()).collect()
        }
    }

    impl GateRunner for ScriptedGate {
        fn run_gate(&self, host: SessionHost, args: &[String], stdin: Option<&[u8]>, timeout: Duration)
            -> Option<(i32, Vec<u8>)> {
            self.calls.lock().unwrap().push(GateCall {
                host,
                args: args.to_vec(),
                stdin: stdin.map(|b| String::from_utf8_lossy(b).into_owned()),
                timeout,
            });
            let mut answers = self.answers.lock().unwrap();
            let q = &mut answers.iter_mut().find(|(v, _)| *v == args[0])?.1;
            if q.len() > 1 { q.pop_front().unwrap() } else { q.front().cloned().unwrap_or(None) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_value_is_read_by_every_waiter_once_it_is_there() {
        let p = Pending::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            7
        });
        let q = p.clone();
        let other = std::thread::spawn(move || q.wait());
        assert_eq!(p.wait(), 7);
        assert_eq!(other.join().unwrap(), 7);
        assert_eq!(Pending::ready(3).wait(), 3);
    }

    #[test]
    fn a_pid_is_read_from_a_string_only() {
        let info = |v: Value| serde_json::json!({ "pid": v }).as_object().unwrap().clone();
        assert_eq!(info_pid(&info("4242".into())), Some(4242));
        assert_eq!(info_pid(&info("+7".into())), Some(7));
        assert_eq!(info_pid(&info(" 7".into())), None);
        assert_eq!(info_pid(&info("".into())), None);
        assert_eq!(info_pid(&info("99999999999".into())), None);
        assert_eq!(info_pid(&info(4242.into())), None);
        assert_eq!(info_pid(&UserInfo::new()), None);
    }
}
