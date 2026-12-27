//! The Sessions tab: which sessions are rows, under which project tag, in
//! which recency section, how many a section shows, and the row's chips,
//! tooltips and resume decision. Ported from `RecencyBucket`,
//! `SessionHistoryView`, `TimeSectionView` and `SessionDetailRow` in
//! helpers/LoupeHUD/Views/HUDPanel/HUDContentView.swift.
//!
//! Swift oddities kept:
//! - The search filter's last clause, "any search results at all and this
//!   session has one", is the same as "this session has one"; kept as
//!   written.
//! - A row whose search hit is in a session the substring filter would drop
//!   still shows; a row a substring matches shows without a snippet.
//! - Resume uses the last component of the transcript's directory as the
//!   project name, not the row's vault tag.

use crate::markdown::deleting_last_path_component;
use crate::procs::gate::SessionHost;
use crate::procs::{last_path_component, swift_contains};
use crate::sessions::filing::{repo_cwd, ClaudeSessionRecord, ClaudeSessionRecords};
use crate::sessions::history::{relative_string, SessionSearchResult};
use crate::sessions::scan::SessionInfo;
use crate::terminal::imac_launcher::resume_name;
use crate::vault::{instant_of_wall, utc_offset, Zone};
use std::collections::{HashMap, HashSet};

/// A section shows this many rows until "Show all".
pub const ROW_CAP: usize = 40;
/// The search waits this long after the last keystroke, seconds.
pub const SEARCH_DEBOUNCE: f64 = 0.3;
/// A row's feedback text clears after this many seconds.
pub const FEEDBACK_SECONDS: f64 = 3.0;
/// The section toggle's and Show all's animation, seconds.
pub const SECTION_ANIMATION: f64 = 0.15;

pub const LOADING_TEXT: &str = "Loading sessions...";
pub const EMPTY_TEXT: &str = "No sessions found";
pub const EMPTY_SYMBOL: &str = "clock.arrow.circlepath";
pub const NO_MATCHES_TEXT: &str = "No matches";
pub const SEARCH_PLACEHOLDER: &str = "Search sessions...";
pub const CLEAR_SEARCH_TIP: &str = "Clear search";
pub const RESUME_TIP: &str = "Resume in a new Loupe tab";
pub const IMAC_CHIP: &str = "iMac";
pub const IMAC_CHIP_TIP: &str = "Ran on the iMac: resumes there";
pub const DELETE_TITLE: &str = "Delete Session";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecencyBucket {
    Today,
    Yesterday,
    ThisWeek,
    ThisMonth,
    Older,
}

impl RecencyBucket {
    pub const ALL: [Self; 5] = [Self::Today, Self::Yesterday, Self::ThisWeek, Self::ThisMonth, Self::Older];

    /// `RecencyBucket(for:now:)`, in `zone` (the app uses local time; tests
    /// use UTC).
    pub fn of(date: f64, now: f64, zone: Zone) -> Self {
        Self::of_in(date, now, &|t| utc_offset(t, zone))
    }

    /// The bounds are `startOfDay(for: now)` and that start moved back 1, 7
    /// and 30 calendar days (`date(byAdding: .day, ...)`), in a zone whose
    /// offset at each instant is `offset_at`. Where a change of offset skips
    /// midnight, the day starts at the first instant that exists (01:00, say),
    /// and the earlier bounds are 01:00 on their days too, as Foundation's
    /// day arithmetic keeps the time of day.
    fn of_in(date: f64, now: f64, offset_at: &dyn Fn(i64) -> i64) -> Self {
        let t = now.floor() as i64;
        let today = (t + offset_at(t)).div_euclid(86_400);
        let start_of_today = instant_of_wall(today * 86_400, offset_at);
        let time_of_day = start_of_today + offset_at(start_of_today) - today * 86_400;
        let start = |back: i64| instant_of_wall((today - back) * 86_400 + time_of_day, offset_at) as f64;
        if date >= start(0) {
            Self::Today
        } else if date >= start(1) {
            Self::Yesterday
        } else if date >= start(7) {
            Self::ThisWeek
        } else if date >= start(30) {
            Self::ThisMonth
        } else {
            Self::Older
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::ThisWeek => "This Week",
            Self::ThisMonth => "This Month",
            Self::Older => "Older",
        }
    }
}

/// One row: a session and its project tag.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryRow {
    pub session: SessionInfo,
    /// The vault project the session is filed under, else the repo folder.
    pub project: String,
    /// Filed under no vault project (the Session Inbox set).
    pub is_unclaimed: bool,
}

/// `SessionHistoryView.historyRows`. `folder_for` is the vault's filing
/// (`VaultProjectService.folder(forSession:cwd:)`), None while the session is
/// not filed yet: such a row shows its folder's name and is not marked
/// unclaimed. (Swift keeps one flag for the whole tab, `resolvePrimed`; by the
/// session, a vault edit that empties the filing marks nothing until each is
/// filed again.)
pub fn history_rows(
    sessions: &[SessionInfo],
    search_text: &str,
    search_results: &HashMap<String, SessionSearchResult>,
    home: &str,
    folder_for: &dyn Fn(&str, &str) -> Option<Option<String>>,
) -> Vec<HistoryRow> {
    let q = search_text.to_lowercase();
    let has_search_results = !search_results.is_empty();
    let mut rows: Vec<HistoryRow> = sessions
        .iter()
        .filter_map(|session| {
            let cwd = repo_cwd(&session.project_path);
            let parent = if cwd == home { home.to_string() } else { deleting_last_path_component(cwd) };
            // Root-level folders ("/", "/tmp") are not projects.
            if cwd == "/" || parent == "/" {
                return None;
            }
            let filed = folder_for(&session.id, cwd);
            let is_unclaimed = filed == Some(None);
            let project = filed.flatten().unwrap_or_else(|| last_path_component(cwd));
            if !q.is_empty() {
                // Swift's `contains` compares Characters up to canonical
                // equivalence, not bytes.
                let hit = swift_contains(&project.to_lowercase(), &q)
                    || swift_contains(&session.project_name.to_lowercase(), &q)
                    || swift_contains(&session.preview.to_lowercase(), &q)
                    || swift_contains(&session.project_path.to_lowercase(), &q)
                    || (has_search_results && search_results.contains_key(&session.id));
                if !hit {
                    return None;
                }
            }
            Some(HistoryRow { session: session.clone(), project, is_unclaimed })
        })
        .collect();
    // Swift's `sorted` is not stable; ties keep input order here.
    rows.sort_by(|a, b| b.session.timestamp.total_cmp(&a.session.timestamp));
    rows
}

/// `SessionHistoryView.sections`: non-empty buckets in order.
pub fn sections(rows: Vec<HistoryRow>, now: f64, zone: Zone) -> Vec<(RecencyBucket, Vec<HistoryRow>)> {
    let mut by: HashMap<RecencyBucket, Vec<HistoryRow>> = HashMap::new();
    for r in rows {
        by.entry(RecencyBucket::of(r.session.timestamp, now, zone)).or_default().push(r);
    }
    RecencyBucket::ALL.into_iter().filter_map(|b| by.remove(&b).filter(|g| !g.is_empty()).map(|g| (b, g))).collect()
}

/// What the tab body shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Loading,
    Empty,
    /// The search bar, then "No matches" or the sections.
    List { no_matches: bool },
}

pub fn body(is_loading: bool, session_count: usize, section_count: usize) -> Body {
    if is_loading && session_count == 0 {
        Body::Loading
    } else if session_count == 0 {
        Body::Empty
    } else {
        Body::List { no_matches: section_count == 0 }
    }
}

/// What a search edit does: an empty query clears at once; any other waits
/// out the debounce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchStep {
    ClearNow,
    AfterDebounce(String),
}

pub fn search_step(text: &str) -> SearchStep {
    if text.is_empty() {
        SearchStep::ClearNow
    } else {
        SearchStep::AfterDebounce(text.into())
    }
}

/// `TimeSectionView.visibleRows`: how many of `count` show.
pub fn visible_count(count: usize, show_all: bool) -> usize {
    if show_all || count <= ROW_CAP {
        count
    } else {
        ROW_CAP
    }
}

/// The Show all button's title, or None when the section is short.
pub fn show_all_title(count: usize, show_all: bool) -> Option<String> {
    (count > ROW_CAP).then(|| if show_all { "Show less".to_string() } else { format!("Show all {count} sessions") })
}

/// The section header: uppercased title, the count chip when collapsed, the
/// chevron and the tooltip.
pub fn section_header(title: &str, count: usize, collapsed: bool) -> (String, Option<String>, &'static str, &'static str) {
    (
        title.to_uppercase(),
        collapsed.then(|| count.to_string()),
        if collapsed { "chevron.right" } else { "chevron.down" },
        if collapsed { "Expand section" } else { "Collapse section" },
    )
}

/// `filingSignature`: the inputs of `primeFiling`; a change re-files.
pub fn filing_signature(session_count: usize, tallies_generation: u64, claims_signature: f64, vault_generation: u64) -> [f64; 4] {
    [session_count as f64, tallies_generation as f64, claims_signature, vault_generation as f64]
}

// MARK: The list's views

/// One view of the list. A redraw makes again only those that changed, so
/// the others stay under the pointer, in place and pressed, as SwiftUI's do.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Header { bucket: RecencyBucket, title: String, count: Option<String>, chevron: &'static str, tip: &'static str },
    Row(Box<RowItem>),
    /// The divider under the row of this key.
    Rule(String),
    ShowAll { bucket: RecencyBucket, title: String },
}

/// What a `SessionDetailRow` shows.
#[derive(Clone, Debug, PartialEq)]
pub struct RowItem {
    pub row: HistoryRow,
    /// The search hit's text and the width it wraps at.
    pub snippet: Option<(String, f64)>,
    pub feedback: Option<String>,
    pub age: String,
}

impl Item {
    /// The view's name from one drawing to the next.
    pub fn key(&self) -> String {
        match self {
            Item::Header { bucket, .. } => format!("section {}", bucket.title()),
            Item::Row(r) => row_key(&r.row.session),
            Item::Rule(of) => format!("rule {of}"),
            Item::ShowAll { bucket, .. } => format!("show all {}", bucket.title()),
        }
    }
}

fn row_key(s: &SessionInfo) -> String {
    format!("{:?} {}", s.host, s.id)
}

/// The list top to bottom: each section's header, then unless it is folded
/// its rows, each over a divider, and the Show all button.
pub fn items(
    secs: &[(RecencyBucket, Vec<HistoryRow>)],
    results: &HashMap<String, SessionSearchResult>,
    collapsed: &HashSet<RecencyBucket>,
    show_all: &HashSet<RecencyBucket>,
    feedback: &HashMap<String, String>,
    now: f64,
    snippet_width: f64,
) -> Vec<Item> {
    let mut out = vec![];
    for (bucket, rows) in secs {
        let folded = collapsed.contains(bucket);
        let (title, count, chevron, tip) = section_header(bucket.title(), rows.len(), folded);
        out.push(Item::Header { bucket: *bucket, title, count, chevron, tip });
        if folded {
            continue;
        }
        let all = show_all.contains(bucket);
        for r in rows.iter().take(visible_count(rows.len(), all)) {
            let id = &r.session.id;
            let snippet = results.get(id).map(|h| h.snippet.clone()).filter(|t| !t.is_empty());
            out.push(Item::Row(Box::new(RowItem {
                row: r.clone(),
                snippet: snippet.map(|t| (t, snippet_width)),
                feedback: feedback.get(id).cloned(),
                age: relative_string(r.session.timestamp, now),
            })));
            out.push(Item::Rule(row_key(&r.session)));
        }
        if let Some(title) = show_all_title(rows.len(), all) {
            out.push(Item::ShowAll { bucket: *bucket, title });
        }
    }
    out
}

// MARK: The row

/// The short id shown under the preview.
pub fn short_id(id: &str) -> String {
    crate::sessions::prefix(id, 8)
}

pub fn worktree_tip(name: &str) -> String {
    format!("Git worktree: {name}")
}

/// The project chip's tooltip.
pub fn project_tip(name: &str, is_unclaimed: bool) -> String {
    if is_unclaimed {
        "Unclaimed: maps to no vault project (Session Inbox). Add a vault folder or a cwds: glob in its Tasks.md to claim it.".into()
    } else {
        format!("Project: {name}")
    }
}

/// The project chip's text opacity (secondary at this).
pub fn project_chip_opacity(is_unclaimed: bool) -> f64 {
    if is_unclaimed {
        0.5
    } else {
        0.8
    }
}

/// Only a session that ran on this Mac can be deleted from the row.
pub fn can_delete(host: SessionHost) -> bool {
    host == SessionHost::Mac
}

/// The project name resume passes: the transcript directory's last part.
pub fn resume_project_name(session: &SessionInfo) -> String {
    last_path_component(&session.project_path)
}

pub const CHECKING_IMAC: &str = "Checking the iMac\u{2026}";

/// What a resume does after its holder check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumeCheck {
    Launch,
    Refuse(&'static str),
}

/// A Mac session: refused while a live record on this Mac holds it.
pub fn mac_resume_check(session_id: &str, live: &[ClaudeSessionRecord]) -> ResumeCheck {
    match ClaudeSessionRecords::live_holder(session_id, live) {
        Some(h) if h.is_remote_control_child() => ResumeCheck::Refuse("Still running on the phone"),
        Some(_) => ResumeCheck::Refuse("Still running"),
        None => ResumeCheck::Launch,
    }
}

/// An iMac session: refused when the gate did not answer, or when a live
/// process holds it in a tmux session other than History's own earlier
/// resume.
pub fn imac_resume_check(project: &str, session_id: &str, live: Option<&[ClaudeSessionRecord]>) -> ResumeCheck {
    let Some(live) = live else { return ResumeCheck::Refuse("The iMac did not answer") };
    let own = resume_name(project, session_id);
    match ClaudeSessionRecords::live_holder(session_id, live) {
        Some(h) if h.tmux_session().as_deref() != Some(own.as_str()) => ResumeCheck::Refuse("Still running on the iMac"),
        _ => ResumeCheck::Launch,
    }
}

/// The row's feedback after a launch.
pub fn launch_feedback(opened: bool) -> &'static str {
    if opened {
        "Opened!"
    } else {
        "Not opened"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::midnight;

    const HOME: &str = "/Users/u";

    fn session(id: &str, path: &str, preview: &str, t: f64) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            project_path: path.into(),
            project_name: last_path_component(path),
            preview: preview.into(),
            timestamp: t,
            file_path: format!("/x/{id}.jsonl"),
            host: SessionHost::Mac,
        }
    }

    fn record(id: &str, tmux: Option<&str>, phone: bool) -> ClaudeSessionRecord {
        let mut r = ClaudeSessionRecord::new(1, id);
        r.tmux = tmux.map(str::to_string);
        if phone {
            r.bridge_session_id = Some("b".into());
            r.entrypoint = Some("sdk-cli".into());
            r.kind = Some("interactive".into());
        }
        r
    }

    #[test]
    fn buckets_start_at_midnight_and_count_back_one_seven_and_thirty_days() {
        // 2026-03-10 15:00 UTC.
        let now = midnight(2026, 3, 10, Zone::Utc).unwrap() + 15.0 * 3600.0;
        let day = |d: i64| midnight(2026, 3, d, Zone::Utc).unwrap();
        let of = |t| RecencyBucket::of(t, now, Zone::Utc);
        assert_eq!(of(day(10)), RecencyBucket::Today);
        assert_eq!(of(day(10) - 1.0), RecencyBucket::Yesterday);
        assert_eq!(of(day(9) - 1.0), RecencyBucket::ThisWeek);
        assert_eq!(of(day(3)), RecencyBucket::ThisWeek);
        assert_eq!(of(day(3) - 1.0), RecencyBucket::ThisMonth);
        assert_eq!(of(midnight(2026, 2, 8, Zone::Utc).unwrap()), RecencyBucket::ThisMonth);
        assert_eq!(of(midnight(2026, 2, 8, Zone::Utc).unwrap() - 1.0), RecencyBucket::Older);
        assert_eq!(RecencyBucket::ALL.map(|b| b.title()), ["Today", "Yesterday", "This Week", "This Month", "Older"]);
    }

    #[test]
    fn root_level_folders_are_not_rows_and_rows_come_newest_first() {
        let s = [
            session("a", "/tmp", "x", 1.0),
            session("b", "/", "x", 2.0),
            session("c", "/Users/u/Projects/loupe", "x", 3.0),
            session("d", HOME, "x", 4.0),
            session("e", "/Users/u/Projects/loupe/.claude/worktrees/w1", "x", 5.0),
        ];
        let rows = history_rows(&s, "", &HashMap::new(), HOME, &|_, _| None);
        let ids: Vec<_> = rows.iter().map(|r| r.session.id.as_str()).collect();
        assert_eq!(ids, ["e", "d", "c"]);
        // A worktree is tagged with its repository's folder.
        assert_eq!(rows[0].project, "loupe");
        assert_eq!(rows[1].project, "u");
        assert!(!rows[0].is_unclaimed);
    }

    #[test]
    fn once_primed_a_row_wears_its_vault_project_or_is_unclaimed() {
        let s = [session("a", "/Users/u/Projects/loupe", "x", 1.0), session("b", "/Users/u/Projects/misc", "x", 2.0)];
        let folder = |id: &str, _: &str| Some((id == "a").then(|| "Loupe".to_string()));
        let rows = history_rows(&s, "", &HashMap::new(), HOME, &folder);
        assert_eq!((rows[0].project.as_str(), rows[0].is_unclaimed), ("misc", true));
        assert_eq!((rows[1].project.as_str(), rows[1].is_unclaimed), ("Loupe", false));
    }

    #[test]
    fn the_search_matches_project_preview_path_or_a_full_text_hit() {
        let s = [
            session("a", "/Users/u/Projects/loupe", "Fix the HUD", 1.0),
            session("b", "/Users/u/Projects/misc", "Other", 2.0),
            session("c", "/Users/u/Projects/zed", "Nothing", 3.0),
        ];
        let mut hits = HashMap::new();
        hits.insert("c".to_string(), SessionSearchResult { id: "c".into(), snippet: "hud inside".into() });
        let rows = history_rows(&s, "HUD", &hits, HOME, &|_, _| None);
        assert_eq!(rows.iter().map(|r| r.session.id.as_str()).collect::<Vec<_>>(), ["c", "a"]);
        assert!(history_rows(&s, "misc", &HashMap::new(), HOME, &|_, _| None).len() == 1);
    }

    #[test]
    fn where_midnight_is_skipped_the_buckets_start_at_the_first_instant_that_exists() {
        // At local midnight, 2018-11-04, clocks went from -03:00 to -02:00
        // (São Paulo): that day began at 01:00, 03:00 UTC.
        let day = crate::sessions::filing::days_from_civil(2018, 11, 4) as f64 * 86_400.0;
        let change = day + 3.0 * 3600.0;
        let zone = move |t: i64| if (t as f64) < change { -3 * 3600 } else { -2 * 3600 };
        let now = change + 10.0 * 3600.0;
        let of = |d: f64| RecencyBucket::of_in(d, now, &zone);
        assert_eq!(of(change), RecencyBucket::Today);
        assert_eq!(of(change - 1.0), RecencyBucket::Yesterday);
        // Yesterday's bound is 01:00 on 2018-11-03 (-03:00), 04:00 UTC,
        // not that day's midnight, as `date(byAdding: .day, value: -1)` keeps
        // the time of day.
        let yesterday_one_am = day - 86_400.0 + 4.0 * 3600.0;
        assert_eq!(of(yesterday_one_am), RecencyBucket::Yesterday);
        assert_eq!(of(yesterday_one_am - 1.0), RecencyBucket::ThisWeek);
        let week_one_am = day - 7.0 * 86_400.0 + 4.0 * 3600.0;
        assert_eq!(of(week_one_am), RecencyBucket::ThisWeek);
        assert_eq!(of(week_one_am - 1.0), RecencyBucket::ThisMonth);
    }

    #[test]
    fn the_search_matches_a_precomposed_accent_typed_against_a_decomposed_title() {
        let s = [
            session("a", "/Users/u/Projects/loupe", "Cafe\u{301} menu", 1.0),
            session("b", "/Users/u/Projects/misc", "cafe", 2.0),
        ];
        let ids = |q: &str| {
            history_rows(&s, q, &HashMap::new(), HOME, &|_, _| None)
                .into_iter()
                .map(|r| r.session.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("caf\u{e9}"), ["a"]);
        // A bare "cafe" does not match inside "cafe" plus an accent.
        assert_eq!(ids("cafe"), ["b"]);
    }

    #[test]
    fn a_session_with_an_empty_project_path_resumes_under_the_current_directory_name() {
        let s = session("a", "", "x", 1.0);
        assert_eq!(resume_project_name(&s), last_path_component(""));
        assert!(!resume_project_name(&s).is_empty());
    }

    #[test]
    fn sections_keep_bucket_order_and_skip_empty_buckets() {
        let now = midnight(2026, 3, 10, Zone::Utc).unwrap() + 3600.0;
        let s = [session("old", "/Users/u/Projects/a", "x", 0.0), session("new", "/Users/u/Projects/a", "x", now)];
        let rows = history_rows(&s, "", &HashMap::new(), HOME, &|_, _| None);
        let secs = sections(rows, now, Zone::Utc);
        assert_eq!(secs.iter().map(|(b, g)| (*b, g.len())).collect::<Vec<_>>(), [(RecencyBucket::Today, 1), (RecencyBucket::Older, 1)]);
    }

    #[test]
    fn the_body_is_loading_empty_or_the_list() {
        assert_eq!(body(true, 0, 0), Body::Loading);
        assert_eq!(body(false, 0, 0), Body::Empty);
        assert_eq!(body(true, 3, 0), Body::List { no_matches: true });
        assert_eq!(body(false, 3, 2), Body::List { no_matches: false });
        assert_eq!(search_step(""), SearchStep::ClearNow);
        assert_eq!(search_step("a"), SearchStep::AfterDebounce("a".into()));
    }

    #[test]
    fn a_long_section_shows_forty_rows_and_a_show_all_button() {
        assert_eq!(visible_count(39, false), 39);
        assert_eq!(visible_count(41, false), 40);
        assert_eq!(visible_count(41, true), 41);
        assert_eq!(show_all_title(40, false), None);
        assert_eq!(show_all_title(41, false).as_deref(), Some("Show all 41 sessions"));
        assert_eq!(show_all_title(41, true).as_deref(), Some("Show less"));
        assert_eq!(section_header("This Week", 4, true), ("THIS WEEK".into(), Some("4".into()), "chevron.right", "Expand section"));
        assert_eq!(section_header("Today", 4, false).3, "Collapse section");
    }

    #[test]
    fn the_row_shows_a_short_id_and_its_chips_tooltips() {
        assert_eq!(short_id("0123456789abcdef"), "01234567");
        assert_eq!(project_tip("Loupe", false), "Project: Loupe");
        assert!(project_tip("x", true).starts_with("Unclaimed: maps to no vault project"));
        assert_eq!(project_chip_opacity(true), 0.5);
        assert!(can_delete(SessionHost::Mac) && !can_delete(SessionHost::IMac));
        assert_eq!(worktree_tip("w1"), "Git worktree: w1");
        assert_eq!(launch_feedback(false), "Not opened");
        assert_eq!(filing_signature(3, 2, 1.5, 7), [3.0, 2.0, 1.5, 7.0]);
    }

    #[test]
    fn the_list_is_headers_rows_over_dividers_and_show_all_with_the_ages_in_words() {
        let now = midnight(2026, 3, 10, Zone::Utc).unwrap() + 15.0 * 3600.0;
        let mut s = vec![session("old", "/Users/u/Projects/a", "x", now - 60.0 * 86_400.0)];
        s.extend((0..41).map(|i| session(&format!("s{i}"), "/Users/u/Projects/a", "x", now - 300.0 - i as f64)));
        let secs = sections(history_rows(&s, "", &HashMap::new(), HOME, &|_, _| None), now, Zone::Utc);
        let hits = HashMap::from([("s1".to_string(), SessionSearchResult { id: "s1".into(), snippet: "found".into() })]);
        let draw = |folded: &HashSet<_>, all: &HashSet<_>, said: &HashMap<_, _>| items(&secs, &hits, folded, all, said, now, 300.0);
        let none = HashSet::new();
        let plain = draw(&none, &none, &HashMap::new());
        // Two headers, 40 rows and one, a divider each, and Show all.
        assert_eq!(plain.len(), 2 + 41 * 2 + 1);
        let row = |i: &Item| match i {
            Item::Row(r) => r.clone(),
            other => panic!("not a row: {other:?}"),
        };
        assert_eq!((row(&plain[1]).age.as_str(), row(&plain[1]).snippet), ("5m ago", None));
        assert_eq!(row(&plain[3]).snippet, Some(("found".into(), 300.0)));
        // From a week on the date itself, not "2 mo. ago".
        assert!(!row(&plain[83]).age.ends_with("ago"));
        let today: HashSet<_> = [RecencyBucket::Today].into();
        assert_eq!(draw(&none, &today, &HashMap::new()).len(), 2 + 42 * 2 + 1);
        let folded = draw(&today, &none, &HashMap::new());
        assert_eq!(folded.len(), 1 + 3);
        assert!(matches!(&folded[0], Item::Header { count: Some(c), .. } if c == "41"));
        // Only the row that says something new is made again, under its key.
        let said = draw(&none, &none, &HashMap::from([("s1".to_string(), "Opened!".to_string())]));
        let changed: Vec<_> = plain.iter().zip(&said).filter(|(a, b)| a != b).map(|(a, b)| (a.key(), b.key())).collect();
        assert_eq!(changed, [("Mac s1".to_string(), "Mac s1".to_string())]);
    }

    #[test]
    fn a_session_not_filed_yet_shows_its_folder_and_no_unclaimed_mark() {
        let s = [session("a", "/Users/u/Projects/loupe", "x", 1.0)];
        let rows = history_rows(&s, "", &HashMap::new(), HOME, &|_, _| None);
        assert_eq!((rows[0].project.as_str(), rows[0].is_unclaimed), ("loupe", false));
    }

    #[test]
    fn a_mac_session_a_live_process_holds_is_not_resumed() {
        let live = [record("s1", None, false), record("s2", None, true)];
        assert_eq!(mac_resume_check("s1", &live), ResumeCheck::Refuse("Still running"));
        assert_eq!(mac_resume_check("s2", &live), ResumeCheck::Refuse("Still running on the phone"));
        assert_eq!(mac_resume_check("s3", &live), ResumeCheck::Launch);
    }

    #[test]
    fn an_imac_session_held_only_by_its_own_earlier_resume_is_resumed() {
        let own = resume_name("loupe", "s1");
        let mine = [record("s1", Some(&format!("{own}:0")), false)];
        let other = [record("s1", Some("rc-other:0"), false)];
        assert_eq!(imac_resume_check("loupe", "s1", Some(&mine)), ResumeCheck::Launch);
        assert_eq!(imac_resume_check("loupe", "s1", Some(&other)), ResumeCheck::Refuse("Still running on the iMac"));
        assert_eq!(imac_resume_check("loupe", "s1", None), ResumeCheck::Refuse("The iMac did not answer"));
        assert_eq!(imac_resume_check("loupe", "s1", Some(&[])), ResumeCheck::Launch);
    }
}
