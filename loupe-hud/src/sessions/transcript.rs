//! Reading one record (one JSONL line) of a Claude Code transcript
//! (`TranscriptRecord`) and classifying a transcript from its head
//! (`TranscriptHead`). Ported from
//! helpers/LoupeHUD/Services/TranscriptHead.swift.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::Read;

/// A parsed record: a JSON object.
pub type Json = Map<String, Value>;

/// One line parsed as `JSONSerialization.jsonObject(with:) as? [String: Any]`.
pub fn parse_object(line: &[u8]) -> Option<Json> {
    match serde_json::from_slice::<Value>(line).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// `as? Bool == true` on a Foundation JSON value: `true`, and also (an
/// NSNumber oddity, kept) the number 1.
pub(crate) fn ns_bool_true(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

fn str_of<'a>(j: &'a Json, k: &str) -> Option<&'a str> {
    j.get(k).and_then(|v| v.as_str())
}

pub(crate) fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

pub(crate) fn rfind_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).rposition(|w| w == needle)
}

/// `TranscriptRecord`.
pub struct TranscriptRecord;

impl TranscriptRecord {
    /// The user or assistant text of a record, in any of the three formats.
    pub fn message_content(json: &Json) -> Option<String> {
        // Format 1: {"role": "user"/"assistant", "content": "..."}
        if let Some(role) = str_of(json, "role") {
            if role == "user" || role == "assistant" {
                return Self::text_content(json.get("content"));
            }
        }
        // Format 2: {"type": "human"/"assistant", "message": {...}}; a
        // message that is not an object falls through to format 3.
        if let Some(t) = str_of(json, "type") {
            if t == "human" || t == "assistant" {
                if let Some(Value::Object(msg)) = json.get("message") {
                    return Self::text_content(msg.get("content"));
                }
            }
        }
        // Format 3: {"message": {"role": "user"/"assistant", ...}}
        if let Some(Value::Object(msg)) = json.get("message") {
            if let Some(role) = str_of(msg, "role") {
                if role == "user" || role == "assistant" {
                    return Self::text_content(msg.get("content"));
                }
            }
        }
        None
    }

    /// The role of a record.
    pub fn role(json: &Json) -> Option<String> {
        if let Some(r) = str_of(json, "role") {
            return Some(r.to_string());
        }
        match str_of(json, "type") {
            Some("human") => return Some("user".into()),
            Some("assistant") => return Some("assistant".into()),
            _ => {}
        }
        if let Some(Value::Object(msg)) = json.get("message") {
            if let Some(r) = str_of(msg, "role") {
                return Some(r.to_string());
            }
        }
        None
    }

    /// Text from content that is a string or an array of content blocks:
    /// every non-empty `text` block, joined with newlines. An array with an
    /// element that is not an object is no blocks at all (Swift's
    /// `as? [[String: Any]]` fails as a whole).
    pub fn text_content(content: Option<&Value>) -> Option<String> {
        match content {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Array(a)) if a.iter().all(Value::is_object) => {
                let texts: Vec<&str> = a
                    .iter()
                    .filter_map(|b| {
                        let b = b.as_object()?;
                        if str_of(b, "type") != Some("text") {
                            return None;
                        }
                        str_of(b, "text").filter(|t| !t.is_empty())
                    })
                    .collect();
                (!texts.is_empty()).then(|| texts.join("\n"))
            }
            _ => None,
        }
    }

    /// A person sent this user record: `turnOrigin` "human", or any
    /// `clientPlatform` key (a JSON null too: Foundation's NSNull is not nil).
    pub fn is_human_turn(json: &Json) -> bool {
        str_of(json, "turnOrigin") == Some("human") || json.contains_key("clientPlatform")
    }

    /// Another Claude session injected this record.
    pub fn is_peer_turn(json: &Json) -> bool {
        str_of(json, "turnOrigin") == Some("peer")
    }

    /// The byte markers of a turn a person sent.
    pub const HUMAN_TURN_MARKERS: [&'static [u8]; 4] = [
        br#""promptSource":"typed""#,
        br#""promptSource":"queued""#,
        br#""promptSource":"suggestion_accepted""#,
        br#""turnOrigin":"human""#,
    ];

    pub fn has_human_turn_marker(line: &[u8]) -> bool {
        Self::HUMAN_TURN_MARKERS.iter().any(|m| find_bytes(line, m).is_some())
    }

    /// The working directory a record ran in, read from its bytes: the value
    /// after the LAST `"cwd":"`, decoded as a JSON string when it holds an
    /// escape. Nil when the value is empty or unterminated, or not UTF-8.
    pub fn cwd_in_line(bytes: &[u8]) -> Option<String> {
        const MARKER: &[u8] = br#""cwd":""#;
        let start = rfind_bytes(bytes, MARKER)? + MARKER.len();
        let mut end = start;
        let mut escaped = false;
        let mut saw_escape = false;
        while end < bytes.len() {
            let b = bytes[end];
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
                saw_escape = true;
            } else if b == b'"' {
                break;
            }
            end += 1;
        }
        if end >= bytes.len() || end <= start {
            return None;
        }
        let raw = &bytes[start..end];
        if !saw_escape {
            return String::from_utf8(raw.to_vec()).ok();
        }
        let mut quoted = Vec::with_capacity(raw.len() + 2);
        quoted.push(b'"');
        quoted.extend_from_slice(raw);
        quoted.push(b'"');
        serde_json::from_slice::<String>(&quoted).ok()
    }

    /// Adds one to `counts` for each line of `data` (empty lines skipped)
    /// that names a non-empty working directory.
    pub fn tally_cwds(data: &[u8], counts: &mut HashMap<String, i64>) {
        for line in data.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            if let Some(cwd) = Self::cwd_in_line(line) {
                if !cwd.is_empty() {
                    *counts.entry(cwd).or_default() += 1;
                }
            }
        }
    }
}

/// What the head of a transcript says about a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Machine,
    Unknown,
    Normal(String),
    MagicLaunch(String),
}

/// `TranscriptHead`.
pub struct TranscriptHead;

impl TranscriptHead {
    pub const HEAD_WINDOW: usize = 64 << 10;
    pub const HEAD_LIMIT: usize = 4 << 20;

    /// Classify a session from the head of its transcript: the first
    /// `HEAD_WINDOW` bytes, widened fourfold while the head holds no
    /// verdict, up to `HEAD_LIMIT`; only whole lines are read. Head bytes
    /// that are not UTF-8 give `Unknown` at once, without widening.
    pub fn classify_path(path: &str) -> Verdict {
        let Ok(mut f) = std::fs::File::open(path) else { return Verdict::Unknown };
        let mut data: Vec<u8> = Vec::new();
        let mut window = Self::HEAD_WINDOW;
        loop {
            let want = window - data.len();
            let _ = (&mut f).take(want as u64).read_to_end(&mut data);
            let at_end = data.len() < window;
            let whole: &[u8] = if at_end {
                &data
            } else {
                match data.iter().rposition(|b| *b == b'\n') {
                    Some(i) => &data[..i],
                    None => &data,
                }
            };
            let Ok(text) = std::str::from_utf8(whole) else { return Verdict::Unknown };
            let verdict = Self::classify_text(text);
            if verdict == Verdict::Unknown && !at_end && window < Self::HEAD_LIMIT {
                window = (window * 4).min(Self::HEAD_LIMIT);
                continue;
            }
            return verdict;
        }
    }

    /// Classify a session from the text of its transcript's head.
    pub fn classify_text(text: &str) -> Verdict {
        let mut saw_sdk = false;
        let mut saw_live = false;
        for line in text.split('\n') {
            if line.is_empty() {
                continue;
            }
            let Some(json) = parse_object(line.as_bytes()) else { continue };
            let Some(content) = TranscriptRecord::message_content(&json) else { continue };
            if TranscriptRecord::role(&json).as_deref() != Some("user") {
                continue;
            }
            if content.starts_with("[ClaudeHUD Slack session.") {
                let body = match content.find("User message: ") {
                    Some(i) => &content[i + "User message: ".len()..],
                    None => &content,
                };
                let title = super::trim_ws(body);
                return Verdict::Normal(if title.is_empty() { "Slack session".into() } else { super::prefix(title, 100) });
            }
            if !TranscriptRecord::is_human_turn(&json) {
                if TranscriptRecord::is_peer_turn(&json) {
                    saw_sdk = true;
                    continue;
                }
                if ns_bool_true(json.get("isMeta")) {
                    continue;
                }
                if str_of(&json, "entrypoint") == Some("sdk-cli") {
                    return Verdict::Machine;
                }
                if str_of(&json, "promptSource") == Some("sdk") {
                    saw_sdk = true;
                    continue;
                }
            }
            let trimmed = super::trim_ws(&content);
            if trimmed.is_empty() {
                continue;
            }
            if let Some(project) = Self::magic_launch_project(trimmed) {
                return Verdict::MagicLaunch(project);
            }
            if Self::is_pass_through_prompt(trimmed) {
                saw_live = true;
                continue;
            }
            if Self::is_machine_first_prompt(trimmed) {
                return Verdict::Machine;
            }
            return Verdict::Normal(super::prefix(trimmed, 100));
        }
        if saw_sdk && !saw_live { Verdict::Machine } else { Verdict::Unknown }
    }

    /// `<command>`, `<skill>` and other wrappers.
    pub fn is_pass_through_prompt(s: &str) -> bool {
        s.starts_with('<')
    }

    /// First prompts that mark the whole session as machine-generated.
    pub fn is_machine_first_prompt(s: &str) -> bool {
        [
            "You select the single most relevant skill",
            "# Session Ingest",
            "<!-- === Managed by ClaudeHUD",
            "Reply with exactly",
            "Return ONLY this JSON object",
        ]
        .iter()
        .any(|p| s.starts_with(p))
    }

    /// The project a magic-launch bootstrap names, or nil. A `<command-name>`
    /// tag for `/project` without its `<command-args>` after it ends the
    /// search with nil (Swift returns, it does not try `/vault-bootstrap`).
    pub fn magic_launch_project(s: &str) -> Option<String> {
        for command in ["project", "vault-bootstrap"] {
            let tag = format!("<command-name>/{command}</command-name>");
            if let Some(i) = s.find(&tag) {
                let after = &s[i + tag.len()..];
                let open = after.find("<command-args>")? + "<command-args>".len();
                let close = after[open..].find("</command-args>")?;
                return Self::project_name(&after[open..open + close]);
            }
            let raw = format!("/{command}");
            if s == raw || s.starts_with(&format!("{raw} ")) || s.starts_with(&format!("{raw}\n")) {
                return Self::project_name(&s[raw.len()..]);
            }
        }
        None
    }

    /// The args trimmed, cut at " :: ", trimmed of spaces; nil when empty.
    pub fn project_name(args: &str) -> Option<String> {
        let mut name = super::trim_ws(args);
        if let Some(i) = name.find(" :: ") {
            name = &name[..i];
        }
        let name = super::trim_spaces(name);
        (!name.is_empty()).then(|| name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::{foundation_json, TempDir};
    use serde_json::json;

    fn record(fields: Value, text: &str) -> String {
        let mut j = fields.as_object().unwrap().clone();
        j.insert("type".into(), json!("user"));
        j.insert("message".into(), json!({"role": "user", "content": text}));
        foundation_json(&Value::Object(j))
    }

    fn head(lines: &[String]) -> Verdict {
        TranscriptHead::classify_text(&(lines.join("\n") + "\n"))
    }

    fn normal(s: &str) -> Verdict {
        Verdict::Normal(s.into())
    }

    #[test]
    fn human_sdk_cli_session_is_kept_and_titled_from_the_first_human_prompt() {
        let v = head(&[
            record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk", "isMeta": true}),
                   "Base directory for this skill: /Users/x/.claude/skills/project"),
            record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk", "turnOrigin": "human", "clientPlatform": "ios"}),
                   "Why is the SportsPredict badge stale?"),
        ]);
        assert_eq!(v, normal("Why is the SportsPredict badge stale?"));
    }

    #[test]
    fn client_platform_alone_marks_a_human_turn() {
        let v = head(&[record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk", "clientPlatform": "ios"}), "Check the runner")]);
        assert_eq!(v, normal("Check the runner"));
    }

    #[test]
    fn desktop_app_session_is_kept() {
        let v = head(&[record(json!({"entrypoint": "claude-desktop", "promptSource": "sdk", "turnOrigin": "human"}), "Draft the memo")]);
        assert_eq!(v, normal("Draft the memo"));
    }

    #[test]
    fn one_shot_sdk_cli_session_is_dropped() {
        let v = head(&[record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk"}), "Summarize this transcript in one line.")]);
        assert_eq!(v, Verdict::Machine);
    }

    #[test]
    fn human_session_with_a_machine_looking_prompt_is_still_dropped_by_prefix() {
        let v = head(&[record(json!({"entrypoint": "sdk-cli", "turnOrigin": "human"}), "Reply with exactly the word: PONG")]);
        assert_eq!(v, Verdict::Machine);
    }

    #[test]
    fn peer_only_session_is_dropped() {
        let peer = json!({"entrypoint": "cli", "promptSource": "system", "turnOrigin": "peer", "isMeta": true});
        let v = head(&[
            record(peer.clone(), "Another Claude session sent a message: rebase done"),
            record(peer, "Another Claude session sent a message: tests pass"),
        ]);
        assert_eq!(v, Verdict::Machine);
    }

    #[test]
    fn peer_turn_before_a_typed_prompt_does_not_drop_the_session() {
        let v = head(&[
            record(json!({"entrypoint": "cli", "promptSource": "system", "turnOrigin": "peer", "isMeta": true}),
                   "Another Claude session sent a message"),
            record(json!({"entrypoint": "cli", "promptSource": "typed"}), "Thanks, now merge it"),
        ]);
        assert_eq!(v, normal("Thanks, now merge it"));
    }

    #[test]
    fn terminal_typed_session_is_unchanged() {
        assert_eq!(head(&[record(json!({"entrypoint": "cli", "promptSource": "typed"}), "hello")]), normal("hello"));
    }

    #[test]
    fn magic_launch_is_still_recognised() {
        let v = head(&[record(json!({"entrypoint": "cli"}),
            "<command-message>project</command-message>\n<command-name>/project</command-name>\n<command-args>SportsPredict Bot</command-args>")]);
        assert_eq!(v, Verdict::MagicLaunch("SportsPredict Bot".into()));
    }

    #[test]
    fn empty_head_is_unknown() {
        assert_eq!(head(&[String::new()]), Verdict::Unknown);
    }

    fn classify_file(lines: &[String]) -> Verdict {
        let dir = TempDir::new("head");
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        TranscriptHead::classify_path(&path.to_string_lossy())
    }

    fn attachment(bytes: usize, fill: &str, lead: &str) -> String {
        format!(r#"{{"attachment":{{"content":"{lead}{}"}},"entrypoint":"cli","type":"attachment"}}"#, fill.repeat(bytes))
    }

    #[test]
    fn a_prompt_behind_attachments_larger_than_the_first_window_is_found() {
        let v = classify_file(&[
            attachment(4_000, "x", ""),
            attachment(48_000, "x", ""),
            attachment(20_000, "x", ""),
            record(json!({"entrypoint": "cli", "promptSource": "typed"}), "Write the rtools45 install script"),
        ]);
        assert_eq!(v, normal("Write the rtools45 install script"));
    }

    #[test]
    fn a_window_edge_inside_a_multibyte_character_does_not_hide_the_prompt() {
        let prompt = record(json!({"entrypoint": "cli", "promptSource": "typed"}), "Plan the trip");
        let before = prompt.len() + 1 + r#"{"attachment":{"content":""#.len();
        let pad = if (TranscriptHead::HEAD_WINDOW - before) % 2 == 0 { "x" } else { "" };
        let v = classify_file(&[prompt, attachment(40_000, "é", pad)]);
        assert_eq!(v, normal("Plan the trip"));
    }

    #[test]
    fn a_head_with_no_prompt_within_the_limit_stays_unknown() {
        let v = classify_file(&[
            attachment(TranscriptHead::HEAD_LIMIT + 1_000, "x", ""),
            record(json!({"entrypoint": "cli", "promptSource": "typed"}), "Too far in"),
        ]);
        assert_eq!(v, Verdict::Unknown);
    }

    #[test]
    fn cwd_is_the_last_occurrence_in_the_line() {
        let line = r#"{"attachment":{"git_state":{"cwd":"/tmp/nested"}},"cwd":"/Users/x/Projects/obsidian/SportsPredict Bot","type":"user"}"#;
        assert_eq!(TranscriptRecord::cwd_in_line(line.as_bytes()).as_deref(), Some("/Users/x/Projects/obsidian/SportsPredict Bot"));
    }

    #[test]
    fn cwd_with_an_escape_is_decoded() {
        let line = r#"{"cwd":"/Users/x/a \"quoted\" dir","type":"user"}"#;
        assert_eq!(TranscriptRecord::cwd_in_line(line.as_bytes()).as_deref(), Some(r#"/Users/x/a "quoted" dir"#));
    }

    #[test]
    fn line_without_cwd() {
        assert_eq!(TranscriptRecord::cwd_in_line(br#"{"type":"summary"}"#), None);
    }

    #[test]
    fn tally_counts_records_per_directory() {
        let chunk = "{\"cwd\":\"/p/a\",\"type\":\"user\"}\n{\"cwd\":\"/p/a\",\"type\":\"assistant\"}\n{\"cwd\":\"/p/b\",\"type\":\"user\"}\n{\"type\":\"summary\"}\n\n";
        let mut counts: HashMap<String, i64> = [("/p/b".to_string(), 1)].into();
        TranscriptRecord::tally_cwds(chunk.as_bytes(), &mut counts);
        assert_eq!(counts, [("/p/a".to_string(), 2), ("/p/b".to_string(), 2)].into());
    }

    #[test]
    fn human_turn_markers_match_the_phone_record() {
        let line = record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk", "turnOrigin": "human"}), "x");
        assert!(TranscriptRecord::has_human_turn_marker(line.as_bytes()));
        let one_shot = record(json!({"entrypoint": "sdk-cli", "promptSource": "sdk"}), "x");
        assert!(!TranscriptRecord::has_human_turn_marker(one_shot.as_bytes()));
    }
}
