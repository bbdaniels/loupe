//! List item parsing and the checkbox write-back (ObsidianMarkdownView's
//! `isListLine`, `parseListItem` and ObsidianListBlockView). Slice V5's
//! Today view reads its daily note's list lines through these too.

use std::sync::OnceLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

/// One list line, with the line number it came from in the note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsidianListItem {
    pub text: String,
    pub level: usize,
    pub is_ordered: bool,
    /// Some(checked) for a "[ ] " or "[x] " item.
    pub check_state: Option<bool>,
    pub line_number: usize,
}

/// ICU's `\s`, which NSRegularExpression uses: White_Space, as the regex
/// crate's `\s` is (see `crate::vault::icu_space`).
const ICU_SPACE: &str = r"\s";

struct Patterns {
    list: Regex,
    leading_tab: Regex,
    marker: Regex,
    check: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        // listPattern: `^(\s*)([-*•]|\d+[.)]) (\[[ xX]\] )?`; the optional
        // check group cannot change whether a line matches.
        list: Regex::new(&format!(r"^({ICU_SPACE}*)([-*•]|\d+[.)]) (\[[ xX]\] )?")).unwrap(),
        leading_tab: Regex::new(r"^\t").unwrap(),
        marker: Regex::new(r"^([-*•]|\d+[.)]) ").unwrap(),
        check: Regex::new(r"^\[[ xX]\] ").unwrap(),
    })
}

/// `isListLine`: a bullet ("-", "*" or "•") or a number with "." or ")",
/// then a space, after any white space. `\d` is any Unicode digit, as in
/// ICU.
pub fn is_list_line(line: &str) -> bool {
    patterns().list.is_match(line)
}

/// `parseListItem`. Only the first leading tab becomes four spaces; then
/// the leading spaces set the level, two to a level. A tab after the spaces
/// is not stripped, so such a line keeps its marker in its text, unordered
/// and with no checkbox (a Swift oddity, kept).
pub fn parse_list_item(line: &str, line_number: usize) -> ObsidianListItem {
    let p = patterns();
    let trimmed = p.leading_tab.replace(line, "    ").into_owned();
    let stripped_at = trimmed
        .grapheme_indices(true)
        .find(|(_, g)| *g != " ")
        .map_or(trimmed.len(), |(i, _)| i);
    let indent = trimmed[..stripped_at].graphemes(true).count();
    let level = indent / 2;
    let mut text = trimmed[stripped_at..].to_string();
    if let Some(m) = p.marker.find(&text) {
        let is_ordered = m.as_str().chars().next().is_some_and(char::is_numeric);
        text = text[m.end()..].to_string();
        let mut check_state = None;
        if let Some(c) = p.check.find(&text) {
            let mark = c.as_str();
            check_state = Some(mark.contains('x') || mark.contains('X'));
            text = text[c.end()..].to_string();
        }
        return ObsidianListItem { text, level, is_ordered, check_state, line_number };
    }
    ObsidianListItem { text, level, is_ordered: false, check_state: None, line_number }
}

/// `ordinalNumber`: 1 plus the ordered items at the same level directly
/// before this one. The number written in the note is not read, and an
/// item at another level between two ordered items restarts the count (a
/// Swift oddity, kept).
pub fn ordinal_number(items: &[ObsidianListItem], index: usize) -> usize {
    let item = &items[index];
    let mut n = 1;
    let mut i = index;
    while i > 0 && items[i - 1].is_ordered && items[i - 1].level == item.level {
        n += 1;
        i -= 1;
    }
    n
}

/// The marker drawn before an item that has no checkbox: "N." or "•".
pub fn marker_text(items: &[ObsidianListItem], index: usize) -> String {
    if items[index].is_ordered { format!("{}.", ordinal_number(items, index)) } else { "•".into() }
}

/// `toggleCheckbox`'s new note: on the item's line every "[x] " and then
/// every "[X] " becomes "[ ] " when it was checked, else every "[ ] "
/// becomes "[x] ", wherever on the line (so a second box in the text flips
/// too). None when the line is past the note's end.
pub fn toggled_content(raw_content: &str, item: &ObsidianListItem) -> Option<String> {
    let mut lines: Vec<String> = raw_content.split('\n').map(str::to_string).collect();
    let line = lines.get(item.line_number)?;
    let new_line = if item.check_state == Some(true) {
        line.replace("[x] ", "[ ] ").replace("[X] ", "[ ] ")
    } else {
        line.replace("[ ] ", "[x] ")
    };
    lines[item.line_number] = new_line;
    Some(lines.join("\n"))
}

/// Writes a note's new text (`String.write(to:atomically:encoding:)`).
pub trait NoteWriter {
    fn write(&self, path: &str, contents: &str) -> std::io::Result<()>;
}

/// The real writer: an atomic write through the vault's own helper.
pub struct FileNoteWriter;

impl NoteWriter for FileNoteWriter {
    fn write(&self, path: &str, contents: &str) -> std::io::Result<()> {
        crate::vault::write_atomically(std::path::Path::new(path), contents)
    }
}

/// `toggleCheckbox`: the new note, written to `file_path` with its error
/// ignored (Swift's `try?`), and handed back for `onContentChanged`
/// whether or not the write worked.
pub fn toggle_checkbox(
    writer: &dyn NoteWriter,
    file_path: &str,
    raw_content: &str,
    item: &ObsidianListItem,
) -> Option<String> {
    let new_content = toggled_content(raw_content, item)?;
    let _ = writer.write(file_path, &new_content);
    Some(new_content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn item(text: &str, level: usize, ordered: bool, check: Option<bool>, line: usize) -> ObsidianListItem {
        ObsidianListItem { text: text.into(), level, is_ordered: ordered, check_state: check, line_number: line }
    }

    #[test]
    fn bullets_numbers_and_unicode_digits_are_list_lines() {
        for l in ["- a", "* a", "• a", "1. a", "12) a", "  - a", "\t- a", "\u{0663}. a"] {
            assert!(is_list_line(l), "{l:?}");
        }
        for l in ["-a", "1.a", "a. b", "+ a", "--- "] {
            assert!(!is_list_line(l), "{l:?}");
        }
    }

    #[test]
    fn a_vertical_tab_or_next_line_indent_still_makes_a_list_line() {
        // ICU's `\s` is White_Space, which holds U+000B and U+0085.
        assert!(is_list_line("\u{0B}- a"));
        assert!(is_list_line("\u{85}1. a"));
        assert!(!is_list_line("\u{200B}- a"));
    }

    #[test]
    fn a_plain_bullet_parses() {
        assert_eq!(parse_list_item("- milk", 3), item("milk", 0, false, None, 3));
    }

    #[test]
    fn an_ordered_item_parses() {
        assert_eq!(parse_list_item("2) two", 0), item("two", 0, true, None, 0));
    }

    #[test]
    fn checkboxes_parse_checked_in_either_case() {
        assert_eq!(parse_list_item("- [ ] todo", 0).check_state, Some(false));
        assert_eq!(parse_list_item("- [x] done", 0).check_state, Some(true));
        assert_eq!(parse_list_item("- [X] done", 0).text, "done");
    }

    #[test]
    fn two_spaces_make_a_level_and_a_leading_tab_counts_four() {
        assert_eq!(parse_list_item("    - a", 0).level, 2);
        assert_eq!(parse_list_item("   - a", 0).level, 1);
        assert_eq!(parse_list_item("\t- a", 0).level, 2);
    }

    #[test]
    fn a_second_tab_is_not_stripped_and_keeps_the_marker() {
        assert_eq!(parse_list_item("\t\t- a", 0), item("\t- a", 2, false, None, 0));
    }

    #[test]
    fn ordinals_count_ordered_neighbors_at_one_level() {
        let items = vec![
            item("a", 0, true, None, 0),
            item("b", 0, true, None, 1),
            item("s", 1, false, None, 2),
            item("c", 0, true, None, 3),
        ];
        assert_eq!(marker_text(&items, 1), "2.");
        assert_eq!(marker_text(&items, 2), "•");
        assert_eq!(marker_text(&items, 3), "1.");
    }

    #[test]
    fn toggling_checks_and_unchecks_the_line() {
        let raw = "x\n- [ ] a\n- [x] b\n- [X] c";
        assert_eq!(toggled_content(raw, &item("a", 0, false, Some(false), 1)).unwrap(), "x\n- [x] a\n- [x] b\n- [X] c");
        assert_eq!(toggled_content(raw, &item("b", 0, false, Some(true), 2)).unwrap(), "x\n- [ ] a\n- [ ] b\n- [X] c");
        assert_eq!(toggled_content(raw, &item("c", 0, false, Some(true), 3)).unwrap(), "x\n- [ ] a\n- [x] b\n- [ ] c");
    }

    #[test]
    fn toggling_flips_every_box_on_the_line() {
        let raw = "- [ ] see [ ] here";
        assert_eq!(toggled_content(raw, &item("", 0, false, Some(false), 0)).unwrap(), "- [x] see [x] here");
    }

    #[test]
    fn a_line_past_the_end_is_not_toggled() {
        assert_eq!(toggled_content("- [ ] a", &item("a", 0, false, Some(false), 4)), None);
    }

    struct Failing(RefCell<Vec<String>>);
    impl NoteWriter for Failing {
        fn write(&self, path: &str, _contents: &str) -> std::io::Result<()> {
            self.0.borrow_mut().push(path.into());
            Err(std::io::Error::other("read-only"))
        }
    }

    #[test]
    fn a_failed_write_still_reports_the_new_content() {
        let w = Failing(RefCell::new(vec![]));
        let out = toggle_checkbox(&w, "/v/n.md", "- [ ] a", &item("a", 0, false, Some(false), 0));
        assert_eq!(out.as_deref(), Some("- [x] a"));
        assert_eq!(w.0.borrow().as_slice(), ["/v/n.md"]);
    }

    #[test]
    fn the_file_writer_writes_the_note() {
        let dir = crate::sessions::test_support::TempDir::new("md-list");
        let path = dir.path().join("n.md");
        let p = path.to_string_lossy().into_owned();
        toggle_checkbox(&FileNoteWriter, &p, "- [ ] a", &item("a", 0, false, Some(false), 0));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "- [x] a");
    }
}
