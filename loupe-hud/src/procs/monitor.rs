//! Closing an orphan, ported from
//! helpers/LoupeHUD/Services/ClaudeProcessMonitor.swift.
//!
//! The menu scans only when it opens ([`scan`]; one ps, one lsof and a few
//! small JSON reads, about 0.1 s); nothing else reads a scan, so there is no
//! timer. It NEVER closes anything by itself. Close is [`close`], reached
//! only from a confirmed menu click: on 2026-10-05 a process that looked
//! orphaned was a live 8-day monitoring job.
//!
//! Swift's `close` is async on the main actor; this one blocks the thread
//! that calls it (up to about 12 s), so the app shell calls it off the main
//! thread. Swift logs "Closing orphan …" and a nonzero `claude stop` exit to
//! os.Logger (subsystem com.bbdaniels.loupe.hud, category
//! ClaudeProcessMonitor); [`close`] returns those lines instead, for the
//! shell's logger, which is not part of this slice.

use super::classifier::{ClassifiedWorker, ClaudeProcessReport, ProcRow, ProcessTable};
use super::snapshot::{self, run};
use std::process::{Command, Stdio};

/// What closing reaches on the machine.
pub trait ProcessControl {
    /// The process table now (`ps`).
    fn process_table(&self) -> ProcessTable;
    /// `kill(pid, sig)`.
    fn signal(&self, pid: i64, sig: i32);
    /// `claude stop <short>`, run to its end: its exit status and output.
    fn claude_stop(&self, short: &str) -> (i32, String);
    /// The current time, seconds since 1970.
    fn now(&self) -> f64;
    fn sleep(&self, secs: f64);
}

/// One scan for the menu, on the menu's click.
pub fn scan() -> ClaudeProcessReport {
    snapshot::capture_live()
}

/// Rows of `list` still running the same command.
pub fn survivors(now: &ProcessTable, list: &[ProcRow]) -> Vec<ProcRow> {
    list.iter().filter(|p| now.rows.get(&p.pid).map(|r| &r.command) == Some(&p.command)).cloned().collect()
}

fn signal_survivors(ctl: &dyn ProcessControl, list: &[ProcRow], sig: i32) {
    for p in survivors(&ctl.process_table(), list) {
        ctl.signal(p.pid, sig);
    }
}

/// True once nothing of `list` is left, polling every 250 ms for up to
/// `seconds`.
pub fn wait_gone(ctl: &dyn ProcessControl, list: &[ProcRow], seconds: f64) -> bool {
    let deadline = ctl.now() + seconds;
    while ctl.now() < deadline {
        if survivors(&ctl.process_table(), list).is_empty() {
            return true;
        }
        ctl.sleep(0.25);
    }
    survivors(&ctl.process_table(), list).is_empty()
}

/// Close one orphan, after the user confirmed it; anything else is left
/// alone. Returns the notices Swift logs.
///
/// A daemon session (it has a short id) is first asked to stop through the
/// CLI's own verb, `claude stop <id>`, so the daemon records it as stopped
/// rather than crashed and it stays resumable. Whatever is still running 5 s
/// later, and every process of an orphan with no session, gets SIGTERM,
/// then SIGKILL after another 5 s, then a last 2 s wait. Each signal is sent
/// only to a pid whose command line still matches the one recorded at scan
/// time, so a recycled pid is never hit.
pub fn close(ctl: &dyn ProcessControl, w: &ClassifiedWorker) -> Vec<String> {
    let mut log = Vec::new();
    if !w.cls.is_orphan() {
        return log;
    }
    log.push(format!(
        "Closing orphan {} root={} short={}",
        w.project(),
        w.root_pid,
        w.short.as_deref().unwrap_or("-")
    ));
    let list = &w.kill_list;
    if let Some(short) = &w.short {
        let (code, _) = ctl.claude_stop(short);
        if code != 0 {
            log.push(format!("claude stop {short} exited {code}"));
        }
        if wait_gone(ctl, list, 5.0) {
            return log;
        }
    }
    signal_survivors(ctl, list, libc::SIGTERM);
    if !wait_gone(ctl, list, 5.0) {
        signal_survivors(ctl, list, libc::SIGKILL);
        let _ = wait_gone(ctl, list, 2.0);
    }
    log
}

/// Where `claude` is, as `AgentsService.resolveClaude` looks: the first
/// executable of `~/.local/bin/claude`, `/usr/local/bin/claude`,
/// `/opt/homebrew/bin/claude`, `~/.npm-global/bin/claude` and
/// `~/.claude/local/claude`, else the bare name `claude`.
pub fn resolve_claude(home: &str, is_executable: impl Fn(&str) -> bool) -> String {
    let paths = [
        format!("{home}/.local/bin/claude"),
        "/usr/local/bin/claude".to_string(),
        "/opt/homebrew/bin/claude".to_string(),
        format!("{home}/.npm-global/bin/claude"),
        format!("{home}/.claude/local/claude"),
    ];
    paths.into_iter().find(|p| is_executable(p)).unwrap_or_else(|| "claude".into())
}

/// `FileManager.isExecutableFile(atPath:)`: `access(path, X_OK) == 0`. A
/// searchable folder passes too, as it does in Foundation, so a folder at a
/// candidate path is chosen and its launch fails, as in Swift.
pub fn is_executable_file(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else { return false };
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// The exit status as Foundation's `terminationStatus` gives it: the exit
/// code, or the signal number for a process killed by a signal.
pub fn termination_status(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal()).unwrap_or(-1)
}

/// `AgentsService.runCapture`: runs a program to its end with stdout and
/// stderr on one pipe, so the two interleave as written, and gives its exit
/// status and the first 20 000 bytes of output ("" when they are not UTF-8;
/// -1 and "launch failed: …" when it cannot start). stdin is inherited.
pub fn run_capture(program: &str, args: &[&str]) -> (i32, String) {
    run_capture_in(program, args, None)
}

/// `run_capture` in `cwd` when one is given (`runCapture`'s
/// `currentDirectoryURL`, which the terminal module's verbs set).
pub fn run_capture_in(program: &str, args: &[&str], cwd: Option<&str>) -> (i32, String) {
    let launched = std::io::pipe().and_then(|(mut reader, writer)| {
        let mut cmd = Command::new(program);
        cmd.args(args).stdin(Stdio::inherit()).stdout(writer.try_clone()?).stderr(writer);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let child = cmd.spawn()?;
        // The Command holds the pipe's write ends; drop it so the read ends
        // when the child closes its own.
        drop(cmd);
        let mut bytes = Vec::new();
        let _ = std::io::Read::read_to_end(&mut reader, &mut bytes);
        Ok((child, bytes))
    });
    match launched {
        Ok((mut child, mut bytes)) => {
            let status = child.wait().map(termination_status).unwrap_or(-1);
            bytes.truncate(20_000);
            (status, String::from_utf8(bytes).unwrap_or_default())
        }
        Err(e) => (-1, format!("launch failed: {e}")),
    }
}

/// The real machine: ps, libc `kill`, the `claude` CLI, the system clock.
pub struct SystemControl {
    pub home: String,
}

impl SystemControl {
    pub fn new() -> Self {
        Self { home: super::home_dir() }
    }
}

impl Default for SystemControl {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessControl for SystemControl {
    fn process_table(&self) -> ProcessTable {
        ProcessTable::parse(&run("/bin/ps", &["-axo", "pid=,ppid=,rss=,etime=,tty=,command="]))
    }

    fn signal(&self, pid: i64, sig: i32) {
        if let Ok(p) = libc::pid_t::try_from(pid) {
            unsafe {
                libc::kill(p, sig);
            }
        }
    }

    /// `AgentsService.stopAndWait`: `claude stop <short>` (through
    /// `/usr/bin/env` when `claude` is a bare name), as [`run_capture`] runs
    /// it. `close` reads only the status.
    fn claude_stop(&self, short: &str) -> (i32, String) {
        let claude = resolve_claude(&self.home, is_executable_file);
        if claude.starts_with('/') {
            run_capture(&claude, &["stop", short])
        } else {
            run_capture("/usr/bin/env", &[claude.as_str(), "stop", short])
        }
    }

    fn now(&self) -> f64 {
        super::now()
    }

    fn sleep(&self, secs: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
    }
}

#[cfg(test)]
mod tests {
    use super::super::classifier::WorkerClass;
    use super::*;
    use std::cell::RefCell;

    /// A machine whose processes leave when told: `exits_on` says which
    /// event makes each pid go.
    struct Fake {
        rows: RefCell<Vec<ProcRow>>,
        clock: RefCell<f64>,
        events: RefCell<Vec<String>>,
        /// Pids that exit on `claude stop`, on SIGTERM, and on SIGKILL.
        on_stop: Vec<i64>,
        on_term: Vec<i64>,
        stop_code: i32,
    }

    impl Fake {
        fn new(rows: Vec<ProcRow>) -> Self {
            Self {
                rows: RefCell::new(rows),
                clock: RefCell::new(0.0),
                events: RefCell::default(),
                on_stop: vec![],
                on_term: vec![],
                stop_code: 0,
            }
        }
        fn drop_pids(&self, pids: &[i64]) {
            self.rows.borrow_mut().retain(|r| !pids.contains(&r.pid));
        }
    }

    impl ProcessControl for Fake {
        fn process_table(&self) -> ProcessTable {
            ProcessTable::new(self.rows.borrow().clone())
        }
        fn signal(&self, pid: i64, sig: i32) {
            self.events.borrow_mut().push(format!("signal {pid} {sig}"));
            if sig == libc::SIGKILL || (sig == libc::SIGTERM && self.on_term.contains(&pid)) {
                self.drop_pids(&[pid]);
            }
        }
        fn claude_stop(&self, short: &str) -> (i32, String) {
            self.events.borrow_mut().push(format!("stop {short}"));
            self.drop_pids(&self.on_stop);
            (self.stop_code, String::new())
        }
        fn now(&self) -> f64 {
            *self.clock.borrow()
        }
        fn sleep(&self, secs: f64) {
            *self.clock.borrow_mut() += secs;
        }
    }

    fn row(pid: i64, command: &str) -> ProcRow {
        ProcRow { pid, ppid: 1, rss_kb: 1, elapsed: 0.0, tty: "??".into(), command: command.into() }
    }

    fn orphan(short: Option<&str>, kill_list: Vec<ProcRow>) -> ClassifiedWorker {
        ClassifiedWorker {
            root_pid: kill_list[0].pid,
            worker_pid: None,
            short: short.map(Into::into),
            cls: WorkerClass::Orphan("x".into()),
            cwd: Some("/p/proj".into()),
            age: 0.0,
            rss_kb: 0,
            job: None,
            kill_list,
        }
    }

    #[test]
    fn a_session_that_stops_on_claude_stop_gets_no_signal() {
        let list = vec![row(10, "claude bg-pty-host"), row(11, "claude bg-spare")];
        let mut fake = Fake::new(list.clone());
        fake.on_stop = vec![10, 11];
        let log = close(&fake, &orphan(Some("0000aaaa"), list));
        assert_eq!(*fake.events.borrow(), ["stop 0000aaaa"]);
        assert_eq!(log, ["Closing orphan proj root=10 short=0000aaaa"]);
    }

    #[test]
    fn what_outlives_the_stop_gets_sigterm_then_sigkill_after_five_seconds() {
        let list = vec![row(10, "claude bg-pty-host"), row(11, "claude bg-spare")];
        let mut fake = Fake::new(list.clone());
        fake.on_term = vec![10];
        fake.stop_code = 3;
        let log = close(&fake, &orphan(Some("0000aaaa"), list));
        assert_eq!(
            *fake.events.borrow(),
            [
                "stop 0000aaaa".to_string(),
                format!("signal 10 {}", libc::SIGTERM),
                format!("signal 11 {}", libc::SIGTERM),
                format!("signal 11 {}", libc::SIGKILL),
            ]
        );
        assert_eq!(log[1], "claude stop 0000aaaa exited 3");
        // 5 s after the stop, 5 s after SIGTERM, then gone at the first look.
        assert!((fake.now() - 10.0).abs() < 1e-9, "{}", fake.now());
    }

    #[test]
    fn a_reused_pid_with_another_command_is_never_signalled() {
        let list = vec![row(10, "claude --resume abc")];
        let fake = Fake::new(vec![row(10, "/usr/bin/vim")]);
        close(&fake, &orphan(None, list));
        assert!(fake.events.borrow().is_empty());
    }

    #[test]
    fn a_worker_that_is_not_an_orphan_is_left_alone() {
        let list = vec![row(10, "claude bg-pty-host")];
        let fake = Fake::new(list.clone());
        let mut w = orphan(Some("0000aaaa"), list);
        w.cls = WorkerClass::BackgroundJob;
        assert!(close(&fake, &w).is_empty());
        assert!(fake.events.borrow().is_empty());
    }

    #[test]
    fn claude_resolves_to_the_first_executable_candidate_else_the_bare_name() {
        assert_eq!(resolve_claude("/h", |p| p == "/opt/homebrew/bin/claude"), "/opt/homebrew/bin/claude");
        assert_eq!(resolve_claude("/h", |_| true), "/h/.local/bin/claude");
        assert_eq!(resolve_claude("/h", |_| false), "claude");
    }

    #[test]
    fn a_searchable_folder_counts_as_executable_as_in_foundation() {
        let dir = std::env::temp_dir().join(format!("loupe-hud-exec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("claude")).unwrap();
        std::fs::write(dir.join("plain"), b"").unwrap();
        let (folder, plain) = (dir.join("claude"), dir.join("plain"));
        let (f, p) = (is_executable_file(folder.to_str().unwrap()), is_executable_file(plain.to_str().unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(f, "a folder with its search bit set passes access(X_OK)");
        assert!(!p, "a file without an execute bit does not");
    }

    #[test]
    fn captured_output_interleaves_stdout_and_stderr_as_written() {
        let (code, out) = run_capture("/bin/sh", &["-c", "echo one; echo two >&2; echo three; exit 3"]);
        assert_eq!((code, out.as_str()), (3, "one\ntwo\nthree\n"));
    }

    #[test]
    fn a_program_that_cannot_start_gives_minus_one() {
        let (code, out) = run_capture("/nonexistent/claude", &["stop", "x"]);
        assert_eq!(code, -1);
        assert!(out.starts_with("launch failed: "), "{out}");
    }
}
