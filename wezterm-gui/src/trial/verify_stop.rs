//! Verify a stop: when a session goes idle, check that it did what it said it
//! would (tests run, files written) and mark the tab when it did not.
//! A stub: its switch is `loupe_trial_verify_stop`, and it does nothing yet.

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
