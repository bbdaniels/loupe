//! The one filing rule (`SessionFiling`: the claim, then the dominant record
//! directory, then the start directory) and the CLI's live session records
//! (`ClaudeSessionRecord`, `ClaudeSessionRecords`). Ported from
//! helpers/LoupeHUD/Services/SessionFiling.swift.

use crate::procs::gate::SessionHost;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// One claim record (`SessionFiling.Claim`). Only `folder` is required.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub session_id: Option<String>,
    pub folder: String,
    pub vault_path: Option<String>,
    pub cwd: Option<String>,
    pub source: Option<String>,
}

fn string_field(j: &serde_json::Map<String, Value>, k: &str) -> Option<String> {
    j.get(k).and_then(|v| v.as_str()).map(str::to_string)
}

/// A claim's JSON: an object whose `folder`, trimmed, is not empty.
pub fn parse_claim(data: &[u8]) -> Option<Claim> {
    let v: Value = serde_json::from_slice(data).ok()?;
    let j = v.as_object()?;
    let folder = super::trim_ws(j.get("folder")?.as_str()?).to_string();
    if folder.is_empty() {
        return None;
    }
    Some(Claim {
        session_id: string_field(j, "sessionId"),
        folder,
        vault_path: string_field(j, "vaultPath"),
        cwd: string_field(j, "cwd"),
        source: string_field(j, "source"),
    })
}

/// The claim for `session_id` in `dir`, if one exists and names that session.
pub fn read_claim(session_id: &str, dir: &Path) -> Option<Claim> {
    if session_id.is_empty() || session_id.contains('/') {
        return None;
    }
    let data = std::fs::read(dir.join(format!("{session_id}.json"))).ok()?;
    let claim = parse_claim(&data)?;
    if claim.session_id.as_deref().is_some_and(|id| id != session_id) {
        return None;
    }
    Some(claim)
}

/// A claims directory's modification time (0 when it is missing).
pub fn claims_signature_in(dir: &Path) -> f64 {
    super::mtime(dir).unwrap_or(0.0)
}

/// Every host's claims directory, combined: changes when either does.
pub fn claims_signature(home: &str) -> f64 {
    SessionHost::ALL.iter().map(|h| claims_signature_in(Path::new(&h.claims_dir(home)))).sum()
}

/// Where a process tree a session left out is listed: the project of the
/// folder it runs in, else its session's project, else "" (General).
pub fn tree_folder(own: Option<&str>, session: Option<&str>) -> String {
    own.or(session).unwrap_or("").to_string()
}

/// A worktree path collapsed back to its parent repo's directory.
pub fn repo_cwd(p: &str) -> &str {
    match p.find("/.claude/worktrees/") {
        Some(i) => &p[..i],
        None => p,
    }
}

/// Step 2: the project most of the transcript's records ran in, counting
/// only directories that resolve to a project. Nil when none resolves or
/// two projects tie.
pub fn dominant_folder(cwd_counts: &HashMap<String, i64>, resolve: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let mut by_folder: HashMap<String, i64> = HashMap::new();
    for (cwd, &n) in cwd_counts {
        if n <= 0 {
            continue;
        }
        let Some(folder) = resolve(repo_cwd(cwd)) else { continue };
        *by_folder.entry(folder).or_default() += n;
    }
    let best = *by_folder.values().max()?;
    let mut winners = by_folder.into_iter().filter(|(_, v)| *v == best);
    let first = winners.next()?;
    if winners.next().is_some() {
        None
    } else {
        Some(first.0)
    }
}

/// The whole rule (`SessionFiling.resolveFolder`). Swift's defaults are
/// `host: .mac`, `home: NSHomeDirectory()` and `projectExists` always true.
pub fn resolve_folder(
    claim: Option<&Claim>,
    cwd_counts: &HashMap<String, i64>,
    fallback_cwd: &str,
    host: SessionHost,
    home: &str,
    project_exists: &dyn Fn(&str) -> bool,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some(c) = claim {
        if project_exists(&c.folder) {
            return Some(c.folder.clone());
        }
    }
    let mut counts: HashMap<String, i64> = HashMap::new();
    for (cwd, &n) in cwd_counts {
        *counts.entry(host.mac_path(cwd, home)).or_default() += n;
    }
    if let Some(folder) = dominant_folder(&counts, resolve) {
        return Some(folder);
    }
    let mapped = host.mac_path(fallback_cwd, home);
    let cwd = repo_cwd(&mapped);
    if cwd.is_empty() {
        None
    } else {
        resolve(cwd)
    }
}

/// One `~/.claude/sessions/<pid>.json`. Dates are seconds since 1970.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeSessionRecord {
    pub pid: i64,
    pub session_id: String,
    pub cwd: String,
    pub kind: Option<String>,
    pub entrypoint: Option<String>,
    pub name: Option<String>,
    pub bridge_session_id: Option<String>,
    pub job_id: Option<String>,
    /// "busy", "idle" or "waiting"; the CLI also writes "shell".
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    pub started_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub proc_start: Option<String>,
    pub tmux: Option<String>,
    pub tmux_server: Option<String>,
    pub service: Option<String>,
}

impl ClaudeSessionRecord {
    /// A record with only the required fields (Swift's memberwise
    /// initializer with every optional nil and `cwd` "").
    pub fn new(pid: i64, session_id: &str) -> Self {
        Self {
            pid,
            session_id: session_id.to_string(),
            cwd: String::new(),
            kind: None,
            entrypoint: None,
            name: None,
            bridge_session_id: None,
            job_id: None,
            status: None,
            waiting_for: None,
            started_at: None,
            updated_at: None,
            proc_start: None,
            tmux: None,
            tmux_server: None,
            service: None,
        }
    }

    /// The tmux session the pane is in: `tmux` up to its first colon
    /// (Swift splits omitting empty parts, so a leading colon is skipped).
    pub fn tmux_session(&self) -> Option<String> {
        self.tmux.as_deref().and_then(|t| t.split(':').find(|p| !p.is_empty()).map(str::to_string))
    }

    /// A session started from the Claude app through Remote Control.
    pub fn is_remote_control_child(&self) -> bool {
        self.bridge_session_id.is_some()
            && self.entrypoint.as_deref() == Some("sdk-cli")
            && self.job_id.is_none()
            && self.kind.as_deref() == Some("interactive")
    }

    /// claude.ai's page for the session. Swift builds a `URL`, which macOS
    /// 14 and later make from any string by percent-encoding; the text is
    /// returned as written.
    pub fn remote_control_url(&self) -> Option<String> {
        self.bridge_session_id.as_ref().map(|b| format!("https://claude.ai/code/{b}"))
    }

    /// The status as the state token `AgentDisplayState::derive` reads.
    pub fn display_state(&self) -> &'static str {
        match self.status.as_deref() {
            Some("idle") => "idle",
            Some("waiting") => "waiting",
            _ => "busy",
        }
    }
}

/// `NSNumber.intValue` of a JSON value: an integer, a float truncated
/// toward zero, and (an NSNumber oddity, kept) `true` as 1 and `false` as 0.
fn ns_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// `NSNumber.doubleValue`, with the same bridging of booleans.
fn ns_double(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// `ClaudeSessionRecords`: reading the CLI's records.
pub struct ClaudeSessionRecords;

impl ClaudeSessionRecords {
    /// `~/.claude/sessions`.
    pub fn dir(home: &str) -> String {
        format!("{home}/.claude/sessions")
    }

    pub fn parse(data: &[u8]) -> Option<ClaudeSessionRecord> {
        let v: Value = serde_json::from_slice(data).ok()?;
        let j = v.as_object()?;
        let pid = ns_int(j.get("pid")?)?;
        if pid <= 0 {
            return None;
        }
        let session_id = j.get("sessionId")?.as_str()?;
        if session_id.is_empty() {
            return None;
        }
        let string = |k: &str| j.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
        let millis = |k: &str| j.get(k).and_then(ns_double).map(|m| m / 1000.0);
        Some(ClaudeSessionRecord {
            pid,
            session_id: session_id.to_string(),
            cwd: string("cwd").unwrap_or_default(),
            kind: string("kind"),
            entrypoint: string("entrypoint"),
            name: string("name"),
            bridge_session_id: string("bridgeSessionId"),
            job_id: string("jobId"),
            status: string("status"),
            waiting_for: string("waitingFor"),
            started_at: millis("startedAt"),
            updated_at: millis("updatedAt"),
            proc_start: string("procStart"),
            tmux: string("tmux"),
            tmux_server: string("tmuxServer"),
            service: string("service"),
        })
    }

    /// Every record in `dir` (non-hidden `*.json` files) that `is_running`
    /// keeps.
    pub fn read_live(dir: &Path, is_running: &dyn Fn(&ClaudeSessionRecord) -> bool) -> Vec<ClaudeSessionRecord> {
        super::list_visible(dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|n| super::path_extension(n) == "json")
            .filter_map(|n| std::fs::read(dir.join(n)).ok())
            .filter_map(|d| Self::parse(&d))
            .filter(|r| is_running(r))
            .collect()
    }

    /// The transcript Claude Code keeps for a session started in `cwd`:
    /// `<projects_dir>/<cwd encoded>/<id>.jsonl`. Nil when that file does not
    /// exist yet.
    pub fn transcript_path(session_id: &str, cwd: &str, projects_dir: &Path) -> Option<String> {
        if session_id.is_empty() || cwd.is_empty() {
            return None;
        }
        let path = projects_dir.join(SessionHost::encode_dir_name(cwd)).join(format!("{session_id}.jsonl"));
        path.exists().then(|| path.to_string_lossy().into_owned())
    }

    /// The live record holding `session_id`, if any.
    pub fn live_holder<'a>(session_id: &str, records: &'a [ClaudeSessionRecord]) -> Option<&'a ClaudeSessionRecord> {
        records.iter().find(|r| r.session_id == session_id)
    }

    /// The pid exists and, when the record carries the process start time,
    /// started then (within two seconds).
    pub fn is_running(r: &ClaudeSessionRecord) -> bool {
        if !Self::pid_exists(r.pid) {
            return false;
        }
        match (r.proc_start.as_deref().and_then(parse_proc_start), process_start_time(r.pid)) {
            (Some(recorded), Some(actual)) => (recorded - actual).abs() < 2.0,
            _ => true,
        }
    }

    pub fn pid_exists(pid: i64) -> bool {
        // Swift's `pid_t(pid)` traps on a pid that does not fit; such a pid
        // names no process.
        let Ok(p) = libc::pid_t::try_from(pid) else { return false };
        unsafe { libc::kill(p, 0) == 0 || *errno() == libc::EPERM }
    }
}

#[cfg(target_os = "linux")]
unsafe fn errno() -> *mut libc::c_int {
    libc::__errno_location()
}
#[cfg(target_os = "macos")]
unsafe fn errno() -> *mut libc::c_int {
    libc::__error()
}

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// algorithm).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The date of a day count since 1970-01-01: (year, month, day).
pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn number(s: &str, min_len: usize, max_len: usize) -> Option<i64> {
    (s.len() >= min_len && s.len() <= max_len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

/// `procStart`, the `ps -o lstart` form in UTC: "Tue Nov  3 00:08:48 2026".
/// Runs of spaces collapse, then "EEE MMM d HH:mm:ss yyyy" is read in UTC
/// with English names, as Swift's en_US_POSIX `DateFormatter`. The weekday
/// must be a day name but is not checked against the date (the formatter
/// resolves the date from year, month and day).
pub fn parse_proc_start(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.split(' ').filter(|p| !p.is_empty()).collect();
    let [wd, mon, day, time, year] = parts[..] else { return None };
    if !DAYS.contains(&wd) {
        return None;
    }
    let m = MONTHS.iter().position(|x| *x == mon)? as i64 + 1;
    let d = number(day, 1, 2)?;
    let y = number(year, 1, 9)?;
    let hms: Vec<&str> = time.split(':').collect();
    let [h, mi, se] = hms[..] else { return None };
    let (h, mi, se) = (number(h, 1, 2)?, number(mi, 1, 2)?, number(se, 1, 2)?);
    if d < 1 || d > days_in_month(y, m) || h > 23 || mi > 59 || se > 59 {
        return None;
    }
    Some((days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60 + se) as f64)
}

/// The same form written (the liveness test's formatter): "Tue Nov 3
/// 00:08:48 2026", the day unpadded.
pub fn format_proc_start(t: f64) -> String {
    let secs = t.floor() as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let wd = DAYS[(days + 4).rem_euclid(7) as usize];
    format!("{wd} {} {d} {:02}:{:02}:{:02} {y}", MONTHS[(m - 1) as usize], rem / 3600, rem / 60 % 60, rem % 60)
}

/// A process's start time in whole seconds since 1970, or nil when it does
/// not exist. Linux: `/proc/<pid>/stat`'s start time in clock ticks after
/// `/proc/stat`'s boot time, as `ps -o lstart` computes it.
#[cfg(target_os = "linux")]
pub fn process_start_time(pid: i64) -> Option<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may hold spaces: the fields
    // after its last ")" start at field 3, so field 22 is the 20th.
    let rest = &stat[stat.rfind(')')? + 1..];
    let ticks: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let boot: u64 = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse().ok()))?;
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz <= 0 {
        return None;
    }
    Some((boot + ticks / hz as u64) as f64)
}

/// macOS: `proc_pidinfo(PROC_PIDTBSDINFO)`'s `pbi_start_tvsec`, the same
/// start time Swift reads through `sysctl(KERN_PROC_PID)`'s
/// `p_starttime.tv_sec`, without the fraction.
#[cfg(target_os = "macos")]
pub fn process_start_time(pid: i64) -> Option<f64> {
    let p = libc::c_int::try_from(pid).ok()?;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(p, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut libc::c_void, size)
    };
    (n == size).then_some(info.pbi_start_tvsec as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::TempDir;

    /// A stand-in for `ProjectResolver`: anything under /p/<name> is project <name>.
    fn resolve(cwd: &str) -> Option<String> {
        let parts: Vec<&str> = cwd.split('/').filter(|p| !p.is_empty()).collect();
        (parts.len() >= 2 && parts[0] == "p").then(|| parts[1].to_string())
    }

    fn claim(folder: &str) -> Claim {
        Claim { session_id: Some("s1".into()), folder: folder.into(), vault_path: None, cwd: None, source: Some("hook".into()) }
    }

    fn counts(pairs: &[(&str, i64)]) -> HashMap<String, i64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn always(_: &str) -> bool {
        true
    }

    /// `resolveFolder` with Swift's defaults: the Mac, and every project exists.
    fn mac_resolve(claim: Option<&Claim>, c: &[(&str, i64)], fallback: &str) -> Option<String> {
        resolve_folder(claim, &counts(c), fallback, SessionHost::Mac, "/Users/x", &always, &resolve)
    }

    #[test]
    fn claim_wins_over_records_and_start_directory() {
        assert_eq!(mac_resolve(Some(&claim("Claimed")), &[("/p/A", 50)], "/p/B").as_deref(), Some("Claimed"));
    }

    #[test]
    fn a_claim_on_a_missing_project_counts_as_no_claim() {
        let exists = |f: &str| f != "Gone";
        let folder = resolve_folder(Some(&claim("Gone")), &counts(&[("/p/A", 50)]), "/p/B", SessionHost::Mac, "/Users/x",
                                    &exists, &resolve);
        assert_eq!(folder.as_deref(), Some("A"));
        let folder = resolve_folder(Some(&claim("Claimed")), &counts(&[("/p/A", 50)]), "/p/B", SessionHost::Mac, "/Users/x",
                                    &exists, &resolve);
        assert_eq!(folder.as_deref(), Some("Claimed"));
    }

    #[test]
    fn dominant_record_directory_wins_over_start_directory() {
        let folder = mac_resolve(None, &[("/p/A", 10), ("/p/A/plans", 5), ("/p/B", 12)], "/Users/x/Projects");
        assert_eq!(folder.as_deref(), Some("A"), "counts are summed per project, not per directory");
    }

    #[test]
    fn directories_that_resolve_to_nothing_are_ignored() {
        assert_eq!(mac_resolve(None, &[("/private/tmp/scratch", 900), ("/p/A", 3)], "/p/B").as_deref(), Some("A"));
    }

    #[test]
    fn falls_back_to_the_start_directory() {
        assert_eq!(mac_resolve(None, &[("/tmp/x", 4)], "/p/B").as_deref(), Some("B"));
        assert_eq!(mac_resolve(None, &[], "/p/B/.claude/worktrees/w1").as_deref(), Some("B"), "a worktree files under its repo");
        assert_eq!(mac_resolve(None, &[], ""), None);
    }

    #[test]
    fn a_tie_files_by_the_start_directory() {
        assert_eq!(mac_resolve(None, &[("/p/A", 5), ("/p/B", 5)], "/p/C").as_deref(), Some("C"));
    }

    #[test]
    fn parse_claim_reads_every_field() {
        let data = br#"{"sessionId":"s1","folder":"SportsPredict Bot","vaultPath":"/v/SportsPredict Bot","cwd":"/Users/x/Projects","claimedAt":"2026-11-03T10:00:00Z","source":"project-command"}"#;
        assert_eq!(parse_claim(data), Some(Claim {
            session_id: Some("s1".into()),
            folder: "SportsPredict Bot".into(),
            vault_path: Some("/v/SportsPredict Bot".into()),
            cwd: Some("/Users/x/Projects".into()),
            source: Some("project-command".into()),
        }));
        assert_eq!(parse_claim(br#"{"sessionId":"s1","folder":"  "}"#), None);
        assert_eq!(parse_claim(b"not json"), None);
    }

    #[test]
    fn read_claim_from_disk() {
        let dir = TempDir::new("claim");
        std::fs::write(dir.path().join("s1.json"), br#"{"sessionId":"s1","folder":"A"}"#).unwrap();
        std::fs::write(dir.path().join("s2.json"), br#"{"sessionId":"other","folder":"B"}"#).unwrap();
        assert_eq!(read_claim("s1", dir.path()).map(|c| c.folder).as_deref(), Some("A"));
        assert_eq!(read_claim("s2", dir.path()), None, "a record naming another session is not this one's");
        assert_eq!(read_claim("s3", dir.path()), None);
        assert_eq!(read_claim("../s1", dir.path()), None);
    }

    #[test]
    fn an_imac_session_reads_its_claim_from_the_mirrored_claims() {
        let home = TempDir::new("imac-claim");
        let claims = SessionHost::IMac.claims_dir(&home.str());
        std::fs::create_dir_all(&claims).unwrap();
        std::fs::write(Path::new(&claims).join("i1.json"), br#"{"sessionId":"i1","folder":"Heat TV"}"#).unwrap();
        let c = read_claim("i1", Path::new(&SessionHost::IMac.claims_dir(&home.str())));
        assert_eq!(c.as_ref().map(|c| c.folder.as_str()), Some("Heat TV"));
        assert_eq!(read_claim("i1", Path::new(&SessionHost::Mac.claims_dir(&home.str()))), None,
                   "the Mac's claims never answer for an iMac session");
        let folder = resolve_folder(c.as_ref(), &counts(&[("/home/bbdaniels/Projects/x", 9)]), "/home/bbdaniels/Projects/x",
                                    SessionHost::IMac, "/p", &always, &resolve);
        assert_eq!(folder.as_deref(), Some("Heat TV"));
    }

    #[test]
    fn an_imac_session_files_by_its_record_directories_mapped_onto_the_mac() {
        let mapped = |cwd: &str| -> Option<String> {
            cwd.strip_prefix("/Users/x/Projects/").map(|r| r.split('/').find(|p| !p.is_empty()).unwrap().to_string())
        };
        let f = resolve_folder(None,
                               &counts(&[("/home/bbdaniels/Projects/A", 3), ("/home/bbdaniels/Projects/B", 5),
                                         ("/home/bbdaniels/Projects/B/src", 1)]),
                               "/home/bbdaniels/Projects/A", SessionHost::IMac, "/Users/x", &always, &mapped);
        assert_eq!(f.as_deref(), Some("B"));
        let f = resolve_folder(None, &counts(&[]), "/home/bbdaniels/Projects/A/.claude/worktrees/w",
                               SessionHost::IMac, "/Users/x", &always, &mapped);
        assert_eq!(f.as_deref(), Some("A"), "the start directory is mapped too");
        let f = resolve_folder(None, &counts(&[("/home/bbdaniels/Projects/A", 3)]), "/home/bbdaniels/Projects/A",
                               SessionHost::Mac, "/Users/x", &always, &mapped);
        assert_eq!(f, None, "the Mac's own paths are not mapped");
    }

    const PHONE: &str = r#"{"pid":4242,"sessionId":"eb01fb79-0000","cwd":"/Users/x/Projects","startedAt":1762146528000,"procStart":"Tue Nov  3 00:08:48 2026","kind":"interactive","entrypoint":"sdk-cli","name":"Badge fix","nameSource":"ai","bridgeSessionId":"session_01ABC","status":"waiting","waitingFor":"permission prompt","updatedAt":1762146600000}"#;
    const BG_JOB: &str = r#"{"pid":4343,"sessionId":"80ef1160-0000","cwd":"/Users/x/Projects/cayda","kind":"bg","entrypoint":"cli","jobId":"a1b2c3","bridgeSessionId":"session_01DEF","status":"busy"}"#;
    const TERMINAL: &str = r#"{"pid":4444,"sessionId":"1630d40c-0000","cwd":"/Users/x/Projects/sportspredict","kind":"interactive","entrypoint":"cli","bridgeSessionId":"session_01GHI","status":"idle"}"#;

    #[test]
    fn parse_phone_record() {
        let r = ClaudeSessionRecords::parse(PHONE.as_bytes()).unwrap();
        assert_eq!(r.pid, 4242);
        assert_eq!(r.session_id, "eb01fb79-0000");
        assert_eq!(r.name.as_deref(), Some("Badge fix"));
        assert_eq!(r.cwd, "/Users/x/Projects");
        assert_eq!(r.waiting_for.as_deref(), Some("permission prompt"));
        assert_eq!(r.updated_at, Some(1762146600.0));
        assert!(r.is_remote_control_child());
        assert_eq!(r.remote_control_url().as_deref(), Some("https://claude.ai/code/session_01ABC"));
        assert_eq!(r.display_state(), "waiting");
    }

    #[test]
    fn background_job_and_terminal_session_are_not_remote_control_children() {
        assert!(!ClaudeSessionRecords::parse(BG_JOB.as_bytes()).unwrap().is_remote_control_child());
        assert!(!ClaudeSessionRecords::parse(TERMINAL.as_bytes()).unwrap().is_remote_control_child());
    }

    #[test]
    fn status_mapping() {
        let state = |status: Option<&str>| {
            let field = status.map(|s| format!(r#","status":"{s}""#)).unwrap_or_default();
            ClaudeSessionRecords::parse(format!(r#"{{"pid":1,"sessionId":"s"{field}}}"#).as_bytes()).unwrap().display_state()
        };
        assert_eq!(state(Some("idle")), "idle");
        assert_eq!(state(Some("waiting")), "waiting");
        assert_eq!(state(Some("busy")), "busy");
        assert_eq!(state(Some("shell")), "busy");
        assert_eq!(state(None), "busy");
    }

    #[test]
    fn malformed_records_are_rejected() {
        assert!(ClaudeSessionRecords::parse(br#"{"sessionId":"s"}"#).is_none());
        assert!(ClaudeSessionRecords::parse(br#"{"pid":0,"sessionId":"s"}"#).is_none());
        assert!(ClaudeSessionRecords::parse(br#"{"pid":5,"sessionId":""}"#).is_none());
    }

    #[test]
    fn read_live_keeps_only_running_records_and_finds_the_holder() {
        let dir = TempDir::new("live");
        std::fs::write(dir.path().join("4242.json"), PHONE).unwrap();
        std::fs::write(dir.path().join("4343.json"), BG_JOB).unwrap();
        std::fs::write(dir.path().join("1.json"), "garbage").unwrap();
        let live = ClaudeSessionRecords::read_live(dir.path(), &|r| r.pid == 4242);
        assert_eq!(live.iter().map(|r| r.pid).collect::<Vec<_>>(), [4242]);
        assert_eq!(ClaudeSessionRecords::live_holder("eb01fb79-0000", &live).map(|r| r.pid), Some(4242));
        assert!(ClaudeSessionRecords::live_holder("80ef1160-0000", &live).is_none());
    }

    #[test]
    fn process_liveness() {
        let me = std::process::id() as i64;
        assert!(ClaudeSessionRecords::pid_exists(me));
        let start = process_start_time(me);
        assert!(start.is_some());
        let mut mine = ClaudeSessionRecord::new(me, "s");
        mine.proc_start = Some(format_proc_start(start.unwrap()));
        assert!(ClaudeSessionRecords::is_running(&mine));
        let mut reused = ClaudeSessionRecord::new(me, "s");
        reused.proc_start = Some("Mon Jan  5 09:00:00 2026".into());
        assert!(!ClaudeSessionRecords::is_running(&reused), "a pid whose start time differs is a reused pid");
    }

    #[test]
    fn parse_proc_start_with_padded_day() {
        let d = parse_proc_start("Tue Nov  3 00:08:48 2026").unwrap();
        let secs = d as i64;
        let (y, m, day) = civil_from_days(secs.div_euclid(86400));
        let rem = secs.rem_euclid(86400);
        assert_eq!([y, m, day, rem / 3600, rem / 60 % 60, rem % 60], [2026, 11, 3, 0, 8, 48]);
    }

    #[test]
    fn proc_start_is_read_as_utc() {
        assert_eq!(parse_proc_start("Tue Nov  3 00:08:48 2026"), Some(1_793_664_528.0));
    }

    #[test]
    fn transcript_path_encodes_the_start_directory() {
        let projects = TempDir::new("tpath");
        let enc = projects.path().join("-Users-x-Projects-obsidian-SportsPredict-Bot");
        std::fs::create_dir_all(&enc).unwrap();
        std::fs::write(enc.join("s1.jsonl"), b"").unwrap();
        assert_eq!(
            ClaudeSessionRecords::transcript_path("s1", "/Users/x/Projects/obsidian/SportsPredict Bot", projects.path()),
            Some(enc.join("s1.jsonl").to_string_lossy().into_owned())
        );
        assert_eq!(ClaudeSessionRecords::transcript_path("s2", "/Users/x/Projects", projects.path()), None);
    }

    // From VaultProjectTreeTests: the two cases that pin this file.
    #[test]
    fn a_left_out_tree_is_listed_under_the_project_it_runs_in() {
        assert_eq!(tree_folder(Some("AI-MED"), Some("Personal")), "AI-MED");
        assert_eq!(tree_folder(None, Some("Personal")), "Personal");
        assert_eq!(tree_folder(None, None), "");
    }

    #[test]
    fn a_service_record_is_read_from_the_gates_live_row() {
        let row = r#"{"pid": 7, "sessionId": "s", "cwd": "/x", "tmux": "duet:@0.%0", "attach": "tmux -L duet attach -t =duet", "service": "duet"}"#;
        assert_eq!(ClaudeSessionRecords::parse(row.as_bytes()).unwrap().service.as_deref(), Some("duet"));
        assert_eq!(ClaudeSessionRecords::parse(br#"{"pid": 7, "sessionId": "s"}"#).unwrap().service, None);
    }

    #[test]
    fn proc_start_round_trips_through_its_formatter() {
        assert_eq!(format_proc_start(1_793_664_528.0), "Tue Nov 3 00:08:48 2026");
    }
}
