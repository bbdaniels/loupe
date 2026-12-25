//! Buttons (`loupe_trial_buttons`): the options in a reply are drawn as
//! clickable marks (`MarkStyle::Label`); a click sends that answer to the
//! session (`send_prompt`, or `press_dialog_key` for a dialog's option).
//! A stub: its switch does nothing yet.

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
