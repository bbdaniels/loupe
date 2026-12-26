//! The pure model and classifier for Claude Code processes, ported from
//! helpers/LoupeHUD/Services/ClaudeProcessClassifier.swift (everything above
//! "Live capture"). No I/O inside [`classify`]: the tests feed it fixture
//! process tables. The live gathering is [`super::snapshot::capture`].
//!
//! How the daemon lays processes out (observed 2026-10-05, CLI 2.1.289; the
//! terminal is WezTerm since 2026-11-07):
//!
//! ```text
//!   claude daemon run …                              the supervisor
//!     claude bg-pty-host --bg-pty-host …/spare/<x>.pty.sock … --bg-spare …
//!       claude bg-spare --bg-spare …/spare/<x>.claim.sock   the worker (REPL)
//!   wezterm-gui (a tab LoupeHUD spawned)
//!     zsh -l -c … → claude attach <short>                  an attach client
//! ```
//!
//! The daemon keeps one unclaimed spare warm (cwd = …/spare, no rv socket).
//! Claiming it hands it a session: the worker then holds
//! `/tmp/cc-daemon-<uid>/<hash>/rv/<short>.sock` open and moves its cwd into
//! the project. A pty-host outlives a daemon restart reparented to launchd
//! (ppid 1) and stays in the new daemon's roster, so ppid 1 alone is NOT a
//! sign of an orphan: on 2026-10-05 a process that looked orphaned that way
//! was a live 8-day monitoring job.
//!
//! Swift's dictionaries iterate in no fixed order; here they are `BTreeMap`s.
//! Where the Swift result depended on that order (which of two roster
//! entries naming the same pid wins, the order of ended jobs updated at the
//! same instant) the Rust result is the first by key.

use super::{is_hex_digit, json_int, json_str, last_path_component};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One row of `ps -axo pid=,ppid=,rss=,etime=,tty=,command=`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcRow {
    pub pid: i64,
    pub ppid: i64,
    pub rss_kb: i64,
    /// Seconds since the process started.
    pub elapsed: f64,
    pub tty: String,
    pub command: String,
}

/// What a process is, read off its command line alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeProcKind {
    Daemon,
    PtyHost,
    Worker,
    AttachClient(String),
    /// `claude remote-control`: the host that lets claude.ai and the phone
    /// app reach this Mac. Run by a KeepAlive launch agent with no terminal,
    /// so it is a service, never a session: flagging it as an orphan only got
    /// it closed and relaunched (Ben, 2026-10-30). Its `--print` session
    /// children sit under it and are skipped as part of it.
    RemoteControl,
    /// Any other `claude …` invocation: an interactive session in a terminal,
    /// `claude -p`, an MCP server, `claude agents`.
    Cli,
    NotClaude,
}

impl ClaudeProcKind {
    /// argv[0] must be `claude` or a path ending in `/claude` (or the
    /// versioned binary the daemon execs). That excludes Claude.app and its
    /// Electron helpers, whose paths contain "Claude" but are not the CLI.
    pub fn of(command: &str) -> Self {
        let parts: Vec<&str> = command.split(' ').filter(|p| !p.is_empty()).collect();
        let Some(argv0) = parts.first() else { return Self::NotClaude };
        let is_claude = *argv0 == "claude"
            || argv0.ends_with("/claude")
            || argv0.contains("/.local/share/claude/versions/");
        if !is_claude {
            return Self::NotClaude;
        }
        let sub = parts.get(1).copied().unwrap_or("");
        match sub {
            "daemon" => Self::Daemon,
            "bg-pty-host" => Self::PtyHost,
            "bg-spare" => Self::Worker,
            "remote-control" => Self::RemoteControl,
            "attach" => {
                if let Some(id) = parts.get(2) {
                    if id.chars().count() == 8 && id.chars().all(is_hex_digit) {
                        return Self::AttachClient(id.to_lowercase());
                    }
                }
                Self::Cli
            }
            _ => Self::Cli,
        }
    }
}

/// The whole process table, indexed for tree walks.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ProcessTable {
    /// By pid; a pid listed twice keeps its last row.
    pub rows: BTreeMap<i64, ProcRow>,
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

impl ProcessTable {
    pub fn new(rows: Vec<ProcRow>) -> Self {
        let mut m = BTreeMap::new();
        for r in rows {
            m.insert(r.pid, r);
        }
        Self { rows: m }
    }

    /// Parse `ps -axo pid=,ppid=,rss=,etime=,tty=,command=`. Five leading
    /// whitespace-separated fields, then the command with its spaces intact.
    /// A row whose pid, ppid or rss is not an integer, or with no command, is
    /// skipped; an etime that does not parse reads as 0.
    ///
    /// Swift splits on the Character "\n", and a "\r\n" pair is one Character
    /// there, so a CRLF line would not split in Swift; ps writes "\n" only.
    pub fn parse(ps_output: &str) -> Self {
        let mut out = Vec::new();
        for raw in ps_output.split('\n').filter(|l| !l.is_empty()) {
            let mut rest = raw;
            let mut fields: Vec<&str> = Vec::new();
            for _ in 0..5 {
                rest = rest.trim_start_matches(is_blank);
                let Some(sp) = rest.find(is_blank) else { break };
                fields.push(&rest[..sp]);
                rest = &rest[sp..];
            }
            let cmd = rest.trim_start_matches(is_blank);
            if fields.len() != 5 || cmd.is_empty() {
                continue;
            }
            let (Ok(pid), Ok(ppid), Ok(rss)) = (
                fields[0].parse::<i64>(),
                fields[1].parse::<i64>(),
                fields[2].parse::<i64>(),
            ) else {
                continue;
            };
            out.push(ProcRow {
                pid,
                ppid,
                rss_kb: rss,
                elapsed: Self::parse_etime(fields[3]).unwrap_or(0.0),
                tty: fields[4].to_string(),
                command: cmd.to_string(),
            });
        }
        Self::new(out)
    }

    /// `ps` etime: `[[dd-]hh:]mm:ss`. Empty pieces between colons are
    /// skipped, as Swift's `split` skips them ("1::2" reads as 1:02).
    pub fn parse_etime(s: &str) -> Option<f64> {
        let mut days = 0.0;
        let mut clock = s;
        if let Some(dash) = s.find('-') {
            days = s[..dash].parse::<f64>().ok()?;
            clock = &s[dash + 1..];
        }
        let parts: Vec<Option<f64>> = clock
            .split(':')
            .filter(|p| !p.is_empty())
            .map(|p| p.parse::<f64>().ok())
            .collect();
        if parts.is_empty() || parts.iter().any(Option::is_none) {
            return None;
        }
        let mut secs = 0.0;
        for p in parts {
            secs = secs * 60.0 + p.unwrap();
        }
        Some(days * 86400.0 + secs)
    }

    /// The direct children of `pid`, by pid.
    pub fn children(&self, pid: i64) -> Vec<&ProcRow> {
        self.rows.values().filter(|r| r.ppid == pid).collect()
    }

    /// `pid` and every descendant, breadth-first, each level's children by
    /// pid. Empty when `pid` is not in the table.
    ///
    /// Kept from Swift: a row that is its own parent (pid 0 on macOS) would
    /// make this walk endless; it is only ever asked about claude processes.
    pub fn subtree(&self, pid: i64) -> Vec<i64> {
        if !self.rows.contains_key(&pid) {
            return Vec::new();
        }
        let mut kids: HashMap<i64, Vec<i64>> = HashMap::new();
        for r in self.rows.values() {
            kids.entry(r.ppid).or_default().push(r.pid);
        }
        let mut out = vec![pid];
        let mut i = 0;
        while i < out.len() {
            let mut k = kids.get(&out[i]).cloned().unwrap_or_default();
            k.sort();
            out.extend(k);
            i += 1;
        }
        out
    }

    pub fn rss_kb(&self, pids: &[i64]) -> i64 {
        pids.iter().map(|p| self.rows.get(p).map_or(0, |r| r.rss_kb)).sum()
    }
}

/// What `lsof` says a worker holds: the rv socket names it (the session's
/// short id) and its cwd.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct OpenFileFacts {
    pub rv_short: BTreeMap<i64, String>,
    pub cwd: BTreeMap<i64, String>,
    pub holds_spare_claim: BTreeSet<i64>,
}

impl OpenFileFacts {
    /// Parse `lsof -nP -F pfn` output (`p<pid>`, `f<fd>`, `n<name>` lines).
    pub fn parse(lsof_output: &str) -> Self {
        let mut facts = Self::default();
        let mut pid: Option<i64> = None;
        let mut fd = String::new();
        for raw in lsof_output.split('\n').filter(|l| !l.is_empty()) {
            let mut chars = raw.chars();
            let Some(tag) = chars.next() else { continue };
            let value = chars.as_str();
            match tag {
                'p' => {
                    pid = value.parse().ok();
                    fd.clear();
                }
                'f' => fd = value.to_string(),
                'n' => {
                    let Some(p) = pid else { continue };
                    if fd == "cwd" {
                        facts.cwd.insert(p, value.to_string());
                    } else if let Some(short) = Self::rv_short_in(value) {
                        facts.rv_short.insert(p, short);
                    } else if value.contains("/spare/") && value.ends_with(".claim.sock") {
                        facts.holds_spare_claim.insert(p);
                    }
                }
                _ => continue,
            }
        }
        facts
    }

    /// `/tmp/cc-daemon-501/<hash>/rv/<short>.sock` → `<short>`.
    pub fn rv_short_in(path: &str) -> Option<String> {
        let r = path.find("/rv/")?;
        if !path.ends_with(".sock") {
            return None;
        }
        let after = &path[r + 4..];
        // "/rv/" cannot overlap ".sock", so `after` holds the whole suffix.
        let name = &after[..after.len() - ".sock".len()];
        if name.chars().count() == 8 && name.chars().all(is_hex_digit) {
            Some(name.to_lowercase())
        } else {
            None
        }
    }
}

/// One worker entry from `~/.claude/daemon/roster.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterWorker {
    pub short: String,
    /// The pty-host.
    pub pid: Option<i64>,
    /// The worker.
    pub repl_pid: Option<i64>,
    pub cwd: Option<String>,
    pub session_id: Option<String>,
}

/// `~/.claude/daemon/roster.json`: the daemon's own list of live workers.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DaemonRoster {
    pub supervisor_pid: Option<i64>,
    pub workers: BTreeMap<String, RosterWorker>,
}

impl DaemonRoster {
    /// Anything that is not a JSON object reads as an empty roster; a worker
    /// entry that is not an object keeps its short id with every field nil.
    pub fn parse(data: &[u8]) -> Self {
        let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(data) else {
            return Self::default();
        };
        let mut r = Self { supervisor_pid: root.get("supervisorPid").and_then(json_int), ..Self::default() };
        if let Some(Value::Object(workers)) = root.get("workers") {
            for (short, raw) in workers {
                let w = raw.as_object();
                let int = |k: &str| w.and_then(|w| w.get(k)).and_then(json_int);
                let string = |k: &str| w.and_then(|w| w.get(k)).and_then(json_str).map(str::to_string);
                r.workers.insert(
                    short.clone(),
                    RosterWorker {
                        short: short.clone(),
                        pid: int("pid"),
                        repl_pid: int("replPid"),
                        cwd: string("cwd"),
                        session_id: string("sessionId"),
                    },
                );
            }
        }
        r
    }
}

/// The fields of `~/.claude/jobs/<short>/state.json` the menu needs.
#[derive(Clone, Debug, PartialEq)]
pub struct JobRecord {
    pub short: String,
    pub name: String,
    pub state: String,
    pub detail: String,
    pub tempo: Option<String>,
    pub cwd: Option<String>,
    pub created_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub transcript_path: Option<String>,
    pub transcript_mtime: Option<f64>,
}

impl JobRecord {
    pub const ENDED_STATES: [&'static str; 12] = [
        "done", "completed", "complete", "success", "failed", "error", "errored", "crashed", "stopped",
        "killed", "cancelled", "canceled",
    ];

    pub fn is_ended(&self) -> bool {
        Self::ENDED_STATES.contains(&self.state.to_lowercase().as_str())
    }

    /// An ending the user did not ask for. A `stopped`/`done` job ended on
    /// purpose (a closed HUD window stops its session) and is not news.
    pub fn ended_badly(&self) -> bool {
        ["failed", "error", "errored", "crashed"].contains(&self.state.to_lowercase().as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerClass {
    /// A `claude attach <short>` client is open on it.
    Attached,
    /// A daemon session nobody is attached to, transcript written recently.
    BackgroundJob,
    /// The daemon's pre-started, unclaimed worker. Normal, never flagged.
    WarmSpare,
    /// An interactive `claude` in a terminal (not daemon-managed).
    Foreground,
    Orphan(String),
}

impl WorkerClass {
    pub fn is_orphan(&self) -> bool {
        matches!(self, Self::Orphan(_))
    }

    /// The class as Swift's `"\(cls)"` prints it in the report dump:
    /// `attached`, `backgroundJob`, `warmSpare`, `foreground`, or
    /// `orphan("<reason>")` with the reason escaped as a Swift string literal.
    pub fn swift_description(&self) -> String {
        match self {
            Self::Attached => "attached".into(),
            Self::BackgroundJob => "backgroundJob".into(),
            Self::WarmSpare => "warmSpare".into(),
            Self::Foreground => "foreground".into(),
            Self::Orphan(r) => format!("orphan({})", swift_debug_string(r)),
        }
    }
}

/// A string as Swift's `debugDescription` prints it: quoted, with `\`, `"`,
/// newline, carriage return, tab and NUL escaped. Other control characters
/// are printed as `\u{…}`.
fn swift_debug_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClassifiedWorker {
    /// The pty-host when there is one, else the worker / CLI process.
    pub root_pid: i64,
    pub worker_pid: Option<i64>,
    pub short: Option<String>,
    pub cls: WorkerClass,
    pub cwd: Option<String>,
    /// Seconds since the worker (else the root) started.
    pub age: f64,
    /// RSS of the root and all its descendants (worker, MCP servers, shells).
    pub rss_kb: i64,
    pub job: Option<JobRecord>,
    /// Every pid Close would signal, with the command it had when classified
    /// so a reused pid is never hit.
    pub kill_list: Vec<ProcRow>,
}

impl ClassifiedWorker {
    pub fn id(&self) -> i64 {
        self.root_pid
    }

    pub fn project(&self) -> String {
        match self.cwd.as_deref() {
            Some(c) if !c.is_empty() => last_path_component(c),
            _ => self.short.clone().unwrap_or_else(|| format!("pid {}", self.root_pid)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeProcessReport {
    pub workers: Vec<ClassifiedWorker>,
    /// Jobs whose record ended badly (crashed/failed) recently and that have
    /// no live worker: shown as ended, never as something to close.
    pub recently_ended: Vec<JobRecord>,
    pub total_rss_kb: i64,
    pub process_count: usize,
    /// When the scan ran, seconds since 1970 (Swift's default is
    /// `Date.distantPast`; every report made here sets it).
    pub scanned_at: f64,
}

impl ClaudeProcessReport {
    fn with(&self, f: impl Fn(&WorkerClass) -> bool) -> Vec<&ClassifiedWorker> {
        self.workers.iter().filter(|w| f(&w.cls)).collect()
    }
    pub fn background_jobs(&self) -> Vec<&ClassifiedWorker> {
        self.with(|c| *c == WorkerClass::BackgroundJob)
    }
    pub fn orphans(&self) -> Vec<&ClassifiedWorker> {
        self.with(WorkerClass::is_orphan)
    }
    pub fn attached(&self) -> Vec<&ClassifiedWorker> {
        self.with(|c| *c == WorkerClass::Attached)
    }
    pub fn warm_spares(&self) -> Vec<&ClassifiedWorker> {
        self.with(|c| *c == WorkerClass::WarmSpare)
    }
}

/// A background job whose transcript has not moved for this long is
/// flagged. Flagged, never closed: Close is always a confirmed click.
pub const STALE_TRANSCRIPT_AGE: f64 = 24.0 * 3600.0;
/// How long a crashed/failed job stays visible as "ended".
pub const ENDED_VISIBLE_FOR: f64 = 24.0 * 3600.0;

/// Classify every Claude Code process tree in `table`.
///
/// - `jobs`: state records by short id; must include every short that the
///   table's workers resolve to (the capture reads exactly those) and, for
///   `recently_ended`, any recently updated job.
/// - `daemon_pid`: the live supervisor's pid when known.
pub fn classify(
    table: &ProcessTable,
    files: &OpenFileFacts,
    roster: &DaemonRoster,
    jobs: &BTreeMap<String, JobRecord>,
    daemon_pid: Option<i64>,
    now: f64,
) -> ClaudeProcessReport {
    let mut report = ClaudeProcessReport {
        workers: Vec::new(),
        recently_ended: Vec::new(),
        total_rss_kb: 0,
        process_count: 0,
        scanned_at: now,
    };

    let mut kind: BTreeMap<i64, ClaudeProcKind> = BTreeMap::new();
    let mut attached_shorts: BTreeSet<String> = BTreeSet::new();
    for r in table.rows.values() {
        let k = ClaudeProcKind::of(&r.command);
        if k == ClaudeProcKind::NotClaude {
            continue;
        }
        if let ClaudeProcKind::AttachClient(s) = &k {
            attached_shorts.insert(s.clone());
        }
        kind.insert(r.pid, k);
    }

    // Footer total: every claude process plus everything below one (MCP
    // servers, tool shells), each pid counted once.
    let mut counted: BTreeSet<i64> = BTreeSet::new();
    for pid in kind.keys() {
        counted.extend(table.subtree(*pid));
    }
    report.process_count = counted.len();
    report.total_rss_kb = table.rss_kb(&counted.iter().copied().collect::<Vec<_>>());

    // Swift's `uniquingKeysWith: { a, _ in a }` keeps the first entry in
    // dictionary order; here the first by short id.
    let mut roster_by_repl: BTreeMap<i64, &RosterWorker> = BTreeMap::new();
    let mut roster_by_host: BTreeMap<i64, &RosterWorker> = BTreeMap::new();
    for w in roster.workers.values() {
        if let Some(p) = w.repl_pid {
            roster_by_repl.entry(p).or_insert(w);
        }
        if let Some(p) = w.pid {
            roster_by_host.entry(p).or_insert(w);
        }
    }
    let live_daemon = daemon_pid.or(roster.supervisor_pid);
    let kind_of = |pid: i64| kind.get(&pid);

    // Units: each pty-host with its worker; a worker with no pty-host
    // parent stands alone.
    let mut units: Vec<(&ProcRow, Option<&ProcRow>)> = Vec::new();
    for r in table.rows.values() {
        if kind_of(r.pid) == Some(&ClaudeProcKind::PtyHost) {
            let worker = table
                .children(r.pid)
                .into_iter()
                .find(|c| kind_of(c.pid) == Some(&ClaudeProcKind::Worker));
            units.push((r, worker));
        }
    }
    for r in table.rows.values() {
        if kind_of(r.pid) == Some(&ClaudeProcKind::Worker) {
            if let Some(p) = table.rows.get(&r.ppid) {
                if kind_of(p.pid) == Some(&ClaudeProcKind::PtyHost) {
                    continue;
                }
            }
            units.push((r, Some(r)));
        }
    }

    for (root, w) in units {
        let short: Option<String> = w
            .and_then(|w| files.rv_short.get(&w.pid).cloned())
            .or_else(|| w.and_then(|w| roster_by_repl.get(&w.pid).map(|e| e.short.clone())))
            .or_else(|| roster_by_host.get(&root.pid).map(|e| e.short.clone()));
        let job = short.as_ref().and_then(|s| jobs.get(s));
        let roster_entry = short.as_ref().and_then(|s| roster.workers.get(s));
        let cwd = job
            .and_then(|j| j.cwd.clone())
            .or_else(|| roster_entry.and_then(|e| e.cwd.clone()))
            .or_else(|| w.and_then(|w| files.cwd.get(&w.pid).cloned()));
        let pids = table.subtree(root.pid);
        let cls = if let Some(short) = &short {
            let stale_mtime = job.and_then(|j| j.transcript_mtime).filter(|m| now - m > STALE_TRANSCRIPT_AGE);
            if attached_shorts.contains(short) {
                WorkerClass::Attached
            } else if job.is_none() {
                WorkerClass::Orphan("daemon worker with no job record".into())
            } else if let Some(m) = stale_mtime {
                WorkerClass::Orphan(format!("no transcript activity for {}", age_string(now - m)))
            } else if job.and_then(|j| j.transcript_mtime).is_none()
                && w.map_or(root.elapsed, |w| w.elapsed) > STALE_TRANSCRIPT_AGE
            {
                WorkerClass::Orphan("no transcript found".into())
            } else {
                WorkerClass::BackgroundJob
            }
        } else if w.is_none() {
            if root.ppid == 1 {
                WorkerClass::Orphan("pty host with no worker".into())
            } else {
                WorkerClass::WarmSpare
            }
        } else {
            // Unclaimed spare. The live daemon's own spare is normal; one
            // left by a dead daemon (host reparented to launchd, or under
            // some other supervisor) is not.
            let under_live_daemon = live_daemon.map_or(root.ppid != 1, |d| root.ppid == d);
            if under_live_daemon {
                WorkerClass::WarmSpare
            } else {
                WorkerClass::Orphan("spare left by a previous daemon".into())
            }
        };
        report.workers.push(ClassifiedWorker {
            root_pid: root.pid,
            worker_pid: w.map(|w| w.pid),
            short,
            cls,
            cwd,
            age: w.unwrap_or(root).elapsed,
            rss_kb: table.rss_kb(&pids),
            job: job.cloned(),
            kill_list: pids.iter().filter_map(|p| table.rows.get(p).cloned()).collect(),
        });
    }

    // Interactive CLIs. Only one whose terminal is gone (no tty, parent
    // is launchd) is flagged. Children of another claude (MCP servers,
    // subagents) are part of that claude, not sessions.
    for r in table.rows.values() {
        if kind_of(r.pid) != Some(&ClaudeProcKind::Cli) {
            continue;
        }
        if kind_of(r.ppid).is_some() {
            continue;
        }
        if !looks_interactive(&r.command) {
            continue;
        }
        let pids = table.subtree(r.pid);
        let orphaned = r.ppid == 1 && (r.tty == "??" || r.tty.is_empty());
        report.workers.push(ClassifiedWorker {
            root_pid: r.pid,
            worker_pid: Some(r.pid),
            short: None,
            cls: if orphaned { WorkerClass::Orphan("terminal gone".into()) } else { WorkerClass::Foreground },
            cwd: files.cwd.get(&r.pid).cloned(),
            age: r.elapsed,
            rss_kb: table.rss_kb(&pids),
            job: None,
            kill_list: pids.iter().filter_map(|p| table.rows.get(p).cloned()).collect(),
        });
    }

    let live: BTreeSet<&str> = report.workers.iter().filter_map(|w| w.short.as_deref()).collect();
    let mut ended: Vec<JobRecord> = jobs
        .values()
        .filter(|j| !live.contains(j.short.as_str()) && j.ended_badly())
        .filter(|j| j.updated_at.or(j.created_at).is_some_and(|d| now - d < ENDED_VISIBLE_FOR))
        .cloned()
        .collect();
    // Newest first; a missing date sorts as the distant past.
    ended.sort_by(|a, b| {
        let key = |j: &JobRecord| j.updated_at.unwrap_or(f64::NEG_INFINITY);
        key(b).partial_cmp(&key(a)).unwrap_or(std::cmp::Ordering::Equal)
    });
    report.recently_ended = ended;

    // Swift compares the lowercased names as Swift strings (by Unicode
    // canonical ordering); here by scalar value. The two agree on ASCII.
    report.workers.sort_by(|a, b| {
        let (pa, pb) = (a.project().to_lowercase(), b.project().to_lowercase());
        pa.cmp(&pb).then(a.root_pid.cmp(&b.root_pid))
    });
    report
}

/// `claude`, `claude --resume …`, `claude "prompt"`: a session someone
/// typed into a terminal. Excludes one-shot and tooling subcommands.
pub fn looks_interactive(command: &str) -> bool {
    let parts: Vec<&str> = command.split(' ').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    if parts.contains(&"-p") || parts.contains(&"--print") {
        return false;
    }
    const TOOLING: [&str; 15] = [
        "mcp", "agents", "logs", "stop", "kill", "rm", "respawn", "doctor", "config", "update", "install",
        "setup-token", "plugin", "--version", "-v",
    ];
    !(parts.len() > 1 && TOOLING.contains(&parts[1]))
}

/// 45s, 12m, 3h, "2d 4h" or 2d. Fractions are cut, not rounded, and a
/// negative age reads 0s.
pub fn age_string(t: f64) -> String {
    let s = (t as i64).max(0);
    if s < 60 {
        return format!("{s}s");
    }
    if s < 3600 {
        return format!("{}m", s / 60);
    }
    if s < 86400 {
        return format!("{}h", s / 3600);
    }
    let (d, h) = (s / 86400, (s % 86400) / 3600);
    if h > 0 { format!("{d}d {h}h") } else { format!("{d}d") }
}

/// "%.0f MB", or "%.1f GB" from 1024 MB.
pub fn memory_string(kb: i64) -> String {
    let mb = kb as f64 / 1024.0;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{mb:.0} MB") }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Ported from helpers/HelpersTests/ClaudeProcessClassifierTests.swift,
    //! one test per Swift test, same fixtures and expected values.
    //!
    //! Fixture process tables modeled on the live machine of 2026-10-05:
    //! three attached HUD sessions, one unattended background job
    //! (usopen-bot, pty-host reparented to launchd after a daemon restart),
    //! the daemon's warm spare, a foreground `claude --resume` in a
    //! terminal, and Claude.app.
    use super::*;

    pub const NOW: f64 = 1_791_230_000.0;
    const RV: &str = "/tmp/cc-daemon-501/a31416c7/rv";
    const SPARE: &str = "/tmp/cc-daemon-501/a31416c7/spare";

    fn host(x: &str) -> String {
        format!(
            "claude bg-pty-host --bg-pty-host {SPARE}/{x}.pty.sock 200 50 -- /Users/u/.local/share/claude/versions/2.1.289 --bg-spare {SPARE}/{x}.claim.sock"
        )
    }
    fn worker(x: &str) -> String {
        format!("claude bg-spare --bg-spare {SPARE}/{x}.claim.sock")
    }

    /// pid ppid rssKB etime tty command
    pub fn base_ps() -> String {
        [
            "  2784     1 101936 02-22:01:45 ??       /Applications/ClaudeHUD.app/Contents/MacOS/ClaudeHUD".to_string(),
            " 13178     1  71904       14:05 ??       /Applications/Claude.app/Contents/MacOS/Claude".into(),
            " 13222 13178  96320       13:59 ??       /Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer) --type=renderer".into(),
            " 15674     1  64976 01-18:26:35 ??       /Users/u/.local/bin/claude daemon run --json-path /Users/u/.claude/daemon.json".into(),
            format!(" 12116     1   7024 08-01:58:21 ??       {}", host("046f7425")),
            format!(" 12124 12116 194896 08-01:58:21 ttys020  {}", worker("046f7425")),
            " 12200 12124  40000 08-01:58:00 ttys020  node /Users/u/mcp/server.js".into(),
            format!(" 93964     1   8112 04-01:42:02 ??       {}", host("d2b6b617")),
            format!(" 93979 93964 359664 04-01:42:02 ttys004  {}", worker("d2b6b617")),
            " 99917     1  24224 04-01:26:29 ??       /Applications/Ghostty.app/Contents/MacOS/ghostty --quit-after-last-window-closed --title=dissertation --command=/tmp/claude-resume-A9B84090.sh".into(),
            " 99918 99917   2416 04-01:26:28 ttys004  /usr/bin/login -flp u /bin/bash --noprofile --norc -c exec -l /tmp/claude-resume-A9B84090.sh".into(),
            " 99919 99918    528 04-01:26:28 ttys004  /bin/zsh /tmp/claude-resume-A9B84090.sh".into(),
            " 99975 99919  37120 04-01:26:26 ttys004  claude attach 06b55469".into(),
            format!(" 18569 15674  32896       03:19 ??       {}", host("d95a5023")),
            format!(" 18574 18569  28800       03:19 ttys030  {}", worker("d95a5023")),
            " 73897 73896   1000 01-06:29:30 ttys012  -/bin/zsh".into(),
            " 73915 73897 257456 01-06:29:28 ttys012  claude --resume ff7e9168-ec7b-454a-bbcd-6b9766271ad8 --remote-control qutub".into(),
            " 73950 73915  30000 01-06:29:00 ttys012  claude mcp serve".into(),
        ]
        .join("\n")
    }

    fn base_lsof() -> String {
        [
            "p12124".to_string(),
            "fcwd".into(),
            "n/Users/u/Projects/sportspredict".into(),
            "f8".into(),
            format!("n{RV}/84dd1631.sock"),
            "p93979".into(),
            "fcwd".into(),
            "n/Users/u/Projects/dissertation".into(),
            "f9".into(),
            format!("n{RV}/06b55469.sock"),
            "p18574".into(),
            "fcwd".into(),
            format!("n/private{SPARE}"),
            "f6".into(),
            format!("n{SPARE}/d95a5023.claim.sock"),
            "p73915".into(),
            "fcwd".into(),
            "n/Users/u/Projects/qutub-india".into(),
        ]
        .join("\n")
    }

    fn rw(short: &str, pid: i64, repl: i64, cwd: &str, sid: &str) -> RosterWorker {
        RosterWorker {
            short: short.into(),
            pid: Some(pid),
            repl_pid: Some(repl),
            cwd: Some(cwd.into()),
            session_id: Some(sid.into()),
        }
    }

    fn roster() -> DaemonRoster {
        DaemonRoster {
            supervisor_pid: Some(15674),
            workers: BTreeMap::from([
                ("84dd1631".into(), rw("84dd1631", 12116, 12124, "/Users/u/Projects/usopen-bot", "84dd1631-e7a9")),
                ("06b55469".into(), rw("06b55469", 93964, 93979, "/Users/u/Projects/dissertation", "06b55469-dd62")),
            ]),
        }
    }

    struct Job<'a> {
        short: &'a str,
        cwd: &'a str,
        state: &'a str,
        tempo: Option<&'a str>,
        transcript_age: Option<f64>,
        updated_ago: f64,
    }

    impl<'a> Job<'a> {
        fn new(short: &'a str, cwd: &'a str, transcript_age: Option<f64>) -> Self {
            Self { short, cwd, state: "working", tempo: Some("idle"), transcript_age, updated_ago: 60.0 }
        }
        fn build(self) -> JobRecord {
            JobRecord {
                short: self.short.into(),
                name: format!("{} job", self.short),
                state: self.state.into(),
                detail: "Checking the latest tick".into(),
                tempo: self.tempo.map(Into::into),
                cwd: Some(self.cwd.into()),
                created_at: Some(NOW - 8.0 * 86400.0),
                updated_at: Some(NOW - self.updated_ago),
                transcript_path: Some(format!("/x/{}.jsonl", self.short)),
                transcript_mtime: self.transcript_age.map(|a| NOW - a),
            }
        }
    }

    fn base_jobs() -> BTreeMap<String, JobRecord> {
        BTreeMap::from([
            ("84dd1631".into(), Job::new("84dd1631", "/Users/u/Projects/usopen-bot", Some(26.0 * 60.0)).build()),
            (
                "06b55469".into(),
                Job { tempo: Some("active"), ..Job::new("06b55469", "/Users/u/Projects/dissertation", Some(30.0)) }
                    .build(),
            ),
        ])
    }

    #[derive(Default)]
    pub struct Classify {
        ps: Option<String>,
        lsof: Option<String>,
        roster: Option<DaemonRoster>,
        jobs: Option<BTreeMap<String, JobRecord>>,
        /// `None` means the fixture's 15674; `Some(None)` an unknown daemon.
        daemon_pid: Option<Option<i64>>,
    }

    impl Classify {
        pub fn run(self) -> ClaudeProcessReport {
            classify(
                &ProcessTable::parse(&self.ps.unwrap_or_else(base_ps)),
                &OpenFileFacts::parse(&self.lsof.unwrap_or_else(base_lsof)),
                &self.roster.unwrap_or_else(roster),
                &self.jobs.unwrap_or_else(base_jobs),
                self.daemon_pid.unwrap_or(Some(15674)),
                NOW,
            )
        }
    }

    fn unit(r: &ClaudeProcessReport, root: i64) -> Option<&ClassifiedWorker> {
        r.workers.iter().find(|w| w.root_pid == root)
    }

    // The live layout

    #[test]
    fn the_live_layout_is_classified_as_it_was_on_the_machine() {
        let r = Classify::default().run();
        assert_eq!(unit(&r, 93964).unwrap().cls, WorkerClass::Attached);
        assert_eq!(unit(&r, 93964).unwrap().short.as_deref(), Some("06b55469"));

        let bg = unit(&r, 12116).unwrap();
        // An unattended job with a fresh transcript is a job, not an orphan,
        // even with its host reparented to launchd.
        assert_eq!(bg.cls, WorkerClass::BackgroundJob);
        assert_eq!(bg.short.as_deref(), Some("84dd1631"));
        // The job's own cwd names the project, not the worker's current directory.
        assert_eq!(bg.project(), "usopen-bot");
        assert_eq!(bg.worker_pid, Some(12124));
        // Memory covers the whole subtree, MCP servers included.
        assert_eq!(bg.rss_kb, 7024 + 194896 + 40000);
        assert_eq!(bg.kill_list.iter().map(|p| p.pid).collect::<Vec<_>>(), [12116, 12124, 12200]);
        let eight_days = 8.0 * 86400.0 + 7101.0; // 08-01:58:21
        assert!((bg.age - eight_days).abs() <= 0.5);

        // The daemon's own spare is never flagged.
        assert_eq!(unit(&r, 18569).unwrap().cls, WorkerClass::WarmSpare);
        assert_eq!(unit(&r, 73915).unwrap().cls, WorkerClass::Foreground);
        // A claude child of a claude (MCP server) is not a session.
        assert!(unit(&r, 73950).is_none());
        assert!(r.orphans().is_empty());
        assert_eq!(
            r.background_jobs().iter().map(|w| w.short.clone()).collect::<Vec<_>>(),
            [Some("84dd1631".to_string())]
        );
        // Claude.app is not the CLI.
        assert!(unit(&r, 13178).is_none());
    }

    #[test]
    fn the_total_counts_the_claude_cli_and_its_descendants_only() {
        let r = Classify::default().run();
        // daemon, 3 hosts, 3 workers, MCP node child, attach client,
        // foreground claude and its claude mcp child.
        assert_eq!(r.process_count, 11);
        let parts: [i64; 11] = [64976, 7024, 194896, 40000, 8112, 359664, 37120, 32896, 28800, 257456, 30000];
        assert_eq!(r.total_rss_kb, parts.iter().sum::<i64>());
    }

    // Orphans

    #[test]
    fn a_background_job_with_a_stale_transcript_is_an_orphan() {
        let mut jobs = base_jobs();
        jobs.insert(
            "84dd1631".into(),
            Job::new("84dd1631", "/Users/u/Projects/usopen-bot", Some(30.0 * 3600.0)).build(),
        );
        let r = Classify { jobs: Some(jobs), ..Default::default() }.run();
        match &unit(&r, 12116).unwrap().cls {
            WorkerClass::Orphan(reason) => assert!(reason.contains("1d 6h"), "{reason}"),
            other => panic!("expected orphan, got {other:?}"),
        }
    }

    #[test]
    fn an_attached_session_with_an_old_transcript_stays_attached() {
        let mut jobs = base_jobs();
        jobs.insert(
            "06b55469".into(),
            Job::new("06b55469", "/Users/u/Projects/dissertation", Some(5.0 * 86400.0)).build(),
        );
        let r = Classify { jobs: Some(jobs), ..Default::default() }.run();
        assert_eq!(unit(&r, 93964).unwrap().cls, WorkerClass::Attached);
    }

    #[test]
    fn a_daemon_worker_without_a_job_record_is_an_orphan() {
        let mut jobs = base_jobs();
        jobs.remove("84dd1631");
        let r = Classify { jobs: Some(jobs), ..Default::default() }.run();
        assert_eq!(unit(&r, 12116).unwrap().cls, WorkerClass::Orphan("daemon worker with no job record".into()));
    }

    #[test]
    fn a_spare_left_by_a_dead_daemon_is_an_orphan() {
        let ps = format!(
            "{}\n 50000     1   9000 2-00:00:00 ??       {}\n 50001 50000  90000 2-00:00:00 ttys040  {}",
            base_ps(),
            host("aaaa0000"),
            worker("aaaa0000")
        );
        let r = Classify { ps: Some(ps), ..Default::default() }.run();
        assert_eq!(unit(&r, 50000).unwrap().cls, WorkerClass::Orphan("spare left by a previous daemon".into()));
        assert_eq!(unit(&r, 18569).unwrap().cls, WorkerClass::WarmSpare);
        assert_eq!(r.orphans().len(), 1);
    }

    #[test]
    fn an_unknown_daemon_pid_does_not_flag_a_spare_under_a_parent() {
        let r = Classify {
            roster: Some(DaemonRoster { supervisor_pid: None, workers: roster().workers }),
            daemon_pid: Some(None),
            ..Default::default()
        }
        .run();
        assert_eq!(unit(&r, 18569).unwrap().cls, WorkerClass::WarmSpare);
    }

    #[test]
    fn the_short_id_comes_from_the_roster_when_lsof_is_empty() {
        let r = Classify { lsof: Some(String::new()), ..Default::default() }.run();
        assert_eq!(unit(&r, 12116).unwrap().short.as_deref(), Some("84dd1631"));
        assert_eq!(unit(&r, 12116).unwrap().cls, WorkerClass::BackgroundJob);
        assert_eq!(unit(&r, 93964).unwrap().cls, WorkerClass::Attached);
    }

    #[test]
    fn a_foreground_session_whose_terminal_is_gone_is_an_orphan() {
        let ps = format!("{}\n 60000     1 120000 3-00:00:00 ??       claude --resume abc", base_ps());
        let r = Classify { ps: Some(ps), ..Default::default() }.run();
        assert_eq!(unit(&r, 60000).unwrap().cls, WorkerClass::Orphan("terminal gone".into()));
    }

    #[test]
    fn print_mode_and_tooling_are_not_sessions() {
        let ps = format!(
            "{}\n 61000  2784  50000       00:05 ??       claude -p --model haiku summarize\n 61001 61000 1000 00:01 ?? claude agents",
            base_ps()
        );
        let r = Classify { ps: Some(ps), ..Default::default() }.run();
        assert!(unit(&r, 61000).is_none());
        assert!(unit(&r, 61001).is_none());
    }

    #[test]
    fn the_remote_control_host_is_a_service_not_an_orphan() {
        let ps = format!(
            "{}\n 62000     1  90000 7-00:00:00 ??       /Users/u/.local/bin/claude remote-control --name Mac --capacity 8\n 62001 62000 200000    00:19 ??       /Users/u/.local/share/claude/versions/2.1.314 --print --sdk-url https://api.anthropic.com/v1/code/sessions/x",
            base_ps()
        );
        let r = Classify { ps: Some(ps), ..Default::default() }.run();
        assert!(unit(&r, 62000).is_none());
        assert!(unit(&r, 62001).is_none());
        assert_eq!(r.orphans().len(), 0);
        assert_eq!(ClaudeProcKind::of("claude remote-control --name Mac"), ClaudeProcKind::RemoteControl);
    }

    // Ended jobs are never orphans

    #[test]
    fn a_crashed_job_with_no_worker_is_ended_not_an_orphan() {
        // The usopen-bot worker is gone (terminated), its record says failed.
        let ps = base_ps()
            .split('\n')
            .filter(|l| !l.contains("12116") && !l.contains("12124") && !l.contains(" 12200 "))
            .collect::<Vec<_>>()
            .join("\n");
        let mut jobs = base_jobs();
        jobs.insert(
            "84dd1631".into(),
            Job {
                state: "failed",
                updated_ago: 600.0,
                ..Job::new("84dd1631", "/Users/u/Projects/usopen-bot", Some(600.0))
            }
            .build(),
        );
        jobs.insert(
            "aaaa1111".into(),
            Job { state: "stopped", updated_ago: 600.0, ..Job::new("aaaa1111", "/Users/u/Projects/x", Some(600.0)) }
                .build(),
        );
        jobs.insert(
            "bbbb2222".into(),
            Job {
                state: "crashed",
                updated_ago: 3.0 * 86400.0,
                ..Job::new("bbbb2222", "/Users/u/Projects/y", Some(3.0 * 86400.0))
            }
            .build(),
        );
        let r = Classify { ps: Some(ps), jobs: Some(jobs), ..Default::default() }.run();
        assert!(r.orphans().is_empty());
        assert!(r.background_jobs().is_empty());
        // Failed recently: shown ended; stopped on purpose: hidden; crashed days ago: hidden.
        assert_eq!(r.recently_ended.iter().map(|j| j.short.as_str()).collect::<Vec<_>>(), ["84dd1631"]);
    }

    // Parsers

    #[test]
    fn etime_reads_minutes_hours_and_days() {
        assert_eq!(ProcessTable::parse_etime("03:19"), Some(199.0));
        assert_eq!(ProcessTable::parse_etime("01:06:21"), Some(3981.0));
        assert_eq!(ProcessTable::parse_etime("08-01:58:21"), Some(8.0 * 86400.0 + 7101.0));
        assert_eq!(ProcessTable::parse_etime("x"), None);
    }

    #[test]
    fn command_kinds_are_read_off_argv() {
        assert_eq!(ClaudeProcKind::of("claude attach 8cdd9a8d"), ClaudeProcKind::AttachClient("8cdd9a8d".into()));
        assert_eq!(
            ClaudeProcKind::of("/Users/u/.local/bin/claude attach 8CDD9A8D"),
            ClaudeProcKind::AttachClient("8cdd9a8d".into())
        );
        assert_eq!(ClaudeProcKind::of("/bin/zsh -c claude attach 8cdd9a8d"), ClaudeProcKind::NotClaude);
        assert_eq!(ClaudeProcKind::of("/Applications/Claude.app/Contents/MacOS/Claude"), ClaudeProcKind::NotClaude);
        assert_eq!(ClaudeProcKind::of(&worker("x")), ClaudeProcKind::Worker);
        assert_eq!(ClaudeProcKind::of(&host("x")), ClaudeProcKind::PtyHost);
    }

    #[test]
    fn the_roster_parses_its_supervisor_and_workers() {
        let json = r#"{"proto":1,"supervisorPid":15674,"workers":{"84dd1631":{"pid":12116,"replPid":12124,"cwd":"/p/usopen-bot","sessionId":"84dd"}}}"#;
        let r = DaemonRoster::parse(json.as_bytes());
        assert_eq!(r.supervisor_pid, Some(15674));
        assert_eq!(r.workers.get("84dd1631"), Some(&rw("84dd1631", 12116, 12124, "/p/usopen-bot", "84dd")));
    }

    // Beyond the Swift tests: the Swift-only details this port keeps.

    #[test]
    fn the_dump_prints_an_orphan_class_as_swift_does() {
        assert_eq!(WorkerClass::Orphan("terminal gone".into()).swift_description(), r#"orphan("terminal gone")"#);
        assert_eq!(WorkerClass::BackgroundJob.swift_description(), "backgroundJob");
    }

    #[test]
    fn ages_and_memory_read_as_the_menu_shows_them() {
        assert_eq!(age_string(45.9), "45s");
        assert_eq!(age_string(-3.0), "0s");
        assert_eq!(age_string(12.0 * 60.0), "12m");
        assert_eq!(age_string(3.0 * 3600.0), "3h");
        assert_eq!(age_string(2.0 * 86400.0 + 4.0 * 3600.0), "2d 4h");
        assert_eq!(age_string(2.0 * 86400.0), "2d");
        assert_eq!(memory_string(512 * 1024), "512 MB");
        assert_eq!(memory_string(1024 * 1024), "1.0 GB");
    }
}
