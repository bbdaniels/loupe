//! A session row's state (`AgentDisplayState`) and facts (`AgentSession`),
//! and the dot on its Projects line (`SessionLight.of`). Ported from
//! helpers/LoupeHUD/Models/AgentModels.swift and, for `SessionLight.of` and
//! `tabbedFirst`, helpers/LoupeHUD/Services/VaultProjectTree.swift.
//!
//! The colors are SwiftUI's; here they are named (`StateColor`) for the
//! panel to draw. The SF Symbol names are kept as strings: drawing them
//! needs AppKit, which is the panel's work.

use super::trim_spaces;
use crate::lights::Light;
use crate::procs::gate::SessionHost;
use crate::procs::last_path_component;

/// `Date.distantPast`, seconds since 1970 (0001-01-01).
pub const DISTANT_PAST: f64 = -62_135_769_600.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentDisplayState {
    Working,
    NeedsInput,
    Idle,
    Completed,
    Failed,
    Stopped,
    /// Presentation only: alive and not terminal, with no terminal open.
    Detached,
    Other(String),
}

/// SwiftUI's colors as the rows use them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateColor {
    Blue,
    Yellow,
    Secondary,
    Green,
    Red,
    Gray,
}

impl AgentDisplayState {
    pub const DONE_STATES: [&'static str; 4] = ["done", "completed", "complete", "success"];
    pub const FAILED_STATES: [&'static str; 3] = ["failed", "error", "errored"];
    pub const STOPPED_STATES: [&'static str; 4] = ["stopped", "killed", "cancelled", "canceled"];

    pub fn is_terminal(state: &str) -> bool {
        let s = state.to_lowercase();
        Self::DONE_STATES.contains(&s.as_str())
            || Self::FAILED_STATES.contains(&s.as_str())
            || Self::STOPPED_STATES.contains(&s.as_str())
    }

    /// The state from every signal the daemon gives, in the Swift order:
    /// terminal tokens, liveness, the never-started sentinel (unless the
    /// transcript is more than 5 s fresher than state.json), waiting on the
    /// user, tasks in flight, tempo, then state.
    pub fn derive(
        state: &str,
        tempo: Option<&str>,
        in_flight_tasks: Option<i64>,
        detail: &str,
        is_alive: bool,
        state_updated_at: Option<f64>,
        transcript_mtime: Option<f64>,
    ) -> Self {
        let s = state.to_lowercase();
        let t = tempo.unwrap_or("").to_lowercase();
        let d = detail.to_lowercase();
        let s = s.as_str();
        let t = t.as_str();
        if Self::DONE_STATES.contains(&s) {
            return Self::Completed;
        }
        if Self::FAILED_STATES.contains(&s) {
            return Self::Failed;
        }
        if Self::STOPPED_STATES.contains(&s) {
            return Self::Stopped;
        }
        if !is_alive {
            return Self::Stopped;
        }
        let transcript_is_fresh = match (transcript_mtime, state_updated_at) {
            (Some(m), Some(u)) => m - u > 5.0,
            _ => false,
        };
        if d.contains("send a prompt to start") && !transcript_is_fresh {
            return Self::Idle;
        }
        if ["needs_input", "needs input", "blocked", "input", "waiting", "paused"].contains(&s) || t == "blocked" {
            return Self::NeedsInput;
        }
        if in_flight_tasks.unwrap_or(0) > 0 {
            return Self::Working;
        }
        if t == "idle" {
            return Self::Idle;
        }
        if ["working", "running", "busy", "active"].contains(&t) {
            return Self::Working;
        }
        if ["working", "running", "active", "busy", "in_progress", "generating", "thinking", "tool_use"].contains(&s) {
            return Self::Working;
        }
        if ["idle", "ready"].contains(&s) {
            return Self::Idle;
        }
        Self::Other(state.to_string())
    }

    pub fn label(&self) -> String {
        match self {
            Self::Working => "Working".into(),
            Self::NeedsInput => "Needs input".into(),
            Self::Idle => "Idle".into(),
            Self::Completed => "Completed".into(),
            Self::Failed => "Failed".into(),
            Self::Stopped => "Stopped".into(),
            Self::Detached => "Detached".into(),
            Self::Other(s) if s.is_empty() => "Unknown".into(),
            Self::Other(s) => capitalized(s),
        }
    }

    /// The SF Symbol's name.
    pub fn system_image(&self) -> &'static str {
        match self {
            Self::Working => "circle.dotted.circle",
            Self::NeedsInput => "questionmark.circle.fill",
            Self::Idle => "pause.circle",
            Self::Completed => "checkmark.circle.fill",
            Self::Failed => "xmark.octagon.fill",
            Self::Stopped => "stop.circle",
            Self::Detached => "moon.zzz",
            Self::Other(_) => "circle",
        }
    }

    pub fn color(&self) -> StateColor {
        match self {
            Self::Working => StateColor::Blue,
            Self::NeedsInput => StateColor::Yellow,
            Self::Idle => StateColor::Secondary,
            Self::Completed => StateColor::Green,
            Self::Failed => StateColor::Red,
            Self::Stopped => StateColor::Gray,
            Self::Detached | Self::Other(_) => StateColor::Secondary,
        }
    }

    pub fn group_rank(&self) -> i32 {
        match self {
            Self::NeedsInput => 0,
            Self::Working => 1,
            Self::Idle => 2,
            Self::Completed | Self::Failed | Self::Stopped | Self::Other(_) => 3,
            Self::Detached => 4,
        }
    }

    pub fn group_title(&self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs input",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Completed | Self::Failed | Self::Stopped | Self::Other(_) => "Completed",
            Self::Detached => "Detached",
        }
    }
}

/// `String.capitalized` as Foundation documents it: the first character of
/// each word upper case, the rest lower case, words delimited by
/// whitespace. (Foundation may also break words at punctuation; the daemon's
/// state tokens this is applied to are single words, so the difference has
/// not been checked on a Mac.)
pub fn capitalized(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if c.is_whitespace() {
            start = true;
            out.push(c);
        } else if start {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// One background session row (`AgentSession`). Dates are seconds since
/// 1970.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AgentSession {
    pub id: String,
    pub name: String,
    pub raw_state: String,
    pub detail: String,
    pub intent: String,
    pub cwd: String,
    pub created_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub is_alive: bool,
    pub pid: Option<i64>,
    pub is_pinned: bool,
    pub template: Option<String>,
    pub tempo: Option<String>,
    pub in_flight_tasks: i64,
    pub is_open: bool,
    pub attached_tab: Option<String>,
    /// That tab's number in the tab bar, from 1 (`wezterm::tab_numbers`).
    pub tab_number: Option<i64>,
    pub transcript_mtime: Option<f64>,
    pub worktree_path: Option<String>,
    pub session_id: Option<String>,
    pub daemon_flags: Option<Vec<String>>,
    pub remote_control_url: Option<String>,
    pub gate_tmux: Option<String>,
    pub title: Option<String>,
    pub in_shell: bool,
    pub work_out: bool,
}

impl AgentSession {
    pub fn is_remote_control(&self) -> bool {
        self.remote_control_url.is_some()
    }

    /// The `template` of a row listed from a machine's gate.
    pub fn gate_template(host: SessionHost) -> &'static str {
        match host {
            SessionHost::Mac => "mac-gate",
            SessionHost::IMac => "imac",
        }
    }

    pub fn gate_host(&self) -> Option<SessionHost> {
        SessionHost::ALL.into_iter().find(|h| self.template.as_deref() == Some(Self::gate_template(*h)))
    }

    pub fn is_imac(&self) -> bool {
        self.gate_host() == Some(SessionHost::IMac)
    }

    pub fn has_daemon_job(&self) -> bool {
        !self.is_remote_control() && self.gate_host().is_none()
    }

    pub fn display(&self) -> AgentDisplayState {
        AgentDisplayState::derive(
            &self.raw_state,
            self.tempo.as_deref(),
            Some(self.in_flight_tasks),
            &self.detail,
            self.is_alive,
            self.updated_at,
            self.transcript_mtime,
        )
    }

    /// The transcript was written under 30 s before `now`.
    pub fn has_recent_transcript_activity(&self, now: f64) -> bool {
        self.transcript_mtime.is_some_and(|m| now - m < 30.0)
    }

    pub fn is_stale_debris(&self, cutoff: f64) -> bool {
        Self::is_stale_debris_rule(
            &self.raw_state,
            self.is_alive,
            self.is_pinned,
            self.worktree_path.as_deref(),
            self.updated_at.or(self.created_at),
            cutoff,
        )
    }

    /// The reaper's rule over just the fields it needs.
    pub fn is_stale_debris_rule(
        raw_state: &str,
        is_alive: bool,
        is_pinned: bool,
        worktree_path: Option<&str>,
        last: Option<f64>,
        cutoff: f64,
    ) -> bool {
        if is_alive || is_pinned || worktree_path.is_some() {
            return false;
        }
        if AgentDisplayState::is_terminal(raw_state) {
            return false;
        }
        last.is_some_and(|l| l < cutoff)
    }

    /// What the dash groups by: the live state when alive and open; a
    /// terminal state kept; anything else Detached when not open.
    pub fn bucket(&self) -> AgentDisplayState {
        if self.is_alive && self.is_open {
            if let Some(live) = self.live_state() {
                return live;
            }
        }
        let display = self.display();
        match display {
            AgentDisplayState::Completed
            | AgentDisplayState::Failed
            | AgentDisplayState::Stopped
            | AgentDisplayState::Detached => display,
            _ if self.is_open => display,
            _ => AgentDisplayState::Detached,
        }
    }

    /// The state of a live session; Completed or Failed re-derived as if the
    /// state were "active". Nil when dead.
    pub fn live_state(&self) -> Option<AgentDisplayState> {
        if !self.is_alive {
            return None;
        }
        Some(match self.display() {
            AgentDisplayState::Completed | AgentDisplayState::Failed => AgentDisplayState::derive(
                "active",
                self.tempo.as_deref(),
                Some(self.in_flight_tasks),
                &self.detail,
                true,
                self.updated_at,
                self.transcript_mtime,
            ),
            other => other,
        })
    }

    pub fn has_window(&self) -> bool {
        self.attached_tab.is_some()
    }

    /// The session's dot on its Projects line.
    pub fn light(&self, now: f64) -> Light {
        let last_moved = self.updated_at.unwrap_or(DISTANT_PAST).max(self.transcript_mtime.unwrap_or(DISTANT_PAST));
        session_light_of(
            self.live_state() == Some(AgentDisplayState::Working),
            self.in_shell,
            self.work_out,
            self.has_window(),
            last_moved,
            now,
        )
    }

    /// The cwd's last component, "—" when there is none.
    pub fn project_name(&self) -> String {
        let c = trim_spaces(&self.cwd);
        if c.is_empty() {
            return "—".into();
        }
        last_path_component(c)
    }

    pub fn liveness_label(&self) -> &'static str {
        if self.is_alive { "alive" } else { "exited" }
    }
}

/// `SessionLight.holdingAfter`.
pub const HOLDING_AFTER: f64 = 300.0;

/// `SessionLight.of`: running, or holding once its one shell command has run
/// past `HOLDING_AFTER`, or holding with work out; else attention with a tab
/// and no-tab without.
pub fn session_light_of(running: bool, in_shell: bool, work_out: bool, has_window: bool, last_moved: f64, now: f64) -> Light {
    if running && in_shell && now - last_moved > HOLDING_AFTER {
        return Light::Holding;
    }
    if running {
        return Light::Running;
    }
    if work_out {
        return Light::Holding;
    }
    if has_window { Light::Attention } else { Light::NoTab }
}

/// `SessionLight.tabbedFirst`: the items in order, those with no tab last.
pub fn tabbed_first<T: Clone>(items: &[T], light: impl Fn(&T) -> Light) -> Vec<T> {
    let (tabbed, untabbed): (Vec<&T>, Vec<&T>) = items.iter().partition(|i| light(i) != Light::NoTab);
    tabbed.into_iter().chain(untabbed).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn derive(state: &str, tempo: Option<&str>, tasks: Option<i64>, detail: &str, alive: bool) -> AgentDisplayState {
        AgentDisplayState::derive(state, tempo, tasks, detail, alive, None, None)
    }

    // No Swift test pins AgentModels.swift; these cover its rules.

    #[test]
    fn terminal_tokens_win_over_liveness_and_activity() {
        assert_eq!(derive("Done", Some("active"), Some(3), "", true), AgentDisplayState::Completed);
        assert_eq!(derive("errored", None, None, "", true), AgentDisplayState::Failed);
        assert_eq!(derive("canceled", None, None, "", false), AgentDisplayState::Stopped);
        assert_eq!(derive("working", Some("active"), Some(1), "", false), AgentDisplayState::Stopped);
    }

    #[test]
    fn the_never_started_sentinel_is_idle_unless_the_transcript_moved_since() {
        let d = "Ready (— send a prompt to start)";
        assert_eq!(derive("working", Some("active"), None, d, true), AgentDisplayState::Idle);
        let fresh = AgentDisplayState::derive("working", Some("active"), None, d, true, Some(100.0), Some(106.0));
        assert_eq!(fresh, AgentDisplayState::Working);
        let jitter = AgentDisplayState::derive("working", Some("active"), None, d, true, Some(100.0), Some(105.0));
        assert_eq!(jitter, AgentDisplayState::Idle);
    }

    #[test]
    fn waiting_on_the_user_outranks_tempo_and_tasks_outrank_tempo() {
        assert_eq!(derive("blocked", Some("active"), Some(2), "", true), AgentDisplayState::NeedsInput);
        assert_eq!(derive("working", Some("blocked"), None, "", true), AgentDisplayState::NeedsInput);
        assert_eq!(derive("working", Some("idle"), Some(1), "", true), AgentDisplayState::Working);
        assert_eq!(derive("working", Some("idle"), None, "", true), AgentDisplayState::Idle);
        assert_eq!(derive("ready", None, None, "", true), AgentDisplayState::Idle);
        assert_eq!(derive("thinking", Some(""), None, "", true), AgentDisplayState::Working);
        assert_eq!(derive("mystery_token", None, None, "", true), AgentDisplayState::Other("mystery_token".into()));
    }

    #[test]
    fn labels_fold_other_states_and_groups_rank_detached_last() {
        assert_eq!(AgentDisplayState::Other(String::new()).label(), "Unknown");
        assert_eq!(AgentDisplayState::Other("on HOLD".into()).label(), "On Hold");
        assert_eq!(AgentDisplayState::Other("x".into()).group_title(), "Completed");
        assert_eq!(AgentDisplayState::Detached.group_rank(), 4);
        assert_eq!(AgentDisplayState::NeedsInput.group_rank(), 0);
    }

    fn row() -> AgentSession {
        AgentSession { id: "j1".into(), raw_state: "done".into(), is_alive: true, ..Default::default() }
    }

    #[test]
    fn a_live_attached_session_that_reported_done_shows_its_activity() {
        let mut s = row();
        s.is_open = true;
        s.tempo = Some("active".into());
        assert_eq!(s.display(), AgentDisplayState::Completed);
        assert_eq!(s.bucket(), AgentDisplayState::Working);
        s.is_open = false;
        assert_eq!(s.bucket(), AgentDisplayState::Completed);
        s.raw_state = "working".into();
        assert_eq!(s.bucket(), AgentDisplayState::Detached);
        s.is_alive = false;
        assert_eq!(s.live_state(), None);
        assert_eq!(s.bucket(), AgentDisplayState::Stopped);
    }

    #[test]
    fn only_a_dead_unpinned_unfinished_old_row_without_a_worktree_is_debris() {
        let rule = AgentSession::is_stale_debris_rule;
        assert!(rule("blocked", false, false, None, Some(10.0), 20.0));
        assert!(!rule("blocked", true, false, None, Some(10.0), 20.0));
        assert!(!rule("blocked", false, true, None, Some(10.0), 20.0));
        assert!(!rule("blocked", false, false, Some("/w"), Some(10.0), 20.0));
        assert!(!rule("done", false, false, None, Some(10.0), 20.0));
        assert!(!rule("blocked", false, false, None, None, 20.0));
        assert!(!rule("blocked", false, false, None, Some(20.0), 20.0));
        let s = AgentSession { raw_state: "working".into(), created_at: Some(5.0), ..Default::default() };
        assert!(s.is_stale_debris(6.0));
    }

    #[test]
    fn row_facts_follow_the_template_the_url_and_the_cwd() {
        let mut s = row();
        assert!(s.has_daemon_job());
        s.template = Some("imac".into());
        assert_eq!(s.gate_host(), Some(SessionHost::IMac));
        assert!(s.is_imac() && !s.has_daemon_job());
        s.template = Some("mac-gate".into());
        assert_eq!(s.gate_host(), Some(SessionHost::Mac));
        s.template = None;
        s.remote_control_url = Some("https://claude.ai/code/x".into());
        assert!(!s.has_daemon_job());
        assert_eq!(s.project_name(), "—");
        s.cwd = " /Users/x/Projects/loupe ".into();
        assert_eq!(s.project_name(), "loupe");
        s.transcript_mtime = Some(100.0);
        assert!(s.has_recent_transcript_activity(129.0));
        assert!(!s.has_recent_transcript_activity(130.0));
    }

    #[test]
    fn a_running_shell_past_five_minutes_holds_and_work_out_holds() {
        assert_eq!(session_light_of(true, true, false, true, 0.0, 301.0), Light::Holding);
        assert_eq!(session_light_of(true, true, false, true, 0.0, 300.0), Light::Running);
        assert_eq!(session_light_of(false, false, true, false, 0.0, 0.0), Light::Holding);
        assert_eq!(session_light_of(false, false, false, true, 0.0, 0.0), Light::Attention);
        assert_eq!(session_light_of(false, false, false, false, 0.0, 0.0), Light::NoTab);
        let mut s = row();
        s.raw_state = "working".into();
        s.tempo = Some("active".into());
        s.in_shell = true;
        assert_eq!(s.light(1000.0), Light::Holding, "no dates: the distant past");
        s.updated_at = Some(900.0);
        assert_eq!(s.light(1000.0), Light::Running);
        let lights = [Light::NoTab, Light::Running, Light::NoTab, Light::Attention];
        assert_eq!(tabbed_first(&[0, 1, 2, 3], |i| lights[*i].clone()), [1, 3, 0, 2]);
    }
}
