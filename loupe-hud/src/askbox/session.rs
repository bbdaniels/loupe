//! `AskSession`: the session box's session, as the HUD holds it: the record
//! of what Ben asked and what it answered ([`AskLog`], kept in Application
//! Support so it outlasts a restart of the HUD or of the session), and the
//! one sender. The box under the gem ([`super::watch`]) and the Ask tab both
//! send through [`AskSession::send`] and both read [`AskSession::log`].
//! Ported from helpers/LoupeHUD/Services/AskSession.swift.
//!
//! Swift's class is `@MainActor`; here its state sits behind a mutex, the
//! detached tasks are threads, and `report` and `refused` are called on the
//! worker thread, never with the lock held. The interface layer hops to
//! its main thread from there, as `@MainActor` closures do. Like Swift's
//! `[weak self]`, a worker holds only a weak reference: once the session is
//! gone, the gate is still run to its end but nothing is recorded or
//! reported. Swift's os `Logger` lines go to stderr.
//!
//! Swift publishes `log`, and the Ask tab redraws on each write of it; here
//! [`AskSession::on_change`]'s listeners are told after each write, once the
//! lock is released (slice D1). The read at start is written before any
//! listener can be added, so it tells none.

use super::ask_box::{self, Asked, Outcome};
use super::ask_log::{AskLog, Entry};
use super::{Clock, Pending};
use crate::askbox::ask_box::Context;
use crate::procs::gate::{GateRunner, SessionHost};
use crate::terminal::imac_launcher;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

/// Hears each change of an exchange, for the box.
pub type Report = Arc<dyn Fn(Outcome) + Send + Sync>;
/// Hears why the gate did not take a verdict.
pub type Refused = Arc<dyn Fn(String) + Send + Sync>;

struct State {
    log: AskLog,
    /// The requests Ben has given a verdict on in this run.
    decided: HashSet<String>,
}

pub struct AskSession {
    state: Mutex<State>,
    file: Option<PathBuf>,
    gate: Arc<dyn GateRunner>,
    clock: Arc<dyn Clock>,
    listeners: crate::observe::Listeners,
}

/// `~/Library/Application Support/Loupe/ask-log.json`.
pub fn default_file() -> Option<PathBuf> {
    let home = crate::procs::home_dir();
    if home.is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join("Library/Application Support/Loupe/ask-log.json"))
}

impl AskSession {
    /// The session over the log at its usual place, with the real gate.
    pub fn new(gate: Arc<dyn GateRunner>, clock: Arc<dyn Clock>) -> Arc<Self> {
        Self::with_file(default_file(), gate, clock)
    }

    /// `init()`: creates the log's folder, and reads the log there; an entry
    /// an earlier run left open is closed, and the log written back.
    pub fn with_file(file: Option<PathBuf>, gate: Arc<dyn GateRunner>, clock: Arc<dyn Clock>) -> Arc<Self> {
        if let Some(dir) = file.as_ref().and_then(|f| f.parent()) {
            let _ = std::fs::create_dir_all(dir);
        }
        let session = AskSession {
            state: Mutex::new(State { log: AskLog::new(), decided: HashSet::new() }),
            file,
            gate,
            clock,
            listeners: crate::observe::Listeners::new(),
        };
        let read = session.file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|d| AskLog::decode(&d));
        if let Some(read) = read {
            let mut state = session.state.lock().unwrap();
            state.log = read;
            state.log.close_open();
            session.save(&state.log);
        }
        Arc::new(session)
    }

    /// The log at `file` as it stands, for `loupe-hud --render`: no folder
    /// is made, no open entry is closed and nothing is ever written back.
    pub fn read_only(file: Option<PathBuf>, gate: Arc<dyn GateRunner>, clock: Arc<dyn Clock>) -> Arc<Self> {
        let log = file.and_then(|f| std::fs::read(f).ok()).and_then(|d| AskLog::decode(&d)).unwrap_or_else(AskLog::new);
        let session = Self::with_file(None, gate, clock);
        session.state.lock().unwrap().log = log;
        session
    }

    pub fn log(&self) -> AskLog {
        self.state.lock().unwrap().log.clone()
    }

    /// `objectWillChange`'s observers: `listener` runs after each write of
    /// the log, on the writing thread (a worker's, for the gate's answers).
    pub fn on_change(&self, listener: crate::observe::Listener) {
        self.listeners.add(listener);
    }

    /// Send `words` to the session and record the exchange. `context` is
    /// what was in front of Ben, still being read; `typed` marks words from
    /// the Ask tab. `report` hears each change, for the box. The handle is
    /// the delivery's, for a caller that waits on it (the tests).
    pub fn send(
        self: &Arc<Self>,
        words: &str,
        context: Option<Pending<Context>>,
        typed: bool,
        report: Option<Report>,
    ) -> JoinHandle<()> {
        let id = {
            let mut state = self.state.lock().unwrap();
            let id = state.log.add(words, self.clock.now());
            self.save(&state.log);
            id
        };
        self.listeners.notify();
        let weak = Arc::downgrade(self);
        let (gate, clock) = (self.gate.clone(), self.clock.clone());
        let words = words.to_string();
        std::thread::spawn(move || {
            let context = context.map(|c| c.wait()).unwrap_or_default();
            if let Some(s) = weak.upgrade() {
                s.note(id, if typed { None } else { context.in_front() });
            }
            let message = ask_box::message(&words, &context, typed);
            deliver(&message, gate.as_ref(), clock.as_ref(), &mut |outcome| {
                if let Some(s) = weak.upgrade() {
                    s.settle(id, outcome, report.as_ref());
                }
            });
        })
    }

    fn note(&self, id: i64, in_front: Option<String>) {
        let mut state = self.state.lock().unwrap();
        state.log.note(id, in_front);
        self.save(&state.log);
        drop(state);
        self.listeners.notify();
    }

    fn settle(&self, id: i64, outcome: Outcome, report: Option<&Report>) {
        {
            let mut state = self.state.lock().unwrap();
            // The gate may name a request once more before it records the
            // verdict.
            if let Outcome::Approval(_, Some(rid)) = &outcome {
                if state.decided.contains(rid) {
                    return;
                }
            }
            state.log.settle(id, outcome.clone());
            self.save(&state.log);
        }
        self.listeners.notify();
        if let Outcome::Failed(reason) = &outcome {
            crate::log::error("AskSession", &format!("ask {id}: {reason}"));
        }
        if let Some(report) = report {
            report(outcome);
        }
    }

    /// Ben's verdict on a permission the session waits on, given to the
    /// gate. The entry works on at once; the gate's next answer says what
    /// came of it. `refused` hears why when the gate did not take it.
    pub fn decide(self: &Arc<Self>, request_id: &str, allow: bool, refused: Option<Refused>) -> JoinHandle<()> {
        let waiting: Vec<Entry> = {
            let mut state = self.state.lock().unwrap();
            let waiting = state
                .log
                .entries()
                .iter()
                .filter(|e| e.request_id.as_deref() == Some(request_id))
                .cloned()
                .collect();
            state.decided.insert(request_id.to_string());
            state.log.decided(request_id);
            self.save(&state.log);
            waiting
        };
        self.listeners.notify();
        let weak: Weak<Self> = Arc::downgrade(self);
        let gate = self.gate.clone();
        let rid = request_id.to_string();
        std::thread::spawn(move || {
            let out = gate
                .run_gate(SessionHost::Mac, &ask_box::approve_arguments(&rid, allow), None, Duration::from_secs(30))
                .map(|(_, stdout)| stdout);
            let Some(reason) = ask_box::verdict_refused(out.as_deref()) else { return };
            if let Some(s) = weak.upgrade() {
                s.verdict_refused(&waiting, &rid, &reason, refused.as_ref());
            }
        })
    }

    fn verdict_refused(&self, waiting: &[Entry], request_id: &str, reason: &str, refused: Option<&Refused>) {
        crate::log::error("AskSession", &format!("verdict on {request_id} not taken: {reason}"));
        let said = format!("The verdict was not taken: {reason}");
        {
            let mut state = self.state.lock().unwrap();
            state.decided.remove(request_id);
            for entry in waiting {
                state
                    .log
                    .settle(entry.id, Outcome::Approval(format!("{}\n{said}", entry.text), Some(request_id.to_string())));
            }
            self.save(&state.log);
        }
        self.listeners.notify();
        if let Some(refused) = refused {
            refused(said);
        }
    }

    /// `data.write(to: file, options: .atomic)`.
    fn save(&self, log: &AskLog) {
        let Some(file) = &self.file else { return };
        if let Err(e) = crate::vault::write_atomically(file, &log.encoded()) {
            crate::log::error("AskSession", &format!("ask log not written: {e}"));
        }
    }
}

// MARK: The gate

/// Send `message` to the session, starting it when the gate has none, and
/// report each change until the reply; blocks, so it runs off the main
/// thread.
///
/// Kept from Swift:
/// - while the gate answers "working" the loop asks again at once, with no
///   pause of its own: the gate's `result` itself waits up to 45 seconds;
/// - the launch's answer is read by `IMacLauncher.outcome`, which takes exit
///   status 255 for an iMac that did not answer, though this gate is the
///   Mac's;
/// - the 15 minutes are measured from when the session took the words.
pub fn deliver(message: &str, gate: &dyn GateRunner, clock: &dyn Clock, report: &mut dyn FnMut(Outcome)) {
    let ask = || {
        ask_box::asked(
            gate.run_gate(SessionHost::Mac, &ask_box::ask_arguments(), Some(message.as_bytes()), Duration::from_secs(60))
                .map(|(_, stdout)| stdout)
                .as_deref(),
        )
    };
    let mut asked = ask();
    if asked == Asked::NoSession {
        crate::log::info("AskSession", &format!("no session, launching rc-{}", ask_box::SESSION));
        let launched = gate.run_gate(
            SessionHost::Mac,
            &ask_box::launch_arguments(),
            Some(ask_box::BRIEF.as_bytes()),
            Duration::from_secs(180),
        );
        let Some((status, stdout)) = launched else {
            report(Outcome::Failed("the gate (~/bin/pi-gate) did not run".into()));
            return;
        };
        if let imac_launcher::Outcome::Failed(reason) = imac_launcher::outcome(status, &stdout) {
            report(Outcome::Failed(format!("the session did not start: {reason}")));
            return;
        }
        asked = ask();
    }
    // The gate itself waits 40 seconds for a turn to end; a channel that is
    // still starting answers at once, so pause before asking again.
    let mut tries = 0;
    while matches!(asked, Asked::Busy(_)) && tries < 5 {
        tries += 1;
        clock.sleep(3.0);
        asked = ask();
    }
    let ask_id = match asked {
        Asked::Asked(id) => id,
        Asked::Busy(reason) | Asked::Failed(reason) => {
            report(Outcome::Failed(reason));
            return;
        }
        Asked::NoSession => {
            report(Outcome::Failed("the session did not start".into()));
            return;
        }
    };
    report(Outcome::Working);
    // After 15 minutes the HUD says so and stops asking the gate; the
    // session goes on working.
    let deadline = clock.now() + 15.0 * 60.0;
    let mut last = Outcome::Working;
    while clock.now() < deadline {
        let outcome = ask_box::result(
            gate.run_gate(SessionHost::Mac, &ask_box::result_arguments(ask_id), None, Duration::from_secs(60))
                .map(|(_, stdout)| stdout)
                .as_deref(),
        );
        if outcome != last {
            last = outcome.clone();
            report(outcome.clone());
        }
        match outcome {
            Outcome::Reply(_) | Outcome::Failed(_) => return,
            Outcome::Working => {}
            // The gate answers at once while a permission waits.
            Outcome::Approval(..) => clock.sleep(2.0),
        }
    }
    report(Outcome::Failed("no reply after 15 minutes; the session is still working".into()));
}

#[cfg(test)]
mod tests {
    use super::super::ask_log::State as EntryState;
    use super::super::test_support::{FakeClock, ScriptedGate};
    use super::*;
    use crate::sessions::test_support::TempDir;

    const ASKED: &str = r#"{"ok":true,"ask_id":12}"#;
    const WORKING: &str = r#"{"ok":true,"ask_id":12,"state":"working"}"#;
    const REPLIED: &str = r#"{"ok":true,"ask_id":12,"state":"replied","reply":"Filed."}"#;
    const NO_SESSION: &str = r#"{"ok":false,"error":"no session rc-ask"}"#;
    const STARTING: &str = r#"{"ok":false,"error":"the session's channel is still starting"}"#;
    const APPROVAL: &str =
        r#"{"ok":true,"ask_id":12,"state":"approval","request":{"request_id":"abcde","tool_name":"Bash","description":"git push"}}"#;

    fn run(gate: &ScriptedGate, clock: &FakeClock) -> Vec<Outcome> {
        let mut said = vec![];
        deliver("hello\n\n[Spoken through the session box.]", gate, clock, &mut |o| said.push(o));
        said
    }

    #[test]
    fn the_words_go_to_the_session_and_its_reply_comes_back() {
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, ASKED))]),
            ("result", vec![Some((0, WORKING)), Some((0, WORKING)), Some((0, REPLIED))]),
        ]);
        let clock = FakeClock::new(0.0, 0.0);
        assert_eq!(run(&gate, &clock), [Outcome::Working, Outcome::Reply("Filed.".into())]);
        let calls = gate.calls();
        assert_eq!(calls[0].args, ask_box::ask_arguments());
        assert_eq!(calls[0].stdin.as_deref(), Some("hello\n\n[Spoken through the session box.]"));
        assert_eq!(calls[0].timeout, Duration::from_secs(60));
        assert!(calls.iter().all(|c| c.host == SessionHost::Mac));
        assert_eq!(calls[1].args, ask_box::result_arguments(12));
        assert_eq!(calls[1].stdin, None);
        assert_eq!(gate.verbs(), ["ask", "result", "result", "result"]);
        assert!(clock.slept.lock().unwrap().is_empty(), "no pause while the gate says working");
    }

    #[test]
    fn a_read_only_session_shows_the_log_and_leaves_its_file_alone() {
        let d = TempDir::new("asklog-read-only");
        let file = d.path().join("Loupe/ask-log.json");
        let session = |f| AskSession::read_only(Some(f), Arc::new(ScriptedGate::new(&[])), Arc::new(FakeClock::new(0.0, 0.0)));
        assert!(session(file.clone()).log().entries().is_empty());
        assert!(!file.parent().unwrap().exists(), "no folder is made");
        let mut log = AskLog::new();
        log.add("What is due?", 5.0);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, log.encoded()).unwrap();
        let shown = session(file.clone()).log();
        assert_eq!(shown.entries()[0].state, EntryState::Sending, "an open entry stays open");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), log.encoded());
    }

    #[test]
    fn a_missing_session_is_launched_with_the_brief_and_asked_again() {
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, NO_SESSION)), Some((0, ASKED))]),
            ("launch", vec![Some((0, r#"{"ok":true,"session":"rc-ask","attach":"tmux attach"}"#))]),
            ("result", vec![Some((0, REPLIED))]),
        ]);
        let clock = FakeClock::new(0.0, 0.0);
        assert_eq!(run(&gate, &clock), [Outcome::Working, Outcome::Reply("Filed.".into())]);
        let calls = gate.calls();
        assert_eq!(gate.verbs(), ["ask", "launch", "ask", "result"]);
        assert_eq!(calls[1].args, ask_box::launch_arguments());
        assert_eq!(calls[1].stdin.as_deref(), Some(ask_box::BRIEF));
        assert_eq!(calls[1].timeout, Duration::from_secs(180));
    }

    #[test]
    fn a_launch_that_fails_or_does_not_run_says_so() {
        let gate = ScriptedGate::new(&[("ask", vec![Some((0, NO_SESSION))]), ("launch", vec![None])]);
        let clock = FakeClock::new(0.0, 0.0);
        assert_eq!(run(&gate, &clock), [Outcome::Failed("the gate (~/bin/pi-gate) did not run".into())]);
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, NO_SESSION))]),
            ("launch", vec![Some((1, r#"{"ok":false,"error":"no folder obsidian"}"#))]),
        ]);
        assert_eq!(run(&gate, &clock), [Outcome::Failed("the session did not start: no folder obsidian".into())]);
        // Kept from Swift: status 255 reads as the iMac's ssh.
        let gate = ScriptedGate::new(&[("ask", vec![Some((0, NO_SESSION))]), ("launch", vec![Some((255, ""))])]);
        assert_eq!(
            run(&gate, &clock),
            [Outcome::Failed(
                "the session did not start: the iMac did not answer (asleep, offline, or ssh refused)".into()
            )]
        );
        // A session that is still not there after its launch.
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, NO_SESSION))]),
            ("launch", vec![Some((0, r#"{"ok":true,"session":"ask","started":true}"#))]),
        ]);
        assert_eq!(run(&gate, &clock), [Outcome::Failed("the session did not start".into())]);
    }

    #[test]
    fn a_busy_session_is_asked_five_more_times_three_seconds_apart() {
        let gate = ScriptedGate::new(&[("ask", vec![Some((0, STARTING))])]);
        let clock = FakeClock::new(0.0, 0.0);
        assert_eq!(run(&gate, &clock), [Outcome::Failed("the session's channel is still starting".into())]);
        assert_eq!(gate.verbs().len(), 6);
        assert_eq!(*clock.slept.lock().unwrap(), [3.0; 5]);
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, STARTING)), Some((0, STARTING)), Some((0, ASKED))]),
            ("result", vec![Some((0, REPLIED))]),
        ]);
        assert_eq!(run(&gate, &FakeClock::new(0.0, 0.0)), [Outcome::Working, Outcome::Reply("Filed.".into())]);
    }

    #[test]
    fn a_waiting_permission_is_reported_once_and_asked_after_two_seconds() {
        let gate = ScriptedGate::new(&[
            ("ask", vec![Some((0, ASKED))]),
            ("result", vec![Some((0, APPROVAL)), Some((0, APPROVAL)), Some((0, WORKING)), Some((0, REPLIED))]),
        ]);
        let clock = FakeClock::new(0.0, 0.0);
        assert_eq!(
            run(&gate, &clock),
            [
                Outcome::Working,
                Outcome::Approval("Bash: git push".into(), Some("abcde".into())),
                Outcome::Working,
                Outcome::Reply("Filed.".into())
            ]
        );
        assert_eq!(*clock.slept.lock().unwrap(), [2.0, 2.0]);
    }

    #[test]
    fn after_fifteen_minutes_the_hud_stops_asking() {
        let gate = ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![Some((0, WORKING))])]);
        // Each reading of the clock moves it a minute.
        let clock = FakeClock::new(0.0, 60.0);
        assert_eq!(
            run(&gate, &clock),
            [Outcome::Working, Outcome::Failed("no reply after 15 minutes; the session is still working".into())]
        );
        assert_eq!(gate.verbs().iter().filter(|v| *v == "result").count(), 14);
    }

    #[test]
    fn a_gate_that_does_not_run_or_fails_ends_the_exchange() {
        let gate = ScriptedGate::new(&[("ask", vec![None])]);
        assert_eq!(
            run(&gate, &FakeClock::new(0.0, 0.0)),
            [Outcome::Failed("the gate (~/bin/pi-gate) did not run".into())]
        );
        let gate = ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![None])]);
        assert_eq!(
            run(&gate, &FakeClock::new(0.0, 0.0)),
            [Outcome::Working, Outcome::Failed("the gate (~/bin/pi-gate) did not run".into())]
        );
    }

    fn session(dir: &TempDir, gate: Arc<ScriptedGate>) -> Arc<AskSession> {
        AskSession::with_file(Some(dir.path().join("Loupe/ask-log.json")), gate, Arc::new(FakeClock::new(1_800_000_000.0, 0.0)))
    }

    fn collect() -> (Report, Arc<Mutex<Vec<Outcome>>>) {
        let said = Arc::new(Mutex::new(vec![]));
        let s = said.clone();
        (Arc::new(move |o| s.lock().unwrap().push(o)), said)
    }

    #[test]
    fn a_send_records_the_exchange_on_disk_and_reports_it() {
        let dir = TempDir::new("ask-send");
        let gate = Arc::new(ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![Some((0, REPLIED))])]));
        let s = session(&dir, gate.clone());
        let (report, said) = collect();
        let context = Pending::ready(Context::app("Preview"));
        s.send("what is this", Some(context), false, Some(report)).join().unwrap();
        assert_eq!(*said.lock().unwrap(), [Outcome::Working, Outcome::Reply("Filed.".into())]);
        assert_eq!(gate.calls()[0].stdin.as_deref(), Some("what is this\n\n[Spoken through the session box. In front: Preview]"));
        let log = s.log();
        let e = &log.entries()[0];
        assert_eq!((e.id, e.asked_at, e.state, e.text.as_str()), (1, 1_800_000_000.0, EntryState::Reply, "Filed."));
        assert_eq!(e.in_front.as_deref(), Some("Preview"));
        let on_disk = AskLog::decode(&std::fs::read(dir.path().join("Loupe/ask-log.json")).unwrap()).unwrap();
        assert_eq!(on_disk, s.log());
    }

    #[test]
    fn each_write_of_the_log_tells_the_listeners_after_the_lock_is_released() {
        let dir = TempDir::new("ask-listen");
        let gate = Arc::new(ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![Some((0, REPLIED))])]));
        let s = session(&dir, gate);
        let seen = Arc::new(Mutex::new(vec![]));
        let (weak, seen2) = (Arc::downgrade(&s), seen.clone());
        s.on_change(Arc::new(move || {
            // Reading the log here would deadlock were the lock still held.
            if let Some(s) = weak.upgrade() {
                seen2.lock().unwrap().push(s.log().entries()[0].state);
            }
        }));
        s.send("what is this", None, false, None).join().unwrap();
        // The add, the note of what was in front, then each outcome settled.
        assert_eq!(*seen.lock().unwrap(), [EntryState::Sending, EntryState::Sending, EntryState::Working, EntryState::Reply]);
    }

    #[test]
    fn typed_words_record_nothing_in_front() {
        let dir = TempDir::new("ask-typed");
        let gate = Arc::new(ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![Some((0, REPLIED))])]));
        let s = session(&dir, gate.clone());
        s.send("hello", Some(Pending::ready(Context::app("Helium"))), true, None).join().unwrap();
        assert_eq!(s.log().entries()[0].in_front, None);
        assert_eq!(gate.calls()[0].stdin.as_deref(), Some("hello\n\n[Typed in the Ask tab of LoupeHUD.]"));
        s.send("again", None, false, None).join().unwrap();
        assert_eq!(gate.calls()[2].stdin.as_deref(), Some("again\n\n[Spoken through the session box.]"));
    }

    #[test]
    fn a_new_run_closes_what_the_last_one_left_open() {
        let dir = TempDir::new("ask-reopen");
        let file = dir.path().join("Loupe/ask-log.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut log = AskLog::new();
        log.add("left open", 0.0);
        std::fs::write(&file, log.encoded()).unwrap();
        let s = session(&dir, Arc::new(ScriptedGate::new(&[])));
        assert_eq!(s.log().entries()[0].state, EntryState::Failed);
        let on_disk = AskLog::decode(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(on_disk.entries()[0].state, EntryState::Failed);
        // A file that is not a log is left as it is, and the log starts empty.
        std::fs::write(&file, "not a log").unwrap();
        let s = session(&dir, Arc::new(ScriptedGate::new(&[])));
        assert!(s.log().entries().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not a log");
    }

    /// The real time, with pauses of a hundredth of their length.
    struct QuickClock;

    impl Clock for QuickClock {
        fn now(&self) -> f64 {
            crate::procs::now()
        }
        fn sleep(&self, secs: f64) {
            std::thread::sleep(Duration::from_secs_f64(secs / 100.0));
        }
    }

    /// A gate whose every `result` names the permission, until a verdict
    /// came in, then the reply; and whose `approve` answers as given.
    struct VerdictGate {
        approve: Option<&'static str>,
        decided: Mutex<bool>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl GateRunner for VerdictGate {
        fn run_gate(&self, _: SessionHost, args: &[String], _: Option<&[u8]>, _: Duration) -> Option<(i32, Vec<u8>)> {
            self.calls.lock().unwrap().push(args.to_vec());
            let out = match args[0].as_str() {
                "ask" => ASKED,
                "result" if *self.decided.lock().unwrap() => REPLIED,
                "result" => APPROVAL,
                "approve" => {
                    *self.decided.lock().unwrap() = true;
                    self.approve?
                }
                _ => return None,
            };
            Some((0, out.as_bytes().to_vec()))
        }
    }

    #[test]
    fn a_verdict_the_gate_takes_lets_the_entry_work_on_to_its_reply() {
        let dir = TempDir::new("ask-allow");
        let gate = Arc::new(VerdictGate {
            approve: Some(r#"{"ok":true,"request_id":"abcde"}"#),
            decided: Mutex::new(false),
            calls: Mutex::new(vec![]),
        });
        let s = AskSession::with_file(Some(dir.path().join("ask-log.json")), gate.clone(), Arc::new(QuickClock));
        let (report, said) = collect();
        let delivery = s.send("push it", None, false, Some(report));
        while s.log().entries()[0].request_id.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let refused_said = Arc::new(Mutex::new(vec![]));
        let r = refused_said.clone();
        s.decide("abcde", true, Some(Arc::new(move |m| r.lock().unwrap().push(m)))).join().unwrap();
        let e = s.log().entries()[0].clone();
        assert!(e.state == EntryState::Working || e.state == EntryState::Reply);
        assert_eq!(e.request_id, None);
        delivery.join().unwrap();
        assert_eq!(s.log().entries()[0].state, EntryState::Reply);
        assert!(refused_said.lock().unwrap().is_empty());
        assert!(gate.calls.lock().unwrap().contains(&ask_box::approve_arguments("abcde", true)));
        let said = said.lock().unwrap().clone();
        assert_eq!(said.first(), Some(&Outcome::Working));
        assert_eq!(said.last(), Some(&Outcome::Reply("Filed.".into())));
    }

    #[test]
    fn a_verdict_the_gate_refuses_puts_the_permission_back_with_why() {
        let dir = TempDir::new("ask-refused");
        let gate = Arc::new(ScriptedGate::new(&[
            ("ask", vec![Some((0, ASKED))]),
            ("result", vec![Some((0, APPROVAL)), Some((0, REPLIED))]),
            ("approve", vec![Some((0, r#"{"ok":false,"error":"no such request"}"#))]),
        ]));
        let s = session(&dir, gate.clone());
        // An entry waiting on the permission, as a delivery leaves it.
        let id = {
            let mut st = s.state.lock().unwrap();
            let id = st.log.add("push it", 0.0);
            st.log.settle(id, Outcome::Approval("Bash: git push".into(), Some("abcde".into())));
            id
        };
        let refused_said = Arc::new(Mutex::new(vec![]));
        let r = refused_said.clone();
        s.decide("abcde", false, Some(Arc::new(move |m| r.lock().unwrap().push(m)))).join().unwrap();
        assert_eq!(*refused_said.lock().unwrap(), ["The verdict was not taken: no such request"]);
        let e = s.log().entries().iter().find(|e| e.id == id).unwrap().clone();
        assert_eq!(e.state, EntryState::Approval);
        assert_eq!(e.text, "Bash: git push\nThe verdict was not taken: no such request");
        assert_eq!(e.request_id.as_deref(), Some("abcde"));
        assert!(!s.state.lock().unwrap().decided.contains("abcde"));
        assert_eq!(gate.calls().last().unwrap().args, ask_box::approve_arguments("abcde", false));
        assert_eq!(gate.calls().last().unwrap().timeout, Duration::from_secs(30));
    }

    #[test]
    fn the_gate_naming_a_decided_request_again_changes_nothing() {
        let dir = TempDir::new("ask-decided");
        let s = session(&dir, Arc::new(ScriptedGate::new(&[])));
        let id = s.state.lock().unwrap().log.add("push it", 0.0);
        s.state.lock().unwrap().decided.insert("abcde".into());
        let (report, said) = collect();
        s.settle(id, Outcome::Approval("Bash: git push".into(), Some("abcde".into())), Some(&report));
        assert_eq!(s.log().entries()[0].state, EntryState::Sending);
        assert!(said.lock().unwrap().is_empty());
        s.settle(id, Outcome::Approval("Bash: ls".into(), None), Some(&report));
        assert_eq!(s.log().entries()[0].state, EntryState::Approval);
        assert_eq!(said.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_session_that_is_gone_records_and_reports_nothing() {
        let dir = TempDir::new("ask-gone");
        let gate = Arc::new(ScriptedGate::new(&[("ask", vec![Some((0, ASKED))]), ("result", vec![Some((0, REPLIED))])]));
        let s = session(&dir, gate.clone());
        let (report, said) = collect();
        let context = Pending::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            Context::default()
        });
        let delivery = s.send("hello", Some(context), false, Some(report));
        drop(s);
        delivery.join().unwrap();
        assert!(said.lock().unwrap().is_empty());
        assert_eq!(gate.verbs(), ["ask", "result"], "the gate is still run to its end");
    }
}
