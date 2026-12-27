//! Slice V3: the panel's header (tab strip, usage meter, `>_`, info and
//! cover buttons), the Sessions tab, the launch path and the usage popover,
//! as plain tested logic. Ported from helpers/LoupeHUD/Views/HUDPanel/
//! HUDContentView.swift and UsageBadge.swift. No macOS dependency: the
//! AppKit views are `ui::header`, the effects' real side
//! `platform::launch`.
//!
//! - [`tabs`]: `FixedTab`, the hidden set, the saved order and the drag.
//! - [`scale`]: the font scale and the app fonts.
//! - [`relative`]: the abbreviated relative date formatter.
//! - [`usage`]: the usage meter, its tooltip and popover.
//! - [`sessions_tab`]: the Sessions tab's rows, sections and resume checks.
//! - [`launch`]: the launch path and the failure alert.
//! - [`info`]: the info popover's checks and text.
//! - [`popover`]: what a click on the meter or the info button does to them.

pub mod drag_area;
pub mod info;
pub mod launch;
pub mod popover;
pub mod relative;
pub mod scale;
pub mod sessions_tab;
pub mod tabs;
pub mod usage;

/// The header's bar layout: spacing between its items (`HStack(spacing: 8)`)
/// and the divider under it. The height and padding are
/// [`crate::shell::panel::header`].
pub const ITEM_SPACING: f64 = 8.0;
pub const DIVIDER_OPACITY: f64 = 0.5;
