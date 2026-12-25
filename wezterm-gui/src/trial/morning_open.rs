//! Morning open: open the morning's tabs, panes and sessions in one action.
//! A stub: its switch is `loupe_trial_morning_open`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct MorningOpen;
pub static FEATURE: MorningOpen = MorningOpen;

impl Feature for MorningOpen {
    fn name(&self) -> &'static str {
        "morning_open"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_morning_open
    }
}
