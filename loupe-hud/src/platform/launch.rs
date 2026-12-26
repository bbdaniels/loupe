//! The real [`LaunchEffects`] of the header's launch path (slice V3): the
//! iMac launcher's ssh off the main thread, the gate cache's refresh, the
//! WezTerm tabs, `~/.claude.json`'s pre-trust and the failure alert.

use std::sync::Arc;

use super::defaults::UserDefaults;
use super::main_thread;
use super::workspace::{choice_alert, AppKitWorkspace};
use crate::header::launch::{FailureAlert, LaunchEffects};
use crate::procs::gate::SessionHost;
use crate::sessions::host::GateLive;
use crate::system::remote_control::LaunchPermissionMode;
use crate::terminal::imac_launcher::{self, Outcome, Request};
use crate::terminal::terminal_service::pre_trust_folder;
use crate::terminal::wezterm::{self, SystemWezTerm};
use crate::terminal::SystemPrograms;

pub struct PlatformLaunch {
    /// The app's one gate cache, shared with the agents service, so the
    /// refresh after an iMac launch is the one the roster reads.
    pub gate_live: Arc<GateLive>,
}

impl LaunchEffects for PlatformLaunch {
    fn home(&self) -> String {
        crate::procs::home_dir()
    }

    fn now(&self) -> f64 {
        crate::vault::now()
    }

    fn permission_mode(&self) -> LaunchPermissionMode {
        LaunchPermissionMode::current(&UserDefaults::standard())
    }

    fn run_imac(&self, request: Request, done: Box<dyn FnOnce(Outcome) + Send>) {
        std::thread::spawn(move || {
            let outcome = imac_launcher::run(&SystemPrograms, &request);
            main_thread::post(Box::new(move || done(outcome)));
        });
    }

    fn refresh_imac_live(&self) {
        self.gate_live.refresh(SessionHost::IMac, true, Box::new(|| {}));
    }

    fn open_imac_tab(&self, session: &str) -> bool {
        wezterm::open_imac(&SystemWezTerm::default(), &AppKitWorkspace, session, &self.home(), self.now())
    }

    fn pre_trust(&self, cwd: &str) {
        pre_trust_folder(cwd, &self.home());
    }

    fn open_mac_tab(&self, title: &str, argv: Vec<String>, cwd: &str) -> bool {
        wezterm::open(
            Arc::new(SystemWezTerm::default()),
            Arc::new(AppKitWorkspace),
            title.to_string(),
            argv,
            Some(cwd.to_string()),
            Box::new(|_| None),
        )
    }

    fn show_failure(&self, alert: &FailureAlert) -> bool {
        choice_alert(&alert.message, &alert.informative, &alert.buttons)
    }
}
