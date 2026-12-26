//! The live capture behind the classifier: one scan of ps, one lsof over the
//! workers and cli processes, the daemon roster, the daemon pid and the job
//! records. Ported from `ClaudeProcessSnapshot` in
//! helpers/LoupeHUD/Services/ClaudeProcessClassifier.swift.
//!
//! What the scan reads goes through [`SnapshotSource`]; [`SystemSource`] is
//! the real one (std::process for ps and lsof, std::fs for the files, libc
//! `kill(pid, 0)` for the daemon's liveness). The composition, [`capture`],
//! and the record reader, [`read_job`], are plain functions over it.

use super::classifier::{classify, ClaudeProcKind, ClaudeProcessReport, DaemonRoster, JobRecord, OpenFileFacts, ProcessTable, ENDED_VISIBLE_FOR};
use super::{json_f64, json_int, json_str};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use unicode_segmentation::UnicodeSegmentation;

/// What one scan reads from the machine.
pub trait SnapshotSource {
    /// The output of `/bin/ps -axo pid=,ppid=,rss=,etime=,tty=,command=`.
    fn ps(&self) -> String;
    /// The output of `/usr/sbin/lsof -nP -a -p <pids> -d cwd,0-255 -F pfn`.
    fn lsof(&self, pids_comma_separated: &str) -> String;
    fn read(&self, path: &Path) -> Option<Vec<u8>>;
    /// A file's modification time, seconds since 1970.
    fn mtime(&self, path: &Path) -> Option<f64>;
    /// The entries of a folder, as full paths; empty when it cannot be read.
    fn list_dir(&self, path: &Path) -> Vec<PathBuf>;
    /// `kill(pid, 0) == 0`.
    fn pid_alive(&self, pid: i64) -> bool;
}

/// `~/.claude`.
pub fn claude_dir(home: &str) -> PathBuf {
    Path::new(home).join(".claude")
}

pub fn roster_file(claude_dir: &Path) -> PathBuf {
    claude_dir.join("daemon/roster.json")
}

pub fn jobs_dir(claude_dir: &Path) -> PathBuf {
    claude_dir.join("jobs")
}

pub fn read_roster(src: &dyn SnapshotSource, claude_dir: &Path) -> DaemonRoster {
    src.read(&roster_file(claude_dir)).map(|d| DaemonRoster::parse(&d)).unwrap_or_default()
}

/// The live supervisor, from `~/.claude/daemon.lock` (`{"pid":N}`), when
/// that pid is alive.
pub fn read_daemon_pid(src: &dyn SnapshotSource, claude_dir: &Path) -> Option<i64> {
    let data = src.read(&claude_dir.join("daemon.lock"))?;
    let o: Value = serde_json::from_slice(&data).ok()?;
    let pid = o.as_object()?.get("pid").and_then(json_int)?;
    src.pid_alive(pid).then_some(pid)
}

/// Claude Code's project folder name for a cwd, as this reader builds it:
/// every "/" and "." becomes "-".
pub fn transcript_slug(cwd: &str) -> String {
    cwd.chars().map(|c| if c == '/' || c == '.' { '-' } else { c }).collect()
}

/// `~/.claude/jobs/<short>/state.json` read into a [`JobRecord`]; nil when
/// the file is missing or not a JSON object.
///
/// The transcript is `linkScanPath`, else
/// `~/.claude/projects/<slug of cwd>/<sessionId>.jsonl`, with cwd and session
/// id falling back to the roster's. The name is the trimmed `name` when not
/// empty, else the first 60 characters of `intent`, else the short id.
/// Characters are grapheme clusters, as Swift's `Character` is.
pub fn read_job(src: &dyn SnapshotSource, claude_dir: &Path, short: &str, roster: &DaemonRoster) -> Option<JobRecord> {
    let url = jobs_dir(claude_dir).join(short).join("state.json");
    let data = src.read(&url)?;
    let Ok(Value::Object(s)) = serde_json::from_slice::<Value>(&data) else { return None };
    let string = |k: &str| s.get(k).and_then(json_str).map(str::to_string);
    let rw = roster.workers.get(short);
    let cwd = string("cwd").or_else(|| rw.and_then(|w| w.cwd.clone()));
    let mut transcript = string("linkScanPath");
    if transcript.is_none() {
        if let (Some(c), Some(sid)) = (&cwd, string("sessionId").or_else(|| rw.and_then(|w| w.session_id.clone()))) {
            transcript = Some(
                claude_dir
                    .join(format!("projects/{}/{sid}.jsonl", transcript_slug(c)))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    let mtime = transcript.as_deref().and_then(|t| src.mtime(Path::new(t)));
    let name = string("name")
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| string("intent").map(|i| i.graphemes(true).take(60).collect()))
        .unwrap_or_else(|| short.to_string());
    Some(JobRecord {
        short: short.to_string(),
        name,
        state: string("state").unwrap_or_else(|| "unknown".into()),
        detail: string("detail").unwrap_or_default(),
        tempo: string("tempo"),
        cwd,
        created_at: s.get("createdAt").and_then(parse_date),
        updated_at: s.get("updatedAt").and_then(parse_date),
        transcript_path: transcript,
        transcript_mtime: mtime,
    })
}

/// One full scan: ps, one lsof over the workers and cli processes, the
/// roster, and the job records of every short from lsof and the roster plus
/// every job whose state.json changed within [`ENDED_VISIBLE_FOR`]. About
/// 0.1 s on the Mac; call it off the main thread.
pub fn capture(src: &dyn SnapshotSource, claude_dir: &Path, now: f64) -> ClaudeProcessReport {
    let table = ProcessTable::parse(&src.ps());
    let worker_pids: Vec<String> = table
        .rows
        .values()
        .filter(|r| matches!(ClaudeProcKind::of(&r.command), ClaudeProcKind::Worker | ClaudeProcKind::Cli))
        .map(|r| r.pid.to_string())
        .collect();
    let files = if worker_pids.is_empty() {
        OpenFileFacts::default()
    } else {
        OpenFileFacts::parse(&src.lsof(&worker_pids.join(",")))
    };
    let roster = read_roster(src, claude_dir);

    let mut shorts: BTreeSet<String> = files.rv_short.values().cloned().collect();
    shorts.extend(roster.workers.keys().cloned());
    let cutoff = now - ENDED_VISIBLE_FOR;
    for dir in src.list_dir(&jobs_dir(claude_dir)) {
        if src.mtime(&dir.join("state.json")).is_some_and(|m| m > cutoff) {
            if let Some(name) = dir.file_name() {
                shorts.insert(name.to_string_lossy().into_owned());
            }
        }
    }
    let mut jobs = BTreeMap::new();
    for s in shorts {
        if let Some(j) = read_job(src, claude_dir, &s, &roster) {
            jobs.insert(s, j);
        }
    }
    classify(&table, &files, &roster, &jobs, read_daemon_pid(src, claude_dir), now)
}

/// A job record's date: ISO 8601 with or without fractional seconds, or
/// epoch milliseconds as any JSON number.
pub fn parse_date(v: &Value) -> Option<f64> {
    if let Some(s) = json_str(v) {
        return parse_iso8601(s);
    }
    json_f64(v).map(|ms| ms / 1000.0)
}

/// `ISO8601DateFormatter` with `.withInternetDateTime`, tried with and then
/// without `.withFractionalSeconds`: `YYYY-MM-DDTHH:MM:SS[.f…](Z|±HH:MM)`.
///
/// Not reproduced exactly: Foundation keeps fractional seconds only to the
/// millisecond and its ICU parser may accept a few lenient forms (for
/// example a zone without its colon); this parser takes the fraction whole
/// and only the forms above.
pub fn parse_iso8601(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let digits = |from: usize, n: usize| -> Option<i64> {
        let part = b.get(from..from + n)?;
        part.iter().all(u8::is_ascii_digit).then(|| std::str::from_utf8(part).ok()?.parse().ok())?
    };
    let year = digits(0, 4)?;
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') || b.get(10) != Some(&b'T') {
        return None;
    }
    let (month, day) = (digits(5, 2)?, digits(8, 2)?);
    if b.get(13) != Some(&b':') || b.get(16) != Some(&b':') {
        return None;
    }
    let (hour, minute, second) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    let mut i = 19;
    let mut fraction = 0.0;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        let mut end = start;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start {
            return None;
        }
        fraction = format!("0.{}", &s[start..end]).parse().ok()?;
        i = end;
    }
    let offset = match b.get(i) {
        Some(b'Z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if i + 6 == b.len() && b[i + 3] == b':' => {
            let (h, m) = (digits(i + 1, 2)?, digits(i + 4, 2)?);
            let secs = h * 3600 + m * 60;
            if *sign == b'-' { -secs } else { secs }
        }
        _ => return None,
    };
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => return None,
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some((days * 86400 + hour * 3600 + minute * 60 + second - offset) as f64 + fraction)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// algorithm).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Run `exe` with `args`, stderr discarded, and return its stdout; "" when
/// it cannot start or its output is not UTF-8 (Swift's
/// `String(data:encoding:.utf8) ?? ""`).
pub fn run(exe: &str, args: &[&str]) -> String {
    let Ok(out) = Command::new(exe).args(args).stdin(Stdio::inherit()).stderr(Stdio::null()).output() else {
        return String::new();
    };
    String::from_utf8(out.stdout).unwrap_or_default()
}

/// The real machine. The executable paths are the Mac's (`/bin/ps`,
/// `/usr/sbin/lsof`), as in Swift; on a machine without one, its output is
/// empty and the scan goes on without it.
pub struct SystemSource;

impl SnapshotSource for SystemSource {
    fn ps(&self) -> String {
        run("/bin/ps", &["-axo", "pid=,ppid=,rss=,etime=,tty=,command="])
    }

    fn lsof(&self, pids: &str) -> String {
        run("/usr/sbin/lsof", &["-nP", "-a", "-p", pids, "-d", "cwd,0-255", "-F", "pfn"])
    }

    fn read(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    /// `FileManager.attributesOfItem(atPath:)[.modificationDate]`, which does
    /// not follow a final symbolic link: a symlinked transcript or state.json
    /// is dated by the link itself, so `lstat`, not `stat`.
    fn mtime(&self, path: &Path) -> Option<f64> {
        let m = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
        Some(match m.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs_f64(),
            Err(e) => -e.duration().as_secs_f64(),
        })
    }

    fn list_dir(&self, path: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(path)
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default()
    }

    fn pid_alive(&self, pid: i64) -> bool {
        // Swift's `pid_t(pid)` would trap on a pid beyond 32 bits; here such
        // a pid is simply not alive.
        let Ok(p) = libc::pid_t::try_from(pid) else { return false };
        unsafe { libc::kill(p, 0) == 0 }
    }
}

/// [`capture`] on this machine, under `$HOME/.claude`, now.
pub fn capture_live() -> ClaudeProcessReport {
    capture(&SystemSource, &claude_dir(&super::home_dir()), super::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        ps: String,
        lsof: String,
        files: HashMap<PathBuf, Vec<u8>>,
        mtimes: HashMap<PathBuf, f64>,
        dirs: HashMap<PathBuf, Vec<PathBuf>>,
        alive: Vec<i64>,
        lsof_asked: std::cell::RefCell<Vec<String>>,
    }

    impl SnapshotSource for Fake {
        fn ps(&self) -> String {
            self.ps.clone()
        }
        fn lsof(&self, pids: &str) -> String {
            self.lsof_asked.borrow_mut().push(pids.to_string());
            self.lsof.clone()
        }
        fn read(&self, path: &Path) -> Option<Vec<u8>> {
            self.files.get(path).cloned()
        }
        fn mtime(&self, path: &Path) -> Option<f64> {
            self.mtimes.get(path).copied()
        }
        fn list_dir(&self, path: &Path) -> Vec<PathBuf> {
            self.dirs.get(path).cloned().unwrap_or_default()
        }
        fn pid_alive(&self, pid: i64) -> bool {
            self.alive.contains(&pid)
        }
    }

    const NOW: f64 = 1_791_230_000.0;

    #[test]
    fn iso_dates_parse_with_or_without_fractions_and_numbers_are_milliseconds() {
        assert_eq!(parse_date(&serde_json::json!("1970-01-01T00:00:00Z")), Some(0.0));
        assert_eq!(parse_date(&serde_json::json!("2026-10-05T12:00:00Z")), Some(1_791_201_600.0));
        assert_eq!(parse_date(&serde_json::json!("2026-10-05T12:00:00.250Z")), Some(1_791_201_600.25));
        assert_eq!(parse_date(&serde_json::json!("2026-10-05T14:00:00+02:00")), Some(1_791_201_600.0));
        assert_eq!(parse_date(&serde_json::json!(1_791_201_600_000i64)), Some(1_791_201_600.0));
        assert_eq!(parse_date(&serde_json::json!(1500.0)), Some(1.5));
        assert_eq!(parse_date(&serde_json::json!("2026-10-05")), None);
        assert_eq!(parse_date(&serde_json::json!("2026-02-30T00:00:00Z")), None);
        assert_eq!(parse_date(&serde_json::json!(true)), None);
    }

    #[test]
    fn a_job_without_a_transcript_link_finds_it_by_cwd_and_session() {
        let dir = PathBuf::from("/h/.claude");
        let mut fake = Fake::default();
        fake.files.insert(
            dir.join("jobs/84dd1631/state.json"),
            br#"{"state":"working","intent":"watch the tick","createdAt":"2026-10-05T12:00:00Z"}"#.to_vec(),
        );
        let transcript = dir.join("projects/-Users-u-Projects-usopen-bot/84dd1631-e7a9.jsonl");
        fake.mtimes.insert(transcript.clone(), NOW - 60.0);
        let roster = DaemonRoster::parse(
            br#"{"workers":{"84dd1631":{"cwd":"/Users/u/Projects/usopen-bot","sessionId":"84dd1631-e7a9"}}}"#,
        );
        let j = read_job(&fake, &dir, "84dd1631", &roster).unwrap();
        assert_eq!(j.cwd.as_deref(), Some("/Users/u/Projects/usopen-bot"));
        assert_eq!(j.transcript_path.as_deref(), Some(transcript.to_str().unwrap()));
        assert_eq!(j.transcript_mtime, Some(NOW - 60.0));
        assert_eq!(j.name, "watch the tick");
        assert_eq!(j.detail, "");
        assert_eq!(j.created_at, Some(1_791_201_600.0));
        assert!(read_job(&fake, &dir, "00000000", &roster).is_none());
    }

    #[test]
    fn a_blank_name_falls_back_to_the_intent_cut_at_sixty_then_to_the_short_id() {
        let dir = PathBuf::from("/h/.claude");
        let mut fake = Fake::default();
        let long = "x".repeat(80);
        fake.files.insert(
            dir.join("jobs/a/state.json"),
            format!(r#"{{"name":"  ","intent":"{long}"}}"#).into_bytes(),
        );
        fake.files.insert(dir.join("jobs/b/state.json"), br#"{"name":" run "}"#.to_vec());
        fake.files.insert(dir.join("jobs/c/state.json"), b"{}".to_vec());
        let r = DaemonRoster::default();
        assert_eq!(read_job(&fake, &dir, "a", &r).unwrap().name, "x".repeat(60));
        assert_eq!(read_job(&fake, &dir, "b", &r).unwrap().name, "run");
        let c = read_job(&fake, &dir, "c", &r).unwrap();
        assert_eq!((c.name.as_str(), c.state.as_str()), ("c", "unknown"));
    }

    #[test]
    fn the_capture_asks_lsof_about_workers_and_cli_only_and_reads_recent_jobs() {
        let dir = PathBuf::from("/h/.claude");
        let mut fake = Fake {
            ps: [
                "  100     1  1000 01:00 ??  /Users/u/.local/bin/claude daemon run",
                "  200   100  1000 01:00 ??  claude bg-pty-host --bg-pty-host x",
                "  201   200  1000 01:00 ??  claude bg-spare --bg-spare x",
                "  300     1  1000 01:00 ttys001  claude --resume abc",
                "  400     1  1000 01:00 ??  /usr/bin/vim",
            ]
            .join("\n"),
            lsof: "p201\nf7\nn/tmp/cc-daemon-501/h/rv/0000aaaa.sock\n".into(),
            alive: vec![100],
            ..Default::default()
        };
        fake.files.insert(dir.join("daemon.lock"), br#"{"pid":100}"#.to_vec());
        fake.files.insert(
            dir.join("jobs/0000aaaa/state.json"),
            br#"{"state":"working","cwd":"/p/a","linkScanPath":"/t/a.jsonl"}"#.to_vec(),
        );
        fake.mtimes.insert(PathBuf::from("/t/a.jsonl"), NOW - 10.0);
        // An old job and a recent failed one, found by listing the jobs folder.
        fake.dirs.insert(dir.join("jobs"), vec![dir.join("jobs/old"), dir.join("jobs/bad")]);
        fake.mtimes.insert(dir.join("jobs/old/state.json"), NOW - 2.0 * 86400.0);
        fake.mtimes.insert(dir.join("jobs/bad/state.json"), NOW - 60.0);
        fake.files.insert(dir.join("jobs/old/state.json"), br#"{"state":"failed"}"#.to_vec());
        fake.files.insert(
            dir.join("jobs/bad/state.json"),
            br#"{"state":"failed","updatedAt":"2026-10-05T12:00:00Z"}"#.to_vec(),
        );
        let r = capture(&fake, &dir, NOW);
        assert_eq!(*fake.lsof_asked.borrow(), ["201,300"]);
        let unit = r.workers.iter().find(|w| w.root_pid == 200).unwrap();
        assert_eq!(unit.short.as_deref(), Some("0000aaaa"));
        assert_eq!(unit.cls, super::super::classifier::WorkerClass::BackgroundJob);
        // "bad" was updated at 12:00 on 2026-10-05, 28400 s before NOW: shown.
        assert_eq!(r.recently_ended.iter().map(|j| j.short.as_str()).collect::<Vec<_>>(), ["bad"]);
    }

    #[test]
    fn a_daemon_lock_naming_a_dead_pid_gives_no_daemon() {
        let dir = PathBuf::from("/h/.claude");
        let mut fake = Fake::default();
        fake.files.insert(dir.join("daemon.lock"), br#"{"pid":100}"#.to_vec());
        assert_eq!(read_daemon_pid(&fake, &dir), None);
        fake.alive.push(100);
        assert_eq!(read_daemon_pid(&fake, &dir), Some(100));
    }

    #[test]
    fn the_slug_replaces_slashes_and_dots() {
        assert_eq!(transcript_slug("/Users/u/Projects/a.b"), "-Users-u-Projects-a-b");
    }

    #[test]
    fn a_symlinked_file_is_dated_by_the_link_and_not_its_target() {
        let dir = std::env::temp_dir().join(format!("loupe-hud-mtime-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.jsonl");
        let link = dir.join("link.jsonl");
        let f = std::fs::File::create(&target).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000)).unwrap();
        drop(f);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (t, l) = (SystemSource.mtime(&target).unwrap(), SystemSource.mtime(&link).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(t, 1_000.0);
        assert!(l > NOW - 400.0 * 86_400.0, "the link's own date, not the target's: {l}");
    }

    #[test]
    fn the_intent_is_cut_at_sixty_characters_as_a_person_sees_them() {
        // 59 letters, then a family emoji (one character of five scalars
        // joined by zero width joiners), then more: the cut keeps the whole
        // emoji, as Swift's `prefix(60)` on Characters does.
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let intent = format!("{}{family}tail", "a".repeat(59));
        let mut fake = Fake::default();
        let dir = Path::new("/c");
        fake.files.insert(
            jobs_dir(dir).join("s1").join("state.json"),
            serde_json::to_vec(&serde_json::json!({ "intent": intent })).unwrap(),
        );
        let j = read_job(&fake, dir, "s1", &DaemonRoster::default()).unwrap();
        assert_eq!(j.name, format!("{}{family}", "a".repeat(59)));
    }
}
