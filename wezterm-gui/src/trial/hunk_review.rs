//! Hunk review: walk a diff a session shows hunk by hunk, marking each as kept
//! or sent back.
//! A stub: its switch is `loupe_trial_hunk_review`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct HunkReview;
pub static FEATURE: HunkReview = HunkReview;

impl Feature for HunkReview {
    fn name(&self) -> &'static str {
        "hunk_review"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_hunk_review
    }
}
