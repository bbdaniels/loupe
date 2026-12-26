//! Table parsing (ObsidianMarkdownView.parseTable) and its model
//! (`ParsedTable`, MarkdownBlocks.swift).

use unicode_segmentation::UnicodeSegmentation;

use crate::sessions::trim_spaces;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// `parseCells`: split on every "|" (empty pieces kept), trim each with
/// `.whitespaces`, then drop the empty ones. An empty cell in the middle of
/// a row is dropped too, so the cells after it move left (a Swift oddity).
pub fn parse_cells(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut piece = String::new();
    for g in line.graphemes(true) {
        if g == "|" {
            cells.push(std::mem::take(&mut piece));
        } else {
            piece.push_str(g);
        }
    }
    cells.push(piece);
    cells.into_iter().map(|c| trim_spaces(&c).to_string()).filter(|c| !c.is_empty()).collect()
}

/// `parseTable`: nil under two lines. The data starts after the second
/// line when that line holds any "-" (the separator, or any data row with
/// a hyphen, which is then lost: a Swift oddity), else after the first.
/// A row whose cells are all made of "-", ":" and spaces is skipped, and so
/// is a row with no cells.
pub fn parse_table(lines: &[String]) -> Option<ParsedTable> {
    if lines.len() < 2 {
        return None;
    }
    let headers = parse_cells(&lines[0]);
    let data_start = if lines[1].contains('-') { 2 } else { 1 };
    let rows = lines[data_start..]
        .iter()
        .map(|l| parse_cells(l))
        .filter(|cells| !cells.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')))
        .collect();
    Some(ParsedTable { headers, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_table_has_headers_and_rows() {
        let t = parse_table(&lines(&["| A | B |", "|---|:-:|", "| 1 | 2 |", "| 3 | 4 |"])).unwrap();
        assert_eq!(t.headers, vec!["A", "B"]);
        assert_eq!(t.rows, vec![vec!["1", "2"], vec!["3", "4"]]);
    }

    #[test]
    fn one_line_is_no_table() {
        assert_eq!(parse_table(&lines(&["| A |"])), None);
    }

    #[test]
    fn without_a_separator_the_data_starts_at_the_second_line() {
        let t = parse_table(&lines(&["| A |", "| x |"])).unwrap();
        assert_eq!(t.rows, vec![vec!["x"]]);
    }

    #[test]
    fn a_second_line_with_a_hyphen_is_taken_for_the_separator() {
        let t = parse_table(&lines(&["| A |", "| a-b |", "| c |"])).unwrap();
        assert_eq!(t.rows, vec![vec!["c"]]);
    }

    #[test]
    fn empty_cells_are_dropped_and_later_cells_move_left() {
        assert_eq!(parse_cells("| a |  | c |"), vec!["a", "c"]);
    }

    #[test]
    fn separator_rows_later_in_the_table_are_skipped() {
        let t = parse_table(&lines(&["| A |", "|---|", "| 1 |", "| :-- |", "|  |"])).unwrap();
        assert_eq!(t.rows, vec![vec!["1"]]);
    }
}
