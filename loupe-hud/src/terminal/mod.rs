//! Slice S4: the terminal side of the HUD. Loupe's WezTerm (its tabs, the
//! lights file, the open request its config reads), the iMac's launcher,
//! the folder trust and editor opens of `TerminalService`, and the daemon
//! roster of `AgentsService` that ties them to the session rows.
//!
//! The decisions are plain functions with the Swift tests ported beside
//! them. Every effect sits behind a small trait: a subprocess behind
//! [`Programs`] (real, [`SystemPrograms`], over `std::process`), the
//! WezTerm command line behind [`wezterm::WezTermCli`] (real), and what
//! only AppKit can do (activating Loupe, opening a URL or an app through
//! `NSWorkspace`, an alert) behind [`Workspace`], which has no
//! implementation here: it is the AppKit layer's, slice V.

pub mod agents;
pub mod imac_launcher;
pub mod terminal_service;
pub mod wezterm;

use std::io::Write;
use std::process::{Command, Stdio};

/// `AskBox.tmuxSession`: the Mac gate session that answers the session box.
/// Defined here because WezTerm's titles and reopen rule read it; slice S5
/// ports the rest of `AskBox` and uses these.
pub const ASK_TMUX_SESSION: &str = "rc-ask";
/// `AskBox.tabTitle`.
pub const ASK_TAB_TITLE: &str = "Ask";

/// One program run to its end: `Process` with stdout captured and stderr
/// sent nowhere.
pub trait Programs: Send + Sync {
    /// Runs `program` with `args` in `cwd` (the caller's own folder when
    /// nil). With `input`, stdin is a pipe that gets those bytes and is
    /// then closed; without, stdin is the null device. Answers the exit
    /// status and stdout, or why the program could not start.
    fn run(&self, program: &str, args: &[String], input: Option<&[u8]>, cwd: Option<&str>)
        -> Result<(i32, Vec<u8>), String>;
}

/// The real machine's programs.
pub struct SystemPrograms;

impl Programs for SystemPrograms {
    fn run(&self, program: &str, args: &[String], input: Option<&[u8]>, cwd: Option<&str>)
        -> Result<(i32, Vec<u8>), String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        // Swift's text is `error.localizedDescription`; this is the OS
        // error's own text, which says the same in other words.
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            // A write to a program that has already ended fails here (Rust
            // ignores SIGPIPE); Swift's would have ended the HUD. The answer
            // is read either way.
            let _ = stdin.write_all(bytes);
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        Ok((crate::procs::monitor::termination_status(out.status), out.stdout))
    }
}

/// What only AppKit does (`NSWorkspace`, `NSAlert`). Implemented by the
/// AppKit layer (slice V); nothing here pretends to do it.
pub trait Workspace: Send + Sync {
    /// `WezTerm.activateApp`: open Loupe and bring it forward; false when it
    /// is not installed.
    fn activate_loupe(&self) -> bool;
    /// `NSWorkspace.shared.open(url)` for a URL or a file path. False only
    /// when the string is not a URL Foundation can read (Swift's
    /// `URL(string:)` gave nil, so it never reached `open`); whether the
    /// open itself worked is not reported, as Swift ignores it.
    fn open(&self, url_or_path: &str) -> bool;
    /// `NSAlert` with a title and its text.
    fn alert(&self, title: &str, text: &str);
    /// AgentsService's `linkAlert`: the same alert, with the app activated
    /// first (`NSApp.activate(ignoringOtherApps: true)`), which the iMac
    /// adopt alert does not do. A fake needs only `alert`.
    fn link_alert(&self, title: &str, text: &str) {
        self.alert(title, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_gets_its_input_and_its_answer_is_read() {
        let (status, out) = SystemPrograms
            .run("/bin/sh", &["-c".into(), "cat; echo err >&2; exit 3".into()], Some(b"hi"), None)
            .unwrap();
        assert_eq!(status, 3);
        assert_eq!(out, b"hi");
    }

    #[test]
    fn a_program_runs_in_the_folder_it_is_given() {
        let (status, out) = SystemPrograms.run("/bin/pwd", &[], None, Some("/")).unwrap();
        assert_eq!((status, out), (0, b"/\n".to_vec()));
    }

    #[test]
    fn a_program_that_is_not_there_says_why() {
        assert!(SystemPrograms.run("/nonexistent/program", &[], None, None).is_err());
    }
}
