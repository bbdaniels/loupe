//! The vault's files (VaultManager.swift): the note tree, today's daily
//! note and the new project scaffold. Choosing, switching and removing a
//! vault goes through the open panel and security-scoped bookmarks, which
//! only macOS has; the decisions those rest on are in `access`.

use std::path::{Path, PathBuf};

use super::access::NoteFile;
use super::project::{daily_note, VaultProject};
use super::{local_ymd, same_local_day, write_atomically, Zone};

// MARK: - Note tree

/// `loadDirectory`: the vault's notes as a tree, names starting with "."
/// skipped. None when the folder cannot be listed; a subfolder that cannot
/// be listed has None children. Foundation lists in no promised order;
/// this sorts by name so the tree is the same on every run. A symbolic link
/// is a file here, as `isDirectoryKey` reads the link itself.
pub fn load_directory(dir: &Path, relative_path: &str) -> Option<Vec<NoteFile>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut items: Vec<(String, std::fs::DirEntry)> =
        entries.flatten().filter_map(|e| e.file_name().into_string().ok().map(|n| (n, e))).collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (name, entry) in items {
        if name.starts_with('.') {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let mod_date = entry.metadata().ok().and_then(|m| m.modified().ok()).map(crate::sessions::system_time_secs);
        let item_relative = if relative_path.is_empty() { name.clone() } else { format!("{relative_path}/{name}") };
        let path = entry.path().to_string_lossy().into_owned();
        let children = if is_dir { Some(load_directory(&entry.path(), &item_relative)) } else { None };
        // A folder that could not be listed keeps `children: nil`, as Swift's
        // `loadDirectory` returning nil does.
        out.push(NoteFile::new(&name, &path, &item_relative, is_dir, mod_date, children.flatten()));
    }
    Some(out)
}

// MARK: - Daily note

/// `<vault>/Daily Notes/<yyyy-MM-dd>.md` for `date` in the local time zone.
/// Swift's formatter has no fixed locale, so the name takes the current
/// locale's calendar and digits (an oddity kept: a Mac set to the Buddhist
/// calendar names the note by its year). Without an installed formatter
/// ([`crate::dates`]) it is the Gregorian date.
pub fn daily_note_path(vault: &Path, date: f64) -> PathBuf {
    vault.join("Daily Notes").join(format!("{}.md", daily_note_name(date)))
}

/// `dateStr`, the daily note's name without `.md`: the note's file name and
/// Swift's "Created daily note" log line both take it.
pub fn daily_note_name(date: f64) -> String {
    crate::dates::pattern_or("yyyy-MM-dd", date, || local_ymd(date))
}

/// `ensureDailyNote`: create today's daily note when it is missing, from
/// the projects `projects` returns (the Projects scan). Only for today
/// (`now`'s local day). The file is checked again after the projects
/// arrive, since another caller may have written it meanwhile, then written
/// atomically. Returns the path written, or None when nothing was. Write
/// errors are ignored, as Swift's `try?` does.
pub fn ensure_daily_note(vault: &Path, date: f64, now: f64, projects: impl FnOnce() -> Vec<VaultProject>) -> Option<PathBuf> {
    if !same_local_day(date, now) {
        return None;
    }
    let path = daily_note_path(vault, date);
    if path.exists() {
        return None;
    }
    let projects = projects();
    if path.exists() {
        return None;
    }
    let _ = std::fs::create_dir_all(vault.join("Daily Notes"));
    let content = daily_note::content(date, &projects, Zone::Local);
    write_atomically(&path, &content).ok()?;
    Some(path)
}

// MARK: - New project scaffold

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateProjectError {
    EmptyName,
    InvalidName,
    AlreadyExists(String),
    NoVault,
    /// The error's text, Foundation's `localizedDescription` for it
    /// ([`write_error_text`]).
    WriteFailed(String),
}

impl std::fmt::Display for CreateProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "Enter a project name."),
            Self::InvalidName => write!(f, "Name can't contain \u{201C}/\u{201D} or \u{201C}:\u{201D}, or start with a dot."),
            Self::AlreadyExists(n) => write!(f, "A project folder named \u{201C}{n}\u{201D} already exists."),
            Self::NoVault => write!(f, "No Obsidian vault is configured."),
            Self::WriteFailed(m) => write!(f, "Couldn't write the project files: {m}"),
        }
    }
}

/// The three starter notes of a project named `name`, made on `today`
/// (`yyyy-MM-dd`), with `parent:` when one is given: Tasks.md, Dashboard.md
/// and Technical Notes.md, none ending in a newline, as Swift's multi-line
/// literals did not.
pub fn scaffold(name: &str, today: &str, parent: &str) -> [(&'static str, String); 3] {
    let parent_line = if parent.is_empty() { String::new() } else { format!("parent: {parent}\n") };
    let tasks = format!(
        "---\nproject: {name}\nstatus: active\nupdated: {today}\n{parent_line}cwds: []\nmigrated-from: []\naka: []\n---\n\n# {name} Tasks\n\n## Active\n\n## Completed"
    );
    let dashboard = format!(
        "---\nproject: {name}\nstatus: active\nupdated: {today}\n---\n\n# {name}\n\n<!-- gen:briefing -->\n_No active work._\n<!-- /gen:briefing -->\n\n## Tasks\n[[Tasks]]\n\n## Key notes\n- [[Technical Notes]]"
    );
    let tech = format!(
        "---\nproject: {name}\nupdated: {today}\n---\n\n# {name} Technical Notes\n\nImplementation history and non-obvious decisions. Tasks live in\n[[{name}/Tasks]]."
    );
    [("Tasks.md", tasks), ("Dashboard.md", dashboard), ("Technical Notes.md", tech)]
}

/// `createProject`: make `<vault>/<name>/` with its three starter notes.
/// The name and parent are trimmed of white space and newlines; a name may
/// not contain "/" or ":" or start with a dot. Refuses a folder that exists
/// (never overwrites). `now` gives the `updated:` day, in the local time
/// zone. The folder is made without its parents, so a vault that is gone
/// fails as a write. `NoVault` is the caller's to return when no vault is
/// set, as in Swift.
pub fn create_project(vault: &Path, raw_name: &str, raw_parent: Option<&str>, now: f64) -> Result<PathBuf, CreateProjectError> {
    let name = crate::sessions::trim_ws(raw_name);
    if name.is_empty() {
        return Err(CreateProjectError::EmptyName);
    }
    if name.contains('/') || name.contains(':') || name.starts_with('.') {
        return Err(CreateProjectError::InvalidName);
    }
    let folder = vault.join(name);
    if folder.exists() {
        return Err(CreateProjectError::AlreadyExists(name.to_string()));
    }
    let today = local_ymd(now);
    let parent = raw_parent.map(crate::sessions::trim_ws).unwrap_or("");
    let failed = |path: &Path, e: std::io::Error| CreateProjectError::WriteFailed(write_error_text(path, &e));
    std::fs::create_dir(&folder).map_err(|e| failed(&folder, e))?;
    for (file, body) in scaffold(name, &today, parent) {
        let path = folder.join(file);
        write_atomically(&path, &body).map_err(|e| failed(&path, e))?;
    }
    Ok(folder)
}

/// Foundation's sentence for a write to `path` that failed.
#[cfg(target_os = "macos")]
fn write_error_text(path: &Path, e: &std::io::Error) -> String {
    crate::platform::foundation_error::write_failure(path, e.raw_os_error())
}

#[cfg(not(target_os = "macos"))]
fn write_error_text(_path: &Path, e: &std::io::Error) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::{set_mtime, TempDir};
    use crate::vault::project::VaultProject;

    #[test]
    fn the_note_tree_skips_hidden_names_and_nests_folders() {
        let t = TempDir::new("vault-tree");
        std::fs::create_dir_all(t.path().join("Loupe/plans")).unwrap();
        std::fs::create_dir_all(t.path().join(".obsidian")).unwrap();
        std::fs::write(t.path().join("Loupe/Tasks.md"), "x").unwrap();
        std::fs::write(t.path().join("Loupe/plans/p.md"), "x").unwrap();
        std::fs::write(t.path().join(".hidden.md"), "x").unwrap();
        std::fs::write(t.path().join("log.md"), "x").unwrap();
        set_mtime(&t.path().join("Loupe/plans/p.md"), 2_000_000_000.0);
        let tree = load_directory(t.path(), "").unwrap();
        assert_eq!(tree.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["Loupe", "log.md"]);
        let loupe = &tree[0];
        assert!(loupe.is_directory);
        let kids = loupe.children.as_ref().unwrap();
        assert_eq!(kids.iter().map(|n| n.relative_path.as_str()).collect::<Vec<_>>(), ["Loupe/Tasks.md", "Loupe/plans"]);
        assert_eq!(kids[1].children.as_ref().unwrap()[0].relative_path, "Loupe/plans/p.md");
        assert_eq!(loupe.latest_modification(), Some(2_000_000_000.0));
        assert!(tree[1].children.is_none());
        assert!(load_directory(&t.path().join("nope"), "").is_none());
    }

    #[test]
    fn the_daily_note_is_written_once_and_only_for_today() {
        let t = TempDir::new("vault-daily");
        let now = super::super::now();
        let mut p = VaultProject::new(t.path().join("Loupe"), "Loupe", "active", None);
        p.open_tasks = vec!["Port the vault".into()];
        let written = ensure_daily_note(t.path(), now, now, || vec![p.clone()]).unwrap();
        assert_eq!(written, daily_note_path(t.path(), now));
        let body = std::fs::read_to_string(&written).unwrap();
        assert!(body.contains("### Loupe\n- [ ] Port the vault\n"), "{body}");
        // Present now: the projects are not even asked for.
        assert_eq!(ensure_daily_note(t.path(), now, now, || panic!("asked")), None);
        // Not today: nothing.
        assert_eq!(ensure_daily_note(t.path(), now - 3.0 * 86_400.0, now, || panic!("asked")), None);
        // Written by another caller while the scan ran: left alone.
        let t2 = TempDir::new("vault-daily-race");
        let path2 = daily_note_path(t2.path(), now);
        let got = ensure_daily_note(t2.path(), now, now, || {
            std::fs::create_dir_all(path2.parent().unwrap()).unwrap();
            std::fs::write(&path2, "theirs").unwrap();
            vec![]
        });
        assert_eq!(got, None);
        assert_eq!(std::fs::read_to_string(&path2).unwrap(), "theirs");
    }

    #[test]
    fn a_new_project_gets_its_three_notes_and_its_parent() {
        let t = TempDir::new("vault-new");
        let now = super::super::now();
        let folder = create_project(t.path(), "  Heat TV \n", Some(" Games "), now).unwrap();
        assert_eq!(folder, t.path().join("Heat TV"));
        let today = local_ymd(now);
        let tasks = std::fs::read_to_string(folder.join("Tasks.md")).unwrap();
        assert_eq!(
            tasks,
            format!("---\nproject: Heat TV\nstatus: active\nupdated: {today}\nparent: Games\ncwds: []\nmigrated-from: []\naka: []\n---\n\n# Heat TV Tasks\n\n## Active\n\n## Completed")
        );
        assert!(std::fs::read_to_string(folder.join("Dashboard.md")).unwrap().contains("<!-- gen:briefing -->\n_No active work._\n"));
        assert!(std::fs::read_to_string(folder.join("Technical Notes.md")).unwrap().ends_with("[[Heat TV/Tasks]]."));
        // The scan reads it back as a child of Games.
        let p = VaultProject::parse_folder(&folder).unwrap();
        assert_eq!(p.parent.as_deref(), Some("Games"));
        assert_eq!(p.status, "active");
    }

    #[test]
    fn a_new_project_refuses_bad_names_and_existing_folders() {
        let t = TempDir::new("vault-new-bad");
        let now = super::super::now();
        assert_eq!(create_project(t.path(), " \n", None, now), Err(CreateProjectError::EmptyName));
        for bad in ["a/b", "a:b", ".hidden"] {
            assert_eq!(create_project(t.path(), bad, None, now), Err(CreateProjectError::InvalidName));
        }
        create_project(t.path(), "Loupe", Some("  "), now).unwrap();
        assert!(!std::fs::read_to_string(t.path().join("Loupe/Tasks.md")).unwrap().contains("parent:"));
        assert_eq!(create_project(t.path(), "Loupe", None, now), Err(CreateProjectError::AlreadyExists("Loupe".into())));
        assert_eq!(
            CreateProjectError::AlreadyExists("Loupe".into()).to_string(),
            "A project folder named \u{201C}Loupe\u{201D} already exists."
        );
        let gone = t.path().join("missing-vault");
        assert!(matches!(create_project(&gone, "X", None, now), Err(CreateProjectError::WriteFailed(_))));
    }
}
