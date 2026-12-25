//! Verify a stop (`loupe_trial_verify_stop`): when a session reports done,
//! Loupe sends it a fixed verification prompt
//! (`loupe_trial_verify_stop_prompt`, through `send_when_idle`) before its
//! light may turn green.
//! A stub: its switch does nothing yet.

use super::Feature;
use config::Config;

pub struct VerifyStop;
pub static FEATURE: VerifyStop = VerifyStop;

impl Feature for VerifyStop {
    fn name(&self) -> &'static str {
        "verify_stop"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_verify_stop
    }
}
