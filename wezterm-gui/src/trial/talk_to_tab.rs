//! Talk to a tab (`loupe_trial_talk_to_tab`): Ben holds the session box keys
//! (right Option with right Command) with the mouse over a tab's dot and
//! speaks to that tab's session without switching to it. The feature takes
//! a hold let go over a tab one of whose panes has a Claude session
//! (`Feature::claim_dictation` on `DictationHold::SessionBox`; the whole tab
//! counts as its dot, see there); the session box then closes without
//! sending, and the words go to that session through the shared outbox
//! (`send_when_idle`), at once when it is idle, or when its turn ends. The
//! tab shows the words while they wait, with a square that drops them when
//! clicked, and then for a while whether they were sent. Over a tab with no
//! session, or away from the tab bar, the session box sends as before.

use super::{
    cancel_sends, refresh_windows, send_when_idle, session, waiting, ActionContext, ActionSpec,
    Badge, DictationHold, Feature, Hit, Notices, Place, Sent, SessionState, TabMark, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use mux::Mux;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub struct TalkToTab;
pub static FEATURE: TalkToTab = TalkToTab;

const NAME: &str = "talk_to_tab";

const ACTIONS: &[ActionSpec] = &[ActionSpec {
    name: "talk_to_tab.cancel_all",
    brief: "Drop every spoken prompt not yet sent to another tab",
    doc: "Drops the words spoken over tabs that still wait for their sessions to go idle",
    keys: &[],
}];

/// How long the notice of what became of the words stays after the tab's
/// title.
const NOTICE_FOR: Duration = Duration::from_secs(10);
const SENT_COLOR: &str = "#60c060";
const NOT_SENT_COLOR: &str = "#e0a030";
/// The square on a tab whose spoken words wait; a click drops them.
const WAITING_RGB: (u8, u8, u8) = (0x50, 0x90, 0xe0);
/// The most characters of the words shown after a tab's title.
const SNIPPET_CHARS: usize = 28;

static NOTICES: Notices = Notices::new(NOTICE_FOR);
static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

/// The pane of a tab to speak to: the first of `panes` (the active pane
/// comes first) whose session the HUD knows.
fn target(panes: &[PaneId], state: impl Fn(PaneId) -> SessionState) -> Option<PaneId> {
    panes
        .iter()
        .copied()
        .find(|pane| state(*pane) != SessionState::NoSession)
}

/// The start of `text`, on one line, at most `max` characters, with an
/// ellipsis when cut.
fn snippet(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    let cut: String = one_line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// The badge of a tab whose panes have `waits` spoken prompts waiting, and
/// the notice `notice` (text and whether it was sent) when one is showing.
fn badge(waits: &[String], notice: Option<(String, bool)>) -> Option<Badge> {
    match waits {
        [] => notice.map(|(text, sent)| Badge {
            text,
            color: Some(if sent { SENT_COLOR } else { NOT_SENT_COLOR }.to_string()),
        }),
        [one] => Some(Badge {
            text: format!("Waits: {}", snippet(one, SNIPPET_CHARS)),
            color: None,
        }),
        many => Some(Badge {
            text: format!("{} spoken wait", many.len()),
            color: None,
        }),
    }
}

/// The notice for a send of `text` that ended with `result`, and whether it
/// was sent.
fn notice_for(text: &str, result: &Result<(), super::Refusal>) -> (String, bool) {
    match result {
        Ok(()) => (format!("Sent: {}", snippet(text, SNIPPET_CHARS)), true),
        Err(refusal) => (format!("Not sent: {}", refusal.words()), false),
    }
}

/// The spoken words waiting for any of `panes`, first to go first.
fn waits(panes: &[PaneId]) -> Vec<String> {
    panes
        .iter()
        .flat_map(|pane| waiting(NAME, *pane))
        .map(|prompt| prompt.text)
        .collect()
}

/// Whether a notice's text is that of a send (the sent color).
fn was_sent(text: &str) -> bool {
    text.starts_with("Sent: ")
}

impl Feature for TalkToTab {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_talk_to_tab
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, _ctx: &mut ActionContext) {
        if action != "talk_to_tab.cancel_all" {
            return;
        }
        let panes: Vec<PaneId> = Mux::try_get()
            .map(|mux| mux.iter_panes().iter().map(|p| p.pane_id()).collect())
            .unwrap_or_default();
        let n: usize = panes
            .iter()
            .map(|pane| cancel_sends(NAME, *pane, None))
            .sum();
        log::info!("Loupe talk_to_tab: dropped {n} spoken prompts");
        refresh_windows();
    }

    fn claim_dictation(&self, hold: &DictationHold) -> bool {
        match hold {
            DictationHold::SessionBox { panes, .. } => {
                target(panes, |pane| session(pane).state).is_some()
            }
            DictationHold::Pane { .. } => false,
        }
    }

    fn on_dictation(&self, hold: &DictationHold, text: &str) {
        let DictationHold::SessionBox { tab, panes } = hold else {
            return;
        };
        let Some(pane) = target(panes, |pane| session(pane).state) else {
            log::info!("Loupe talk_to_tab: tab {tab} has no session now; the words are dropped");
            return;
        };
        let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        send_when_idle(NAME, pane, tag, text, Place::Last);
        refresh_windows();
    }

    fn on_sent(&self, sent: &Sent) {
        if let Err(refusal) = sent.result {
            log::warn!(
                "Loupe talk_to_tab: pane {}: not sent: {refusal:?}",
                sent.pane
            );
        }
        let (text, _) = notice_for(&sent.prompt.text, &sent.result);
        NOTICES.show(sent.pane, text, Instant::now());
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let notice = NOTICES.text(panes, Instant::now()).map(|text| {
            let sent = was_sent(&text);
            (text, sent)
        });
        badge(&waits(panes), notice)
    }

    fn tab_marks(&self, tab: TabId, panes: &[PaneId]) -> Vec<TabMark> {
        if waits(panes).is_empty() {
            return vec![];
        }
        vec![TabMark {
            id: tab as u64,
            rgb: WAITING_RGB,
            along: None,
        }]
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        let Some(tab) = hit.tab else {
            return;
        };
        for pane in super::panes_of_tab(tab) {
            cancel_sends(NAME, pane, None);
        }
        refresh_windows();
    }

    fn on_tick(&self, tick: &Tick) {
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        NOTICES.forget(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::Refusal;

    #[test]
    fn the_tab_is_spoken_to_in_its_first_pane_with_a_session() {
        let state = |pane: PaneId| match pane {
            1 => SessionState::NoSession,
            2 => SessionState::Working,
            _ => SessionState::Idle,
        };
        assert_eq!(target(&[1, 2, 3], state), Some(2));
        assert_eq!(target(&[3, 2], state), Some(3));
        assert_eq!(target(&[1], state), None);
        assert_eq!(target(&[], state), None);
    }

    #[test]
    fn a_snippet_is_one_line_and_cut_with_an_ellipsis() {
        assert_eq!(snippet("run the\n tests", 28), "run the tests");
        assert_eq!(snippet("abcdefghij", 10), "abcdefghij");
        assert_eq!(snippet("abcde fghijk", 7), "abcde…");
        assert_eq!(snippet("abcdefghijk", 5), "abcd…");
    }

    #[test]
    fn the_badge_shows_the_words_waiting_then_what_became_of_them() {
        assert_eq!(badge(&[], None), None);
        let one = badge(&["run the tests".to_string()], None).unwrap();
        assert_eq!(one.text, "Waits: run the tests");
        let two = badge(&["a".to_string(), "b".to_string()], None).unwrap();
        assert_eq!(two.text, "2 spoken wait");
        let sent = notice_for("run the tests", &Ok(()));
        assert!(was_sent(&sent.0));
        let shown = badge(&[], Some(sent)).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.color.as_deref()),
            ("Sent: run the tests", Some(SENT_COLOR))
        );
        let refused = notice_for("x", &Err(Refusal::PromptBoxHoldsText));
        assert!(!was_sent(&refused.0));
        let shown = badge(&[], Some(refused)).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.color.as_deref()),
            ("Not sent: the prompt box holds text", Some(NOT_SENT_COLOR))
        );
        // Words still waiting come before any notice.
        let both = badge(&["next".to_string()], Some(("Sent: x".to_string(), true)));
        assert_eq!(both.unwrap().text, "Waits: next");
    }
}
