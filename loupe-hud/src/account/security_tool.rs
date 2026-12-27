//! LoupeHUD's Keychain items through Apple's `/usr/bin/security`
//! (helpers/LoupeHUD/Services/SecurityTool.swift; Ben, 2026-11-08), so one
//! "Always Allow" survives rebuilds: the tool's Apple signature does not
//! change with LoupeHUD's builds.
//!
//! The rules the Swift file records, kept here:
//! - No secret goes in argv. A write is one `add-generic-password` line fed
//!   to `security -i` on standard input, the secret as lowercase hex (`-X`).
//!   Interactive mode reads a line of at most 4096 bytes, so a longer line
//!   is refused, and every write is read back.
//! - A write never passes `-T` (on an item that exists it asks to change the
//!   access list, which raises a keychain password dialog).
//! - `find-generic-password -w` prints the secret and a newline, or its hex
//!   when the secret has a byte that is not printable ASCII. Exit 44: no
//!   such item.
//! - A `security` process waiting on a dialog is never killed. A call stops
//!   waiting after its timeout; while that process is still running, every
//!   new call returns `Busy` at once.
//! - Nothing logs a secret, and every call blocks its caller, which must not
//!   be the main thread.
//!
//! The command lines and the output parsing are plain functions. The calls
//! go through [`SecurityRunner`]; [`SystemSecurity`] is the real one, through
//! std::process, single flight as Swift's is. Off macOS there is no
//! `/usr/bin/security`, so it reports that the tool could not start (which a
//! read gives as `Failed(-1)`, as Swift does).
//!
//! The log lines (category SecurityTool) carry no secret.

use crate::log;
use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LOG_CATEGORY: &str = "SecurityTool";

pub const PATH: &str = "/usr/bin/security";
/// `security`'s exit status when the item does not exist.
pub const NOT_FOUND_STATUS: i32 = 44;
/// Interactive mode reads lines into a 4096-byte buffer.
pub const MAX_COMMAND_BYTES: usize = 4095;

/// What a read gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    Found(Vec<u8>),
    NotFound,
    Failed(i32),
    TimedOut,
    Busy,
}

/// What a write gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    Saved,
    /// The service or account has characters the line cannot carry
    /// unquoted, the secret is empty, or the line would not fit.
    Refused,
    Failed(i32),
    /// Read back, the item does not hold what was written.
    Mismatch,
    TimedOut,
    Busy,
}

// MARK: - Commands (pure)

pub fn find_arguments(service: &str, account: &str) -> Vec<String> {
    ["find-generic-password", "-s", service, "-a", account, "-w"].map(String::from).to_vec()
}

pub fn delete_arguments(service: &str, account: &str) -> Vec<String> {
    ["delete-generic-password", "-s", service, "-a", account].map(String::from).to_vec()
}

/// Names that `security -i` splits correctly without quoting: not empty,
/// and only ASCII letters, digits, ".", "-" and "_".
pub fn is_plain_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The line `security -i` reads to add or update an item; None when a name
/// needs quoting, the secret is empty or the line is longer than 4095 bytes.
pub fn add_command(service: &str, account: &str, secret: &[u8]) -> Option<String> {
    if !is_plain_name(service) || !is_plain_name(account) || secret.is_empty() {
        return None;
    }
    let line = format!("add-generic-password -U -s {service} -a {account} -X {}\n", hex(secret));
    (line.len() <= MAX_COMMAND_BYTES).then_some(line)
}

/// Lowercase hex.
pub fn hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

/// The bytes a run of hex digits (either case) stands for; None when it is
/// empty, of odd length, or has anything but hex digits.
pub fn unhex(s: &[u8]) -> Option<Vec<u8>> {
    if s.is_empty() || s.len() % 2 != 0 {
        return None;
    }
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    s.chunks(2).map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?)).collect()
}

/// The secret in `find-generic-password -w`'s output: the text less one
/// trailing newline, or the bytes its hex stands for.
///
/// Kept from Swift: a secret that is itself an even run of hex digits reads
/// as hex. LoupeHUD's items (a JSON blob, the legacy keys and cookies) never
/// are.
pub fn secret_from_output(out: &[u8]) -> Vec<u8> {
    let text = out.strip_suffix(b"\n").unwrap_or(out);
    unhex(text).unwrap_or_else(|| text.to_vec())
}

pub fn read_result(status: i32, output: &[u8]) -> Read {
    match status {
        0 => Read::Found(secret_from_output(output)),
        NOT_FOUND_STATUS => Read::NotFound,
        other => Read::Failed(other),
    }
}

// MARK: - Calls

/// How one run of the tool ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It exited with this status and printed this on standard output.
    Exited(i32, Vec<u8>),
    /// It has not exited within the timeout; it is left running.
    TimedOut,
    /// An earlier run is still outstanding; this one was not started.
    Busy,
    /// It could not be started.
    NotStarted,
}

/// Runs `/usr/bin/security` with `arguments`, writing `input` to its
/// standard input (none: the null device), and waits up to `timeout`.
pub trait SecurityRunner: Send + Sync {
    fn run(&self, arguments: &[String], input: Option<&[u8]>, timeout: Duration) -> Outcome;
}

/// Reads an item's secret.
pub fn read(runner: &dyn SecurityRunner, service: &str, account: &str, timeout: Duration) -> Read {
    match runner.run(&find_arguments(service, account), None, timeout) {
        Outcome::Exited(status, output) => {
            let result = read_result(status, &output);
            if let Read::Failed(s) = result {
                log::error(LOG_CATEGORY, &format!("Reading {service}/{account} failed: exit {s}"));
            }
            result
        }
        Outcome::TimedOut => Read::TimedOut,
        Outcome::Busy => Read::Busy,
        Outcome::NotStarted => Read::Failed(-1),
    }
}

/// Adds the item or replaces its secret, then reads it back. The read back
/// gets its own full timeout, as in Swift.
pub fn save(runner: &dyn SecurityRunner, service: &str, account: &str, secret: &[u8], timeout: Duration) -> Write {
    let Some(command) = add_command(service, account, secret) else {
        log::error(LOG_CATEGORY, &format!("Not saving {service}/{account}: names need quoting or the secret is too long"));
        return Write::Refused;
    };
    match runner.run(&["-i".to_string()], Some(command.as_bytes()), timeout) {
        Outcome::Exited(0, _) => {}
        Outcome::Exited(status, _) => {
            log::error(LOG_CATEGORY, &format!("Saving {service}/{account} failed: exit {status}"));
            return Write::Failed(status);
        }
        Outcome::TimedOut => return Write::TimedOut,
        Outcome::Busy => return Write::Busy,
        Outcome::NotStarted => return Write::Failed(-1),
    }
    match read(runner, service, account, timeout) {
        Read::Found(stored) if stored == secret => Write::Saved,
        Read::TimedOut => Write::TimedOut,
        Read::Busy => Write::Busy,
        _ => {
            log::error(LOG_CATEGORY, &format!("Saved {service}/{account}, but it reads back different"));
            Write::Mismatch
        }
    }
}

/// Deletes an item; true when it is gone or was never there.
pub fn delete(runner: &dyn SecurityRunner, service: &str, account: &str, timeout: Duration) -> bool {
    matches!(
        runner.run(&delete_arguments(service, account), None, timeout),
        Outcome::Exited(0 | NOT_FOUND_STATUS, _)
    )
}

// MARK: - Process

/// The real tool, through std::process, one call at a time. Every runner
/// made by [`SystemSecurity::new`] shares one flag for the whole process, as
/// Swift's single static `outstanding` does, so two runners cannot have
/// /usr/bin/security running at once.
#[derive(Clone)]
pub struct SystemSecurity {
    path: String,
    outstanding: Arc<Mutex<bool>>,
}

/// The process-wide in-flight flag of the real tool.
fn process_flag() -> Arc<Mutex<bool>> {
    static FLAG: std::sync::OnceLock<Arc<Mutex<bool>>> = std::sync::OnceLock::new();
    Arc::clone(FLAG.get_or_init(|| Arc::new(Mutex::new(false))))
}

impl SystemSecurity {
    pub fn new() -> Self {
        Self { path: PATH.to_string(), outstanding: process_flag() }
    }

    /// The same runner on another executable, with a flag of its own and
    /// its clones' (the tests run a shell script in its place, each with
    /// its own flag so they can run in parallel).
    pub fn at(path: &str) -> Self {
        Self { path: path.to_string(), outstanding: Arc::new(Mutex::new(false)) }
    }
}

impl Default for SystemSecurity {
    fn default() -> Self {
        Self::new()
    }
}

impl SecurityRunner for SystemSecurity {
    /// As Swift does: stdout is read on a thread of its own, stderr (which
    /// can echo item attributes) is read and dropped, stdin is written whole
    /// and closed, then the call waits for the exit up to `timeout`. Past it
    /// the process is left running, and the flag is cleared only when it
    /// exits, so a dialog Ben has not answered cannot pile up processes. The
    /// status of a process killed by a signal is the signal number, as
    /// Foundation's `terminationStatus` gives it.
    fn run(&self, arguments: &[String], input: Option<&[u8]>, timeout: Duration) -> Outcome {
        {
            let mut busy = self.outstanding.lock().unwrap_or_else(|e| e.into_inner());
            if *busy {
                log::warning(LOG_CATEGORY, "security is still waiting on an earlier call; not starting another");
                return Outcome::Busy;
            }
            *busy = true;
        }
        let release = {
            let flag = Arc::clone(&self.outstanding);
            move || *flag.lock().unwrap_or_else(|e| e.into_inner()) = false
        };
        let spawned = Command::new(&self.path)
            .args(arguments)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                release();
                log::error(LOG_CATEGORY, &format!("Could not start security: {e}"));
                return Outcome::NotStarted;
            }
        };
        let (out_tx, out_rx) = mpsc::channel();
        if let Some(mut out) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = out.read_to_end(&mut buf);
                let _ = out_tx.send(buf);
            });
        }
        if let Some(mut err) = child.stderr.take() {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut err, &mut std::io::sink());
            });
        }
        if let (Some(mut stdin), Some(data)) = (child.stdin.take(), input) {
            let _ = stdin.write_all(data);
        }
        let (exit_tx, exit_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            release();
            let _ = exit_tx.send(status);
        });
        match exit_rx.recv_timeout(timeout) {
            Ok(status) => {
                let status = status.map(|s| exit_status(&s)).unwrap_or(-1);
                let output = out_rx.recv().unwrap_or_default();
                Outcome::Exited(status, output)
            }
            Err(_) => {
                log::warning(
                    LOG_CATEGORY,
                    &format!(
                        "security has not answered in {} s (a dialog may be waiting); stopped waiting, left it running",
                        timeout.as_secs()
                    ),
                );
                Outcome::TimedOut
            }
        }
    }
}

fn exit_status(s: &std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = s.signal() {
            return sig;
        }
    }
    s.code().unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;

    // SecurityToolTests.swift, case by case.

    #[test]
    fn a_read_names_service_and_account_and_asks_for_the_secret_only() {
        assert_eq!(
            find_arguments("com.claudehud.vault", "secrets"),
            ["find-generic-password", "-s", "com.claudehud.vault", "-a", "secrets", "-w"]
        );
        assert_eq!(
            delete_arguments("com.claudehud.vault", "secrets"),
            ["delete-generic-password", "-s", "com.claudehud.vault", "-a", "secrets"]
        );
    }

    #[test]
    fn a_write_carries_the_secret_as_hex_on_standard_input_without_t() {
        let secret = r#"{"k":"café \"q\" sp"}"#.as_bytes();
        let line = add_command("com.claudehud.vault", "secrets", secret).unwrap();
        assert_eq!(
            line,
            "add-generic-password -U -s com.claudehud.vault -a secrets -X 7b226b223a22636166c3a9205c22715c22207370227d\n"
        );
        assert!(!line.contains("-T"), "-T on an existing item raises a keychain password dialog");
        assert!(!line.contains("café"), "the secret never appears as text");
    }

    #[test]
    fn names_that_need_quoting_or_an_overlong_line_are_refused() {
        let s = b"x";
        assert_eq!(add_command("Claude Code-credentials", "a", s), None);
        assert_eq!(add_command("svc", "a b", s), None);
        assert_eq!(add_command("svc", "a\n-T", s), None);
        assert_eq!(add_command("svc", "a", b""), None);
        assert!(add_command("svc", "a", &[65; 2000]).is_some());
        assert_eq!(add_command("svc", "a", &[65; 2100]), None, "security -i reads at most 4096 bytes a line");
    }

    #[test]
    fn plain_output_loses_its_newline() {
        let mut out = br#"{"a":1} x"#.to_vec();
        out.push(10);
        assert_eq!(secret_from_output(&out), br#"{"a":1} x"#);
        assert_eq!(secret_from_output(b"sk-ant-sid01-abc\n"), b"sk-ant-sid01-abc");
    }

    #[test]
    fn hex_output_for_a_non_ascii_secret_is_decoded() {
        // What the Mac printed for this secret (27.2, 2026-11-08).
        let out = b"7b226b223a22636166c3a9205c22715c22207370227d\n";
        assert_eq!(secret_from_output(out), r#"{"k":"café \"q\" sp"}"#.as_bytes());
        assert_eq!(secret_from_output(b"7B22\n"), br#"{""#);
    }

    #[test]
    fn hex_round_trips() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(unhex(hex(&bytes).as_bytes()), Some(bytes));
        assert_eq!(unhex(b"abc"), None);
        assert_eq!(unhex(b"zz"), None);
        assert_eq!(unhex(b""), None);
    }

    #[test]
    fn exit_statuses_map_to_results() {
        assert_eq!(read_result(0, b"s3cret\n"), Read::Found(b"s3cret".to_vec()));
        assert_eq!(read_result(44, b""), Read::NotFound);
        assert_eq!(read_result(51, b""), Read::Failed(51));
    }

    // The calls over a scripted runner.

    /// Answers each run with the next outcome and records what it was given.
    struct Scripted {
        outcomes: Mutex<Vec<Outcome>>,
        calls: Mutex<Vec<(Vec<String>, Option<Vec<u8>>)>>,
    }

    impl Scripted {
        fn new(outcomes: Vec<Outcome>) -> Self {
            Self { outcomes: Mutex::new(outcomes), calls: Mutex::new(Vec::new()) }
        }
    }

    impl SecurityRunner for Scripted {
        fn run(&self, arguments: &[String], input: Option<&[u8]>, _: Duration) -> Outcome {
            self.calls.lock().unwrap().push((arguments.to_vec(), input.map(<[u8]>::to_vec)));
            self.outcomes.lock().unwrap().remove(0)
        }
    }

    const T: Duration = Duration::from_secs(1);

    #[test]
    fn a_save_is_read_back_and_a_difference_is_a_mismatch() {
        let ok = Scripted::new(vec![Outcome::Exited(0, vec![]), Outcome::Exited(0, b"made-up\n".to_vec())]);
        assert_eq!(save(&ok, "svc", "acct", b"made-up", T), Write::Saved);
        let calls = ok.calls.lock().unwrap();
        assert_eq!(calls[0].0, ["-i"]);
        assert_eq!(calls[0].1.as_deref(), Some(&b"add-generic-password -U -s svc -a acct -X 6d6164652d7570\n"[..]));
        assert_eq!(calls[1].0, find_arguments("svc", "acct"));

        let other = Scripted::new(vec![Outcome::Exited(0, vec![]), Outcome::Exited(0, b"else\n".to_vec())]);
        assert_eq!(save(&other, "svc", "acct", b"made-up", T), Write::Mismatch);
        let gone = Scripted::new(vec![Outcome::Exited(0, vec![]), Outcome::Exited(44, vec![])]);
        assert_eq!(save(&gone, "svc", "acct", b"made-up", T), Write::Mismatch);
        let slow = Scripted::new(vec![Outcome::Exited(0, vec![]), Outcome::TimedOut]);
        assert_eq!(save(&slow, "svc", "acct", b"made-up", T), Write::TimedOut);
    }

    #[test]
    fn a_save_that_cannot_run_reports_why_without_reading_back() {
        assert_eq!(save(&Scripted::new(vec![]), "a b", "acct", b"x", T), Write::Refused);
        assert_eq!(save(&Scripted::new(vec![Outcome::Exited(36, vec![])]), "s", "a", b"x", T), Write::Failed(36));
        assert_eq!(save(&Scripted::new(vec![Outcome::Busy]), "s", "a", b"x", T), Write::Busy);
        assert_eq!(save(&Scripted::new(vec![Outcome::NotStarted]), "s", "a", b"x", T), Write::Failed(-1));
    }

    #[test]
    fn a_delete_succeeds_when_the_item_is_gone_or_was_never_there() {
        assert!(delete(&Scripted::new(vec![Outcome::Exited(0, vec![])]), "s", "a", T));
        assert!(delete(&Scripted::new(vec![Outcome::Exited(44, vec![])]), "s", "a", T));
        assert!(!delete(&Scripted::new(vec![Outcome::Exited(1, vec![])]), "s", "a", T));
        assert!(!delete(&Scripted::new(vec![Outcome::TimedOut]), "s", "a", T));
    }

    #[test]
    fn a_tool_that_cannot_start_is_a_failed_read() {
        let missing = SystemSecurity::at("/nonexistent/security");
        assert_eq!(read(&missing, "s", "a", T), Read::Failed(-1));
        // The flag is cleared, so the next call starts too.
        assert_eq!(missing.run(&[], None, T), Outcome::NotStarted);
    }

    /// A stand-in tool: a shell script that echoes its stdin on stdout and
    /// exits with the status in its first argument.
    fn script(dir: &std::path::Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("security");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn the_real_runner_passes_stdin_returns_stdout_and_the_status() {
        let dir = std::env::temp_dir().join(format!("loupe-hud-security-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = SystemSecurity::at(&script(&dir, "cat; echo oops >&2; exit \"$1\""));
        assert_eq!(tool.run(&["7".into()], Some(b"made-up line\n"), T), Outcome::Exited(7, b"made-up line\n".to_vec()));
        assert_eq!(tool.run(&["0".into()], None, T), Outcome::Exited(0, vec![]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_call_past_its_timeout_leaves_the_tool_running_and_later_calls_are_busy() {
        let dir = std::env::temp_dir().join(format!("loupe-hud-security-slow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = SystemSecurity::at(&script(&dir, "sleep 1; exit 0"));
        assert_eq!(tool.run(&[], None, Duration::from_millis(50)), Outcome::TimedOut);
        assert_eq!(tool.clone().run(&[], None, T), Outcome::Busy);
        // Once the first one exits, the flag clears.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(tool.run(&[], None, Duration::from_secs(5)), Outcome::Exited(0, vec![]));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_runner_on_the_real_tool_shares_one_flag_for_the_process() {
        // Two runners built apart, as Swift's static flag has it: while one
        // has the tool running, the other is busy. The path is swapped for a
        // slow script so nothing runs /usr/bin/security.
        let dir = std::env::temp_dir().join(format!("loupe-hud-security-shared-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let slow = script(&dir, "sleep 1; exit 0");
        let on_slow = |mut r: SystemSecurity| {
            r.path = slow.clone();
            r
        };
        let (first, second) = (on_slow(SystemSecurity::new()), on_slow(SystemSecurity::default()));
        assert_eq!(first.run(&[], None, Duration::from_millis(50)), Outcome::TimedOut);
        assert_eq!(second.run(&[], None, T), Outcome::Busy);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(second.run(&[], None, Duration::from_secs(5)), Outcome::Exited(0, vec![]));
        // A runner from `at` keeps a flag of its own.
        assert!(!Arc::ptr_eq(&SystemSecurity::at(&slow).outstanding, &SystemSecurity::new().outstanding));
        std::fs::remove_dir_all(&dir).ok();
    }
}
