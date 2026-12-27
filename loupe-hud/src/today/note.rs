//! FloatingNoteWindow.swift: the floating window a note opens in, its
//! toolbar, the edit and preview modes, the autosave a second after the
//! last change, and "Open in Obsidian".

use std::hash::{BuildHasher, Hash, Hasher};
use std::path::Path;
use std::sync::OnceLock;

use crate::shell::panel::{behavior, level, style, WindowSpec};
use crate::vault::access::{encoded_for_obsidian_url, percent_encode_query};

// MARK: - Texts, symbols and layout

pub const SAVING_TEXT: &str = "Saving...";
pub const SAVED_TEXT: &str = "Saved";
pub const OPEN_IN_OBSIDIAN_TIP: &str = "Open in Obsidian";
pub const OPEN_IN_OBSIDIAN_SYMBOL: &str = "arrow.up.forward.app";
pub const EDIT_SYMBOL: &str = "pencil";
pub const PREVIEW_SYMBOL: &str = "eye";
pub const ERROR_SYMBOL: &str = "exclamationmark.triangle";
/// The segmented control's width.
pub const MODE_PICKER_WIDTH: f64 = 70.0;
/// The control SwiftUI draws in that frame, and where it starts (measured on
/// the Swift window, 2026-12-27).
pub const MODE_PICKER_CONTROL_WIDTH: f64 = 61.0;
pub const MODE_PICKER_LEADING: f64 = 8.5;
/// The toolbar: 8 between items, 12 at the sides, 8 above and below.
pub const TOOLBAR_SPACING: f64 = 8.0;
pub const TOOLBAR_PADDING: (f64, f64) = (12.0, 8.0);
/// Fira Sans 13 medium for the title, 11 for the save status; the Obsidian
/// symbol 12; the spinner drawn at half size in a 12 point frame.
pub const TITLE_SIZE: f64 = 13.0;
pub const STATUS_SIZE: f64 = 11.0;
pub const OBSIDIAN_SYMBOL_SIZE: f64 = 12.0;
pub const SPINNER_FRAME: f64 = 12.0;
pub const SPINNER_SCALE: f64 = 0.5;
pub const DIVIDER_OPACITY: f64 = 0.5;
/// The editor: Fira Code 14, 8 around.
pub const EDITOR_FONT_SIZE: f64 = 14.0;
pub const EDITOR_PADDING: f64 = 8.0;
/// The preview: 12 at the sides, 8 above and below.
pub const PREVIEW_PADDING: (f64, f64) = (12.0, 8.0);
/// The error row: 12 at the sides, 6 below.
pub const ERROR_PADDING: (f64, f64) = (12.0, 6.0);
/// The window's background: `windowBackgroundColor` at 0.95.
pub const BACKGROUND_ALPHA: f64 = 0.95;
/// `autoSaveDelay`.
pub const AUTOSAVE_DELAY: f64 = 1.0;

/// `FloatingNoteWindowManager.openNote`'s panel.
pub fn window_spec() -> WindowSpec {
    WindowSpec {
        content_size: (500.0, 600.0),
        style_mask: style::TITLED
            | style::CLOSABLE
            | style::RESIZABLE
            | style::NONACTIVATING_PANEL
            | style::HUD_WINDOW
            | style::FULL_SIZE_CONTENT_VIEW,
        defer: false,
        level: level::FLOATING,
        floating_panel: true,
        hides_on_deactivate: false,
        // Not set in Swift: AppKit's default.
        tool_tips_when_inactive: false,
        released_when_closed: false,
        collection_behavior: behavior::CAN_JOIN_ALL_SPACES | behavior::FULL_SCREEN_AUXILIARY,
        opaque: false,
        has_shadow: true,
        titlebar_transparent: true,
        title_hidden: true,
        window_buttons_hidden: true,
        movable_by_background: true,
        min_size: Some((300.0, 200.0)),
    }
}

/// The window's title: the name with every ".md" taken out (Swift's
/// `replacingOccurrences`, so "a.md.md" and "x.mdown" lose theirs too).
pub fn window_title(name: &str) -> String {
    name.replace(".md", "")
}

/// `setFrameAutosaveName("ObsidianNote-\(path.hashValue)")`. Swift seeds
/// its string hash afresh in each process, so the saved frame was found
/// again only within one run; a hasher seeded once per process keeps that.
pub fn autosave_name(path: &str) -> String {
    static SEED: OnceLock<std::collections::hash_map::RandomState> = OnceLock::new();
    let mut h = SEED.get_or_init(Default::default).build_hasher();
    path.hash(&mut h);
    format!("ObsidianNote-{}", h.finish() as i64)
}

/// `openInObsidian()`: the first saved vault's name and the note's path in
/// it; None without a saved vault.
pub fn obsidian_url(vault_name: Option<&str>, relative_path: &str) -> Option<String> {
    let vault = vault_name?;
    Some(format!(
        "obsidian://open?vault={}&file={}",
        percent_encode_query(vault),
        encoded_for_obsidian_url(relative_path)
    ))
}

// MARK: - The content

/// `loadContent()`: the text with Windows line ends made Unix ones, or the
/// reason it was not read.
pub fn load(path: &Path) -> Result<String, String> {
    super::read_utf8(path).map(|s| s.replace("\r\n", "\n"))
}

/// What the window holds: the text, the text last saved, the save error and
/// the mode. Each change starts the autosave clock again; `generation`
/// tells the timer that fires whether it is still the latest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteModel {
    pub content: String,
    pub last_saved: String,
    pub save_error: Option<String>,
    pub is_editing: bool,
    pub generation: u64,
}

impl NoteModel {
    /// After `loadContent()`. A file not read shows its error as the text,
    /// and `lastSavedContent` stays empty, so the toolbar reads "Saving..."
    /// though nothing will be saved until it is edited (kept as Swift has it).
    pub fn loaded(result: Result<String, String>) -> NoteModel {
        match result {
            Ok(text) => NoteModel { last_saved: text.clone(), content: text, ..Default::default() },
            Err(e) => NoteModel { content: format!("Error loading: {e}"), ..Default::default() },
        }
    }

    /// The toolbar's status: "Saving..." with a spinner while the text
    /// differs from what was saved, "Saved" once it matches and is not
    /// empty, nothing for an empty note.
    pub fn status(&self) -> Option<&'static str> {
        if self.content != self.last_saved {
            Some(SAVING_TEXT)
        } else if !self.content.is_empty() {
            Some(SAVED_TEXT)
        } else {
            None
        }
    }

    /// The editor binding's `set`: the new text, and the generation the
    /// autosave scheduled now must still hold when it fires. Swift's binding
    /// schedules a save on every set, whatever the text, so this does too.
    pub fn edited(&mut self, text: String) -> u64 {
        self.content = text;
        self.generation += 1;
        self.generation
    }

    /// The preview's checkbox change: the markdown view wrote the file, so
    /// the text and the saved text move together. Swift neither cancels an
    /// autosave already waiting nor clears the save error here, so the
    /// generation is left alone: a waiting autosave still fires and writes.
    pub fn checkbox_changed(&mut self, text: String) {
        self.last_saved = text.clone();
        self.content = text;
    }

    /// The text to save when the autosave of `generation` fires; None when a
    /// later change replaced it. Swift's `saveContent()` writes whether or
    /// not the text differs from what was saved, which is how a save that
    /// succeeds clears an earlier failure's error.
    pub fn due(&self, generation: u64) -> Option<String> {
        (generation == self.generation).then(|| self.content.clone())
    }

    /// `saveContent()`'s outcome for the text it wrote.
    pub fn saved(&mut self, text: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.last_saved = text.to_string();
                self.save_error = None;
            }
            Err(e) => self.save_error = Some(format!("Failed to save: {e}")),
        }
    }
}

/// `saveContent()`'s write, atomic as `write(to:atomically: true)`, and
/// the error's `localizedDescription` as Foundation writes it: a write
/// refused names the file and its folder (error 513), and a missing folder
/// is reported, as Foundation does, under the file's name (error 4).
pub fn save(path: &Path, text: &str) -> Result<(), String> {
    crate::vault::write_atomically(path, text).map_err(|e| save_error_text(path, e.kind()))
}

fn save_error_text(path: &Path, kind: std::io::ErrorKind) -> String {
    let last = |p: Option<&Path>| p.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = last(Some(path));
    match kind {
        std::io::ErrorKind::PermissionDenied => {
            let folder = last(path.parent());
            format!("You don’t have permission to save the file “{name}” in the folder “{folder}”.")
        }
        std::io::ErrorKind::NotFound => format!("The folder “{name}” doesn’t exist."),
        _ => format!("The file “{name}” couldn’t be saved."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    #[test]
    fn the_title_loses_every_md() {
        assert_eq!(window_title("2026-12-26.md"), "2026-12-26");
        assert_eq!(window_title("a.md.md"), "a");
        assert_eq!(window_title("notes.mdown"), "notesown");
    }

    #[test]
    fn the_autosave_name_is_stable_within_a_run_and_differs_by_path() {
        assert_eq!(autosave_name("/v/a.md"), autosave_name("/v/a.md"));
        assert_ne!(autosave_name("/v/a.md"), autosave_name("/v/b.md"));
        assert!(autosave_name("/v/a.md").starts_with("ObsidianNote-"));
    }

    #[test]
    fn the_obsidian_link_names_the_vault_and_the_encoded_path() {
        assert_eq!(
            obsidian_url(Some("My Vault"), "Daily Notes/2026-12-26.md").as_deref(),
            Some("obsidian://open?vault=My%20Vault&file=Daily%20Notes%2F2026-12-26.md")
        );
        assert_eq!(obsidian_url(None, "a.md"), None);
    }

    #[test]
    fn the_note_window_floats_on_every_space_without_its_buttons() {
        let s = window_spec();
        assert_eq!(s.content_size, (500.0, 600.0));
        assert_eq!(s.level, level::FLOATING);
        assert!(s.style_mask & style::NONACTIVATING_PANEL != 0 && s.style_mask & style::HUD_WINDOW != 0);
        assert!(!s.opaque && s.window_buttons_hidden && s.movable_by_background);
        assert_eq!(s.min_size, Some((300.0, 200.0)));
    }

    #[test]
    fn a_note_is_loaded_with_unix_line_ends_or_its_error_as_the_text() {
        let dir = TempDir::new("note-load");
        let path = dir.path().join("n.md");
        std::fs::write(&path, "a\r\nb\n").unwrap();
        let m = NoteModel::loaded(load(&path));
        assert_eq!(m.content, "a\nb\n");
        assert_eq!(m.status(), Some(SAVED_TEXT));
        let missing = NoteModel::loaded(load(&dir.path().join("gone.md")));
        assert!(missing.content.starts_with("Error loading: The file “gone.md”"));
        // The oddity kept: an unread note reads as being saved.
        assert_eq!(missing.status(), Some(SAVING_TEXT));
        std::fs::write(&path, [0xffu8]).unwrap();
        assert!(load(&path).unwrap_err().ends_with("using text encoding Unicode (UTF-8)."));
    }

    #[test]
    fn an_empty_note_shows_no_status() {
        assert_eq!(NoteModel::loaded(Ok(String::new())).status(), None);
    }

    #[test]
    fn only_the_last_change_s_autosave_writes() {
        let mut m = NoteModel::loaded(Ok("a".into()));
        let first = m.edited("ab".into());
        let second = m.edited("abc".into());
        assert_eq!(m.due(first), None);
        assert_eq!(m.due(second).as_deref(), Some("abc"));
        m.saved("abc", Ok(()));
        assert_eq!(m.status(), Some(SAVED_TEXT));
    }

    #[test]
    fn setting_the_same_text_again_still_schedules_a_save() {
        let mut m = NoteModel::loaded(Ok("a".into()));
        let g = m.edited("a".into());
        assert_eq!(m.due(g).as_deref(), Some("a"));
    }

    #[test]
    fn editing_back_to_the_saved_text_after_a_failed_save_clears_the_error() {
        let mut m = NoteModel::loaded(Ok("a".into()));
        let g = m.edited("b".into());
        let text = m.due(g).unwrap();
        m.saved(&text, Err("disk full".into()));
        assert!(m.save_error.is_some());
        // Back to the text last saved: Swift's autosave still writes it.
        let g = m.edited("a".into());
        let text = m.due(g).expect("the autosave writes even an unchanged text");
        m.saved(&text, Ok(()));
        assert_eq!(m.save_error, None);
        assert_eq!(m.status(), Some(SAVED_TEXT));
    }

    #[test]
    fn a_failed_save_keeps_the_text_unsaved_and_says_why() {
        let mut m = NoteModel::loaded(Ok("a".into()));
        let g = m.edited("b".into());
        let text = m.due(g).unwrap();
        m.saved(&text, Err("disk full".into()));
        assert_eq!(m.save_error.as_deref(), Some("Failed to save: disk full"));
        assert_eq!(m.status(), Some(SAVING_TEXT));
        m.saved(&text, Ok(()));
        assert_eq!(m.save_error, None);
    }

    #[test]
    fn a_checkbox_change_is_saved_at_once() {
        let mut m = NoteModel::loaded(Ok("- [ ] a".into()));
        m.checkbox_changed("- [x] a".into());
        assert_eq!(m.status(), Some(SAVED_TEXT));
    }

    #[test]
    fn a_checkbox_change_leaves_a_waiting_autosave_to_write() {
        let mut m = NoteModel::loaded(Ok("- [ ] a".into()));
        let g = m.edited("- [ ] a\nb".into());
        m.checkbox_changed("- [x] a\nb".into());
        assert_eq!(m.due(g).as_deref(), Some("- [x] a\nb"));
    }

    #[test]
    fn a_save_writes_the_file_and_reports_a_missing_folder() {
        let dir = TempDir::new("note-save");
        let path = dir.path().join("n.md");
        save(&path, "x").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x");
        assert!(save(&dir.path().join("none/n.md"), "x").is_err());
    }

    #[test]
    fn a_refused_save_names_the_file_and_its_folder() {
        assert_eq!(
            save_error_text(Path::new("/v/Daily Notes/2026-12-26.md"), std::io::ErrorKind::PermissionDenied),
            "You don’t have permission to save the file “2026-12-26.md” in the folder “Daily Notes”."
        );
        assert_eq!(
            save_error_text(Path::new("/v/none/n.md"), std::io::ErrorKind::NotFound),
            "The folder “n.md” doesn’t exist."
        );
    }
}
