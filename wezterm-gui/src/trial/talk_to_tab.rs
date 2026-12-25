//! Talk to a tab: dictate a prompt and send it to a chosen tab's session, not
//! only the front one.
//! A stub: its switch is `loupe_trial_talk_to_tab`, and it does nothing yet.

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
