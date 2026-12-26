//! `Frontmatter` (VaultProjectTree.swift): THE reader of a vault note's
//! leading YAML frontmatter. Deliberately not a YAML parser; it accepts
//! exactly what the Swift type's documentation lists: a block opened by
//! `---` on the first line and closed by a `---` line (CRLF normalized
//! first), top-level `key:` lines only (a repeated key's later line wins),
//! scalars with surrounding quotes stripped (empty and `~` absent), and lists
//! as `- item` lines, an inline `[a, b]` or a single inline value.
//!
//! Swift's string predicates (`hasPrefix`, `first`, `count`) work on
//! grapheme clusters under canonical equivalence; these work on chars. They
//! differ only when a quote, dash or space is followed by a combining mark.

use crate::sessions::{char_count, trim_spaces};
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Frontmatter {
    inline: HashMap<String, String>,
    items: HashMap<String, Vec<String>>,
}

impl Frontmatter {
    pub fn new(content: &str) -> Self {
        let mut out = Self::default();
        let text = content.replace("\r\n", "\n");
        if !text.starts_with("---\n") {
            return out;
        }
        // Searched from offset 4, so the opening "---\n" cannot also close
        // the block: "---\n---\n" has no frontmatter, as in Swift.
        let Some(close) = text[4..].find("\n---\n").map(|i| i + 4) else { return out };

        let mut active: Option<String> = None;
        for line in text[4..close].split('\n') {
            let trimmed = trim_spaces(line);
            // A list item belongs to the key above it, indented or not.
            if let Some(key) = &active {
                if let Some(rest) = trimmed.strip_prefix("- ") {
                    let item = unquote(rest);
                    if !item.is_empty() {
                        out.items.entry(key.clone()).or_default().push(item);
                    }
                    continue;
                }
            }
            // Indented and blank lines never start or end anything.
            // `Character.isWhitespace` is the White_Space property.
            let Some(first) = line.chars().next() else { continue };
            if first.is_whitespace() {
                continue;
            }
            active = None;
            if first == '-' || first == '#' {
                continue;
            }
            let Some(colon) = line.find(':') else { continue };
            let key = trim_spaces(&line[..colon]).to_string();
            if key.is_empty() {
                continue;
            }
            out.inline.insert(key.clone(), trim_spaces(&line[colon + 1..]).to_string());
            out.items.remove(&key);
            active = Some(key);
        }
        out
    }

    /// `key: value` with surrounding quotes stripped; nil when the key is
    /// absent, empty, `~`, or holds a list.
    pub fn scalar(&self, key: &str) -> Option<String> {
        let raw = self.inline.get(key)?;
        if raw.is_empty() || raw == "~" || raw.starts_with('[') {
            return None;
        }
        let value = unquote(raw);
        (!value.is_empty()).then_some(value)
    }

    /// The key's list in whichever form it was written; empty when absent.
    pub fn list(&self, key: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(raw) = self.inline.get(key) {
            if !raw.is_empty() && raw != "~" {
                if raw.starts_with('[') && raw.ends_with(']') && raw.len() >= 2 {
                    out = raw[1..raw.len() - 1].split(',').map(unquote).filter(|s| !s.is_empty()).collect();
                } else {
                    out = vec![unquote(raw)];
                }
            }
        }
        out.extend(self.items.get(key).cloned().unwrap_or_default());
        out
    }
}

fn unquote(s: &str) -> String {
    let t = trim_spaces(s);
    if char_count(t) >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests' `fm(body)`.
    fn fm(body: &str) -> Frontmatter {
        Frontmatter::new(&format!("---\n{body}\n---\n\n# Tasks\n"))
    }

    #[test]
    fn a_block_list_indented_is_read() {
        assert_eq!(fm("cwds:\n  - /a/b\n  - /c/d\nstatus: active").list("cwds"), ["/a/b", "/c/d"]);
    }

    #[test]
    fn a_block_list_flush_left_is_read() {
        assert_eq!(fm("cwds:\n- /a/b\n- /c/d\nstatus: active").list("cwds"), ["/a/b", "/c/d"]);
    }

    #[test]
    fn a_single_inline_value_is_a_list_of_one() {
        assert_eq!(fm("cwds: /a/b").list("cwds"), ["/a/b"]);
    }

    #[test]
    fn an_inline_bracket_list_is_split_and_unquoted() {
        assert_eq!(fm("cwds: [/a/b, '/c/d', \"/e f\"]").list("cwds"), ["/a/b", "/c/d", "/e f"]);
    }

    #[test]
    fn every_empty_list_form_is_empty() {
        for body in ["cwds: []", "cwds: ~", "cwds:", "status: active"] {
            assert!(fm(body).list("cwds").is_empty(), "{body}");
        }
    }

    #[test]
    fn list_items_are_unquoted() {
        assert_eq!(fm("cwds:\n  - '/a b'\n  - \"/c\"").list("cwds"), ["/a b", "/c"]);
    }

    #[test]
    fn a_block_list_ends_at_the_next_key() {
        let f = fm("cwds:\n  - /a\naka:\n  - alias\nmigrated-from:\n  - /old");
        assert_eq!(f.list("cwds"), ["/a"]);
        assert_eq!(f.list("aka"), ["alias"]);
        assert_eq!(f.list("migrated-from"), ["/old"]);
    }

    #[test]
    fn scalars_are_unquoted_and_empty_or_tilde_is_absent() {
        let f = fm("status: 'active'\nupdated: \"2026-10-07\"\nparent: Personal\nmanuscript:\nnote: ~");
        assert_eq!(f.scalar("status").as_deref(), Some("active"));
        assert_eq!(f.scalar("updated").as_deref(), Some("2026-10-07"));
        assert_eq!(f.scalar("parent").as_deref(), Some("Personal"));
        assert_eq!(f.scalar("manuscript"), None);
        assert_eq!(f.scalar("note"), None);
        assert_eq!(f.scalar("absent"), None);
    }

    #[test]
    fn a_value_keeps_its_own_colons() {
        assert_eq!(fm("manuscript: /a/b: c").scalar("manuscript").as_deref(), Some("/a/b: c"));
    }

    #[test]
    fn an_indented_key_is_nested_and_ignored() {
        let f = fm("meta:\n  cwds: /nested\n  parent: Nested\nstatus: active");
        assert!(f.list("cwds").is_empty());
        assert_eq!(f.scalar("parent"), None);
        assert_eq!(f.scalar("status").as_deref(), Some("active"));
    }

    #[test]
    fn spaces_before_the_colon_are_allowed() {
        assert_eq!(fm("cwds :\n  - /a").list("cwds"), ["/a"]);
    }

    #[test]
    fn crlf_line_endings_are_normalized() {
        let f = Frontmatter::new("---\r\nstatus: active\r\ncwds:\r\n  - /a/b\r\nparent: Personal\r\n---\r\n\r\n# T\r\n");
        assert_eq!(f.scalar("status").as_deref(), Some("active"));
        assert_eq!(f.list("cwds"), ["/a/b"]);
        assert_eq!(f.scalar("parent").as_deref(), Some("Personal"));
    }

    #[test]
    fn no_frontmatter_without_an_opening_and_a_closing_line() {
        assert_eq!(Frontmatter::new("# Tasks\nstatus: active\n").scalar("status"), None);
        assert_eq!(Frontmatter::new("---\nstatus: active\n\n# never closed\n").scalar("status"), None);
        assert_eq!(Frontmatter::new("---\nstatus: active\n---\nparent: Body\n").scalar("parent"), None);
    }
}
