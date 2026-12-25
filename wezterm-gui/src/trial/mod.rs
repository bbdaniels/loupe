//! Loupe trial features: thirteen features tried out in Loupe, one file each,
//! each behind its own configuration switch `loupe_trial_<name>`, off by
//! default. With every switch off nothing here runs: each call into this
//! module from the window code is gated on `any_on` or on the feature's own
//! switch, the poller does not start, and no palette entry, key, mark or badge
//! is added. The one call not gated is fn dictation's `type_keys`, by design:
//! dictation types through it whether or not a trial switch is on, exactly as
//! it typed before the trial code existed.
//!
//! What the features share is here, once, and the window code calls in at one
//! place for each, dispatching to every feature whose switch is on, so a
//! feature is written in its own file alone:
//!
//! - `send_prompt`: the one way to send a prompt into a pane's Claude session
//!   (its text, a check that the box holds it, then Enter), and
//!   `send_when_idle`, the outbox on it that sends once when the session next
//!   settles idle. Both type through `type_keys`, the one function the trial
//!   code and fn dictation type through; `press_dialog_key` answers a dialog.
//! - `session` and `Feature::on_session`: whether a pane's session is working,
//!   holding or idle, or has none, read from LoupeHUD's lights file, the source
//!   of the tab dots (`read_lights`).
//! - `Screen`: a pane's visible rows, their text, the pop panel zones the
//!   classifier finds in them, what the prompt box holds, and whether a turn
//!   is under way.
//! - `Mark`, `TabMark`, `Badge`, `Hit`: marks over cells or on a tab, a text
//!   badge after a tab's title, and a click on a mark (`Feature::on_click`).
//! - `ActionSpec`, `ActionContext`: actions in the command palette and the key
//!   map (`KeyAssignment::LoupeTrial`), and a line read from Ben.

pub mod block_cost;
pub mod buttons;
pub mod failure_feedback;
pub mod handoff;
pub mod hunk_review;
pub mod morning_open;
pub mod queue;
pub mod speak_passage;
pub mod talk_to_tab;
pub mod timeline;
pub mod verify_stop;
pub mod voice_light;
pub mod wire;

use crate::panels::classify::{
    classify_sent, prompt_box_typed, session_working, squash, PanelLayout, Zone,
};
use crate::panels::RowView;
use config::keyassignment::KeyAssignment;
use config::Config;
use mux::pane::{Pane, PaneId};
use mux::tab::TabId;
use mux::window::WindowId as MuxWindowId;
use mux::Mux;
use serde::Deserialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wezterm_term::{KeyCode, KeyModifiers, StableRowIndex};
use window::Modifiers;

// ---------------------------------------------------------------- Features

/// One trial feature. Every method but `name` and `enabled` does nothing
/// unless the feature overrides it, and none is called while the feature's
/// switch is off. All are called on the GUI thread.
pub trait Feature: Sync {
    /// The feature's name, its file's name: `queue`, `verify_stop`.
    fn name(&self) -> &'static str;

    /// Whether its switch, `loupe_trial_<name>`, is on.
    fn enabled(&self, config: &Config) -> bool;

    /// The actions it offers in the command palette and the key map, each
    /// named `<feature>.<action>`.
    fn actions(&self) -> &'static [ActionSpec] {
        &[]
    }

    /// One of its actions was invoked, in a window whose front pane is
    /// `ctx.pane`.
    fn on_action(&self, _action: &str, _ctx: &mut ActionContext) {}

    /// A pane's session changed state.
    fn on_session(&self, _event: &SessionEvent) {}

    /// About once a second, after that poll's `on_pane_closed` and
    /// `on_session` calls.
    fn on_tick(&self, _tick: &Tick) {}

    /// A pane went away (its tab or window closed, or it exited).
    fn on_pane_closed(&self, _pane: PaneId) {}

    /// The marks to draw over the pane's visible cells now.
    fn pane_marks(&self, _pane: PaneId) -> Vec<Mark> {
        vec![]
    }

    /// A badge after the title of tab `tab`, whose panes are `panes`.
    fn tab_badge(&self, _tab: TabId, _panes: &[PaneId]) -> Option<Badge> {
        None
    }

    /// The marks to draw on tab `tab`, whose panes are `panes`.
    fn tab_marks(&self, _tab: TabId, _panes: &[PaneId]) -> Vec<TabMark> {
        vec![]
    }

    /// Ben clicked one of its clickable marks.
    fn on_click(&self, _hit: &Hit, _ctx: &mut ActionContext) {}

    /// What became of a prompt it gave `send_when_idle`.
    fn on_sent(&self, _sent: &Sent) {}
}

/// Every feature, in the order their hooks are called.
static FEATURES: [&dyn Feature; 13] = [
    &queue::FEATURE,
    &verify_stop::FEATURE,
    &failure_feedback::FEATURE,
    &handoff::FEATURE,
    &morning_open::FEATURE,
    &wire::FEATURE,
    &buttons::FEATURE,
    &speak_passage::FEATURE,
    &hunk_review::FEATURE,
    &talk_to_tab::FEATURE,
    &timeline::FEATURE,
    &block_cost::FEATURE,
    &voice_light::FEATURE,
];

/// Whether any trial feature's switch is on: the gate on every call from the
/// window code.
pub fn any_on(config: &Config) -> bool {
    FEATURES.iter().any(|f| f.enabled(config))
}

fn enabled<'a>(config: &'a Config) -> impl Iterator<Item = &'static dyn Feature> + 'a {
    FEATURES.iter().copied().filter(move |f| f.enabled(config))
}

// ---------------------------------------------------------------- Actions

/// An action a feature offers: `name` is `<feature>.<action>`, as
/// `KeyAssignment::LoupeTrial` carries it; `keys` are its default keys, in
/// the form of the command definitions (`crate::commands`).
pub struct ActionSpec {
    pub name: &'static str,
    pub brief: &'static str,
    pub doc: &'static str,
    pub keys: &'static [(Modifiers, &'static str)],
}

/// The feature that offers action `name`, and the action.
fn find_action(name: &str) -> Option<(&'static dyn Feature, &'static ActionSpec)> {
    FEATURES.iter().copied().find_map(|f| {
        f.actions()
            .iter()
            .find(|spec| spec.name == name)
            .map(|spec| (f, spec))
    })
}

/// The description of action `name`, for the palette and the key map,
/// whether or not its feature is on.
pub fn action_spec(name: &str) -> Option<&'static ActionSpec> {
    find_action(name).map(|(_, spec)| spec)
}

/// The actions of the features that are on, for the palette and the key map.
pub fn palette_actions(config: &Config) -> Vec<KeyAssignment> {
    if !any_on(config) {
        return vec![];
    }
    enabled(config)
        .flat_map(|f| f.actions().iter())
        .map(|spec| KeyAssignment::LoupeTrial(spec.name.to_string()))
        .collect()
}

/// Performs action `name`, when its feature is on.
pub fn perform(config: &Config, name: &str, ctx: &mut ActionContext) {
    match find_action(name) {
        Some((feature, _)) if feature.enabled(config) => feature.on_action(name, ctx),
        Some((feature, _)) => log::info!(
            "Loupe trial action {name}: loupe_trial_{} is off",
            feature.name()
        ),
        None => log::warn!("Loupe trial action {name}: no such action"),
    }
}

/// Where an action or a click happened, and what the window can do for the
/// feature from there.
pub struct ActionContext<'a> {
    term_window: &'a mut crate::TermWindow,
    /// The window's front pane: the active pane of its active tab, under any
    /// overlay; for a click on a pane mark, that mark's pane.
    pub pane: Option<PaneId>,
}

impl<'a> ActionContext<'a> {
    pub(crate) fn new(term_window: &'a mut crate::TermWindow, pane: Option<PaneId>) -> Self {
        Self { term_window, pane }
    }

    /// Asks Ben for one line in an overlay over the active tab, then calls
    /// `on_line` on the GUI thread with it, `None` when he pressed Escape.
    pub fn read_line(
        &mut self,
        description: &str,
        prompt: &str,
        on_line: impl FnOnce(Option<String>) + Send + 'static,
    ) {
        self.term_window.trial_read_line(
            description.to_string(),
            prompt.to_string(),
            Box::new(on_line),
        );
    }

    /// Opens a new tab in this window, as `spawn_tab` does.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn spawn_tab(&mut self, tab: NewTab, on_spawned: OnSpawned) {
        self.term_window.trial_spawn_tab(tab, on_spawned);
    }

    /// Scrolls pane `pane` so that row `row` of its scrollback shows a third
    /// of the way down the screen, or returns to the bottom when the row is
    /// on the live screen.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn scroll_to_row(&mut self, pane: PaneId, row: StableRowIndex) {
        self.term_window.trial_scroll_to_row(pane, row);
    }

    /// The text Ben has selected in pane `pane`, `None` when nothing is.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn selection_text(&self, pane: PaneId) -> Option<String> {
        let pane = live_pane(pane)?;
        Some(self.term_window.selection_text(&pane)).filter(|text| !text.is_empty())
    }
}

/// A tab for `spawn_tab` to open: its working directory and its command, the
/// default shell when `args` is `None`.
#[allow(dead_code)] // A hook for the features still to come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewTab {
    pub cwd: Option<String>,
    pub args: Option<Vec<String>>,
}

/// What `spawn_tab` calls on the GUI thread once the tab is open, with its
/// pane, or the reason it could not open.
#[allow(dead_code)] // A hook for the features still to come.
pub type OnSpawned = Box<dyn FnOnce(anyhow::Result<PaneId>) + Send>;

/// Opens `tab` as a new tab of mux window `window`, made the active tab
/// there, as Ben's own new tab is (`spawn_command_internal`, with the
/// window's size and configuration). `on_spawned` is called on the GUI
/// thread. GUI thread only.
#[allow(dead_code)] // A hook for the features still to come.
pub fn spawn_tab(window: MuxWindowId, tab: NewTab, on_spawned: OnSpawned) {
    use window::WindowOps;
    let Some(gui_window) =
        crate::frontend::try_front_end().and_then(|f| f.gui_window_for_mux_window(window))
    else {
        on_spawned(Err(anyhow::anyhow!("mux window {window} has no GUI window")));
        return;
    };
    // `Apply` takes a `Sync` closure, which a boxed `FnOnce` is not alone.
    let job = Mutex::new(Some((tab, on_spawned)));
    gui_window
        .window
        .notify(crate::termwindow::TermWindowNotif::Apply(Box::new(
            move |term_window| {
                let job = job.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((tab, on_spawned)) = job {
                    term_window.trial_spawn_tab(tab, on_spawned);
                }
            },
        )));
}

/// The mux window and tab that hold pane `pane`.
#[allow(dead_code)] // A hook for the features still to come.
pub fn window_and_tab_of_pane(pane: PaneId) -> Option<(MuxWindowId, TabId)> {
    Mux::try_get()?
        .resolve_pane_id(pane)
        .map(|(_domain, window, tab)| (window, tab))
}

/// The mux window of the first GUI window, for a feature that opens tabs on
/// its own (morning_open). GUI thread only.
#[allow(dead_code)] // A hook for the features still to come.
pub fn first_window() -> Option<MuxWindowId> {
    crate::frontend::try_front_end()?
        .gui_windows()
        .first()
        .map(|w| w.mux_window_id)
}

/// Makes tab `tab` the active tab of its window, with its active pane
/// focused; the window itself is not raised. GUI thread only.
#[allow(dead_code)] // A hook for the features still to come.
pub fn activate_tab(tab: TabId) -> anyhow::Result<()> {
    let mux = Mux::try_get().ok_or_else(|| anyhow::anyhow!("no mux"))?;
    let pane = mux
        .get_tab(tab)
        .and_then(|tab| tab.get_active_pane())
        .ok_or_else(|| anyhow::anyhow!("tab {tab} has no pane"))?;
    mux.focus_pane_and_containing_tab(pane.pane_id())?;
    refresh_windows();
    Ok(())
}

/// The scrollback rows of pane `pane` whose text holds `needle`, compared
/// with all whitespace squashed out (`squash`), oldest first;
/// a wrapped line counts as the row it starts on. For a feature that jumps
/// to a turn by its prompt's text (timeline). A needle split across a wrap
/// is found only where the wrapped line holds it whole.
#[allow(dead_code)] // A hook for the features still to come.
pub fn rows_holding(pane: &dyn Pane, needle: &str) -> Vec<StableRowIndex> {
    let dims = pane.get_dimensions();
    let end = dims.physical_top + dims.viewport_rows as StableRowIndex;
    let lines = pane.get_logical_lines(dims.scrollback_top..end);
    let texts: Vec<(StableRowIndex, String)> = lines
        .iter()
        .map(|line| (line.first_row, line.logical.as_str().to_string()))
        .collect();
    rows_holding_in(&texts, needle)
}

#[allow(dead_code)] // A hook for the features still to come.
fn rows_holding_in(lines: &[(StableRowIndex, String)], needle: &str) -> Vec<StableRowIndex> {
    let squash_str = |s: &str| squash(&s.chars().collect::<Vec<_>>());
    let needle = squash_str(needle);
    if needle.is_empty() {
        return vec![];
    }
    lines
        .iter()
        .filter(|(_, text)| squash_str(text).contains(&needle))
        .map(|(row, _)| *row)
        .collect()
}

/// Redraws the tab bar and panes of every window, after a feature's marks or
/// badges changed. GUI thread only.
pub fn refresh_windows() {
    use window::WindowOps;
    let Some(front_end) = crate::frontend::try_front_end() else {
        return;
    };
    for gui_window in front_end.gui_windows() {
        gui_window
            .window
            .notify(crate::termwindow::TermWindowNotif::Apply(Box::new(
                |term_window| term_window.trial_refresh(),
            )));
    }
}

// ---------------------------------------------------------------- Marks

/// How a mark is drawn: a fill under the text of its cells, or a bar along
/// their bottom over the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // For the features still to come.
pub enum MarkStyle {
    Fill,
    Underline,
}

/// A mark over cells of one visible row of a pane. `row` counts from the top
/// of the visible screen, as `Screen::rows` does, and `cols` are cell columns;
/// the window moves it with the text where pop panels shift a row, drops it
/// where they hide one, and draws none while the pane is scrolled back.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// The feature's own id for it, handed back in its `Hit`.
    pub id: u64,
    pub row: usize,
    pub cols: Range<usize>,
    pub rgb: (u8, u8, u8),
    pub alpha: f32,
    pub style: MarkStyle,
    /// A clickable mark takes the clicks on its cells (`Feature::on_click`),
    /// so a selection cannot start there.
    pub clickable: bool,
}

/// A small square at the top right of a tab, clickable.
#[derive(Clone, Debug, PartialEq)]
pub struct TabMark {
    pub id: u64,
    pub rgb: (u8, u8, u8),
}

/// Text after a tab's title, in `color` (`#rrggbb`) or the title's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub color: Option<String>,
}

/// A click on a mark: the feature that drew it and its id, and the pane or
/// tab it was on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub feature: &'static str,
    pub mark: u64,
    pub pane: Option<PaneId>,
    pub tab: Option<TabId>,
}

/// The marks of every feature that is on, for pane `pane`.
pub fn pane_marks(config: &Config, pane: PaneId) -> Vec<(&'static str, Mark)> {
    if !any_on(config) {
        return vec![];
    }
    enabled(config)
        .flat_map(|f| f.pane_marks(pane).into_iter().map(move |m| (f.name(), m)))
        .collect()
}

/// The tab marks of every feature that is on, for tab `tab`.
pub fn tab_marks(config: &Config, tab: TabId, panes: &[PaneId]) -> Vec<(&'static str, TabMark)> {
    if !any_on(config) {
        return vec![];
    }
    enabled(config)
        .flat_map(|f| {
            f.tab_marks(tab, panes)
                .into_iter()
                .map(move |m| (f.name(), m))
        })
        .collect()
}

/// The badges of every feature that is on, for tab `tab`.
pub fn tab_badges(config: &Config, tab: TabId, panes: &[PaneId]) -> Vec<Badge> {
    if !any_on(config) {
        return vec![];
    }
    enabled(config)
        .filter_map(|f| f.tab_badge(tab, panes))
        .collect()
}

/// The panes of tab `tab`, for the tab hooks.
pub fn panes_of_tab(tab: TabId) -> Vec<PaneId> {
    Mux::try_get()
        .and_then(|mux| mux.get_tab(tab))
        .map(|tab| {
            tab.iter_panes_ignoring_zoom()
                .iter()
                .map(|p| p.pane.pane_id())
                .collect()
        })
        .unwrap_or_default()
}

/// Hands a click to the feature that drew the mark, when it is on.
pub fn click(config: &Config, hit: &Hit, ctx: &mut ActionContext) {
    if let Some(feature) = enabled(config).find(|f| f.name() == hit.feature) {
        feature.on_click(hit, ctx);
    }
}

// ---------------------------------------------------------------- Sessions

/// A pane's Claude session as LoupeHUD lights its tab's dot
/// (`SessionLight` in helpers/LoupeHUD): `Working` is its "running",
/// `Holding` its "holding" (a long shell command, or work still out after the
/// turn), `Idle` its "attention" (the turn is over and the session waits on
/// Ben). `NoSession`: the pane has no session the HUD knows, or the HUD is not
/// writing the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    NoSession,
    Working,
    Holding,
    Idle,
}

impl SessionState {
    fn from_light(light: &str) -> Self {
        match light {
            "running" => Self::Working,
            "holding" => Self::Holding,
            "attention" => Self::Idle,
            _ => Self::NoSession,
        }
    }
}

/// A pane's session state and when the poller first saw it in that state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observed {
    pub state: SessionState,
    pub since: Instant,
}

/// A pane's session changed state, seen at `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionEvent {
    pub pane: PaneId,
    pub from: SessionState,
    pub to: SessionState,
    pub at: Instant,
}

/// One poll.
pub struct Tick {
    #[allow(dead_code)] // For the features still to come.
    pub now: Instant,
}

/// The lights file LoupeHUD writes (`WezTerm.publishLights`) on each change
/// and at least every 30 seconds; older than this, the HUD is not running.
const LIGHTS_STALE_AFTER_SECS: i64 = 90;

fn lights_path() -> std::path::PathBuf {
    config::HOME_DIR.join("Library/Caches/Loupe/wezterm-lights.json")
}

#[derive(Deserialize)]
struct LightsFile {
    at: i64,
    tabs: Vec<LightRow>,
}

#[derive(Deserialize)]
struct LightRow {
    pane: PaneId,
    light: String,
}

/// The session state of each pane the lights file names, read at `now`
/// (seconds since 1970); empty when the file is stale or unreadable.
fn parse_lights(json: &str, now: i64) -> HashMap<PaneId, SessionState> {
    let file: LightsFile = match serde_json::from_str(json) {
        Ok(file) => file,
        Err(_) => return HashMap::new(),
    };
    if now - file.at > LIGHTS_STALE_AFTER_SECS {
        return HashMap::new();
    }
    file.tabs
        .into_iter()
        .map(|row| (row.pane, SessionState::from_light(&row.light)))
        .filter(|(_, state)| *state != SessionState::NoSession)
        .collect()
}

/// The session states in the lights file now. The file exists only where
/// LoupeHUD runs (the Mac); elsewhere every pane has no session.
fn read_lights() -> HashMap<PaneId, SessionState> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    std::fs::read_to_string(lights_path())
        .map(|json| parse_lights(&json, now))
        .unwrap_or_default()
}

/// The states after a poll that read `read` at `now`, and the changes from
/// `prev`. Panes with no session are left out.
fn update_sessions(
    prev: &HashMap<PaneId, Observed>,
    read: &HashMap<PaneId, SessionState>,
    now: Instant,
) -> (HashMap<PaneId, Observed>, Vec<SessionEvent>) {
    let mut next = HashMap::new();
    let mut events = vec![];
    let panes: HashSet<PaneId> = prev.keys().chain(read.keys()).copied().collect();
    let mut panes: Vec<PaneId> = panes.into_iter().collect();
    panes.sort();
    for pane in panes {
        let from = prev.get(&pane).map_or(SessionState::NoSession, |o| o.state);
        let to = read.get(&pane).copied().unwrap_or(SessionState::NoSession);
        if from != to {
            events.push(SessionEvent {
                pane,
                from,
                to,
                at: now,
            });
        }
        if to != SessionState::NoSession {
            let since = match prev.get(&pane) {
                Some(o) if o.state == to => o.since,
                _ => now,
            };
            next.insert(pane, Observed { state: to, since });
        }
    }
    (next, events)
}

#[derive(Default)]
struct Poll {
    sessions: HashMap<PaneId, Observed>,
    live: HashSet<PaneId>,
}

lazy_static::lazy_static! {
    static ref POLL: Mutex<Poll> = Mutex::new(Poll::default());
}

fn poll_state() -> MutexGuard<'static, Poll> {
    POLL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pane `pane`'s session as of the last poll.
pub fn session(pane: PaneId) -> Observed {
    poll_state()
        .sessions
        .get(&pane)
        .copied()
        .unwrap_or(Observed {
            state: SessionState::NoSession,
            since: Instant::now(),
        })
}

const POLL_EVERY: Duration = Duration::from_secs(1);
static POLLING: AtomicBool = AtomicBool::new(false);

/// Starts the poller when a switch is on and it is not running; it stops
/// itself once every switch is off. Called as a window opens and as the
/// configuration is reloaded, on the GUI thread.
pub fn start(config: &Config) {
    if !any_on(config) || POLLING.swap(true, Ordering::SeqCst) {
        return;
    }
    promise::spawn::spawn_into_main_thread(async move {
        loop {
            smol::Timer::after(POLL_EVERY).await;
            let config = config::configuration();
            if !any_on(&config) {
                *poll_state() = Poll::default();
                POLLING.store(false, Ordering::SeqCst);
                break;
            }
            tick(&config);
        }
    })
    .detach();
}

fn tick(config: &Config) {
    let now = Instant::now();
    let read = read_lights();
    let live: HashSet<PaneId> = Mux::try_get()
        .map(|mux| mux.iter_panes().iter().map(|p| p.pane_id()).collect())
        .unwrap_or_default();
    let (events, closed) = {
        let mut poll = poll_state();
        let (sessions, events) = update_sessions(&poll.sessions, &read, now);
        poll.sessions = sessions;
        let mut closed: Vec<PaneId> = poll.live.difference(&live).copied().collect();
        closed.sort();
        poll.live = live;
        (events, closed)
    };
    let tick = Tick { now };
    for feature in enabled(config) {
        for pane in &closed {
            feature.on_pane_closed(*pane);
        }
        for event in &events {
            feature.on_session(event);
        }
        feature.on_tick(&tick);
    }
    drain_outbox(config, &closed, now);
}

// ---------------------------------------------------------------- Screen

/// What a pane's prompt box holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptBox {
    /// No prompt box on screen: a dialog or permission prompt stands in its
    /// place, or the pane is not a Claude session.
    Absent,
    Empty,
    /// Text someone typed and has not sent, whitespace taken out; Claude
    /// Code's dim placeholder or suggestion is not counted.
    Holds(String),
}

/// A pane's visible rows as the pop panel classifier reads them. Claude Code
/// draws in the alternate screen, so what is visible is all there is; for a
/// shell's scrollback, `recent_text`.
pub struct Screen {
    pub rows: Vec<RowView>,
    pub ncols: usize,
    /// The turns the classifier finds: Ben's, Claude's and the prompt box.
    #[allow(dead_code)] // For the features still to come.
    pub layout: Option<PanelLayout>,
}

impl Screen {
    /// The pane's visible screen now (not where it is scrolled to).
    pub fn read(pane: &dyn Pane) -> Screen {
        let (rows, ncols) = crate::panels::visible_rows(pane);
        Self::from_rows(rows, ncols, &crate::panels::sent::for_pane(pane.pane_id()))
    }

    /// `rows` classified with the messages Ben sent, `sent`.
    pub fn from_rows(rows: Vec<RowView>, ncols: usize, sent: &[String]) -> Screen {
        let layout = classify_sent(&rows, ncols, sent);
        Screen {
            rows,
            ncols,
            layout,
        }
    }

    /// Each row's text, trailing spaces taken off.
    #[allow(dead_code)] // For the features still to come.
    pub fn text(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|row| row.text.iter().collect::<String>().trim_end().to_string())
            .collect()
    }

    /// The text of a zone of `layout`, one line per row.
    #[allow(dead_code)] // For the features still to come.
    pub fn zone_text(&self, zone: &Zone) -> Vec<String> {
        zone.rows
            .clone()
            .filter_map(|r| self.rows.get(r))
            .map(|row| {
                let end = zone.cols.end.min(row.text.len());
                let start = zone.cols.start.min(end);
                row.text[start..end]
                    .iter()
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// What the prompt box holds that someone typed: Claude Code's dim
    /// placeholder and dim suggestion count as empty
    /// (`classify::prompt_box_typed`).
    pub fn prompt_box(&self) -> PromptBox {
        match prompt_box_typed(&self.rows, self.ncols) {
            None => PromptBox::Absent,
            Some(text) if text.is_empty() => PromptBox::Empty,
            Some(text) => PromptBox::Holds(text),
        }
    }

    /// Whether the screen shows the session at work on a turn
    /// (`classify::session_working`), whatever the lights file says: the
    /// file lags the screen by up to a poll, and a turn too quick for the
    /// HUD is never lit at all.
    pub fn working(&self) -> bool {
        session_working(&self.rows, self.ncols)
    }
}

/// The last `rows` lines of a pane, scrollback included, trailing spaces
/// taken off.
#[allow(dead_code)] // For the features still to come.
pub fn recent_text(pane: &dyn Pane, rows: usize) -> Vec<String> {
    let dims = pane.get_dimensions();
    let bottom = dims.physical_top + dims.viewport_rows as StableRowIndex;
    let top = (bottom - rows as StableRowIndex).max(dims.scrollback_top);
    let (_, lines) = pane.get_lines(top..bottom);
    lines
        .iter()
        .map(|line| line.as_str().trim_end().to_string())
        .collect()
}

// ---------------------------------------------------------------- Sending

/// Why a prompt was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    EmptyText,
    /// The pane is gone.
    NoPane,
    /// The pane has no Claude session the HUD knows.
    NoSession,
    /// The session is working or holding, by the lights file or on screen.
    Busy,
    /// A dialog or permission prompt stands where the prompt box was.
    NoPromptBox,
    /// Ben has text in the prompt box that he has not sent.
    PromptBoxHoldsText,
    /// Writing the text or the Enter to the pane failed; the pane is still
    /// there, so a prompt waiting for it is kept.
    WriteFailed,
    /// The text was pasted, but the prompt box did not come to hold exactly
    /// it within `CONFIRM_FOR`: it is left in the box, not submitted, for Ben
    /// to see.
    NotSubmitted,
}

/// How often the prompt box is read after the paste, until it holds the
/// text. The first read is this long after the paste, so the Enter that
/// follows is taken by Claude Code as its own key and not as part of the
/// paste (150 ms worked in Ben's use of `send_prompt` before the check).
const CONFIRM_EVERY: Duration = Duration::from_millis(150);

/// How long the prompt box may take to show the pasted text before the
/// prompt is left unsubmitted. A guess: a local session echoes a paste in a
/// frame or two; an ssh session can take most of a second.
const CONFIRM_FOR: Duration = Duration::from_secs(2);

/// Whether a prompt may be sent to a session in `state` whose screen shows
/// the prompt box `prompt_box`, and shows it at work when `working`.
fn check_send(
    text: &str,
    state: SessionState,
    prompt_box: &PromptBox,
    working: bool,
) -> Result<(), Refusal> {
    if text.trim().is_empty() {
        return Err(Refusal::EmptyText);
    }
    match state {
        SessionState::Idle => {}
        SessionState::NoSession => return Err(Refusal::NoSession),
        SessionState::Working | SessionState::Holding => return Err(Refusal::Busy),
    }
    if working {
        return Err(Refusal::Busy);
    }
    match prompt_box {
        PromptBox::Empty => Ok(()),
        PromptBox::Absent => Err(Refusal::NoPromptBox),
        PromptBox::Holds(_) => Err(Refusal::PromptBoxHoldsText),
    }
}

/// Whether the prompt box, holding `typed` (`prompt_box_typed`), shows
/// exactly the pasted text, `pasted` as `squash` gives it. Claude Code shows
/// a long paste collapsed, as `[Pasted text #1 +12 lines]`; the box was
/// empty before the paste, so the collapse alone is the paste. The form of
/// the collapse is a guess from Claude Code 2.1: no fixture has one.
fn paste_shown(pasted: &str, typed: Option<&str>) -> bool {
    match typed {
        Some(typed) => typed == pasted || is_collapsed_paste(typed),
        None => false,
    }
}

/// `[Pastedtext#N]` or `[Pastedtext#N+Mlines]`, whitespace taken out.
fn is_collapsed_paste(typed: &str) -> bool {
    let Some(rest) = typed
        .strip_prefix("[Pastedtext#")
        .and_then(|r| r.strip_suffix(']'))
    else {
        return false;
    };
    let (n, lines) = match rest.split_once('+') {
        Some((n, lines)) => (n, lines.strip_suffix("lines").or(lines.strip_suffix("line"))),
        None => (rest, Some("1")),
    };
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    digits(n) && lines.map_or(false, digits)
}

fn live_pane(pane_id: PaneId) -> Option<std::sync::Arc<dyn Pane>> {
    Mux::try_get().and_then(|mux| mux.get_pane(pane_id))
}

/// Sends `text` to pane `pane`'s Claude session and submits it: only to an
/// idle session, not at work on screen, whose prompt box is on screen and
/// empty, so nothing lands in a dialog, in a working session or on Ben's own
/// unsent words. The text is pasted; the box is read again until it holds
/// exactly that text, and only then is the message noted for the pop panels
/// (`panels::note_sent`, as Ben's Enter is) and Enter pressed. A box that does
/// not come to hold it is left as it is, unsubmitted.
///
/// `Err` when nothing was typed. `Ok` once the text is pasted; `on_done`
/// is then called on the GUI thread with `Ok` when the Enter was pressed,
/// or `NotSubmitted`, `WriteFailed` or `NoPane`. The one way the trial
/// features send a prompt; most do it through `send_when_idle`. GUI thread
/// only.
pub fn send_prompt(
    pane_id: PaneId,
    text: &str,
    on_done: impl FnOnce(Result<(), Refusal>) + Send + 'static,
) -> Result<(), Refusal> {
    let text = text.trim_end();
    let pane = live_pane(pane_id).ok_or(Refusal::NoPane)?;
    let screen = Screen::read(&*pane);
    check_send(
        text,
        session(pane_id).state,
        &screen.prompt_box(),
        screen.working(),
    )?;
    if let Err(err) = type_keys(&*pane, 0, text) {
        log::error!("Loupe trial: sending a prompt to pane {pane_id}: {err:#}");
        return Err(Refusal::WriteFailed);
    }
    let pasted = squash(&text.chars().collect::<Vec<_>>());
    promise::spawn::spawn_into_main_thread(async move {
        let result = submit_when_shown(pane_id, &pasted).await;
        if let Err(refusal) = result {
            log::warn!("Loupe trial: prompt pasted in pane {pane_id} not submitted: {refusal:?}");
        }
        on_done(result);
    })
    .detach();
    Ok(())
}

/// Presses Enter in pane `pane_id` once its prompt box shows `pasted`.
async fn submit_when_shown(pane_id: PaneId, pasted: &str) -> Result<(), Refusal> {
    let start = Instant::now();
    loop {
        smol::Timer::after(CONFIRM_EVERY).await;
        let pane = live_pane(pane_id).ok_or(Refusal::NoPane)?;
        let typed = {
            let (rows, ncols) = crate::panels::visible_rows(&*pane);
            prompt_box_typed(&rows, ncols)
        };
        if paste_shown(pasted, typed.as_deref()) {
            crate::panels::note_sent(&*pane, config::configuration().loupe_panels);
            return pane.key_down(KeyCode::Enter, KeyModifiers::NONE).map_err(|err| {
                log::error!("Loupe trial: submitting a prompt in pane {pane_id}: {err:#}");
                Refusal::WriteFailed
            });
        }
        if start.elapsed() >= CONFIRM_FOR {
            return Err(Refusal::NotSubmitted);
        }
    }
}

/// Types into a pane as keys: `backspaces` Backspaces, then `text` as a
/// paste. The one function the trial features and fn dictation type through
/// (Ben's own keys and Loupe's other key handling go their own way).
/// GUI thread only.
pub fn type_keys(pane: &dyn Pane, backspaces: usize, text: &str) -> anyhow::Result<()> {
    for _ in 0..backspaces {
        pane.key_down(KeyCode::Backspace, KeyModifiers::NONE).ok();
    }
    if !text.is_empty() {
        pane.send_paste(text)?;
    }
    Ok(())
}

/// Presses one key in a dialog that stands in place of the prompt box (a
/// permission prompt's "1", a picker's Escape), with no text and no Enter
/// after it. Only when the screen shows no prompt box, so it cannot type
/// into Ben's message: the one way the trial features answer a dialog.
/// GUI thread only.
#[allow(dead_code)] // For the features still to come.
pub fn press_dialog_key(pane_id: PaneId, key: KeyCode) -> Result<(), Refusal> {
    let pane = live_pane(pane_id).ok_or(Refusal::NoPane)?;
    if Screen::read(&*pane).prompt_box() != PromptBox::Absent {
        return Err(Refusal::NoPromptBox);
    }
    pane.key_down(key, KeyModifiers::NONE).map_err(|err| {
        log::error!("Loupe trial: a key to the dialog in pane {pane_id}: {err:#}");
        Refusal::WriteFailed
    })
}

// ---------------------------------------------------------------- Outbox

/// How long a session must have been idle before a prompt goes from the
/// outbox: the HUD's light can lag a submit by a poll or two, so a session
/// Ben has just sent to himself may still read idle for a moment.
const SETTLE: Duration = Duration::from_secs(4);

/// A session still idle this long after a prompt was sent is taken to have
/// finished a turn too quick for the HUD to light it running.
const RESEND_AFTER: Duration = Duration::from_secs(45);

/// Where a prompt goes among those already waiting for its pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Before every prompt waiting, as a check on a finished turn must.
    First,
    /// After every prompt waiting, as a queued prompt does.
    Last,
}

/// A prompt waiting for its pane's session to settle idle: the feature that
/// asked for it, and that feature's own tag for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    pub feature: &'static str,
    pub tag: u64,
    pub text: String,
}

/// What became of a prompt from the outbox, handed to its feature's
/// `on_sent`: `Ok` when it was submitted, or the refusal that ended it
/// (`NoPane` when its pane went away, `NotSubmitted` when it was pasted but
/// left unsubmitted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub pane: PaneId,
    pub prompt: Outgoing,
    pub result: Result<(), Refusal>,
}

#[derive(Default)]
struct PaneOutbox {
    waiting: VecDeque<Outgoing>,
    /// When the last prompt from the outbox went to this pane, by any
    /// feature: one prompt per idle spell across all of them.
    sent_at: Option<Instant>,
}

/// The prompts waiting for each pane. Pure: the poller feeds it the session
/// states and the time.
#[derive(Default)]
struct Outbox {
    panes: HashMap<PaneId, PaneOutbox>,
}

impl Outbox {
    /// Puts `prompt` in pane `pane`'s outbox at `place`; empty text is not
    /// put.
    fn push(&mut self, pane: PaneId, mut prompt: Outgoing, place: Place) -> bool {
        prompt.text = prompt.text.trim().to_string();
        if prompt.text.is_empty() {
            return false;
        }
        let q = &mut self.panes.entry(pane).or_default().waiting;
        match place {
            Place::First => q.push_front(prompt),
            Place::Last => q.push_back(prompt),
        }
        true
    }

    /// Takes out pane `pane`'s prompts from `feature`, those tagged `tag`
    /// or all; how many.
    fn cancel(&mut self, pane: PaneId, feature: &str, tag: Option<u64>) -> usize {
        let Some(q) = self.panes.get_mut(&pane) else {
            return 0;
        };
        let before = q.waiting.len();
        q.waiting
            .retain(|p| !(p.feature == feature && tag.map_or(true, |t| t == p.tag)));
        before - q.waiting.len()
    }

    /// Takes out the prompts of features not in `on`; what was taken.
    fn keep_features(&mut self, on: &HashSet<&str>) -> Vec<(PaneId, Outgoing)> {
        let mut dropped = vec![];
        for (pane, q) in self.panes.iter_mut() {
            let (keep, drop): (VecDeque<_>, VecDeque<_>) =
                q.waiting.drain(..).partition(|p| on.contains(p.feature));
            q.waiting = keep;
            dropped.extend(drop.into_iter().map(|p| (*pane, p)));
        }
        dropped
    }

    /// Pane `pane`'s prompts from `feature`, first to go first.
    fn waiting(&self, pane: PaneId, feature: &str) -> Vec<Outgoing> {
        self.panes.get(&pane).map_or(vec![], |q| {
            q.waiting
                .iter()
                .filter(|p| p.feature == feature)
                .cloned()
                .collect()
        })
    }

    /// The panes with prompts waiting.
    fn panes(&self) -> Vec<PaneId> {
        let mut panes: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, q)| !q.waiting.is_empty())
            .map(|(p, _)| *p)
            .collect();
        panes.sort();
        panes
    }

    /// The prompt to send to pane `pane` now, its session as `obs`: the
    /// first waiting, when the session has settled idle and nothing went to
    /// it in this idle spell, or long enough ago that the turn it began is
    /// over.
    fn ready(&self, pane: PaneId, obs: Observed, now: Instant) -> Option<Outgoing> {
        let q = self.panes.get(&pane)?;
        let next = q.waiting.front()?;
        if obs.state != SessionState::Idle || now.saturating_duration_since(obs.since) < SETTLE {
            return None;
        }
        match q.sent_at {
            None => Some(next.clone()),
            Some(sent) if sent < obs.since => Some(next.clone()),
            Some(sent) if now.saturating_duration_since(sent) >= RESEND_AFTER => Some(next.clone()),
            Some(_) => None,
        }
    }

    /// The first prompt of pane `pane` went at `now`.
    fn mark_sent(&mut self, pane: PaneId, now: Instant) {
        if let Some(q) = self.panes.get_mut(&pane) {
            q.waiting.pop_front();
            q.sent_at = Some(now);
        }
    }

    /// Forgets pane `pane`, which is gone; the prompts it held.
    fn drop_pane(&mut self, pane: PaneId) -> Vec<Outgoing> {
        self.panes
            .remove(&pane)
            .map_or(vec![], |q| q.waiting.into_iter().collect())
    }
}

lazy_static::lazy_static! {
    static ref OUTBOX: Mutex<Outbox> = Mutex::new(Outbox::default());
}

fn outbox() -> MutexGuard<'static, Outbox> {
    OUTBOX.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sends `text` to pane `pane` once, through `send_prompt`, when its session
/// next settles idle (`SETTLE`), at most one prompt per idle spell across all
/// features; `feature` is told what became of it (`Feature::on_sent`), with
/// `tag`. Tried at once and then at each poll. False for empty text. GUI
/// thread only.
pub fn send_when_idle(
    feature: &'static str,
    pane: PaneId,
    tag: u64,
    text: &str,
    place: Place,
) -> bool {
    let prompt = Outgoing {
        feature,
        tag,
        text: text.to_string(),
    };
    if !outbox().push(pane, prompt, place) {
        return false;
    }
    deliver(pane, Instant::now());
    true
}

/// Pane `pane`'s prompts from `feature` still waiting, first to go first.
pub fn waiting(feature: &str, pane: PaneId) -> Vec<Outgoing> {
    outbox().waiting(pane, feature)
}

/// Takes out pane `pane`'s waiting prompts from `feature`, those tagged
/// `tag` or all; how many. Its feature is not told.
pub fn cancel_sends(feature: &str, pane: PaneId, tag: Option<u64>) -> usize {
    outbox().cancel(pane, feature, tag)
}

/// Hands `sent` to its feature, when that is on. GUI thread only.
fn report_sent(sent: Sent) {
    let config = config::configuration();
    let feature = FEATURES
        .iter()
        .copied()
        .find(|f| f.name() == sent.prompt.feature && f.enabled(&config));
    if let Some(feature) = feature {
        feature.on_sent(&sent);
    }
}

/// Sends pane `pane`'s first waiting prompt if it is ready; whether the
/// outbox changed.
fn deliver(pane: PaneId, now: Instant) -> bool {
    let Some(prompt) = outbox().ready(pane, session(pane), now) else {
        return false;
    };
    let reported = prompt.clone();
    let on_done = move |result| {
        report_sent(Sent {
            pane,
            prompt: reported,
            result,
        });
        refresh_windows();
    };
    match send_prompt(pane, &prompt.text, on_done) {
        Ok(()) => {
            outbox().mark_sent(pane, now);
            true
        }
        Err(Refusal::NoPane) => {
            let dropped = outbox().drop_pane(pane);
            for prompt in dropped {
                report_sent(Sent {
                    pane,
                    prompt,
                    result: Err(Refusal::NoPane),
                });
            }
            true
        }
        Err(Refusal::WriteFailed) => {
            log::warn!("Loupe trial: pane {pane}: writing failed; the prompt waits");
            false
        }
        Err(refusal) => {
            log::debug!("Loupe trial: pane {pane} not sent to yet: {refusal:?}");
            false
        }
    }
}

/// At each poll, after the feature hooks: the outbox drops the prompts of
/// panes that closed and of features switched off, and sends what is ready.
fn drain_outbox(config: &Config, closed: &[PaneId], now: Instant) {
    let on: HashSet<&str> = enabled(config).map(|f| f.name()).collect();
    let mut changed = false;
    for pane in closed {
        let dropped = outbox().drop_pane(*pane);
        changed |= !dropped.is_empty();
        for prompt in dropped {
            report_sent(Sent {
                pane: *pane,
                prompt,
                result: Err(Refusal::NoPane),
            });
        }
    }
    changed |= !outbox().keep_features(&on).is_empty();
    let panes = outbox().panes();
    for pane in panes {
        changed |= deliver(pane, now);
    }
    if changed {
        refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_switch_is_off_by_default() {
        let config = Config::default_config();
        assert!(!any_on(&config));
        assert!(palette_actions(&config).is_empty());
        assert!(pane_marks(&config, 1).is_empty());
        assert!(tab_badges(&config, 1, &[1]).is_empty());
    }

    #[test]
    fn rows_are_found_by_their_text_without_its_spaces() {
        let lines = vec![
            (-40, "❯ run the tests".to_string()),
            (-38, "● Bash(cargo test)".to_string()),
            (-30, "❯ run   the tests again".to_string()),
            (2, "❯ runthe tests".to_string()),
        ];
        assert_eq!(rows_holding_in(&lines, "run the tests"), vec![-40, -30, 2]);
        assert_eq!(rows_holding_in(&lines, "Bash(cargo"), vec![-38]);
        assert!(rows_holding_in(&lines, "  ").is_empty());
        assert!(rows_holding_in(&lines, "nowhere").is_empty());
    }

    /// The trial settings have their defaults: the ones that name a
    /// project's own command are empty, so nothing runs until Ben sets them.
    #[test]
    fn the_trial_settings_have_sane_defaults() {
        let config = Config::default_config();
        assert!(config
            .loupe_trial_verify_stop_prompt
            .starts_with("Before you stop"));
        assert_eq!(config.loupe_trial_failure_feedback_test_command, "");
        assert_eq!(config.loupe_trial_handoff_threshold, 160_000);
        assert_eq!(config.loupe_trial_morning_open_board_command, "");
        assert!(config
            .loupe_trial_voice_light_scorer_command
            .starts_with("ssh imac "));
        assert!(config
            .loupe_trial_voice_light_scorer_command
            .contains("uv run score.py --serve"));
    }

    #[test]
    fn features_have_distinct_names_and_actions() {
        let names: HashSet<&str> = FEATURES.iter().map(|f| f.name()).collect();
        assert_eq!(names.len(), FEATURES.len());
        let mut actions = HashSet::new();
        for f in FEATURES.iter() {
            for spec in f.actions() {
                assert!(spec.name.starts_with(&format!("{}.", f.name())));
                assert!(actions.insert(spec.name), "{} twice", spec.name);
            }
        }
    }

    #[test]
    fn the_queue_switch_offers_its_actions() {
        let mut config = Config::default_config();
        config.loupe_trial_queue = true;
        assert!(any_on(&config));
        let actions = palette_actions(&config);
        assert!(actions.contains(&KeyAssignment::LoupeTrial("queue.add".to_string())));
        assert!(actions.contains(&KeyAssignment::LoupeTrial("queue.clear".to_string())));
        assert!(action_spec("queue.add").is_some());
        assert!(action_spec("nothing.here").is_none());
    }

    #[test]
    fn lights_are_read_and_a_stale_file_is_none() {
        let json = r#"{"at": 1000, "tabs": [
            {"cwd": "/a", "light": "running", "pane": 3, "tab": "a"},
            {"cwd": "/b", "light": "attention", "pane": 7, "tab": "b"},
            {"cwd": "/c", "light": "holding", "pane": 9, "tab": "c"},
            {"cwd": "/d", "light": "no-tab", "pane": 11, "tab": "d"}]}"#;
        let read = parse_lights(json, 1010);
        assert_eq!(read.get(&3), Some(&SessionState::Working));
        assert_eq!(read.get(&7), Some(&SessionState::Idle));
        assert_eq!(read.get(&9), Some(&SessionState::Holding));
        assert_eq!(read.get(&11), None);
        assert!(parse_lights(json, 1000 + LIGHTS_STALE_AFTER_SECS + 1).is_empty());
        assert!(parse_lights("not json", 1000).is_empty());
    }

    #[test]
    fn session_changes_become_events_and_keep_their_start() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let t2 = t0 + Duration::from_secs(2);
        let first = HashMap::from([(3, SessionState::Working)]);
        let (s1, e1) = update_sessions(&HashMap::new(), &first, t0);
        assert_eq!(e1.len(), 1);
        assert_eq!(
            (e1[0].from, e1[0].to),
            (SessionState::NoSession, SessionState::Working)
        );

        let (s2, e2) = update_sessions(&s1, &first, t1);
        assert!(e2.is_empty());
        assert_eq!(s2[&3].since, t0);

        let idle = HashMap::from([(3, SessionState::Idle)]);
        let (s3, e3) = update_sessions(&s2, &idle, t2);
        assert_eq!(
            (e3[0].from, e3[0].to),
            (SessionState::Working, SessionState::Idle)
        );
        assert_eq!(s3[&3].since, t2);

        let (s4, e4) = update_sessions(&s3, &HashMap::new(), t2);
        assert!(s4.is_empty());
        assert_eq!(
            (e4[0].from, e4[0].to),
            (SessionState::Idle, SessionState::NoSession)
        );
    }

    #[test]
    fn a_prompt_goes_only_to_an_idle_session_with_an_empty_box() {
        use PromptBox::*;
        use SessionState::*;
        assert_eq!(check_send("go on", Idle, &Empty, false), Ok(()));
        assert_eq!(check_send("  ", Idle, &Empty, false), Err(Refusal::EmptyText));
        assert_eq!(
            check_send("go on", NoSession, &Empty, false),
            Err(Refusal::NoSession)
        );
        assert_eq!(check_send("go on", Working, &Empty, false), Err(Refusal::Busy));
        assert_eq!(check_send("go on", Holding, &Empty, false), Err(Refusal::Busy));
        // Lit idle, but at work on screen: the light lags.
        assert_eq!(check_send("go on", Idle, &Empty, true), Err(Refusal::Busy));
        assert_eq!(
            check_send("go on", Idle, &Absent, false),
            Err(Refusal::NoPromptBox)
        );
        assert_eq!(
            check_send("go on", Idle, &Holds("mine".into()), false),
            Err(Refusal::PromptBoxHoldsText)
        );
    }

    #[test]
    fn enter_waits_for_exactly_the_pasted_text() {
        assert!(paste_shown("goon", Some("goon")));
        assert!(!paste_shown("goon", Some("go")));
        assert!(!paste_shown("goon", Some("")));
        assert!(!paste_shown("goon", Some("goonmine")));
        assert!(!paste_shown("goon", None));
        assert!(paste_shown("long", Some("[Pastedtext#1+12lines]")));
        assert!(paste_shown("long", Some("[Pastedtext#3]")));
        assert!(!paste_shown("long", Some("[Pastedtext#1+12lines]mine")));
        assert!(!paste_shown("long", Some("[Pastedtext#]")));
    }

    /// The fixtures' screens as `send_prompt` reads them: a placeholder or
    /// a suggestion is an empty box; a turn under way is busy.
    #[test]
    fn the_fixture_screens_read_as_sending_needs() {
        use crate::panels::fixtures::{screen, screen_at};
        let read = |rows: Vec<RowView>| Screen::from_rows(rows, 120, &[]);
        for name in ["one-line", "tmux-truecolor", "multiline-paste", "picker"] {
            let s = read(screen_at(name, "Try \""));
            assert_eq!(s.prompt_box(), PromptBox::Empty, "{}", name);
            assert!(!s.working(), "{}", name);
            assert_eq!(
                check_send("go on", SessionState::Idle, &s.prompt_box(), s.working()),
                Ok(()),
                "{}: a first send", name
            );
        }
        let s = read(screen("tool-call"));
        assert_eq!(s.prompt_box(), PromptBox::Empty);
        for name in ["one-line", "tool-call", "dialog", "diff", "tmux"] {
            let s = read(screen_at(name, "esc to interrupt"));
            assert!(s.working(), "{}", name);
        }
        assert_eq!(read(screen("dialog")).prompt_box(), PromptBox::Absent);
        assert_eq!(read(screen("picker")).prompt_box(), PromptBox::Absent);
        assert!(matches!(
            read(screen("multiline-paste-dec16")).prompt_box(),
            PromptBox::Holds(_)
        ));
    }

    fn obs(state: SessionState, since: Instant) -> Observed {
        Observed { state, since }
    }

    fn out(feature: &'static str, tag: u64, text: &str) -> Outgoing {
        Outgoing {
            feature,
            tag,
            text: text.to_string(),
        }
    }

    #[test]
    fn the_outbox_keeps_order_and_puts_first_ahead() {
        let mut o = Outbox::default();
        assert!(o.push(1, out("queue", 0, "first"), Place::Last));
        assert!(o.push(1, out("queue", 0, "  second \n"), Place::Last));
        assert!(!o.push(1, out("queue", 0, "   "), Place::Last));
        assert!(o.push(1, out("verify_stop", 7, "check"), Place::First));
        assert_eq!(o.waiting(1, "queue").len(), 2);
        assert_eq!(o.waiting(2, "queue").len(), 0);
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        assert_eq!(o.ready(1, idle, t0 + SETTLE).map(|p| p.text).as_deref(), Some("check"));
        o.mark_sent(1, t0 + SETTLE);
        let later = obs(SessionState::Idle, t0 + SETTLE * 3);
        assert_eq!(
            o.ready(1, later, t0 + SETTLE * 4).map(|p| p.text).as_deref(),
            Some("first")
        );
    }

    #[test]
    fn nothing_goes_to_a_working_or_absent_session() {
        let mut o = Outbox::default();
        o.push(1, out("queue", 0, "go on"), Place::Last);
        let t0 = Instant::now();
        let then = t0 + SETTLE * 10;
        assert_eq!(o.ready(1, obs(SessionState::Working, t0), then), None);
        assert_eq!(o.ready(1, obs(SessionState::Holding, t0), then), None);
        assert_eq!(o.ready(1, obs(SessionState::NoSession, t0), then), None);
        assert_eq!(o.ready(2, obs(SessionState::Idle, t0), then), None);
    }

    #[test]
    fn an_idle_session_must_settle_first() {
        let mut o = Outbox::default();
        o.push(1, out("queue", 0, "go on"), Place::Last);
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        assert_eq!(o.ready(1, idle, t0), None);
        assert_eq!(o.ready(1, idle, t0 + SETTLE - Duration::from_millis(1)), None);
        assert!(o.ready(1, idle, t0 + SETTLE).is_some());
    }

    /// One prompt per idle spell, whichever features they come from, and
    /// the gate holds when the outbox has run empty in between.
    #[test]
    fn one_prompt_per_idle_spell_across_features() {
        let mut o = Outbox::default();
        o.push(1, out("queue", 0, "one"), Place::Last);
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        let sent = t0 + SETTLE;
        o.mark_sent(1, sent);
        o.push(1, out("wire", 3, "two"), Place::Last);
        assert_eq!(o.ready(1, idle, sent + Duration::from_secs(1)), None);
        assert_eq!(o.ready(1, idle, sent + RESEND_AFTER - Duration::from_secs(1)), None);
        let again = obs(SessionState::Idle, sent + Duration::from_secs(20));
        assert_eq!(
            o.ready(1, again, sent + Duration::from_secs(20) + SETTLE)
                .map(|p| p.text)
                .as_deref(),
            Some("two")
        );
        // A turn too quick for the HUD to light running: the next goes
        // after RESEND_AFTER.
        assert_eq!(
            o.ready(1, idle, sent + RESEND_AFTER).map(|p| p.text).as_deref(),
            Some("two")
        );
    }

    #[test]
    fn cancelling_closing_and_switching_off_drop_prompts() {
        let mut o = Outbox::default();
        o.push(1, out("queue", 0, "one"), Place::Last);
        o.push(1, out("queue", 0, "two"), Place::Last);
        o.push(1, out("wire", 5, "three"), Place::Last);
        o.push(2, out("wire", 6, "four"), Place::Last);
        assert_eq!(o.cancel(1, "wire", Some(9)), 0);
        assert_eq!(o.cancel(1, "queue", None), 2);
        assert_eq!(o.waiting(1, "wire").len(), 1);
        assert_eq!(o.drop_pane(1).len(), 1);
        assert_eq!(o.panes(), vec![2]);
        let dropped = o.keep_features(&HashSet::from(["queue"]));
        assert_eq!(dropped, vec![(2, out("wire", 6, "four"))]);
        assert!(o.panes().is_empty());
    }

    #[test]
    fn the_screen_reads_the_prompt_box() {
        let row = RowView::plain;
        let rule = |n: usize| row(&"─".repeat(n), n);
        let screen = Screen::from_rows(vec![rule(30), row("❯ ", 30), rule(30)], 30, &[]);
        assert_eq!(screen.prompt_box(), PromptBox::Empty);
        assert_eq!(screen.text()[1], "❯");
        let screen = Screen::from_rows(vec![rule(30), row("❯ draft", 30), rule(30)], 30, &[]);
        assert_eq!(screen.prompt_box(), PromptBox::Holds("draft".into()));
        let screen = Screen::from_rows(vec![row("● Done.", 30)], 30, &[]);
        assert_eq!(screen.prompt_box(), PromptBox::Absent);
    }
}
