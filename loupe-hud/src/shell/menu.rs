//! The gem's context menu (LoupeHUDApp.swift, `presentContextMenu` and the
//! sections it adds): every item, its text, tooltip, key and state, built
//! from what the services report. `ui/shell.rs` turns the list into an
//! NSMenu and sends each click's [`Action`] back.
//!
//! Before the menu is built the shell starts the live roster
//! (`agents.start()`) and files it ([`open_session_entries`], Swift's
//! `primeLive` then `addSessionSection`), so the Open Sessions section files
//! every session by the same rules as the panel's tree.

use super::{character_count, character_prefix};
use crate::procs::classifier::{
    age_string, memory_string, ClassifiedWorker, ClaudeProcessReport, JobRecord, ProcRow, WorkerClass,
};
use crate::procs::menu_text;
use crate::sessions::agent::AgentSession;
use crate::system::hotkeys::Shortcut;
use crate::system::menu_bar_hiding::REVEAL_FOR;
use crate::vault::service::VaultProjectService;
use crate::vault::tree::{session_menu, LiveSessionLine, SessionMenuEntry};
use std::collections::HashMap;

/// The one shortcut that works in every app, kept where Ben looks (Ben,
/// 2026-12-26: "I totally forgot that I could do global").
pub const TALK_ANYWHERE: &str = "Talk to Claude anywhere: hold right ⌥ with right ⌘";

/// What a click on an item does. The index is into the list the menu was
/// built from (the item's `tag` in Swift).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewClaudeSession,
    OpenListedSession(usize),
    AttachBackgroundJob(usize),
    CloseOrphan(usize),
    ToggleScreenCover,
    ToggleMenuBarHiding,
}

/// `twoLine(top, bottom, dim:)`: the top line in the menu font, in the label
/// color or, dimmed, the secondary one; the bottom, when not empty, on a
/// second line in the small menu font and the secondary color, clipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwoLine {
    pub top: String,
    /// Already clipped; empty for none.
    pub bottom: String,
    pub dim: bool,
}

impl TwoLine {
    pub fn new(top: &str, bottom: &str, dim: bool) -> Self {
        Self { top: top.to_string(), bottom: clip(bottom), dim }
    }
}

/// Past 90 characters (grapheme clusters, as Swift counts), the first 89
/// and an ellipsis.
pub fn clip(bottom: &str) -> String {
    if character_count(bottom) > 90 {
        character_prefix(bottom, 89) + "…"
    } else {
        bottom.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// `NSMenuItem.title`; what shows unless `two_line` is set.
    pub title: String,
    pub two_line: Option<TwoLine>,
    /// The key equivalent; empty for none.
    pub key: &'static str,
    pub enabled: bool,
    /// A check mark.
    pub on: bool,
    pub tooltip: Option<String>,
    pub action: Option<Action>,
}

impl Item {
    fn plain(title: &str, key: &'static str, action: Action) -> Self {
        Self { title: title.to_string(), two_line: None, key, enabled: true, on: false, tooltip: None, action: Some(action) }
    }
    /// A disabled title: section headers and the footer.
    fn header(title: &str) -> Self {
        Self { title: title.to_string(), two_line: None, key: "", enabled: false, on: false, tooltip: None, action: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Separator,
    Item(Item),
}

/// What "Hide Other Menu Bar Items" reads of `MenuBarHiding`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hiding {
    pub is_available: bool,
    pub is_on: bool,
    /// `isRemembered`, the stored choice a launch restores (on unless Ben
    /// turned it off): what the chevron reads, where the menu item reads
    /// `isOn`.
    pub is_remembered: bool,
    pub is_revealed: bool,
    /// The refusal's `localizedDescription`.
    pub last_error: Option<String>,
}

pub struct Inputs<'a> {
    pub sessions: &'a [SessionMenuEntry],
    pub report: &'a ClaudeProcessReport,
    pub now: f64,
    pub is_covered: bool,
    pub hiding: &'a Hiding,
}

/// The whole menu, top to bottom.
pub fn build(i: &Inputs) -> Vec<Entry> {
    let mut m = vec![
        Entry::Item(Item::plain("New Claude Session", "n", Action::NewClaudeSession)),
        Entry::Item(Item::header(TALK_ANYWHERE)),
    ];
    open_sessions(&mut m, i.sessions);
    process_sections(&mut m, i.report, i.now);
    m.push(Entry::Separator);
    m.push(Entry::Item(Item::plain(
        if i.is_covered { "Uncover Screen" } else { "Cover Screen" },
        "c",
        Action::ToggleScreenCover,
    )));
    m.push(Entry::Item(menu_bar_hiding_item(i.hiding)));
    m.push(Entry::Separator);
    m.push(Entry::Item(Item::header(&menu_text::footer(i.report))));
    m
}

fn open_sessions(m: &mut Vec<Entry>, sessions: &[SessionMenuEntry]) {
    if sessions.is_empty() {
        return;
    }
    m.push(Entry::Separator);
    m.push(Entry::Item(Item::header("Open Sessions")));
    for (i, e) in sessions.iter().enumerate() {
        m.push(Entry::Item(Item {
            title: e.project.clone(),
            two_line: Some(TwoLine::new(&e.project, &format!("{} · {}", e.name, e.machine), e.no_tab)),
            key: "",
            enabled: true,
            on: false,
            tooltip: None,
            action: Some(Action::OpenListedSession(i)),
        }));
    }
}

fn process_sections(m: &mut Vec<Entry>, report: &ClaudeProcessReport, now: f64) {
    let jobs = report.background_jobs();
    if !jobs.is_empty() || !report.recently_ended.is_empty() {
        m.push(Entry::Separator);
        m.push(Entry::Item(Item::header("Background Jobs")));
        for (i, w) in jobs.iter().enumerate() {
            let l = menu_text::background_job(w, now);
            let name = w.job.as_ref().map_or_else(|| w.project(), |j| j.name.clone());
            m.push(Entry::Item(Item {
                title: w.project(),
                two_line: Some(TwoLine::new(&l.top, &l.bottom, false)),
                key: "",
                enabled: true,
                on: false,
                tooltip: Some(format!(
                    "{name}\nclaude attach {}\nClick to open it in a tab of its project's window; closing the tab only detaches.",
                    w.short.as_deref().unwrap_or("")
                )),
                action: Some(Action::AttachBackgroundJob(i)),
            }));
        }
        for j in &report.recently_ended {
            let l = menu_text::ended(j, now);
            m.push(Entry::Item(Item {
                title: l.top.clone(),
                two_line: Some(TwoLine::new(&l.top, &l.bottom, true)),
                key: "",
                enabled: false,
                on: false,
                tooltip: Some(format!("{}\nNo worker is running. Resume with: claude attach {}", j.name, j.short)),
                action: None,
            }));
        }
    }
    let orphans = report.orphans();
    if !orphans.is_empty() {
        m.push(Entry::Separator);
        m.push(Entry::Item(Item::header(&format!("Orphans ({})", orphans.len()))));
        for (i, w) in orphans.iter().enumerate() {
            let l = menu_text::orphan(w);
            m.push(Entry::Item(Item {
                title: w.project(),
                two_line: Some(TwoLine::new(&l.top, &l.bottom, false)),
                key: "",
                enabled: true,
                on: false,
                tooltip: Some(format!("pid {}{}\nClick to close (asks first).", w.root_pid, session_suffix(w))),
                action: Some(Action::CloseOrphan(i)),
            }));
        }
    }
}

/// `w.short.map { ", session \($0)" } ?? ""`.
fn session_suffix(w: &ClassifiedWorker) -> String {
    w.short.as_ref().map_or_else(String::new, |s| format!(", session {s}"))
}

/// Checked while hiding or revealed; disabled where the allow-list is
/// missing (before macOS 27).
pub fn menu_bar_hiding_item(h: &Hiding) -> Item {
    let mut item = Item::plain("Hide Other Menu Bar Items", "", Action::ToggleMenuBarHiding);
    item.on = h.is_on || h.is_revealed;
    if !h.is_available {
        item.action = None;
        item.enabled = false;
        item.tooltip = Some("Needs macOS 27's menu bar allow-list, which this macOS does not have.".into());
    } else if let (Some(error), false) = (&h.last_error, h.is_on) {
        item.tooltip = Some(format!("macOS refused the last request: {error}"));
    } else {
        item.tooltip = Some(format!(
            "Shows only the HUD's, Tot's and the system's items; the order you set with Cmd-drag is kept. The chevron or {} shows the rest for {} seconds. While on, the clock does not open Notification Center.",
            Shortcut::MENU_BAR_ITEMS_SYMBOLS,
            REVEAL_FOR as i64
        ));
    }
    item
}

/// The Open Sessions lines (`showContextMenu`'s `primeLive`, then
/// `addSessionSection`): the live roster filed against the vault's
/// projects, General first, then each project with a running session. Swift
/// primes with no lost tree rows and no history, only the roster and the
/// transcript cwd tallies; so does this.
pub fn open_session_entries(
    projects: &mut VaultProjectService,
    agents: &[AgentSession],
    cwd_counts: HashMap<String, HashMap<String, i64>>,
    home: &str,
    now: f64,
) -> Vec<SessionMenuEntry> {
    projects.prime_live(agents, &[], Vec::new(), cwd_counts, home);
    session_entries(projects, agents, now)
}

/// The Open Sessions lines from a service already primed (the panel primes
/// with `VaultProjectService::prime_live_shared`, unlocked across git).
pub fn session_entries(projects: &VaultProjectService, agents: &[AgentSession], now: f64) -> Vec<SessionMenuEntry> {
    let general = LiveSessionLine::lines(&projects.general_sessions(agents), now);
    let by_folder: HashMap<String, Vec<LiveSessionLine>> = projects
        .live_sessions_by_folder(agents)
        .into_iter()
        .map(|(folder, sessions)| (folder, LiveSessionLine::lines(&sessions, now)))
        .collect();
    session_menu::entries(&general, &by_folder)
}

/// What a click on an Open Sessions line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionClick {
    /// The tag is out of range: nothing.
    Ignore,
    /// The session is gone from the roster.
    Beep,
    /// Open this session (an index into `agents`); beep if it fails.
    Open(usize),
}

pub fn listed_session_click(entries: &[SessionMenuEntry], tag: usize, agents: &[AgentSession]) -> SessionClick {
    let Some(e) = entries.get(tag) else { return SessionClick::Ignore };
    match agents.iter().position(|a| a.id == e.id) {
        Some(i) => SessionClick::Open(i),
        None => SessionClick::Beep,
    }
}

/// A Background Jobs line opens the job by its short id; one without an id
/// (or a stale tag) does nothing.
pub fn background_job_click<'a>(jobs: &[&'a ClassifiedWorker], tag: usize) -> Option<&'a str> {
    jobs.get(tag).and_then(|w| w.short.as_deref())
}

/// The confirmation every orphan close asks first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrphanAlert {
    pub message: String,
    pub informative: String,
    /// The first button closes it.
    pub buttons: [&'static str; 2],
}

/// None when the worker is not an orphan (Swift's `guard case .orphan`).
pub fn orphan_alert(w: &ClassifiedWorker) -> Option<OrphanAlert> {
    let WorkerClass::Orphan(reason) = &w.cls else { return None };
    let how = match &w.short {
        Some(s) => format!("Runs `claude stop {s}`, then SIGTERM to anything still running and SIGKILL after 5 s."),
        None => "Sends SIGTERM, then SIGKILL after 5 s.".to_string(),
    };
    Some(OrphanAlert {
        message: format!("Close {}?", w.project()),
        informative: format!(
            "{reason}. Running {}, {} across {} processes (pid {}{}).\n{}\n\n{how} Make sure this is not a job you still want: a long-running monitor can look idle.",
            age_string(w.age),
            memory_string(w.rss_kb),
            w.kill_list.len(),
            w.root_pid,
            session_suffix(w),
            w.cwd.as_deref().unwrap_or("")
        ),
        buttons: ["Close", "Cancel"],
    })
}

/// What `--selftest` builds the menu from, so every section is made and
/// described: two Open Sessions lines (General and a project, one with no
/// tab), a background job, a job that ended badly, and an orphan. Made-up
/// values only; `now` is the time they are aged against.
pub fn selftest_sample(now: f64) -> (ClaudeProcessReport, Vec<SessionMenuEntry>) {
    let job = |short: &str, name: &str, state: &str| JobRecord {
        short: short.into(),
        name: name.into(),
        state: state.into(),
        detail: String::new(),
        tempo: None,
        cwd: Some("/Users/example/Projects/sample".into()),
        created_at: Some(now - 3600.0),
        updated_at: Some(now - 60.0),
        transcript_path: None,
        transcript_mtime: Some(now - 60.0),
    };
    let row = |pid: i64| ProcRow { pid, ppid: 1, rss_kb: 200_000, elapsed: 3600.0, tty: "??".into(), command: "claude".into() };
    let worker = |pid: i64, short: &str, cls: WorkerClass, j: Option<JobRecord>| ClassifiedWorker {
        root_pid: pid,
        worker_pid: Some(pid),
        short: Some(short.into()),
        cls,
        cwd: Some("/Users/example/Projects/sample".into()),
        age: 3600.0,
        rss_kb: 200_000,
        job: j,
        kill_list: vec![row(pid)],
    };
    let report = ClaudeProcessReport {
        workers: vec![
            worker(101, "ab12", WorkerClass::BackgroundJob, Some(job("ab12", "Nightly sweep", "working"))),
            worker(202, "cd34", WorkerClass::Orphan("No client and no recent transcript".into()), None),
        ],
        recently_ended: vec![job("ef56", "Draft summary", "crashed")],
        total_rss_kb: 400_000,
        process_count: 2,
        scanned_at: now,
    };
    let entry = |id: &str, folder: Option<&str>, project: &str, no_tab: bool| SessionMenuEntry {
        id: id.into(),
        folder: folder.map(str::to_string),
        project: project.into(),
        name: "Sample session".into(),
        machine: "MacBook".into(),
        no_tab,
    };
    let sessions = vec![
        entry("s1", None, session_menu::GENERAL_TITLE, false),
        entry("s2", Some("Sample"), "Sample", true),
    ];
    (report, sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::classifier::tests::{Classify, NOW};
    use crate::sessions::test_support::TempDir;
    use std::sync::Arc;

    fn live(id: &str, cwd: &str, state: &str) -> AgentSession {
        AgentSession {
            id: id.into(),
            name: id.into(),
            cwd: cwd.into(),
            raw_state: state.into(),
            is_alive: true,
            attached_tab: Some("1".into()),
            ..Default::default()
        }
    }

    /// The selftest's menu has every section, not only the fixed items.
    #[test]
    fn the_selftest_sample_fills_every_section() {
        let (report, sessions) = selftest_sample(NOW);
        let m = build(&Inputs { sessions: &sessions, report: &report, now: NOW, is_covered: false, hiding: &Hiding::default() });
        let t = titles(&m);
        for header in ["Open Sessions", "Background Jobs", "Orphans (1)"] {
            assert!(t.contains(&header.to_string()), "{header} in {t:?}");
        }
        assert_eq!(report.recently_ended.len(), 1);
        assert!(items(&m).iter().any(|i| !i.enabled && i.two_line.as_ref().is_some_and(|l| l.dim)));
    }

    /// The finding this answers: the menu had passed no sessions at all.
    /// Filed against a vault with one project, a session in its folder lists
    /// under it, one elsewhere under General (first), and sessions outside the
    /// three badged states, or the box session, do not list.
    #[test]
    fn open_sessions_lists_the_live_roster_filed_by_project() {
        let t = TempDir::new("menu-open-sessions");
        let dir = t.path().join("Loupe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Tasks.md"),
            "---\nproject: Loupe\nstatus: active\ncwds:\n  - /work/loupe\n---\n\n## Active\n",
        )
        .unwrap();
        let mut projects = VaultProjectService::new(Arc::new(|_: &str| None));
        projects.start(Some(t.path().to_path_buf()));
        let boxed = AgentSession {
            template: Some("mac-gate".into()),
            gate_tmux: Some(crate::terminal::ASK_TMUX_SESSION.into()),
            ..live("box", "/elsewhere", "idle")
        };
        let agents = [
            live("in", "/work/loupe", "working"),
            live("out", "/elsewhere", "idle"),
            live("done", "/work/loupe", "stopped"),
            boxed,
        ];
        let e = open_session_entries(&mut projects, &agents, HashMap::new(), "/home/x", NOW);
        let rows: Vec<(&str, &str)> = e.iter().map(|e| (e.project.as_str(), e.id.as_str())).collect();
        assert_eq!(rows, [("General", "out"), ("Loupe", "in")]);
        assert_eq!(e[1].folder.as_deref(), Some("Loupe"));
        let m = build(&Inputs {
            sessions: &e,
            report: &Classify::default().run(),
            now: NOW,
            is_covered: false,
            hiding: &Hiding::default(),
        });
        assert!(titles(&m).contains(&"Open Sessions".to_string()), "{:?}", titles(&m));
        assert_eq!(listed_session_click(&e, 1, &agents), SessionClick::Open(0));
    }

    fn items(m: &[Entry]) -> Vec<&Item> {
        m.iter()
            .filter_map(|e| match e {
                Entry::Item(i) => Some(i),
                Entry::Separator => None,
            })
            .collect()
    }

    fn titles(m: &[Entry]) -> Vec<String> {
        m.iter()
            .map(|e| match e {
                Entry::Separator => "---".to_string(),
                Entry::Item(i) => i.title.clone(),
            })
            .collect()
    }

    fn entry(id: &str, project: &str, no_tab: bool) -> SessionMenuEntry {
        SessionMenuEntry {
            id: id.into(),
            folder: None,
            project: project.into(),
            name: "fix the build".into(),
            machine: "iMac".into(),
            no_tab,
        }
    }

    #[test]
    fn the_menu_reads_top_to_bottom_as_in_swift() {
        let report = Classify::default().run();
        let hiding = Hiding { is_available: true, ..Default::default() };
        let sessions = [entry("a", "General", false), entry("b", "loupe", true)];
        let m = build(&Inputs { sessions: &sessions, report: &report, now: NOW, is_covered: false, hiding: &hiding });
        assert_eq!(
            titles(&m),
            [
                "New Claude Session",
                "Talk to Claude anywhere: hold right ⌥ with right ⌘",
                "---",
                "Open Sessions",
                "General",
                "loupe",
                "---",
                "Background Jobs",
                "usopen-bot",
                "---",
                "Cover Screen",
                "Hide Other Menu Bar Items",
                "---",
                "Claude Code: 1.0 GB in 11 processes · 1 attached, 1 background, 1 warm spare",
            ]
        );
        let it = items(&m);
        assert_eq!((it[0].key, it[0].action), ("n", Some(Action::NewClaudeSession)));
        assert!(!it[1].enabled && it[1].action.is_none(), "the hold's line is only read");
        assert!(!it[2].enabled && it[2].action.is_none());
        assert_eq!(it[3].two_line, Some(TwoLine::new("General", "fix the build · iMac", false)));
        assert_eq!(it[4].two_line.as_ref().unwrap().dim, true);
        assert_eq!(it[4].action, Some(Action::OpenListedSession(1)));
        let job = it[6];
        assert_eq!(job.action, Some(Action::AttachBackgroundJob(0)));
        assert!(job.tooltip.as_ref().unwrap().ends_with(
            "\nClick to open it in a tab of its project's window; closing the tab only detaches."
        ));
        assert_eq!(it[7].key, "c");
        let footer = it.last().unwrap();
        assert!(!footer.enabled && footer.action.is_none());
    }

    #[test]
    fn empty_sections_are_left_out_and_the_cover_item_says_uncover_while_covered() {
        let mut report = Classify::default().run();
        report.workers.clear();
        let hiding = Hiding::default();
        let m = build(&Inputs { sessions: &[], report: &report, now: NOW, is_covered: true, hiding: &hiding });
        let t = titles(&m);
        assert_eq!(&t[..5], ["New Claude Session", TALK_ANYWHERE, "---", "Uncover Screen", "Hide Other Menu Bar Items"]);
        assert_eq!(super::super::status_items::GEM_TOOLTIP, format!("LoupeHUD\n{TALK_ANYWHERE}"));
        assert!(!t.iter().any(|s| s == "Open Sessions" || s == "Background Jobs" || s.starts_with("Orphans")));
    }

    #[test]
    fn a_recently_ended_job_is_listed_dim_and_disabled_with_its_resume_line() {
        let mut report = Classify::default().run();
        report.workers.clear();
        report.recently_ended = vec![JobRecord {
            short: "b7".into(),
            name: "nightly sweep".into(),
            state: "failed".into(),
            detail: "exit 1".into(),
            tempo: None,
            cwd: Some("/Users/u/Projects/sweep".into()),
            created_at: None,
            updated_at: Some(NOW - 600.0),
            transcript_path: None,
            transcript_mtime: None,
        }];
        let hiding = Hiding::default();
        let m = build(&Inputs { sessions: &[], report: &report, now: NOW, is_covered: false, hiding: &hiding });
        let it = items(&m);
        let ended = it.iter().find(|i| i.tooltip.as_deref().is_some_and(|t| t.starts_with("nightly sweep"))).unwrap();
        assert!(!ended.enabled && ended.action.is_none());
        assert!(ended.two_line.as_ref().unwrap().dim);
        assert_eq!(ended.tooltip.as_deref(), Some("nightly sweep\nNo worker is running. Resume with: claude attach b7"));
        assert_eq!(ended.title, menu_text::ended(&report.recently_ended[0], NOW).top);
    }

    #[test]
    fn an_orphan_asks_before_it_is_closed() {
        let mut report = Classify::default().run();
        let mut w = report.workers[0].clone();
        w.cls = WorkerClass::Orphan("terminal gone".into());
        w.cwd = Some("/Users/u/Projects/x".into());
        w.age = 90.0;
        w.rss_kb = 2048;
        w.short = Some("a1".into());
        report.workers = vec![w.clone()];
        let hiding = Hiding::default();
        let m = build(&Inputs { sessions: &[], report: &report, now: NOW, is_covered: false, hiding: &hiding });
        let t = titles(&m);
        assert!(t.contains(&"Orphans (1)".to_string()));
        let it = items(&m);
        let o = it.iter().find(|i| i.action == Some(Action::CloseOrphan(0))).unwrap();
        assert_eq!(o.tooltip.as_deref(), Some(format!("pid {}, session a1\nClick to close (asks first).", w.root_pid).as_str()));

        let a = orphan_alert(&w).unwrap();
        assert_eq!(a.message, "Close x?");
        assert_eq!(
            a.informative,
            format!(
                "terminal gone. Running 1m, 2 MB across {} processes (pid {}, session a1).\n/Users/u/Projects/x\n\nRuns `claude stop a1`, then SIGTERM to anything still running and SIGKILL after 5 s. Make sure this is not a job you still want: a long-running monitor can look idle.",
                w.kill_list.len(),
                w.root_pid
            )
        );
        assert_eq!(a.buttons, ["Close", "Cancel"]);

        w.short = None;
        w.cwd = None;
        let a = orphan_alert(&w).unwrap();
        assert!(a.informative.contains(&format!("(pid {}).\n\n\nSends SIGTERM, then SIGKILL after 5 s. Make sure", w.root_pid)));

        w.cls = WorkerClass::BackgroundJob;
        assert_eq!(orphan_alert(&w), None);
    }

    #[test]
    fn the_hiding_item_explains_itself_in_each_state() {
        let off = menu_bar_hiding_item(&Hiding::default());
        assert!(!off.enabled && off.action.is_none() && !off.on);
        assert_eq!(off.tooltip.as_deref(), Some("Needs macOS 27's menu bar allow-list, which this macOS does not have."));

        let refused = menu_bar_hiding_item(&Hiding { is_available: true, last_error: Some("denied".into()), ..Default::default() });
        assert!(refused.enabled);
        assert_eq!(refused.tooltip.as_deref(), Some("macOS refused the last request: denied"));

        // On, an old error is not shown.
        let on = menu_bar_hiding_item(&Hiding { is_available: true, is_on: true, last_error: Some("denied".into()), ..Default::default() });
        assert!(on.on);
        assert_eq!(
            on.tooltip.as_deref(),
            Some("Shows only the HUD's, Tot's and the system's items; the order you set with Cmd-drag is kept. The chevron or ⌃⌥⌘B shows the rest for 10 seconds. While on, the clock does not open Notification Center.")
        );
        assert!(menu_bar_hiding_item(&Hiding { is_available: true, is_revealed: true, ..Default::default() }).on);
    }

    #[test]
    fn a_long_second_line_is_clipped_to_89_characters_and_an_ellipsis() {
        let ninety = "é".repeat(90);
        assert_eq!(clip(&ninety), ninety);
        let long = "e\u{301}".repeat(91);
        let clipped = clip(&long);
        assert_eq!(character_count(&clipped), 90);
        assert!(clipped.ends_with("e\u{301}…"));
        assert_eq!(TwoLine::new("top", "", false).bottom, "");
    }

    #[test]
    fn clicks_resolve_against_the_lists_the_menu_was_built_from() {
        let sessions = [entry("a", "General", false), entry("gone", "x", false)];
        let mut agent = AgentSession::default();
        agent.id = "a".into();
        let agents = [agent];
        assert_eq!(listed_session_click(&sessions, 0, &agents), SessionClick::Open(0));
        assert_eq!(listed_session_click(&sessions, 1, &agents), SessionClick::Beep);
        assert_eq!(listed_session_click(&sessions, 5, &agents), SessionClick::Ignore);

        let report = Classify::default().run();
        let jobs = report.background_jobs();
        assert_eq!(background_job_click(&jobs, 0), jobs[0].short.as_deref());
        assert_eq!(background_job_click(&jobs, 9), None);
    }
}
