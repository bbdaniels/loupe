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
//!   settles idle (`waiting`, `cancel_sends`, `Feature::on_sent`). Both type
//!   through `type_keys`, the one function the trial code and fn dictation
//!   type through; `press_dialog_key` answers a dialog; `scroll_session`
//!   turns the mouse wheel over a session to move its own view.
//! - `session` and `Feature::on_session`: whether a pane's session is working,
//!   holding or idle, or has none, read from LoupeHUD's lights file, the source
//!   of the tab dots (`read_lights`), with the session's folder
//!   (`session_cwd`).
//! - `Screen`: a pane's visible rows, their text, the pop panel zones the
//!   classifier finds in them, the newest reply's rows (`last_reply_rows`),
//!   what the prompt box holds, and whether a turn is under way;
//!   `ScreenCache`, what a feature works out from a pane's screen, kept until
//!   the pane changes, for marks drawn from the screen; `rows_holding` finds
//!   rows by their text.
//! - `transcript_for`, `Transcript`, `TranscriptFile`: a session's transcript
//!   on disk, read as it grows, with its replies, tokens (`Usage`), tool
//!   calls and their durations (`ToolCall`), and prompts; `pane_transcript`,
//!   a pane's transcript kept read off the GUI thread for features that draw
//!   from it at every paint; `tool_header` and `ToolCall::shown_by`, a tool
//!   block's header row on screen matched to its call.
//! - `Mark` and `MarkStyle` (a fill, an underline or a text `Label`) over
//!   cells; `TabMark`, a square at a tab's corner or a strip along its bottom
//!   edge (`TabMark::along`, placed by `tab_mark_box`); `TabLink`, a bar
//!   between two tabs (`Feature::tab_links`, placed by `tab_link_boxes`);
//!   `Badge`, text after a tab's title; and `Hit`, a click on any of them
//!   (`Feature::on_click`).
//! - `ActionSpec`, `ActionContext`: actions in the command palette and the key
//!   map (`KeyAssignment::LoupeTrial`), and from the context a line read from
//!   Ben, a new tab (`spawn_tab`, also free with `NewTab` and `OnSpawned`), a
//!   scroll to a row, the selected text and the tab under the mouse
//!   (`hovered_tab`); `activate_tab` and `window_and_tab_of_pane` find and
//!   show a tab.
//! - `claim_dictation`, `DictationHold`, `DictationClaim`: a feature may take
//!   a hold of the dictation keys over a pane or the session box
//!   (`Feature::claim_dictation`) and gets its words (`Feature::on_dictation`)
//!   in place of the pane or LoupeHUD's box.
//! - `run_job`, `run_command`, `CommandOutput`: work off the GUI thread and a
//!   shell command with a time limit (`login_shell_args`, the same shell for
//!   a tab opened on a command), which `run_command_until` also ends on a
//!   `Cancel`; `LineChild`, a long-lived child process
//!   spoken to a line at a time (`ChildEvent`); `FileWatch` and
//!   `watch_files`, a settled watch on a folder's files.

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
use crate::panels::{PanelKind, RowView};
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
use termwiz::surface::SequenceNo;
use wezterm_term::{KeyCode, KeyModifiers, StableRowIndex};
use window::Modifiers;

// ---------------------------------------------------------------- Features

/// One trial feature. Every method but `name` and `enabled` does nothing
/// unless the feature overrides it, and none is called while the feature's
/// switch is off. All are called on the GUI thread. A feature acts through
/// the shared hooks of this module (listed in its doc): it sends with
/// `send_prompt` or `send_when_idle`, draws with marks, tab marks, tab links
/// and badges, takes clicks in `on_click` and dictation in `on_dictation`,
/// and does slow work with `run_job`, `LineChild` or `watch_files`, never on
/// the GUI thread.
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

    /// Its switch went off, found at the next poll: it ends what it keeps
    /// running (a child, a watch), since no other hook is called once it is
    /// off.
    fn on_off(&self) {}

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

    /// The links to draw between tabs.
    fn tab_links(&self) -> Vec<TabLink> {
        vec![]
    }

    /// Ben clicked one of its clickable marks.
    fn on_click(&self, _hit: &Hit, _ctx: &mut ActionContext) {}

    /// What became of a prompt it gave `send_when_idle`.
    fn on_sent(&self, _sent: &Sent) {}

    /// Whether it takes a hold of the dictation keys made over `hold`. The
    /// words of a hold taken are neither typed into the pane nor sent from
    /// the session box: they go to `on_dictation`. The first feature, in
    /// `FEATURES` order, that takes a hold has it.
    fn claim_dictation(&self, _hold: &DictationHold) -> bool {
        false
    }

    /// The final words of a hold it took, trimmed and not empty; not called
    /// for a hold that was cancelled, failed, or heard nothing.
    fn on_dictation(&self, _hold: &DictationHold, _text: &str) {}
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

/// When Ben last pressed a key or a mouse button, or turned the wheel, in
/// any Loupe window. Loupe's own typing and wheel turns go straight to the
/// pane and are not counted.
static ACTED_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// Ben pressed a key or a mouse button, or turned the wheel; from the
/// window code, on the GUI thread. Nothing is kept with every switch off.
pub fn acted(config: &Config) {
    if any_on(config) {
        *ACTED_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

/// Whether Ben has acted since `at`: work Loupe does on his behalf over
/// several ticks (a seek by the wheel) stops when he takes over.
pub fn acted_since(at: Instant) -> bool {
    let acted_at = *ACTED_AT.lock().unwrap_or_else(|e| e.into_inner());
    acted_at.map_or(false, |acted_at| acted_at > at)
}

fn enabled<'a>(config: &'a Config) -> impl Iterator<Item = &'static dyn Feature> + 'a {
    FEATURES.iter().copied().filter(move |f| f.enabled(config))
}

/// The names in `before` that are not in `now`: the switches that went off.
fn went_off(before: &[&'static str], now: &[&'static str]) -> Vec<&'static str> {
    before
        .iter()
        .copied()
        .filter(|name| !now.contains(name))
        .collect()
}

lazy_static::lazy_static! {
    /// The features that were on at the last poll.
    static ref WERE_ON: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
}

/// Calls `on_off` for each feature whose switch went off since the last
/// poll, and keeps which are on now.
fn note_switches(config: &Config) {
    let now: Vec<&'static str> = enabled(config).map(|f| f.name()).collect();
    let off = {
        let mut were = WERE_ON.lock().unwrap_or_else(|e| e.into_inner());
        let off = went_off(&were, &now);
        *were = now;
        off
    };
    for feature in FEATURES.iter().filter(|f| off.contains(&f.name())) {
        feature.on_off();
    }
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

    /// The tab under the mouse in this window's tab bar, or under one of its
    /// tab marks: where Ben points at a tab's dot. `None` when the mouse is
    /// elsewhere or outside the window.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn hovered_tab(&self) -> Option<TabId> {
        self.term_window.trial_hovered_tab()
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
    if !has_gui_window(window) {
        on_spawned(Err(anyhow::anyhow!(
            "mux window {window} has no GUI window"
        )));
        return;
    }
    in_window(window, None, move |ctx| ctx.spawn_tab(tab, on_spawned));
}

fn has_gui_window(window: MuxWindowId) -> bool {
    crate::frontend::try_front_end()
        .and_then(|f| f.gui_window_for_mux_window(window))
        .is_some()
}

/// Calls `f` with an `ActionContext` of mux window `window`, its front pane
/// `pane`, once the window takes it on the GUI thread: for a feature that,
/// after a job, asks Ben a line (`read_line`) or opens a tab where an
/// action's context is gone (morning_open). False, and `f` dropped, when the
/// window has no GUI window. GUI thread only.
pub fn in_window(
    window: MuxWindowId,
    pane: Option<PaneId>,
    f: impl FnOnce(&mut ActionContext) + Send + 'static,
) -> bool {
    use window::WindowOps;
    let Some(gui_window) =
        crate::frontend::try_front_end().and_then(|f| f.gui_window_for_mux_window(window))
    else {
        return false;
    };
    // `Apply` takes a `Sync` closure, which a boxed `FnOnce` is not alone.
    let job = Mutex::new(Some(f));
    gui_window
        .window
        .notify(crate::termwindow::TermWindowNotif::Apply(Box::new(
            move |term_window| {
                let job = job.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(f) = job {
                    f(&mut ActionContext::new(term_window, pane));
                }
            },
        )));
    true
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

/// How a mark is drawn: a fill under the text of its cells, a bar along
/// their bottom over the text, or a label: its text in the title font, on a
/// fill of the mark's color, from the mark's first column and as tall as
/// the row, over the pane's text; the fill is as wide as the mark's columns
/// or the text, whichever is wider, and the text is black or white,
/// whichever stands out more (`label_text_rgb`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)] // For the features still to come.
pub enum MarkStyle {
    Fill,
    Underline,
    Label(String),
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

/// A clickable mark on a tab: a small square at the tab's top right, the
/// squares set right to left, or a strip on the tab's bottom edge
/// (`tab_mark_box`).
#[derive(Clone, Debug, PartialEq)]
pub struct TabMark {
    pub id: u64,
    pub rgb: (u8, u8, u8),
    /// For a strip, where along the tab's bottom edge it lies, as fractions
    /// of the tab's width from its left end (0.0) to its right end (1.0);
    /// `None` for a square.
    pub along: Option<Range<f32>>,
}

/// A link drawn between two tabs of one window: a bar low in the tab bar
/// from the middle of tab `from` to the middle of tab `to`, with a square at
/// each end (`tab_link_boxes`), drawn only when both tabs are in the window.
/// It is clickable; its `Hit` carries neither pane nor tab, so the feature
/// knows it by its `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabLink {
    pub id: u64,
    pub from: TabId,
    pub to: TabId,
    pub rgb: (u8, u8, u8),
}

/// Text after a tab's title, in `color` (`#rrggbb`) or the title's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub color: Option<String>,
}

/// A click on a mark: the feature that drew it and its id, and the pane or
/// tab it was on; neither for a tab link.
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

/// The tab links of every feature that is on.
pub fn tab_links(config: &Config) -> Vec<(&'static str, TabLink)> {
    if !any_on(config) {
        return vec![];
    }
    enabled(config)
        .flat_map(|f| f.tab_links().into_iter().map(move |l| (f.name(), l)))
        .collect()
}

/// The least width of a tab mark strip, and the least height of the box
/// that takes its clicks, in pixels, so that a strip for a moment in a long
/// run can still be seen and clicked. Guesses, untried on screen.
const STRIP_LEAST_WIDTH: f32 = 3.;
const STRIP_LEAST_HIT_HEIGHT: f32 = 6.;

/// The thickness of a tab mark strip or a tab link bar on a tab `height`
/// pixels high.
fn tab_line_thickness(height: f32) -> f32 {
    (height / 8.).max(2.)
}

/// Where a tab mark goes on a tab whose box is `tab`: the box drawn and the
/// box that takes its clicks. A square is the `corner`th from the right,
/// counting from 0, and None when it no longer fits; a strip is None when
/// its range is empty, reversed or not a number.
pub fn tab_mark_box(
    along: Option<&Range<f32>>,
    tab: window::RectF,
    corner: usize,
) -> Option<(window::RectF, window::RectF)> {
    match along {
        None => {
            let size = (tab.height() / 5.).max(4.);
            let gap = size / 2.;
            let x = tab.max_x() - gap - (corner + 1) as f32 * (size + gap);
            let square = euclid::rect(x, tab.min_y() + gap, size, size);
            (x >= tab.min_x()).then_some((square, square))
        }
        Some(along) => {
            let (start, end) = (along.start.clamp(0., 1.), along.end.clamp(0., 1.));
            if !(start < end) {
                return None;
            }
            let thick = tab_line_thickness(tab.height());
            let width = ((end - start) * tab.width()).max(STRIP_LEAST_WIDTH);
            let x = (tab.min_x() + start * tab.width()).min(tab.max_x() - width);
            let strip = euclid::rect(x, tab.max_y() - thick, width, thick);
            let hit_height = thick.max(STRIP_LEAST_HIT_HEIGHT);
            let hit = euclid::rect(x, tab.max_y() - hit_height, width, hit_height);
            Some((strip, hit))
        }
    }
}

/// Where a tab link goes between tabs whose boxes are `from` and `to`, the
/// `lane`th link drawn in the window, counting from 0: its bar, then the
/// squares at its two ends. The bars sit above the tab mark strips, each
/// lane above the one before.
pub fn tab_link_boxes(from: window::RectF, to: window::RectF, lane: usize) -> [window::RectF; 3] {
    let thick = tab_line_thickness(from.height().min(to.height()));
    let bottom = from.max_y().min(to.max_y()) - thick - 1. - lane as f32 * (thick * 2. + 1.);
    let (a, b) = (from.center().x, to.center().x);
    let (left, right) = (a.min(b), a.max(b));
    let y = bottom - thick * 2.;
    let bar = euclid::rect(left, y + thick / 2., right - left, thick);
    let end = |x: f32| euclid::rect(x - thick, y, thick * 2., thick * 2.);
    [bar, end(a), end(b)]
}

/// The color of a label's text on a fill of `rgb`: black on a light fill,
/// white on a dark one, by the fill's luminance.
pub fn label_text_rgb(rgb: (u8, u8, u8)) -> (u8, u8, u8) {
    let (r, g, b) = (rgb.0 as f32, rgb.1 as f32, rgb.2 as f32);
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 140. {
        (0, 0, 0)
    } else {
        (255, 255, 255)
    }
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
    /// The folder the session runs in, as the HUD knows it.
    #[serde(default)]
    cwd: String,
}

/// The session state and folder of each pane the lights file names, read at
/// `now` (seconds since 1970); empty when the file is stale or unreadable.
fn parse_lights(json: &str, now: i64) -> HashMap<PaneId, (SessionState, String)> {
    let file: LightsFile = match serde_json::from_str(json) {
        Ok(file) => file,
        Err(_) => return HashMap::new(),
    };
    if now - file.at > LIGHTS_STALE_AFTER_SECS {
        return HashMap::new();
    }
    file.tabs
        .into_iter()
        .map(|row| (row.pane, (SessionState::from_light(&row.light), row.cwd)))
        .filter(|(_, (state, _))| *state != SessionState::NoSession)
        .collect()
}

/// The session states in the lights file now. The file exists only where
/// LoupeHUD runs (the Mac); elsewhere every pane has no session.
fn read_lights() -> HashMap<PaneId, (SessionState, String)> {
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
    /// The folder of each session, as the lights file gives it.
    cwds: HashMap<PaneId, String>,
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
            note_switches(&config);
            if !any_on(&config) {
                *poll_state() = Poll::default();
                transcripts().clear();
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
    let lights = read_lights();
    let read: HashMap<PaneId, SessionState> = lights
        .iter()
        .map(|(pane, (state, _))| (*pane, *state))
        .collect();
    let live: HashSet<PaneId> = Mux::try_get()
        .map(|mux| mux.iter_panes().iter().map(|p| p.pane_id()).collect())
        .unwrap_or_default();
    let (events, closed) = {
        let mut poll = poll_state();
        let (sessions, events) = update_sessions(&poll.sessions, &read, now);
        poll.sessions = sessions;
        poll.cwds = lights
            .into_iter()
            .filter(|(_, (_, cwd))| !cwd.is_empty())
            .map(|(pane, (_, cwd))| (pane, cwd))
            .collect();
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
    read_transcripts(&closed, now);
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

    /// The rows of the newest reply on screen: the last of Claude's turns
    /// the classifier finds, when no turn of Ben's comes after it. `None`
    /// when the classifier finds no turns, or Ben's newest message has no
    /// reply on screen yet.
    pub fn last_reply_rows(&self) -> Option<Range<usize>> {
        let zones = &self.layout.as_ref()?.zones;
        let last = zones.iter().rposition(|z| z.kind != PanelKind::PromptBox)?;
        (zones[last].kind == PanelKind::Claude).then(|| zones[last].rows.clone())
    }
}

/// What a feature works out from a pane's screen, kept until the pane's
/// contents change: `get` reads the screen (`Screen::read`) and works it out
/// again only when the pane's sequence number has moved since the last
/// time, so that a feature can draw its marks from the screen at every paint
/// (`Feature::pane_marks`) without reading the screen at every paint, and a
/// click finds what was drawn (`latest`). One per feature, in a static.
pub struct ScreenCache<T> {
    panes: Mutex<Vec<(PaneId, SequenceNo, T)>>,
}

impl<T: Clone> ScreenCache<T> {
    pub const fn new() -> Self {
        Self {
            panes: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(PaneId, SequenceNo, T)>> {
        self.panes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What was worked out for pane `pane` at sequence number `seqno`, when
    /// that is what is kept.
    fn kept(&self, pane: PaneId, seqno: SequenceNo) -> Option<T> {
        self.lock()
            .iter()
            .find(|(p, s, _)| *p == pane && *s == seqno)
            .map(|(_, _, value)| value.clone())
    }

    fn keep(&self, pane: PaneId, seqno: SequenceNo, value: T) {
        let mut panes = self.lock();
        panes.retain(|(p, _, _)| *p != pane);
        panes.push((pane, seqno, value));
    }

    /// What `work_out` makes of pane `pane`'s screen now, worked out again
    /// only when the pane changed; `None` when the pane is gone. GUI thread
    /// only.
    pub fn get(&self, pane: PaneId, work_out: impl FnOnce(&Screen) -> T) -> Option<T> {
        let live = live_pane(pane)?;
        let seqno = live.get_current_seqno();
        if let Some(value) = self.kept(pane, seqno) {
            return Some(value);
        }
        let value = work_out(&Screen::read(&*live));
        self.keep(pane, seqno, value.clone());
        Some(value)
    }

    /// What was last worked out for pane `pane`, as last drawn, without
    /// reading its screen.
    pub fn latest(&self, pane: PaneId) -> Option<T> {
        self.lock()
            .iter()
            .find(|(p, _, _)| *p == pane)
            .map(|(_, _, value)| value.clone())
    }

    /// Forgets pane `pane`, which is gone.
    pub fn forget(&self, pane: PaneId) {
        self.lock().retain(|(p, _, _)| *p != pane);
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

impl Refusal {
    /// Why a prompt was not sent, in a few words for a badge.
    pub fn words(self) -> &'static str {
        match self {
            Self::EmptyText => "nothing to send",
            Self::NoPane => "the pane is gone",
            Self::NoSession => "no session here",
            Self::Busy => "the session is busy",
            Self::NoPromptBox => "a dialog is open",
            Self::PromptBoxHoldsText => "the prompt box holds text",
            Self::WriteFailed => "writing failed",
            Self::NotSubmitted => "pasted but not submitted",
        }
    }
}

/// Short notices, one per pane, shown after a tab's title for `lasts` and
/// then dropped: what became of a send Ben made without looking at its
/// pane. One per feature, in a static; the feature shows `text` in its
/// `tab_badge` and calls `expire` in its `on_tick`.
pub struct Notices {
    lasts: Duration,
    notes: Mutex<Vec<(PaneId, String, Instant)>>,
}

impl Notices {
    pub const fn new(lasts: Duration) -> Self {
        Self {
            lasts,
            notes: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(PaneId, String, Instant)>> {
        self.notes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shows `text` for pane `pane` from `at`, in place of its notice before.
    pub fn show(&self, pane: PaneId, text: String, at: Instant) {
        let mut notes = self.lock();
        notes.retain(|(p, _, _)| *p != pane);
        notes.push((pane, text, at));
    }

    /// The newest notice still showing at `now` for any of `panes`.
    pub fn text(&self, panes: &[PaneId], now: Instant) -> Option<String> {
        self.lock()
            .iter()
            .rev()
            .find(|(p, _, at)| panes.contains(p) && now.saturating_duration_since(*at) < self.lasts)
            .map(|(_, text, _)| text.clone())
    }

    /// Drops the notices shown longer than `lasts` by `now`; whether any was.
    pub fn expire(&self, now: Instant) -> bool {
        let mut notes = self.lock();
        let before = notes.len();
        notes.retain(|(_, _, at)| now.saturating_duration_since(*at) < self.lasts);
        notes.len() != before
    }

    /// Forgets pane `pane`, which is gone.
    pub fn forget(&self, pane: PaneId) {
        self.lock().retain(|(p, _, _)| *p != pane);
    }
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

/// Whether a key may be pressed in a dialog of a session in `state` whose
/// screen shows the prompt box `prompt_box`: a session the HUD knows, and
/// no prompt box on screen. The session may be in any state the HUD gives:
/// which light a permission prompt or a picker shows is not read here.
fn check_dialog_key(state: SessionState, prompt_box: &PromptBox) -> Result<(), Refusal> {
    if state == SessionState::NoSession {
        return Err(Refusal::NoSession);
    }
    match prompt_box {
        PromptBox::Absent => Ok(()),
        _ => Err(Refusal::NoPromptBox),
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
        Some((n, lines)) => (
            n,
            lines.strip_suffix("lines").or(lines.strip_suffix("line")),
        ),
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
            return pane
                .key_down(KeyCode::Enter, KeyModifiers::NONE)
                .map_err(|err| {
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
/// after it. Only to a pane with a Claude session the HUD knows, so a shell
/// or an editor showing a numbered list never takes the key, and only when
/// the screen shows no prompt box, so it cannot type into Ben's message: the
/// one way the trial features answer a dialog. GUI thread only.
pub fn press_dialog_key(pane_id: PaneId, key: KeyCode) -> Result<(), Refusal> {
    let pane = live_pane(pane_id).ok_or(Refusal::NoPane)?;
    check_dialog_key(session(pane_id).state, &Screen::read(&*pane).prompt_box())?;
    pane.key_down(key, KeyModifiers::NONE).map_err(|err| {
        log::error!("Loupe trial: a key to the dialog in pane {pane_id}: {err:#}");
        Refusal::WriteFailed
    })
}

/// Turns the mouse wheel over the middle of pane `pane_id` `notches` times,
/// up or down, as a mouse report to the program in it: Claude Code draws in
/// the alternate screen with no terminal scrollback and scrolls its own view
/// on the wheel, so this is how a feature moves a session's view to an
/// earlier turn (timeline). Only when the program has taken the mouse in the
/// alternate screen, for the terminal turns a wheel into arrow keys
/// otherwise, and an arrow in Claude Code's prompt box recalls history; the
/// one way the trial features scroll a session. GUI thread only.
#[allow(dead_code)] // For the features still to come.
pub fn scroll_session(pane_id: PaneId, up: bool, notches: usize) -> Result<(), Refusal> {
    use wezterm_term::input::{MouseButton, MouseEvent, MouseEventKind};
    let pane = live_pane(pane_id).ok_or(Refusal::NoPane)?;
    if !(pane.is_alt_screen_active() && pane.is_mouse_grabbed()) {
        return Err(Refusal::NoSession);
    }
    let dims = pane.get_dimensions();
    let event = MouseEvent {
        kind: MouseEventKind::Press,
        x: dims.cols / 2,
        y: (dims.viewport_rows / 2) as wezterm_term::VisibleRowIndex,
        x_pixel_offset: 0,
        y_pixel_offset: 0,
        button: if up {
            MouseButton::WheelUp(1)
        } else {
            MouseButton::WheelDown(1)
        },
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..notches {
        pane.mouse_event(event).map_err(|err| {
            log::error!("Loupe trial: the wheel in pane {pane_id}: {err:#}");
            Refusal::WriteFailed
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------- Outbox

/// How long a session must have been idle before a prompt goes from the
/// outbox: the HUD's light can lag a submit by a poll or two, so a session
/// Ben has just sent to himself may still read idle for a moment.
const SETTLE: Duration = Duration::from_secs(4);

/// A session still idle this long after a prompt was sent is taken to have
/// finished a turn too quick for the HUD to light it running.
const RESEND_AFTER: Duration = Duration::from_secs(45);

/// The outbox sends nothing until Ben has pressed no key or button for this
/// long: keys he typed into a pane that its program has not drawn yet would
/// leave the prompt box reading empty and mix with the paste. A guess.
const QUIET_FOR: Duration = Duration::from_secs(1);

/// Whether Ben, who last acted at `acted_at`, has been still for `QUIET_FOR`
/// at `now`.
fn ben_quiet(acted_at: Option<Instant>, now: Instant) -> bool {
    acted_at.map_or(true, |at| now.saturating_duration_since(at) >= QUIET_FOR)
}

/// Where a prompt goes among those already waiting for its pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Before every prompt waiting, as a check on a finished turn must.
    #[allow(dead_code)] // For verify_stop, still to come.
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
    if !ben_quiet(*ACTED_AT.lock().unwrap_or_else(|e| e.into_inner()), now) {
        return false;
    }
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

// ---------------------------------------------------------------- Transcripts

/// The folder pane `pane`'s session runs in: the one the lights file gives
/// for it, else the pane's own working directory as its shell reports it.
pub fn session_cwd(pane: PaneId) -> Option<std::path::PathBuf> {
    if let Some(cwd) = poll_state().cwds.get(&pane) {
        return Some(cwd.into());
    }
    live_pane(pane)?
        .get_current_working_dir(mux::pane::CachePolicy::AllowStale)
        .and_then(|url| url.to_file_path().ok())
}

/// The folder Claude Code keeps the transcripts of sessions run in `cwd`:
/// `~/.claude/projects/` and the path with every character but an ASCII
/// letter or digit made `-`. Checked against the 17 folders on the iMac
/// whose transcripts name their cwd, all matching; how it treats a letter
/// outside ASCII, or a path too long for one file name, is not known.
fn transcript_dir(cwd: &std::path::Path) -> std::path::PathBuf {
    let name: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    config::HOME_DIR.join(".claude/projects").join(name)
}

/// The transcript of pane `pane`'s session: the most recently written
/// `.jsonl` file in the transcript folder of its working folder
/// (`session_cwd`). Its limits: two sessions in one folder cannot be told
/// apart, so the one that wrote last is taken; a session run on another
/// machine (over ssh, or in a tmux there) has its transcript there, and none
/// is found or a wrong local one is; a CLAUDE_CONFIG_DIR other than
/// `~/.claude` is not followed. Reads the folder: call it inside `run_job`
/// or no more than once a poll.
#[allow(dead_code)] // A hook for the features still to come.
pub fn transcript_for(pane: PaneId) -> Option<std::path::PathBuf> {
    newest_jsonl(&transcript_dir(&session_cwd(pane)?))
}

fn newest_jsonl(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().extension().map_or(false, |e| e == "jsonl"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max()
        .map(|(_, path)| path)
}

/// The tokens of one model reply, as the API counted them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl Usage {
    /// The size of the context after this reply: all it read and wrote.
    pub fn context(&self) -> u64 {
        self.input + self.cache_read + self.cache_creation + self.output
    }
}

/// One model reply: Claude Code writes one transcript line per content block
/// of it, each carrying the reply's id and its usage; they count once here.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub id: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub usage: Usage,
    /// Its text blocks, in order, a blank line between two.
    pub text: String,
}

/// One tool call: `started` is when it began to run (its `call-started`
/// line, else the line of the reply that asked for it), `ended` when its
/// result was written, `is_error` whether the result was an error.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// The reply that asked for it, whose output tokens it shares with that
    /// reply's other blocks.
    pub reply: String,
    pub started: Option<chrono::DateTime<chrono::Utc>>,
    pub ended: Option<chrono::DateTime<chrono::Utc>>,
    pub is_error: bool,
    /// The input the model gave it, as the transcript holds it.
    pub input: serde_json::Value,
}

/// The input fields Claude Code shows in a tool block's header, in the order
/// they are looked for: a command, a file, a pattern, an address, a query,
/// a subagent's description. Read from Claude Code 2.1 screens for Bash,
/// Read and Update (`panels/fixtures/diff.log`); the rest are guesses.
const TOOL_KEY_FIELDS: [&str; 8] = [
    "command",
    "file_path",
    "notebook_path",
    "pattern",
    "url",
    "query",
    "description",
    "prompt",
];

/// The names Claude Code shows in a tool block's header for a tool whose
/// name differs there: `Update` for Edit is read from a fixture
/// (`diff.log`); the rest are guesses.
const TOOL_SHOWN_NAMES: [(&str, &str); 5] = [
    ("Edit", "Update"),
    ("MultiEdit", "Update"),
    ("Write", "Create"),
    ("Grep", "Search"),
    ("Glob", "Search"),
];

impl ToolCall {
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn duration(&self) -> Option<Duration> {
        (self.ended? - self.started?).to_std().ok()
    }

    /// The input field Claude Code shows in the block's header, its first
    /// line only: the command, the file, the pattern (`TOOL_KEY_FIELDS`),
    /// else the first text field; empty when the input has none.
    pub fn key_argument(&self) -> String {
        let text = TOOL_KEY_FIELDS
            .iter()
            .find_map(|key| self.input.get(*key).and_then(|v| v.as_str()))
            .or_else(|| {
                self.input
                    .as_object()
                    .and_then(|fields| fields.values().find_map(|v| v.as_str()))
            })
            .unwrap_or("");
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    }

    /// Whether the tool block whose header is `header` shows this call: the
    /// names agree (or are a known pair, `TOOL_SHOWN_NAMES`) and one of the
    /// header's arguments and the call's key argument holds the other,
    /// whitespace taken out, so that a header cut short with `…`, a relative
    /// path or a `pattern: "x"` form still matches. A text shorter than
    /// three characters must match exactly.
    pub fn shown_by(&self, header: &ToolHeader) -> bool {
        let names = header.name == self.name
            || TOOL_SHOWN_NAMES.contains(&(self.name.as_str(), header.name.as_str()));
        if !names {
            return false;
        }
        let squash_str = |s: &str| squash(&s.chars().collect::<Vec<_>>());
        let (shown, key) = (squash_str(&header.args), squash_str(&self.key_argument()));
        if shown.chars().count() < 3 || key.chars().count() < 3 {
            return shown == key;
        }
        key.contains(&shown) || shown.contains(&key)
    }
}

/// The header row of a tool block as Claude Code draws it: `● Bash(ls -la)`,
/// `⏺ Read(notes.txt)` (`⏺` on macOS, `●` elsewhere), its name and the text
/// between the parentheses, cut short where the row ends or at a `…`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolHeader {
    pub name: String,
    pub args: String,
}

/// The tool block header row `text` is, if it is one: the block's dot, a
/// name that starts with a capital letter, and an opening parenthesis right
/// after it. A reply's text after the dot is not a header unless it looks
/// just so, so a caller matches the header against the transcript
/// (`ToolCall::shown_by`). An MCP tool's header, which starts with the
/// server's name in lower case, is not read.
pub fn tool_header(text: &str) -> Option<ToolHeader> {
    let rest = text.trim_start().strip_prefix(['●', '⏺'])?.trim_start();
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let args = rest[name.len()..].strip_prefix('(')?.trim_end();
    let args = args.strip_suffix(')').unwrap_or(args);
    let args = args.split('…').next().unwrap_or("").trim();
    Some(ToolHeader {
        name,
        args: args.to_string(),
    })
}

/// A user message of the session, and when it was written.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether it came through the prompt box (its `origin.kind` is
    /// `human`), rather than from Claude Code itself, as a compaction's
    /// summary or a skill's text does. A prompt `send_prompt` typed into the
    /// box should count as `human` too; that is untested.
    pub human: bool,
}

/// A session's transcript as the trial features need it: the prompts, the
/// model's replies with their tokens, the tool calls with their times, and
/// the ends of turns. A subagent's lines (`isSidechain`) and lines of a kind
/// not needed are skipped; a line that is not JSON is skipped too, so a file
/// read while it is being written loses nothing but its unfinished line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    pub prompts: Vec<Prompt>,
    pub replies: Vec<Reply>,
    pub tools: Vec<ToolCall>,
    /// When each turn ended (Claude Code's `turn_duration` line).
    pub stops: Vec<chrono::DateTime<chrono::Utc>>,
    reply_at: HashMap<String, usize>,
    tool_at: HashMap<String, usize>,
}

fn timestamp(line: &serde_json::Value) -> Option<chrono::DateTime<chrono::Utc>> {
    let text = line.get("timestamp")?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

fn usage_of(usage: &serde_json::Value) -> Usage {
    let n = |key: &str| usage.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
    Usage {
        input: n("input_tokens"),
        output: n("output_tokens"),
        cache_read: n("cache_read_input_tokens"),
        cache_creation: n("cache_creation_input_tokens"),
    }
}

impl Transcript {
    /// The transcript in `text`, a whole file's worth of lines.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn parse(text: &str) -> Self {
        let mut transcript = Self::default();
        for line in text.lines() {
            transcript.add_line(line);
        }
        transcript
    }

    /// The context's size after the last reply, the measure handoff reads.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn context_tokens(&self) -> Option<u64> {
        self.replies.last().map(|r| r.usage.context())
    }

    /// The result of the last turn: its last reply with text, when that
    /// came after the last prompt (wire sends it on). A turn whose replies
    /// after its prompt hold no text has none; a reply or prompt with no
    /// time is taken to be in order.
    pub fn last_result(&self) -> Option<&Reply> {
        let reply = self.replies.iter().rev().find(|r| !r.text.is_empty())?;
        let prompt_at = self.prompts.last().and_then(|p| p.at);
        match (prompt_at, reply.at) {
            (Some(prompt), Some(reply_at)) if reply_at < prompt => None,
            _ => Some(reply),
        }
    }

    /// Adds one transcript line.
    pub fn add_line(&mut self, line: &str) {
        let Ok(line) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        if line.get("isSidechain").and_then(|v| v.as_bool()) == Some(true) {
            return;
        }
        let at = timestamp(&line);
        match line.get("type").and_then(|v| v.as_str()) {
            Some("assistant") => self.add_reply(&line, at),
            Some("user") => self.add_user(&line, at),
            Some("call-started") => {
                let id = line.get("toolUseId").and_then(|v| v.as_str());
                if let Some(&i) = id.and_then(|id| self.tool_at.get(id)) {
                    self.tools[i].started = at.or(self.tools[i].started);
                }
            }
            Some("system") => {
                if line.get("subtype").and_then(|v| v.as_str()) == Some("turn_duration") {
                    self.stops.extend(at);
                }
            }
            _ => {}
        }
    }

    fn add_reply(&mut self, line: &serde_json::Value, at: Option<chrono::DateTime<chrono::Utc>>) {
        let Some(message) = line.get("message") else {
            return;
        };
        let Some(id) = message.get("id").and_then(|v| v.as_str()) else {
            return;
        };
        let usage = message.get("usage").map(usage_of).unwrap_or_default();
        match self.reply_at.get(id) {
            // A later line of one reply carries its usage as of then.
            Some(&i) => self.replies[i].usage = usage,
            None => {
                self.reply_at.insert(id.to_string(), self.replies.len());
                self.replies.push(Reply {
                    id: id.to_string(),
                    at,
                    usage,
                    text: String::new(),
                });
            }
        }
        let reply = self.reply_at[id];
        let blocks = message.get("content").and_then(|v| v.as_array());
        for block in blocks.into_iter().flatten() {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                let text = block.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let held = &mut self.replies[reply].text;
                if !text.trim().is_empty() {
                    if !held.is_empty() {
                        held.push_str("\n\n");
                    }
                    held.push_str(text.trim());
                }
                continue;
            }
            if block.get("type").and_then(|v| v.as_str()) != Some("tool_use") {
                continue;
            }
            let Some(tool) = block.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if self.tool_at.contains_key(tool) {
                continue;
            }
            self.tool_at.insert(tool.to_string(), self.tools.len());
            self.tools.push(ToolCall {
                id: tool.to_string(),
                name: block
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                reply: id.to_string(),
                started: at,
                ended: None,
                is_error: false,
                input: block.get("input").cloned().unwrap_or_default(),
            });
        }
    }

    fn add_user(&mut self, line: &serde_json::Value, at: Option<chrono::DateTime<chrono::Utc>>) {
        let content = line.get("message").and_then(|m| m.get("content"));
        let is_meta = line.get("isMeta").and_then(|v| v.as_bool()) == Some(true);
        let human = line
            .get("origin")
            .and_then(|o| o.get("kind"))
            .and_then(|v| v.as_str())
            == Some("human");
        match content {
            Some(serde_json::Value::String(text)) if !is_meta => self.prompts.push(Prompt {
                text: text.clone(),
                at,
                human,
            }),
            Some(serde_json::Value::Array(blocks)) => {
                let mut text = String::new();
                for block in blocks {
                    match block.get("type").and_then(|v| v.as_str()) {
                        Some("tool_result") => {
                            let id = block.get("tool_use_id").and_then(|v| v.as_str());
                            if let Some(&i) = id.and_then(|id| self.tool_at.get(id)) {
                                self.tools[i].ended = at;
                                self.tools[i].is_error = block
                                    .get("is_error")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                            }
                        }
                        Some("text") => {
                            text.push_str(block.get("text").and_then(|v| v.as_str()).unwrap_or(""))
                        }
                        _ => {}
                    }
                }
                if !text.is_empty() && !is_meta {
                    self.prompts.push(Prompt { text, at, human });
                }
            }
            _ => {}
        }
    }
}

/// A transcript file read as it grows: each `update` reads only what was
/// added since the last, whole lines only.
#[derive(Debug)]
pub struct TranscriptFile {
    pub path: std::path::PathBuf,
    pub transcript: Transcript,
    read_to: u64,
}

impl TranscriptFile {
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            transcript: Transcript::default(),
            read_to: 0,
        }
    }

    /// Reads what was added to the file; whether anything was. A file that
    /// shrank was rewritten, and is read again from its start.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn update(&mut self) -> std::io::Result<bool> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&self.path)?;
        let len = file.metadata()?.len();
        if len < self.read_to {
            self.transcript = Transcript::default();
            self.read_to = 0;
        }
        if len == self.read_to {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(self.read_to))?;
        let mut bytes = vec![];
        file.take(len - self.read_to).read_to_end(&mut bytes)?;
        let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
            return Ok(false);
        };
        let text = String::from_utf8_lossy(&bytes[..=end]);
        for line in text.lines() {
            self.transcript.add_line(line);
        }
        self.read_to += end as u64 + 1;
        Ok(true)
    }
}

/// How often a watched pane's transcript is read further, and how long a
/// pane no feature has asked about stays watched.
const TRANSCRIPT_READ_EVERY: Duration = Duration::from_secs(2);
const TRANSCRIPT_KEPT_FOR: Duration = Duration::from_secs(60);

/// A pane's transcript as `pane_transcript` keeps it.
struct WatchedTranscript {
    file: Option<TranscriptFile>,
    latest: Option<std::sync::Arc<Transcript>>,
    asked_at: Instant,
    read_at: Option<Instant>,
    reading: bool,
    /// When it was first asked for: a transcript last written before then
    /// is taken to be an older session's in the same folder, not this one's.
    first_seen: SystemTime,
}

lazy_static::lazy_static! {
    static ref TRANSCRIPTS: Mutex<HashMap<PaneId, WatchedTranscript>> = Mutex::new(HashMap::new());
}

fn transcripts() -> MutexGuard<'static, HashMap<PaneId, WatchedTranscript>> {
    TRANSCRIPTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pane `pane`'s transcript as last read, for the features that draw from
/// it at every paint (timeline, block_cost): asking starts the watch, and
/// the poller reads the file further off the GUI thread every
/// `TRANSCRIPT_READ_EVERY` while some feature keeps asking, redrawing the
/// windows when it grew. `None` until a first read finds a transcript of
/// this session (`transcript_for`, whose limits hold here too): a session
/// that has not written since it was first asked for is not read, so a
/// session older than the switch shows nothing until its next turn, and is
/// then read whole.
pub fn pane_transcript(pane: PaneId) -> Option<std::sync::Arc<Transcript>> {
    let now = Instant::now();
    let mut watched = transcripts();
    let entry = watched.entry(pane).or_insert_with(|| WatchedTranscript {
        file: None,
        latest: None,
        asked_at: now,
        read_at: None,
        reading: false,
        first_seen: SystemTime::now(),
    });
    entry.asked_at = now;
    entry.latest.clone()
}

/// Whether watched transcript `w` is due a read at `now`.
fn transcript_due(w: &WatchedTranscript, now: Instant) -> bool {
    !w.reading
        && w.read_at.map_or(true, |at| {
            now.saturating_duration_since(at) >= TRANSCRIPT_READ_EVERY
        })
}

/// Each poll: forgets the transcripts of closed panes and of panes no
/// feature asked about for `TRANSCRIPT_KEPT_FOR`, and reads the others
/// further when due.
fn read_transcripts(closed: &[PaneId], now: Instant) {
    let due: Vec<(PaneId, Option<TranscriptFile>, SystemTime)> = {
        let mut watched = transcripts();
        watched.retain(|pane, w| {
            !closed.contains(pane)
                && now.saturating_duration_since(w.asked_at) < TRANSCRIPT_KEPT_FOR
        });
        watched
            .iter_mut()
            .filter(|(_, w)| transcript_due(w, now))
            .map(|(pane, w)| {
                w.reading = true;
                (*pane, w.file.take(), w.first_seen)
            })
            .collect()
    };
    for (pane, file, first_seen) in due {
        run_job(
            move || read_transcript(pane, file, first_seen),
            move |(file, grown)| {
                let changed = {
                    let mut watched = transcripts();
                    let Some(w) = watched.get_mut(&pane) else {
                        return;
                    };
                    w.reading = false;
                    w.read_at = Some(Instant::now());
                    w.file = file;
                    match grown {
                        Some(latest) => {
                            w.latest = Some(latest);
                            true
                        }
                        None => false,
                    }
                };
                if changed {
                    refresh_windows();
                }
            },
        );
    }
}

/// Reads pane `pane`'s transcript further, off the GUI thread: the file,
/// and the transcript when it grew or is a new file.
fn read_transcript(
    pane: PaneId,
    file: Option<TranscriptFile>,
    first_seen: SystemTime,
) -> (Option<TranscriptFile>, Option<std::sync::Arc<Transcript>>) {
    let Some(path) = transcript_for(pane) else {
        return (file, None);
    };
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map_or(false, |modified| modified >= first_seen);
    if !fresh {
        return (file, None);
    }
    let (mut file, new) = match file {
        Some(file) if file.path == path => (file, false),
        _ => (TranscriptFile::new(path), true),
    };
    let grew = match file.update() {
        Ok(grew) => grew,
        Err(err) => {
            log::debug!("Loupe trial: reading {}: {err:#}", file.path.display());
            false
        }
    };
    let latest = (grew || new).then(|| std::sync::Arc::new(file.transcript.clone()));
    (Some(file), latest)
}

// ---------------------------------------------------------------- Dictation

/// What a hold of the dictation keys was made over, as a feature is asked
/// whether it takes the hold (`Feature::claim_dictation`). fn dictation is
/// macOS only (`crate::dictation`), and asks here only while a trial switch
/// is on; with every switch off, or no feature taking the hold, its words
/// are typed or sent exactly as before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationHold {
    /// fn, or right Option, held while Loupe had the keyboard: the focused
    /// window's active pane, asked at the press, and the text selected in
    /// it then, `None` when nothing was.
    Pane {
        pane: PaneId,
        selection: Option<String>,
    },
    /// The session box keys, right Option with right Command, let go with
    /// the mouse over a tab in a Loupe window's tab bar: that tab, and its
    /// panes with the active pane first. A tab's dot is drawn inside its
    /// title by Ben's WezTerm configuration, at a place this code cannot
    /// know, so the whole tab counts as its dot (`hovered_tab`).
    SessionBox { tab: TabId, panes: Vec<PaneId> },
}

/// A hold a feature took: the feature's name and what the hold was over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationClaim {
    pub feature: &'static str,
    pub hold: DictationHold,
}

/// The first of `features` that takes a hold over `hold`.
fn claimant<'a>(
    mut features: impl Iterator<Item = &'a dyn Feature>,
    hold: &DictationHold,
) -> Option<&'a dyn Feature> {
    features.find(|feature| feature.claim_dictation(hold))
}

/// The claim on a hold over `hold`, when a feature whose switch is on takes
/// it; `None` with every switch off. On the GUI thread.
pub fn claim_dictation(config: &Config, hold: DictationHold) -> Option<DictationClaim> {
    let feature = claimant(enabled(config), &hold)?;
    Some(DictationClaim {
        feature: feature.name(),
        hold,
    })
}

/// Hands the final words of a claimed hold to the feature that took it,
/// unless its switch went off meanwhile or `text` is only spaces. On the
/// GUI thread.
pub fn dictated(config: &Config, claim: &DictationClaim, text: &str) {
    hand_dictation(enabled(config), claim, text);
}

fn hand_dictation<'a>(
    mut features: impl Iterator<Item = &'a dyn Feature>,
    claim: &DictationClaim,
    text: &str,
) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Some(feature) = features.find(|feature| feature.name() == claim.feature) {
        feature.on_dictation(&claim.hold, text);
    }
}

// ---------------------------------------------------------------- Jobs

/// Runs `job` on a thread of its own and then calls `on_done` with what it
/// returned on the GUI thread, so that a slow job (a test run, a board
/// listing, a transcript read) does not hold up the window.
#[allow(dead_code)] // A hook for the features still to come.
pub fn run_job<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    on_done: impl FnOnce(T) + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("loupe trial job".to_string())
        .spawn(move || {
            let result = job();
            promise::spawn::spawn_into_main_thread(async move { on_done(result) }).detach();
        });
    if let Err(err) = spawned {
        log::error!("Loupe trial: cannot start a job thread: {err:#}");
    }
}

/// What a command printed, and how it ended: `status` is its exit code,
/// `None` when a signal ended it or it was killed at its time limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CommandOutput {
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn success(&self) -> bool {
        self.status == Some(0) && !self.timed_out
    }
}

/// Command line `command` as Ben's login shell runs it (`$SHELL -l -c`,
/// `/bin/sh` when SHELL is unset), so that it finds the programs on his PATH
/// even when Loupe was opened from the Dock, in a process group of its own
/// so that killing it kills what it started.
fn shell_command(command: &str) -> std::process::Command {
    let argv = login_shell_args(command);
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

/// The argument vector that runs command line `command` in Ben's login
/// shell, `$SHELL -l -c <command>` (`/bin/sh` when SHELL is unset): for
/// `shell_command`, and for a tab that a feature opens on a command
/// (`NewTab::args`), so that it finds the programs on his PATH too.
pub fn login_shell_args(command: &str) -> Vec<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string());
    vec![
        shell,
        "-l".to_string(),
        "-c".to_string(),
        command.to_string(),
    ]
}

/// Kills the process group that `shell_command` started `child` in.
fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    child.kill().ok();
}

/// Runs `command` through the login shell in directory `cwd` and waits for
/// it, killing it and all it started after `limit`. Blocks: a feature calls
/// it inside `run_job`.
#[allow(dead_code)] // A hook for the features still to come.
pub fn run_command(
    command: &str,
    cwd: Option<&std::path::Path>,
    limit: Duration,
) -> anyhow::Result<CommandOutput> {
    run_command_until(command, cwd, limit, &Cancel::new())
}

/// A way to end a `run_command_until` from another thread: a run whose
/// result no one wants any more (its watch ended, its switch went off).
/// Clones share one flag.
#[derive(Clone, Debug, Default)]
pub struct Cancel(std::sync::Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// `run_command`, which also kills the command and all it started once
/// `cancel` is cancelled, and is then `Err`. Blocks: a feature calls it
/// inside `run_job`.
pub fn run_command_until(
    command: &str,
    cwd: Option<&std::path::Path>,
    limit: Duration,
    cancel: &Cancel,
) -> anyhow::Result<CommandOutput> {
    anyhow::ensure!(!cancel.is_cancelled(), "cancelled before it started");
    use std::io::Read;
    use std::process::Stdio;
    let mut cmd = shell_command(command);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let mut child = cmd.spawn()?;
    let read_all = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = vec![];
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes).ok();
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read_all(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read_all(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let started = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.is_cancelled() {
            cancelled = true;
            kill_group(&mut child);
            break child.wait()?;
        }
        if started.elapsed() >= limit {
            timed_out = true;
            kill_group(&mut child);
            break child.wait()?;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // The shell may have exited before what it started: end those too, so
    // that the pipes close.
    kill_group(&mut child);
    if cancelled {
        stdout.join().ok();
        stderr.join().ok();
        anyhow::bail!("cancelled");
    }
    Ok(CommandOutput {
        status: if timed_out { None } else { status.code() },
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
        timed_out,
    })
}

/// What a `LineChild` reports: a line it printed, without its newline, or
/// that its output closed (it exited, or closed it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildEvent {
    Line(String),
    Closed,
}

/// A long-lived child process spoken to a line at a time: each line written
/// to it is one request, each line it prints is reported to the feature on
/// the GUI thread (voice_light's scorer). It is run through the login shell
/// (`shell_command`), what it prints on its standard error goes to the log,
/// and it is killed, with all it started, when this is dropped. Whether its
/// answers come in the order of the requests is up to the child; a feature
/// matches them by an id it puts in each line. The lines are written on a
/// thread of their own, so a child slow to read its input (a scorer busy on
/// a long reply, an ssh link that stalls) never holds up the GUI thread.
pub struct LineChild {
    child: std::process::Child,
    /// The lines for the writer thread; dropping it ends the thread, which
    /// closes the child's standard input.
    lines: std::sync::mpsc::Sender<String>,
}

impl LineChild {
    /// Starts command line `command`, calling `on_event` on the GUI thread
    /// for each line it prints and once when its output closes.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn start(
        command: &str,
        on_event: impl Fn(ChildEvent) + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let on_event = std::sync::Arc::new(on_event);
        Self::start_with_sink(command, move |event| {
            let on_event = on_event.clone();
            promise::spawn::spawn_into_main_thread(async move { on_event(event) }).detach();
        })
    }

    /// `start`, with each event handed to `sink` on the reader thread.
    fn start_with_sink(
        command: &str,
        mut sink: impl FnMut(ChildEvent) + Send + 'static,
    ) -> anyhow::Result<Self> {
        use std::io::BufRead;
        use std::process::Stdio;
        let mut child = shell_command(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no standard input"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no standard output"))?;
        let stderr = child.stderr.take();
        let name = command.to_string();
        let (lines, to_write) = std::sync::mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("loupe trial child stdin".to_string())
            .spawn(move || {
                use std::io::Write;
                for line in to_write {
                    let written = stdin
                        .write_all(line.as_bytes())
                        .and_then(|()| stdin.write_all(b"\n"))
                        .and_then(|()| stdin.flush());
                    if let Err(err) = written {
                        log::warn!("Loupe trial child: writing a line: {err:#}");
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("loupe trial child".to_string())
            .spawn(move || {
                for line in std::io::BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) => sink(ChildEvent::Line(line)),
                        Err(_) => break,
                    }
                }
                sink(ChildEvent::Closed);
            })?;
        if let Some(stderr) = stderr {
            std::thread::Builder::new()
                .name("loupe trial child stderr".to_string())
                .spawn(move || {
                    for line in std::io::BufReader::new(stderr).lines().flatten() {
                        log::debug!("Loupe trial child {name}: {line}");
                    }
                })?;
        }
        Ok(Self { child, lines })
    }

    /// Hands `line` to the writer thread, which writes it and a newline to
    /// the child; does not wait for the write. A line holding a newline would
    /// be two requests, and is refused. `Err` once a write has failed (the
    /// child closed its input or exited): that line and any after it are not
    /// written, and the child's close is reported as it comes.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn send_line(&mut self, line: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!line.contains('\n'), "a request line holds a newline");
        self.lines
            .send(line.to_string())
            .map_err(|_| anyhow::anyhow!("the child no longer takes lines"))
    }

    /// Whether the child is still running.
    #[allow(dead_code)] // A hook for the features still to come.
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for LineChild {
    fn drop(&mut self) {
        kill_group(&mut self.child);
        self.child.wait().ok();
    }
}

/// Files a `watch_files` watch reports changes under, until it is dropped.
pub struct FileWatch {
    _watcher: notify::RecommendedWatcher,
}

/// After a change, how long the watch waits for the files to go quiet before
/// it reports them all at once: a save, a checkout or a formatter touches
/// many files in a burst. A guess.
const WATCH_SETTLE: Duration = Duration::from_millis(500);

/// A burst that never settles (a log written without pause) is reported
/// after this many settle times all the same.
const WATCH_BURST_AT_MOST: u32 = 10;

/// Whether a change at `path` counts, under watched folder `root`: not inside
/// a hidden folder (`.git`, `.venv`) or a build output folder (`target`,
/// `node_modules`, `__pycache__`), which a test run itself writes and which
/// would set the watch off again.
fn watched_change(root: &std::path::Path, path: &std::path::Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let rel: Vec<_> = rel.components().collect();
    rel.iter().all(|c| {
        let name = c.as_os_str().to_string_lossy();
        !(name.starts_with('.')
            || name == "target"
            || name == "node_modules"
            || name == "__pycache__")
    })
}

/// Watches every file under folder `root`, and once a burst of changes there
/// has settled (`WATCH_SETTLE`) calls `on_change` on the GUI thread with the
/// changed paths, sorted, leaving out hidden and build output folders
/// (`watched_change`). Dropping the watch stops it. Blocks while it sets the
/// watch on every folder under `root`, which in a large tree takes a while:
/// a feature calls it inside `run_job`.
#[allow(dead_code)] // A hook for the features still to come.
pub fn watch_files(
    root: &std::path::Path,
    on_change: impl Fn(Vec<std::path::PathBuf>) + Send + Sync + 'static,
) -> anyhow::Result<FileWatch> {
    let on_change = std::sync::Arc::new(on_change);
    watch_files_with_sink(root, WATCH_SETTLE, move |paths| {
        let on_change = on_change.clone();
        promise::spawn::spawn_into_main_thread(async move { on_change(paths) }).detach();
    })
}

/// `watch_files`, with each settled burst handed to `sink` on the watch's
/// thread.
fn watch_files_with_sink(
    root: &std::path::Path,
    settle: Duration,
    mut sink: impl FnMut(Vec<std::path::PathBuf>) + Send + 'static,
) -> anyhow::Result<FileWatch> {
    use notify::{EventKind, Watcher};
    let root = root.canonicalize()?;
    let (tx, rx) = std::sync::mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&root, notify::RecursiveMode::Recursive)?;
    let paths_of = {
        let root = root.clone();
        move |event: notify::Result<notify::Event>| -> Vec<std::path::PathBuf> {
            match event {
                Ok(event) => match event.kind {
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => event
                        .paths
                        .into_iter()
                        .filter(|p| watched_change(&root, p))
                        .collect(),
                    _ => vec![],
                },
                Err(_) => vec![],
            }
        }
    };
    std::thread::Builder::new()
        .name("loupe trial file watch".to_string())
        .spawn(move || {
            while let Ok(event) = rx.recv() {
                let mut paths = paths_of(event);
                if paths.is_empty() {
                    continue;
                }
                let burst = Instant::now();
                while burst.elapsed() < settle * WATCH_BURST_AT_MOST {
                    match rx.recv_timeout(settle) {
                        Ok(event) => paths.extend(paths_of(event)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                paths.sort();
                paths.dedup();
                sink(paths);
            }
        })?;
    Ok(FileWatch { _watcher: watcher })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switches_that_went_off_are_found() {
        assert_eq!(
            went_off(&["queue", "voice_light"], &["queue"]),
            vec!["voice_light"]
        );
        assert_eq!(
            went_off(&["queue"], &["queue", "voice_light"]),
            Vec::<&str>::new()
        );
        assert_eq!(went_off(&["a", "b"], &[]), vec!["a", "b"]);
    }

    #[test]
    fn every_switch_is_off_by_default() {
        let config = Config::default_config();
        assert!(!any_on(&config));
        assert!(palette_actions(&config).is_empty());
        assert!(pane_marks(&config, 1).is_empty());
        assert!(tab_badges(&config, 1, &[1]).is_empty());
    }

    #[test]
    fn the_outbox_waits_until_ben_has_been_still_a_moment() {
        let at = Instant::now();
        assert!(ben_quiet(None, at), "Ben has not acted at all");
        assert!(!ben_quiet(Some(at), at), "Ben acted just now");
        assert!(!ben_quiet(Some(at), at + QUIET_FOR / 2));
        assert!(ben_quiet(Some(at), at + QUIET_FOR));
    }

    #[test]
    fn bens_input_is_kept_only_with_a_switch_on() {
        let before = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        acted(&Config::default_config());
        assert!(!acted_since(before), "every switch off keeps nothing");
        let mut config = Config::default_config();
        config.loupe_trial_timeline = true;
        acted(&config);
        assert!(acted_since(before));
        std::thread::sleep(Duration::from_millis(2));
        assert!(!acted_since(Instant::now()));
    }

    #[test]
    fn a_notice_shows_for_its_pane_until_it_expires() {
        let notices = Notices::new(Duration::from_secs(5));
        let t0 = Instant::now();
        notices.show(1, "first".to_string(), t0);
        notices.show(2, "other pane".to_string(), t0);
        notices.show(1, "second".to_string(), t0 + Duration::from_secs(1));
        assert_eq!(
            notices.text(&[1], t0 + Duration::from_secs(2)).as_deref(),
            Some("second")
        );
        assert_eq!(notices.text(&[3], t0), None);
        // Pane 2's notice is past its time; pane 1's is not yet.
        let later = t0 + Duration::from_millis(5500);
        assert_eq!(notices.text(&[2], later), None);
        assert!(notices.expire(later));
        assert!(!notices.expire(later));
        assert_eq!(notices.text(&[1, 2], later).as_deref(), Some("second"));
        notices.forget(1);
        assert_eq!(notices.text(&[1], later), None);
    }

    fn tab_box(x: f32, width: f32) -> window::RectF {
        euclid::rect(x, 10., width, 40.)
    }

    #[test]
    fn tab_mark_squares_go_right_to_left_until_they_no_longer_fit() {
        // A tab 40 high has squares of 8 with gaps of 4.
        let tab = tab_box(100., 50.);
        let (first, first_hit) = tab_mark_box(None, tab, 0).unwrap();
        assert_eq!(first, euclid::rect(134., 14., 8., 8.));
        assert_eq!(first_hit, first);
        let (second, _) = tab_mark_box(None, tab, 1).unwrap();
        assert_eq!(second.origin.x, 122.);
        assert_eq!(tab_mark_box(None, tab, 2).unwrap().0.origin.x, 110.);
        assert!(tab_mark_box(None, tab, 3).is_none());
    }

    #[test]
    fn a_tab_mark_strip_lies_along_the_bottom_edge() {
        // A tab 40 high has strips 5 thick.
        let tab = tab_box(100., 200.);
        let (strip, hit) = tab_mark_box(Some(&(0.25..0.5)), tab, 0).unwrap();
        assert_eq!(strip, euclid::rect(150., 45., 50., 5.));
        assert_eq!(hit, euclid::rect(150., 44., 50., 6.));
        // A moment is still drawn, and kept inside the tab at its end.
        let (moment, _) = tab_mark_box(Some(&(0.999..1.)), tab, 0).unwrap();
        assert_eq!(moment.size.width, STRIP_LEAST_WIDTH);
        assert_eq!(moment.max_x(), tab.max_x());
        // A range past the tab is cut to it.
        let (whole, _) = tab_mark_box(Some(&(-1.0..2.0)), tab, 0).unwrap();
        assert_eq!((whole.min_x(), whole.max_x()), (tab.min_x(), tab.max_x()));
    }

    #[test]
    fn an_empty_reversed_or_unnumbered_strip_is_not_drawn() {
        let tab = tab_box(0., 100.);
        assert!(tab_mark_box(Some(&(0.5..0.5)), tab, 0).is_none());
        assert!(tab_mark_box(Some(&(0.6..0.2)), tab, 0).is_none());
        assert!(tab_mark_box(Some(&(f32::NAN..0.5)), tab, 0).is_none());
        assert!(tab_mark_box(Some(&(1.5..2.0)), tab, 0).is_none());
    }

    #[test]
    fn a_tab_link_joins_the_centers_of_its_tabs_above_the_strips() {
        let (left, right) = (tab_box(0., 100.), tab_box(300., 100.));
        let [bar, from_end, to_end] = tab_link_boxes(right, left, 0);
        assert_eq!((bar.min_x(), bar.max_x()), (50., 350.));
        assert_eq!(from_end.center().x, 350.);
        assert_eq!(to_end.center().x, 50.);
        assert_eq!(from_end.center().y, bar.center().y);
        let [forward, _, _] = tab_link_boxes(left, right, 0);
        assert_eq!(forward, bar);
        // Clear of the strip band at the bottom, 5 thick on these tabs.
        let strip_top = left.max_y() - 5.;
        assert!(from_end.max_y() < strip_top);
        // Each lane lies wholly above the one before.
        let [_, next_end, _] = tab_link_boxes(left, right, 1);
        assert!(next_end.max_y() < from_end.min_y());
    }

    #[test]
    fn a_label_is_dark_on_a_light_fill_and_light_on_a_dark_one() {
        assert_eq!(label_text_rgb((255, 220, 80)), (0, 0, 0));
        assert_eq!(label_text_rgb((240, 240, 240)), (0, 0, 0));
        assert_eq!(label_text_rgb((30, 60, 200)), (255, 255, 255));
        assert_eq!(label_text_rgb((200, 40, 40)), (255, 255, 255));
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

    #[test]
    fn a_command_runs_through_the_shell_and_reports_its_output() {
        let out = run_command(
            "echo out; echo err >&2; exit 3",
            None,
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(out.status, Some(3));
        assert!(out.stdout.ends_with("out\n"), "{:?}", out.stdout);
        assert!(out.stderr.ends_with("err\n"), "{:?}", out.stderr);
        assert!(!out.success());

        let dir = tempfile::tempdir().unwrap();
        let out = run_command("pwd", Some(dir.path()), Duration::from_secs(20)).unwrap();
        assert!(out.success());
        let here = dir.path().canonicalize().unwrap();
        assert!(out.stdout.trim_end().ends_with(&*here.to_string_lossy()));
    }

    #[test]
    fn a_command_past_its_limit_is_killed_with_what_it_started() {
        let started = Instant::now();
        let out = run_command("sleep 30 & sleep 30", None, Duration::from_millis(1500)).unwrap();
        assert!(out.timed_out);
        assert_eq!(out.status, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_cancelled_command_is_killed_with_what_it_started() {
        let cancel = Cancel::new();
        let later = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            later.cancel();
        });
        let started = Instant::now();
        let out = run_command_until(
            "sleep 30 & sleep 30",
            None,
            Duration::from_secs(60),
            &cancel,
        );
        assert!(out.is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
        // Cancelled before it starts, it does not start.
        assert!(run_command_until("true", None, Duration::from_secs(20), &cancel).is_err());
        // Not cancelled, it runs as `run_command` does.
        let out = run_command_until("exit 4", None, Duration::from_secs(20), &Cancel::new());
        assert_eq!(out.unwrap().status, Some(4));
    }

    #[test]
    fn a_line_child_answers_line_by_line_and_reports_its_close() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut child = LineChild::start_with_sink("cat", move |event| {
            tx.send(event).ok();
        })
        .unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(20)).unwrap();
        child.send_line(r#"{"id":1,"text":"one"}"#).unwrap();
        child.send_line("two").unwrap();
        assert_eq!(
            next(),
            ChildEvent::Line(r#"{"id":1,"text":"one"}"#.to_string())
        );
        assert_eq!(next(), ChildEvent::Line("two".to_string()));
        assert!(child.send_line("three\nfour").is_err());
        assert!(child.is_running());
        drop(child);
        assert_eq!(next(), ChildEvent::Closed);
    }

    #[test]
    fn a_line_child_that_does_not_read_does_not_hold_up_the_sender() {
        // Far more than a pipe holds, to a child that never reads it.
        let mut child = LineChild::start_with_sink("sleep 30", |_| {}).unwrap();
        let line = "x".repeat(20_000);
        let started = Instant::now();
        for _ in 0..50 {
            child.send_line(&line).unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let dropped = Instant::now();
        drop(child);
        assert!(dropped.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_line_child_that_closed_its_input_refuses_lines() {
        let mut child = LineChild::start_with_sink("exec 0<&-; sleep 30", |_| {}).unwrap();
        let line = "x".repeat(1000);
        let started = Instant::now();
        let mut refused = false;
        while started.elapsed() < Duration::from_secs(20) {
            if child.send_line(&line).is_err() {
                refused = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(refused);
    }

    #[test]
    fn hidden_and_build_folders_are_not_watched() {
        let root = std::path::Path::new("/p");
        let yes = |p: &str| watched_change(root, std::path::Path::new(p));
        assert!(yes("/p/src/lib.rs"));
        assert!(yes("/p/README.md"));
        assert!(!yes("/p/.git/index"));
        assert!(!yes("/p/target/debug/x"));
        assert!(!yes("/p/web/node_modules/a.js"));
        assert!(!yes("/p/py/__pycache__/a.pyc"));
        assert!(!yes("/elsewhere/a.rs"));
    }

    #[test]
    fn a_burst_of_changes_is_reported_once_it_settles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let watch = watch_files_with_sink(dir.path(), Duration::from_millis(300), move |paths| {
            tx.send(paths).ok();
        })
        .unwrap();
        std::fs::write(dir.path().join(".git/index"), "x").unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "a").unwrap();
        std::fs::write(dir.path().join("src/b.rs"), "b").unwrap();
        let paths = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                p.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(names.contains(&"src/a.rs".to_string()), "{:?}", names);
        assert!(names.contains(&"src/b.rs".to_string()), "{:?}", names);
        assert!(names.iter().all(|n| !n.starts_with(".git")), "{:?}", names);
        drop(watch);
    }

    /// Lines cut down from a real transcript (Claude Code 2.1.353), with the
    /// fields the parser reads.
    const TRANSCRIPT: &str = r#"{"type":"mode","mode":"normal","sessionId":"s"}
{"type":"user","isSidechain":false,"message":{"role":"user","content":"run the tests"},"timestamp":"2026-12-20T17:24:54.313Z","origin":{"kind":"human"}}
{"type":"user","isSidechain":false,"isMeta":true,"message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill"}]},"timestamp":"2026-12-20T17:24:54.400Z"}
{"type":"assistant","isSidechain":false,"message":{"id":"msg_1","content":[{"type":"thinking","thinking":""}],"usage":{"input_tokens":2,"cache_creation_input_tokens":33496,"cache_read_input_tokens":19917,"output_tokens":10}},"timestamp":"2026-12-20T17:24:55.469Z"}
{"type":"assistant","isSidechain":false,"message":{"id":"msg_1","content":[{"type":"tool_use","id":"toolu_a","name":"Bash","input":{"command":"cargo test"}}],"usage":{"input_tokens":2,"cache_creation_input_tokens":33496,"cache_read_input_tokens":19917,"output_tokens":203}},"timestamp":"2026-12-20T17:24:55.900Z"}
{"type":"call-started","sessionId":"s","timestamp":"2026-12-20T17:24:56.800Z","toolUseId":"toolu_a","name":"Bash"}
{"type":"user","isSidechain":false,"message":{"role":"user","content":[{"tool_use_id":"toolu_a","type":"tool_result","content":"2 failed","is_error":true}]},"timestamp":"2026-12-20T17:24:59.300Z"}
{"type":"assistant","isSidechain":true,"message":{"id":"msg_sub","content":[],"usage":{"input_tokens":9,"output_tokens":9}},"timestamp":"2026-12-20T17:25:00.000Z"}
{"type":"assistant","isSidechain":false,"message":{"id":"msg_2","content":[{"type":"text","text":"Two tests fail."}],"usage":{"input_tokens":1,"cache_creation_input_tokens":300,"cache_read_input_tokens":53413,"output_tokens":50}},"timestamp":"2026-12-20T17:25:01.000Z"}
{"type":"system","subtype":"turn_duration","durationMs":8116,"isSidechain":false,"timestamp":"2026-12-20T17:25:01.846Z"}
{"type":"user","isSidechain":false,"message":{"role":"user","content":"This session is being continued"},"timestamp":"2026-12-20T18:00:00.000Z"}
{"type":"assistant","isSidechain":false,"message":{"id":"msg_3","content":[{"type":"tool_use","id":"toolu_b","name":"Read","input":{}}"#;

    #[test]
    fn a_transcript_gives_prompts_replies_tools_and_stops() {
        let t = Transcript::parse(TRANSCRIPT);
        let texts: Vec<(&str, bool)> = t
            .prompts
            .iter()
            .map(|p| (p.text.as_str(), p.human))
            .collect();
        assert_eq!(
            texts,
            vec![
                ("run the tests", true),
                ("This session is being continued", false)
            ]
        );
        // One reply split over two lines counts once, with its last usage.
        let ids: Vec<&str> = t.replies.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["msg_1", "msg_2"]);
        assert_eq!(t.replies[0].usage.output, 203);
        assert_eq!(t.context_tokens(), Some(1 + 300 + 53413 + 50));
        assert_eq!(t.tools.len(), 1);
        let tool = &t.tools[0];
        assert_eq!((tool.name.as_str(), tool.reply.as_str()), ("Bash", "msg_1"));
        assert!(tool.is_error);
        assert_eq!(tool.duration(), Some(Duration::from_millis(2500)));
        assert_eq!(t.stops.len(), 1);
        // The text of a reply is kept; a reply of thinking and tools has none.
        assert_eq!(t.replies[0].text, "");
        assert_eq!(t.replies[1].text, "Two tests fail.");
        // The last prompt came after the last text: that turn has no result.
        assert_eq!(t.last_result(), None);
    }

    fn tool(name: &str, input: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "toolu".into(),
            name: name.into(),
            reply: "msg".into(),
            started: None,
            ended: None,
            is_error: false,
            input,
        }
    }

    #[test]
    fn a_tool_call_keeps_its_input_and_names_its_key_argument() {
        let t = Transcript::parse(TRANSCRIPT);
        assert_eq!(t.tools[0].key_argument(), "cargo test");
        let multi = tool(
            "Bash",
            serde_json::json!({"command": "\n  cd x &&\n  make"}),
        );
        assert_eq!(multi.key_argument(), "cd x &&");
        let read = tool(
            "Read",
            serde_json::json!({"limit": 3, "file_path": "/a/b.rs"}),
        );
        assert_eq!(read.key_argument(), "/a/b.rs");
        let other = tool("Odd", serde_json::json!({"n": 1, "what": "this"}));
        assert_eq!(other.key_argument(), "this");
        assert_eq!(tool("Odd", serde_json::Value::Null).key_argument(), "");
    }

    #[test]
    fn tool_headers_are_read_from_the_fixture_screens() {
        let rows = crate::panels::fixtures::screen("diff");
        let headers: Vec<ToolHeader> = rows
            .iter()
            .filter_map(|row| tool_header(&row.text.iter().collect::<String>()))
            .collect();
        let names: Vec<&str> = headers.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, vec!["Bash", "Bash", "Read", "Update"]);
        assert_eq!(headers[2].args, "/data/loupe-fixtures/work/notes.txt");
        // A reply's text after the dot is not a header.
        for name in ["one-line", "tool-call", "tmux-dec16", "cutoff"] {
            for row in crate::panels::fixtures::screen(name) {
                assert_eq!(tool_header(&row.text.iter().collect::<String>()), None);
            }
        }
        assert_eq!(
            tool_header("⏺ Bash(cargo test -p wezterm-gui…"),
            Some(ToolHeader {
                name: "Bash".into(),
                args: "cargo test -p wezterm-gui".into()
            })
        );
        assert_eq!(tool_header("● Done (with notes)"), None);
        assert_eq!(tool_header("● obsidian - read (MCP)(x)"), None);
    }

    #[test]
    fn a_header_shows_the_call_whose_name_and_argument_it_holds() {
        let header = |text: &str| tool_header(text).unwrap();
        let edit = tool(
            "Edit",
            serde_json::json!({"file_path": "/data/w/notes.txt"}),
        );
        assert!(edit.shown_by(&header("● Update(/data/w/notes.txt)")));
        // A path shown relative to the folder.
        assert!(edit.shown_by(&header("● Update(notes.txt)")));
        assert!(!edit.shown_by(&header("● Read(/data/w/notes.txt)")));
        let bash = tool(
            "Bash",
            serde_json::json!({"command": "cargo test -p config"}),
        );
        assert!(bash.shown_by(&header("● Bash(cargo test…")));
        assert!(!bash.shown_by(&header("● Bash(ls -la)")));
        let grep = tool("Grep", serde_json::json!({"pattern": "fn main"}));
        assert!(grep.shown_by(&header(r#"● Search(pattern: "fn main", path: "src")"#)));
        // Short texts match only exactly.
        let ls = tool("Bash", serde_json::json!({"command": "ls"}));
        assert!(ls.shown_by(&header("● Bash(ls)")));
        assert!(!ls.shown_by(&header("● Bash(ls -la)")));
    }

    #[test]
    fn the_last_result_is_the_last_text_after_the_last_prompt() {
        let lines: Vec<&str> = TRANSCRIPT.lines().collect();
        let t = Transcript::parse(&lines[..9].join("\n"));
        let result = t.last_result().unwrap();
        assert_eq!(
            (result.id.as_str(), result.text.as_str()),
            ("msg_2", "Two tests fail.")
        );
        // A reply's text blocks over several lines join, a blank line apart.
        let mut t = t;
        t.add_line(r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"text","text":"  One is flaky.\n"}]},"timestamp":"2026-12-20T17:25:01.100Z"}"#);
        t.add_line(r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"text","text":" "}]}}"#);
        assert_eq!(
            t.last_result().unwrap().text,
            "Two tests fail.\n\nOne is flaky."
        );
        assert_eq!(t.replies.len(), 2);
        // A later reply of tools alone leaves the last text the result.
        t.add_line(r#"{"type":"assistant","message":{"id":"msg_4","content":[{"type":"tool_use","id":"toolu_c","name":"Read","input":{}}]},"timestamp":"2026-12-20T17:25:02.000Z"}"#);
        assert_eq!(t.last_result().unwrap().id, "msg_2");
        assert_eq!(Transcript::default().last_result(), None);
    }

    #[test]
    fn a_growing_transcript_is_read_a_whole_line_at_a_time() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let lines: Vec<&str> = TRANSCRIPT.lines().collect();
        let mut file = std::fs::File::create(&path).unwrap();
        let mut reader = TranscriptFile::new(path.clone());
        assert!(!reader.update().unwrap());
        for line in &lines[..5] {
            writeln!(file, "{}", line).unwrap();
        }
        // Half of the sixth line, as a file caught being written.
        write!(file, "{}", &lines[5][..20]).unwrap();
        file.flush().unwrap();
        let at = |text: &str| Some(chrono::DateTime::parse_from_rfc3339(text).unwrap().into());
        assert!(reader.update().unwrap());
        // Until its call-started line is read, the call started with its reply.
        assert_eq!(
            reader.transcript.tools[0].started,
            at("2026-12-20T17:24:55.900Z")
        );
        writeln!(file, "{}", &lines[5][20..]).unwrap();
        file.flush().unwrap();
        assert!(reader.update().unwrap());
        assert_eq!(
            reader.transcript.tools[0].started,
            at("2026-12-20T17:24:56.800Z")
        );
        assert!(!reader.update().unwrap());
        // Rewritten shorter: read again from the start.
        std::fs::write(&path, format!("{}\n", lines[1])).unwrap();
        assert!(reader.update().unwrap());
        assert_eq!(reader.transcript.prompts.len(), 1);
        assert!(reader.transcript.replies.is_empty());
    }

    #[test]
    fn transcripts_are_kept_by_the_folder_name_claude_code_gives() {
        let dir = transcript_dir(std::path::Path::new("/Users/b/Documents/Career - CV"));
        assert!(dir.ends_with(".claude/projects/-Users-b-Documents-Career---CV"));
        let dir = transcript_dir(std::path::Path::new("/home/b/Projects/nemesis-tv"));
        assert!(dir.ends_with(".claude/projects/-home-b-Projects-nemesis-tv"));

        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(newest_jsonl(tmp.path()), None);
        std::fs::write(tmp.path().join("old.jsonl"), "").unwrap();
        std::fs::write(tmp.path().join("notes.txt"), "").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(tmp.path().join("old.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        std::fs::write(tmp.path().join("new.jsonl"), "").unwrap();
        assert_eq!(newest_jsonl(tmp.path()), Some(tmp.path().join("new.jsonl")));
    }

    /// The trial settings have their defaults: the ones that name a
    /// project's own command are empty, so nothing runs until Ben sets them;
    /// the board's listing reads the vault's board, which is one for all.
    #[test]
    fn the_trial_settings_have_sane_defaults() {
        let config = Config::default_config();
        assert!(config
            .loupe_trial_verify_stop_prompt
            .starts_with("Before you stop"));
        assert_eq!(config.loupe_trial_failure_feedback_test_command, "");
        assert_eq!(config.loupe_trial_handoff_threshold, 160_000);
        // The board's program is one single-quoted shell word.
        let program = config
            .loupe_trial_morning_open_board_command
            .strip_prefix("python3 -c 'import sys, os, json")
            .and_then(|rest| rest.strip_suffix('\''))
            .unwrap();
        assert!(!program.contains('\''));
        assert_eq!(config.loupe_trial_morning_open_command, "claude");
        assert!(config.loupe_trial_morning_open_prompt.contains("{project}"));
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
        let state = |pane| read.get(&pane).map(|(state, _)| *state);
        assert_eq!(state(3), Some(SessionState::Working));
        assert_eq!(state(7), Some(SessionState::Idle));
        assert_eq!(state(9), Some(SessionState::Holding));
        assert_eq!(state(11), None);
        assert_eq!(read.get(&7).map(|(_, cwd)| cwd.as_str()), Some("/b"));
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
    fn a_dialog_key_goes_only_to_a_session_with_no_prompt_box() {
        use PromptBox::*;
        use SessionState::*;
        // A shell or an editor: no session, so a numbered list in it never
        // takes a digit.
        assert_eq!(
            check_dialog_key(NoSession, &Absent),
            Err(Refusal::NoSession)
        );
        for state in [Idle, Working, Holding] {
            assert_eq!(check_dialog_key(state, &Absent), Ok(()), "{state:?}");
            assert_eq!(
                check_dialog_key(state, &Empty),
                Err(Refusal::NoPromptBox),
                "{state:?}"
            );
            assert_eq!(
                check_dialog_key(state, &Holds("mine".into())),
                Err(Refusal::NoPromptBox),
                "{state:?}"
            );
        }
    }

    #[test]
    fn a_prompt_goes_only_to_an_idle_session_with_an_empty_box() {
        use PromptBox::*;
        use SessionState::*;
        assert_eq!(check_send("go on", Idle, &Empty, false), Ok(()));
        assert_eq!(
            check_send("  ", Idle, &Empty, false),
            Err(Refusal::EmptyText)
        );
        assert_eq!(
            check_send("go on", NoSession, &Empty, false),
            Err(Refusal::NoSession)
        );
        assert_eq!(
            check_send("go on", Working, &Empty, false),
            Err(Refusal::Busy)
        );
        assert_eq!(
            check_send("go on", Holding, &Empty, false),
            Err(Refusal::Busy)
        );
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
                "{}: a first send",
                name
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
        assert_eq!(
            o.ready(1, idle, t0 + SETTLE).map(|p| p.text).as_deref(),
            Some("check")
        );
        o.mark_sent(1, t0 + SETTLE);
        let later = obs(SessionState::Idle, t0 + SETTLE * 3);
        assert_eq!(
            o.ready(1, later, t0 + SETTLE * 4)
                .map(|p| p.text)
                .as_deref(),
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
        assert_eq!(
            o.ready(1, idle, t0 + SETTLE - Duration::from_millis(1)),
            None
        );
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
        assert_eq!(
            o.ready(1, idle, sent + RESEND_AFTER - Duration::from_secs(1)),
            None
        );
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
            o.ready(1, idle, sent + RESEND_AFTER)
                .map(|p| p.text)
                .as_deref(),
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

    /// A feature for the dictation tests: it takes holds over a selection
    /// (`Selections`) or over any tab (`Tabs`), and keeps the words it is
    /// handed.
    struct Taker {
        name: &'static str,
        tabs: bool,
        heard: Mutex<Vec<(DictationHold, String)>>,
    }

    impl Taker {
        fn new(name: &'static str, tabs: bool) -> Self {
            Self {
                name,
                tabs,
                heard: Mutex::new(vec![]),
            }
        }
    }

    impl Feature for Taker {
        fn name(&self) -> &'static str {
            self.name
        }
        fn enabled(&self, _config: &Config) -> bool {
            true
        }
        fn claim_dictation(&self, hold: &DictationHold) -> bool {
            match hold {
                DictationHold::Pane { selection, .. } => !self.tabs && selection.is_some(),
                DictationHold::SessionBox { .. } => self.tabs,
            }
        }
        fn on_dictation(&self, hold: &DictationHold, text: &str) {
            self.heard
                .lock()
                .unwrap()
                .push((hold.clone(), text.to_string()));
        }
    }

    #[test]
    fn a_hold_goes_to_the_first_feature_that_takes_it() {
        let passage = Taker::new("speak_passage", false);
        let tab = Taker::new("talk_to_tab", true);
        let features: [&dyn Feature; 2] = [&passage, &tab];
        let plain = DictationHold::Pane {
            pane: 3,
            selection: None,
        };
        let quoted = DictationHold::Pane {
            pane: 3,
            selection: Some("a passage".into()),
        };
        let over_tab = DictationHold::SessionBox {
            tab: 2,
            panes: vec![5],
        };
        assert!(claimant(features.iter().copied(), &plain).is_none());
        let name = |hold| claimant(features.iter().copied(), hold).map(|f| f.name());
        assert_eq!(name(&quoted), Some("speak_passage"));
        assert_eq!(name(&over_tab), Some("talk_to_tab"));
        // With no feature on, nothing takes a hold and dictation is as before.
        assert!(claimant(std::iter::empty(), &quoted).is_none());
        assert!(claim_dictation(&Config::default_config(), quoted).is_none());
    }

    #[test]
    fn the_words_of_a_hold_go_to_its_taker_trimmed_and_never_empty() {
        let passage = Taker::new("speak_passage", false);
        let tab = Taker::new("talk_to_tab", true);
        let features: [&dyn Feature; 2] = [&passage, &tab];
        let claim = DictationClaim {
            feature: "talk_to_tab",
            hold: DictationHold::SessionBox {
                tab: 2,
                panes: vec![5],
            },
        };
        hand_dictation(features.iter().copied(), &claim, "  ");
        hand_dictation(features.iter().copied(), &claim, " run the tests \n");
        // A taker whose switch went off is not among the features.
        hand_dictation(features[..1].iter().copied(), &claim, "lost");
        assert!(passage.heard.lock().unwrap().is_empty());
        assert_eq!(
            *tab.heard.lock().unwrap(),
            vec![(claim.hold.clone(), "run the tests".to_string())]
        );
    }
}
