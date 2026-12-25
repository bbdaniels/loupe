//! Wire (`loupe_trial_wire`): one session's result is sent as another
//! session's prompt, with a link drawn between their tabs (`TabLink` from
//! `Feature::tab_links`, `send_when_idle`).
//! A stub: its switch does nothing yet.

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
