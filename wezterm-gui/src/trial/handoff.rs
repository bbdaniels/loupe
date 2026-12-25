//! Handoff (`loupe_trial_handoff`): when a session's context is nearly full
//! (`loupe_trial_handoff_threshold` tokens, read from its transcript), Loupe
//! asks it to write a brief for a successor to a file, and once that turn
//! ends starts the successor in a new tab in the session's folder
//! (`loupe_trial_handoff_command`, through the login shell), then sends the
//! successor a first prompt that points it at the brief. Both prompts go
//! through `send_when_idle`; a link is drawn from the old session's tab to
//! the successor's, and a click on it shows the successor.
//!
//! The brief is a file, `/tmp/loupe-handoff/pane<id>-<seconds>.md`, so that
//! neither the brief nor the screen has to be read back: the session writes
//! it, and the successor reads it, each on its own machine. Loupe checks
//! that the file is there before it starts the successor; a session on
//! another machine writes it there, so Loupe finds none, shows "Handoff: no
//! brief", and Ben starts the successor by hand (`handoff.start`) with a
//! command that runs it on that machine.
//!
//! The context is read from the transcript (`transcript_for`), so only a
//! session whose transcript is on this machine is watched; a session run
//! over ssh is handed off only by `handoff.now`.

use super::{
    activate_tab, cancel_sends, login_shell_args, refresh_windows, run_job, send_when_idle,
    session, session_cwd, spawn_tab, transcript_for, waiting, window_and_tab_of_pane,
    ActionContext, ActionSpec, Badge, Feature, Hit, NewTab, Place, Refusal, Sent, SessionEvent,
    SessionState, TabLink, Tick, TranscriptFile,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use mux::Mux;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Handoff;
pub static FEATURE: Handoff = Handoff;

const NAME: &str = "handoff";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "handoff.now",
        brief: "Hand this tab's session off now",
        doc: "Asks the front pane's Claude session for a handoff brief, whatever its context, then starts its successor",
        keys: &[],
    },
    ActionSpec {
        name: "handoff.start",
        brief: "Start the successor of this tab's session",
        doc: "Starts the successor now with the brief asked for, even when Loupe found no brief file on this machine",
        keys: &[],
    },
    ActionSpec {
        name: "handoff.cancel",
        brief: "Cancel the handoff of this tab's session",
        doc: "Takes back a brief request still waiting, and stops watching this session's context",
        keys: &[],
    },
];

/// The tags of the two prompts in the outbox.
const TAG_REQUEST: u64 = 0;
const TAG_SUCCESSOR: u64 = 1;

/// How often a watched session's transcript is read for its context.
const READ_EVERY: Duration = Duration::from_secs(10);

/// A brief turn too quick for the HUD to light running is taken to be over
/// this long after the request was submitted, once the brief file is there.
/// A guess, as the outbox's own `RESEND_AFTER` is.
const QUICK_TURN_AFTER: Duration = Duration::from_secs(45);

const LINK_COLOR: (u8, u8, u8) = (0x60, 0xa5, 0xfa);
const BUSY_COLOR: &str = "#fb923c";
const STUCK_COLOR: &str = "#f87171";
const DONE_COLOR: &str = "#60a5fa";

/// The folder the briefs are written to.
fn brief_folder() -> PathBuf {
    PathBuf::from("/tmp/loupe-handoff")
}

fn brief_path(pane: PaneId, now: SystemTime) -> PathBuf {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    brief_folder().join(format!("pane{pane}-{secs}.md"))
}

/// The prompt that asks a session for its brief. One line, as all prompts
/// sent are pasted.
fn request_prompt(path: &Path, tokens: Option<u64>) -> String {
    let full = match tokens {
        Some(tokens) => format!("Your context is nearly full ({tokens} tokens)"),
        None => "Ben is handing your work on".to_string(),
    };
    format!(
        "{full}, so a fresh session will take over from you. Write a handoff brief for it \
         to {} (make the folder if it is missing): the task and its goal, what is done and \
         how it was checked, what remains and the next step, the files, commands and \
         decisions that matter, and anything still open. Write only the brief and start \
         no new work; then reply in one line that it is written.",
        path.display()
    )
}

/// The successor's first prompt.
fn successor_prompt(path: &Path) -> String {
    format!(
        "You take over from an earlier session in this folder whose context filled. Its \
         handoff brief is at {}. Read it in full, then continue the work it describes, \
         starting from its next step.",
        path.display()
    )
}

/// Where a pane's handoff stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// Its context is read and compared with the threshold.
    Watching,
    /// Ben cancelled: the context is no longer watched.
    Off,
    /// The brief request waits in the outbox.
    Asking { path: PathBuf },
    /// The request was submitted at `sent`; the session writes the brief.
    Writing { path: PathBuf, sent: Instant },
    /// The request was pasted but not submitted, or refused.
    NotSent { path: PathBuf },
    /// The brief turn ended with no brief file on this machine.
    NoBrief { path: PathBuf },
    /// The successor's tab is being opened.
    Starting { path: PathBuf },
    /// The successor's tab did not open, or closed before its brief went.
    NoSuccessor { path: PathBuf },
    /// The successor runs in pane `successor`; its first prompt waits or
    /// went.
    HandedOff { path: PathBuf, successor: PaneId },
}

impl Phase {
    fn path(&self) -> Option<&Path> {
        match self {
            Phase::Watching | Phase::Off => None,
            Phase::Asking { path }
            | Phase::Writing { path, .. }
            | Phase::NotSent { path }
            | Phase::NoBrief { path }
            | Phase::Starting { path }
            | Phase::NoSuccessor { path }
            | Phase::HandedOff { path, .. } => Some(path),
        }
    }
}

/// The handoff of every pane with a session. Pure: the feature feeds it
/// context sizes, session events, what became of its prompts and tabs, and
/// the time, and does what it says.
#[derive(Default)]
struct Handoffs {
    phases: HashMap<PaneId, Phase>,
    /// The transcript each pane was matched to, so that one file is never
    /// taken for two panes: a successor in its predecessor's folder would
    /// otherwise read the full transcript as its own before it writes one.
    paths: HashMap<PaneId, PathBuf>,
}

impl Handoffs {
    fn phase(&self, pane: PaneId) -> Phase {
        self.phases.get(&pane).cloned().unwrap_or(Phase::Watching)
    }

    /// Whether pane `pane`'s context is still watched.
    fn watching(&self, pane: PaneId) -> bool {
        self.phase(pane) == Phase::Watching
    }

    /// Matches pane `pane` to transcript `path`; false when another pane
    /// has it.
    fn adopt(&mut self, pane: PaneId, path: &Path) -> bool {
        if self
            .paths
            .iter()
            .any(|(p, held)| *p != pane && held == path)
        {
            return false;
        }
        self.paths.insert(pane, path.to_path_buf());
        true
    }

    /// The context of pane `pane` was read as `tokens`: whether to ask for
    /// the brief now.
    fn context(&self, pane: PaneId, tokens: Option<u64>, threshold: u64) -> bool {
        self.watching(pane) && tokens.map_or(false, |t| t >= threshold)
    }

    /// Whether Ben may ask for a brief now, by `handoff.now`.
    fn may_ask(&self, pane: PaneId) -> bool {
        matches!(
            self.phase(pane),
            Phase::Watching
                | Phase::Off
                | Phase::NotSent { .. }
                | Phase::NoBrief { .. }
                | Phase::NoSuccessor { .. }
        )
    }

    /// The brief request for `path` was put in the outbox.
    fn asked(&mut self, pane: PaneId, path: PathBuf) {
        self.phases.insert(pane, Phase::Asking { path });
    }

    /// What became of the brief request, at `now`.
    fn request_sent(&mut self, pane: PaneId, result: &Result<(), Refusal>, now: Instant) {
        if result == &Err(Refusal::NoPane) {
            self.forget(pane);
            return;
        }
        if let Phase::Asking { path } = self.phase(pane) {
            let phase = match result {
                Ok(()) => Phase::Writing { path, sent: now },
                Err(_) => Phase::NotSent { path },
            };
            self.phases.insert(pane, phase);
        }
    }

    /// Whether `event` ends the brief turn.
    fn ends_brief_turn(&self, event: &SessionEvent) -> bool {
        match self.phase(event.pane) {
            Phase::Writing { sent, .. } => event.to == SessionState::Idle && event.at > sent,
            _ => false,
        }
    }

    /// Whether the brief turn of pane `pane` was too quick to be lit and is
    /// over at `now`: the session never left idle (`idle_since` is when it
    /// went idle) and the brief is there.
    fn quick_turn_over(
        &self,
        pane: PaneId,
        idle_since: Option<Instant>,
        brief_exists: bool,
        now: Instant,
    ) -> bool {
        match self.phase(pane) {
            Phase::Writing { sent, .. } => {
                brief_exists
                    && idle_since.map_or(false, |since| since <= sent)
                    && now.saturating_duration_since(sent) >= QUICK_TURN_AFTER
            }
            _ => false,
        }
    }

    /// The brief turn of pane `pane` ended; the brief file is there or not.
    /// The path to start the successor with, when it is to start.
    fn brief_turn_over(&mut self, pane: PaneId, brief_exists: bool) -> Option<PathBuf> {
        let Phase::Writing { path, .. } = self.phase(pane) else {
            return None;
        };
        if brief_exists {
            self.phases
                .insert(pane, Phase::Starting { path: path.clone() });
            Some(path)
        } else {
            self.phases.insert(pane, Phase::NoBrief { path });
            None
        }
    }

    /// Ben starts the successor by hand: the path to start it with, from a
    /// handoff whose request went.
    fn start_now(&mut self, pane: PaneId) -> Option<PathBuf> {
        match self.phase(pane) {
            Phase::Writing { path, .. } | Phase::NoBrief { path } | Phase::NoSuccessor { path } => {
                self.phases
                    .insert(pane, Phase::Starting { path: path.clone() });
                Some(path)
            }
            _ => None,
        }
    }

    /// The successor's tab opened as pane `successor`, or did not.
    fn spawned(&mut self, pane: PaneId, successor: Option<PaneId>) {
        if let Phase::Starting { path } = self.phase(pane) {
            let phase = match successor {
                Some(successor) => Phase::HandedOff { path, successor },
                None => Phase::NoSuccessor { path },
            };
            self.phases.insert(pane, phase);
        }
    }

    /// The predecessor of pane `successor`.
    fn predecessor(&self, successor: PaneId) -> Option<PaneId> {
        self.phases.iter().find_map(|(pane, phase)| match phase {
            Phase::HandedOff { successor: s, .. } if *s == successor => Some(*pane),
            _ => None,
        })
    }

    /// The pairs handed off, predecessor first.
    fn handed_off(&self) -> Vec<(PaneId, PaneId)> {
        let mut pairs: Vec<(PaneId, PaneId)> = self
            .phases
            .iter()
            .filter_map(|(pane, phase)| match phase {
                Phase::HandedOff { successor, .. } => Some((*pane, *successor)),
                _ => None,
            })
            .collect();
        pairs.sort();
        pairs
    }

    /// The successor's first prompt went, or was refused for good.
    fn successor_sent(&mut self, successor: PaneId, result: &Result<(), Refusal>) {
        if result.is_ok() {
            return;
        }
        if let Some(pane) = self.predecessor(successor) {
            if let Phase::HandedOff { path, .. } = self.phase(pane) {
                self.phases.insert(pane, Phase::NoSuccessor { path });
            }
        }
    }

    /// Ben cancelled pane `pane`'s handoff.
    fn cancel(&mut self, pane: PaneId) {
        self.phases.insert(pane, Phase::Off);
    }

    /// Pane `pane` is gone, or its session ended: a successor whose brief had
    /// not gone leaves its predecessor with no successor.
    fn forget(&mut self, pane: PaneId) {
        if let Some(pred) = self.predecessor(pane) {
            if let Phase::HandedOff { path, .. } = self.phase(pred) {
                self.phases.insert(pred, Phase::NoSuccessor { path });
            }
        }
        self.phases.remove(&pane);
        self.paths.remove(&pane);
    }
}

/// A pane's badge for its phase; `None` while it is watched.
fn phase_badge(phase: &Phase) -> Option<Badge> {
    let (text, color) = match phase {
        Phase::Watching | Phase::Off => return None,
        Phase::Asking { .. } => ("Handoff: asking", BUSY_COLOR),
        Phase::Writing { .. } => ("Handoff: writing brief", BUSY_COLOR),
        Phase::Starting { .. } => ("Handoff: starting", BUSY_COLOR),
        Phase::NotSent { .. } => ("Handoff: not sent", STUCK_COLOR),
        Phase::NoBrief { .. } => ("Handoff: no brief", STUCK_COLOR),
        Phase::NoSuccessor { .. } => ("Handoff: no successor", STUCK_COLOR),
        Phase::HandedOff { .. } => ("Handed off", DONE_COLOR),
    };
    Some(Badge {
        text: text.to_string(),
        color: Some(color.to_string()),
    })
}

/// The feature's state: the pure handoffs, and each watched pane's
/// transcript as last read, with when, and the panes being read now.
#[derive(Default)]
struct State {
    handoffs: Handoffs,
    files: HashMap<PaneId, TranscriptFile>,
    read_at: HashMap<PaneId, Instant>,
    reading: HashSet<PaneId>,
    /// When Loupe first saw each pane's session: a transcript last written
    /// before then is an older session's, not this one's.
    first_seen: HashMap<PaneId, SystemTime>,
}

impl State {
    /// A read of pane `pane`'s transcript came back: keeps the file and
    /// says whether to ask for the brief now, with the context. A read that
    /// lands after its pane closed or its session ended (the session first
    /// seen at `first_seen` is not the pane's now) is dropped, so a gone
    /// pane never holds a transcript another pane may need.
    fn read_landed(
        &mut self,
        pane: PaneId,
        first_seen: SystemTime,
        read: Read,
        threshold: u64,
    ) -> Option<Option<u64>> {
        if self.first_seen.get(&pane) != Some(&first_seen) {
            return None;
        }
        self.reading.remove(&pane);
        let mut tokens = read.tokens;
        if let Some(file) = read.file {
            if self.handoffs.adopt(pane, &file.path) {
                self.files.insert(pane, file);
            } else {
                tokens = None;
            }
        }
        self.handoffs
            .context(pane, tokens, threshold)
            .then_some(tokens)
    }

    /// Pane `pane` closed or its session ended.
    fn forget(&mut self, pane: PaneId) {
        self.handoffs.forget(pane);
        self.files.remove(&pane);
        self.read_at.remove(&pane);
        self.reading.remove(&pane);
        self.first_seen.remove(&pane);
    }
}

lazy_static::lazy_static! {
    static ref STATE: Mutex<State> = Mutex::new(State::default());
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a read of a pane's transcript found: the file, read further, and
/// the context, `None` when no transcript of this session was found.
struct Read {
    file: Option<TranscriptFile>,
    tokens: Option<u64>,
}

/// Whether a transcript written last at `modified` can be the transcript of
/// a session first seen at `first_seen`. A session older than Loupe that has
/// not written since Loupe started is read once it writes.
fn fresh(modified: SystemTime, first_seen: SystemTime) -> bool {
    modified >= first_seen
}

/// Reads pane `pane`'s transcript further, off the GUI thread.
fn read_context(pane: PaneId, file: Option<TranscriptFile>, first_seen: SystemTime) -> Read {
    let Some(path) = transcript_for(pane) else {
        return Read {
            file: None,
            tokens: None,
        };
    };
    let modified = std::fs::metadata(&path).and_then(|m| m.modified());
    if !modified.map_or(false, |m| fresh(m, first_seen)) {
        return Read { file, tokens: None };
    }
    let mut file = match file {
        Some(file) if file.path == path => file,
        _ => TranscriptFile::new(path),
    };
    if let Err(err) = file.update() {
        log::debug!("Loupe handoff: reading {}: {err:#}", file.path.display());
    }
    let tokens = file.transcript.context_tokens();
    Read {
        file: Some(file),
        tokens,
    }
}

/// Puts the brief request for pane `pane` in the outbox.
fn ask(pane: PaneId, tokens: Option<u64>) {
    let path = brief_path(pane, SystemTime::now());
    if let Err(err) = std::fs::create_dir_all(brief_folder()) {
        log::warn!(
            "Loupe handoff: making {}: {err:#}",
            brief_folder().display()
        );
    }
    send_when_idle(
        NAME,
        pane,
        TAG_REQUEST,
        &request_prompt(&path, tokens),
        Place::First,
    );
    state().handoffs.asked(pane, path);
}

/// Opens the successor's tab for pane `pane`, beside it, and sends it the
/// prompt that points it at the brief at `path`.
fn start_successor(pane: PaneId, path: PathBuf) {
    let Some((window, _tab)) = window_and_tab_of_pane(pane) else {
        state().handoffs.spawned(pane, None);
        return;
    };
    let command = config::configuration().loupe_trial_handoff_command.clone();
    let tab = NewTab {
        cwd: session_cwd(pane).map(|cwd| cwd.to_string_lossy().into_owned()),
        args: Some(login_shell_args(&command)),
    };
    spawn_tab(
        window,
        tab,
        Box::new(move |spawned| {
            let successor = match spawned {
                Ok(successor) => Some(successor),
                Err(err) => {
                    log::error!("Loupe handoff: starting the successor of pane {pane}: {err:#}");
                    None
                }
            };
            state().handoffs.spawned(pane, successor);
            if let Some(successor) = successor {
                send_when_idle(
                    NAME,
                    successor,
                    TAG_SUCCESSOR,
                    &successor_prompt(&path),
                    Place::First,
                );
            }
            refresh_windows();
        }),
    );
}

/// The panes that have a session now.
fn session_panes() -> Vec<PaneId> {
    let Some(mux) = Mux::try_get() else {
        return vec![];
    };
    mux.iter_panes()
        .iter()
        .map(|p| p.pane_id())
        .filter(|p| session(*p).state != SessionState::NoSession)
        .collect()
}

/// The tab of pane `pane`.
fn tab_of(pane: PaneId) -> Option<TabId> {
    window_and_tab_of_pane(pane).map(|(_, tab)| tab)
}

impl Feature for Handoff {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_handoff
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        match action {
            "handoff.now" => {
                if state().handoffs.may_ask(pane) {
                    ask(pane, None);
                }
            }
            "handoff.start" => {
                let path = state().handoffs.start_now(pane);
                if let Some(path) = path {
                    start_successor(pane, path);
                }
            }
            "handoff.cancel" => {
                cancel_sends(NAME, pane, None);
                state().handoffs.cancel(pane);
            }
            _ => {}
        }
        refresh_windows();
    }

    fn on_session(&self, event: &SessionEvent) {
        if event.to == SessionState::NoSession {
            state().forget(event.pane);
            return;
        }
        state()
            .first_seen
            .entry(event.pane)
            .or_insert_with(SystemTime::now);
        let ends = state().handoffs.ends_brief_turn(event);
        if ends {
            let phase = state().handoffs.phase(event.pane);
            let exists = phase.path().map_or(false, Path::exists);
            let path = state().handoffs.brief_turn_over(event.pane, exists);
            if let Some(path) = path {
                start_successor(event.pane, path);
            }
            refresh_windows();
        }
    }

    fn on_tick(&self, tick: &Tick) {
        let config = config::configuration();
        let threshold = config.loupe_trial_handoff_threshold;
        for pane in session_panes() {
            // A brief turn too quick for the HUD to light.
            let phase = state().handoffs.phase(pane);
            if let Phase::Writing { path, .. } = &phase {
                let observed = session(pane);
                let idle_since = (observed.state == SessionState::Idle).then_some(observed.since);
                let over =
                    state()
                        .handoffs
                        .quick_turn_over(pane, idle_since, path.exists(), tick.now);
                if over {
                    let path = state().handoffs.brief_turn_over(pane, true);
                    if let Some(path) = path {
                        start_successor(pane, path);
                    }
                    refresh_windows();
                }
                continue;
            }
            let job = {
                let mut state = state();
                let due = state.read_at.get(&pane).map_or(true, |at| {
                    tick.now.saturating_duration_since(*at) >= READ_EVERY
                });
                if !state.handoffs.watching(pane) || !due || state.reading.contains(&pane) {
                    continue;
                }
                state.reading.insert(pane);
                state.read_at.insert(pane, tick.now);
                let first_seen = *state.first_seen.entry(pane).or_insert_with(SystemTime::now);
                (state.files.remove(&pane), first_seen)
            };
            let (file, first_seen) = job;
            run_job(
                move || read_context(pane, file, first_seen),
                move |read| {
                    let ask_now = state().read_landed(pane, first_seen, read, threshold);
                    if let Some(tokens) = ask_now {
                        log::info!(
                            "Loupe handoff: pane {pane} at {tokens:?} tokens: asking for a brief"
                        );
                        ask(pane, tokens);
                        refresh_windows();
                    }
                },
            );
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        state().forget(pane);
    }

    fn on_sent(&self, sent: &Sent) {
        if let Err(refusal) = &sent.result {
            log::warn!(
                "Loupe handoff: pane {}: a prompt was not sent: {refusal:?}",
                sent.pane
            );
        }
        let mut state = state();
        match sent.prompt.tag {
            TAG_REQUEST => state
                .handoffs
                .request_sent(sent.pane, &sent.result, Instant::now()),
            _ => state.handoffs.successor_sent(sent.pane, &sent.result),
        }
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let waits = panes
            .iter()
            .any(|p| waiting(NAME, *p).iter().any(|o| o.tag == TAG_SUCCESSOR));
        if waits {
            return Some(Badge {
                text: "Handoff: brief waits".to_string(),
                color: Some(BUSY_COLOR.to_string()),
            });
        }
        let state = state();
        panes
            .iter()
            .find_map(|p| phase_badge(&state.handoffs.phase(*p)))
    }

    fn tab_links(&self) -> Vec<TabLink> {
        let pairs = state().handoffs.handed_off();
        pairs
            .into_iter()
            .filter_map(|(from, to)| {
                Some(TabLink {
                    id: to as u64,
                    from: tab_of(from)?,
                    to: tab_of(to)?,
                    rgb: LINK_COLOR,
                })
            })
            .collect()
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        // A link's id is its successor's pane.
        if let Some(tab) = tab_of(hit.mark as PaneId) {
            if let Err(err) = activate_tab(tab) {
                log::warn!("Loupe handoff: showing the successor: {err:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle(pane: PaneId, at: Instant) -> SessionEvent {
        SessionEvent {
            pane,
            from: SessionState::Working,
            to: SessionState::Idle,
            at,
        }
    }

    fn brief() -> PathBuf {
        PathBuf::from("/tmp/loupe-handoff/pane1-100.md")
    }

    fn read_of(path: &str, tokens: u64) -> Read {
        Read {
            file: Some(TranscriptFile::new(PathBuf::from(path))),
            tokens: Some(tokens),
        }
    }

    #[test]
    fn a_read_that_lands_after_its_pane_closed_is_dropped() {
        let t0 = SystemTime::now();
        let mut state = State::default();
        state.first_seen.insert(1, t0);
        state.reading.insert(1);
        state.forget(1);
        assert!(state.reading.is_empty());
        assert_eq!(
            state.read_landed(1, t0, read_of("/t/a.jsonl", 200_000), 160_000),
            None
        );
        assert!(state.files.is_empty());
        // The transcript is free for the pane that resumes it.
        state.first_seen.insert(2, t0);
        assert_eq!(
            state.read_landed(2, t0, read_of("/t/a.jsonl", 200_000), 160_000),
            Some(Some(200_000))
        );
        assert!(state.files.contains_key(&2));
    }

    #[test]
    fn a_read_of_an_ended_session_does_not_count_for_the_next() {
        let t0 = SystemTime::now();
        let t1 = t0 + Duration::from_secs(5);
        let mut state = State::default();
        state.first_seen.insert(1, t0);
        state.forget(1);
        state.first_seen.insert(1, t1);
        state.reading.insert(1);
        assert_eq!(
            state.read_landed(1, t0, read_of("/t/a.jsonl", 200_000), 160_000),
            None
        );
        assert!(
            state.reading.contains(&1),
            "the new session's read is still out"
        );
        assert_eq!(
            state.read_landed(1, t1, read_of("/t/b.jsonl", 10), 160_000),
            None
        );
        assert!(state.reading.is_empty());
        assert!(state.files.contains_key(&1));
    }

    #[test]
    fn a_full_context_asks_for_a_brief_once() {
        let mut h = Handoffs::default();
        assert!(!h.context(1, Some(100_000), 160_000));
        assert!(!h.context(1, None, 160_000));
        assert!(h.context(1, Some(160_000), 160_000));
        h.asked(1, brief());
        assert!(!h.context(1, Some(170_000), 160_000), "asked already");
        assert!(!h.may_ask(1));
    }

    #[test]
    fn a_handoff_runs_from_the_request_to_the_successor() {
        let t0 = Instant::now();
        let mut h = Handoffs::default();
        h.asked(1, brief());
        h.request_sent(1, &Ok(()), t0);
        assert_eq!(
            h.phase(1),
            Phase::Writing {
                path: brief(),
                sent: t0
            }
        );
        // An idle seen before the send is not the brief turn's end.
        assert!(!h.ends_brief_turn(&idle(1, t0)));
        let end = idle(1, t0 + Duration::from_secs(30));
        assert!(h.ends_brief_turn(&end));
        assert_eq!(h.brief_turn_over(1, true), Some(brief()));
        assert_eq!(h.phase(1), Phase::Starting { path: brief() });
        h.spawned(1, Some(7));
        assert_eq!(h.predecessor(7), Some(1));
        assert_eq!(h.handed_off(), vec![(1, 7)]);
        h.successor_sent(7, &Ok(()));
        assert_eq!(badge_text(&h, 1), Some("Handed off".to_string()));
        // The old session is no longer watched.
        assert!(!h.context(1, Some(190_000), 160_000));
    }

    fn badge_text(h: &Handoffs, pane: PaneId) -> Option<String> {
        phase_badge(&h.phase(pane)).map(|b| b.text)
    }

    #[test]
    fn no_brief_file_waits_for_ben_to_start_the_successor() {
        let t0 = Instant::now();
        let mut h = Handoffs::default();
        h.asked(1, brief());
        h.request_sent(1, &Ok(()), t0);
        assert_eq!(h.brief_turn_over(1, false), None);
        assert_eq!(badge_text(&h, 1), Some("Handoff: no brief".to_string()));
        assert_eq!(h.start_now(1), Some(brief()));
        h.spawned(1, None);
        assert_eq!(h.phase(1), Phase::NoSuccessor { path: brief() });
        // Starting again from there, and asking afresh, are both allowed.
        assert!(h.may_ask(1));
        assert_eq!(h.start_now(1), Some(brief()));
    }

    #[test]
    fn a_request_not_submitted_can_be_asked_again() {
        let mut h = Handoffs::default();
        h.asked(1, brief());
        h.request_sent(1, &Err(Refusal::NotSubmitted), Instant::now());
        assert_eq!(h.phase(1), Phase::NotSent { path: brief() });
        assert!(h.may_ask(1));
        assert_eq!(h.start_now(1), None, "no brief was asked for");
        h.request_sent(1, &Err(Refusal::NoPane), Instant::now());
        assert_eq!(h.phase(1), Phase::Watching);
    }

    #[test]
    fn a_brief_turn_too_quick_to_light_ends_once_the_brief_is_there() {
        let t0 = Instant::now();
        let mut h = Handoffs::default();
        h.asked(1, brief());
        h.request_sent(1, &Ok(()), t0);
        let before = Some(t0 - Duration::from_secs(5));
        let late = t0 + QUICK_TURN_AFTER;
        assert!(!h.quick_turn_over(1, before, true, t0 + Duration::from_secs(5)));
        assert!(!h.quick_turn_over(1, before, false, late));
        assert!(!h.quick_turn_over(1, None, true, late), "working");
        assert!(h.quick_turn_over(1, before, true, late));
    }

    #[test]
    fn a_cancelled_handoff_is_not_watched_but_can_be_asked_for() {
        let mut h = Handoffs::default();
        h.cancel(1);
        assert!(!h.context(1, Some(999_999), 160_000));
        assert!(h.may_ask(1));
        assert_eq!(phase_badge(&h.phase(1)), None);
    }

    #[test]
    fn a_successor_gone_before_its_brief_leaves_its_predecessor_without_one() {
        let t0 = Instant::now();
        let mut h = Handoffs::default();
        h.asked(1, brief());
        h.request_sent(1, &Ok(()), t0);
        h.brief_turn_over(1, true);
        h.spawned(1, Some(7));
        h.forget(7);
        assert_eq!(h.phase(1), Phase::NoSuccessor { path: brief() });
        assert!(h.handed_off().is_empty());
        // And a refused first prompt does the same.
        h.start_now(1);
        h.spawned(1, Some(8));
        h.successor_sent(8, &Err(Refusal::NotSubmitted));
        assert_eq!(h.phase(1), Phase::NoSuccessor { path: brief() });
    }

    #[test]
    fn one_transcript_is_never_taken_for_two_panes() {
        let mut h = Handoffs::default();
        let full = Path::new("/home/b/.claude/projects/-p/old.jsonl");
        assert!(h.adopt(1, full));
        assert!(h.adopt(1, full), "the same pane again");
        assert!(!h.adopt(7, full), "a successor in the same folder");
        assert!(h.adopt(7, Path::new("/home/b/.claude/projects/-p/new.jsonl")));
        h.forget(1);
        assert!(h.adopt(9, full));
    }

    #[test]
    fn a_transcript_older_than_the_session_is_not_its_own() {
        let seen = UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(!fresh(UNIX_EPOCH + Duration::from_secs(999), seen));
        assert!(fresh(seen, seen));
        assert!(fresh(UNIX_EPOCH + Duration::from_secs(1_001), seen));
    }

    #[test]
    fn the_context_is_read_from_a_transcript_as_it_grows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let reply = |id: &str, input: u64, cache: u64| {
            format!(
                r#"{{"type":"assistant","timestamp":"2026-12-25T10:00:00Z","message":{{"id":"{id}","usage":{{"input_tokens":{input},"cache_read_input_tokens":{cache},"cache_creation_input_tokens":0,"output_tokens":10}},"content":[]}}}}"#
            )
        };
        std::fs::write(&path, format!("{}\n", reply("a", 5, 1_000))).unwrap();
        let mut file = TranscriptFile::new(path.clone());
        file.update().unwrap();
        assert_eq!(file.transcript.context_tokens(), Some(1_015));
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(&format!("{}\n", reply("b", 5, 159_990)));
        std::fs::write(&path, text).unwrap();
        file.update().unwrap();
        let h = Handoffs::default();
        assert!(h.context(1, file.transcript.context_tokens(), 160_000));
    }

    #[test]
    fn the_prompts_name_the_brief_and_are_one_line() {
        let path = brief_path(3, UNIX_EPOCH + Duration::from_secs(1_766_000_000));
        assert_eq!(
            path,
            PathBuf::from("/tmp/loupe-handoff/pane3-1766000000.md")
        );
        let request = request_prompt(&path, Some(161_000));
        assert!(request.contains("161000 tokens"));
        assert!(request.contains("/tmp/loupe-handoff/pane3-1766000000.md"));
        assert!(request_prompt(&path, None).starts_with("Ben is handing"));
        let first = successor_prompt(&path);
        assert!(first.contains("/tmp/loupe-handoff/pane3-1766000000.md"));
        for prompt in [request, first] {
            assert!(!prompt.contains('\n'));
            assert!(!prompt.contains("  "), "{}", prompt);
        }
    }
}
