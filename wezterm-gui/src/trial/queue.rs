//! The prompt queue (`loupe_trial_queue`): a stack of prompts per tab, which
//! Ben fills while its Claude session works; each time the session goes idle
//! Loupe sends the next one, once. The tab's title shows how many wait. The
//! waiting, the one send per idle spell and the send itself are the shared
//! outbox's (`send_when_idle`); the queue is its prompts tagged `queue`.

use super::{
    cancel_sends, refresh_windows, send_when_idle, waiting, ActionContext, ActionSpec, Badge,
    Feature, Place, Refusal, Sent,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use window::Modifiers;

pub struct Queue;
pub static FEATURE: Queue = Queue;

const NAME: &str = "queue";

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
        NAME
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
                let description = match waiting(NAME, pane).len() {
                    0 => "Queue a prompt: it is sent when this session next goes idle.".to_string(),
                    n => format!("Queue a prompt: {n} already wait for this session."),
                };
                ctx.read_line(&description, "Queue: ", move |line| {
                    if let Some(line) = line {
                        send_when_idle(NAME, pane, 0, &line, Place::Last);
                    }
                    refresh_windows();
                });
            }
            "queue.clear" => {
                cancel_sends(NAME, pane, None);
                refresh_windows();
            }
            _ => {}
        }
    }

    fn on_sent(&self, sent: &Sent) {
        if sent.result == Err(Refusal::NotSubmitted) {
            log::warn!(
                "Loupe queue: pane {}: the prompt was pasted, not submitted, and left in the box",
                sent.pane
            );
        }
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let n: usize = panes.iter().map(|p| waiting(NAME, *p).len()).sum();
        (n > 0).then(|| Badge {
            text: format!("{n} queued"),
            color: None,
        })
    }
}
