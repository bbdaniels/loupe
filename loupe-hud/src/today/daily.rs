//! TodayView and DailyNoteSection (TodayView.swift): the date navigator,
//! where the selected day's note is, its loading (and making today's when
//! it is missing), the quick capture line and the floating window's note.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::sessions::filing::{civil_from_days, days_from_civil};
use crate::sessions::trim_spaces;
use crate::vault::access::NoteFile;
use crate::projects::actions::rescan;
use crate::vault::project::VaultProject;
use crate::vault::service::VaultProjectService;
use crate::vault::{civil, midnight, same_local_day, start_of_day, write_atomically, Zone, MONTHS, WEEKDAYS};

// MARK: - Texts and symbols

/// `@AppStorage("today.dailyNoteCollapsed")`, false when unset.
pub const COLLAPSED_KEY: &str = "today.dailyNoteCollapsed";
/// The section header, drawn in uppercase with 0.5 of tracking.
pub const SECTION_TITLE: &str = "Daily Note";
pub const EMPTY_TEXT: &str = "No daily note yet for this date.";
pub const CAPTURE_PLACEHOLDER: &str = "Add to today's note…";
pub const CAPTURE_TIP: &str = "Append timestamped line to today's note";
pub const OPEN_TEXT: &str = "Open in window";
pub const TODAY_TEXT: &str = "today";
pub const PREVIOUS_SYMBOL: &str = "chevron.left";
pub const NEXT_SYMBOL: &str = "chevron.right";
pub const TODAY_SYMBOL: &str = "arrow.uturn.backward";
pub const CAPTURE_SYMBOL: &str = "plus.circle";
pub const CAPTURE_SEND_SYMBOL: &str = "arrow.up.circle.fill";
pub const OPEN_SYMBOL: &str = "arrow.up.right.square";

/// The header's chevron, by whether the section is collapsed.
pub fn section_chevron(collapsed: bool) -> &'static str {
    if collapsed { "chevron.right" } else { "chevron.down" }
}

/// `.textCase(.uppercase)`.
pub fn section_title_shown() -> String {
    SECTION_TITLE.to_uppercase()
}

// MARK: - Layout

/// The date navigator and the section header: 14 at the sides, 6 above and
/// below, 6 between their items.
pub const BAR_PADDING: (f64, f64) = (14.0, 6.0);
pub const BAR_SPACING: f64 = 6.0;
/// `Color(.textBackgroundColor)` opacities behind the navigator, the
/// section header and the capture line.
pub const NAV_FILL_OPACITY: f64 = 0.3;
pub const HEADER_FILL_OPACITY: f64 = 0.18;
pub const CAPTURE_FILL_OPACITY: f64 = 0.08;
/// Symbol sizes before the scale.
pub const CHEVRON_SIZE: f64 = 9.0;
pub const CAPTURE_SYMBOL_SIZE: f64 = 11.0;
pub const CAPTURE_SEND_SIZE: f64 = 12.0;
pub const OPEN_SYMBOL_SIZE: f64 = 10.0;
pub const CHECKBOX_SIZE: f64 = 10.0;
/// The summary's Fira Code size before the scale.
pub const SUMMARY_SIZE: f64 = 10.0;
/// The rows: 3 apart, 14 at the sides, 8 above; an open section's rows 12
/// in; the marker column 12 wide, 6 from its text; the chevron column 10.
pub const ROW_SPACING: f64 = 3.0;
pub const ROWS_TOP: f64 = 8.0;
pub const EXPANDED_INDENT: f64 = 12.0;
pub const MARKER_WIDTH: f64 = 12.0;
pub const CHEVRON_WIDTH: f64 = 10.0;
pub const HEADING_TOP: f64 = 3.0;
pub const PROSE_LINE_SPACING: f64 = 2.0;
/// Between the symbol and the word of "today" and of "Open in window".
pub const TODAY_BUTTON_SPACING: f64 = 3.0;
pub const OPEN_BUTTON_SPACING: f64 = 4.0;
/// `.easeInOut(duration: 0.15)`, the section's and a heading's fold.
pub const FOLD_SECONDS: f64 = 0.15;
/// The empty text: 6 above, 14 at the sides.
pub const EMPTY_TOP: f64 = 6.0;
/// "Open in window": 6 above, 10 below.
pub const OPEN_PADDING: (f64, f64) = (6.0, 10.0);

// MARK: - The date navigator

/// `selectedDate`: the start of today moved `day_offset` days, by the
/// calendar (so across a change of clocks it is still a midnight).
pub fn selected_date(now: f64, day_offset: i64) -> f64 {
    let today = start_of_day(now);
    let c = civil(today, Zone::Local);
    let (y, m, d) = civil_from_days(days_from_civil(c.year, c.month, c.day) + day_offset);
    midnight(y, m, d, Zone::Local).unwrap_or(today + day_offset as f64 * 86_400.0)
}

/// `headerString(for:)`: "EEEE, MMMM d" in the user's locale when a
/// formatter is installed ([`crate::dates`]), else the English names.
pub fn header_string(date: f64) -> String {
    crate::dates::pattern_or("EEEE, MMMM d", date, || {
        let c = civil(date, Zone::Local);
        format!("{}, {} {}", WEEKDAYS[c.weekday], MONTHS[(c.month - 1) as usize], c.day)
    })
}

// MARK: - The note

/// `dailyNotePath`: None without a vault.
pub fn note_path(vault: Option<&Path>, date: f64) -> Option<PathBuf> {
    vault.map(|v| crate::vault::manager::daily_note_path(v, date))
}

/// Where the note is read and written; the tests' is a temporary folder.
pub trait NoteStore {
    /// `String(contentsOfFile:encoding: .utf8)`: None when missing or not
    /// UTF-8.
    fn read(&self, path: &Path) -> Option<String>;
    /// `write(toFile:atomically: true)`, its error ignored (`try?`).
    fn write(&self, path: &Path, contents: &str);
}

pub struct FileNoteStore;

impl NoteStore for FileNoteStore {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
    fn write(&self, path: &Path, contents: &str) {
        let _ = write_atomically(path, contents);
    }
}

/// `loadContent`: the note's text, None without a vault or a note.
pub fn load(store: &dyn NoteStore, path: Option<&Path>) -> Option<String> {
    store.read(path?)
}

/// `vaultManager.ensureDailyNote(for:projects:)` for the Today tab and the
/// launch: today's note made from the projects when missing, the projects
/// read as `currentProjects()` reads them. The service's when it has
/// published some; when it has none but knows its vault, it is scanned and
/// the result published (`refresh()`), with the lock not held across the
/// scan ([`rescan`]); when it knows no vault, or another scan took over,
/// the vault is scanned here, in place of Swift's wait for that scan.
/// Returns the note written and how many projects it listed.
pub fn ensure(vault: &Path, date: f64, now: f64, service: &Mutex<VaultProjectService>) -> Option<(PathBuf, usize)> {
    let mut count = 0;
    let path = crate::vault::manager::ensure_daily_note(vault, date, now, || {
        let lock = || service.lock().unwrap_or_else(|e| e.into_inner());
        let (published, has_vault) = {
            let s = lock();
            (s.projects().to_vec(), s.vault_path().is_some())
        };
        let projects = if !published.is_empty() {
            published
        } else if has_vault {
            // The launch's own scan may begin meanwhile and take over: this
            // one publishes nothing then, and reads for itself.
            if rescan(service) { lock().projects().to_vec() } else { VaultProject::scan(vault) }
        } else {
            VaultProject::scan(vault)
        };
        count = projects.len();
        projects
    })?;
    Some((path, count))
}

/// The log line Swift writes for a note made, with the `dateStr` the
/// note's file is named by (the locale's formatter, not a fixed ISO date).
pub fn created_log_line(date: f64, projects: usize) -> String {
    format!("Created daily note: {} from {projects} projects", crate::vault::manager::daily_note_name(date))
}

// MARK: - Quick capture

/// `append()`'s line: "- HH:mm text" and a line end. Swift's formatter has
/// no fixed locale, so its digits are the user's locale's.
pub fn capture_line(text: &str, now: f64) -> String {
    let time = crate::dates::pattern_or("HH:mm", now, || {
        let (h, m) = super::hour_minute(now);
        format!("{h:02}:{m:02}")
    });
    format!("- {time} {text}\n")
}

/// The note after a capture: the line after the note, on a line of its
/// own; the line alone when there is no note.
pub fn appended(existing: Option<&str>, line: &str) -> String {
    match existing {
        Some(e) => format!("{e}{}{line}", if e.ends_with('\n') { "" } else { "\n" }),
        None => line.to_string(),
    }
}

/// `DailyNoteSection.isToday`: `Calendar.isDateInToday(date)` for the date
/// the section was last drawn for. The section keeps that date until the
/// tab draws it again, so once midnight passes the capture is hidden and
/// refused for the day before, never written into the new day's note.
pub fn shows_capture(shown_date: f64, now: f64) -> bool {
    same_local_day(shown_date, now)
}

/// `append()`: the capture, trimmed of spaces (not line breaks), added to
/// the note when it is not empty and the day is today. True when it was
/// written, when the field is cleared and the note read again.
pub fn append(store: &dyn NoteStore, path: Option<&Path>, capture: &str, date: f64, now: f64) -> bool {
    let text = trim_spaces(capture);
    let Some(path) = path else { return false };
    if text.is_empty() || !shows_capture(date, now) {
        return false;
    }
    let line = capture_line(text, now);
    store.write(path, &appended(store.read(path).as_deref(), &line));
    true
}

/// `openInFloatingWindow()`'s note: named by its file, under "Daily Notes".
pub fn window_note(path: &Path, modification_date: Option<f64>) -> NoteFile {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let p = path.to_string_lossy();
    NoteFile::new(&name, &p, &format!("Daily Notes/{name}"), false, modification_date, None)
}

/// A file's modification date, seconds since 1970.
pub fn modification_date(path: &Path) -> Option<f64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(crate::sessions::system_time_secs(m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemoryStore(RefCell<HashMap<PathBuf, String>>);

    impl NoteStore for MemoryStore {
        fn read(&self, path: &Path) -> Option<String> {
            self.0.borrow().get(path).cloned()
        }
        fn write(&self, path: &Path, contents: &str) {
            self.0.borrow_mut().insert(path.to_path_buf(), contents.to_string());
        }
    }

    fn at(y: i64, m: i64, d: i64, h: f64) -> f64 {
        midnight(y, m, d, Zone::Local).unwrap() + h * 3600.0
    }

    #[test]
    fn the_selected_date_is_a_midnight_some_days_from_today() {
        let now = at(2026, 12, 26, 15.5);
        assert_eq!(selected_date(now, 0), at(2026, 12, 26, 0.0));
        assert_eq!(selected_date(now, -1), at(2026, 12, 25, 0.0));
        assert_eq!(selected_date(now, 6), at(2027, 1, 1, 0.0));
    }

    #[test]
    fn the_header_names_the_weekday_month_and_day() {
        assert_eq!(header_string(at(2026, 12, 26, 9.0)), "Saturday, December 26");
        assert_eq!(header_string(at(2027, 1, 1, 0.0)), "Friday, January 1");
    }

    #[test]
    fn the_section_header_is_uppercase_and_its_chevron_follows_the_collapse() {
        assert_eq!(section_title_shown(), "DAILY NOTE");
        assert_eq!((section_chevron(true), section_chevron(false)), ("chevron.right", "chevron.down"));
    }

    #[test]
    fn the_note_is_the_dated_file_in_daily_notes_and_none_without_a_vault() {
        let p = note_path(Some(Path::new("/v")), at(2026, 12, 26, 12.0)).unwrap();
        assert_eq!(p, PathBuf::from("/v/Daily Notes/2026-12-26.md"));
        assert_eq!(note_path(None, 0.0), None);
    }

    #[test]
    fn a_capture_is_a_timestamped_bullet_on_its_own_line() {
        let now = at(2026, 12, 26, 9.0 + 5.0 / 60.0);
        assert_eq!(capture_line("call back", now), "- 09:05 call back\n");
        assert_eq!(appended(Some("a\n"), "- x\n"), "a\n- x\n");
        assert_eq!(appended(Some("a"), "- x\n"), "a\n- x\n");
        assert_eq!(appended(Some(""), "- x\n"), "\n- x\n");
        assert_eq!(appended(None, "- x\n"), "- x\n");
    }

    #[test]
    fn a_capture_is_written_only_for_today_and_only_when_not_blank() {
        let store = MemoryStore::default();
        let path = PathBuf::from("/v/Daily Notes/2026-12-26.md");
        let now = at(2026, 12, 26, 14.0);
        store.write(&path, "# Today");
        assert!(!append(&store, Some(&path), " \t ", now, now));
        assert!(!append(&store, Some(&path), "x", at(2026, 12, 25, 0.0), now));
        assert!(!append(&store, None, "x", now, now));
        assert_eq!(store.read(&path).unwrap(), "# Today");
        assert!(append(&store, Some(&path), "  note this \n", now, now));
        assert_eq!(store.read(&path).unwrap(), "# Today\n- 14:00 note this \n\n");
    }

    #[test]
    fn after_midnight_the_day_last_drawn_takes_no_capture() {
        let store = MemoryStore::default();
        let drawn = selected_date(at(2026, 12, 26, 23.9), 0);
        let after = at(2026, 12, 27, 0.05);
        assert!(shows_capture(drawn, at(2026, 12, 26, 23.95)));
        assert!(!shows_capture(drawn, after));
        let path = note_path(Some(Path::new("/v")), drawn).unwrap();
        assert!(!append(&store, Some(&path), "late", drawn, after));
        assert_eq!(store.read(&path), None);
        assert_eq!(store.read(Path::new("/v/Daily Notes/2026-12-27.md")), None);
    }

    #[test]
    fn the_file_store_reads_utf8_and_writes_in_place() {
        let dir = TempDir::new("today-store");
        let path = dir.path().join("n.md");
        assert_eq!(FileNoteStore.read(&path), None);
        FileNoteStore.write(&path, "é\n");
        assert_eq!(load(&FileNoteStore, Some(&path)).as_deref(), Some("é\n"));
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(FileNoteStore.read(&path), None);
        assert_eq!(load(&FileNoteStore, None), None);
        // No folder: the write fails and is ignored, as `try?` does.
        FileNoteStore.write(&dir.path().join("missing/n.md"), "x");
    }

    #[test]
    fn today_s_missing_note_is_made_and_another_day_s_is_not() {
        let dir = TempDir::new("today-ensure");
        let service = Mutex::new(VaultProjectService::shared_locator());
        let now = at(2026, 12, 26, 10.0);
        assert_eq!(ensure(dir.path(), at(2026, 12, 25, 0.0), now, &service), None);
        let (path, projects) = ensure(dir.path(), selected_date(now, 0), now, &service).unwrap();
        assert_eq!(path, dir.path().join("Daily Notes/2026-12-26.md"));
        assert_eq!(projects, 0);
        assert!(std::fs::read_to_string(&path).unwrap().contains("2026"));
        // Already there: nothing is written again.
        assert_eq!(ensure(dir.path(), now, now, &service), None);
        assert_eq!(created_log_line(now, 3), "Created daily note: 2026-12-26 from 3 projects");
    }

    /// A Mac set to the Buddhist calendar: `yyyy-MM-dd` gives the year
    /// 543 ahead (a made-up stand-in for Foundation's formatter).
    struct Buddhist;

    impl crate::dates::LocaleDates for Buddhist {
        fn pattern(&self, format: &str, t: f64) -> String {
            assert_eq!(format, "yyyy-MM-dd");
            let (y, rest) = crate::vault::local_ymd(t).split_once('-').map(|(y, r)| (y.parse::<i32>().unwrap(), r.to_string())).unwrap();
            format!("{}-{rest}", y + 543)
        }
        fn full_date(&self, _t: f64) -> String {
            unreachable!()
        }
        fn abbreviated_date_short_time(&self, _t: f64) -> String {
            unreachable!()
        }
        fn relative_abbreviated(&self, _d: f64, _now: f64) -> String {
            unreachable!()
        }
    }

    #[test]
    fn the_created_log_line_names_the_note_by_the_date_its_file_is_named_by() {
        // Swift logs `dateStr`, the locale formatter's string that names the
        // file, so a Buddhist year shows in both alike.
        crate::dates::install_on_this_thread(Box::new(Buddhist));
        let t = at(2026, 12, 26, 10.0);
        let path = crate::vault::manager::daily_note_path(Path::new("/v"), t);
        assert_eq!(path, Path::new("/v/Daily Notes/2569-12-26.md"));
        assert_eq!(created_log_line(t, 3), "Created daily note: 2569-12-26 from 3 projects");
    }

    #[test]
    fn a_started_service_with_no_projects_is_scanned_and_publishes_them() {
        let dir = TempDir::new("today-ensure-publish");
        let service = Mutex::new(VaultProjectService::shared_locator());
        service.lock().unwrap().start(Some(dir.path().to_path_buf()));
        assert!(service.lock().unwrap().projects().is_empty());
        let folder = dir.path().join("Made Up");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Tasks.md"), "---\nproject: Made Up\nstatus: active\n---\n\n## Active\n- [ ] a made-up task\n").unwrap();
        let now = at(2026, 12, 26, 10.0);
        let (path, projects) = ensure(dir.path(), now, now, &service).unwrap();
        assert_eq!(projects, 1);
        assert_eq!(service.lock().unwrap().projects().len(), 1);
        assert!(std::fs::read_to_string(&path).unwrap().contains("### Made Up"));
    }

    #[test]
    fn the_window_note_is_named_by_its_file_under_daily_notes() {
        let n = window_note(Path::new("/v/Daily Notes/2026-12-26.md"), Some(5.0));
        assert_eq!(n.name, "2026-12-26.md");
        assert_eq!(n.path, "/v/Daily Notes/2026-12-26.md");
        assert_eq!(n.relative_path, "Daily Notes/2026-12-26.md");
        assert!(!n.is_directory);
        assert_eq!(n.modification_date, Some(5.0));
    }
}
