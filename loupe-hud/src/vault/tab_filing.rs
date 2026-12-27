//! Keeps the live sessions filed whether or not the panel is shown, so each
//! Loupe tab has its project's name and color (`AppState.setup`'s
//! `tabNames`): `primeLive` runs again whenever the roster's sessions, the
//! claims, the transcript tallies or the vault's claims change.
//!
//! Swift watches the three publishers with Combine; here every writer of one
//! of them calls [`TabFiling::check`] after its write (the roster's
//! `on_change`, `ui::projects::changed` for the vault and the history).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::service::VaultProjectService;
use crate::projects::filing::signature;
use crate::sessions::agent::AgentSession;
use crate::terminal::agents::TabDress;

/// The transcript index's working directory tallies, by session.
type CwdCounts = HashMap<String, HashMap<String, i64>>;

pub struct TabFiling {
    projects: Arc<Mutex<VaultProjectService>>,
    /// The live roster now.
    roster: Box<dyn Fn() -> Vec<AgentSession> + Send + Sync>,
    /// The tallies' generation, and the tallies.
    tally_generation: Box<dyn Fn() -> u64 + Send + Sync>,
    tallies: Box<dyn Fn() -> CwdCounts + Send + Sync>,
    home: String,
    pass: Mutex<Pass>,
}

#[derive(Default)]
struct Pass {
    /// What the last pass filed against.
    filed: Option<u64>,
    running: bool,
}

impl TabFiling {
    pub fn new(
        projects: Arc<Mutex<VaultProjectService>>,
        roster: Box<dyn Fn() -> Vec<AgentSession> + Send + Sync>,
        tally_generation: Box<dyn Fn() -> u64 + Send + Sync>,
        tallies: Box<dyn Fn() -> CwdCounts + Send + Sync>,
        home: &str,
    ) -> Arc<Self> {
        Arc::new(TabFiling { projects, roster, tally_generation, tallies, home: home.into(), pass: Mutex::default() })
    }

    /// What a session's tab wears, read under one lock.
    pub fn dress(&self, a: &AgentSession) -> TabDress {
        let p = self.projects.lock().unwrap_or_else(|e| e.into_inner());
        TabDress {
            project: p.tab_project(a.session_id.as_deref(), &a.cwd),
            color: p.tab_color(a.session_id.as_deref(), &a.cwd),
        }
    }

    /// Files the roster on a thread of its own when what it is filed against
    /// changed. A change during a pass is filed when the pass ends.
    pub fn check(self: &Arc<Self>) {
        let Some(roster) = self.begin() else { return };
        let me = self.clone();
        std::thread::spawn(move || {
            let mut next = Some(roster);
            while let Some(roster) = next {
                VaultProjectService::prime_live_shared(&me.projects, &roster, &[], Vec::new(), (me.tallies)(), &me.home);
                me.pass.lock().unwrap_or_else(|e| e.into_inner()).running = false;
                next = me.begin();
            }
        });
    }

    /// The roster to file, when a pass is due; it is then running.
    fn begin(&self) -> Option<Vec<AgentSession>> {
        let roster = (self.roster)();
        let generation = self.projects.lock().unwrap_or_else(|e| e.into_inner()).filing_generation();
        let now = signature(
            0,
            &roster,
            &[],
            (self.tally_generation)(),
            crate::sessions::filing::claims_signature(&self.home),
            generation,
        );
        let mut pass = self.pass.lock().unwrap_or_else(|e| e.into_inner());
        if pass.running || pass.filed == Some(now) {
            return None;
        }
        *pass = Pass { filed: Some(now), running: true };
        Some(roster)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::filing::tests::{project, service};
    use crate::sessions::test_support::TempDir;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn eventually(what: &str, test: impl Fn() -> bool) {
        for _ in 0..500 {
            if test() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{what}");
    }

    #[test]
    fn the_roster_is_filed_with_the_panel_hidden_and_again_on_each_change() {
        let d = TempDir::new("tabfiling");
        let vault = d.path().join("vault");
        project(&vault, "Alpha", &["/w/alpha"]);
        project(&vault, "Beta", &["/w/beta"]);
        let projects = Arc::new(Mutex::new(service(&vault)));
        let row = |id: &str, cwd: &str| AgentSession {
            id: id.into(),
            session_id: Some(id.into()),
            cwd: cwd.into(),
            is_alive: true,
            ..Default::default()
        };
        let rows = Arc::new(Mutex::new(vec![row("s1", "/w/alpha")]));
        let passes = Arc::new(AtomicU64::new(0));
        let (r, n) = (rows.clone(), passes.clone());
        let f = TabFiling::new(
            projects.clone(),
            Box::new(move || r.lock().unwrap().clone()),
            Box::new(|| 1),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
                HashMap::new()
            }),
            &d.str(),
        );
        let idle = || !f.pass.lock().unwrap().running;
        let named = |id: &str, cwd: &str| f.dress(&row(id, cwd)).project;
        assert_eq!(f.dress(&row("s1", "/w/alpha")), TabDress::default(), "no name before it is filed");
        f.check();
        eventually("the first pass", || named("s1", "/w/alpha").as_deref() == Some("Alpha"));
        assert!(f.dress(&row("s1", "/w/alpha")).color.is_some());
        eventually("the first pass ends", idle);
        // Nothing changed: no pass.
        f.check();
        assert_eq!(passes.load(Ordering::SeqCst), 1);
        // A session more.
        rows.lock().unwrap().push(row("s2", "/w/beta"));
        f.check();
        eventually("the second pass", || named("s2", "/w/beta").as_deref() == Some("Beta"));
        eventually("the second pass ends", idle);
        // The vault's claims changed, which emptied the caches.
        project(&vault, "Beta", &["/w/gamma"]);
        projects.lock().unwrap().refresh();
        assert_eq!(named("s2", "/w/beta"), None);
        f.check();
        eventually("the third pass", || named("s2", "/w/beta").as_deref() == Some("General"));
        eventually("the third pass ends", idle);
        assert_eq!(passes.load(Ordering::SeqCst), 3);
    }
}
