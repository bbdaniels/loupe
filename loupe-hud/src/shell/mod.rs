//! The app shell (slice V1): the bundle, the menu bar gem and its context
//! menu, the panel window and its header strip, the hover tooltip and the
//! session box under the gem. Ported from LoupeHUD/App/LoupeHUDApp.swift,
//! Views/HUDPanel/HUDPanelController.swift, Views/StripHosting.swift,
//! Views/HUDPanel/Tooltip.swift, the view half of Services/AskBoxWatch.swift,
//! Resources/Info.plist, Resources/LoupeHUD.entitlements and the checks of
//! loupe-build.sh.
//!
//! What every row decides is here, plain and tested on Linux; the AppKit
//! that acts on it is `ui/shell.rs` (macOS only), which builds each window,
//! menu and status item from these values.
//!
//! The rows, by file:
//! - [`panel`]: Panel window, Panel placement at launch, Panel toggle (its
//!   log line; the decision is `system::panel`), Panel background color,
//!   Panel tooltips while inactive, Header in title-bar strip.
//! - [`tooltip`]: Hover tooltip.
//! - [`ask_box_view`]: Ask box panel under the gem.
//! - [`status_items`]: Menu bar gem, Dictation gem light, Menu bar chevron.
//! - [`menu`]: every "Context menu" row.
//! - [`urls`]: Open URLs and documents.
//! - [`bundle`]: Helper app identity, both LoupeHUD bundle rows.
//! - [`build_checks`]: the decisions of Helper build, sign and install.
//! - The hookups (Ask box hookup, Global hotkeys hookup, Teardown on quit)
//!   are `system::launch`'s steps, which `ui/shell.rs` implements.
//!
//! Deferred, each with its reason in the row's file: Release workflow (a
//! GitHub workflow outside this crate), the build pipeline itself (the
//! Swift helpers' xcodebuild; this crate is not installed), the editor
//! panels for opened files (slice V5), and what SwiftUI draws that AppKit
//! draws differently. New Claude Session runs slice V3's launcher
//! (`header::launch`).

pub mod ask_box_view;
pub mod build_checks;
pub mod bundle;
pub mod menu;
pub mod panel;
pub mod status_items;
pub mod tooltip;
pub mod urls;

use unicode_segmentation::UnicodeSegmentation;

/// The os.Logger subsystem of every shell line.
pub const SUBSYSTEM: &str = "com.bbdaniels.loupe.hud";

/// Swift's `s.count`: grapheme clusters.
pub(crate) fn character_count(s: &str) -> usize {
    s.graphemes(true).count()
}

/// Swift's `String(s.prefix(n))`, in grapheme clusters.
pub(crate) fn character_prefix(s: &str, n: usize) -> String {
    s.graphemes(true).take(n).collect()
}
