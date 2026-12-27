//! The Projects tab's model (VaultProjectService.swift): the vault's
//! projects from the newest scan, the cwd to project cache and the session
//! to project cache, and the live sessions filed under each project.
//!
//! Swift runs each scan and each priming pass detached and merges the
//! result on the main actor, guarded by a generation number so a stale
//! result never lands. Here each pass is split the same way, into a start
//! that snapshots what the work needs, the work itself (plain functions
//! that read the disk), and a merge that applies the same guard; the
//! `refresh` and `prime_*` methods run the three in a row for callers that
//! may block. The FSEvents stream over the vault and the 60 second fallback
//! rescan are the panel's to drive and are not ported; `project::watch::
//! needs_rescan` is the decision they rest on.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::pane_color;
use super::project::{filing_claims, sorted, VaultProject};
use super::resolver::{self, Claims, RepoLocator};
use super::tree::session_menu::GENERAL_TITLE;
use crate::procs::gate::SessionHost;
use crate::sessions::agent::{AgentDisplayState, AgentSession, DISTANT_PAST};
use crate::sessions::filing::{self, read_claim, repo_cwd};

/// How a cwd's git remote becomes a `repo:` key: `RepoLocator::shared()`
/// in the app, a table in tests.
pub type RepoKey = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// One session to file: its id, start directory and machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionToFile {
    pub session_id: String,
    pub cwd: String,
    pub host: SessionHost,
}

/// `AskBox.isBoxSession` (slice S5): the Mac's `rc-ask` session, which
/// answers questions for the box and is never a project's.
pub fn is_box_session(gate_host: Option<SessionHost>, gate_tmux: Option<&str>) -> bool {
    gate_host == Some(SessionHost::Mac) && gate_tmux == Some(crate::terminal::ASK_TMUX_SESSION)
}

/// What a resolution pass needs, taken at its start.
#[derive(Clone, Debug)]
pub struct ResolutionJob {
    pub vault_root: String,
    pub misses: Vec<String>,
    pub primed_at: u64,
}

/// What a filing pass needs, taken at its start.
#[derive(Clone, Debug)]
pub struct FilingJob {
    pub vault_root: String,
    pub sessions: Vec<SessionToFile>,
    pub cwd_counts: HashMap<String, HashMap<String, i64>>,
    pub known: HashMap<String, Option<String>>,
    pub primed_at: u64,
    pub home: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilingResult {
    pub filed: HashMap<String, Option<String>>,
    pub resolved: HashMap<String, Option<String>>,
}

/// Swift publishes `projects` and `filingGeneration`. This service is a
/// plain value behind the app's lock and holds no listeners; every writer in
/// the app calls `ui::projects::changed` after its write instead (slice D1).
pub struct VaultProjectService {
    vault_path: Option<PathBuf>,
    projects: Vec<VaultProject>,
    /// Bumped when a published scan changes the filing claims; the two
    /// caches are emptied with it. Swift's `&+=` wraps, as `wrapping_add`.
    filing_generation: u64,
    filed_against: Option<HashMap<String, Claims>>,
    /// Bumped at the start of every scan; only the newest scan publishes.
    scan_generation: u64,
    /// cwd to folder name; `Some(None)` records a cwd that is no project's.
    cwd_folder_cache: HashMap<String, Option<String>>,
    /// Session id to folder name, as `filing::resolve_folder` filed it.
    session_folder_cache: HashMap<String, Option<String>>,
    repo_key: RepoKey,
}

impl VaultProjectService {
    pub fn new(repo_key: RepoKey) -> Self {
        VaultProjectService {
            vault_path: None,
            projects: Vec::new(),
            filing_generation: 0,
            filed_against: None,
            scan_generation: 0,
            cwd_folder_cache: HashMap::new(),
            session_folder_cache: HashMap::new(),
            repo_key,
        }
    }

    /// With the app's git lookup, `RepoLocator::shared()`.
    pub fn shared_locator() -> Self {
        Self::new(Arc::new(|cwd: &str| RepoLocator::shared().key(cwd)))
    }

    pub fn projects(&self) -> &[VaultProject] {
        &self.projects
    }

    pub fn filing_generation(&self) -> u64 {
        self.filing_generation
    }

    pub fn vault_path(&self) -> Option<&Path> {
        self.vault_path.as_deref()
    }

    /// `start(vaultPath:)` without the watcher: set the vault and scan it.
    pub fn start(&mut self, vault_path: Option<PathBuf>) {
        self.vault_path = vault_path;
        self.refresh();
    }

    /// The first half of `start(vaultPath:)`: the vault is set at once, so
    /// whoever files a session before the scan ends files it by this
    /// vault's claims, as Swift's `start` leaves it. The caller then rescans
    /// ([`crate::projects::actions::rescan`]), the service unlocked.
    pub fn point_at(&mut self, vault_path: Option<PathBuf>) {
        self.vault_path = vault_path;
    }

    // MARK: - Scanning

    /// The start of `refresh()`: a new generation, and the vault to scan.
    /// With no vault the list is emptied at once and there is nothing to
    /// scan.
    pub fn begin_scan(&mut self) -> Option<(u64, PathBuf)> {
        self.scan_generation = self.scan_generation.wrapping_add(1);
        match &self.vault_path {
            Some(v) => Some((self.scan_generation, v.clone())),
            None => {
                self.projects.clear();
                None
            }
        }
    }

    /// The end of `refresh()`: publish `out` only if no later scan began.
    pub fn finish_scan(&mut self, generation: u64, out: Vec<VaultProject>) -> bool {
        if generation != self.scan_generation {
            return false;
        }
        let active = out.iter().filter(|p| p.is_active()).count();
        crate::log::public(
            "VaultProjectService",
            crate::log::Level::Info,
            &format!("vault projects refreshed: {} total, {active} active", out.len()),
        );
        self.publish(out);
        true
    }

    /// One whole scan, blocking.
    pub fn refresh(&mut self) {
        if let Some((generation, vault)) = self.begin_scan() {
            let out = VaultProject::scan(&vault);
            self.finish_scan(generation, out);
        }
    }

    /// `currentProjects`: the projects, scanning once when none have been
    /// published and a vault is set. There is no scan in flight to wait
    /// for here, since `refresh` blocks.
    pub fn current_projects(&mut self) -> &[VaultProject] {
        if self.projects.is_empty() && self.vault_path.is_some() {
            self.refresh();
        }
        &self.projects
    }

    /// The one write of the projects. A change of filing claims empties both
    /// caches (unless it is the first publish) and bumps the filing
    /// generation.
    fn publish(&mut self, out: Vec<VaultProject>) {
        let claims = filing_claims(&out);
        self.projects = out;
        if self.filed_against.as_ref() == Some(&claims) {
            return;
        }
        if self.filed_against.is_some() {
            self.cwd_folder_cache.clear();
            self.session_folder_cache.clear();
        }
        self.filed_against = Some(claims);
        self.filing_generation = self.filing_generation.wrapping_add(1);
    }

    /// `insertProject`: one project parsed from `folder`, replacing any of
    /// the same name, sorted into place, without a full scan.
    pub fn insert_project(&mut self, folder: &Path) -> Option<VaultProject> {
        let p = VaultProject::parse_folder(folder)?;
        let mut out: Vec<VaultProject> = self.projects.iter().filter(|q| q.name != p.name).cloned().collect();
        out.push(p.clone());
        self.publish(sorted(out));
        Some(p)
    }

    // MARK: - cwd to folder

    /// The start of `primeResolution`: the cwds not yet cached. None when
    /// there is no vault or nothing to resolve.
    pub fn begin_resolution(&self, cwds: &[String]) -> Option<ResolutionJob> {
        let vault_root = self.vault_path.as_ref()?.to_string_lossy().into_owned();
        let mut misses: Vec<String> = cwds.iter().filter(|c| !self.cwd_folder_cache.contains_key(*c)).cloned().collect();
        misses.sort();
        misses.dedup();
        if misses.is_empty() {
            return None;
        }
        Some(ResolutionJob { vault_root, misses, primed_at: self.filing_generation })
    }

    /// The work of `primeResolution`: each miss by the one rule.
    pub fn resolve_misses(job: &ResolutionJob, repo_key: &RepoKey) -> HashMap<String, Option<String>> {
        job.misses
            .iter()
            .map(|cwd| (cwd.clone(), resolver::resolve_folder(cwd, &job.vault_root, |c| repo_key(c))))
            .collect()
    }

    /// The end of `primeResolution`: results resolved against claims that a
    /// newer scan replaced are dropped, never cached.
    pub fn merge_resolution(&mut self, primed_at: u64, resolved: HashMap<String, Option<String>>) -> bool {
        if primed_at != self.filing_generation {
            return false;
        }
        self.cwd_folder_cache.extend(resolved);
        true
    }

    pub fn prime_resolution(&mut self, cwds: &[String]) {
        if let Some(job) = self.begin_resolution(cwds) {
            let resolved = Self::resolve_misses(&job, &self.repo_key);
            self.merge_resolution(job.primed_at, resolved);
        }
    }

    /// `folderName(forCwd:)`: the cached folder, None when unclaimed or not
    /// yet primed.
    pub fn folder_name(&self, cwd: &str) -> Option<String> {
        self.cwd_folder_cache.get(cwd).cloned().flatten()
    }

    // MARK: - Session filing

    /// The start of `primeFiling`. None when there is no vault or no
    /// session.
    pub fn begin_filing(
        &self,
        sessions: Vec<SessionToFile>,
        cwd_counts: HashMap<String, HashMap<String, i64>>,
        home: &str,
    ) -> Option<FilingJob> {
        let vault_root = self.vault_path.as_ref()?.to_string_lossy().into_owned();
        if sessions.is_empty() {
            return None;
        }
        Some(FilingJob {
            vault_root,
            sessions,
            cwd_counts,
            known: self.cwd_folder_cache.clone(),
            primed_at: self.filing_generation,
            home: home.to_string(),
        })
    }

    /// The work of `primeFiling`: each session with an id filed by
    /// `filing::resolve_folder`, its claim read from its own host's claims
    /// directory and a claimed folder kept only while it is a directory in
    /// the vault. Directory resolutions are reused from the cache, then
    /// from this pass, and returned for the cache.
    pub fn file_sessions(job: &FilingJob, repo_key: &RepoKey) -> FilingResult {
        let resolved = std::cell::RefCell::new(HashMap::<String, Option<String>>::new());
        let resolve = |cwd: &str| -> Option<String> {
            if let Some(hit) = job.known.get(cwd) {
                return hit.clone();
            }
            if let Some(hit) = resolved.borrow().get(cwd) {
                return hit.clone();
            }
            let folder = resolver::resolve_folder(cwd, &job.vault_root, |c| repo_key(c));
            resolved.borrow_mut().insert(cwd.to_string(), folder.clone());
            folder
        };
        let project_exists = |folder: &str| Path::new(&job.vault_root).join(folder).is_dir();
        let empty = HashMap::new();
        let mut filed = HashMap::new();
        for s in job.sessions.iter().filter(|s| !s.session_id.is_empty()) {
            let claims_dir = s.host.claims_dir(&job.home);
            let folder = filing::resolve_folder(
                read_claim(&s.session_id, Path::new(&claims_dir)).as_ref(),
                job.cwd_counts.get(&s.session_id).unwrap_or(&empty),
                &s.cwd,
                s.host,
                &job.home,
                &project_exists,
                &resolve,
            );
            filed.insert(s.session_id.clone(), folder);
        }
        FilingResult { filed, resolved: resolved.into_inner() }
    }

    /// The end of `primeFiling`, under the same guard as resolution.
    pub fn merge_filing(&mut self, primed_at: u64, result: FilingResult) -> bool {
        if primed_at != self.filing_generation {
            return false;
        }
        self.cwd_folder_cache.extend(result.resolved);
        self.session_folder_cache.extend(result.filed);
        true
    }

    pub fn prime_filing(
        &mut self,
        sessions: Vec<SessionToFile>,
        cwd_counts: HashMap<String, HashMap<String, i64>>,
        home: &str,
    ) {
        if let Some(job) = self.begin_filing(sessions, cwd_counts, home) {
            let result = Self::file_sessions(&job, &self.repo_key);
            self.merge_filing(job.primed_at, result);
        }
    }

    /// `primeLive`: the cwds of the live roster and of lost tree rows, then
    /// the filing of `history` and every live session with an id.
    pub fn prime_live(
        &mut self,
        agents: &[AgentSession],
        lost_tree_cwds: &[String],
        history: Vec<SessionToFile>,
        cwd_counts: HashMap<String, HashMap<String, i64>>,
        home: &str,
    ) {
        let (cwds, all) = Self::live_inputs(agents, lost_tree_cwds, history);
        self.prime_resolution(&cwds);
        self.prime_filing(all, cwd_counts, home);
    }

    /// `primeLive` on the service the panel shares. Swift's `primeLive`
    /// awaits its git lookups off the main actor, so the main actor never
    /// waits on them; here the lock is taken only to start and to merge each
    /// step, and released across the lookups (as `actions::rescan` does for
    /// a scan), so a main thread `lock()` waits only on in-memory work.
    pub fn prime_live_shared(
        service: &std::sync::Mutex<Self>,
        agents: &[AgentSession],
        lost_tree_cwds: &[String],
        history: Vec<SessionToFile>,
        cwd_counts: HashMap<String, HashMap<String, i64>>,
        home: &str,
    ) {
        let (cwds, all) = Self::live_inputs(agents, lost_tree_cwds, history);
        Self::prime_resolution_shared(service, &cwds);
        Self::prime_filing_shared(service, all, cwd_counts, home);
    }

    /// `prime_resolution` on the shared service, unlocked across git.
    pub fn prime_resolution_shared(service: &std::sync::Mutex<Self>, cwds: &[String]) {
        let lock = || service.lock().unwrap_or_else(|e| e.into_inner());
        let (job, repo_key) = {
            let s = lock();
            (s.begin_resolution(cwds), s.repo_key.clone())
        };
        if let Some(job) = job {
            let resolved = Self::resolve_misses(&job, &repo_key);
            lock().merge_resolution(job.primed_at, resolved);
        }
    }

    /// `prime_filing` on the shared service, unlocked across git and the
    /// claims directories.
    pub fn prime_filing_shared(
        service: &std::sync::Mutex<Self>,
        sessions: Vec<SessionToFile>,
        cwd_counts: HashMap<String, HashMap<String, i64>>,
        home: &str,
    ) {
        let lock = || service.lock().unwrap_or_else(|e| e.into_inner());
        let (job, repo_key) = {
            let s = lock();
            (s.begin_filing(sessions, cwd_counts, home), s.repo_key.clone())
        };
        if let Some(job) = job {
            let result = Self::file_sessions(&job, &repo_key);
            lock().merge_filing(job.primed_at, result);
        }
    }

    /// What `primeLive` resolves and files: the repo cwds of the roster and
    /// of the lost trees, then `history` and every live session with an id.
    fn live_inputs(
        agents: &[AgentSession],
        lost_tree_cwds: &[String],
        history: Vec<SessionToFile>,
    ) -> (Vec<String>, Vec<SessionToFile>) {
        let cwds: Vec<String> = agents
            .iter()
            .map(|a| a.cwd.as_str())
            .chain(lost_tree_cwds.iter().map(String::as_str))
            .map(|c| repo_cwd(c).to_string())
            .filter(|c| !c.is_empty())
            .collect();
        let live = agents.iter().filter_map(|a| {
            a.session_id.as_ref().map(|sid| SessionToFile {
                session_id: sid.clone(),
                cwd: a.cwd.clone(),
                host: if a.is_imac() { SessionHost::IMac } else { SessionHost::Mac },
            })
        });
        (cwds, history.into_iter().chain(live).collect())
    }

    /// `folder(forSession:cwd:)`: the filed folder of a session filing has
    /// seen, else its start directory's (worktrees collapsed).
    pub fn folder_for_session(&self, session_id: Option<&str>, cwd: &str) -> Option<String> {
        if let Some(filed) = session_id.and_then(|sid| self.session_folder_cache.get(sid)) {
            return filed.clone();
        }
        let repo = repo_cwd(cwd);
        if repo.is_empty() {
            None
        } else {
            self.folder_name(repo)
        }
    }

    /// `tabProject(forSession:cwd:)`: the name a session's tab shows, the row
    /// the panel files it under, a project's folder or "General"; None while
    /// the session is not filed yet (`prime_live` has not seen it), so the
    /// tab never shows "General" for a session a claim files a moment later.
    pub fn tab_project(&self, session_id: Option<&str>, cwd: &str) -> Option<String> {
        let named = |folder: &Option<String>| folder.clone().unwrap_or_else(|| GENERAL_TITLE.to_string());
        if let Some(filed) = session_id.and_then(|sid| self.session_folder_cache.get(sid)) {
            return Some(named(filed));
        }
        match repo_cwd(cwd) {
            "" => Some(GENERAL_TITLE.to_string()),
            repo => self.cwd_folder_cache.get(repo).map(named),
        }
    }

    /// `tabColor(forSession:cwd:)`: the color a session's tab and pane wear,
    /// its project's (the color of the project's launch directory, which its
    /// row's lines are drawn in), so a session started in another folder and
    /// filed under a project by a claim matches that project in the panel.
    /// None for a session filed under no project, or under one with no launch
    /// directory: its own folder colors it then, as `pane_color::session`
    /// has it.
    pub fn tab_color(&self, session_id: Option<&str>, cwd: &str) -> Option<String> {
        let name = self.folder_for_session(session_id, cwd)?;
        let launch = self.projects.iter().find(|p| p.name == name)?.primary_cwd()?;
        Some(pane_color::color(&pane_color::folder_of(&launch)).hex())
    }

    // MARK: - Live sessions per project

    fn is_badged(state: Option<AgentDisplayState>) -> bool {
        matches!(state, Some(AgentDisplayState::Working | AgentDisplayState::NeedsInput | AgentDisplayState::Idle))
    }

    /// `liveSessionsByFolder`: folder name to its running sessions in the
    /// three badged states, the box session left out. Unsorted.
    pub fn live_sessions_by_folder<'a>(&self, agents: &'a [AgentSession]) -> HashMap<String, Vec<&'a AgentSession>> {
        let mut map: HashMap<String, Vec<&AgentSession>> = HashMap::new();
        for a in agents {
            if is_box_session(a.gate_host(), a.gate_tmux.as_deref()) {
                continue;
            }
            if !a.is_alive || a.cwd.is_empty() {
                continue;
            }
            let Some(folder) = self.folder_for_session(a.session_id.as_deref(), &a.cwd) else { continue };
            if !Self::is_badged(a.live_state()) {
                continue;
            }
            map.entry(folder).or_default().push(a);
        }
        map
    }

    /// `generalSessions`: running sessions in a badged state filed under no
    /// project, the box session left out.
    pub fn general_sessions<'a>(&self, agents: &'a [AgentSession]) -> Vec<&'a AgentSession> {
        agents
            .iter()
            .filter(|a| {
                a.is_alive
                    && Self::is_badged(a.live_state())
                    && !is_box_session(a.gate_host(), a.gate_tmux.as_deref())
                    && (a.cwd.is_empty() || self.folder_for_session(a.session_id.as_deref(), &a.cwd).is_none())
            })
            .collect()
    }

    /// `liveSessions(forFolders:)`: the folders' live sessions merged, the
    /// later of `updated_at` and `transcript_mtime` first. Swift's `sorted`
    /// is not stable; this sort is, so ties keep the folders' order.
    pub fn live_sessions_for_folders<'a>(&self, folders: &[String], agents: &'a [AgentSession]) -> Vec<&'a AgentSession> {
        let recency =
            |a: &AgentSession| a.updated_at.unwrap_or(DISTANT_PAST).max(a.transcript_mtime.unwrap_or(DISTANT_PAST));
        let by_folder = self.live_sessions_by_folder(agents);
        let mut out: Vec<&AgentSession> = folders.iter().flat_map(|f| by_folder.get(f).cloned().unwrap_or_default()).collect();
        out.sort_by(|a, b| recency(b).partial_cmp(&recency(a)).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    fn no_repo() -> RepoKey {
        Arc::new(|_: &str| None)
    }

    fn project(vault: &Path, name: &str, cwds: &[&str]) {
        let dir = vault.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let list = cwds.iter().map(|c| format!("  - {c}\n")).collect::<String>();
        std::fs::write(dir.join("Tasks.md"), format!("---\nproject: {name}\nstatus: active\ncwds:\n{list}---\n\n## Active\n")).unwrap();
    }

    fn agent(id: &str, cwd: &str, state: &str, sid: Option<&str>) -> AgentSession {
        AgentSession {
            id: id.into(),
            cwd: cwd.into(),
            raw_state: state.into(),
            is_alive: true,
            session_id: sid.map(str::to_string),
            ..Default::default()
        }
    }

    fn service(vault: &Path) -> VaultProjectService {
        let mut s = VaultProjectService::new(no_repo());
        s.start(Some(vault.to_path_buf()));
        s
    }

    #[test]
    fn a_scan_publishes_only_when_it_is_the_newest() {
        let t = TempDir::new("svc-scan");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = VaultProjectService::new(no_repo());
        s.vault_path = Some(t.path().to_path_buf());
        let (old, _) = s.begin_scan().unwrap();
        let (new, vault) = s.begin_scan().unwrap();
        assert!(s.finish_scan(new, VaultProject::scan(&vault)));
        assert!(!s.finish_scan(old, Vec::new()));
        assert_eq!(s.projects().len(), 1);
        s.vault_path = None;
        assert!(s.begin_scan().is_none());
        assert!(s.projects().is_empty());
    }

    /// A tab is named for its session's row once the session is filed, never
    /// before, and wears its project's color wherever it was started.
    #[test]
    fn a_tab_wears_its_projects_name_and_color_once_filed() {
        let t = TempDir::new("svc-tabs");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = service(t.path());
        assert_eq!(s.tab_project(Some("s1"), "/w/loupe"), None, "not filed yet");
        assert_eq!(s.tab_project(None, ""), Some("General".into()), "no folder at all");
        s.prime_resolution(&["/w/loupe".into(), "/elsewhere".into()]);
        let loupe = pane_color::color("loupe").hex();
        assert_eq!(s.tab_project(Some("s1"), "/w/loupe"), Some("Loupe".into()));
        assert_eq!(s.tab_color(Some("s1"), "/w/loupe"), Some(loupe.clone()));
        assert_eq!(s.tab_project(Some("s2"), "/elsewhere"), Some("General".into()));
        assert_eq!(s.tab_color(Some("s2"), "/elsewhere"), None);
        // Filed by a claim: the project's name and color, not the folder's.
        s.session_folder_cache.insert("s2".into(), Some("Loupe".into()));
        s.session_folder_cache.insert("s1".into(), None);
        assert_eq!(s.tab_project(Some("s2"), "/elsewhere"), Some("Loupe".into()));
        assert_eq!(s.tab_color(Some("s2"), "/elsewhere"), Some(loupe));
        assert_eq!(s.tab_project(Some("s1"), "/w/loupe"), Some("General".into()));
        assert_eq!(s.tab_color(Some("s1"), "/w/loupe"), None);
    }

    /// Pointed at a vault, the service files by its claims before any scan
    /// has published, so the first titling pass at launch, which may run
    /// before the vault scan ends, knows each session's project.
    #[test]
    fn a_service_files_from_the_moment_its_vault_is_set() {
        let t = TempDir::new("svc-point");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = VaultProjectService::new(no_repo());
        s.point_at(Some(t.path().to_path_buf()));
        assert!(s.projects().is_empty());
        s.prime_resolution(&["/w/loupe".into()]);
        assert_eq!(s.folder_name("/w/loupe").as_deref(), Some("Loupe"));
        let shared = std::sync::Mutex::new(s);
        assert!(crate::projects::actions::rescan(&shared));
        let mut s = shared.into_inner().unwrap();
        assert_eq!((s.filing_generation(), s.projects().len()), (1, 1));
        s.point_at(None);
        assert!(s.begin_scan().is_none() && s.projects().is_empty());
    }

    #[test]
    fn a_change_of_claims_empties_the_filing_caches() {
        let t = TempDir::new("svc-claims");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = service(t.path());
        assert_eq!(s.filing_generation(), 1);
        s.prime_resolution(&["/w/loupe".into(), "/w/other".into()]);
        assert_eq!(s.folder_name("/w/loupe").as_deref(), Some("Loupe"));
        assert_eq!(s.folder_name("/w/other"), None);
        // The same claims again: the caches stay.
        s.refresh();
        assert_eq!(s.filing_generation(), 1);
        assert_eq!(s.folder_name("/w/loupe").as_deref(), Some("Loupe"));
        // A new project claims /w/other: refiled.
        project(t.path(), "Other", &["/w/other"]);
        s.refresh();
        assert_eq!(s.filing_generation(), 2);
        assert_eq!(s.folder_name("/w/loupe"), None);
        s.prime_resolution(&["/w/other".into()]);
        assert_eq!(s.folder_name("/w/other").as_deref(), Some("Other"));
    }

    #[test]
    fn a_resolution_against_replaced_claims_is_dropped() {
        let t = TempDir::new("svc-stale");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = service(t.path());
        let job = s.begin_resolution(&["/w/loupe".into()]).unwrap();
        let resolved = VaultProjectService::resolve_misses(&job, &no_repo());
        project(t.path(), "Other", &["/w/other"]);
        s.refresh();
        assert!(!s.merge_resolution(job.primed_at, resolved));
        assert_eq!(s.folder_name("/w/loupe"), None);
        // Cached cwds are not asked again.
        s.prime_resolution(&["/w/loupe".into()]);
        assert!(s.begin_resolution(&["/w/loupe".into()]).is_none());
    }

    #[test]
    fn a_new_project_is_listed_at_once() {
        let t = TempDir::new("svc-insert");
        project(t.path(), "Zeta", &[]);
        let mut s = service(t.path());
        project(t.path(), "Alpha", &["/w/alpha"]);
        let p = s.insert_project(&t.path().join("Alpha")).unwrap();
        assert_eq!(p.name, "Alpha");
        // Both active with no `updated:`, so the sort keeps Zeta first.
        assert_eq!(s.projects().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Zeta", "Alpha"]);
        assert_eq!(s.filing_generation(), 2);
        assert!(s.insert_project(&t.path().join("Missing")).is_none());
    }

    #[test]
    fn a_claim_files_a_session_and_the_rest_fall_back_to_their_directory() {
        let t = TempDir::new("svc-filing");
        let vault = t.path().join("vault");
        let home = t.path().join("home");
        project(&vault, "Loupe", &["/w/loupe"]);
        project(&vault, "Claimed", &[]);
        let claims = home.join(".claude/session-projects");
        std::fs::create_dir_all(&claims).unwrap();
        std::fs::write(claims.join("s-1.json"), r#"{"folder": "Claimed"}"#).unwrap();
        std::fs::write(claims.join("s-2.json"), r#"{"folder": "Gone"}"#).unwrap();
        let mut s = service(&vault);
        let home = home.to_string_lossy().into_owned();
        let mac = |sid: &str, cwd: &str| SessionToFile { session_id: sid.into(), cwd: cwd.into(), host: SessionHost::Mac };
        let mut counts = HashMap::new();
        counts.insert("s-3".to_string(), HashMap::from([("/w/loupe/src".to_string(), 3_i64), ("/w/x".to_string(), 1)]));
        s.prime_filing(
            vec![mac("s-1", "/w/loupe"), mac("s-2", "/w/loupe/.claude/worktrees/a"), mac("s-3", "/w/x"), mac("", "/w/loupe")],
            counts,
            &home,
        );
        assert_eq!(s.folder_for_session(Some("s-1"), "/w/loupe").as_deref(), Some("Claimed"));
        assert_eq!(s.folder_for_session(Some("s-2"), "").as_deref(), Some("Loupe"));
        assert_eq!(s.folder_for_session(Some("s-3"), "/w/x").as_deref(), Some("Loupe"));
        // Unseen: its directory, primed by the filing pass.
        assert_eq!(s.folder_for_session(Some("s-9"), "/w/loupe").as_deref(), Some("Loupe"));
        assert_eq!(s.folder_for_session(None, ""), None);
    }

    #[test]
    fn live_sessions_are_grouped_by_project_and_the_rest_are_general() {
        let t = TempDir::new("svc-live");
        project(t.path(), "Loupe", &["/w/loupe"]);
        let mut s = service(t.path());
        let mut a = vec![
            agent("a", "/w/loupe", "working", Some("sa")),
            agent("b", "/w/loupe/.claude/worktrees/x", "idle", None),
            agent("c", "/w/loupe", "mystery", None),
            agent("d", "/w/elsewhere", "needs_input", None),
            agent("e", "", "working", None),
            agent("f", "/w/loupe", "working", None),
            agent("g", "/w/loupe", "working", None),
        ];
        a[0].updated_at = Some(10.0);
        a[1].transcript_mtime = Some(20.0);
        a[5].is_alive = false;
        a[6].template = Some(AgentSession::gate_template(SessionHost::Mac).into());
        a[6].gate_tmux = Some("rc-ask".into());
        let home = t.path().join("home").to_string_lossy().into_owned();
        s.prime_live(&a, &[], Vec::new(), HashMap::new(), &home);
        let by = s.live_sessions_by_folder(&a);
        let mut ids: Vec<&str> = by["Loupe"].iter().map(|x| x.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(by.len(), 1);
        let general: Vec<&str> = s.general_sessions(&a).iter().map(|x| x.id.as_str()).collect();
        assert_eq!(general, ["d", "e"]);
        let ordered: Vec<&str> = s.live_sessions_for_folders(&["Loupe".into()], &a).iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ordered, ["b", "a"]);
    }

    #[test]
    fn the_shared_prime_leaves_the_service_unlocked_while_git_is_asked() {
        use std::sync::mpsc;
        use std::sync::Mutex;
        let t = TempDir::new("svc-shared");
        project(t.path(), "Loupe", &["/w/loupe"]);
        // A `repo:` claim, so an unclaimed cwd asks git for its remote.
        let remote = t.path().join("Remote");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::write(remote.join("Tasks.md"), "---\nproject: Remote\nstatus: active\nrepo: github.com/x/remote\n---\n").unwrap();
        let (asked_tx, asked_rx) = mpsc::channel::<String>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let (asked_tx, go_rx) = (Mutex::new(asked_tx), Mutex::new(go_rx));
        // The git lookup reports that it was asked, then waits to be let go.
        let slow: RepoKey = Arc::new(move |cwd: &str| {
            asked_tx.lock().unwrap().send(cwd.to_string()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
            None
        });
        let mut s = VaultProjectService::new(slow);
        s.start(Some(t.path().to_path_buf()));
        let shared = Arc::new(Mutex::new(s));
        let agents = vec![agent("a", "/w/loupe", "working", Some("sa")), agent("b", "/w/elsewhere", "idle", Some("sb"))];
        let home = t.path().join("home").to_string_lossy().into_owned();
        let worker = {
            let (shared, agents, home) = (shared.clone(), agents.clone(), home.clone());
            std::thread::spawn(move || {
                VaultProjectService::prime_live_shared(&shared, &agents, &[], Vec::new(), HashMap::new(), &home)
            })
        };
        // Every lookup the pass makes finds the service free to lock.
        let mut asked = vec![];
        loop {
            match asked_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(cwd) => {
                    assert!(shared.try_lock().is_ok(), "the service is locked while git is asked for {cwd}");
                    asked.push(cwd);
                    go_tx.send(()).unwrap();
                }
                Err(_) if worker.is_finished() => break,
                Err(_) => {}
            }
        }
        worker.join().unwrap();
        assert_eq!(asked, ["/w/elsewhere"], "the claimed cwd needs no lookup, and the resolved one is not asked again");
        let s = shared.lock().unwrap();
        assert_eq!(s.folder_name("/w/loupe").as_deref(), Some("Loupe"));
        assert_eq!(s.folder_for_session(Some("sa"), "").as_deref(), Some("Loupe"));
        assert_eq!(s.folder_for_session(Some("sb"), "/w/elsewhere"), None);
        // The same result as the locked prime.
        let mut plain = VaultProjectService::new(no_repo());
        plain.start(Some(t.path().to_path_buf()));
        plain.prime_live(&agents, &[], Vec::new(), HashMap::new(), &home);
        assert_eq!(plain.folder_name("/w/elsewhere"), s.folder_name("/w/elsewhere"));
        assert_eq!(plain.folder_for_session(Some("sa"), ""), s.folder_for_session(Some("sa"), ""));
    }

    #[test]
    fn the_box_session_is_the_macs_rc_ask_only() {
        assert!(is_box_session(Some(SessionHost::Mac), Some("rc-ask")));
        assert!(is_box_session(Some(SessionHost::Mac), Some(crate::terminal::ASK_TMUX_SESSION)), "one name, written once");
        assert!(!is_box_session(Some(SessionHost::IMac), Some("rc-ask")));
        assert!(!is_box_session(Some(SessionHost::Mac), Some("rc-loupe")));
        assert!(!is_box_session(None, Some("rc-ask")));
    }
}
