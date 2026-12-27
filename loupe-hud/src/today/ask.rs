//! AskTabView.swift: what Ben asked the session box's session and what it
//! answered, oldest first, with a line to type a question. A permission the
//! session waits on is answered here with Allow or Deny.

use unicode_segmentation::UnicodeSegmentation;

use crate::askbox::ask_log::{Entry, State};
use crate::sessions::trim_ws;
use crate::vault::{civil, Zone, MONTHS};

pub const EMPTY_TEXT: &str = "Nothing asked yet. Hold right Option with right Command and speak, or type below.";
pub const PLACEHOLDER: &str = "Ask the session";
pub const SEND_TEXT: &str = "Send";
pub const OPEN_SESSION_TEXT: &str = "Open session";
pub const OPEN_SESSION_TIP: &str = "Show the session's tab in Loupe";
pub const ALLOW_TEXT: &str = "Allow";
pub const DENY_TEXT: &str = "Deny";
pub const ANSWER_IN_SESSION_TEXT: &str = "Answer it in the session";

/// The empty text's padding; the entries' padding and spacing; a row's
/// spacing; the input's spacing, padding and line limit.
pub const EMPTY_PADDING: f64 = 24.0;
pub const ENTRIES_PADDING: f64 = 14.0;
pub const ENTRY_SPACING: f64 = 16.0;
pub const ROW_SPACING: f64 = 5.0;
pub const META_SPACING: f64 = 8.0;
pub const INPUT_SPACING: f64 = 8.0;
pub const INPUT_PADDING: (f64, f64) = (14.0, 10.0);
pub const INPUT_MAX_LINES: usize = 5;
pub const IN_FRONT_LINES: usize = 2;
pub const DIVIDER_OPACITY: f64 = 0.5;

/// The state's word beside the date; none for a reply.
pub fn status(state: State) -> Option<&'static str> {
    match state {
        State::Sending => Some("Sending"),
        State::Working => Some("Working"),
        State::Approval => Some("Waiting on a permission"),
        State::Failed => Some("Not answered"),
        State::Reply => None,
    }
}

/// The status is red for a failure, blue otherwise.
pub fn status_is_failure(state: State) -> bool {
    state == State::Failed
}

/// The answer shown: a failure's reason with its first character in
/// uppercase (`prefix(1).uppercased()`), the text as it is otherwise.
pub fn answer(entry: &Entry) -> String {
    if entry.state != State::Failed {
        return entry.text.clone();
    }
    let mut g = entry.text.graphemes(true);
    match g.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), g.as_str()),
        None => String::new(),
    }
}

/// The answer is in the primary color only for a reply.
pub fn answer_is_primary(state: State) -> bool {
    state == State::Reply
}

pub fn in_front_text(in_front: &str) -> String {
    format!("In front: {in_front}")
}

/// Allow and Deny show only with the request's id; the link always does.
pub fn shows_verdict(entry: &Entry) -> bool {
    entry.state == State::Approval && entry.request_id.is_some()
}

pub fn shows_approval(entry: &Entry) -> bool {
    entry.state == State::Approval
}

/// `askedAt.formatted(date: .abbreviated, time: .shortened)`: through
/// Foundation in the user's locale when installed ([`crate::dates`]), else
/// as en_US writes it: "Dec 26, 2026 at 3:04 PM", a narrow no-break space
/// before the period of the day.
pub fn asked_at_text(t: f64) -> String {
    if let Some(d) = crate::dates::installed() {
        return d.abbreviated_date_short_time(t);
    }
    let c = civil(t, Zone::Local);
    let (h, m) = super::hour_minute(t);
    let (h12, period) = match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    };
    let month = &MONTHS[(c.month - 1) as usize][..3];
    format!("{month} {}, {} at {h12}:{m:02}\u{202F}{period}", c.day, c.year)
}

/// The words Send sends: the draft trimmed of whitespace and line breaks;
/// Send is disabled while they are empty.
pub fn words(draft: &str) -> Option<&str> {
    let w = trim_ws(draft);
    (!w.is_empty()).then_some(w)
}

/// The question field each time the tab is shown: HUDContentView's switch
/// builds a new AskTabView, so its `@State draft` starts over, and Send is
/// disabled with it.
pub const DRAFT_WHEN_SHOWN: &str = "";

/// Whether the entries changed so the view must be built again (and
/// scrolled to the last, as `onChange(of: entries.last)` does).
pub fn last_changed(before: &[Entry], after: &[Entry]) -> bool {
    before.last() != after.last()
}

/// What of the exchanges drawn stays when the log changes: the first `gone`
/// are taken away (the log drops its oldest), then of the rest the first
/// `kept` are the same exchanges as now, by id, and any after them go too.
#[derive(Debug, PartialEq, Eq)]
pub struct Redraw {
    pub gone: usize,
    pub kept: usize,
}

pub fn redraw(before: &[Entry], after: &[Entry]) -> Redraw {
    let gone = match after.first() {
        Some(first) => before.iter().position(|e| e.id == first.id).unwrap_or(before.len()),
        None => before.len(),
    };
    let kept = before[gone..].iter().zip(after).take_while(|(a, b)| a.id == b.id).count();
    Redraw { gone, kept }
}

/// `.lineLimit(2)` with `.truncationMode(.middle)`: the first line as it
/// wraps, then the rest cut in its middle to fit one. `wide` measures a
/// piece on one line.
pub fn two_lines(text: &str, width: f64, wide: impl Fn(&str) -> f64) -> String {
    let fits = |s: &str| wide(s) <= width;
    if fits(text) || width <= 0.0 {
        return text.to_string();
    }
    // The first line ends at the last space it reaches, or in its only word.
    let mut end = 0;
    for (i, _) in text.char_indices().filter(|(_, c)| *c == ' ') {
        if !fits(&text[..i]) {
            break;
        }
        end = i;
    }
    if end == 0 {
        end = text.grapheme_indices(true).map(|(i, _)| i).take_while(|&i| fits(&text[..i])).last().unwrap_or(0);
    }
    let rest = text[end..].trim_start_matches(' ');
    let rest = if fits(rest) {
        rest.to_string()
    } else {
        let letters: Vec<&str> = rest.graphemes(true).collect();
        let cut = |keep: usize| format!("{}…{}", letters[..keep.div_ceil(2)].concat(), letters[letters.len() - keep / 2..].concat());
        let (mut low, mut high) = (0, letters.len());
        while low + 1 < high {
            let mid = (low + high) / 2;
            if fits(&cut(mid)) {
                low = mid;
            } else {
                high = mid;
            }
        }
        cut(low)
    };
    format!("{}\n{rest}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::midnight;

    fn entry(state: State, text: &str) -> Entry {
        Entry {
            id: 1,
            asked_at: 0.0,
            question: "q".into(),
            in_front: None,
            state,
            text: text.into(),
            request_id: None,
        }
    }

    #[test]
    fn each_state_but_a_reply_has_its_word() {
        assert_eq!(status(State::Sending), Some("Sending"));
        assert_eq!(status(State::Working), Some("Working"));
        assert_eq!(status(State::Approval), Some("Waiting on a permission"));
        assert_eq!(status(State::Failed), Some("Not answered"));
        assert_eq!(status(State::Reply), None);
        assert!(status_is_failure(State::Failed) && !status_is_failure(State::Working));
    }

    #[test]
    fn a_failure_s_reason_starts_with_a_capital() {
        assert_eq!(answer(&entry(State::Failed, "the gate is down")), "The gate is down");
        assert_eq!(answer(&entry(State::Failed, "ß x")), "SS x");
        assert_eq!(answer(&entry(State::Failed, "")), "");
        assert_eq!(answer(&entry(State::Reply, "lower")), "lower");
        assert!(answer_is_primary(State::Reply) && !answer_is_primary(State::Failed));
    }

    #[test]
    fn allow_and_deny_need_the_request_s_id() {
        let mut e = entry(State::Approval, "Bash: ls");
        assert!(shows_approval(&e) && !shows_verdict(&e));
        e.request_id = Some("r1".into());
        assert!(shows_verdict(&e));
        assert!(!shows_approval(&entry(State::Reply, "")));
    }

    #[test]
    fn the_date_is_abbreviated_with_a_short_time() {
        let t = midnight(2026, 12, 26, Zone::Local).unwrap();
        assert_eq!(asked_at_text(t + 15.0 * 3600.0 + 4.0 * 60.0), "Dec 26, 2026 at 3:04\u{202F}PM");
        assert_eq!(asked_at_text(t + 30.0), "Dec 26, 2026 at 12:00\u{202F}AM");
        assert_eq!(asked_at_text(t + 12.0 * 3600.0 + 59.0), "Dec 26, 2026 at 12:00\u{202F}PM");
        assert_eq!(in_front_text("Safari"), "In front: Safari");
    }

    #[test]
    fn only_words_that_are_not_blank_are_sent() {
        assert_eq!(words("  what next?\n"), Some("what next?"));
        assert_eq!(words(" \n\t"), None);
    }

    #[test]
    fn the_tab_shown_again_starts_with_an_empty_question_and_send_disabled() {
        assert_eq!(DRAFT_WHEN_SHOWN, "");
        assert_eq!(words(DRAFT_WHEN_SHOWN), None);
    }

    #[test]
    fn the_view_follows_a_change_to_the_last_entry() {
        let a = vec![entry(State::Working, "")];
        let b = vec![entry(State::Reply, "done")];
        assert!(last_changed(&a, &b));
        assert!(!last_changed(&a, &a.clone()));
        assert!(last_changed(&[], &a));
    }

    #[test]
    fn an_exchange_keeps_its_row_while_it_is_in_the_log() {
        let log = |ids: std::ops::Range<i64>| -> Vec<Entry> { ids.map(|id| Entry { id, ..entry(State::Reply, "") }).collect() };
        assert_eq!(redraw(&log(1..4), &log(1..5)), Redraw { gone: 0, kept: 3 });
        assert_eq!(redraw(&log(1..4), &log(2..5)), Redraw { gone: 1, kept: 2 });
        assert_eq!(redraw(&log(1..4), &log(8..9)), Redraw { gone: 3, kept: 0 });
        assert_eq!(redraw(&log(1..4), &log(1..2)), Redraw { gone: 0, kept: 1 });
        assert_eq!(redraw(&log(1..4), &[]), Redraw { gone: 3, kept: 0 });
        assert_eq!(redraw(&[], &log(1..3)), Redraw { gone: 0, kept: 0 });
    }

    #[test]
    fn what_was_in_front_is_cut_in_the_middle_of_its_second_line() {
        let wide = |s: &str| s.chars().count() as f64;
        assert_eq!(two_lines("short", 10.0, wide), "short");
        assert_eq!(two_lines("one two three four", 9.0, wide), "one two\nthre…four");
        assert_eq!(two_lines("one two three", 9.0, wide), "one two\nthree");
        assert_eq!(two_lines("abcdefghijklmnopqrstuvwxyz", 7.0, wide), "abcdefg\nhij…xyz");
        assert_eq!(two_lines("anything", 0.0, wide), "anything");
    }
}
