//! Finds Ben's turns, Claude's turns and the prompt box in a Claude Code
//! screen, and plans how each row is drawn (spec, "How Loupe finds the turns").

use super::{PanelKind, Rgb, RowView};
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
    /// A cell background the panel's fill replaces: the background Claude
    /// Code painted behind this row of Ben's message.
    pub clear_bg: Option<Rgb>,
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

/// The background painted across a row: its first cell's background, when
/// at least half the row's cells carry it. `None` for a row on the default
/// background. Claude Code paints one behind every row of Ben's message;
/// which color it paints is not read (it changed from #373737 to #323232 in
/// December 2026, and differs through tmux and in a light theme).
fn painted_bg(row: &RowView, ncols: usize) -> Option<Rgb> {
    let c = cell_bg(row, 0)?;
    let painted = (0..ncols).filter(|&k| cell_bg(row, k) == Some(c)).count();
    (painted * 2 >= ncols).then(|| c)
}

/// Text with all whitespace taken out, so a message compares equal however
/// Claude Code wrapped it, mid-word included.
pub fn squash<'a>(chars: impl IntoIterator<Item = &'a char>) -> String {
    chars.into_iter().filter(|c| !c.is_whitespace()).collect()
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

/// The prompt box: the last pair of rule rows with no rule row between them
/// whose first row between starts with `❯` (after leading spaces), and the
/// rows between; with whether its last row is a rule.
fn find_prompt_box(rows: &[RowView], ncols: usize, blank: &[bool]) -> Option<(Range<usize>, bool)> {
    let n = rows.len();
    // The prompt box: the last pair of rule rows with no rule row between
    // them whose first row between starts with `❯` (after leading spaces),
    // and the rows between. A question dialog's last option ("Chat about
    // this") and the dialog's foot are a prompt box too, whether or not the
    // option is chosen: its first row starts with the option's number. Ben,
    // 2026-12-03, of that look when the option was chosen: "i like that!".
    let rules: Vec<usize> = (0..n).filter(|&i| is_rule_row(&rows[i], ncols)).collect();
    rules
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
        })
}

/// The text in the prompt box's input as Ben would send it, whitespace taken
/// out (`squash`): read when he presses Enter, the moment he sends. `None`
/// with no prompt box, an empty one, or a dialog in its place.
pub fn prompt_input(rows: &[RowView], ncols: usize) -> Option<String> {
    prompt_box_text(rows, ncols).filter(|text| !text.is_empty())
}

/// What the prompt box's input holds, read as `prompt_input` reads it:
/// `Some("")` for an empty prompt box, `None` with no prompt box or a dialog
/// in its place.
pub fn prompt_box_text(rows: &[RowView], ncols: usize) -> Option<String> {
    read_prompt_box(rows, ncols, false)
}

/// What the prompt box's input holds that was typed: as `prompt_box_text`,
/// with the dim cells left out (`RowView::dim`), so Claude Code's
/// placeholder in an empty box (`Try "write a test for <filepath>"`) and the
/// dim suggestion it offers after a turn read as the empty box they are.
/// For a prompt sent by Loupe, which must not land on Ben's own words but
/// must not take a suggestion for them either.
pub fn prompt_box_typed(rows: &[RowView], ncols: usize) -> Option<String> {
    read_prompt_box(rows, ncols, true)
}

/// Whether the screen shows Claude Code at work on a turn: "esc to
/// interrupt" in the footer under the prompt box, or the spinner row above
/// it, a glyph and a word ending in `…` ("· Prestidigitating… (running
/// UserPromptSubmit hook · 0s)", "✽ Pouncing…"). A finished turn's row,
/// "✻ Worked for 8s · done 1:40 PM", has no `…`, and its footer no "esc to
/// interrupt". Both patterns are read from Claude Code 2.1 in the fixtures;
/// a later version may word them otherwise. With no prompt box, the last
/// three rows are searched for the footer.
pub fn session_working(rows: &[RowView], ncols: usize) -> bool {
    let blank: Vec<bool> = rows.iter().map(RowView::is_blank).collect();
    let text = |r: usize| rows[r].text.iter().collect::<String>();
    let footer = |from: usize| (from..rows.len()).any(|r| text(r).contains("esc to interrupt"));
    let Some((pb, _)) = find_prompt_box(rows, ncols, &blank) else {
        return footer(rows.len().saturating_sub(3));
    };
    let spinner = (0..pb.start)
        .rev()
        .filter(|&r| !blank[r])
        .take(3)
        .any(|r| is_spinner_row(&text(r)));
    footer(pb.end) || spinner
}

/// Claude Code's spinner row while it works: one glyph, a space, and a word
/// ending in `…`.
fn is_spinner_row(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let glyph = words.next().unwrap_or("");
    let word = words.next().unwrap_or("");
    glyph.chars().count() == 1
        && glyph.chars().all(|c| "·✢✳✶✻✽*".contains(c))
        && word.ends_with('…')
        && word.chars().count() > 1
}

/// The prompt box's input, whitespace taken out, with or without its dim
/// cells: the one reading behind `prompt_box_text` and `prompt_box_typed`.
fn read_prompt_box(rows: &[RowView], ncols: usize, typed_only: bool) -> Option<String> {
    let blank: Vec<bool> = rows.iter().map(RowView::is_blank).collect();
    let (pb, _) = find_prompt_box(rows, ncols, &blank)?;
    let mut inside = pb.filter(|&r| !is_rule_row(&rows[r], ncols));
    let first_row = inside.next()?;
    let first = &rows[first_row];
    let start = first.text.iter().position(|c| *c != ' ')?;
    if !is_marker(first.text[start]) {
        return None;
    }
    let cells = |row: &RowView, from: usize| -> String {
        let kept = row
            .text
            .iter()
            .enumerate()
            .skip(from)
            .filter(|(col, _)| !(typed_only && row.is_dim(*col)))
            .map(|(_, c)| c);
        squash(kept)
    };
    let mut text = cells(first, start + 1);
    for r in inside {
        text.push_str(&cells(&rows[r], 0));
    }
    Some(text)
}

/// How far a message whose marker row is `i` runs, read from the messages Ben
/// sent: the row after its last row, when the marker row begins one of them.
/// Rows after it count while their text goes on with the message (blank rows
/// inside it included), and the row where the message ends or runs past what
/// was read at Enter (characters not yet echoed over ssh) is its last.
fn sent_extent(rows: &[RowView], i: usize, end: usize, sent: &[String]) -> Option<usize> {
    let first = squash(rows[i].text.get(2..).unwrap_or(&[]));
    if first.is_empty() {
        return None;
    }
    sent.iter()
        .filter(|m| !m.is_empty() && (m.starts_with(&first) || first.starts_with(m.as_str())))
        .map(|m| {
            let mut acc = first.clone();
            let mut last = i;
            let mut j = i + 1;
            while j < end && acc.len() < m.len() && !starts_with_marker(&rows[j]) {
                let t = squash(&rows[j].text);
                if !t.is_empty() {
                    let cand = format!("{}{}", acc, t);
                    if m.starts_with(&cand) {
                        acc = cand;
                        last = j;
                    } else if cand.starts_with(m.as_str()) {
                        last = j;
                        break;
                    } else {
                        break;
                    }
                }
                j += 1;
            }
            last + 1
        })
        .max()
}

/// How far a message that begins at row `i` runs by its painted background:
/// while the rows below are painted across and start no new message.
fn painted_extent(rows: &[RowView], i: usize, end: usize, ncols: usize) -> usize {
    let mut j = i + 1;
    while j < end && !starts_with_marker(&rows[j]) && painted_bg(&rows[j], ncols).is_some() {
        j += 1;
    }
    j
}

/// How far a message cut off at the top of the screen runs: the rows from
/// row 0 whose text ends one of the messages in `sent`. Its marker row is
/// gone, so only its text tells it from Claude's rows: Claude Code also paints
/// a block of tool output while the pointer is on it (Ben, 2026-12-24: "all
/// the bash was seeded as my turns"). An end shorter than 12 characters counts
/// only when the painted run from row 0 stops where the text does.
fn cut_off_extent(
    rows: &[RowView],
    ncols: usize,
    blank: &[bool],
    end: usize,
    sent: &[String],
) -> Option<usize> {
    let painted = |r: usize| painted_bg(&rows[r], ncols).is_some();
    if end == 0 || starts_with_marker(&rows[0]) || (blank[0] && !painted(0)) {
        return None;
    }
    let painted_end = if painted(0) {
        painted_extent(rows, 0, end, ncols)
    } else {
        0
    };
    let mut acc = String::new();
    let mut found = None;
    let mut j = 0;
    while j < end && !starts_with_marker(&rows[j]) {
        acc.push_str(&squash(&rows[j].text));
        if !sent.iter().any(|m| m.contains(&acc)) {
            break;
        }
        if !blank[j] && sent.iter().any(|m| m.ends_with(&acc)) {
            // Blank rows painted below the text are the message's too.
            let mut e = j + 1;
            while e < painted_end && blank[e] {
                e += 1;
            }
            if acc.chars().count() >= 12 || e == painted_end {
                found = Some(e);
            }
        }
        j += 1;
    }
    found
}

/// The messages of Ben's whose first row is on screen, painted as Claude Code
/// paints them, each `squash`ed. Kept with those read at Enter
/// (`sent::seen`), they find a message by its text once its first row has
/// scrolled off, one sent from the phone or before Loupe started included. A
/// message that runs to the last row given may go on below it and is left out.
pub fn messages_on_screen(rows: &[RowView], layout: &PanelLayout) -> Vec<String> {
    layout
        .zones
        .iter()
        .filter(|z| z.kind == PanelKind::Ben && z.rows.end < rows.len())
        .filter(|z| {
            let first = &rows[z.rows.start];
            starts_with_marker(first) && painted_bg(first, layout.ncols).is_some()
        })
        .map(|z| {
            let mut text = squash(&rows[z.rows.start].text[2..]);
            for row in &rows[z.rows.start + 1..z.rows.end] {
                text.push_str(&squash(&row.text));
            }
            text
        })
        .filter(|text| !text.is_empty())
        .collect()
}

/// Ben's turns among rows `0..end` (the rows above the prompt box). A turn
/// begins at a row starting with `❯ ` or `! ` that either begins a message Ben
/// sent (`sent`, read from the prompt box each time he pressed Enter, or from
/// the screen while its first row showed) or is painted across, as Claude Code
/// paints his messages. It runs as far as the longer of the two reads. A
/// message cut off at the top of the screen is found by its text alone.
fn find_ben_turns(
    rows: &[RowView],
    ncols: usize,
    blank: &[bool],
    end: usize,
    sent: &[String],
) -> Vec<Range<usize>> {
    let mut turns: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    if let Some(e) = cut_off_extent(rows, ncols, blank, end, sent) {
        turns.push(0..e);
        i = e;
    }
    while i < end {
        if !starts_with_marker(&rows[i]) {
            i += 1;
            continue;
        }
        let by_text = sent_extent(rows, i, end, sent);
        let by_bg = painted_bg(&rows[i], ncols).map(|_| painted_extent(rows, i, end, ncols));
        match by_text.max(by_bg) {
            Some(e) => {
                turns.push(i..e);
                i = e;
            }
            None => i += 1,
        }
    }
    turns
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
    classify_sent(rows, ncols, &[])
}

/// `classify_width` knowing the messages Ben sent in this pane (each
/// `squash`ed), which find his turns by their text.
pub fn classify_sent(rows: &[RowView], ncols: usize, sent: &[String]) -> Option<PanelLayout> {
    let n = rows.len();
    let blank: Vec<bool> = rows.iter().map(RowView::is_blank).collect();

    let prompt_box = find_prompt_box(rows, ncols, &blank);
    let ben_end = prompt_box.as_ref().map_or(n, |(pb, _)| pb.start);
    let ben_turns = find_ben_turns(rows, ncols, &blank, ben_end, sent);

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
                clear_bg: cell_bg(&rows[r], 0),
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

    /// The grey Claude Code painted behind Ben's message until December 2026.
    const BEN_GREY: Rgb = (0x37, 0x37, 0x37);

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
            dim: vec![false; ncols],
        }
    }

    /// A row of Ben's message, painted across the full width.
    fn ben_row(text: &str, ncols: usize) -> RowView {
        row_of(text, ncols, Some(BEN_GREY))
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
        // Only the painted grey differs, which each row's plan clears.
        let r = a.zones[0].rows.start;
        let plain = |p: RowPlan| RowPlan { clear_bg: None, ..p };
        assert_eq!(plain(a.row(r)), plain(b.row(r)));
        assert_eq!(a.row(r).clear_bg, Some((0x37, 0x37, 0x37)));
        assert_eq!(b.row(r).clear_bg, Some((0x3a, 0x3a, 0x3a)));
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
            dim: vec![false; 40],
        };
        assert!(classify(&[plain_row("", 40), row]).is_none());
    }

    #[test]
    fn bens_message_cut_off_at_the_top_is_an_open_ben_turn() {
        // The tool call fixture's two-line message is at rows 6 and 7; with
        // rows 0 to 6 gone, its second row is row 0 and has no marker.
        let rows = screen("tool-call");
        assert!(starts_with_marker(&rows[6]) && !starts_with_marker(&rows[7]));
        // Its text was read while its first row was on screen.
        let seen = messages_on_screen(&rows, &classify(&rows).unwrap());
        assert_eq!(seen.len(), 1);
        let l = classify_sent(&rows[7..], 120, &seen).unwrap();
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
        let short = vec![row_of("❯ hi", 15, Some(BEN_GREY))];
        assert!(classify_width(&short, 40).is_none());
    }

    /// Claude Code 2.1.349 (2026-12-16) paints Ben's message in palette color
    /// 236 through tmux, a grey no list knew: the turn is still found, by its
    /// marker and painted row, and by its text once he has sent it.
    #[test]
    fn a_turn_in_a_new_grey_is_found() {
        let rows = screen("tmux-dec16");
        let ben = |l: &PanelLayout| l.zones.iter().filter(|z| z.kind == Ben).count();
        assert_eq!(ben(&classify(&rows).unwrap()), 1);
        let sent = vec![squash(&"reply with only the word ok".chars().collect::<Vec<_>>())];
        assert_eq!(ben(&classify_sent(&rows, 120, &sent).unwrap()), 1);
    }

    /// What Enter sends is read from the prompt box, wrapped lines joined.
    #[test]
    fn the_prompt_box_input_is_read() {
        let rows = screen("multiline-paste-dec16");
        assert_eq!(
            prompt_input(&rows, 120).as_deref(),
            Some("firstpastedlinesecondpastedlinethirdpastedline")
        );
        let ncols = 30;
        let empty = vec![rule_row(ncols), plain_row("❯ ", ncols), rule_row(ncols)];
        assert_eq!(prompt_input(&empty, ncols), None);
    }

    /// An empty prompt box is told from a missing one, so that nothing is
    /// sent while a dialog stands in its place.
    #[test]
    fn an_empty_prompt_box_is_told_from_none() {
        let ncols = 30;
        let empty = vec![rule_row(ncols), plain_row("❯ ", ncols), rule_row(ncols)];
        assert_eq!(prompt_box_text(&empty, ncols).as_deref(), Some(""));
        let held = vec![rule_row(ncols), plain_row("❯ hello", ncols), rule_row(ncols)];
        assert_eq!(prompt_box_text(&held, ncols).as_deref(), Some("hello"));
        assert_eq!(prompt_box_text(&[plain_row("● Done.", ncols)], ncols), None);
        assert_eq!(prompt_box_text(&screen("dialog"), 120), None);
    }

    /// A working session is told from an idle one on screen: the footer's
    /// "esc to interrupt" and the spinner while a turn runs, neither once it
    /// is done.
    #[test]
    fn a_working_session_is_told_from_an_idle_one() {
        use crate::panels::fixtures::screen_at;
        for name in ["one-line", "tool-call", "dialog", "diff", "tmux"] {
            let rows = screen_at(name, "esc to interrupt");
            assert!(session_working(&rows, 120), "{}: working not seen", name);
        }
        for name in ["one-line", "tool-call", "diff", "tmux-truecolor", "multiline-paste"] {
            assert!(!session_working(&screen(name), 120), "{}: idle read as working", name);
        }
        // The spinner alone, footer cut off.
        let ncols = 30;
        let rows = vec![
            plain_row("✽ Pouncing…", ncols),
            plain_row("", ncols),
            rule_row(ncols),
            plain_row("❯ ", ncols),
            rule_row(ncols),
        ];
        assert!(session_working(&rows, ncols));
        let mut done = rows.clone();
        done[0] = plain_row("✻ Churned for 2s · done 1:30 PM", ncols);
        assert!(!session_working(&done, ncols));
    }

    /// Claude Code's dim placeholder in an empty box and its dim suggestion
    /// after a turn are no one's words: `prompt_box_typed` leaves them out,
    /// while `prompt_box_text`, which Enter reads, still sees them.
    #[test]
    fn dim_placeholder_text_is_not_typed() {
        use crate::panels::fixtures::screen_at;
        // The placeholder on the first screen of a session.
        for name in ["one-line", "tmux-truecolor", "multiline-paste", "picker"] {
            let rows = screen_at(name, "Try \"");
            assert_eq!(
                prompt_box_typed(&rows, 120).as_deref(),
                Some(""),
                "{}: the placeholder reads as typed", name
            );
            assert!(
                prompt_box_text(&rows, 120).map_or(false, |t| t.starts_with("Try")),
                "{}: no placeholder on the screen read", name
            );
        }
        // The suggestion after a turn, all of it dim.
        let rows = screen("tool-call");
        assert_eq!(
            prompt_box_text(&rows, 120).as_deref(),
            Some("showmewhat'sinnotes.txt")
        );
        assert_eq!(prompt_box_typed(&rows, 120).as_deref(), Some(""));
        // Typed text is read whole.
        let rows = screen("multiline-paste-dec16");
        assert_eq!(prompt_box_typed(&rows, 120), prompt_box_text(&rows, 120));
        assert_eq!(prompt_box_typed(&screen("dialog"), 120), None);
    }

    /// With no painted background at all, a message Ben sent is found by its
    /// text: wrapped mid-word, with a blank row inside, up to where it ends.
    #[test]
    fn a_sent_message_is_found_by_its_text() {
        let ncols = 30;
        let rows = vec![
            plain_row("❯ please look at the scr", ncols),
            plain_row("  eenshot", ncols),
            plain_row("", ncols),
            plain_row("  and fix it", ncols),
            plain_row("", ncols),
            plain_row("● Done.", ncols),
            plain_row("", ncols),
            rule_row(ncols),
            plain_row("❯ ", ncols),
            rule_row(ncols),
        ];
        assert!(classify(&rows).unwrap().zones.iter().all(|z| z.kind != Ben));
        let sent = vec!["pleaselookatthescreenshotandfixit".to_string()];
        let l = classify_sent(&rows, ncols, &sent).unwrap();
        assert_eq!(kinds(&l), vec![Ben, Claude, PromptBox]);
        assert_eq!(l.zones[0].rows, 0..4);
        assert_eq!(l.zones[1].rows, 5..6);
    }

    /// Characters typed just before Enter that had not yet come back over ssh
    /// are missing from what was read; the row they end is still the turn's.
    #[test]
    fn a_message_read_short_still_ends_on_its_row() {
        let ncols = 20;
        let rows = vec![
            plain_row("❯ one two three", ncols),
            plain_row("  four five", ncols),
            plain_row("", ncols),
            plain_row("● ok", ncols),
        ];
        let sent = vec!["onetwothreefourfi".to_string()];
        let l = classify_sent(&rows, ncols, &sent).unwrap();
        assert_eq!(l.zones[0].kind, Ben);
        assert_eq!(l.zones[0].rows, 0..2);
    }

    /// A sent message cut off at the top of the screen is found by its end.
    #[test]
    fn a_sent_message_cut_off_at_the_top_is_found() {
        let ncols = 30;
        let rows = vec![
            plain_row("  the second half of it", ncols),
            plain_row("", ncols),
            plain_row("● ok", ncols),
        ];
        let sent = vec!["thefirsthalfofthemessageandthesecondhalfofit".to_string()];
        let l = classify_sent(&rows, ncols, &sent).unwrap();
        assert_eq!(kinds(&l), vec![Ben, Claude]);
        assert!(l.zones[0].open_top);
        // Matching no sent message and not painted grey, it is Claude's text.
        let l = classify_sent(&rows, ncols, &[]);
        assert!(l.map_or(true, |l| l.zones.iter().all(|z| z.kind != Ben)));
    }

    /// A marker row on the default background that matches nothing sent is
    /// not a turn (Claude's text, or a quoted prompt).
    #[test]
    fn an_unsent_unpainted_marker_row_is_not_a_turn() {
        let ncols = 20;
        let rows = vec![
            plain_row("❯ something", ncols),
            plain_row("", ncols),
            rule_row(ncols),
            plain_row("❯ ", ncols),
            rule_row(ncols),
        ];
        let sent = vec!["otherthing".to_string()];
        let l = classify_sent(&rows, ncols, &sent).unwrap();
        assert!(l.zones.iter().all(|z| z.kind != Ben));
    }

    /// Claude Code 2.1.358 paints a block of tool output #3d3d3d while the
    /// pointer is on it, the shade it gives a message of Ben's under the
    /// pointer. As seen on 2026-12-24, the block began above the screen.
    #[test]
    fn painted_tool_output_at_the_top_is_claudes() {
        let n = 60;
        let hover = |text: &str| row_of(text, n, Some((0x3d, 0x3d, 0x3d)));
        let rows = vec![
            hover("          }"),
            hover("        ],"),
            hover("        \"total\": 71"),
            hover(""),
            hover("● Bash(sleep 40; make test)"),
            hover("  ⎿  Running in the background"),
            hover(""),
            plain_row("", n),
            ben_row("❯ ok second one is there }", n),
            plain_row("", n),
            plain_row("● Reading 1 file", n),
            plain_row("", n),
            rule_row(n),
            plain_row("❯ ", n),
            rule_row(n),
        ];
        // His message ends as the block's first row does; the block goes on.
        let seen = messages_on_screen(&rows, &classify_width(&rows, n).unwrap());
        assert_eq!(seen, vec!["oksecondoneisthere}".to_string()]);
        for sent in [&[][..], &seen[..]] {
            let l = classify_sent(&rows, n, sent).unwrap();
            assert_eq!(kinds(&l), vec![Claude, Ben, Claude, PromptBox]);
            assert_eq!(l.zones[0].rows, 0..6);
            assert!(l.zones[0].open_top);
            assert_eq!(l.zones[1].rows, 8..9);
        }
    }

    /// The last few characters of a message, alone on a painted row at the
    /// top, are his; so are painted blank rows inside and below his text.
    #[test]
    fn a_short_or_blank_edged_end_of_a_message_is_his() {
        let n = 40;
        let rows = vec![
            ben_row("❯ first part of the message", n),
            ben_row("", n),
            ben_row("  hidden", n),
            ben_row("", n),
            plain_row("", n),
            plain_row("● ok", n),
        ];
        let seen = messages_on_screen(&rows, &classify_width(&rows, n).unwrap());
        for top in 1..3 {
            let l = classify_sent(&rows[top..], n, &seen).unwrap();
            assert_eq!(kinds(&l), vec![Ben, Claude]);
            assert_eq!(l.zones[0].rows, 0..4 - top);
        }
    }

    /// A message that runs off the bottom is not read, since it may go on.
    #[test]
    fn a_message_cut_off_at_the_bottom_is_not_read() {
        let rows = vec![ben_row("❯ first part", 40), ben_row("  second", 40)];
        let l = classify_width(&rows, 40).unwrap();
        assert!(messages_on_screen(&rows, &l).is_empty());
    }
}
