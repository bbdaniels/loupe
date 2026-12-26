//! The Obsidian block parser and image references
//! (ObsidianMarkdownView.parseBlocks, parseImageLine, resolveImagePath).

use std::sync::OnceLock;

use regex::Regex;

use super::list::{is_list_line, parse_list_item, ObsidianListItem};
use super::table::{parse_table, ParsedTable};
use super::{appending_path_component, count_of, deleting_last_path_component, drop_first, drop_last, graphemes};
use crate::sessions::{char_count, swift_has_prefix, swift_has_suffix, trim_spaces, trim_ws};
use crate::vault::access::{Defaults, VaultSettings};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObsidianBlock {
    Text(String),
    Table(ParsedTable),
    Code(String),
    List(Vec<ObsidianListItem>),
    Math(String),
    Blockquote(String),
    HorizontalRule,
    Heading(String, usize),
    Image { alt: String, path: String },
}

impl ObsidianBlock {
    /// A short name, for the selftest's summary.
    pub fn kind(&self) -> &'static str {
        match self {
            ObsidianBlock::Text(_) => "text",
            ObsidianBlock::Table(_) => "table",
            ObsidianBlock::Code(_) => "code",
            ObsidianBlock::List(_) => "list",
            ObsidianBlock::Math(_) => "math",
            ObsidianBlock::Blockquote(_) => "blockquote",
            ObsidianBlock::HorizontalRule => "rule",
            ObsidianBlock::Heading(..) => "heading",
            ObsidianBlock::Image { .. } => "image",
        }
    }
}

/// What image path resolution asks of the system.
pub trait ImageEnv {
    /// `FileManager.fileExists(atPath:)`: a file or a folder, through links.
    fn file_exists(&self, path: &str) -> bool;
    /// The saved vaults' paths, in order (`VaultSettings.loadFromDefaults`).
    fn saved_vault_paths(&self) -> Vec<String>;
}

/// The real environment: the file system, and the saved vaults read from a
/// `Defaults` (on macOS, `UserDefaults.standard`).
pub struct SystemImageEnv<'a> {
    pub defaults: &'a dyn Defaults,
}

impl ImageEnv for SystemImageEnv<'_> {
    fn file_exists(&self, path: &str) -> bool {
        !path.is_empty() && std::path::Path::new(path).exists()
    }
    fn saved_vault_paths(&self) -> Vec<String> {
        VaultSettings::load_from_defaults(self.defaults).into_iter().map(|v| v.path).collect()
    }
}

/// An image line's alt text and resolved path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub alt: String,
    pub path: String,
}

fn standard_image() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^!\[([^\]]*)\]\(([^)]+)\)").unwrap())
}

fn wiki_image() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^!\[\[([^\]]+)\]\]").unwrap())
}

/// `parseImageLine`: `![alt](path)`, else `![[name]]` (whose alt is the
/// name). Anything after the image on the same line is dropped (a Swift
/// oddity, kept).
pub fn parse_image_line(line: &str, file_path: &str, env: &dyn ImageEnv) -> Option<ImageRef> {
    if let Some(c) = standard_image().captures(line) {
        return Some(ImageRef { alt: c[1].to_string(), path: resolve_image_path(&c[2], file_path, env) });
    }
    if let Some(c) = wiki_image().captures(line) {
        let inner = c[1].to_string();
        let path = resolve_image_path(&inner, file_path, env);
        return Some(ImageRef { alt: inner, path });
    }
    None
}

/// `resolveImagePath`: an absolute path or a URL as it is; else beside the
/// note when that exists; else under the first saved vault whose path the
/// note's path starts with (as text, so "/v" also claims "/vault2/a.md"),
/// when that exists; else the path beside the note, found or not.
pub fn resolve_image_path(raw: &str, file_path: &str, env: &dyn ImageEnv) -> String {
    if swift_has_prefix(raw, "/") || raw.contains("://") {
        return raw.to_string();
    }
    let note_dir = deleting_last_path_component(file_path);
    let relative = appending_path_component(&note_dir, raw);
    if env.file_exists(&relative) {
        return relative;
    }
    if let Some(vault) = env.saved_vault_paths().into_iter().find(|v| swift_has_prefix(file_path, v)) {
        let vault_relative = appending_path_component(&vault, raw);
        if env.file_exists(&vault_relative) {
            return vault_relative;
        }
    }
    relative
}

/// A horizontal rule: at least three characters, all one of "-", "*" or
/// "_" with spaces, and at least three of that one.
fn is_rule(trimmed: &str) -> bool {
    if char_count(trimmed) < 3 {
        return false;
    }
    ["-", "*", "_"].iter().any(|m| {
        graphemes(trimmed).iter().all(|g| g == m || *g == " ") && count_of(trimmed, m) >= 3
    })
}

/// A table line: starts with "|" and holds at least two.
fn is_table_line(trimmed: &str) -> bool {
    swift_has_prefix(trimmed, "|") && count_of(trimmed, "|") >= 2
}

/// `parseBlocks`, in Swift's order of tests: a fence, display math, an
/// image, a table, a rule, a quote, a heading, a list, else text.
///
/// Swift oddities kept: "---" (front matter's fence too) is a rule; "#tag"
/// at a line's start is a level 1 heading reading "tag"; seven or more "#"
/// make a level 6 heading whose text keeps the extra "#"; a fence's
/// language is dropped; an unclosed fence or math block runs to the end;
/// "$$x$" (four characters) opens a math block instead of closing one.
pub fn parse_blocks(content: &str, file_path: &str, env: &dyn ImageEnv) -> Vec<ObsidianBlock> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    let lines: Vec<&str> = content.split('\n').collect();
    let mut i = 0;

    fn flush(current: &mut String, blocks: &mut Vec<ObsidianBlock>) {
        let t = trim_ws(current);
        if !t.is_empty() {
            blocks.push(ObsidianBlock::Text(t.to_string()));
        }
        current.clear();
    }
    fn append(current: &mut String, line: &str) {
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }

    while i < lines.len() {
        let line = lines[i];
        let trimmed = trim_spaces(line);

        if swift_has_prefix(trimmed, "```") {
            flush(&mut current, &mut blocks);
            i += 1;
            let mut code = Vec::new();
            while i < lines.len() {
                if swift_has_prefix(trim_spaces(lines[i]), "```") {
                    i += 1;
                    break;
                }
                code.push(lines[i]);
                i += 1;
            }
            blocks.push(ObsidianBlock::Code(code.join("\n")));
        } else if swift_has_prefix(trimmed, "$$") {
            flush(&mut current, &mut blocks);
            if char_count(trimmed) > 4 && swift_has_suffix(trimmed, "$$") {
                blocks.push(ObsidianBlock::Math(drop_last(drop_first(trimmed, 2), 2).to_string()));
                i += 1;
            } else {
                i += 1;
                let mut math: Vec<String> = Vec::new();
                while i < lines.len() {
                    let ml = trim_spaces(lines[i]);
                    if swift_has_suffix(ml, "$$") {
                        if ml != "$$" {
                            math.push(drop_last(ml, 2).to_string());
                        }
                        i += 1;
                        break;
                    }
                    math.push(lines[i].to_string());
                    i += 1;
                }
                blocks.push(ObsidianBlock::Math(math.join("\n")));
            }
        } else if swift_has_prefix(trimmed, "![") {
            flush(&mut current, &mut blocks);
            match parse_image_line(trimmed, file_path, env) {
                Some(img) => blocks.push(ObsidianBlock::Image { alt: img.alt, path: img.path }),
                None => append(&mut current, line),
            }
            i += 1;
        } else if is_table_line(trimmed) {
            flush(&mut current, &mut blocks);
            let mut table = Vec::new();
            while i < lines.len() {
                let tl = trim_spaces(lines[i]);
                if is_table_line(tl) {
                    table.push(tl.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            if let Some(t) = parse_table(&table) {
                blocks.push(ObsidianBlock::Table(t));
            }
        } else if is_rule(trimmed) {
            flush(&mut current, &mut blocks);
            blocks.push(ObsidianBlock::HorizontalRule);
            i += 1;
        } else if swift_has_prefix(trimmed, "> ") || trimmed == ">" {
            flush(&mut current, &mut blocks);
            let mut quote = Vec::new();
            while i < lines.len() {
                let ql = trim_spaces(lines[i]);
                if swift_has_prefix(ql, "> ") {
                    quote.push(drop_first(ql, 2));
                    i += 1;
                } else if ql == ">" {
                    quote.push("");
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(ObsidianBlock::Blockquote(quote.join("\n")));
        } else if swift_has_prefix(trimmed, "#") && !swift_has_prefix(trimmed, "#!") {
            let hashes = graphemes(trimmed).iter().take_while(|g| **g == "#").count();
            let level = hashes.min(6);
            let rest = trim_spaces(drop_first(trimmed, level));
            if !rest.is_empty() && level >= 1 {
                flush(&mut current, &mut blocks);
                blocks.push(ObsidianBlock::Heading(rest.to_string(), level));
            } else {
                append(&mut current, line);
            }
            i += 1;
        } else if is_list_line(line) {
            flush(&mut current, &mut blocks);
            let mut items = Vec::new();
            while i < lines.len() && is_list_line(lines[i]) {
                items.push(parse_list_item(lines[i], i));
                i += 1;
            }
            blocks.push(ObsidianBlock::List(items));
        } else {
            append(&mut current, line);
            i += 1;
        }
    }
    flush(&mut current, &mut blocks);
    blocks
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashSet;

    pub(crate) struct FakeEnv {
        pub files: HashSet<String>,
        pub vaults: Vec<String>,
    }

    impl ImageEnv for FakeEnv {
        fn file_exists(&self, path: &str) -> bool {
            self.files.contains(path)
        }
        fn saved_vault_paths(&self) -> Vec<String> {
            self.vaults.clone()
        }
    }

    pub(crate) fn env(files: &[&str], vaults: &[&str]) -> FakeEnv {
        FakeEnv {
            files: files.iter().map(|s| s.to_string()).collect(),
            vaults: vaults.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn parse(s: &str) -> Vec<ObsidianBlock> {
        parse_blocks(s, "/v/notes/n.md", &env(&[], &[]))
    }

    fn text(s: &str) -> ObsidianBlock {
        ObsidianBlock::Text(s.into())
    }

    #[test]
    fn paragraphs_join_and_trim() {
        assert_eq!(parse("\n a\nb \n\n"), vec![text("a\nb")]);
    }

    #[test]
    fn a_fence_keeps_its_lines_and_drops_its_language() {
        assert_eq!(parse("```rust\nlet x;\n  y\n```\nafter"), vec![ObsidianBlock::Code("let x;\n  y".into()), text("after")]);
    }

    #[test]
    fn an_unclosed_fence_runs_to_the_end() {
        assert_eq!(parse("```\na\nb"), vec![ObsidianBlock::Code("a\nb".into())]);
    }

    #[test]
    fn one_line_display_math_drops_its_markers() {
        assert_eq!(parse("$$x^2$$"), vec![ObsidianBlock::Math("x^2".into())]);
    }

    #[test]
    fn a_math_block_runs_to_the_line_ending_in_markers() {
        assert_eq!(parse("$$\na\n  b$$\nc"), vec![ObsidianBlock::Math("a\nb".into()), text("c")]);
        assert_eq!(parse("$$\na\n$$"), vec![ObsidianBlock::Math("a".into())]);
    }

    #[test]
    fn four_characters_of_math_open_a_block() {
        assert_eq!(parse("$$x$\ny\n$$"), vec![ObsidianBlock::Math("y".into())]);
    }

    #[test]
    fn an_image_line_resolves_its_path() {
        let e = env(&["/v/notes/pic.png"], &[]);
        assert_eq!(
            parse_blocks("![a cat](pic.png) trailing", "/v/notes/n.md", &e),
            vec![ObsidianBlock::Image { alt: "a cat".into(), path: "/v/notes/pic.png".into() }]
        );
    }

    #[test]
    fn a_wiki_image_uses_its_name_for_alt() {
        assert_eq!(
            parse("![[pic.png]]"),
            vec![ObsidianBlock::Image { alt: "pic.png".into(), path: "/v/notes/pic.png".into() }]
        );
    }

    #[test]
    fn a_broken_image_line_is_text() {
        assert_eq!(parse("before\n![nope\nafter"), vec![text("before"), text("![nope\nafter")]);
    }

    #[test]
    fn a_table_collects_its_lines() {
        let b = parse("| a | b |\n|---|---|\n| 1 | 2 |\nnext");
        assert_eq!(
            b,
            vec![
                ObsidianBlock::Table(ParsedTable { headers: vec!["a".into(), "b".into()], rows: vec![vec!["1".into(), "2".into()]] }),
                text("next")
            ]
        );
    }

    #[test]
    fn a_single_table_line_is_dropped() {
        assert_eq!(parse("| a |\nx"), vec![text("x")]);
    }

    #[test]
    fn rules_take_three_of_one_mark() {
        for r in ["---", "* * *", "___", "- - -"] {
            assert_eq!(parse(r), vec![ObsidianBlock::HorizontalRule], "{r:?}");
        }
        assert_eq!(parse("-*-"), vec![text("-*-")]);
    }

    #[test]
    fn quotes_collect_their_lines() {
        assert_eq!(parse("> a\n>\n> b\nc"), vec![ObsidianBlock::Blockquote("a\n\nb".into()), text("c")]);
    }

    #[test]
    fn headings_take_their_level_from_the_hashes() {
        assert_eq!(parse("## Two"), vec![ObsidianBlock::Heading("Two".into(), 2)]);
        assert_eq!(parse("####### Seven"), vec![ObsidianBlock::Heading("# Seven".into(), 6)]);
    }

    #[test]
    fn a_tag_at_the_line_start_reads_as_a_heading_as_in_swift() {
        assert_eq!(parse("#tag"), vec![ObsidianBlock::Heading("tag".into(), 1)]);
    }

    #[test]
    fn a_bare_hash_and_a_shebang_are_text() {
        assert_eq!(parse("#\n#!/bin/sh"), vec![text("#\n#!/bin/sh")]);
    }

    #[test]
    fn list_runs_keep_their_line_numbers() {
        let b = parse("x\n- a\n- [x] b\ny");
        match &b[1] {
            ObsidianBlock::List(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].line_number, 1);
                assert_eq!(items[1].check_state, Some(true));
                assert_eq!(items[1].line_number, 2);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(b[2], text("y"));
    }

    #[test]
    fn absolute_paths_and_urls_are_kept() {
        let e = env(&[], &[]);
        assert_eq!(resolve_image_path("/a/b.png", "/v/n.md", &e), "/a/b.png");
        assert_eq!(resolve_image_path("https://x/y.png", "/v/n.md", &e), "https://x/y.png");
    }

    #[test]
    fn the_vault_root_is_tried_after_the_note_folder() {
        let e = env(&["/v/assets/p.png"], &["/other", "/v"]);
        assert_eq!(resolve_image_path("assets/p.png", "/v/notes/n.md", &e), "/v/assets/p.png");
    }

    #[test]
    fn the_vault_match_is_a_text_prefix() {
        let e = env(&["/v/p.png"], &["/v"]);
        assert_eq!(resolve_image_path("p.png", "/vault2/n.md", &e), "/v/p.png");
    }

    #[test]
    fn a_missing_image_resolves_beside_the_note() {
        let e = env(&[], &["/v"]);
        assert_eq!(resolve_image_path("p.png", "/v/notes/n.md", &e), "/v/notes/p.png");
    }

    #[test]
    fn the_system_env_reads_files_and_saved_vaults() {
        let dir = crate::sessions::test_support::TempDir::new("md-img");
        std::fs::write(dir.path().join("p.png"), b"x").unwrap();
        let mut d = crate::vault::access::MemoryDefaults::default();
        VaultSettings::new(&dir.str(), "V").save_to_defaults(&mut d);
        let e = SystemImageEnv { defaults: &d };
        assert_eq!(e.saved_vault_paths(), vec![dir.str()]);
        let note = format!("{}/sub/n.md", dir.str());
        assert_eq!(resolve_image_path("p.png", &note, &e), format!("{}/p.png", dir.str()));
    }
}
