//! DailyNoteSection's preview of the daily note (TodayView.swift): the
//! summary in its header, the note scanned into headings, bullets and runs
//! of prose (`previewRows`), the rows grouped under their headings
//! (`noteSections`), and the wikilinks stripped for display
//! (`prettifyMarkdownInline`), with the numbers each row is drawn with.

use std::sync::OnceLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::markdown::list::{is_list_line, parse_list_item};
use crate::sessions::trim_spaces;

/// `previewLineCap`: only the note's last 150 lines are shown.
pub const PREVIEW_LINE_CAP: usize = 150;

/// The section of the cleaner-synced task list, which the preview drops.
pub const OPEN_ITEMS_TITLE: &str = "Open Items";

/// The id of the rows before the first heading.
pub const PREAMBLE_ID: &str = "preamble";

/// One structured line of the preview (`DailyNotePreviewRow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Heading { text: String, level: usize },
    Bullet { text: String, checked: Option<bool>, indent: usize },
    Prose(String),
}

/// A heading and the rows under it up to the next heading, or the rows
/// before the first heading (`heading` None) (`NoteSection`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub id: String,
    pub heading: Option<(String, usize)>,
    pub rows: Vec<Row>,
}

/// The header's summary: "—" with no note, else "N lines", N counting the
/// note's non-empty lines. Swift's `split(separator: "\n")` drops empty
/// pieces and compares Characters, so a "\r\n" (one Character) does not
/// split: a note with Windows line ends counts as one line (kept).
pub fn summary(content: Option<&str>) -> String {
    let Some(content) = content else { return "—".to_string() };
    let mut lines = 0;
    let mut in_line = false;
    for g in content.graphemes(true) {
        if g == "\n" {
            in_line = false;
        } else if !in_line {
            in_line = true;
            lines += 1;
        }
    }
    format!("{lines} lines")
}

/// `isH2`: "## " after trimming spaces, and not "### ".
fn is_h2(s: &str) -> bool {
    let t = trim_spaces(s);
    t.starts_with("## ") && !t.starts_with("### ")
}

/// Whether `line` is the "## Open Items" heading. The hashes and spaces are
/// dropped from the line as written, before trimming, so an indented
/// heading keeps its hashes and never matches (kept). Swift's
/// `caseInsensitiveCompare` is a case fold; lowercasing both sides is the
/// same for every title but a few (such as "ß" against "SS").
fn is_open_items(line: &str) -> bool {
    if !is_h2(line) {
        return false;
    }
    let title = trim_spaces(line.trim_start_matches(['#', ' ']));
    title.to_lowercase() == OPEN_ITEMS_TITLE.to_lowercase()
}

/// The note's lines as the preview reads them: split at every "\n"
/// (`components(separatedBy:)`, so a "\r" stays on its line), a leading
/// `---` frontmatter block dropped when it closes, the "## Open Items"
/// section dropped up to the next H2 or the end, then the last
/// [`PREVIEW_LINE_CAP`] lines.
pub fn preview_lines(content: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = content.split('\n').collect();
    if lines.first().is_some_and(|l| trim_spaces(l) == "---") {
        if let Some(close) = lines.iter().skip(1).position(|l| trim_spaces(l) == "---") {
            lines.drain(..close + 2);
        }
    }
    if let Some(start) = lines.iter().position(|l| is_open_items(l)) {
        let end = lines[start + 1..].iter().position(|l| is_h2(l)).map_or(lines.len(), |i| start + 1 + i);
        lines.drain(start..end);
    }
    if lines.len() > PREVIEW_LINE_CAP {
        lines.drain(..lines.len() - PREVIEW_LINE_CAP);
    }
    lines
}

/// `previewRows`: headings (`##` and deeper; the H1 date heading is
/// skipped), list lines as bullets through the shared list parser, and the
/// other lines joined into runs of prose, a blank line ending a run.
pub fn rows(content: Option<&str>) -> Vec<Row> {
    let Some(content) = content else { return vec![] };
    let mut rows = vec![];
    let mut prose: Vec<&str> = vec![];
    fn flush(prose: &mut Vec<&str>, rows: &mut Vec<Row>) {
        let joined = prose.join(" ");
        let joined = trim_spaces(&joined);
        if !joined.is_empty() {
            rows.push(Row::Prose(joined.to_string()));
        }
        prose.clear();
    }
    for line in preview_lines(content) {
        let trimmed = trim_spaces(line);
        if trimmed.is_empty() {
            flush(&mut prose, &mut rows);
            continue;
        }
        if trimmed.starts_with('#') {
            let hashes = trimmed.graphemes(true).take_while(|g| *g == "#").count();
            let rest = &trimmed[hashes..];
            if rest.graphemes(true).next() == Some(" ") {
                flush(&mut prose, &mut rows);
                if hashes > 1 {
                    rows.push(Row::Heading { text: trim_spaces(rest).to_string(), level: hashes });
                }
                continue;
            }
        }
        if is_list_line(line) {
            flush(&mut prose, &mut rows);
            let item = parse_list_item(line, 0);
            rows.push(Row::Bullet { text: item.text, checked: item.check_state, indent: item.level });
            continue;
        }
        prose.push(trimmed);
    }
    flush(&mut prose, &mut rows);
    rows
}

/// `noteSections`: each heading owns the rows under it up to the next one
/// (flat), ids "sec-1", "sec-2" and so on; the rows before the first heading
/// are the preamble. An empty preamble is left out.
pub fn sections(rows: Vec<Row>) -> Vec<Section> {
    let mut sections = vec![];
    let mut current = Section { id: PREAMBLE_ID.to_string(), heading: None, rows: vec![] };
    let mut idx = 0;
    for row in rows {
        if let Row::Heading { text, level } = row {
            if current.heading.is_some() || !current.rows.is_empty() {
                sections.push(current);
            }
            idx += 1;
            current = Section { id: format!("sec-{idx}"), heading: Some((text, level)), rows: vec![] };
        } else {
            current.rows.push(row);
        }
    }
    if current.heading.is_some() || !current.rows.is_empty() {
        sections.push(current);
    }
    sections
}

fn wikilinks() -> &'static (Regex, Regex) {
    static P: OnceLock<(Regex, Regex)> = OnceLock::new();
    P.get_or_init(|| {
        (Regex::new(r"\[\[([^\]|]+)\|([^\]]+)\]\]").unwrap(), Regex::new(r"\[\[([^\]]+)\]\]").unwrap())
    })
}

/// `prettifyMarkdownInline` before the markdown: `[[note|shown]]` becomes
/// "shown" and `[[note]]` "note". The rest is inline markdown, drawn as
/// `Text(LocalizedStringKey(...))` draws it.
pub fn prettified(s: &str) -> String {
    let (aliased, plain) = wikilinks();
    let out = aliased.replace_all(s, "$2");
    plain.replace_all(&out, "$1").into_owned()
}

// MARK: - How each row is drawn

/// A heading's Fira Sans semibold size before the scale: 12.5 for `##`,
/// 11.5 deeper.
pub fn heading_size(level: usize) -> f64 {
    if level <= 2 { 12.5 } else { 11.5 }
}

/// A bullet's leading padding: 12 a level, at most three levels.
pub fn bullet_indent(indent: usize) -> f64 {
    indent.min(3) as f64 * 12.0
}

/// A bullet's text opacity: 0.5 when checked, else 0.85.
pub fn bullet_opacity(checked: Option<bool>) -> f64 {
    if checked == Some(true) { 0.5 } else { 0.85 }
}

/// A bullet's marker: the checkbox symbol for a task, else None for "•".
pub fn bullet_symbol(checked: Option<bool>) -> Option<&'static str> {
    checked.map(|c| if c { "checkmark.square" } else { "square" })
}

/// A heading row's chevron, by whether its section is open.
pub fn heading_chevron(expanded: bool) -> &'static str {
    if expanded { "chevron.down" } else { "chevron.right" }
}

/// A heading row's chevron opacity: hidden when there is nothing under it.
pub fn chevron_opacity(has_children: bool) -> f64 {
    if has_children { 0.5 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(text: &str, level: usize) -> Row {
        Row::Heading { text: text.into(), level }
    }
    fn b(text: &str, checked: Option<bool>, indent: usize) -> Row {
        Row::Bullet { text: text.into(), checked, indent }
    }
    fn p(text: &str) -> Row {
        Row::Prose(text.into())
    }

    #[test]
    fn the_summary_counts_the_non_empty_lines_or_says_there_is_no_note() {
        assert_eq!(summary(None), "—");
        assert_eq!(summary(Some("")), "0 lines");
        assert_eq!(summary(Some("a\n\nb\n")), "2 lines");
        assert_eq!(summary(Some("\n\na")), "1 lines");
    }

    #[test]
    fn windows_line_ends_do_not_split_the_summary_count() {
        assert_eq!(summary(Some("a\r\nb\r\nc")), "1 lines");
        assert_eq!(summary(Some("a\r\nb\nc")), "2 lines");
    }

    #[test]
    fn the_frontmatter_is_dropped_only_when_it_closes() {
        assert_eq!(preview_lines("---\ntags: x\n---\nbody"), vec!["body"]);
        assert_eq!(preview_lines(" --- \ntags: x\n  ---\nbody"), vec!["body"]);
        assert_eq!(preview_lines("---\ntags: x\nbody"), vec!["---", "tags: x", "body"]);
        assert_eq!(preview_lines("text\n---\nmore\n---"), vec!["text", "---", "more", "---"]);
    }

    #[test]
    fn the_open_items_section_is_dropped_up_to_the_next_h2() {
        let note = "# 2026-12-26\n## Notes\nkeep\n## open items\n- [ ] task\n### Sub\n- more\n## Later\nafter";
        assert_eq!(preview_lines(note), vec!["# 2026-12-26", "## Notes", "keep", "## Later", "after"]);
        assert_eq!(preview_lines("a\n## Open Items\n- x"), vec!["a"]);
    }

    #[test]
    fn an_indented_open_items_heading_is_kept_since_its_hashes_stay() {
        assert_eq!(preview_lines("\t## Open Items\n- x"), vec!["\t## Open Items", "- x"]);
    }

    #[test]
    fn only_the_last_150_lines_are_previewed() {
        let note: Vec<String> = (0..200).map(|i| format!("line {i}")).collect();
        let joined = note.join("\n");
        let lines = preview_lines(&joined);
        assert_eq!(lines.len(), PREVIEW_LINE_CAP);
        assert_eq!(lines[0], "line 50");
        assert_eq!(lines[149], "line 199");
    }

    #[test]
    fn headings_bullets_and_prose_become_their_own_rows() {
        let note = "# 2026-12-26\n\nFirst line\nwrapped here.\n\n## Morning\n- [ ] call\n  - [x] done\n* plain\n#tag line\n### Deep  \nend";
        assert_eq!(
            rows(Some(note)),
            vec![
                p("First line wrapped here."),
                h("Morning", 2),
                b("call", Some(false), 0),
                b("done", Some(true), 1),
                b("plain", None, 0),
                p("#tag line"),
                h("Deep", 3),
                p("end"),
            ]
        );
    }

    #[test]
    fn no_note_has_no_rows_and_a_heading_ends_a_run_of_prose() {
        assert_eq!(rows(None), vec![]);
        assert_eq!(rows(Some("a\nb\n## H\nc")), vec![p("a b"), h("H", 2), p("c")]);
    }

    #[test]
    fn rows_group_under_their_headings_after_a_preamble() {
        let s = sections(vec![p("intro"), h("One", 2), b("x", None, 0), h("Two", 3), h("Three", 2), p("y")]);
        let ids: Vec<&str> = s.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["preamble", "sec-1", "sec-2", "sec-3"]);
        assert_eq!(s[0].heading, None);
        assert_eq!(s[1].rows, vec![b("x", None, 0)]);
        assert!(s[2].rows.is_empty());
        assert_eq!(s[3].heading, Some(("Three".into(), 2)));
    }

    #[test]
    fn an_empty_preamble_is_left_out_and_no_rows_make_no_sections() {
        let s = sections(vec![h("One", 2)]);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].id, "sec-1");
        assert!(sections(vec![]).is_empty());
    }

    #[test]
    fn wikilinks_show_their_alias_or_their_note() {
        assert_eq!(prettified("see [[Projects/Alpha|Alpha]] and [[Beta]] **now**"), "see Alpha and Beta **now**");
        assert_eq!(prettified("[[a|b|c]]"), "b|c");
        assert_eq!(prettified("[[]] [x]"), "[[]] [x]");
    }

    #[test]
    fn rows_are_drawn_with_the_swift_numbers() {
        assert_eq!((heading_size(2), heading_size(3)), (12.5, 11.5));
        assert_eq!((bullet_indent(0), bullet_indent(2), bullet_indent(7)), (0.0, 24.0, 36.0));
        assert_eq!((bullet_opacity(Some(true)), bullet_opacity(Some(false)), bullet_opacity(None)), (0.5, 0.85, 0.85));
        assert_eq!((bullet_symbol(Some(true)), bullet_symbol(Some(false)), bullet_symbol(None)), (Some("checkmark.square"), Some("square"), None));
        assert_eq!((heading_chevron(true), heading_chevron(false)), ("chevron.down", "chevron.right"));
        assert_eq!((chevron_opacity(true), chevron_opacity(false)), (0.5, 0.0));
    }
}
