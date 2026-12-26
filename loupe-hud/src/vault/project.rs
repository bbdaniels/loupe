//! `VaultProject`, its scan, `VaultWatch` and `DailyNote`
//! (VaultProjectTree.swift): one project per top-level vault folder with a
//! `Tasks.md`, described by that file's frontmatter.

use super::active_tasks::{self, NextDue};
use super::frontmatter::Frontmatter;
use super::resolver::{self, Claims};
use super::{ascii_digits, civil, midnight, Zone, MONTHS, WEEKDAYS};
use crate::procs::gate::SessionHost;
use crate::sessions::agent::DISTANT_PAST;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A vault project. Swift's identity is the folder URL; this compares every
/// field, as Swift's synthesized `Hashable` does.
#[derive(Clone, Debug, PartialEq)]
pub struct VaultProject {
    pub folder: PathBuf,
    /// The folder's basename.
    pub name: String,
    /// The raw frontmatter value (active, wrapping-up, ...).
    pub status: String,
    /// The frontmatter `updated:` day, midnight UTC.
    pub updated: Option<f64>,
    /// Frontmatter `cwds:`; the first absolute non-glob is the launch dir.
    pub cwds: Vec<String>,
    /// Frontmatter `manuscript:`, the declared paper dir.
    pub manuscript: Option<String>,
    /// Frontmatter `parent:` as declared; only `ProjectTree::build`
    /// interprets it.
    pub parent: Option<String>,
    /// The soonest-due open task in `## Active`.
    pub next_due: Option<NextDue>,
    /// Each open task's raw title in `## Active`, in file order.
    pub open_tasks: Vec<String>,
    /// What the project claims for session filing.
    pub claims: Claims,
}

impl VaultProject {
    /// The tests' memberwise initializer: what is not given is empty.
    pub fn new(folder: impl Into<PathBuf>, name: &str, status: &str, parent: Option<&str>) -> Self {
        VaultProject {
            folder: folder.into(),
            name: name.into(),
            status: status.into(),
            updated: None,
            cwds: vec![],
            manuscript: None,
            parent: parent.map(str::to_string),
            next_due: None,
            open_tasks: vec![],
            claims: Claims::default(),
        }
    }

    /// Where the project's sessions start (`launch_cwd` on this machine).
    pub fn primary_cwd(&self) -> Option<String> {
        launch_cwd(&self.cwds, &|p| Path::new(p).exists(), &crate::procs::home_dir())
    }

    /// The declared `manuscript:` directory when absolute; never guessed.
    pub fn manuscript_dir(&self) -> Option<&str> {
        self.manuscript.as_deref().filter(|m| m.starts_with('/'))
    }

    pub fn is_active(&self) -> bool {
        self.status == "active" || self.status == "wrapping-up"
    }

    /// Its soonest open task is due before today.
    pub fn is_overdue(&self, now: f64) -> bool {
        self.next_due.as_ref().is_some_and(|d| active_tasks::is_overdue(d.date, now))
    }

    /// One project from its folder; nil when the folder has no readable
    /// `Tasks.md`.
    pub fn parse_folder(folder: &Path) -> Option<Self> {
        let content = Self::read_tasks(&folder.to_string_lossy())?;
        Some(Self::parse(folder, &content))
    }

    pub fn parse(folder: &Path, content: &str) -> Self {
        let fm = Frontmatter::new(content);
        let updated_raw = fm.scalar("updated").unwrap_or_default();
        let tasks = active_tasks::parse(content);
        VaultProject {
            folder: folder.to_path_buf(),
            name: last_path_component(folder),
            status: fm.scalar("status").unwrap_or_else(|| "unknown".into()),
            updated: parse_day(&updated_raw),
            cwds: fm.list("cwds"),
            manuscript: fm.scalar("manuscript"),
            parent: fm.scalar("parent"),
            next_due: active_tasks::next_due(&tasks),
            open_tasks: active_tasks::open_items(&tasks).into_iter().map(|i| i.raw_title).collect(),
            claims: resolver::claims(content),
        }
    }

    /// The one read of a project's `Tasks.md`, shared by the scan and the
    /// resolver. Invalid UTF-8 is replaced, not fatal.
    pub fn read_tasks(folder_path: &str) -> Option<String> {
        let data = std::fs::read(format!("{folder_path}/Tasks.md")).ok()?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    /// The full filesystem scan: one `parse_folder` per non-hidden folder,
    /// sorted. A symlink to a folder is skipped: the scan reads the
    /// `isDirectory` resource value, which does not follow it, while
    /// `resolver::resolve_folder` (`fileExists`) follows it. Swift's order
    /// among folders is the directory's, undefined; they are read by name
    /// here so a run is repeatable.
    pub fn scan(vault: &Path) -> Vec<VaultProject> {
        let Ok(entries) = std::fs::read_dir(vault) else { return sorted(vec![]) };
        let mut folders: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .filter(|(n, _)| !n.starts_with('.'))
            .collect();
        folders.sort();
        sorted(folders.iter().filter_map(|(_, p)| Self::parse_folder(p)).collect())
    }
}

/// `URL.lastPathComponent`.
fn last_path_component(p: &Path) -> String {
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => p.to_string_lossy().into_owned(),
    }
}

/// `updated:` as `ISO8601DateFormatter` with `.withFullDate`, then a
/// `yyyy-MM-dd` `DateFormatter`, both at UTC midnight. Both are read here as
/// exactly four, two and two ASCII digits naming a real day; Foundation's
/// formatters may accept a little more (a one-digit month), which is not
/// reproduced.
pub fn parse_day(raw: &str) -> Option<f64> {
    let b = raw.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    midnight(ascii_digits(raw, 0, 4)?, ascii_digits(raw, 5, 2)?, ascii_digits(raw, 8, 2)?, Zone::Utc)
}

/// The first absolute non-glob `cwds:` entry that exists here, an iMac path
/// under `~/Projects` read as this Mac's (`SessionHost::mac_path`), or with
/// none existing the first such entry.
pub fn launch_cwd(cwds: &[String], exists: &dyn Fn(&str) -> bool, home: &str) -> Option<String> {
    let plain: Vec<String> = cwds
        .iter()
        .filter(|c| c.starts_with('/') && !c.contains('*'))
        .map(|c| SessionHost::IMac.mac_path(c, home))
        .collect();
    plain.iter().find(|p| exists(p)).or(plain.first()).cloned()
}

/// Active and wrapping-up first, each part by `updated` newest first (none
/// is the distant past). Swift's sort is not stable; this one is.
pub fn sorted(mut projects: Vec<VaultProject>) -> Vec<VaultProject> {
    projects.sort_by(|a, b| {
        if a.is_active() != b.is_active() {
            return if a.is_active() { Ordering::Less } else { Ordering::Greater };
        }
        let l = a.updated.unwrap_or(DISTANT_PAST);
        let r = b.updated.unwrap_or(DISTANT_PAST);
        r.partial_cmp(&l).unwrap_or(Ordering::Equal)
    });
    projects
}

/// Folder name to claims: everything the resolver and the filing read from
/// the vault. When it differs between two scans, every cached filing may be
/// wrong. A repeated name keeps the first.
pub fn filing_claims(projects: &[VaultProject]) -> HashMap<String, Claims> {
    let mut out = HashMap::new();
    for p in projects {
        out.entry(p.name.clone()).or_insert_with(|| p.claims.clone());
    }
    out
}

/// Which FSEvents batches change the project list (`VaultWatch`). The
/// FSEvents stream itself and the 60 second fallback timer are the panel's.
pub mod watch {
    /// MustScanSubDirs, UserDropped, KernelDropped, RootChanged.
    pub const LOST_TRACK: u32 = 0x01 | 0x02 | 0x04 | 0x20;
    /// kFSEventStreamEventFlagItemIsDir.
    pub const ITEM_IS_DIR: u32 = 0x20000;

    /// `URL.path` of a file URL made from `path`: every trailing slash
    /// dropped, the root "/" kept. The vault is a URL in Swift, so this is
    /// the string its watch hands FSEvents and `realpath`.
    pub fn url_path(path: &str) -> &str {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() && path.starts_with('/') {
            "/"
        } else {
            trimmed
        }
    }

    /// The root batches are compared against (`watchedRoot`):
    /// `realpath(vault.path)`, since FSEvents reports real paths, or
    /// `vault.path` itself when it does not resolve.
    pub fn watched_root(vault: &str, realpath: impl FnOnce(&str) -> Option<String>) -> String {
        let path = url_path(vault);
        realpath(path).unwrap_or_else(|| path.to_string())
    }

    /// `vault` is the watched root as FSEvents reports it. `flags[i]` is the
    /// event of `paths[i]`; a path with no flag counts as a folder.
    pub fn needs_rescan(paths: &[String], flags: &[u32], vault: &str) -> bool {
        if flags.iter().any(|f| f & LOST_TRACK != 0) {
            return true;
        }
        let root = vault.strip_suffix('/').unwrap_or(vault);
        let prefix = format!("{root}/");
        paths.iter().enumerate().any(|(i, path)| {
            let Some(rest) = path.strip_prefix(&prefix) else { return false };
            let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
            let Some(top) = parts.first() else { return false };
            if top.starts_with('.') {
                return false;
            }
            if parts.len() == 1 {
                return flags.get(i).copied().unwrap_or(ITEM_IS_DIR) & ITEM_IS_DIR != 0;
            }
            parts.len() == 2 && parts[1] == "Tasks.md"
        })
    }
}

/// The generated daily note: each project's open tasks, from the scan.
pub mod daily_note {
    use super::*;

    /// Folders that are not projects, never listed.
    pub const SKIP_FOLDERS: [&str; 5] = ["Templates", "Daily Notes", "Attachments", "Assets", "Archive"];
    /// At most this many tasks per project.
    pub const PER_PROJECT: usize = 8;

    /// The heading is `EEEE, MMMM d, yyyy` in en_US_POSIX, in `zone`.
    pub fn content(date: f64, projects: &[VaultProject], zone: Zone) -> String {
        let c = civil(date, zone);
        let mut out = format!("# {}, {} {}, {:04}\n\n", WEEKDAYS[c.weekday], MONTHS[(c.month - 1) as usize], c.day, c.year);
        let mut listed: Vec<&VaultProject> =
            projects.iter().filter(|p| !SKIP_FOLDERS.contains(&p.name.as_str()) && !p.open_tasks.is_empty()).collect();
        listed.sort_by(|a, b| crate::procs::swift_string_cmp(&a.name, &b.name));
        if listed.is_empty() {
            out.push_str("- [ ] \n");
        } else {
            out.push_str("## Open Items\n\n");
            for p in listed {
                out.push_str(&format!("### {}\n", p.name));
                for t in p.open_tasks.iter().take(PER_PROJECT) {
                    out.push_str(&format!("- [ ] {t}\n"));
                }
                out.push('\n');
            }
        }
        out + "## Notes\n\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn folder(name: &str) -> PathBuf {
        PathBuf::from(format!("/vault/{name}"))
    }

    #[test]
    fn project_fields_accept_every_list_form() {
        let inline = VaultProject::parse(&folder("P"), "---\ncwds: /Users/u/p\n---\n");
        assert_eq!(inline.primary_cwd().as_deref(), Some("/Users/u/p"));
        let bracket = VaultProject::parse(&folder("P"), "---\ncwds: [/Users/u/glob/*, /Users/u/q]\n---\n");
        assert_eq!(bracket.cwds, vec!["/Users/u/glob/*", "/Users/u/q"]);
        assert_eq!(bracket.primary_cwd().as_deref(), Some("/Users/u/q"));
    }

    #[test]
    fn the_parent_is_read_from_tasks_frontmatter() {
        let f = folder("Raspberry Pi");
        let child = VaultProject::parse(
            &f,
            "---\nproject: Raspberry Pi\nstatus: active\nupdated: 2026-10-07\nparent: Personal\ncwds:\n  - /Users/u/Projects/raspberry-pi\n---\n\n# Raspberry Pi Tasks",
        );
        assert_eq!(child.parent.as_deref(), Some("Personal"));
        assert_eq!(child.cwds, vec!["/Users/u/Projects/raspberry-pi"]);
        assert_eq!(child.name, "Raspberry Pi");
        assert_eq!(child.updated, midnight(2026, 10, 7, Zone::Utc));
        assert_eq!(VaultProject::parse(&f, "---\nstatus: active\n---\n").parent, None);
        assert_eq!(VaultProject::parse(&f, "---\nparent:\nstatus: active\n---\n").parent, None);
    }

    #[test]
    fn a_new_or_renamed_project_folder_rescans() {
        let vault = "/Users/b/Projects/obsidian";
        let p = |s: &str| vec![format!("{vault}{s}")];
        assert!(watch::needs_rescan(&p("/Loupe"), &[0x20800], vault));
        assert!(watch::needs_rescan(&p("/Loupe/Tasks.md"), &[0x19100], vault));
        assert!(watch::needs_rescan(&p("/Old Name"), &[0x20800], &format!("{vault}/")));
        assert!(watch::needs_rescan(&p("/Gone"), &[0x20200], vault));
        assert!(watch::needs_rescan(&[format!("{vault}/log.md"), format!("{vault}/Loupe")], &[0x11000, 0x20100], vault));
    }

    #[test]
    fn an_unresolvable_vault_with_trailing_slashes_is_watched_as_its_url_path() {
        let vault = "/Users/b/Projects/obsidian";
        let unresolved = |_: &str| None;
        for given in [vault.to_string(), format!("{vault}/"), format!("{vault}//")] {
            let root = watch::watched_root(&given, unresolved);
            assert_eq!(root, vault, "{given}");
            assert!(watch::needs_rescan(&[format!("{vault}/Loupe")], &[0x20800], &root), "{given}");
        }
        // Before the fix two trailing slashes left "{vault}/" after
        // needs_rescan's one strip, and nothing under the vault matched.
        assert!(!watch::needs_rescan(&[format!("{vault}/Loupe")], &[0x20800], &format!("{vault}//")));
        assert_eq!(watch::url_path("/"), "/");
        assert_eq!(watch::url_path("//"), "/");
        // realpath is given the URL path, and its answer wins.
        let root = watch::watched_root("/link/vault/", |p| {
            assert_eq!(p, "/link/vault");
            Some("/real/vault".into())
        });
        assert_eq!(root, "/real/vault");
    }

    #[test]
    fn other_vault_writes_do_not_rescan() {
        let vault = "/Users/b/Projects/obsidian";
        let p = |s: &str| format!("{vault}{s}");
        assert!(!watch::needs_rescan(&[p("/Loupe/Dashboard.md")], &[0x19100], vault));
        assert!(!watch::needs_rescan(&[p("/.git/index"), p("/.git")], &[0x10000, 0x20000], vault));
        assert!(!watch::needs_rescan(&[p("/.obsidian/workspace.json")], &[0x10000], vault));
        assert!(!watch::needs_rescan(&[p("/Loupe/.git/x/Tasks.md")], &[0x10000], vault));
        assert!(!watch::needs_rescan(&[p("/Daily Notes/2026-11-08.md")], &[0x10000], vault));
        for note in ["log.md", "index.md", "HOME.md"] {
            for flag in [0x11000u32, 0x19100, 0x10100, 0x10800, 0x10200] {
                assert!(!watch::needs_rescan(&[p(&format!("/{note}"))], &[flag], vault), "{note} {flag}");
            }
        }
    }

    #[test]
    fn dropped_events_rescan() {
        for flag in [0x01u32, 0x02, 0x04, 0x20] {
            assert!(
                watch::needs_rescan(&["/Users/b/Projects/obsidian/Loupe/x".into()], &[flag], "/Users/b/Projects/obsidian"),
                "flag {flag}"
            );
        }
    }

    #[test]
    fn the_filing_claims_change_only_with_the_projects_or_what_they_claim() {
        let project = |name: &str, front: &str, body: &str| {
            VaultProject::parse(&folder(name), &format!("---\nstatus: active\n{front}---\n## Active\n{body}"))
        };
        let loupe = "cwds:\n  - /Users/b/Projects/loupe\n";
        let before = filing_claims(&[project("Tech Setup", "", "")]);
        let added = filing_claims(&[project("Tech Setup", "", ""), project("Loupe", loupe, "")]);
        assert_ne!(before, added);
        assert_ne!(filing_claims(&[project("ClaudeHUD", loupe, "")]), filing_claims(&[project("Loupe", loupe, "")]));
        assert_ne!(
            added,
            filing_claims(&[
                project("Tech Setup", "", ""),
                project("Loupe", &format!("{loupe}repo:\n  - github.com/bbdaniels/loupe\n"), "")
            ])
        );
        assert_eq!(
            added,
            filing_claims(&[project("Tech Setup", "", "- [ ] New task\n"), project("Loupe", loupe, "- [x] Done\n")])
        );
        assert_eq!(project("Loupe", loupe, "").claims.cwds, vec!["/Users/b/Projects/loupe"]);
    }

    #[test]
    fn the_scan_keeps_each_projects_open_tasks() {
        let p = VaultProject::parse(
            &folder("Cayda"),
            "---\nstatus: active\n---\n## Active\n- [ ] **First**: do it\n- [x] Done already\n- [ ] Second\n## Completed\n- [ ] Not active",
        );
        assert_eq!(p.open_tasks, vec!["First", "Second"]);
    }

    #[test]
    fn the_daily_note_lists_open_tasks_by_project_name() {
        let with = |name: &str, tasks: Vec<String>| {
            let mut p = VaultProject::new(folder(name), name, "active", None);
            p.open_tasks = tasks;
            p
        };
        // Saturday, November 8, 2025 UTC.
        let date = 1_762_560_000.0;
        let note = daily_note::content(
            date,
            &[
                with("Zeta", vec!["z1".into()]),
                with("Alpha", (1..=10).map(|i| format!("a{i}")).collect()),
                with("Empty", vec![]),
                with("Templates", vec!["skip me".into()]),
            ],
            Zone::Utc,
        );
        let alpha: String = (1..=8).map(|i| format!("- [ ] a{i}\n")).collect();
        assert_eq!(
            note,
            format!("# Saturday, November 8, 2025\n\n## Open Items\n\n### Alpha\n{alpha}\n### Zeta\n- [ ] z1\n\n## Notes\n\n")
        );
        assert_eq!(
            daily_note::content(date, &[with("Empty", vec![])], Zone::Utc),
            "# Saturday, November 8, 2025\n\n- [ ] \n## Notes\n\n"
        );
    }

    #[test]
    fn the_launch_folder_is_one_that_exists_on_this_mac() {
        let home = "/Users/b";
        let here: HashSet<&str> = ["/Users/b/Projects/kobo-site", "/Users/b/Projects/course"].into();
        let exists = |p: &str| here.contains(p);
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            launch_cwd(&v(&["/home/bbdaniels/Projects/kobo-site", "/Users/b/Projects/course"]), &exists, home).as_deref(),
            Some("/Users/b/Projects/kobo-site")
        );
        assert_eq!(
            launch_cwd(&v(&["/home/bbdaniels/data", "/Users/b/Projects/course/**", "/Users/b/Projects/course"]), &exists, home)
                .as_deref(),
            Some("/Users/b/Projects/course")
        );
        assert_eq!(launch_cwd(&v(&["/Users/b/gone"]), &exists, home).as_deref(), Some("/Users/b/gone"));
        assert_eq!(launch_cwd(&v(&["relative", "/a/*"]), &exists, home), None);
    }

    #[test]
    fn the_scan_reads_folders_with_tasks_and_sorts_active_first() {
        let vault = crate::sessions::test_support::TempDir::new("scan");
        let write = |name: &str, body: &str| {
            std::fs::create_dir_all(vault.path().join(name)).unwrap();
            std::fs::write(vault.path().join(name).join("Tasks.md"), body).unwrap();
        };
        write("Old", "---\nstatus: active\nupdated: 2026-01-01\n---\n");
        write("New", "---\nstatus: active\nupdated: 2026-06-01\n---\n");
        write("Parked", "---\nstatus: paused\nupdated: 2026-12-01\n---\n");
        write(".hidden", "---\nstatus: active\n---\n");
        std::fs::create_dir_all(vault.path().join("NoTasks")).unwrap();
        let names: Vec<String> = VaultProject::scan(vault.path()).into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["New", "Old", "Parked"]);
    }
}
