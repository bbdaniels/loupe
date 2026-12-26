//! System services (slice S7): the HUD's hotkeys, the panel placement and
//! toggle rules, hiding the other menu bar items, the Remote Control server's
//! launchd agent and its deferred restart rule, the screen cover, and the
//! launch sequence with its command-line flags.
//!
//! Swift sources, under helpers/LoupeHUD: Services/HotkeyService.swift,
//! Services/PanelPlacement.swift, Services/PanelToggle.swift,
//! Services/MenuBarHiding.swift (with its AssessmentModeRestrictor),
//! Services/RemoteControlServerService.swift,
//! Services/RemoteControlReload.swift, Services/ScreenCoverService.swift,
//! App/LoupeHUDApp.swift and App/AppState.swift.
//!
//! The decisions are plain functions and state machines; every effect goes
//! through a small trait. Real implementations exist where they need no
//! macOS interface code (the Remote Control agent's launchctl, files, ps and
//! its UserDefaults read; the menu bar enforcer lookup through libproc). The
//! menu bar restrictor's logic is here over a framework trait; its
//! MenuBarClientCore binding is left to the app shell, so menu bar hiding
//! does nothing yet in a running HUD. The cover's windows, event tap, IOKit
//! assertions, monitors, observers and LocalAuthentication are the real
//! [`screen_cover::CoverSystem`] in `ui/cover.rs` over `platform/cover.rs`
//! (slice V6).

pub mod hotkeys;
pub mod launch;
pub mod menu_bar_hiding;
pub mod panel;
pub mod remote_control;
pub mod screen_cover;
