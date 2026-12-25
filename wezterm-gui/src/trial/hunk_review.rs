//! Hunk review (`loupe_trial_hunk_review`): each diff hunk Claude Code shows
//! for an edit (`● Update(path)`, `● Edit(path)` and the like, followed by
//! numbered lines marked `-` and `+`) carries two labels at the right of
//! its first row, Accept and Reject (`MarkStyle::Label`). A click records
//! that verdict (a second click on the same label takes it back); the
//! verdicts so far are counted on a third label, Send review, on the last
//! hunk's last row. Clicking it, or the palette action `hunk_review.send`,
//! sends every verdict as one reply (`send_when_idle`, so it waits for the
//! turn under way to end), which asks Claude to keep the accepted hunks
//! and revert the rejected ones. Once sent, those hunks lose their labels.
//! `hunk_review.clear` forgets the verdicts not sent.
//!
//! A hunk is known by its file, its first line number and its lines, so
//! that its verdict stays with it as the screen scrolls.

use super::{
    cancel_sends, refresh_windows, send_when_idle, waiting, ActionContext, ActionSpec, Badge,
    Feature, Hit, Mark, MarkStyle, Place, Screen, ScreenCache, Sent,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};

pub struct HunkReview;
pub static FEATURE: HunkReview = HunkReview;

const NAME: &str = "hunk_review";

const ACCEPT_RGB: (u8, u8, u8) = (60, 160, 90);
const REJECT_RGB: (u8, u8, u8) = (200, 70, 60);
const SEND_RGB: (u8, u8, u8) = (64, 128, 224);
/// A label's fill when its hunk has no verdict yet, when it shows the
/// verdict, and when the verdict is the other one.
const OPEN_ALPHA: f32 = 0.8;
const CHOSEN_ALPHA: f32 = 1.0;
const OTHER_ALPHA: f32 = 0.3;

/// The cells of the labels, counted back from the right edge of the pane.
const LABEL_WIDTH: usize = 8;
const SEND_WIDTH: usize = 16;

/// The lines of a hunk the reply quotes; the rest are counted.
const QUOTED_LINES: usize = 6;

/// The tools whose calls Claude Code shows as a diff.
const EDIT_TOOLS: &[&str] = &["Update", "Edit", "MultiEdit", "Write", "NotebookEdit"];

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "hunk_review.send",
        brief: "Send the hunk review",
        doc: "Sends the verdicts on the diff hunks, accept or reject, as one reply",
        keys: &[],
    },
    ActionSpec {
        name: "hunk_review.clear",
        brief: "Clear the hunk review",
        doc: "Forgets the verdicts on the diff hunks that were not sent",
        keys: &[],
    },
];

/// One run of changed lines in an edit's diff on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The file the edit is to.
    pub path: String,
    /// The number of its first line.
    pub line: u32,
    pub removed: Vec<String>,
    pub added: Vec<String>,
    /// Its rows, counted from the top of the visible screen.
    pub rows: Range<usize>,
}

impl Hunk {
    /// What the hunk is known by: its file, first line and lines, with the
    /// low two bits clear for the kind of mark (`Label`).
    pub fn key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.path, self.line, &self.removed, &self.added).hash(&mut hasher);
        hasher.finish() & !3
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    Reject,
}

/// The kinds of mark, in a mark id's low two bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Label {
    Accept = 0,
    Reject = 1,
    Send = 2,
}

fn mark_id(key: u64, label: Label) -> u64 {
    key | label as u64
}

fn parse_mark_id(id: u64) -> (u64, Option<Label>) {
    let label = match id & 3 {
        0 => Some(Label::Accept),
        1 => Some(Label::Reject),
        2 => Some(Label::Send),
        _ => None,
    };
    (id & !3, label)
}

/// The path of an edit's header row, `● Update(path)`.
fn edit_header(row: &str) -> Option<String> {
    let rest = row
        .strip_prefix('●')
        .or_else(|| row.strip_prefix('⏺'))?
        .trim_start();
    let open = rest.find('(')?;
    if !EDIT_TOOLS.contains(&&rest[..open]) {
        return None;
    }
    let close = rest.rfind(')')?;
    (close > open + 1).then(|| rest[open + 1..close].to_string())
}

/// One row of a diff: its line number, its sign (`-`, `+` or a space for
/// a line kept) and its text, and the column the text starts at.
#[derive(Debug, PartialEq, Eq)]
struct DiffLine {
    number: u32,
    sign: char,
    text: String,
    text_col: usize,
}

fn diff_line(row: &[char]) -> Option<DiffLine> {
    let start = row.iter().position(|c| *c != ' ')?;
    let digits = row[start..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    if digits == 0 || start == 0 {
        return None;
    }
    let after = start + digits;
    if row.get(after) != Some(&' ') {
        return None;
    }
    let sign = *row.get(after + 1)?;
    if !matches!(sign, '-' | '+' | ' ') {
        return None;
    }
    let number = row[start..after].iter().collect::<String>().parse().ok()?;
    let text: String = row.get(after + 2..).unwrap_or(&[]).iter().collect();
    Some(DiffLine {
        number,
        sign,
        text: text.trim_end().to_string(),
        text_col: after + 2,
    })
}

/// Whether `row` goes on the line above, wrapped: blank up to the text
/// column, with text from there.
fn continues(row: &[char], text_col: usize) -> bool {
    row.len() > text_col
        && row[..text_col].iter().all(|c| *c == ' ')
        && row[text_col..].iter().any(|c| *c != ' ')
}

/// The hunks of every edit on screen, top to bottom.
pub fn hunks(rows: &[Vec<char>]) -> Vec<Hunk> {
    let mut found = vec![];
    let mut r = 0;
    while r < rows.len() {
        let text: String = rows[r].iter().collect();
        let Some(path) = edit_header(text.trim_end()) else {
            r += 1;
            continue;
        };
        r += 1;
        let mut open: Option<Hunk> = None;
        let mut text_col = None;
        // The edit's rows: indented, up to a blank row or the next row
        // that starts at the left edge.
        while r < rows.len() && rows[r].first() == Some(&' ') {
            let row = &rows[r];
            if row.iter().all(|c| *c == ' ') {
                break;
            }
            if let Some(line) = diff_line(row) {
                text_col = Some(line.text_col);
                if line.sign == ' ' {
                    found.extend(open.take());
                } else {
                    let hunk = open.get_or_insert_with(|| Hunk {
                        path: path.clone(),
                        line: line.number,
                        removed: vec![],
                        added: vec![],
                        rows: r..r,
                    });
                    hunk.rows.end = r + 1;
                    match line.sign {
                        '-' => hunk.removed.push(line.text),
                        _ => hunk.added.push(line.text),
                    }
                }
            } else if let (Some(col), Some(hunk)) = (text_col, open.as_mut()) {
                if hunk.rows.end == r && continues(row, col) {
                    let more: String = row[col..].iter().collect();
                    let lines = if hunk.added.is_empty() {
                        &mut hunk.removed
                    } else {
                        &mut hunk.added
                    };
                    if let Some(last) = lines.last_mut() {
                        last.push_str(more.trim_end());
                    }
                    hunk.rows.end = r + 1;
                } else {
                    found.extend(open.take());
                }
            }
            r += 1;
        }
        found.extend(open.take());
    }
    found
}

fn screen_hunks(screen: &Screen) -> Vec<Hunk> {
    let rows: Vec<Vec<char>> = screen.rows.iter().map(|row| row.text.clone()).collect();
    hunks(&rows)
}

/// A pane's review: the verdicts not sent yet, the hunks whose verdicts
/// went, and the sends waiting with the hunks each carries.
#[derive(Default, Debug)]
pub struct Review {
    /// In the order given.
    verdicts: Vec<(Hunk, Verdict)>,
    sent: HashSet<u64>,
    pending: HashMap<u64, Vec<u64>>,
    next_tag: u64,
    failed: bool,
}

impl Review {
    pub fn verdict(&self, key: u64) -> Option<Verdict> {
        self.verdicts
            .iter()
            .find(|(hunk, _)| hunk.key() == key)
            .map(|(_, v)| *v)
    }

    /// Records `verdict` on `hunk`, or takes it back when it is already
    /// the verdict.
    pub fn toggle(&mut self, hunk: &Hunk, verdict: Verdict) {
        let key = hunk.key();
        match self.verdicts.iter().position(|(h, _)| h.key() == key) {
            Some(i) if self.verdicts[i].1 == verdict => {
                self.verdicts.remove(i);
            }
            Some(i) => self.verdicts[i].1 = verdict,
            None => self.verdicts.push((hunk.clone(), verdict)),
        }
        self.failed = false;
    }

    /// The reply that carries the verdicts and the tag to send it by, its
    /// hunks then pending; `None` when there are no verdicts.
    pub fn take_send(&mut self) -> Option<(u64, String)> {
        let text = reply(&self.verdicts)?;
        let tag = self.next_tag;
        self.next_tag += 1;
        self.pending.clear();
        self.pending
            .insert(tag, self.verdicts.iter().map(|(h, _)| h.key()).collect());
        self.failed = false;
        Some((tag, text))
    }

    /// What became of the send tagged `tag`.
    pub fn on_sent(&mut self, tag: u64, ok: bool) {
        let Some(keys) = self.pending.remove(&tag) else {
            return;
        };
        if ok {
            self.verdicts.retain(|(h, _)| !keys.contains(&h.key()));
            self.sent.extend(keys);
        } else {
            self.failed = true;
        }
    }

    pub fn is_sent(&self, key: u64) -> bool {
        self.sent.contains(&key)
    }

    pub fn clear(&mut self) {
        self.verdicts.clear();
        self.pending.clear();
        self.failed = false;
    }
}

/// The lines of a hunk as quoted in the reply.
fn quote(hunk: &Hunk) -> Vec<String> {
    let lines: Vec<String> = hunk
        .removed
        .iter()
        .map(|l| format!("    -{l}"))
        .chain(hunk.added.iter().map(|l| format!("    +{l}")))
        .collect();
    if lines.len() <= QUOTED_LINES {
        return lines;
    }
    let more = lines.len() - QUOTED_LINES;
    let mut quoted = lines[..QUOTED_LINES].to_vec();
    quoted.push(format!(
        "    ({more} more line{})",
        if more == 1 { "" } else { "s" }
    ));
    quoted
}

/// The reply that carries `verdicts`, the accepted hunks then the rejected
/// ones; `None` when there are none.
pub fn reply(verdicts: &[(Hunk, Verdict)]) -> Option<String> {
    if verdicts.is_empty() {
        return None;
    }
    let mut text = String::from(
        "My review of your edits, hunk by hunk. Keep the accepted hunks as they are \
         and revert the rejected ones, leaving the rest of each file alone; then say \
         what you reverted.",
    );
    for (heading, verdict) in [("Accepted", Verdict::Accept), ("Rejected", Verdict::Reject)] {
        let mine: Vec<&Hunk> = verdicts
            .iter()
            .filter(|(_, v)| *v == verdict)
            .map(|(h, _)| h)
            .collect();
        if mine.is_empty() {
            continue;
        }
        text.push_str(&format!("\n\n{heading}:"));
        for hunk in mine {
            text.push_str(&format!("\n- {} at line {}", hunk.path, hunk.line));
            for line in quote(hunk) {
                text.push('\n');
                text.push_str(&line);
            }
        }
    }
    Some(text)
}

/// The labels for the hunks on screen, given the review so far, in a pane
/// `ncols` cells wide: none in a pane too narrow for the two labels side by
/// side, and no send label in one too narrow for it beside them.
fn marks(hunks: &[Hunk], review: &Review, ncols: usize) -> Vec<Mark> {
    if ncols < 2 * LABEL_WIDTH + 1 {
        return vec![];
    }
    let reject_cols = ncols - LABEL_WIDTH..ncols;
    let accept_cols = ncols - (2 * LABEL_WIDTH + 1)..reject_cols.start - 1;
    let send_end = accept_cols.start.saturating_sub(1);
    let send_cols = (send_end >= SEND_WIDTH).then(|| send_end - SEND_WIDTH..send_end);
    let mut marks = vec![];
    let mut last_open = None;
    for hunk in hunks {
        let key = hunk.key();
        if review.is_sent(key) {
            continue;
        }
        last_open = Some(hunk);
        let verdict = review.verdict(key);
        for (label, verdict_of, cols, rgb, open_text, chosen_text) in [
            (
                Label::Accept,
                Verdict::Accept,
                accept_cols.clone(),
                ACCEPT_RGB,
                "Accept",
                "Accepted",
            ),
            (
                Label::Reject,
                Verdict::Reject,
                reject_cols.clone(),
                REJECT_RGB,
                "Reject",
                "Rejected",
            ),
        ] {
            let (text, alpha) = match verdict {
                None => (open_text, OPEN_ALPHA),
                Some(v) if v == verdict_of => (chosen_text, CHOSEN_ALPHA),
                Some(_) => (open_text, OTHER_ALPHA),
            };
            marks.push(Mark {
                id: mark_id(key, label),
                row: hunk.rows.start,
                cols,
                rgb,
                alpha,
                style: MarkStyle::Label(text.to_string()),
                clickable: true,
            });
        }
    }
    if let (Some(hunk), Some(send_cols)) = (last_open, send_cols) {
        if !review.verdicts.is_empty() {
            marks.push(Mark {
                id: mark_id(hunk.key(), Label::Send),
                row: hunk.rows.end - 1,
                cols: send_cols,
                rgb: SEND_RGB,
                alpha: CHOSEN_ALPHA,
                style: MarkStyle::Label(format!("Send review ({})", review.verdicts.len())),
                clickable: true,
            });
        }
    }
    marks
}

static HUNKS: ScreenCache<(Vec<Hunk>, usize)> = ScreenCache::new();

lazy_static::lazy_static! {
    static ref REVIEWS: Mutex<HashMap<PaneId, Review>> = Mutex::new(HashMap::new());
}

fn reviews() -> MutexGuard<'static, HashMap<PaneId, Review>> {
    REVIEWS.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_hunks(screen: &Screen) -> (Vec<Hunk>, usize) {
    (screen_hunks(screen), screen.ncols)
}

/// Sends pane `pane`'s verdicts, in place of any send of them waiting.
fn send(pane: PaneId) {
    cancel_sends(NAME, pane, None);
    let next = reviews().get_mut(&pane).and_then(Review::take_send);
    let Some((tag, text)) = next else {
        log::info!("Loupe hunk_review: pane {pane}: no verdicts to send");
        return;
    };
    if !send_when_idle(NAME, pane, tag, &text, Place::Last) {
        if let Some(review) = reviews().get_mut(&pane) {
            review.on_sent(tag, false);
        }
    }
    refresh_windows();
}

impl Feature for HunkReview {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_hunk_review
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        match action {
            "hunk_review.send" => send(pane),
            "hunk_review.clear" => {
                cancel_sends(NAME, pane, None);
                if let Some(review) = reviews().get_mut(&pane) {
                    review.clear();
                }
                refresh_windows();
            }
            _ => {}
        }
    }

    fn pane_marks(&self, pane: PaneId) -> Vec<Mark> {
        let Some((hunks, ncols)) = HUNKS.get(pane, read_hunks) else {
            return vec![];
        };
        if hunks.is_empty() {
            return vec![];
        }
        let reviews = reviews();
        match reviews.get(&pane) {
            Some(review) => marks(&hunks, review, ncols),
            None => marks(&hunks, &Review::default(), ncols),
        }
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        let Some(pane) = hit.pane else {
            return;
        };
        let (key, label) = parse_mark_id(hit.mark);
        let verdict = match label {
            Some(Label::Send) => return send(pane),
            Some(Label::Accept) => Verdict::Accept,
            Some(Label::Reject) => Verdict::Reject,
            None => return,
        };
        let (hunks, _) = HUNKS.latest(pane).unwrap_or_default();
        if let Some(hunk) = hunks.iter().find(|h| h.key() == key) {
            reviews().entry(pane).or_default().toggle(hunk, verdict);
            refresh_windows();
        }
    }

    fn on_sent(&self, sent: &Sent) {
        if sent.result.is_err() {
            log::warn!(
                "Loupe hunk_review: pane {}: the review was not sent: {:?}",
                sent.pane,
                sent.result
            );
        }
        // A send dropped as its pane closed comes after the pane's review
        // is gone, and does not bring it back.
        if let Some(review) = reviews().get_mut(&sent.pane) {
            review.on_sent(sent.prompt.tag, sent.result.is_ok());
        }
        refresh_windows();
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        if panes.iter().any(|p| !waiting(NAME, *p).is_empty()) {
            return Some(Badge {
                text: "Review waits".to_string(),
                color: None,
            });
        }
        let reviews = reviews();
        let of_tab: Vec<&Review> = panes.iter().filter_map(|p| reviews.get(p)).collect();
        if of_tab.iter().any(|r| r.failed) {
            return Some(Badge {
                text: "Review not sent".to_string(),
                color: Some("#e0a040".to_string()),
            });
        }
        let n: usize = of_tab.iter().map(|r| r.verdicts.len()).sum();
        (n > 0).then(|| Badge {
            text: format!("Review: {n} decided"),
            color: None,
        })
    }

    fn on_pane_closed(&self, pane: PaneId) {
        HUNKS.forget(pane);
        reviews().remove(&pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;

    fn chars(rows: &[&str]) -> Vec<Vec<char>> {
        rows.iter().map(|r| r.chars().collect()).collect()
    }

    fn fixture_rows(name: &str) -> Vec<Vec<char>> {
        screen(name).into_iter().map(|row| row.text).collect()
    }

    fn hunk(path: &str, line: u32, removed: &[&str], added: &[&str], rows: Range<usize>) -> Hunk {
        Hunk {
            path: path.to_string(),
            line,
            removed: removed.iter().map(|s| s.to_string()).collect(),
            added: added.iter().map(|s| s.to_string()).collect(),
            rows,
        }
    }

    #[test]
    fn the_diff_fixture_has_one_hunk() {
        let found = hunks(&fixture_rows("diff"));
        assert_eq!(
            found,
            vec![hunk(
                "/data/loupe-fixtures/work/notes.txt",
                3,
                &["hello from the fixture folder."],
                &["goodbye from the fixture folder."],
                26..28,
            )]
        );
    }

    #[test]
    fn screens_without_edits_have_no_hunks() {
        for name in [
            "one-line",
            "tool-call",
            "dialog",
            "picker",
            "cutoff",
            "shell",
        ] {
            assert!(hunks(&fixture_rows(name)).is_empty(), "{}", name);
        }
    }

    #[test]
    fn edit_headers_name_their_file() {
        assert_eq!(edit_header("● Update(src/a.rs)"), Some("src/a.rs".into()));
        assert_eq!(edit_header("⏺ Edit(b (1).txt)"), Some("b (1).txt".into()));
        assert_eq!(edit_header("● Read(src/a.rs)"), None);
        assert_eq!(edit_header("● Bash(echo)"), None);
        assert_eq!(edit_header("Update(src/a.rs)"), None);
    }

    #[test]
    fn context_lines_split_hunks_and_wrapped_lines_join() {
        let rows = chars(&[
            "● Edit(src/main.rs)",
            "  ⎿  Updated src/main.rs with 3 additions and 2 removals",
            "       9  fn main() {",
            "      10 -    old();",
            "      10 +    new();",
            "      11 +    more(",
            "             wrapped);",
            "      12      kept();",
            "     100 -    gone();",
            "",
            "● done",
        ]);
        let found = hunks(&rows);
        assert_eq!(
            found,
            vec![
                hunk(
                    "src/main.rs",
                    10,
                    &["    old();"],
                    &["    new();", "    more(   wrapped);"],
                    3..7,
                ),
                hunk("src/main.rs", 100, &["    gone();"], &[], 8..9),
            ]
        );
    }

    #[test]
    fn a_hunk_keeps_its_key_wherever_it_is_on_screen() {
        let a = hunk("f", 3, &["x"], &["y"], 1..3);
        let b = hunk("f", 3, &["x"], &["y"], 20..22);
        let c = hunk("f", 4, &["x"], &["y"], 1..3);
        assert_eq!(a.key(), b.key());
        assert_ne!(a.key(), c.key());
        assert_eq!(a.key() & 3, 0);
        for label in [Label::Accept, Label::Reject, Label::Send] {
            assert_eq!(
                parse_mark_id(mark_id(a.key(), label)),
                (a.key(), Some(label))
            );
        }
    }

    #[test]
    fn clicks_toggle_and_switch_verdicts() {
        let a = hunk("f", 3, &["x"], &["y"], 1..3);
        let mut review = Review::default();
        review.toggle(&a, Verdict::Accept);
        assert_eq!(review.verdict(a.key()), Some(Verdict::Accept));
        review.toggle(&a, Verdict::Reject);
        assert_eq!(review.verdict(a.key()), Some(Verdict::Reject));
        review.toggle(&a, Verdict::Reject);
        assert_eq!(review.verdict(a.key()), None);
    }

    #[test]
    fn a_sent_review_takes_its_hunks_off_and_a_failed_one_keeps_them() {
        let a = hunk("f", 3, &["x"], &["y"], 1..3);
        let b = hunk("g", 7, &[], &["z"], 5..6);
        let mut review = Review::default();
        assert!(review.take_send().is_none());
        review.toggle(&a, Verdict::Accept);
        let (tag, _) = review.take_send().unwrap();
        review.on_sent(tag, false);
        assert!(review.failed);
        assert_eq!(review.verdict(a.key()), Some(Verdict::Accept));
        let (tag, _) = review.take_send().unwrap();
        // A verdict given while the send waits is not taken off with it.
        review.toggle(&b, Verdict::Reject);
        review.on_sent(tag, true);
        assert!(review.is_sent(a.key()));
        assert_eq!(review.verdict(a.key()), None);
        assert_eq!(review.verdict(b.key()), Some(Verdict::Reject));
        // A send that was replaced reports nothing.
        review.on_sent(tag, true);
        assert_eq!(review.verdict(b.key()), Some(Verdict::Reject));
    }

    #[test]
    fn the_reply_lists_accepted_then_rejected_hunks() {
        let a = hunk("src/a.rs", 3, &["x"], &["y"], 1..3);
        let b = hunk(
            "src/b.rs",
            7,
            &[],
            &["1", "2", "3", "4", "5", "6", "7", "8"],
            5..13,
        );
        let text = reply(&[(b.clone(), Verdict::Reject), (a.clone(), Verdict::Accept)]).unwrap();
        let accepted = text
            .find("Accepted:\n- src/a.rs at line 3\n    -x\n    +y")
            .unwrap();
        let rejected = text
            .find("Rejected:\n- src/b.rs at line 7\n    +1")
            .unwrap();
        assert!(accepted < rejected);
        assert!(text.ends_with("    +6\n    (2 more lines)"), "{}", text);
        assert!(text.contains("revert the rejected ones"));
        assert!(reply(&[]).is_none());
    }

    #[test]
    fn marks_show_verdicts_and_the_send_label() {
        let found = hunks(&fixture_rows("diff"));
        let key = found[0].key();
        let mut review = Review::default();
        let open = marks(&found, &review, 120);
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].id, mark_id(key, Label::Accept));
        assert_eq!(open[0].row, 26);
        assert_eq!(open[0].cols, 103..111);
        assert_eq!(open[1].cols, 112..120);
        assert_eq!(open[0].style, MarkStyle::Label("Accept".into()));

        review.toggle(&found[0], Verdict::Reject);
        let decided = marks(&found, &review, 120);
        assert_eq!(decided.len(), 3);
        assert_eq!(decided[1].style, MarkStyle::Label("Rejected".into()));
        assert_eq!(decided[1].alpha, CHOSEN_ALPHA);
        assert_eq!(decided[0].alpha, OTHER_ALPHA);
        let send = &decided[2];
        assert_eq!(send.id, mark_id(key, Label::Send));
        assert_eq!(send.row, 27);
        assert_eq!(send.cols, 86..102);
        assert_eq!(send.style, MarkStyle::Label("Send review (1)".into()));

        let (tag, _) = review.take_send().unwrap();
        review.on_sent(tag, true);
        assert!(marks(&found, &review, 120).is_empty());
    }

    #[test]
    fn a_narrow_pane_has_no_labels_that_do_not_fit() {
        let found = hunks(&fixture_rows("diff"));
        let mut review = Review::default();
        review.toggle(&found[0], Verdict::Accept);
        for ncols in [0, 5, LABEL_WIDTH, 2 * LABEL_WIDTH] {
            assert!(marks(&found, &review, ncols).is_empty(), "{}", ncols);
        }
        // The two labels fit, the send label beside them does not.
        let two = marks(&found, &review, 2 * LABEL_WIDTH + 1);
        assert_eq!(two.len(), 2);
        assert_eq!((two[0].cols.clone(), two[1].cols.clone()), (0..8, 9..17));
        let three = marks(&found, &review, 2 * LABEL_WIDTH + 2 + SEND_WIDTH);
        assert_eq!(three.len(), 3);
        assert_eq!(three[2].cols, 0..SEND_WIDTH);
    }
}
