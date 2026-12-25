//! Timeline (`loupe_trial_timeline`): a strip of marks along the tab's edge
//! for the session's turns, tool calls, errors and stops; a click jumps the
//! pane there (`TabMark::along` for each mark's place on the strip,
//! `Transcript`, `ActionContext::scroll_to_row`).
//! A stub: its switch does nothing yet.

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
