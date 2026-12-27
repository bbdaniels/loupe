//! The services' log lines (Swift's file-level `logger`s): on macOS the
//! unified log, in the subsystem `com.bbdaniels.loupe.hud` and each Swift
//! file's category; elsewhere, in the tests, standard error.
//!
//! [`info`], [`notice`], [`warning`], [`error`] and [`critical`] write a
//! line shown in full: only for one that is literal text, or whose every value is a number
//! or marked `privacy: .public` in Swift. [`private`] writes any other, so a
//! value Swift hides is hidden here. An `NSLog` line goes to [`notice`], the
//! level NSLog writes at.

/// Swift's Logger methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Notice,
    /// `warning`, which os_log keeps as an error.
    Warning,
    Error,
    /// `critical`, os_log's fault.
    Critical,
}

#[cfg(target_os = "macos")]
fn write(category: &str, level: Level, public: bool, line: &str) {
    use crate::platform::logger::{Level as Os, Logger, Privacy};
    let os = match level {
        Level::Info => Os::Info,
        Level::Notice => Os::Notice,
        Level::Warning | Level::Error => Os::Error,
        Level::Critical => Os::Fault,
    };
    let privacy = if public { Privacy::Public } else { Privacy::Private };
    Logger::new("com.bbdaniels.loupe.hud", category).write(os, privacy, line);
}

#[cfg(not(target_os = "macos"))]
fn write(category: &str, level: Level, public: bool, line: &str) {
    eprintln!("{category}: {level:?}: {}", if public { line } else { "<private>" });
}

pub fn info(category: &str, line: &str) {
    write(category, Level::Info, true, line);
}

pub fn notice(category: &str, line: &str) {
    write(category, Level::Notice, true, line);
}

pub fn warning(category: &str, line: &str) {
    write(category, Level::Warning, true, line);
}

pub fn error(category: &str, line: &str) {
    write(category, Level::Error, true, line);
}

pub fn critical(category: &str, line: &str) {
    write(category, Level::Critical, true, line);
}

pub fn private(category: &str, level: Level, line: &str) {
    write(category, level, false, line);
}
