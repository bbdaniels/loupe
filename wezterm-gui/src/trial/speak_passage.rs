//! Speak a passage (`loupe_trial_speak_passage`): Ben selects text in a
//! reply, holds the dictation key and speaks; the quote and his comment are
//! sent to the session together. The feature takes a hold of the dictation
//! keys over a pane with a Claude session in which text is selected
//! (`Feature::claim_dictation` on `DictationHold::Pane`); his words are then
//! not typed into the prompt box but come to `on_dictation`, which sends the
//! quoted selection with them through the shared outbox (`send_when_idle`),
//! so a session still at work gets them when its turn ends. With nothing
//! selected, or in a pane with no session, dictation types as before.

use super::{
    cancel_sends, refresh_windows, send_when_idle, session, waiting, ActionContext, ActionSpec,
    Badge, DictationHold, Feature, Notices, Place, Sent, SessionState, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub struct SpeakPassage;
pub static FEATURE: SpeakPassage = SpeakPassage;

const NAME: &str = "speak_passage";

const ACTIONS: &[ActionSpec] = &[ActionSpec {
    name: "speak_passage.cancel",
    brief: "Drop this tab's spoken passages not yet sent",
    doc: "Drops the quoted passages and comments still waiting for the front pane's session",
    keys: &[],
}];

/// The words that open the prompt, before the quote.
const LEAD: &str = "About this passage:";

/// How long a notice of what became of a send stays after the tab's title.
const NOTICE_FOR: Duration = Duration::from_secs(8);
const NOTICE_COLOR: &str = "#e0a030";

static NOTICES: Notices = Notices::new(NOTICE_FOR);
static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

/// The marks Claude Code sets at the start of each block of a reply (its
/// text, each tool call): `●` on Linux, `⏺` on macOS.
const REPLY_MARKERS: [char; 2] = ['●', '⏺'];

/// The glyphs of Claude Code's spinner, which starts the line under a turn
/// (`✻ Worked for 8s · done 1:40 PM` once it is over). `·`, also a frame of
/// the spinner, is left out: it can start a line of a reply.
const SPINNER: [char; 5] = ['✢', '✳', '✶', '✻', '✽'];

/// Whether `line` is Claude Code's line under a turn, its spinner and what
/// it is doing or took, rather than text of the reply.
fn is_turn_status(line: &str) -> bool {
    let mut chars = line.trim_start().chars();
    chars.next().map_or(false, |c| SPINNER.contains(&c)) && chars.next() == Some(' ')
}

/// Whether `line` is only a time of day and perhaps a model's name, as
/// `01:40 PM claude-haiku-5-5`, set at the right edge above a reply (seen
/// in the diff fixture; its source, Claude Code or Ben's status line, is not
/// known).
fn is_time_stamp(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let time = words.next().unwrap_or("");
    let half = words.next().unwrap_or("");
    let rest = words.count();
    let clock = match time.split_once(':') {
        Some((h, m)) => {
            (1..=2).contains(&h.len())
                && m.len() == 2
                && h.chars().chain(m.chars()).all(|c| c.is_ascii_digit())
        }
        None => false,
    };
    clock && (half == "AM" || half == "PM") && rest <= 1
}

/// Line `line` with a reply marker at its start, after any indentation and
/// followed by a space or nothing, made a space, so its text keeps its
/// column.
fn unmark(line: &str) -> String {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    match rest.chars().next() {
        Some(marker) if REPLY_MARKERS.contains(&marker) => {
            let after = &rest[marker.len_utf8()..];
            if after.is_empty() || after.starts_with(' ') {
                format!("{} {}", &line[..indent], after)
            } else {
                line.to_string()
            }
        }
        _ => line.to_string(),
    }
}

/// The selected text as a quote: Claude Code's reply markers made spaces,
/// its line under a turn and the time stamp above a reply dropped, the
/// indentation all the lines share taken off, trailing spaces, blank lines
/// before and after, and runs of blank lines squashed to one. Lines are kept
/// as they are on screen (Claude Code wraps its replies itself, so a
/// paragraph comes as several lines). Empty when nothing but these was
/// selected.
pub fn clean_quote(selection: &str) -> String {
    let lines: Vec<String> = selection
        .lines()
        .filter(|line| !is_turn_status(line) && !is_time_stamp(line))
        .map(|line| unmark(line).trim_end().to_string())
        .collect();
    let common = lines
        .iter()
        .filter(|line| !line.is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    let mut quote: Vec<&str> = vec![];
    for line in &lines {
        let text = if line.trim().is_empty() {
            ""
        } else {
            &line[common..]
        };
        if text.is_empty() && quote.last().map_or(true, |last| last.is_empty()) {
            continue;
        }
        quote.push(text);
    }
    while quote.last() == Some(&"") {
        quote.pop();
    }
    quote.join("\n")
}

/// The prompt for `comment` on the passage `quote` (as `clean_quote` gives
/// it): the lead, the quote with each line set off by `> `, and the comment.
pub fn compose(quote: &str, comment: &str) -> String {
    let quoted: Vec<String> = quote
        .lines()
        .map(|line| {
            if line.is_empty() {
                ">".to_string()
            } else {
                format!("> {line}")
            }
        })
        .collect();
    format!("{LEAD}\n\n{}\n\n{}", quoted.join("\n"), comment.trim())
}

/// Whether a hold over a pane whose session is in `state`, with `selection`
/// selected, is this feature's: a session is there and the selection holds
/// a passage.
fn takes(state: SessionState, selection: Option<&str>) -> bool {
    state != SessionState::NoSession && selection.map_or(false, |s| !clean_quote(s).is_empty())
}

impl Feature for SpeakPassage {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_speak_passage
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        if action != "speak_passage.cancel" {
            return;
        }
        if let Some(pane) = ctx.pane {
            let n = cancel_sends(NAME, pane, None);
            log::info!("Loupe speak_passage: pane {pane}: dropped {n} waiting");
            refresh_windows();
        }
    }

    fn claim_dictation(&self, hold: &DictationHold) -> bool {
        match hold {
            DictationHold::Pane { pane, selection } => {
                takes(session(*pane).state, selection.as_deref())
            }
            DictationHold::SessionBox { .. } => false,
        }
    }

    fn on_dictation(&self, hold: &DictationHold, text: &str) {
        let DictationHold::Pane {
            pane,
            selection: Some(selection),
        } = hold
        else {
            return;
        };
        let quote = clean_quote(selection);
        if quote.is_empty() {
            return;
        }
        let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        send_when_idle(NAME, *pane, tag, &compose(&quote, text), Place::Last);
        refresh_windows();
    }

    fn on_sent(&self, sent: &Sent) {
        if let Err(refusal) = sent.result {
            log::warn!(
                "Loupe speak_passage: pane {}: not sent: {refusal:?}",
                sent.pane
            );
            NOTICES.show(
                sent.pane,
                format!("Passage not sent: {}", refusal.words()),
                Instant::now(),
            );
        }
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        let n: usize = panes.iter().map(|p| waiting(NAME, *p).len()).sum();
        if n > 0 {
            return Some(Badge {
                text: match n {
                    1 => "1 passage waits".to_string(),
                    n => format!("{n} passages wait"),
                },
                color: None,
            });
        }
        NOTICES.text(panes, Instant::now()).map(|text| Badge {
            text,
            color: Some(NOTICE_COLOR.to_string()),
        })
    }

    fn on_tick(&self, tick: &Tick) {
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        NOTICES.forget(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;
    use crate::trial::Screen;

    /// The text of `rows` of `screen` as WezTerm copies a selection of whole
    /// rows: each row's text, trailing spaces taken off, joined by newlines.
    fn selected(screen: &Screen, rows: std::ops::Range<usize>) -> String {
        screen.text()[rows].join("\n")
    }

    #[test]
    fn a_reply_marker_and_the_shared_indent_are_taken_off() {
        let selection = "● There are two ways to do this:\n\n  1. Keep the old name,\n     which keeps callers.\n  2. Rename it.   \n";
        assert_eq!(
            clean_quote(selection),
            "There are two ways to do this:\n\n1. Keep the old name,\n   which keeps callers.\n2. Rename it."
        );
        assert_eq!(clean_quote("  ⏺ Done."), "Done.");
    }

    #[test]
    fn a_selection_inside_a_line_is_kept_as_it_is() {
        assert_eq!(clean_quote("old name"), "old name");
        // A bullet in the middle of a line is text, not the reply marker.
        assert_eq!(clean_quote("a ● b"), "a ● b");
        // A marker glued to a word is not Claude Code's either.
        assert_eq!(clean_quote("●x"), "●x");
    }

    #[test]
    fn blank_lines_are_squashed_and_trimmed() {
        assert_eq!(clean_quote("\n\n  one\n\n\n\n  two\n\n"), "one\n\ntwo");
        assert_eq!(clean_quote(" \n ● \n  "), "");
    }

    #[test]
    fn the_prompt_quotes_the_passage_then_gives_the_comment() {
        assert_eq!(
            compose("First line.\n\nSecond.", "  Say why this is so. "),
            "About this passage:\n\n> First line.\n>\n> Second.\n\nSay why this is so."
        );
    }

    #[test]
    fn a_hold_is_taken_only_over_a_session_with_a_passage_selected() {
        assert!(takes(SessionState::Idle, Some("a passage")));
        assert!(takes(SessionState::Working, Some("a passage")));
        assert!(!takes(SessionState::NoSession, Some("a passage")));
        assert!(!takes(SessionState::Idle, None));
        assert!(!takes(SessionState::Idle, Some(" ● \n")));
    }

    #[test]
    fn the_newest_reply_of_each_fixture_is_quoted_without_its_marker() {
        let mut quoted = 0;
        for name in ["one-line", "tool-call", "diff", "multiline-paste", "tmux"] {
            let screen = Screen::from_rows(screen(name), 120, &[]);
            let Some(rows) = screen.last_reply_rows() else {
                continue;
            };
            let raw = selected(&screen, rows);
            let quote = clean_quote(&raw);
            assert!(!quote.is_empty(), "fixture {}: {:?}", name, raw);
            let first = quote.lines().next().unwrap();
            assert!(
                !first.starts_with(REPLY_MARKERS) && !first.starts_with(' '),
                "fixture {}: {:?}",
                name,
                quote
            );
            assert!(
                !quote.starts_with('\n') && !quote.ends_with('\n'),
                "fixture {}: {:?}",
                name,
                quote
            );
            assert!(
                raw.contains(first.trim()),
                "fixture {}: {:?} not in {:?}",
                name,
                first,
                raw
            );
            quoted += 1;
        }
        assert!(quoted >= 2, "only {} fixtures had a reply", quoted);
    }

    #[test]
    fn the_quotes_of_real_replies_are_their_text() {
        let quote = |name: &str| {
            let screen = Screen::from_rows(screen(name), 120, &[]);
            clean_quote(&selected(&screen, screen.last_reply_rows().unwrap()))
        };
        assert_eq!(quote("one-line"), "ok");
        assert_eq!(quote("picker"), "ok");
        assert_eq!(quote("tool-call"), "Listed 1 directory\n\ndone");
        let diff = quote("diff");
        assert!(
            diff.starts_with("Bash(find /data/loupe-fixtures"),
            "{:?}",
            diff
        );
        assert!(diff.ends_with("4  The end.\n\ndone"), "{:?}", diff);
        assert!(!diff.contains("01:40 PM"), "{:?}", diff);
        assert!(
            diff.contains("\n⎿ \u{a0}Error: Exit code 1\n"),
            "{:?}",
            diff
        );
    }

    #[test]
    fn status_lines_and_time_stamps_are_known() {
        assert!(is_turn_status("✻ Worked for 8s · done 1:40 PM"));
        assert!(is_turn_status("✶ Pondering… (3s · esc to interrupt)"));
        assert!(!is_turn_status("· a point of the reply"));
        assert!(!is_turn_status("✻x"));
        assert!(is_time_stamp("      01:40 PM claude-haiku-5-5"));
        assert!(is_time_stamp("9:05 AM"));
        assert!(!is_time_stamp("10:30 AM is when we meet"));
        assert!(!is_time_stamp("1:5 PM"));
    }
}
