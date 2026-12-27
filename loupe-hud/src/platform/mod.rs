//! The real macOS side of the service traits the slices left to the
//! platform: each file here implements one or more traits of the slice
//! modules with AppKit, Foundation, WebKit or a C framework, so the slice
//! code runs unchanged against the system. Compiled only on macOS.
//!
//! What each file replaces in Swift:
//! - [`main_thread`]: `DispatchQueue.main.sync`, `.async` and
//!   `.asyncAfter`, and the menu bar's [`MainQueue`](crate::system::menu_bar_hiding::MainQueue).
//! - [`dates`]: `DateFormatter` and `RelativeDateTimeFormatter` in the
//!   user's locale, for [`crate::dates`] (slice D1).
//! - [`defaults`]: `UserDefaults` (standard or a suite) for both
//!   `Defaults` traits.
//! - [`foundation_error`]: `localizedDescription` of a failed file write.
//! - [`logger`]: `os.Logger`.
//! - [`accessibility`]: `AXIsProcessTrusted`, the prompt, the AXValue
//!   round trip and the focused window (`WindowMover.swift`), the
//!   permission report's check, and the front window's title
//!   (`AskBoxWatch.swift`).
//! - [`workspace`]: `NSWorkspace` and `NSAlert` for the terminal slice,
//!   and the front app (the ask box's, and the Launcher's snap system's).
//! - [`carbon`]: `HotKeyCenter`'s Carbon calls.
//! - [`key_monitors`]: `HotkeyService`'s two NSEvent keyDown monitors.
//! - [`timers`]: the menu bar's NSTimers.
//! - [`menu_bar`]: MenuBarClientCore's assessment mode classes, resolved
//!   at run time, for the menu bar restrictor (slice D1).
//! - [`vault_watch`]: `VaultProjectService`'s FSEvents stream and its 60 s
//!   fallback timer.
//! - [`launcher`]: the Launcher's app index sources (the Spotlight query,
//!   the running apps and their launch and quit notifications, Finder's
//!   display names) and its snap system (`AppIndex.swift`, `Snapper.swift`).
//!   It uses only launcher types and the stateless helpers, and only the
//!   `loupe-launcher` binary runs it; the frecency store's `Defaults` is
//!   [`defaults`].
//! - [`cover`]: the screen cover's sleep assertion, screen lock read,
//!   shield level, event tap and its thread, `LAContext`, NSEvent monitors
//!   and notification observers (slices S7 and V6).
//! - [`claude_web`]: the hidden claude.ai web view.
//! - [`launch`]: the header's launch path (`launchClaudeSession`'s ssh,
//!   WezTerm tab, pre-trust and failure alert), slice V3.
//! - [`usage`]: `UsageService`'s 5 minute poll and the secrets vault on
//!   the security tool, for the header's usage meter (slice V3).
//! - [`projects`]: the Projects tab's open, stop, reap and launch effects
//!   (slice V4).
//! - [`selftest`]: `--selftest-platform`, loupe-hud's checks that are safe
//!   to run without a window, a setting change or a prompt.
//! - [`checks`]: the run loop pump and the report lines both programs'
//!   selftests print.

pub mod accessibility;
pub mod carbon;
pub mod checks;
pub mod cf;
pub mod claude_web;
pub mod cover;
pub mod dates;
pub mod defaults;
pub mod foundation_error;
pub mod key_monitors;
pub mod launch;
pub mod launcher;
pub mod logger;
pub mod main_thread;
pub mod menu_bar;
pub mod projects;
pub mod selftest;
pub mod timers;
pub mod usage;
pub mod vault_watch;
pub mod workspace;
