//! The History scan (`SessionScan`): which transcripts are real sessions and
//! how each is labeled, over the Mac's `~/.claude/projects` and the iMac's
//! mirror; the decoding of Claude Code's project directory names; and the
//! inputs, prompt, schedule and failure text of a session title. Ported from
//! helpers/LoupeHUD/Services/SessionScan.swift.

use super::transcript::{find_bytes, parse_object, TranscriptHead, TranscriptRecord, Verdict};
use super::{char_count, list_visible, path_extension, prefix, trim_spaces, trim_ws};
use crate::procs::gate::SessionHost;
use crate::procs::last_path_component;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// One History row (`SessionInfo`).
#[derive(Clone, Debug, PartialEq)]
pub struct SessionInfo {
    /// The session UUID: the file name without ".jsonl".
    pub id: String,
    /// The decoded absolute path, on this Mac (`SessionHost::mac_path`).
    pub project_path: String,
    /// Its last component.
    pub project_name: String,
    /// The first user message, or the title.
    pub preview: String,
    /// The file's modification time (the iMac's own, for a mirrored one).
    pub timestamp: f64,
    /// The full path of the .jsonl file.
    pub file_path: String,
    /// The machine the session ran on.
    pub host: SessionHost,
}

impl SessionInfo {
    /// The worktree's name when the session lives under
    /// `<project>/.claude/worktrees/<name>/...`.
    pub fn worktree_name(&self) -> Option<String> {
        const MARK: &str = "/.claude/worktrees/";
        let i = self.project_path.find(MARK)?;
        let after = &self.project_path[i + MARK.len()..];
        let name = after.split('/').find(|s| !s.is_empty()).unwrap_or("");
        (!name.is_empty()).then(|| name.to_string())
    }

    pub fn relabeled(&self, preview: &str) -> SessionInfo {
        SessionInfo { preview: preview.to_string(), ..self.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadKind {
    Machine,
    Listed,
}

impl HeadKind {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Listed => "listed",
        }
    }

    pub fn from_raw(s: &str) -> Option<Self> {
        match s {
            "machine" => Some(Self::Machine),
            "listed" => Some(Self::Listed),
            _ => None,
        }
    }
}

/// A transcript's cached listing verdict, valid while its mtime and size are
/// unchanged (`CachedHead`).
#[derive(Clone, Debug, PartialEq)]
pub struct CachedHead {
    pub mtime: f64,
    pub size: i64,
    pub kind: HeadKind,
    pub label: Option<String>,
}

/// `SessionScan.Result`.
#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    pub sessions: Vec<SessionInfo>,
    pub changed_heads: HashMap<String, CachedHead>,
    pub removed_paths: Vec<String>,
}

/// `SessionScan`.
pub struct SessionScan;

impl SessionScan {
    /// List real sessions on every host in `roots`, newest first; a session
    /// on both hosts is listed once (`merge`).
    pub fn scan(
        roots: &[(SessionHost, String)],
        head_cache: &HashMap<String, CachedHead>,
        sidecar_titles: &HashMap<String, String>,
        live: &HashSet<String>,
        home: &str,
    ) -> ScanResult {
        let mut changed = HashMap::new();
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for (host, dir) in roots {
            found.extend(Self::scan_dir(dir, *host, head_cache, sidecar_titles, live, home, &mut changed, &mut seen));
        }
        let removed = head_cache.keys().filter(|k| !seen.contains(*k)).cloned().collect();
        ScanResult { sessions: Self::merge(found), changed_heads: changed, removed_paths: removed }
    }

    /// One row per session id (the later file wins, the Mac's on a tie),
    /// newest first. Swift sorts a dictionary's values, so rows with the same
    /// timestamp come in no fixed order there; here they are ordered by id,
    /// so a run repeats.
    pub fn merge(sessions: Vec<SessionInfo>) -> Vec<SessionInfo> {
        let mut by_id: HashMap<String, SessionInfo> = HashMap::new();
        for s in sessions {
            if let Some(kept) = by_id.get(&s.id) {
                let newer = s.timestamp > kept.timestamp;
                let tie_to_mac = s.timestamp == kept.timestamp && s.host == SessionHost::Mac;
                if !(newer || tie_to_mac) {
                    continue;
                }
            }
            by_id.insert(s.id.clone(), s);
        }
        let mut out: Vec<SessionInfo> = by_id.into_values().collect();
        out.sort_by(|a, b| b.timestamp.total_cmp(&a.timestamp).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// The sessions of one host's transcript directory.
    #[allow(clippy::too_many_arguments)]
    pub fn scan_dir(
        base_dir: &str,
        host: SessionHost,
        head_cache: &HashMap<String, CachedHead>,
        sidecar_titles: &HashMap<String, String>,
        live: &HashSet<String>,
        home: &str,
        changed: &mut HashMap<String, CachedHead>,
        seen: &mut HashSet<String>,
    ) -> Vec<SessionInfo> {
        // The outer listing (`contentsOfDirectory(atPath:)`) keeps hidden
        // names; the inner one skips them, as in Swift.
        let Ok(entries) = std::fs::read_dir(base_dir) else { return vec![] };
        let mut project_dirs: Vec<String> =
            entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        project_dirs.sort();
        let mut found = Vec::new();
        for dir in project_dirs {
            let dir_path = format!("{base_dir}/{dir}");
            let Some(files) = list_visible(Path::new(&dir_path)) else { continue };
            let mut decoded: Option<(String, String)> = None;
            for file in files.iter().filter(|f| path_extension(f) == "jsonl") {
                let file_path = format!("{dir_path}/{file}");
                let session_id = file[..file.len() - 6].to_string();
                // The URL resource values are the entry's own (no symlink is
                // followed); a directory has no file size and is skipped.
                let Ok(meta) = std::fs::symlink_metadata(&file_path) else { continue };
                if meta.is_dir() {
                    continue;
                }
                let Ok(modified) = meta.modified() else { continue };
                let size = meta.len() as i64;
                seen.insert(file_path.clone());
                let mtime = super::system_time_secs(modified);

                let verdict = match head_cache.get(&file_path) {
                    Some(c) if c.mtime == mtime && c.size == size => c.clone(),
                    _ => {
                        let v = Self::head_verdict(&file_path, mtime, size);
                        changed.insert(file_path.clone(), v.clone());
                        v
                    }
                };
                if verdict.kind == HeadKind::Machine {
                    continue;
                }
                let (project_path, project_name) = decoded
                    .get_or_insert_with(|| {
                        if host == SessionHost::IMac {
                            Self::imac_project_dir(&dir, &file_path, home)
                        } else {
                            Self::decode_project_dir(&dir, host, home)
                        }
                    })
                    .clone();

                let unused = SessionTitleSchedule::UNUSED_TITLE;
                let sidecar = sidecar_titles
                    .get(&session_id)
                    .filter(|t| !(trim_ws(t) == unused && !live.contains(&session_id)));
                let preview = if let Some(title) = sidecar {
                    Self::strip_project_prefix(title, &project_name)
                } else if let Some(label) = &verdict.label {
                    label.clone()
                } else if live.contains(&session_id) {
                    unused.to_string()
                } else {
                    continue;
                };
                found.push(SessionInfo {
                    id: session_id,
                    project_path,
                    project_name,
                    preview,
                    timestamp: mtime,
                    file_path,
                    host,
                });
            }
        }
        found
    }

    /// Session titles by session id, from
    /// `~/.claude/hud/session-titles/<id>.txt`, trimmed and cut to 100.
    pub fn load_sidecar_titles(home: &str) -> HashMap<String, String> {
        let dir = format!("{home}/.claude/hud/session-titles");
        let mut map = HashMap::new();
        let Ok(entries) = std::fs::read_dir(&dir) else { return map };
        for f in entries.filter_map(|e| e.ok()?.file_name().into_string().ok()) {
            let Some(sid) = f.strip_suffix(".txt") else { continue };
            let Ok(raw) = std::fs::read_to_string(format!("{dir}/{f}")) else { continue };
            let t = trim_ws(&raw);
            if !t.is_empty() {
                map.insert(sid.to_string(), prefix(t, 100));
            }
        }
        map
    }

    /// One session's title from its sidecar, prefix stripped; nil when none.
    pub fn sidecar_title(session_id: &str, project_name: &str, home: &str) -> Option<String> {
        let raw = std::fs::read_to_string(format!("{home}/.claude/hud/session-titles/{session_id}.txt")).ok()?;
        let t = trim_ws(&raw);
        (!t.is_empty()).then(|| Self::strip_project_prefix(&prefix(t, 100), project_name))
    }

    /// Strip a leading "<project>: " or "<project> — " from a sidecar title,
    /// unless that would leave fewer than 8 characters.
    pub fn strip_project_prefix(title: &str, project_name: &str) -> String {
        let n = char_count(project_name);
        if project_name.is_empty() || char_count(title) <= n || !swift_has_prefix(&title.to_lowercase(), &project_name.to_lowercase()) {
            return title.to_string();
        }
        // Swift drops `projectName.count` characters of the original title.
        let rest: Vec<&str> = title.graphemes(true).skip(n).collect();
        let is_sep = |g: &str| matches!(g, ":" | "—" | "–" | "-" | " ");
        match rest.first() {
            Some(g) if is_sep(g) => {}
            _ => return title.to_string(),
        }
        let stripped: Vec<&str> = rest.into_iter().skip_while(|g| is_sep(g)).collect();
        if stripped.len() < 8 {
            return title.to_string();
        }
        stripped[0].to_uppercase() + &stripped[1..].concat()
    }

    /// An iMac transcript's directory on this Mac: the directory its records
    /// name (`recorded_directory`) mapped onto this Mac, else the decoder.
    pub fn imac_project_dir(dir_name: &str, transcript: &str, home: &str) -> (String, String) {
        if let Some(cwd) = Self::recorded_directory(dir_name, transcript, 4 << 20) {
            let path = SessionHost::IMac.mac_path(&cwd, home);
            let name = last_path_component(&path);
            return (path, name);
        }
        Self::decode_project_dir(dir_name, SessionHost::IMac, home)
    }

    /// The first working directory a transcript records whose encoding is
    /// `dir_name`, read 256 KB at a time up to `limit`. Only lines ended by
    /// a newline are read, so a last line with no newline after it is never
    /// looked at (kept from Swift).
    pub fn recorded_directory(dir_name: &str, path: &str, limit: usize) -> Option<String> {
        let mut f = std::fs::File::open(path).ok()?;
        let mut carry: Vec<u8> = Vec::new();
        let mut read = 0usize;
        while read < limit {
            let chunk = read_chunk(&mut f, 256 << 10);
            if chunk.is_empty() {
                break;
            }
            read += chunk.len();
            carry.extend_from_slice(&chunk);
            let Some(last) = carry.iter().rposition(|b| *b == b'\n') else { continue };
            for line in carry[..last].split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                if let Some(cwd) = TranscriptRecord::cwd_in_line(line) {
                    if SessionHost::encode_dir_name(&cwd) == dir_name {
                        return Some(cwd);
                    }
                }
            }
            carry.drain(..=last);
        }
        None
    }

    /// Decode a directory name like `-Users-bbdaniels-GitHub-ClaudeHUD` back
    /// to a path, probing the disk greedily at each "-" (see the Swift doc).
    /// An iMac name under its `~/Projects` is decoded as the Mac's name for
    /// the same directory; any other iMac name keeps each "-" after the
    /// iMac's home literal.
    pub fn decode_project_dir(dir_name: &str, host: SessionHost, home: &str) -> (String, String) {
        if host == SessionHost::IMac {
            if let Some(mac_name) = host.mac_dir_name(dir_name, home) {
                return Self::decode_project_dir(&mac_name, SessionHost::Mac, home);
            }
            let imac_home = SessionHost::IMAC_HOME;
            let encoded_home = SessionHost::encode_dir_name(imac_home);
            let path = if dir_name == encoded_home {
                imac_home.to_string()
            } else if let Some(rest) = dir_name.strip_prefix(&(encoded_home.clone() + "-")) {
                format!("{imac_home}/{rest}")
            } else {
                "/".to_string() + &drop_first_char(dir_name).replace('-', "/")
            };
            let name = last_path_component(&path);
            return (path, name);
        }
        let home_encoded = SessionHost::encode_dir_name(home);
        let (base, remainder) = match dir_name.strip_prefix(&(home_encoded + "-")) {
            Some(rest) => (home.to_string(), rest.to_string()),
            None => (String::new(), drop_first_char(dir_name).to_string()),
        };
        let mut resolved = base;
        let mut component = String::new();
        for c in remainder.chars() {
            if c == '-' {
                if !component.is_empty() {
                    for variant in Self::component_variants(&component) {
                        let candidate = format!("{resolved}/{variant}");
                        if Path::new(&candidate).is_dir() {
                            resolved = candidate;
                            component.clear();
                            break;
                        }
                    }
                    if component.is_empty() {
                        continue;
                    }
                }
                component.push('-');
            } else {
                component.push(c);
            }
        }
        if !component.is_empty() {
            for variant in Self::component_variants(&component) {
                let candidate = format!("{resolved}/{variant}");
                if Path::new(&candidate).exists() {
                    return (candidate, variant);
                }
            }
        }
        let fallback = if component.is_empty() { resolved } else { format!("{resolved}/{component}") };
        let name = last_path_component(&fallback);
        (fallback, name)
    }

    /// Every way of reading each "-" of a component as "-", " ", "_" or
    /// "."; only the four uniform readings past four dashes.
    pub fn component_variants(component: &str) -> Vec<String> {
        if !component.contains('-') {
            return vec![component.to_string()];
        }
        let parts: Vec<&str> = component.split('-').collect();
        let dashes = parts.len() - 1;
        if dashes > 4 {
            return vec![
                component.to_string(),
                component.replace('-', " "),
                component.replace('-', "_"),
                component.replace('-', "."),
            ];
        }
        const SEPS: [&str; 4] = ["-", " ", "_", "."];
        let total = 4usize.pow(dashes as u32);
        (0..total)
            .map(|i| {
                let mut result = parts[0].to_string();
                let mut combo = i;
                for p in &parts[1..] {
                    result += SEPS[combo % 4];
                    result += p;
                    combo /= 4;
                }
                result
            })
            .collect()
    }

    /// A transcript's listing verdict: its head class resolved to a label.
    /// A magic launch is labeled with the person's first real prompt.
    pub fn head_verdict(path: &str, mtime: f64, size: i64) -> CachedHead {
        let (kind, label) = match TranscriptHead::classify_path(path) {
            Verdict::Machine => (HeadKind::Machine, None),
            Verdict::Unknown => (HeadKind::Listed, None),
            Verdict::Normal(p) => (HeadKind::Listed, Some(p)),
            Verdict::MagicLaunch(_) => (
                HeadKind::Listed,
                Self::conversation_opening(path, 1, false).0.first().map(|p| prefix(p, 100)),
            ),
        };
        CachedHead { mtime, size, kind, label }
    }

    /// The person's first `prompt_limit` real prompts and, when wanted, the
    /// first assistant text after the first one; streamed a megabyte at a
    /// time until enough is found.
    pub fn conversation_opening(path: &str, prompt_limit: usize, want_reply: bool) -> (Vec<String>, Option<String>) {
        let Ok(mut f) = std::fs::File::open(path) else { return (vec![], None) };
        let assistant_marker: &[u8] = br#""type":"assistant""#;
        let mut prompts: Vec<String> = Vec::new();
        let mut reply: Option<String> = None;
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let chunk = read_chunk(&mut f, 1_048_576);
            let at_eof = chunk.is_empty();
            pending.extend_from_slice(&chunk);
            let end = complete_end(&pending, at_eof);
            for line in pending[..end].split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                let is_prompt = prompts.len() < prompt_limit && TranscriptRecord::has_human_turn_marker(line);
                let is_reply = want_reply && reply.is_none() && !prompts.is_empty() && find_bytes(line, assistant_marker).is_some();
                if !(is_prompt || is_reply) {
                    continue;
                }
                let Some((role, trimmed)) = role_and_text(line) else { continue };
                if is_reply && role == "assistant" {
                    reply = Some(prefix(&trimmed, 400));
                } else if is_prompt && role == "user" {
                    if !Self::is_real_prompt(&trimmed) {
                        continue;
                    }
                    prompts.push(prefix(&trimmed, 300));
                }
                if prompts.len() >= prompt_limit && (!want_reply || reply.is_some()) {
                    return (prompts, reply);
                }
            }
            if at_eof {
                return (prompts, reply);
            }
            pending.drain(..end);
        }
    }

    /// A human turn's text that is a real prompt: not a magic-launch head, a
    /// pass-through, a local-command caveat, an interrupt sentinel or a
    /// compaction summary.
    pub fn is_real_prompt(text: &str) -> bool {
        !(TranscriptHead::magic_launch_project(text).is_some()
            || TranscriptHead::is_pass_through_prompt(text)
            || text.starts_with("Caveat: The messages below")
            || text.starts_with("[Request interrupted")
            || text.starts_with("This session is being continued from a previous conversation"))
    }

    /// What a session's title is written from, read from the whole
    /// transcript a megabyte at a time.
    pub fn title_context(path: &str) -> SessionTitleContext {
        let mut ctx = SessionTitleContext::default();
        let Ok(mut f) = std::fs::File::open(path) else { return ctx };
        let assistant_marker: &[u8] = br#""type":"assistant""#;
        let text_marker: &[u8] = br#""type":"text""#;
        let mut latest_assistant: Option<Vec<u8>> = None;
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let chunk = read_chunk(&mut f, 1_048_576);
            let at_eof = chunk.is_empty();
            pending.extend_from_slice(&chunk);
            let end = complete_end(&pending, at_eof);
            for line in pending[..end].split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
                if TranscriptRecord::has_human_turn_marker(line) {
                    let Some((role, t)) = role_and_text(line) else { continue };
                    if role != "user" {
                        continue;
                    }
                    if let Some(project) = TranscriptHead::magic_launch_project(&t) {
                        ctx.launched_project = Some(project);
                    } else if Self::is_real_prompt(&t) {
                        ctx.prompts.push(prefix(&t, 300));
                    }
                } else if find_bytes(line, assistant_marker).is_some() && find_bytes(line, text_marker).is_some() {
                    if ctx.opening.is_none() {
                        if let Some((role, t)) = role_and_text(line) {
                            if role == "assistant" {
                                ctx.opening = Some(prefix(&t, 400));
                            }
                        }
                    } else {
                        latest_assistant = Some(line.to_vec());
                    }
                }
            }
            if at_eof {
                break;
            }
            pending.drain(..end);
        }
        ctx.reply = match latest_assistant.as_deref().and_then(role_and_text) {
            Some((role, t)) if role == "assistant" => Some(prefix(&t, 400)),
            _ => ctx.opening.clone(),
        };
        ctx
    }
}

/// Swift's `hasPrefix`: canonical equivalence, whole characters. Both sides
/// are compared in NFC, and the match must end on a character boundary.
fn swift_has_prefix(s: &str, p: &str) -> bool {
    let s: String = s.nfc().collect();
    let p: String = p.nfc().collect();
    if !s.starts_with(&p) {
        return false;
    }
    p.is_empty() || s.len() == p.len() || s.grapheme_indices(true).any(|(i, _)| i == p.len())
}

fn drop_first_char(s: &str) -> &str {
    let mut it = s.chars();
    it.next();
    it.as_str()
}

/// `FileHandle.readData(ofLength:)` on a file: up to `n` bytes, fewer only
/// at the end.
fn read_chunk(f: &mut std::fs::File, n: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(n.min(1 << 20));
    let _ = f.take(n as u64).read_to_end(&mut buf);
    buf
}

/// The end of the complete lines of `pending`: all of it at the end of the
/// file, else just past its last newline (or nothing).
fn complete_end(pending: &[u8], at_eof: bool) -> usize {
    if at_eof {
        pending.len()
    } else {
        pending.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
    }
}

/// A line's role and its trimmed, non-empty text.
fn role_and_text(line: &[u8]) -> Option<(String, String)> {
    let json = parse_object(line)?;
    let role = TranscriptRecord::role(&json)?;
    let content = TranscriptRecord::message_content(&json)?;
    let t = trim_ws(&content);
    (!t.is_empty()).then(|| (role, t.to_string()))
}

/// The inputs of one session title (`SessionTitleContext`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionTitleContext {
    pub project: Option<String>,
    pub folder: Option<String>,
    /// The project the session's latest `/project` named.
    pub launched_project: Option<String>,
    /// Every real prompt, oldest first.
    pub prompts: Vec<String>,
    /// The start of the assistant's first message.
    pub opening: Option<String>,
    /// The start of the assistant's latest message.
    pub reply: Option<String>,
}

impl SessionTitleContext {
    pub fn has_content(&self) -> bool {
        !self.prompts.is_empty() || self.launched_project.is_some() || self.opening.is_some()
    }
}

/// The one Haiku call that titles a session (`SessionTitlePrompt`).
pub struct SessionTitlePrompt;

impl SessionTitlePrompt {
    pub const SYSTEM: &'static str = "You name chat sessions for a list their owner scans. Reply with one title and \
nothing else: 3 to 8 words, sentence case, no quotes, no trailing period, \
ordinary words separated by spaces. Name the concrete task the session is on now, \
and say what the work is for, the way the owner would tell a friend who does not \
program: \"Keeping session names up to date\", not \"Haiku title cadence refactor\". \
Never name a tool, model, program, file, function or command. When a project is \
given, the session belongs to it: name only that project or its own subject, \
never a project, place or study the input does not mention.";

    /// Every prompt when there are few; else the first 2, 3 evenly spaced
    /// between, and the last 7, oldest first.
    pub fn sample(prompts: &[String]) -> Vec<String> {
        Self::sample_with(prompts, 2, 3, 7)
    }

    pub fn sample_with(prompts: &[String], first: usize, middle: usize, last: usize) -> Vec<String> {
        let n = prompts.len();
        if n <= first + middle + last {
            return prompts.to_vec();
        }
        let mut idx: Vec<usize> = (0..first).collect();
        let (lo, hi) = (first, n - last);
        for k in 1..=middle {
            idx.push(lo + (hi - lo) * k / (middle + 1));
        }
        idx.extend(hi..n);
        let mut seen = HashSet::new();
        idx.into_iter().filter(|i| seen.insert(*i)).map(|i| prompts[i].clone()).collect()
    }

    pub fn message(c: &SessionTitleContext) -> String {
        let mut m = String::new();
        if let Some(project) = c.project.as_ref().or(c.launched_project.as_ref()) {
            m += &format!("Project: {project}\n");
        }
        if let Some(folder) = c.folder.as_ref().filter(|f| !f.is_empty()) {
            m += &format!("Folder: {folder}\n");
        }
        if let Some(opening) = &c.opening {
            m += &format!("\nStart of the assistant's first message:\n{opening}\n");
        }
        let picked = Self::sample(&c.prompts);
        let label = if picked.is_empty() {
            "The person has typed no message yet beyond opening the project.".to_string()
        } else if picked.len() < c.prompts.len() {
            format!("The person's messages, sampled across the session ({} in all), oldest first:", c.prompts.len())
        } else {
            "The person's messages, oldest first:".to_string()
        };
        m += &format!("\n{label}");
        for (i, p) in picked.iter().enumerate() {
            m += &format!("\n{}. {p}", i + 1);
        }
        if let Some(reply) = &c.reply {
            if Some(reply) != c.opening.as_ref() {
                m += &format!("\n\nStart of the assistant's latest message:\n{reply}");
            }
        }
        m += "\n\nWrite the title for what the session is working on now.";
        m
    }

    pub fn arguments(c: &SessionTitleContext) -> Vec<String> {
        [
            "-p", "--model", "haiku", "--setting-sources", "", "--system-prompt", Self::SYSTEM,
            "--strict-mcp-config", "--tools", "", "--no-session-persistence",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain(std::iter::once(Self::message(c)))
        .collect()
    }
}

/// When `SessionTitler` writes a session's title (`SessionTitleSchedule`).
/// Dates are seconds since 1970; `titled_at` is the sidecar's mtime.
pub struct SessionTitleSchedule;

impl SessionTitleSchedule {
    pub const REFRESH_EVERY: f64 = 60.0;
    pub const UNUSED_TITLE: &'static str = "Opened, nothing asked yet";
    pub const RETRY_AFTER: f64 = 15.0 * 60.0;

    pub fn unused_due(titled_at: Option<f64>, has_content: bool) -> bool {
        titled_at.is_none() && !has_content
    }

    pub fn due(titled_at: Option<f64>, has_content: bool, transcript_modified: f64, now: f64) -> bool {
        if !has_content {
            return false;
        }
        let Some(titled_at) = titled_at else { return true };
        now - titled_at >= Self::REFRESH_EVERY && transcript_modified > titled_at
    }

    pub fn retry_due(failed_at: Option<f64>, now: f64) -> bool {
        match failed_at {
            None => true,
            Some(f) => now - f >= Self::RETRY_AFTER,
        }
    }
}

/// What a failed title call said, on one line (`SessionTitleFailure`).
pub struct SessionTitleFailure;

impl SessionTitleFailure {
    pub const KEEP: usize = 300;

    pub fn describe(status: Option<i32>, stdout: &str, stderr: &str, launch_error: Option<&str>) -> String {
        if let Some(e) = launch_error {
            return format!("did not start: {e}");
        }
        let status = status.map_or("?".to_string(), |s| s.to_string());
        format!("exit {status}; stdout: {}; stderr: {}", Self::clip(stdout), Self::clip(stderr))
    }

    /// Lines (Swift's `Character.isNewline`) trimmed of spaces, the empty
    /// ones dropped, joined with a space, cut to `KEEP` characters.
    fn clip(s: &str) -> String {
        let is_newline = |c: char| matches!(c, '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
        let one: Vec<&str> = s.split(is_newline).map(trim_spaces).filter(|l| !l.is_empty()).collect();
        let one = one.join(" ");
        if one.is_empty() { "(empty)".into() } else { prefix(&one, Self::KEEP) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::{foundation_json, set_mtime, TempDir};
    use serde_json::{json, Value};

    fn write_transcript(path: &str, prompt: &str, modified: f64) {
        let j = json!({"type": "user", "entrypoint": "cli", "message": {"role": "user", "content": prompt}});
        let p = Path::new(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, foundation_json(&j) + "\n").unwrap();
        set_mtime(p, modified);
    }

    fn roots(home: &str) -> Vec<(SessionHost, String)> {
        SessionHost::ALL.iter().map(|h| (*h, h.projects_dir(home))).collect()
    }

    fn scan(home: &str) -> ScanResult {
        SessionScan::scan(&roots(home), &HashMap::new(), &HashMap::new(), &HashSet::new(), home)
    }

    fn previews(r: &ScanResult) -> Vec<String> {
        r.sessions.iter().map(|s| s.preview.clone()).collect()
    }

    #[test]
    fn a_running_session_never_used_is_listed_under_the_unused_title_until_it_ends() {
        let t = TempDir::new("scan");
        let home = t.str();
        let dir = SessionHost::IMac.projects_dir(&home) + "/-home-bbdaniels-Projects";
        std::fs::create_dir_all(&dir).unwrap();
        let records = [
            r#"{"type":"mode","mode":"normal","sessionId":"u1"}"#,
            r#"{"type":"permission-mode","permissionMode":"bypassPermissions","sessionId":"u1"}"#,
        ];
        std::fs::write(format!("{dir}/u1.jsonl"), records.join("\n") + "\n").unwrap();
        let roots = roots(&home);
        let unused = SessionTitleSchedule::UNUSED_TITLE;
        let live: HashSet<String> = ["u1".to_string()].into();
        let titled: HashMap<String, String> = [("u1".to_string(), unused.to_string())].into();
        let none = HashMap::new();
        let no_titles: HashMap<String, String> = HashMap::new();

        let running = SessionScan::scan(&roots, &none, &no_titles, &live, &home);
        assert_eq!(previews(&running), [unused]);
        let named = SessionScan::scan(&roots, &none, &titled, &live, &home);
        assert_eq!(previews(&named), [unused]);
        assert!(SessionScan::scan(&roots, &none, &no_titles, &HashSet::new(), &home).sessions.is_empty());
        assert!(
            SessionScan::scan(&roots, &none, &titled, &HashSet::new(), &home).sessions.is_empty(),
            "an ended shell drops out of History although its title was written"
        );
    }

    #[test]
    fn an_imac_transcript_is_listed_as_the_imacs_under_the_macs_checkout() {
        let t = TempDir::new("scan");
        let home = t.str();
        std::fs::create_dir_all(format!("{home}/Projects/heat-tv")).unwrap();
        let mirror = SessionHost::IMac.projects_dir(&home);
        let mac_dir = SessionHost::Mac.projects_dir(&home) + "/" + &SessionHost::encode_dir_name(&format!("{home}/Projects/heat-tv"));
        write_transcript(&format!("{mirror}/-home-bbdaniels-Projects-heat-tv/i1.jsonl"), "Fix the schedule page", 2_000.0);
        write_transcript(&format!("{mirror}/-home-bbdaniels/i2.jsonl"), "Check the disk", 1_000.0);
        write_transcript(&format!("{mac_dir}/m1.jsonl"), "Draft the readme", 3_000.0);

        let result = scan(&home);
        let ids: Vec<&str> = result.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["m1", "i1", "i2"], "both hosts, one list, newest first");
        let by_id: HashMap<&str, &SessionInfo> = result.sessions.iter().map(|s| (s.id.as_str(), s)).collect();
        assert_eq!(by_id["m1"].host, SessionHost::Mac);
        assert_eq!(by_id["i1"].host, SessionHost::IMac);
        assert_eq!(by_id["i1"].project_path, format!("{home}/Projects/heat-tv"));
        assert_eq!(by_id["i1"].project_name, "heat-tv");
        assert_eq!(by_id["i1"].preview, "Fix the schedule page");
        assert_eq!(by_id["m1"].project_path, format!("{home}/Projects/heat-tv"));
        assert_eq!(by_id["i2"].project_path, "/home/bbdaniels", "outside ~/Projects the path stays the iMac's");
        assert_eq!(result.changed_heads.len(), 3, "mirror transcripts share the one head cache");
    }

    #[test]
    fn a_session_on_both_hosts_is_listed_once_from_the_later_file() {
        let t = TempDir::new("scan");
        let home = t.str();
        std::fs::create_dir_all(format!("{home}/Projects/a")).unwrap();
        let mirror = SessionHost::IMac.projects_dir(&home) + "/-home-bbdaniels-Projects-a";
        let mac_dir = SessionHost::Mac.projects_dir(&home) + "/" + &SessionHost::encode_dir_name(&format!("{home}/Projects/a"));
        write_transcript(&format!("{mirror}/s.jsonl"), "Later on the iMac", 5_000.0);
        write_transcript(&format!("{mac_dir}/s.jsonl"), "Earlier on the Mac", 4_000.0);
        let sessions = scan(&home).sessions;
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].host, SessionHost::IMac);
        assert_eq!(sessions[0].preview, "Later on the iMac");
    }

    #[test]
    fn on_a_tie_the_macs_copy_is_kept() {
        let row = |preview: &str, path: &str, host| SessionInfo {
            id: "s".into(),
            project_path: "/p".into(),
            project_name: "p".into(),
            preview: preview.into(),
            timestamp: 10.0,
            file_path: path.into(),
            host,
        };
        let i = row("i", "/i", SessionHost::IMac);
        let m = row("m", "/m", SessionHost::Mac);
        let hosts = |v: Vec<SessionInfo>| v.into_iter().map(|s| s.host).collect::<Vec<_>>();
        assert_eq!(hosts(SessionScan::merge(vec![i.clone(), m.clone()])), [SessionHost::Mac]);
        assert_eq!(hosts(SessionScan::merge(vec![m, i])), [SessionHost::Mac]);
    }

    #[test]
    fn an_imac_directory_decodes_to_the_macs_checkout() {
        let t = TempDir::new("scan");
        let home = t.str();
        std::fs::create_dir_all(format!("{home}/Projects/heat-tv")).unwrap();
        let decoded = SessionScan::decode_project_dir("-home-bbdaniels-Projects-heat-tv", SessionHost::IMac, &home);
        assert_eq!(decoded.0, format!("{home}/Projects/heat-tv"));
        assert_eq!(SessionScan::decode_project_dir("-home-bbdaniels", SessionHost::IMac, &home).0, "/home/bbdaniels");
    }

    /// The Swift test's `IMacLauncher.route` assertion came with slice S4.
    #[test]
    fn an_imac_only_worktree_takes_its_path_from_the_transcript() {
        let t = TempDir::new("scan");
        let home = t.str();
        std::fs::create_dir_all(format!("{home}/Projects/nemesis-tv")).unwrap();
        let dir = SessionHost::IMac.projects_dir(&home) + "/-home-bbdaniels-Projects-nemesis-tv--claude-worktrees-visual-pass";
        std::fs::create_dir_all(&dir).unwrap();
        let line = |cwd: &str, text: &str| {
            foundation_json(&json!({"type": "user", "entrypoint": "cli", "message": {"role": "user", "content": text}, "cwd": cwd})) + "\n"
        };
        let mut data = line("/home/bbdaniels/Projects/nemesis-tv", "Polish the grid");
        let filler = line("/home/bbdaniels/Projects/nemesis-tv", &"x".repeat(1000));
        for _ in 0..400 {
            data += &filler;
        }
        data += &line("/home/bbdaniels/Projects/nemesis-tv/.claude/worktrees/visual-pass", "Now in the worktree");
        std::fs::write(format!("{dir}/w.jsonl"), data).unwrap();
        let r = scan(&home);
        let s = r.sessions.first().expect("a session");
        assert_eq!(s.project_path, format!("{home}/Projects/nemesis-tv/.claude/worktrees/visual-pass"));
        assert_eq!(s.worktree_name().as_deref(), Some("visual-pass"));
        assert_eq!(
            crate::terminal::imac_launcher::route(SessionHost::IMac, &s.project_path, false, &home),
            crate::terminal::imac_launcher::Route::IMacOnly("nemesis-tv/.claude/worktrees/visual-pass".into())
        );
    }

    #[test]
    fn a_recorded_directory_that_is_not_the_start_directory_is_not_taken() {
        let t = TempDir::new("scan");
        let home = t.str();
        std::fs::create_dir_all(format!("{home}/Projects/a")).unwrap();
        let dir = SessionHost::IMac.projects_dir(&home) + "/-home-bbdaniels-Projects-a";
        std::fs::create_dir_all(&dir).unwrap();
        let j = json!({"type": "user", "entrypoint": "cli", "message": {"role": "user", "content": "Something"}, "cwd": "/home/bbdaniels/Projects/b"});
        std::fs::write(format!("{dir}/x.jsonl"), foundation_json(&j)).unwrap();
        assert_eq!(
            SessionScan::imac_project_dir("-home-bbdaniels-Projects-a", &format!("{dir}/x.jsonl"), &home).0,
            format!("{home}/Projects/a"),
            "a directory the folder is not named after falls back to the decoder"
        );
    }

    fn turn(role: &str, text: &str, ts: &str) -> Value {
        let content = if role == "assistant" { json!([{"type": "text", "text": text}]) } else { json!(text) };
        let mut j = json!({"type": role, "timestamp": ts, "message": {"role": role, "content": content}});
        if role == "user" {
            j["promptSource"] = json!("typed");
        }
        j
    }

    fn write_records(t: &TempDir, recs: &[Value]) -> String {
        let data: String = recs.iter().map(|r| foundation_json(r) + "\n").collect();
        let path = t.path().join("t.jsonl");
        std::fs::write(&path, data).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn the_title_context_reads_the_whole_session_and_its_project() {
        let mut recs = vec![
            turn("user", "<command-message>project</command-message>\n<command-name>/project</command-name>\n<command-args>PPOL 5013 Thesis Workshop :: /Users/bbdaniels/Projects/obsidian/PPOL 5013 Thesis Workshop</command-args>", "2026-10-27T18:33:12Z"),
            turn("assistant", "Status: thesis workshop, submissions due", "2026-10-27T18:33:40Z"),
        ];
        for k in 1..=7 {
            recs.push(turn("user", &format!("prompt {k}"), &format!("2026-10-27T19:0{k}:00Z")));
            recs.push(turn("assistant", &format!("reply {k}"), &format!("2026-10-27T19:0{k}:30Z")));
        }
        recs.push(turn("user", "[Request interrupted by user]", "2026-10-27T19:09:00Z"));
        let t = TempDir::new("title");
        let c = SessionScan::title_context(&write_records(&t, &recs));
        assert_eq!(c.launched_project.as_deref(), Some("PPOL 5013 Thesis Workshop"));
        assert_eq!(c.prompts, (1..=7).map(|k| format!("prompt {k}")).collect::<Vec<_>>());
        assert_eq!(c.opening.as_deref(), Some("Status: thesis workshop, submissions due"));
        assert_eq!(c.reply.as_deref(), Some("reply 7"));
    }

    #[test]
    fn a_long_transcript_is_read_whole_and_skips_compaction_summaries() {
        let mut recs = vec![
            turn("user", "first prompt", "2026-11-03T10:00:00Z"),
            turn("assistant", "opening status", "2026-11-03T10:00:10Z"),
        ];
        let filler = "x".repeat(1000);
        for k in 0..3000 {
            recs.push(turn("assistant", &format!("{filler} {k}"), "2026-11-03T10:01:00Z"));
        }
        recs.push(turn("user", "middle prompt", "2026-11-03T10:30:00Z"));
        recs.push(turn("user", "This session is being continued from a previous conversation that ran out of context.", "2026-11-03T10:31:00Z"));
        for k in 0..3000 {
            recs.push(turn("assistant", &format!("{filler} {k}"), "2026-11-03T10:32:00Z"));
        }
        recs.push(turn("user", "last prompt", "2026-11-03T11:00:00Z"));
        recs.push(turn("assistant", "latest reply", "2026-11-03T11:00:10Z"));
        let t = TempDir::new("title");
        let c = SessionScan::title_context(&write_records(&t, &recs));
        assert_eq!(c.prompts, ["first prompt", "middle prompt", "last prompt"]);
        assert_eq!(c.opening.as_deref(), Some("opening status"));
        assert_eq!(c.reply.as_deref(), Some("latest reply"));
    }

    #[test]
    fn prompts_are_sampled_across_the_whole_session() {
        let few: Vec<String> = (1..=12).map(|k| format!("p{k}")).collect();
        assert_eq!(SessionTitlePrompt::sample(&few), few);
        let many: Vec<String> = (1..=40).map(|k| format!("p{k}")).collect();
        let picked = SessionTitlePrompt::sample(&many);
        assert_eq!(picked.len(), 12);
        assert_eq!(picked[..2], ["p1", "p2"]);
        assert_eq!(picked[5..], (34..=40).map(|k| format!("p{k}")).collect::<Vec<_>>()[..]);
        assert!(picked[2..=4].iter().all(|p| {
            let i = many.iter().position(|m| m == p).unwrap();
            (2..33).contains(&i)
        }));
    }

    #[test]
    fn the_title_message_names_the_sessions_project_and_folder() {
        let mut c = SessionTitleContext {
            project: Some("PPOL 5013 Thesis Workshop".into()),
            folder: Some("/Users/bbdaniels/Documents/Teaching/PPOL-5013-Thesis-Workshop".into()),
            launched_project: Some("Something Else".into()),
            prompts: vec!["are they good".into(), "check ai".into()],
            opening: Some("Status report".into()),
            reply: Some("Filled in".into()),
        };
        let m = SessionTitlePrompt::message(&c);
        assert!(m.starts_with("Project: PPOL 5013 Thesis Workshop\nFolder: /Users/bbdaniels/Documents/Teaching/PPOL-5013-Thesis-Workshop\n"));
        assert!(!m.contains("Something Else"));
        assert!(m.contains("1. are they good\n2. check ai"));
        assert!(m.contains("first message:\nStatus report"));
        assert!(m.contains("latest message:\nFilled in"));
        c.project = None;
        assert!(SessionTitlePrompt::message(&c).starts_with("Project: Something Else\n"));
    }

    #[test]
    fn the_title_call_is_isolated() {
        let c = SessionTitleContext { prompts: vec!["x".into()], ..Default::default() };
        let args = SessionTitlePrompt::arguments(&c);
        let at = |s: &str| args.iter().position(|a| a == s).unwrap();
        assert_eq!(args[at("--setting-sources") + 1], "");
        assert_eq!(args[at("--system-prompt") + 1], SessionTitlePrompt::SYSTEM);
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
        assert_eq!(args[at("--tools") + 1], "");
        assert!(!args.iter().any(|a| a == "--bare"));
        assert_eq!(args.last().unwrap(), &SessionTitlePrompt::message(&c));
    }

    #[test]
    fn a_title_is_rewritten_after_any_new_activity_at_most_once_a_minute() {
        let now = 1_000_000.0;
        let due = SessionTitleSchedule::due;
        assert!(due(None, true, now, now));
        assert!(!due(None, false, now - 3600.0, now));
        let titled = now - 120.0;
        assert!(due(Some(titled), true, now - 10.0, now));
        assert!(!due(Some(titled), true, titled - 1.0, now));
        let recent = now - 30.0;
        assert!(!due(Some(recent), true, now, now));
    }

    #[test]
    fn an_unused_session_is_named_at_once_without_a_call() {
        let unused = SessionTitleSchedule::unused_due;
        assert!(unused(None, false));
        assert!(!unused(None, true));
        assert!(!unused(Some(crate::procs::now()), false));
        assert!(!SessionTitleSchedule::UNUSED_TITLE.is_empty());
    }

    #[test]
    fn a_session_has_content_from_a_project_open_a_prompt_or_a_reply() {
        assert!(!SessionTitleContext::default().has_content());
        let launched = SessionTitleContext { launched_project: Some("ClaudeHUD".into()), ..Default::default() };
        assert!(launched.has_content());
        assert!(SessionTitleContext { prompts: vec!["x".into()], ..Default::default() }.has_content());
        assert!(SessionTitleContext { opening: Some("Reading the vault".into()), ..Default::default() }.has_content());
        let m = SessionTitlePrompt::message(&launched);
        assert!(m.contains("Project: ClaudeHUD"));
        assert!(m.contains("no message yet"));
    }

    #[test]
    fn a_failed_session_is_retried_after_the_backoff_not_only_at_the_next_launch() {
        let now = 1_000_000.0;
        let retry = SessionTitleSchedule::retry_due;
        assert!(retry(None, now));
        assert!(!retry(Some(now - 60.0), now));
        assert!(!retry(Some(now - SessionTitleSchedule::RETRY_AFTER + 1.0), now));
        assert!(retry(Some(now - SessionTitleSchedule::RETRY_AFTER), now));
    }

    #[test]
    fn a_failed_call_is_described_by_its_exit_and_both_outputs_on_one_line() {
        let d = SessionTitleFailure::describe(Some(1), "Claude AI usage limit reached\n", "Error: something\nsecond line\n", None);
        assert_eq!(d, "exit 1; stdout: Claude AI usage limit reached; stderr: Error: something second line");
        assert_eq!(SessionTitleFailure::describe(Some(0), "", "", None), "exit 0; stdout: (empty); stderr: (empty)");
        let long = "x".repeat(1000);
        assert!(char_count(&SessionTitleFailure::describe(Some(2), &long, &long, None)) <= 2 * 300 + 40);
        assert_eq!(SessionTitleFailure::describe(None, "", "", Some("no such file")), "did not start: no such file");
    }

    // Extra cases, beyond the Swift tests.

    #[test]
    fn a_title_that_starts_with_its_project_loses_the_prefix_unless_a_stub_is_left() {
        assert_eq!(SessionScan::strip_project_prefix("ClaudeHUD: fix the history list", "ClaudeHUD"), "Fix the history list");
        assert_eq!(SessionScan::strip_project_prefix("claudehud — fix the history list", "ClaudeHUD"), "Fix the history list");
        assert_eq!(SessionScan::strip_project_prefix("ClaudeHUD: fix it", "ClaudeHUD"), "ClaudeHUD: fix it");
        assert_eq!(SessionScan::strip_project_prefix("ClaudeHUDX fix the list", "ClaudeHUD"), "ClaudeHUDX fix the list");
    }

    #[test]
    fn component_variants_try_every_separator_at_up_to_four_dashes() {
        assert_eq!(SessionScan::component_variants("a"), ["a"]);
        assert_eq!(SessionScan::component_variants("a-b"), ["a-b", "a b", "a_b", "a.b"]);
        assert_eq!(SessionScan::component_variants("a-b-c").len(), 16);
        assert_eq!(SessionScan::component_variants("a-b-c-d-e-f"), ["a-b-c-d-e-f", "a b c d e f", "a_b_c_d_e_f", "a.b.c.d.e.f"]);
    }
}
