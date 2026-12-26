//! The launcher's window: a search field over up to eight result rows that
//! opens the chosen app. Ported from LoupeLauncher/LauncherPanel.swift.
//!
//! The window is built once at launch and kept, so showing it is a move, an
//! order-front and an alpha change, never a window being made (the plan's
//! speed bar: as fast as Raycast at the hotkey and at each keystroke). The
//! panel is the field alone until a query matches, as Raycast's is.
//!
//! Here, and tested: the sizes, the layout for a number of rows with the top
//! edge kept, the placement on the screen under the mouse, the keys, the
//! selection, and the order of opening (hide, record the use, save it, then
//! open). The window sits behind [`PanelWindow`], and its real
//! implementation is macOS interface code deferred to the Launcher's shell:
//! a borderless, nonactivating, full-size-content NSPanel subclass that can
//! become key and never main, level modalPanel, floating, not hidden on
//! deactivate, clear and shadowed, no animation, collection behavior
//! canJoinAllSpaces, fullScreenAuxiliary, transient and ignoresCycle; an
//! NSVisualEffectView (material popover, behind window, active, corner
//! radius 12); the field (borderless, no background or focus ring, system
//! font 24 light, placeholder "Open an app", single line, scrolling); a
//! separator box; a plain, headerless table of 44 point rows whose row view
//! stays emphasized (the selection stays blue while the field has the
//! keyboard), each row a 32 point icon at (10,6), the name at 15 pt and
//! "Running" right-aligned at 12 pt in the secondary label color; the
//! warm-up off screen at (-10000, -10000) with alpha 0; hiding when the
//! panel resigns key; and the icons, cached per path and preloaded once as
//! 64 pixel bitmaps drawn at 32 points. The two timing log lines (hotkey to
//! shown, keystroke to results) are not ported.
//!
//! [`AppOpener`] is how the chosen app comes forward. Swift calls
//! `NSWorkspace.openApplication(at:configuration:)` with `activates` true:
//! Launch Services brings it forward, running or not, as a Dock click does,
//! unhidden, its windows in front, and a new window when it has none.
//! `NSRunningApplication.activate` was not used because under macOS 14's
//! cooperative activation an app that is not active (the panel never
//! activates the launcher) may not hand activation on, so a running app
//! stayed behind (Ben, 2026-11-11). The real opener, [`WorkspaceOpener`]
//! (macOS only), makes that same call through objc2: a `/usr/bin/open`
//! child would be one more process that is not active asking for
//! activation, the case that 2026-11-11 found ignored.

use super::app_index::AppIndex;
use super::matcher::{self, Candidate, Defaults, Frecency};
use super::snap_layout::Rect;

pub const WIDTH: f64 = 750.0;
pub const FIELD_HEIGHT: f64 = 64.0;
pub const ROW_HEIGHT: f64 = 44.0;
pub const MAX_ROWS: usize = 8;
pub const PLACEHOLDER: &str = "Open an app";
pub const RUNNING_LABEL: &str = "Running";

/// The frames inside the panel for `rows` result rows (AppKit coordinates,
/// from the panel's bottom left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub height: f64,
    pub field: Rect,
    pub divider_hidden: bool,
    pub divider: Rect,
    pub scroll: Rect,
}

pub fn layout(rows: usize) -> Layout {
    let list_height = if rows == 0 { 0.0 } else { rows as f64 * ROW_HEIGHT + 12.0 };
    let height = FIELD_HEIGHT + list_height;
    Layout {
        height,
        field: Rect::new(20.0, height - FIELD_HEIGHT + 16.0, WIDTH - 40.0, 32.0),
        divider_hidden: rows == 0,
        divider: Rect::new(0.0, list_height, WIDTH, 1.0),
        scroll: Rect::new(8.0, 6.0, WIDTH - 16.0, (list_height - 12.0).max(0.0)),
    }
}

/// The panel's new frame for `height`, its top edge kept (AppKit's origin
/// is the bottom left); None when the height is already right.
pub fn resized(frame: &Rect, height: f64) -> Option<Rect> {
    (frame.height != height).then(|| Rect::new(frame.x, frame.y + frame.height - height, frame.width, height))
}

/// The panel's top left on a screen frame: centered, its top 14% of the
/// screen's height below the screen's top, on whole points.
pub fn top_left(screen: &Rect) -> (f64, f64) {
    ((screen.mid_x() - WIDTH / 2.0).round(), screen.max_y() - (screen.height * 0.14).round())
}

/// `NSMouseInRect(point, rect, false)`: x in [minX, maxX), y in (minY, maxY].
pub fn mouse_in_rect(point: (f64, f64), r: &Rect) -> bool {
    point.0 >= r.min_x() && point.0 < r.max_x() && point.1 > r.min_y() && point.1 <= r.max_y()
}

/// The screen under the mouse, else the main screen (`NSScreen.main`),
/// which may be None.
pub fn screen_for_mouse(mouse: (f64, f64), screens: &[Rect], main: Option<Rect>) -> Option<Rect> {
    screens.iter().find(|s| mouse_in_rect(mouse, s)).copied().or(main)
}

/// The field editor's commands the panel takes; any other passes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `moveDown:`
    Down,
    /// `moveUp:`
    Up,
    /// `insertNewline:`
    Return,
    /// `cancelOperation:`
    Escape,
    Other,
}

/// The window's effects.
pub trait PanelWindow {
    /// Clear the field, show `rows` (none on show), lay out, place the top
    /// left (when there is a screen), alpha 1, make key and order front,
    /// focus the field.
    fn show(&mut self, top_left: Option<(f64, f64)>);
    /// Order out and alpha 0.
    fn hide(&mut self);
    /// Reload the rows, select one (None clears), lay out for their count.
    fn show_rows(&mut self, rows: &[Candidate], selected: Option<usize>);
}

/// Opens an app bundle, bringing it forward.
pub trait AppOpener {
    fn open_application(&mut self, path: &str);
}

/// What Swift logs when Launch Services cannot open the app.
pub fn open_failed_line(path: &str, error: &str) -> String {
    format!("cannot open {path}: {error}")
}

/// The real [`AppOpener`]: `NSWorkspace.shared.openApplication(at:
/// configuration:)` with `activates` true, as Swift calls it. The call
/// returns at once; the completion handler, on a queue of Launch Services'
/// choosing, writes [`open_failed_line`] with the error's localized
/// description to stderr, where Swift's os.Logger writes it at error level
/// (os.Logger itself is the shell's).
#[cfg(target_os = "macos")]
pub struct WorkspaceOpener;

#[cfg(target_os = "macos")]
impl AppOpener for WorkspaceOpener {
    fn open_application(&mut self, path: &str) {
        use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
        use objc2_foundation::{NSError, NSString, NSURL};
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setActivates(true);
        let owned = path.to_string();
        let done = block2::RcBlock::new(move |_app: *mut NSRunningApplication, error: *mut NSError| {
            // SAFETY: Launch Services hands the handler a valid NSError or nil.
            if let Some(error) = unsafe { error.as_ref() } {
                eprintln!("{}", open_failed_line(&owned, &error.localizedDescription().to_string()));
            }
        });
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&url, &config, Some(&done));
    }
}

pub struct LauncherController<W: PanelWindow, O: AppOpener, D: Defaults> {
    window: W,
    opener: O,
    defaults: D,
    frecency: Frecency,
    results: Vec<Candidate>,
    /// `table.selectedRow`, None for -1.
    selected: Option<usize>,
    shown: bool,
}

impl<W: PanelWindow, O: AppOpener, D: Defaults> LauncherController<W, O, D> {
    pub fn new(window: W, opener: O, defaults: D) -> Self {
        let frecency = Frecency::from_defaults(&defaults);
        Self { window, opener, defaults, frecency, results: Vec::new(), selected: None, shown: false }
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }
    pub fn results(&self) -> &[Candidate] {
        &self.results
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn window(&self) -> &W {
        &self.window
    }
    pub fn frecency(&self) -> &Frecency {
        &self.frecency
    }

    /// Command-Space.
    pub fn toggle(&mut self, mouse: (f64, f64), screens: &[Rect], main: Option<Rect>) {
        if self.shown {
            self.hide()
        } else {
            self.show(mouse, screens, main)
        }
    }

    /// The query clears on each show.
    pub fn show(&mut self, mouse: (f64, f64), screens: &[Rect], main: Option<Rect>) {
        self.results.clear();
        self.selected = None;
        self.window.show(screen_for_mouse(mouse, screens, main).map(|s| top_left(&s)));
        self.shown = true;
    }

    pub fn hide(&mut self) {
        if !self.shown {
            return;
        }
        self.shown = false;
        self.window.hide();
    }

    /// `windowDidResignKey`.
    pub fn did_resign_key(&mut self) {
        self.hide();
    }

    /// The field changed: rank, select the first row when there is one.
    pub fn text_changed(&mut self, query: &str, index: &AppIndex, now: f64) {
        let f = &self.frecency;
        self.results = matcher::rank(query, index.candidates(), MAX_ROWS, |c| f.bonus(&c.path, now));
        self.selected = if self.results.is_empty() { None } else { Some(0) };
        self.window.show_rows(&self.results, self.selected);
    }

    /// True when the panel took the key.
    pub fn key(&mut self, key: Key, now: f64) -> bool {
        match key {
            Key::Down => self.move_selection(1),
            Key::Up => self.move_selection(-1),
            Key::Return => self.open_selected(now),
            Key::Escape => self.hide(),
            Key::Other => return false,
        }
        true
    }

    /// A click on a row (the table's action, after it selected the row).
    pub fn clicked(&mut self, row: Option<usize>, now: f64) {
        self.selected = row;
        self.open_selected(now);
    }

    fn move_selection(&mut self, by: i64) {
        if self.results.is_empty() {
            return;
        }
        let current = self.selected.map_or(-1, |s| s as i64);
        let row = (current + by).clamp(0, self.results.len() as i64 - 1) as usize;
        self.selected = Some(row);
        self.window.show_rows(&self.results, self.selected);
    }

    fn open_selected(&mut self, now: f64) {
        let Some(c) = self.selected.and_then(|r| self.results.get(r)).cloned() else { return };
        self.hide();
        self.frecency.record(&c.path, now);
        self.frecency.save_to(&mut self.defaults);
        self.opener.open_application(&c.path);
    }
}

/// The row's right-hand label.
pub fn running_label(index: &AppIndex, path: &str) -> &'static str {
    if index.running().contains(path) { RUNNING_LABEL } else { "" }
}

#[cfg(test)]
mod tests {
    use super::super::app_index::{BundleInfo, DisplayNames, RunningApp};
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn the_panel_is_the_field_alone_until_a_query_matches() {
        let none = layout(0);
        assert_eq!(none.height, 64.0);
        assert!(none.divider_hidden);
        assert_eq!(none.field, Rect::new(20.0, 16.0, 710.0, 32.0));
        assert_eq!(none.scroll.height, 0.0);
        let three = layout(3);
        assert_eq!(three.height, 64.0 + 3.0 * 44.0 + 12.0);
        assert!(!three.divider_hidden);
        assert_eq!(three.divider, Rect::new(0.0, 144.0, 750.0, 1.0));
        assert_eq!(three.scroll, Rect::new(8.0, 6.0, 734.0, 132.0));
        assert_eq!(three.field.y, 144.0 + 16.0);
    }

    #[test]
    fn a_resize_keeps_the_top_edge() {
        let f = Rect::new(100.0, 700.0, 750.0, 64.0);
        let grown = resized(&f, 208.0).unwrap();
        assert_eq!(grown.max_y(), f.max_y());
        assert_eq!(grown.height, 208.0);
        assert_eq!(resized(&f, 64.0), None);
    }

    #[test]
    fn the_panel_sits_centered_near_the_top_of_the_screen_under_the_mouse() {
        let primary = Rect::new(0.0, 0.0, 1470.0, 956.0);
        let right = Rect::new(1470.0, 0.0, 1920.0, 1080.0);
        assert_eq!(top_left(&primary), (360.0, 956.0 - 134.0));
        assert_eq!(screen_for_mouse((2000.0, 500.0), &[primary, right], Some(primary)), Some(right));
        // AppKit's mouse test: the bottom edge is outside, the top inside.
        assert!(!mouse_in_rect((10.0, 0.0), &primary));
        assert!(mouse_in_rect((10.0, 956.0), &primary));
        assert!(!mouse_in_rect((1470.0, 10.0), &primary));
        assert_eq!(screen_for_mouse((-50.0, -50.0), &[primary, right], Some(right)), Some(right));
        assert_eq!(screen_for_mouse((-50.0, -50.0), &[primary], None), None);
    }

    #[derive(Default)]
    struct Window {
        calls: Vec<String>,
    }
    impl PanelWindow for Window {
        fn show(&mut self, top_left: Option<(f64, f64)>) {
            self.calls.push(format!("show {top_left:?}"));
        }
        fn hide(&mut self) {
            self.calls.push("hide".into());
        }
        fn show_rows(&mut self, rows: &[Candidate], selected: Option<usize>) {
            self.calls.push(format!("rows {} {selected:?}", rows.len()));
        }
    }
    #[test]
    fn a_failed_open_is_logged_as_swift_logs_it() {
        assert_eq!(
            open_failed_line("/Applications/Gone.app", "The application can't be opened."),
            "cannot open /Applications/Gone.app: The application can't be opened."
        );
    }

    #[derive(Default)]
    struct Opener(Vec<String>);
    impl AppOpener for Opener {
        fn open_application(&mut self, path: &str) {
            self.0.push(path.to_string());
        }
    }
    #[derive(Default)]
    struct Suite(HashMap<String, Vec<u8>>);
    impl Defaults for Suite {
        fn data(&self, key: &str) -> Option<Vec<u8>> {
            self.0.get(key).cloned()
        }
        fn set_data(&mut self, key: &str, data: Vec<u8>) {
            self.0.insert(key.into(), data);
        }
    }
    struct NoInfo;
    impl BundleInfo for NoInfo {
        fn info_dictionary(&self, _: &str) -> Option<plist::Dictionary> {
            None
        }
    }
    struct FileNames;
    impl DisplayNames for FileNames {
        fn display_name(&self, path: &str) -> String {
            path.rsplit('/').next().unwrap().to_string()
        }
    }

    fn index() -> AppIndex {
        let mut i = AppIndex::default();
        let paths: Vec<String> =
            ["Mail", "Maps", "Messages", "Safari"].iter().map(|n| format!("/Applications/{n}.app")).collect();
        i.gathered(&paths, &NoInfo, &FileNames, &[]);
        i
    }

    const SCREEN: Rect = Rect::new(0.0, 0.0, 1470.0, 956.0);

    #[test]
    fn typing_ranks_and_selects_the_first_row_and_the_keys_move_and_open() {
        let idx = index();
        let mut p = LauncherController::new(Window::default(), Opener::default(), Suite::default());
        p.toggle((10.0, 10.0), &[SCREEN], None);
        assert!(p.is_shown());
        p.text_changed("ma", &idx, 0.0);
        let names: Vec<&str> = p.results().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Mail", "Maps", "Messages"]);
        assert_eq!(p.selected(), Some(0));
        assert!(p.key(Key::Up, 0.0));
        assert_eq!(p.selected(), Some(0), "the selection stops at the first row");
        p.key(Key::Down, 0.0);
        p.key(Key::Down, 0.0);
        p.key(Key::Down, 0.0);
        assert_eq!(p.selected(), Some(2), "and at the last");
        assert!(!p.key(Key::Other, 0.0));
        assert!(p.key(Key::Return, 1000.0));
        assert!(!p.is_shown());
        assert_eq!(p.opener.0, ["/Applications/Messages.app"]);
        assert_eq!(p.frecency().bonus("/Applications/Messages.app", 1000.0), 15);
        assert!(p.defaults.0.contains_key("LauncherUses"), "the use is saved before the app opens");
        assert_eq!(
            p.window().calls,
            ["show Some((360.0, 822.0))", "rows 3 Some(0)", "rows 3 Some(0)", "rows 3 Some(1)", "rows 3 Some(2)", "rows 3 Some(2)", "hide"]
        );
    }

    #[test]
    fn escape_and_resigning_key_hide_and_nothing_opens_without_a_row() {
        let idx = index();
        let mut p = LauncherController::new(Window::default(), Opener::default(), Suite::default());
        p.show((10.0, 10.0), &[SCREEN], None);
        p.text_changed("zzz", &idx, 0.0);
        assert_eq!(p.selected(), None);
        p.key(Key::Down, 0.0);
        assert_eq!(p.selected(), None, "no rows, no selection");
        p.key(Key::Return, 0.0);
        assert!(p.is_shown() && p.opener.0.is_empty());
        p.key(Key::Escape, 0.0);
        assert!(!p.is_shown());
        p.did_resign_key();
        assert_eq!(p.window().calls.iter().filter(|c| *c == "hide").count(), 1, "hiding twice orders out once");
        // A shown panel's query is cleared on the next show.
        p.show((10.0, 10.0), &[SCREEN], None);
        assert!(p.results().is_empty());
    }

    #[test]
    fn a_click_opens_its_row_and_the_frecency_comes_from_the_defaults() {
        let idx = index();
        let mut d = Suite::default();
        let mut f = Frecency::default();
        f.record("/Applications/Maps.app", 0.0);
        f.save_to(&mut d);
        let mut p = LauncherController::new(Window::default(), Opener::default(), d);
        p.show((10.0, 10.0), &[SCREEN], None);
        p.text_changed("ma", &idx, 0.0);
        assert_eq!(p.results()[0].name, "Maps", "a recorded use ranks Maps over Mail");
        p.clicked(Some(1), 0.0);
        assert_eq!(p.opener.0, ["/Applications/Mail.app"]);
    }

    #[test]
    fn a_running_app_is_labelled_running() {
        let mut idx = index();
        idx.running_changed(&[RunningApp {
            regular: true,
            bundle_path: Some("/Applications/Mail.app".into()),
            localized_name: Some("Mail".into()),
        }]);
        assert_eq!(running_label(&idx, "/Applications/Mail.app"), "Running");
        assert_eq!(running_label(&idx, "/Applications/Maps.app"), "");
    }
}
