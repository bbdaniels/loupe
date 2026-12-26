//! The Projects tab's effects on the system (slice V4): the roster's open,
//! end and reap through [`AgentsService`], the launch through the header's
//! launch path, Manuscriptor through `open`, and the beep.

use std::sync::Arc;

use crate::header::launch::perform_magic_launch;
use crate::platform::launch::PlatformLaunch;
use crate::platform::workspace::AppKitWorkspace;
use crate::procs::host_procs::StrayTree;
use crate::projects::actions::ProjectEffects;
use crate::sessions::host::GateLive;
use crate::terminal::agents::AgentsService;
use crate::terminal::terminal_service::{open_in_manuscriptor, SystemOpener};
use crate::terminal::Workspace;

pub struct PlatformProjects {
    pub agents: Option<Arc<AgentsService>>,
    pub gate_live: Option<Arc<GateLive>>,
}

impl ProjectEffects for PlatformProjects {
    fn open_session(&self, id: &str) -> bool {
        self.agents.as_ref().is_some_and(|a| a.open_id(id))
    }

    fn activate_terminal(&self) {
        AppKitWorkspace.activate_loupe();
    }

    fn beep(&self) {
        objc2_app_kit::NSBeep();
    }

    /// With no roster there is nothing to end: Swift's service always
    /// exists, so the refusal names the cause.
    fn end_session(&self, session_id: &str, on_imac: bool) -> Option<String> {
        match &self.agents {
            Some(a) => a.end(session_id, on_imac),
            None => Some("The sessions service is not running.".to_string()),
        }
    }

    fn sleep(&self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds.max(0.0)));
    }

    fn roster_rows(&self) -> Vec<(Option<String>, bool)> {
        self.agents
            .as_ref()
            .map(|a| a.state().agents.into_iter().map(|s| (s.session_id, s.is_alive)).collect())
            .unwrap_or_default()
    }

    fn reap(&self, tree: &StrayTree) -> Option<String> {
        match &self.agents {
            Some(a) => a.reap(tree),
            None => Some("The sessions service is not running.".to_string()),
        }
    }

    fn launch(&self, project_name: &str, cwd: &str, vault_folder: &str, on_this_mac: bool) -> bool {
        let Some(gate_live) = self.gate_live.clone() else { return false };
        perform_magic_launch(Arc::new(PlatformLaunch { gate_live }), project_name, cwd, Some(vault_folder), on_this_mac)
    }

    fn open_in_manuscriptor(&self, dir: &str) -> bool {
        open_in_manuscriptor(dir, &SystemOpener, &AppKitWorkspace)
    }
}
