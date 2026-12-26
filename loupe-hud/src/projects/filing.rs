//! The filing prime's inputs and outputs: the key the tab re-files on
//! (`filingSignature`), what it hands `primeLive`, the folder to latest
//! session map that recency reads (`folderLatestSession`), and the lost trees
//! filed by folder (`lostTreesByFolder`).

use crate::procs::host_procs::StrayTree;
use crate::sessions::agent::AgentSession;
use crate::sessions::filing::{repo_cwd, tree_folder};
use crate::sessions::scan::SessionInfo;
use crate::vault::service::{SessionToFile, VaultProjectService};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

/// `filingSignature`: the tab files again when one of these changes, not on
/// every roster republish: the history's session count, the distinct
/// (session id, cwd) pairs of the roster, the lost trees' cwds, the index
/// tallies' generation, the claims directories' signature and the service's
/// filing generation. Swift's `Hasher` is seeded per process; only equality
/// within a run matters, so any hash does. Sets are hashed sorted, as
/// Swift's `Set` hash is independent of order.
pub fn signature(
    history_count: usize,
    agents: &[AgentSession],
    lost_trees: &[StrayTree],
    tally_generation: u64,
    claims_signature: f64,
    filing_generation: u64,
) -> u64 {
    let mut h = DefaultHasher::new();
    history_count.hash(&mut h);
    let pairs: BTreeSet<String> =
        agents.iter().map(|a| format!("{}\u{0}{}", a.session_id.as_deref().unwrap_or(""), a.cwd)).collect();
    pairs.hash(&mut h);
    let cwds: BTreeSet<&str> = lost_trees.iter().map(|t| t.cwd.as_str()).collect();
    cwds.hash(&mut h);
    tally_generation.hash(&mut h);
    claims_signature.to_bits().hash(&mut h);
    filing_generation.hash(&mut h);
    h.finish()
}

/// What `primeLive` is handed for the history: (id, project path, host).
pub fn history_to_file(sessions: &[SessionInfo]) -> Vec<SessionToFile> {
    sessions
        .iter()
        .map(|s| SessionToFile { session_id: s.id.clone(), cwd: s.project_path.clone(), host: s.host })
        .collect()
}

/// `folderLatestSession`: folder name to the newest history session filed
/// under it. A tie keeps the first seen (Swift skips `cur >= timestamp`).
pub fn folder_latest_session(service: &VaultProjectService, sessions: &[SessionInfo]) -> HashMap<String, f64> {
    let mut map: HashMap<String, f64> = HashMap::new();
    for s in sessions {
        let Some(folder) = service.folder_for_session(Some(&s.id), &s.project_path) else { continue };
        if map.get(&folder).is_some_and(|cur| *cur >= s.timestamp) {
            continue;
        }
        map.insert(folder, s.timestamp);
    }
    map
}

/// `lostTreesByFolder`: each lost tree under the project of the folder it
/// runs in, else its session's (`SessionFiling.treeFolder`); "" holds those
/// under no project, and a tree with no cwd, which General lists. Trees keep
/// the roster's order within a folder.
pub fn lost_trees_by_folder(service: &VaultProjectService, trees: &[StrayTree]) -> HashMap<String, Vec<StrayTree>> {
    let mut map: HashMap<String, Vec<StrayTree>> = HashMap::new();
    for t in trees {
        let folder = if t.cwd.is_empty() {
            String::new()
        } else {
            let own = service.folder_name(repo_cwd(&t.cwd));
            let session = service.folder_for_session(t.session_id.as_deref(), &t.cwd);
            tree_folder(own.as_deref(), session.as_deref())
        };
        map.entry(folder).or_default().push(t.clone());
    }
    map
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::procs::gate::SessionHost;
    use crate::sessions::test_support::TempDir;
    use crate::vault::service::RepoKey;
    use std::path::Path;
    use std::sync::Arc;

    pub fn no_repo() -> RepoKey {
        Arc::new(|_| None)
    }

    pub fn project(vault: &Path, name: &str, cwds: &[&str]) {
        let dir = vault.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let list: String = cwds.iter().map(|c| format!("  - {c}\n")).collect();
        std::fs::write(
            dir.join("Tasks.md"),
            format!("---\nproject: {name}\nstatus: active\ncwds:\n{list}---\n\n## Active\n"),
        )
        .unwrap();
    }

    pub fn tree(cwd: &str, sid: Option<&str>, pid: i64) -> StrayTree {
        StrayTree {
            host: SessionHost::Mac,
            pid,
            start: 1,
            state: "lost".into(),
            command: "npm run dev".into(),
            cwd: cwd.into(),
            session_id: sid.map(String::from),
            seconds: 120,
            processes: 2,
            kind: "job".into(),
        }
    }

    pub fn info(id: &str, path: &str, t: f64) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            project_path: path.into(),
            project_name: String::new(),
            preview: String::new(),
            timestamp: t,
            file_path: String::new(),
            host: SessionHost::Mac,
        }
    }

    pub fn service(vault: &Path) -> VaultProjectService {
        let mut s = VaultProjectService::new(no_repo());
        s.start(Some(vault.to_path_buf()));
        s
    }

    #[test]
    fn lost_trees_file_by_their_own_folder_then_their_session_then_general() {
        let d = TempDir::new("lostfile");
        let vault = d.path().join("vault");
        let alpha = d.path().join("w/alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        project(&vault, "Alpha", &[alpha.to_str().unwrap()]);
        let mut s = service(&vault);
        let a = alpha.to_str().unwrap().to_string();
        s.prime_resolution(&[a.clone(), "/elsewhere".into()]);
        let wt = format!("{a}/.claude/worktrees/x");
        let trees = vec![tree(&wt, None, 1), tree("", None, 2), tree("/elsewhere", None, 3)];
        let map = lost_trees_by_folder(&s, &trees);
        assert_eq!(map["Alpha"].iter().map(|t| t.pid).collect::<Vec<_>>(), vec![1], "a worktree files as its repo");
        assert_eq!(map[""].iter().map(|t| t.pid).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn the_latest_session_per_folder_keeps_the_newest_and_the_first_of_a_tie() {
        let d = TempDir::new("latest");
        let vault = d.path().join("vault");
        let alpha = d.path().join("w/alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        project(&vault, "Alpha", &[alpha.to_str().unwrap()]);
        let mut s = service(&vault);
        let a = alpha.to_str().unwrap();
        s.prime_resolution(&[a.to_string(), "/nowhere".into()]);
        let sessions = vec![info("1", a, 10.0), info("2", a, 30.0), info("3", a, 20.0), info("4", "/nowhere", 99.0)];
        let map = folder_latest_session(&s, &sessions);
        assert_eq!(map, HashMap::from([("Alpha".to_string(), 30.0)]));
        let hist = history_to_file(&sessions);
        assert_eq!(hist[1].session_id, "2");
        assert_eq!(hist[1].cwd, a);
    }

    #[test]
    fn the_signature_moves_with_each_input_and_not_with_roster_order() {
        let a = AgentSession { id: "a".into(), cwd: "/x".into(), session_id: Some("s1".into()), ..Default::default() };
        let b = AgentSession { id: "b".into(), cwd: "/y".into(), ..Default::default() };
        let base = signature(3, &[a.clone(), b.clone()], &[], 1, 2.0, 5);
        assert_eq!(base, signature(3, &[b.clone(), a.clone()], &[], 1, 2.0, 5));
        assert_ne!(base, signature(4, &[a.clone(), b.clone()], &[], 1, 2.0, 5));
        assert_ne!(base, signature(3, &[a.clone()], &[], 1, 2.0, 5));
        assert_ne!(base, signature(3, &[a.clone(), b.clone()], &[tree("/z", None, 1)], 1, 2.0, 5));
        assert_ne!(base, signature(3, &[a.clone(), b.clone()], &[], 2, 2.0, 5));
        assert_ne!(base, signature(3, &[a.clone(), b.clone()], &[], 1, 2.5, 5));
        assert_ne!(base, signature(3, &[a, b], &[], 1, 2.0, 6));
    }
}
