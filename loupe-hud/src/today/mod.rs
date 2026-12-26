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

/// `String(contentsOfFile:encoding: .utf8)`: the text, or the error's
/// `localizedDescription` as Foundation writes it for the failures a user
/// meets. A file that is not UTF-8 is error 261, which names the encoding
/// asked for. The note window shows this text and the inline editor logs it.
pub fn read_utf8(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| read_error_text(path, &e))?;
    String::from_utf8(bytes).map_err(|_| {
        format!("The file “{}” couldn’t be opened using text encoding Unicode (UTF-8).", file_name(path))
    })
}

/// A read's `localizedDescription` (`Data(contentsOf:)` and
/// `String(contentsOf:)` alike): no file, no permission, and a general
/// text for the rest.
pub fn read_error_text(path: &std::path::Path, e: &std::io::Error) -> String {
    let name = file_name(path);
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("The file “{name}” couldn’t be opened because there is no such file."),
        std::io::ErrorKind::PermissionDenied => {
            format!("The file “{name}” couldn’t be opened because you don’t have permission to view it.")
        }
        _ => format!("The file “{name}” couldn’t be opened."),
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    #[test]
    fn a_file_not_read_is_described_as_foundation_describes_it() {
        let dir = TempDir::new("today-read");
        let path = dir.path().join("n.md");
        std::fs::write(&path, "é\r\n").unwrap();
        assert_eq!(read_utf8(&path).as_deref(), Ok("é\r\n"));
        assert_eq!(
            read_utf8(&dir.path().join("gone.md")),
            Err("The file “gone.md” couldn’t be opened because there is no such file.".into())
        );
        std::fs::write(&path, [0xffu8, 0xfe]).unwrap();
        assert_eq!(
            read_utf8(&path),
            Err("The file “n.md” couldn’t be opened using text encoding Unicode (UTF-8).".into())
        );
    }

    #[test]
    fn the_hour_and_minute_are_read_in_the_local_zone() {
        let t = crate::vault::midnight(2026, 12, 26, crate::vault::Zone::Local).unwrap() + 15.0 * 3600.0 + 4.0 * 60.0 + 59.0;
        assert_eq!(hour_minute(t), (15, 4));
    }
}
