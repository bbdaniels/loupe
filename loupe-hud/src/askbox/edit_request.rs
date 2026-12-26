//! `EditRequest`: a request from Loupe to edit a passage in place (the
//! inline editor, Ben, 2026-11-09). Claude writes the passage to a file
//! ending `.edit.md` and prints its path; a click on that path in a Loupe
//! pane writes one of these as JSON to
//! `~/Library/Caches/Loupe/edits/requests/<unique>.loupeedit` and opens it
//! with LoupeHUD. LoupeHUD shows the text in an editor panel and Send pastes
//! the edited text into the pane.
//!
//! The parsing, the title, the trim and the placement; the panel that runs
//! them belongs to the interface slices. Ported from
//! helpers/LoupeHUD/Services/EditRequest.swift. Geometry is AppKit's, y up,
//! in plain structs for `CGPoint`, `CGSize` and `CGRect`.

use crate::procs::{json_decoder_input, json_int};
use crate::sessions::swift_has_suffix;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

/// The one version LoupeHUD reads. A request of any other version is
/// ignored, so a Loupe that changed the format cannot be misread.
pub const CURRENT_VERSION: i64 = 1;
/// The extension of a request file, declared in Info.plist.
pub const FILE_EXTENSION: &str = "loupeedit";
/// The suffix that marks a passage to edit; dropped from the title.
pub const TEXT_SUFFIX: &str = ".edit.md";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditRequest {
    pub version: i64,
    /// The WezTerm mux pane the path was clicked in, where Send pastes
    /// (`pane_id`).
    pub pane_id: i64,
    /// The absolute local path of the text (for an iMac pane, Loupe's copy).
    pub file: String,
    /// The path as the pane showed it.
    pub shown: String,
    /// Whether the path was on another machine (an iMac pane).
    pub remote: bool,
}

/// Why a request file was not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Malformed,
    UnknownVersion(i64),
}

/// `JSONDecoder`'s `Int`: as in the earlier slices, a float with an exact
/// integer value is taken.
fn int(obj: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    json_int(obj.get(key)?)
}

/// The request in `data`. The version is read first, so a request of a newer
/// version is reported as such even when its other fields changed. The file
/// may be UTF-8, UTF-16 or UTF-32, with or without a BOM, as `JSONDecoder`
/// reads it ([`json_decoder_input`]).
pub fn parse(data: &[u8]) -> Result<EditRequest, Failure> {
    let Some(data) = json_decoder_input(data) else { return Err(Failure::Malformed) };
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&data) else { return Err(Failure::Malformed) };
    let Some(version) = int(&obj, "version") else { return Err(Failure::Malformed) };
    if version != CURRENT_VERSION {
        return Err(Failure::UnknownVersion(version));
    }
    let string = |k: &str| obj.get(k).and_then(Value::as_str).map(str::to_string);
    let request = (|| {
        Some(EditRequest {
            version,
            pane_id: int(&obj, "pane_id")?,
            file: string("file")?,
            shown: string("shown")?,
            remote: obj.get("remote")?.as_bool()?,
        })
    })();
    match request {
        Some(r) if r.file.starts_with('/') => Ok(r),
        _ => Err(Failure::Malformed),
    }
}

/// The panel's title: the file's name without `.edit.md` ("intro.edit.md"
/// is "intro"); the whole name when it lacks the suffix.
pub fn title(path: &str) -> String {
    // `(path as NSString).lastPathComponent`, which is "" for "" (the URL
    // form would name the current directory).
    let name = if path.is_empty() { String::new() } else { crate::procs::last_path_component(path) };
    let suffix_count = TEXT_SUFFIX.graphemes(true).count();
    let graphemes: Vec<&str> = name.graphemes(true).collect();
    if !swift_has_suffix(&name, TEXT_SUFFIX) || graphemes.len() <= suffix_count {
        return name;
    }
    graphemes[..graphemes.len() - suffix_count].concat()
}

/// The text Send pastes: the edit without the whitespace and newlines it
/// ends with. Leading text is kept as it is. Swift's `Character.isWhitespace`
/// and `isNewline` test a character's first scalar, so "\r\n" goes as one.
pub fn trimmed_for_send(text: &str) -> &str {
    let mut end = text.len();
    for (i, g) in text.grapheme_indices(true).rev() {
        if !g.chars().next().is_some_and(char::is_whitespace) {
            break;
        }
        end = i;
    }
    &text[..end]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn min_x(&self) -> f64 {
        self.x
    }
    pub fn min_y(&self) -> f64 {
        self.y
    }
    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }
    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }
}

/// Swift's `min` and `max` on two `CGFloat`s.
fn min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}
fn max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// The panel's frame: its top left corner at the mouse, moved only as far as
/// it must be to lie wholly inside the screen's visible frame.
pub fn frame(size: Size, mouse: Point, visible: Rect) -> Rect {
    let width = min(size.width, visible.width);
    let height = min(size.height, visible.height);
    let x = min(max(mouse.x, visible.min_x()), visible.max_x() - width);
    let top = min(max(mouse.y, visible.min_y() + height), visible.max_y());
    Rect { x, y: top - height, width, height }
}

/// The panel's height for text whose laid out height is `text_height`: that
/// plus the room around it, between 200 and 600 points.
pub fn height(text_height: f64, chrome: f64) -> f64 {
    min(max((text_height + chrome).ceil(), 200.0), 600.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_good_request_is_read() {
        let data = r#"{"version":1,"pane_id":7,"file":"/Users/u/Library/Caches/Loupe/edits/files/intro.edit.md",
             "shown":"~/Projects/paper/intro.edit.md","remote":true}"#;
        assert_eq!(
            parse(data.as_bytes()),
            Ok(EditRequest {
                version: 1,
                pane_id: 7,
                file: "/Users/u/Library/Caches/Loupe/edits/files/intro.edit.md".into(),
                shown: "~/Projects/paper/intro.edit.md".into(),
                remote: true
            })
        );
    }

    /// `JSONDecoder` finds a UTF-16 or UTF-32 file, and a BOM, by itself.
    #[test]
    fn a_request_in_utf16_or_utf32_or_with_a_bom_is_read_as_jsondecoder_reads_it() {
        let text = r#"{"version":1,"pane_id":7,"file":"/tmp/café.edit.md","shown":"café.edit.md","remote":false}"#;
        let want = parse(text.as_bytes()).unwrap();
        assert_eq!(want.file, "/tmp/café.edit.md");
        let utf16_le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let utf16_be_bom: Vec<u8> = "\u{feff}".encode_utf16().chain(text.encode_utf16()).flat_map(u16::to_be_bytes).collect();
        let utf32_be: Vec<u8> = text.chars().flat_map(|c| (c as u32).to_be_bytes()).collect();
        let utf8_bom = [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
        for data in [utf16_le, utf16_be_bom, utf32_be, utf8_bom] {
            assert_eq!(parse(&data), Ok(want.clone()));
        }
        // A lone surrogate makes the whole file unreadable.
        let lone: Vec<u8> = [0x7B, 0x22, 0xD800, 0x22, 0x3A, 0x31, 0x7D].iter().flat_map(|u: &u16| u.to_le_bytes()).collect();
        assert_eq!(parse(&lone), Err(Failure::Malformed));
    }

    /// A version LoupeHUD does not know is reported as such, even when its
    /// other fields changed shape.
    #[test]
    fn an_unknown_version_is_refused() {
        assert_eq!(
            parse(br#"{"version":2,"pane_id":7,"file":"/a.edit.md","shown":"a","remote":false}"#),
            Err(Failure::UnknownVersion(2))
        );
        assert_eq!(parse(br#"{"version":3,"panes":[1]}"#), Err(Failure::UnknownVersion(3)));
    }

    #[test]
    fn a_malformed_request_is_refused() {
        for text in [
            "",
            "not json",
            "[]",
            r#"{"pane_id":7,"file":"/a","shown":"a","remote":false}"#,
            r#"{"version":1,"pane_id":"7","file":"/a","shown":"a","remote":false}"#,
            r#"{"version":1,"pane_id":7,"shown":"a","remote":false}"#,
            r#"{"version":1,"pane_id":7,"file":"relative.edit.md","shown":"a","remote":false}"#,
        ] {
            assert_eq!(parse(text.as_bytes()), Err(Failure::Malformed), "{text}");
        }
    }

    #[test]
    fn the_title_drops_the_suffix() {
        assert_eq!(title("/tmp/x/intro.edit.md"), "intro");
        assert_eq!(title("/tmp/x/notes.md"), "notes.md");
        assert_eq!(title("/tmp/x/.edit.md"), ".edit.md");
    }

    /// Only the end is trimmed: Send never presses Return, and the text's own
    /// leading indentation and inner blank lines are kept.
    #[test]
    fn send_trims_only_the_end() {
        assert_eq!(trimmed_for_send("A line.\n\nAnother.  \n\n\t "), "A line.\n\nAnother.");
        assert_eq!(trimmed_for_send("  Indented.\r\n"), "  Indented.");
        assert_eq!(trimmed_for_send("Done."), "Done.");
        assert_eq!(trimmed_for_send(" \n\n"), "");
        assert_eq!(trimmed_for_send("Caf\u{e9}\u{a0}\u{2029}"), "Caf\u{e9}");
    }

    /// The panel's top left corner is at the mouse, moved just enough to
    /// stay on the screen's visible frame.
    #[test]
    fn the_panel_opens_at_the_mouse_on_screen() {
        let visible = Rect { x: 0.0, y: 25.0, width: 1440.0, height: 850.0 };
        let size = Size { width: 640.0, height: 300.0 };
        let rect = |x, y, width, height| Rect { x, y, width, height };
        assert_eq!(frame(size, Point { x: 100.0, y: 800.0 }, visible), rect(100.0, 500.0, 640.0, 300.0));
        assert_eq!(frame(size, Point { x: 1400.0, y: 100.0 }, visible), rect(800.0, 25.0, 640.0, 300.0));
        assert_eq!(frame(size, Point { x: -50.0, y: 900.0 }, visible), rect(0.0, 575.0, 640.0, 300.0));
        assert_eq!(frame(Size { width: 2000.0, height: 1000.0 }, Point { x: 10.0, y: 10.0 }, visible), visible);
    }

    #[test]
    fn the_height_fits_the_text_within_bounds() {
        assert_eq!(height(20.0, 80.0), 200.0);
        assert_eq!(height(300.2, 80.0), 381.0);
        assert_eq!(height(2000.0, 80.0), 600.0);
    }

    #[test]
    fn a_whole_float_counts_as_an_integer_and_extra_keys_are_ignored() {
        let r = parse(br#"{"version":1.0,"pane_id":7.0,"file":"/a","shown":"a","remote":false,"new":1}"#).unwrap();
        assert_eq!((r.version, r.pane_id), (1, 7));
        assert_eq!(parse(br#"{"version":1,"pane_id":7.5,"file":"/a","shown":"a","remote":false}"#), Err(Failure::Malformed));
        assert_eq!(parse(br#"{"version":1,"pane_id":7,"file":"/a","shown":"a","remote":1}"#), Err(Failure::Malformed));
        assert_eq!(FILE_EXTENSION, "loupeedit");
    }
}
