//! EditorPanelManager.swift and EditorView.swift: the inline editor's
//! panels. Each `.loupeedit` request handed to the helper is read, deleted
//! and shown as a floating panel at the mouse; Send pastes the trimmed text
//! into the request's pane and closes the panel, Cancel closes it. The text
//! is never written back to its file.

use std::path::Path;

use crate::askbox::edit_request::{self, EditRequest, Failure, FILE_EXTENSION};
use crate::shell::panel::{behavior, level, style, WindowSpec};
use crate::terminal::wezterm::{self, WezTermCli};

// MARK: - Layout and texts

pub const WIDTH: f64 = 640.0;
pub const INITIAL_HEIGHT: f64 = 300.0;
/// `textInset`.
pub const TEXT_INSET: (f64, f64) = (16.0, 14.0);
/// The system font at 15, lines 4 apart.
pub const FONT_SIZE: f64 = 15.0;
pub const LINE_SPACING: f64 = 4.0;
/// The button bar below the text, its divider included.
pub const BAR_HEIGHT: f64 = 52.0;
/// The bar: 10 between items, 14 at the sides.
pub const BAR_SPACING: f64 = 10.0;
pub const BAR_SIDE_PADDING: f64 = 14.0;
/// The error: three lines at most.
pub const ERROR_LINES: usize = 3;
/// The width `textHeight` lays the text out in: the panel's less the
/// insets. Its `NSTextContainer` keeps the default 5 point line fragment
/// padding, which the text view sets to 0, so the measure wraps a little
/// narrower than the view does (kept as Swift has it).
pub const MEASURE_WIDTH: f64 = WIDTH - 2.0 * TEXT_INSET.0;
pub const MEASURE_LINE_FRAGMENT_PADDING: f64 = 5.0;

pub const CANCEL_TEXT: &str = "Cancel";
pub const CANCEL_TIP: &str = "Close without sending (Escape)";
pub const SEND_TEXT: &str = "Send";
pub const SEND_TIP: &str = "Paste into the pane, without pressing Return (Command-Return)";
pub const EMPTY_ERROR: &str = "The text is empty: nothing to send.";

/// The chrome `EditRequest.height` adds to the text: both insets and the bar.
pub fn chrome() -> f64 {
    2.0 * TEXT_INSET.1 + BAR_HEIGHT
}

/// The panel's content height for text laid out `text_height` tall:
/// `max(usedRect.height, font.boundingRectForFont.height)`, then the room
/// around it.
pub fn content_height(used_height: f64, font_line_height: f64) -> f64 {
    edit_request::height(used_height.max(font_line_height), chrome())
}

/// The panel: titled, closable and resizable (not a nonactivating panel,
/// so it takes typing), floating on every space.
pub fn window_spec() -> WindowSpec {
    WindowSpec {
        content_size: (WIDTH, INITIAL_HEIGHT),
        style_mask: style::TITLED | style::CLOSABLE | style::RESIZABLE,
        defer: false,
        level: level::FLOATING,
        floating_panel: true,
        hides_on_deactivate: false,
        tool_tips_when_inactive: false,
        released_when_closed: false,
        collection_behavior: behavior::CAN_JOIN_ALL_SPACES | behavior::FULL_SCREEN_AUXILIARY,
        opaque: true,
        has_shadow: true,
        titlebar_transparent: false,
        title_hidden: false,
        window_buttons_hidden: false,
        movable_by_background: false,
        min_size: Some((360.0, 200.0)),
    }
}

/// `NSMouseInRect(point, rect, false)`: inside, the bottom and right edges
/// left out and the top edge kept (an unflipped view's rule). `rect` is x,
/// y, width, height.
pub fn mouse_in_rect(point: (f64, f64), rect: (f64, f64, f64, f64)) -> bool {
    let (x, y, w, h) = rect;
    point.0 >= x && point.0 < x + w && point.1 > y && point.1 <= y + h
}

// MARK: - Opening the requests

/// `URL.path` of an absolute URL string: the path after the scheme and any
/// authority, before a query or fragment, percent-decoded, without a
/// trailing slash (but "/" kept).
pub fn url_path(url: &str) -> String {
    let rest = match crate::shell::urls::scheme(url) {
        Some(s) => &url[s.len() + 1..],
        None => url,
    };
    let rest = match rest.strip_prefix("//") {
        Some(r) => r.find('/').map_or("", |i| &r[i..]),
        None => rest,
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let mut path = percent_decoded(&rest[..end]);
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    path
}

fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `url.isFileURL && url.pathExtension == "loupeedit"`: the request file's
/// path, or the log line for a URL that is not one.
pub fn request_path(url: &str) -> Result<String, String> {
    let path = url_path(url);
    let is_file = crate::shell::urls::scheme(url).is_some_and(|s| s.eq_ignore_ascii_case("file"));
    let ext = Path::new(&path).extension().map(|e| e.to_string_lossy().into_owned());
    if is_file && ext.as_deref() == Some(FILE_EXTENSION) {
        Ok(path)
    } else {
        Err(format!("Not an edit request, ignored: {path}"))
    }
}

/// `open(urls:)` for one request file: read once and deleted whatever it
/// holds (so a request is never shown twice, and a bad one does not pile up
/// in the requests folder), then parsed. The request, or the log line.
pub fn take_request(path: &str) -> Result<EditRequest, String> {
    let data = std::fs::read(path).map_err(|e| format!("Edit request not read: {path}: {}", super::read_error_text(Path::new(path), &e)))?;
    let _ = std::fs::remove_file(path);
    let name = crate::procs::last_path_component(path);
    edit_request::parse(&data).map_err(|f| match f {
        Failure::UnknownVersion(v) => format!("Edit request of unknown version {v}, ignored: {name}"),
        Failure::Malformed => format!("Malformed edit request, ignored: {name}"),
    })
}

/// The text a panel opens on, or the log line (and a beep) when it is not
/// read as UTF-8: the error's `localizedDescription`, as the note window
/// shows it.
pub fn read_text(request: &EditRequest) -> Result<String, String> {
    let file = &request.file;
    super::read_utf8(std::path::Path::new(file)).map_err(|e| format!("Edit text not read: {file}: {e}"))
}

// MARK: - Send

/// `EditorModel`: the text as Ben edits it, and the Send in progress or
/// its error.
#[derive(Clone, Debug, PartialEq)]
pub struct EditorModel {
    pub pane_id: i64,
    pub text: String,
    pub sending: bool,
    pub error: Option<String>,
}

/// What a Send asks of the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum SendStep {
    /// A send is already running.
    Ignored,
    /// Nothing to send; the error shows.
    Empty,
    /// Paste this text into this pane off the main thread.
    Paste { text: String, pane_id: i64 },
}

/// When the paste is done.
#[derive(Clone, Debug, PartialEq)]
pub enum SendOutcome {
    /// Close the panel and bring Loupe forward.
    Close,
    /// Keep the panel open; log this line.
    Failed { log: String },
}

impl EditorModel {
    pub fn new(request: &EditRequest, text: String) -> EditorModel {
        EditorModel { pane_id: request.pane_id, text, sending: false, error: None }
    }

    /// `send(_:file:)` up to the paste.
    pub fn begin_send(&mut self) -> SendStep {
        if self.sending {
            return SendStep::Ignored;
        }
        let text = edit_request::trimmed_for_send(&self.text);
        if text.is_empty() {
            self.error = Some(EMPTY_ERROR.to_string());
            return SendStep::Empty;
        }
        let text = text.to_string();
        self.error = None;
        self.sending = true;
        SendStep::Paste { text, pane_id: self.pane_id }
    }

    /// Back on the main thread with the paste's error, if any.
    pub fn finish_send(&mut self, error: Option<String>) -> SendOutcome {
        self.sending = false;
        match error {
            Some(e) => {
                let log = format!("Edit not sent to pane {}: {e}", self.pane_id);
                self.error = Some(format!("Not sent: {e}"));
                SendOutcome::Failed { log }
            }
            None => SendOutcome::Close,
        }
    }
}

/// The paste itself: `WezTerm.sendText`.
pub fn paste(cli: &dyn WezTermCli, text: &str, pane_id: i64) -> Option<String> {
    wezterm::send_text(cli, text, pane_id)
}

/// The text view's commands: Escape (and completion) cancel, Command-Return
/// sends, everything else is the text view's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Cancel,
    Send,
    Other,
}

pub fn command(selector: &str, command_down: bool) -> Command {
    match selector {
        "cancelOperation:" | "complete:" => Command::Cancel,
        "insertNewline:" if command_down => Command::Send,
        _ => Command::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    #[test]
    fn the_mouse_is_on_a_screen_by_its_top_edge_but_not_its_bottom_or_right() {
        let screen = (0.0, 0.0, 100.0, 50.0);
        assert!(mouse_in_rect((0.0, 50.0), screen));
        assert!(!mouse_in_rect((0.0, 0.0), screen));
        assert!(!mouse_in_rect((100.0, 10.0), screen));
        assert!(mouse_in_rect((99.5, 0.5), screen));
    }

    fn request(file: &str) -> EditRequest {
        EditRequest { version: 1, pane_id: 7, file: file.into(), shown: "~/x.edit.md".into(), remote: false }
    }

    #[test]
    fn only_a_file_url_ending_in_loupeedit_is_a_request() {
        assert_eq!(request_path("file:///tmp/Edit%20Requests/a.loupeedit").as_deref(), Ok("/tmp/Edit Requests/a.loupeedit"));
        assert_eq!(request_path("file://localhost/tmp/a.loupeedit").as_deref(), Ok("/tmp/a.loupeedit"));
        assert_eq!(request_path("file:///tmp/a.txt"), Err("Not an edit request, ignored: /tmp/a.txt".into()));
        assert_eq!(request_path("https://claude.ai/code/x/"), Err("Not an edit request, ignored: /code/x".into()));
        assert_eq!(request_path("file:///tmp/.loupeedit"), Err("Not an edit request, ignored: /tmp/.loupeedit".into()));
    }

    #[test]
    fn a_url_s_path_drops_its_query_and_keeps_the_root() {
        assert_eq!(url_path("file:///a/b?x=1#y"), "/a/b");
        assert_eq!(url_path("file:///"), "/");
        assert_eq!(url_path("file:///a%2"), "/a%2");
    }

    #[test]
    fn a_request_is_read_once_and_deleted_even_when_bad() {
        let dir = TempDir::new("edit-take");
        let good = dir.path().join("g.loupeedit");
        let body = format!(r#"{{"version":1,"pane_id":3,"file":"/t/a.edit.md","shown":"a","remote":false}}"#);
        std::fs::write(&good, body).unwrap();
        let r = take_request(good.to_str().unwrap()).unwrap();
        assert_eq!((r.pane_id, r.file.as_str()), (3, "/t/a.edit.md"));
        assert!(!good.exists());

        let newer = dir.path().join("n.loupeedit");
        std::fs::write(&newer, r#"{"version":9}"#).unwrap();
        assert_eq!(take_request(newer.to_str().unwrap()), Err("Edit request of unknown version 9, ignored: n.loupeedit".into()));
        assert!(!newer.exists());

        let bad = dir.path().join("b.loupeedit");
        std::fs::write(&bad, "nope").unwrap();
        assert_eq!(take_request(bad.to_str().unwrap()), Err("Malformed edit request, ignored: b.loupeedit".into()));

        let gone = dir.path().join("gone.loupeedit");
        let gone = gone.to_str().unwrap();
        assert_eq!(
            take_request(gone),
            Err(format!("Edit request not read: {gone}: The file “gone.loupeedit” couldn’t be opened because there is no such file."))
        );
    }

    #[test]
    fn the_text_is_read_as_utf8_or_the_panel_is_not_opened() {
        let dir = TempDir::new("edit-text");
        let f = dir.path().join("a.edit.md");
        std::fs::write(&f, "hello\n").unwrap();
        assert_eq!(read_text(&request(f.to_str().unwrap())).as_deref(), Ok("hello\n"));
        std::fs::write(&f, [0xffu8]).unwrap();
        let file = f.to_str().unwrap();
        assert_eq!(
            read_text(&request(file)),
            Err(format!("Edit text not read: {file}: The file “a.edit.md” couldn’t be opened using text encoding Unicode (UTF-8)."))
        );
        let gone = dir.path().join("gone.edit.md");
        let gone = gone.to_str().unwrap();
        assert_eq!(
            read_text(&request(gone)),
            Err(format!("Edit text not read: {gone}: The file “gone.edit.md” couldn’t be opened because there is no such file."))
        );
    }

    #[test]
    fn send_pastes_the_trimmed_text_once_at_a_time() {
        let mut m = EditorModel::new(&request("/t/a.edit.md"), "fix this \n\n".into());
        assert_eq!(m.begin_send(), SendStep::Paste { text: "fix this".into(), pane_id: 7 });
        assert!(m.sending);
        assert_eq!(m.begin_send(), SendStep::Ignored);
        assert_eq!(m.finish_send(None), SendOutcome::Close);
        assert!(!m.sending);
    }

    #[test]
    fn an_empty_text_or_a_failed_paste_keeps_the_panel_with_its_error() {
        let mut m = EditorModel::new(&request("/t/a.edit.md"), " \n".into());
        assert_eq!(m.begin_send(), SendStep::Empty);
        assert_eq!(m.error.as_deref(), Some(EMPTY_ERROR));
        m.text = "x".into();
        assert!(matches!(m.begin_send(), SendStep::Paste { .. }));
        assert_eq!(m.error, None);
        assert_eq!(m.finish_send(Some("no pane".into())), SendOutcome::Failed { log: "Edit not sent to pane 7: no pane".into() });
        assert_eq!(m.error.as_deref(), Some("Not sent: no pane"));
    }

    #[test]
    fn escape_cancels_and_command_return_sends() {
        assert_eq!(command("cancelOperation:", false), Command::Cancel);
        assert_eq!(command("complete:", false), Command::Cancel);
        assert_eq!(command("insertNewline:", true), Command::Send);
        assert_eq!(command("insertNewline:", false), Command::Other);
        assert_eq!(command("deleteBackward:", true), Command::Other);
    }

    #[test]
    fn the_panel_is_as_tall_as_its_text_between_two_and_six_hundred() {
        assert_eq!(chrome(), 80.0);
        assert_eq!(content_height(10.0, 18.0), 200.0);
        assert_eq!(content_height(300.5, 18.0), 381.0);
        assert_eq!(content_height(2000.0, 18.0), 600.0);
        let s = window_spec();
        assert_eq!((s.content_size, s.min_size), ((640.0, 300.0), Some((360.0, 200.0))));
        assert_eq!(s.style_mask & style::NONACTIVATING_PANEL, 0);
    }
}
