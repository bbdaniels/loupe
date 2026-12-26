//! Slice V5's plain values: the Today tab (TodayView.swift), the floating
//! note windows (FloatingNoteWindowManager.swift, NoteContentView.swift),
//! the inline editor's panels (EditorPanelManager.swift, EditorView.swift)
//! and the Ask tab (AskTabView.swift). Every decision, parser, layout number
//! and text those views make is here as a plain function or constant; the
//! AppKit that draws them is `ui/today.rs`, `ui/note.rs`, `ui/editor.rs` and
//! `ui/ask.rs` (macOS only).
//!
//! No Swift test pins these files (the views are untested; EditRequest's
//! tests are slice S5's, in `askbox::edit_request`), so the tests here are
//! new ones, on the same values the views compute.

pub mod ask;
pub mod daily;
pub mod editor;
pub mod note;
pub mod preview;

/// `Divider().opacity(0.3)` under the Today tab's date navigator.
pub const TODAY_DIVIDER_OPACITY: f64 = 0.3;

/// `Divider().opacity(0.5)` in the Ask tab and the note windows.
pub const HALF_DIVIDER_OPACITY: f64 = 0.5;

/// The local hour and minute of `t` (seconds since 1970), as `HH:mm`.
pub fn hour_minute(t: f64) -> (i64, i64) {
    let whole = t.floor() as i64;
    let offset = crate::vault::utc_offset(whole, crate::vault::Zone::Local);
    let seconds = (whole + offset).rem_euclid(86_400);
    (seconds / 3600, seconds % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hour_and_minute_are_read_in_the_local_zone() {
        let t = crate::vault::midnight(2026, 12, 26, crate::vault::Zone::Local).unwrap() + 15.0 * 3600.0 + 4.0 * 60.0 + 59.0;
        assert_eq!(hour_minute(t), (15, 4));
    }
}
