//! The prompt queue (`loupe_trial_queue`): Ben queues prompts for a tab's
//! Claude session while it works, and each time the session goes idle the
//! next one is sent, once. The tab's title shows how many wait.

use super::{
    refresh_windows, send_prompt, session, ActionContext, ActionSpec, Badge, Feature, Observed,
    Refusal, SessionState, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use window::Modifiers;

pub struct Queue;
pub static FEATURE: Queue = Queue;

/// How long a session must have been idle before a prompt goes: the HUD's
/// light can lag a submit by a poll or two, so a session Ben has just sent to
/// himself may still read idle for a moment.
const SETTLE: Duration = Duration::from_secs(4);

/// A session still idle this long after a prompt was sent is taken to have
/// finished a turn too quick for the HUD to light it running.
const RESEND_AFTER: Duration = Duration::from_secs(45);

#[derive(Default)]
struct PaneQueue {
    prompts: VecDeque<String>,
    /// When the last prompt went.
    sent_at: Option<Instant>,
}

/// The queued prompts of every pane. Pure: the poller feeds it the session
/// states and the time.
#[derive(Default)]
struct Queues {
    panes: HashMap<PaneId, PaneQueue>,
}

impl Queues {
    /// Queues `text` last for pane `pane`; empty text is not queued.
    fn add(&mut self, pane: PaneId, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        self.panes
            .entry(pane)
            .or_default()
            .prompts
            .push_back(text.to_string());
        true
    }

    /// Drops pane `pane`'s queue; how many prompts it held.
    fn clear(&mut self, pane: PaneId) -> usize {
        self.panes.remove(&pane).map_or(0, |q| q.prompts.len())
    }

    fn count(&self, pane: PaneId) -> usize {
        self.panes.get(&pane).map_or(0, |q| q.prompts.len())
    }

    fn panes(&self) -> Vec<PaneId> {
        let mut panes: Vec<PaneId> = self.panes.keys().copied().collect();
        panes.sort();
        panes
    }

    /// The prompt to send to pane `pane` now, its session as `obs`: the
    /// first queued, when the session has settled idle and nothing was sent
    /// to it in this idle spell, or long enough ago that the turn it began
    /// is over.
    fn ready(&self, pane: PaneId, obs: Observed, now: Instant) -> Option<String> {
        let q = self.panes.get(&pane)?;
        let next = q.prompts.front()?;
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

    /// The first prompt of pane `pane` was sent at `now`.
    fn mark_sent(&mut self, pane: PaneId, now: Instant) {
        if let Some(q) = self.panes.get_mut(&pane) {
            q.prompts.pop_front();
            q.sent_at = Some(now);
            if q.prompts.is_empty() {
                self.panes.remove(&pane);
            }
        }
    }
}

lazy_static::lazy_static! {
    static ref QUEUES: Mutex<Queues> = Mutex::new(Queues::default());
}

fn queues() -> MutexGuard<'static, Queues> {
    QUEUES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sends pane `pane`'s next prompt if it is ready; whether one went.
fn try_send(pane: PaneId, now: Instant) -> bool {
    let Some(text) = queues().ready(pane, session(pane), now) else {
        return false;
    };
    match send_prompt(pane, &text) {
        Ok(()) => {
            queues().mark_sent(pane, now);
            true
        }
        Err(Refusal::NoPane) => {
            queues().clear(pane);
            true
        }
        Err(refusal) => {
            log::debug!("Loupe queue: pane {pane} not sent to: {refusal:?}");
            false
        }
    }
}

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "queue.add",
        brief: "Queue a prompt for this tab's Claude session",
        doc: "Sends the prompt when the session next goes idle, after any queued before it",
        keys: &[(Modifiers::SUPER.union(Modifiers::SHIFT), "a")],
    },
    ActionSpec {
        name: "queue.clear",
        brief: "Clear this tab's queued prompts",
        doc: "Drops the prompts queued for the front pane's Claude session",
        keys: &[],
    },
];

impl Feature for Queue {
    fn name(&self) -> &'static str {
        "queue"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_queue
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        match action {
            "queue.add" => {
                let waiting = queues().count(pane);
                let description = match waiting {
                    0 => "Queue a prompt: it is sent when this session next goes idle.".to_string(),
                    n => format!("Queue a prompt: {n} already wait for this session."),
                };
                ctx.read_line(&description, "Queue: ", move |line| {
                    if let Some(line) = line {
                        if queues().add(pane, &line) {
                            try_send(pane, Instant::now());
                        }
                    }
                    refresh_windows();
                });
            }
            "queue.clear" => {
                queues().clear(pane);
                refresh_windows();
            }
            _ => {}
        }
    }

    fn on_tick(&self, tick: &Tick) {
        let panes = queues().panes();
        let mut changed = false;
        for pane in panes {
            changed |= try_send(pane, tick.now);
        }
        if changed {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        if queues().clear(pane) > 0 {
            refresh_windows();
        }
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let queues = queues();
        let n: usize = panes.iter().map(|p| queues.count(*p)).sum();
        (n > 0).then(|| Badge {
            text: format!("{n} queued"),
            color: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(state: SessionState, since: Instant) -> Observed {
        Observed { state, since }
    }

    #[test]
    fn prompts_queue_in_order_and_empty_ones_do_not() {
        let mut q = Queues::default();
        assert!(q.add(1, "first"));
        assert!(q.add(1, "  second \n"));
        assert!(!q.add(1, "   "));
        assert_eq!(q.count(1), 2);
        assert_eq!(q.count(2), 0);
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        assert_eq!(q.ready(1, idle, t0 + SETTLE).as_deref(), Some("first"));
        q.mark_sent(1, t0 + SETTLE);
        assert_eq!(q.count(1), 1);
        let later = obs(SessionState::Idle, t0 + SETTLE * 3);
        assert_eq!(
            q.ready(1, later, t0 + SETTLE * 4).as_deref(),
            Some("second")
        );
    }

    #[test]
    fn nothing_goes_to_a_working_or_absent_session() {
        let mut q = Queues::default();
        q.add(1, "go on");
        let t0 = Instant::now();
        let then = t0 + SETTLE * 10;
        assert_eq!(q.ready(1, obs(SessionState::Working, t0), then), None);
        assert_eq!(q.ready(1, obs(SessionState::Holding, t0), then), None);
        assert_eq!(q.ready(1, obs(SessionState::NoSession, t0), then), None);
        assert_eq!(q.ready(2, obs(SessionState::Idle, t0), then), None);
    }

    #[test]
    fn an_idle_session_must_settle_first() {
        let mut q = Queues::default();
        q.add(1, "go on");
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        assert_eq!(q.ready(1, idle, t0), None);
        assert_eq!(
            q.ready(1, idle, t0 + SETTLE - Duration::from_millis(1)),
            None
        );
        assert!(q.ready(1, idle, t0 + SETTLE).is_some());
    }

    #[test]
    fn one_prompt_per_idle_spell() {
        let mut q = Queues::default();
        q.add(1, "one");
        q.add(1, "two");
        let t0 = Instant::now();
        let idle = obs(SessionState::Idle, t0);
        let sent = t0 + SETTLE;
        q.mark_sent(1, sent);
        // Still the same idle spell: the session has not been seen to start.
        assert_eq!(q.ready(1, idle, sent + Duration::from_secs(1)), None);
        assert_eq!(
            q.ready(1, idle, sent + RESEND_AFTER - Duration::from_secs(1)),
            None
        );
        // A new idle spell after the turn: the next goes.
        let again = obs(SessionState::Idle, sent + Duration::from_secs(20));
        assert_eq!(
            q.ready(1, again, sent + Duration::from_secs(20) + SETTLE)
                .as_deref(),
            Some("two")
        );
        // A turn too quick for the HUD to light running: the next goes after
        // RESEND_AFTER.
        assert_eq!(
            q.ready(1, idle, sent + RESEND_AFTER).as_deref(),
            Some("two")
        );
    }

    #[test]
    fn clearing_and_closing_drop_the_queue() {
        let mut q = Queues::default();
        q.add(1, "one");
        q.add(1, "two");
        q.add(2, "three");
        assert_eq!(q.clear(1), 2);
        assert_eq!(q.count(1), 0);
        assert_eq!(q.clear(1), 0);
        assert_eq!(q.panes(), vec![2]);
        q.mark_sent(2, Instant::now());
        assert!(q.panes().is_empty());
        let t0 = Instant::now();
        assert_eq!(q.ready(1, obs(SessionState::Idle, t0), t0 + SETTLE), None);
    }
}
