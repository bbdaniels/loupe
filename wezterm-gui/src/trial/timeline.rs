//! Timeline (`loupe_trial_timeline`): a strip of marks along the bottom edge
//! of each session's tab for its latest turns (`loupe_trial_timeline_turns`):
//! a blue mark where Ben's prompt began a turn, a grey one for each tool
//! call, as long as the call ran, a red one for a call that failed, and a
//! green one where a turn stopped. The marks lie by time, the strip's left
//! end the first turn shown and its right end the latest event. A click
//! shows the tab and jumps the session there.
//!
//! The events come from the session's transcript (`pane_transcript`). The
//! jump is the honest part to read: Claude Code draws in the alternate
//! screen with no terminal scrollback, so Loupe cannot scroll the pane to a
//! row. It turns the mouse wheel over the session instead
//! (`scroll_session`), upward first, reading the screen after each turn,
//! until a row shows the event: the prompt's first words, the tool block's
//! header (`tool_header`, `ToolCall::shown_by`), or the stop's
//! `done 1:40 PM` line in the Mac's clock. Where the screen does keep
//! scrollback (a session not drawn in the alternate screen), the pane
//! scrolls to the newest row that holds the event (`rows_holding`). Two
//! events that look the same on screen (one command run twice) are not
//! told apart: the jump stops at the first it finds. An event Claude Code
//! shows another way (a long paste shown as `[Pasted text #1]`, a group of
//! reads collapsed to `Read 3 files`) is not found; a notice on the tab
//! says so.

use super::{
    acted_since, activate_tab, live_pane, pane_transcript, refresh_windows, rows_holding,
    scroll_session, session, squash, tool_header, ActionContext, ActionSpec, Badge, Feature, Hit,
    Notices, Screen, SessionState, TabMark, Tick, ToolCall, Transcript,
};
use crate::panels::PanelKind;
use chrono::{DateTime, Utc};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub struct Timeline;
pub static FEATURE: Timeline = Timeline;

const NAME: &str = "timeline";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "timeline.earlier_turn",
        brief: "Timeline: jump one turn further back in this session",
        doc: "The first time, to the start of the newest turn; each time after, one turn earlier",
        keys: &[],
    },
    ActionSpec {
        name: "timeline.last_error",
        brief: "Timeline: jump to this session's newest failed tool call",
        doc: "Scrolls the session's view to the newest tool call whose result was an error",
        keys: &[],
    },
];

/// What a mark on the strip stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Tool,
    Turn,
    Error,
    Stop,
}

impl Kind {
    fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Turn => (97, 175, 239),
            Self::Tool => (150, 150, 150),
            Self::Error => (224, 108, 117),
            Self::Stop => (152, 195, 121),
        }
    }
}

/// How an event is found on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A row holds this text, whitespace taken out.
    Text(String),
    /// A row is the header of this call's tool block.
    Tool(ToolCall),
}

impl Target {
    fn holds(&self, row: &str) -> bool {
        match self {
            Self::Text(needle) => squash_str(row).contains(needle.as_str()),
            Self::Tool(call) => tool_header(row).map_or(false, |h| call.shown_by(&h)),
        }
    }

    /// The text to look for in scrollback, where rows are matched by text
    /// alone (`rows_holding`).
    fn text(&self) -> String {
        match self {
            Self::Text(needle) => needle.clone(),
            Self::Tool(call) => first_chars(&squash_str(&call.key_argument()), NEEDLE_CHARS),
        }
    }
}

/// One mark of the strip.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub kind: Kind,
    pub at: DateTime<Utc>,
    /// When a tool call ended; the mark runs from `at` to here.
    pub end: Option<DateTime<Utc>>,
    pub target: Option<Target>,
}

/// How many characters of a prompt's first line, whitespace taken out, are
/// looked for on screen: few enough to sit on the prompt's first row at any
/// usual width, enough to tell most prompts apart.
const NEEDLE_CHARS: usize = 30;

fn squash_str(s: &str) -> String {
    squash(&s.chars().collect::<Vec<_>>())
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// The text a prompt's turn is found by: the first words of its first line.
fn prompt_needle(text: &str) -> Option<String> {
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    Some(first_chars(&squash_str(line), NEEDLE_CHARS))
}

/// The text a stop is found by: Claude Code ends a turn with a line such as
/// `✻ Worked for 8s · done 1:40 PM` (every fixture), its time in the clock
/// of the machine it runs on; `clock` gives that time as Claude Code writes
/// it. A guess: Claude Code writes the Mac's 12 hour clock; a session on a
/// machine in another zone, or a stop a minute off its line, is not found.
fn stop_needle(at: DateTime<Utc>, clock: &dyn Fn(DateTime<Utc>) -> String) -> String {
    squash_str(&format!("done {}", clock(at)))
}

/// The Mac's clock, as Claude Code writes it: `1:40 PM`.
fn local_clock(at: DateTime<Utc>) -> String {
    at.with_timezone(&chrono::Local)
        .format("%-I:%M %p")
        .to_string()
}

/// The events of the latest `turns` turns of `t`, in order of time: each
/// prompt Ben typed (every prompt, when the transcript marks none as his),
/// the tool calls and stops from the first of those prompts on. Events with
/// no time are left out.
pub fn events(t: &Transcript, turns: usize, clock: &dyn Fn(DateTime<Utc>) -> String) -> Vec<Event> {
    let any_human = t.prompts.iter().any(|p| p.human);
    let prompts: Vec<_> = t
        .prompts
        .iter()
        .filter(|p| p.human || !any_human)
        .filter(|p| p.at.is_some())
        .collect();
    let prompts = &prompts[prompts.len().saturating_sub(turns.max(1))..];
    let Some(start) = prompts.first().and_then(|p| p.at) else {
        return vec![];
    };
    let mut events: Vec<Event> = prompts
        .iter()
        .map(|p| Event {
            kind: Kind::Turn,
            at: p.at.unwrap_or(start),
            end: None,
            target: prompt_needle(&p.text).map(Target::Text),
        })
        .collect();
    events.extend(
        t.tools
            .iter()
            .filter(|call| call.started.map_or(false, |at| at >= start))
            .map(|call| Event {
                kind: if call.is_error {
                    Kind::Error
                } else {
                    Kind::Tool
                },
                at: call.started.unwrap_or(start),
                end: call.ended,
                target: Some(Target::Tool(call.clone())),
            }),
    );
    events.extend(t.stops.iter().filter(|at| **at >= start).map(|at| Event {
        kind: Kind::Stop,
        at: *at,
        end: None,
        target: Some(Target::Text(stop_needle(*at, clock))),
    }));
    events.sort_by_key(|e| e.at);
    events
}

/// The narrowest a mark is on the strip, as a fraction of the tab's width.
const POINT: f32 = 0.012;

/// Where each event lies along the strip, as fractions of its width, with
/// its index in `events`, in the order to draw them: tool calls under
/// prompts, failures and stops, so that the rarer marks show on top.
pub fn strip(events: &[Event]) -> Vec<(usize, Range<f32>)> {
    let Some(first) = events.first().map(|e| e.at) else {
        return vec![];
    };
    let last = events.iter().map(|e| e.end.unwrap_or(e.at).max(e.at)).max();
    let span = last
        .map_or(0, |last| (last - first).num_milliseconds())
        .max(1000) as f32;
    let frac = |at: DateTime<Utc>| ((at - first).num_milliseconds() as f32 / span).clamp(0., 1.);
    let mut placed: Vec<(usize, Range<f32>)> = events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let start = frac(e.at).min(1. - POINT);
            let end = e.end.map_or(start, frac).max(start + POINT).min(1.);
            (i, start..end)
        })
        .collect();
    placed.sort_by_key(|(i, _)| events[*i].kind);
    placed
}

/// The newest turn before turn `from` (an index among the turns of
/// `events`, the newest when `None`), for `timeline.earlier_turn`.
fn earlier_turn(events: &[Event], from: Option<usize>) -> Option<usize> {
    let turns = events.iter().filter(|e| e.kind == Kind::Turn).count();
    match from {
        None => turns.checked_sub(1),
        Some(i) => i.checked_sub(1),
    }
}

/// The event of the `n`th turn of `events`.
fn nth_turn(events: &[Event], n: usize) -> Option<&Event> {
    events.iter().filter(|e| e.kind == Kind::Turn).nth(n)
}

// ---------------------------------------------------------------- Seeking

/// What to do after reading the screen once while seeking an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Found,
    Scroll { up: bool },
    NotFound,
}

/// The search for an event in a session's own view: look, turn the wheel,
/// look again. Upward first; where the view stops moving (its top), the
/// search turns and goes down to the bottom; where it stops moving again,
/// or after `SEEK_MOST_STEPS`, the event is not on screen anywhere.
pub struct Seek {
    target: Target,
    up: bool,
    turned: bool,
    last: Option<Vec<String>>,
    stalls: u32,
    steps: usize,
}

/// How many wheel notches each step turns, how long the session gets to
/// redraw before the next look, how many looks with an unmoved view mean an
/// end of it, and the most steps of one search. Guesses: how many lines one
/// notch scrolls Claude Code's view is not known.
const SEEK_NOTCHES: usize = 3;
const SEEK_EVERY: Duration = Duration::from_millis(60);
const SEEK_STALLS: u32 = 2;
const SEEK_MOST_STEPS: usize = 400;

impl Seek {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            up: true,
            turned: false,
            last: None,
            stalls: 0,
            steps: 0,
        }
    }

    /// The next step after a look at the screen whose rows (the prompt box
    /// left out) are `rows`. Whether the view moved is judged by the top
    /// half of the rows alone, since the session's spinner and status lines
    /// at the bottom change while nothing scrolls.
    pub fn step(&mut self, rows: &[String]) -> Step {
        if rows.iter().any(|row| self.target.holds(row)) {
            return Step::Found;
        }
        self.steps += 1;
        if self.steps > SEEK_MOST_STEPS {
            return Step::NotFound;
        }
        let top = rows[..rows.len() / 2].to_vec();
        if self.last.as_ref() == Some(&top) {
            self.stalls += 1;
        } else {
            self.stalls = 0;
        }
        self.last = Some(top);
        if self.stalls >= SEEK_STALLS {
            if self.turned {
                return Step::NotFound;
            }
            self.turned = true;
            self.up = !self.up;
            self.stalls = 0;
        }
        Step::Scroll { up: self.up }
    }
}

/// The rows of pane `pane`'s screen, the prompt box's left blank.
fn seek_rows(pane: &dyn mux::pane::Pane) -> Vec<String> {
    let screen = Screen::read(pane);
    let mut rows = screen.text();
    let boxes = screen.layout.iter().flat_map(|l| l.zones.iter());
    for zone in boxes.filter(|z| z.kind == PanelKind::PromptBox) {
        for r in zone.rows.clone() {
            if let Some(row) = rows.get_mut(r) {
                row.clear();
            }
        }
    }
    rows
}

// ---------------------------------------------------------------- State

/// What a tab's strip was last drawn from, for its clicks, and the marks
/// drawn, which are drawn again from them at each paint until the
/// transcript is read further (`pane_transcript` hands out a new one then).
struct Strip {
    pane: PaneId,
    from: Arc<Transcript>,
    turns: usize,
    events: Vec<Event>,
    marks: Vec<TabMark>,
}

impl Strip {
    fn new(pane: PaneId, from: Arc<Transcript>, turns: usize) -> Self {
        let events = events(&from, turns, &local_clock);
        let marks = strip(&events)
            .into_iter()
            .map(|(i, along)| TabMark {
                id: i as u64,
                rgb: events[i].kind.rgb(),
                along: Some(along),
            })
            .collect();
        Self {
            pane,
            from,
            turns,
            events,
            marks,
        }
    }

    /// Whether the strip was drawn from pane `pane`'s `transcript`, as it
    /// is now, for `turns` turns.
    fn drawn_from(&self, pane: PaneId, transcript: &Arc<Transcript>, turns: usize) -> bool {
        self.pane == pane && Arc::ptr_eq(&self.from, transcript) && self.turns == turns
    }
}

#[derive(Default)]
struct State {
    strips: HashMap<TabId, Strip>,
    /// The search under way in each pane, by number: a newer jump stops an
    /// older one.
    seeking: HashMap<PaneId, u64>,
    next_seek: u64,
    /// `timeline.earlier_turn`'s place in each pane: the turn it last
    /// jumped to, and how many turns there were then.
    cursor: HashMap<PaneId, (usize, usize)>,
}

lazy_static::lazy_static! {
    static ref STATE: Mutex<State> = Mutex::new(State::default());
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

static NOTICES: Notices = Notices::new(Duration::from_secs(6));

/// The pane of a tab whose session the strip shows: the first with a
/// session the HUD knows.
fn session_pane(panes: &[PaneId]) -> Option<PaneId> {
    panes
        .iter()
        .copied()
        .find(|p| session(*p).state != SessionState::NoSession)
}

/// The events of pane `pane`'s session now.
fn pane_events(pane: PaneId) -> Option<Vec<Event>> {
    let transcript = pane_transcript(pane)?;
    let turns = config::configuration().loupe_trial_timeline_turns;
    Some(events(&transcript, turns, &local_clock))
}

/// Shows the session of pane `pane` at the event `target`.
fn jump(pane: PaneId, target: Target, ctx: &mut ActionContext) {
    let Some(live) = live_pane(pane) else {
        return;
    };
    if live.is_alt_screen_active() && live.is_mouse_grabbed() {
        seek(pane, target);
        return;
    }
    let needle = target.text();
    match rows_holding(&*live, &needle).last() {
        Some(row) if !needle.is_empty() => ctx.scroll_to_row(pane, *row),
        _ => not_found(pane),
    }
}

fn not_found(pane: PaneId) {
    NOTICES.show(pane, "not found on screen".to_string(), Instant::now());
    refresh_windows();
}

/// Turns the wheel over pane `pane` until its screen shows `target`. The
/// search stops when a newer one starts, when the pane closes or the switch
/// goes off, and when Ben presses a key or a button or turns the wheel.
fn seek(pane: PaneId, target: Target) {
    let started = Instant::now();
    let number = {
        let mut state = state();
        state.next_seek += 1;
        let number = state.next_seek;
        state.seeking.insert(pane, number);
        number
    };
    promise::spawn::spawn_into_main_thread(async move {
        let mut seek = Seek::new(target);
        loop {
            if state().seeking.get(&pane) != Some(&number) {
                return;
            }
            if acted_since(started) {
                log::debug!("Loupe timeline: pane {pane}: Ben took over; the search stops");
                break;
            }
            let Some(live) = live_pane(pane) else {
                return;
            };
            let step = seek.step(&seek_rows(&*live));
            let up = match step {
                Step::Found => break,
                Step::NotFound => {
                    not_found(pane);
                    break;
                }
                Step::Scroll { up } => up,
            };
            if let Err(refusal) = scroll_session(pane, up, SEEK_NOTCHES) {
                log::info!("Loupe timeline: pane {pane}: {}", refusal.words());
                not_found(pane);
                break;
            }
            smol::Timer::after(SEEK_EVERY).await;
        }
        let mut state = state();
        if state.seeking.get(&pane) == Some(&number) {
            state.seeking.remove(&pane);
        }
    })
    .detach();
}

impl Feature for Timeline {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_timeline
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        let Some(events) = pane_events(pane) else {
            not_found(pane);
            return;
        };
        let target = match action {
            "timeline.earlier_turn" => {
                let turns = events.iter().filter(|e| e.kind == Kind::Turn).count();
                let from = state()
                    .cursor
                    .get(&pane)
                    .filter(|(_, count)| *count == turns)
                    .map(|(at, _)| *at);
                let Some(n) = earlier_turn(&events, from) else {
                    not_found(pane);
                    return;
                };
                state().cursor.insert(pane, (n, turns));
                nth_turn(&events, n).and_then(|e| e.target.clone())
            }
            "timeline.last_error" => events
                .iter()
                .rev()
                .find(|e| e.kind == Kind::Error)
                .and_then(|e| e.target.clone()),
            _ => return,
        };
        match target {
            Some(target) => jump(pane, target, ctx),
            None => not_found(pane),
        }
    }

    fn on_tick(&self, tick: &Tick) {
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_off(&self) {
        state().seeking.clear();
    }

    fn on_pane_closed(&self, pane: PaneId) {
        NOTICES.forget(pane);
        let mut state = state();
        state.strips.retain(|_, strip| strip.pane != pane);
        state.seeking.remove(&pane);
        state.cursor.remove(&pane);
    }

    fn tab_marks(&self, tab: TabId, panes: &[PaneId]) -> Vec<TabMark> {
        let Some((pane, transcript)) =
            session_pane(panes).and_then(|pane| Some((pane, pane_transcript(pane)?)))
        else {
            state().strips.remove(&tab);
            return vec![];
        };
        let turns = config::configuration().loupe_trial_timeline_turns;
        if let Some(drawn) = state().strips.get(&tab) {
            if drawn.drawn_from(pane, &transcript, turns) {
                return drawn.marks.clone();
            }
        }
        let strip = Strip::new(pane, transcript, turns);
        let marks = strip.marks.clone();
        state().strips.insert(tab, strip);
        marks
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        NOTICES.text(panes, Instant::now()).map(|text| Badge {
            text: format!("Timeline: {text}"),
            color: None,
        })
    }

    fn on_click(&self, hit: &Hit, ctx: &mut ActionContext) {
        let Some(tab) = hit.tab else {
            return;
        };
        let found = state().strips.get(&tab).and_then(|strip| {
            let event = strip.events.get(hit.mark as usize)?;
            Some((strip.pane, event.target.clone()))
        });
        let Some((pane, target)) = found else {
            return;
        };
        if let Err(err) = activate_tab(tab) {
            log::warn!("Loupe timeline: showing tab {tab}: {err:#}");
        }
        match target {
            Some(target) => jump(pane, target, ctx),
            None => not_found(pane),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc_clock(at: DateTime<Utc>) -> String {
        at.format("%-I:%M %p").to_string()
    }

    /// A session of two turns: the first runs a failing test and an edit,
    /// the second a read; each ends with a stop.
    const TRANSCRIPT: &str = r#"{"type":"user","message":{"role":"user","content":"run the tests\nand fix them"},"timestamp":"2026-12-20T17:00:00.000Z","origin":{"kind":"human"}}
{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]},"timestamp":"2026-12-20T17:00:05.000Z"}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t1","type":"tool_result","content":"1 failed","is_error":true}]},"timestamp":"2026-12-20T17:00:35.000Z"}
{"type":"assistant","message":{"id":"m2","content":[{"type":"tool_use","id":"t2","name":"Edit","input":{"file_path":"/w/src/lib.rs"}}]},"timestamp":"2026-12-20T17:00:40.000Z"}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t2","type":"tool_result","content":"ok"}]},"timestamp":"2026-12-20T17:00:41.000Z"}
{"type":"assistant","message":{"id":"m3","content":[{"type":"text","text":"Fixed."}]},"timestamp":"2026-12-20T17:00:50.000Z"}
{"type":"system","subtype":"turn_duration","timestamp":"2026-12-20T17:00:51.000Z"}
{"type":"user","message":{"role":"user","content":"This session is being continued"},"timestamp":"2026-12-20T17:01:00.000Z"}
{"type":"user","message":{"role":"user","content":"  \n  show me   notes.txt"},"timestamp":"2026-12-20T17:01:30.000Z","origin":{"kind":"human"}}
{"type":"assistant","message":{"id":"m4","content":[{"type":"tool_use","id":"t3","name":"Read","input":{"file_path":"/w/notes.txt"}}]},"timestamp":"2026-12-20T17:01:31.000Z"}
{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t3","type":"tool_result","content":"hello"}]},"timestamp":"2026-12-20T17:01:32.000Z"}
{"type":"system","subtype":"turn_duration","timestamp":"2026-12-20T17:01:40.000Z"}
"#;

    fn kinds(events: &[Event]) -> Vec<Kind> {
        events.iter().map(|e| e.kind).collect()
    }

    #[test]
    fn the_events_are_the_turns_calls_failures_and_stops_in_order() {
        let t = Transcript::parse(TRANSCRIPT);
        let all = events(&t, 10, &utc_clock);
        use Kind::*;
        assert_eq!(kinds(&all), vec![Turn, Error, Tool, Stop, Turn, Tool, Stop]);
        // A prompt Claude Code wrote itself is not a turn of Ben's.
        assert_eq!(all[0].target, Some(Target::Text("runthetests".into())));
        assert_eq!(all[4].target, Some(Target::Text("showmenotes.txt".into())));
        assert_eq!(all[3].target, Some(Target::Text("done5:00PM".into())));
        assert_eq!(all[6].target, Some(Target::Text("done5:01PM".into())));
        assert!(all[1].end.is_some());
        // The latest turn alone.
        assert_eq!(kinds(&events(&t, 1, &utc_clock)), vec![Turn, Tool, Stop]);
        assert_eq!(events(&Transcript::default(), 10, &utc_clock), vec![]);
    }

    #[test]
    fn a_transcript_that_marks_no_prompt_as_bens_takes_every_prompt() {
        let text = TRANSCRIPT.replace(r#","origin":{"kind":"human"}"#, "");
        let all = events(&Transcript::parse(&text), 10, &utc_clock);
        assert_eq!(all.iter().filter(|e| e.kind == Kind::Turn).count(), 3);
    }

    #[test]
    fn the_strip_lays_events_by_time_and_draws_the_rare_ones_on_top() {
        let t = Transcript::parse(TRANSCRIPT);
        let all = events(&t, 10, &utc_clock);
        let placed = strip(&all);
        assert_eq!(placed.len(), all.len());
        let at = |i: usize| placed.iter().find(|(j, _)| *j == i).unwrap().1.clone();
        // The first prompt at the left end; the last stop at the right.
        assert_eq!(at(0).start, 0.);
        assert!((at(6).end - 1.).abs() < 1e-6);
        // The failing test ran from 5 to 35 seconds of a 100 second span.
        let test = at(1);
        assert!((test.start - 0.05).abs() < 1e-3 && (test.end - 0.35).abs() < 1e-3);
        // Every mark has room to be seen, and none leaves the strip.
        for (_, along) in &placed {
            assert!(along.end - along.start >= POINT - 1e-6);
            assert!(along.start >= 0. && along.end <= 1.);
        }
        // Tool calls first, then prompts, failures and stops.
        let order: Vec<Kind> = placed.iter().map(|(i, _)| all[*i].kind).collect();
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(order, sorted);
        assert_eq!(order.first(), Some(&Kind::Tool));
        assert_eq!(order.last(), Some(&Kind::Stop));
        assert_eq!(strip(&[]), vec![]);
    }

    #[test]
    fn a_single_event_still_has_a_mark() {
        let t = Transcript::parse(TRANSCRIPT.lines().next().unwrap());
        let placed = strip(&events(&t, 10, &utc_clock));
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].1, 0.0..POINT);
    }

    #[test]
    fn earlier_turn_steps_back_from_the_newest() {
        let all = events(&Transcript::parse(TRANSCRIPT), 10, &utc_clock);
        assert_eq!(earlier_turn(&all, None), Some(1));
        assert_eq!(earlier_turn(&all, Some(1)), Some(0));
        assert_eq!(earlier_turn(&all, Some(0)), None);
        assert_eq!(nth_turn(&all, 1).unwrap().at, all[4].at);
        assert_eq!(earlier_turn(&[], None), None);
    }

    fn rows_of(name: &str) -> Vec<String> {
        crate::panels::fixtures::screen(name)
            .iter()
            .map(|row| row.text.iter().collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn targets_are_found_on_the_fixture_screens() {
        let rows = rows_of("diff");
        let prompt = prompt_needle("In notes.txt change the word hello to goodbye").unwrap();
        assert!(rows.iter().any(|r| Target::Text(prompt.clone()).holds(r)));
        let read = ToolCall {
            id: "t".into(),
            name: "Read".into(),
            reply: "m".into(),
            started: None,
            ended: None,
            is_error: false,
            input: serde_json::json!({"file_path": "/data/loupe-fixtures/work/notes.txt"}),
        };
        let target = Target::Tool(read);
        let found: Vec<usize> = (0..rows.len())
            .filter(|i| target.holds(&rows[*i]))
            .collect();
        assert_eq!(found, vec![19]);
        // The stop line, by its time.
        assert!(rows
            .iter()
            .any(|r| Target::Text("done1:40PM".into()).holds(r)));
        assert!(!rows
            .iter()
            .any(|r| Target::Text("done1:41PM".into()).holds(r)));
        // In scrollback a call is looked for by its argument.
        assert_eq!(target.text(), "/data/loupe-fixtures/work/note");
    }

    fn screen_rows(top: usize) -> Vec<String> {
        (top..top + 10).map(|i| format!("row {i}")).collect()
    }

    #[test]
    fn a_seek_scrolls_up_then_down_and_stops_where_it_finds_the_event() {
        let mut seek = Seek::new(Target::Text("row3".into()));
        assert_eq!(seek.step(&screen_rows(20)), Step::Scroll { up: true });
        assert_eq!(seek.step(&screen_rows(10)), Step::Scroll { up: true });
        assert_eq!(seek.step(&screen_rows(1)), Step::Found);
    }

    #[test]
    fn a_seek_turns_at_the_top_and_gives_up_at_the_bottom() {
        let mut seek = Seek::new(Target::Text("row99".into()));
        assert_eq!(seek.step(&screen_rows(10)), Step::Scroll { up: true });
        // The top: the view stops moving, so the search turns down.
        assert_eq!(seek.step(&screen_rows(0)), Step::Scroll { up: true });
        assert_eq!(seek.step(&screen_rows(0)), Step::Scroll { up: true });
        assert_eq!(seek.step(&screen_rows(0)), Step::Scroll { up: false });
        assert_eq!(seek.step(&screen_rows(20)), Step::Scroll { up: false });
        // The bottom, with a spinner still changing its last rows.
        let mut bottom = screen_rows(30);
        assert_eq!(seek.step(&bottom), Step::Scroll { up: false });
        bottom[9] = "spinning".into();
        assert_eq!(seek.step(&bottom), Step::Scroll { up: false });
        bottom[9] = "spun".into();
        assert_eq!(seek.step(&bottom), Step::NotFound);
    }

    #[test]
    fn a_seek_that_never_stalls_ends_after_its_steps() {
        let mut seek = Seek::new(Target::Text("absent".into()));
        let mut last = Step::Found;
        for i in 0..=SEEK_MOST_STEPS {
            last = seek.step(&screen_rows(i * 10 % 1000 + 1000));
        }
        assert_eq!(last, Step::NotFound);
    }

    #[test]
    fn a_strip_is_drawn_again_only_from_a_transcript_read_further() {
        let read = Arc::new(Transcript::parse(TRANSCRIPT));
        let drawn = Strip::new(1, read.clone(), 10);
        assert!(!drawn.marks.is_empty());
        assert_eq!(drawn.marks.len(), drawn.events.len());
        assert!(drawn.drawn_from(1, &read, 10));
        let read_further = Arc::new(Transcript::parse(TRANSCRIPT));
        assert!(!drawn.drawn_from(1, &read_further, 10), "a new read");
        assert!(!drawn.drawn_from(1, &read, 3), "another count of turns");
        assert!(!drawn.drawn_from(2, &read, 10), "another pane");
    }

    #[test]
    fn the_timeline_shows_ten_turns_by_default() {
        assert_eq!(Config::default_config().loupe_trial_timeline_turns, 10);
    }
}
