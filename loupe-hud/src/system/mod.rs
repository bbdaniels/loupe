//! System services (slice S7): the HUD's hotkeys, the panel placement and
//! toggle rules, hiding the other menu bar items, the Remote Control server's
//! launchd agent and its deferred restart rule, the screen cover, and the
//! launch sequence with its command-line flags.
//!
//! Swift sources: LoupeHUD/HUDHotkeys.swift, HUDPanelController.swift,
//! MenuBarHiding.swift, AssessmentModeRestrictor.swift,
//! RemoteControlServer.swift, RemoteControlReload.swift, ScreenCover.swift
//! and AppDelegate.swift.
//!
//! The decisions are plain functions and state machines; every effect goes
//! through a small trait. Real implementations exist where they need no
//! macOS interface code (the Remote Control agent's launchctl, files and
//! ps). The NSEvent monitors, the AssessmentMode restrictor, the cover's
//! windows, event tap, IOKit assertions and LocalAuthentication are left to
//! the app shell.

pub mod hotkeys;
pub mod launch;
pub mod menu_bar_hiding;
pub mod panel;
pub mod remote_control;
pub mod screen_cover;
