//! The screen cover: an opaque shield over every display while background
//! agents work, the display held awake, and (with Accessibility) input
//! swallowed so a passing keystroke cannot interrupt a running session.
//! Ported from LoupeHUD/Services/ScreenCoverService.swift (adapted there
//! from Lockpaw, Copyright (c) 2025 Erik Nielsen, MIT License).
//!
//! What is here: the service's state machine ([`ScreenCover`]), the event
//! tap callback's decision ([`tap_decision`], with its throttle), the local
//! and global monitors' decisions, the event mask, the timings and the
//! settings. Every effect goes through [`CoverSystem`].
//!
//! The real [`CoverSystem`] is macOS interface code, in `ui/cover.rs`
//! over `platform/cover.rs` (slice V6): it is the `CoverWindow`s (borderless, at
//! `CGShieldingWindowLevel()` or `.statusBar`, all spaces, fade in 0.30 s
//! and out 0.25 s, never `close()`d), the SwiftUI cover view, the
//! `CGEvent.tapCreate` session tap on its own run-loop thread, the NSEvent
//! local and global monitors, the IOPM display-sleep and user-activity
//! assertions, `AXIsProcessTrusted(WithOptions:)`,
//! `CGSessionCopyCurrentDictionary`, `LAContext` and the workspace and
//! distributed notification observers. Each lands on one method here: the
//! observers call [`ScreenCover::screen_parameters_changed`],
//! [`ScreenCover::returned`], [`ScreenCover::will_sleep`] and
//! [`ScreenCover::session_lost`]; the tap thread's notifications call
//! [`ScreenCover::cover_input`] and [`ScreenCover::panic`]; a fired timer
//! calls [`ScreenCover::wake`]; the authentication answer calls
//! [`ScreenCover::evaluated`]. The log lines are in Swift's category, ScreenCover.

use crate::log;
use crate::vault::access::Defaults;

const LOG_CATEGORY: &str = "ScreenCover";

/// The cover's timings, in seconds unless named otherwise.
pub mod timing {
    pub const FADE_IN: f64 = 0.30;
    pub const FADE_OUT: f64 = 0.25;
    /// The tap starts this long after the shield, so the windows are on
    /// screen before input dies.
    pub const TAP_START_DELAY: f64 = 0.05;
    pub const INPUT_THROTTLE: f64 = 0.35;
    pub const SCREEN_CHANGE_DEBOUNCE: f64 = 0.30;
    pub const USER_ACTIVITY_REFRESH: f64 = 30.0;
    pub const ERROR_AUTO_CLEAR: f64 = 5.0;
    pub const ERROR_BEFORE_FORCE_UNCOVER: f64 = 1.5;
    pub const MAX_AUTH_ATTEMPTS: u32 = 3;
    pub const AUTH_COOLDOWN: f64 = 30.0;
    /// The accessibility watchdog's period.
    pub const ACCESSIBILITY_CHECK: f64 = 1.0;
}

pub const MESSAGE_KEY: &str = "coverLockMessage";
pub const REQUIRE_AUTH_KEY: &str = "coverRequireAuth";
pub const DEFAULT_MESSAGE: &str = "Agents are working. Don't turn me off.";

pub const SLEEP_REASON: &str = "LoupeHUD: screen covered — agents running";
pub const ACTIVITY_NAME: &str = "LoupeHUD screen cover";
pub const AUTH_REASON: &str = "Uncover the LoupeHUD screen";
pub const AUTH_CANCEL_TITLE: &str = "Cancel";
pub const AUTH_FALLBACK_TITLE: &str = "Use Password…";
pub const TAP_THREAD_NAME: &str = "com.bbdaniels.loupe.hud.screencover.tap";

/// The message on the cover: the stored one trimmed, or the default.
pub fn lock_message(defaults: &dyn Defaults) -> String {
    let stored = defaults.string(MESSAGE_KEY).unwrap_or_default();
    let trimmed = stored.trim();
    if trimmed.is_empty() { DEFAULT_MESSAGE.to_string() } else { trimmed.to_string() }
}

/// `object(forKey:) as? Bool ?? true`.
pub fn requires_authentication(defaults: &dyn Defaults) -> bool {
    defaults.bool_object(REQUIRE_AUTH_KEY).unwrap_or(true)
}

// MARK: - The event tap

/// `CGEventFlags` (and `NSEvent.ModifierFlags`, the same bits).
pub const MASK_CONTROL: u64 = 1 << 18;
pub const MASK_ALTERNATE: u64 = 1 << 19;
pub const MASK_COMMAND: u64 = 1 << 20;
/// Escape.
pub const ESCAPE_KEY_CODE: i64 = 53;

/// The `CGEventType`s the tap sees, by raw value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapEventType {
    LeftMouseDown = 1,
    LeftMouseUp = 2,
    RightMouseDown = 3,
    RightMouseUp = 4,
    KeyDown = 10,
    KeyUp = 11,
    FlagsChanged = 12,
    ScrollWheel = 22,
    OtherMouseDown = 25,
    OtherMouseUp = 26,
    TapDisabledByTimeout = 0xFFFF_FFFE,
    TapDisabledByUserInput = 0xFFFF_FFFF,
}

/// The tap's `eventsOfInterest`.
pub fn tap_event_mask() -> u64 {
    use TapEventType::*;
    [KeyDown, KeyUp, FlagsChanged, ScrollWheel, LeftMouseDown, LeftMouseUp, RightMouseDown, RightMouseUp, OtherMouseDown, OtherMouseUp]
        .iter()
        .fold(0u64, |m, t| m | (1u64 << (*t as u64)))
}

/// Ctrl, Option and Command all held (other modifiers allowed).
pub fn is_panic_chord(flags: u64) -> bool {
    flags & MASK_CONTROL != 0 && flags & MASK_ALTERNATE != 0 && flags & MASK_COMMAND != 0
}

/// What the tap callback does with one event. Every event is swallowed
/// (the callback returns nil); this is what it does besides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapAction {
    /// macOS disabled the tap: enable it again.
    Reenable,
    /// Post the panic notification to the main queue.
    Panic,
    /// Post the input notification to the main queue.
    Input,
    /// Nothing more.
    Swallow,
}

/// The tap callback's decision. `last_input_post` is the context's
/// throttle, updated when an input notification is posted; `now` is
/// `CFAbsoluteTimeGetCurrent()`. Without a context (`last_input_post` None,
/// Swift's nil refcon) nothing is posted for input, and a disabled tap is
/// not re-enabled.
pub fn tap_decision(kind: TapEventType, key_code: i64, flags: u64, now: f64, last_input_post: Option<&mut f64>) -> TapAction {
    use TapEventType::*;
    if kind == TapDisabledByTimeout || kind == TapDisabledByUserInput {
        return if last_input_post.is_some() { TapAction::Reenable } else { TapAction::Swallow };
    }
    if kind == KeyDown && key_code == ESCAPE_KEY_CODE && is_panic_chord(flags) {
        return TapAction::Panic;
    }
    let wakes = matches!(kind, KeyDown | LeftMouseDown | RightMouseDown | OtherMouseDown | ScrollWheel);
    if wakes {
        if let Some(last) = last_input_post {
            if now - *last >= timing::INPUT_THROTTLE {
                *last = now;
                return TapAction::Input;
            }
        }
    }
    TapAction::Swallow
}

/// An event the local monitor sees (key down, a mouse down or a scroll).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalEvent {
    KeyDown { key_code: i64, flags: u64 },
    MouseDown,
    ScrollWheel,
}

// MARK: - The effects

/// A window level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowLevel {
    /// `CGShieldingWindowLevel()`: over everything, system dialogs too.
    Shield,
    /// `.statusBar`: under the authentication dialog.
    StatusBar,
}

/// What a timer wakes the cover for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverWake {
    /// 50 ms after covering: start the tap if still covered.
    StartTap,
    /// Every 30 s: declare user activity.
    UserActivity,
    /// Every 1 s: the accessibility watchdog.
    AccessibilityCheck,
    /// 1.5 s after an error that ends the cover.
    ForceUncover,
    /// 5 s after an error message: clear it.
    ClearError,
    /// 0.3 s after the screens changed: rebuild the windows.
    RebuildWindows,
}

impl CoverWake {
    /// Whether Swift's timer for this wake runs in the run loop's default
    /// mode only, and so waits while a menu tracks: the activity timer and
    /// the accessibility watchdog are `Timer.scheduledTimer`. The others
    /// are `Task.sleep` on the main actor or `DispatchQueue.main.asyncAfter`,
    /// which the main queue runs in the common modes.
    pub fn default_mode_only(self) -> bool {
        matches!(self, CoverWake::UserActivity | CoverWake::AccessibilityCheck)
    }
}

pub type TimerId = u64;

pub trait CoverSystem {
    /// `AXIsProcessTrustedWithOptions`, asking macOS to show its grant
    /// dialog when `prompt`.
    fn check_accessibility(&mut self, prompt: bool) -> bool;
    /// `AXIsProcessTrusted()`.
    fn is_trusted(&self) -> bool;
    fn screen_count(&self) -> usize;
    /// One window per screen at `level`, faded in; how many were built.
    fn build_windows(&mut self, level: WindowLevel) -> usize;
    /// Orders the windows out, faded when `animated`, and shows the cursor.
    fn dismiss_windows(&mut self, animated: bool);
    fn set_window_level(&mut self, level: WindowLevel);
    /// Activates the app, makes the first window key and hides the cursor
    /// until the mouse moves.
    fn conceal_cursor(&mut self);
    /// `CGEvent.tapCreate` and its run-loop thread; false when the tap could
    /// not be created.
    fn start_tap(&mut self) -> bool;
    /// Disables the tap and cancels its thread.
    fn stop_tap(&mut self);
    fn install_local_monitor(&mut self);
    fn remove_local_monitor(&mut self);
    fn install_panic_monitor(&mut self);
    fn remove_panic_monitor(&mut self);
    /// The screen, workspace and distributed notification observers.
    fn install_observers(&mut self);
    fn remove_observers(&mut self);
    /// The no-display-sleep assertion (a no-op while one is held).
    fn prevent_sleep(&mut self, reason: &str);
    /// Releases it (a no-op while none is held).
    fn release_sleep(&mut self);
    fn declare_user_activity(&mut self);
    /// `agents.start()`.
    fn start_agents(&mut self);
    fn schedule(&mut self, after: f64, repeats: bool, wake: CoverWake) -> TimerId;
    fn cancel(&mut self, timer: TimerId);
    /// `CGSSessionScreenIsLocked` in the current session.
    fn screen_is_locked(&self) -> bool;
    /// A fresh `LAContext`'s `canEvaluatePolicy(.deviceOwnerAuthentication)`;
    /// Err with the description when no credential is available.
    fn can_evaluate(&mut self, context: u64) -> Result<(), String>;
    /// Evaluates it off the main thread with `reason`; the answer comes
    /// through [`ScreenCover::evaluated`].
    fn begin_evaluation(&mut self, context: u64, reason: &str);
    fn invalidate_context(&mut self, context: u64);
    /// `Date()`, in seconds.
    fn now(&self) -> f64;
}

/// The cover's state.
pub struct ScreenCover {
    pub is_covered: bool,
    pub is_authenticating: bool,
    pub input_blocked: bool,
    pub last_error: Option<String>,

    has_windows: bool,
    tap_running: bool,
    wants_input_blocking: bool,

    activity_timer: Option<TimerId>,
    accessibility_timer: Option<TimerId>,
    error_clear: Option<TimerId>,
    screen_change: Option<TimerId>,

    auth_in_progress: bool,
    active_context: Option<u64>,
    next_context: u64,
    fail_count: u32,
    last_fail_at: Option<f64>,
}

impl Default for ScreenCover {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenCover {
    pub fn new() -> Self {
        Self {
            is_covered: false,
            is_authenticating: false,
            input_blocked: false,
            last_error: None,
            has_windows: false,
            tap_running: false,
            wants_input_blocking: false,
            activity_timer: None,
            accessibility_timer: None,
            error_clear: None,
            screen_change: None,
            auth_in_progress: false,
            active_context: None,
            next_context: 0,
            fail_count: 0,
            last_fail_at: None,
        }
    }

    pub fn toggle(&mut self, sys: &mut dyn CoverSystem, defaults: &dyn Defaults) {
        if self.is_covered {
            self.request_uncover(sys, defaults);
        } else {
            self.cover(sys);
        }
    }

    pub fn cover(&mut self, sys: &mut dyn CoverSystem) {
        if self.is_covered {
            return;
        }
        // Without Accessibility the tap would be dead, so the cover shows
        // degraded (visible, input passes through).
        let trusted = sys.check_accessibility(false);
        if !trusted {
            sys.check_accessibility(true);
            log::warning(LOG_CATEGORY, "Accessibility not granted — covering without input blocking");
        }
        if sys.screen_count() == 0 {
            log::error(LOG_CATEGORY, "No screens — refusing to cover");
            return;
        }
        self.fail_count = 0;
        self.last_fail_at = None;
        self.last_error = None;
        sys.start_agents();
        sys.prevent_sleep(SLEEP_REASON);
        self.start_activity_timer(sys);

        self.build_windows(sys);
        if !self.has_windows {
            self.stop_activity_timer(sys);
            sys.release_sleep();
            log::error(LOG_CATEGORY, "Failed to build cover windows — rolled back");
            return;
        }

        self.is_covered = true;
        sys.install_observers();
        sys.install_local_monitor();
        sys.install_panic_monitor();
        sys.conceal_cursor();

        self.wants_input_blocking = trusted;
        if !trusted {
            return;
        }
        // Shield first, tap second.
        sys.schedule(timing::TAP_START_DELAY, false, CoverWake::StartTap);
        self.start_accessibility_monitoring(sys);
    }

    pub fn request_uncover(&mut self, sys: &mut dyn CoverSystem, defaults: &dyn Defaults) {
        if !self.is_covered {
            return;
        }
        if requires_authentication(defaults) {
            self.request_authenticated_uncover(sys);
        } else {
            self.uncover(sys, true);
        }
    }

    pub fn uncover(&mut self, sys: &mut dyn CoverSystem, animated: bool) {
        if !self.is_covered && !self.has_windows {
            return;
        }
        self.stop_accessibility_monitoring(sys);
        self.stop_input_blocking(sys);
        sys.remove_local_monitor();
        sys.remove_panic_monitor();
        sys.remove_observers();
        if let Some(t) = self.screen_change.take() {
            sys.cancel(t);
        }
        if let Some(t) = self.error_clear.take() {
            sys.cancel(t);
        }
        if let Some(c) = self.active_context.take() {
            sys.invalidate_context(c);
        }
        self.auth_in_progress = false;
        self.is_authenticating = false;
        self.wants_input_blocking = false;
        self.last_error = None;
        self.is_covered = false;
        self.dismiss_windows(sys, animated);
        self.stop_activity_timer(sys);
        sys.release_sleep();
    }

    /// Unconditional teardown, without animation.
    pub fn force_uncover(&mut self, sys: &mut dyn CoverSystem) {
        self.uncover(sys, false);
    }

    // MARK: Windows

    fn build_windows(&mut self, sys: &mut dyn CoverSystem) {
        // A rebuild while the authentication dialog is up must not put a new
        // shield over it.
        let level = if self.auth_in_progress { WindowLevel::StatusBar } else { WindowLevel::Shield };
        if sys.build_windows(level) > 0 {
            self.has_windows = true;
        }
    }

    fn dismiss_windows(&mut self, sys: &mut dyn CoverSystem, animated: bool) {
        self.has_windows = false;
        sys.dismiss_windows(animated);
    }

    fn rebuild_windows(&mut self, sys: &mut dyn CoverSystem) {
        if !self.is_covered {
            return;
        }
        self.dismiss_windows(sys, false);
        self.build_windows(sys);
        // Taking key status would pull the keyboard from the dialog.
        if !self.auth_in_progress {
            sys.conceal_cursor();
        }
    }

    // MARK: Input blocking

    fn start_input_blocking(&mut self, sys: &mut dyn CoverSystem) {
        if self.tap_running {
            return;
        }
        // The tap creates without Accessibility and is dead, so trust is the
        // gate.
        if !sys.is_trusted() {
            self.input_blocked = false;
            return;
        }
        if !sys.start_tap() {
            // Trusted but the tap would not create: show why and get out.
            self.input_blocked = false;
            self.last_error = Some("Input blocking failed".into());
            sys.schedule(timing::ERROR_BEFORE_FORCE_UNCOVER, false, CoverWake::ForceUncover);
            return;
        }
        self.tap_running = true;
        self.input_blocked = true;
    }

    fn stop_input_blocking(&mut self, sys: &mut dyn CoverSystem) {
        // Swift disables a tap it has and cancels the thread either way.
        sys.stop_tap();
        self.tap_running = false;
        self.input_blocked = false;
    }

    fn cycle_input_blocking(&mut self, sys: &mut dyn CoverSystem) {
        if !self.is_covered || !self.wants_input_blocking || self.auth_in_progress {
            return;
        }
        self.stop_input_blocking(sys);
        self.start_input_blocking(sys);
        sys.set_window_level(WindowLevel::Shield);
    }

    /// The local monitor: the second route to the unlock flow, which only
    /// fires while the tap is absent. True when the event is consumed.
    pub fn local_event(&mut self, sys: &mut dyn CoverSystem, defaults: &dyn Defaults, event: LocalEvent) -> bool {
        let (is_escape, is_panic) = match event {
            LocalEvent::KeyDown { key_code, flags } => {
                let esc = key_code == ESCAPE_KEY_CODE;
                (esc, esc && is_panic_chord(flags))
            }
            _ => (false, false),
        };
        if !self.is_covered {
            return false;
        }
        if is_panic {
            log::critical(LOG_CATEGORY, "Cover panic chord (local monitor), force uncovering");
            self.force_uncover(sys);
            return true;
        }
        if self.auth_in_progress {
            // Escape with no dialog in front to take it means the dialog is
            // lost: give the cover back its unlock path.
            if !is_escape {
                return false;
            }
            self.abandon_authentication(sys, "Cancelled. Press any key to try again");
            return true;
        }
        self.cover_input(sys, defaults);
        true
    }

    /// The global monitor: the panic chord while another process (the
    /// dialog) has the keyboard.
    pub fn global_key_down(&mut self, sys: &mut dyn CoverSystem, key_code: i64, flags: u64) {
        if key_code == ESCAPE_KEY_CODE && is_panic_chord(flags) {
            log::critical(LOG_CATEGORY, "Cover panic chord (global monitor), force uncovering");
            self.force_uncover(sys);
        }
    }

    /// The tap's panic notification. The observer lives for the life of the
    /// service, so it always works.
    pub fn panic(&mut self, sys: &mut dyn CoverSystem) {
        log::critical(LOG_CATEGORY, "Cover panic chord — force uncovering");
        self.force_uncover(sys);
    }

    // MARK: Unlock

    /// The tap's input notification, or a local event.
    pub fn cover_input(&mut self, sys: &mut dyn CoverSystem, defaults: &dyn Defaults) {
        if !self.is_covered || self.auth_in_progress {
            return;
        }
        if requires_authentication(defaults) {
            self.request_authenticated_uncover(sys);
        } else {
            self.uncover(sys, true);
        }
    }

    fn request_authenticated_uncover(&mut self, sys: &mut dyn CoverSystem) {
        if !self.is_covered || self.auth_in_progress {
            return;
        }
        if self.fail_count >= timing::MAX_AUTH_ATTEMPTS {
            if let Some(last) = self.last_fail_at {
                if sys.now() - last < timing::AUTH_COOLDOWN {
                    // `Int(...)` truncates toward zero.
                    let remaining = (timing::AUTH_COOLDOWN - (sys.now() - last)) as i64;
                    self.last_error = Some(format!("Too many attempts. Wait {remaining}s."));
                    self.schedule_error_clear(sys);
                    return;
                }
            }
        }
        // Behind the macOS lock screen the dialog cannot be shown.
        if sys.screen_is_locked() {
            return;
        }
        self.next_context += 1;
        let context = self.next_context;
        if sys.can_evaluate(context).is_err() {
            // No credential at all: requiring one would trap the user.
            self.force_uncover(sys);
            return;
        }
        self.auth_in_progress = true;
        self.is_authenticating = true;
        self.last_error = None;
        self.active_context = Some(context);
        sys.set_window_level(WindowLevel::StatusBar);
        self.stop_input_blocking(sys);
        sys.begin_evaluation(context, AUTH_REASON);
    }

    /// The answer for the authentication asked under `context`. An answer
    /// for a request that was abandoned or replaced is dropped.
    pub fn evaluated(&mut self, sys: &mut dyn CoverSystem, context: u64, granted: bool) {
        if self.active_context != Some(context) {
            return;
        }
        self.active_context = None;
        if !self.is_covered || !self.auth_in_progress {
            self.auth_in_progress = false;
            self.is_authenticating = false;
            return;
        }
        if granted {
            self.uncover(sys, true);
        } else {
            self.handle_auth_failure(sys);
        }
    }

    /// Drops a pending authentication without counting it as a failure.
    fn abandon_authentication(&mut self, sys: &mut dyn CoverSystem, message: &str) {
        if !self.is_covered || !self.auth_in_progress {
            return;
        }
        log::error(LOG_CATEGORY, &format!("Authentication abandoned: {message}"));
        if let Some(c) = self.active_context.take() {
            sys.invalidate_context(c);
        }
        self.auth_in_progress = false;
        self.is_authenticating = false;
        self.last_error = Some(message.to_string());
        sys.set_window_level(WindowLevel::Shield);
        if self.wants_input_blocking {
            self.start_input_blocking(sys);
        }
        self.schedule_error_clear(sys);
    }

    fn handle_auth_failure(&mut self, sys: &mut dyn CoverSystem) {
        self.fail_count += 1;
        self.last_fail_at = Some(sys.now());
        self.last_error = Some(if self.fail_count >= timing::MAX_AUTH_ATTEMPTS {
            format!("Too many attempts. Wait {} seconds.", timing::AUTH_COOLDOWN as i64)
        } else {
            "Try again".into()
        });
        self.auth_in_progress = false;
        self.is_authenticating = false;
        sys.set_window_level(WindowLevel::Shield);
        if self.wants_input_blocking {
            self.start_input_blocking(sys);
        }
        self.schedule_error_clear(sys);
    }

    fn schedule_error_clear(&mut self, sys: &mut dyn CoverSystem) {
        if let Some(t) = self.error_clear.take() {
            sys.cancel(t);
        }
        self.error_clear = Some(sys.schedule(timing::ERROR_AUTO_CLEAR, false, CoverWake::ClearError));
    }

    // MARK: Keep awake and the watchdog

    fn start_activity_timer(&mut self, sys: &mut dyn CoverSystem) {
        self.stop_activity_timer(sys);
        sys.declare_user_activity();
        self.activity_timer = Some(sys.schedule(timing::USER_ACTIVITY_REFRESH, true, CoverWake::UserActivity));
    }

    fn stop_activity_timer(&mut self, sys: &mut dyn CoverSystem) {
        if let Some(t) = self.activity_timer.take() {
            sys.cancel(t);
        }
    }

    fn start_accessibility_monitoring(&mut self, sys: &mut dyn CoverSystem) {
        if let Some(t) = self.accessibility_timer.take() {
            sys.cancel(t);
        }
        self.accessibility_timer = Some(sys.schedule(timing::ACCESSIBILITY_CHECK, true, CoverWake::AccessibilityCheck));
    }

    fn stop_accessibility_monitoring(&mut self, sys: &mut dyn CoverSystem) {
        if let Some(t) = self.accessibility_timer.take() {
            sys.cancel(t);
        }
    }

    /// A timer fired.
    pub fn wake(&mut self, sys: &mut dyn CoverSystem, wake: CoverWake) {
        match wake {
            CoverWake::StartTap => {
                if self.is_covered {
                    self.start_input_blocking(sys);
                }
            }
            CoverWake::UserActivity => sys.declare_user_activity(),
            CoverWake::AccessibilityCheck => {
                // Revoking Accessibility mid-cover would otherwise leave an
                // unblockable shield over every display.
                if !self.is_covered || !self.wants_input_blocking || sys.is_trusted() {
                    return;
                }
                log::critical(LOG_CATEGORY, "Accessibility revoked while covered — force uncovering");
                self.last_error = Some("Accessibility permission revoked".into());
                self.stop_accessibility_monitoring(sys);
                sys.schedule(timing::ERROR_BEFORE_FORCE_UNCOVER, false, CoverWake::ForceUncover);
            }
            CoverWake::ForceUncover => self.force_uncover(sys),
            CoverWake::ClearError => {
                self.error_clear = None;
                self.last_error = None;
            }
            CoverWake::RebuildWindows => {
                self.screen_change = None;
                self.rebuild_windows(sys);
            }
        }
    }

    // MARK: Observers

    /// `didChangeScreenParametersNotification`: rebuild after a debounce.
    pub fn screen_parameters_changed(&mut self, sys: &mut dyn CoverSystem) {
        if let Some(t) = self.screen_change.take() {
            sys.cancel(t);
        }
        self.screen_change = Some(sys.schedule(timing::SCREEN_CHANGE_DEBOUNCE, false, CoverWake::RebuildWindows));
    }

    /// The screens woke, the session became active or the screen was
    /// unlocked. A dialog asked for before that moment may never have been
    /// shown, so a pending authentication is dropped.
    pub fn returned(&mut self, sys: &mut dyn CoverSystem) {
        if self.auth_in_progress {
            self.abandon_authentication(sys, "Interrupted. Press any key to try again");
        } else {
            self.cycle_input_blocking(sys);
        }
    }

    /// The screen locked or the session resigned.
    pub fn session_lost(&mut self, sys: &mut dyn CoverSystem) {
        self.abandon_authentication(sys, "Interrupted. Press any key to try again");
    }

    /// A sleeping machine runs no agents, and a cover kept up declares user
    /// activity that wakes a closed MacBook again and again.
    pub fn will_sleep(&mut self, sys: &mut dyn CoverSystem) {
        log::notice(LOG_CATEGORY, "System going to sleep, uncovering");
        self.force_uncover(sys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::access::MemoryDefaults;

    #[derive(Default)]
    struct Mac {
        trusted: bool,
        prompted: u32,
        screens: usize,
        windows: usize,
        level: Option<WindowLevel>,
        tap: bool,
        tap_fails: bool,
        sleep_held: bool,
        activity: u32,
        agents_started: u32,
        monitors: bool,
        observers: bool,
        timers: Vec<(TimerId, f64, bool, CoverWake, bool)>,
        locked: bool,
        no_credential: bool,
        evaluating: Vec<u64>,
        invalidated: Vec<u64>,
        now: f64,
        dismissed_animated: Vec<bool>,
    }

    impl Mac {
        fn trusted() -> Self {
            Self { trusted: true, screens: 2, now: 1000.0, ..Self::default() }
        }
        fn live(&self, wake: CoverWake) -> Vec<f64> {
            self.timers.iter().filter(|t| t.3 == wake && !t.4).map(|t| t.1).collect()
        }
        /// Fires the oldest live one-shot timer for `wake`.
        fn fire(&mut self, cover: &mut ScreenCover, wake: CoverWake) {
            let i = self.timers.iter().position(|t| t.3 == wake && !t.4).expect("a live timer");
            if !self.timers[i].2 {
                self.timers[i].4 = true;
            }
            cover.wake(self, wake);
        }
    }

    impl CoverSystem for Mac {
        fn check_accessibility(&mut self, prompt: bool) -> bool {
            if prompt {
                self.prompted += 1;
            }
            self.trusted
        }
        fn is_trusted(&self) -> bool {
            self.trusted
        }
        fn screen_count(&self) -> usize {
            self.screens
        }
        fn build_windows(&mut self, level: WindowLevel) -> usize {
            self.windows = self.screens;
            self.level = Some(level);
            self.screens
        }
        fn dismiss_windows(&mut self, animated: bool) {
            self.windows = 0;
            self.dismissed_animated.push(animated);
        }
        fn set_window_level(&mut self, level: WindowLevel) {
            self.level = Some(level);
        }
        fn conceal_cursor(&mut self) {}
        fn start_tap(&mut self) -> bool {
            if self.tap_fails {
                return false;
            }
            self.tap = true;
            true
        }
        fn stop_tap(&mut self) {
            self.tap = false;
        }
        fn install_local_monitor(&mut self) {
            self.monitors = true;
        }
        fn remove_local_monitor(&mut self) {
            self.monitors = false;
        }
        fn install_panic_monitor(&mut self) {}
        fn remove_panic_monitor(&mut self) {}
        fn install_observers(&mut self) {
            self.observers = true;
        }
        fn remove_observers(&mut self) {
            self.observers = false;
        }
        fn prevent_sleep(&mut self, reason: &str) {
            assert_eq!(reason, SLEEP_REASON);
            self.sleep_held = true;
        }
        fn release_sleep(&mut self) {
            self.sleep_held = false;
        }
        fn declare_user_activity(&mut self) {
            self.activity += 1;
        }
        fn start_agents(&mut self) {
            self.agents_started += 1;
        }
        fn schedule(&mut self, after: f64, repeats: bool, wake: CoverWake) -> TimerId {
            let id = self.timers.len() as TimerId;
            self.timers.push((id, after, repeats, wake, false));
            id
        }
        fn cancel(&mut self, timer: TimerId) {
            self.timers[timer as usize].4 = true;
        }
        fn screen_is_locked(&self) -> bool {
            self.locked
        }
        fn can_evaluate(&mut self, _context: u64) -> Result<(), String> {
            if self.no_credential { Err("No identities are enrolled.".into()) } else { Ok(()) }
        }
        fn begin_evaluation(&mut self, context: u64, reason: &str) {
            assert_eq!(reason, AUTH_REASON);
            self.evaluating.push(context);
        }
        fn invalidate_context(&mut self, context: u64) {
            self.invalidated.push(context);
        }
        fn now(&self) -> f64 {
            self.now
        }
    }

    fn covered(mac: &mut Mac) -> ScreenCover {
        let mut c = ScreenCover::new();
        c.cover(mac);
        mac.fire(&mut c, CoverWake::StartTap);
        c
    }

    #[test]
    fn the_settings_default_to_the_message_and_to_authentication() {
        let mut d = MemoryDefaults::default();
        assert_eq!(lock_message(&d), "Agents are working. Don't turn me off.");
        assert!(requires_authentication(&d));
        d.set_string(MESSAGE_KEY, "  \n ");
        assert_eq!(lock_message(&d), DEFAULT_MESSAGE);
        d.set_string(MESSAGE_KEY, "  Back at three\n");
        assert_eq!(lock_message(&d), "Back at three");
        d.set_bool(REQUIRE_AUTH_KEY, false);
        assert!(!requires_authentication(&d));
    }

    #[test]
    fn the_tap_watches_keys_flags_clicks_and_scrolls() {
        let want = (1 << 10) | (1 << 11) | (1 << 12) | (1 << 22) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 25) | (1 << 26);
        assert_eq!(tap_event_mask(), want);
    }

    #[test]
    fn the_tap_posts_the_panic_chord_and_throttles_input() {
        use TapEventType::*;
        let chord = MASK_CONTROL | MASK_ALTERNATE | MASK_COMMAND;
        let mut last = 0.0;
        assert_eq!(tap_decision(KeyDown, 53, chord | (1 << 17), 100.0, Some(&mut last)), TapAction::Panic);
        assert_eq!(last, 0.0, "the chord is not input");
        assert_eq!(tap_decision(KeyDown, 53, MASK_CONTROL | MASK_COMMAND, 100.0, Some(&mut last)), TapAction::Input);
        assert_eq!(tap_decision(LeftMouseDown, 0, 0, 100.3, Some(&mut last)), TapAction::Swallow, "within 0.35 s");
        assert_eq!(tap_decision(ScrollWheel, 0, 0, 100.4, Some(&mut last)), TapAction::Input);
        assert_eq!(tap_decision(KeyUp, 0, 0, 200.0, Some(&mut last)), TapAction::Swallow, "a key up does not wake");
        assert_eq!(tap_decision(FlagsChanged, 0, 0, 300.0, Some(&mut last)), TapAction::Swallow);
        assert_eq!(tap_decision(TapDisabledByTimeout, 0, 0, 0.0, Some(&mut last)), TapAction::Reenable);
        assert_eq!(tap_decision(TapDisabledByUserInput, 0, 0, 0.0, None), TapAction::Swallow);
        assert_eq!(tap_decision(KeyDown, 0, 0, 999.0, None), TapAction::Swallow, "no context, nothing posted");
    }

    #[test]
    fn covering_shields_first_and_starts_the_tap_fifty_milliseconds_later() {
        let mut mac = Mac::trusted();
        let mut c = ScreenCover::new();
        c.cover(&mut mac);
        assert!(c.is_covered);
        assert_eq!(mac.windows, 2);
        assert_eq!(mac.level, Some(WindowLevel::Shield));
        assert!(mac.sleep_held);
        assert_eq!(mac.activity, 1);
        assert_eq!(mac.agents_started, 1);
        assert!(!mac.tap, "not yet");
        assert_eq!(mac.live(CoverWake::StartTap), vec![0.05]);
        assert_eq!(mac.live(CoverWake::UserActivity), vec![30.0]);
        assert_eq!(mac.live(CoverWake::AccessibilityCheck), vec![1.0]);
        mac.fire(&mut c, CoverWake::StartTap);
        assert!(mac.tap);
        assert!(c.input_blocked);
    }

    #[test]
    fn without_accessibility_the_cover_shows_but_blocks_nothing() {
        let mut mac = Mac { screens: 1, ..Mac::default() };
        let mut c = ScreenCover::new();
        c.cover(&mut mac);
        assert!(c.is_covered);
        assert_eq!(mac.prompted, 1);
        assert!(mac.live(CoverWake::StartTap).is_empty());
        assert!(mac.live(CoverWake::AccessibilityCheck).is_empty());
        assert!(!c.input_blocked);
    }

    #[test]
    fn with_no_screens_nothing_is_covered() {
        let mut mac = Mac { trusted: true, ..Mac::default() };
        let mut c = ScreenCover::new();
        c.cover(&mut mac);
        assert!(!c.is_covered);
        assert!(!mac.sleep_held);
        assert_eq!(mac.agents_started, 0);
    }

    #[test]
    fn without_authentication_any_input_uncovers() {
        let mut mac = Mac::trusted();
        let mut d = MemoryDefaults::default();
        d.set_bool(REQUIRE_AUTH_KEY, false);
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &d);
        assert!(!c.is_covered);
        assert!(!mac.tap);
        assert!(!mac.sleep_held);
        assert_eq!(mac.dismissed_animated, vec![true]);
        assert!(mac.live(CoverWake::UserActivity).is_empty());
        assert!(mac.live(CoverWake::AccessibilityCheck).is_empty());
    }

    #[test]
    fn authentication_lowers_the_shield_stops_the_tap_and_a_grant_uncovers() {
        let mut mac = Mac::trusted();
        let d = MemoryDefaults::default();
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &d);
        assert!(c.is_authenticating);
        assert_eq!(mac.level, Some(WindowLevel::StatusBar));
        assert!(!mac.tap);
        assert_eq!(mac.evaluating, vec![1]);
        c.cover_input(&mut mac, &d);
        assert_eq!(mac.evaluating.len(), 1, "one dialog at a time");
        c.evaluated(&mut mac, 1, true);
        assert!(!c.is_covered);
    }

    #[test]
    fn three_failures_start_a_thirty_second_cooldown() {
        let mut mac = Mac::trusted();
        let d = MemoryDefaults::default();
        let mut c = covered(&mut mac);
        for (i, want) in ["Try again", "Try again", "Too many attempts. Wait 30 seconds."].iter().enumerate() {
            c.cover_input(&mut mac, &d);
            c.evaluated(&mut mac, i as u64 + 1, false);
            assert_eq!(c.last_error.as_deref(), Some(*want));
            assert_eq!(mac.level, Some(WindowLevel::Shield));
            assert!(mac.tap, "the tap is back");
        }
        mac.now += 10.5;
        c.cover_input(&mut mac, &d);
        assert_eq!(c.last_error.as_deref(), Some("Too many attempts. Wait 19s."));
        assert_eq!(mac.evaluating.len(), 3);
        mac.fire(&mut c, CoverWake::ClearError);
        assert_eq!(c.last_error, None);
        mac.now += 20.0;
        c.cover_input(&mut mac, &d);
        assert_eq!(mac.evaluating.len(), 4, "after the cooldown it asks again");
    }

    #[test]
    fn no_credential_at_all_uncovers_rather_than_trapping() {
        let mut mac = Mac::trusted();
        mac.no_credential = true;
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &MemoryDefaults::default());
        assert!(!c.is_covered);
        assert_eq!(mac.dismissed_animated, vec![false]);
    }

    #[test]
    fn behind_the_lock_screen_nothing_is_asked() {
        let mut mac = Mac::trusted();
        mac.locked = true;
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &MemoryDefaults::default());
        assert!(c.is_covered);
        assert!(mac.evaluating.is_empty());
    }

    #[test]
    fn a_return_drops_a_pending_dialog_and_a_late_answer_is_ignored() {
        let mut mac = Mac::trusted();
        let d = MemoryDefaults::default();
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &d);
        c.returned(&mut mac);
        assert!(!c.is_authenticating);
        assert_eq!(c.last_error.as_deref(), Some("Interrupted. Press any key to try again"));
        assert_eq!(mac.invalidated, vec![1]);
        assert!(mac.tap);
        c.evaluated(&mut mac, 1, true);
        assert!(c.is_covered, "the abandoned answer does nothing");
    }

    #[test]
    fn escape_reaching_the_cover_during_authentication_cancels_it() {
        let mut mac = Mac::trusted();
        let d = MemoryDefaults::default();
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &d);
        assert!(!c.local_event(&mut mac, &d, LocalEvent::MouseDown), "a click goes to the dialog");
        assert!(c.local_event(&mut mac, &d, LocalEvent::KeyDown { key_code: 53, flags: 0 }));
        assert_eq!(c.last_error.as_deref(), Some("Cancelled. Press any key to try again"));
        assert!(c.local_event(&mut mac, &d, LocalEvent::ScrollWheel), "back to press any key");
        assert!(c.is_authenticating);
    }

    #[test]
    fn the_panic_chord_always_uncovers() {
        let chord = MASK_CONTROL | MASK_ALTERNATE | MASK_COMMAND;
        let mut mac = Mac::trusted();
        let d = MemoryDefaults::default();
        let mut c = covered(&mut mac);
        c.cover_input(&mut mac, &d);
        c.global_key_down(&mut mac, 53, chord);
        assert!(!c.is_covered);

        let mut c = covered(&mut mac);
        assert!(c.local_event(&mut mac, &d, LocalEvent::KeyDown { key_code: 53, flags: chord }));
        assert!(!c.is_covered);
        assert!(!c.local_event(&mut mac, &d, LocalEvent::MouseDown), "not covered: passes through");

        let mut c = covered(&mut mac);
        c.panic(&mut mac);
        assert!(!c.is_covered);
    }

    #[test]
    fn revoked_accessibility_says_so_then_uncovers() {
        let mut mac = Mac::trusted();
        let mut c = covered(&mut mac);
        mac.fire(&mut c, CoverWake::AccessibilityCheck);
        assert!(c.last_error.is_none(), "still trusted");
        mac.trusted = false;
        mac.fire(&mut c, CoverWake::AccessibilityCheck);
        assert_eq!(c.last_error.as_deref(), Some("Accessibility permission revoked"));
        assert!(mac.live(CoverWake::AccessibilityCheck).is_empty());
        assert_eq!(mac.live(CoverWake::ForceUncover), vec![1.5]);
        mac.fire(&mut c, CoverWake::ForceUncover);
        assert!(!c.is_covered);
    }

    #[test]
    fn a_tap_that_will_not_create_says_so_then_uncovers() {
        let mut mac = Mac::trusted();
        mac.tap_fails = true;
        let mut c = covered(&mut mac);
        assert_eq!(c.last_error.as_deref(), Some("Input blocking failed"));
        assert!(!c.input_blocked);
        mac.fire(&mut c, CoverWake::ForceUncover);
        assert!(!c.is_covered);
    }

    #[test]
    fn screen_changes_rebuild_once_after_the_debounce_under_a_dialog() {
        let mut mac = Mac::trusted();
        let mut c = covered(&mut mac);
        c.screen_parameters_changed(&mut mac);
        c.screen_parameters_changed(&mut mac);
        assert_eq!(mac.live(CoverWake::RebuildWindows), vec![0.3]);
        c.cover_input(&mut mac, &MemoryDefaults::default());
        mac.screens = 3;
        mac.fire(&mut c, CoverWake::RebuildWindows);
        assert_eq!(mac.windows, 3);
        assert_eq!(mac.level, Some(WindowLevel::StatusBar), "no new shield over the dialog");
    }

    #[test]
    fn sleep_uncovers_and_the_activity_timer_keeps_the_display_awake() {
        let mut mac = Mac::trusted();
        let mut c = covered(&mut mac);
        mac.fire(&mut c, CoverWake::UserActivity);
        mac.fire(&mut c, CoverWake::UserActivity);
        assert_eq!(mac.activity, 3);
        c.will_sleep(&mut mac);
        assert!(!c.is_covered);
        assert!(!mac.sleep_held);
        assert!(!mac.observers);
        assert!(!mac.monitors);
    }

    #[test]
    fn only_the_activity_timer_and_the_watchdog_wait_out_menu_tracking() {
        assert!(CoverWake::UserActivity.default_mode_only());
        assert!(CoverWake::AccessibilityCheck.default_mode_only());
        for wake in [CoverWake::StartTap, CoverWake::ForceUncover, CoverWake::ClearError, CoverWake::RebuildWindows] {
            assert!(!wake.default_mode_only(), "{wake:?} rides the main queue");
        }
    }
}
