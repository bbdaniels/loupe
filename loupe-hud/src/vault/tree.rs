//! The Projects tab's live session counts, the menu bar's Open Sessions and
//! the parent to children tree, from VaultProjectTree.swift (LiveSessionCounts,
//! LiveSessionLine, SessionMenuEntry, SessionMenu and ProjectTree).
//! `SessionLight` is `crate::lights::Light`, and `SessionLight.of` and
//! `tabbedFirst` are `crate::sessions::agent`'s, ported in slice S2.

use std::collections::HashMap;

use super::project::VaultProject;
use crate::lights::Light;
use crate::sessions::agent::{tabbed_first, AgentSession};
use crate::procs::swift_contains;

/// A project's live sessions by light. A header is red when `attention` is
/// above zero, else green when `running` is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveSessionCounts {
    pub running: u32,
    pub holding: u32,
    pub attention: u32,
    pub no_tab: u32,
}

impl LiveSessionCounts {
    pub fn is_empty(&self) -> bool {
        self.running == 0 && self.holding == 0 && self.attention == 0 && self.no_tab == 0
    }

    /// The header's dot: red, green, orange, or none when only sessions with
    /// no tab remain.
    pub fn light(&self) -> Option<Light> {
        if self.attention > 0 {
            Some(Light::Attention)
        } else if self.running > 0 {
            Some(Light::Running)
        } else if self.holding > 0 {
            Some(Light::Holding)
        } else {
            None
        }
    }

    /// Swift's `SessionLight` has exactly the four cases; `Light::Other`, a
    /// name this reader does not know, is not counted.
    pub fn add(&mut self, light: &Light) {
        match light {
            Light::Running => self.running += 1,
            Light::Holding => self.holding += 1,
            Light::Attention => self.attention += 1,
            Light::NoTab => self.no_tab += 1,
            Light::Other(_) => {}
        }
    }
}

impl std::ops::Add for LiveSessionCounts {
    type Output = Self;
    fn add(self, b: Self) -> Self {
        LiveSessionCounts {
            running: self.running + b.running,
            holding: self.holding + b.holding,
            attention: self.attention + b.attention,
            no_tab: self.no_tab + b.no_tab,
        }
    }
}

/// One live session as a project row (or General) lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveSessionLine {
    pub id: String,
    pub session_id: Option<String>,
    pub name: String,
    pub machine: String,
    pub is_imac: bool,
    pub light: Light,
    pub has_window: bool,
    /// The session's directory, which names its pane's color; None when it
    /// has none.
    pub cwd: Option<String>,
    /// Its tab's number in the tab bar, from 1; None with no tab here.
    pub tab_number: Option<i64>,
}

impl LiveSessionLine {
    /// `LiveSessionLine.byTab`: `lines` with those in a tab first, in the
    /// tab bar's order, then the rest in the order given.
    pub fn by_tab(lines: &[Self]) -> Vec<Self> {
        project_tree::tab_ordered(lines, |l| l.tab_number)
    }

    /// `LiveSessionLine(_:now:)` (VaultTabView.swift): the name is the
    /// session's title, the one History shows; a placeholder such as
    /// "personal-8c" (a tmux session name) shows only until a title is
    /// written, and a session with no name at all shows its directory's last
    /// component. Swift passes the cwd, a `String`, so it is never None here.
    pub fn of(a: &AgentSession, now: f64) -> Self {
        let name = match &a.title {
            Some(t) => t.clone(),
            None if a.name.is_empty() => crate::procs::last_path_component(&a.cwd),
            None => a.name.clone(),
        };
        let machine = if a.is_imac() {
            "iMac"
        } else if a.is_remote_control() {
            "phone"
        } else {
            "MacBook"
        };
        LiveSessionLine {
            id: a.id.clone(),
            session_id: a.session_id.clone(),
            name,
            machine: machine.to_string(),
            is_imac: a.is_imac(),
            light: a.light(now),
            has_window: a.has_window(),
            cwd: Some(a.cwd.clone()),
            tab_number: a.tab_number,
        }
    }

    /// `LiveSessionLine.lines`: the lines of these sessions in their tabs'
    /// order, those with no tab last.
    pub fn lines(sessions: &[&AgentSession], now: f64) -> Vec<Self> {
        let lines: Vec<Self> = sessions.iter().map(|a| Self::of(a, now)).collect();
        tabbed_first(&Self::by_tab(&lines), |l| l.light.clone())
    }
}

/// One session in the menu bar menu's Open Sessions section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMenuEntry {
    /// The `AgentSession.id` a click opens.
    pub id: String,
    /// The project folder the panel files it under; None for General.
    pub folder: Option<String>,
    /// "General" or the project's name.
    pub project: String,
    pub name: String,
    pub machine: String,
    /// No WezTerm tab here, shown faded.
    pub no_tab: bool,
}

/// `localizedCaseInsensitiveCompare`. Foundation compares with the current
/// locale's ICU collator at secondary strength (`kCFCompareCaseInsensitive`
/// drops the tertiary, case, level; accents still count, after the base
/// letters), punctuation not ignored. This is the same collation through
/// ICU4X for the root locale, which is the English (and most Latin-script
/// locales') order: "Été" sorts before "Ezra", "." before "(". Names that
/// differ only in case are Equal, as in Swift.
pub(crate) fn case_insensitive_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use icu_collator::options::{CollatorOptions, Strength};
    use icu_collator::{Collator, CollatorBorrowed};
    static COLLATOR: std::sync::OnceLock<CollatorBorrowed<'static>> = std::sync::OnceLock::new();
    let collator = COLLATOR.get_or_init(|| {
        let mut options = CollatorOptions::default();
        options.strength = Some(Strength::Secondary);
        Collator::try_new(Default::default(), options).expect("the compiled root collation data is present")
    });
    collator.compare(a, b)
}

pub mod session_menu {
    use super::*;

    pub const GENERAL_TITLE: &str = "General";

    /// General first, as at the top of the panel, then each project A to Z,
    /// each one's lines in the order given.
    pub fn entries(general: &[LiveSessionLine], by_folder: &HashMap<String, Vec<LiveSessionLine>>) -> Vec<SessionMenuEntry> {
        let entry = |l: &LiveSessionLine, folder: Option<&str>| SessionMenuEntry {
            id: l.id.clone(),
            folder: folder.map(str::to_string),
            project: folder.unwrap_or(GENERAL_TITLE).to_string(),
            name: l.name.clone(),
            machine: l.machine.clone(),
            no_tab: l.light == Light::NoTab,
        };
        let mut folders: Vec<&String> = by_folder.keys().collect();
        // The keys come in hash order, in Swift as here, so folders the
        // collator calls equal (differing only in case) would land in no
        // fixed order; code point order settles them.
        folders.sort_by(|a, b| case_insensitive_cmp(a, b).then_with(|| a.cmp(b)));
        let mut out: Vec<SessionMenuEntry> = general.iter().map(|l| entry(l, None)).collect();
        for f in folders {
            out.extend(by_folder[f].iter().map(|l| entry(l, Some(f))));
        }
        out
    }
}

/// A top-level row and the children shown beneath it (empty for an ordinary
/// project). `children` keep the order they were given in.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub project: VaultProject,
    pub children: Vec<VaultProject>,
}

impl Node {
    /// The parent's own folder name followed by its children's.
    pub fn folder_names(&self) -> Vec<String> {
        std::iter::once(self.project.name.clone()).chain(self.children.iter().map(|c| c.name.clone())).collect()
    }

    /// Own plus children's live sessions, summed: the parent row's badge.
    pub fn live_counts(&self, live: &HashMap<String, LiveSessionCounts>) -> LiveSessionCounts {
        self.folder_names()
            .iter()
            .fold(LiveSessionCounts::default(), |acc, n| acc + live.get(n).copied().unwrap_or_default())
    }

    /// Most recent activity among the parent and its children.
    pub fn recency(&self, activity: &dyn Fn(&VaultProject) -> f64) -> f64 {
        self.children.iter().fold(activity(&self.project), |acc, c| acc.max(activity(c)))
    }

    /// The lowest tab number among the family's sessions, by folder name;
    /// None when none of them is in a tab here.
    pub fn first_tab(&self, tabs: &dyn Fn(&str) -> Option<i64>) -> Option<i64> {
        self.folder_names().iter().filter_map(|n| tabs(n)).min()
    }

    /// The parent or any child has an overdue task.
    pub fn has_overdue(&self, now: f64) -> bool {
        self.project.is_overdue(now) || self.children.iter().any(|c| c.is_overdue(now))
    }

    /// Children ordered by their own recency, newest first. Swift's sort is
    /// not stable; this one is, so equal recencies keep the given order.
    pub fn children_by_recency(&self, activity: &dyn Fn(&VaultProject) -> f64) -> Vec<VaultProject> {
        let mut out = self.children.clone();
        out.sort_by(|a, b| activity(b).partial_cmp(&activity(a)).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

pub mod project_tree {
    use super::*;
    use std::cmp::Ordering;
    use std::collections::BTreeSet;

    /// Build the tree. A project is a child when its `parent:` is the exact
    /// folder name of another scanned project that declares no `parent:` of
    /// its own; otherwise it is a top-level row. One level only; a cycle
    /// leaves both top-level. Roots and children keep the input order. On a
    /// repeated name the first project wins, as Swift's `uniquingKeysWith`.
    pub fn build(projects: &[VaultProject]) -> Vec<Node> {
        let mut by_name: HashMap<&str, &VaultProject> = HashMap::new();
        for p in projects {
            by_name.entry(p.name.as_str()).or_insert(p);
        }
        let valid_parent = |p: &VaultProject| -> Option<String> {
            let name = p.parent.as_deref()?;
            let target = by_name.get(name)?;
            if target.parent.is_some() {
                return None;
            }
            Some(name.to_string())
        };
        let mut children_of: HashMap<String, Vec<VaultProject>> = HashMap::new();
        let mut roots: Vec<&VaultProject> = Vec::new();
        for p in projects {
            match valid_parent(p) {
                Some(parent) => children_of.entry(parent).or_default().push(p.clone()),
                None => roots.push(p),
            }
        }
        roots
            .into_iter()
            .map(|r| Node { project: r.clone(), children: children_of.get(&r.name).cloned().unwrap_or_default() })
            .collect()
    }

    /// The last of `items` (already in tab order) whose tab number comes
    /// before `tab`: the row a tabbed row outside the list stands after.
    /// None when `tab` is None or nothing comes before it.
    pub fn last_before<T>(tab: Option<i64>, items: &[T], of: impl Fn(&T) -> Option<i64>) -> Option<&T> {
        let tab = tab?;
        items.iter().rev().find(|i| of(i).is_some_and(|n| n < tab))
    }

    /// `items` with those in a tab first, in the tab bar's order, then the
    /// rest in the order given: the one rule that puts sessions, children
    /// and families in the order of their tab numbers.
    pub fn tab_ordered<T: Clone>(items: &[T], tab: impl Fn(&T) -> Option<i64>) -> Vec<T> {
        let mut out = items.to_vec();
        out.sort_by_key(|i| tab(i).map_or((1, 0), |n| (0, n)));
        out
    }

    /// Whether a family's sessions and children are listed: Ben's own choice
    /// when he has made one (`opened`, `folded`), else listed while the
    /// family has a live session and folded away when it has none.
    pub fn is_open(family: &str, opened: &BTreeSet<String>, folded: &BTreeSet<String>, has_sessions: bool) -> bool {
        opened.contains(family) || (!folded.contains(family) && has_sessions)
    }

    /// Order top-level rows within one recency section: families with a
    /// session in a tab first, by their lowest tab number (`first_tab`), so
    /// the numbers read down the panel as they read across the tab bar.
    /// Among the rest, a family with a session waiting on the user first,
    /// then a family with an overdue task, then most recent family activity
    /// first.
    pub fn ordered(
        nodes: &[Node],
        live: &HashMap<String, LiveSessionCounts>,
        activity: &dyn Fn(&VaultProject) -> f64,
        now: f64,
        first_tab: &dyn Fn(&Node) -> Option<i64>,
    ) -> Vec<Node> {
        tab_ordered(&by_need(nodes, live, activity, now), first_tab)
    }

    /// Swift's sort is not stable; this one is.
    fn by_need(
        nodes: &[Node],
        live: &HashMap<String, LiveSessionCounts>,
        activity: &dyn Fn(&VaultProject) -> f64,
        now: f64,
    ) -> Vec<Node> {
        let mut out = nodes.to_vec();
        out.sort_by(|a, b| {
            let wa = a.live_counts(live).attention > 0;
            let wb = b.live_counts(live).attention > 0;
            if wa != wb {
                return if wa { Ordering::Less } else { Ordering::Greater };
            }
            let oa = a.has_overdue(now);
            let ob = b.has_overdue(now);
            if oa != ob {
                return if oa { Ordering::Less } else { Ordering::Greater };
            }
            b.recency(activity).partial_cmp(&a.recency(activity)).unwrap_or(Ordering::Equal)
        });
        out
    }

    /// Search over a built tree (name or status text; an empty query returns
    /// everything). A matching parent keeps all its children; a parent that
    /// does not match is kept for the children that do, with only those.
    /// The query is trimmed of `.whitespaces` (spaces and tabs, not newlines).
    pub fn filter(nodes: &[Node], query: &str) -> Vec<Node> {
        let q = crate::sessions::trim_spaces(query).to_lowercase();
        if q.is_empty() {
            return nodes.to_vec();
        }
        let matches = |p: &VaultProject| {
            swift_contains(&p.name.to_lowercase(), &q) || swift_contains(&p.status.to_lowercase(), &q)
        };
        nodes
            .iter()
            .filter_map(|node| {
                if matches(&node.project) {
                    return Some(node.clone());
                }
                let hits: Vec<VaultProject> = node.children.iter().filter(|c| matches(c)).cloned().collect();
                if hits.is_empty() {
                    None
                } else {
                    Some(Node { project: node.project.clone(), children: hits })
                }
            })
            .collect()
    }

    /// Projects the new-project sheet may offer as a parent: those declaring
    /// no `parent:` themselves, by name.
    pub fn parent_candidates(projects: &[VaultProject]) -> Vec<String> {
        let mut out: Vec<String> = projects.iter().filter(|p| p.parent.is_none()).map(|p| p.name.clone()).collect();
        out.sort_by(|a, b| case_insensitive_cmp(a, b));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::project_tree::*;
    use super::session_menu;
    use super::*;
    use crate::sessions::agent::{session_light_of, tabbed_first};
    use std::path::Path;

    fn project(name: &str, parent: Option<&str>) -> VaultProject {
        VaultProject::new(Path::new("/vault").join(name), name, "active", parent)
    }

    fn day(n: f64) -> f64 {
        n * 86400.0
    }

    fn render(nodes: &[Node]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| {
                if n.children.is_empty() {
                    n.project.name.clone()
                } else {
                    format!(
                        "{} > {}",
                        n.project.name,
                        n.children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
                    )
                }
            })
            .collect()
    }

    fn counts(running: u32, attention: u32, no_tab: u32) -> LiveSessionCounts {
        LiveSessionCounts { running, holding: 0, attention, no_tab }
    }

    fn activity_of(map: &[(&str, f64)]) -> impl Fn(&VaultProject) -> f64 {
        let m: HashMap<String, f64> = map.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        move |p: &VaultProject| m.get(&p.name).copied().unwrap_or(crate::sessions::agent::DISTANT_PAST)
    }

    // SessionLightTests

    const NOW: f64 = 1_800_000_000.0;

    fn light(running: bool, quiet_for: f64, window: bool) -> Light {
        session_light_of(running, false, false, window, NOW - quiet_for, NOW)
    }

    #[test]
    fn running_is_green_and_anything_else_red() {
        assert_eq!(light(true, 7200.0, true), Light::Running);
        assert_eq!(light(false, 60.0, true), Light::Attention);
    }

    #[test]
    fn a_shell_command_running_five_minutes_with_nothing_moving_is_orange() {
        let shell = |quiet: f64| session_light_of(true, true, false, false, NOW - quiet, NOW);
        assert_eq!(shell(301.0), Light::Holding);
        assert_eq!(shell(299.0), Light::Running);
        assert_eq!(light(true, 7200.0, true), Light::Running, "a busy turn outside a shell stays green");
        let mut c = LiveSessionCounts::default();
        c.add(&Light::Holding);
        assert_eq!(c.light(), Some(Light::Holding));
        c.add(&Light::Running);
        assert_eq!(c.light(), Some(Light::Running));
        c.add(&Light::Attention);
        assert_eq!(c.light(), Some(Light::Attention));
    }

    #[test]
    fn a_session_with_no_tab_is_grey_at_once_unless_busy() {
        assert_eq!(light(false, 5.0, false), Light::NoTab);
        assert_eq!(light(false, 7200.0, true), Light::Attention);
        assert_eq!(light(true, 5.0, false), Light::Running);
        assert_eq!(session_light_of(false, false, true, false, NOW, NOW), Light::Holding);
    }

    #[test]
    fn the_header_is_red_over_green_and_leftovers_light_nothing() {
        assert_eq!(counts(1, 1, 0).light(), Some(Light::Attention));
        assert_eq!(counts(1, 0, 3).light(), Some(Light::Running));
        assert_eq!(counts(0, 0, 2).light(), None);
    }

    #[test]
    fn sessions_with_no_tab_sort_last_and_keep_their_order() {
        let items = vec![("old", Light::NoTab), ("run", Light::Running), ("older", Light::NoTab), ("red", Light::Attention)];
        let out: Vec<&str> = tabbed_first(&items, |i| i.1.clone()).into_iter().map(|i| i.0).collect();
        assert_eq!(out, ["run", "red", "old", "older"]);
    }

    // VaultProjectTreeTests

    #[test]
    fn a_valid_child_renders_under_its_parent_not_as_a_root() {
        let tree = build(&[project("Personal", None), project("Investing", Some("Personal")), project("Cayda", None)]);
        assert_eq!(render(&tree), ["Personal > Investing", "Cayda"]);
    }

    #[test]
    fn an_unknown_parent_leaves_the_project_top_level() {
        let tree = build(&[project("Personal", None), project("Investing", Some("Personel"))]);
        assert_eq!(render(&tree), ["Personal", "Investing"]);
    }

    #[test]
    fn a_parent_that_has_a_parent_is_invalid() {
        let tree = build(&[
            project("Games", None),
            project("Heat TV", Some("Games")),
            project("Momir", Some("Heat TV")),
        ]);
        assert_eq!(render(&tree), ["Games > Heat TV", "Momir"]);
    }

    #[test]
    fn a_cycle_or_a_self_parent_leaves_every_project_top_level() {
        let tree = build(&[project("A", Some("B")), project("B", Some("A")), project("C", Some("C"))]);
        assert_eq!(render(&tree), ["A", "B", "C"]);
    }

    #[test]
    fn two_children_under_one_parent() {
        let tree = build(&[project("CV", Some("Career")), project("Career", None), project("Job Search", Some("Career"))]);
        assert_eq!(render(&tree), ["Career > CV, Job Search"]);
    }

    #[test]
    fn a_parent_badge_sums_own_and_children_sessions() {
        let tree = build(&[
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Raspberry Pi", Some("Personal")),
            project("Cayda", None),
        ]);
        let live: HashMap<String, LiveSessionCounts> = [
            ("Personal".to_string(), counts(1, 0, 2)),
            ("Investing".to_string(), counts(0, 1, 0)),
            ("Raspberry Pi".to_string(), counts(2, 0, 1)),
            ("Cayda".to_string(), counts(9, 9, 9)),
        ]
        .into_iter()
        .collect();
        assert_eq!(tree[0].live_counts(&live), counts(3, 1, 3));
        assert_eq!(tree[0].folder_names(), ["Personal", "Investing", "Raspberry Pi"]);
    }

    #[test]
    fn a_parent_recency_is_the_max_over_itself_and_its_children() {
        let tree = build(&[
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Raspberry Pi", Some("Personal")),
        ]);
        let a = activity_of(&[("Personal", day(3.0)), ("Investing", day(9.0)), ("Raspberry Pi", day(5.0))]);
        assert_eq!(tree[0].recency(&a), day(9.0));
        let names: Vec<String> = tree[0].children_by_recency(&a).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Investing", "Raspberry Pi"]);

        let b = activity_of(&[("Personal", day(3.0)), ("Investing", day(1.0)), ("Raspberry Pi", day(5.0))]);
        let names: Vec<String> = tree[0].children_by_recency(&b).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Raspberry Pi", "Investing"]);
        assert_eq!(tree[0].recency(&b), day(5.0));
    }

    #[test]
    fn ordering_uses_family_recency_and_floats_a_waiting_child() {
        let tree = build(&[
            project("Cayda", None),
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Mumbai", None),
        ]);
        let names = |nodes: Vec<Node>| -> Vec<String> { nodes.into_iter().map(|n| n.project.name).collect() };
        // Personal's own activity is the oldest; its child makes it the newest.
        let a = activity_of(&[("Cayda", day(8.0)), ("Personal", day(1.0)), ("Investing", day(9.0)), ("Mumbai", day(5.0))]);
        assert_eq!(names(ordered(&tree, &HashMap::new(), &a, NOW, &|_| None)), ["Personal", "Cayda", "Mumbai"]);
        // A session waiting on the user in a child floats the whole family.
        let stale = activity_of(&[("Cayda", day(8.0)), ("Personal", day(1.0)), ("Investing", day(2.0)), ("Mumbai", day(5.0))]);
        let live: HashMap<String, LiveSessionCounts> = [("Investing".to_string(), counts(0, 1, 0))].into_iter().collect();
        assert_eq!(names(ordered(&tree, &live, &stale, NOW, &|_| None)), ["Personal", "Cayda", "Mumbai"]);
        assert_eq!(names(ordered(&tree, &HashMap::new(), &stale, NOW, &|_| None)), ["Cayda", "Mumbai", "Personal"]);
    }

    #[test]
    fn ordering_floats_an_overdue_family_below_a_waiting_one() {
        use crate::vault::active_tasks::NextDue;
        let now = day(10.0) + 3600.0;
        let mut investing = project("Investing", Some("Personal"));
        investing.next_due = Some(NextDue { date: day(9.0), title: "Rebalance".into() });
        let mut mumbai = project("Mumbai", None);
        mumbai.next_due = Some(NextDue { date: day(10.0), title: "Call".into() });
        let tree = build(&[project("Cayda", None), project("Personal", None), investing, mumbai, project("Waiting", None)]);
        let a = activity_of(&[
            ("Cayda", day(8.0)),
            ("Personal", day(1.0)),
            ("Investing", day(2.0)),
            ("Mumbai", day(5.0)),
            ("Waiting", day(0.0)),
        ]);
        let live: HashMap<String, LiveSessionCounts> = [("Waiting".to_string(), counts(0, 1, 0))].into_iter().collect();
        let names: Vec<String> = ordered(&tree, &live, &a, now, &|_| None).into_iter().map(|n| n.project.name).collect();
        assert_eq!(names, ["Waiting", "Personal", "Cayda", "Mumbai"]);
    }

    #[test]
    fn search_on_a_child_shows_it_under_its_parent() {
        let tree = build(&[
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Raspberry Pi", Some("Personal")),
            project("Cayda", None),
        ]);
        assert_eq!(render(&filter(&tree, "invest")), ["Personal > Investing"]);
        assert_eq!(render(&filter(&tree, "personal")), ["Personal > Investing, Raspberry Pi"]);
        assert_eq!(render(&filter(&tree, "  ")), ["Personal > Investing, Raspberry Pi", "Cayda"]);
        assert!(filter(&tree, "zzz").is_empty());
    }

    #[test]
    fn parent_candidates_exclude_projects_that_declare_a_parent() {
        let out = parent_candidates(&[
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Orphan", Some("Nowhere")),
            project("Cayda", None),
        ]);
        assert_eq!(out, ["Cayda", "Personal"]);
    }

    /// The Swift test prints the live vault's tree when `LOUPE_VAULT` is set
    /// and checks every project appears exactly once; skipped otherwise.
    #[test]
    fn the_live_vault_tree_lists_every_project_exactly_once() {
        let Ok(vault) = std::env::var("LOUPE_VAULT") else { return };
        let projects = VaultProject::scan(Path::new(&vault));
        let tree = build(&projects);
        for n in &tree {
            println!("{}", n.project.name);
            for c in &n.children {
                println!("    {}", c.name);
            }
        }
        let placed: usize = tree.iter().map(|n| 1 + n.children.len()).sum();
        assert_eq!(placed, projects.len(), "every scanned project appears exactly once");
    }

    // The dropdown

    /// A family is listed while it has a live session and folded when it
    /// has none, until Ben chooses for it; then his choice holds.
    #[test]
    fn a_family_is_open_while_it_has_sessions_unless_ben_chose() {
        let set = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>();
        assert!(is_open("A", &set(&[]), &set(&[]), true));
        assert!(!is_open("A", &set(&[]), &set(&[]), false));
        assert!(!is_open("A", &set(&[]), &set(&["A"]), true));
        assert!(is_open("A", &set(&["A"]), &set(&[]), false));
        assert!(is_open("A", &set(&[]), &set(&["B"]), true));
    }

    /// Whatever is in a tab comes first, in the tab bar's order; the rest
    /// keep the order they came in.
    #[test]
    fn tab_order_puts_tabbed_first_by_number() {
        let tabs = HashMap::from([("a", 3), ("c", 1), ("e", 3)]);
        assert_eq!(tab_ordered(&["a", "b", "c", "d", "e"], |i| tabs.get(i).copied()), ["c", "a", "e", "b", "d"]);
        assert_eq!(tab_ordered(&["b", "d"], |i| tabs.get(i).copied()), ["b", "d"]);
    }

    /// A family with a session in a tab sorts by its lowest tab number, its
    /// children's included, ahead of a family waiting on Ben with none.
    #[test]
    fn families_read_down_the_panel_in_tab_order() {
        let nodes = build(&[
            project("Cayda", None),
            project("Personal", None),
            project("Investing", Some("Personal")),
            project("Mumbai", None),
        ]);
        let a = activity_of(&[("Cayda", day(8.0)), ("Personal", day(1.0)), ("Investing", day(2.0)), ("Mumbai", day(5.0))]);
        let tabs = |n: &str| HashMap::from([("Cayda", 3), ("Investing", 1)]).get(n).copied();
        let live = HashMap::from([("Mumbai".to_string(), counts(0, 1, 0))]);
        assert_eq!(nodes.iter().find(|n| n.project.name == "Personal").unwrap().first_tab(&tabs), Some(1));
        let out = ordered(&nodes, &live, &a, NOW, &|n| n.first_tab(&tabs));
        assert_eq!(out.iter().map(|n| n.project.name.as_str()).collect::<Vec<_>>(), ["Personal", "Cayda", "Mumbai"]);
    }

    #[test]
    fn a_row_outside_the_list_stands_after_the_last_earlier_tab() {
        // 0 stands for a row with no tab.
        let rows = [1, 3, 6, 0];
        let tab = |n: &i64| (*n != 0).then_some(*n);
        assert_eq!(last_before(Some(4), &rows, tab), Some(&3));
        assert_eq!(last_before(Some(9), &rows, tab), Some(&6));
        assert_eq!(last_before(Some(1), &rows, tab), None);
        assert_eq!(last_before(None, &rows, tab), None);
    }

    // LiveSessionLine(_:now:) and lines (VaultTabView.swift)

    #[test]
    fn a_live_line_names_the_session_by_title_then_name_then_folder() {
        let base = AgentSession { id: "a".into(), cwd: "/Users/x/Projects/loupe".into(), ..Default::default() };
        let titled = AgentSession { title: Some("Fix the build".into()), name: "personal-8c".into(), ..base.clone() };
        assert_eq!(LiveSessionLine::of(&titled, 0.0).name, "Fix the build");
        let named = AgentSession { name: "personal-8c".into(), ..base.clone() };
        assert_eq!(LiveSessionLine::of(&named, 0.0).name, "personal-8c");
        let bare = LiveSessionLine::of(&base, 0.0);
        assert_eq!(bare.name, "loupe");
        assert_eq!(bare.cwd.as_deref(), Some("/Users/x/Projects/loupe"));
        assert_eq!(bare.machine, "MacBook");
        let imac = AgentSession { template: Some("imac".into()), ..base.clone() };
        assert_eq!((LiveSessionLine::of(&imac, 0.0).machine.as_str(), LiveSessionLine::of(&imac, 0.0).is_imac), ("iMac", true));
        let phone = AgentSession { remote_control_url: Some("https://example.invalid/s".into()), ..base.clone() };
        assert_eq!(LiveSessionLine::of(&phone, 0.0).machine, "phone");
        let tabbed = AgentSession { attached_tab: Some("3".into()), ..base };
        assert!(LiveSessionLine::of(&tabbed, 0.0).has_window);
    }

    #[test]
    fn live_lines_put_the_sessions_with_no_tab_last() {
        let untabbed = AgentSession { id: "u".into(), cwd: "/p".into(), ..Default::default() };
        let tabbed = AgentSession { id: "t".into(), cwd: "/p".into(), attached_tab: Some("1".into()), ..Default::default() };
        let lines = LiveSessionLine::lines(&[&untabbed, &tabbed], 0.0);
        assert_eq!(lines.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["t", "u"]);
        assert_eq!(lines[1].light, Light::NoTab);
    }

    // SessionMenuTests

    fn line(id: &str, name: &str, machine: &str, light: Light) -> LiveSessionLine {
        LiveSessionLine {
            id: id.into(),
            session_id: Some(id.into()),
            name: name.into(),
            machine: machine.into(),
            is_imac: machine == "iMac",
            light,
            has_window: false,
            cwd: None,
            tab_number: None,
        }
    }

    /// A project's lines follow the tab bar: tabbed sessions by their tab's
    /// number, then those with no tab in the order given.
    #[test]
    fn lines_follow_the_tab_bar() {
        let tabbed = |id: &str, n: i64| LiveSessionLine { tab_number: Some(n), ..line(id, id, "iMac", Light::Running) };
        let c = line("c", "C", "iMac", Light::NoTab);
        let out = LiveSessionLine::by_tab(&[tabbed("a", 3), c, tabbed("b", 1), tabbed("d", 2)]);
        assert_eq!(out.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["b", "d", "a", "c"]);
    }

    #[test]
    fn an_empty_roster_lists_nothing() {
        assert!(session_menu::entries(&[], &HashMap::new()).is_empty());
        let by: HashMap<String, Vec<LiveSessionLine>> = [("ai-med".to_string(), vec![])].into_iter().collect();
        assert!(session_menu::entries(&[], &by).is_empty());
    }

    #[test]
    fn one_entry_per_live_session() {
        let by: HashMap<String, Vec<LiveSessionLine>> = [
            ("raspberry-pi".to_string(), vec![line("a1", "Session menu reconcile", "iMac", Light::Running)]),
            ("ai-med".to_string(), vec![line("b2", "Draft results", "iMac", Light::Running)]),
        ]
        .into_iter()
        .collect();
        let e = session_menu::entries(&[], &by);
        assert_eq!(e.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["b2", "a1"]);
        assert_eq!(e.iter().map(|x| x.project.as_str()).collect::<Vec<_>>(), ["ai-med", "raspberry-pi"]);
        assert_eq!(e.iter().map(|x| x.folder.as_deref()).collect::<Vec<_>>(), [Some("ai-med"), Some("raspberry-pi")]);
        assert_eq!(e.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Draft results", "Session menu reconcile"]);
        assert_eq!(e.iter().map(|x| x.machine.as_str()).collect::<Vec<_>>(), ["iMac", "iMac"]);
    }

    #[test]
    fn general_first_then_projects_alphabetical() {
        let general = vec![line("g", "Phone question", "phone", Light::Running)];
        let by: HashMap<String, Vec<LiveSessionLine>> = [
            ("nemesis-tv".to_string(), vec![line("n", "Remote", "iMac", Light::Running)]),
            ("Genealogy".to_string(), vec![line("q", "Census", "iMac", Light::Running)]),
            ("ai-med".to_string(), vec![line("m", "Tables", "iMac", Light::Running)]),
        ]
        .into_iter()
        .collect();
        let e = session_menu::entries(&general, &by);
        assert_eq!(e.iter().map(|x| x.project.as_str()).collect::<Vec<_>>(), ["General", "ai-med", "Genealogy", "nemesis-tv"]);
        assert_eq!(e[0].folder, None);
        assert_eq!(e[0].machine, "phone");
    }

    #[test]
    fn sessions_of_one_project_keep_the_panel_order() {
        let by: HashMap<String, Vec<LiveSessionLine>> = [(
            "personal".to_string(),
            vec![line("x", "Planner", "MacBook", Light::Running), line("y", "Old run", "iMac", Light::NoTab)],
        )]
        .into_iter()
        .collect();
        let e = session_menu::entries(&[], &by);
        assert_eq!(e.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["x", "y"]);
        assert_eq!(e.iter().map(|x| x.project.as_str()).collect::<Vec<_>>(), ["personal", "personal"]);
        assert_eq!(e.iter().map(|x| x.machine.as_str()).collect::<Vec<_>>(), ["MacBook", "iMac"]);
        assert_eq!(e.iter().map(|x| x.no_tab).collect::<Vec<_>>(), [false, true]);
    }

    // Beyond the Swift tests: where the collation differs from code points.

    #[test]
    fn the_case_insensitive_order_is_the_collators_not_the_code_points() {
        use std::cmp::Ordering::*;
        // An accented letter sorts with its base letter, ahead of a later one.
        assert_eq!(case_insensitive_cmp("Été", "Ezra"), Less);
        // The accent counts only after the base letters: "ete" before "été".
        assert_eq!(case_insensitive_cmp("ete", "Été"), Less);
        // Punctuation in the collation's order, ahead of digits and letters.
        assert_eq!(case_insensitive_cmp(".notes", "(notes"), Less);
        assert_eq!(case_insensitive_cmp("_drafts", "1drafts"), Less);
        assert_eq!(case_insensitive_cmp("1drafts", "adrafts"), Less);
        // Case alone is no difference.
        assert_eq!(case_insensitive_cmp("Loupe", "loupe"), Equal);
    }

    #[test]
    fn menu_folders_that_differ_only_in_case_come_in_a_fixed_order() {
        let by: HashMap<String, Vec<LiveSessionLine>> = [
            ("ezra".to_string(), vec![line("z", "Z", "iMac", Light::Running)]),
            ("loupe".to_string(), vec![line("l", "L", "iMac", Light::Running)]),
            ("Été".to_string(), vec![line("e", "E", "iMac", Light::Running)]),
            ("Loupe".to_string(), vec![line("u", "U", "iMac", Light::Running)]),
        ]
        .into_iter()
        .collect();
        let e = session_menu::entries(&[], &by);
        assert_eq!(e.iter().map(|x| x.project.as_str()).collect::<Vec<_>>(), ["Été", "ezra", "Loupe", "loupe"]);
    }

    #[test]
    fn parent_candidates_equal_but_for_case_keep_the_scan_order() {
        // Swift's `sorted` is stable, so the scan order settles a tie.
        let out = parent_candidates(&[project("loupe", None), project("Été", None), project("Loupe", None)]);
        assert_eq!(out, ["Été", "loupe", "Loupe"]);
    }
}
