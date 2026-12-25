//! Block cost: show what each block of a session's output cost in time and
//! tokens.
//! A stub: its switch is `loupe_trial_block_cost`, and it does nothing yet.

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
