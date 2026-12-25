//! Wire: route one session's answer into another session as its next prompt.
//! A stub: its switch is `loupe_trial_wire`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct Wire;
pub static FEATURE: Wire = Wire;

impl Feature for Wire {
    fn name(&self) -> &'static str {
        "wire"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_wire
    }
}
