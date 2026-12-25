//! Talk to a tab (`loupe_trial_talk_to_tab`): Ben holds the session box keys
//! over a tab's dot and speaks to that tab's session without switching to it
//! (`Feature::claim_dictation` taking a `DictationHold::SessionBox`, the tab
//! under the mouse as the keys are let go, then `on_dictation` and
//! `send_prompt`).
//! A stub: its switch does nothing yet.

use super::Feature;
use config::Config;

pub struct TalkToTab;
pub static FEATURE: TalkToTab = TalkToTab;

impl Feature for TalkToTab {
    fn name(&self) -> &'static str {
        "talk_to_tab"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_talk_to_tab
    }
}
