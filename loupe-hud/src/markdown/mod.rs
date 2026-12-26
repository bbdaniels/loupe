//! Markdown rendering and its parsers (slice V2), as plain tested functions.
//! The AppKit views that draw them are `ui/markdown.rs`, `ui/katex.rs` and
//! `ui/dancing_text.rs`.
//!
//! The rows of the slice and where each lives:
//! - Markdown block rendering, lists and checkboxes, images, display math
//!   (MarkdownBlocks.swift, ObsidianMarkdownView.swift): [`layout`] holds
//!   every number, font and color the views use; [`list`] the checkbox
//!   rewrite; [`katex`] the KaTeX page and its size messages.
//! - Dancing text (DancingText.swift): [`dancing`].
//! - Obsidian block parser, list item parsing, table parsing, image
//!   reference and path resolution: [`blocks`], [`list`], [`table`].
//! - Wikilinks and inline math: [`inline`].
//! - LaTeX to Unicode (LaTeXConverter): [`latex`].
//! - Note file model and helpers (NoteFile.swift): ported with the vault in
//!   slice S3 as [`crate::vault::access::NoteFile`]; re-exported here, not
//!   copied, so there is one implementation.
//!
//! Strings follow Swift's: a "character" is a grapheme cluster, as Swift's
//! `Character` is, and `hasPrefix` and `hasSuffix` compare canonically
//! ([`crate::sessions::swift_has_prefix`]).

pub mod blocks;
pub mod dancing;
pub mod inline;
pub mod katex;
pub mod latex;
pub mod layout;
pub mod list;
pub mod table;

// The note file model and its helpers (row "Note file model and helpers")
// live in vault::access, ported with the vault slice; re-exported so a
// markdown host reaches them here. No host is in this slice yet.
#[allow(unused_imports)]
pub use crate::vault::access::{contains_all_terms, encoded_for_obsidian_url, NoteFile};

use unicode_segmentation::UnicodeSegmentation;

/// The grapheme clusters of `s`, Swift's `Array(s)`.
pub(crate) fn graphemes(s: &str) -> Vec<&str> {
    s.graphemes(true).collect()
}

/// `String(s.dropFirst(n))`, in grapheme clusters.
pub(crate) fn drop_first(s: &str, n: usize) -> &str {
    match s.grapheme_indices(true).nth(n) {
        Some((i, _)) => &s[i..],
        None => "",
    }
}

/// `String(s.dropLast(n))`, in grapheme clusters.
pub(crate) fn drop_last(s: &str, n: usize) -> &str {
    let count = s.graphemes(true).count();
    if n >= count {
        return "";
    }
    match s.grapheme_indices(true).nth(count - n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `s.filter { $0 == c }.count`: whole characters equal to `c`.
pub(crate) fn count_of(s: &str, c: &str) -> usize {
    s.graphemes(true).filter(|g| *g == c).count()
}

/// `(path as NSString).deletingLastPathComponent`: trailing slashes go
/// first; "" when no slash is left, "/" for a component at the root.
pub(crate) fn deleting_last_path_component(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.starts_with('/') { "/".into() } else { String::new() };
    }
    match trimmed.rfind('/') {
        None => String::new(),
        Some(i) => {
            let head = trimmed[..i].trim_end_matches('/');
            if head.is_empty() { "/".into() } else { head.to_string() }
        }
    }
}

/// `(dir as NSString).appendingPathComponent(name)`: one slash between,
/// runs of slashes collapsed and a trailing slash dropped (but the root).
pub(crate) fn appending_path_component(dir: &str, name: &str) -> String {
    let joined = if dir.is_empty() {
        name.to_string()
    } else if name.is_empty() {
        dir.to_string()
    } else {
        format!("{dir}/{name}")
    };
    let mut out = String::with_capacity(joined.len());
    let mut last_slash = false;
    for c in joined.chars() {
        if c == '/' {
            if !last_slash {
                out.push(c);
            }
            last_slash = true;
        } else {
            out.push(c);
            last_slash = false;
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_counts_whole_characters() {
        assert_eq!(drop_first("e\u{301}ab", 1), "ab");
        assert_eq!(drop_last("abe\u{301}", 1), "ab");
        assert_eq!(drop_last("ab", 5), "");
        assert_eq!(drop_first("ab", 5), "");
    }

    #[test]
    fn deleting_the_last_component_matches_nsstring() {
        assert_eq!(deleting_last_path_component("/a/b/c.md"), "/a/b");
        assert_eq!(deleting_last_path_component("c.md"), "");
        assert_eq!(deleting_last_path_component("/c.md"), "/");
        assert_eq!(deleting_last_path_component("/"), "/");
        assert_eq!(deleting_last_path_component("a/b/"), "a");
    }

    #[test]
    fn appending_a_component_matches_nsstring() {
        assert_eq!(appending_path_component("/a/b", "img.png"), "/a/b/img.png");
        assert_eq!(appending_path_component("/", "img.png"), "/img.png");
        assert_eq!(appending_path_component("", "img.png"), "img.png");
        assert_eq!(appending_path_component("/a/", "x//y/"), "/a/x/y");
    }

    #[test]
    fn the_note_file_model_is_the_vaults_own() {
        let n = NoteFile::new("a.md", "/v/a.md", "a.md", false, Some(2.0), None);
        assert_eq!(n.latest_modification(), Some(2.0));
        assert!(contains_all_terms("alpha beta", &["beta", "alp"]));
        assert_eq!(encoded_for_obsidian_url("/My Notes/a b.md"), "My%20Notes%2Fa%20b.md");
    }
}
