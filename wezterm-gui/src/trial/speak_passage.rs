//! Speak a passage (`loupe_trial_speak_passage`): Ben selects text in a
//! reply, holds the dictation key and speaks; the quote and his comment are
//! sent to the session together (`Feature::claim_dictation` taking a
//! `DictationHold::Pane` whose selection is set, then `on_dictation` and
//! `send_prompt`).
//! A stub: its switch does nothing yet.

use super::Feature;
use config::Config;

pub struct SpeakPassage;
pub static FEATURE: SpeakPassage = SpeakPassage;

impl Feature for SpeakPassage {
    fn name(&self) -> &'static str {
        "speak_passage"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_speak_passage
    }
}
