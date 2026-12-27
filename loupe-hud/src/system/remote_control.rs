//! The persistent `claude remote-control` server that lets claude.ai/code and
//! the Claude app start sessions on this Mac. Ported from
//! LoupeHUD/Services/RemoteControlReload.swift (the deferred restart rule)
//! and LoupeHUD/Services/RemoteControlServerService.swift (the launchd agent
//! and `LoupeHUD --remote-control on|off|status`).
//!
//! launchd runs the server, not the HUD: a user agent with `KeepAlive`, so it
//! survives the HUD quitting. Enabled means the plist exists in
//! `~/Library/LaunchAgents`. The server's sessions are its own child
//! processes, so a reload or turning it off ends every one of them (Ben,
//! 2026-11-08); such a change waits while the server has a live session.
//!
//! Every effect (launchctl, the plist file, `ps`, the quarter-second sleep,
//! the uid, the home folder, the permission-mode setting) is behind
//! [`RemoteControlSystem`]; [`LiveSystem`] is the real one, on std::process
//! and std::fs. Swift's `@MainActor` service with its detached tasks is
//! [`RemoteControlServer`], a state machine that hands back [`Job`]s for the
//! driver to run off the main thread and report back. [`RemoteControlServer::drive`]
//! is a blocking driver that runs them in order. The HUD's driver, with the
//! 15 second poll (each tick calls `refresh()`) and the
//! `UserDefaults.didChangeNotification` observer (each change calls
//! `sync_with_permission_mode()`), is `ui/remote_server.rs`. The log
//! lines are in Swift's category, RemoteControlServer.

use crate::procs::classifier::{ClaudeProcKind, ProcessTable};
use crate::procs::parent_watch::is_swift_whitespace;
use crate::vault::access::Defaults;
use std::path::{Path, PathBuf};

// MARK: - RemoteControlReload

const LOG_CATEGORY: &str = "RemoteControlServer";

/// A change to the server that stops the running job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteControlChange {
    /// Rewrite the plist and bootstrap it again.
    Reload,
    /// Bootout and delete the plist: the toggle was turned off.
    TurnOff,
}

/// What applying a change did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteControlOutcome {
    Applied,
    /// Not applied: the server has this many live sessions.
    Waits(usize),
    Failed(String),
}

/// The sessions the server runs: the claude processes directly under it.
/// What those sessions start sits below them and is not counted; a child
/// that is not claude is not a session.
pub fn live_sessions(server_pid: Option<i64>, table: &ProcessTable) -> usize {
    let Some(server_pid) = server_pid else { return 0 };
    if !table.rows.contains_key(&server_pid) {
        return 0;
    }
    table
        .children(server_pid)
        .into_iter()
        .filter(|r| ClaudeProcKind::of(&r.command) != ClaudeProcKind::NotClaude)
        .count()
}

/// A change waits only while a server is running with a live session.
pub fn must_wait(server_running: bool, live_sessions: usize) -> bool {
    server_running && live_sessions > 0
}

/// The change left waiting when `requested` arrives while `pending` waits:
/// turning off wins over a reload.
pub fn merge(requested: RemoteControlChange, pending: Option<RemoteControlChange>) -> RemoteControlChange {
    if pending == Some(RemoteControlChange::TurnOff) || requested == RemoteControlChange::TurnOff {
        RemoteControlChange::TurnOff
    } else {
        RemoteControlChange::Reload
    }
}

/// Turning the toggle back on while a turn-off waits cancels it; what still
/// waits is only the reload the installed definition needs. (With nothing
/// pending and a stale definition this also answers a reload, as Swift's
/// does.)
pub fn turned_back_on(pending: Option<RemoteControlChange>, definition_is_current: bool) -> Option<RemoteControlChange> {
    if definition_is_current && pending != Some(RemoteControlChange::Reload) {
        None
    } else {
        Some(RemoteControlChange::Reload)
    }
}

/// The info popover's status line for the server.
pub fn status(
    is_busy: bool,
    pid: Option<i64>,
    is_enabled: bool,
    server_name: &str,
    live_sessions: usize,
    waiting: Option<RemoteControlChange>,
) -> String {
    if is_busy {
        return "Restarting".into();
    }
    let sessions = if live_sessions == 1 { "1 session".to_string() } else { format!("{live_sessions} sessions") };
    let end = if live_sessions == 1 { "ends" } else { "end" };
    if let Some(pid) = pid {
        let running = format!("Running as {server_name} (pid {pid})");
        return match waiting {
            Some(RemoteControlChange::Reload) => {
                format!("{running} · restarts with its new settings when its {sessions} {end}")
            }
            Some(RemoteControlChange::TurnOff) => format!("{running} · turns off when its {sessions} {end}"),
            None if live_sessions > 0 => format!("{running} · {sessions}"),
            None => running,
        };
    }
    if is_enabled { "Enabled, not running" } else { "Off" }.into()
}

// MARK: - LaunchPermissionMode

/// The global permission mode chosen in the info popover
/// (HUDContentView.swift). The server's definition reads the raw values, the
/// defaults key and the server's arguments; the info popover's Launch row
/// reads the titles, colors and symbols (slice V3); every launch path folds
/// in `cli_flag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchPermissionMode {
    /// No flag: Claude Code's own configured default.
    Inherit,
    Manual,
    AcceptEdits,
    Plan,
    Auto,
    Bypass,
}

impl LaunchPermissionMode {
    pub const DEFAULTS_KEY: &'static str = "launch.permissionMode";

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Inherit => "",
            Self::Manual => "manual",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::Auto => "auto",
            Self::Bypass => "bypassPermissions",
        }
    }

    pub fn from_raw(raw: &str) -> Option<Self> {
        [Self::Inherit, Self::Manual, Self::AcceptEdits, Self::Plan, Self::Auto, Self::Bypass]
            .into_iter()
            .find(|m| m.raw_value() == raw)
    }

    /// `LaunchPermissionMode.current`: the stored raw value, or inherit when
    /// it is missing or unknown.
    pub fn current(defaults: &dyn Defaults) -> Self {
        Self::from_stored(defaults.string(Self::DEFAULTS_KEY))
    }

    /// `LaunchPermissionMode(rawValue: raw ?? "") ?? .inherit`.
    pub fn from_stored(raw: Option<String>) -> Self {
        Self::from_raw(&raw.unwrap_or_default()).unwrap_or(Self::Inherit)
    }

    /// Every mode, in Swift's `allCases` order (the picker's order).
    pub const ALL: [Self; 6] = [Self::Inherit, Self::Manual, Self::AcceptEdits, Self::Plan, Self::Auto, Self::Bypass];

    /// The picker's label (`title`).
    pub fn title(self) -> &'static str {
        match self {
            Self::Inherit => "Default (Claude's setting)",
            Self::Manual => "Manual \u{2014} ask every time",
            Self::AcceptEdits => "Accept edits",
            Self::Plan => "Plan",
            Self::Auto => "Auto",
            Self::Bypass => "Bypass permissions",
        }
    }

    /// The mode's color in the info popover (`color`), by its SwiftUI name.
    pub fn color_name(self) -> &'static str {
        match self {
            Self::Inherit => "secondary",
            Self::Manual => "blue",
            Self::AcceptEdits => "green",
            Self::Plan => "purple",
            Self::Auto => "yellow",
            Self::Bypass => "red",
        }
    }

    /// The SF Symbol beside the picker (`symbol`).
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Inherit => "shield",
            Self::Manual => "hand.raised",
            Self::AcceptEdits => "pencil",
            Self::Plan => "list.bullet.clipboard",
            Self::Auto => "bolt",
            Self::Bypass => "shield.slash",
        }
    }

    /// `cliFlag`: the session's argument with its leading space, empty for
    /// inherit. Unlike the server's arguments, manual stays `manual`.
    pub fn cli_flag(self) -> String {
        if self.raw_value().is_empty() {
            String::new()
        } else {
            format!(" --permission-mode {}", self.raw_value())
        }
    }

    /// The mode as `claude remote-control` arguments; the server calls
    /// manual mode `default`.
    pub fn remote_control_arguments(self) -> Vec<String> {
        match self {
            Self::Inherit => vec![],
            Self::Manual => vec!["--permission-mode".into(), "default".into()],
            m => vec!["--permission-mode".into(), m.raw_value().into()],
        }
    }
}

// MARK: - The launchd job

pub const LABEL: &str = "com.bbdaniels.claude-remote-control";
pub const SERVER_NAME: &str = "Mac";
pub const CAPACITY: i64 = 8;
/// Matches the Pi's RestartSec: a crash-looping server retries every 30 s.
pub const THROTTLE_INTERVAL: i64 = 30;
/// The poll, in seconds.
pub const POLL_INTERVAL: f64 = 15.0;
/// Waiting for a booted-out job to leave the domain: 40 tries 250 ms apart.
pub const BOOTOUT_WAIT_TRIES: u32 = 40;

pub fn plist_path(home: &str) -> PathBuf {
    Path::new(home).join(format!("Library/LaunchAgents/{LABEL}.plist"))
}

pub fn log_path(home: &str) -> String {
    format!("{home}/Library/Logs/claude-remote-control.log")
}

pub fn service_target(uid: u32) -> String {
    format!("gui/{uid}/{LABEL}")
}

pub fn domain_target(uid: u32) -> String {
    format!("gui/{uid}")
}

/// The launchd job, generated from the permission mode.
pub fn plist(home: &str, mode: LaunchPermissionMode) -> plist::Value {
    use plist::Value;
    let mut args: Vec<String> = vec![
        format!("{home}/.local/bin/claude"),
        "remote-control".into(),
        "--name".into(),
        SERVER_NAME.into(),
        "--capacity".into(),
        CAPACITY.to_string(),
    ];
    args.extend(mode.remote_control_arguments());
    let mut env = plist::Dictionary::new();
    env.insert(
        "PATH".into(),
        Value::String(format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")),
    );
    let mut d = plist::Dictionary::new();
    d.insert("Label".into(), Value::String(LABEL.into()));
    d.insert("ProgramArguments".into(), Value::Array(args.into_iter().map(Value::String).collect()));
    d.insert("WorkingDirectory".into(), Value::String(format!("{home}/Projects")));
    d.insert("RunAtLoad".into(), Value::Boolean(true));
    d.insert("KeepAlive".into(), Value::Boolean(true));
    d.insert("ThrottleInterval".into(), Value::Integer(THROTTLE_INTERVAL.into()));
    d.insert("EnvironmentVariables".into(), Value::Dictionary(env));
    // Standard output is the server's status screen, redrawn continuously
    // (about 34 MB a day); only errors are kept.
    d.insert("StandardOutPath".into(), Value::String("/dev/null".into()));
    d.insert("StandardErrorPath".into(), Value::String(log_path(home)));
    // PropertyListSerialization writes a dictionary's keys sorted.
    d.sort_keys();
    Value::Dictionary(d)
}

/// The plist as XML, as `PropertyListSerialization` with `.xml` writes it.
pub fn plist_xml(value: &plist::Value) -> Vec<u8> {
    let mut out = Vec::new();
    // Writing a plain value tree to memory cannot fail.
    value.to_writer_xml(&mut out).expect("a plist value tree writes to memory");
    out
}

/// `NSDictionary(contentsOf:)?.isEqual(to: plist())`: the installed file
/// (XML or binary) read back and compared as Foundation compares. Nothing
/// readable, or a root that is not a dictionary, is not current.
pub fn installed_matches(installed: Option<&[u8]>, expected: &plist::Value) -> bool {
    let Some(bytes) = installed else { return false };
    let Ok(v) = plist::Value::from_reader(std::io::Cursor::new(bytes)) else { return false };
    matches!(v, plist::Value::Dictionary(_)) && ns_equal(&v, expected)
}

/// Foundation's `isEqual` on property-list objects: dictionaries by keys and
/// values whatever their order, arrays in order, and numbers by value
/// whatever their kind, so a boolean true equals the integer 1 (NSNumber).
fn ns_equal(a: &plist::Value, b: &plist::Value) -> bool {
    use plist::Value;
    match (a, b) {
        (Value::Dictionary(x), Value::Dictionary(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| ns_equal(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| ns_equal(v, w)),
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Data(x), Value::Data(y)) => x == y,
        (Value::Date(x), Value::Date(y)) => x == y,
        _ => match (ns_number(a), ns_number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

fn ns_number(v: &plist::Value) -> Option<f64> {
    match v {
        plist::Value::Boolean(b) => Some(if *b { 1.0 } else { 0.0 }),
        plist::Value::Integer(i) => i.as_signed().map(|n| n as f64).or_else(|| i.as_unsigned().map(|n| n as f64)),
        plist::Value::Real(r) => Some(*r),
        _ => None,
    }
}

/// (pid when launchd reports the job running), from `launchctl print`'s
/// status and output: status 0, "state = running", then the first line
/// that, trimmed of spaces and tabs, starts with "pid = ".
pub fn running_pid(status: i32, output: &str) -> Option<i64> {
    if status != 0 || !output.contains("state = running") {
        return None;
    }
    output
        .split('\n')
        .map(|l| l.trim_matches(is_swift_whitespace))
        .find(|l| l.starts_with("pid = "))
        .and_then(|l| l["pid = ".len()..].parse().ok())
}

// MARK: - The effects

/// What the launchd agent reaches on the machine.
pub trait RemoteControlSystem {
    /// `/bin/launchctl` with `args`: (termination status, stdout and stderr
    /// in one pipe). (-1, the error) when it cannot start.
    fn launchctl(&self, args: &[&str]) -> (i32, String);
    fn file_exists(&self, path: &Path) -> bool;
    fn read_file(&self, path: &Path) -> Option<Vec<u8>>;
    /// Creates `path`'s folder with its parents, then writes atomically.
    fn write_file(&self, path: &Path, data: &[u8]) -> Result<(), String>;
    fn remove_file(&self, path: &Path) -> Result<(), String>;
    /// `ps` read into a process table.
    fn process_table(&self) -> ProcessTable;
    /// `usleep(250_000)`.
    fn sleep_quarter_second(&self);
    fn uid(&self) -> u32;
    fn home(&self) -> String;
    /// `LaunchPermissionMode.current`.
    fn permission_mode(&self) -> LaunchPermissionMode;
}

fn definition(sys: &dyn RemoteControlSystem) -> plist::Value {
    plist(&sys.home(), sys.permission_mode())
}

pub fn installed_plist_is_current(sys: &dyn RemoteControlSystem) -> bool {
    let path = plist_path(&sys.home());
    installed_matches(sys.read_file(&path).as_deref(), &definition(sys))
}

fn write_plist(sys: &dyn RemoteControlSystem) -> Result<(), String> {
    sys.write_file(&plist_path(&sys.home()), &plist_xml(&definition(sys)))
}

fn is_loaded(sys: &dyn RemoteControlSystem) -> bool {
    sys.launchctl(&["print", &service_target(sys.uid())]).0 == 0
}

/// (plist installed, pid when launchd reports the job running).
pub fn query(sys: &dyn RemoteControlSystem) -> (bool, Option<i64>) {
    let enabled = sys.file_exists(&plist_path(&sys.home()));
    let (status, output) = sys.launchctl(&["print", &service_target(sys.uid())]);
    (enabled, running_pid(status, &output))
}

/// What the poll sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    /// The plist is installed.
    pub enabled: bool,
    /// The server's pid while running.
    pub pid: Option<i64>,
    /// Its live sessions.
    pub live: usize,
}

pub fn observe(sys: &dyn RemoteControlSystem) -> Seen {
    let (enabled, pid) = query(sys);
    if pid.is_none() {
        return Seen { enabled, pid: None, live: 0 };
    }
    Seen { enabled, pid, live: live_sessions(pid, &sys.process_table()) }
}

/// Write the plist and (re)bootstrap it. launchd caches a job's definition
/// at bootstrap, so a changed plist needs a bootout first, and bootstrap
/// fails while the old job is still tearing down, so this waits for it to
/// leave the domain. An error message, or None. (The error text is Rust's
/// io::Error, not Foundation's NSError description.)
pub fn load(sys: &dyn RemoteControlSystem) -> Option<String> {
    let path = plist_path(&sys.home());
    if let Err(e) = write_plist(sys) {
        return Some(format!("Writing {} failed: {e}", path.display()));
    }
    let target = service_target(sys.uid());
    if is_loaded(sys) {
        let _ = sys.launchctl(&["bootout", &target]);
        let mut waited = 0;
        while is_loaded(sys) && waited < BOOTOUT_WAIT_TRIES {
            sys.sleep_quarter_second();
            waited += 1;
        }
    }
    let path_text = path.to_string_lossy().into_owned();
    let (status, output) = sys.launchctl(&["bootstrap", &domain_target(sys.uid()), &path_text]);
    if status == 0 {
        None
    } else {
        Some(format!("launchctl bootstrap failed ({status}): {output}"))
    }
}

/// Bootout, then delete the plist so the server stays off after login.
pub fn unload(sys: &dyn RemoteControlSystem) -> Option<String> {
    if is_loaded(sys) {
        let _ = sys.launchctl(&["bootout", &service_target(sys.uid())]);
    }
    let path = plist_path(&sys.home());
    if sys.file_exists(&path) {
        if let Err(e) = sys.remove_file(&path) {
            return Some(format!("Removing {} failed: {e}", path.display()));
        }
    }
    None
}

/// Apply `change` unless the server has live sessions, counted again right
/// before the bootout. A reload of a running server whose installed plist is
/// already current is nothing to do.
pub fn apply(change: RemoteControlChange, sys: &dyn RemoteControlSystem) -> RemoteControlOutcome {
    let seen = observe(sys);
    if change == RemoteControlChange::Reload && seen.pid.is_some() && installed_plist_is_current(sys) {
        return RemoteControlOutcome::Applied;
    }
    if must_wait(seen.pid.is_some(), seen.live) {
        return RemoteControlOutcome::Waits(seen.live);
    }
    let error = match change {
        RemoteControlChange::Reload => load(sys),
        RemoteControlChange::TurnOff => unload(sys),
    };
    error.map_or(RemoteControlOutcome::Applied, RemoteControlOutcome::Failed)
}

/// What `LoupeHUD --remote-control` prints and returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `LoupeHUD --remote-control on|off|status`. There is no poll here to wait
/// with, so a change that would end live sessions is refused and the reason
/// given. The state line says ", 1 live sessions" for one session, as
/// Swift's does (an oddity, kept).
pub fn command_line(verb: &str, sys: &dyn RemoteControlSystem) -> CommandOutput {
    let mut error: Option<String> = None;
    match verb {
        "on" | "off" => {
            let change = if verb == "on" { RemoteControlChange::Reload } else { RemoteControlChange::TurnOff };
            match apply(change, sys) {
                RemoteControlOutcome::Applied => {}
                RemoteControlOutcome::Failed(m) => error = Some(m),
                RemoteControlOutcome::Waits(live) => {
                    error = Some(format!(
                        "Remote Control has {live} live session{}, which {} would end; nothing was changed. Run this again when they end.",
                        if live == 1 { "" } else { "s" },
                        if verb == "on" { "restarting it" } else { "turning it off" },
                    ))
                }
            }
        }
        "status" => {}
        _ => error = Some("Usage: LoupeHUD --remote-control on|off|status".into()),
    }
    let stderr = error.as_ref().map(|e| format!("{e}\n")).unwrap_or_default();
    let seen = observe(sys);
    let state = match seen.pid {
        Some(pid) => {
            format!("running (pid {pid})") + &if seen.live == 0 { String::new() } else { format!(", {} live sessions", seen.live) }
        }
        None if seen.enabled => "enabled, not running".into(),
        None => "off".into(),
    };
    CommandOutput { exit_code: if error.is_none() { 0 } else { 1 }, stdout: format!("Remote Control: {state}\n"), stderr }
}

/// The real machine: `/bin/launchctl`, the home folder's files and `ps`.
/// The permission mode comes from `permission_mode`, since the store behind
/// `UserDefaults.standard` belongs to the app shell; see
/// [`permission_mode_from_user_defaults`] for the command line's reader.
pub struct LiveSystem {
    pub permission_mode: Box<dyn Fn() -> LaunchPermissionMode>,
}

/// The app's bundle id, whose defaults domain `UserDefaults.standard` reads.
pub const DEFAULTS_DOMAIN: &str = "com.bbdaniels.loupe.hud";

/// Which Foundation store answers for the app's defaults domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultsStore {
    /// `UserDefaults.standard`: this process is the app, so its search list
    /// is the Swift helper's (argument domain, the app's domain, the global
    /// domain, the registration domain).
    Standard,
    /// `UserDefaults(suiteName: DEFAULTS_DOMAIN)`: this process is not the
    /// app (an unbundled build), so the app's domain is added to the search
    /// list as a suite; the argument and global domains are still searched.
    /// Foundation refuses a suite named after the process's own bundle id,
    /// which is why the bundled case is [`DefaultsStore::Standard`].
    Suite,
}

/// The store for a process whose `Bundle.main.bundleIdentifier` is
/// `main_bundle_identifier`.
pub fn defaults_store(main_bundle_identifier: Option<&str>) -> DefaultsStore {
    if main_bundle_identifier == Some(DEFAULTS_DOMAIN) {
        DefaultsStore::Standard
    } else {
        DefaultsStore::Suite
    }
}

/// `LaunchPermissionMode.current` as the command line reads it: through
/// Foundation's own `UserDefaults` search list, so a
/// `-launch.permissionMode X` launch argument or a value in the global
/// domain is seen as the Swift helper sees it (review of 2026-12-25: the
/// `defaults read` tool read the app's persistent domain only). Off macOS
/// there is no defaults store, so the mode is inherit.
pub fn permission_mode_from_user_defaults() -> LaunchPermissionMode {
    LaunchPermissionMode::from_stored(user_defaults_string(LaunchPermissionMode::DEFAULTS_KEY))
}

#[cfg(target_os = "macos")]
fn user_defaults_string(key: &str) -> Option<String> {
    use objc2::AnyThread;
    use objc2_foundation::{NSBundle, NSString, NSUserDefaults};
    let bundle = NSBundle::mainBundle().bundleIdentifier().map(|s| s.to_string());
    let defaults = match defaults_store(bundle.as_deref()) {
        DefaultsStore::Standard => NSUserDefaults::standardUserDefaults(),
        DefaultsStore::Suite => {
            NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&NSString::from_str(DEFAULTS_DOMAIN)))?
        }
    };
    defaults.stringForKey(&NSString::from_str(key)).map(|s| s.to_string())
}

#[cfg(not(target_os = "macos"))]
fn user_defaults_string(_key: &str) -> Option<String> {
    None
}

impl RemoteControlSystem for LiveSystem {
    fn launchctl(&self, args: &[&str]) -> (i32, String) {
        use std::process::{Command, Stdio};
        // One pipe for both streams, as Swift's: stdout and stderr share it.
        let (reader, writer) = match std::io::pipe() {
            Ok(p) => p,
            Err(e) => return (-1, e.to_string()),
        };
        let writer2 = match writer.try_clone() {
            Ok(w) => w,
            Err(e) => return (-1, e.to_string()),
        };
        let mut child = match Command::new("/bin/launchctl")
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(writer)
            .stderr(writer2)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return (-1, e.to_string()),
        };
        let mut reader = reader;
        let mut data = Vec::new();
        let _ = std::io::Read::read_to_end(&mut reader, &mut data);
        let status = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        (status, String::from_utf8_lossy(&data).into_owned())
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn write_file(&self, path: &Path, data: &[u8]) -> Result<(), String> {
        let dir = path.parent().ok_or_else(|| "no parent folder".to_string())?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // `.atomic`: write beside it, then rename over it.
        let tmp = dir.join(format!(".{}.tmp-{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
        std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }

    fn remove_file(&self, path: &Path) -> Result<(), String> {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }

    fn process_table(&self) -> ProcessTable {
        ProcessTable::parse(&crate::procs::snapshot::run("/bin/ps", &["-axo", "pid=,ppid=,rss=,etime=,tty=,command="]))
    }

    fn sleep_quarter_second(&self) {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }

    fn uid(&self) -> u32 {
        unsafe { libc::getuid() }
    }

    fn home(&self) -> String {
        crate::procs::home_dir()
    }

    fn permission_mode(&self) -> LaunchPermissionMode {
        (self.permission_mode)()
    }
}

// MARK: - The service

/// Work for the driver to do off the main thread, then report back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// `observe()`, then [`RemoteControlServer::observed_for_apply`].
    ObserveForApply(RemoteControlChange),
    /// `apply(change)`, then [`RemoteControlServer::applied`].
    Apply(RemoteControlChange),
    /// `observe()`, then [`RemoteControlServer::refreshed`].
    Refresh,
}

/// The HUD's view of the server: what the toggle and the info popover show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteControlServer {
    /// The plist is installed (launchd loads it at login).
    pub is_enabled: bool,
    /// The server's pid while launchd reports it running.
    pub pid: Option<i64>,
    /// A load, unload or reload is in flight.
    pub is_busy: bool,
    /// The sessions the running server has open.
    pub live_sessions: usize,
    /// A reload or turn-off waiting for those sessions to end.
    pub waiting: Option<RemoteControlChange>,
    /// A check for live sessions is in flight (not shown as busy).
    is_checking: bool,
}

impl RemoteControlServer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> String {
        status(self.is_busy, self.pid, self.is_enabled, SERVER_NAME, self.live_sessions, self.waiting)
    }

    /// What the toggle shows: off as soon as a turn-off is asked for.
    pub fn is_on(&self) -> bool {
        self.is_enabled && self.waiting != Some(RemoteControlChange::TurnOff)
    }

    /// At launch (after the poll and the defaults observer are set up):
    /// also catches a plist written by an older HUD build.
    pub fn start(&mut self, sys: &dyn RemoteControlSystem) -> Vec<Job> {
        let mut jobs: Vec<Job> = self.sync_with_permission_mode(sys).into_iter().collect();
        jobs.push(self.refresh());
        jobs
    }

    /// The toggle. Turning on again while a turn-off waits only cancels it.
    pub fn set_enabled(&mut self, enabled: bool, sys: &dyn RemoteControlSystem) -> Option<Job> {
        if self.is_busy {
            return None;
        }
        if !enabled {
            return self.request(RemoteControlChange::TurnOff);
        }
        if self.waiting == Some(RemoteControlChange::TurnOff) {
            self.waiting = turned_back_on(self.waiting, installed_plist_is_current(sys));
            return self.apply_waiting();
        }
        self.request(RemoteControlChange::Reload)
    }

    /// Rewrite and reload when the installed plist differs from the one the
    /// current permission mode generates. Never enables a disabled server.
    pub fn sync_with_permission_mode(&mut self, sys: &dyn RemoteControlSystem) -> Option<Job> {
        if self.is_busy
            || self.waiting.is_some()
            || !sys.file_exists(&plist_path(&sys.home()))
            || installed_plist_is_current(sys)
        {
            return None;
        }
        crate::log::info(LOG_CATEGORY, "Permission mode changed; reloading the Remote Control server");
        self.request(RemoteControlChange::Reload)
    }

    fn request(&mut self, change: RemoteControlChange) -> Option<Job> {
        self.waiting = Some(merge(change, self.waiting));
        self.apply_waiting()
    }

    /// Apply the waiting change unless the server still has live sessions;
    /// the poll calls this again until it applies.
    fn apply_waiting(&mut self) -> Option<Job> {
        let change = self.waiting?;
        if self.is_busy || self.is_checking {
            return None;
        }
        self.is_checking = true;
        Some(Job::ObserveForApply(change))
    }

    /// [`Job::ObserveForApply`] came back.
    pub fn observed_for_apply(&mut self, change: RemoteControlChange, seen: Seen) -> Option<Job> {
        self.is_checking = false;
        self.live_sessions = seen.live;
        if self.waiting != Some(change) {
            return self.apply_waiting();
        }
        if must_wait(seen.pid.is_some(), seen.live) {
            let change = match change {
                RemoteControlChange::Reload => "reload",
                RemoteControlChange::TurnOff => "turnOff",
            };
            crate::log::info(LOG_CATEGORY, &format!("Remote Control {change} waits for {} sessions", seen.live));
            return None;
        }
        self.is_busy = true;
        Some(Job::Apply(change))
    }

    /// [`Job::Apply`] came back: refresh, then catch a picker change that
    /// arrived mid-reload and was skipped.
    pub fn applied(
        &mut self,
        change: RemoteControlChange,
        outcome: RemoteControlOutcome,
        sys: &dyn RemoteControlSystem,
    ) -> Vec<Job> {
        self.is_busy = false;
        if let RemoteControlOutcome::Failed(why) = &outcome {
            crate::log::error(LOG_CATEGORY, why);
        }
        match outcome {
            RemoteControlOutcome::Applied | RemoteControlOutcome::Failed(_) => {
                if self.waiting == Some(change) {
                    self.waiting = None;
                }
            }
            RemoteControlOutcome::Waits(live) => self.live_sessions = live,
        }
        let mut jobs = vec![self.refresh()];
        jobs.extend(self.sync_with_permission_mode(sys));
        jobs
    }

    /// The poll.
    pub fn refresh(&mut self) -> Job {
        Job::Refresh
    }

    /// [`Job::Refresh`] came back.
    pub fn refreshed(&mut self, seen: Seen) -> Option<Job> {
        self.is_enabled = seen.enabled;
        self.pid = seen.pid;
        self.live_sessions = seen.live;
        if self.waiting.is_some() {
            self.apply_waiting()
        } else {
            None
        }
    }

    /// A blocking driver: runs `jobs` and every job they lead to, in order.
    pub fn drive(&mut self, sys: &dyn RemoteControlSystem, jobs: Vec<Job>) {
        let mut queue: std::collections::VecDeque<Job> = jobs.into();
        while let Some(job) = queue.pop_front() {
            match job {
                Job::ObserveForApply(change) => queue.extend(self.observed_for_apply(change, observe(sys))),
                Job::Apply(change) => {
                    let outcome = apply(change, sys);
                    queue.extend(self.applied(change, outcome, sys));
                }
                Job::Refresh => queue.extend(self.refreshed(observe(sys))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procs::classifier::ProcRow;
    use crate::vault::access::MemoryDefaults;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const CLAUDE: &str = "/Users/bbdaniels/.local/bin/claude";
    const VERSIONED: &str = "/Users/bbdaniels/.local/share/claude/versions/2.1.319";

    fn row(pid: i64, ppid: i64, command: &str) -> ProcRow {
        ProcRow { pid, ppid, rss_kb: 1000, elapsed: 60.0, tty: "??".into(), command: command.into() }
    }

    /// The server (100) with two sessions, one the versioned binary; a
    /// session's own MCP server and shell below it; an unrelated claude.
    fn table() -> ProcessTable {
        ProcessTable::new(vec![
            row(1, 0, "/sbin/launchd"),
            row(100, 1, &format!("{CLAUDE} remote-control --name Mac --capacity 8")),
            row(200, 100, &format!("{CLAUDE} --print --session-id a --input-format stream-json")),
            row(201, 100, &format!("{VERSIONED} --print --session-id b --input-format stream-json")),
            row(300, 200, &format!("{CLAUDE} mcp serve")),
            row(301, 200, "/bin/zsh -c ls"),
            row(202, 100, "/usr/bin/caffeinate -i"),
            row(400, 1, &format!("{CLAUDE} --resume c")),
        ])
    }

    use RemoteControlChange::{Reload, TurnOff};

    // Ported from RemoteControlReloadTests.swift.

    #[test]
    fn counts_the_claude_children_of_the_server_only() {
        assert_eq!(live_sessions(Some(100), &table()), 2);
    }

    #[test]
    fn no_server_or_a_gone_server_has_no_sessions() {
        assert_eq!(live_sessions(None, &table()), 0);
        assert_eq!(live_sessions(Some(999), &table()), 0);
        let idle = ProcessTable::new(vec![row(100, 1, &format!("{CLAUDE} remote-control --name Mac"))]);
        assert_eq!(live_sessions(Some(100), &idle), 0);
    }

    #[test]
    fn waits_only_while_a_running_server_has_sessions() {
        assert!(must_wait(true, 1));
        assert!(!must_wait(true, 0));
        assert!(!must_wait(false, 3));
    }

    #[test]
    fn turning_off_wins_over_a_reload() {
        assert_eq!(merge(Reload, None), Reload);
        assert_eq!(merge(Reload, Some(Reload)), Reload);
        assert_eq!(merge(TurnOff, Some(Reload)), TurnOff);
        assert_eq!(merge(Reload, Some(TurnOff)), TurnOff);
    }

    #[test]
    fn turning_back_on_cancels_a_waiting_turn_off() {
        assert_eq!(turned_back_on(Some(TurnOff), true), None);
        assert_eq!(turned_back_on(Some(TurnOff), false), Some(Reload));
        assert_eq!(turned_back_on(Some(Reload), true), Some(Reload));
        assert_eq!(turned_back_on(None, true), None);
    }

    #[test]
    fn the_header_says_what_waits() {
        let s = |live, waiting| status(false, Some(100), true, "Mac", live, waiting);
        assert_eq!(s(2, Some(Reload)), "Running as Mac (pid 100) · restarts with its new settings when its 2 sessions end");
        assert_eq!(s(1, Some(TurnOff)), "Running as Mac (pid 100) · turns off when its 1 session ends");
        assert_eq!(s(1, None), "Running as Mac (pid 100) · 1 session");
        assert_eq!(s(0, None), "Running as Mac (pid 100)");
        assert_eq!(status(true, Some(100), true, "Mac", 0, None), "Restarting");
        assert_eq!(status(false, None, true, "Mac", 0, None), "Enabled, not running");
        assert_eq!(status(false, None, false, "Mac", 0, None), "Off");
    }

    // Beyond the Swift tests: the definition, launchctl's answer, and the
    // launchd agent against a made-up machine.

    #[test]
    fn a_session_gets_the_permission_mode_in_its_own_vocabulary_with_a_leading_space() {
        assert_eq!(LaunchPermissionMode::Inherit.cli_flag(), "");
        assert_eq!(LaunchPermissionMode::Manual.cli_flag(), " --permission-mode manual");
        assert_eq!(LaunchPermissionMode::Bypass.cli_flag(), " --permission-mode bypassPermissions");
        assert_eq!(LaunchPermissionMode::ALL.map(|m| m.title())[1], "Manual \u{2014} ask every time");
        assert_eq!(LaunchPermissionMode::Plan.symbol(), "list.bullet.clipboard");
        assert_eq!(LaunchPermissionMode::Auto.color_name(), "yellow");
    }

    #[test]
    fn the_permission_mode_gives_the_server_its_own_vocabulary() {
        assert_eq!(LaunchPermissionMode::Inherit.remote_control_arguments(), Vec::<String>::new());
        assert_eq!(LaunchPermissionMode::Manual.remote_control_arguments(), vec!["--permission-mode", "default"]);
        assert_eq!(LaunchPermissionMode::Bypass.remote_control_arguments(), vec!["--permission-mode", "bypassPermissions"]);
        let mut d = MemoryDefaults::default();
        assert_eq!(LaunchPermissionMode::current(&d), LaunchPermissionMode::Inherit);
        d.set_string(LaunchPermissionMode::DEFAULTS_KEY, "plan");
        assert_eq!(LaunchPermissionMode::current(&d), LaunchPermissionMode::Plan);
        d.set_string(LaunchPermissionMode::DEFAULTS_KEY, "bogus");
        assert_eq!(LaunchPermissionMode::current(&d), LaunchPermissionMode::Inherit);
    }

    #[test]
    fn the_command_line_reads_the_app_domain_through_foundations_search_list() {
        // Inside the app its own standard defaults are the Swift helper's
        // search list; anywhere else the app's domain is a suite, which
        // still searches the argument and global domains.
        assert_eq!(defaults_store(Some(DEFAULTS_DOMAIN)), DefaultsStore::Standard);
        assert_eq!(defaults_store(Some("com.example.other")), DefaultsStore::Suite);
        assert_eq!(defaults_store(None), DefaultsStore::Suite);
        assert_eq!(LaunchPermissionMode::from_stored(None), LaunchPermissionMode::Inherit);
        assert_eq!(LaunchPermissionMode::from_stored(Some("acceptEdits".into())), LaunchPermissionMode::AcceptEdits);
        assert_eq!(LaunchPermissionMode::from_stored(Some("bogus".into())), LaunchPermissionMode::Inherit);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(permission_mode_from_user_defaults(), LaunchPermissionMode::Inherit);
    }

    #[test]
    fn the_plist_is_the_launchd_job_the_swift_helper_writes() {
        let p = plist("/Users/x", LaunchPermissionMode::Auto);
        let d = p.as_dictionary().unwrap();
        let args: Vec<&str> =
            d["ProgramArguments"].as_array().unwrap().iter().map(|v| v.as_string().unwrap()).collect();
        assert_eq!(
            args,
            ["/Users/x/.local/bin/claude", "remote-control", "--name", "Mac", "--capacity", "8", "--permission-mode", "auto"]
        );
        assert_eq!(d["Label"].as_string(), Some(LABEL));
        assert_eq!(d["WorkingDirectory"].as_string(), Some("/Users/x/Projects"));
        assert_eq!(d["RunAtLoad"].as_boolean(), Some(true));
        assert_eq!(d["KeepAlive"].as_boolean(), Some(true));
        assert_eq!(d["ThrottleInterval"].as_signed_integer(), Some(30));
        assert_eq!(
            d["EnvironmentVariables"].as_dictionary().unwrap()["PATH"].as_string(),
            Some("/Users/x/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
        );
        assert_eq!(d["StandardOutPath"].as_string(), Some("/dev/null"));
        assert_eq!(d["StandardErrorPath"].as_string(), Some("/Users/x/Library/Logs/claude-remote-control.log"));
        assert_eq!(d.len(), 9);
    }

    #[test]
    fn an_installed_plist_is_current_only_when_foundation_would_call_it_equal() {
        let want = plist("/Users/x", LaunchPermissionMode::Inherit);
        let xml = plist_xml(&want);
        assert!(installed_matches(Some(&xml), &want));
        let mut binary = Vec::new();
        want.to_writer_binary(&mut binary).unwrap();
        assert!(installed_matches(Some(&binary), &want), "a binary plist reads the same");
        assert!(!installed_matches(Some(&xml), &plist("/Users/x", LaunchPermissionMode::Plan)));
        assert!(!installed_matches(None, &want));
        assert!(!installed_matches(Some(b"not a plist"), &want));
        // NSNumber: an integer 1 is equal to a boolean true.
        let mut d = want.as_dictionary().unwrap().clone();
        d.insert("RunAtLoad".into(), plist::Value::Integer(1.into()));
        assert!(installed_matches(Some(&plist_xml(&plist::Value::Dictionary(d))), &want));
        let array = plist_xml(&plist::Value::Array(vec![]));
        assert!(!installed_matches(Some(&array), &want), "a root that is not a dictionary");
    }

    #[test]
    fn launchctl_print_gives_the_pid_only_while_running() {
        let out = "gui/501/com.bbdaniels.claude-remote-control = {\n\tstate = running\n\tpid = 4242\n}\n";
        assert_eq!(running_pid(0, out), Some(4242));
        assert_eq!(running_pid(113, out), None);
        assert_eq!(running_pid(0, "\tstate = not running\n\tpid = 4242\n"), None);
        assert_eq!(running_pid(0, "\tstate = running\n"), None);
    }

    // A made-up machine for the launchd agent.

    #[derive(Default)]
    struct World {
        files: BTreeMap<PathBuf, Vec<u8>>,
        /// launchd has the job; its pid when running.
        loaded: bool,
        running: Option<i64>,
        /// `print` calls that still answer loaded after a bootout.
        tearing_down: u32,
        bootstrap_status: i32,
        table: Vec<ProcRow>,
        calls: Vec<String>,
        sleeps: u32,
        mode: Option<LaunchPermissionMode>,
    }

    struct Machine(RefCell<World>);

    impl Machine {
        fn new() -> Self {
            Self(RefCell::new(World::default()))
        }
        fn running(self, pid: i64, sessions: usize) -> Self {
            {
                let mut w = self.0.borrow_mut();
                w.loaded = true;
                w.running = Some(pid);
                w.table.push(row(pid, 1, &format!("{CLAUDE} remote-control --name Mac --capacity 8")));
                for i in 0..sessions {
                    w.table.push(row(pid + 1 + i as i64, pid, &format!("{CLAUDE} --print --session-id s{i}")));
                }
            }
            self
        }
        fn installed(self, mode: LaunchPermissionMode) -> Self {
            let path = plist_path("/Users/x");
            self.0.borrow_mut().files.insert(path, plist_xml(&plist("/Users/x", mode)));
            self
        }
        fn calls(&self) -> Vec<String> {
            self.0.borrow().calls.clone()
        }
        fn has_plist(&self) -> bool {
            self.0.borrow().files.contains_key(&plist_path("/Users/x"))
        }
    }

    impl RemoteControlSystem for Machine {
        fn launchctl(&self, args: &[&str]) -> (i32, String) {
            let mut w = self.0.borrow_mut();
            w.calls.push(args.join(" "));
            match args[0] {
                "print" => {
                    if w.tearing_down > 0 {
                        w.tearing_down -= 1;
                        return (0, "\tstate = not running\n".into());
                    }
                    if !w.loaded {
                        return (113, "Could not find service".into());
                    }
                    match w.running {
                        Some(pid) => (0, format!("\tstate = running\n\tpid = {pid}\n")),
                        None => (0, "\tstate = not running\n".into()),
                    }
                }
                "bootout" => {
                    w.loaded = false;
                    w.running = None;
                    w.table.clear();
                    (0, String::new())
                }
                "bootstrap" => {
                    if w.bootstrap_status == 0 {
                        w.loaded = true;
                        w.running = Some(777);
                        (0, String::new())
                    } else {
                        (w.bootstrap_status, "Bootstrap failed: 5: Input/output error\n".into())
                    }
                }
                _ => (1, String::new()),
            }
        }
        fn file_exists(&self, path: &Path) -> bool {
            self.0.borrow().files.contains_key(path)
        }
        fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
            self.0.borrow().files.get(path).cloned()
        }
        fn write_file(&self, path: &Path, data: &[u8]) -> Result<(), String> {
            self.0.borrow_mut().files.insert(path.to_path_buf(), data.to_vec());
            Ok(())
        }
        fn remove_file(&self, path: &Path) -> Result<(), String> {
            self.0.borrow_mut().files.remove(path);
            Ok(())
        }
        fn process_table(&self) -> ProcessTable {
            ProcessTable::new(self.0.borrow().table.clone())
        }
        fn sleep_quarter_second(&self) {
            self.0.borrow_mut().sleeps += 1;
        }
        fn uid(&self) -> u32 {
            501
        }
        fn home(&self) -> String {
            "/Users/x".into()
        }
        fn permission_mode(&self) -> LaunchPermissionMode {
            self.0.borrow().mode.unwrap_or(LaunchPermissionMode::Inherit)
        }
    }

    #[test]
    fn turning_on_writes_the_plist_and_bootstraps_it() {
        let m = Machine::new();
        assert_eq!(apply(Reload, &m), RemoteControlOutcome::Applied);
        assert!(m.has_plist());
        assert_eq!(
            m.calls(),
            [
                "print gui/501/com.bbdaniels.claude-remote-control",
                "print gui/501/com.bbdaniels.claude-remote-control",
                "bootstrap gui/501 /Users/x/Library/LaunchAgents/com.bbdaniels.claude-remote-control.plist",
            ]
        );
    }

    #[test]
    fn a_reload_of_a_running_current_server_is_nothing_to_do() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 2);
        assert_eq!(apply(Reload, &m), RemoteControlOutcome::Applied);
        assert!(!m.calls().iter().any(|c| c.starts_with("bootout")));
    }

    #[test]
    fn a_change_waits_while_the_server_has_sessions() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 2);
        assert_eq!(apply(TurnOff, &m), RemoteControlOutcome::Waits(2));
        m.0.borrow_mut().mode = Some(LaunchPermissionMode::Plan);
        assert_eq!(apply(Reload, &m), RemoteControlOutcome::Waits(2));
        assert!(m.has_plist());
    }

    #[test]
    fn a_reload_boots_out_and_waits_for_the_old_job_to_leave() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 0);
        m.0.borrow_mut().mode = Some(LaunchPermissionMode::Plan);
        // The first print after the bootout still sees it tearing down.
        let outcome = {
            // bootout happens inside load, so arm the tear-down on the fly:
            // two prints answer "loaded" after it.
            struct Arm<'a>(&'a Machine);
            impl RemoteControlSystem for Arm<'_> {
                fn launchctl(&self, args: &[&str]) -> (i32, String) {
                    let r = self.0.launchctl(args);
                    if args[0] == "bootout" {
                        self.0 .0.borrow_mut().tearing_down = 2;
                    }
                    r
                }
                fn file_exists(&self, p: &Path) -> bool {
                    self.0.file_exists(p)
                }
                fn read_file(&self, p: &Path) -> Option<Vec<u8>> {
                    self.0.read_file(p)
                }
                fn write_file(&self, p: &Path, d: &[u8]) -> Result<(), String> {
                    self.0.write_file(p, d)
                }
                fn remove_file(&self, p: &Path) -> Result<(), String> {
                    self.0.remove_file(p)
                }
                fn process_table(&self) -> ProcessTable {
                    self.0.process_table()
                }
                fn sleep_quarter_second(&self) {
                    self.0.sleep_quarter_second()
                }
                fn uid(&self) -> u32 {
                    501
                }
                fn home(&self) -> String {
                    self.0.home()
                }
                fn permission_mode(&self) -> LaunchPermissionMode {
                    self.0.permission_mode()
                }
            }
            apply(Reload, &Arm(&m))
        };
        assert_eq!(outcome, RemoteControlOutcome::Applied);
        assert_eq!(m.0.borrow().sleeps, 2);
        assert!(installed_plist_is_current(&m), "the new definition is installed");
        assert_eq!(m.0.borrow().running, Some(777));
    }

    #[test]
    fn a_failed_bootstrap_says_its_status_and_output() {
        let m = Machine::new();
        m.0.borrow_mut().bootstrap_status = 5;
        assert_eq!(
            apply(Reload, &m),
            RemoteControlOutcome::Failed("launchctl bootstrap failed (5): Bootstrap failed: 5: Input/output error\n".into())
        );
    }

    #[test]
    fn turning_off_boots_out_and_deletes_the_plist() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 0);
        assert_eq!(apply(TurnOff, &m), RemoteControlOutcome::Applied);
        assert!(!m.has_plist());
        assert!(m.calls().contains(&"bootout gui/501/com.bbdaniels.claude-remote-control".to_string()));
    }

    #[test]
    fn the_command_line_reports_the_state_and_refuses_to_end_sessions() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 1);
        let out = command_line("off", &m);
        assert_eq!(out.exit_code, 1);
        assert_eq!(
            out.stderr,
            "Remote Control has 1 live session, which turning it off would end; nothing was changed. Run this again when they end.\n"
        );
        assert_eq!(out.stdout, "Remote Control: running (pid 100), 1 live sessions\n", "the Swift plural, kept");

        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 2);
        m.0.borrow_mut().mode = Some(LaunchPermissionMode::Plan);
        assert!(command_line("on", &m).stderr.contains("2 live sessions, which restarting it would end"));

        let off = Machine::new();
        assert_eq!(
            command_line("status", &off),
            CommandOutput { exit_code: 0, stdout: "Remote Control: off\n".into(), stderr: String::new() }
        );
        let enabled = Machine::new().installed(LaunchPermissionMode::Inherit);
        assert_eq!(command_line("status", &enabled).stdout, "Remote Control: enabled, not running\n");
        let bad = command_line("maybe", &off);
        assert_eq!((bad.exit_code, bad.stderr.as_str()), (1, "Usage: LoupeHUD --remote-control on|off|status\n"));
        let on = command_line("on", &off);
        assert_eq!((on.exit_code, on.stdout.as_str()), (0, "Remote Control: running (pid 777)\n"));
    }

    // The service's state machine.

    #[test]
    fn turning_off_with_live_sessions_waits_and_the_toggle_shows_off_at_once() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 1);
        let mut s = RemoteControlServer::new();
        let jobs = s.start(&m);
        s.drive(&m, jobs);
        assert!(s.is_on());
        assert_eq!(s.status(), "Running as Mac (pid 100) · 1 session");

        let job = s.set_enabled(false, &m);
        assert_eq!(job, Some(Job::ObserveForApply(TurnOff)));
        assert!(!s.is_on());
        s.drive(&m, job.into_iter().collect());
        assert_eq!(s.waiting, Some(TurnOff));
        assert_eq!(s.status(), "Running as Mac (pid 100) · turns off when its 1 session ends");
        assert!(m.has_plist());

        // The session ends; the next poll applies the turn-off.
        m.0.borrow_mut().table.retain(|r| r.pid == 100);
        s.drive(&m, vec![s.clone().refresh()]);
        assert_eq!(s.waiting, None);
        assert!(!m.has_plist());
        assert_eq!(s.status(), "Off");
    }

    #[test]
    fn turning_back_on_while_a_turn_off_waits_only_cancels_it() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 1);
        let mut s = RemoteControlServer::new();
        let jobs = s.start(&m);
        s.drive(&m, jobs);
        let job = s.set_enabled(false, &m);
        s.drive(&m, job.into_iter().collect());
        assert_eq!(s.set_enabled(true, &m), None, "nothing waits: the definition is current");
        assert_eq!(s.waiting, None);
        assert!(s.is_on());
    }

    #[test]
    fn a_permission_mode_change_reloads_only_an_installed_stale_plist() {
        let m = Machine::new().installed(LaunchPermissionMode::Inherit).running(100, 0);
        let mut s = RemoteControlServer::new();
        assert_eq!(s.sync_with_permission_mode(&m), None, "current");
        m.0.borrow_mut().mode = Some(LaunchPermissionMode::Plan);
        let job = s.sync_with_permission_mode(&m);
        assert_eq!(job, Some(Job::ObserveForApply(Reload)));
        s.drive(&m, job.into_iter().collect());
        assert!(installed_plist_is_current(&m));
        assert_eq!(s.waiting, None);
        assert_eq!(s.pid, Some(777));

        let off = Machine::new();
        off.0.borrow_mut().mode = Some(LaunchPermissionMode::Plan);
        assert_eq!(RemoteControlServer::new().sync_with_permission_mode(&off), None, "never enables a disabled server");
    }

    #[test]
    fn nothing_is_asked_while_busy_or_already_checking() {
        let m = Machine::new();
        let mut s = RemoteControlServer::new();
        assert_eq!(s.set_enabled(true, &m), Some(Job::ObserveForApply(Reload)));
        assert_eq!(s.set_enabled(false, &m), None, "a check is in flight; the turn-off is merged in");
        assert_eq!(s.waiting, Some(TurnOff));
        // The check for the reload comes back: the change moved on, so check again.
        assert_eq!(s.observed_for_apply(Reload, Seen { enabled: false, pid: None, live: 0 }), Some(Job::ObserveForApply(TurnOff)));
        assert_eq!(s.observed_for_apply(TurnOff, Seen { enabled: false, pid: None, live: 0 }), Some(Job::Apply(TurnOff)));
        assert!(s.is_busy);
        assert_eq!(s.status(), "Restarting");
        assert_eq!(s.set_enabled(true, &m), None);
    }
}
