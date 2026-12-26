//! The two machines' directories and path mapping (`SessionHost`), the
//! iMac's transcript mirror (`IMacMirror`) and a gate's live sessions
//! (`GateLive`). Ported from helpers/LoupeHUD/Services/SessionHost.swift.

use super::filing::{ClaudeSessionRecord, ClaudeSessionRecords};
use super::link::is_gate_name;
use crate::procs::gate::{GateRunner, SessionHost, IMAC_SSH_HOST};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

impl SessionHost {
    /// The machine as Ben reads it on a session's line and in an alert.
    pub fn machine(self) -> &'static str {
        match self {
            Self::Mac => "MacBook",
            Self::IMac => "iMac",
        }
    }

    /// Where the iMac's mirror lives on this Mac:
    /// `~/Library/Caches/Loupe/hosts/imac`.
    pub fn imac_mirror_root(home: &str) -> String {
        format!("{home}/Library/Caches/Loupe/hosts/imac")
    }

    /// The directory of per-project transcript directories this host's scan
    /// reads.
    pub fn projects_dir(self, home: &str) -> String {
        match self {
            Self::Mac => format!("{home}/.claude/projects"),
            Self::IMac => Self::imac_mirror_root(home) + "/projects",
        }
    }

    /// The directory of this host's claim records (`SessionFiling`).
    pub fn claims_dir(self, home: &str) -> String {
        match self {
            Self::Mac => format!("{home}/.claude/session-projects"),
            Self::IMac => Self::imac_mirror_root(home) + "/session-projects",
        }
    }

    /// Claude Code's encoding of a directory as a project directory name:
    /// every Unicode scalar that is not an ASCII letter or digit becomes "-".
    pub fn encode_dir_name(path: &str) -> String {
        path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
    }

    /// An iMac project directory name under `~/Projects` as the Mac would
    /// have named the same directory. Nil for an iMac directory outside
    /// `~/Projects`, and for every Mac directory name.
    pub fn mac_dir_name(self, dir_name: &str, home: &str) -> Option<String> {
        if self != Self::IMac {
            return None;
        }
        let imac_root = Self::encode_dir_name(&format!("{}/Projects", Self::IMAC_HOME));
        if dir_name != imac_root && !dir_name.starts_with(&(imac_root.clone() + "-")) {
            return None;
        }
        Some(Self::encode_dir_name(&format!("{home}/Projects")) + &dir_name[imac_root.len()..])
    }
}

/// What one mirror run did (`IMacMirror.Outcome`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorOutcome {
    Synced,
    Busy,
    Failed(String),
}

/// Copies the iMac's transcripts and claim records into this Mac's mirror
/// with rsync over ssh. Read-only toward the iMac.
pub struct IMacMirror;

static MIRROR_RUNNING: AtomicBool = AtomicBool::new(false);

impl IMacMirror {
    pub const TIME_LIMIT: f64 = 30.0;
    pub const RSYNC_PATH: &'static str = "/usr/bin/rsync";

    /// rsync's arguments for one run into `root`.
    pub fn rsync_arguments(root: &str) -> Vec<String> {
        [
            "-rtm",
            "--delete",
            "--timeout=20",
            "--partial-dir=.rsync-partial",
            "-e",
            "ssh -o BatchMode=yes -o ConnectTimeout=10",
            "--include=/projects/",
            "--include=/projects/*/",
            "--include=/projects/*/*.jsonl",
            "--include=/session-projects/",
            "--include=/session-projects/*.json",
            "--exclude=*",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([
            format!("{IMAC_SSH_HOST}:.claude/"),
            if root.ends_with('/') { root.to_string() } else { format!("{root}/") },
        ])
        .collect()
    }

    /// A cheap fingerprint of the mirror (every entry's path, size and
    /// modification time, recursively, hidden ones skipped), so a caller
    /// rescans only when a run changed it. Swift's `Hasher` is seeded per
    /// process; only equality within one run matters, so any stable hash
    /// serves. A directory has no size (-1), as Foundation's `fileSize`.
    pub fn signature(root: &str) -> u64 {
        fn walk(dir: &Path, h: &mut std::collections::hash_map::DefaultHasher) {
            let Some(names) = super::list_visible(dir) else { return };
            for name in names {
                let p = dir.join(&name);
                let md = std::fs::symlink_metadata(&p).ok();
                p.to_string_lossy().hash(h);
                let size: i64 = match &md {
                    Some(m) if m.is_file() => m.len() as i64,
                    _ => -1,
                };
                size.hash(h);
                let t = md.as_ref().and_then(|m| m.modified().ok()).map(super::system_time_secs).unwrap_or(0.0);
                t.to_bits().hash(h);
                if md.map(|m| m.is_dir()).unwrap_or(false) {
                    walk(&p, h);
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for sub in ["projects", "session-projects"] {
            walk(&Path::new(root).join(sub), &mut h);
        }
        h.finish()
    }

    /// Run rsync once. `Busy` without starting anything while another run
    /// is in progress. Blocks up to `TIME_LIMIT`: call it off the main
    /// thread. The failure texts carry Rust's error text where Swift has
    /// Foundation's `localizedDescription`.
    pub fn run(root: &str) -> MirrorOutcome {
        if MIRROR_RUNNING.swap(true, Ordering::SeqCst) {
            return MirrorOutcome::Busy;
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                MIRROR_RUNNING.store(false, Ordering::SeqCst);
            }
        }
        let _reset = Reset;

        if let Err(e) = std::fs::create_dir_all(root) {
            return MirrorOutcome::Failed(format!("the mirror directory could not be made: {e}"));
        }
        let mut child = match Command::new(Self::RSYNC_PATH)
            .args(Self::rsync_arguments(root))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return MirrorOutcome::Failed(format!("rsync could not start: {e}")),
        };
        // Read stderr while rsync runs, so a full pipe can never stall it.
        let mut stderr = child.stderr.take().expect("piped stderr");
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });
        let status = match wait_timeout(&mut child, Duration::from_secs_f64(Self::TIME_LIMIT)) {
            Some(s) => s,
            None => {
                terminate(&child);
                let _ = child.wait();
                let _ = reader.join();
                return MirrorOutcome::Failed(format!(
                    "rsync stopped after {} s; the mirror keeps what it had",
                    Self::TIME_LIMIT as i64
                ));
            }
        };
        let err = reader.join().unwrap_or_default();
        let code = crate::procs::monitor::termination_status(status);
        if code != 0 {
            // `String(data:encoding: .utf8)` is nil for bytes that are not
            // UTF-8, and the message then empty.
            let message = String::from_utf8(err).map(|s| super::trim_ws(&s).to_string()).unwrap_or_default();
            let tail = if message.is_empty() { String::new() } else { format!(": {message}") };
            return MirrorOutcome::Failed(format!("rsync exit {code}{tail}"));
        }
        MirrorOutcome::Synced
    }
}

/// Waits for a child up to `limit`, polling; nil on timeout.
pub(crate) fn wait_timeout(child: &mut std::process::Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s),
            Ok(None) => {}
            Err(_) => return None,
        }
        if start.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `Process.terminate()`: SIGTERM.
pub(crate) fn terminate(child: &std::process::Child) {
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
}

/// The gate's answer, read: each element of `live` as a record. Nil when
/// the answer is not the gate's (`ok` missing or false), or when `live` is
/// not an array of objects (Swift's `as? [[String: Any]]` fails as a whole
/// on one element that is not an object). `ok` must be a JSON boolean: the
/// number 1, which Swift's NSNumber bridging would read as true, is
/// refused, by the crate's rule in [`crate::procs::json_int`].
pub fn gate_records(stdout: &[u8]) -> Option<Vec<ClaudeSessionRecord>> {
    let v: serde_json::Value = serde_json::from_slice(stdout).ok()?;
    let obj = v.as_object()?;
    if obj.get("ok").and_then(|o| o.as_bool()) != Some(true) {
        return None;
    }
    let live = obj.get("live")?.as_array()?;
    if !live.iter().all(|e| e.is_object()) {
        return None;
    }
    Some(
        live.iter()
            .filter_map(|e| serde_json::to_vec(e).ok())
            .filter_map(|d| ClaudeSessionRecords::parse(&d))
            .collect(),
    )
}

/// `GateLive.tmuxServer`: the tmux server every gate runs its sessions on.
pub const GATE_TMUX_SERVER: &str = "pi-gate";
/// `GateLive.interval`.
pub const GATE_LIVE_INTERVAL: f64 = 10.0;

/// The records of `host`'s answer that get a line of their own, in the
/// gate's order: interactive sessions that are not a service, each session
/// id once and none already in `listed`; on the MacBook only a session the
/// gate itself runs, in a tmux session `rc-<name>` of its own server.
pub fn gate_rows(host: SessionHost, records: &[ClaudeSessionRecord], listed: &HashSet<String>)
    -> Vec<ClaudeSessionRecord> {
    let mut seen = listed.clone();
    records
        .iter()
        .filter(|r| {
            if r.kind.as_deref() != Some("interactive") || r.service.is_some() {
                return false;
            }
            if host == SessionHost::Mac {
                let ok = r.tmux_server.as_deref() == Some(GATE_TMUX_SERVER)
                    && r.tmux_session().is_some_and(|s| s.strip_prefix("rc-").is_some_and(is_gate_name));
                if !ok {
                    return false;
                }
            }
            seen.insert(r.session_id.clone())
        })
        .cloned()
        .collect()
}

#[derive(Default)]
struct GateState {
    last: Vec<ClaudeSessionRecord>,
    answered: bool,
    fetched_at: Option<f64>,
    fetching: bool,
    waiting: Vec<Box<dyn FnOnce() + Send>>,
}

/// A gate's live sessions, cached per machine (`GateLive`). Swift keeps the
/// state in statics; here it is an instance the app holds in an `Arc`.
/// Swift runs each `done` on the main queue; here it runs on the fetch
/// thread, and a caller with a UI thread hops to it itself.
pub struct GateLive {
    runner: Arc<dyn GateRunner>,
    clock: fn() -> f64,
    states: Mutex<HashMap<SessionHost, GateState>>,
}

impl GateLive {
    pub fn new(runner: Arc<dyn GateRunner>) -> Arc<Self> {
        Self::with_clock(runner, crate::procs::now)
    }

    pub fn with_clock(runner: Arc<dyn GateRunner>, clock: fn() -> f64) -> Arc<Self> {
        Arc::new(Self { runner, clock, states: Mutex::new(HashMap::new()) })
    }

    /// One fetch from `host`'s gate: `live`, 10 s, status 0, then
    /// [`gate_records`]. Blocks.
    pub fn fetch(&self, host: SessionHost) -> Option<Vec<ClaudeSessionRecord>> {
        let (status, stdout) = self.runner.run_gate(host, &["live".to_string()], None, Duration::from_secs(10))?;
        if status != 0 {
            return None;
        }
        gate_records(&stdout)
    }

    /// The last fetch's records ([] before the first and after a failure).
    pub fn cached(&self, host: SessionHost) -> Vec<ClaudeSessionRecord> {
        self.states.lock().unwrap().get(&host).map(|s| s.last.clone()).unwrap_or_default()
    }

    /// Whether the last fetch had the gate's answer.
    pub fn answered(&self, host: SessionHost) -> bool {
        self.states.lock().unwrap().get(&host).map(|s| s.answered).unwrap_or(false)
    }

    /// Start a fetch in the background when the last is older than the
    /// interval and none is running; `done` runs after it. `force` skips the
    /// interval; a forced refresh while a fetch runs waits for the next
    /// fetch, an unforced one is dropped (and its `done` never runs, as in
    /// Swift).
    pub fn refresh(self: &Arc<Self>, host: SessionHost, force: bool, done: Box<dyn FnOnce() + Send>) {
        let mut states = self.states.lock().unwrap();
        let state = states.entry(host).or_default();
        if state.fetching {
            if force {
                state.waiting.push(done);
            }
            return;
        }
        if !force && state.fetched_at.is_some_and(|t| (self.clock)() - t < GATE_LIVE_INTERVAL) {
            return;
        }
        state.fetching = true;
        drop(states);
        let me = Arc::clone(self);
        std::thread::spawn(move || me.fetch_loop(host, vec![done]));
    }

    fn fetch_loop(&self, host: SessionHost, first: Vec<Box<dyn FnOnce() + Send>>) {
        let mut callers = first;
        loop {
            let got = self.fetch(host);
            let next = {
                let mut states = self.states.lock().unwrap();
                let state = states.entry(host).or_default();
                state.answered = got.is_some();
                state.last = got.unwrap_or_default();
                state.fetched_at = Some((self.clock)());
                let next = std::mem::take(&mut state.waiting);
                if next.is_empty() {
                    state.fetching = false;
                }
                next
            };
            for c in callers {
                c();
            }
            if next.is_empty() {
                return;
            }
            callers = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, kind: &str, tmux: Option<&str>, server: Option<&str>, service: Option<&str>,
              entrypoint: &str) -> ClaudeSessionRecord {
        ClaudeSessionRecord {
            pid: 1,
            session_id: id.into(),
            cwd: "/Users/x/Projects/loupe".into(),
            kind: Some(kind.into()),
            entrypoint: Some(entrypoint.into()),
            name: None,
            bridge_session_id: Some("session_01".into()),
            job_id: None,
            status: Some("busy".into()),
            waiting_for: None,
            started_at: None,
            updated_at: None,
            proc_start: None,
            tmux: tmux.map(Into::into),
            tmux_server: server.map(Into::into),
            service: service.map(Into::into),
        }
    }
    fn rec(id: &str) -> ClaudeSessionRecord {
        record(id, "interactive", None, None, None, "cli")
    }
    fn gated(id: &str, tmux: &str, server: &str) -> ClaudeSessionRecord {
        record(id, "interactive", Some(tmux), Some(server), None, "cli")
    }
    fn ids(v: &[ClaudeSessionRecord]) -> Vec<&str> {
        v.iter().map(|r| r.session_id.as_str()).collect()
    }

    #[test]
    fn imac_projects_paths_map_onto_the_macs_projects() {
        let home = "/Users/x";
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/Projects/heat-tv/src", home), "/Users/x/Projects/heat-tv/src");
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/Projects", home), "/Users/x/Projects");
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels", home), "/home/bbdaniels",
                   "outside ~/Projects the Mac has no copy, so the path stays the iMac's");
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/ProjectsOld/a", home), "/home/bbdaniels/ProjectsOld/a");
        assert_eq!(SessionHost::Mac.mac_path("/home/bbdaniels/Projects/a", home), "/home/bbdaniels/Projects/a",
                   "the Mac's own paths are never mapped");
    }

    #[test]
    fn imac_directory_names_map_to_the_macs_encoding() {
        let home = "/Users/x";
        assert_eq!(SessionHost::IMac.mac_dir_name("-home-bbdaniels-Projects-heat-tv", home).as_deref(),
                   Some("-Users-x-Projects-heat-tv"));
        assert_eq!(SessionHost::IMac.mac_dir_name("-home-bbdaniels-Projects", home).as_deref(), Some("-Users-x-Projects"));
        assert_eq!(SessionHost::IMac.mac_dir_name("-home-bbdaniels", home), None);
        assert_eq!(SessionHost::IMac.mac_dir_name("-home-bbdaniels-ProjectsOld", home), None);
        assert_eq!(SessionHost::Mac.mac_dir_name("-home-bbdaniels-Projects-a", home), None);
        assert_eq!(SessionHost::encode_dir_name("/Users/a_b/.claude"), "-Users-a-b--claude");
    }

    #[test]
    fn each_host_has_its_own_directories() {
        let home = "/Users/x";
        assert_eq!(SessionHost::Mac.projects_dir(home), "/Users/x/.claude/projects");
        assert_eq!(SessionHost::IMac.projects_dir(home), "/Users/x/Library/Caches/Loupe/hosts/imac/projects");
        assert_eq!(SessionHost::Mac.claims_dir(home), "/Users/x/.claude/session-projects");
        assert_eq!(SessionHost::IMac.claims_dir(home), "/Users/x/Library/Caches/Loupe/hosts/imac/session-projects");
    }

    #[test]
    fn the_mirror_copies_only_top_level_transcripts_and_claims_read_only() {
        let args = IMacMirror::rsync_arguments("/m");
        assert_eq!(&args[args.len() - 2..], ["imac:.claude/", "/m/"], "from the iMac, into the mirror; never the other way");
        assert!(args.iter().any(|a| a == "--delete"));
        assert!(args.iter().any(|a| a == "--include=/projects/*/*.jsonl"));
        assert!(args.iter().any(|a| a == "--include=/session-projects/*.json"));
        assert_eq!(
            args.iter().filter(|a| a.starts_with("--include") || a.starts_with("--exclude")).last().map(String::as_str),
            Some("--exclude=*"),
            "everything not included is excluded, including subagent folders"
        );
        assert!(!args.iter().any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('z')),
                "no compression: openrsync's -z stalls against the iMac's rsync");
        assert!(args.iter().any(|a| a == "ssh -o BatchMode=yes -o ConnectTimeout=10"));
    }

    #[test]
    fn a_missing_imac_gives_a_failure_not_a_hang() {
        assert!(matches!(IMacMirror::run("/dev/null/mirror"), MirrorOutcome::Failed(_)), "expected a failure");
    }

    #[test]
    fn gate_live_reads_the_gates_answer() {
        let json = r#"
        {"ok": true, "live": [
          {"pid": 4242, "sessionId": "59dc567e-0000-0000-0000-000000000000", "cwd": "/home/bbdaniels/Projects/personal",
           "kind": "interactive", "entrypoint": "cli", "status": "waiting", "waitingFor": "approve Bash",
           "bridgeSessionId": "session_01ABC", "tmux": "handoff:@4.%4", "procStart": "9765587"}
        ]}
        "#;
        let records = gate_records(json.as_bytes()).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].tmux.as_deref(), Some("handoff:@4.%4"));
        assert_eq!(records[0].waiting_for.as_deref(), Some("approve Bash"));
        assert_eq!(records[0].remote_control_url().as_deref(), Some("https://claude.ai/code/session_01ABC"));
        assert_eq!(SessionHost::IMac.mac_path(&records[0].cwd, "/Users/x"), "/Users/x/Projects/personal");
    }

    #[test]
    fn gate_live_rejects_a_failed_answer() {
        assert!(gate_records(br#"{"ok": false, "error": "no"}"#).is_none());
        assert!(gate_records(b"not json").is_none());
    }

    #[test]
    fn a_macbook_gate_session_gets_a_line() {
        let json = r#"
        {"ok": true, "live": [{"pid": 77680, "sessionId": "c7a4dc85-c1a6-4836-beed-d18176647b09",
          "cwd": "/Users/bbdaniels/Projects/loupe", "kind": "interactive", "entrypoint": "cli", "name": "loupe-71",
          "bridgeSessionId": "session_01PZ", "status": "busy", "startedAt": 1795032284650,
          "procStart": "Wed Nov 18 20:04:44 2026", "tmux": "rc-loupe-mac-gate:@37.%37", "tmuxServer": "pi-gate",
          "attach": "tmux -L pi-gate attach -t =rc-loupe-mac-gate"}]}
        "#;
        let records = gate_records(json.as_bytes()).unwrap();
        assert_eq!(records[0].tmux_server.as_deref(), Some("pi-gate"));
        assert_eq!(records[0].tmux_session().as_deref(), Some("rc-loupe-mac-gate"));
        assert_eq!(ids(&gate_rows(SessionHost::Mac, &records, &HashSet::new())), ["c7a4dc85-c1a6-4836-beed-d18176647b09"]);
    }

    #[test]
    fn only_the_gates_own_sessions_are_listed_on_the_macbook() {
        let records = vec![
            gated("gate", "rc-land-1118:@1.%1", "pi-gate"),
            rec("terminal"),
            record("phone", "interactive", None, None, None, "sdk-cli"),
            gated("other-server", "rc-x:@1.%1", "default"),
            gated("other-name", "pi-gate-keep:@0.%0", "pi-gate"),
            record("job", "bg", Some("rc-job:@2.%2"), Some("pi-gate"), None, "cli"),
            record("duet", "interactive", Some("rc-duet:@3.%3"), Some("pi-gate"), Some("duet"), "cli"),
        ];
        assert_eq!(ids(&gate_rows(SessionHost::Mac, &records, &HashSet::new())), ["gate"]);
    }

    #[test]
    fn no_session_is_listed_twice() {
        let records = vec![
            gated("a", "rc-a:@1.%1", "pi-gate"),
            gated("b", "rc-b:@2.%2", "pi-gate"),
            gated("b", "rc-b:@2.%2", "pi-gate"),
        ];
        let listed: HashSet<String> = ["a".to_string()].into();
        assert_eq!(ids(&gate_rows(SessionHost::Mac, &records, &listed)), ["b"]);
        assert_eq!(ids(&gate_rows(SessionHost::IMac, &records, &HashSet::new())), ["a", "b"]);
    }

    #[test]
    fn the_imac_lists_every_interactive_session_but_a_service() {
        let records = vec![
            gated("gate", "rc-land-1118:@1.%1", "pi-gate"),
            record("phone", "interactive", None, None, None, "sdk-cli"),
            gated("handoff", "handoff:@4.%4", "default"),
            record("job", "bg", None, None, None, "cli"),
            record("duet", "interactive", Some("rc-duet:@3.%3"), Some("pi-gate"), Some("duet"), "cli"),
        ];
        assert_eq!(ids(&gate_rows(SessionHost::IMac, &records, &HashSet::new())), ["gate", "phone", "handoff"]);
    }

    #[test]
    fn each_machine_has_its_name() {
        assert_eq!(SessionHost::Mac.machine(), "MacBook");
        assert_eq!(SessionHost::IMac.machine(), "iMac");
    }

    // Beyond the Swift tests: the cache and the refresh rule.

    struct FakeGate(Mutex<Vec<Option<(i32, Vec<u8>)>>>);
    impl GateRunner for FakeGate {
        fn run_gate(&self, _: SessionHost, args: &[String], _: Option<&[u8]>, _: Duration) -> Option<(i32, Vec<u8>)> {
            assert_eq!(args, ["live"]);
            let mut q = self.0.lock().unwrap();
            if q.is_empty() { None } else { q.remove(0) }
        }
    }

    #[test]
    fn a_refresh_caches_the_answer_and_a_failed_fetch_keeps_nothing() {
        let ok = br#"{"ok":true,"live":[{"pid":3,"sessionId":"s","kind":"interactive"}]}"#.to_vec();
        let gate = Arc::new(FakeGate(Mutex::new(vec![Some((0, ok)), Some((1, Vec::new()))])));
        let live = GateLive::new(gate);
        assert!(!live.answered(SessionHost::IMac));
        let (tx, rx) = std::sync::mpsc::channel();
        let t = tx.clone();
        live.refresh(SessionHost::IMac, false, Box::new(move || t.send(()).unwrap()));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ids(&live.cached(SessionHost::IMac)), ["s"]);
        assert!(live.answered(SessionHost::IMac));
        // Within the interval an unforced refresh does nothing; a forced one fetches.
        live.refresh(SessionHost::IMac, false, Box::new(|| panic!("not run")));
        live.refresh(SessionHost::IMac, true, Box::new(move || tx.send(()).unwrap()));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(live.cached(SessionHost::IMac).is_empty());
        assert!(!live.answered(SessionHost::IMac));
    }
}
