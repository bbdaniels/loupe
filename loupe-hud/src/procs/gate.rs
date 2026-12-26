//! The gate runner: one pi-gate verb on either machine, with optional stdin
//! and a timeout. Ported from `HostProcs.runGate` in
//! helpers/LoupeHUD/Services/HostProcs.swift.
//!
//! It needs three things that the Swift helper keeps in files of later
//! slices: the two machines (`SessionHost`, SessionHost.swift, slice S2) and
//! the iMac's ssh name, gate path and shell quoting (`IMacLauncher`,
//! IMacLauncher.swift, slice S4). Only the parts the runner and the `procs`
//! poll use are here; those slices extend these definitions rather than
//! write their own.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The two machines a session can run on (`SessionHost`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionHost {
    Mac,
    IMac,
}

impl SessionHost {
    /// `SessionHost.allCases`, in declaration order.
    pub const ALL: [SessionHost; 2] = [SessionHost::Mac, SessionHost::IMac];

    /// The iMac's home directory, where its `~/.claude` and `~/Projects` live.
    pub const IMAC_HOME: &'static str = "/home/bbdaniels";

    /// Swift's `rawValue`: "mac" or "iMac".
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::IMac => "iMac",
        }
    }

    /// A path as this host wrote it, on this Mac. The Mac's paths are its
    /// own. The iMac's `~/Projects` holds the same checkouts as the Mac's, so
    /// `/home/bbdaniels/Projects/<rest>` maps to `<home>/Projects/<rest>`.
    /// Any other iMac path is returned unchanged: this Mac has no copy of it.
    pub fn mac_path(self, path: &str, home: &str) -> String {
        if self != Self::IMac {
            return path.to_string();
        }
        let root = format!("{}/Projects", Self::IMAC_HOME);
        if path == root {
            return format!("{home}/Projects");
        }
        match path.strip_prefix(&(root.clone() + "/")) {
            Some(rest) => format!("{home}/Projects/{rest}"),
            None => path.to_string(),
        }
    }
}

/// `IMacLauncher.sshHost`.
pub const IMAC_SSH_HOST: &str = "imac";
/// `IMacLauncher.gatePath`: unquoted in the remote command, so the iMac's
/// shell expands `~`.
pub const IMAC_GATE_PATH: &str = "~/bin/pi-gate";

/// `IMacLauncher.shellQuote`: single quotes, with each `'` written `'\''`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The program and arguments that run the gate on `host` with `args`:
/// `~/bin/pi-gate <args>` on the Mac, and on the iMac
/// `/usr/bin/ssh -o BatchMode=yes -o ConnectTimeout=5 imac "~/bin/pi-gate <quoted args>"`.
pub fn gate_command(host: SessionHost, args: &[String], home: &str) -> (String, Vec<String>) {
    match host {
        SessionHost::Mac => (format!("{home}/bin/pi-gate"), args.to_vec()),
        SessionHost::IMac => {
            let remote = std::iter::once(IMAC_GATE_PATH.to_string())
                .chain(args.iter().map(|a| shell_quote(a)))
                .collect::<Vec<_>>()
                .join(" ");
            (
                "/usr/bin/ssh".into(),
                ["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", IMAC_SSH_HOST]
                    .iter()
                    .map(|s| s.to_string())
                    .chain(std::iter::once(remote))
                    .collect(),
            )
        }
    }
}

/// Runs a gate verb. Blocks up to `timeout`: call it off the main thread.
pub trait GateRunner: Send + Sync {
    /// The gate on `host` run with `args`. `stdin` is what the gate reads
    /// (the message of `ask`, the brief of `launch --prompt`); with none it
    /// reads nothing. Returns (exit status, stdout), or nil when the gate
    /// could not start.
    fn run_gate(&self, host: SessionHost, args: &[String], stdin: Option<&[u8]>, timeout: Duration)
        -> Option<(i32, Vec<u8>)>;
}

/// The real gates, through std::process.
pub struct SystemGate {
    pub home: String,
}

impl SystemGate {
    pub fn new() -> Self {
        Self { home: super::home_dir() }
    }
}

impl Default for SystemGate {
    fn default() -> Self {
        Self::new()
    }
}

impl GateRunner for SystemGate {
    /// As Swift does: stdin is written whole and closed before stdout is
    /// read (a gate that wrote a full pipe before reading all its input would
    /// stall until the timeout; kept); stderr is discarded; on timeout the
    /// process gets SIGTERM (`Process.terminate`) and the reader then runs to
    /// the end of its output. The status of a process killed by a signal is
    /// the signal number, as Foundation's `terminationStatus` gives it.
    fn run_gate(&self, host: SessionHost, args: &[String], stdin: Option<&[u8]>, timeout: Duration)
        -> Option<(i32, Vec<u8>)> {
        let (exe, argv) = gate_command(host, args, &self.home);
        let mut child = Command::new(exe)
            .args(argv)
            .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if let (Some(mut input), Some(data)) = (child.stdin.take(), stdin) {
            let _ = input.write_all(data);
            drop(input);
        }
        let mut out = child.stdout.take()?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = out.read_to_end(&mut data);
            let _ = tx.send(());
            data
        });
        if rx.recv_timeout(timeout).is_err() {
            if let Ok(pid) = libc::pid_t::try_from(child.id()) {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
        let data = reader.join().unwrap_or_default();
        let status = child.wait().ok()?;
        Some((super::monitor::termination_status(status), data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_mac_gate_runs_from_home_bin_with_its_arguments_as_given() {
        assert_eq!(
            gate_command(SessionHost::Mac, &strings(&["reap", "12", "345"]), "/Users/b"),
            ("/Users/b/bin/pi-gate".to_string(), strings(&["reap", "12", "345"]))
        );
    }

    #[test]
    fn the_imac_gate_runs_over_ssh_with_each_argument_quoted() {
        let (exe, argv) = gate_command(SessionHost::IMac, &strings(&["ask", "it's"]), "/Users/b");
        assert_eq!(exe, "/usr/bin/ssh");
        assert_eq!(
            argv,
            strings(&["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "imac", r"~/bin/pi-gate 'ask' 'it'\''s'"])
        );
    }

    #[test]
    fn an_imac_path_under_projects_maps_onto_this_macs_home() {
        let h = "/Users/b";
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/Projects/x", h), "/Users/b/Projects/x");
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/Projects", h), "/Users/b/Projects");
        assert_eq!(SessionHost::IMac.mac_path("/home/bbdaniels/Projectsx", h), "/home/bbdaniels/Projectsx");
        assert_eq!(SessionHost::Mac.mac_path("/home/bbdaniels/Projects/x", h), "/home/bbdaniels/Projects/x");
    }

    /// The real runner, against a stand-in gate: a script at `~/bin/pi-gate`
    /// under a temporary home.
    fn fake_home(script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!(
            "loupe-hud-gate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let gate = home.join("bin/pi-gate");
        std::fs::write(&gate, script).unwrap();
        std::fs::set_permissions(&gate, std::fs::Permissions::from_mode(0o755)).unwrap();
        home
    }

    #[test]
    fn the_runner_passes_stdin_and_returns_status_and_stdout_without_stderr() {
        let home = fake_home("#!/bin/sh\necho \"args:$*\"\ncat\necho err >&2\nexit 3\n");
        let gate = SystemGate { home: home.to_string_lossy().into_owned() };
        let r = gate.run_gate(SessionHost::Mac, &strings(&["ask", "x"]), Some(b"hello\n"), Duration::from_secs(10));
        assert_eq!(r, Some((3, b"args:ask x\nhello\n".to_vec())));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_gate_past_its_timeout_is_terminated() {
        let home = fake_home("#!/bin/sh\necho started\nexec sleep 30\n");
        let gate = SystemGate { home: home.to_string_lossy().into_owned() };
        let t0 = std::time::Instant::now();
        let r = gate.run_gate(SessionHost::Mac, &[], None, Duration::from_millis(300));
        assert!(t0.elapsed() < Duration::from_secs(10));
        assert_eq!(r, Some((libc::SIGTERM, b"started\n".to_vec())));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_gate_that_cannot_start_gives_nil() {
        let gate = SystemGate { home: "/nonexistent-loupe-home".into() };
        assert_eq!(gate.run_gate(SessionHost::Mac, &[], None, Duration::from_secs(1)), None);
    }
}
