//! `AgentsService` (helpers/LoupeHUD/Services/AgentsService.swift): the
//! live session list of the Agents tab and the Projects lines, the verbs on
//! a Mac daemon session (dispatch, stop, respawn, rm, logs), the stale
//! session reaper, a session's end through its machine's gate, and THE way a
//! click opens a session (a Loupe tab, its claude.ai page, or an adoption on
//! the iMac).
//!
//! The decisions are plain functions over their inputs: the attach keys and
//! [`scan_attaches`], [`resolve_name`] and [`first_user_prompt`],
//! [`build_rows`] (the whole of `reload` but its effects), [`tab_lights`],
//! [`dispatch_args`], [`stale_debris_ids`], [`end_command`] and
//! [`link_row`]. [`AgentsService`] holds the effects: the gate caches
//! ([`GateLive`], [`HostProcs`]), Loupe's command line, the lights file, the
//! two second poll, the `claude` verbs and the open routing.
//!
//! Swift publishes `agents`, `lastError` and `lostTrees` to SwiftUI; here
//! they are a [`AgentsState`] read under a lock, and a UI layer polls it or
//! wraps it (slice V). Swift runs `reload` on the main actor; here it runs
//! on whichever thread asks (the poll thread, a fetch thread's `done`), each
//! reload whole under its own reads.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

use super::imac_launcher::{self, IMacOpenWait, Outcome};
use super::wezterm::{self, LightsPublisher, Pane, WezTermCli};
use super::{Programs, Workspace};
use crate::lights::TabLight;
use crate::procs::classifier::{ClaudeProcKind, ProcessTable, RosterWorker};
use crate::procs::gate::{shell_quote, SessionHost, IMAC_GATE_PATH, IMAC_SSH_HOST};
use crate::procs::host_procs::{HostProcs, HostProcsSnapshot, StrayTree};
use crate::procs::monitor::{is_executable_file, resolve_claude, run_capture_in};
use crate::procs::snapshot::{self, SystemSource};
use crate::procs::{json_int, last_path_component, now};
use crate::sessions::agent::{AgentSession, DISTANT_PAST};
use crate::sessions::filing::{ClaudeSessionRecord, ClaudeSessionRecords};
use crate::sessions::host::{gate_rows, GateLive};
use crate::sessions::link::SessionLink;
use crate::sessions::scan::SessionScan;
use crate::sessions::{list_visible, prefix, trim_ws};

// MARK: Attach keys and the attach scan

/// `AgentsService.iMacAttachKey`: the key an iMac session's tab is filed
/// under, its tmux session.
pub fn imac_attach_key(tmux: &str) -> String {
    format!("imac-tmux:{tmux}")
}

/// `AgentsService.gateAttachKey`: a gate session's key, its machine and its
/// tmux session, so the same name on both machines is two tabs.
pub fn gate_attach_key(host: SessionHost, tmux: &str) -> String {
    match host {
        SessionHost::IMac => imac_attach_key(tmux),
        SessionHost::Mac => format!("mac-tmux:{tmux}"),
    }
}

/// `AgentsService.attachKey`: the tmux key for a gate session, the id for a
/// Mac daemon session; nil for a gate session with no tmux session.
pub fn attach_key(a: &AgentSession) -> Option<String> {
    match a.gate_host() {
        None => Some(a.id.clone()),
        Some(host) => a.gate_tmux.as_deref().map(|t| gate_attach_key(host, t)),
    }
}

/// `AgentsService.scanAttaches(panes:)`: the tab of every session open in
/// `panes`, from the process table's `claude attach <short>` clients and
/// the MacBook gate's attaches, each on a terminal (`??` is none).
///
/// Swift walks the table's dictionary, whose order is undefined, so when two
/// clients share a key which one wins is not fixed there; here the table is
/// ordered by pid and the lowest pid's client is offered first.
pub fn scan_attaches(panes: &[Pane], table: &ProcessTable) -> HashMap<String, Pane> {
    if panes.is_empty() {
        return HashMap::new();
    }
    let mut clients: Vec<(String, String)> = Vec::new();
    for info in table.rows.values() {
        if info.tty.is_empty() || info.tty == "??" {
            continue;
        }
        if let ClaudeProcKind::AttachClient(short) = ClaudeProcKind::of(&info.command) {
            clients.push((short, info.tty.clone()));
        } else if let Some(tmux) = imac_launcher::local_gate_attach(&info.command) {
            clients.push((gate_attach_key(SessionHost::Mac, &tmux), info.tty.clone()));
        }
    }
    wezterm::attaches(panes, &clients, imac_attach_key)
}

/// How long an attach scan is reused (`attachScan`: "at most every 5s").
pub const ATTACH_SCAN_REUSE: f64 = 5.0;

/// The poll interval of the list (`start`'s timer).
pub const POLL_INTERVAL: f64 = 2.0;

// MARK: Reading the jobs

/// `~/.claude/jobs/pins.json`.
pub fn pins_file(home: &str) -> PathBuf {
    snapshot::jobs_dir(&snapshot::claude_dir(home)).join("pins.json")
}

/// `AgentsService.readPins`: a JSON array of strings, else none. A list
/// holding anything but strings is none at all, as `as? [String]` reads it.
pub fn read_pins(path: &Path) -> HashSet<String> {
    let Ok(data) = std::fs::read(path) else { return HashSet::new() };
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&data) else { return HashSet::new() };
    let strings: Option<HashSet<String>> = items.iter().map(|v| v.as_str().map(str::to_string)).collect();
    strings.unwrap_or_default()
}

/// The non-hidden entries of `~/.claude/jobs`, files too (the listing
/// `lastError` reads), and the folders among them with a `state.json` that
/// is a JSON object: (all entry names, (id, state) per job).
pub fn read_jobs(home: &str) -> (Vec<String>, Vec<(String, serde_json::Map<String, Value>)>) {
    let dir = snapshot::jobs_dir(&snapshot::claude_dir(home));
    let names = list_visible(&dir).unwrap_or_default();
    let jobs = names
        .iter()
        .filter(|n| dir.join(n).is_dir())
        .filter_map(|n| {
            let data = std::fs::read(dir.join(n).join("state.json")).ok()?;
            match serde_json::from_slice::<Value>(&data).ok()? {
                Value::Object(m) => Some((n.clone(), m)),
                _ => None,
            }
        })
        .collect();
    (names, jobs)
}

fn string_of<'a>(s: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    s.get(key).and_then(Value::as_str)
}

/// A worktree path that is not empty and still exists: a path left in
/// `state.json` after the worktree was removed must not veto the reaper
/// forever.
fn existing_worktree(s: &serde_json::Map<String, Value>) -> Option<String> {
    string_of(s, "worktreePath").filter(|w| !w.is_empty() && Path::new(w).exists()).map(str::to_string)
}

fn mtime_of(path: &str) -> Option<f64> {
    crate::sessions::mtime(Path::new(path))
}

/// `URL(fileURLWithPath:).lastPathComponent` of a cwd, "" for an empty one.
fn project_of(cwd: &str) -> String {
    if cwd.is_empty() { String::new() } else { last_path_component(cwd) }
}

// MARK: Names

/// `AgentsService.resolveName`: the state's name, the intent (60
/// characters), the transcript's first user prompt (70), "project ·
/// template" ("bg" when there is none), else the id; never a bare hash if
/// anything better exists.
pub fn resolve_name(
    id: &str,
    state_name: Option<&str>,
    intent: &str,
    transcript_path: Option<&str>,
    project_name: &str,
    template: Option<&str>,
) -> String {
    if let Some(n) = state_name.map(trim_ws).filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    let it = trim_ws(intent);
    if !it.is_empty() {
        return prefix(it, 60);
    }
    if let Some(msg) = transcript_path.and_then(first_user_prompt) {
        return prefix(&msg, 70);
    }
    if !project_name.is_empty() {
        return format!("{project_name} · {}", template.unwrap_or("bg"));
    }
    id.to_string()
}

/// `AgentsService.firstUserPrompt`: the first real user message of a
/// transcript in its first 16 KB and 50 lines, skipping the internal `<…>`
/// prompts, its newlines made spaces.
///
/// Kept from Swift: the 16 KB are decoded as one UTF-8 text, so a cut that
/// falls inside a character makes the whole read nil, even when the prompt
/// sits on the first line.
pub fn first_user_prompt(path: &str) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(16384).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let real = |s: &str| -> Option<String> {
        let t = trim_ws(s);
        (!t.is_empty() && !t.starts_with('<')).then(|| t.replace('\n', " "))
    };
    for line in text.split('\n').take(50) {
        if line.is_empty() {
            continue;
        }
        let Ok(Value::Object(json)) = serde_json::from_str::<Value>(line) else { continue };
        let message = json.get("message").and_then(Value::as_object);
        let role: Option<String> = if let Some(r) = json.get("role").and_then(Value::as_str) {
            Some(r.to_string())
        } else if let Some(t) = json.get("type").and_then(Value::as_str) {
            Some(if t == "human" { "user".into() } else { t.to_string() })
        } else {
            message.and_then(|m| m.get("role")).and_then(Value::as_str).map(str::to_string)
        };
        if role.as_deref() != Some("user") {
            continue;
        }
        // `json["content"] ?? message.content`: a key present with null
        // still wins, as NSNull does.
        let content = json.get("content").or_else(|| message.and_then(|m| m.get("content")));
        match content {
            Some(Value::String(s)) => {
                if let Some(t) = real(s) {
                    return Some(t);
                }
            }
            // `as? [[String: Any]]`: every element a dictionary.
            Some(Value::Array(blocks)) if blocks.iter().all(Value::is_object) => {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) != Some("text") {
                        continue;
                    }
                    if let Some(t) = real(block.get("text").and_then(Value::as_str).unwrap_or("")) {
                        return Some(t);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

// MARK: The list

/// What one `reload` reads, gathered by the service (or a test).
pub struct ReloadInputs<'a> {
    pub home: &'a str,
    /// The daemon roster's workers: the jobs actually running.
    pub alive: &'a BTreeMap<String, RosterWorker>,
    pub pins: &'a HashSet<String>,
    pub attaches: &'a HashMap<String, Pane>,
    /// `wezterm::tab_numbers` of the same scan.
    pub tab_numbers: &'a HashMap<i64, i64>,
    /// The CLI's own records of its running sessions.
    pub cli_live: &'a [ClaudeSessionRecord],
    /// The job folders with a readable `state.json`.
    pub jobs: &'a [(String, serde_json::Map<String, Value>)],
    /// `GateLive.cached(host)`.
    pub gate: &'a dyn Fn(SessionHost) -> Vec<ClaudeSessionRecord>,
    pub procs: &'a HostProcsSnapshot,
}

/// The rows of `reload`, titled and sorted: a row per daemon job, per
/// Remote Control child of this Mac, and per gate session of each machine
/// that a source before it did not list.
pub fn build_rows(inp: &ReloadInputs) -> Vec<AgentSession> {
    let mut result: Vec<AgentSession> = Vec::new();
    let projects_dir = SessionHost::Mac.projects_dir(inp.home);
    let projects_dir = Path::new(&projects_dir);

    for (id, s) in inp.jobs {
        let worker = inp.alive.get(id);
        let job_session_id = string_of(s, "sessionId");
        // The CLI's record speaks for a job a process holds; `state.json`
        // falls behind (2026-11-03) and speaks only for one none holds.
        let cli = worker.and_then(|_| {
            inp.cli_live.iter().find(|r| {
                r.job_id.as_deref() == Some(id.as_str())
                    || job_session_id.is_some_and(|j| r.session_id == j)
            })
        });
        let raw_state = cli
            .map(|c| c.display_state().to_string())
            .or_else(|| string_of(s, "state").map(str::to_string))
            .unwrap_or_else(|| "unknown".into());
        let intent = string_of(s, "intent").unwrap_or("").to_string();
        let detail = match cli {
            Some(c) => c.waiting_for.clone().unwrap_or_default(),
            None => string_of(s, "detail")
                .or_else(|| s.get("output").and_then(Value::as_object).and_then(|o| o.get("result")).and_then(Value::as_str))
                .unwrap_or("")
                .to_string(),
        };
        let cwd = string_of(s, "cwd")
            .map(str::to_string)
            .or_else(|| worker.and_then(|w| w.cwd.clone()))
            .unwrap_or_default();
        let project_name = project_of(&cwd);
        let template = string_of(s, "template").map(str::to_string);
        let tempo = if cli.is_none() { string_of(s, "tempo").map(str::to_string) } else { None };
        let in_flight_tasks = if cli.is_none() {
            s.get("inFlight").and_then(Value::as_object).and_then(|f| f.get("tasks")).and_then(json_int).unwrap_or(0)
        } else {
            0
        };
        let transcript_path = string_of(s, "linkScanPath");
        let name = resolve_name(id, string_of(s, "name"), &intent, transcript_path, &project_name, template.as_deref());
        let attach = inp.attaches.get(id);
        // `as? [String]`: an array of strings only.
        let daemon_flags = s.get("respawnFlags").and_then(Value::as_array).and_then(|a| {
            a.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<Vec<String>>>()
        });
        result.push(AgentSession {
            id: id.clone(),
            name,
            raw_state,
            detail,
            intent,
            cwd,
            created_at: s.get("createdAt").and_then(snapshot::parse_date),
            updated_at: cli.and_then(|c| c.updated_at).or_else(|| s.get("updatedAt").and_then(snapshot::parse_date)),
            is_alive: worker.is_some(),
            pid: worker.and_then(|w| w.pid),
            is_pinned: inp.pins.contains(id),
            template,
            tempo,
            in_flight_tasks,
            is_open: attach.is_some(),
            attached_tab: attach.map(|p| p.tab_title.clone()),
            tab_number: attach.and_then(|p| inp.tab_numbers.get(&p.tab_id).copied()),
            transcript_mtime: transcript_path.and_then(mtime_of),
            worktree_path: existing_worktree(s),
            session_id: job_session_id
                .map(str::to_string)
                .or_else(|| transcript_path.map(|p| file_stem(p))),
            daemon_flags,
            in_shell: cli.is_some_and(|c| c.status.as_deref() == Some("shell")),
            ..Default::default()
        });
    }

    // Sessions started from the Claude app through Remote Control: no job
    // folder and no window, always alive and open while the process runs.
    for r in inp.cli_live.iter().filter(|r| r.is_remote_control_child()) {
        let transcript = ClaudeSessionRecords::transcript_path(&r.session_id, &r.cwd, projects_dir);
        let name = resolve_name(&r.session_id, r.name.as_deref(), "", transcript.as_deref(), &project_of(&r.cwd), Some("phone"));
        result.push(AgentSession {
            id: r.session_id.clone(),
            name,
            raw_state: r.display_state().to_string(),
            detail: r.waiting_for.clone().unwrap_or_default(),
            cwd: r.cwd.clone(),
            created_at: r.started_at,
            updated_at: r.updated_at,
            is_alive: true,
            pid: Some(r.pid),
            template: Some("remote-control".into()),
            is_open: true,
            transcript_mtime: transcript.as_deref().and_then(mtime_of),
            session_id: Some(r.session_id.clone()),
            remote_control_url: r.remote_control_url(),
            in_shell: r.status.as_deref() == Some("shell"),
            ..Default::default()
        });
    }

    // Each machine's gate sessions, the cwd mapped onto this Mac's checkout,
    // no pid, the tmux session the click attaches to. A MacBook session a
    // source above already listed is not listed again.
    for host in SessionHost::ALL {
        let listed: HashSet<String> = if host == SessionHost::Mac {
            result.iter().filter(|a| a.is_alive).filter_map(|a| a.session_id.clone()).collect()
        } else {
            HashSet::new()
        };
        for r in gate_rows(host, &(inp.gate)(host), &listed) {
            let cwd = host.mac_path(&r.cwd, inp.home);
            let project = project_of(&cwd);
            let tmux = r.tmux_session();
            let attach = tmux.as_deref().and_then(|t| inp.attaches.get(&gate_attach_key(host, t)));
            let transcript_mtime = if host == SessionHost::Mac {
                ClaudeSessionRecords::transcript_path(&r.session_id, &r.cwd, projects_dir).as_deref().and_then(mtime_of)
            } else {
                None
            };
            result.push(AgentSession {
                id: format!("{}:{}", host.raw_value().to_lowercase(), r.session_id),
                name: r.name.clone().or_else(|| tmux.clone()).unwrap_or_else(|| format!("{project} · {}", host.machine())),
                raw_state: r.display_state().to_string(),
                detail: r.waiting_for.clone().unwrap_or_default(),
                cwd,
                created_at: r.started_at,
                updated_at: r.updated_at,
                is_alive: true,
                template: Some(AgentSession::gate_template(host).to_string()),
                is_open: true,
                attached_tab: attach.map(|p| p.tab_title.clone()),
                tab_number: attach.and_then(|p| inp.tab_numbers.get(&p.tab_id).copied()),
                transcript_mtime,
                session_id: Some(r.session_id.clone()),
                gate_tmux: tmux,
                in_shell: r.status.as_deref() == Some("shell"),
                ..Default::default()
            });
        }
    }

    // Titles where History reads them, and whether each has work out.
    for a in result.iter_mut().filter(|a| a.is_alive) {
        let Some(sid) = a.session_id.clone() else { continue };
        a.title = SessionScan::sidecar_title(&sid, &a.project_name(), inp.home);
        a.work_out = inp.procs.has_work_out(Some(&sid));
    }

    sort_rows(&mut result);
    result
}

/// `URL(fileURLWithPath:).deletingPathExtension().lastPathComponent`.
fn file_stem(path: &str) -> String {
    let last = last_path_component(path);
    match last.rfind('.') {
        Some(i) if i > 0 => last[..i].to_string(),
        _ => last,
    }
}

/// Pinned first, then by the effective bucket's rank, then the most
/// recently updated (none counting as the distant past).
///
/// Swift's `sort` is not stable, so rows equal on all three come in no fixed
/// order there; here they keep the order they were listed in.
pub fn sort_rows(rows: &mut [AgentSession]) {
    rows.sort_by(|a, b| {
        b.is_pinned
            .cmp(&a.is_pinned)
            .then(a.bucket().group_rank().cmp(&b.bucket().group_rank()))
            .then_with(|| {
                let (x, y) = (a.updated_at.unwrap_or(DISTANT_PAST), b.updated_at.unwrap_or(DISTANT_PAST));
                y.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal)
            })
    });
}

/// The session ids of the live rows (`lost(live:)`'s input).
pub fn live_session_ids(rows: &[AgentSession]) -> BTreeSet<String> {
    rows.iter().filter(|a| a.is_alive).filter_map(|a| a.session_id.clone()).collect()
}

/// What a session's tab wears: the name of the Projects row it is filed
/// under and that project's color (`VaultProjectService::tab_dress`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabDress {
    pub project: Option<String>,
    pub color: Option<String>,
}

/// `AgentsService.tabProject` and `tabColor`, read together.
pub type TabDresser = Arc<dyn Fn(&AgentSession) -> TabDress + Send + Sync>;

/// Each open tab's dot in WezTerm: the light of the live session in it, and
/// its project's name and color.
pub fn tab_lights(
    rows: &[AgentSession],
    attaches: &HashMap<String, Pane>,
    now: f64,
    dress: &dyn Fn(&AgentSession) -> TabDress,
) -> Vec<TabLight> {
    rows.iter()
        .filter(|a| a.is_alive)
        .filter_map(|a| {
            let pane = attaches.get(&attach_key(a)?)?;
            let TabDress { project, color } = dress(a);
            Some(TabLight {
                pane: pane.pane_id as u64,
                tab: pane.tab_title.clone(),
                light: a.light(now),
                cwd: a.cwd.clone(),
                project,
                color,
            })
        })
        .collect()
}

pub const NO_JOBS: &str = "No daemon jobs found in ~/.claude/jobs.";

/// `lastError` after a reload: no rows and nothing in the jobs folder.
pub fn no_jobs_error(rows: &[AgentSession], job_entries: &[String]) -> Option<String> {
    (rows.is_empty() && job_entries.is_empty()).then(|| NO_JOBS.to_string())
}

/// The MacBook sessions `reopenMacTabs` weighs: one per attach key, the
/// first row holding it.
pub fn mac_tabs(rows: &[AgentSession]) -> (Vec<wezterm::MacTab>, HashMap<String, AgentSession>) {
    let mut by_key: HashMap<String, AgentSession> = HashMap::new();
    let mut tabs = Vec::new();
    for a in rows {
        if !wezterm::reopens_on_mac(
            a.is_alive,
            a.gate_host(),
            a.gate_tmux.as_deref(),
            a.is_remote_control(),
            a.daemon_flags.as_deref(),
        ) {
            continue;
        }
        let Some(key) = attach_key(a) else { continue };
        if by_key.contains_key(&key) {
            continue;
        }
        by_key.insert(key.clone(), a.clone());
        tabs.push(wezterm::MacTab { key, started_at: a.created_at, has_tab: a.has_window() });
    }
    (tabs, by_key)
}

// MARK: The verbs

/// `dispatch(prompt:name:directory:)`'s arguments, else the error it shows.
/// Without a folder the daemon would root the session at the HUD's cwd, so
/// one is required; an empty name lets the daemon name it.
pub fn dispatch_args(prompt: &str, name: &str, directory: &str) -> Result<Vec<String>, String> {
    let p = trim_ws(prompt);
    if crate::sessions::char_count(p) < 4 {
        return Err("Prompt too short.".into());
    }
    if !Path::new(directory).is_dir() {
        return Err(format!("Dispatch target is not a directory: {directory}"));
    }
    let mut args = vec!["--bg".to_string()];
    let n = trim_ws(name);
    if !n.is_empty() {
        args.extend(["--name".to_string(), n.to_string()]);
    }
    args.push(p.to_string());
    Ok(args)
}

/// What a failed verb leaves in `lastError`.
pub fn verb_failure(args: &[String], output: &str) -> String {
    format!("claude {} failed: {}", args.first().map(String::as_str).unwrap_or(""), prefix(output, 160))
}

/// `AgentsService.runCapture`: `claude` (through `/usr/bin/env` when the
/// path is not absolute) with stdout and stderr together, capped, in `cwd`
/// when one is given and not empty.
pub fn claude_capture(claude: &str, args: &[String], cwd: Option<&str>) -> (i32, String) {
    let cwd = cwd.filter(|c| !c.is_empty());
    if claude.starts_with('/') {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        run_capture_in(claude, &a, cwd)
    } else {
        let a: Vec<&str> = std::iter::once(claude).chain(args.iter().map(String::as_str)).collect();
        run_capture_in("/usr/bin/env", &a, cwd)
    }
}

fn claude_path(home: &str) -> String {
    resolve_claude(home, is_executable_file)
}

/// `AgentsService.stopAndWait`: `claude stop <id>`, the CLI's own stop, so
/// the session is recorded as stopped (resumable), never as crashed.
pub fn stop_and_wait(home: &str, id: &str) -> (i32, String) {
    claude_capture(&claude_path(home), &["stop".to_string(), id.to_string()], None)
}

// MARK: The reaper

/// How long a dead session in a state that is not terminal is kept before
/// the reaper treats it as debris: 2 days (2026-07-23). `claude rm` leaves
/// the transcript byte-identical, so this only bounds `respawn`-ability.
pub const STALE_REAP_AGE: f64 = 2.0 * 24.0 * 60.0 * 60.0;

/// The reaper runs when the tab opens at most hourly.
pub const REAP_EVERY: f64 = 3600.0;

/// `start`'s test: never reaped, or more than an hour ago.
pub fn reap_due(last_reap_at: Option<f64>, now: f64) -> bool {
    last_reap_at.map_or(true, |t| now - t > REAP_EVERY)
}

/// `reapable`: the ids of the rows the reaper would delete now.
pub fn reapable(agents: &[AgentSession], now: f64) -> Vec<String> {
    let cutoff = now - STALE_REAP_AGE;
    agents.iter().filter(|a| a.is_stale_debris(cutoff)).map(|a| a.id.clone()).collect()
}

/// `staleDebrisIDs(olderThan:)`: the same rule read off the jobs folder
/// alone (the state, the roster, the pins, an existing worktree, the last
/// update else the creation), with no `ps` and no transcript reads.
pub fn stale_debris_ids(
    jobs: &[(String, serde_json::Map<String, Value>)],
    alive: &BTreeMap<String, RosterWorker>,
    pins: &HashSet<String>,
    cutoff: f64,
) -> Vec<String> {
    jobs.iter()
        .filter(|(id, s)| {
            AgentSession::is_stale_debris_rule(
                string_of(s, "state").unwrap_or("unknown"),
                alive.contains_key(id),
                pins.contains(id),
                existing_worktree(s).as_deref(),
                s.get("updatedAt").and_then(snapshot::parse_date).or_else(|| s.get("createdAt").and_then(snapshot::parse_date)),
                cutoff,
            )
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// What a sweep with failures leaves in `lastError`.
pub fn reap_failure(failures: &[String], total: usize) -> Option<String> {
    if failures.is_empty() {
        return None;
    }
    let first: Vec<&str> = failures.iter().take(3).map(String::as_str).collect();
    Some(format!("Reap: {} of {total} failed ({})", failures.len(), first.join(", ")))
}

/// `reapStaleAtLaunch`: the sweep entirely off the caller's thread, from the
/// jobs folder, `claude rm` for each stale id in turn. Returns the thread.
pub fn reap_stale_at_launch(home: String) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (_, jobs) = read_jobs(&home);
        let alive = snapshot::read_roster(&SystemSource, &snapshot::claude_dir(&home)).workers;
        let pins = read_pins(&pins_file(&home));
        let doomed = stale_debris_ids(&jobs, &alive, &pins, now() - STALE_REAP_AGE);
        if doomed.is_empty() {
            return;
        }
        crate::log::info("AgentsService", &format!("Launch sweep: reaping {} stale agent sessions", doomed.len()));
        let claude = claude_path(&home);
        for id in doomed {
            let _ = claude_capture(&claude, &["rm".to_string(), id], None);
        }
    })
}

// MARK: Ending a session through its gate

/// `AgentsService.end(sessionId:onIMac:)`'s program and arguments: the
/// gate's `end` over ssh on the iMac, `~/bin/pi-gate` here.
pub fn end_command(session_id: &str, on_imac: bool, home: &str) -> (String, Vec<String>) {
    if on_imac {
        let args = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", IMAC_SSH_HOST]
            .map(String::from)
            .into_iter()
            .chain([format!("{IMAC_GATE_PATH} end {}", shell_quote(session_id))])
            .collect();
        ("/usr/bin/ssh".into(), args)
    } else {
        (format!("{home}/bin/pi-gate"), vec!["end".into(), session_id.into()])
    }
}

/// Stop a live session through its machine's gate, which closes its tmux
/// pane, `claude stop`s a background one, or signals it, and waits until it
/// has stopped. None when it stopped, else the gate's reason. Blocks up to
/// about ten seconds.
pub fn end(programs: &dyn Programs, session_id: &str, on_imac: bool, home: &str) -> Option<String> {
    let (program, args) = end_command(session_id, on_imac, home);
    match programs.run(&program, &args, None, None) {
        Ok((status, stdout)) => imac_launcher::end_failure(status, &stdout),
        Err(e) => Some(format!("the gate could not start: {e}")),
    }
}

// MARK: Session links

pub const LINK_UNREADABLE_TITLE: &str = "The HUD cannot open this link";
pub const LINK_NOT_OPENED_TITLE: &str = "The session did not open";

/// The detail of the alert for a link that is not a session link.
pub fn link_unreadable_detail(url: &str) -> String {
    format!(
        "A session link is loupe://session/imac/<name> or loupe://session/mac/<name>, the name a pi-gate session name.\n\n{url}"
    )
}

/// The row a link opens: the session's own gate row, else, on the MacBook,
/// the line another source gave the same session (`held`, the session id
/// the gate's record of that tmux session holds).
pub fn link_row<'a>(
    agents: &'a [AgentSession],
    host: SessionHost,
    tmux: &str,
    held: Option<&str>,
) -> Option<&'a AgentSession> {
    agents
        .iter()
        .find(|a| a.gate_host() == Some(host) && a.gate_tmux.as_deref() == Some(tmux))
        .or_else(|| {
            if host != SessionHost::Mac {
                return None;
            }
            agents.iter().find(|a| {
                a.is_alive && a.gate_host().is_none() && a.session_id.is_some() && a.session_id.as_deref() == held
            })
        })
}

// MARK: The service

/// What the service is given: its effects, each behind its own interface.
pub struct AgentsDeps {
    pub home: String,
    pub cli: Arc<dyn WezTermCli>,
    pub workspace: Arc<dyn Workspace>,
    /// ssh and the gate (`end`, the iMac's `adopt`).
    pub programs: Arc<dyn Programs>,
    pub gate_live: Arc<GateLive>,
    pub host_procs: HostProcs,
    /// The process table as `ps` gives it now.
    pub process_table: Arc<dyn Fn() -> ProcessTable + Send + Sync>,
    /// Loupe's running app: its pid and launch date, nil when it is not
    /// running. `NSRunningApplication`'s, so the AppKit layer gives it
    /// (slice V).
    pub loupe_launch: Arc<dyn Fn() -> Option<(i32, f64)> + Send + Sync>,
}

/// What Swift publishes.
#[derive(Clone, Debug, Default)]
pub struct AgentsState {
    pub agents: Vec<AgentSession>,
    pub last_error: Option<String>,
    pub last_refresh: Option<f64>,
    pub last_reap_at: Option<f64>,
    /// Process trees no live session owns (`HostProcs.lost`).
    pub lost_trees: Vec<StrayTree>,
}

#[derive(Clone)]
struct AttachCache {
    map: HashMap<String, Pane>,
    /// Each tab's number in the tab bar, by tab id.
    numbers: HashMap<i64, i64>,
    at: f64,
    /// Loupe answered with at least one pane.
    windowed: bool,
}

/// What one reading of the list found ([`AgentsService::read`]).
struct ReadRows {
    rows: Vec<AgentSession>,
    lost: Vec<StrayTree>,
    procs: HostProcsSnapshot,
    attaches: HashMap<String, Pane>,
    job_entries: Vec<String>,
}

#[derive(Default)]
struct Caches {
    attach: Option<AttachCache>,
    /// The Loupe run `reopenMacTabs` last served and the sessions given a
    /// tab in it.
    mac_tabs: Option<(String, BTreeSet<String>)>,
}

pub struct AgentsService {
    deps: AgentsDeps,
    me: Weak<AgentsService>,
    state: Mutex<AgentsState>,
    caches: Mutex<Caches>,
    lights: LightsPublisher,
    dresser: Mutex<Option<TabDresser>>,
    open_wait: Arc<IMacOpenWait>,
    poll: Mutex<Option<Arc<AtomicBool>>>,
    /// Held for the whole of a reload. Swift runs every reload on the main
    /// actor, one after another; here reloads come from the poll, the gate
    /// fetches' and the stops' threads and the verbs', so this lock keeps
    /// them in turn: an older list never overwrites a newer one, and two
    /// reloads never both open the same MacBook tab in `reopen_mac_tabs`.
    /// Nothing a reload calls runs a reload on its own thread (each `done`
    /// runs on a thread of its own), so it cannot deadlock.
    reloading: Mutex<()>,
    /// Told after each write of the published state, as SwiftUI's views
    /// observing the `@Published` properties redraw on each assignment.
    listeners: crate::observe::Listeners,
}

impl AgentsService {
    pub fn new(deps: AgentsDeps) -> Arc<Self> {
        let lights = LightsPublisher::new(&deps.home);
        Self::with_lights(deps, lights)
    }

    pub fn with_lights(deps: AgentsDeps, lights: LightsPublisher) -> Arc<Self> {
        Arc::new_cyclic(|me| AgentsService {
            deps,
            me: me.clone(),
            state: Mutex::new(AgentsState::default()),
            caches: Mutex::new(Caches::default()),
            lights,
            dresser: Mutex::new(None),
            open_wait: Arc::new(IMacOpenWait::new()),
            poll: Mutex::new(None),
            reloading: Mutex::new(()),
            listeners: crate::observe::Listeners::new(),
        })
    }

    pub fn state(&self) -> AgentsState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Names and colors the tabs from now on. Set by the shell, which also
    /// keeps the filing primed (`vault::tab_filing`).
    pub fn set_tab_dresser(&self, dresser: TabDresser) {
        *self.dresser.lock().unwrap_or_else(|e| e.into_inner()) = Some(dresser);
    }

    /// The iMac sessions whose open waits for their turn to end.
    pub fn open_wait(&self) -> &Arc<IMacOpenWait> {
        &self.open_wait
    }

    /// `objectWillChange`'s observers: `listener` runs, on the thread that
    /// wrote, after each write of the published state (a reload's list, an
    /// error). It is kept for the service's life.
    pub fn on_change(&self, listener: Arc<dyn Fn() + Send + Sync>) {
        self.listeners.add(listener);
    }

    /// One write of the published state, then the listeners, outside the
    /// state's lock so a listener may read it.
    fn publish(&self, write: impl FnOnce(&mut AgentsState)) {
        write(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()));
        self.listeners.notify();
    }

    fn set_error(&self, e: Option<String>) {
        self.publish(|st| st.last_error = e);
    }

    fn reload_later(&self) -> impl FnOnce() + Send + 'static {
        let me = self.me.clone();
        move || {
            if let Some(s) = me.upgrade() {
                s.reload();
            }
        }
    }

    /// `start`: a reload, a sweep when due, and the two second poll (a
    /// timer, since a folder watch cannot see writes to `jobs/<id>/state.json`).
    pub fn start(&self) {
        self.reload();
        let last = self.state.lock().unwrap_or_else(|e| e.into_inner()).last_reap_at;
        if reap_due(last, now()) {
            self.reap_stale();
        }
        let mut poll = self.poll.lock().unwrap_or_else(|e| e.into_inner());
        if poll.is_some() {
            return;
        }
        let stopped = Arc::new(AtomicBool::new(false));
        *poll = Some(stopped.clone());
        let me = self.me.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs_f64(POLL_INTERVAL));
            if stopped.load(Ordering::SeqCst) {
                return;
            }
            match me.upgrade() {
                Some(s) => s.reload(),
                None => return,
            }
        });
    }

    /// `stop()`: the poll ends.
    pub fn stop_polling(&self) {
        if let Some(flag) = self.poll.lock().unwrap_or_else(|e| e.into_inner()).take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn attach_scan(&self) -> AttachCache {
        if let Some(c) = &self.caches.lock().unwrap_or_else(|e| e.into_inner()).attach {
            if now() - c.at < ATTACH_SCAN_REUSE {
                return c.clone();
            }
        }
        let panes = wezterm::panes(&*self.deps.cli).unwrap_or_default();
        let map = scan_attaches(&panes, &(self.deps.process_table)());
        let scan = AttachCache { map, numbers: wezterm::tab_numbers(&panes), at: now(), windowed: !panes.is_empty() };
        self.caches.lock().unwrap_or_else(|e| e.into_inner()).attach = Some(scan.clone());
        scan
    }

    /// The rows as the files, the tabs and the gates' last answers give
    /// them now, and what they were read beside. Changes nothing.
    fn read(&self) -> ReadRows {
        let home = self.deps.home.clone();
        let alive = snapshot::read_roster(&SystemSource, &snapshot::claude_dir(&home)).workers;
        let pins = read_pins(&pins_file(&home));
        let AttachCache { map: attaches, numbers: tab_numbers, .. } = self.attach_scan();
        let cli_live = ClaudeSessionRecords::read_live(Path::new(&ClaudeSessionRecords::dir(&home)), &ClaudeSessionRecords::is_running);
        let (job_entries, jobs) = read_jobs(&home);
        let procs = self.deps.host_procs.cached();
        let gate = |h: SessionHost| self.deps.gate_live.cached(h);
        let rows = build_rows(&ReloadInputs {
            home: &home,
            alive: &alive,
            pins: &pins,
            attaches: &attaches,
            tab_numbers: &tab_numbers,
            cli_live: &cli_live,
            jobs: &jobs,
            gate: &gate,
            procs: &procs,
        });
        let lost = procs.lost(&live_session_ids(&rows));
        ReadRows { rows, lost, procs, attaches, job_entries }
    }

    /// The list read once and published, from the gates' answers already
    /// fetched, for `loupe-hud --render`: no poll starts, no light is
    /// written, no process is stopped, no tab is opened and no `claude` runs.
    pub fn load_read_only(&self) {
        let ReadRows { rows, lost, job_entries, .. } = self.read();
        let error = no_jobs_error(&rows, &job_entries);
        self.publish(|st| {
            st.lost_trees = lost;
            st.agents = rows;
            st.last_refresh = Some(now());
            st.last_error = error;
        });
    }

    /// `reload()`: the list read again, its tab lights published, the
    /// unneeded trees stopped, the MacBook tabs reopened for a new Loupe run.
    pub fn reload(&self) {
        let _in_turn = self.reloading.lock().unwrap_or_else(|e| e.into_inner());
        for host in SessionHost::ALL {
            self.deps.gate_live.refresh(host, false, Box::new(self.reload_later()));
        }
        self.deps.host_procs.refresh(self.reload_later());
        let ReadRows { rows, lost, procs, attaches, job_entries } = self.read();
        self.deps.host_procs.stop_unneeded(&lost, &procs.idle_services(), now(), self.reload_later());
        let t = now();
        let dresser = self.dresser.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let dress = |a: &AgentSession| dresser.as_ref().map(|d| d(a)).unwrap_or_default();
        self.lights.publish(&tab_lights(&rows, &attaches, t, &dress), t);
        self.publish(|st| {
            if st.lost_trees != lost {
                st.lost_trees = lost;
            }
            st.agents = rows.clone();
            st.last_refresh = Some(now());
        });
        self.reopen_mac_tabs(&rows);
        self.set_error(no_jobs_error(&rows, &job_entries));
    }

    /// `reopenMacTabs`: once a Loupe run, a tab for each live MacBook session
    /// LoupeHUD opens itself, acting only on a scan Loupe answered with a
    /// window after this run was launched.
    fn reopen_mac_tabs(&self, rows: &[AgentSession]) {
        let Some(scan) = self.caches.lock().unwrap_or_else(|e| e.into_inner()).attach.clone() else { return };
        if !scan.windowed {
            return;
        }
        let Some((pid, launched)) = (self.deps.loupe_launch)() else { return };
        if !(scan.at > launched) {
            return;
        }
        let run = wezterm::run_id(pid, launched);
        let file = wezterm::reopened_file(&self.deps.home);
        let before = {
            let mut c = self.caches.lock().unwrap_or_else(|e| e.into_inner());
            if c.mac_tabs.as_ref().map(|m| &m.0) != Some(&run) {
                c.mac_tabs = Some((run.clone(), wezterm::reopened(std::fs::read(&file).ok().as_deref(), &run)));
            }
            c.mac_tabs.as_ref().map(|m| m.1.clone()).unwrap_or_default()
        };
        let (tabs, by_key) = mac_tabs(rows);
        let (open, opened) = wezterm::reopen(&tabs, launched, &before);
        if opened == before {
            return;
        }
        self.caches.lock().unwrap_or_else(|e| e.into_inner()).mac_tabs = Some((run.clone(), opened.clone()));
        // `try?` in Swift: a write that fails is dropped.
        let data = wezterm::reopened_data(&run, &opened);
        let _ = crate::vault::write_atomically(&file, &String::from_utf8_lossy(&data));
        for key in open {
            if let Some(a) = by_key.get(&key) {
                crate::log::info("AgentsService", &format!("Reopening the tab of {} for this Loupe run", a.name));
                self.open(a);
            }
        }
    }

    /// Fire a `claude` verb on a thread, then reload once it returns.
    fn run(&self, args: Vec<String>, cwd: Option<String>) {
        let claude = claude_path(&self.deps.home);
        let me = self.me.clone();
        std::thread::spawn(move || {
            let (code, output) = claude_capture(&claude, &args, cwd.as_deref());
            let Some(s) = me.upgrade() else { return };
            if code != 0 {
                s.set_error(Some(verb_failure(&args, &output)));
            }
            s.reload();
        });
    }

    pub fn dispatch(&self, prompt: &str, name: &str, directory: &str) {
        match dispatch_args(prompt, name, directory) {
            Ok(args) => self.run(args, Some(directory.to_string())),
            Err(e) => self.set_error(Some(e)),
        }
    }

    pub fn stop(&self, id: &str) {
        self.run(vec!["stop".into(), id.into()], None);
    }

    pub fn respawn(&self, id: &str) {
        self.run(vec!["respawn".into(), id.into()], None);
    }

    pub fn remove(&self, id: &str) {
        self.run(vec!["rm".into(), id.into()], None);
    }

    /// `fetchLogs`: recent output for the logs sheet. Blocks.
    pub fn fetch_logs(&self, id: &str) -> String {
        claude_capture(&claude_path(&self.deps.home), &["logs".to_string(), id.to_string()], None).1
    }

    /// `reapStale()`: `claude rm` every stale row, in turn on one thread.
    /// Returns how many it will try.
    ///
    /// Kept from Swift: the log line says ">7d" while the age is two days.
    pub fn reap_stale(&self) -> usize {
        let doomed = reapable(&self.state().agents, now());
        if doomed.is_empty() {
            return 0;
        }
        crate::log::info("AgentsService", &format!("Reaping {} stale agent sessions (dead worker, non-terminal state, >7d)", doomed.len()));
        self.state.lock().unwrap_or_else(|e| e.into_inner()).last_reap_at = Some(now());
        let claude = claude_path(&self.deps.home);
        let me = self.me.clone();
        let count = doomed.len();
        std::thread::spawn(move || {
            let failures: Vec<String> = doomed
                .iter()
                .filter(|id| claude_capture(&claude, &["rm".to_string(), (*id).clone()], None).0 != 0)
                .cloned()
                .collect();
            let Some(s) = me.upgrade() else { return };
            if let Some(e) = reap_failure(&failures, doomed.len()) {
                s.set_error(Some(e));
            }
            s.reload();
        });
        count
    }

    /// `end(sessionId:onIMac:)` with this service's programs. Blocks.
    pub fn end(&self, session_id: &str, on_imac: bool) -> Option<String> {
        end(&*self.deps.programs, session_id, on_imac, &self.deps.home)
    }

    /// `HostProcs.reap` for a lost tree's stop control on the Projects tab
    /// (slice V4). Blocks. A stopped tree is dropped from the procs cache at
    /// once and the roster read again, so its line goes on the next publish;
    /// Swift leaves the line to the next poll, at most two seconds later.
    pub fn reap(&self, tree: &StrayTree) -> Option<String> {
        let failure = self.deps.host_procs.reap(tree);
        if failure.is_none() {
            self.reload();
        }
        failure
    }

    /// THE way the HUD puts Ben in a live session (Ben, 2026-11-03 and
    /// 2026-11-07): a tab already open comes forward (found by a scan made
    /// at the click), else a new tab; an iMac session's tab is Loupe's
    /// config's to open; a session the iMac's Remote Control server spawned
    /// is adopted into the gate's tmux first; a phone session of this Mac
    /// opens its claude.ai page. False when nothing could be opened.
    pub fn open(&self, a: &AgentSession) -> bool {
        let key = attach_key(a);
        let table = self.deps.process_table.clone();
        let find: Box<dyn Fn(&[Pane]) -> Option<Pane> + Send> =
            Box::new(move |panes| key.as_ref().and_then(|k| scan_attaches(panes, &table()).remove(k)));
        let dir = if a.cwd.is_empty() || !Path::new(&a.cwd).exists() { None } else { Some(a.cwd.clone()) };
        let home = &self.deps.home;
        if a.is_imac() {
            let Some(tmux) = &a.gate_tmux else { return self.adopt_and_open(a) };
            return wezterm::open_imac(&*self.deps.cli, &*self.deps.workspace, tmux, home, now());
        }
        if a.gate_host() == Some(SessionHost::Mac) {
            let Some(tmux) = &a.gate_tmux else { return false };
            let Some(argv) = wezterm::mac_gate_attach_argv(tmux) else { return false };
            let title = wezterm::mac_gate_tab_title(tmux, &a.cwd, &a.name, home);
            return wezterm::open(self.deps.cli.clone(), self.deps.workspace.clone(), title, argv, dir, find);
        }
        if let Some(url) = &a.remote_control_url {
            if self.deps.workspace.open(url) {
                return true;
            }
        }
        // A link Foundation cannot read was no URL in Swift, so the row had
        // no Remote Control link and opened as a daemon job does.
        if a.has_daemon_job() || a.remote_control_url.is_some() {
            if let Some(d) = &dir {
                super::terminal_service::pre_trust_folder(d, home);
            }
            let title = wezterm::mac_tab_title(&a.cwd, &a.name, home);
            let argv = wezterm::shell_argv(&format!("claude attach {}", a.id));
            return wezterm::open(self.deps.cli.clone(), self.deps.workspace.clone(), title, argv, dir, find);
        }
        self.deps.workspace.activate_loupe()
    }

    /// An iMac session with no terminal (the phone, claude.ai): the gate's
    /// `adopt` moves it into its tmux, waiting for a working turn to end; a
    /// second click on a waiting session calls the wait off.
    fn adopt_and_open(&self, a: &AgentSession) -> bool {
        let Some(sid) = a.session_id.clone() else { return false };
        let name = imac_launcher::resume_name(&last_path_component(&a.cwd), &sid);
        if self.open_wait.cancel(&sid) {
            return true;
        }
        let Some(flag) = self.open_wait.begin(&sid) else { return true };
        let me = self.me.clone();
        let programs = self.deps.programs.clone();
        let wait = self.open_wait.clone();
        let row_name = a.name.clone();
        std::thread::spawn(move || {
            let outcome = imac_launcher::adopt_when_idle(
                imac_launcher::ADOPT_RETRY_INTERVAL,
                || imac_launcher::adopt(&*programs, &name, &sid),
                || flag.is_set(),
                || wait.mark_waiting(&sid),
                |s| std::thread::sleep(std::time::Duration::from_secs_f64(s)),
            );
            let Some(outcome) = outcome else { return }; // called off by a second click
            wait.finish(&sid);
            let Some(s) = me.upgrade() else { return };
            match outcome {
                Outcome::Running(answer) => {
                    s.deps.gate_live.refresh(SessionHost::IMac, true, Box::new(|| {}));
                    wezterm::open_imac(&*s.deps.cli, &*s.deps.workspace, &imac_launcher::tab_title(&answer), &s.deps.home, now());
                }
                Outcome::NotOnIMac(reason) | Outcome::Failed(reason) => {
                    s.deps.workspace.alert("The session did not open on the iMac", &format!("{reason}\n\n{row_name}"));
                }
            }
        });
        true
    }

    /// `open(id:)`: for the Agents tab and the menu bar, which hold an id.
    pub fn open_id(&self, id: &str) -> bool {
        let found = self.state().agents.into_iter().find(|a| a.id == id);
        found.is_some_and(|a| self.open(&a))
    }

    /// `open(sessionLink:)`: the link's machine fetched fresh, the list read
    /// again, and its row opened as a click does; a malformed link, a
    /// session not running and a machine that did not answer each say so.
    /// Swift brings the HUD forward before each alert, which is what
    /// [`Workspace::link_alert`] does.
    pub fn open_session_link(&self, url: &str) {
        let Some(link) = SessionLink::parse(url) else {
            self.deps.workspace.link_alert(LINK_UNREADABLE_TITLE, &link_unreadable_detail(url));
            return;
        };
        let host = link.session_host();
        let me = self.me.clone();
        self.deps.gate_live.refresh(
            host,
            true,
            Box::new(move || {
                let Some(s) = me.upgrade() else { return };
                s.reload();
                let tmux = link.tmux_session();
                let held = s.deps.gate_live.cached(host).into_iter().find(|r| r.tmux_session().as_deref() == Some(tmux.as_str())).map(|r| r.session_id);
                let agents = s.state().agents;
                match link_row(&agents, host, &tmux, held.as_deref()) {
                    Some(a) => {
                        if !s.open(a) {
                            s.deps.workspace.link_alert(LINK_NOT_OPENED_TITLE, &format!("Loupe could not open a tab for {tmux}."));
                        }
                    }
                    None => {
                        let (message, detail) = link.not_found(s.deps.gate_live.answered(host));
                        s.deps.workspace.link_alert(&message, &detail);
                    }
                }
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::classifier::ProcRow;
    use crate::sessions::test_support::{set_mtime, TempDir};
    use serde_json::json;

    fn pane(pane_id: i64, tab_id: i64, title: &str, tty: Option<&str>) -> Pane {
        Pane { window_id: 1, tab_id, pane_id, tab_title: title.into(), tty_name: tty.map(String::from) }
    }

    fn row(pid: i64, tty: &str, command: &str) -> ProcRow {
        ProcRow { pid, ppid: 1, rss_kb: 0, elapsed: 0.0, tty: tty.into(), command: command.into() }
    }

    fn agent(id: &str) -> AgentSession {
        AgentSession { id: id.into(), name: id.into(), raw_state: "idle".into(), ..Default::default() }
    }

    #[test]
    fn a_gate_sessions_key_names_its_machine_and_a_daemon_sessions_its_id() {
        assert_eq!(gate_attach_key(SessionHost::IMac, "rc-a"), "imac-tmux:rc-a");
        assert_eq!(gate_attach_key(SessionHost::Mac, "rc-a"), "mac-tmux:rc-a");
        assert_eq!(attach_key(&agent("job1")), Some("job1".into()));
        let mut g = agent("imac:x");
        g.template = Some(AgentSession::gate_template(SessionHost::IMac).into());
        assert_eq!(attach_key(&g), None);
        g.gate_tmux = Some("rc-b".into());
        assert_eq!(attach_key(&g), Some("imac-tmux:rc-b".into()));
    }

    #[test]
    fn the_scan_files_attach_clients_and_the_macbook_gates_attach_by_terminal() {
        let panes = vec![
            pane(10, 1, "a", Some("/dev/ttys001")),
            pane(11, 2, "b", Some("/dev/ttys002")),
            pane(12, 3, "rc-x", Some("/dev/ttys003")),
        ];
        let table = ProcessTable::new(vec![
            row(100, "ttys001", "claude attach abc12345"),
            row(101, "ttys002", "/opt/homebrew/bin/tmux -L pi-gate attach -t =rc-mine"),
            row(102, "??", "claude attach 0000aaaa"),
            row(103, "", "claude attach 1111bbbb"),
        ]);
        let map = scan_attaches(&panes, &table);
        assert_eq!(map.get("abc12345").map(|p| p.pane_id), Some(10));
        assert_eq!(map.get("mac-tmux:rc-mine").map(|p| p.pane_id), Some(11));
        assert_eq!(map.get("imac-tmux:rc-x").map(|p| p.pane_id), Some(12));
        assert!(!map.contains_key("0000aaaa") && !map.contains_key("1111bbbb"));
        assert!(scan_attaches(&[], &table).is_empty());
    }

    #[test]
    fn a_name_falls_back_from_the_state_to_the_intent_the_prompt_the_project_and_the_id() {
        let d = TempDir::new("agents-name");
        let t = d.path().join("t.jsonl");
        std::fs::write(
            &t,
            [
                json!({"type": "summary"}).to_string(),
                json!({"type": "user", "message": {"content": "<command-name>x</command-name>"}}).to_string(),
                json!({"type": "user", "message": {"content": [{"type": "image"}, {"type": "text", "text": "  fix the\nmap  "}]}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let tp = t.to_string_lossy().into_owned();
        assert_eq!(resolve_name("id", Some("  Named "), "intent", Some(&tp), "p", None), "Named");
        assert_eq!(resolve_name("id", Some(" "), &"i".repeat(80), None, "p", None), "i".repeat(60));
        assert_eq!(resolve_name("id", None, "", Some(&tp), "p", None), "fix the map");
        assert_eq!(resolve_name("id", None, "", None, "p", None), "p · bg");
        assert_eq!(resolve_name("id", None, "", None, "p", Some("phone")), "p · phone");
        assert_eq!(resolve_name("id", None, "", None, "", None), "id");
    }

    #[test]
    fn the_first_prompt_reads_role_type_or_the_messages_role() {
        let d = TempDir::new("agents-prompt");
        let p = d.path().join("t.jsonl");
        let check = |lines: &[Value]| {
            std::fs::write(&p, lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
            first_user_prompt(&p.to_string_lossy())
        };
        assert_eq!(check(&[json!({"role": "user", "content": "a b"})]), Some("a b".into()));
        assert_eq!(check(&[json!({"type": "human", "content": "hi"})]), Some("hi".into()));
        assert_eq!(check(&[json!({"message": {"role": "user", "content": "m"}})]), Some("m".into()));
        assert_eq!(check(&[json!({"role": "assistant", "content": "no"})]), None);
        // A content key holding null wins over the message's content.
        assert_eq!(check(&[json!({"role": "user", "content": null, "message": {"content": "m"}})]), None);
        // An array with anything but dictionaries is no content.
        assert_eq!(check(&[json!({"role": "user", "content": ["x", {"type": "text", "text": "t"}]})]), None);
    }

    #[test]
    fn a_cut_inside_a_character_at_16_kb_loses_the_whole_prompt() {
        let d = TempDir::new("agents-cut");
        let p = d.path().join("t.jsonl");
        let mut text = json!({"role": "user", "content": "first"}).to_string();
        text.push('\n');
        while text.len() < 16383 {
            text.push('a');
        }
        text.push('é');
        std::fs::write(&p, &text).unwrap();
        assert_eq!(first_user_prompt(&p.to_string_lossy()), None);
        std::fs::write(&p, &text[..16383]).unwrap();
        assert_eq!(first_user_prompt(&p.to_string_lossy()), Some("first".into()));
    }

    #[test]
    fn pins_are_a_list_of_strings_only() {
        let d = TempDir::new("agents-pins");
        let p = d.path().join("pins.json");
        std::fs::write(&p, r#"["a","b"]"#).unwrap();
        assert_eq!(read_pins(&p), HashSet::from(["a".to_string(), "b".to_string()]));
        std::fs::write(&p, r#"["a",1]"#).unwrap();
        assert!(read_pins(&p).is_empty());
        assert!(read_pins(&d.path().join("none")).is_empty());
    }

    fn write_job(home: &Path, id: &str, state: Value) {
        let dir = home.join(".claude/jobs").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    }

    fn record(pid: i64, sid: &str) -> ClaudeSessionRecord {
        ClaudeSessionRecord::new(pid, sid)
    }

    fn rows_of(
        home: &str,
        alive: &BTreeMap<String, RosterWorker>,
        attaches: &HashMap<String, Pane>,
        cli_live: &[ClaudeSessionRecord],
        gate: &dyn Fn(SessionHost) -> Vec<ClaudeSessionRecord>,
        procs: &HostProcsSnapshot,
    ) -> Vec<AgentSession> {
        let (_, jobs) = read_jobs(home);
        build_rows(&ReloadInputs {
            home,
            alive,
            pins: &read_pins(&pins_file(home)),
            attaches,
            tab_numbers: &wezterm::tab_numbers(&attaches.values().cloned().collect::<Vec<_>>()),
            cli_live,
            jobs: &jobs,
            gate,
            procs,
        })
    }

    #[test]
    fn a_held_jobs_state_is_the_clis_and_a_dead_ones_its_state_file() {
        let d = TempDir::new("agents-jobs");
        let home = d.str();
        let transcript = d.path().join("abc-sid.jsonl");
        std::fs::write(&transcript, "").unwrap();
        set_mtime(&transcript, 1_700_000_000.0);
        let worktree = d.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        write_job(
            d.path(),
            "live1",
            json!({"state": "blocked", "detail": "old", "cwd": "/w/proj", "tempo": "fast",
                   "inFlight": {"tasks": 2}, "sessionId": "s-live", "updatedAt": 1000.0,
                   "worktreePath": worktree.to_string_lossy(), "respawnFlags": ["--remote-control"]}),
        );
        write_job(
            d.path(),
            "dead1",
            json!({"state": "idle", "output": {"result": "done it"}, "tempo": "slow", "inFlight": {"tasks": 3},
                   "linkScanPath": transcript.to_string_lossy(), "worktreePath": "/no/such/worktree",
                   "createdAt": 5000.0, "updatedAt": 6000.0, "respawnFlags": ["a", 1]}),
        );
        std::fs::create_dir_all(d.path().join(".claude/jobs/broken")).unwrap();
        let mut alive = BTreeMap::new();
        alive.insert(
            "live1".to_string(),
            RosterWorker { short: "live1".into(), pid: Some(42), repl_pid: None, cwd: Some("/roster".into()), session_id: None },
        );
        let mut cli = record(42, "s-live");
        cli.status = Some("shell".into());
        cli.waiting_for = Some("approve".into());
        cli.updated_at = Some(9000.0);
        let mut attaches = HashMap::new();
        attaches.insert("live1".to_string(), pane(1, 1, "proj", None));
        let rows = rows_of(&home, &alive, &attaches, &[cli], &|_| vec![], &HostProcsSnapshot::default());
        assert_eq!(rows.len(), 2);
        let live = rows.iter().find(|a| a.id == "live1").unwrap();
        assert!(live.is_alive && live.is_open && live.in_shell);
        assert_eq!(live.pid, Some(42));
        assert_eq!(live.detail, "approve");
        assert_eq!(live.tempo, None);
        assert_eq!(live.in_flight_tasks, 0);
        assert_eq!(live.updated_at, Some(9000.0));
        assert_eq!(live.cwd, "/w/proj");
        assert_eq!(live.name, "proj · bg");
        assert_eq!((live.attached_tab.as_deref(), live.tab_number), (Some("proj"), Some(1)));
        assert_eq!(live.worktree_path, Some(worktree.to_string_lossy().into_owned()));
        assert_eq!(live.daemon_flags, Some(vec!["--remote-control".to_string()]));
        let dead = rows.iter().find(|a| a.id == "dead1").unwrap();
        assert!(!dead.is_alive && !dead.is_open);
        assert_eq!(dead.raw_state, "idle");
        assert_eq!(dead.detail, "done it");
        assert_eq!(dead.tempo.as_deref(), Some("slow"));
        assert_eq!(dead.in_flight_tasks, 3);
        assert_eq!(dead.session_id.as_deref(), Some("abc-sid"));
        assert_eq!(dead.transcript_mtime, Some(1_700_000_000.0));
        assert_eq!(dead.worktree_path, None);
        assert_eq!(dead.daemon_flags, None);
        assert_eq!(dead.created_at, Some(5.0));
        assert_eq!(dead.name, "dead1");
    }

    #[test]
    fn a_phone_session_and_the_gates_sessions_get_lines_of_their_own() {
        let d = TempDir::new("agents-gate");
        let home = d.str();
        let mut phone = record(7, "s-phone");
        phone.bridge_session_id = Some("bridge1".into());
        phone.entrypoint = Some("sdk-cli".into());
        phone.kind = Some("interactive".into());
        phone.cwd = format!("{home}/Projects/app");
        let gate = |h: SessionHost| -> Vec<ClaudeSessionRecord> {
            let mut r = record(1, if h == SessionHost::IMac { "s-imac" } else { "s-phone" });
            r.kind = Some("interactive".into());
            r.cwd = format!("{}/Projects/tv", SessionHost::IMAC_HOME);
            r.tmux = Some("rc-tv:0".into());
            r.tmux_server = Some("pi-gate".into());
            vec![r]
        };
        let mut attaches = HashMap::new();
        attaches.insert("imac-tmux:rc-tv".to_string(), pane(3, 3, "rc-tv", None));
        let rows = rows_of(&home, &BTreeMap::new(), &attaches, &[phone], &gate, &HostProcsSnapshot::default());
        // The MacBook gate's record of the phone session is not listed twice.
        assert_eq!(rows.len(), 2, "{rows:?}");
        let p = rows.iter().find(|a| a.id == "s-phone").unwrap();
        assert_eq!(p.template.as_deref(), Some("remote-control"));
        assert_eq!(p.remote_control_url.as_deref(), Some("https://claude.ai/code/bridge1"));
        assert_eq!(p.name, "app · phone");
        assert!(p.is_alive && p.is_open);
        let i = rows.iter().find(|a| a.id == "imac:s-imac").unwrap();
        assert_eq!(i.cwd, format!("{home}/Projects/tv"));
        assert_eq!(i.name, "rc-tv");
        assert_eq!(i.gate_tmux.as_deref(), Some("rc-tv"));
        assert_eq!((i.attached_tab.as_deref(), i.tab_number), (Some("rc-tv"), Some(1)));
        assert_eq!(i.pid, None);
        assert!(i.is_imac());
    }

    #[test]
    fn rows_sort_pinned_then_by_bucket_then_newest_first() {
        let mut a = agent("a");
        a.updated_at = Some(1.0);
        let mut b = agent("b");
        b.updated_at = Some(2.0);
        let mut c = agent("c");
        c.is_pinned = true;
        let mut rows = vec![a, b, c];
        sort_rows(&mut rows);
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["c", "b", "a"]);
    }

    #[test]
    fn only_live_rows_in_an_open_tab_get_a_light() {
        let mut live = agent("live");
        live.is_alive = true;
        live.cwd = "/p".into();
        let dead = agent("dead");
        let mut attaches = HashMap::new();
        attaches.insert("live".to_string(), pane(5, 1, "t", None));
        attaches.insert("dead".to_string(), pane(6, 2, "u", None));
        let dress = |_: &AgentSession| TabDress { project: Some("P".into()), color: Some("#102030".into()) };
        let lights = tab_lights(&[live.clone(), dead], &attaches, 100.0, &dress);
        assert_eq!(
            lights,
            vec![TabLight {
                pane: 5,
                tab: "t".into(),
                light: live.light(100.0),
                cwd: "/p".into(),
                project: Some("P".into()),
                color: Some("#102030".into()),
            }]
        );
    }

    #[test]
    fn no_rows_and_an_empty_jobs_folder_say_so() {
        assert_eq!(no_jobs_error(&[], &[]), Some(NO_JOBS.to_string()));
        assert_eq!(no_jobs_error(&[], &["pins.json".to_string()]), None);
        assert_eq!(no_jobs_error(&[agent("a")], &[]), None);
    }

    #[test]
    fn a_dispatch_needs_a_prompt_of_four_characters_and_a_folder() {
        let d = TempDir::new("agents-dispatch");
        let dir = d.str();
        assert_eq!(dispatch_args("  abc ", "", &dir), Err("Prompt too short.".into()));
        assert_eq!(dispatch_args("abcd", "", "/no/such"), Err("Dispatch target is not a directory: /no/such".into()));
        assert_eq!(dispatch_args(" do it ", "", &dir), Ok(vec!["--bg".to_string(), "do it".to_string()]));
        assert_eq!(dispatch_args("do it", " n ", &dir).unwrap(), ["--bg", "--name", "n", "do it"]);
        assert_eq!(verb_failure(&["stop".to_string()], &"x".repeat(200)), format!("claude stop failed: {}", "x".repeat(160)));
    }

    #[test]
    fn a_claude_that_is_not_a_path_runs_through_env_in_its_folder() {
        let d = TempDir::new("agents-capture");
        let dir = d.str();
        let (code, out) = claude_capture("pwd", &[], Some(&dir));
        assert_eq!(code, 0);
        assert_eq!(trim_ws(&out), std::fs::canonicalize(d.path()).unwrap().to_string_lossy());
        let (code, out) = claude_capture("/bin/sh", &["-c".into(), "echo out; echo err >&2; exit 3".into()], Some(""));
        assert_eq!(code, 3);
        assert!(out.contains("out") && out.contains("err"));
    }

    #[test]
    fn stale_debris_is_dead_unpinned_without_a_worktree_and_old() {
        let d = TempDir::new("agents-reap");
        let home = d.str();
        write_job(d.path(), "old", json!({"state": "idle", "updatedAt": 100.0}));
        write_job(d.path(), "old-created", json!({"createdAt": 100.0}));
        write_job(d.path(), "new", json!({"state": "idle", "updatedAt": 900_000_000.0}));
        write_job(d.path(), "pinned", json!({"state": "idle", "updatedAt": 100.0}));
        write_job(d.path(), "alive", json!({"state": "idle", "updatedAt": 100.0}));
        write_job(d.path(), "wt", json!({"state": "idle", "updatedAt": 100.0, "worktreePath": home.clone()}));
        write_job(d.path(), "gone-wt", json!({"state": "idle", "updatedAt": 100.0, "worktreePath": "/no/such"}));
        let (_, jobs) = read_jobs(&home);
        let mut alive = BTreeMap::new();
        alive.insert("alive".to_string(), RosterWorker { short: "alive".into(), pid: None, repl_pid: None, cwd: None, session_id: None });
        let pins = HashSet::from(["pinned".to_string()]);
        // Numeric dates are milliseconds: 100 is 0.1 s, the new job 900,000 s.
        let ids = stale_debris_ids(&jobs, &alive, &pins, 500_000.0);
        assert_eq!(ids, ["gone-wt", "old", "old-created"]);
        assert!(reap_due(None, 0.0));
        assert!(!reap_due(Some(1000.0), 4600.0));
        assert!(reap_due(Some(1000.0), 4601.0));
        assert_eq!(reap_failure(&[], 3), None);
        let f: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        assert_eq!(reap_failure(&f, 9), Some("Reap: 4 of 9 failed (a, b, c)".into()));
    }

    #[test]
    fn reapable_rows_apply_the_two_day_grace() {
        let mut old = agent("old");
        old.updated_at = Some(0.0);
        let mut fresh = agent("fresh");
        fresh.updated_at = Some(STALE_REAP_AGE);
        assert_eq!(reapable(&[old, fresh], STALE_REAP_AGE + 1.0), ["old"]);
    }

    #[test]
    fn the_gates_end_runs_over_ssh_on_the_imac_and_from_home_here() {
        let (p, a) = end_command("it's", true, "/Users/x");
        assert_eq!(p, "/usr/bin/ssh");
        assert_eq!(a[..5], ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", IMAC_SSH_HOST]);
        assert_eq!(a[5], format!("{IMAC_GATE_PATH} end {}", shell_quote("it's")));
        assert_eq!(end_command("s1", false, "/Users/x"), ("/Users/x/bin/pi-gate".into(), vec!["end".into(), "s1".into()]));
    }

    struct FakeGate(Result<(i32, Vec<u8>), String>, Mutex<Vec<(String, Vec<String>, bool)>>);

    impl Programs for FakeGate {
        fn run(&self, program: &str, args: &[String], input: Option<&[u8]>, _cwd: Option<&str>) -> Result<(i32, Vec<u8>), String> {
            self.1.lock().unwrap().push((program.into(), args.to_vec(), input.is_some()));
            self.0.clone()
        }
    }

    #[test]
    fn an_end_reads_the_gates_answer_and_a_gate_that_cannot_start_says_so() {
        let ok = FakeGate(Ok((0, br#"{"stopped": true}"#.to_vec())), Mutex::new(vec![]));
        assert_eq!(end(&ok, "s1", false, "/h"), imac_launcher::end_failure(0, br#"{"stopped": true}"#));
        assert_eq!(ok.1.lock().unwrap()[0], ("/h/bin/pi-gate".to_string(), vec!["end".to_string(), "s1".to_string()], false));
        let gone = FakeGate(Err("No such file".into()), Mutex::new(vec![]));
        assert_eq!(end(&gone, "s1", true, "/h"), Some("the gate could not start: No such file".into()));
    }

    #[test]
    fn a_link_opens_its_gate_row_else_on_the_macbook_the_row_holding_its_session() {
        let mut g = agent("mac:s1");
        g.template = Some(AgentSession::gate_template(SessionHost::Mac).into());
        g.gate_tmux = Some("rc-a".into());
        let mut job = agent("job");
        job.is_alive = true;
        job.session_id = Some("s2".into());
        let rows = vec![g, job];
        assert_eq!(link_row(&rows, SessionHost::Mac, "rc-a", None).map(|a| a.id.as_str()), Some("mac:s1"));
        assert_eq!(link_row(&rows, SessionHost::Mac, "rc-b", Some("s2")).map(|a| a.id.as_str()), Some("job"));
        assert_eq!(link_row(&rows, SessionHost::IMac, "rc-b", Some("s2")), None);
        assert_eq!(link_row(&rows, SessionHost::Mac, "rc-b", None), None);
        assert!(link_unreadable_detail("loupe://x").ends_with("\n\nloupe://x"));
    }

    #[test]
    fn macbook_tabs_are_weighed_once_per_key() {
        let mut a = agent("mac:s1");
        a.is_alive = true;
        a.template = Some(AgentSession::gate_template(SessionHost::Mac).into());
        a.gate_tmux = Some("rc-a".into());
        a.created_at = Some(10.0);
        let mut b = a.clone();
        b.id = "mac:s2".into();
        let (tabs, by_key) = mac_tabs(&[a, b]);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].key, "mac-tmux:rc-a");
        assert_eq!(tabs[0].started_at, Some(10.0));
        assert_eq!(by_key["mac-tmux:rc-a"].id, "mac:s1");
    }

    /// A command line whose `list` takes a while and counts how many run
    /// at once.
    #[derive(Default)]
    struct SlowCli {
        inside: Mutex<(usize, usize)>,
    }

    impl WezTermCli for SlowCli {
        fn is_installed(&self) -> bool {
            true
        }
        fn run(&self, _args: &[String]) -> Option<Vec<u8>> {
            {
                let mut n = self.inside.lock().unwrap();
                n.0 += 1;
                n.1 = n.1.max(n.0);
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            self.inside.lock().unwrap().0 -= 1;
            Some(b"[]".to_vec())
        }
        fn run_input(&self, _args: &[String], _input: &[u8]) -> Option<String> {
            None
        }
    }

    struct NoGate;

    impl crate::procs::gate::GateRunner for NoGate {
        fn run_gate(&self, _h: SessionHost, _a: &[String], _s: Option<&[u8]>, _t: std::time::Duration) -> Option<(i32, Vec<u8>)> {
            None
        }
    }

    struct NoWorkspace;

    impl Workspace for NoWorkspace {
        fn activate_loupe(&self) -> bool {
            false
        }
        fn open(&self, _url_or_path: &str) -> bool {
            true
        }
        fn alert(&self, _title: &str, _text: &str) {}
    }

    /// A workspace that reads only the links in `readable`, and records
    /// what it opened.
    struct LinkWorkspace {
        readable: Vec<&'static str>,
        opened: Mutex<Vec<String>>,
    }

    impl Workspace for LinkWorkspace {
        fn activate_loupe(&self) -> bool {
            false
        }
        fn open(&self, url_or_path: &str) -> bool {
            if !self.readable.contains(&url_or_path) {
                return false;
            }
            self.opened.lock().unwrap().push(url_or_path.into());
            true
        }
        fn alert(&self, _title: &str, _text: &str) {}
    }

    /// Loupe is not installed, so a daemon job cannot open.
    struct NoLoupe;

    impl WezTermCli for NoLoupe {
        fn is_installed(&self) -> bool {
            false
        }
        fn run(&self, _args: &[String]) -> Option<Vec<u8>> {
            None
        }
        fn run_input(&self, _args: &[String], _input: &[u8]) -> Option<String> {
            None
        }
    }

    #[test]
    fn a_phone_link_opens_in_the_browser_and_one_foundation_cannot_read_opens_as_a_daemon_job() {
        let home = TempDir::new("link-open");
        let workspace = Arc::new(LinkWorkspace { readable: vec!["https://claude.ai/code/b1"], opened: Mutex::new(vec![]) });
        let service = AgentsService::new(AgentsDeps {
            home: home.str(),
            cli: Arc::new(NoLoupe),
            workspace: workspace.clone(),
            programs: Arc::new(FakeGate(Err("none".into()), Mutex::new(vec![]))),
            gate_live: GateLive::new(Arc::new(NoGate)),
            host_procs: HostProcs::new(Arc::new(NoGate), home.str()),
            process_table: Arc::new(ProcessTable::default),
            loupe_launch: Arc::new(|| None),
        });
        let mut phone = agent("p1");
        phone.remote_control_url = Some("https://claude.ai/code/b1".into());
        assert!(service.open(&phone));
        assert_eq!(*workspace.opened.lock().unwrap(), ["https://claude.ai/code/b1"]);

        // Unreadable: Swift's row had no URL, so it took the daemon job's
        // way, which fails here since Loupe is not installed.
        phone.remote_control_url = Some("https://claude.ai/code/[unreadable".into());
        assert!(!service.open(&phone));
        assert_eq!(workspace.opened.lock().unwrap().len(), 1);
    }

    #[test]
    fn two_reloads_at_once_run_in_turn_as_on_swifts_main_actor() {
        let home = TempDir::new("reload-turn");
        let cli = Arc::new(SlowCli::default());
        let service = AgentsService::new(AgentsDeps {
            home: home.str(),
            cli: cli.clone(),
            workspace: Arc::new(NoWorkspace),
            programs: Arc::new(FakeGate(Err("none".into()), Mutex::new(vec![]))),
            gate_live: GateLive::new(Arc::new(NoGate)),
            host_procs: HostProcs::new(Arc::new(NoGate), home.str()),
            process_table: Arc::new(ProcessTable::default),
            loupe_launch: Arc::new(|| None),
        });
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let s = service.clone();
                std::thread::spawn(move || s.reload())
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(cli.inside.lock().unwrap().1, 1, "never two scans at once");
        assert!(service.state().last_refresh.is_some());
    }

    #[test]
    fn a_read_only_load_publishes_the_rows_and_writes_no_lights_file() {
        let home = TempDir::new("read-only-load");
        let deps = || AgentsDeps {
            home: home.str(),
            cli: Arc::new(NoLoupe),
            workspace: Arc::new(NoWorkspace),
            programs: Arc::new(FakeGate(Err("none".into()), Mutex::new(vec![]))),
            gate_live: GateLive::new(Arc::new(NoGate)),
            host_procs: HostProcs::new(Arc::new(NoGate), home.str()),
            process_table: Arc::new(ProcessTable::default),
            loupe_launch: Arc::new(|| None),
        };
        write_job(home.path(), "aaaa1111", json!({"state": "blocked", "cwd": "/w/maps", "name": "Maps"}));
        let lights = home.path().join("Library/Caches/Loupe/wezterm-lights.json");
        let service = AgentsService::new(deps());
        service.load_read_only();
        assert_eq!(service.state().agents.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["aaaa1111"]);
        assert!(!lights.exists());
        // A reload reads the same rows, and does write it.
        let live = AgentsService::new(deps());
        live.reload();
        assert_eq!(live.state().agents, service.state().agents);
        assert!(lights.exists());
    }

    #[test]
    fn each_reload_and_each_error_tells_the_listeners_after_the_state_is_written() {
        let home = TempDir::new("reload-listen");
        let service = AgentsService::new(AgentsDeps {
            home: home.str(),
            cli: Arc::new(NoLoupe),
            workspace: Arc::new(NoWorkspace),
            programs: Arc::new(FakeGate(Err("none".into()), Mutex::new(vec![]))),
            gate_live: GateLive::new(Arc::new(NoGate)),
            host_procs: HostProcs::new(Arc::new(NoGate), home.str()),
            process_table: Arc::new(ProcessTable::default),
            loupe_launch: Arc::new(|| None),
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (weak, log) = (Arc::downgrade(&service), seen.clone());
        service.on_change(Arc::new(move || {
            // The listener may read the state it is told about.
            let st = weak.upgrade().map(|s| s.state()).unwrap_or_default();
            log.lock().unwrap().push((st.last_refresh.is_some(), st.last_error));
        }));
        // A verb refused before it runs publishes its error at once.
        service.dispatch("", "", "");
        assert_eq!(*seen.lock().unwrap(), [(false, Some("Prompt too short.".to_string()))]);
        // The reload's own list comes next: the reloads its fetches start
        // wait for it to end.
        service.reload();
        let log = seen.lock().unwrap().clone();
        assert!(log.len() >= 2, "a reload tells the listeners");
        assert!(log[1].0, "the list is written before they are told");
    }
}
