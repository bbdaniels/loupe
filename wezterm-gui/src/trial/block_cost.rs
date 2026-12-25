//! Block cost (`loupe_trial_block_cost`): each tool block in a reply shows
//! its duration and its tokens as a small bar. The durations and tokens come
//! from the session's transcript (`transcript_for`, `Transcript`), and each
//! bar is a pane mark (`MarkStyle::Label` for its figures).
//! A stub: its switch does nothing yet.

use super::Feature;
use config::Config;

pub struct BlockCost;
pub static FEATURE: BlockCost = BlockCost;

impl Feature for BlockCost {
    fn name(&self) -> &'static str {
        "block_cost"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_block_cost
    }
}
