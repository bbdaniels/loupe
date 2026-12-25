//! Speak a passage: read a passage of a session's answer aloud.
//! A stub: its switch is `loupe_trial_speak_passage`, and it does nothing yet.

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
