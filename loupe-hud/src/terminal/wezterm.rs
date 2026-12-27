//! Loupe's WezTerm from the HUD (`enum WezTerm`): reading `wezterm cli
//! list`, finding the tab a session is in, the command lines it runs, the
//! lights file and the open request Loupe's config reads, and which Mac
//! sessions come back when Loupe starts. Ported from
//! helpers/LoupeHUD/Services/WezTermService.swift.
//!
//! The command line runs through [`WezTermCli`], whose real implementation
//! ([`SystemWezTerm`]) is `std::process`. Activating Loupe is AppKit's
//! ([`super::Workspace`]).
//!
//! Swift oddities kept, each noted where it is:
//! - Both JSON writers escape "/" as "\/", as `JSONSerialization` and
//!   `JSONEncoder` do by default; the readers (wezterm-gui, Lua, this
//!   crate) all read it back as "/".
//! - `waitForPanes` answers the last list it got even when no pane was
//!   ready, so an empty list after eight seconds still spawns a window.

use super::{Workspace, ASK_TAB_TITLE, ASK_TMUX_SESSION};
use crate::lights::TabLight;
use crate::procs::gate::{shell_quote, SessionHost};
use crate::sessions::host::GATE_TMUX_SERVER;
use crate::sessions::link::is_gate_name;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub const APP_PATH: &str = "/Applications/Loupe.app";
pub const CLI_PATH: &str = "/Applications/Loupe.app/Contents/MacOS/wezterm";
pub const BUNDLE_IDENTIFIER: &str = "com.bbdaniels.loupe";

/// One pane of `wezterm cli list --format json` (`WezTerm.Pane`). Swift's
/// ids are `Int`; WezTerm's are unsigned, so i64 holds every one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pane {
    pub window_id: i64,
    pub tab_id: i64,
    pub pane_id: i64,
    pub tab_title: String,
    #[serde(default)]
    pub tty_name: Option<String>,
}

impl Pane {
    pub fn ps_tty(&self) -> Option<String> {
        self.tty_name.as_deref().map(ps_tty)
    }
}

/// `WezTerm.parsePanes`.
pub fn parse_panes(data: &[u8]) -> Option<Vec<Pane>> {
    serde_json::from_slice(data).ok()
}

/// `WezTerm.tabNumbers`: each tab's number as the tab bar shows it, by tab
/// id: its place in its window, from 1, in the order `wezterm cli list` gives
/// the tabs, which is the bar's.
pub fn tab_numbers(panes: &[Pane]) -> HashMap<i64, i64> {
    let mut count: HashMap<i64, i64> = HashMap::new();
    let mut out = HashMap::new();
    for p in panes {
        out.entry(p.tab_id).or_insert_with(|| {
            let n = count.entry(p.window_id).or_insert(0);
            *n += 1;
            *n
        });
    }
    out
}

/// `WezTerm.psTTY`: the terminal as ps prints it, without "/dev/".
pub fn ps_tty(tty_name: &str) -> String {
    tty_name.strip_prefix("/dev/").unwrap_or(tty_name).to_string()
}

fn is_gate_session(session: &str) -> bool {
    session.strip_prefix("rc-").is_some_and(is_gate_name)
}

/// `WezTerm.openRequest(session:at:)`: the line Loupe's config reads to
/// open an iMac session's tab, the session and the time in milliseconds;
/// nil for anything not a gate session's name, since the config passes it
/// to ssh.
pub fn open_request(session: &str, at: f64) -> Option<String> {
    if !is_gate_session(session) {
        return None;
    }
    Some(format!("{session}\t{}\n", (at * 1000.0).round() as i64))
}

/// `WezTerm.macGateAttachArgv(session:)`: a MacBook gate session's tab runs
/// the gate's own attach, its target quoted (zsh reads a bare `=word` as a
/// command's path).
pub fn mac_gate_attach_argv(session: &str) -> Option<Vec<String>> {
    if !is_gate_session(session) {
        return None;
    }
    Some(shell_argv(&format!(
        "exec tmux -L {GATE_TMUX_SERVER} attach -t {}",
        shell_quote(&format!("={session}"))
    )))
}

/// `WezTerm.macTabTitle(project:)`: a Mac tab's title always has a space,
/// so it can never be taken for a tmux name.
pub fn mac_tab_title_for_project(project: &str) -> String {
    format!("{} (Mac)", if project.is_empty() { "Claude" } else { project })
}

/// `WezTerm.macTabTitle(cwd:name:home:)`: named for the folder, or, run
/// from the home folder (or no folder), for the session.
pub fn mac_tab_title(cwd: &str, name: &str, home: &str) -> String {
    use crate::vault::access::standardized;
    if cwd.is_empty() || standardized(cwd) == standardized(home) {
        return mac_tab_title_for_project(name);
    }
    mac_tab_title_for_project(&crate::procs::last_path_component(cwd))
}

/// `WezTerm.macGateTabTitle`: the session box's session is titled for the box.
pub fn mac_gate_tab_title(tmux: &str, cwd: &str, name: &str, home: &str) -> String {
    if tmux == ASK_TMUX_SESSION {
        ASK_TAB_TITLE.to_string()
    } else {
        mac_tab_title(cwd, name, home)
    }
}

/// `WezTerm.attaches`: each session's tab. A tab titled `rc-…` is an iMac
/// session's, filed under `imac_key(title)`; any other session is found by
/// the terminal its attach client runs on. The first pane wins each key.
pub fn attaches(
    panes: &[Pane],
    attach_clients: &[(String, String)],
    imac_key: impl Fn(&str) -> String,
) -> HashMap<String, Pane> {
    let mut out: HashMap<String, Pane> = HashMap::new();
    for p in panes.iter().filter(|p| p.tab_title.starts_with("rc-")) {
        out.entry(imac_key(&p.tab_title)).or_insert_with(|| p.clone());
    }
    let mut by_tty: HashMap<String, &Pane> = HashMap::new();
    for p in panes {
        if let Some(t) = p.ps_tty() {
            by_tty.entry(t).or_insert(p);
        }
    }
    for (short, tty) in attach_clients {
        if out.contains_key(short) {
            continue;
        }
        if let Some(p) = by_tty.get(tty) {
            out.insert(short.clone(), (*p).clone());
        }
    }
    out
}

/// `WezTerm.Step`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Focus { tab_id: i64 },
    Spawn { window_id: Option<i64> },
}

/// `WezTerm.plan`: focus the tab found, else spawn one in the first window.
pub fn plan(existing: Option<&Pane>, panes: &[Pane]) -> Step {
    match existing {
        Some(p) => Step::Focus { tab_id: p.tab_id },
        None => Step::Spawn { window_id: panes.first().map(|p| p.window_id) },
    }
}

fn cli(rest: &[&str]) -> Vec<String> {
    ["cli", "--no-auto-start"].iter().chain(rest).map(|s| s.to_string()).collect()
}

pub fn list_args() -> Vec<String> {
    cli(&["list", "--format", "json"])
}

pub fn spawn_args(argv: &[String], cwd: Option<&str>, window_id: Option<i64>) -> Vec<String> {
    let mut args = cli(&["spawn"]);
    match window_id {
        Some(w) => args.extend(["--window-id".to_string(), w.to_string()]),
        None => args.push("--new-window".into()),
    }
    if let Some(c) = cwd {
        args.extend(["--cwd".to_string(), c.to_string()]);
    }
    args.push("--".into());
    args.extend(argv.iter().cloned());
    args
}

pub fn set_tab_title_args(pane_id: i64, title: &str) -> Vec<String> {
    let mut a = cli(&["set-tab-title", "--pane-id"]);
    a.extend([pane_id.to_string(), title.to_string()]);
    a
}

pub fn activate_tab_args(tab_id: i64) -> Vec<String> {
    let mut a = cli(&["activate-tab", "--tab-id"]);
    a.push(tab_id.to_string());
    a
}

/// The text goes on stdin as a bracketed paste: no text argument, no
/// `--no-paste`, nothing that would press Return.
pub fn send_text_args(pane_id: i64) -> Vec<String> {
    let mut a = cli(&["send-text", "--pane-id"]);
    a.push(pane_id.to_string());
    a
}

pub fn activate_pane_args(pane_id: i64) -> Vec<String> {
    let mut a = cli(&["activate-pane", "--pane-id"]);
    a.push(pane_id.to_string());
    a
}

/// `WezTerm.cliEnvironment`: an inherited socket or pane would point the
/// command line at another WezTerm than Loupe's.
///
/// Generic over the text type so the real command passes
/// `std::env::vars_os()`: `std::env::vars()` panics on a name or value that
/// is not UTF-8, which would end the poll thread that lists the panes,
/// while Swift's `ProcessInfo` environment never traps. Such a variable is
/// passed on unchanged.
pub fn cli_environment<K, V>(env: impl IntoIterator<Item = (K, V)>) -> HashMap<K, V>
where
    K: AsRef<std::ffi::OsStr> + Eq + std::hash::Hash,
{
    env.into_iter()
        .filter(|(k, _)| {
            let k = k.as_ref();
            k != "WEZTERM_UNIX_SOCKET" && k != "WEZTERM_PANE"
        })
        .collect()
}

/// `WezTerm.paintCommand`: the tab paints its folder's color first.
pub const PAINT_COMMAND: &str = "/usr/bin/python3 ~/.config/wezterm/sessions.py --paint \"$PWD\" 2>/dev/null; ";

/// `WezTerm.shellArgv`: a command in a login zsh, with `CLAUDECODE` unset.
pub fn shell_argv(command: &str) -> Vec<String> {
    vec![
        "/bin/zsh".into(),
        "-l".into(),
        "-c".into(),
        format!("source ~/.zshrc 2>/dev/null; unset CLAUDECODE; {PAINT_COMMAND}{command}"),
    ]
}

/// JSON with each "/" escaped, as Foundation's encoders write it by default.
/// A "/" is only ever inside a string in JSON, so the text is safe to edit.
pub(crate) fn escape_slashes(json: String) -> String {
    json.replace('/', "\\/")
}

/// `WezTerm.lightsJSON`: `{"at": <whole seconds>, "tabs": [...]}`, keys
/// sorted, rows sorted by pane, "project" and "color" left out while
/// unknown. `Int(at)` cuts toward zero.
pub fn lights_json(tabs: &[TabLight], at: f64) -> String {
    let mut sorted = tabs.to_vec();
    sorted.sort_by_key(|t| t.pane);
    let rows: Vec<serde_json::Value> = sorted
        .iter()
        .map(|t| {
            let mut row = serde_json::json!({"pane": t.pane, "tab": t.tab, "light": t.light.name(), "cwd": t.cwd});
            for (key, value) in [("project", &t.project), ("color", &t.color)] {
                if let Some(v) = value {
                    row[key] = v.as_str().into();
                }
            }
            row
        })
        .collect();
    // serde_json's map is ordered by key (no preserve_order feature), which
    // is `.sortedKeys`.
    let obj = serde_json::json!({"at": at as i64, "tabs": rows});
    escape_slashes(obj.to_string())
}

/// `WezTerm.publishLights` and its `lastLights`: the file is written when
/// the tabs change and at least every 30 seconds, never more.
pub struct LightsPublisher {
    path: PathBuf,
    last: Mutex<Option<(Vec<TabLight>, f64)>>,
}

impl LightsPublisher {
    pub fn new(home: &str) -> Self {
        Self::at(crate::lights::path_under(Path::new(home)))
    }

    pub fn at(path: PathBuf) -> Self {
        Self { path, last: Mutex::new(None) }
    }

    /// True when the file was written.
    pub fn publish(&self, tabs: &[TabLight], now: f64) -> bool {
        let mut sorted = tabs.to_vec();
        sorted.sort_by_key(|t| t.pane);
        let mut last = self.last.lock().unwrap();
        if let Some((t, at)) = last.as_ref() {
            if *t == sorted && now - at < 30.0 {
                return false;
            }
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match crate::vault::write_atomically(&self.path, &lights_json(&sorted, now)) {
            Ok(()) => {
                *last = Some((sorted, now));
                true
            }
            Err(e) => {
                crate::log::error("WezTerm", &format!("WezTerm lights not written: {e}"));
                false
            }
        }
    }
}

// MARK: The command line

/// Loupe's `wezterm cli`.
pub trait WezTermCli: Send + Sync {
    /// `WezTerm.isInstalled`.
    fn is_installed(&self) -> bool;
    /// `WezTerm.run(_:)`: stdout when the command exits 0, else nil.
    fn run(&self, args: &[String]) -> Option<Vec<u8>>;
    /// `WezTerm.run(_:input:)`: `input` on stdin; nil on success, else why.
    fn run_input(&self, args: &[String], input: &[u8]) -> Option<String>;
}

/// The real command line, at [`CLI_PATH`] unless told otherwise.
pub struct SystemWezTerm {
    pub cli_path: String,
}

impl Default for SystemWezTerm {
    fn default() -> Self {
        Self { cli_path: CLI_PATH.into() }
    }
}

impl SystemWezTerm {
    fn command(&self, args: &[String]) -> Command {
        let mut c = Command::new(&self.cli_path);
        c.args(args).env_clear().envs(cli_environment(std::env::vars_os()));
        c
    }
}

impl WezTermCli for SystemWezTerm {
    fn is_installed(&self) -> bool {
        Path::new(&self.cli_path).exists()
    }

    fn run(&self, args: &[String]) -> Option<Vec<u8>> {
        let out = self
            .command(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        (crate::procs::monitor::termination_status(out.status) == 0).then_some(out.stdout)
    }

    fn run_input(&self, args: &[String], input: &[u8]) -> Option<String> {
        if !self.is_installed() {
            return Some(format!("Loupe is not installed at {APP_PATH}."));
        }
        let mut child = match self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return Some(format!("wezterm did not start: {e}")),
        };
        // stderr is read on its own thread so a full pipe cannot stall the
        // write, as Swift reads it on a global queue.
        let mut err = child.stderr.take().expect("piped stderr");
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = err.read_to_end(&mut bytes);
            bytes
        });
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
        let err_bytes = reader.join().unwrap_or_default();
        let status = child.wait().map(crate::procs::monitor::termination_status).unwrap_or(-1);
        if status == 0 {
            return None;
        }
        let message = crate::sessions::trim_ws(&String::from_utf8_lossy(&err_bytes)).to_string();
        Some(if message.is_empty() { format!("wezterm exited with status {status}.") } else { message })
    }
}

/// `WezTerm.sendText`: the text into a pane as a paste, then the pane
/// focused (a failure of that is only logged).
pub fn send_text(cli: &dyn WezTermCli, text: &str, pane_id: i64) -> Option<String> {
    if let Some(error) = cli.run_input(&send_text_args(pane_id), text.as_bytes()) {
        return Some(error);
    }
    if cli.run(&activate_pane_args(pane_id)).is_none() {
        crate::log::error("WezTerm", &format!("WezTerm did not activate pane {pane_id}"));
    }
    None
}

/// `WezTerm.panes()`.
pub fn panes(cli: &dyn WezTermCli) -> Option<Vec<Pane>> {
    if !cli.is_installed() {
        return None;
    }
    parse_panes(&cli.run(&list_args())?)
}

pub fn open_request_file(home: &str) -> PathBuf {
    Path::new(home).join("Library/Caches/Loupe/wezterm-open.txt")
}

/// `WezTerm.openIMac(session:)`: ask Loupe's config to open an iMac
/// session's tab (it is that tab's one opener), then bring Loupe forward.
pub fn open_imac(cli: &dyn WezTermCli, workspace: &dyn Workspace, session: &str, home: &str, now: f64) -> bool {
    if !cli.is_installed() {
        return false;
    }
    let Some(line) = open_request(session, now) else { return false };
    let path = open_request_file(home);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| crate::vault::write_atomically(&path, &line));
    if let Err(e) = written {
        crate::log::error("WezTerm", &format!("Loupe open request not written: {e}"));
        return false;
    }
    workspace.activate_loupe()
}

/// `WezTerm.waitForPanes`: up to 32 lists a quarter second apart, the
/// first that is `ready`, else the last that came (even unready), else nil.
pub fn wait_for_panes(
    cli: &dyn WezTermCli,
    ready: impl Fn(&[Pane]) -> bool,
    sleep: &dyn Fn(f64),
) -> Option<Vec<Pane>> {
    let mut last = None;
    for _ in 0..32 {
        if let Some(p) = panes(cli) {
            if ready(&p) {
                return Some(p);
            }
            last = Some(p);
        }
        sleep(0.25);
    }
    last
}

/// The body of `WezTerm.open(title:argv:cwd:find:)`, which Swift runs on a
/// global queue: the list (Loupe opened and waited for when it does not
/// answer), the tab found focused or a new one spawned and titled, then
/// Loupe brought forward. Swift hops to the main thread for each
/// activation; here [`Workspace`] does its own hop.
pub fn open_now(
    cli: &dyn WezTermCli,
    workspace: &dyn Workspace,
    title: &str,
    argv: &[String],
    cwd: Option<&str>,
    find: &dyn Fn(&[Pane]) -> Option<Pane>,
    sleep: &dyn Fn(f64),
) {
    let mut listed = panes(cli);
    if listed.is_none() {
        workspace.activate_loupe();
        listed = wait_for_panes(cli, |p| !p.is_empty(), sleep);
    }
    let Some(listed) = listed else {
        crate::log::error("WezTerm", &format!("WezTerm did not answer; no tab for {title}"));
        return;
    };
    match plan(find(&listed).as_ref(), &listed) {
        Step::Focus { tab_id } => {
            cli.run(&activate_tab_args(tab_id));
        }
        Step::Spawn { window_id } => {
            let pane_id = cli
                .run(&spawn_args(argv, cwd, window_id))
                .and_then(|out| crate::sessions::trim_ws(&String::from_utf8_lossy(&out)).parse::<i64>().ok());
            match pane_id {
                Some(id) => {
                    cli.run(&set_tab_title_args(id, title));
                }
                None => crate::log::error("WezTerm", &format!("WezTerm did not spawn a tab for {title}")),
            }
        }
    }
    workspace.activate_loupe();
}

/// `WezTerm.open(title:argv:cwd:find:)`: false when Loupe is not installed;
/// otherwise the work goes to a thread of its own and this answers true.
pub fn open(
    cli: Arc<dyn WezTermCli>,
    workspace: Arc<dyn Workspace>,
    title: String,
    argv: Vec<String>,
    cwd: Option<String>,
    find: Box<dyn Fn(&[Pane]) -> Option<Pane> + Send>,
) -> bool {
    if !cli.is_installed() {
        return false;
    }
    std::thread::spawn(move || {
        let sleep = |s: f64| std::thread::sleep(std::time::Duration::from_secs_f64(s));
        open_now(&*cli, &*workspace, &title, &argv, cwd.as_deref(), &*find, &sleep);
    });
    true
}

// MARK: Reopening Mac sessions when Loupe starts

/// `WezTerm.reopensOnMac`: a MacBook gate session (but the session box's)
/// and a daemon job started for a tab (`--remote-control` in its flags)
/// come back with Loupe; nothing not alive, no phone session, no iMac one.
pub fn reopens_on_mac(
    is_alive: bool,
    gate_host: Option<SessionHost>,
    gate_tmux: Option<&str>,
    is_remote_control: bool,
    daemon_flags: Option<&[String]>,
) -> bool {
    if !is_alive || is_remote_control {
        return false;
    }
    match gate_host {
        Some(SessionHost::Mac) => {
            gate_tmux.is_some() && !crate::vault::service::is_box_session(gate_host, gate_tmux)
        }
        Some(SessionHost::IMac) => false,
        None => daemon_flags.is_some_and(|f| f.iter().any(|x| x == "--remote-control")),
    }
}

/// `WezTerm.MacTab`.
#[derive(Clone, Debug, PartialEq)]
pub struct MacTab {
    pub key: String,
    pub started_at: Option<f64>,
    pub has_tab: bool,
}

/// `WezTerm.reopen`: each session opens once a run. One in a tab is
/// recorded (so closing it does not reopen it); one with no tab that
/// started before the run opens; one started during the run is left.
pub fn reopen(tabs: &[MacTab], run_start: f64, opened: &BTreeSet<String>) -> (Vec<String>, BTreeSet<String>) {
    let mut opened = opened.clone();
    let mut open = Vec::new();
    for t in tabs {
        if t.has_tab {
            opened.insert(t.key.clone());
            continue;
        }
        if opened.contains(&t.key) || !t.started_at.is_some_and(|s| s < run_start) {
            continue;
        }
        opened.insert(t.key.clone());
        open.push(t.key.clone());
    }
    (open, opened)
}

/// `WezTerm.runId`: one Loupe run, its pid and launch second.
pub fn run_id(pid: i32, launched: f64) -> String {
    format!("{pid}@{}", launched as i64)
}

pub fn reopened_file(home: &str) -> PathBuf {
    Path::new(home).join("Library/Caches/Loupe/wezterm-mac-opened.json")
}

#[derive(Serialize, Deserialize)]
struct Reopened {
    run: String,
    opened: Vec<String>,
}

/// `WezTerm.reopened(from:run:)`: the record, if it is this run's.
pub fn reopened(data: Option<&[u8]>, run: &str) -> BTreeSet<String> {
    match data.and_then(|d| serde_json::from_slice::<Reopened>(d).ok()) {
        Some(r) if r.run == run => r.opened.into_iter().collect(),
        _ => BTreeSet::new(),
    }
}

/// `WezTerm.reopenedData`: `JSONEncoder`'s `{"run":…,"opened":[…]}`, the
/// keys in declaration order (not sorted), the opened keys sorted.
pub fn reopened_data(run: &str, opened: &BTreeSet<String>) -> Vec<u8> {
    let r = Reopened { run: run.into(), opened: opened.iter().cloned().collect() };
    escape_slashes(serde_json::to_string(&r).unwrap_or_default()).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lights::Light;
    use std::cell::RefCell;

    /// Trimmed from `wezterm cli list --format json` on the Mac, 2026-11-07.
    const LISTED: &str = r#"
        [{"window_id": 0, "tab_id": 1, "pane_id": 1, "workspace": "default",
          "size": {"rows": 48, "cols": 114}, "title": "ssh", "cwd": "file:///Users/u/",
          "tab_title": "rc-raspberry-pi-93280f24", "window_title": "", "is_active": true,
          "is_zoomed": false, "tty_name": "/dev/ttys006"},
         {"window_id": 0, "tab_id": 3, "pane_id": 4, "title": "claude", "tab_title": "ClaudeHUD (Mac)",
          "is_active": false, "tty_name": "/dev/ttys002"}]
        "#;

    fn listed() -> Vec<Pane> {
        parse_panes(LISTED.as_bytes()).unwrap()
    }

    fn pane(window_id: i64, tab_id: i64, pane_id: i64, tab_title: &str, tty: &str) -> Pane {
        Pane { window_id, tab_id, pane_id, tab_title: tab_title.into(), tty_name: Some(tty.into()) }
    }

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn imac_key(t: &str) -> String {
        format!("imac-tmux:{t}")
    }

    fn tab_light(pane: u64, tab: &str, light: Light, cwd: &str) -> TabLight {
        TabLight { pane, tab: tab.into(), light, cwd: cwd.into(), project: None, color: None }
    }

    #[test]
    fn the_list_is_read() {
        assert_eq!(
            listed(),
            vec![
                pane(0, 1, 1, "rc-raspberry-pi-93280f24", "/dev/ttys006"),
                pane(0, 3, 4, "ClaudeHUD (Mac)", "/dev/ttys002"),
            ]
        );
        assert_eq!(parse_panes(b"not json"), None);
    }

    #[test]
    fn the_tty_is_as_ps_prints_it() {
        assert_eq!(ps_tty("/dev/ttys003"), "ttys003");
        assert_eq!(ps_tty("ttys003"), "ttys003");
    }

    #[test]
    fn each_session_is_found_in_its_tab() {
        let clients = vec![("06b55469".to_string(), "ttys002".to_string()), ("d2b6b617".into(), "ttys009".into())];
        let found = attaches(&listed(), &clients, imac_key);
        assert_eq!(found["imac-tmux:rc-raspberry-pi-93280f24"].tab_id, 1);
        assert_eq!(found["06b55469"].tab_id, 3);
        assert!(!found.contains_key("d2b6b617"), "an attach in no WezTerm tab is not attached here");
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn a_found_tab_is_focused_else_one_is_spawned() {
        let panes = listed();
        assert_eq!(plan(Some(&panes[1]), &panes), Step::Focus { tab_id: 3 });
        assert_eq!(plan(None, &panes), Step::Spawn { window_id: Some(0) });
        assert_eq!(plan(None, &[]), Step::Spawn { window_id: None });
    }

    #[test]
    fn the_command_lines() {
        assert_eq!(list_args(), strings(&["cli", "--no-auto-start", "list", "--format", "json"]));
        assert_eq!(
            spawn_args(&strings(&["/usr/bin/ssh", "-t", "imac", "tmux -L pi-gate attach -t =rc-x"]), None, Some(0)),
            strings(&["cli", "--no-auto-start", "spawn", "--window-id", "0", "--",
                      "/usr/bin/ssh", "-t", "imac", "tmux -L pi-gate attach -t =rc-x"])
        );
        assert_eq!(
            spawn_args(&strings(&["/bin/zsh"]), Some("/Users/u/Projects/a"), None),
            strings(&["cli", "--no-auto-start", "spawn", "--new-window", "--cwd", "/Users/u/Projects/a", "--", "/bin/zsh"])
        );
        assert_eq!(set_tab_title_args(4, "rc-x"), strings(&["cli", "--no-auto-start", "set-tab-title", "--pane-id", "4", "rc-x"]));
        assert_eq!(activate_tab_args(3), strings(&["cli", "--no-auto-start", "activate-tab", "--tab-id", "3"]));
        assert_eq!(send_text_args(7), strings(&["cli", "--no-auto-start", "send-text", "--pane-id", "7"]));
        assert_eq!(activate_pane_args(7), strings(&["cli", "--no-auto-start", "activate-pane", "--pane-id", "7"]));
        assert_eq!(
            shell_argv("claude attach abc"),
            vec![
                "/bin/zsh".to_string(),
                "-l".into(),
                "-c".into(),
                "source ~/.zshrc 2>/dev/null; unset CLAUDECODE; ".to_string()
                    + "/usr/bin/python3 ~/.config/wezterm/sessions.py --paint \"$PWD\" 2>/dev/null; claude attach abc"
            ]
        );
    }

    #[test]
    fn an_imac_tab_is_titled_with_its_tmux_session() {
        let answer = crate::terminal::imac_launcher::Answer { started: true, session: "rc-probe".into(), dir: None };
        assert_eq!(crate::terminal::imac_launcher::tab_title(&answer), "rc-probe");
        assert!(mac_tab_title_for_project("rc-probe").contains(' '));
        assert_eq!(mac_tab_title_for_project("ClaudeHUD"), "ClaudeHUD (Mac)");
    }

    #[test]
    fn a_session_run_from_home_is_titled_with_its_name() {
        assert_eq!(mac_tab_title("/Users/b", "ppol 6818 research setup", "/Users/b"), "ppol 6818 research setup (Mac)");
        assert_eq!(mac_tab_title("/Users/b/", "x", "/Users/b"), "x (Mac)");
        assert_eq!(mac_tab_title("/Users/b/Projects/loupe", "x", "/Users/b"), "loupe (Mac)");
        assert_eq!(mac_tab_title("/Users/b", "", "/Users/b"), "Claude (Mac)");
    }

    #[test]
    fn an_imac_tab_is_asked_of_the_config() {
        let at = 1000.25;
        assert_eq!(open_request("rc-loupe-1", at).as_deref(), Some("rc-loupe-1\t1000250\n"));
        assert_eq!(open_request(&format!("rc-{}", "a".repeat(40)), at).map(|s| s.is_empty()), Some(false));
        let long = format!("rc-{}", "a".repeat(41));
        for bad in ["rc-", "rc--x", "rc-Loupe", "rc-a b", "rc-a;rm", "duet", "Loupe (Mac)", long.as_str()] {
            assert_eq!(open_request(bad, at), None, "{bad}");
        }
    }

    #[test]
    fn the_lights_file_carries_each_tabs_light() {
        let tabs = vec![
            tab_light(7, "projects (Mac)", Light::Holding, "/Users/u/Projects"),
            tab_light(1, "rc-tech-setup-1107", Light::Running, "/home/u/Projects/pi"),
        ];
        let data = lights_json(&tabs, 1_000.0);
        let obj: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(obj["at"].as_i64(), Some(1_000));
        let rows = obj["tabs"].as_array().unwrap();
        assert_eq!(rows.iter().map(|r| r["pane"].as_i64()).collect::<Vec<_>>(), vec![Some(1), Some(7)]);
        assert_eq!(rows.iter().map(|r| r["light"].as_str()).collect::<Vec<_>>(), vec![Some("running"), Some("holding")]);
        assert_eq!(rows[1]["tab"].as_str(), Some("projects (Mac)"));
        assert_eq!(rows[1]["cwd"].as_str(), Some("/Users/u/Projects"));
        assert_eq!(
            [Light::Running, Light::Holding, Light::Attention, Light::NoTab].map(|l| l.name().to_string()),
            ["running", "holding", "attention", "no-tab"]
        );
        // The crate's own reader takes the file back, and the bytes are
        // Foundation's: keys sorted, "/" escaped.
        assert_eq!(crate::lights::parse(&data).unwrap().tabs[1].cwd, "/Users/u/Projects");
        assert!(data.starts_with(r#"{"at":1000,"tabs":[{"cwd":"\/home\/u\/Projects\/pi","light":"running","pane":1,"#));
    }

    /// The HUD numbers a session's line as the tab bar numbers its tab: by
    /// place in its window, from 1, a tab of two panes counted once.
    #[test]
    fn tabs_are_numbered_in_the_bars_order() {
        let pane = |window_id, tab_id, pane_id| Pane { window_id, tab_id, pane_id, tab_title: String::new(), tty_name: None };
        let numbers = tab_numbers(&[pane(0, 7, 1), pane(0, 7, 9), pane(0, 3, 2), pane(1, 5, 3), pane(0, 4, 4)]);
        assert_eq!(numbers, HashMap::from([(7, 1), (3, 2), (4, 3), (5, 1)]));
        assert!(tab_numbers(&[]).is_empty());
    }

    /// The lights file names the project a tab's session is filed under, and
    /// leaves the key out while it is not filed yet. The bytes are what
    /// wezterm.lua, sessions.py and wezterm-gui read.
    #[test]
    fn the_lights_file_names_each_tabs_project() {
        let tabs = [
            TabLight {
                project: Some("Loupe".into()),
                color: Some("#2f6c63".into()),
                ..tab_light(1, "rc-a", Light::Running, "/Users/u/Projects")
            },
            tab_light(2, "b", Light::Running, "/Users/u"),
        ];
        assert_eq!(
            lights_json(&tabs, 10.0),
            concat!(
                r##"{"at":10,"tabs":[{"color":"#2f6c63","cwd":"\/Users\/u\/Projects","light":"running","pane":1,"##,
                r##""project":"Loupe","tab":"rc-a"},{"cwd":"\/Users\/u","light":"running","pane":2,"tab":"b"}]}"##
            )
        );
        let read = crate::lights::parse(&lights_json(&tabs, 10.0)).unwrap();
        assert_eq!(read.tabs, tabs);
    }

    #[test]
    fn an_inherited_socket_never_reaches_the_command_line() {
        let env = cli_environment(
            [
                ("HOME", "/Users/u"),
                ("PATH", "/usr/bin"),
                ("WEZTERM_UNIX_SOCKET", "/Users/u/.local/share/wezterm/gui-sock-3381"),
                ("WEZTERM_PANE", "8"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        assert_eq!(
            env,
            HashMap::from([("HOME".to_string(), "/Users/u".to_string()), ("PATH".into(), "/usr/bin".into())])
        );
    }

    #[test]
    fn a_variable_that_is_not_utf8_is_passed_on_and_never_panics() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let odd = OsString::from_vec(vec![b'x', 0xff, b'y']);
        let env = cli_environment([
            (OsString::from("LANG_ODD"), odd.clone()),
            (OsString::from_vec(vec![0xfe, b'K']), OsString::from("v")),
            (OsString::from("WEZTERM_PANE"), OsString::from("8")),
        ]);
        assert_eq!(env.len(), 2);
        assert_eq!(env[&OsString::from("LANG_ODD")], odd);
        // The real command reads the environment this way.
        let c = SystemWezTerm::default().command(&[]);
        assert!(c.get_envs().all(|(k, _)| k != "WEZTERM_PANE" && k != "WEZTERM_UNIX_SOCKET"));
    }

    #[test]
    fn a_macbook_gate_sessions_tab_runs_the_gates_attach() {
        assert_eq!(
            mac_gate_attach_argv("rc-land-1118"),
            Some(vec![
                "/bin/zsh".to_string(),
                "-l".into(),
                "-c".into(),
                format!("source ~/.zshrc 2>/dev/null; unset CLAUDECODE; {PAINT_COMMAND}exec tmux -L pi-gate attach -t '=rc-land-1118'"),
            ])
        );
        let long = format!("rc-{}", "a".repeat(41));
        for bad in ["land-1118", "rc-", "rc-Land", "rc-a b", "rc-a;rm", long.as_str()] {
            assert_eq!(mac_gate_attach_argv(bad), None, "{bad}");
        }
    }

    /// The command line half is in imac_launcher's
    /// `a_macbook_gate_attach_is_read_off_its_command_line`.
    #[test]
    fn a_macbook_gate_attach_is_found_in_its_tab() {
        let found = attaches(&listed(), &[("mac-tmux:rc-land-1118".into(), "ttys002".into())], imac_key);
        assert_eq!(found["mac-tmux:rc-land-1118"].tab_id, 3);
    }

    #[test]
    fn only_sessions_loupehud_opens_on_the_mac_are_reopened() {
        let tabbed = strings(&["--remote-control", "loupe", "--permission-mode", "bypassPermissions"]);
        let haiku = strings(&["--model", "haiku"]);
        use SessionHost::*;
        assert!(reopens_on_mac(true, Some(Mac), Some("rc-land"), false, None));
        assert!(reopens_on_mac(true, None, None, false, Some(&tabbed)));
        assert!(!reopens_on_mac(true, None, None, false, Some(&haiku)));
        assert!(!reopens_on_mac(true, None, None, false, None));
        assert!(!reopens_on_mac(false, None, None, false, Some(&tabbed)));
        assert!(!reopens_on_mac(true, Some(Mac), None, false, None));
        assert!(!reopens_on_mac(true, Some(IMac), Some("rc-land"), false, None));
        assert!(!reopens_on_mac(true, None, None, true, None));
    }

    #[test]
    fn the_session_box_session_has_no_tab_of_its_own_and_is_titled_ask() {
        assert!(!reopens_on_mac(true, Some(SessionHost::Mac), Some("rc-ask"), false, None));
        assert_eq!(mac_gate_tab_title("rc-ask", "/Users/b/Projects/obsidian", "ask", "/Users/b"), "Ask");
        assert_eq!(mac_gate_tab_title("rc-land", "/Users/b/Projects/loupe", "land", "/Users/b"), "loupe (Mac)");
    }

    #[test]
    fn each_mac_session_opens_once_per_run() {
        let start = 1_000_000.0;
        let before = start - 3600.0;
        let after = start + 60.0;
        let tab = |key: &str, started_at: Option<f64>, has_tab: bool| MacTab { key: key.into(), started_at, has_tab };
        let set = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let first = reopen(
            &[
                tab("8ac0f7fd", Some(before), false),
                tab("mac-tmux:rc-land", Some(before), false),
                tab("mac-tmux:rc-open", Some(before), true),
                tab("1234abcd", Some(after), false),
                tab("unknown", None, false),
            ],
            start,
            &BTreeSet::new(),
        );
        assert_eq!(first.0, strings(&["8ac0f7fd", "mac-tmux:rc-land"]));
        assert_eq!(first.1, set(&["8ac0f7fd", "mac-tmux:rc-land", "mac-tmux:rc-open"]));

        let second = reopen(
            &[
                tab("8ac0f7fd", Some(before), false),
                tab("mac-tmux:rc-land", Some(before), false),
                tab("mac-tmux:rc-open", Some(before), false),
            ],
            start,
            &first.1,
        );
        assert!(second.0.is_empty());
        assert_eq!(second.1, first.1);

        let third = reopen(&[tab("1234abcd", Some(after), true)], start, &second.1);
        assert!(third.0.is_empty());
        assert!(third.1.contains("1234abcd"));
    }

    #[test]
    fn the_reopen_record_is_kept_per_run() {
        let run = run_id(4242, 1_796_000_000.0);
        assert_eq!(run, "4242@1796000000");
        let data = reopened_data(&run, &["b".to_string(), "a".to_string()].into());
        let ab: BTreeSet<String> = ["a".to_string(), "b".to_string()].into();
        assert_eq!(reopened(Some(&data), &run), ab);
        assert!(reopened(Some(&data), "4243@1796000100").is_empty());
        assert!(reopened(None, &run).is_empty());
        assert!(reopened(Some(b"not json"), &run).is_empty());
        assert_eq!(reopened_data("1@2", &["mac-tmux:a/b".to_string()].into()), br#"{"run":"1@2","opened":["mac-tmux:a\/b"]}"#);
    }

    // The effects, through fakes.

    #[derive(Default)]
    struct FakeCli {
        installed: bool,
        answers: Mutex<Vec<Option<Vec<u8>>>>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl WezTermCli for FakeCli {
        fn is_installed(&self) -> bool {
            self.installed
        }
        fn run(&self, args: &[String]) -> Option<Vec<u8>> {
            self.calls.lock().unwrap().push(args.to_vec());
            let mut a = self.answers.lock().unwrap();
            if a.is_empty() { None } else { a.remove(0) }
        }
        fn run_input(&self, args: &[String], _input: &[u8]) -> Option<String> {
            self.calls.lock().unwrap().push(args.to_vec());
            None
        }
    }

    #[derive(Default)]
    struct FakeWorkspace {
        activations: Mutex<usize>,
    }

    impl Workspace for FakeWorkspace {
        fn activate_loupe(&self) -> bool {
            *self.activations.lock().unwrap() += 1;
            true
        }
        fn open(&self, _url_or_path: &str) -> bool {
            true
        }
        fn alert(&self, _title: &str, _text: &str) {}
    }

    #[test]
    fn a_tab_not_found_is_spawned_titled_and_loupe_brought_forward() {
        let cli = FakeCli {
            installed: true,
            answers: Mutex::new(vec![Some(LISTED.as_bytes().to_vec()), Some(b"12\n".to_vec()), Some(vec![])]),
            ..Default::default()
        };
        let ws = FakeWorkspace::default();
        open_now(&cli, &ws, "loupe (Mac)", &strings(&["/bin/zsh"]), Some("/w"), &|_| None, &|_| {});
        let calls = cli.calls.lock().unwrap();
        assert_eq!(calls[1], spawn_args(&strings(&["/bin/zsh"]), Some("/w"), Some(0)));
        assert_eq!(calls[2], set_tab_title_args(12, "loupe (Mac)"));
        assert_eq!(*ws.activations.lock().unwrap(), 1);
    }

    #[test]
    fn a_loupe_that_does_not_answer_is_opened_and_waited_for() {
        let cli = FakeCli {
            installed: true,
            answers: Mutex::new(vec![None, Some(b"[]".to_vec()), Some(LISTED.as_bytes().to_vec()), Some(vec![])]),
            ..Default::default()
        };
        let ws = FakeWorkspace::default();
        let slept = RefCell::new(0);
        open_now(&cli, &ws, "t", &[], None, &|p| p.get(1).cloned(), &|_| *slept.borrow_mut() += 1);
        assert_eq!(*slept.borrow(), 1, "the empty list is waited past");
        assert_eq!(cli.calls.lock().unwrap()[3], activate_tab_args(3));
        assert_eq!(*ws.activations.lock().unwrap(), 2);
    }

    #[test]
    fn the_wait_answers_the_last_list_even_when_none_was_ready() {
        let cli = FakeCli { installed: true, answers: Mutex::new(vec![Some(b"[]".to_vec())]), ..Default::default() };
        assert_eq!(wait_for_panes(&cli, |p| !p.is_empty(), &|_| {}), Some(vec![]));
        let none = FakeCli { installed: true, ..Default::default() };
        assert_eq!(wait_for_panes(&none, |_| true, &|_| {}), None);
        assert_eq!(none.calls.lock().unwrap().len(), 32);
    }

    #[test]
    fn the_lights_are_written_on_a_change_and_every_thirty_seconds() {
        let dir = std::env::temp_dir().join(format!("loupe-hud-lights-{}", std::process::id()));
        let path = dir.join("Library/Caches/Loupe/wezterm-lights.json");
        let p = LightsPublisher::at(path.clone());
        let tabs = vec![tab_light(1, "a", Light::Running, "/")];
        assert!(p.publish(&tabs, 100.0));
        assert!(!p.publish(&tabs, 129.0));
        assert!(p.publish(&tabs, 130.0));
        let other = vec![tab_light(1, "a", Light::Holding, "/")];
        assert!(p.publish(&other, 131.0));
        // The project alone is a change too.
        let named = vec![TabLight { project: Some("Loupe".into()), ..other[0].clone() }];
        assert!(p.publish(&named, 131.0));
        assert_eq!(crate::lights::parse(&std::fs::read_to_string(&path).unwrap()).unwrap().at, 131);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_imac_open_request_is_written_where_the_config_reads_it() {
        let home = std::env::temp_dir().join(format!("loupe-hud-open-{}", std::process::id()));
        let home = home.to_str().unwrap();
        let cli = FakeCli { installed: true, ..Default::default() };
        let ws = FakeWorkspace::default();
        assert!(open_imac(&cli, &ws, "rc-probe", home, 1.5));
        assert_eq!(std::fs::read_to_string(open_request_file(home)).unwrap(), "rc-probe\t1500\n");
        assert!(!open_imac(&cli, &ws, "rc-Bad", home, 1.5));
        assert!(!open_imac(&FakeCli::default(), &ws, "rc-probe", home, 1.5), "not installed");
        assert_eq!(*ws.activations.lock().unwrap(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_real_command_line_reports_a_missing_loupe() {
        let cli = SystemWezTerm { cli_path: "/nonexistent/wezterm".into() };
        assert!(!cli.is_installed());
        assert_eq!(
            cli.run_input(&send_text_args(1), b"x").as_deref(),
            Some("Loupe is not installed at /Applications/Loupe.app.")
        );
        assert_eq!(cli.run(&list_args()), None);
    }

    #[test]
    fn the_real_command_line_reads_stderr_as_the_reason() {
        let cli = SystemWezTerm { cli_path: "/bin/sh".into() };
        let script = |s: &str| vec!["-c".to_string(), s.to_string()];
        assert_eq!(cli.run_input(&script("cat >/dev/null; echo '  no pane  ' >&2; exit 1"), b"x").as_deref(), Some("no pane"));
        assert_eq!(cli.run_input(&script("exit 2"), b"").as_deref(), Some("wezterm exited with status 2."));
        assert_eq!(cli.run_input(&script("cat >/dev/null"), b"x"), None);
        assert_eq!(cli.run(&script("echo ok")), Some(b"ok\n".to_vec()));
        assert_eq!(cli.run(&script("echo $WEZTERM_PANE")), Some(b"\n".to_vec()));
    }
}
