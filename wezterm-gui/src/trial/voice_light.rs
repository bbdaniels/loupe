//! Voice light (`loupe_trial_voice_light`): Loupe scores each passage of a
//! reply with an outside scorer, colors the text by score, and on a click
//! asks the session to rewrite the passage following
//! ~/.claude/style/voice-digest.md. The scorer is aidetect's score.py in
//! `--serve` mode (one JSON object per line in, sentence spans with scores
//! and bands out), run by `loupe_trial_voice_light_scorer_command` and kept
//! as one long-lived child process (`LineChild`).
//! A stub: its switch does nothing yet.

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
