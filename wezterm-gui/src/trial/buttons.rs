//! Buttons (`loupe_trial_buttons`): the options in a reply are drawn as
//! clickable marks, a label over each option's number or letter; a click
//! sends that answer. Two kinds of options are found on screen:
//!
//! - A dialog's options: Claude Code's permission prompt, a picker or a
//!   question dialog, which stand in place of the prompt box and number their
//!   options `1.` to `9.`. A click presses that digit in the dialog
//!   (`press_dialog_key`), as Ben's own key would.
//! - A list of options in the newest reply: a run of items numbered `1.`,
//!   `2.` (or `1)`), or lettered `A.`, `B.` (or `a)`), in a reply that asks a
//!   question (`asks`). A click sends the option, its marker and its text,
//!   as Ben's answer (`send_prompt`), when the session is idle and its prompt
//!   box empty.
//!
//! A click that cannot be sent leaves a badge on the tab for a few seconds
//! (`NOTICE_FOR`) saying why. The palette action `buttons.pick` answers an
//! option by its number or letter from the keyboard.

use super::{
    press_dialog_key, refresh_windows, send_prompt, ActionContext, ActionSpec, Badge, Feature, Hit,
    Mark, MarkStyle, PromptBox, Refusal, Screen, ScreenCache, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wezterm_term::KeyCode;

pub struct Buttons;
pub static FEATURE: Buttons = Buttons;

const NAME: &str = "buttons";

/// The fill of an option's label: a blue that stands out from Claude Code's
/// own colors.
const LABEL_RGB: (u8, u8, u8) = (64, 128, 224);
const LABEL_ALPHA: f32 = 0.9;

/// How long the badge saying why an answer was not sent stays on the tab.
const NOTICE_FOR: Duration = Duration::from_secs(8);
const NOTICE_COLOR: &str = "#e0a040";

/// How many rows above a list its lead in is read for a question.
const LEAD_IN_ROWS: usize = 3;

/// Words that, in a list's lead in or after it, make the list a choice even
/// without a question mark ("Pick one of these:"). Guesses.
const CHOICE_WORDS: &[&str] = &["choose", "pick", "prefer", "which", "option", "let me know"];

const ACTIONS: &[ActionSpec] = &[ActionSpec {
    name: "buttons.pick",
    brief: "Answer an option on screen by its number or letter",
    doc: "Sends the option of the newest reply, or presses the option of the dialog, \
          that has the number or letter you type",
    keys: &[],
}];

/// What answering an option does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Presses this digit in the dialog on screen.
    Key(char),
    /// Sends this text as Ben's reply.
    Prompt(String),
}

/// One option found on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The row of its marker, counted from the top of the visible screen.
    pub row: usize,
    /// The cells of its marker, `1.` or `B)`, which its label covers.
    pub cols: Range<usize>,
    /// Its number or letter, the label's text.
    pub label: String,
    pub answer: Answer,
}

impl Choice {
    /// Its mark's id: its place in the list worked out from the screen.
    fn id(index: usize) -> u64 {
        index as u64
    }
}

/// How an item of a list is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Count {
    Number,
    Upper,
    Lower,
}

/// One item of a list as a row starts it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    /// The column of its marker.
    indent: usize,
    count: Count,
    /// Its place in the list, from 1.
    ordinal: u32,
    /// The cells of its marker, the `.` or `)` included.
    marker: Range<usize>,
    /// The column its text starts at.
    text_col: usize,
}

/// The column of the first cell of `row` that is not a space, from `from`.
fn first_ink(row: &[char], from: usize) -> Option<usize> {
    (from..row.len()).find(|&c| row[c] != ' ')
}

/// The item that row `row` starts, when it starts one: its marker after
/// any indent (and, for a dialog, the `❯` of the selected option), a number
/// or one letter followed by `.` or `)`, or held in `(` and `)`, then a
/// space and text.
fn parse_item(row: &[char]) -> Option<Item> {
    let mut at = first_ink(row, 0)?;
    if row[at] == '❯' {
        at = first_ink(row, at + 1)?;
    }
    let indent = at;
    let start = at;
    let open = row[at] == '(';
    if open {
        at += 1;
    }
    let body_start = at;
    while at < row.len() && row[at].is_ascii_digit() {
        at += 1;
    }
    let (count, ordinal) = if at > body_start {
        if at - body_start > 2 {
            return None;
        }
        let digits: String = row[body_start..at].iter().collect();
        (Count::Number, digits.parse().ok()?)
    } else {
        let c = *row.get(at)?;
        if !c.is_ascii_alphabetic() {
            return None;
        }
        at += 1;
        let count = if c.is_ascii_uppercase() {
            Count::Upper
        } else {
            Count::Lower
        };
        (count, (c.to_ascii_lowercase() as u32) - ('a' as u32) + 1)
    };
    let close = *row.get(at)?;
    let closes = if open {
        close == ')'
    } else {
        close == '.' || close == ')'
    };
    if !closes {
        return None;
    }
    at += 1;
    if row.get(at) != Some(&' ') {
        return None;
    }
    let text_col = first_ink(row, at)?;
    Some(Item {
        indent,
        count,
        ordinal,
        marker: start..at,
        text_col,
    })
}

/// The text of `row` from column `from`, its runs of spaces made one.
fn words(row: &[char], from: usize) -> String {
    let text: String = row.get(from..).unwrap_or(&[]).iter().collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The label of an item: its number or letter as written.
fn label_of(row: &[char], item: &Item) -> String {
    row[item.marker.clone()]
        .iter()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

/// A list found in rows: its items, each with the rows its text runs over.
struct List {
    items: Vec<(usize, Item)>,
    /// The row after its last item's last row.
    end: usize,
}

/// The lists in `rows[range]`: runs of at least two items of one kind and
/// one indent counted 1, 2, 3 (or A, B, C) without a gap. Between two items
/// may come blank rows and rows indented deeper than the items (a wrapped
/// item, a sublist, an item's description); a row indented no deeper that
/// does not start the next item ends the list. Lists in order, by their
/// first row.
fn lists(rows: &[Vec<char>], range: Range<usize>) -> Vec<List> {
    let mut found = vec![];
    let mut current: Option<List> = None;
    let finish = |list: Option<List>, found: &mut Vec<List>| {
        if let Some(list) = list {
            if list.items.len() >= 2 {
                found.push(list);
            }
        }
    };
    for r in range.clone() {
        let row = &rows[r];
        let item = parse_item(row);
        if let Some(list) = current.as_mut() {
            let (_, last) = list.items.last().expect("a list holds an item");
            let next = item.as_ref().map_or(false, |item| {
                item.indent == last.indent
                    && item.count == last.count
                    && item.ordinal == last.ordinal + 1
            });
            if next {
                list.items.push((r, item.clone().expect("checked above")));
                list.end = r + 1;
                continue;
            }
            match first_ink(row, 0) {
                None => continue,
                Some(ink) if ink > last.indent => {
                    list.end = r + 1;
                    continue;
                }
                Some(_) => finish(current.take(), &mut found),
            }
        }
        if let Some(item) = item.filter(|item| item.ordinal == 1) {
            current = Some(List {
                items: vec![(r, item)],
                end: r + 1,
            });
        }
    }
    finish(current, &mut found);
    found
}

/// Whether `c` starts a bullet of a sublist, as Claude Code draws one.
fn is_bullet(c: char) -> bool {
    matches!(c, '-' | '*' | '•' | '◦' | '▪' | '‣')
}

/// The full text of the item at row `r`: its first row and the rows that
/// continue it, those indented to its text's column, until the next item, a
/// sublist's bullet, or any other row.
fn item_text(rows: &[Vec<char>], r: usize, item: &Item, end: usize) -> String {
    let mut text = words(&rows[r], item.text_col);
    for row in rows.iter().take(end).skip(r + 1) {
        match first_ink(row, 0) {
            Some(ink)
                if ink == item.text_col && !is_bullet(row[ink]) && parse_item(row).is_none() =>
            {
                text.push(' ');
                text.push_str(&words(row, ink));
            }
            _ => break,
        }
    }
    text
}

/// Whether the rows from `from` to `end` ask Ben to choose: a question mark,
/// or one of `CHOICE_WORDS`.
fn asks(rows: &[Vec<char>], from: usize, end: usize) -> bool {
    rows[from..end].iter().any(|row| {
        let text: String = row.iter().collect::<String>().to_lowercase();
        text.contains('?') || CHOICE_WORDS.iter().any(|w| text.contains(w))
    })
}

/// The options of the last list in the reply over `reply` that asks Ben to
/// choose (`asks`, read from `LEAD_IN_ROWS` above the list to the reply's
/// end); each sends its marker and its text.
fn reply_choices(rows: &[Vec<char>], reply: Range<usize>) -> Vec<Choice> {
    let reply = reply.start.min(rows.len())..reply.end.min(rows.len());
    let Some(list) = lists(rows, reply.clone()).pop() else {
        return vec![];
    };
    let first = list.items[0].0;
    let lead_in = first.saturating_sub(LEAD_IN_ROWS).max(reply.start);
    if !asks(rows, lead_in, reply.end) {
        return vec![];
    }
    list.items
        .iter()
        .map(|(r, item)| {
            let marker: String = rows[*r][item.marker.clone()].iter().collect();
            Choice {
                row: *r,
                cols: item.marker.clone(),
                label: label_of(&rows[*r], item),
                answer: Answer::Prompt(format!("{marker} {}", item_text(rows, *r, item, list.end))),
            }
        })
        .collect()
}

/// The options of the dialog in `rows[from..]`: its last numbered list,
/// options 1 to 9, each answered by its digit.
fn dialog_choices(rows: &[Vec<char>], from: usize) -> Vec<Choice> {
    let from = from.min(rows.len());
    let Some(list) = lists(rows, from..rows.len()).pop() else {
        return vec![];
    };
    list.items
        .iter()
        .filter(|(_, item)| item.count == Count::Number && item.ordinal <= 9)
        .map(|(r, item)| Choice {
            row: *r,
            cols: item.marker.clone(),
            label: label_of(&rows[*r], item),
            answer: Answer::Key(char::from_digit(item.ordinal, 10).expect("one digit")),
        })
        .collect()
}

/// The options on `screen`: a dialog's, when a dialog stands in place of the
/// prompt box, read below the last turn the classifier finds; else the
/// newest reply's, when the session is not at work on screen and its prompt
/// box is empty, so that an answer can be sent; else none.
pub fn choices(screen: &Screen) -> Vec<Choice> {
    let rows: Vec<Vec<char>> = screen.rows.iter().map(|row| row.text.clone()).collect();
    match screen.prompt_box() {
        PromptBox::Absent => {
            let below = screen.layout.as_ref().map_or(0, |layout| {
                layout
                    .zones
                    .iter()
                    .filter(|z| z.kind != crate::panels::PanelKind::PromptBox)
                    .map(|z| z.rows.end)
                    .max()
                    .unwrap_or(0)
            });
            dialog_choices(&rows, below)
        }
        PromptBox::Empty if !screen.working() => match screen.last_reply_rows() {
            Some(reply) => reply_choices(&rows, reply),
            None => vec![],
        },
        _ => vec![],
    }
}

/// The marks of `choices`, a label over each marker.
fn marks(choices: &[Choice]) -> Vec<Mark> {
    choices
        .iter()
        .enumerate()
        .map(|(i, choice)| Mark {
            id: Choice::id(i),
            row: choice.row,
            cols: choice.cols.clone(),
            rgb: LABEL_RGB,
            alpha: LABEL_ALPHA,
            style: MarkStyle::Label(choice.label.clone()),
            clickable: true,
        })
        .collect()
}

/// Why an answer was not sent, in a few words for the badge.
fn refusal_words(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::EmptyText => "nothing to send",
        Refusal::NoPane => "the pane is gone",
        Refusal::NoSession => "no session here",
        Refusal::Busy => "the session is busy",
        Refusal::NoPromptBox => "a dialog is open",
        Refusal::PromptBoxHoldsText => "the prompt box holds text",
        Refusal::WriteFailed => "writing failed",
        Refusal::NotSubmitted => "pasted but not submitted",
    }
}

static CHOICES: ScreenCache<Vec<Choice>> = ScreenCache::new();

lazy_static::lazy_static! {
    /// Why the last answer in each pane was not sent, and when.
    static ref NOTICES: Mutex<HashMap<PaneId, (String, Instant)>> = Mutex::new(HashMap::new());
}

fn notices() -> MutexGuard<'static, HashMap<PaneId, (String, Instant)>> {
    NOTICES.lock().unwrap_or_else(|e| e.into_inner())
}

fn notice(pane: PaneId, refusal: Refusal) {
    log::warn!("Loupe buttons: pane {pane}: the answer was not sent: {refusal:?}");
    notices().insert(
        pane,
        (
            format!("Not sent: {}", refusal_words(refusal)),
            Instant::now(),
        ),
    );
    refresh_windows();
}

/// Answers `choice` in pane `pane`.
fn answer(pane: PaneId, choice: &Choice) {
    notices().remove(&pane);
    let result = match &choice.answer {
        Answer::Key(digit) => press_dialog_key(pane, KeyCode::Char(*digit)),
        Answer::Prompt(text) => send_prompt(pane, text, move |result| {
            if let Err(refusal) = result {
                notice(pane, refusal);
            }
        }),
    };
    if let Err(refusal) = result {
        notice(pane, refusal);
    }
    refresh_windows();
}

/// The option labeled `label` among `choices`, its case not counted.
fn find_label<'a>(choices: &'a [Choice], label: &str) -> Option<&'a Choice> {
    let label = label
        .trim()
        .trim_end_matches(['.', ')'])
        .trim_start_matches('(');
    choices
        .iter()
        .find(|choice| choice.label.eq_ignore_ascii_case(label))
}

impl Feature for Buttons {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_buttons
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        if action != "buttons.pick" {
            return;
        }
        let choices = CHOICES.get(pane, choices).unwrap_or_default();
        if choices.is_empty() {
            log::info!("Loupe buttons: pane {pane}: no options on screen");
            return;
        }
        let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
        let description = format!(
            "Answer with one of the options on screen: {}",
            labels.join(", ")
        );
        ctx.read_line(&description, "Option: ", move |line| {
            let Some(line) = line else {
                return;
            };
            match find_label(&choices, &line) {
                Some(choice) => answer(pane, choice),
                None => log::info!("Loupe buttons: pane {pane}: no option {line:?}"),
            }
        });
    }

    fn pane_marks(&self, pane: PaneId) -> Vec<Mark> {
        CHOICES
            .get(pane, choices)
            .map_or(vec![], |choices| marks(&choices))
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        let Some(pane) = hit.pane else {
            return;
        };
        let choices = CHOICES.latest(pane).unwrap_or_default();
        if let Some(choice) = choices.get(hit.mark as usize) {
            answer(pane, choice);
        }
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let notices = notices();
        panes
            .iter()
            .find_map(|pane| notices.get(pane))
            .filter(|(_, at)| at.elapsed() < NOTICE_FOR)
            .map(|(text, _)| Badge {
                text: text.clone(),
                color: Some(NOTICE_COLOR.to_string()),
            })
    }

    fn on_tick(&self, tick: &Tick) {
        let expired = {
            let mut notices = notices();
            let before = notices.len();
            notices.retain(|_, (_, at)| tick.now.saturating_duration_since(*at) < NOTICE_FOR);
            notices.len() != before
        };
        if expired {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        CHOICES.forget(pane);
        notices().remove(&pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;
    use crate::panels::RowView;

    fn chars(rows: &[&str]) -> Vec<Vec<char>> {
        rows.iter().map(|r| r.chars().collect()).collect()
    }

    fn fixture(name: &str) -> Screen {
        Screen::from_rows(screen(name), 120, &[])
    }

    /// The one-line fixture with its reply, row 8, made `reply`, the rows
    /// after it in place of the blank rows below.
    fn with_reply(reply: &[&str]) -> Screen {
        let mut rows = screen("one-line");
        for (i, text) in reply.iter().enumerate() {
            rows[8 + i] = RowView::plain(text, 120);
        }
        Screen::from_rows(rows, 120, &[])
    }

    #[test]
    fn items_are_read_with_their_markers() {
        let item = |s: &str| parse_item(&s.chars().collect::<Vec<_>>());
        let one = item("  1. Keep the old name").unwrap();
        assert_eq!((one.indent, one.count, one.ordinal), (2, Count::Number, 1));
        assert_eq!((one.marker.clone(), one.text_col), (2..4, 5));
        let b = item("   B) Rename it").unwrap();
        assert_eq!(
            (b.count, b.ordinal, b.marker.clone()),
            (Count::Upper, 2, 3..5)
        );
        let c = item(" (c) third").unwrap();
        assert_eq!(
            (c.count, c.ordinal, c.marker.clone()),
            (Count::Lower, 3, 1..4)
        );
        let selected = item("  ❯ 5.  Haiku 5.5").unwrap();
        assert_eq!((selected.ordinal, selected.marker.clone()), (5, 4..6));
        assert!(item("  1.5 is a number").is_none());
        assert!(item("  Hello. there").is_none());
        assert!(item("  2026. was a year").is_none());
        assert!(item("  e.g. this").is_none());
        assert!(item("").is_none());
    }

    #[test]
    fn a_permission_prompt_is_answered_by_its_digits() {
        let found = choices(&fixture("dialog"));
        let keys: Vec<_> = found.iter().map(|c| (c.row, c.answer.clone())).collect();
        assert_eq!(
            keys,
            vec![
                (34, Answer::Key('1')),
                (35, Answer::Key('2')),
                (36, Answer::Key('3')),
                (37, Answer::Key('4')),
            ]
        );
        // The label covers the marker, after the `❯` of the selected one.
        assert_eq!(found[0].cols, 3..5);
        assert_eq!(found[1].cols, 3..5);
        assert_eq!(found[0].label, "1");
    }

    #[test]
    fn a_picker_is_answered_by_its_digits() {
        let found = choices(&fixture("picker"));
        let rows: Vec<usize> = found.iter().map(|c| c.row).collect();
        assert_eq!(rows, vec![30, 31, 32, 33, 34]);
        assert_eq!(found[4].answer, Answer::Key('5'));
        assert_eq!(found[4].cols, 4..6);
    }

    #[test]
    fn screens_without_options_have_no_buttons() {
        for name in ["one-line", "tool-call", "diff", "cutoff", "shell"] {
            assert_eq!(choices(&fixture(name)), vec![], "fixture {name}");
        }
    }

    #[test]
    fn the_last_reply_is_found_on_a_fixture() {
        let screen = with_reply(&["● Which name should the module take?"]);
        let reply = screen.last_reply_rows().expect("a reply");
        assert!(reply.contains(&8), "{:?}", reply);
        assert!(!reply.contains(&6), "{:?}", reply);
    }

    #[test]
    fn a_reply_that_asks_has_buttons_that_send_its_options() {
        let screen = with_reply(&[
            "● There are two ways to do this:",
            "",
            "  1. Keep the old name and add an alias, which keeps every",
            "     caller working.",
            "  2. Rename it everywhere.",
            "",
            "  Which do you want?",
        ]);
        let found = choices(&screen);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!((found[0].row, found[0].cols.clone()), (10, 2..4));
        assert_eq!(found[0].label, "1");
        assert_eq!(
            found[0].answer,
            Answer::Prompt(
                "1. Keep the old name and add an alias, which keeps every caller working."
                    .to_string()
            )
        );
        assert_eq!(
            found[1].answer,
            Answer::Prompt("2. Rename it everywhere.".to_string())
        );
        let marks = marks(&found);
        assert_eq!(marks[1].style, MarkStyle::Label("2".to_string()));
        assert!(marks.iter().all(|m| m.clickable));
    }

    #[test]
    fn a_list_that_asks_nothing_has_no_buttons() {
        let screen = with_reply(&[
            "● I made three changes:",
            "",
            "  1. Renamed the module.",
            "  2. Fixed the tests.",
            "  3. Updated the docs.",
        ]);
        assert_eq!(choices(&screen), vec![]);
    }

    #[test]
    fn the_last_of_two_lists_is_the_choice_and_letters_count() {
        let rows = chars(&[
            "● Done:",
            "  1. one",
            "  2. two",
            "  Pick one of these next steps:",
            "  A. Ship it",
            "     - with a note",
            "  B. Wait",
        ]);
        let found = reply_choices(&rows, 0..rows.len());
        let labels: Vec<_> = found.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, vec!["A", "B"]);
        assert_eq!(found[0].answer, Answer::Prompt("A. Ship it".to_string()));
    }

    #[test]
    fn a_list_ends_at_a_paragraph_or_a_gap_in_its_count() {
        let rows = chars(&["  1. one", "  Then a paragraph?", "  2. two"]);
        assert_eq!(reply_choices(&rows, 0..rows.len()), vec![]);
        let rows = chars(&["  1. one?", "  3. three"]);
        assert_eq!(reply_choices(&rows, 0..rows.len()), vec![]);
    }

    #[test]
    fn a_reply_with_options_while_the_box_holds_text_has_no_buttons() {
        let mut rows = screen("one-line");
        rows[8] = RowView::plain("● Which one?", 120);
        rows[9] = RowView::plain("  1. this", 120);
        rows[10] = RowView::plain("  2. that", 120);
        rows[36] = RowView::plain("❯ my own words", 120);
        assert_eq!(choices(&Screen::from_rows(rows, 120, &[])), vec![]);
    }

    #[test]
    fn an_option_is_found_by_its_label() {
        let screen = with_reply(&["● Which?", "  a) this", "  b) that"]);
        let found = choices(&screen);
        assert_eq!(find_label(&found, " B ").map(|c| c.row), Some(10));
        assert_eq!(find_label(&found, "a)").map(|c| c.row), Some(9));
        assert!(find_label(&found, "c").is_none());
    }
}
