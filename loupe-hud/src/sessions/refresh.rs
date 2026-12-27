//! The History list's refresh (`SessionHistoryService`): the pieces of
//! [`super::history`] and [`super::scan`] composed as the Swift service
//! composes them. Ported from
//! helpers/LoupeHUD/Services/SessionHistoryService.swift.
//!
//! - [`SessionHistory::refresh`]: scan both hosts now, from the iMac's
//!   mirror as it stands, then bring the mirror up to date in the background
//!   and scan again if it changed. The listing never waits for the iMac.
//! - A scan: the cached head verdicts, the live session ids, the scan over
//!   every host's projects directory (with the sidecar titles), the changed
//!   and removed head verdicts saved, then the index pass and the titling
//!   pass. Overlapping scans run as one: a scan asked for while one runs
//!   waits for that one and starts none.
//! - The mirror: one run at a time; its signature before and after; each
//!   result logged; a rescan when the signature changed, even after a
//!   failed run or one stopped at its limit.
//! - The index pass and the titling pass: one of each at a time, a scan
//!   during a pass picked up by the next scan. The index pass publishes the
//!   working directory tallies and runs a live query again.
//! - [`SessionHistory::start_periodic_refresh`]: a refresh every
//!   `SessionTitleSchedule::REFRESH_EVERY`, whatever the panel does.
//!   Idempotent.
//!
//! Threads where Swift has the main actor and tasks: `refresh` and
//! `rescan` block their caller for the scan (Swift awaits it); the mirror
//! run, the index pass, the titling pass, a search and the timer each run
//! on a thread of their own. The published state is read with
//! [`SessionHistory::state`]; [`HistoryHooks::changed`] is called, on
//! whichever of those threads changed it, after every change, so whoever
//! draws the list must move to its UI thread there (Swift publishes on the
//! main actor). The logs go to stderr, as the rest of the crate's.
//!
//! The vault projects' filing (`VaultProjectService.primeFiling` and
//! `folder(forSession:cwd:)`, slice S3) and the live session ids
//! (`AgentsService`, slice S4) come in through [`HistoryHooks`]; without
//! them a titling pass files nothing and the scan knows no live session,
//! as Swift does while `vaultProjects` is nil and `liveSessionIds` is the
//! empty default.

use super::history::{delete_session, mirror_pass, relabel, title_candidates, ClaudeTitleGenerator, CwdTallies,
                     SessionSearchResult, SessionTitler, TranscriptIndex};
use super::host::{IMacMirror, MirrorOutcome};
use super::scan::{CachedHead, ScanResult, SessionInfo, SessionScan};
use crate::procs::gate::SessionHost;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

/// Session id → working directory → how many of its records ran there.
pub type CwdCounts = HashMap<String, HashMap<String, i64>>;

/// The scan of one refresh, given the cached head verdicts and the live
/// session ids. The real one is [`SessionHistory::host_scanner`].
pub type Scanner = Box<dyn Fn(&HashMap<String, CachedHead>, &HashSet<String>) -> ScanResult + Send + Sync>;

/// The iMac's mirror as the refresh uses it. The real one is
/// [`IMacMirrorAt`].
pub trait Mirror: Send + Sync {
    fn signature(&self) -> u64;
    fn run(&self) -> MirrorOutcome;
}

/// [`IMacMirror`] at its root (`SessionHost::imac_mirror_root`).
pub struct IMacMirrorAt(pub String);

impl Mirror for IMacMirrorAt {
    fn signature(&self) -> u64 {
        IMacMirror::signature(&self.0)
    }
    fn run(&self) -> MirrorOutcome {
        IMacMirror::run(&self.0)
    }
}

/// What the rest of the HUD gives the refresh.
pub struct HistoryHooks {
    /// The ids of the sessions running now (`liveSessionIds`): the scan
    /// lists a running session that was never used, so it gets a title.
    pub live_session_ids: Box<dyn Fn() -> HashSet<String> + Send + Sync>,
    /// Each listed session's filed vault project, by id, given the sessions
    /// and the working directory tallies: S3's `primeFiling` and then
    /// `folder(forSession:cwd:)`. A session with no project is left out.
    pub filed: Box<dyn Fn(&[SessionInfo], &CwdCounts) -> HashMap<String, String> + Send + Sync>,
    /// Called after every change to the published state.
    pub changed: Box<dyn Fn() + Send + Sync>,
}

impl Default for HistoryHooks {
    fn default() -> Self {
        HistoryHooks {
            live_session_ids: Box::new(HashSet::new),
            filed: Box::new(|_, _| HashMap::new()),
            changed: Box::new(|| {}),
        }
    }
}

/// The service's published state.
#[derive(Clone, Debug, Default)]
pub struct HistoryState {
    pub sessions: Vec<SessionInfo>,
    pub is_loading: bool,
    /// Session id → its hit, for the current query.
    pub search_results: HashMap<String, SessionSearchResult>,
    pub is_searching: bool,
    /// The index's working directory tallies and their generation, which a
    /// view keys its re-filing on (`transcriptCwdCounts`,
    /// `transcriptCwdGeneration`).
    pub tallies: CwdTallies,
}

/// A scan in progress, which a scan asked for meanwhile waits on.
#[derive(Default)]
struct Flight {
    done: Mutex<bool>,
    finished: Condvar,
}

impl Flight {
    fn wait(&self) {
        let mut done = self.done.lock().unwrap_or_else(|p| p.into_inner());
        while !*done {
            done = self.finished.wait(done).unwrap_or_else(|p| p.into_inner());
        }
    }
    fn finish(&self) {
        *self.done.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.finished.notify_all();
    }
}

/// `SessionHistoryService`.
pub struct SessionHistory {
    state: Mutex<HistoryState>,
    current_query: Mutex<String>,
    /// Bumped by every search, so a search overtaken by a later one
    /// publishes nothing (Swift cancels its task).
    search_generation: AtomicU64,
    index: Arc<TranscriptIndex>,
    titler: Mutex<SessionTitler>,
    scanner: Scanner,
    mirror: Box<dyn Mirror>,
    hooks: HistoryHooks,
    in_flight: Mutex<Option<Arc<Flight>>>,
    mirror_running: AtomicBool,
    index_running: AtomicBool,
    title_running: AtomicBool,
    periodic: AtomicBool,
    refresh_every: Duration,
}

impl SessionHistory {
    /// The service on this machine's own files: the index at
    /// `TranscriptIndex::default_path`, the claude titler, the scan over
    /// every host's projects directory and the iMac's mirror.
    pub fn new(home: &str, hooks: HistoryHooks) -> Arc<Self> {
        Self::with_parts(
            Arc::new(TranscriptIndex::open(&TranscriptIndex::default_path(home))),
            SessionTitler::new(home, Box::new(ClaudeTitleGenerator::new(home))),
            Self::host_scanner(home),
            Box::new(IMacMirrorAt(SessionHost::imac_mirror_root(home))),
            hooks,
            Duration::from_secs_f64(super::scan::SessionTitleSchedule::REFRESH_EVERY),
        )
    }

    pub fn with_parts(index: Arc<TranscriptIndex>, titler: SessionTitler, scanner: Scanner, mirror: Box<dyn Mirror>,
                      hooks: HistoryHooks, refresh_every: Duration) -> Arc<Self> {
        Arc::new(SessionHistory {
            state: Mutex::new(HistoryState::default()),
            current_query: Mutex::new(String::new()),
            search_generation: AtomicU64::new(0),
            index,
            titler: Mutex::new(titler),
            scanner,
            mirror,
            hooks,
            in_flight: Mutex::new(None),
            mirror_running: AtomicBool::new(false),
            index_running: AtomicBool::new(false),
            title_running: AtomicBool::new(false),
            periodic: AtomicBool::new(false),
            refresh_every,
        })
    }

    /// The scan of every host in `SessionHost::ALL` order, each over its
    /// `projects_dir`, with the sidecar titles read afresh each time.
    pub fn host_scanner(home: &str) -> Scanner {
        let home = home.to_string();
        Box::new(move |heads, live| {
            let roots: Vec<(SessionHost, String)> =
                SessionHost::ALL.iter().map(|h| (*h, h.projects_dir(&home))).collect();
            SessionScan::scan(&roots, heads, &SessionScan::load_sidecar_titles(&home), live, &home)
        })
    }

    /// A service that only reads (`loupe-hud --render`): the index opened
    /// untouched, no title made, the iMac's mirror left as it stands. Only
    /// [`Self::load_read_only`] is meant to be called on it.
    pub fn read_only(home: &str, hooks: HistoryHooks) -> Arc<Self> {
        struct NoTitles;
        impl super::history::TitleGenerator for NoTitles {
            fn available(&self) -> bool {
                false
            }
            fn generate(&self, _: &super::scan::SessionTitleContext) -> Result<String, String> {
                Err("this run only reads".into())
            }
        }
        struct NoMirror;
        impl Mirror for NoMirror {
            fn signature(&self) -> u64 {
                0
            }
            fn run(&self) -> MirrorOutcome {
                MirrorOutcome::Busy
            }
        }
        Self::with_parts(
            Arc::new(TranscriptIndex::open_untouched(&TranscriptIndex::default_path(home))),
            SessionTitler::new(home, Box::new(NoTitles)),
            Self::host_scanner(home),
            Box::new(NoMirror),
            hooks,
            Duration::from_secs_f64(super::scan::SessionTitleSchedule::REFRESH_EVERY),
        )
    }

    /// One scan and the index's tallies as they stand, published. Nothing
    /// is saved, indexed, titled or copied from the iMac.
    pub fn load_read_only(&self) {
        let scan = (self.scanner)(&self.index.load_heads(), &(self.hooks.live_session_ids)());
        let counts = self.index.cwd_counts();
        self.publish(|s| {
            s.sessions = scan.sessions;
            s.tallies.publish(counts);
        });
    }

    /// The published state, as it stands.
    pub fn state(&self) -> HistoryState {
        self.lock_state().clone()
    }

    /// `transcriptCwdGeneration` and `transcriptCwdCounts`, without the
    /// rest of the state.
    pub fn tally_generation(&self) -> u64 {
        self.lock_state().tallies.generation
    }

    pub fn tally_counts(&self) -> HashMap<String, HashMap<String, i64>> {
        self.lock_state().tallies.counts.clone()
    }

    /// The transcript index the service keeps.
    pub fn index(&self) -> &Arc<TranscriptIndex> {
        &self.index
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, HistoryState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn publish(&self, change: impl FnOnce(&mut HistoryState)) {
        change(&mut self.lock_state());
        (self.hooks.changed)();
    }

    /// Scan both hosts now, then bring the mirror up to date in the
    /// background and scan again if it changed.
    pub fn refresh(self: &Arc<Self>) {
        self.rescan();
        self.start_mirror();
    }

    /// Rescan every `refresh_every` while the service lives, each refresh on
    /// a thread of its own, so a slow one coalesces with the next as Swift's
    /// timer tasks do. False, and nothing started, when already running.
    pub fn start_periodic_refresh(self: &Arc<Self>) -> bool {
        if self.periodic.swap(true, Ordering::SeqCst) {
            return false;
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        let every = self.refresh_every;
        std::thread::spawn(move || loop {
            std::thread::sleep(every);
            let Some(me) = weak.upgrade() else { break };
            std::thread::spawn(move || me.refresh());
        });
        true
    }

    /// One scan, or, while one runs, a wait for that one.
    pub fn rescan(self: &Arc<Self>) {
        let (flight, mine) = {
            let mut slot = self.in_flight.lock().unwrap_or_else(|p| p.into_inner());
            match slot.as_ref() {
                Some(f) => (f.clone(), false),
                None => {
                    let f = Arc::new(Flight::default());
                    *slot = Some(f.clone());
                    (f, true)
                }
            }
        };
        if !mine {
            flight.wait();
            return;
        }
        self.perform_refresh();
        *self.in_flight.lock().unwrap_or_else(|p| p.into_inner()) = None;
        flight.finish();
    }

    fn perform_refresh(self: &Arc<Self>) {
        self.publish(|s| s.is_loading = true);
        let started = Instant::now();
        let heads = self.index.load_heads();
        let live = (self.hooks.live_session_ids)();
        let scan = (self.scanner)(&heads, &live);
        let imac = scan.sessions.iter().filter(|s| s.host == SessionHost::IMac).count();
        crate::log::info("SessionHistory", &format!(
            "session scan: {} sessions ({imac} from the iMac), {} heads classified, in {} ms",
            scan.sessions.len(),
            scan.changed_heads.len(),
            started.elapsed().as_millis()
        ));
        self.publish(|s| s.sessions = scan.sessions);
        self.index.save_heads(&scan.changed_heads, &scan.removed_paths);
        self.update_index();
        self.update_titles();
        self.publish(|s| s.is_loading = false);
    }

    /// One mirror run in the background, unless one is running; a rescan
    /// after it when the mirror changed.
    pub fn start_mirror(self: &Arc<Self>) {
        if self.mirror_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let (outcome, changed) = mirror_pass(&|| me.mirror.signature(), &|| me.mirror.run());
            let ms = started.elapsed().as_millis();
            match outcome {
                MirrorOutcome::Synced => crate::log::info("SessionHistory", &format!("iMac mirror: synced in {ms} ms, changed: {changed}")),
                MirrorOutcome::Busy => {}
                MirrorOutcome::Failed(reason) => {
                    crate::log::error("SessionHistory", &format!("iMac mirror: {reason} (after {ms} ms, changed: {changed})"))
                }
            }
            me.mirror_running.store(false, Ordering::SeqCst);
            if changed {
                me.rescan();
            }
        });
    }

    /// The index pass over the listed sessions, unless one is running.
    fn update_index(self: &Arc<Self>) {
        if self.index_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let files: Vec<(String, String)> =
            self.lock_state().sessions.iter().map(|s| (s.id.clone(), s.file_path.clone())).collect();
        let me = self.clone();
        std::thread::spawn(move || {
            me.index.update(&files);
            let counts = me.index.cwd_counts();
            let changed = me.lock_state().tallies.publish(counts);
            if changed {
                (me.hooks.changed)();
            }
            me.index_running.store(false, Ordering::SeqCst);
            let query = me.current_query.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if !query.is_empty() {
                me.search(&query);
            }
        });
    }

    /// The titling pass over the listed sessions, unless one is running,
    /// with the tallies as they stand when it starts.
    fn update_titles(self: &Arc<Self>) {
        if self.title_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let (sessions, counts) = {
            let s = self.lock_state();
            (s.sessions.clone(), s.tallies.counts.clone())
        };
        let me = self.clone();
        std::thread::spawn(move || {
            let filed = (me.hooks.filed)(&sessions, &counts);
            let candidates = title_candidates(&sessions, &filed, &counts);
            let mut titler = me.titler.lock().unwrap_or_else(|p| p.into_inner());
            titler.refresh_titles(&candidates, &crate::procs::now, &mut |id, title| {
                me.publish(|s| relabel(&mut s.sessions, id, title));
            });
            drop(titler);
            me.title_running.store(false, Ordering::SeqCst);
        });
    }

    /// Full-text search of the index, its hits published in one batch. An
    /// empty query clears them.
    pub fn search(self: &Arc<Self>, query: &str) {
        let generation = self.search_generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self.current_query.lock().unwrap_or_else(|p| p.into_inner()) = query.to_string();
        if query.is_empty() {
            self.publish(|s| {
                s.search_results.clear();
                s.is_searching = false;
            });
            return;
        }
        self.publish(|s| s.is_searching = true);
        let me = self.clone();
        let query = query.to_string();
        std::thread::spawn(move || {
            let hits = me.index.search(&query);
            if me.search_generation.load(Ordering::SeqCst) != generation {
                return; // overtaken
            }
            me.publish(|s| {
                s.search_results = hits;
                s.is_searching = false;
            });
        });
    }

    /// Deletes a Mac session's transcript and drops it from the list, and
    /// in the background from the index; an iMac session is left alone.
    pub fn delete_session(self: &Arc<Self>, id: &str) {
        let done = delete_session(&mut self.lock_state().sessions, id, None);
        if !done {
            return;
        }
        (self.hooks.changed)();
        let me = self.clone();
        let id = id.to_string();
        std::thread::spawn(move || me.index.remove(&id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::history::TitleGenerator;
    use crate::sessions::scan::{HeadKind, SessionTitleContext};
    use crate::sessions::test_support::TempDir;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    /// Waits up to five seconds for `cond`.
    fn eventually(what: &str, cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    struct Titles(Arc<Mutex<Vec<Option<String>>>>);

    impl TitleGenerator for Titles {
        fn available(&self) -> bool {
            true
        }
        fn generate(&self, c: &SessionTitleContext) -> Result<String, String> {
            self.0.lock().unwrap().push(c.project.clone());
            Ok(format!("About {}", c.prompts.join("+")))
        }
    }

    /// A mirror whose run waits for a go when `hold` is set, and changes
    /// the signature when `change` is set.
    struct FakeMirror {
        runs: Arc<AtomicUsize>,
        sig: AtomicU64,
        change: bool,
        outcome: MirrorOutcome,
        hold: Option<Mutex<mpsc::Receiver<()>>>,
    }

    impl Mirror for FakeMirror {
        fn signature(&self) -> u64 {
            self.sig.load(Ordering::SeqCst)
        }
        fn run(&self) -> MirrorOutcome {
            self.runs.fetch_add(1, Ordering::SeqCst);
            if let Some(rx) = &self.hold {
                let _ = rx.lock().unwrap().recv();
            }
            if self.change {
                self.sig.fetch_add(1, Ordering::SeqCst);
            }
            self.outcome.clone()
        }
    }

    fn mirror(change: bool, outcome: MirrorOutcome, hold: Option<mpsc::Receiver<()>>) -> (Box<dyn Mirror>, Arc<AtomicUsize>) {
        let runs = Arc::new(AtomicUsize::new(0));
        let m = FakeMirror { runs: runs.clone(), sig: AtomicU64::new(0), change, outcome, hold: hold.map(Mutex::new) };
        (Box::new(m), runs)
    }

    /// A scanner that answers `result`, counts its scans and, when `hold`
    /// is set, waits for a go after saying it started.
    fn scanner(result: ScanResult, scans: Arc<AtomicUsize>, live_seen: Arc<Mutex<Vec<HashSet<String>>>>,
               hold: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>) -> Scanner {
        let hold = hold.map(Mutex::new);
        Box::new(move |_, live| {
            scans.fetch_add(1, Ordering::SeqCst);
            live_seen.lock().unwrap().push(live.clone());
            if let Some(h) = &hold {
                let h = h.lock().unwrap();
                let _ = h.0.send(());
                let _ = h.1.recv();
            }
            result.clone()
        })
    }

    fn service(d: &TempDir, scan: Scanner, mirror: Box<dyn Mirror>, hooks: HistoryHooks,
               titles: Arc<Mutex<Vec<Option<String>>>>) -> Arc<SessionHistory> {
        let index = Arc::new(TranscriptIndex::open(&format!("{}/db/index.sqlite", d.str())));
        let mut titler = SessionTitler::new(&d.str(), Box::new(Titles(titles)));
        titler.pause = Duration::ZERO;
        SessionHistory::with_parts(index, titler, scan, mirror, hooks, Duration::from_secs(3600))
    }

    fn session(id: &str, path: &str, host: SessionHost, timestamp: f64) -> SessionInfo {
        SessionInfo { id: id.into(), project_path: "/w/start".into(), project_name: "start".into(),
                      preview: "first prompt".into(), timestamp, file_path: path.into(), host }
    }

    fn transcript(path: &str, prompt: &str, cwd: &str) {
        let line = json!({"type": "user", "promptSource": "typed", "cwd": cwd,
                          "message": {"role": "user", "content": prompt}});
        std::fs::write(path, format!("{line}\n")).unwrap();
    }

    fn head(kind: HeadKind) -> CachedHead {
        CachedHead { mtime: 1.0, size: 2, kind, label: None }
    }

    #[test]
    fn a_read_only_load_lists_the_sessions_and_saves_titles_and_mirrors_nothing() {
        let d = TempDir::new("readonlyload");
        let t = format!("{}/s1.jsonl", d.str());
        transcript(&t, "map the wetlands", "/w/maps");
        let result = ScanResult {
            sessions: vec![session("s1", &t, SessionHost::Mac, 4_000_000_000.0)],
            changed_heads: HashMap::from([(t.clone(), head(HeadKind::Listed))]),
            removed_paths: vec!["/gone.jsonl".into()],
        };
        let (m, runs) = mirror(true, MirrorOutcome::Synced, None);
        let titles = Arc::new(Mutex::new(Vec::new()));
        let h = service(&d, scanner(result, Arc::default(), Arc::default(), None), m, HistoryHooks::default(), titles.clone());
        h.index().save_heads(&HashMap::from([("/gone.jsonl".to_string(), head(HeadKind::Listed))]), &[]);
        h.index().update(&[("s1".to_string(), t.clone())]);

        h.load_read_only();
        std::thread::sleep(Duration::from_millis(50));
        let st = h.state();
        assert_eq!(st.sessions[0].preview, "first prompt", "no title was made");
        assert_eq!(st.tallies.counts["s1"]["/w/maps"], 1);
        assert!(!st.is_loading);
        let heads = h.index().load_heads();
        assert!(heads.contains_key("/gone.jsonl") && !heads.contains_key(&t), "the heads are as they were");
        assert!(titles.lock().unwrap().is_empty());
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_refresh_lists_saves_the_heads_then_indexes_and_titles_the_sessions() {
        let d = TempDir::new("refresh");
        let t = format!("{}/s1.jsonl", d.str());
        transcript(&t, "map the wetlands", "/w/maps");
        let result = ScanResult {
            sessions: vec![session("s1", &t, SessionHost::Mac, 4_000_000_000.0)],
            changed_heads: HashMap::from([(t.clone(), head(HeadKind::Listed))]),
            removed_paths: vec!["/gone.jsonl".into()],
        };
        let scans = Arc::new(AtomicUsize::new(0));
        let live_seen = Arc::new(Mutex::new(Vec::new()));
        let (m, runs) = mirror(false, MirrorOutcome::Synced, None);
        let filed_with = Arc::new(Mutex::new(Vec::new()));
        let changes = Arc::new(AtomicUsize::new(0));
        let hooks = HistoryHooks {
            live_session_ids: Box::new(|| HashSet::from(["s1".to_string()])),
            filed: {
                let filed_with = filed_with.clone();
                Box::new(move |sessions: &[SessionInfo], _: &CwdCounts| {
                    filed_with.lock().unwrap().push(sessions.len());
                    HashMap::from([("s1".to_string(), "Wetlands".to_string())])
                })
            },
            changed: {
                let changes = changes.clone();
                Box::new(move || {
                    changes.fetch_add(1, Ordering::SeqCst);
                })
            },
        };
        let titles = Arc::new(Mutex::new(Vec::new()));
        let h = service(&d, scanner(result, scans.clone(), live_seen.clone(), None), m, hooks, titles.clone());
        h.index().save_heads(&HashMap::from([("/gone.jsonl".to_string(), head(HeadKind::Listed))]), &[]);

        h.refresh();
        let st = h.state();
        assert_eq!(st.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["s1"]);
        assert!(!st.is_loading);
        assert_eq!(live_seen.lock().unwrap()[0], HashSet::from(["s1".to_string()]));
        let heads = h.index().load_heads();
        assert!(heads.contains_key(&t), "the changed head is saved");
        assert!(!heads.contains_key("/gone.jsonl"), "the removed head is dropped");

        eventually("the index pass", || h.state().tallies.generation == 1);
        assert_eq!(h.state().tallies.counts["s1"]["/w/maps"], 1);
        assert!(h.index().search("wetl").contains_key("s1"));
        eventually("the title", || h.state().sessions[0].preview == "About map the wetlands");
        assert_eq!(*titles.lock().unwrap(), vec![Some("Wetlands".to_string())], "the title names the filed project");
        assert_eq!(*filed_with.lock().unwrap(), vec![1]);
        eventually("the mirror run", || runs.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(scans.load(Ordering::SeqCst), 1, "an unchanged mirror brings no rescan");
        assert!(changes.load(Ordering::SeqCst) >= 4);
    }

    #[test]
    fn overlapping_refreshes_run_as_one_scan() {
        let d = TempDir::new("coalesce");
        let scans = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();
        let scan = scanner(ScanResult::default(), scans.clone(), Arc::new(Mutex::new(Vec::new())),
                           Some((started_tx, go_rx)));
        let (m, _) = mirror(false, MirrorOutcome::Synced, None);
        let h = service(&d, scan, m, HistoryHooks::default(), Arc::new(Mutex::new(Vec::new())));

        let first = { let h = h.clone(); std::thread::spawn(move || h.rescan()) };
        started_rx.recv().unwrap();
        assert!(h.state().is_loading);
        let second = { let h = h.clone(); std::thread::spawn(move || h.rescan()) };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!second.is_finished(), "the second waits for the scan in progress");
        go_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
        assert_eq!(scans.load(Ordering::SeqCst), 1);
        assert!(!h.state().is_loading);

        // Once it has finished, the next refresh scans again.
        go_tx.send(()).unwrap();
        h.rescan();
        assert_eq!(scans.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_mirror_runs_one_at_a_time_and_a_change_brings_a_rescan() {
        let d = TempDir::new("mirror");
        let scans = Arc::new(AtomicUsize::new(0));
        let (go_tx, go_rx) = mpsc::channel();
        let (m, runs) = mirror(true, MirrorOutcome::Synced, Some(go_rx));
        let scan = scanner(ScanResult::default(), scans.clone(), Arc::new(Mutex::new(Vec::new())), None);
        let h = service(&d, scan, m, HistoryHooks::default(), Arc::new(Mutex::new(Vec::new())));

        h.refresh();
        assert_eq!(scans.load(Ordering::SeqCst), 1, "the list does not wait for the iMac");
        eventually("the mirror run to start", || runs.load(Ordering::SeqCst) == 1);
        h.refresh();
        h.start_mirror();
        assert_eq!(scans.load(Ordering::SeqCst), 2);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(runs.load(Ordering::SeqCst), 1, "no second run while one is in progress");
        go_tx.send(()).unwrap();
        eventually("the rescan after the changed mirror", || scans.load(Ordering::SeqCst) == 3);
    }

    #[test]
    fn a_failed_mirror_run_that_changed_the_mirror_still_brings_a_rescan() {
        let d = TempDir::new("mirrorfail");
        let scans = Arc::new(AtomicUsize::new(0));
        let (m, runs) = mirror(true, MirrorOutcome::Failed("rsync stopped after 30 s".into()), None);
        let scan = scanner(ScanResult::default(), scans.clone(), Arc::new(Mutex::new(Vec::new())), None);
        let h = service(&d, scan, m, HistoryHooks::default(), Arc::new(Mutex::new(Vec::new())));
        h.refresh();
        eventually("the rescan", || scans.load(Ordering::SeqCst) == 2);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the rescan is a scan, not another mirror run");
    }

    #[test]
    fn a_search_publishes_its_hits_and_an_empty_query_clears_them() {
        let d = TempDir::new("search");
        let t = format!("{}/s1.jsonl", d.str());
        transcript(&t, "heron colony", "/w");
        let result = ScanResult { sessions: vec![session("s1", &t, SessionHost::Mac, 1.0)], ..Default::default() };
        let (m, _) = mirror(false, MirrorOutcome::Busy, None);
        let scan = scanner(result, Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())), None);
        let h = service(&d, scan, m, HistoryHooks::default(), Arc::new(Mutex::new(Vec::new())));
        // Asked before the index has the text: the index pass runs it again.
        h.search("heron");
        h.refresh();
        eventually("the hit", || h.state().search_results.contains_key("s1"));
        assert!(!h.state().is_searching);
        h.search("");
        let st = h.state();
        assert!(st.search_results.is_empty() && !st.is_searching);
    }

    #[test]
    fn deleting_drops_a_mac_session_from_the_list_and_the_index_but_not_an_imac_one() {
        let d = TempDir::new("delete");
        let mac = format!("{}/m.jsonl", d.str());
        let imac = format!("{}/i.jsonl", d.str());
        transcript(&mac, "egret", "/w");
        transcript(&imac, "egret", "/w");
        let result = ScanResult {
            sessions: vec![session("m", &mac, SessionHost::Mac, 2.0), session("i", &imac, SessionHost::IMac, 1.0)],
            ..Default::default()
        };
        let (m, _) = mirror(false, MirrorOutcome::Synced, None);
        let scan = scanner(result, Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())), None);
        let h = service(&d, scan, m, HistoryHooks::default(), Arc::new(Mutex::new(Vec::new())));
        h.refresh();
        eventually("the index pass", || h.index().search("egret").len() == 2);
        h.delete_session("i");
        h.delete_session("m");
        assert_eq!(h.state().sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["i"]);
        assert!(!std::path::Path::new(&mac).exists());
        assert!(std::path::Path::new(&imac).exists());
        eventually("the index removal", || !h.index().search("egret").contains_key("m"));
    }

    #[test]
    fn the_periodic_refresh_starts_once_and_rescans_every_period() {
        let d = TempDir::new("periodic");
        let scans = Arc::new(AtomicUsize::new(0));
        let (m, _) = mirror(false, MirrorOutcome::Synced, None);
        let scan = scanner(ScanResult::default(), scans.clone(), Arc::new(Mutex::new(Vec::new())), None);
        let index = Arc::new(TranscriptIndex::open(&format!("{}/db/index.sqlite", d.str())));
        let titler = SessionTitler::new(&d.str(), Box::new(Titles(Arc::new(Mutex::new(Vec::new())))));
        let h = SessionHistory::with_parts(index, titler, scan, m, HistoryHooks::default(), Duration::from_millis(20));
        assert!(h.start_periodic_refresh());
        assert!(!h.start_periodic_refresh(), "a second start is a no-op");
        eventually("two timed scans", || scans.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn the_real_scanner_lists_both_hosts_with_the_sidecar_titles() {
        let d = TempDir::new("hostscan");
        let home = d.str();
        std::fs::create_dir_all(format!("{home}/Projects/a")).unwrap();
        let line = |p: &str| {
            json!({"type": "user", "entrypoint": "cli", "message": {"role": "user", "content": p}}).to_string() + "\n"
        };
        let mac_dir = SessionHost::Mac.projects_dir(&home) + "/"
            + &SessionHost::encode_dir_name(&format!("{home}/Projects/a"));
        let imac_dir = SessionHost::IMac.projects_dir(&home) + "/-home-bbdaniels-Projects-a";
        for (dir, id, p) in [(&mac_dir, "m1", "Draft the readme"), (&imac_dir, "i1", "Fix the schedule")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(format!("{dir}/{id}.jsonl"), line(p)).unwrap();
        }
        crate::sessions::history::write_sidecar(&SessionTitler::titles_dir(&home), "i1", "Schedule page fix");
        let r = (SessionHistory::host_scanner(&home))(&HashMap::new(), &HashSet::new());
        let mut got: Vec<(String, SessionHost, String)> =
            r.sessions.iter().map(|s| (s.id.clone(), s.host, s.preview.clone())).collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(got, vec![("i1".to_string(), SessionHost::IMac, "Schedule page fix".to_string()),
                             ("m1".to_string(), SessionHost::Mac, "Draft the readme".to_string())]);
    }
}
