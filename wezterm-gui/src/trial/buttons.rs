//! Buttons: clickable marks over the numbered choices a session offers, which
//! answer it with that choice.
//! A stub: its switch is `loupe_trial_buttons`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct Buttons;
pub static FEATURE: Buttons = Buttons;

impl Feature for Buttons {
    fn name(&self) -> &'static str {
        "buttons"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_buttons
    }
}
