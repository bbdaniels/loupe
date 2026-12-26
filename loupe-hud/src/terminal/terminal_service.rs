//! `TerminalService`: marking a folder trusted in ~/.claude.json before a
//! HUD launch, and opening a file in VS Code or a manuscript folder in
//! Manuscriptor. Ported from helpers/LoupeHUD/Services/TerminalService.swift.
//!
//! `launchClaudeInProjects` calls `launchClaudeSession`, which is in
//! HUDContentView.swift (a V slice), so it is ported with it.
//!
//! Swift oddities and differences, each noted where it is:
//! - `hasTrustDialogAccepted` as the number 1 reads as true in Swift
//!   (NSNumber bridging) and the file is left alone; the crate's rule takes
//!   only a JSON boolean, so here it is rewritten to `true`. The result
//!   means the same to Claude Code.
//! - `JSONSerialization` writes keys in hash order with `"key" : value`;
//!   serde_json writes them sorted with `"key": value`. Both are the same
//!   JSON to every reader, and Swift's order was never stable.

use super::Workspace;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const VSCODE_PATH: &str = "/Applications/Visual Studio Code.app";
pub const MANUSCRIPTOR_PATH: &str = "/Applications/Manuscriptor.app";

/// `URL.resolvingSymlinksInPath().standardizedFileURL.path`: the real path
/// when it exists, without a leading "/private" when the path without it
/// exists too (Foundation's rule for /var, /tmp and /etc); otherwise the
/// path standardized.
pub fn trust_key(dir: &str) -> String {
    match std::fs::canonicalize(dir) {
        Ok(real) => {
            let real = real.to_string_lossy().into_owned();
            match real.strip_prefix("/private") {
                Some(rest) if rest.starts_with('/') && Path::new(rest).exists() => rest.to_string(),
                _ => real,
            }
        }
        Err(_) => crate::vault::access::standardized(dir),
    }
}

/// The change `preTrustFolder` makes to the parsed ~/.claude.json, or nil
/// when there is nothing to write: not an object, or the folder already
/// trusted. A project entry that is missing or not an object is made anew.
pub fn trusted(root: Value, key: &str) -> Option<Value> {
    let Value::Object(mut root) = root else { return None };
    let mut projects = match root.remove("projects") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let mut entry = match projects.remove(key) {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    if entry.get("hasTrustDialogAccepted").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    entry.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
    projects.insert(key.into(), Value::Object(entry));
    root.insert("projects".into(), Value::Object(projects));
    Some(Value::Object(root))
}

/// Eight characters of a new UUID's uppercase text, which is all
/// `UUID().uuidString.prefix(8)` uses: random hex digits.
fn random_suffix() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u32(std::process::id());
    format!("{:08X}", h.finish() as u32)
}

/// `TerminalService.preTrustFolder`: mark `dir` trusted in
/// `<home>/.claude.json`, so a HUD launch never stops at Claude Code's
/// folder trust dialog. Live claude processes rewrite the file, so it is
/// read just before the write, only the one key changes, nothing is
/// written when it is already true or the file does not read, and the
/// write is a rename of a file with the original permissions (0600 when
/// those do not read).
pub fn pre_trust_folder(dir: &str, home: &str) {
    let key = trust_key(dir);
    let config = Path::new(home).join(".claude.json");
    let Ok(data) = std::fs::read(&config) else { return };
    let Ok(root) = serde_json::from_slice::<Value>(&data) else { return };
    let Some(out) = trusted(root, &key) else { return };
    // `.prettyPrinted, .withoutEscapingSlashes`.
    let Ok(out) = serde_json::to_vec_pretty(&out) else { return };
    let perms = std::fs::metadata(&config).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o600);
    let tmp: PathBuf = config.with_file_name(format!(".claude.json.hud-{}", random_suffix()));
    let written = std::fs::write(&tmp, &out)
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(perms)))
        .and_then(|()| std::fs::rename(&tmp, &config));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Starting `/usr/bin/open -a <app> <path>` without waiting for it.
pub trait AppOpener {
    /// Err when the program did not start.
    fn open_with(&self, app: &str, path: &str) -> Result<(), String>;
    fn app_exists(&self, app: &str) -> bool;
}

/// The real `/usr/bin/open`; a thread waits for it so it leaves no zombie
/// (Swift's `Process` reaps its own).
pub struct SystemOpener;

impl AppOpener for SystemOpener {
    fn open_with(&self, app: &str, path: &str) -> Result<(), String> {
        let mut child = std::process::Command::new("/usr/bin/open")
            .args(["-a", app, path])
            .spawn()
            .map_err(|e| e.to_string())?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }

    fn app_exists(&self, app: &str) -> bool {
        Path::new(app).exists()
    }
}

/// `openInVSCode` and `openInManuscriptor`: `open -a` the app on the path;
/// when the app is not there or `open` does not start, the path goes to
/// `NSWorkspace.open` instead and the answer is false.
pub fn open_in_app(app: &str, path: &str, opener: &dyn AppOpener, workspace: &dyn Workspace) -> bool {
    if !opener.app_exists(app) {
        workspace.open(path);
        return false;
    }
    if opener.open_with(app, path).is_ok() {
        return true;
    }
    workspace.open(path);
    false
}

pub fn open_in_vscode(path: &str, opener: &dyn AppOpener, workspace: &dyn Workspace) -> bool {
    open_in_app(VSCODE_PATH, path, opener, workspace)
}

/// The project's declared `manuscript:` folder (Manuscriptor's root rule
/// resolves upward only, so it is declared rather than guessed).
pub fn open_in_manuscriptor(path: &str, opener: &dyn AppOpener, workspace: &dyn Workspace) -> bool {
    open_in_app(MANUSCRIPTOR_PATH, path, opener, workspace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::sync::Mutex;

    struct Temp(PathBuf);
    impl Temp {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("loupe-hud-{tag}-{}-{}", std::process::id(), random_suffix()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn s(&self) -> String {
            self.0.to_str().unwrap().to_string()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_folder_is_trusted_by_changing_only_its_key() {
        let home = Temp::new("trust");
        let dir = home.0.join("Projects/a");
        std::fs::create_dir_all(&dir).unwrap();
        let config = home.0.join(".claude.json");
        std::fs::write(&config, json!({"numStartups": 3, "projects": {"/x": {"allowedTools": []}}}).to_string()).unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o640)).unwrap();
        pre_trust_folder(dir.to_str().unwrap(), &home.s());
        let root: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        let key = trust_key(dir.to_str().unwrap());
        assert_eq!(root["projects"][&key]["hasTrustDialogAccepted"], json!(true));
        assert_eq!(root["projects"]["/x"], json!({"allowedTools": []}));
        assert_eq!(root["numStartups"], json!(3));
        assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o7777, 0o640);
        let names: Vec<_> = std::fs::read_dir(&home.0).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(names.iter().all(|n| !n.to_string_lossy().contains(".hud-")), "no temporary file is left");
    }

    #[test]
    fn a_trusted_folder_or_an_unreadable_file_is_never_written() {
        assert_eq!(trusted(json!({"projects": {"/a": {"hasTrustDialogAccepted": true}}}), "/a"), None);
        assert_eq!(trusted(json!([1]), "/a"), None);
        assert_eq!(
            trusted(json!({"projects": {"/a": "odd"}}), "/a"),
            Some(json!({"projects": {"/a": {"hasTrustDialogAccepted": true}}}))
        );
        assert_eq!(
            trusted(json!({"projects": {"/a": {"hasTrustDialogAccepted": false, "x": 1}}}), "/a"),
            Some(json!({"projects": {"/a": {"hasTrustDialogAccepted": true, "x": 1}}}))
        );
        let home = Temp::new("trust-bad");
        let config = home.0.join(".claude.json");
        std::fs::write(&config, "{not json").unwrap();
        pre_trust_folder("/", &home.s());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "{not json");
        pre_trust_folder("/", &home.0.join("nowhere").to_string_lossy());
    }

    #[test]
    fn the_trust_key_is_the_real_path() {
        let t = Temp::new("key");
        std::fs::create_dir_all(t.0.join("real")).unwrap();
        std::os::unix::fs::symlink(t.0.join("real"), t.0.join("link")).unwrap();
        let real = std::fs::canonicalize(t.0.join("real")).unwrap().to_string_lossy().into_owned();
        assert_eq!(trust_key(&format!("{}/link/", t.s())), real);
        assert_eq!(trust_key("/nowhere/a/../b/"), "/nowhere/b");
    }

    struct FakeOpener {
        exists: bool,
        starts: bool,
        calls: RefCell<Vec<(String, String)>>,
    }
    impl AppOpener for FakeOpener {
        fn open_with(&self, app: &str, path: &str) -> Result<(), String> {
            self.calls.borrow_mut().push((app.into(), path.into()));
            if self.starts { Ok(()) } else { Err("no".into()) }
        }
        fn app_exists(&self, _app: &str) -> bool {
            self.exists
        }
    }
    #[derive(Default)]
    struct Ws(Mutex<Vec<String>>);
    impl Workspace for Ws {
        fn activate_loupe(&self) -> bool {
            true
        }
        fn open(&self, url_or_path: &str) -> bool {
            self.0.lock().unwrap().push(url_or_path.into());
            true
        }
        fn alert(&self, _: &str, _: &str) {}
    }

    #[test]
    fn an_app_opens_the_path_else_the_workspace_does() {
        let ws = Ws::default();
        let ok = FakeOpener { exists: true, starts: true, calls: RefCell::default() };
        assert!(open_in_vscode("/p/a.md", &ok, &ws));
        assert_eq!(ok.calls.borrow()[0], (VSCODE_PATH.to_string(), "/p/a.md".to_string()));
        assert!(ws.0.lock().unwrap().is_empty());
        let gone = FakeOpener { exists: false, starts: true, calls: RefCell::default() };
        assert!(!open_in_manuscriptor("/p/paper", &gone, &ws));
        assert!(gone.calls.borrow().is_empty());
        let fails = FakeOpener { exists: true, starts: false, calls: RefCell::default() };
        assert!(!open_in_manuscriptor("/p/paper", &fails, &ws));
        assert_eq!(*ws.0.lock().unwrap(), vec!["/p/paper".to_string(), "/p/paper".to_string()]);
    }
}
