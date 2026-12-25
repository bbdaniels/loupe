//! Failure feedback (`loupe_trial_failure_feedback`): a watcher runs the
//! project's tests when its files change, and a failure's output is sent to
//! the session.
//!
//! `failure_feedback.watch`, in a tab whose Claude session runs in a project
//! folder (`session_cwd`), asks for the test command (an empty line takes
//! `loupe_trial_failure_feedback_test_command`) and watches the folder's
//! files (`watch_files`, which leaves out hidden and build output folders).
//! The command runs once at once, to show where the tests stand, and then
//! after each settled burst of changes, through the login shell in that
//! folder, off the GUI thread (`run_job`, `run_command`), killed after
//! `loupe_trial_failure_feedback_timeout_secs`. A run that fails, or times
//! out, after a change is sent to the session through `send_when_idle`:
//! `loupe_trial_failure_feedback_prompt`, the command and how it ended, and
//! the last `loupe_trial_failure_feedback_max_lines` lines of its output,
//! escape sequences taken out. So the session gets it when its turn is over,
//! not in the middle of the edit that broke the tests.
//!
//! Only the newest result waits: a run that starts takes back a failure
//! still waiting from the run before, and a pass takes it back too. A
//! failure the same as the last one delivered (`report_key`, digits left out,
//! so that a run's timings do not count) is not sent again, and after
//! `loupe_trial_failure_feedback_max_sends` failures delivered in a row none
//! is sent until the tests pass or Ben watches anew. Changes made while a
//! run is under way start one more run after it; a test run that itself
//! writes files in the folder could set that off again and again, so at most
//! `MAX_RERUNS` such runs follow one another before the watch waits for a
//! change made while no run is under way.
//!
//! The tab's title shows where the tests stand (`Tests: running`, `Tests:
//! pass`, `Tests: fail, sent`). `failure_feedback.run` runs them now and
//! sends a failure; `failure_feedback.stop` ends the watch. Several tabs in
//! one folder share one watch, and a failure goes to each of them. With the
//! switch turned off, every watch ends. A watch that ends (the last of its
//! tabs stops it or closes, or the switch goes off) kills its run under way,
//! and a result or a file watch that comes in for a watch or a run no longer
//! there is dropped, so it never lands on a new watch of the same folder.
//! The watch on the files is set up off the GUI thread too, for a large
//! folder takes a while to watch.

use super::{
    cancel_sends, refresh_windows, run_command_until, run_job, send_when_idle, session_cwd,
    waiting, watch_files, ActionContext, ActionSpec, Badge, Cancel, CommandOutput, Feature,
    FileWatch, Notices, Place, Refusal, Sent, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub struct FailureFeedback;
pub static FEATURE: FailureFeedback = FailureFeedback;

const NAME: &str = "failure_feedback";

/// How many runs set off only by changes made during the run before may
/// follow one another.
const MAX_RERUNS: u32 = 2;

/// How long a notice about an action stays on the tab.
const NOTICE_FOR: Duration = Duration::from_secs(8);

const PASS_COLOR: &str = "#60c060";
const FAIL_COLOR: &str = "#e05050";
const NOTICE_COLOR: &str = "#e0a040";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "failure_feedback.watch",
        brief: "Watch this session's folder and send it its test failures",
        doc: "Asks for the test command, then runs it whenever the folder's files change \
              and sends a failure's output to the session",
        keys: &[],
    },
    ActionSpec {
        name: "failure_feedback.run",
        brief: "Run the watched tests of this session now",
        doc: "Runs the test command of the front pane's watch now, and sends a failure",
        keys: &[],
    },
    ActionSpec {
        name: "failure_feedback.stop",
        brief: "Stop watching this session's tests",
        doc: "Ends the front pane's test watch and takes back a failure still waiting to go",
        keys: &[],
    },
];

// ---------------------------------------------------------------- Runs

/// Where a watch's tests stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    Running,
    Passed,
    /// The command could not be started.
    NotRun,
    Failed(Verdict),
}

/// What became of a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// It is sent (or waits for the session to go idle).
    Send,
    /// The run was the first, or Ben's own: shown, sent only if Ben ran it.
    Shown,
    /// The same as the last failure delivered: not sent again.
    Repeated,
    /// `max_sends` failures were delivered in a row: not sent.
    Capped,
}

/// A watch's runs, as a state machine fed the changes and the results; pure.
#[derive(Debug)]
struct Runs {
    standing: Standing,
    running: bool,
    /// Whether the run under way sends its failure: a run after a change, or
    /// one Ben asked for, does; the first does not.
    sends: bool,
    /// Changes came while a run was under way.
    dirty: bool,
    /// Runs in a row set off only by changes during the run before.
    reruns: u32,
    /// The failure waiting in the outbox: its tag and its key.
    pending: Option<(u64, String)>,
    /// The key of the last failure delivered, and how many were delivered
    /// in a row since the tests last passed.
    delivered: Option<String>,
    delivered_count: u32,
}

impl Runs {
    fn new() -> Self {
        Self {
            standing: Standing::Running,
            running: false,
            sends: false,
            dirty: false,
            reruns: 0,
            pending: None,
            delivered: None,
            delivered_count: 0,
        }
    }

    /// A run is asked for: by a change (`sends`), or as the first run. True
    /// when it starts now; false when one is under way, which a change
    /// marks to run again after it.
    fn ask(&mut self, sends: bool) -> bool {
        if self.running {
            self.dirty |= sends;
            return false;
        }
        self.reruns = 0;
        self.start(sends);
        true
    }

    fn start(&mut self, sends: bool) {
        self.running = true;
        self.sends = sends;
        self.standing = Standing::Running;
        self.pending = None;
    }

    /// The run under way ended, passing or failing with report key `key`.
    /// Returns the verdict on a failure and whether a run starts again now.
    fn finished(&mut self, passed: bool, key: &str, max_sends: u32) -> (Option<Verdict>, bool) {
        self.running = false;
        let verdict = if passed {
            self.standing = Standing::Passed;
            self.delivered = None;
            self.delivered_count = 0;
            None
        } else {
            let verdict = if !self.sends {
                Verdict::Shown
            } else if self.delivered.as_deref() == Some(key) {
                Verdict::Repeated
            } else if self.delivered_count >= max_sends {
                Verdict::Capped
            } else {
                Verdict::Send
            };
            self.standing = Standing::Failed(verdict.clone());
            Some(verdict)
        };
        let again = self.dirty && self.reruns < MAX_RERUNS;
        if self.dirty {
            self.dirty = false;
            if again {
                self.reruns += 1;
                self.start(true);
            }
        }
        (verdict, again)
    }

    /// The command could not be started.
    fn not_run(&mut self) {
        self.running = false;
        self.dirty = false;
        self.standing = Standing::NotRun;
    }

    /// The failure tagged `tag` was delivered.
    fn sent(&mut self, tag: u64) {
        let Some((pending, key)) = self.pending.clone() else {
            return;
        };
        if pending != tag {
            return;
        }
        if self.delivered.as_deref() != Some(key.as_str()) {
            self.delivered = Some(key);
            self.delivered_count += 1;
        }
    }
}

// ---------------------------------------------------------------- Reports

/// `text` with terminal escape sequences taken out and each line as it would
/// end up on screen after carriage returns (a progress bar's last state).
fn plain_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // A control sequence: parameters, then one final byte.
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // An operating system command: up to BEL or ESC backslash.
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.lines()
        .map(|line| line.rsplit('\r').find(|s| !s.is_empty()).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The last lines of `text` that are not blank at its end: at most `max`,
/// and how many lines it had.
fn tail(text: &str, max: usize) -> (Vec<&str>, usize) {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let n = if text.trim().is_empty() {
        0
    } else {
        lines.len()
    };
    let from = n.saturating_sub(max);
    (lines[from..n].to_vec(), n)
}

/// The share of `max` lines each of the output and the error output gets:
/// the error output up to a third, the output the rest, and a part either
/// does not use goes to the other.
fn line_budget(stdout_lines: usize, stderr_lines: usize, max: usize) -> (usize, usize) {
    let err = stderr_lines.min(max / 3);
    let out = stdout_lines.min(max - err);
    let err = stderr_lines.min(max - out);
    (out, err)
}

/// How a run ended, in words.
fn ending(output: &CommandOutput, limit: Duration) -> String {
    if output.timed_out {
        format!("it timed out after {} seconds", limit.as_secs())
    } else {
        match output.status {
            Some(code) => format!("it exited with code {code}"),
            None => "a signal ended it".to_string(),
        }
    }
}

/// The prompt that reports a failed run: `lead`, the command and folder and
/// how it ended, and the last lines of its output and error output.
fn report(
    lead: &str,
    command: &str,
    folder: &Path,
    output: &CommandOutput,
    limit: Duration,
    max_lines: usize,
) -> String {
    let stdout = plain_text(&output.stdout);
    let stderr = plain_text(&output.stderr);
    let (_, out_n) = tail(&stdout, usize::MAX);
    let (_, err_n) = tail(&stderr, usize::MAX);
    let (out_budget, err_budget) = line_budget(out_n, err_n, max_lines.max(1));
    let mut text = format!(
        "{}\n\nThe test command `{}` ran in {} and {}.",
        lead.trim(),
        command,
        folder.display(),
        ending(output, limit)
    );
    let mut section = |name: &str, body: &str, budget: usize| {
        let (lines, n) = tail(body, budget);
        if lines.is_empty() {
            return;
        }
        let which = if lines.len() == n {
            format!("Its {name}:")
        } else {
            format!("The last {} of the {n} lines of its {name}:", lines.len())
        };
        text.push_str(&format!("\n\n{which}\n\n```\n{}\n```", lines.join("\n")));
    };
    section("output", &stdout, out_budget);
    section("error output", &stderr, err_budget);
    if out_n == 0 && err_n == 0 {
        text.push_str(" It printed nothing.");
    }
    text
}

/// What makes two failures the same: the report with its digits and
/// whitespace taken out, so that a run's timings and counts of seconds do
/// not make a failure new.
fn report_key(report: &str) -> String {
    report
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_digit())
        .collect()
}

/// A tag for the outbox from a report's key.
fn tag_of(key: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

// ---------------------------------------------------------------- Watches

/// Ids for watches and runs, so that what comes in for one that has ended
/// is not taken by the one in its place.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// One watched folder.
struct Watch {
    id: u64,
    command: String,
    panes: Vec<PaneId>,
    runs: Runs,
    /// The run under way: its id, and the way to end it.
    run: Option<(u64, Cancel)>,
    /// The watch on the files, once it is set up (`files_set_up`).
    files: Option<FileWatch>,
}

impl Watch {
    fn new(command: String, pane: PaneId) -> Self {
        Self {
            id: next_id(),
            command,
            panes: vec![pane],
            runs: Runs::new(),
            run: None,
            files: None,
        }
    }

    /// A new run under way, in place of any before it, which is ended.
    fn begin_run(&mut self) -> (u64, Cancel) {
        let run = (next_id(), Cancel::new());
        if let Some((_, before)) = self.run.replace(run.clone()) {
            before.cancel();
        }
        run
    }

    /// Run `run` ended; whether it is the run under way, whose result counts.
    fn end_run(&mut self, run: u64) -> bool {
        match &self.run {
            Some((id, _)) if *id == run => {
                self.run = None;
                true
            }
            _ => false,
        }
    }
}

impl Drop for Watch {
    /// A watch that ends kills its run under way.
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.run {
            cancel.cancel();
        }
    }
}

lazy_static::lazy_static! {
    static ref WATCHES: Mutex<HashMap<PathBuf, Watch>> = Mutex::new(HashMap::new());
}

fn watches() -> MutexGuard<'static, HashMap<PathBuf, Watch>> {
    WATCHES.lock().unwrap_or_else(|e| e.into_inner())
}

static NOTICES: Notices = Notices::new(NOTICE_FOR);

/// The folder pane `pane`'s watch is on.
fn folder_of(pane: PaneId) -> Option<PathBuf> {
    watches()
        .iter()
        .find(|(_, w)| w.panes.contains(&pane))
        .map(|(root, _)| root.clone())
}

/// Whether the switch is still on; when it is not, every watch ends.
fn still_on() -> bool {
    if config::configuration().loupe_trial_failure_feedback {
        return true;
    }
    let ended: Vec<Watch> = watches().drain().map(|(_, w)| w).collect();
    for watch in &ended {
        for pane in &watch.panes {
            cancel_sends(NAME, *pane, None);
        }
    }
    drop(ended);
    false
}

/// Starts watching folder `root` for pane `pane` with `command`, or adds the
/// pane to the watch already there, and runs the tests once.
fn watch(pane: PaneId, root: PathBuf, command: String) {
    // One pane, one watch: a pane watched elsewhere leaves that watch.
    stop(pane);
    let mut all = watches();
    if let Some(watch) = all.get_mut(&root) {
        watch.panes.push(pane);
        watch.command = command;
        watch.runs.delivered = None;
        watch.runs.delivered_count = 0;
        drop(all);
        NOTICES.show(pane, "Tests: watched".to_string(), Instant::now());
        refresh_windows();
        return;
    }
    let watch = Watch::new(command, pane);
    let id = watch.id;
    all.insert(root.clone(), watch);
    let start = all.get_mut(&root).map_or(false, |w| w.runs.ask(false));
    drop(all);
    set_up_files(id, root.clone());
    if start {
        launch(root);
    }
}

/// Sets up the watch on the files under `root` for watch `id`, off the GUI
/// thread.
fn set_up_files(id: u64, root: PathBuf) {
    let on_change = {
        let root = root.clone();
        move |_paths: Vec<PathBuf>| changed(&root, id)
    };
    let job_root = root.clone();
    run_job(
        move || watch_files(&job_root, on_change),
        move |result| files_set_up(id, root, result),
    );
}

/// The watch on the files under `root` for watch `id` is set up, or could
/// not be. Dropped when that watch has ended; a watch whose files cannot be
/// watched ends.
fn files_set_up(id: u64, root: PathBuf, result: anyhow::Result<FileWatch>) {
    if !still_on() {
        return;
    }
    let mut all = watches();
    let ours = all.get(&root).map_or(false, |w| w.id == id);
    match result {
        Ok(files) if ours => {
            if let Some(watch) = all.get_mut(&root) {
                watch.files = Some(files);
            }
        }
        Ok(files) => {
            drop(all);
            // It ends as it drops, outside the lock.
            drop(files);
        }
        Err(err) => {
            log::warn!(
                "Loupe failure feedback: watching {}: {err:#}",
                root.display()
            );
            let ended = if ours { all.remove(&root) } else { None };
            drop(all);
            if let Some(watch) = &ended {
                for pane in &watch.panes {
                    cancel_sends(NAME, *pane, None);
                    NOTICES.show(*pane, "Tests: cannot watch".to_string(), Instant::now());
                }
            }
            drop(ended);
            refresh_windows();
        }
    }
}

/// Ends pane `pane`'s watch, and the watch itself when no pane is left.
fn stop(pane: PaneId) {
    cancel_sends(NAME, pane, None);
    let ended = {
        let mut all = watches();
        for watch in all.values_mut() {
            watch.panes.retain(|p| *p != pane);
        }
        let empty: Vec<PathBuf> = all
            .iter()
            .filter(|(_, w)| w.panes.is_empty())
            .map(|(root, _)| root.clone())
            .collect();
        empty
            .into_iter()
            .filter_map(|root| all.remove(&root))
            .collect::<Vec<_>>()
    };
    // The file watch ends as it drops, outside the lock.
    drop(ended);
}

/// The files under `root`, watched for watch `id`, changed.
fn changed(root: &Path, id: u64) {
    if !still_on() {
        return;
    }
    let start = watches()
        .get_mut(root)
        .filter(|watch| watch.id == id)
        .map_or(false, |watch| watch.runs.ask(true));
    if start {
        launch(root.to_path_buf());
    }
}

/// Runs the tests of the watch on `root`, whose `runs` has started a run.
fn launch(root: PathBuf) {
    let config = config::configuration();
    let limit = Duration::from_secs(config.loupe_trial_failure_feedback_timeout_secs.max(1));
    let Some((command, panes, (run, cancel))) = watches()
        .get_mut(&root)
        .map(|w| (w.command.clone(), w.panes.clone(), w.begin_run()))
    else {
        return;
    };
    // A failure still waiting is from before this run: it is stale now.
    for pane in &panes {
        cancel_sends(NAME, *pane, None);
    }
    refresh_windows();
    let job_root = root.clone();
    let job_command = command.clone();
    run_job(
        move || run_command_until(&job_command, Some(job_root.as_path()), limit, &cancel),
        move |result| finished(root, run, command, limit, result),
    );
}

/// Run `run` of `command` in `root` ended. Dropped when it is not the run
/// under way of the watch on `root` (that watch ended, or it is a new one).
fn finished(
    root: PathBuf,
    run: u64,
    command: String,
    limit: Duration,
    result: anyhow::Result<CommandOutput>,
) {
    if !still_on() {
        return;
    }
    let current = watches()
        .get_mut(&root)
        .map_or(false, |watch| watch.end_run(run));
    if !current {
        log::debug!(
            "Loupe failure feedback: a run in {} ended after its watch",
            root.display()
        );
        return;
    }
    let config = config::configuration();
    let output = match result {
        Ok(output) => output,
        Err(err) => {
            log::warn!(
                "Loupe failure feedback: running `{command}` in {}: {err:#}",
                root.display()
            );
            if let Some(watch) = watches().get_mut(&root) {
                watch.runs.not_run();
            }
            refresh_windows();
            return;
        }
    };
    let text = report(
        &config.loupe_trial_failure_feedback_prompt,
        &command,
        &root,
        &output,
        limit,
        config.loupe_trial_failure_feedback_max_lines,
    );
    let key = report_key(&text);
    let (verdict, send, again, panes) = {
        let mut all = watches();
        let Some(watch) = all.get_mut(&root) else {
            return;
        };
        let (verdict, again) = watch.runs.finished(
            output.success(),
            &key,
            config.loupe_trial_failure_feedback_max_sends,
        );
        // A failure followed at once by another run would only be taken
        // back by it.
        let send = verdict == Some(Verdict::Send) && !again;
        if send {
            watch.runs.pending = Some((tag_of(&key), key.clone()));
        }
        (verdict, send, again, watch.panes.clone())
    };
    match verdict {
        None => {
            for pane in &panes {
                cancel_sends(NAME, *pane, None);
            }
        }
        Some(Verdict::Send) if send => {
            for pane in &panes {
                cancel_sends(NAME, *pane, None);
                send_when_idle(NAME, *pane, tag_of(&key), &text, Place::Last);
            }
        }
        Some(_) => {}
    }
    if again {
        launch(root);
    }
    refresh_windows();
}

/// The badge of a watch standing so, for a pane with `queued` failures
/// waiting to go, and `max_sends` the cap.
fn badge_text(standing: &Standing, queued: bool, max_sends: u32) -> String {
    match standing {
        Standing::Running => "Tests: running".to_string(),
        Standing::Passed => "Tests: pass".to_string(),
        Standing::NotRun => "Tests: could not run".to_string(),
        Standing::Failed(Verdict::Send) if queued => "Tests: fail, to send".to_string(),
        Standing::Failed(Verdict::Send) => "Tests: fail, sent".to_string(),
        Standing::Failed(Verdict::Shown) => "Tests: fail".to_string(),
        Standing::Failed(Verdict::Repeated) => "Tests: fail, as sent".to_string(),
        Standing::Failed(Verdict::Capped) => {
            format!("Tests: fail, {max_sends} sent, no more")
        }
    }
}

impl Feature for FailureFeedback {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_failure_feedback
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        let now = Instant::now();
        match action {
            "failure_feedback.watch" => {
                let Some(root) = session_cwd(pane) else {
                    NOTICES.show(pane, "Tests: no folder known".to_string(), now);
                    refresh_windows();
                    return;
                };
                let default = config::configuration()
                    .loupe_trial_failure_feedback_test_command
                    .clone();
                let description = if default.trim().is_empty() {
                    format!("The command that runs the tests in {}.", root.display())
                } else {
                    format!(
                        "The command that runs the tests in {}; an empty line runs `{}`.",
                        root.display(),
                        default.trim()
                    )
                };
                ctx.read_line(&description, "Test command: ", move |line| {
                    let Some(line) = line else {
                        return;
                    };
                    let command = match line.trim() {
                        "" => default.trim().to_string(),
                        typed => typed.to_string(),
                    };
                    if command.is_empty() {
                        NOTICES.show(pane, "Tests: no command".to_string(), Instant::now());
                        refresh_windows();
                        return;
                    }
                    watch(pane, root, command);
                    refresh_windows();
                });
            }
            "failure_feedback.run" => {
                let Some(root) = folder_of(pane) else {
                    NOTICES.show(pane, "Tests: not watched".to_string(), now);
                    refresh_windows();
                    return;
                };
                let start = watches().get_mut(&root).map_or(false, |w| {
                    // Ben's own run sends its failure even if it was sent.
                    w.runs.delivered = None;
                    w.runs.ask(true)
                });
                if start {
                    launch(root);
                }
            }
            "failure_feedback.stop" => {
                stop(pane);
                NOTICES.show(pane, "Tests: not watched".to_string(), now);
                refresh_windows();
            }
            _ => {}
        }
    }

    fn on_sent(&self, sent: &Sent) {
        match &sent.result {
            Ok(()) => {
                if let Some(root) = folder_of(sent.pane) {
                    if let Some(watch) = watches().get_mut(&root) {
                        watch.runs.sent(sent.prompt.tag);
                    }
                }
            }
            Err(Refusal::NotSubmitted) => log::warn!(
                "Loupe failure feedback: pane {}: the failure was pasted, not submitted",
                sent.pane
            ),
            Err(_) => {}
        }
    }

    fn on_tick(&self, tick: &Tick) {
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        stop(pane);
        NOTICES.forget(pane);
    }

    fn on_off(&self) {
        // The switch is off, so this ends every watch and its waiting sends.
        still_on();
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        if let Some(text) = NOTICES.text(panes, Instant::now()) {
            return Some(Badge {
                text,
                color: Some(NOTICE_COLOR.to_string()),
            });
        }
        let max_sends = config::configuration().loupe_trial_failure_feedback_max_sends;
        let all = watches();
        let (pane, watch) = panes.iter().find_map(|pane| {
            all.values()
                .find(|w| w.panes.contains(pane))
                .map(|w| (*pane, w))
        })?;
        let queued = !waiting(NAME, pane).is_empty();
        let color = match watch.runs.standing {
            Standing::Passed => Some(PASS_COLOR),
            Standing::Failed(_) | Standing::NotRun => Some(FAIL_COLOR),
            Standing::Running => None,
        };
        Some(Badge {
            text: badge_text(&watch.runs.standing, queued, max_sends),
            color: color.map(str::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(status: Option<i32>, stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            status,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            timed_out: false,
        }
    }

    #[test]
    fn a_new_run_ends_the_one_before_and_only_the_run_under_way_counts() {
        let mut watch = Watch::new("cargo test".to_string(), 1);
        let (first, first_cancel) = watch.begin_run();
        let (second, second_cancel) = watch.begin_run();
        assert_ne!(first, second);
        assert!(first_cancel.is_cancelled());
        assert!(!second_cancel.is_cancelled());
        assert!(!watch.end_run(first));
        assert!(watch.end_run(second));
        // Its result is taken once.
        assert!(!watch.end_run(second));
        // A new watch of the same folder takes nothing of the old one's.
        let mut again = Watch::new("cargo test".to_string(), 1);
        assert_ne!(again.id, watch.id);
        assert!(!again.end_run(second));
    }

    #[test]
    fn a_watch_that_ends_kills_its_run() {
        let mut watch = Watch::new("cargo test".to_string(), 1);
        let (_, cancel) = watch.begin_run();
        drop(watch);
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn the_first_run_shows_a_failure_and_a_change_sends_it() {
        let mut runs = Runs::new();
        assert!(runs.ask(false));
        assert_eq!(runs.finished(false, "a", 3), (Some(Verdict::Shown), false));
        assert_eq!(runs.standing, Standing::Failed(Verdict::Shown));
        assert!(runs.ask(true));
        assert_eq!(runs.standing, Standing::Running);
        assert_eq!(runs.finished(false, "a", 3), (Some(Verdict::Send), false));
    }

    #[test]
    fn a_failure_delivered_is_not_sent_again_until_it_changes() {
        let mut runs = Runs::new();
        runs.ask(true);
        runs.finished(false, "a", 3);
        runs.pending = Some((7, "a".to_string()));
        runs.sent(7);
        assert_eq!(runs.delivered_count, 1);
        runs.ask(true);
        assert_eq!(runs.finished(false, "a", 3).0, Some(Verdict::Repeated));
        runs.ask(true);
        assert_eq!(runs.finished(false, "b", 3).0, Some(Verdict::Send));
    }

    #[test]
    fn a_failure_taken_back_before_delivery_is_sent_when_it_comes_again() {
        // A run starts while the failure waits: the failure is stale and
        // taken back; the run's own failure, the same, still goes.
        let mut runs = Runs::new();
        runs.ask(true);
        runs.finished(false, "a", 3);
        runs.pending = Some((7, "a".to_string()));
        runs.ask(true);
        assert_eq!(runs.pending, None);
        runs.sent(7);
        assert_eq!(runs.delivered, None);
        assert_eq!(runs.finished(false, "a", 3).0, Some(Verdict::Send));
    }

    #[test]
    fn after_max_sends_failures_none_goes_until_a_pass() {
        let mut runs = Runs::new();
        for (i, key) in ["a", "b"].iter().enumerate() {
            runs.ask(true);
            assert_eq!(runs.finished(false, key, 2).0, Some(Verdict::Send));
            runs.pending = Some((i as u64, key.to_string()));
            runs.sent(i as u64);
        }
        runs.ask(true);
        assert_eq!(runs.finished(false, "c", 2).0, Some(Verdict::Capped));
        runs.ask(true);
        assert_eq!(runs.finished(true, "", 2), (None, false));
        assert_eq!(runs.standing, Standing::Passed);
        runs.ask(true);
        assert_eq!(runs.finished(false, "c", 2).0, Some(Verdict::Send));
    }

    #[test]
    fn a_change_during_a_run_runs_again_but_not_for_ever() {
        let mut runs = Runs::new();
        assert!(runs.ask(true));
        assert!(!runs.ask(true));
        // A run that writes files sets off a run after it, at most twice.
        assert!(runs.finished(true, "", 3).1);
        assert!(!runs.ask(true));
        assert!(runs.finished(true, "", 3).1);
        assert!(!runs.ask(true));
        assert!(!runs.finished(true, "", 3).1);
        assert!(!runs.running);
        // A change made while no run is under way starts afresh.
        assert!(runs.ask(true));
        assert!(!runs.ask(true));
        assert!(runs.finished(true, "", 3).1);
    }

    #[test]
    fn a_run_that_could_not_start_waits_for_the_next_change() {
        let mut runs = Runs::new();
        runs.ask(true);
        runs.ask(true);
        runs.not_run();
        assert_eq!(runs.standing, Standing::NotRun);
        assert!(runs.ask(true));
    }

    #[test]
    fn escapes_and_carriage_returns_are_taken_out() {
        let raw = "\x1b[1m\x1b[31merror\x1b[0m: it broke\n\
                   \x1b]8;;http://x\x1b\\link\x1b]8;;\x07\n\
                   10%\r50%\r100%\n";
        assert_eq!(plain_text(raw), "error: it broke\nlink\n100%");
        assert_eq!(plain_text("a\r\n"), "a");
    }

    #[test]
    fn the_error_output_gets_up_to_a_third_of_the_lines() {
        assert_eq!(line_budget(100, 100, 60), (40, 20));
        assert_eq!(line_budget(10, 100, 60), (10, 50));
        assert_eq!(line_budget(100, 2, 60), (58, 2));
        assert_eq!(line_budget(0, 0, 60), (0, 0));
        assert_eq!(line_budget(5, 5, 1), (1, 0));
    }

    #[test]
    fn a_report_holds_the_command_its_ending_and_the_last_lines() {
        let stdout: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        let out = output(Some(101), &stdout, "error: test failed\n");
        let text = report(
            "The tests failed.",
            "cargo test",
            Path::new("/work/loupe"),
            &out,
            Duration::from_secs(300),
            6,
        );
        assert!(text.starts_with("The tests failed.\n\nThe test command `cargo test` ran in /work/loupe and it exited with code 101."));
        assert!(text.contains("The last 5 of the 10 lines of its output:\n\n```\nline 6\n"));
        assert!(text.contains("line 10\n```"));
        assert!(!text.contains("line 5\n"));
        assert!(text.contains("Its error output:\n\n```\nerror: test failed\n```"));
    }

    #[test]
    fn a_timed_out_or_silent_run_says_so() {
        let mut out = output(None, "", "");
        out.timed_out = true;
        let text = report(
            "Failed.",
            "make test",
            Path::new("/p"),
            &out,
            Duration::from_secs(90),
            60,
        );
        assert!(text.ends_with("it timed out after 90 seconds. It printed nothing."));
        let text = report(
            "Failed.",
            "x",
            Path::new("/p"),
            &output(None, "", ""),
            Duration::from_secs(1),
            60,
        );
        assert!(text.contains("a signal ended it"));
    }

    #[test]
    fn timings_do_not_make_a_failure_new() {
        let a = "test result: FAILED. 3 passed; 1 failed; finished in 0.06s";
        let b = "test result: FAILED. 3 passed; 1 failed; finished in 1.92s";
        let c = "test result: FAILED. 3 passed; 1 failed in parse_lights";
        assert_eq!(report_key(a), report_key(b));
        assert_ne!(report_key(a), report_key(c));
        assert_eq!(tag_of(&report_key(a)), tag_of(&report_key(b)));
    }

    #[test]
    fn the_badge_says_where_the_tests_stand() {
        let failed = |v| Standing::Failed(v);
        assert_eq!(badge_text(&Standing::Passed, false, 3), "Tests: pass");
        assert_eq!(
            badge_text(&failed(Verdict::Send), true, 3),
            "Tests: fail, to send"
        );
        assert_eq!(
            badge_text(&failed(Verdict::Send), false, 3),
            "Tests: fail, sent"
        );
        assert_eq!(
            badge_text(&failed(Verdict::Capped), false, 3),
            "Tests: fail, 3 sent, no more"
        );
    }

    #[test]
    fn the_switch_offers_the_three_actions() {
        let mut config = Config::default_config();
        config.loupe_trial_failure_feedback = true;
        let actions = super::super::palette_actions(&config);
        for name in [
            "failure_feedback.watch",
            "failure_feedback.run",
            "failure_feedback.stop",
        ] {
            assert!(
                actions.contains(&config::keyassignment::KeyAssignment::LoupeTrial(
                    name.to_string()
                ))
            );
        }
        assert_eq!(config.loupe_trial_failure_feedback_max_sends, 3);
        assert_eq!(config.loupe_trial_failure_feedback_max_lines, 60);
        assert_eq!(config.loupe_trial_failure_feedback_timeout_secs, 300);
        assert!(config
            .loupe_trial_failure_feedback_prompt
            .starts_with("The tests failed"));
    }
}
