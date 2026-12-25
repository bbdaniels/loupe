//! Handoff: hand a session's work to a new session, with a brief drawn from
//! what is on its screen.
//! A stub: its switch is `loupe_trial_handoff`, and it does nothing yet.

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
