//! What the vault's workers leave behind (VaultIngestService.swift): each
//! session's ingest status from the projects' `Sessions.md` ledgers, and
//! the last vault sync from `~/Library/Logs/obsidian-sync.log`. Read only.
//! The Swift service polls every 30 seconds on a timer; that loop is the
//! app shell's (`ui/shell.rs`, `start_ingest`). `refresh` is the one pass
//! it runs.

use std::collections::HashMap;
use std::path::Path;

use crate::procs::snapshot::parse_iso8601;
use crate::sessions::trim_spaces;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Ingested,
    Failed,
    Unknown,
}

/// One session's latest ledger row.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionStatus {
    pub kind: SessionKind,
    /// The project folder whose ledger holds the row.
    pub project: Option<String>,
    /// When the row was written, seconds since 1970.
    pub utc: Option<f64>,
    /// The transcript's file name, as `<sid>.jsonl`.
    pub transcript: Option<String>,
    pub notes: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SyncResult {
    Ok,
    Failed,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SyncStatus {
    pub last_start: Option<f64>,
    pub last_end: Option<f64>,
    pub last_result: SyncResult,
    pub last_error: Option<String>,
}

/// Where the sync script logs, under the home folder.
pub fn sync_log_path(home: &str) -> String {
    format!("{home}/Library/Logs/obsidian-sync.log")
}

/// `parseSessionsTable`: the rows of one `Sessions.md`,
/// `| utc | session_id | cwd | transcript | status | notes |`, into `out`;
/// a later row for a session wins. Lines are split on "\n" and trimmed of
/// spaces and tabs only, so a CRLF line keeps its "\r", fails the `|`
/// suffix test and is skipped, as in Swift. A row needs at least 7 cells
/// counting the empty one before the first bar.
pub fn parse_sessions_table(content: &str, project: &str, out: &mut HashMap<String, SessionStatus>) {
    for raw in content.split('\n') {
        let trimmed = trim_spaces(raw);
        if !(trimmed.starts_with('|') && trimmed.ends_with('|')) {
            continue;
        }
        // The alignment row: `|---|---|...`.
        if trimmed.contains("---") && !trimmed.contains(' ') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').map(trim_spaces).collect();
        if parts.len() < 7 {
            continue;
        }
        let (utc, sid, transcript, status, notes) = (parts[1], parts[2], parts[4], parts[5], parts[6]);
        // The header row and any session id without a dash.
        if sid == "session_id" || !sid.contains('-') || sid.is_empty() {
            continue;
        }
        let kind = match status.to_lowercase().as_str() {
            "ingested" | "reassigned" | "manual" => SessionKind::Ingested,
            "failed" => SessionKind::Failed,
            _ => SessionKind::Unknown,
        };
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        out.insert(
            sid.to_string(),
            SessionStatus {
                kind,
                project: Some(project.to_string()),
                utc: parse_iso8601(utc),
                transcript: some(transcript),
                notes: some(notes),
            },
        );
    }
}

/// `scanVaultSessionsLedgers`: every `<vault>/<folder>/Sessions.md`, hidden
/// folders skipped. A symbolic link to a folder is not followed, as the
/// Swift `isDirectoryKey` reads the link itself; a ledger that is not valid
/// UTF-8 is skipped. Foundation lists folders in no promised order, and
/// when two ledgers hold the same session the last read wins; this reads
/// them sorted by name so the winner is the same on every run.
pub fn scan_vault_sessions_ledgers(vault: Option<&Path>) -> HashMap<String, SessionStatus> {
    let mut out = HashMap::new();
    let Some(vault) = vault else { return out };
    let Ok(entries) = std::fs::read_dir(vault) else { return out };
    let mut folders: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok().map(|n| (n, e.path())))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    folders.sort();
    for (name, folder) in folders {
        let Ok(bytes) = std::fs::read(folder.join("Sessions.md")) else { continue };
        let Ok(content) = String::from_utf8(bytes) else { continue };
        parse_sessions_table(&content, &name, &mut out);
    }
    out
}

/// The first `\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z` in a log line, as a
/// date, or None when that first match is no date. As in Swift, only the
/// first match is tried: an invalid one (month 13, or non-ASCII digits,
/// which `\d` accepts as any Unicode decimal digit and the formatter then
/// rejects) gives None even when a later match would parse.
pub fn extract_sync_timestamp(line: &str) -> Option<f64> {
    static SHAPE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let shape = SHAPE.get_or_init(|| regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z").expect("the pattern is valid"));
    parse_iso8601(shape.find(line)?.as_str())
}

/// `parseSyncLog`: the most recent run, reading the log from its end.
/// `===== <utc> sync start =====` and `===== <utc> sync ok =====` mark a
/// run; a line with `FAILED` or `sync error` marks a failure, unless a
/// later `sync ok` was already seen.
pub fn parse_sync_log(content: &str) -> SyncStatus {
    let mut status = SyncStatus::default();
    let mut last_failure_line: Option<&str> = None;
    for line in content.split('\n').rev() {
        if status.last_end.is_none() && line.contains("sync ok =====") {
            status.last_end = extract_sync_timestamp(line);
            status.last_result = SyncResult::Ok;
            continue;
        }
        if status.last_result == SyncResult::Unknown && (line.contains("FAILED") || line.contains("sync error")) {
            last_failure_line = Some(line);
            status.last_result = SyncResult::Failed;
            continue;
        }
        if status.last_start.is_none() && line.contains("sync start =====") {
            status.last_start = extract_sync_timestamp(line);
            if status.last_end.is_some() || status.last_result == SyncResult::Failed {
                break;
            }
        }
    }
    if status.last_result == SyncResult::Failed {
        status.last_error = last_failure_line.map(str::to_string);
    }
    status
}

/// The sync log read strictly as UTF-8; a missing or unreadable log is no
/// news.
pub fn read_sync_log(path: &Path) -> SyncStatus {
    match std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok()) {
        Some(content) => parse_sync_log(&content),
        None => SyncStatus::default(),
    }
}

/// One refresh: the ledgers and the sync log, with when it ran.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct IngestSnapshot {
    pub session_status: HashMap<String, SessionStatus>,
    pub sync: SyncStatus,
    pub last_refresh: f64,
}

pub fn refresh(vault: Option<&Path>, home: &str, now: f64) -> IngestSnapshot {
    IngestSnapshot {
        session_status: scan_vault_sessions_ledgers(vault),
        sync: read_sync_log(Path::new(&sync_log_path(home))),
        last_refresh: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    const LEDGER: &str = "---\nproject: Loupe\n---\n\n# Sessions\n\n\
| utc | session_id | cwd | transcript | status | notes |\n\
|---|---|---|---|---|---|\n\
| 2026-05-26T16:20:09Z | aaaa-1 | /p | aaaa-1.jsonl | ingested | |\n\
| 2026-05-26T16:20:09.250Z | bbbb-2 | /p | | FAILED | timeout |\n\
| 2026-05-26 | cccc-3 | /p | cccc-3.jsonl | later | x |\n\
| 2026-05-27T01:00:00+02:00 | aaaa-1 | /p | aaaa-1.jsonl | Reassigned | moved |\n\
| x | nodash | /p | t | ingested | |\n\
| x | dddd-4 | /p | t |\n\
| 2026-05-26T16:20:09Z | eeee-5 | /p | eeee-5.jsonl | manual | crlf |\r\n";

    #[test]
    fn ledger_rows_give_each_session_its_latest_status() {
        let mut out = HashMap::new();
        parse_sessions_table(LEDGER, "Loupe", &mut out);
        let mut keys: Vec<&String> = out.keys().collect();
        keys.sort();
        assert_eq!(keys, ["aaaa-1", "bbbb-2", "cccc-3"]);
        let a = &out["aaaa-1"];
        assert_eq!(a.kind, SessionKind::Ingested);
        assert_eq!(a.notes.as_deref(), Some("moved"));
        assert_eq!(a.utc, parse_iso8601("2026-05-26T23:00:00Z"));
        assert_eq!(a.project.as_deref(), Some("Loupe"));
        let b = &out["bbbb-2"];
        assert_eq!(b.kind, SessionKind::Failed);
        assert_eq!(b.transcript, None);
        assert_eq!(b.utc, Some(parse_iso8601("2026-05-26T16:20:09Z").unwrap() + 0.25));
        let c = &out["cccc-3"];
        assert_eq!(c.kind, SessionKind::Unknown);
        assert_eq!(c.utc, None);
    }

    #[test]
    fn the_ledger_scan_reads_every_visible_project_folder() {
        let t = TempDir::new("ingest-scan");
        for (folder, sid) in [("Loupe", "aaaa-1"), (".hidden", "bbbb-2"), ("Zeta", "aaaa-1")] {
            std::fs::create_dir_all(t.path().join(folder)).unwrap();
            let row = format!("| 2026-05-26T16:20:09Z | {sid} | /p | t | ingested | |\n");
            std::fs::write(t.path().join(folder).join("Sessions.md"), row).unwrap();
        }
        std::fs::create_dir_all(t.path().join("Bad")).unwrap();
        std::fs::write(t.path().join("Bad/Sessions.md"), b"| x | ffff-6 | /p | t | ingested | \xff |\n").unwrap();
        let out = scan_vault_sessions_ledgers(Some(t.path()));
        assert_eq!(out.len(), 1);
        assert_eq!(out["aaaa-1"].project.as_deref(), Some("Zeta"));
        assert!(scan_vault_sessions_ledgers(None).is_empty());
    }

    #[test]
    fn the_sync_log_gives_the_last_run_and_its_result() {
        let ok = "===== 2026-05-26T16:00:00Z sync start =====\nFAILED after 3\n===== 2026-05-26T16:00:05Z sync ok =====\n\
===== 2026-05-26T16:20:09Z sync start =====\npulled\n===== 2026-05-26T16:20:13Z sync ok =====\n";
        let s = parse_sync_log(ok);
        assert_eq!(s.last_result, SyncResult::Ok);
        assert_eq!(s.last_start, parse_iso8601("2026-05-26T16:20:09Z"));
        assert_eq!(s.last_end, parse_iso8601("2026-05-26T16:20:13Z"));
        assert_eq!(s.last_error, None);

        let failed = "===== 2026-05-26T16:00:00Z sync start =====\n===== 2026-05-26T16:00:05Z sync ok =====\n\
===== 2026-05-26T16:20:09Z sync start =====\nREBASE FAILED on main\n";
        let f = parse_sync_log(failed);
        assert_eq!(f.last_result, SyncResult::Failed);
        assert_eq!(f.last_start, parse_iso8601("2026-05-26T16:20:09Z"));
        // The walk stops at the failed run's start, so the earlier run's end
        // is never read.
        assert_eq!(f.last_end, None);
        assert_eq!(f.last_error.as_deref(), Some("REBASE FAILED on main"));

        assert_eq!(parse_sync_log(""), SyncStatus::default());
        assert_eq!(read_sync_log(Path::new("/nonexistent/obsidian-sync.log")), SyncStatus::default());
    }

    #[test]
    fn a_sync_timestamp_is_found_anywhere_in_the_line() {
        assert_eq!(extract_sync_timestamp("===== 2026-05-26T16:20:09Z sync ok ====="), parse_iso8601("2026-05-26T16:20:09Z"));
        assert_eq!(extract_sync_timestamp("2026-05-26T16:20:09+00:00"), None);
        assert_eq!(extract_sync_timestamp("2026-13-26T16:20:09Z"), None);
        assert_eq!(extract_sync_timestamp("é 2026-05-26T16:20:09Z"), parse_iso8601("2026-05-26T16:20:09Z"));
        assert_eq!(extract_sync_timestamp(""), None);
    }

    #[test]
    fn only_the_first_timestamp_shape_in_a_line_is_tried() {
        let later = "2026-05-26T16:20:13Z";
        assert_eq!(extract_sync_timestamp(&format!("x 2026-13-26T16:20:09Z then {later}")), None);
        // Arabic-Indic digits fit `\d`, so they are the first match, and no date.
        assert_eq!(extract_sync_timestamp(&format!("x ٢٠٢٦-05-26T16:20:09Z then {later}")), None);
        assert_eq!(extract_sync_timestamp(&format!("x 2026-05-26T16:20:0 then {later}")), parse_iso8601(later));
    }
}
