//! The iMac's one launcher, `~/bin/pi-gate` (`IMacLauncher`): the names,
//! folder and command the HUD gives it, how its answers are read, the
//! `adopt` wait, the stop check and the open wait. Ported from
//! helpers/LoupeHUD/Services/IMacLauncher.swift.
//!
//! The ssh host, the gate's path and the shell quoting were ported in slice
//! S1 ([`crate::procs::gate`]) and `isGateName` in slice S2
//! ([`crate::sessions::link::is_gate_name`]); they are used from there.
//!
//! Swift oddities kept, each noted where it is:
//! - `ok` must be a JSON boolean. Swift's `as? Bool` also takes the numbers
//!   0 and 1 through NSNumber bridging; the crate's rule
//!   ([`crate::procs::json_int`]) refuses them, as [`crate::sessions::host::gate_records`] does.
//! - The prompt is written to ssh's stdin before its stdout is read, so a
//!   prompt larger than the pipe's buffer, sent to an ssh that writes much
//!   before it reads, would block both; kept. Swift sets no
//!   `F_SETNOSIGPIPE` on that pipe, so a write after ssh exits raised
//!   SIGPIPE and ended LoupeHUD; Rust ignores SIGPIPE, so here the write
//!   fails quietly and the answer is read as usual. That crash is not
//!   reproduced.

use super::Programs;
use crate::procs::gate::{shell_quote, SessionHost, IMAC_GATE_PATH, IMAC_SSH_HOST};
use crate::sessions::link::{is_gate_name, MAX_GATE_NAME};
use crate::sessions::prefix;
use crate::sessions::host::GATE_TMUX_SERVER;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// `IMacLauncher.folderMissing`: the gate's words for a folder the iMac has
/// not got.
pub const FOLDER_MISSING: &str = "the folder is not a folder of ~/Projects on this machine";
/// `IMacLauncher.transcriptMissing`.
pub const TRANSCRIPT_MISSING: &str = "no transcript of that session on this machine";
/// `IMacLauncher.sessionWorking`: the gate's refusal of `adopt` while the
/// session is in a turn.
pub const SESSION_WORKING: &str = "the session is working; open it when its turn ends";
/// `IMacLauncher.outsideProjectsOnIMac`.
pub const OUTSIDE_PROJECTS_ON_IMAC: &str =
    "the session ran outside ~/Projects on the iMac, where the launcher cannot start it";
/// `IMacLauncher.stopDeadline`, seconds.
pub const STOP_DEADLINE: f64 = 15.0;
/// `IMacLauncher.adoptRetryInterval`, seconds.
pub const ADOPT_RETRY_INTERVAL: f64 = 2.0;

/// One `launch` (`IMacLauncher.Request`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Request {
    pub name: String,
    pub folder: String,
    pub resume: Option<String>,
    pub prompt: Option<String>,
}

/// The launcher's answer when the session runs (`IMacLauncher.Answer`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub started: bool,
    pub session: String,
    pub dir: Option<String>,
}

/// `IMacLauncher.Outcome`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Running(Answer),
    /// The iMac has not got the folder or the transcript; the caller may
    /// start the session on this Mac instead.
    NotOnIMac(String),
    Failed(String),
}

// MARK: Names and folders

/// `IMacLauncher.slug`: the text lower-cased; each ASCII letter or digit
/// kept, each run of anything else one "-", never at the start or end.
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in text.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            out.push(c);
            pending_dash = false;
        } else {
            pending_dash = true;
        }
    }
    out
}

/// `IMacLauncher.localGateAttach(command:)`: the gate session a process on
/// this Mac attaches to, read off its command line as ps prints it, or nil.
/// It must be tmux itself (argv[0] `tmux` or a path ending `/tmux`) on the
/// gate's server (`-L pi-gate`), attaching (`attach`, `attach-session` or
/// `a` anywhere), to a target `-t [=]rc-<name>[:…]` whose name is a gate
/// name. The words are split on spaces alone, as Swift splits them.
pub fn local_gate_attach(command: &str) -> Option<String> {
    let parts: Vec<&str> = command.split(' ').filter(|p| !p.is_empty()).collect();
    let argv0 = *parts.first()?;
    if !(argv0 == "tmux" || argv0.ends_with("/tmux")) {
        return None;
    }
    let l = parts.iter().position(|p| *p == "-L")?;
    if l + 1 >= parts.len() || parts[l + 1] != GATE_TMUX_SERVER {
        return None;
    }
    if !parts.iter().any(|p| matches!(*p, "attach" | "attach-session" | "a")) {
        return None;
    }
    let t = parts.iter().position(|p| *p == "-t")?;
    if t + 1 >= parts.len() {
        return None;
    }
    let mut target = parts[t + 1];
    if let Some(rest) = target.strip_prefix('=') {
        target = rest;
    }
    if let Some(colon) = target.find(':') {
        target = &target[..colon];
    }
    let name = target.strip_prefix("rc-")?;
    is_gate_name(name).then(|| target.to_string())
}

/// `IMacLauncher.name(project:suffix:)`: a gate name of at most 40
/// characters, `<project slug>-<suffix slug>`, the project cut (and its
/// trailing dashes dropped) to make room; "session" for a project with no
/// letter or digit.
pub fn name(project: &str, suffix: &str) -> String {
    let tail = slug(suffix);
    let mut head = slug(project);
    if head.is_empty() {
        head = "session".into();
    }
    if tail.is_empty() {
        return prefix(&head, MAX_GATE_NAME);
    }
    // A suffix of 39 characters or more leaves the project no room. Swift
    // then gives "-<suffix>" (39 characters), which `isGateName` refuses for
    // its leading dash, or traps on `prefix` of a negative count (40 or
    // more). `resumeName` and `newSessionName` give suffixes of 8 and 9
    // characters, so no caller meets either; here the name is the suffix
    // cut to the limit, a name the gate takes. Every shorter suffix is
    // Swift's.
    if tail.len() + 1 >= MAX_GATE_NAME {
        return prefix(&tail, MAX_GATE_NAME);
    }
    let room = MAX_GATE_NAME - tail.len() - 1;
    if head.len() > room {
        head.truncate(room);
        while head.ends_with('-') {
            head.pop();
        }
    }
    format!("{head}-{tail}")
}

/// `IMacLauncher.newSessionName(project:at:)`: the suffix is the local
/// time as "MMdd-HHmm" (en_US_POSIX).
pub fn new_session_name(project: &str, at: f64) -> String {
    name(project, &local_mmdd_hhmm(at))
}

/// `IMacLauncher.resumeName(project:sessionId:)`: the suffix is the first 8
/// characters of the session id, so one transcript always resumes under
/// one name.
pub fn resume_name(project: &str, session_id: &str) -> String {
    name(project, &prefix(session_id, 8))
}

/// `DateFormatter` "MMdd-HHmm" in the current time zone, through
/// `localtime_r`, which reads the zone as Foundation's `TimeZone.current`
/// does (TZ, else /etc/localtime).
pub fn local_mmdd_hhmm(at: f64) -> String {
    let t = at.floor() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return String::new();
    }
    format!("{:02}{:02}-{:02}{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

/// `IMacLauncher.projectsFolder(forMacPath:home:)`: the cwd's path under
/// `<home>/Projects` ("." for that folder itself), both standardized, or
/// nil outside it.
/// A relative cwd or home is taken against the current directory first,
/// as Swift's `URL(fileURLWithPath:)` does.
pub fn projects_folder(cwd: &str, home: &str) -> Option<String> {
    let path = crate::vault::access::standardized(cwd);
    let root = crate::vault::access::standardized(home) + "/Projects";
    if path == root {
        return Some(".".into());
    }
    let rel = path.strip_prefix(&(root + "/"))?;
    Some(if rel.is_empty() { ".".into() } else { rel.to_string() })
}

// MARK: Where a session starts

/// `IMacLauncher.Route`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Try the iMac in this folder; when it has not got it, this Mac.
    IMacThenMac(String),
    /// The iMac only, in this folder.
    IMacOnly(String),
    MacOnly,
    Refused(String),
}

/// `IMacLauncher.route(host:cwd:onThisMac:home:)`: where a session that
/// ran on `host` in `cwd` resumes. A MacBook session goes to the iMac when
/// its folder is under ~/Projects (unless `on_this_mac`); an iMac session
/// never falls back to this Mac.
pub fn route(host: SessionHost, cwd: &str, on_this_mac: bool, home: &str) -> Route {
    let folder = projects_folder(cwd, home);
    if on_this_mac && host == SessionHost::Mac {
        return Route::MacOnly;
    }
    match host {
        SessionHost::Mac => folder.map(Route::IMacThenMac).unwrap_or(Route::MacOnly),
        SessionHost::IMac => folder.map(Route::IMacOnly).unwrap_or_else(|| Route::Refused(OUTSIDE_PROJECTS_ON_IMAC.into())),
    }
}

// MARK: The ssh call

/// `IMacLauncher.remoteCommand`: `~/bin/pi-gate` (unquoted, so the iMac's
/// shell expands `~`) and each argument quoted. The prompt itself goes on
/// stdin; only `--prompt` is on the line.
pub fn remote_command(r: &Request) -> String {
    let mut args = vec!["launch".to_string(), r.name.clone(), "--dir".into(), r.folder.clone()];
    if let Some(id) = &r.resume {
        args.push("--resume".into());
        args.push(id.clone());
    }
    if r.prompt.is_some() {
        args.push("--prompt".into());
    }
    gate_line(&args)
}

fn gate_line(args: &[String]) -> String {
    std::iter::once(IMAC_GATE_PATH.to_string())
        .chain(args.iter().map(|a| shell_quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The ssh options every launcher call uses: batch mode, a 10 s connect
/// timeout, the iMac.
fn ssh_prefix() -> Vec<String> {
    ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", IMAC_SSH_HOST].map(String::from).to_vec()
}

/// `IMacLauncher.sshArguments`.
pub fn ssh_arguments(r: &Request) -> Vec<String> {
    let mut a = ssh_prefix();
    a.push(remote_command(r));
    a
}

/// `IMacLauncher.tabTitle`: the tab of an iMac session is titled with its
/// tmux session, which is how Loupe's config finds it.
pub fn tab_title(a: &Answer) -> String {
    a.session.clone()
}

fn json_object(stdout: &[u8]) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_slice::<Value>(stdout).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// `IMacLauncher.outcome(status:stdout:)`: the launcher's JSON answer read.
pub fn outcome(status: i32, stdout: &[u8]) -> Outcome {
    if status == 255 {
        return Outcome::Failed("the iMac did not answer (asleep, offline, or ssh refused)".into());
    }
    let Some((obj, ok)) = json_object(stdout).and_then(|o| {
        let ok = o.get("ok").and_then(Value::as_bool)?;
        Some((o, ok))
    }) else {
        return Outcome::Failed(if status == 1 {
            "the iMac's launcher refused the request".into()
        } else {
            format!("the iMac's launcher did not answer as it does (exit {status})")
        });
    };
    if !ok {
        let error = obj.get("error").and_then(Value::as_str).unwrap_or("no reason given").to_string();
        if error == FOLDER_MISSING || error == TRANSCRIPT_MISSING {
            return Outcome::NotOnIMac(error);
        }
        return Outcome::Failed(error);
    }
    let Some(session) = obj.get("session").and_then(Value::as_str) else {
        return Outcome::Failed("the iMac's launcher did not name the session".into());
    };
    Outcome::Running(Answer {
        started: obj.get("started").and_then(Value::as_bool).unwrap_or(false),
        session: session.to_string(),
        dir: obj.get("dir").and_then(Value::as_str).map(str::to_string),
    })
}

/// `IMacLauncher.endFailure(status:stdout:)`: the gate's answer to `end`
/// read as nil (stopped) or its reason.
pub fn end_failure(status: i32, stdout: &[u8]) -> Option<String> {
    let Some(answer) = json_object(stdout) else {
        return Some(if status == 255 {
            "the iMac did not answer".into()
        } else {
            format!("the gate gave no answer (exit {status})")
        });
    };
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    Some(answer.get("error").and_then(Value::as_str).unwrap_or("the gate refused").to_string())
}

/// `IMacLauncher.stillRunning(_:rows:)`: a live row still holds the
/// session id (a stopped session's dead row does not count).
pub fn still_running(session_id: &str, rows: &[(Option<&str>, bool)]) -> bool {
    rows.iter().any(|(sid, alive)| *alive && *sid == Some(session_id))
}

/// `IMacLauncher.stopFailure(refused:stillListed:)`.
pub fn stop_failure(refused: Option<&str>, still_listed: bool) -> Option<String> {
    if let Some(r) = refused {
        return Some(r.to_string());
    }
    if !still_listed {
        return None;
    }
    Some(format!(
        "the gate said it stopped, but it was still running {} seconds later",
        STOP_DEADLINE as i64
    ))
}

/// `IMacLauncher.adoptCommand(name:sessionId:)`.
pub fn adopt_command(name: &str, session_id: &str) -> String {
    gate_line(&["adopt".to_string(), name.to_string(), session_id.to_string()])
}

/// `IMacLauncher.run(_:)`: one `launch` over `/usr/bin/ssh`, the prompt on
/// stdin. Blocks until ssh ends.
pub fn run(programs: &dyn Programs, r: &Request) -> Outcome {
    run_ssh(programs, &ssh_arguments(r), r.prompt.as_deref())
}

/// `IMacLauncher.adopt(name:sessionId:)`: the gate's `adopt`, which moves a
/// session the Remote Control server spawned into the gate's tmux.
pub fn adopt(programs: &dyn Programs, name: &str, session_id: &str) -> Outcome {
    let mut a = ssh_prefix();
    a.push(adopt_command(name, session_id));
    run_ssh(programs, &a, None)
}

/// Swift's stdin is always a pipe, closed after the prompt (if any) is
/// written; stderr goes nowhere.
fn run_ssh(programs: &dyn Programs, arguments: &[String], prompt: Option<&str>) -> Outcome {
    let input = prompt.unwrap_or("").as_bytes();
    match programs.run("/usr/bin/ssh", arguments, Some(input), None) {
        Ok((status, stdout)) => outcome(status, &stdout),
        Err(e) => Outcome::Failed(format!("ssh could not start: {e}")),
    }
}

/// `IMacLauncher.adoptWhenIdle`: ask until the session is adopted or the
/// gate refuses for another reason, sleeping `every` seconds after each
/// working refusal; `on_waiting` runs once, at the first. Nil when
/// `cancelled` (checked before each ask).
pub fn adopt_when_idle(
    every: f64,
    mut attempt: impl FnMut() -> Outcome,
    mut cancelled: impl FnMut() -> bool,
    mut on_waiting: impl FnMut(),
    mut sleep: impl FnMut(f64),
) -> Option<Outcome> {
    let mut waited = false;
    loop {
        if cancelled() {
            return None;
        }
        let o = attempt();
        if o != Outcome::Failed(SESSION_WORKING.into()) {
            return Some(o);
        }
        if !waited {
            waited = true;
            on_waiting();
        }
        sleep(every);
    }
}

/// `IMacOpenWait.Flag`: set by a click, read by the waiting loop.
#[derive(Debug, Default)]
pub struct Flag(AtomicBool);

impl Flag {
    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    pub fn set(&self) {
        self.0.store(true, Ordering::SeqCst)
    }
}

#[derive(Default)]
struct OpenWaitState {
    waiting: BTreeSet<String>,
    flags: HashMap<String, Arc<Flag>>,
}

/// `IMacOpenWait`: the iMac opens under way, one per session, and which of
/// them wait for a turn to end. Swift is an `ObservableObject` on the main
/// actor that publishes `waiting`; here a lock guards it, the caller reads
/// [`IMacOpenWait::waiting`], and [`IMacOpenWait::on_change`]'s listeners
/// are told after each assignment Swift's `@Published` would announce (the
/// Projects tab redraws then and draws the clock on the waiting session's
/// line, `ui/projects.rs`). Swift's `waiting.insert` and `waiting.remove`
/// announce even when the set is unchanged (a `finish` of a session that
/// was not waiting), and so do these.
#[derive(Default)]
pub struct IMacOpenWait {
    state: Mutex<OpenWaitState>,
    listeners: crate::observe::Listeners,
}

impl IMacOpenWait {
    pub fn new() -> Self {
        Self::default()
    }

    /// The session ids whose wait has met a working refusal.
    pub fn waiting(&self) -> BTreeSet<String> {
        self.state.lock().unwrap().waiting.clone()
    }

    /// `objectWillChange`'s observers, told after each write of `waiting`.
    pub fn on_change(&self, listener: crate::observe::Listener) {
        self.listeners.add(listener);
    }

    /// The flag of a new open of `session_id`, or nil when one is under way.
    pub fn begin(&self, session_id: &str) -> Option<Arc<Flag>> {
        let mut st = self.state.lock().unwrap();
        if st.flags.contains_key(session_id) {
            return None;
        }
        let flag = Arc::new(Flag::default());
        st.flags.insert(session_id.to_string(), Arc::clone(&flag));
        Some(flag)
    }

    pub fn mark_waiting(&self, session_id: &str) {
        let wrote = {
            let mut st = self.state.lock().unwrap();
            let has = st.flags.contains_key(session_id);
            if has {
                st.waiting.insert(session_id.to_string());
            }
            has
        };
        if wrote {
            self.listeners.notify();
        }
    }

    /// Call off the wait for `session_id`; false when it was not waiting (an
    /// open still on its first ask is left to finish).
    ///
    /// The check, the flag and the removal are one step under the lock, as
    /// Swift's main actor makes them: an open that finished and a new one
    /// begun between them would otherwise lose its flag to this cancel.
    pub fn cancel(&self, session_id: &str) -> bool {
        {
            let mut st = self.state.lock().unwrap();
            if !st.waiting.remove(session_id) {
                return false;
            }
            if let Some(f) = st.flags.remove(session_id) {
                f.set();
            }
        }
        self.listeners.notify();
        true
    }

    pub fn finish(&self, session_id: &str) {
        {
            let mut st = self.state.lock().unwrap();
            st.flags.remove(session_id);
            st.waiting.remove(session_id);
        }
        self.listeners.notify();
    }
}

#[cfg(test)]
mod open_wait_change_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn counted() -> (IMacOpenWait, Arc<AtomicUsize>) {
        let w = IMacOpenWait::new();
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        w.on_change(Arc::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        }));
        (w, n)
    }

    #[test]
    fn marking_a_session_with_an_open_under_way_tells_the_listeners() {
        let (w, n) = counted();
        w.mark_waiting("s");
        assert_eq!(n.load(Ordering::SeqCst), 0, "no open under way: waiting is not written");
        w.begin("s");
        assert_eq!(n.load(Ordering::SeqCst), 0, "begin writes only the flags, which are not published");
        w.mark_waiting("s");
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn finish_tells_the_listeners_even_when_nothing_was_waiting_as_swifts_remove_does() {
        let (w, n) = counted();
        w.finish("s");
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cancel_tells_the_listeners_once_and_only_when_it_called_off_a_wait() {
        let (w, n) = counted();
        assert!(!w.cancel("s"));
        assert_eq!(n.load(Ordering::SeqCst), 0);
        let flag = w.begin("s").unwrap();
        w.mark_waiting("s");
        assert!(w.cancel("s"));
        assert!(flag.is_set());
        assert_eq!(n.load(Ordering::SeqCst), 2);
        assert!(w.waiting().is_empty());
    }

    #[test]
    fn a_cancel_racing_a_finish_and_a_new_open_never_takes_the_new_opens_flag() {
        // One thread opens, marks it waiting, finishes, then begins a second
        // open it does not mark: no cancel may touch that one. The other
        // thread cancels all along. With the check and the removal apart, a
        // cancel that saw the first open waiting could remove the second's
        // flag.
        let w = Arc::new(IMacOpenWait::new());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let canceller = {
            let (w, stop) = (w.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    w.cancel("s");
                }
            })
        };
        for _ in 0..20_000 {
            if let Some(_first) = w.begin("s") {
                w.mark_waiting("s");
                w.finish("s");
            }
            let second = w.begin("s").expect("nothing else holds the session");
            assert!(w.begin("s").is_none(), "the second open's flag was taken");
            assert!(!second.is_set());
            w.finish("s");
        }
        stop.store(true, Ordering::SeqCst);
        canceller.join().unwrap();
    }

    #[test]
    fn a_listener_may_read_the_waiting_set_it_hears() {
        let w = Arc::new(IMacOpenWait::new());
        let seen = Arc::new(Mutex::new(vec![]));
        let (w2, seen2) = (Arc::downgrade(&w), seen.clone());
        w.on_change(Arc::new(move || {
            if let Some(w) = w2.upgrade() {
                seen2.lock().unwrap().push(w.waiting().len());
            }
        }));
        w.begin("s");
        w.mark_waiting("s");
        w.finish("s");
        assert_eq!(*seen.lock().unwrap(), vec![1, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// pi-gate's NAME, `[a-z0-9][a-z0-9-]{0,39}`, whole.
    fn is_launcher_name(s: &str) -> bool {
        regex::Regex::new("^[a-z0-9][a-z0-9-]{0,39}$").unwrap().is_match(s)
    }

    const ID: &str = "440f7b4f-2a14-4330-b46e-77f90ca7b096";

    #[test]
    fn names_are_always_launcher_names() {
        let long = "Long Project Name ".repeat(6);
        for project in ["ClaudeHUD", "Raspberry Pi", "personal", "Été 2026 (draft)", "---", "", long.as_str()] {
            let fresh = new_session_name(project, 0.0);
            let resumed = resume_name(project, ID);
            assert!(is_launcher_name(&fresh), "{fresh}");
            assert!(is_launcher_name(&resumed), "{resumed}");
        }
        assert_eq!(slug("Raspberry Pi / plans"), "raspberry-pi-plans");
        assert_eq!(resume_name("ClaudeHUD", ID), "claudehud-440f7b4f");
        assert_eq!(name(&"a".repeat(50), "1103-1842"), "a".repeat(30) + "-1103-1842");
        assert_eq!(name("", "x"), "session-x");
        // A suffix that leaves the project no room is the whole name, cut to
        // the limit (Swift gives an invalid "-<suffix>" or traps).
        let long = "a".repeat(45);
        assert_eq!(name("ClaudeHUD", &long), "a".repeat(40));
        assert_eq!(name("ClaudeHUD", &long[..39]), "a".repeat(39));
        assert!(is_gate_name(&name("ClaudeHUD", &long[..39])));
        assert_eq!(name("ClaudeHUD", &long[..38]), format!("c-{}", &long[..38]));
    }

    #[test]
    fn one_transcript_resumes_under_one_name() {
        assert_eq!(resume_name("ClaudeHUD", ID), resume_name("ClaudeHUD", ID));
    }

    #[test]
    fn the_folder_is_the_cwd_under_projects() {
        let home = "/Users/bbdaniels";
        assert_eq!(projects_folder("/Users/bbdaniels/Projects/ClaudeHUD", home).as_deref(), Some("ClaudeHUD"));
        assert_eq!(projects_folder("/Users/bbdaniels/Projects/a b/sub/", home).as_deref(), Some("a b/sub"));
        assert_eq!(projects_folder("/Users/bbdaniels/Projects", home).as_deref(), Some("."));
        assert_eq!(projects_folder("/Users/bbdaniels/Documents/x", home), None);
        assert_eq!(projects_folder("/Users/bbdaniels/ProjectsOld/x", home), None);
        assert_eq!(projects_folder("/Users/bbdaniels/Projects/../Documents", home), None);
        // Relative paths are taken against the current directory.
        let here = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert_eq!(projects_folder("h/Projects/x", &format!("{here}/h")).as_deref(), Some("x"));
        assert_eq!(projects_folder("h/Projects/x/", "h").as_deref(), Some("x"));
    }

    #[test]
    fn the_remote_command_quotes_every_argument_but_the_launchers_path() {
        let r = Request {
            name: "claudehud-440f7b4f".into(),
            folder: "Ben's repo".into(),
            resume: Some(ID.into()),
            prompt: Some("/project X".into()),
        };
        assert_eq!(
            remote_command(&r),
            "~/bin/pi-gate 'launch' 'claudehud-440f7b4f' '--dir' 'Ben'\\''s repo' \
             '--resume' '440f7b4f-2a14-4330-b46e-77f90ca7b096' '--prompt'"
        );
        assert_eq!(ssh_arguments(&r)[..5], ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "imac"]);
        let plain = Request { name: "a".into(), folder: ".".into(), ..Default::default() };
        assert_eq!(remote_command(&plain), "~/bin/pi-gate 'launch' 'a' '--dir' '.'");
    }

    #[test]
    fn the_answer_is_read() {
        let started = br#"{"ok": true, "started": true, "folder_made": false, "dir": "~/Projects/e2e-imac", "channel": true,
             "attach": "tmux -L pi-gate attach -t =rc-probe", "bypass": true, "resumed": null, "prompted": true,
             "session": "rc-probe", "since": "2026-11-03T18:38:13+0000", "alive": true}"#;
        let Outcome::Running(answer) = outcome(0, started) else { panic!("not running") };
        assert!(answer.started);
        assert_eq!(answer.session, "rc-probe");

        let there = br#"{"ok": true, "started": false, "attach": "tmux -L pi-gate attach -t =rc-probe", "session": "rc-probe", "alive": true}"#;
        assert_eq!(
            outcome(0, there),
            Outcome::Running(Answer { started: false, session: "rc-probe".into(), dir: None })
        );

        for phrase in [FOLDER_MISSING, TRANSCRIPT_MISSING] {
            let refusal = format!(r#"{{"ok": false, "error": "{phrase}"}}"#);
            assert_eq!(outcome(0, refusal.as_bytes()), Outcome::NotOnIMac(phrase.into()));
        }
        let full = br#"{"ok": false, "error": "already 12 sessions, the most allowed"}"#;
        assert_eq!(outcome(0, full), Outcome::Failed("already 12 sessions, the most allowed".into()));
        assert!(matches!(outcome(255, b""), Outcome::Failed(_)), "ssh's own failure");
        assert!(matches!(outcome(1, b"refused\n"), Outcome::Failed(_)), "refused");
    }

    #[test]
    fn resume_routes_by_the_host_the_session_ran_on() {
        let home = "/Users/x";
        assert_eq!(route(SessionHost::Mac, "/Users/x/Projects/a", false, home), Route::IMacThenMac("a".into()));
        assert_eq!(route(SessionHost::Mac, "/Users/x/Desktop", false, home), Route::MacOnly);
        // Chosen: this Mac for a new session; an iMac transcript stays there.
        assert_eq!(route(SessionHost::Mac, "/Users/x/Projects/a", true, home), Route::MacOnly);
        assert_eq!(route(SessionHost::IMac, "/Users/x/Projects/a", true, home), Route::IMacOnly("a".into()));
        assert_eq!(route(SessionHost::IMac, "/Users/x/Projects/a/b", false, home), Route::IMacOnly("a/b".into()));
        assert_eq!(route(SessionHost::IMac, "/Users/x/Projects", false, home), Route::IMacOnly(".".into()));
        assert_eq!(
            route(SessionHost::IMac, "/home/bbdaniels", false, home),
            Route::Refused(OUTSIDE_PROJECTS_ON_IMAC.into()),
            "an iMac session never falls back to this Mac"
        );
    }

    // IMacAdoptTests

    fn adopted() -> Outcome {
        Outcome::Running(Answer { started: true, session: "rc-projects-c068e11d".into(), dir: None })
    }
    fn working() -> Outcome {
        Outcome::Failed(SESSION_WORKING.into())
    }

    #[test]
    fn adopt_runs_the_gates_verb_quoted() {
        assert_eq!(
            adopt_command("projects-c068e11d", "c068e11d-5513-5ee9-8337-b970d9375149"),
            "~/bin/pi-gate 'adopt' 'projects-c068e11d' 'c068e11d-5513-5ee9-8337-b970d9375149'"
        );
    }

    #[test]
    fn the_working_refusal_is_the_gates() {
        let answer = br#"{"ok": false, "error": "the session is working; open it when its turn ends"}"#;
        assert_eq!(outcome(0, answer), working());
    }

    #[test]
    fn an_idle_session_is_adopted_at_once() {
        let (asks, waits, sleeps) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let o = adopt_when_idle(
            ADOPT_RETRY_INTERVAL,
            || {
                asks.set(asks.get() + 1);
                adopted()
            },
            || false,
            || waits.set(waits.get() + 1),
            |_| sleeps.set(sleeps.get() + 1),
        );
        assert_eq!(o, Some(adopted()));
        assert_eq!([asks.get(), waits.get(), sleeps.get()], [1, 0, 0]);
    }

    #[test]
    fn a_working_session_is_adopted_when_its_turn_ends() {
        let (asks, waits) = (Cell::new(0), Cell::new(0));
        let slept = RefCell::new(Vec::new());
        let o = adopt_when_idle(
            2.0,
            || {
                asks.set(asks.get() + 1);
                if asks.get() < 4 { working() } else { adopted() }
            },
            || false,
            || waits.set(waits.get() + 1),
            |s| slept.borrow_mut().push(s),
        );
        assert_eq!(o, Some(adopted()));
        assert_eq!(asks.get(), 4);
        assert_eq!(waits.get(), 1, "the line is marked waiting once");
        assert_eq!(*slept.borrow(), vec![2.0, 2.0, 2.0]);
    }

    #[test]
    fn any_other_refusal_ends_the_wait() {
        let asks = Cell::new(0);
        let gone = Outcome::Failed("no running session with that id".into());
        let o = adopt_when_idle(
            ADOPT_RETRY_INTERVAL,
            || {
                asks.set(asks.get() + 1);
                if asks.get() < 3 { working() } else { gone.clone() }
            },
            || false,
            || {},
            |_| {},
        );
        assert_eq!(o, Some(gone));
        assert_eq!(asks.get(), 3);
    }

    #[test]
    fn a_cancelled_wait_asks_no_more() {
        let asks = Cell::new(0);
        let o = adopt_when_idle(
            ADOPT_RETRY_INTERVAL,
            || {
                asks.set(asks.get() + 1);
                working()
            },
            || asks.get() >= 2,
            || {},
            |_| {},
        );
        assert_eq!(o, None);
        assert_eq!(asks.get(), 2, "the session is never stopped after the wait is called off");
    }

    #[test]
    fn a_second_click_calls_off_only_a_waiting_open() {
        let wait = IMacOpenWait::new();
        let flag = wait.begin("a");
        assert!(flag.is_some());
        assert!(wait.begin("a").is_none(), "one open of a session at a time");
        assert!(!wait.cancel("a"), "the first ask is left to finish");
        wait.mark_waiting("a");
        assert_eq!(wait.waiting(), BTreeSet::from(["a".to_string()]));
        assert!(wait.cancel("a"));
        assert_eq!(flag.map(|f| f.is_set()), Some(true));
        assert!(wait.waiting().is_empty());
        assert!(wait.begin("a").is_some(), "it can be clicked again");
    }

    // VaultProjectTreeTests, the stop's three checks.

    #[test]
    fn the_gates_end_answer_reads_as_stopped_or_its_reason() {
        assert_eq!(end_failure(0, br#"{"ok": true, "ended": "x", "copies": 1}"#), None);
        assert_eq!(
            end_failure(0, br#"{"ok": false, "error": "no running session with that id"}"#).as_deref(),
            Some("no running session with that id")
        );
        assert_eq!(end_failure(255, b"").as_deref(), Some("the iMac did not answer"));
    }

    #[test]
    fn a_stop_fails_when_the_gate_refuses_or_the_session_is_still_listed() {
        assert_eq!(stop_failure(None, false), None);
        assert_eq!(stop_failure(Some("the session did not stop"), true).as_deref(), Some("the session did not stop"));
        assert_eq!(
            stop_failure(None, true).as_deref(),
            Some("the gate said it stopped, but it was still running 15 seconds later")
        );
    }

    #[test]
    fn a_stopped_sessions_dead_row_is_not_still_running() {
        assert!(!still_running("a", &[(Some("a"), false), (Some("b"), true)]));
        assert!(still_running("a", &[(Some("a"), false), (Some("a"), true)]));
        assert!(!still_running("a", &[(None, true)]));
        assert!(!still_running("a", &[]));
    }

    // The S4 assertion of WezTermServiceTests on this file.

    #[test]
    fn a_macbook_gate_attach_is_read_off_its_command_line() {
        assert_eq!(local_gate_attach("tmux -L pi-gate attach -t =rc-land-1118").as_deref(), Some("rc-land-1118"));
        assert_eq!(
            local_gate_attach("/opt/homebrew/bin/tmux -L pi-gate attach-session -t rc-land-1118:0").as_deref(),
            Some("rc-land-1118")
        );
        for other in [
            "/usr/bin/ssh -t imac tmux -L pi-gate attach -t =rc-land-1118",
            "/bin/sh -c n=0 while :; do /usr/bin/ssh -t imac 'tmux -L pi-gate attach -t =rc-x' done",
            "tmux attach -t =rc-land-1118",
            "tmux -L other attach -t =rc-land-1118",
            "tmux -L pi-gate attach -t =pi-gate-keep",
            "tmux -L pi-gate new-session -d -s rc-x -t rc-y",
            "tmux -L pi-gate attach",
            "claude attach 06b55469",
            "",
        ] {
            assert_eq!(local_gate_attach(other), None, "{other}");
        }
    }

    /// A fake ssh: records the call, answers as told.
    struct FakeSsh {
        answer: Result<(i32, Vec<u8>), String>,
        calls: Mutex<Vec<(String, Vec<String>, Option<Vec<u8>>)>>,
    }

    impl Programs for FakeSsh {
        fn run(&self, program: &str, args: &[String], input: Option<&[u8]>, _cwd: Option<&str>)
            -> Result<(i32, Vec<u8>), String> {
            self.calls.lock().unwrap().push((program.into(), args.to_vec(), input.map(<[u8]>::to_vec)));
            self.answer.clone()
        }
    }

    #[test]
    fn a_launch_sends_its_prompt_on_stdin_and_reads_the_answer() {
        let ssh = FakeSsh {
            answer: Ok((0, br#"{"ok": true, "session": "rc-a"}"#.to_vec())),
            calls: Mutex::new(Vec::new()),
        };
        let r = Request { name: "a".into(), folder: ".".into(), resume: None, prompt: Some("hello".into()) };
        assert_eq!(run(&ssh, &r), Outcome::Running(Answer { started: false, session: "rc-a".into(), dir: None }));
        let calls = ssh.calls.lock().unwrap();
        assert_eq!(calls[0].0, "/usr/bin/ssh");
        assert_eq!(calls[0].1.last().unwrap(), "~/bin/pi-gate 'launch' 'a' '--dir' '.' '--prompt'");
        assert_eq!(calls[0].2.as_deref(), Some(&b"hello"[..]));
    }

    #[test]
    fn an_ssh_that_cannot_start_is_a_failure_that_says_so() {
        let ssh = FakeSsh { answer: Err("no such file".into()), calls: Mutex::new(Vec::new()) };
        assert_eq!(adopt(&ssh, "a", "b"), Outcome::Failed("ssh could not start: no such file".into()));
    }
}
