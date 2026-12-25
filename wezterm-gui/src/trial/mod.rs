//! Loupe trial features: thirteen features tried out in Loupe, one file each,
//! each behind its own configuration switch `loupe_trial_<name>`, off by
//! default. With every switch off nothing here runs: each call into this
//! module from the window code is gated on `any_on` or on the feature's own
//! switch, the poller does not start, and no palette entry, key, mark or badge
//! is added.
//!
//! What the features share is here, once, and the window code calls in at one
//! place for each, dispatching to every feature whose switch is on, so a
//! feature is written in its own file alone:
//!
//! - `send_prompt`: the one way to send a prompt into a pane's Claude session
//!   (its text, then Enter), on `type_keys`, the one function that types into a
//!   pane, which fn dictation uses too.
//! - `session` and `Feature::on_session`: whether a pane's session is working,
//!   holding or idle, or has none, read from LoupeHUD's lights file, the source
//!   of the tab dots (`read_lights`).
//! - `Screen`: a pane's visible rows, their text, the pop panel zones the
//!   classifier finds in them, and what the prompt box holds.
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

use crate::panels::classify::{classify_sent, prompt_box_text, PanelLayout, Zone};
use crate::panels::RowView;
use config::keyassignment::KeyAssignment;
use config::Config;
use mux::pane::{Pane, PaneId};
use mux::tab::TabId;
use mux::Mux;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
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
    /// overlay.
    pub pane: Option<PaneId>,
    #[allow(dead_code)] // For the features still to come.
    pub tab: Option<TabId>,
}

impl<'a> ActionContext<'a> {
    pub(crate) fn new(
        term_window: &'a mut crate::TermWindow,
        pane: Option<PaneId>,
        tab: Option<TabId>,
    ) -> Self {
        Self {
            term_window,
            pane,
            tab,
        }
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
}

// ---------------------------------------------------------------- Screen

/// What a pane's prompt box holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptBox {
    /// No prompt box on screen: a dialog or permission prompt stands in its
    /// place, or the pane is not a Claude session.
    Absent,
    Empty,
    /// Text Ben typed and has not sent, whitespace taken out.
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
        let dims = pane.get_dimensions();
        let top = dims.physical_top;
        let (_, lines) = pane.get_lines(top..top + dims.viewport_rows as StableRowIndex);
        let palette = pane.palette();
        let rows = lines
            .iter()
            .map(|line| RowView::from_line(line, &palette))
            .collect();
        Self::from_rows(
            rows,
            dims.cols,
            &crate::panels::sent::for_pane(pane.pane_id()),
        )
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

    pub fn prompt_box(&self) -> PromptBox {
        match prompt_box_text(&self.rows, self.ncols) {
            None => PromptBox::Absent,
            Some(text) if text.is_empty() => PromptBox::Empty,
            Some(text) => PromptBox::Holds(text),
        }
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
    NoPane,
    /// The pane has no Claude session the HUD knows.
    NoSession,
    /// The session is working or holding.
    Busy,
    /// A dialog or permission prompt stands where the prompt box was.
    NoPromptBox,
    /// Ben has text in the prompt box that he has not sent.
    PromptBoxHoldsText,
}

/// How long after the text the Enter that submits it is sent, so that Claude
/// Code takes it as its own key and not as part of the paste.
const SUBMIT_AFTER: Duration = Duration::from_millis(150);

/// Whether a prompt may be sent to a session in `state` whose prompt box is
/// `prompt_box`.
fn check_send(text: &str, state: SessionState, prompt_box: &PromptBox) -> Result<(), Refusal> {
    if text.trim().is_empty() {
        return Err(Refusal::EmptyText);
    }
    match state {
        SessionState::Idle => {}
        SessionState::NoSession => return Err(Refusal::NoSession),
        SessionState::Working | SessionState::Holding => return Err(Refusal::Busy),
    }
    match prompt_box {
        PromptBox::Empty => Ok(()),
        PromptBox::Absent => Err(Refusal::NoPromptBox),
        PromptBox::Holds(_) => Err(Refusal::PromptBoxHoldsText),
    }
}

/// Sends `text` to pane `pane`'s Claude session and submits it: pasted, then
/// Enter. Only to an idle session whose prompt box is on screen and empty, so
/// nothing lands in a dialog, in a working session or on Ben's own unsent
/// words. The one way the trial features send a prompt. GUI thread only.
pub fn send_prompt(pane_id: PaneId, text: &str) -> Result<(), Refusal> {
    let text = text.trim_end();
    let pane = Mux::try_get()
        .and_then(|mux| mux.get_pane(pane_id))
        .ok_or(Refusal::NoPane)?;
    let prompt_box = Screen::read(&*pane).prompt_box();
    check_send(text, session(pane_id).state, &prompt_box)?;
    if let Err(err) = type_keys(&*pane, 0, text) {
        log::error!("Loupe trial: sending a prompt to pane {pane_id}: {err:#}");
        return Err(Refusal::NoPane);
    }
    promise::spawn::spawn_into_main_thread(async move {
        smol::Timer::after(SUBMIT_AFTER).await;
        if let Some(pane) = Mux::try_get().and_then(|mux| mux.get_pane(pane_id)) {
            pane.key_down(KeyCode::Enter, KeyModifiers::NONE).ok();
        }
    })
    .detach();
    Ok(())
}

/// Types into a pane as keys: `backspaces` Backspaces, then `text` as a
/// paste. The one function that types into a pane, for fn dictation's edits
/// and `send_prompt`. GUI thread only.
pub fn type_keys(pane: &dyn Pane, backspaces: usize, text: &str) -> anyhow::Result<()> {
    for _ in 0..backspaces {
        pane.key_down(KeyCode::Backspace, KeyModifiers::NONE).ok();
    }
    if !text.is_empty() {
        pane.send_paste(text)?;
    }
    Ok(())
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
        assert_eq!(check_send("go on", Idle, &Empty), Ok(()));
        assert_eq!(check_send("  ", Idle, &Empty), Err(Refusal::EmptyText));
        assert_eq!(
            check_send("go on", NoSession, &Empty),
            Err(Refusal::NoSession)
        );
        assert_eq!(check_send("go on", Working, &Empty), Err(Refusal::Busy));
        assert_eq!(check_send("go on", Holding, &Empty), Err(Refusal::Busy));
        assert_eq!(
            check_send("go on", Idle, &Absent),
            Err(Refusal::NoPromptBox)
        );
        assert_eq!(
            check_send("go on", Idle, &Holds("mine".into())),
            Err(Refusal::PromptBoxHoldsText)
        );
    }

    #[test]
    fn the_screen_reads_the_prompt_box() {
        let row = |s: &str, n: usize| {
            let mut text: Vec<char> = s.chars().collect();
            text.resize(n, ' ');
            RowView {
                bg: vec![None; n],
                text,
            }
        };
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
