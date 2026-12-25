//! Voice light: light each passage Claude gives back by how far it reads from
//! Ben's own voice (a pangram style score), and rewrite a lit passage into his
//! voice interactively.
//! A stub: its switch is `loupe_trial_voice_light`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct VoiceLight;
pub static FEATURE: VoiceLight = VoiceLight;

impl Feature for VoiceLight {
    fn name(&self) -> &'static str {
        "voice_light"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_voice_light
    }
}
