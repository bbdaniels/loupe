//! LoupeKit and the process model (slice S1 of the parity checklist,
//! /data/loupe-hud-probe/parity.md): which Claude Code processes are running
//! and what each one is, the words the menu shows for them, closing an
//! orphan, the pi-gate runner and its `procs` poll, the parent watch and the
//! permission line.
//!
//! Ported from, in helpers/:
//! - LoupeHUD/Services/ClaudeProcessClassifier.swift: [`classifier`],
//!   [`snapshot`], [`menu_text`]
//! - LoupeHUD/Services/ClaudeProcessMonitor.swift: [`monitor`]
//! - LoupeHUD/Services/HostProcs.swift: [`gate`], [`host_procs`]
//! - LoupeKit/Sources/LoupeKit/ParentWatch.swift: [`parent_watch`]
//! - LoupeKit/Sources/LoupeKit/PermissionReport.swift: [`permission_report`]
//!
//! Decisions are plain functions over plain types; every effect (ps, lsof,
//! files, signals, the gate, the clock) goes through a small trait whose
//! real implementation uses std::process, std::fs and libc, so the same code
//! runs on Linux and macOS. Dates are seconds since 1970 as `f64`, and
//! durations seconds as `f64`, as Swift's `Date` and `TimeInterval` are.

pub mod classifier;
pub mod gate;
pub mod host_procs;
pub mod menu_text;
pub mod monitor;
pub mod parent_watch;
pub mod permission_report;
pub mod snapshot;

use serde_json::Value;
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;

/// A JSON value read the way Foundation's `JSONSerialization` result answers
/// `as? Int`: an integer, or a float with an exact integer value, that fits
/// in 64 bits.
///
/// Not reproduced: NSNumber also bridges a JSON `true`/`false` to `Int` (1
/// or 0), and a number to `Bool`. Neither shape occurs in the files and
/// answers read here, and copying it would read `"pid": true` as pid 1.
pub(crate) fn json_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(f) = n.as_f64() {
                (f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64).then(|| f as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `as? Double`: any JSON number.
pub(crate) fn json_f64(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// `as? String`.
pub(crate) fn json_str(v: &Value) -> Option<&str> {
    v.as_str()
}

/// Swift's `String` `<` and `==`: canonically equivalent strings are equal,
/// and the order is that of the Unicode scalars of the NFC forms. A name
/// spelled with a combining accent (as a macOS file name can be) sorts
/// where its precomposed form does.
pub(crate) fn swift_string_cmp(a: &str, b: &str) -> Ordering {
    a.nfc().cmp(b.nfc())
}

/// The home folder, as `NSHomeDirectory()` and
/// `FileManager.homeDirectoryForCurrentUser` give it for a helper that is not
/// sandboxed: `$HOME`.
pub(crate) fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// The current time, seconds since 1970 (`Date()`).
pub(crate) fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `URL(fileURLWithPath: path).lastPathComponent` for an absolute path:
/// trailing slashes are ignored, and "/" is its own last component.
pub(crate) fn last_path_component(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() { String::new() } else { "/".to_string() };
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_string()
}

/// Swift's `Character.isHexDigit`: 0-9, a-f and A-F, and also their
/// fullwidth compatibility forms (U+FF10 to U+FF19, U+FF21 to U+FF26,
/// U+FF41 to U+FF46). The fullwidth forms are a Swift oddity, kept.
pub(crate) fn is_hex_digit(c: char) -> bool {
    c.is_ascii_hexdigit()
        || ('\u{FF10}'..='\u{FF19}').contains(&c)
        || ('\u{FF21}'..='\u{FF26}').contains(&c)
        || ('\u{FF41}'..='\u{FF46}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integral_float_reads_as_an_int_and_a_fraction_does_not() {
        assert_eq!(json_int(&serde_json::json!(15674)), Some(15674));
        assert_eq!(json_int(&serde_json::json!(15674.0)), Some(15674));
        assert_eq!(json_int(&serde_json::json!(1.5)), None);
        assert_eq!(json_int(&serde_json::json!("12")), None);
    }

    #[test]
    fn strings_compare_as_swift_does_by_their_canonical_forms() {
        // "e" with a combining acute accent is "é" (U+00E9), which comes after "f".
        assert_eq!(swift_string_cmp("e\u{301}", "\u{e9}"), Ordering::Equal);
        assert_eq!(swift_string_cmp("e\u{301}", "f"), Ordering::Greater);
        assert_eq!(swift_string_cmp("alpha", "beta"), Ordering::Less);
    }

    #[test]
    fn the_last_path_component_ignores_a_trailing_slash() {
        assert_eq!(last_path_component("/Users/u/Projects/usopen-bot"), "usopen-bot");
        assert_eq!(last_path_component("/Users/u/Projects/x/"), "x");
        assert_eq!(last_path_component("/"), "/");
    }

    #[test]
    fn fullwidth_hex_digits_count_as_hex_digits_as_in_swift() {
        assert!(is_hex_digit('f') && is_hex_digit('F') && is_hex_digit('\u{FF21}'));
        assert!(!is_hex_digit('g'));
    }
}
