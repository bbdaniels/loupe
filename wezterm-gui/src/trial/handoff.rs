//! Handoff (`loupe_trial_handoff`): when a session's context is nearly full
//! (`loupe_trial_handoff_threshold`, read from its transcript), Loupe asks it
//! for a brief and starts a successor session in a new tab with it
//! (`send_when_idle`, `spawn_tab`).
//! A stub: its switch does nothing yet.

use super::Feature;
use config::Config;

pub struct Handoff;
pub static FEATURE: Handoff = Handoff;

impl Feature for Handoff {
    fn name(&self) -> &'static str {
        "handoff"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_handoff
    }
}
