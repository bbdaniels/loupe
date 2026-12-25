//! Failure feedback: when a command in a shell pane fails, offer to send its
//! output to the Claude session in the same tab.
//! A stub: its switch is `loupe_trial_failure_feedback`, and it does nothing yet.

use super::Feature;
use config::Config;

pub struct FailureFeedback;
pub static FEATURE: FailureFeedback = FailureFeedback;

impl Feature for FailureFeedback {
    fn name(&self) -> &'static str {
        "failure_feedback"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_failure_feedback
    }
}
