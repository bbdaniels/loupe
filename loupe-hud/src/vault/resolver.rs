//! `ProjectResolver` and `RepoLocator` (VaultProjectTree.swift): the one
//! session directory to vault project rule, never fuzzy and never guessed.
//! The rule's shared cases, which the personal repo's roster.py runs too,
//! are in `personal/lib/fixtures/resolver_cases.json`:
//!
//! 1. A `cwds:` claim (absolute path or glob) matching the cwd wins, longest
//!    claim first.
//! 2. Only when no `cwds:` claim matches is `repo:` consulted: the session's
//!    key is its checkout's normalized `origin` remote plus its path inside
//!    the checkout, and the longest `repo:` claim equal to the key or a
//!    `/`-bounded prefix of it wins.
//! 3. A tie between two projects at the winning length is unclaimed, and a
//!    `cwds:` tie never falls through to `repo:`.

use super::frontmatter::Frontmatter;
use super::project::VaultProject;
use crate::sessions::trim_ws;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

/// One project's attribution claims, read from its `Tasks.md`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Claims {
    /// Absolute paths and globs.
    pub cwds: Vec<String>,
    /// Normalized `repo:` values.
    pub repos: Vec<String>,
}

/// A project's claims: its absolute `cwds:` entries and its normalized
/// `repo:` values. Nothing else in the frontmatter attributes.
pub fn claims(tasks_content: &str) -> Claims {
    let fm = Frontmatter::new(tasks_content);
    Claims {
        cwds: fm.list("cwds").into_iter().filter(|c| c.starts_with('/')).collect(),
        repos: fm.list("repo").iter().filter_map(|r| normalize_remote(r)).collect(),
    }
}

/// Resolve a session in `cwd` against the vault on disk: the winning folder
/// name, or nil for an unclaimed directory. A folder counts when it is not
/// hidden, is a directory (symlinks followed, as `fileExists` does) and has
/// a readable `Tasks.md`. Swift's default `repo_key` is
/// `RepoLocator::shared().key`; it is asked at most once.
pub fn resolve_folder(cwd: &str, vault_path: &str, repo_key: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let entries = std::fs::read_dir(vault_path).ok()?;
    let mut all: HashMap<String, Claims> = HashMap::new();
    for e in entries.flatten() {
        let Ok(folder) = e.file_name().into_string() else { continue };
        if folder.starts_with('.') {
            continue;
        }
        let folder_path = format!("{vault_path}/{folder}");
        if !std::fs::metadata(&folder_path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let Some(content) = VaultProject::read_tasks(&folder_path) else { continue };
        all.insert(folder, claims(&content));
    }
    resolve(cwd, &all, repo_key)
}

/// The whole rule over folder to claims. `repo_key` is asked for the
/// session's key only when it is needed (no `cwds:` match and at least one
/// `repo:` claim in the vault).
pub fn resolve(cwd: &str, claims: &HashMap<String, Claims>, repo_key: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let matching: Vec<(&str, &str)> = claims
        .iter()
        .flat_map(|(folder, c)| c.cwds.iter().filter(|p| matches(cwd, p)).map(move |p| (folder.as_str(), p.as_str())))
        .collect();
    match winner(&matching) {
        Outcome::Owner(folder) => return Some(folder),
        Outcome::Tie => return None,
        Outcome::None => {}
    }
    if !claims.values().any(|c| !c.repos.is_empty()) {
        return None;
    }
    let key = repo_key(cwd)?;
    resolve_repo_key(&key, claims)
}

/// `cwds:` alone, over folder to claimed paths: the longest matching claim
/// wins; no match or a tie is nil.
pub fn resolve_cwds(cwd: &str, claims: &HashMap<String, Vec<String>>) -> Option<String> {
    let all: HashMap<String, Claims> =
        claims.iter().map(|(k, v)| (k.clone(), Claims { cwds: v.clone(), repos: vec![] })).collect();
    resolve(cwd, &all, |_| None)
}

/// `repo:` alone: the longest claim equal to `key` or a `/`-bounded prefix of
/// it; no match or a tie is nil.
pub fn resolve_repo_key(key: &str, claims: &HashMap<String, Claims>) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let matching: Vec<(&str, &str)> = claims
        .iter()
        .flat_map(|(folder, c)| {
            c.repos
                .iter()
                .filter(|r| key == r.as_str() || key.starts_with(&format!("{r}/")))
                .map(move |r| (folder.as_str(), r.as_str()))
        })
        .collect();
    match winner(&matching) {
        Outcome::Owner(folder) => Some(folder),
        _ => None,
    }
}

enum Outcome {
    None,
    Tie,
    Owner(String),
}

/// The folder holding the longest matching claim; a tie when two folders hold
/// claims of that length. Length in code points, as Python's `len`.
fn winner(matching: &[(&str, &str)]) -> Outcome {
    let Some(best) = matching.iter().map(|m| m.1.chars().count()).max() else { return Outcome::None };
    let owners: HashSet<&str> = matching.iter().filter(|m| m.1.chars().count() == best).map(|m| m.0).collect();
    if owners.len() == 1 {
        Outcome::Owner(owners.into_iter().next().unwrap().to_string())
    } else {
        Outcome::Tie
    }
}

/// POSIX `fnmatch(3)` with `FNM_NOESCAPE`: `*`, `?` and `[...]`, `*` spanning
/// `/`, backslash literal. A string holding a NUL never matches.
fn fnmatch(pattern: &str, name: &str) -> bool {
    let (Ok(p), Ok(n)) = (std::ffi::CString::new(pattern), std::ffi::CString::new(name)) else { return false };
    unsafe { libc::fnmatch(p.as_ptr(), n.as_ptr(), libc::FNM_NOESCAPE) == 0 }
}

/// The four-way match predicate, equivalent to the hook's:
/// `cwd == pat || fnmatch(cwd, pat) || cwd == pat.rstrip("/*")
///  || cwd.startswith(pat.rstrip("*").rstrip("/") + "/")`.
pub fn matches(cwd: &str, pat: &str) -> bool {
    if cwd.is_empty() {
        return false;
    }
    cwd == pat
        || fnmatch(pat, cwd)
        || cwd == rstrip(pat, "/*")
        || cwd.starts_with(&format!("{}/", rstrip(rstrip(pat, "*"), "/")))
}

/// `^[a-z][a-z0-9+.-]*://`: the scheme's byte length with its `://`.
fn scheme_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if !b.first()?.is_ascii_lowercase() {
        return None;
    }
    let n = 1 + b[1..]
        .iter()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'+' | b'.' | b'-'))
        .count();
    s[n..].starts_with("://").then_some(n + 3)
}

/// A git remote URL, or a `repo:` value, in its one normal form:
/// `host/owner/name[/subpath]`, lower case, without scheme, user, port,
/// `.git` or trailing slash; nil when it is not a remote.
pub fn normalize_remote(url: &str) -> Option<String> {
    let mut s = trim_ws(url).to_lowercase();
    if s.is_empty() || s.starts_with('#') || s.contains(char::is_whitespace) {
        return None;
    }
    let mut had_scheme = false;
    if let Some(n) = scheme_len(&s) {
        s.replace_range(..n, "");
        had_scheme = true;
    }
    // `^[^@/]*@`
    if let Some(i) = s.find(['@', '/']) {
        if s.as_bytes()[i] == b'@' {
            s.replace_range(..=i, "");
        }
    }
    let slash = s.find('/').unwrap_or(s.len());
    let host = &s[..slash];
    let rest = &s[slash..];
    if let Some(colon) = host.find(':') {
        let after = &host[colon + 1..];
        let h = &host[..colon];
        s = if had_scheme { format!("{h}{rest}") } else { format!("{h}/{after}{rest}") };
    }
    s = rstrip(&s, "/").to_string();
    if let Some(stem) = s.strip_suffix(".git") {
        s = rstrip(stem, "/").to_string();
    }
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    (s.contains('/') && !s.starts_with('/')).then_some(s)
}

/// A session's key for `repo:` matching: its checkout's normalized origin
/// plus its path inside the checkout (`git rev-parse --show-prefix`).
pub fn repo_key(remote: Option<&str>, subpath: &str) -> Option<String> {
    let base = normalize_remote(remote?)?;
    let sub = trim_ws(subpath);
    let trimmed = rstrip(sub.trim_start_matches('/'), "/").to_lowercase();
    Some(if trimmed.is_empty() { base } else { format!("{base}/{trimmed}") })
}

/// Python `str.rstrip(chars)`: drop the trailing run of any char in `set`.
pub(crate) fn rstrip<'a>(s: &'a str, set: &str) -> &'a str {
    s.trim_end_matches(|c| set.contains(c))
}

/// Runs `git -C cwd args...`: trimmed stdout, or nil on failure.
pub type Git = dyn Fn(&str, &[&str]) -> Option<String> + Send + Sync;

/// A working directory's `repo:` key, derived from git
/// (`git remote get-url origin` and `git rev-parse --show-prefix`) and cached
/// per directory for the life of the process, misses included. Blocking:
/// call it off the main thread.
pub struct RepoLocator {
    cache: Mutex<HashMap<String, Option<String>>>,
    git: Arc<Git>,
}

impl RepoLocator {
    pub fn new(git: Arc<Git>) -> Self {
        RepoLocator { cache: Mutex::new(HashMap::new()), git }
    }

    /// The process's one locator, on the real git.
    pub fn shared() -> &'static RepoLocator {
        static SHARED: OnceLock<RepoLocator> = OnceLock::new();
        SHARED.get_or_init(|| RepoLocator::new(Arc::new(|cwd: &str, args: &[&str]| run_git(cwd, args))))
    }

    pub fn key(&self, cwd: &str) -> Option<String> {
        if let Some(hit) = self.cache.lock().unwrap().get(cwd) {
            return hit.clone();
        }
        // As in Swift, the lock is not held while git runs, so two first
        // lookups of one directory may both run it.
        let key = self.derive(cwd);
        self.cache.lock().unwrap().insert(cwd.to_string(), key.clone());
        key
    }

    fn derive(&self, cwd: &str) -> Option<String> {
        if !cwd.starts_with('/') || !std::path::Path::new(cwd).is_dir() {
            return None;
        }
        let remote = (self.git)(cwd, &["remote", "get-url", "origin"]).filter(|r| !r.is_empty())?;
        let sub = (self.git)(cwd, &["rev-parse", "--show-prefix"]).unwrap_or_default();
        repo_key(Some(&remote), &sub)
    }
}

/// `git -C cwd args...` through `/usr/bin/git`, stdin and stderr closed:
/// stdout trimmed, or nil when git fails to start, exits non-zero or writes
/// what is not UTF-8.
pub fn run_git(cwd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok().map(|s| trim_ws(&s).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;
    use std::cell::RefCell;

    fn map(pairs: &[(&str, &[&str])]) -> HashMap<String, Vec<String>> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect())).collect()
    }

    #[test]
    fn claims_are_cwds_and_repo_only() {
        let c = claims(
            "---\ncwds:\n  - /new/home\n  - relative/path\nmigrated-from: /old/home\nreads:\n  - /shared\nrepo: [git@github.com:O/N.git]\n---\n",
        );
        assert_eq!(c, Claims { cwds: vec!["/new/home".into()], repos: vec!["github.com/o/n".into()] });
    }

    #[test]
    fn the_longest_match_wins() {
        let c = map(&[
            ("Personal", &["/u/Projects/personal"]),
            ("Investing", &["/u/Projects/personal/investing"]),
            ("Aardvark", &["/u/Projects"]),
        ]);
        assert_eq!(resolve_cwds("/u/Projects/personal/investing/x", &c).as_deref(), Some("Investing"));
        assert_eq!(resolve_cwds("/u/Projects/personal/runner", &c).as_deref(), Some("Personal"));
        assert_eq!(resolve_cwds("/u/Projects/other", &c).as_deref(), Some("Aardvark"));
    }

    #[test]
    fn an_equal_length_tie_is_unclaimed() {
        let c = map(&[("Zeta", &["/u/shared"]), ("Alpha", &["/u/shared"]), ("Mid", &["/u/shared"])]);
        assert_eq!(resolve_cwds("/u/shared/x", &c), None);
    }

    #[test]
    fn the_repo_key_is_asked_for_only_when_no_cwds_claim_matches() {
        let c: HashMap<String, Claims> =
            [("P".to_string(), Claims { cwds: vec!["/u/p".into()], repos: vec!["github.com/o/p".into()] })].into();
        let asked = RefCell::new(Vec::<String>::new());
        let key = |cwd: &str| {
            asked.borrow_mut().push(cwd.to_string());
            Some("github.com/o/p".to_string())
        };
        assert_eq!(resolve("/u/p/x", &c, key).as_deref(), Some("P"));
        assert!(asked.borrow().is_empty());
        assert_eq!(resolve("/pi/clone", &c, key).as_deref(), Some("P"));
        assert_eq!(*asked.borrow(), vec!["/pi/clone".to_string()]);
        asked.borrow_mut().clear();
        let q: HashMap<String, Claims> = [("Q".to_string(), Claims { cwds: vec!["/u/q".into()], repos: vec![] })].into();
        assert_eq!(resolve("/pi/clone", &q, key), None);
        assert!(asked.borrow().is_empty());
    }

    #[test]
    fn the_repo_locator_reads_a_live_checkout_and_caches() {
        let root = TempDir::new("repo");
        let sub = root.path().join("investing/lib");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(run_git(&root.str(), &["init", "-q"]).is_some());
        assert!(run_git(&root.str(), &["remote", "add", "origin", "git@GitHub.com:BBDaniels/Personal.git"]).is_some());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let locator = RepoLocator::new(Arc::new(move |cwd: &str, args: &[&str]| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            run_git(cwd, args)
        }));
        let sub = sub.to_string_lossy().into_owned();
        assert_eq!(locator.key(&sub).as_deref(), Some("github.com/bbdaniels/personal/investing/lib"));
        let first = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(locator.key(&sub).as_deref(), Some("github.com/bbdaniels/personal/investing/lib"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), first, "a second lookup is served from the cache");
        assert_eq!(locator.key(&format!("{}/missing", root.str())), None);
        assert_eq!(locator.key(&std::env::temp_dir().to_string_lossy()), None);
    }

    #[test]
    fn an_unclaimed_directory_resolves_to_nothing() {
        let c = map(&[("Personal", &["/u/Projects/personal"])]);
        assert_eq!(resolve_cwds("/u/nowhere", &c), None);
        assert_eq!(resolve_cwds("/u/Projects/personal-2", &c), None);
    }

    #[test]
    fn the_match_forms() {
        assert!(matches("/u/a", "/u/a"));
        assert!(matches("/u/a/b/c", "/u/a"));
        assert!(matches("/u/a", "/u/a/"));
        assert!(matches("/u/a", "/u/a/*"));
        assert!(matches("/u/a/b", "/u/a/*"));
        assert!(matches("/u/work-2022", "/u/work-*"));
        assert!(!matches("/u/ab", "/u/a"));
        assert!(!matches("/u", "/u/a"));
    }

    fn write_project(vault: &std::path::Path, folder: &str, body: &str) {
        let dir = vault.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Tasks.md"), body).unwrap();
    }

    #[test]
    fn resolve_folder_reads_tasks_frontmatter_from_disk() {
        let vault = TempDir::new("resolver");
        for (folder, front) in [
            ("Block", "cwds:\n  - /u/block"),
            ("Inline", "cwds: /u/inline"),
            ("Bracket", "cwds: [/u/bracket-a, /u/bracket-b]"),
            ("Moved", "cwds: []\nmigrated-from:\n  - /u/old-home"),
            (".hidden", "cwds: /u/hidden"),
        ] {
            write_project(vault.path(), folder, &format!("---\n{front}\n---\n"));
        }
        std::fs::create_dir_all(vault.path().join("NoTasks")).unwrap();
        let r = |cwd: &str| resolve_folder(cwd, &vault.str(), |c| RepoLocator::shared().key(c));
        assert_eq!(r("/u/block/sub").as_deref(), Some("Block"));
        assert_eq!(r("/u/inline").as_deref(), Some("Inline"));
        assert_eq!(r("/u/bracket-b/x").as_deref(), Some("Bracket"));
        assert_eq!(r("/u/old-home"), None);
        assert_eq!(r("/u/hidden"), None);
        assert_eq!(r("/u/nowhere"), None);
    }

    // The golden file shared with the personal repo: missing is a failure,
    // never a skip, since a copied snapshot could drift from the Python side.

    fn golden() -> serde_json::Value {
        let path = match std::env::var("RESOLVER_CASES") {
            Ok(p) if !p.is_empty() => std::path::PathBuf::from(p),
            _ => std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../personal/lib/fixtures/resolver_cases.json"),
        };
        let data = std::fs::read(&path).unwrap_or_else(|_| {
            panic!("golden resolver cases missing at {}: check out bbdaniels/personal beside Loupe", path.display())
        });
        serde_json::from_slice(&data).unwrap()
    }

    fn s(v: &serde_json::Value) -> Option<&str> {
        v.as_str()
    }

    #[test]
    fn the_golden_normalize_cases() {
        let g = golden();
        let cases = g["normalize"].as_array().unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let remote = c["remote"].as_str().unwrap();
            assert_eq!(normalize_remote(remote).as_deref(), s(&c["expected"]), "normalize {remote:?}");
        }
    }

    #[test]
    fn the_golden_resolver_cases() {
        let g = golden();
        let cases = g["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        let vaults: HashMap<String, HashMap<String, Claims>> = g["vaults"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, v)| {
                let folders = v
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(f, body)| (f.clone(), claims(&format!("---\n{}\n---\n\n# Tasks\n", body.as_str().unwrap()))))
                    .collect();
                (name.clone(), folders)
            })
            .collect();
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let vault = vaults.get(c["vault"].as_str().unwrap()).unwrap_or_else(|| panic!("{name}: no vault"));
            let key = repo_key(s(&c["remote"]), c["subpath"].as_str().unwrap());
            assert_eq!(resolve(c["cwd"].as_str().unwrap(), vault, |_| key).as_deref(), s(&c["expected"]), "{name}");
        }
    }

    #[test]
    fn the_golden_resolver_cases_from_disk() {
        let g = golden();
        let root = TempDir::new("golden");
        for (name, v) in g["vaults"].as_object().unwrap() {
            for (folder, body) in v.as_object().unwrap() {
                write_project(&root.path().join(name), folder, &format!("---\n{}\n---\n\n# Tasks\n", body.as_str().unwrap()));
            }
        }
        for c in g["cases"].as_array().unwrap() {
            let key = repo_key(s(&c["remote"]), c["subpath"].as_str().unwrap());
            let vault = format!("{}/{}", root.str(), c["vault"].as_str().unwrap());
            assert_eq!(resolve_folder(c["cwd"].as_str().unwrap(), &vault, |_| key).as_deref(), s(&c["expected"]), "{}", c["name"]);
        }
    }
}
