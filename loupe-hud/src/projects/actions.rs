//! The tab's clicks: a header light's open, a line's open and stop, a lost
//! tree's stop, the launch and Manuscriptor buttons, the new project sheet,
//! and what the tab does when it appears. Each decision is a plain function;
//! what reaches the world goes through [`ProjectEffects`], whose real
//! implementation is `platform/projects.rs`.

use super::*;
use crate::lights::Light;
use crate::procs::host_procs::StrayTree;
use crate::sessions::agent::AgentSession;
use crate::terminal::imac_launcher::{still_running, stop_failure, STOP_DEADLINE};
use crate::vault::manager::CreateProjectError;
use crate::vault::service::VaultProjectService;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What the tab's clicks do to the world.
pub trait ProjectEffects {
    /// `AgentsService.open` on the roster row with this id; false when it
    /// could not be opened (or is gone).
    fn open_session(&self, id: &str) -> bool;
    /// `WezTerm.activateApp`.
    fn activate_terminal(&self);
    /// `NSSound.beep`.
    fn beep(&self);
    /// `AgentsService.end(sessionId:onIMac:)`: the gate's refusal, or None.
    fn end_session(&self, session_id: &str, on_imac: bool) -> Option<String>;
    fn sleep(&self, seconds: f64);
    /// The roster as `stillRunning` reads it: (session id, alive) per row.
    fn roster_rows(&self) -> Vec<(Option<String>, bool)>;
    /// `HostProcs.reap`: why the tree did not stop, or None.
    fn reap(&self, tree: &StrayTree) -> Option<String>;
    /// `performMagicLaunch`.
    fn launch(&self, project_name: &str, cwd: &str, vault_folder: &str, on_this_mac: bool) -> bool;
    /// `TerminalService.openInManuscriptor`.
    fn open_in_manuscriptor(&self, dir: &str) -> bool;
}

/// The session a header light opens: the first waiting on Ben, else the
/// first (they come most recently active first).
pub fn focus_choice(sessions: &[&AgentSession], now: f64) -> Option<String> {
    sessions.iter().find(|s| s.light(now) == Light::Attention).or(sessions.first()).map(|s| s.id.clone())
}

/// What a light click did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    Opened(String),
    /// The open failed: the beep.
    Beeped(String),
    /// No session: the terminal comes forward.
    Activated,
    Nothing,
}

fn open_or_beep(fx: &dyn ProjectEffects, id: String) -> Focus {
    if fx.open_session(&id) {
        Focus::Opened(id)
    } else {
        fx.beep();
        Focus::Beeped(id)
    }
}

/// `focusNextLiveSession`: a project row's light. With no session the
/// terminal comes forward.
pub fn focus_row(fx: &dyn ProjectEffects, sessions: &[&AgentSession], now: f64) -> Focus {
    match focus_choice(sessions, now) {
        Some(id) => open_or_beep(fx, id),
        None => {
            fx.activate_terminal();
            Focus::Activated
        }
    }
}

/// The General row's light. Swift does nothing when no session is left,
/// unlike a project row (no terminal brought forward); kept.
pub fn focus_general(fx: &dyn ProjectEffects, sessions: &[&AgentSession], now: f64) -> Focus {
    match focus_choice(sessions, now) {
        Some(id) => open_or_beep(fx, id),
        None => Focus::Nothing,
    }
}

/// A line's click: its session among the row's, opened, else the beep.
pub fn open_line(fx: &dyn ProjectEffects, line_id: &str, sessions: &[&AgentSession]) -> Focus {
    if sessions.iter().any(|s| s.id == line_id) {
        open_or_beep(fx, line_id.to_string())
    } else {
        fx.beep();
        Focus::Beeped(line_id.to_string())
    }
}

/// An alert to show: its message and informative text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub message: &'static str,
    pub informative: String,
}

/// The session line's stop (`SessionLineView.stop`), run off the main
/// thread: the gate's `end`, then, when it did not refuse, the stop
/// deadline, then the roster read again. None when it stopped (the line
/// stays struck through until the roster drops it), else the alert.
pub fn stop_session(fx: &dyn ProjectEffects, session_id: &str, on_imac: bool, name: &str) -> Option<Alert> {
    let refused = fx.end_session(session_id, on_imac);
    if refused.is_none() {
        fx.sleep(STOP_DEADLINE);
    }
    let rows = fx.roster_rows();
    let rows: Vec<(Option<&str>, bool)> = rows.iter().map(|(s, a)| (s.as_deref(), *a)).collect();
    let listed = still_running(session_id, &rows);
    let failure = stop_failure(refused.as_deref(), listed)?;
    Some(Alert { message: SESSION_DID_NOT_STOP, informative: format!("{failure}\n\n{name}") })
}

/// The lost tree's stop (`LostTreeLineView.stop`): `reap`, and the alert
/// when it did not stop.
pub fn stop_tree(fx: &dyn ProjectEffects, tree: &StrayTree) -> Option<Alert> {
    let failure = fx.reap(tree)?;
    Some(Alert { message: PROCESS_DID_NOT_STOP, informative: format!("{failure}\n\n{}", tree.command) })
}

// MARK: - Appearing

/// What the tab does on appearing (`onAppear`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Startup {
    /// No vault set on the service yet: start it on the current vault.
    Start(PathBuf),
    Refresh,
}

pub fn startup(service_vault: Option<&Path>, current_vault: Option<&Path>) -> Startup {
    match (service_vault, current_vault) {
        (None, Some(v)) => Startup::Start(v.to_path_buf()),
        _ => Startup::Refresh,
    }
}

/// The history is refreshed on appearing only when it holds no session.
pub fn history_needs_refresh(session_count: usize) -> bool {
    session_count == 0
}

/// `projectService.refresh()` from the panel: the scan reads every
/// project's files, so it runs with the service unlocked between its start
/// and its merge, and the main thread, which only ever tries the lock, is
/// never held behind it. Only the newest scan publishes (the generation
/// guard of `finish_scan`). True when this scan published.
pub fn rescan(service: &std::sync::Mutex<VaultProjectService>) -> bool {
    let lock = || service.lock().unwrap_or_else(|e| e.into_inner());
    let Some((generation, vault)) = lock().begin_scan() else { return false };
    let out = crate::vault::project::VaultProject::scan(&vault);
    lock().finish_scan(generation, out)
}

// MARK: - The new project sheet

/// `trimmed`: the name without white space or newlines at its ends.
pub fn trimmed(name: &str) -> &str {
    crate::sessions::trim_ws(name)
}

/// The Create button works while the trimmed name is not empty.
pub fn create_enabled(name: &str) -> bool {
    !trimmed(name).is_empty()
}

/// What a submit did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Submit {
    /// An empty name: nothing happens (and the error clears).
    Nothing,
    /// The error text to show; the sheet stays.
    Error(String),
    /// The new folder: insert it, refresh, and close the sheet.
    Created(PathBuf),
}

/// `NewProjectSheet.create`. `existing` holds the lowercased folder names;
/// `parent` "" is a top-level project. `create` is `VaultManager.createProject`.
pub fn submit(
    vault: Option<&Path>,
    existing: &HashSet<String>,
    name: &str,
    parent: &str,
    create: &dyn Fn(&Path, &str, Option<&str>) -> Result<PathBuf, CreateProjectError>,
) -> Submit {
    let name = trimmed(name);
    if name.is_empty() {
        return Submit::Nothing;
    }
    let Some(vault) = vault else {
        return Submit::Error(CreateProjectError::NoVault.to_string());
    };
    if existing.contains(&name.to_lowercase()) {
        return Submit::Error(CreateProjectError::AlreadyExists(name.to_string()).to_string());
    }
    match create(vault, name, (!parent.is_empty()).then_some(parent)) {
        Ok(folder) => Submit::Created(folder),
        Err(e) => Submit::Error(e.to_string()),
    }
}

/// The sheet's parent choices: "None" (the empty tag) and the candidates.
pub fn parent_choices(candidates: &[String]) -> Vec<(String, String)> {
    std::iter::once((SHEET_PARENT_NONE.to_string(), String::new()))
        .chain(candidates.iter().map(|c| (c.clone(), c.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::filing::tests::tree;
    use super::*;
    use crate::sessions::test_support::TempDir;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        opens: RefCell<Vec<String>>,
        open_ok: bool,
        beeps: RefCell<u32>,
        activated: RefCell<u32>,
        refusal: Option<String>,
        slept: RefCell<Vec<f64>>,
        rows: Vec<(Option<String>, bool)>,
        reap_failure: Option<String>,
    }

    impl ProjectEffects for Fake {
        fn open_session(&self, id: &str) -> bool {
            self.opens.borrow_mut().push(id.into());
            self.open_ok
        }
        fn activate_terminal(&self) {
            *self.activated.borrow_mut() += 1;
        }
        fn beep(&self) {
            *self.beeps.borrow_mut() += 1;
        }
        fn end_session(&self, _: &str, _: bool) -> Option<String> {
            self.refusal.clone()
        }
        fn sleep(&self, s: f64) {
            self.slept.borrow_mut().push(s);
        }
        fn roster_rows(&self) -> Vec<(Option<String>, bool)> {
            self.rows.clone()
        }
        fn reap(&self, _: &StrayTree) -> Option<String> {
            self.reap_failure.clone()
        }
        fn launch(&self, _: &str, _: &str, _: &str, _: bool) -> bool {
            true
        }
        fn open_in_manuscriptor(&self, _: &str) -> bool {
            true
        }
    }

    fn agent(id: &str, state: &str) -> AgentSession {
        AgentSession { id: id.into(), raw_state: state.into(), is_alive: true, attached_tab: Some("1".into()), ..Default::default() }
    }

    #[test]
    fn a_light_opens_the_waiting_session_first_else_the_first() {
        let (a, b) = (agent("a", "working"), agent("b", "needs_input"));
        let fx = Fake { open_ok: true, ..Default::default() };
        assert_eq!(focus_row(&fx, &[&a, &b], 0.0), Focus::Opened("b".into()));
        assert_eq!(focus_row(&fx, &[&a], 0.0), Focus::Opened("a".into()));
        assert_eq!(focus_row(&fx, &[], 0.0), Focus::Activated);
        assert_eq!(*fx.activated.borrow(), 1);
        assert_eq!(focus_general(&fx, &[], 0.0), Focus::Nothing);
        assert_eq!(*fx.activated.borrow(), 1, "General never brings the terminal forward");
        let fails = Fake::default();
        assert_eq!(focus_general(&fails, &[&a], 0.0), Focus::Beeped("a".into()));
        assert_eq!(*fails.beeps.borrow(), 1);
    }

    #[test]
    fn a_line_click_opens_its_session_or_beeps() {
        let a = agent("a", "working");
        let fx = Fake { open_ok: true, ..Default::default() };
        assert_eq!(open_line(&fx, "a", &[&a]), Focus::Opened("a".into()));
        assert_eq!(open_line(&fx, "gone", &[&a]), Focus::Beeped("gone".into()));
        assert_eq!(fx.opens.borrow().as_slice(), ["a".to_string()]);
        assert_eq!(*fx.beeps.borrow(), 1);
    }

    #[test]
    fn a_stop_waits_out_the_deadline_and_alerts_when_the_session_stays() {
        // Stopped: the gate agreed and the roster dropped it.
        let fx = Fake { rows: vec![(Some("other".into()), true)], ..Default::default() };
        assert_eq!(stop_session(&fx, "s1", true, "Fix the build"), None);
        assert_eq!(fx.slept.borrow().as_slice(), [STOP_DEADLINE]);
        // Still listed after the deadline.
        let fx = Fake { rows: vec![(Some("s1".into()), true)], ..Default::default() };
        let alert = stop_session(&fx, "s1", true, "Fix the build").unwrap();
        assert_eq!(alert.message, "The session did not stop");
        assert!(alert.informative.ends_with("\n\nFix the build"));
        // Refused: no wait, the refusal said.
        let fx = Fake { refusal: Some("no such session".into()), ..Default::default() };
        let alert = stop_session(&fx, "s1", false, "N").unwrap();
        assert!(fx.slept.borrow().is_empty());
        assert!(alert.informative.contains("no such session"), "{}", alert.informative);
    }

    #[test]
    fn a_tree_stop_alerts_with_its_command_only_on_failure() {
        let t = tree("/w", None, 1);
        assert_eq!(stop_tree(&Fake::default(), &t), None);
        let fx = Fake { reap_failure: Some("the gate could not start".into()), ..Default::default() };
        assert_eq!(
            stop_tree(&fx, &t),
            Some(Alert { message: "The process did not stop", informative: "the gate could not start\n\nnpm run dev".into() })
        );
    }

    #[test]
    fn appearing_starts_an_unset_service_else_refreshes() {
        let v = Path::new("/v");
        assert_eq!(startup(None, Some(v)), Startup::Start(v.into()));
        assert_eq!(startup(Some(v), Some(Path::new("/w"))), Startup::Refresh);
        assert_eq!(startup(None, None), Startup::Refresh);
        assert!(history_needs_refresh(0));
        assert!(!history_needs_refresh(3));
    }

    #[test]
    fn a_rescan_publishes_the_vault_with_the_service_unlocked_meanwhile() {
        let d = TempDir::new("rescan");
        let vault = d.path().join("vault");
        super::super::filing::tests::project(&vault, "Alpha", &[]);
        let svc = std::sync::Mutex::new(super::super::filing::tests::service(&vault));
        super::super::filing::tests::project(&vault, "Beta", &[]);
        assert!(rescan(&svc));
        let names: Vec<String> = svc.lock().unwrap().projects().iter().map(|p| p.name.clone()).collect();
        assert_eq!(names, ["Alpha", "Beta"]);
        let empty = std::sync::Mutex::new(VaultProjectService::new(std::sync::Arc::new(|_: &str| None)));
        assert!(!rescan(&empty), "no vault: nothing to scan");
    }

    #[test]
    fn the_sheet_checks_the_name_then_creates_with_the_parent() {
        let existing = HashSet::from(["alpha".to_string()]);
        let calls = RefCell::new(Vec::new());
        let create = |v: &Path, n: &str, p: Option<&str>| -> Result<PathBuf, CreateProjectError> {
            calls.borrow_mut().push((n.to_string(), p.map(String::from)));
            Ok(v.join(n))
        };
        let v = Path::new("/vault");
        assert!(!create_enabled("  \n"));
        assert!(create_enabled(" x "));
        assert_eq!(submit(Some(v), &existing, " \t", "", &create), Submit::Nothing);
        assert_eq!(submit(None, &existing, "Beta", "", &create), Submit::Error(CreateProjectError::NoVault.to_string()));
        assert_eq!(
            submit(Some(v), &existing, " ALPHA ", "", &create),
            Submit::Error(CreateProjectError::AlreadyExists("ALPHA".into()).to_string())
        );
        assert_eq!(submit(Some(v), &existing, " Beta\n", "", &create), Submit::Created(v.join("Beta")));
        assert_eq!(submit(Some(v), &existing, "Gamma", "Alpha", &create), Submit::Created(v.join("Gamma")));
        assert_eq!(*calls.borrow(), vec![("Beta".to_string(), None), ("Gamma".to_string(), Some("Alpha".to_string()))]);
        assert_eq!(parent_choices(&["Alpha".into()]), vec![("None".into(), "".into()), ("Alpha".into(), "Alpha".into())]);
    }

    #[test]
    fn the_sheet_creates_a_real_project_folder() {
        let d = TempDir::new("sheetreal");
        let vault = d.path().join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let create =
            |v: &Path, n: &str, p: Option<&str>| crate::vault::manager::create_project(v, n, p, 1_798_000_000.0);
        let out = submit(Some(&vault), &HashSet::new(), "Delta", "", &create);
        assert_eq!(out, Submit::Created(vault.join("Delta")));
        assert!(vault.join("Delta/Tasks.md").exists());
        let again = submit(Some(&vault), &HashSet::new(), "Delta", "", &create);
        assert!(matches!(again, Submit::Error(_)), "the folder exists: {again:?}");
    }
}
