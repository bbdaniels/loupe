//! ActiveTasks.swift: the one parser of a project's `Tasks.md` `## Active`
//! section, the open items the daily note and the Projects tab share, and
//! the due chip. Due dates are local midnight, seconds since 1970.
//!
//! The Swift parser's five NSRegularExpressions are matched by hand here with
//! ICU's meaning of `\s`, `\S`, `.` and `$` (see `super::dot_star_dollar`).
//! Each pattern needs only a maximal whitespace run, never backtracking into
//! it, so the hand matchers give the regexes' answers.

use super::{ascii_digits, civil, dot_star_dollar, icu_space, midnight, skip_icu_space, start_of_day, Zone};
use crate::sessions::{char_count, trim_spaces, trim_ws};

/// A top-level entry in a `## Active` block: a heading group (`is_heading`),
/// whose children are its bullets, or a flat bullet task. `is_done` is
/// decided once at parse time. Swift gives each a fresh UUID for identity;
/// these compare by value.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveTask {
    pub title: String,
    pub body: String,
    pub sub_bullets: Vec<SubBullet>,
    pub is_done: bool,
    pub is_heading: bool,
    /// The opening bullet's 0-based file line, for a flat task.
    pub line: Option<usize>,
    /// Earliest due date on the task's own text or its open nested detail;
    /// nil for a heading group.
    pub due_date: Option<f64>,
}

/// A child under a heading group or a bullet task.
#[derive(Clone, Debug, PartialEq)]
pub struct SubBullet {
    pub text: String,
    pub is_done: bool,
    /// The child's 0-based file line; -1 when unknown.
    pub line: i64,
    pub due_date: Option<f64>,
}

/// A project's soonest-due open task.
#[derive(Clone, Debug, PartialEq)]
pub struct NextDue {
    pub date: f64,
    /// The display title with the due token stripped.
    pub title: String,
}

/// One open task: a flat task, or a child of a heading group.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenItem {
    pub raw_title: String,
    pub display: String,
    pub line: Option<usize>,
    pub section: Option<String>,
    pub due_date: Option<f64>,
}

/// The not-done children of each heading group, and each not-done flat task.
pub fn open_items(tasks: &[ActiveTask]) -> Vec<OpenItem> {
    let mut out = Vec::new();
    for task in tasks {
        if task.is_heading {
            for child in task.sub_bullets.iter().filter(|c| !c.is_done) {
                out.push(OpenItem {
                    raw_title: child.text.clone(),
                    display: split_bullet(&child.text).0,
                    line: (child.line >= 0).then_some(child.line as usize),
                    section: Some(task.title.clone()),
                    due_date: child.due_date,
                });
            }
        } else if !task.is_done {
            out.push(OpenItem {
                raw_title: task.title.clone(),
                display: task.title.clone(),
                line: task.line,
                section: None,
                due_date: task.due_date,
            });
        }
    }
    out
}

/// The earliest due date among open items; a tie keeps the first.
pub fn next_due(tasks: &[ActiveTask]) -> Option<NextDue> {
    let mut best: Option<NextDue> = None;
    for item in open_items(tasks) {
        let Some(d) = item.due_date else { continue };
        if best.as_ref().is_none_or(|b| d < b.date) {
            best = Some(NextDue { date: d, title: stripping_due(&item.display) });
        }
    }
    best
}

/// Due before the start of today, so a task due today is not late.
pub fn is_overdue(due: f64, now: f64) -> bool {
    due < start_of_day(now)
}

/// Whole local-calendar days from `today` to `due` (negative is late).
pub fn days_until(due: f64, today: f64) -> i64 {
    let day = |t: f64| {
        let c = civil(start_of_day(t), Zone::Local);
        crate::sessions::filing::days_from_civil(c.year, c.month, c.day)
    };
    day(due) - day(today)
}

/// The due chip: "3d late", "today", "tmrw", a weekday within the week
/// ("EEE"), else "MMM d" ("Oct 20"). The weekday and the date are the
/// user's locale's when a formatter is installed ([`crate::dates`]), else
/// the English names an en_US Mac shows.
pub fn due_label(due: f64, today: f64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = days_until(due, today);
    let c = civil(due, Zone::Local);
    match days {
        d if d < 0 => format!("{}d late", -d),
        0 => "today".into(),
        1 => "tmrw".into(),
        2..=6 => crate::dates::pattern_or("EEE", due, || DAYS[c.weekday].into()),
        _ => crate::dates::pattern_or("MMM d", due, || format!("{} {}", MONTHS[(c.month - 1).clamp(0, 11) as usize], c.day)),
    }
}

const CALENDAR: char = '📅';

/// `📅\s*(\d{4})-(\d{2})-(\d{2})` at byte `at`: the date and the match end.
fn due_token_at(s: &str, at: usize) -> Option<((i64, i64, i64), usize)> {
    if !s[at..].starts_with(CALENDAR) {
        return None;
    }
    let i = skip_icu_space(s, at + CALENDAR.len_utf8());
    let y = ascii_digits(s, i, 4)?;
    (s.as_bytes().get(i + 4) == Some(&b'-')).then_some(())?;
    let m = ascii_digits(s, i + 5, 2)?;
    (s.as_bytes().get(i + 7) == Some(&b'-')).then_some(())?;
    let d = ascii_digits(s, i + 8, 2)?;
    Some(((y, m, d), i + 10))
}

/// Earliest valid `📅 YYYY-MM-DD` in `text`, as local midnight. An
/// impossible date is skipped rather than rolled over; nil when none.
pub fn due_date(text: &str) -> Option<f64> {
    let mut best: Option<f64> = None;
    let mut i = 0;
    while i < text.len() {
        if let Some(((y, m, d), end)) = due_token_at(text, i) {
            if let Some(t) = midnight(y, m, d, Zone::Local) {
                if best.is_none_or(|b| t < b) {
                    best = Some(t);
                }
            }
            i = end;
        } else {
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    best
}

/// `text` with every `\s*📅\s*\d{4}-\d{2}-\d{2}` removed, then trimmed of
/// spaces.
pub fn stripping_due(text: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        // The leftmost match starts at the head of the space run before the
        // calendar, so try each position as the run's start.
        let j = skip_icu_space(text, i);
        if let Some((_, end)) = due_token_at(text, j) {
            i = end;
            continue;
        }
        let c = text[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    trim_spaces(&out).to_string()
}

/// Consecutive non-empty lines joined with a space; blank lines become
/// paragraph breaks.
fn reflow_prose(lines: &[String]) -> String {
    let mut paragraphs: Vec<Vec<String>> = vec![vec![]];
    for line in lines {
        let t = trim_spaces(line);
        if t.is_empty() {
            if !paragraphs.last().unwrap().is_empty() {
                paragraphs.push(vec![]);
            }
        } else {
            paragraphs.last_mut().unwrap().push(t.to_string());
        }
    }
    let joined: Vec<String> = paragraphs.iter().filter(|p| !p.is_empty()).map(|p| p.join(" ")).collect();
    trim_ws(&joined.join("\n\n")).to_string()
}

/// Split `**Title**: body` into (title, body) on the first closing `**`;
/// (whole string, "") without a leading bold.
pub fn split_bullet(s: &str) -> (String, String) {
    let t = trim_spaces(s);
    if let Some(after) = t.strip_prefix("**") {
        if let Some(close) = after.find("**") {
            let title = trim_spaces(&after[..close]).to_string();
            let mut body = trim_spaces(&after[close + 2..]).to_string();
            if let Some(rest) = body.strip_prefix(':') {
                body = trim_spaces(rest).to_string();
            }
            return (title, body);
        }
    }
    (t.to_string(), String::new())
}

/// `^#{3,6}\s+(.*)$`
fn match_heading(s: &str) -> Option<&str> {
    let n = s.bytes().take_while(|&b| b == b'#').count();
    if !(3..=6).contains(&n) || !s[n..].starts_with(icu_space) {
        return None;
    }
    dot_star_dollar(s, skip_icu_space(s, n))
}

/// `^-\s+(.*)$`
fn match_top_bullet(s: &str) -> Option<&str> {
    if !s.starts_with('-') || !s[1..].starts_with(icu_space) {
        return None;
    }
    dot_star_dollar(s, skip_icu_space(s, 1))
}

/// The end of a leading run of at least two ICU spaces.
fn indent_of_two(s: &str) -> Option<usize> {
    let end = skip_icu_space(s, 0);
    (s[..end].chars().count() >= 2).then_some(end)
}

/// `^\s{2,}-\s+(.*)$`
fn match_nested_bullet(s: &str) -> Option<&str> {
    let i = indent_of_two(s)?;
    if !s[i..].starts_with('-') || !s[i + 1..].starts_with(icu_space) {
        return None;
    }
    dot_star_dollar(s, skip_icu_space(s, i + 1))
}

/// `^\s{2,}(\S.*)$`: the run is maximal, so the next char is `\S`.
fn match_continuation(s: &str) -> Option<&str> {
    let i = indent_of_two(s)?;
    let j = i + s[i..].chars().next()?.len_utf8();
    let tail = dot_star_dollar(s, j)?;
    Some(&s[i..j + tail.len()])
}

/// `^\[([ xX])\]\s*(.*)$`: the mark and the rest.
fn match_checkbox(s: &str) -> Option<(char, &str)> {
    let b = s.as_bytes();
    if b.len() < 3 || b[0] != b'[' || !matches!(b[1], b' ' | b'x' | b'X') || b[2] != b']' {
        return None;
    }
    Some((b[1] as char, dot_star_dollar(s, skip_icu_space(s, 3))?))
}

/// Strip a leading `[ ]` or `[x]`: the rest and the checked state (nil
/// without a checkbox).
fn strip_checkbox(inner: &str) -> (String, Option<bool>) {
    match match_checkbox(inner) {
        Some((mark, rest)) => (trim_spaces(rest).to_string(), Some(mark == 'x' || mark == 'X')),
        None => (inner.to_string(), None),
    }
}

/// Done from the title only: fully struck, or holding a check mark.
fn title_is_done(title: &str) -> bool {
    let t = trim_spaces(title);
    let fully_struck = t.starts_with("~~") && t.ends_with("~~") && char_count(t) > 4;
    fully_struck || title.contains('✅')
}

fn child_from(inner: &str) -> (String, bool) {
    let (text, the_box) = strip_checkbox(inner);
    if let Some(done) = the_box {
        return (text, done);
    }
    let (title, _) = split_bullet(&text);
    let done = title_is_done(&title);
    (text, done)
}

#[derive(Default)]
struct Parser {
    tasks: Vec<ActiveTask>,
    open_heading: Option<String>,
    open_flat: bool,
    open_checkbox: Option<bool>,
    open_line: Option<usize>,
    open_body_lines: Vec<String>,
    open_children: Vec<SubBullet>,
    child_text: Option<String>,
    child_cont: Vec<String>,
    child_done: bool,
    child_line: i64,
}

impl Parser {
    fn reset_open(&mut self) {
        self.open_heading = None;
        self.open_flat = false;
        self.open_checkbox = None;
        self.open_line = None;
        self.open_body_lines.clear();
        self.open_children.clear();
    }

    fn flush_child(&mut self) {
        let Some(t) = self.child_text.take() else { return };
        let cont = self.child_cont.join(" ");
        let cont = trim_spaces(&cont);
        let text = if cont.is_empty() { t } else { format!("{t} {cont}") };
        let due = due_date(&text);
        self.open_children.push(SubBullet { text, is_done: self.child_done, line: self.child_line, due_date: due });
        self.child_cont.clear();
        self.child_done = false;
        self.child_line = -1;
    }

    fn start_child(&mut self, inner: &str, idx: usize) {
        let (text, done) = child_from(inner);
        self.child_text = Some(text);
        self.child_done = done;
        self.child_line = idx as i64;
    }

    fn flush_open(&mut self) {
        self.flush_child();
        if let Some(h) = self.open_heading.clone() {
            // A `### ✅ …` or fully struck heading is a finished milestone.
            self.tasks.push(ActiveTask {
                title: h.clone(),
                body: reflow_prose(&self.open_body_lines),
                sub_bullets: self.open_children.clone(),
                is_done: title_is_done(&h),
                is_heading: true,
                line: None,
                due_date: None,
            });
        } else if self.open_flat {
            let text = reflow_prose(&self.open_body_lines);
            let (title, body) = split_bullet(&text);
            if !title.is_empty() {
                let done = self.open_checkbox.unwrap_or_else(|| title_is_done(&title));
                // The task's own text, then its open nested detail.
                let due = std::iter::once(due_date(&text))
                    .chain(self.open_children.iter().filter(|c| !c.is_done).map(|c| c.due_date))
                    .flatten()
                    .reduce(f64::min);
                self.tasks.push(ActiveTask {
                    title,
                    body,
                    sub_bullets: self.open_children.clone(),
                    is_done: done,
                    is_heading: false,
                    line: self.open_line,
                    due_date: due,
                });
            }
        }
        self.reset_open();
    }
}

/// Parse `## Active` into tasks: `### ` heading groups with child bullets
/// and prose, or flat `- **Title**:` tasks with nested `  - ` children. The
/// whole file is walked so each bullet keeps its absolute line; the section
/// starts at `## Active` and ends at the next line starting `## `.
pub fn parse(content: &str) -> Vec<ActiveTask> {
    let mut p = Parser { child_line: -1, ..Default::default() };
    let mut in_active = false;
    for (idx, raw) in content.split('\n').enumerate() {
        if !in_active {
            if trim_spaces(raw) == "## Active" || raw.starts_with("## Active ") {
                in_active = true;
            }
            continue;
        }
        if raw.starts_with("## ") {
            break;
        }
        // 1. A `### ` heading starts a new heading group.
        if let Some(h) = match_heading(raw) {
            p.flush_open();
            p.open_heading = Some(trim_spaces(h).to_string());
            continue;
        }
        // 2. A nested bullet: detail of the current child under a heading,
        //    or a child of the open flat task.
        if let Some(inner) = match_nested_bullet(raw) {
            if p.open_heading.is_some() {
                if p.child_text.is_some() {
                    p.child_cont.push(trim_spaces(inner).to_string());
                } else {
                    p.start_child(inner, idx);
                }
            } else if p.open_flat {
                p.flush_child();
                p.start_child(inner, idx);
            }
            continue;
        }
        // 3. A top-level bullet: a child of the open heading, else a new
        //    flat task (its title is split at flush).
        if let Some(inner) = match_top_bullet(raw) {
            if p.open_heading.is_some() {
                p.flush_child();
                p.start_child(inner, idx);
            } else {
                p.flush_open();
                let (text, the_box) = strip_checkbox(inner);
                p.open_flat = true;
                p.open_checkbox = the_box;
                p.open_line = Some(idx);
                p.open_body_lines = vec![text];
            }
            continue;
        }
        // 4. A continuation: the current child, else the open container.
        if let Some(text) = match_continuation(raw) {
            let text = trim_spaces(text).to_string();
            if p.child_text.is_some() {
                p.child_cont.push(text);
            } else if p.open_heading.is_some() || p.open_flat {
                p.open_body_lines.push(text);
            }
            continue;
        }
        // 5. A blank line ends the current child and keeps the container.
        if trim_spaces(raw).is_empty() {
            p.flush_child();
            if p.open_heading.is_some() || p.open_flat {
                p.open_body_lines.push(String::new());
            }
            continue;
        }
        // 6. Loose prose: narrative for an open heading; it closes an open
        //    flat task; outside any container it is ignored.
        if p.open_heading.is_some() {
            p.flush_child();
            p.open_body_lines.push(trim_spaces(raw).to_string());
        } else if p.open_flat {
            p.flush_open();
        }
    }
    p.flush_open();
    p.tasks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::project::VaultProject;

    /// The tests' `date(y, m, d)`: local midnight.
    fn date(y: i64, m: i64, d: i64) -> f64 {
        midnight(y, m, d, Zone::Local).unwrap()
    }

    fn tasks(x: &str) -> Vec<ActiveTask> {
        parse(&format!("# Tasks\n\n## Active\n\n{x}\n\n## Completed\n"))
    }

    #[test]
    fn a_due_date_on_the_title_line_is_the_tasks_and_the_projects() {
        let t = tasks("- **Send draft** 📅 2026-10-20: to coauthors");
        assert_eq!(t[0].due_date, Some(date(2026, 10, 20)));
        assert_eq!(next_due(&t), Some(NextDue { date: date(2026, 10, 20), title: "Send draft".into() }));
    }

    #[test]
    fn a_due_date_in_nested_detail_belongs_to_the_heading_child() {
        let t = tasks("### Paper\n- [ ] **Referee reply**: draft the letter\n  - deadline from the editor 📅 2026-11-02");
        assert_eq!(t[0].sub_bullets[0].due_date, Some(date(2026, 11, 2)));
        assert_eq!(next_due(&t).unwrap().title, "Referee reply");
    }

    #[test]
    fn a_flat_tasks_nested_detail_dates_the_task() {
        let t = tasks("- **Grant report**: annual\n  - finance annex 📅 2026-12-01");
        assert_eq!(t[0].due_date, Some(date(2026, 12, 1)));
    }

    #[test]
    fn a_checked_task_is_never_next_due() {
        let t = tasks("### Admin\n- [x] **Renew passport** 📅 2026-10-01\n- [ ] **Book flights** 📅 2026-10-30");
        assert_eq!(next_due(&t).unwrap().title, "Book flights");
        assert_eq!(next_due(&tasks("- [x] **Done thing** 📅 2026-10-01")), None);
    }

    #[test]
    fn the_earliest_date_across_shapes_wins() {
        let t = tasks("- **Later** 📅 2026-12-15\n- **Sooner** 📅 2026-10-18\n### Group\n- [ ] **Middle** 📅 2026-11-01");
        assert_eq!(next_due(&t), Some(NextDue { date: date(2026, 10, 18), title: "Sooner".into() }));
    }

    #[test]
    fn an_impossible_date_is_skipped_not_rolled_over() {
        assert_eq!(due_date("**X** 📅 2026-13-45"), None);
        assert_eq!(due_date("**X** 📅 2026-02-30"), None);
        assert_eq!(due_date("**X** 📅 soon"), None);
        assert_eq!(due_date("📅 2026-02-30 then 📅 2026-03-02"), Some(date(2026, 3, 2)));
        assert_eq!(next_due(&tasks("- **X** 📅 2026-13-45")), None);
    }

    #[test]
    fn the_due_token_is_stripped_for_display() {
        assert_eq!(stripping_due("Send draft 📅 2026-10-20 to Jo"), "Send draft to Jo");
    }

    #[test]
    fn the_project_scan_reads_next_due() {
        let p = VaultProject::parse(
            std::path::Path::new("/vault/P"),
            "---\nstatus: active\n---\n## Active\n- **Ship it** 📅 2026-10-21",
        );
        assert_eq!(p.next_due, Some(NextDue { date: date(2026, 10, 21), title: "Ship it".into() }));
    }

    #[test]
    fn the_due_label_counts_whole_local_days() {
        let due = date(2026, 11, 1);
        let evening = date(2026, 10, 31) + 22.0 * 3600.0;
        assert_eq!(due_label(due, evening), "tmrw");
        assert_eq!(due_label(due, date(2026, 11, 1)), "today");
        assert_eq!(due_label(due, date(2026, 11, 2)), "1d late");
        assert_eq!(days_until(due, date(2026, 11, 4)), -3);
        assert_eq!(due_label(date(2026, 11, 20), date(2026, 11, 2)), "Nov 20");
    }

    #[test]
    fn the_parser_keeps_headings_checkboxes_lines_and_done_state() {
        let t = parse(
            "x\n## Active\n### ✅ DNS done\n- [ ] a\n### Open\nNarrative\nmore\n- **T**: b ✅ DONE\n  - detail\n- ~~**Gone**~~\n## Completed\n- [ ] never",
        );
        assert_eq!(t.len(), 2);
        assert!(t[0].is_heading && t[0].is_done);
        assert_eq!(t[1].body, "Narrative more");
        assert_eq!(t[1].sub_bullets[0], SubBullet { text: "**T**: b ✅ DONE detail".into(), is_done: false, line: 7, due_date: None });
        assert!(t[1].sub_bullets[1].is_done);
        let flat = parse("## Active\n- [x] **A**: one\n  two\nloose\n- **B**");
        assert_eq!((flat[0].title.as_str(), flat[0].body.as_str(), flat[0].is_done, flat[0].line), ("A", "one two", true, Some(1)));
        assert_eq!((flat[1].title.as_str(), flat[1].line), ("B", Some(4)));
    }
}
