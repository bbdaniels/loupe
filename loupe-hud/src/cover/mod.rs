//! Slice V6's plain values: the screen cover's view
//! (LoupeHUD/Views/ScreenCover/ScreenCoverView.swift, adapted there from
//! Lockpaw, Copyright (c) 2025 Erik Nielsen, MIT License) and the cover
//! windows' settings (ScreenCoverService.swift's `buildWindows` and
//! `dismissWindows`). Every decision, layout number and text the view makes
//! is here as a plain function or constant; `ui/cover.rs` draws them and
//! runs the real [`crate::system::screen_cover::CoverSystem`] (macOS only).
//!
//! The service's state machine is slice S7's
//! ([`crate::system::screen_cover::ScreenCover`]), reused as it is.
//!
//! No Swift test pins these files (ScreenCoverView, ScreenCoverService and
//! AppState have none), so the tests here are new ones, on the same values
//! the view computes.

pub mod view;
pub mod window;
