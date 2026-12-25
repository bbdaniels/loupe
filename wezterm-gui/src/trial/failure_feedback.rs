//! Failure feedback (`loupe_trial_failure_feedback`): a watcher runs the
//! project's tests (`loupe_trial_failure_feedback_test_command`) when its
//! files change, and sends a failure's output to the session
//! (`watch_files`, `run_job`, `send_when_idle`).
//! A stub: its switch does nothing yet.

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
