//! Morning open (`loupe_trial_morning_open`): opens one tab per Ready card
//! on the vault board, listed by `loupe_trial_morning_open_board_command`,
//! and sends each tab its card (`run_job`, `spawn_tab`, `send_when_idle`).
//! A stub: its switch does nothing yet.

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
