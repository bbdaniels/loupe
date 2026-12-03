//! Finds Ben's turns, Claude's turns and the prompt box in a Claude Code
//! screen, and plans how each row is drawn (spec, "How Loupe finds the turns").

use super::{PanelKind, Rgb, RowView, BEN_BG};
use std::ops::Range;

/// One panel: a run of rows of one kind and the columns its fill covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub kind: PanelKind,
    pub rows: Range<usize>,
    pub cols: Range<usize>,
    /// The turn continues above the top of the screen, so its panel has no
    /// top edge.
    pub open_top: bool,
    /// The prompt box's last row is a rule (Claude Code's bottom rule, which
    /// the box's outline sits over). A question dialog drawn with no bottom
    /// rule ends at its footer instead, padded like any panel.
    pub bottom_rule: bool,
    /// A label set into one of the prompt box's rules, as Claude Code draws
    /// a named session's name: its row and its columns.
    pub label: Option<(usize, Range<usize>)>,
}

/// How one screen row is drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RowPlan {
    /// The panel the row lies in, if any.
    pub panel: Option<PanelKind>,
    /// Columns the row's text is moved right on screen (display only).
    pub shift: usize,
    /// Model columns not drawn (the `❯ ` or `! ` marker of Ben's first row,
    /// the `─` of a labeled rule).
    pub hidden: Vec<Range<usize>>,
    /// The row is not drawn at all (the rules of the prompt box).
    pub skip: bool,
}

/// The column in the terminal model of the cell drawn at viewport row `row`
/// and column `drawn`. A pane with no layout, or a row above the viewport,
/// gets the column unchanged.
pub fn model_column_for(layout: Option<&PanelLayout>, row: i64, drawn: usize) -> usize {
    match (layout, std::convert::TryFrom::try_from(row)) {
        (Some(layout), Ok(row)) => layout.model_column(row, drawn),
        _ => drawn,
    }
}

/// The panels of one screen and the plan of each of its rows.
#[derive(Clone, Debug)]
pub struct PanelLayout {
    pub zones: Vec<Zone>,
    pub ncols: usize,
    plans: Vec<RowPlan>,
    blank: Vec<bool>,
}

impl PanelLayout {
    /// The plan of row `idx`; the default plan for a row off the screen.
    pub fn row(&self, idx: usize) -> RowPlan {
        self.plans.get(idx).cloned().unwrap_or_default()
    }

    /// The column in the terminal model of the cell drawn at column `drawn`.
    pub fn model_column(&self, row: usize, drawn: usize) -> usize {
        let shift = self.plans.get(row).map_or(0, |p| p.shift);
        drawn.saturating_sub(shift)
    }

    /// The nonblank rows in no zone (the header, dialogs, status lines): the
    /// dot screen leaves these rows clear.
    pub fn text_rows(&self) -> Vec<usize> {
        (0..self.plans.len())
            .filter(|&i| !self.blank[i] && self.plans[i].panel.is_none())
            .collect()
    }
}

fn cell_bg(row: &RowView, col: usize) -> Option<Rgb> {
    row.bg.get(col).copied().flatten()
}

fn is_ben_bg(bg: Option<Rgb>) -> bool {
    bg.map_or(false, |c| BEN_BG.contains(&c))
}

/// A row Claude Code painted as part of Ben's message: its first cell and at
/// least half the pane's cells carry one of `BEN_BG`.
fn is_ben_row(row: &RowView, ncols: usize) -> bool {
    let painted = (0..ncols).filter(|&c| is_ben_bg(cell_bg(row, c))).count();
    is_ben_bg(cell_bg(row, 0)) && painted * 2 >= ncols
}

/// The markers Claude Code puts before a message: `❯` for a prompt, `!` for
/// a shell command in bash mode.
fn is_marker(c: char) -> bool {
    c == '❯' || c == '!'
}

/// The first row of Ben's message: it starts with a marker and a space.
fn starts_with_marker(row: &RowView) -> bool {
    row.text.get(0).map_or(false, |c| is_marker(*c)) && row.text.get(1) == Some(&' ')
}

/// The prompt box's input row: its first nonblank character is a marker.
fn starts_with_input_marker(row: &RowView) -> bool {
    row.text
        .iter()
        .find(|c| **c != ' ')
        .map_or(false, |c| is_marker(*c))
}

/// The row's text, trimmed, is all `edge` and spans at least `ncols - 2`
/// cells.
fn is_full_width_of(row: &RowView, ncols: usize, edge: char) -> bool {
    let start = row.text.iter().position(|c| *c != ' ');
    let end = row.text.iter().rposition(|c| *c != ' ');
    match (start, end) {
        (Some(s), Some(e)) => {
            row.text[s..=e].iter().all(|c| *c == edge) && e + 1 - s >= ncols.saturating_sub(2)
        }
        _ => false,
    }
}

/// A row whose first nonblank text is a dialog option's number, as in
/// `  4. Chat about this`: the first row below the rule that parts a question
/// dialog's options from "Chat about this".
fn starts_with_option_number(row: &RowView) -> bool {
    let mut cs = row.text.iter().skip_while(|c| **c == ' ').peekable();
    let mut digits = 0;
    while cs.peek().map_or(false, |c| c.is_ascii_digit()) {
        cs.next();
        digits += 1;
    }
    digits > 0 && cs.next() == Some(&'.') && cs.next() == Some(&' ')
}

/// A full-width rule of `─`: the prompt box's edges, or a dialog's top edge.
/// A rule may carry a label set into it, as in `──── my session ─`.
fn is_rule_row(row: &RowView, ncols: usize) -> bool {
    rule_label(row, ncols).is_some()
}

/// For a rule row, the columns of the label set into it (`None` for a plain
/// rule); `None` for any other row. A rule starts with `─` at the left edge
/// and spans at least three quarters of the pane: `claude attach` draws the
/// prompt box seven columns short of a MacBook tab's width, cutting off the
/// end of a labeled rule (2026-12-03). A label is one run of other
/// characters after the first `─`s, at most half the width, and may run to
/// the rule's end.
fn rule_label(row: &RowView, ncols: usize) -> Option<Option<Range<usize>>> {
    let s = row.text.iter().position(|c| *c != ' ')?;
    let e = row.text.iter().rposition(|c| *c != ' ')?;
    if s > 1 || row.text[s] != '─' || (e + 1 - s) * 4 < ncols * 3 {
        return None;
    }
    let other = |c: &char| *c != '─';
    match (
        row.text[s..=e].iter().position(other),
        row.text[s..=e].iter().rposition(other),
    ) {
        (None, _) | (_, None) => Some(None),
        (Some(a), Some(b)) => {
            let label = s + a..s + b + 1;
            (label.len() <= ncols / 2).then(|| Some(label))
        }
    }
}

/// Where a dialog may begin: a full-width rule of `─`, or a full-width row
/// of `▔` or `▁` (a picker's edge), which is never a prompt box rule.
fn is_dialog_edge(row: &RowView, ncols: usize) -> bool {
    is_rule_row(row, ncols)
        || is_full_width_of(row, ncols, '▔')
        || is_full_width_of(row, ncols, '▁')
}

/// A right-aligned hint, such as "◐ medium · /effort": its first nonblank
/// column is at or beyond the middle of the pane.
fn is_hint_row(row: &RowView, ncols: usize) -> bool {
    row.text
        .iter()
        .position(|c| *c != ' ')
        .map_or(false, |c| c >= ncols / 2)
}

/// The logo header is on screen when one of the first six rows holds `▐▛`.
fn has_header(rows: &[RowView]) -> bool {
    rows.iter()
        .take(6)
        .any(|r| r.text.windows(2).any(|w| w == ['▐', '▛']))
}

/// Classifies rows whose width is that of the widest row. Rows recorded or
/// padded to the pane's width give its true width; a caller that holds the
/// pane's width uses `classify_width`.
pub fn classify(rows: &[RowView]) -> Option<PanelLayout> {
    let ncols = rows.iter().map(|r| r.text.len()).max().unwrap_or(0);
    classify_width(rows, ncols)
}

/// Classifies the visible rows of a pane `ncols` cells wide. A row shorter
/// than the pane counts its missing cells as blank with no background.
/// Returns `None` unless the screen holds a Ben turn, a prompt box or the
/// logo header (spec rule 5).
pub fn classify_width(rows: &[RowView], ncols: usize) -> Option<PanelLayout> {
    let n = rows.len();
    let blank: Vec<bool> = rows.iter().map(RowView::is_blank).collect();

    // Ben turns: runs of Ben rows whose first row starts with a marker, or
    // that start at row 0 (his message cut off at the top of the screen). A
    // run also splits at every row starting with a marker, so two messages
    // with no blank row between them are two turns.
    let mut ben_turns: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while i < n {
        if is_ben_row(&rows[i], ncols) {
            let start = i;
            i += 1;
            while i < n && is_ben_row(&rows[i], ncols) && !starts_with_marker(&rows[i]) {
                i += 1;
            }
            if start == 0 || starts_with_marker(&rows[start]) {
                ben_turns.push(start..i);
            }
        } else {
            i += 1;
        }
    }

    // The prompt box: the last pair of rule rows with no rule row between
    // them whose first row between starts with `❯` (after leading spaces),
    // and the rows between. A question dialog's last option ("Chat about
    // this") and the dialog's foot are a prompt box too, whether or not the
    // option is chosen: its first row starts with the option's number. Ben,
    // 2026-12-03, of that look when the option was chosen: "i like that!".
    let rules: Vec<usize> = (0..n).filter(|&i| is_rule_row(&rows[i], ncols)).collect();
    let prompt_box = rules
        .windows(2)
        .rev()
        .find(|pair| {
            let first = &rows[pair[0] + 1];
            pair[0] + 1 < pair[1]
                && (starts_with_input_marker(first) || starts_with_option_number(first))
        })
        .map(|pair| (pair[0]..pair[1] + 1, true))
        // A question dialog drawn with no bottom rule (an iMac session's,
        // 2026-12-03): the box runs from the rule above "Chat about this" to
        // the dialog's last row.
        .or_else(|| {
            let &last = rules.last()?;
            let first = rows.get(last + 1)?;
            if !(starts_with_input_marker(first) || starts_with_option_number(first)) {
                return None;
            }
            let end = (last + 1..n).rev().find(|&r| !blank[r])?;
            Some((last..end + 1, false))
        })
        // A dialog page with no rule above its last options (the "Review
        // your answers" page, Ben, 2026-12-03): its last block of options
        // and the footer under them are the box, from the blank row above
        // the options (where the outline runs) to the bottom rule, or with
        // none to the footer.
        .or_else(|| {
            let &last = rules.last()?;
            let (top, bottom, ruled) = match rules.len() {
                k if k >= 2 && rules[k - 2] + 1 < last
                    && (rules[k - 2] + 1..last).all(|r| !is_rule_row(&rows[r], ncols)) =>
                {
                    (rules[k - 2], last, true)
                }
                _ => (last, n, false),
            };
            let footer = (top + 1..bottom).rev().find(|&r| !blank[r])?;
            let options_end = (top + 1..footer).rev().find(|&r| !blank[r])?;
            let options_start = (top + 1..=options_end).rev().find(|&r| blank[r])? + 1;
            let first = &rows[options_start];
            if options_start <= top + 1
                || !(starts_with_input_marker(first) || starts_with_option_number(first))
            {
                return None;
            }
            let end = if ruled { bottom + 1 } else { footer + 1 };
            Some((options_start - 1..end, ruled))
        });

    let header = has_header(rows);
    if ben_turns.is_empty() && prompt_box.is_none() && !header {
        return None;
    }

    // Where the transcript ends: the prompt box, or with none, the first
    // dialog edge after the last Ben turn (where a dialog begins).
    let transcript_end = match &prompt_box {
        Some((pb, _)) => pb.start,
        None => {
            let after = ben_turns.last().map_or(0, |t| t.end);
            (after..n)
                .find(|&r| is_dialog_edge(&rows[r], ncols))
                .unwrap_or(n)
        }
    };

    // Claude turns: the gaps between Ben turns, trimmed of blank rows. With
    // the header on screen, nothing above the first Ben turn is a turn.
    let mut gaps: Vec<(Range<usize>, bool)> = Vec::new();
    if !header {
        let end = ben_turns.first().map_or(transcript_end, |t| t.start);
        gaps.push((0..end.min(transcript_end), true));
    }
    for (k, turn) in ben_turns.iter().enumerate() {
        let end = ben_turns
            .get(k + 1)
            .map_or(transcript_end, |next| next.start);
        gaps.push((turn.end..end.min(transcript_end).max(turn.end), false));
    }

    let mut zones: Vec<Zone> = Vec::new();
    let mut plans = vec![RowPlan::default(); n];

    for (gap, at_top) in gaps {
        // Right-aligned hints just above the prompt box or a dialog are
        // drawn plain, so the turn ends above them, unless no blank row
        // parts them from the turn: then the turn's bottom edge would cross
        // their text, so they are drawn inside it.
        let at_edge = gap.end == transcript_end && transcript_end < n;
        let first = gap.clone().find(|&r| !blank[r]);
        let last = gap
            .clone()
            .rev()
            .find(|&r| !blank[r] && !(at_edge && is_hint_row(&rows[r], ncols)))
            .map(|mut last| {
                while last + 1 < gap.end && !blank[last + 1] {
                    last += 1;
                }
                last
            });
        if let (Some(first), Some(last)) = (first, last) {
            for plan in &mut plans[first..=last] {
                plan.panel = Some(PanelKind::Claude);
            }
            zones.push(Zone {
                kind: PanelKind::Claude,
                rows: first..last + 1,
                cols: 0..ncols,
                // With no Ben turn above it and no header, the turn began
                // above the screen, even when row 0 is blank.
                open_top: at_top,
                bottom_rule: false,
                label: None,
            });
        }
    }

    for turn in &ben_turns {
        // A turn whose first row has no marker is cut off at the top.
        let open_top = !starts_with_marker(&rows[turn.start]);
        let last_nonblank = |r: usize| rows[r].last_nonblank().filter(|&c| c < ncols);
        let width = turn
            .clone()
            .filter_map(last_nonblank)
            .map(|c| (c + 1).saturating_sub(2))
            .max()
            .unwrap_or(0);
        for r in turn.clone() {
            plans[r] = RowPlan {
                panel: Some(PanelKind::Ben),
                shift: last_nonblank(r)
                    .map_or(0, |c| (ncols.saturating_sub(1)).saturating_sub(c + 1)),
                hidden: if r == turn.start && !open_top {
                    vec![0..1]
                } else {
                    vec![]
                },
                skip: false,
            };
        }
        zones.push(Zone {
            kind: PanelKind::Ben,
            rows: turn.clone(),
            cols: ncols - (width + 2).min(ncols)..ncols,
            open_top,
            bottom_rule: false,
            label: None,
        });
    }

    if let Some((pb, bottom_rule)) = &prompt_box {
        // A rule is not drawn: the outline sits on it. A label set into a
        // rule keeps its text, on a tag of its own over the outline.
        let mut label = None;
        for r in pb.clone() {
            let rule = is_rule_row(&rows[r], ncols);
            let found = if rule {
                rule_label(&rows[r], ncols).flatten()
            } else {
                None
            };
            plans[r] = match found {
                Some(cols) => {
                    let plan = RowPlan {
                        panel: Some(PanelKind::PromptBox),
                        hidden: vec![0..cols.start, cols.end..ncols],
                        ..RowPlan::default()
                    };
                    label.get_or_insert((r, cols));
                    plan
                }
                None => RowPlan {
                    panel: Some(PanelKind::PromptBox),
                    skip: rule,
                    ..RowPlan::default()
                },
            };
        }
        zones.push(Zone {
            kind: PanelKind::PromptBox,
            rows: pb.clone(),
            cols: 0..ncols,
            open_top: false,
            bottom_rule: *bottom_rule,
            label,
        });
    }

    zones.sort_by_key(|z| z.rows.start);
    Some(PanelLayout {
        zones,
        ncols,
        plans,
        blank,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;
    use PanelKind::{Ben, Claude, PromptBox};

    fn kinds(l: &PanelLayout) -> Vec<PanelKind> {
        l.zones.iter().map(|z| z.kind).collect()
    }

    fn row_of(text: &str, ncols: usize, bg: Option<Rgb>) -> RowView {
        RowView {
            text: text
                .chars()
                .chain(std::iter::repeat(' '))
                .take(ncols)
                .collect(),
            bg: vec![bg; ncols],
        }
    }

    /// A row of Ben's message, painted across the full width.
    fn ben_row(text: &str, ncols: usize) -> RowView {
        row_of(text, ncols, Some(BEN_BG[0]))
    }

    /// A row on the default background.
    fn plain_row(text: &str, ncols: usize) -> RowView {
        row_of(text, ncols, None)
    }

    fn rule_row(ncols: usize) -> RowView {
        plain_row(&"─".repeat(ncols), ncols)
    }

    /// Ben's turn, then Claude's reply still streaming above the prompt box.
    fn streaming_screen() -> Vec<RowView> {
        let n = 40;
        vec![
            ben_row("❯ hello", n),
            plain_row("", n),
            plain_row("● partial", n),
            plain_row("✻ Calculating…", n),
            rule_row(n),
            plain_row("❯ ", n),
            rule_row(n),
        ]
    }

    /// One Ben row of `ncols` cells whose last character is at `last_nonblank`.
    fn ben_screen_with_last_nonblank(last_nonblank: usize, ncols: usize) -> Vec<RowView> {
        let text: String = "❯ "
            .chars()
            .chain(std::iter::repeat('x'))
            .take(last_nonblank + 1)
            .collect();
        vec![ben_row(&text, ncols)]
    }

    #[test]
    fn one_line_session() {
        let l = classify(&screen("one-line")).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        let ben = &l.zones[0];
        assert_eq!(ben.rows.len(), 1);
        assert!(ben.cols.len() < 120 * 3 / 4);
        assert!(l.row(ben.rows.start).shift > 0);
        assert_eq!(l.row(ben.rows.start).hidden, vec![0..1]);
    }

    #[test]
    fn tool_call_session_keeps_tools_in_one_claude_panel() {
        let l = classify(&screen("tool-call")).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        assert_eq!(l.zones[0].rows.len(), 2);
    }

    #[test]
    fn tmux_matches_direct() {
        let (a, b) = (
            classify(&screen("one-line")).unwrap(),
            classify(&screen("tmux")).unwrap(),
        );
        assert_eq!(kinds(&a), kinds(&b));
        // Through tmux Ben's rows carry palette color 237; his turn must land
        // on the same rows and columns, with the same shift, as when direct.
        assert_eq!(a.zones[0], b.zones[0]);
        let r = a.zones[0].rows.start;
        assert_eq!(a.row(r), b.row(r));
    }

    #[test]
    fn diff_and_paste_sessions() {
        // The diff fixture is the detailed transcript view: no prompt box,
        // and its footer after the full-width rule at row 38 is drawn plain.
        let l = classify(&screen("diff")).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude]);
        assert_eq!(l.zones[1].rows, 8..34);
        assert!(l.text_rows().contains(&39));
        // The paste was recorded unsent: its three lines sit in the prompt
        // box between the rules at rows 33 and 37, and there is no Ben turn.
        let l = classify(&screen("multiline-paste")).unwrap();
        assert_eq!(kinds(&l), [PromptBox]);
        assert_eq!(l.zones[0].rows, 33..38);
    }

    #[test]
    fn cutoff_turn_is_open_at_the_top() {
        let l = classify(&screen("cutoff")).unwrap();
        assert_eq!(l.zones[0].kind, Claude);
        assert!(l.zones[0].open_top && l.zones[0].rows.start == 0);
        assert!(l.zones[1..].iter().all(|z| !z.open_top));
    }

    #[test]
    fn header_rows_are_in_no_zone() {
        let l = classify(&screen("one-line")).unwrap();
        assert!(l.zones[0].rows.start > 0);
        assert!(!l.text_rows().is_empty());
        assert!(l.text_rows().contains(&1));
    }

    #[test]
    fn a_labeled_rule_bounds_the_prompt_box_and_keeps_its_label() {
        let n = 40;
        let mut rows = streaming_screen();
        // As Claude Code draws a named session: `──── my session ─`.
        let label = format!("{} my session {}", "─".repeat(26), "─");
        rows[4] = plain_row(&label, n);
        let l = classify(&rows).unwrap();
        assert_eq!(kinds(&l), vec![Ben, Claude, PromptBox]);
        assert_eq!(l.zones[1].rows, 2..4);
        let pb = &l.zones[2];
        assert_eq!(pb.rows, 4..7);
        assert_eq!(pb.label, Some((4, 26..38)));
        assert!(!l.row(4).skip);
        assert_eq!(l.row(4).hidden, vec![0..26, 38..n]);
        assert!(l.row(6).skip);
    }

    #[test]
    fn a_prompt_box_drawn_short_of_the_pane_is_found() {
        // `claude attach` in a MacBook tab, scrolled to the bottom: Claude's
        // reply and no Ben turn on screen, the prompt box's rules 7 columns
        // short of the pane, the top rule's label cut off with its last `─`
        // (2026-12-03). The box is found, so the reply is a panel and the
        // input and status lines are not in it.
        let n = 40;
        let short = n - 7;
        let rows = vec![
            plain_row("  the end of a reply", n),
            plain_row("", n),
            plain_row(&format!("{} my session", "─".repeat(short - 11)), n),
            plain_row("❯ draft", n),
            plain_row(&"─".repeat(short), n),
            plain_row("  status line", n),
        ];
        let l = classify(&rows).unwrap();
        assert_eq!(kinds(&l), [Claude, PromptBox]);
        assert_eq!(l.zones[0].rows, 0..1);
        assert_eq!(l.zones[1].rows, 2..5);
        assert_eq!(l.zones[1].label, Some((2, short - 11..short)));
        assert_eq!(l.row(5).panel, None);
    }

    #[test]
    fn a_short_rule_in_a_reply_is_no_rule() {
        // An indented or half-width line of `─` in Claude's reply is text.
        let n = 40;
        assert!(!is_rule_row(&plain_row(&format!("  {}", "─".repeat(36)), n), n));
        assert!(!is_rule_row(&plain_row(&"─".repeat(20), n), n));
    }

    #[test]
    fn prompt_rules_are_skipped() {
        let l = classify(&screen("one-line")).unwrap();
        let pb = l.zones.last().unwrap();
        assert!(l.row(pb.rows.start).skip && l.row(pb.rows.end - 1).skip);
    }

    #[test]
    fn dialog_and_picker_keep_turns_above() {
        for name in ["dialog", "picker"] {
            let l = classify(&screen(name)).unwrap();
            assert_eq!(&kinds(&l)[..2], [Ben, Claude], "{}", name);
            assert!(!kinds(&l).contains(&PromptBox), "{}", name);
        }
        // The permission dialog begins with a full-width rule at row 26: the
        // last Claude turn ends above it and the dialog is in no zone.
        let l = classify(&screen("dialog")).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, Ben, Claude]);
        assert_eq!(l.zones[3].rows, 14..16);
        assert!(l.text_rows().contains(&33));
    }

    #[test]
    fn picker_edge_ends_the_turn_above_it() {
        // Controller ruling: a full-width `▔` row is a dialog edge. The
        // /model picker begins at row 26, so Claude's turn ends at row 10.
        let l = classify(&screen("picker")).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude]);
        assert_eq!(l.zones[1].rows, 8..11);
        assert!(l.text_rows().contains(&27) && l.text_rows().contains(&34));
    }

    #[test]
    fn hints_above_the_prompt_box_are_plain() {
        // Controller ruling: the right-aligned "◐ medium · /effort" at row
        // 34 is no part of Claude's turn, which ends at its last reply row.
        for name in ["one-line", "tmux"] {
            let l = classify(&screen(name)).unwrap();
            assert_eq!(l.zones[1].rows, 8..11, "{}", name);
            assert_eq!(l.row(34).panel, None, "{}", name);
            assert!(l.text_rows().contains(&34), "{}", name);
        }
        // "ctrl+g to edit in Vim" at row 32 is right-aligned and plain.
        let rows = screen("multiline-paste");
        assert!(rows[32].text.iter().position(|c| *c != ' ').unwrap() >= 60);
        let l = classify(&rows).unwrap();
        assert_eq!(l.row(32).panel, None);
        // A hint with no blank row between it and the turn is drawn inside
        // the turn, so the turn's bottom edge does not cross its text
        // (ruling 2026-12-02, from the Mac check: "6% until auto-compact").
        let mut rows = streaming_screen();
        rows[3] = plain_row(&format!("{:>40}", "◐ medium"), 40);
        let l = classify(&rows).unwrap();
        assert_eq!(l.zones[1].rows, 2..4);
        assert_eq!(l.row(3).panel, Some(Claude));
    }

    #[test]
    fn a_rule_in_claudes_reply_is_no_prompt_box() {
        // Controller ruling: a pair of `─` rules is a prompt box only when
        // the first row between them starts with `❯` (or a dialog option's
        // number). Here a full-width
        // rule in Claude's reply and a dialog's top rule do not pair.
        let n = 40;
        let rows = vec![
            ben_row("❯ hi", n),
            plain_row("", n),
            plain_row("● reply", n),
            rule_row(n),
            plain_row("● more", n),
            plain_row("", n),
            rule_row(n),
            plain_row(" Bash command", n),
            plain_row(" Do you want to proceed?", n),
        ];
        let l = classify(&rows).unwrap();
        assert!(!kinds(&l).contains(&PromptBox));
        assert_eq!(kinds(&l), [Ben, Claude]);
        // The prompt box is still found below such a rule.
        let mut rows = rows;
        rows.truncate(6);
        rows.extend([rule_row(n), plain_row("  ❯ ", n), rule_row(n)]);
        let l = classify(&rows).unwrap();
        assert_eq!(l.zones.last().unwrap().kind, PromptBox);
        assert_eq!(l.zones.last().unwrap().rows, 6..9);
    }

    #[test]
    fn a_question_dialog_is_drawn_as_with_chat_about_this_chosen() {
        // Ben, 2026-12-03, of a question dialog with "Chat about this"
        // chosen, where the turn's panel ran down through the questions and
        // the last option sat in a box of its own: "i like that!". The same
        // look holds whichever option is chosen: the rule above
        // "Chat about this" and the dialog's bottom rule bound the box.
        let n = 40;
        let dialog = |chosen: usize| {
            let opt = |k: usize, text: &str| {
                let mark = if k == chosen { "❯" } else { " " };
                plain_row(&format!("{mark} {k}. {text}"), n)
            };
            vec![
                ben_row("❯ quiz me", n),
                plain_row("", n),
                plain_row("⏺ Reading 1 file…", n),
                rule_row(n),
                plain_row("←  ☐ Weights  ✔ Submit  →", n),
                plain_row("", n),
                plain_row("│ How should they reach students?", n),
                plain_row("", n),
                opt(1, "Private release"),
                opt(2, "Baked in"),
                opt(3, "Type something."),
                rule_row(n),
                opt(4, "Chat about this"),
                plain_row("", n),
                plain_row("Enter to select · Esc to cancel", n),
                rule_row(n),
                plain_row("", n),
            ]
        };
        for chosen in 1..=4 {
            let l = classify(&dialog(chosen)).unwrap();
            assert_eq!(kinds(&l), [Ben, Claude, PromptBox], "option {}", chosen);
            assert_eq!(l.zones[1].rows, 2..11, "option {}", chosen);
            assert_eq!(l.zones[2].rows, 11..16, "option {}", chosen);
        }
        // Some sessions draw the dialog with no bottom rule: the box then
        // ends at the footer.
        for chosen in 1..=4 {
            let mut rows = dialog(chosen);
            rows.remove(15);
            let l = classify(&rows).unwrap();
            assert_eq!(kinds(&l), [Ben, Claude, PromptBox], "no bottom rule, option {}", chosen);
            assert_eq!(l.zones[1].rows, 2..11, "no bottom rule, option {}", chosen);
            assert_eq!(l.zones[2].rows, 11..15, "no bottom rule, option {}", chosen);
            assert!(!l.zones[2].bottom_rule);
            assert!(!l.row(14).skip, "the footer is drawn");
        }
    }

    #[test]
    fn a_review_page_boxes_its_last_options() {
        // Ben, 2026-12-03: the "Review your answers" page has no rule above
        // its options, so it was drawn plain. Its last options and footer
        // are the box, from the blank row above them.
        let n = 40;
        let page = |bottom_rule: bool| {
            let mut rows = vec![
                ben_row("❯ quiz me", n),
                plain_row("", n),
                plain_row("⏺ Calling 1 tool…", n),
                rule_row(n),
                plain_row("←  ☒ Weights  ✔ Submit  →", n),
                plain_row("", n),
                plain_row("Review your answers", n),
                plain_row("", n),
                plain_row(" ● Weights?", n),
                plain_row("   → Private release", n),
                plain_row("", n),
                plain_row("❯ 1. Submit answers", n),
                plain_row("  2. Cancel", n),
                plain_row("", n),
                plain_row("Enter to select · Esc to cancel", n),
            ];
            if bottom_rule {
                rows.push(rule_row(n));
            }
            rows.push(plain_row("", n));
            rows
        };
        let l = classify(&page(true)).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        assert_eq!(l.zones[1].rows, 2..10);
        assert_eq!(l.zones[2].rows, 10..16);
        assert!(l.zones[2].bottom_rule);
        let l = classify(&page(false)).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        assert_eq!(l.zones[2].rows, 10..15);
        assert!(!l.zones[2].bottom_rule);
    }

    #[test]
    fn adjacent_messages_are_two_ben_turns() {
        // Controller ruling: a Ben run splits at every row starting `❯ `.
        let n = 40;
        let rows = vec![
            ben_row("❯ one", n),
            ben_row("  more of one", n),
            ben_row("❯ two", n),
        ];
        let l = classify(&rows).unwrap();
        assert_eq!(kinds(&l), [Ben, Ben]);
        assert_eq!(l.zones[0].rows, 0..2);
        assert_eq!(l.zones[1].rows, 2..3);
        assert_eq!(l.row(2).hidden, vec![0..1]);
    }

    #[test]
    fn shell_is_not_classified() {
        assert!(classify(&screen("shell")).is_none());
    }

    #[test]
    fn grey_row_without_prompt_marker_below_the_top_is_not_ben() {
        let row = RowView {
            text: "  hello"
                .chars()
                .chain(std::iter::repeat(' '))
                .take(40)
                .collect(),
            bg: vec![Some((55, 55, 55)); 40],
        };
        assert!(classify(&[plain_row("", 40), row]).is_none());
    }

    #[test]
    fn bens_message_cut_off_at_the_top_is_an_open_ben_turn() {
        // The tool call fixture's two-line message is at rows 6 and 7; with
        // rows 0 to 6 gone, its second row is row 0 and has no marker.
        let rows = screen("tool-call");
        assert!(starts_with_marker(&rows[6]) && !starts_with_marker(&rows[7]));
        let l = classify(&rows[7..]).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        let ben = &l.zones[0];
        assert_eq!(ben.rows, 0..1);
        assert!(ben.open_top);
        // Right-aligned like any Ben turn, with nothing hidden: its first
        // row carries no marker.
        assert!(ben.cols.start > 0 && ben.cols.end == 120);
        assert!(l.row(0).shift > 0);
        assert_eq!(l.row(0).panel, Some(Ben));
        assert_eq!(l.row(0).hidden, Vec::<Range<usize>>::new());
        assert!(!l.zones[1].open_top);
    }

    #[test]
    fn bash_mode_marks_a_prompt_box_and_a_ben_turn() {
        let n = 40;
        let rows = vec![
            ben_row("! ls", n),
            plain_row("", n),
            plain_row("  notes.txt", n),
            plain_row("", n),
            rule_row(n),
            plain_row("! git status", n),
            rule_row(n),
        ];
        let l = classify(&rows).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        assert_eq!(l.zones[0].rows, 0..1);
        assert!(!l.zones[0].open_top);
        // The `!` is hidden as the `❯` is; the cell keeps it, so copy does.
        assert_eq!(l.row(0).hidden, vec![0..1]);
        assert_eq!(l.zones[2].rows, 4..7);
    }

    #[test]
    fn header_with_a_picker_and_no_turn_is_classified() {
        // A fresh session with the /model picker open: the header and the
        // picker, no Ben turn and no prompt box. The look stays on, with no
        // panels, and the header and picker are text the dots leave clear.
        let mut rows = screen("picker");
        for row in &mut rows[6..=10] {
            *row = plain_row("", 120);
        }
        let l = classify(&rows).unwrap();
        assert!(l.zones.is_empty());
        assert!(l.text_rows().contains(&1) && l.text_rows().contains(&27));
    }

    #[test]
    fn claude_turn_at_the_top_is_open_when_row_0_is_blank() {
        let mut rows = screen("cutoff");
        rows[0] = plain_row("", 120);
        let l = classify(&rows).unwrap();
        assert_eq!(l.zones[0].kind, Claude);
        assert_eq!(l.zones[0].rows.start, 1);
        assert!(l.zones[0].open_top);
    }

    #[test]
    fn streaming_rows_stay_in_the_claude_panel() {
        let l = classify(&streaming_screen()).unwrap();
        assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
        assert_eq!(l.zones[1].rows, 2..4);
    }

    #[test]
    fn ben_line_at_full_width_is_not_shifted() {
        let l = classify(&ben_screen_with_last_nonblank(39, 40)).unwrap();
        assert_eq!(l.zones[0].cols, 0..40);
        assert_eq!(l.row(0).shift, 0);
    }

    #[test]
    fn clicks_left_of_shifted_text_land_in_the_row() {
        let l = classify(&screen("one-line")).unwrap();
        let r = l.zones[0].rows.start;
        let s = l.row(r).shift;
        assert_eq!(l.model_column(r, s + 2), 2);
        assert_eq!(l.model_column(r, 0), 0);
        assert_eq!(l.model_column(l.zones[1].rows.start, 7), 7);
    }

    #[test]
    fn model_column_for_is_the_identity_without_a_layout_or_row() {
        let l = classify(&screen("one-line")).unwrap();
        let r = l.zones[0].rows.start;
        let s = l.row(r).shift;
        assert_eq!(model_column_for(None, r as i64, s + 2), s + 2);
        assert_eq!(model_column_for(Some(&l), r as i64, s + 2), 2);
        assert_eq!(model_column_for(Some(&l), -1, 9), 9);
    }

    #[test]
    fn short_rows_count_missing_cells_as_blank() {
        // A live row can be shorter than the pane; the width comes from the
        // caller, and the missing cells are blank with no background.
        let mut rows = streaming_screen();
        rows[2].text.truncate(9);
        rows[2].bg.truncate(9);
        let l = classify_width(&rows, 40).unwrap();
        assert_eq!(l.ncols, 40);
        assert_eq!(l.zones[1].rows, 2..4);
        // A Ben row painted on fewer than half the pane's cells is not his.
        let short = vec![row_of("❯ hi", 15, Some(BEN_BG[0]))];
        assert!(classify_width(&short, 40).is_none());
    }
}
