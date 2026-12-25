//! Verify a stop (`loupe_trial_verify_stop`): when a session reports done,
//! that is, a turn of real work ends (`loupe_trial_verify_stop_min_turn_secs`
//! of work or more, and not cut off by Ben's Escape), Loupe sends it a fixed
//! verification prompt (`loupe_trial_verify_stop_prompt`) through
//! `send_when_idle`, ahead of anything else waiting for it (`Place::First`).
//!
//! The light. The tab dots are LoupeHUD's lights, drawn by Ben's WezTerm
//! configuration from the HUD's lights file; Loupe cannot hold them. So the
//! feature shows its own badge after the tab's title: "Checking" in amber
//! from the end of the turn until the verification turn ends, then
//! "Checked" in green. The HUD's dot meanwhile does what it always does:
//! red while the prompt waits, green while the session runs the check.
//!
//! What counts as one verification: the verification prompt is submitted,
//! and the session's next return to idle ends the check. A turn that the
//! verification prompt itself started is never verified again. Ben's next
//! prompt, once that turn ends, starts the cycle afresh.

use super::{
    cancel_sends, live_pane, refresh_windows, send_when_idle, waiting, ActionContext, ActionSpec,
    Badge, Feature, Place, Refusal, Screen, Sent, SessionEvent, SessionState, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub struct VerifyStop;
pub static FEATURE: VerifyStop = VerifyStop;

const NAME: &str = "verify_stop";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "verify_stop.now",
        brief: "Verify this tab's last turn now",
        doc: "Sends the verification prompt to the front pane's Claude session when it is next idle, whatever its last turn was",
        keys: &[],
    },
    ActionSpec {
        name: "verify_stop.skip",
        brief: "Skip the verification waiting for this tab",
        doc: "Takes back the verification prompt waiting for the front pane's Claude session and clears its badge",
        keys: &[],
    },
];

/// The amber of "Checking" and the green of "Checked": the HUD's holding
/// and running colors in Ben's WezTerm configuration, so they read as
/// "not yet" and "good".
const CHECKING_COLOR: &str = "#fb923c";
const CHECKED_COLOR: &str = "#4ade80";

/// A verification turn too quick for the HUD to light running: once the
/// prompt was submitted this long ago and the session never left idle, the
/// check is taken as done. A guess, as the outbox's own `RESEND_AFTER` is.
const QUICK_CHECK_AFTER: Duration = Duration::from_secs(45);

/// Where a pane's verification stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No verification for the last turn: none was due, or it was skipped.
    None,
    /// The verification prompt waits in the outbox.
    Waiting,
    /// The prompt was submitted at `sent`; the turn it started runs.
    Verifying { sent: Instant },
    /// The verification turn ended.
    Checked,
}

#[derive(Clone, Copy, Debug)]
struct PaneState {
    phase: Phase,
    /// When the session last went from idle to working: the start of the
    /// turn now running, or of the one that just ended.
    turn_started: Option<Instant>,
}

impl Default for PaneState {
    fn default() -> Self {
        Self {
            phase: Phase::None,
            turn_started: None,
        }
    }
}

/// What the feature must do after the state machine took an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Nothing,
    /// Put the verification prompt in pane's outbox.
    Send,
}

/// The verification state of every pane. Pure: the feature feeds it the
/// session events, what the screen showed and the time, and does what it
/// says.
#[derive(Default)]
struct Verifier {
    panes: HashMap<PaneId, PaneState>,
}

impl Verifier {
    /// A session changed state. `interrupted` is whether the screen shows
    /// the turn cut off by Ben (read only when `event.to` is idle), `min`
    /// the shortest turn worth verifying.
    fn on_session(&mut self, event: &SessionEvent, interrupted: bool, min: Duration) -> Command {
        if event.to == SessionState::NoSession {
            self.panes.remove(&event.pane);
            return Command::Nothing;
        }
        let state = self.panes.entry(event.pane).or_default();
        match event.to {
            SessionState::Working => {
                // Holding to working is the same turn going on; idle to
                // working is a new turn.
                if event.from != SessionState::Holding || state.turn_started.is_none() {
                    state.turn_started = Some(event.at);
                }
                if state.phase == Phase::Checked {
                    state.phase = Phase::None;
                }
                Command::Nothing
            }
            SessionState::Holding => Command::Nothing,
            SessionState::Idle => {
                let turn = state
                    .turn_started
                    .take()
                    .map(|start| event.at.saturating_duration_since(start));
                match state.phase {
                    Phase::Verifying { .. } => {
                        state.phase = Phase::Checked;
                        Command::Nothing
                    }
                    // Already waiting: one verification covers every turn
                    // before it is sent.
                    Phase::Waiting => Command::Nothing,
                    Phase::None | Phase::Checked => {
                        if should_verify(turn, min, interrupted) {
                            state.phase = Phase::Waiting;
                            Command::Send
                        } else {
                            state.phase = Phase::None;
                            Command::Nothing
                        }
                    }
                }
            }
            SessionState::NoSession => Command::Nothing,
        }
    }

    /// Ben asked for a verification now.
    fn ask_now(&mut self, pane: PaneId) -> Command {
        let state = self.panes.entry(pane).or_default();
        match state.phase {
            Phase::Waiting | Phase::Verifying { .. } => Command::Nothing,
            Phase::None | Phase::Checked => {
                state.phase = Phase::Waiting;
                Command::Send
            }
        }
    }

    /// Ben skipped the verification of pane `pane`.
    fn skip(&mut self, pane: PaneId) {
        if let Some(state) = self.panes.get_mut(&pane) {
            state.phase = Phase::None;
        }
    }

    /// What became of the verification prompt sent at `now`.
    fn on_sent(&mut self, pane: PaneId, result: &Result<(), Refusal>, now: Instant) {
        match result {
            Ok(()) => {
                let state = self.panes.entry(pane).or_default();
                state.phase = Phase::Verifying { sent: now };
                // The verification turn is not itself a turn to verify.
                state.turn_started = None;
            }
            Err(Refusal::NoPane) => {
                self.panes.remove(&pane);
            }
            Err(_) => {
                if let Some(state) = self.panes.get_mut(&pane) {
                    state.phase = Phase::None;
                }
            }
        }
    }

    /// At a poll: a verification turn too quick to be lit is over.
    fn on_tick(&mut self, idle_since: impl Fn(PaneId) -> Option<Instant>, now: Instant) -> bool {
        let mut changed = false;
        for (pane, state) in self.panes.iter_mut() {
            if let Phase::Verifying { sent } = state.phase {
                let never_left_idle = idle_since(*pane).map_or(false, |since| since <= sent);
                if never_left_idle && now.saturating_duration_since(sent) >= QUICK_CHECK_AFTER {
                    state.phase = Phase::Checked;
                    changed = true;
                }
            }
        }
        changed
    }

    fn forget(&mut self, pane: PaneId) {
        self.panes.remove(&pane);
    }

    fn phase(&self, pane: PaneId) -> Phase {
        self.panes.get(&pane).map_or(Phase::None, |s| s.phase)
    }
}

/// Whether a turn that took `turn` of work (`None` when its start was not
/// seen) is a report of work done: long enough and not cut off by Ben.
fn should_verify(turn: Option<Duration>, min: Duration, interrupted: bool) -> bool {
    !interrupted && turn.map_or(false, |turn| turn >= min)
}

/// Whether the last lines of a screen show a turn Ben cut off with Escape.
/// Claude Code 2.1 writes "⎿  Interrupted · What should Claude do instead?"
/// under it; that wording is from memory of Claude Code, not from a
/// fixture, as none holds an interrupted turn.
fn shows_interrupted(lines: &[String]) -> bool {
    lines
        .iter()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(4)
        .any(|line| line.contains("Interrupted") && line.contains("What should Claude do instead"))
}

/// The lines to read for an interruption: the last Claude turn on screen,
/// or the whole screen when the classifier finds none.
fn last_turn_lines(screen: &Screen) -> Vec<String> {
    let zone = screen.layout.as_ref().and_then(|layout| {
        layout
            .zones
            .iter()
            .filter(|z| z.kind == crate::panels::PanelKind::Claude)
            .last()
    });
    match zone {
        Some(zone) => screen.zone_text(zone),
        None => screen.text(),
    }
}

lazy_static::lazy_static! {
    static ref VERIFIER: Mutex<Verifier> = Mutex::new(Verifier::default());
}

fn verifier() -> MutexGuard<'static, Verifier> {
    VERIFIER.lock().unwrap_or_else(|e| e.into_inner())
}

fn send(pane: PaneId) {
    let prompt = config::configuration()
        .loupe_trial_verify_stop_prompt
        .clone();
    if !send_when_idle(NAME, pane, 0, &prompt, Place::First) {
        // An empty prompt in the configuration: nothing to send.
        log::warn!("Loupe verify_stop: loupe_trial_verify_stop_prompt is empty");
        verifier().skip(pane);
    }
}

impl Feature for VerifyStop {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_verify_stop
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        match action {
            "verify_stop.now" => {
                if verifier().ask_now(pane) == Command::Send {
                    send(pane);
                }
            }
            "verify_stop.skip" => {
                cancel_sends(NAME, pane, None);
                verifier().skip(pane);
            }
            _ => {}
        }
        refresh_windows();
    }

    fn on_session(&self, event: &SessionEvent) {
        let interrupted = event.to == SessionState::Idle
            && live_pane(event.pane).map_or(false, |pane| {
                shows_interrupted(&last_turn_lines(&Screen::read(&*pane)))
            });
        let min_secs = config::configuration().loupe_trial_verify_stop_min_turn_secs;
        let min = Duration::from_secs(min_secs);
        let command = verifier().on_session(event, interrupted, min);
        if command == Command::Send {
            send(event.pane);
        }
        refresh_windows();
    }

    fn on_tick(&self, tick: &Tick) {
        let idle_since = |pane| {
            let observed = super::session(pane);
            (observed.state == SessionState::Idle).then_some(observed.since)
        };
        if verifier().on_tick(idle_since, tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        verifier().forget(pane);
    }

    fn on_sent(&self, sent: &Sent) {
        if let Err(refusal) = &sent.result {
            log::warn!(
                "Loupe verify_stop: pane {}: the verification prompt was not sent: {refusal:?}",
                sent.pane
            );
        }
        verifier().on_sent(sent.pane, &sent.result, Instant::now());
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let verifier = verifier();
        let phases: Vec<Phase> = panes.iter().map(|p| verifier.phase(*p)).collect();
        drop(verifier);
        let checking = phases
            .iter()
            .any(|p| matches!(p, Phase::Waiting | Phase::Verifying { .. }))
            || panes.iter().any(|p| !waiting(NAME, *p).is_empty());
        if checking {
            return Some(Badge {
                text: "Checking".to_string(),
                color: Some(CHECKING_COLOR.to_string()),
            });
        }
        phases.contains(&Phase::Checked).then(|| Badge {
            text: "Checked".to_string(),
            color: Some(CHECKED_COLOR.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;

    const MIN: Duration = Duration::from_secs(30);

    fn event(pane: PaneId, from: SessionState, to: SessionState, at: Instant) -> SessionEvent {
        SessionEvent { pane, from, to, at }
    }

    /// A turn of `secs` seconds of work on pane 1, starting `start` seconds
    /// after `t0`, through the verifier; its command at the end.
    fn turn(v: &mut Verifier, t0: Instant, start: u64, secs: u64, interrupted: bool) -> Command {
        let s = t0 + Duration::from_secs(start);
        let e = s + Duration::from_secs(secs);
        v.on_session(
            &event(1, SessionState::Idle, SessionState::Working, s),
            false,
            MIN,
        );
        v.on_session(
            &event(1, SessionState::Working, SessionState::Idle, e),
            interrupted,
            MIN,
        )
    }

    #[test]
    fn a_long_turn_is_verified_once_and_the_check_itself_is_not() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        assert_eq!(turn(&mut v, t0, 0, 120, false), Command::Send);
        assert_eq!(v.phase(1), Phase::Waiting);
        let sent = t0 + Duration::from_secs(130);
        v.on_sent(1, &Ok(()), sent);
        assert_eq!(v.phase(1), Phase::Verifying { sent });
        // The verification turn runs and ends: checked, not verified again.
        assert_eq!(turn(&mut v, t0, 131, 200, false), Command::Nothing);
        assert_eq!(v.phase(1), Phase::Checked);
        // Ben's next turn clears the mark as it starts and is verified.
        let s = t0 + Duration::from_secs(400);
        v.on_session(
            &event(1, SessionState::Idle, SessionState::Working, s),
            false,
            MIN,
        );
        assert_eq!(v.phase(1), Phase::None);
        let e = s + Duration::from_secs(60);
        let end = v.on_session(
            &event(1, SessionState::Working, SessionState::Idle, e),
            false,
            MIN,
        );
        assert_eq!(end, Command::Send);
    }

    #[test]
    fn a_quick_or_interrupted_turn_is_not_verified() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        assert_eq!(turn(&mut v, t0, 0, 5, false), Command::Nothing);
        assert_eq!(v.phase(1), Phase::None);
        assert_eq!(turn(&mut v, t0, 10, 300, true), Command::Nothing);
        assert_eq!(v.phase(1), Phase::None);
        // An idle whose turn start was never seen (Loupe started mid turn).
        let at = t0 + Duration::from_secs(500);
        let unseen = event(2, SessionState::NoSession, SessionState::Idle, at);
        assert_eq!(v.on_session(&unseen, false, MIN), Command::Nothing);
    }

    #[test]
    fn holding_is_part_of_the_turn() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        use SessionState::{Holding, Idle, Working};
        let mut step = |from, to, s: u64| {
            let at = t0 + Duration::from_secs(s);
            v.on_session(&event(1, from, to, at), false, MIN)
        };
        step(Idle, Working, 0);
        step(Working, Holding, 10);
        step(Holding, Working, 20);
        let cmd = step(Working, Idle, 40);
        assert_eq!(cmd, Command::Send, "the turn ran 40 seconds from its start");
    }

    #[test]
    fn a_waiting_check_covers_the_turns_before_it_goes() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        assert_eq!(turn(&mut v, t0, 0, 60, false), Command::Send);
        // Ben sent a prompt himself before the check went: no second one.
        assert_eq!(turn(&mut v, t0, 70, 60, false), Command::Nothing);
        assert_eq!(v.phase(1), Phase::Waiting);
        assert_eq!(v.ask_now(1), Command::Nothing);
    }

    #[test]
    fn a_check_not_submitted_or_skipped_leaves_no_badge() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        turn(&mut v, t0, 0, 60, false);
        v.on_sent(1, &Err(Refusal::NotSubmitted), t0);
        assert_eq!(v.phase(1), Phase::None);
        assert_eq!(v.ask_now(1), Command::Send);
        v.skip(1);
        assert_eq!(v.phase(1), Phase::None);
        v.on_sent(1, &Err(Refusal::NoPane), t0);
        assert!(v.panes.is_empty());
    }

    #[test]
    fn a_check_too_quick_to_be_lit_is_over_after_a_while() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        turn(&mut v, t0, 0, 60, false);
        let sent = t0 + Duration::from_secs(70);
        v.on_sent(1, &Ok(()), sent);
        let idle_since = |_| Some(t0 + Duration::from_secs(60));
        assert!(!v.on_tick(idle_since, sent + Duration::from_secs(10)));
        assert!(v.on_tick(idle_since, sent + QUICK_CHECK_AFTER));
        assert_eq!(v.phase(1), Phase::Checked);
        // A session working on the check is not cut short.
        let mut v = Verifier::default();
        turn(&mut v, t0, 0, 60, false);
        v.on_sent(1, &Ok(()), sent);
        assert!(!v.on_tick(|_| None, sent + QUICK_CHECK_AFTER * 4));
    }

    #[test]
    fn the_session_ending_forgets_the_pane() {
        let t0 = Instant::now();
        let mut v = Verifier::default();
        turn(&mut v, t0, 0, 60, false);
        v.on_session(
            &event(1, SessionState::Idle, SessionState::NoSession, t0),
            false,
            MIN,
        );
        assert_eq!(v.phase(1), Phase::None);
        assert!(v.panes.is_empty());
    }

    #[test]
    fn an_interruption_is_read_from_the_last_lines() {
        let lines = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(shows_interrupted(&lines(&[
            "● Bash(cargo test)",
            "  ⎿  Interrupted · What should Claude do instead?",
            "",
        ])));
        assert!(!shows_interrupted(&lines(&[
            "● Interrupted the build, as asked."
        ])));
        assert!(!shows_interrupted(&[]));
    }

    #[test]
    fn no_recorded_screen_reads_as_interrupted() {
        for name in [
            "one-line",
            "tool-call",
            "diff",
            "dialog",
            "picker",
            "cutoff",
            "multiline-paste",
            "multiline-paste-dec16",
            "tmux",
            "tmux-dec16",
            "tmux-truecolor",
            "shell",
        ] {
            let rows = screen(name);
            let ncols = rows.first().map_or(0, |r| r.text.len());
            let s = Screen::from_rows(rows, ncols, &[]);
            assert!(!shows_interrupted(&last_turn_lines(&s)), "{}", name);
        }
    }

    #[test]
    fn the_last_claude_turn_is_read_from_a_recorded_screen() {
        let rows = screen("tool-call");
        let ncols = rows.first().map_or(0, |r| r.text.len());
        let s = Screen::from_rows(rows, ncols, &[]);
        let lines = last_turn_lines(&s);
        assert!(s.layout.is_some());
        assert!(!lines.is_empty());
        assert!(lines.len() < s.rows.len(), "a turn, not the whole screen");
    }
}
