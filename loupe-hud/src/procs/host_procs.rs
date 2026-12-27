//! The stray process poll and the stop of unneeded process trees: both
//! machines' pi-gate `procs`, read and cached, and `reap` for the trees
//! nothing will ever need. Ported from HostProcs.swift (`StrayTree`,
//! `HostProcsSnapshot`, `HostProcs`); the gate runner itself is in
//! [`super::gate`].
//!
//! `has_work_out` and `lost` belong to the parity row "Work-out flag and lost
//! process trees" (slice S4) but live in this file in Swift and are pinned by
//! HostProcsTests, so they are ported here; the AgentsService half of that
//! row is S4's.
//!
//! The Swift statics (`last`, `fetchedAt`, `fetching`, `idleSince`, `tried`
//! under one `NSLock`) are one [`HostProcs`] value here, with its state
//! behind a mutex, so a test can make its own. Swift runs `done` on the main
//! queue; here it runs on the worker thread, and the app shell hops it to
//! the main thread.

use super::gate::{GateRunner, SessionHost};
use super::{json_int, json_str};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One process tree the gate's `procs` lists on a machine: a process a
/// Claude session started that outlived the turn it came from. `out` while
/// its session still runs, `lost` once its session is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrayTree {
    pub host: SessionHost,
    pub pid: i64,
    /// The gate's start stamp, passed back to `reap` so a reused pid is never hit.
    pub start: i64,
    pub state: String,
    pub command: String,
    /// On this Mac's paths (an iMac cwd mapped by `SessionHost::mac_path`).
    pub cwd: String,
    pub session_id: Option<String>,
    pub seconds: i64,
    pub processes: i64,
    /// `watch` for a log follow and its filters, `service` for an OpenCode
    /// background service with no client, `job` otherwise (the default).
    pub kind: String,
}

impl StrayTree {
    /// `host:pid:start`, with the host's raw value ("mac" or "iMac").
    pub fn id(&self) -> String {
        format!("{}:{}:{}", self.host.raw_value(), self.pid, self.start)
    }
    pub fn is_lost(&self) -> bool {
        self.state == "lost"
    }
    pub fn is_watch(&self) -> bool {
        self.kind == "watch"
    }
    pub fn is_service(&self) -> bool {
        self.kind == "service"
    }
}

/// What the gates' `procs` answered, both machines together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostProcsSnapshot {
    pub trees: Vec<StrayTree>,
    /// Session id to background agents and shell tasks it launched that
    /// have not reported back (the gate's `tasks`). Ordered for determinism;
    /// Swift's dictionary has no order, and nothing reads one.
    pub open_tasks: BTreeMap<String, i64>,
}

impl HostProcsSnapshot {
    /// True when this running session has work out: an open background task,
    /// or a process tree it started on either machine that is not a service.
    /// Called for live sessions only, so any tree stamped with its id counts,
    /// even one the other machine's gate called lost.
    pub fn has_work_out(&self, session_id: Option<&str>) -> bool {
        let Some(sid) = session_id else { return false };
        self.open_tasks.get(sid).copied().unwrap_or(0) > 0
            || self.trees.iter().any(|t| t.session_id.as_deref() == Some(sid) && !t.is_service())
    }

    /// The trees nothing owns: lost, not a service, and not started by any
    /// session in `live` (both machines' running session ids).
    pub fn lost(&self, live: &BTreeSet<String>) -> Vec<StrayTree> {
        self.trees
            .iter()
            .filter(|t| {
                t.is_lost() && !t.is_service() && !t.session_id.as_ref().is_some_and(|s| live.contains(s))
            })
            .cloned()
            .collect()
    }

    /// The idle services, whoever started them.
    pub fn idle_services(&self) -> Vec<StrayTree> {
        self.trees.iter().filter(|t| t.is_service()).cloned().collect()
    }

    /// Another machine's answer added: its trees after these, its task
    /// counts summed into these (`merge(_:uniquingKeysWith: +)`).
    pub fn merge(&mut self, other: HostProcsSnapshot) {
        self.trees.extend(other.trees);
        for (sid, n) in other.open_tasks {
            *self.open_tasks.entry(sid).or_insert(0) += n;
        }
    }
}

/// How often the poll runs (`HostProcs.interval`).
pub const INTERVAL: f64 = 30.0;
/// How long a service must be found idle before it is stopped.
pub const SERVICE_IDLE: f64 = 3600.0;
/// The `procs` timeout.
pub const PROCS_TIMEOUT: Duration = Duration::from_secs(20);
/// The `reap` timeout.
pub const REAP_TIMEOUT: Duration = Duration::from_secs(30);

/// `obj["ok"] as? Bool == true`. A JSON boolean only: NSNumber's bridging
/// of the number 1 to `true` is left out, as [`super::json_int`] explains.
fn ok_true(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("ok").and_then(Value::as_bool) == Some(true)
}

/// One gate's answer, read. None when it is not the gate's (`ok` missing or
/// false, or not a JSON object). A row without an integer pid and start and
/// a string state is skipped; `processes` defaults to 1, `seconds` to 0,
/// `kind` to "job". An iMac cwd is mapped onto `home`.
pub fn snapshot(stdout: &[u8], host: SessionHost, home: &str) -> Option<HostProcsSnapshot> {
    let v: Value = serde_json::from_slice(stdout).ok()?;
    let obj = v.as_object()?;
    if !ok_true(obj) {
        return None;
    }
    let mut s = HostProcsSnapshot::default();
    let rows = |key: &str| -> Vec<&serde_json::Map<String, Value>> {
        // `as? [[String: Any]]`: the whole array fails if any element is not
        // an object (a Foundation oddity, kept).
        match obj.get(key).and_then(Value::as_array) {
            Some(a) if a.iter().all(Value::is_object) => a.iter().filter_map(Value::as_object).collect(),
            _ => Vec::new(),
        }
    };
    for p in rows("procs") {
        let (Some(pid), Some(start), Some(state)) = (
            p.get("pid").and_then(json_int),
            p.get("start").and_then(json_int),
            p.get("state").and_then(json_str),
        ) else {
            continue;
        };
        let cwd = p.get("cwd").and_then(json_str).unwrap_or("");
        let text = |k: &str| p.get(k).and_then(json_str).map(str::to_string);
        s.trees.push(StrayTree {
            host,
            pid,
            start,
            state: state.to_string(),
            command: text("command").unwrap_or_default(),
            cwd: if host == SessionHost::IMac { host.mac_path(cwd, home) } else { cwd.to_string() },
            session_id: text("sessionId"),
            seconds: p.get("seconds").and_then(json_int).unwrap_or(0),
            processes: p.get("processes").and_then(json_int).unwrap_or(1),
            kind: text("kind").unwrap_or_else(|| "job".into()),
        });
    }
    for t in rows("tasks") {
        if let (Some(sid), Some(n)) = (t.get("sessionId").and_then(json_str), t.get("open").and_then(json_int)) {
            *s.open_tasks.entry(sid.to_string()).or_insert(0) += n;
        }
    }
    Some(s)
}

/// Both machines' answers merged; a machine that does not answer, exits
/// nonzero or answers something not the gate's adds nothing.
pub fn fetch(gate: &dyn GateRunner, home: &str) -> HostProcsSnapshot {
    let mut merged = HostProcsSnapshot::default();
    for host in SessionHost::ALL {
        let Some((status, out)) = gate.run_gate(host, &["procs".to_string()], None, PROCS_TIMEOUT) else {
            continue;
        };
        if status != 0 {
            continue;
        }
        if let Some(s) = snapshot(&out, host, home) {
            merged.merge(s);
        }
    }
    merged
}

/// What a `reap` came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReapOutcome {
    /// The gate answered `ok: true`: the tree is stopped.
    Stopped,
    /// Why not.
    Failed(String),
}

/// What the gate's `reap` answer means. Any exit status is read: only the
/// answer's `ok` and `error` count.
pub fn reap_outcome(answer: Option<(i32, Vec<u8>)>) -> ReapOutcome {
    let Some((status, out)) = answer else {
        return ReapOutcome::Failed("the gate could not start".into());
    };
    if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&out) {
        if ok_true(&obj) {
            return ReapOutcome::Stopped;
        }
        if let Some(e) = obj.get("error").and_then(json_str) {
            return ReapOutcome::Failed(e.to_string());
        }
    }
    ReapOutcome::Failed(format!("the gate answered nothing readable (exit {status})"))
}

/// The `reap <pid> <start>` arguments for a tree.
pub fn reap_args(tree: &StrayTree) -> Vec<String> {
    vec!["reap".into(), tree.pid.to_string(), tree.start.to_string()]
}

/// The bookkeeping behind `stopUnneeded`: when each idle service was first
/// found idle in an unbroken run of polls, and which trees were tried.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StopBook {
    pub idle_since: BTreeMap<String, f64>,
    pub tried: BTreeSet<String>,
}

impl StopBook {
    /// The trees to stop now: each lost watch, and each service idle for
    /// `SERVICE_IDLE` or more, less those tried before; all of them are then
    /// marked tried, so each is tried once. A service that drops out of
    /// `services` loses its idle start, and one seen for the first time
    /// starts it at `now`.
    pub fn plan(&mut self, lost: &[StrayTree], services: &[StrayTree], now: f64) -> Vec<StrayTree> {
        let ids: BTreeSet<String> = services.iter().map(StrayTree::id).collect();
        self.idle_since.retain(|k, _| ids.contains(k));
        for t in services {
            self.idle_since.entry(t.id()).or_insert(now);
        }
        let due = services
            .iter()
            .filter(|t| now - self.idle_since.get(&t.id()).copied().unwrap_or(now) >= SERVICE_IDLE);
        let todo: Vec<StrayTree> = lost
            .iter()
            .filter(|t| t.is_watch())
            .chain(due)
            .filter(|t| !self.tried.contains(&t.id()))
            .cloned()
            .collect();
        self.tried.extend(todo.iter().map(StrayTree::id));
        todo
    }
}

/// Whether `refresh` starts a fetch: none is running, and the last finished
/// `INTERVAL` or more ago (or there has been none).
pub fn should_fetch(fetching: bool, fetched_at: Option<f64>, now: f64) -> bool {
    !(fetching || fetched_at.is_some_and(|at| now - at < INTERVAL))
}

#[derive(Default)]
struct State {
    last: HostProcsSnapshot,
    fetched_at: Option<f64>,
    fetching: bool,
    book: StopBook,
}

/// The poll of both gates' `procs` and the stop of unneeded trees.
#[derive(Clone)]
pub struct HostProcs {
    gate: Arc<dyn GateRunner>,
    home: String,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    state: Arc<Mutex<State>>,
}

impl HostProcs {
    pub fn new(gate: Arc<dyn GateRunner>, home: String) -> Self {
        Self::with_clock(gate, home, Arc::new(super::now))
    }

    pub fn with_clock(gate: Arc<dyn GateRunner>, home: String, clock: Arc<dyn Fn() -> f64 + Send + Sync>) -> Self {
        Self { gate, home, clock, state: Arc::new(Mutex::new(State::default())) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The last fetch's answer (empty before the first).
    pub fn cached(&self) -> HostProcsSnapshot {
        self.lock().last.clone()
    }

    /// Start a fetch on a worker thread when the last is older than
    /// `INTERVAL` and none is running; `done` runs after it, on that thread.
    /// Returns the thread when one started.
    pub fn refresh(&self, done: impl FnOnce() + Send + 'static) -> Option<std::thread::JoinHandle<()>> {
        {
            let mut st = self.lock();
            if !should_fetch(st.fetching, st.fetched_at, (self.clock)()) {
                return None;
            }
            st.fetching = true;
        }
        let me = self.clone();
        Some(std::thread::spawn(move || {
            let got = fetch(me.gate.as_ref(), &me.home);
            {
                let mut st = me.lock();
                st.last = got;
                st.fetched_at = Some((me.clock)());
                st.fetching = false;
            }
            done();
        }))
    }

    /// Stop one tree with `reap` on its machine. None when it is stopped
    /// (and then dropped from the cache at once), else why not.
    pub fn reap(&self, tree: &StrayTree) -> Option<String> {
        let answer = self.gate.run_gate(tree.host, &reap_args(tree), None, REAP_TIMEOUT);
        match reap_outcome(answer) {
            ReapOutcome::Stopped => {
                let id = tree.id();
                self.lock().last.trees.retain(|t| t.id() != id);
                None
            }
            ReapOutcome::Failed(why) => Some(why),
        }
    }

    /// Stop, without asking, each lost watch and each service idle for
    /// `SERVICE_IDLE`, each tried once ([`StopBook::plan`]), on a worker
    /// thread; `done` runs there after the last. A tree that will not stop
    /// is logged as Swift's `NSLog` line, to stderr (the unified-log half of
    /// NSLog is the app shell's). Returns the thread when there was work.
    pub fn stop_unneeded(
        &self,
        lost: &[StrayTree],
        services: &[StrayTree],
        now: f64,
        done: impl FnOnce() + Send + 'static,
    ) -> Option<std::thread::JoinHandle<()>> {
        let todo = self.lock().book.plan(lost, services, now);
        if todo.is_empty() {
            return None;
        }
        let me = self.clone();
        Some(std::thread::spawn(move || {
            for tree in &todo {
                if let Some(why) = me.reap(tree) {
                    crate::log::notice("HostProcs", &stop_failure_line(tree, &why));
                }
            }
            done();
        }))
    }
}

/// `NSLog("LoupeHUD: could not stop %@ %d: %@", kind, pid, why)`. `%d` reads
/// a 32-bit int, so a pid past 2^31 prints truncated in Swift; real pids
/// never are, and the full value is printed here.
pub fn stop_failure_line(tree: &StrayTree, why: &str) -> String {
    format!("LoupeHUD: could not stop {} {}: {}", tree.kind, tree.pid, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HostProcsTests.answer.
    const ANSWER: &str = r#"
    {"ok": true,
     "procs": [
       {"pid": 12, "start": 345, "state": "lost", "command": "opencode serve", "cwd": "/home/bbdaniels/Projects/nemesis-tv",
        "sessionId": "gone", "login": null, "seconds": 90000, "processes": 3},
       {"pid": 13, "start": 346, "state": "out", "command": "npm run dev", "cwd": "/home/bbdaniels/Projects/ai-med",
        "sessionId": "live", "login": null, "seconds": 600, "processes": 5, "kind": "job"},
       {"pid": 14, "start": 347, "state": "lost", "command": "tail -F build.log", "cwd": "/Users/b",
        "sessionId": "ended", "login": null, "seconds": 9000, "processes": 3, "kind": "watch"},
       {"pid": 15, "start": 348, "state": "lost", "command": "opencode serve --service", "cwd": "/Users/b",
        "sessionId": "live", "login": null, "seconds": 9000, "processes": 1, "kind": "service"},
       {"pid": "bad"}],
     "tasks": [{"sessionId": "agents", "open": 2}]}
    "#;

    const HOME: &str = "/Users/tester";

    fn set(a: &[&str]) -> BTreeSet<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn pids(t: &[StrayTree]) -> Vec<i64> {
        t.iter().map(|t| t.pid).collect()
    }

    #[test]
    fn reads_trees_and_tasks_and_maps_an_imac_cwd_onto_this_mac() {
        let s = snapshot(ANSWER.as_bytes(), SessionHost::IMac, HOME).unwrap();
        assert_eq!(pids(&s.trees), [12, 13, 14, 15], "a malformed row is skipped");
        assert_eq!(s.trees.iter().map(|t| t.is_watch()).collect::<Vec<_>>(), [false, false, true, false], "no kind reads as a job");
        assert_eq!(pids(&s.idle_services()), [15]);
        assert_eq!(s.trees[0].cwd, format!("{HOME}/Projects/nemesis-tv"));
        assert_eq!(s.trees[0].start, 345);
        assert_eq!(pids(&s.lost(&set(&[]))), [12, 14], "an idle service is never listed");
        assert_eq!(pids(&s.lost(&set(&["gone"]))), [14], "a tree whose session runs on the other machine is owned");
        assert_eq!(s.open_tasks, BTreeMap::from([("agents".to_string(), 2)]));
        assert_eq!(snapshot(br#"{"ok": false, "error": "x"}"#, SessionHost::Mac, HOME), None);
        let mac = snapshot(ANSWER.as_bytes(), SessionHost::Mac, HOME).unwrap();
        assert_eq!(mac.trees[0].cwd, "/home/bbdaniels/Projects/nemesis-tv", "a Mac cwd is kept as is");
    }

    #[test]
    fn work_out_is_an_open_task_or_any_tree_the_session_started() {
        let s = snapshot(ANSWER.as_bytes(), SessionHost::Mac, HOME).unwrap();
        assert!(s.has_work_out(Some("agents")));
        assert!(s.has_work_out(Some("live")));
        let service_only = HostProcsSnapshot { trees: s.idle_services(), ..Default::default() };
        assert!(!service_only.has_work_out(Some("live")), "an idle service it started is not its work out");
        assert!(s.has_work_out(Some("gone")), "live on the other machine, so its tree is its work out");
        assert!(!s.has_work_out(Some("other")));
        assert!(!s.has_work_out(None));
    }

    #[test]
    fn a_tree_id_is_host_pid_and_start_and_the_defaults_fill_in() {
        let s = snapshot(br#"{"ok": true, "procs": [{"pid": 7, "start": 9, "state": "out"}]}"#, SessionHost::IMac, HOME).unwrap();
        let t = &s.trees[0];
        assert_eq!(t.id(), "iMac:7:9");
        assert_eq!((t.seconds, t.processes, t.kind.as_str(), t.cwd.as_str()), (0, 1, "job", ""));
        assert_eq!(t.session_id, None);
    }

    #[test]
    fn a_procs_list_with_one_non_object_is_read_as_empty_as_foundation_does() {
        let s = snapshot(br#"{"ok": true, "procs": [{"pid": 7, "start": 9, "state": "out"}, 3]}"#, SessionHost::Mac, HOME).unwrap();
        assert!(s.trees.is_empty());
    }

    /// A gate that answers from a table and records each call.
    #[derive(Default)]
    struct FakeGate {
        answers: Mutex<BTreeMap<(String, String), Option<(i32, Vec<u8>)>>>,
        calls: Mutex<Vec<(SessionHost, Vec<String>)>>,
    }

    impl FakeGate {
        fn answer(&self, host: SessionHost, verb: &str, a: Option<(i32, &str)>) {
            self.answers
                .lock()
                .unwrap()
                .insert((host.raw_value().into(), verb.into()), a.map(|(s, o)| (s, o.as_bytes().to_vec())));
        }
    }

    impl GateRunner for FakeGate {
        fn run_gate(&self, host: SessionHost, args: &[String], _stdin: Option<&[u8]>, _t: Duration) -> Option<(i32, Vec<u8>)> {
            self.calls.lock().unwrap().push((host, args.to_vec()));
            self.answers.lock().unwrap().get(&(host.raw_value().into(), args[0].clone())).cloned().flatten()
        }
    }

    #[test]
    fn both_machines_are_merged_and_one_that_fails_adds_nothing() {
        let gate = FakeGate::default();
        let one = r#"{"ok": true, "procs": [{"pid": 1, "start": 1, "state": "out"}], "tasks": [{"sessionId": "a", "open": 1}]}"#;
        let two = r#"{"ok": true, "procs": [{"pid": 2, "start": 2, "state": "lost"}], "tasks": [{"sessionId": "a", "open": 2}]}"#;
        gate.answer(SessionHost::Mac, "procs", Some((0, one)));
        gate.answer(SessionHost::IMac, "procs", Some((0, two)));
        let m = fetch(&gate, HOME);
        assert_eq!(pids(&m.trees), [1, 2]);
        assert_eq!(m.open_tasks["a"], 3);
        gate.answer(SessionHost::IMac, "procs", Some((1, two)));
        assert_eq!(pids(&fetch(&gate, HOME).trees), [1], "a nonzero exit adds nothing");
        gate.answer(SessionHost::Mac, "procs", None);
        assert_eq!(fetch(&gate, HOME), HostProcsSnapshot::default());
    }

    #[test]
    fn a_reap_is_stopped_only_on_ok_true_and_otherwise_says_why() {
        assert_eq!(reap_outcome(None), ReapOutcome::Failed("the gate could not start".into()));
        assert_eq!(reap_outcome(Some((1, br#"{"ok": true}"#.to_vec()))), ReapOutcome::Stopped);
        assert_eq!(reap_outcome(Some((0, br#"{"ok": false, "error": "gone"}"#.to_vec()))), ReapOutcome::Failed("gone".into()));
        assert_eq!(
            reap_outcome(Some((255, b"ssh: no route".to_vec()))),
            ReapOutcome::Failed("the gate answered nothing readable (exit 255)".into())
        );
    }

    fn tree(pid: i64, kind: &str) -> StrayTree {
        StrayTree {
            host: SessionHost::Mac,
            pid,
            start: 100 + pid,
            state: "lost".into(),
            command: String::new(),
            cwd: String::new(),
            session_id: None,
            seconds: 0,
            processes: 1,
            kind: kind.into(),
        }
    }

    #[test]
    fn a_lost_watch_is_stopped_once_and_a_lost_job_never() {
        let mut book = StopBook::default();
        let lost = [tree(1, "watch"), tree(2, "job")];
        assert_eq!(pids(&book.plan(&lost, &[], 0.0)), [1]);
        assert!(book.plan(&lost, &[], 1.0).is_empty(), "each tree is tried once");
    }

    #[test]
    fn a_service_is_stopped_after_an_hour_of_unbroken_idle_polls() {
        let mut book = StopBook::default();
        let svc = [tree(5, "service")];
        assert!(book.plan(&[], &svc, 0.0).is_empty());
        assert!(book.plan(&[], &svc, 3599.0).is_empty());
        assert!(book.plan(&[], &[], 3599.5).is_empty(), "a poll without it breaks the run");
        assert!(book.plan(&[], &svc, 3600.0).is_empty(), "the hour starts again");
        assert_eq!(pids(&book.plan(&[], &svc, 7200.0)), [5]);
        assert!(book.plan(&[], &svc, 9000.0).is_empty());
    }

    #[test]
    fn a_fetch_starts_only_when_none_runs_and_the_last_is_thirty_seconds_old() {
        assert!(should_fetch(false, None, 0.0));
        assert!(!should_fetch(true, None, 0.0));
        assert!(!should_fetch(false, Some(100.0), 129.9));
        assert!(should_fetch(false, Some(100.0), 130.0));
    }

    #[test]
    fn refresh_caches_the_answer_and_waits_out_the_interval() {
        let gate = Arc::new(FakeGate::default());
        gate.answer(SessionHost::Mac, "procs", Some((0, r#"{"ok": true, "procs": [{"pid": 3, "start": 4, "state": "lost", "kind": "watch"}]}"#)));
        let clock = Arc::new(Mutex::new(1000.0));
        let c = clock.clone();
        let hp = HostProcs::with_clock(gate.clone(), HOME.into(), Arc::new(move || *c.lock().unwrap()));
        assert_eq!(hp.cached(), HostProcsSnapshot::default());
        hp.refresh(|| {}).unwrap().join().unwrap();
        assert_eq!(pids(&hp.cached().trees), [3]);
        assert!(hp.refresh(|| {}).is_none(), "within the interval");
        *clock.lock().unwrap() = 1030.0;
        assert!(hp.refresh(|| {}).is_some_and(|h| h.join().is_ok()));
        assert_eq!(gate.calls.lock().unwrap().len(), 4, "two fetches, each asking both machines");
    }

    #[test]
    fn a_stopped_tree_leaves_the_cache_at_once_and_a_failure_is_reported() {
        let gate = Arc::new(FakeGate::default());
        gate.answer(SessionHost::Mac, "procs", Some((0, r#"{"ok": true, "procs": [{"pid": 3, "start": 4, "state": "lost", "kind": "watch"}]}"#)));
        gate.answer(SessionHost::Mac, "reap", Some((0, r#"{"ok": true}"#)));
        let hp = HostProcs::new(gate.clone(), HOME.into());
        hp.refresh(|| {}).unwrap().join().unwrap();
        let lost = hp.cached().lost(&BTreeSet::new());
        let (tx, rx) = std::sync::mpsc::channel();
        hp.stop_unneeded(&lost, &[], 0.0, move || tx.send(()).unwrap()).unwrap().join().unwrap();
        rx.try_recv().expect("done ran");
        assert!(hp.cached().trees.is_empty());
        assert_eq!(gate.calls.lock().unwrap().last().unwrap().1, ["reap", "3", "4"]);
        assert!(hp.stop_unneeded(&lost, &[], 0.0, || {}).is_none(), "tried once");
        assert_eq!(stop_failure_line(&lost[0], "gone"), "LoupeHUD: could not stop watch 3: gone");
    }
}
