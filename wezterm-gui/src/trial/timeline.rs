//! Timeline: marks on a tab for each of its session's turns, to jump between
//! them.
//! A stub: its switch is `loupe_trial_timeline`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct Timeline;
pub static FEATURE: Timeline = Timeline;

impl Feature for Timeline {
    fn name(&self) -> &'static str {
        "timeline"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_timeline
    }
}
