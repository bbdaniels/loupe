//! Hunk review (`loupe_trial_hunk_review`): each diff hunk in a reply
//! carries accept and reject marks (`MarkStyle::Label`); the clicks go back
//! to the session as one reply (`send_prompt`).
//! A stub: its switch does nothing yet.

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
