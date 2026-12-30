//! Loupe Launcher (slice S8): Loupe's application launcher (Command-Space)
//! and Magnet's window snapping, ported from helpers/LoupeLauncher.
//!
//! The Launcher is a separate program: Loupe starts it from
//! `Loupe.app/Contents/Helpers` and supervises it, so that it can crash alone.
//! It is its own binary, `loupe-launcher` (src/bin/loupe-launcher.rs), built
//! from this crate's library; loupe-hud runs none of it. It keeps no state
//! of the other modules and uses none of them, except the stateless LoupeKit
//! ports the Swift Launcher links too: `procs::parent_watch` (the
//! `LOUPE_PID` watch) and `procs::permission_report` (the launch line), and
//! on macOS the stateless platform helpers (`platform::launcher`,
//! `platform::carbon`, `platform::accessibility`, `platform::logger`,
//! `platform::defaults`, `platform::main_thread`, `platform::checks`).
//!
//! Each file names its Swift source. Decisions are plain functions; every
//! system effect (Carbon hot keys, Accessibility, NSWorkspace, NSMetadataQuery,
//! UserDefaults, the NSPanel, NSApplication) sits behind a trait, whose real
//! implementation is in `platform` and [`appkit`] (macOS), the AppKit shell
//! and panel built by hand through objc2.

pub mod app;
pub mod app_index;
#[cfg(target_os = "macos")]
pub mod appkit;
pub mod hotkeys;
pub mod look;
pub mod matcher;
pub mod panel;
pub mod queue;
pub mod snap_layout;
pub mod snapper;
pub mod window_mover;

/// What a registered hot key does. Swift stores a closure per hot key id;
/// here the center returns this value and the app shell runs it, as in
/// `system::hotkeys`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Command-Space: `LauncherController.toggle()`.
    TogglePanel,
    /// A snap chord: `Snapper.snap(chord)`.
    Snap(snap_layout::Chord),
}
