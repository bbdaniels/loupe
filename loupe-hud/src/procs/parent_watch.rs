//! A helper's watch on Loupe, the app that launches it and passes its own pid
//! as `LOUPE_PID`: when that process exits, by a quit or a crash, the helper
//! exits too. Ported from LoupeKit/Sources/LoupeKit/ParentWatch.swift.
//!
//! Swift's dispatch process source is a kqueue `EVFILT_PROC` filter with
//! `NOTE_EXIT`; here the same filter is armed directly on macOS, and a pidfd
//! (`pidfd_open`, readable once the process exits) on Linux, so the watch and
//! its tests run on both. A watcher thread waits on it. Swift calls `onExit`
//! on a dispatch queue (the main queue by default); here it runs on the
//! watcher thread, and the app shell hops it to the main thread.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

/// The pid in `LOUPE_PID`, or None when the helper was not launched by Loupe
/// (the variable is missing, not a number, or names launchd or the kernel).
/// Trimmed as `trimmingCharacters(in: .whitespaces)`: spaces and tabs, not
/// newlines, so "4242\n" is not a pid (a Swift oddity, kept). `pid_t(text)`
/// takes an optional sign, so "+4242" is.
pub fn parent_pid(environment: &HashMap<String, String>) -> Option<i32> {
    let text = environment.get("LOUPE_PID")?.trim_matches(is_swift_whitespace);
    let pid: i32 = text.parse().ok()?;
    (pid > 1).then_some(pid)
}

/// `CharacterSet.whitespaces`: Unicode general category Zs and the tab.
pub(crate) fn is_swift_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

type OnExit = Box<dyn FnOnce() + Send>;

/// A live watch. Keep it alive as Swift keeps the returned source; dropping
/// it cancels the watch (`DispatchSource.cancel`) and the callback is then
/// never called.
pub struct Watch {
    fire: Arc<Mutex<Option<OnExit>>>,
    /// Written to on drop, to wake and end the watcher thread.
    cancel: Option<OwnedFd>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.fire.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(fd) = self.cancel.take() {
            unsafe {
                libc::write(fd.as_raw_fd(), [0u8].as_ptr().cast(), 1);
            }
        }
    }
}

/// Calls `on_exit` once when process `pid` exits; at once (on a new thread)
/// if it has already exited. If the exit filter cannot be armed and the
/// process is still there, the watch never fires, as a dispatch source that
/// fails to arm never does.
pub fn watch(pid: i32, on_exit: impl FnOnce() + Send + 'static) -> Watch {
    let fire: Arc<Mutex<Option<OnExit>>> = Arc::new(Mutex::new(Some(Box::new(on_exit))));
    let call = {
        let fire = fire.clone();
        move || {
            let f = fire.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(f) = f {
                f();
            }
        }
    };
    let mut cancel = None;
    if let Some((exit_fd, wake_read, wake_write)) = arm(pid) {
        cancel = Some(wake_write);
        let call = call.clone();
        std::thread::spawn(move || {
            if wait(&exit_fd, &wake_read) {
                call();
            }
        });
    }
    // A process that exited before the filter was armed raises no event.
    if unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        std::thread::spawn(call);
    }
    Watch { fire, cancel }
}

fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    unsafe { Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

/// A pidfd for `pid` and the wake pipe.
#[cfg(target_os = "linux")]
fn arm(pid: i32) -> Option<(OwnedFd, OwnedFd, OwnedFd)> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return None;
    }
    let exit_fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let (r, w) = pipe()?;
    Some((exit_fd, r, w))
}

/// True when the process exited, false when the watch was cancelled.
#[cfg(target_os = "linux")]
fn wait(exit_fd: &OwnedFd, wake: &OwnedFd) -> bool {
    let mut fds = [
        libc::pollfd { fd: exit_fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
    ];
    loop {
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if n < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return false;
        }
        if fds[1].revents != 0 {
            return false;
        }
        if fds[0].revents != 0 {
            return true;
        }
    }
}

/// A kqueue with `EVFILT_PROC`/`NOTE_EXIT` on `pid` and `EVFILT_READ` on the
/// wake pipe, and the pipe.
#[cfg(target_os = "macos")]
fn arm(pid: i32) -> Option<(OwnedFd, OwnedFd, OwnedFd)> {
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return None;
    }
    let kq = unsafe { OwnedFd::from_raw_fd(kq) };
    let (r, w) = pipe()?;
    let changes = [
        libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        },
        libc::kevent {
            ident: r.as_raw_fd() as libc::uintptr_t,
            filter: libc::EVFILT_READ,
            flags: libc::EV_ADD,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        },
    ];
    let n = unsafe {
        libc::kevent(kq.as_raw_fd(), changes.as_ptr(), 2, std::ptr::null_mut(), 0, std::ptr::null())
    };
    if n < 0 {
        return None;
    }
    Some((kq, r, w))
}

/// True when the process exited, false when the watch was cancelled.
#[cfg(target_os = "macos")]
fn wait(kq: &OwnedFd, _wake: &OwnedFd) -> bool {
    loop {
        let mut ev: libc::kevent = unsafe { std::mem::zeroed() };
        let n = unsafe { libc::kevent(kq.as_raw_fd(), std::ptr::null(), 0, &mut ev, 1, std::ptr::null()) };
        if n < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return false;
        }
        if n == 1 {
            return ev.filter == libc::EVFILT_PROC;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn env(v: &str) -> HashMap<String, String> {
        HashMap::from([("LOUPE_PID".to_string(), v.to_string())])
    }

    #[test]
    fn the_parent_is_read_from_loupe_pid() {
        assert_eq!(parent_pid(&env("4242")), Some(4242));
        assert_eq!(parent_pid(&env(" 4242 ")), Some(4242));
    }

    #[test]
    fn no_parent_without_a_usable_pid() {
        assert_eq!(parent_pid(&HashMap::new()), None);
        assert_eq!(parent_pid(&env("")), None);
        assert_eq!(parent_pid(&env("loupe")), None);
        assert_eq!(parent_pid(&env("1")), None);
        assert_eq!(parent_pid(&env("-5")), None);
    }

    #[test]
    fn a_trailing_newline_is_not_trimmed_as_in_swift() {
        assert_eq!(parent_pid(&env("4242\n")), None);
        assert_eq!(parent_pid(&env("\t4242")), Some(4242));
    }

    /// A live process that is killed fires the watch once, and only then.
    #[test]
    fn the_watch_fires_when_the_process_exits() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let c = count.clone();
        let source = watch(child.id() as i32, move || {
            c.fetch_add(1, Ordering::SeqCst);
            tx.send(()).unwrap();
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(count.load(Ordering::SeqCst), 0, "fired while the process was alive");
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        rx.recv_timeout(Duration::from_secs(5)).expect("exit seen");
        let _ = child.wait();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        drop(source);
    }

    /// A parent that died before the watch was armed still ends the helper.
    #[test]
    fn the_watch_fires_for_a_process_already_gone() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id() as i32;
        child.wait().unwrap();
        let (tx, rx) = mpsc::channel();
        let source = watch(pid, move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(5)).expect("exit seen");
        drop(source);
    }

    #[test]
    fn a_dropped_watch_never_fires() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        drop(watch(child.id() as i32, move || tx.send(()).unwrap()));
        let _ = child.kill();
        let _ = child.wait();
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }
}
