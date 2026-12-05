//! Loupe: runs the lister for the drawer, off the GUI thread.
//!
//! Every 5 seconds, as the config's own sync does, one thread runs
//! `/usr/bin/python3 ~/.config/wezterm/sessions.py` and kills it if it has
//! not finished in 25 seconds (its ssh to the iMac can hang). When the rows
//! differ from the last ones, every window is handed them on the GUI thread;
//! when they are the same nothing happens, so the drawer is not rebuilt.

use super::rows::{parse_rows, SessionRow};
use ::window::WindowOps;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(5);
const KILL_AFTER: Duration = Duration::from_secs(25);
const PYTHON: &str = "/usr/bin/python3";

static START: Once = Once::new();
static LATEST: Mutex<Option<Arc<Vec<SessionRow>>>> = Mutex::new(None);

/// The rows last read, if any.
pub fn latest() -> Option<Arc<Vec<SessionRow>>> {
    LATEST.lock().unwrap().clone()
}

/// Starts the thread, once per process.
pub fn ensure_started() {
    START.call_once(|| {
        let lister = match dirs_next::home_dir() {
            Some(home) => home.join(".config/wezterm/sessions.py"),
            None => return,
        };
        if let Err(err) = std::thread::Builder::new()
            .name("loupe-drawer-lister".into())
            .spawn(move || loop {
                if lister.exists() {
                    if let Some(out) = run_lister(&lister) {
                        publish(parse_rows(&out));
                    }
                }
                std::thread::sleep(INTERVAL);
            })
        {
            log::error!("loupe drawer: cannot start the lister thread: {err:#}");
        }
    });
}

/// The lister's output, or None when it failed, was killed or could not run;
/// then the drawer keeps the rows it has, as the config keeps its sessions.
fn run_lister(lister: &std::path::Path) -> Option<String> {
    let mut child = Command::new(PYTHON)
        .arg(lister)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| log::warn!("loupe drawer: cannot run the lister: {err:#}"))
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).ok().map(|_| out)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < KILL_AFTER => {
                std::thread::sleep(Duration::from_millis(100))
            }
            _ => {
                log::warn!("loupe drawer: the lister took over 25 s; killed");
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok().flatten();
    if status?.success() {
        out
    } else {
        None
    }
}

fn publish(rows: Vec<SessionRow>) {
    let rows = {
        let mut latest = LATEST.lock().unwrap();
        if latest.as_deref() == Some(&rows) {
            return;
        }
        let rows = Arc::new(rows);
        latest.replace(Arc::clone(&rows));
        rows
    };
    promise::spawn::spawn_into_main_thread(async move {
        if let Some(front_end) = crate::frontend::try_front_end() {
            for win in front_end.gui_windows() {
                let rows = Arc::clone(&rows);
                win.window
                    .notify(crate::termwindow::TermWindowNotif::Apply(Box::new(move |tw| {
                        tw.set_drawer_rows(rows)
                    })));
            }
        }
    })
    .detach();
}
