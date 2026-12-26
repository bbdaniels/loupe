//! THE HUD launch path for a Claude session (new and resume) and the
//! header's `>_`: where it starts, the command a Mac session runs, the iMac
//! answer's follow-up and the failure alert. Ported from
//! `daemonizedClaudeCommand`, `magicLaunchArg`, `performMagicLaunch`,
//! `launchClaudeSession`, `showIMacFailure` and `launchMacSession` in
//! helpers/LoupeHUD/Views/HUDPanel/HUDContentView.swift, and
//! `TerminalService.launchClaudeInProjects`.
//!
//! The decisions are plain functions; the effects (ssh to the iMac, the
//! WezTerm tab, `~/.claude.json`, the alert) sit behind [`LaunchEffects`],
//! whose real side is `platform::launch`.
//!
//! Swift oddities kept:
//! - A launch the iMac answers later still returns true at once, and a
//!   refused route returns true after its alert, so the caller's "Opened!"
//!   shows whatever happens.
//! - The Mac fallback's own result is dropped.
//! - A Mac session pre-trusts its folder; the iMac's launcher trusts its own.

use crate::procs::gate::{shell_quote, SessionHost};
use crate::system::remote_control::LaunchPermissionMode;
use crate::terminal::imac_launcher::{new_session_name, resume_name, route, tab_title, Outcome, Request, Route};
use crate::terminal::wezterm::{mac_tab_title_for_project, shell_argv};
use std::sync::Arc;

pub const NEW_SESSION_TIP: &str = "New Claude session in ~/Projects, on the iMac; right-click to choose the machine";
pub const NEW_ON_IMAC: &str = "New session on the iMac";
pub const NEW_ON_MACBOOK: &str = "New session on the MacBook";
pub const INFO_TIP: &str = "Setup & Info";
pub const COVER_TIP: &str = "Cover screen \u{2014} input locked, agents keep running";

/// `daemonizedClaudeCommand(_:remoteControlName:)`: `claude --bg`, its id
/// read from the output and attached in the same tab, or, when no id comes
/// back, the output and a plain foreground `claude`.
pub fn daemonized_claude_command(arg_suffix: &str, remote_control_name: Option<&str>, mode: LaunchPermissionMode) -> String {
    let rc_flag = match remote_control_name {
        Some(name) if !name.is_empty() => format!(" --remote-control {}", shell_quote(name)),
        _ => String::new(),
    };
    let mode_flag = mode.cli_flag();
    let bg = format!("claude --bg{rc_flag}{mode_flag}{arg_suffix}");
    let plain = format!("claude{rc_flag}{mode_flag}{arg_suffix}");
    format!(
        "__o=$({bg} 2>&1); \
         __i=$(printf '%s' \"$__o\" | perl -pe 's/\\e\\[[0-9;]*m//g' \
         | grep -oE 'backgrounded[^0-9a-f]*[0-9a-f]{{8}}' \
         | grep -oE '[0-9a-f]{{8}}' | tail -1); \
         if [ -n \"$__i\" ]; then \
         echo \"[registered with daemon: $__i -- run 'claude agents' to supervise]\"; \
         claude attach \"$__i\"; \
         else printf '%s\\n' \"$__o\"; {plain}; fi"
    )
}

/// `magicLaunchArg(projectName:resolvedVaultPath:)`: the `/project` command.
pub fn magic_launch_arg(project_name: &str, resolved_vault_path: Option<&str>) -> String {
    match resolved_vault_path {
        Some(p) if !p.is_empty() => format!("/project {project_name} :: {p}"),
        _ => format!("/project {project_name}"),
    }
}

/// The argument suffix of a Mac session: ` --resume <id>`, then the prompt
/// single-quoted.
pub fn mac_arg_suffix(prompt: Option<&str>, resume: Option<&str>) -> String {
    let mut s = resume.map(|id| format!(" --resume {id}")).unwrap_or_default();
    if let Some(p) = prompt {
        s.push(' ');
        s.push_str(&shell_quote(p));
    }
    s
}

/// One launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRequest {
    pub prompt: Option<String>,
    pub resume: Option<String>,
    pub name: String,
    pub cwd: String,
    pub host: SessionHost,
    pub on_this_mac: bool,
}

impl LaunchRequest {
    pub fn new(name: &str, cwd: &str) -> Self {
        Self { prompt: None, resume: None, name: name.into(), cwd: cwd.into(), host: SessionHost::Mac, on_this_mac: false }
    }
}

/// `showIMacFailure`'s alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureAlert {
    pub message: String,
    pub informative: String,
    /// "Start on this Mac" and "Cancel", or "OK" alone.
    pub buttons: Vec<String>,
}

pub fn failure_alert(reason: &str, detail: &str, offer_mac: bool) -> FailureAlert {
    FailureAlert {
        message: "The session did not start on the iMac".into(),
        informative: format!("{reason}\n\n{detail}"),
        buttons: if offer_mac { vec!["Start on this Mac".into(), "Cancel".into()] } else { vec!["OK".into()] },
    }
}

/// What the launch does outside itself.
pub trait LaunchEffects: Send + Sync {
    fn home(&self) -> String;
    fn now(&self) -> f64;
    fn permission_mode(&self) -> LaunchPermissionMode;
    /// `IMacLauncher.run` off the main thread; `done` runs on the main
    /// thread with its outcome.
    fn run_imac(&self, request: Request, done: Box<dyn FnOnce(Outcome) + Send>);
    /// `GateLive.refresh(.iMac, force: true)`.
    fn refresh_imac_live(&self);
    /// `WezTerm.openIMac(session:)`.
    fn open_imac_tab(&self, session: &str) -> bool;
    /// `TerminalService.preTrustFolder`.
    fn pre_trust(&self, cwd: &str);
    /// `WezTerm.open(title:argv:cwd:find: { _ in nil })`: always a new tab.
    fn open_mac_tab(&self, title: &str, argv: Vec<String>, cwd: &str) -> bool;
    /// Run the alert (the app activated first); true when its first button
    /// was chosen.
    fn show_failure(&self, alert: &FailureAlert) -> bool;
}

/// `launchMacSession`.
pub fn launch_mac_session(fx: &dyn LaunchEffects, prompt: Option<&str>, resume: Option<&str>, name: &str, cwd: &str) -> bool {
    let command = daemonized_claude_command(&mac_arg_suffix(prompt, resume), Some(name), fx.permission_mode());
    fx.pre_trust(cwd);
    fx.open_mac_tab(&mac_tab_title_for_project(name), shell_argv(&command), cwd)
}

/// `showIMacFailure`: the alert, then the Mac launch when it was offered
/// and chosen.
fn show_imac_failure(fx: &dyn LaunchEffects, reason: &str, detail: &str, offer_mac: Option<&dyn Fn()>) {
    let chose = fx.show_failure(&failure_alert(reason, detail, offer_mac.is_some()));
    if let (true, Some(f)) = (chose, offer_mac) {
        f();
    }
}

/// `launchClaudeSession`: returns whether the launch is under way.
pub fn launch_claude_session(fx: Arc<dyn LaunchEffects>, r: LaunchRequest) -> bool {
    let home = fx.home();
    let (folder, mac_fallback) = match route(r.host, &r.cwd, r.on_this_mac, &home) {
        Route::MacOnly => return launch_mac_session(&*fx, r.prompt.as_deref(), r.resume.as_deref(), &r.name, &r.cwd),
        Route::Refused(reason) => {
            show_imac_failure(&*fx, &reason, &format!("{} in {}", r.name, r.cwd), None);
            return true;
        }
        Route::IMacThenMac(f) => (f, true),
        Route::IMacOnly(f) => (f, false),
    };
    let request = Request {
        name: match &r.resume {
            Some(id) => resume_name(&r.name, id),
            None => new_session_name(&r.name, fx.now()),
        },
        folder,
        resume: r.resume.clone(),
        prompt: r.prompt.clone(),
    };
    let detail = format!("{} in ~/Projects/{}", request.name, request.folder);
    let fx2 = fx.clone();
    fx.run_imac(
        request,
        Box::new(move |outcome| {
            let fx = &*fx2;
            let on_mac = || {
                let _ = launch_mac_session(fx, r.prompt.as_deref(), r.resume.as_deref(), &r.name, &r.cwd);
            };
            let fallback: Option<&dyn Fn()> = if mac_fallback { Some(&on_mac) } else { None };
            match outcome {
                Outcome::Running(answer) => {
                    fx.refresh_imac_live();
                    fx.open_imac_tab(&tab_title(&answer));
                }
                Outcome::NotOnIMac(reason) => match fallback {
                    Some(f) => f(),
                    None => show_imac_failure(fx, &reason, &detail, None),
                },
                Outcome::Failed(reason) => show_imac_failure(fx, &reason, &detail, fallback),
            }
        }),
    );
    true
}

/// `TerminalService.launchClaudeInProjects(onThisMac:)`: the header's `>_`.
pub fn launch_claude_in_projects(fx: Arc<dyn LaunchEffects>, on_this_mac: bool) -> bool {
    let home = fx.home();
    let mut r = LaunchRequest::new("projects", &format!("{home}/Projects"));
    r.on_this_mac = on_this_mac;
    launch_claude_session(fx, r)
}

/// `performMagicLaunch`: a session that loads its project from the vault.
pub fn perform_magic_launch(
    fx: Arc<dyn LaunchEffects>,
    project_name: &str,
    cwd: &str,
    resolved_vault_path: Option<&str>,
    on_this_mac: bool,
) -> bool {
    let mut r = LaunchRequest::new(project_name, cwd);
    r.prompt = Some(magic_launch_arg(project_name, resolved_vault_path));
    r.on_this_mac = on_this_mac;
    launch_claude_session(fx, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::imac_launcher::Answer;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        outcome: Mutex<Option<Outcome>>,
        choose_first: bool,
        log: Mutex<Vec<String>>,
    }

    impl Fake {
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn push(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
    }

    impl LaunchEffects for Fake {
        fn home(&self) -> String {
            "/Users/u".into()
        }
        fn now(&self) -> f64 {
            0.0
        }
        fn permission_mode(&self) -> LaunchPermissionMode {
            LaunchPermissionMode::Plan
        }
        fn run_imac(&self, request: Request, done: Box<dyn FnOnce(Outcome) + Send>) {
            self.push(format!("imac {} {} {:?}", request.name, request.folder, request.resume));
            let o = self.outcome.lock().unwrap().take().unwrap();
            done(o);
        }
        fn refresh_imac_live(&self) {
            self.push("refresh".into());
        }
        fn open_imac_tab(&self, session: &str) -> bool {
            self.push(format!("imac tab {session}"));
            true
        }
        fn pre_trust(&self, cwd: &str) {
            self.push(format!("trust {cwd}"));
        }
        fn open_mac_tab(&self, title: &str, argv: Vec<String>, cwd: &str) -> bool {
            self.push(format!("mac tab {title} {cwd} {}", argv[3].contains("--permission-mode plan")));
            false
        }
        fn show_failure(&self, alert: &FailureAlert) -> bool {
            self.push(format!("alert {} / {}", alert.informative.replace('\n', "|"), alert.buttons.join(",")));
            self.choose_first
        }
    }

    fn fake(outcome: Option<Outcome>, choose_first: bool) -> Arc<Fake> {
        Arc::new(Fake { outcome: Mutex::new(outcome), choose_first, ..Default::default() })
    }

    fn answer() -> Answer {
        Answer { started: true, session: "loupe-abc".into(), dir: None }
    }

    #[test]
    fn the_daemonized_command_backgrounds_then_attaches_or_falls_back() {
        let c = daemonized_claude_command(" --resume abc", Some("it's"), LaunchPermissionMode::Manual);
        assert!(c.starts_with("__o=$(claude --bg --remote-control 'it'\\''s' --permission-mode manual --resume abc 2>&1); "));
        assert!(c.contains("grep -oE 'backgrounded[^0-9a-f]*[0-9a-f]{8}'"));
        assert!(c.contains("perl -pe 's/\\e\\[[0-9;]*m//g'"));
        assert!(c.ends_with("else printf '%s\\n' \"$__o\"; claude --remote-control 'it'\\''s' --permission-mode manual --resume abc; fi"));
        let plain = daemonized_claude_command("", None, LaunchPermissionMode::Inherit);
        assert!(plain.starts_with("__o=$(claude --bg 2>&1); "));
        assert!(plain.ends_with("; claude; fi"));
    }

    #[test]
    fn the_magic_launch_names_the_project_and_its_vault_path_when_known() {
        assert_eq!(magic_launch_arg("Loupe", Some("/v/Loupe")), "/project Loupe :: /v/Loupe");
        assert_eq!(magic_launch_arg("Loupe", Some("")), "/project Loupe");
        assert_eq!(mac_arg_suffix(Some("/project a b"), Some("id1")), " --resume id1 '/project a b'");
    }

    #[test]
    fn a_new_session_in_projects_starts_on_the_imac_and_opens_its_tab() {
        let fx = fake(Some(Outcome::Running(answer())), false);
        assert!(launch_claude_in_projects(fx.clone(), false));
        let log = fx.log();
        assert!(log[0].starts_with("imac projects-") && log[0].ends_with(" . None"), "{log:?}");
        assert_eq!(log[1..], ["refresh".to_string(), format!("imac tab {}", tab_title(&answer()))]);
    }

    #[test]
    fn on_this_mac_the_session_is_pretrusted_and_opened_in_a_mac_tab() {
        let fx = fake(None, false);
        assert!(!launch_claude_in_projects(fx.clone(), true));
        assert_eq!(fx.log(), ["trust /Users/u/Projects", "mac tab projects (Mac) /Users/u/Projects true"]);
    }

    #[test]
    fn a_folder_the_imac_has_not_got_starts_on_this_mac_without_asking() {
        let fx = fake(Some(Outcome::NotOnIMac("missing".into())), false);
        let mut r = LaunchRequest::new("loupe", "/Users/u/Projects/loupe");
        r.resume = Some("0123456789".into());
        assert!(launch_claude_session(fx.clone(), r));
        let log = fx.log();
        assert_eq!(log[0], format!("imac {} loupe Some(\"0123456789\")", resume_name("loupe", "0123456789")));
        assert_eq!(log[1..], ["trust /Users/u/Projects/loupe", "mac tab loupe (Mac) /Users/u/Projects/loupe true"]);
    }

    #[test]
    fn a_failure_offers_this_mac_and_starts_there_only_when_chosen() {
        let fx = fake(Some(Outcome::Failed("ssh failed".into())), true);
        launch_claude_session(fx.clone(), LaunchRequest::new("loupe", "/Users/u/Projects/loupe"));
        let log = fx.log();
        assert!(log[1].starts_with("alert ssh failed||loupe-") && log[1].ends_with(" in ~/Projects/loupe / Start on this Mac,Cancel"), "{log:?}");
        assert_eq!(log.len(), 4);
        let no = fake(Some(Outcome::Failed("ssh failed".into())), false);
        launch_claude_session(no.clone(), LaunchRequest::new("loupe", "/Users/u/Projects/loupe"));
        assert_eq!(no.log().len(), 2);
    }

    #[test]
    fn an_imac_session_never_falls_back_to_this_mac() {
        let fx = fake(Some(Outcome::NotOnIMac("no transcript".into())), true);
        let mut r = LaunchRequest::new("loupe", "/Users/u/Projects/loupe");
        r.host = SessionHost::IMac;
        r.resume = Some("abc".into());
        launch_claude_session(fx.clone(), r);
        assert!(fx.log()[1].ends_with(" / OK"));
        assert_eq!(fx.log().len(), 2);
        let out = fake(None, true);
        let mut r = LaunchRequest::new("misc", "/tmp/misc");
        r.host = SessionHost::IMac;
        assert!(launch_claude_session(out.clone(), r));
        assert_eq!(out.log().len(), 1);
        assert!(out.log()[0].contains("misc in /tmp/misc / OK"));
    }

    #[test]
    fn the_failure_alert_has_the_swift_text() {
        let a = failure_alert("why", "s in ~/Projects/f", true);
        assert_eq!(a.message, "The session did not start on the iMac");
        assert_eq!(a.informative, "why\n\ns in ~/Projects/f");
        assert_eq!(failure_alert("w", "d", false).buttons, ["OK"]);
    }
}
