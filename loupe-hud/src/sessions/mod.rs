//! Claude Code sessions (slice S2 of the parity checklist,
//! /data/loupe-hud-probe/parity.md): the CLI's live session records, the two
//! machines a session runs on and the iMac's transcript mirror, the reading
//! of transcripts, the History scan, the session titler, the full-text
//! index, session links, and the display state of a session row.
//!
//! Ported from, in helpers/LoupeHUD:
//! - Services/SessionHost.swift: [`host`] (`SessionHost` additions,
//!   `IMacMirror`, `GateLive`)
//! - Services/SessionFiling.swift: [`filing`] (`SessionFiling`,
//!   `ClaudeSessionRecord`, `ClaudeSessionRecords`)
//! - Services/SessionLink.swift: [`link`]
//! - Services/TranscriptHead.swift: [`transcript`] (`TranscriptRecord`,
//!   `TranscriptHead`)
//! - Services/SessionScan.swift: [`scan`] (`SessionInfo`, `SessionScan`,
//!   `SessionTitleContext`, `SessionTitlePrompt`, `SessionTitleSchedule`,
//!   `SessionTitleFailure`)
//! - Services/SessionHistoryService.swift: [`history`] (`TranscriptText`,
//!   `SessionTitler`, `TranscriptIndex`, the refresh's decisions, the
//!   relative date strings, deleting a session) and [`refresh`]
//!   (`SessionHistoryService`: the coalesced rescan, the mirror trigger,
//!   the periodic refresh and the published state)
//! - Models/AgentModels.swift: [`agent`] (`AgentDisplayState`,
//!   `AgentSession`)
//!
//! As in slice S1 ([`crate::procs`]): decisions are plain functions over
//! plain types, effects (rsync, the gate, claude, the clock) sit behind
//! small traits or parameters whose real implementations use std::process,
//! std::fs and libc, dates are seconds since 1970 as `f64`. `SessionHost`
//! itself is defined once, in [`crate::procs::gate`], and extended here.
//!
//! Strings: Swift's `count` and `prefix(n)` count grapheme clusters, so
//! [`prefix`] and [`char_count`] do too. The directory names Claude Code
//! writes are ASCII (every other character is encoded as "-"), so a byte
//! prefix test on them agrees with Swift's `hasPrefix`.

pub mod agent;
pub mod filing;
pub mod history;
pub mod host;
pub mod link;
pub mod refresh;
pub mod scan;
pub mod transcript;

use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;

/// `trimmingCharacters(in: .whitespacesAndNewlines)`. Foundation's set is
/// the general category Z, U+000A to U+000D and U+0085, plus the tab of Zs's
/// companion `.whitespaces`; that is the Unicode White_Space property that
/// `char::is_whitespace` tests.
pub(crate) fn trim_ws(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// `CharacterSet.whitespaces`: the space separators (Zs) and the tab, not
/// line breaks.
pub(crate) fn is_swift_space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// `trimmingCharacters(in: .whitespaces)`.
pub(crate) fn trim_spaces(s: &str) -> &str {
    s.trim_matches(is_swift_space)
}

/// `String(s.prefix(n))`: the first `n` grapheme clusters.
pub(crate) fn prefix(s: &str, n: usize) -> String {
    match s.grapheme_indices(true).nth(n) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// `s.count`: grapheme clusters.
pub(crate) fn char_count(s: &str) -> usize {
    s.graphemes(true).count()
}

/// A name `FileManager`'s `.skipsHiddenFiles` leaves out: one that starts
/// with a dot.
pub(crate) fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// A file's modification time, seconds since 1970, as
/// `FileManager.attributesOfItem` reads it: a final symlink's own, not its
/// target's.
pub(crate) fn mtime(path: &Path) -> Option<f64> {
    let m = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    Some(system_time_secs(m))
}

pub(crate) fn system_time_secs(t: std::time::SystemTime) -> f64 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

/// The non-hidden entry names of a directory, sorted (Foundation's
/// `contentsOfDirectory` gives no defined order; a sorted listing makes runs
/// repeatable). Nil when the directory cannot be listed.
pub(crate) fn list_visible(dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !is_hidden(n))
        .collect();
    names.sort();
    Some(names)
}

/// `URL.pathExtension`: after the last dot of the last component, "" when
/// there is none or the name starts with its only dot.
pub(crate) fn path_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => "",
    }
}

/// Swift's `hasPrefix`: canonical equivalence, whole characters. Both sides
/// are compared in NFC, and the match must end on a character boundary.
pub(crate) fn swift_has_prefix(s: &str, p: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    let s: String = s.nfc().collect();
    let p: String = p.nfc().collect();
    if !s.starts_with(&p) {
        return false;
    }
    p.is_empty() || s.len() == p.len() || s.grapheme_indices(true).any(|(i, _)| i == p.len())
}

/// `s.hasSuffix(p)`, the mirror of [`swift_has_prefix`]: canonically
/// equivalent, and only on a whole character, so "e" is not a suffix of
/// "e" followed by a combining accent.
pub(crate) fn swift_has_suffix(s: &str, p: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    let s: String = s.nfc().collect();
    let p: String = p.nfc().collect();
    if !s.ends_with(&p) {
        return false;
    }
    let at = s.len() - p.len();
    p.is_empty() || at == 0 || s.grapheme_indices(true).any(|(i, _)| i == at)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh empty directory under the system temp folder (the tests'
    /// `tempDir()`), removed when the guard drops.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "loupe-hud-sessions-{tag}-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
        pub fn str(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `JSONSerialization.data(withJSONObject:options: [.sortedKeys])` as the
    /// Swift tests write their fixtures: keys sorted (serde_json's map is
    /// ordered), compact, and "/" escaped as "\/" as Foundation does.
    pub fn foundation_json(v: &serde_json::Value) -> String {
        serde_json::to_string(v).unwrap().replace('/', "\\/")
    }

    /// Sets a file's modification time, seconds since 1970.
    pub fn set_mtime(path: &std::path::Path, secs: f64) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(secs);
        f.set_modified(t).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_counts_grapheme_clusters() {
        assert_eq!(prefix("e\u{301}abc", 2), "e\u{301}a");
        assert_eq!(prefix("ab", 5), "ab");
        assert_eq!(char_count("e\u{301}a"), 2);
    }

    #[test]
    fn a_modification_time_is_a_symlinks_own_not_its_targets() {
        let d = test_support::TempDir::new("mtimelink");
        let target = d.path().join("t.txt");
        std::fs::write(&target, b"x").unwrap();
        test_support::set_mtime(&target, 1000.0);
        let link = d.path().join("l.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(mtime(&target), Some(1000.0));
        assert_ne!(mtime(&link), Some(1000.0));
    }

    #[test]
    fn space_trimming_keeps_line_breaks_but_whitespace_trimming_does_not() {
        assert_eq!(trim_spaces(" \tA\n "), "A\n");
        assert_eq!(trim_ws(" \tA\n "), "A");
    }
}
