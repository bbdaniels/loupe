//! Loupe Launcher (slice S8): Loupe's application launcher (Command-Space)
//! and Magnet's window snapping, ported from helpers/LoupeLauncher.
//!
//! The Launcher is a separate program: Loupe starts it from
//! `Loupe.app/Contents/Helpers` and supervises it, so that it can crash alone.
//! This module is compiled into loupe-hud for now only so its tests run with
//! the crate's; it will be built as its own binary. It therefore keeps no
//! state of the other modules and uses none of them, except the stateless
//! LoupeKit ports the Swift Launcher links too: `procs::parent_watch` (the
//! `LOUPE_PID` watch) and `procs::permission_report` (the launch line).
//!
//! Each file names its Swift source. Decisions are plain functions; every
//! system effect (Carbon hot keys, Accessibility, NSWorkspace, NSMetadataQuery,
//! UserDefaults, the NSPanel, NSApplication) sits behind a trait, with a real
//! implementation so far only for the Info.plist reads and, on macOS, the
//! NSWorkspace call that opens the chosen app.

pub mod app;
pub mod app_index;
pub mod hotkeys;
pub mod matcher;
pub mod panel;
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
