//! What LoupeHUD does at launch, before and after its windows exist. Ported
//! from LoupeHUD/App/LoupeHUDApp.swift (`init`, `applicationDidFinishLaunching`,
//! `tearDown`) and LoupeHUD/App/AppState.swift (`setup`).
//!
//! Two command-line flags end the process before any window: `--process-report`
//! prints the process menu's text, and `--remote-control on|off|status`
//! drives the Remote Control server over ssh. [`cli_command`] reads them;
//! [`run_cli_command`] runs them (wired into main.rs).
//!
//! The launch and quit orders are each one function over a trait whose
//! methods are the steps, so the order is the one thing kept here and tested;
//! the steps themselves (the panel controller, the status item, the services
//! of S1 to S6) are the app shell's and are wired in with it.

use crate::procs::parent_watch;
use crate::procs::permission_report::{self, PermissionCheck};
use std::collections::HashMap;

/// A command-line run that prints and exits instead of starting the HUD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    ProcessReport,
    /// The verb after `--remote-control`, or "status" when it is last.
    RemoteControl(String),
}

/// `--process-report` anywhere wins; otherwise the first `--remote-control`
/// and the argument after it, whatever that argument is (Swift reads
/// `args[i + 1]`, so `--remote-control --process-report` never gets here
/// and `--remote-control -x` is a usage error from the verb).
pub fn cli_command(args: &[String]) -> Option<CliCommand> {
    if args.iter().any(|a| a == "--process-report") {
        return Some(CliCommand::ProcessReport);
    }
    let i = args.iter().position(|a| a == "--remote-control")?;
    Some(CliCommand::RemoteControl(args.get(i + 1).cloned().unwrap_or_else(|| "status".into())))
}

/// Runs a command-line command on this machine; the exit status. The
/// permission mode for the server's definition is read through Foundation's
/// `UserDefaults` search list for the app's domain.
pub fn run_cli_command(command: &CliCommand) -> i32 {
    use std::io::Write;
    match command {
        CliCommand::ProcessReport => {
            let text = crate::procs::menu_text::dump(&crate::procs::snapshot::capture_live(), crate::procs::now());
            let _ = std::io::stdout().write_all(text.as_bytes());
            0
        }
        CliCommand::RemoteControl(verb) => {
            let sys = super::remote_control::LiveSystem {
                permission_mode: Box::new(super::remote_control::permission_mode_from_user_defaults),
            };
            let out = super::remote_control::command_line(verb, &sys);
            let _ = std::io::stderr().write_all(out.stderr.as_bytes());
            let _ = std::io::stdout().write_all(out.stdout.as_bytes());
            out.exit_code
        }
    }
}

/// `applicationDidFinishLaunching`'s steps.
pub trait LaunchSteps {
    /// The permission line, logged once.
    fn log_permissions(&mut self, line: &str);
    /// Launched by Loupe (`LOUPE_PID`): watch that process, and on its exit
    /// tear down, then exit 0.
    fn watch_parent(&mut self, pid: i32);
    fn make_panel(&mut self);
    fn make_status_item(&mut self);
    fn make_chevron(&mut self);
    /// `menuBarHiding.onChange` shows the chevron; then `restore()`.
    fn restore_menu_bar_hiding(&mut self);
    /// Cmd+Shift+Space toggles the panel.
    fn register_panel_hotkey(&mut self);
    /// Ctrl+Opt+Cmd+B reveals the menu bar items.
    fn register_menu_bar_hotkey(&mut self);
    /// `AppState.setup()`, in a task after the rest.
    fn start_app_state(&mut self);
}

/// The launch, in Swift's order.
pub fn did_finish_launching(
    steps: &mut dyn LaunchSteps,
    permissions: &dyn PermissionCheck,
    environment: &HashMap<String, String>,
) {
    steps.log_permissions(&permission_report::line(permissions));
    if let Some(pid) = parent_watch::parent_pid(environment) {
        steps.watch_parent(pid);
    }
    steps.make_panel();
    steps.make_status_item();
    steps.make_chevron();
    steps.restore_menu_bar_hiding();
    steps.register_panel_hotkey();
    steps.register_menu_bar_hotkey();
    steps.start_app_state();
}

/// `tearDown`: what outlives a dead process is released, the screen cover
/// first, so a quit never leaves it covering the display.
pub trait TearDown {
    fn force_uncover(&mut self);
    fn unregister_hotkeys(&mut self);
    fn release_menu_bar_hiding(&mut self);
}

pub fn tear_down(t: &mut dyn TearDown) {
    t.force_uncover();
    t.unregister_hotkeys();
    t.release_menu_bar_hiding();
}

/// `AppState.setup()`'s steps.
pub trait SetupSteps {
    /// `AgentsService.reapStaleAtLaunch()`.
    fn reap_stale_sessions(&mut self);
    /// `agentsService.start()`: live sessions (and the tab lights) from launch.
    fn start_agents(&mut self);
    /// The vault ingest and project polls, on the current vault.
    fn start_vault_services(&mut self);
    /// In a task: today's daily note.
    fn ensure_daily_note(&mut self);
    /// The history's vault projects and live session ids.
    fn connect_session_history(&mut self);
    /// `remoteControlServer.start()`.
    fn start_remote_control(&mut self);
    /// In a task: the session scan, then the periodic refresh.
    fn refresh_session_history(&mut self);
    fn start_periodic_history_refresh(&mut self);
    /// Awaited: the one Touch ID prompt for the session, then the usage
    /// service re-reads its cookie.
    fn unlock_secrets_then_reread_cookie(&mut self);
}

pub fn setup(s: &mut dyn SetupSteps) {
    s.reap_stale_sessions();
    s.start_agents();
    s.start_vault_services();
    s.ensure_daily_note();
    s.connect_session_history();
    s.start_remote_control();
    s.refresh_session_history();
    s.start_periodic_history_refresh();
    s.unlock_secrets_then_reread_cookie();
    crate::log::info("AppState", "AppState setup complete");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_process_report_flag_wins_anywhere() {
        assert_eq!(cli_command(&args(&["LoupeHUD", "--remote-control", "on", "--process-report"])), Some(CliCommand::ProcessReport));
        assert_eq!(cli_command(&args(&["LoupeHUD"])), None);
    }

    #[test]
    fn the_remote_control_flag_takes_the_next_argument_or_status() {
        assert_eq!(cli_command(&args(&["LoupeHUD", "--remote-control", "off"])), Some(CliCommand::RemoteControl("off".into())));
        assert_eq!(cli_command(&args(&["LoupeHUD", "--remote-control"])), Some(CliCommand::RemoteControl("status".into())));
        assert_eq!(
            cli_command(&args(&["LoupeHUD", "--remote-control", "--selftest"])),
            Some(CliCommand::RemoteControl("--selftest".into())),
            "whatever follows is the verb"
        );
    }

    #[derive(Default)]
    struct Log(Vec<String>);
    impl LaunchSteps for Log {
        fn log_permissions(&mut self, line: &str) {
            self.0.push(line.into());
        }
        fn watch_parent(&mut self, pid: i32) {
            self.0.push(format!("watch {pid}"));
        }
        fn make_panel(&mut self) {
            self.0.push("panel".into());
        }
        fn make_status_item(&mut self) {
            self.0.push("status item".into());
        }
        fn make_chevron(&mut self) {
            self.0.push("chevron".into());
        }
        fn restore_menu_bar_hiding(&mut self) {
            self.0.push("restore".into());
        }
        fn register_panel_hotkey(&mut self) {
            self.0.push("hotkey panel".into());
        }
        fn register_menu_bar_hotkey(&mut self) {
            self.0.push("hotkey menu bar".into());
        }
        fn start_app_state(&mut self) {
            self.0.push("setup".into());
        }
    }
    impl TearDown for Log {
        fn force_uncover(&mut self) {
            self.0.push("uncover".into());
        }
        fn unregister_hotkeys(&mut self) {
            self.0.push("unregister".into());
        }
        fn release_menu_bar_hiding(&mut self) {
            self.0.push("release".into());
        }
    }
    impl SetupSteps for Log {
        fn reap_stale_sessions(&mut self) {
            self.0.push("reap".into());
        }
        fn start_agents(&mut self) {
            self.0.push("agents".into());
        }
        fn start_vault_services(&mut self) {
            self.0.push("vault".into());
        }
        fn ensure_daily_note(&mut self) {
            self.0.push("daily note".into());
        }
        fn connect_session_history(&mut self) {
            self.0.push("history wiring".into());
        }
        fn start_remote_control(&mut self) {
            self.0.push("remote control".into());
        }
        fn refresh_session_history(&mut self) {
            self.0.push("history scan".into());
        }
        fn start_periodic_history_refresh(&mut self) {
            self.0.push("history poll".into());
        }
        fn unlock_secrets_then_reread_cookie(&mut self) {
            self.0.push("unlock".into());
        }
    }

    struct Trusted(bool);
    impl PermissionCheck for Trusted {
        fn accessibility(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn the_launch_logs_permissions_watches_loupe_then_builds_in_order() {
        let mut log = Log::default();
        let env = HashMap::from([("LOUPE_PID".to_string(), "4242".to_string())]);
        did_finish_launching(&mut log, &Trusted(true), &env);
        assert_eq!(
            log.0,
            [
                "permissions: Accessibility=yes",
                "watch 4242",
                "panel",
                "status item",
                "chevron",
                "restore",
                "hotkey panel",
                "hotkey menu bar",
                "setup"
            ]
        );
    }

    #[test]
    fn a_launch_not_by_loupe_watches_nothing() {
        let mut log = Log::default();
        did_finish_launching(&mut log, &Trusted(false), &HashMap::new());
        assert_eq!(log.0[0], "permissions: Accessibility=no");
        assert!(!log.0.iter().any(|s| s.starts_with("watch")));
    }

    #[test]
    fn the_quit_uncovers_the_screen_first() {
        let mut log = Log::default();
        tear_down(&mut log);
        assert_eq!(log.0, ["uncover", "unregister", "release"]);
    }

    #[test]
    fn setup_starts_the_services_in_order_and_unlocks_secrets_last() {
        let mut log = Log::default();
        setup(&mut log);
        assert_eq!(
            log.0,
            [
                "reap",
                "agents",
                "vault",
                "daily note",
                "history wiring",
                "remote control",
                "history scan",
                "history poll",
                "unlock"
            ]
        );
    }
}
