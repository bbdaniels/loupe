//! The History list's work behind the panel: the conversation text of a
//! transcript (`TranscriptText`), the session titler (`SessionTitler`), the
//! persistent head cache and full-text index (`TranscriptIndex`), and the
//! refresh's own decisions (the mirror's rescan, the working directory
//! tallies' generation, deleting a session, the relative date strings).
//! Ported from helpers/LoupeHUD/Services/SessionHistoryService.swift.
//!
//! The refresh that composes these pieces (`SessionHistoryService`'s
//! coalesced rescan, its mirror trigger, its timer and its published
//! state) is [`super::refresh`].

use super::scan::{CachedHead, HeadKind, SessionInfo, SessionScan, SessionTitleContext, SessionTitleFailure,
                  SessionTitlePrompt, SessionTitleSchedule};
use super::transcript::{find_bytes, parse_object, TranscriptRecord};
use super::{char_count, prefix, trim_spaces, trim_ws};
use crate::procs::gate::SessionHost;
use crate::procs::{json_int, swift_string_cmp};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

// MARK: - Transcript text

/// THE extraction of a transcript's conversation text: user and assistant
/// text only; tool payloads, thinking, attachments and base64 blobs are
/// skipped.
pub struct TranscriptText;

impl TranscriptText {
    const TEXT_BLOCK_MARKER: &'static [u8] = b"\"type\":\"text\"";
    const STRING_CONTENT_MARKER: &'static [u8] = b"\"content\":\"";

    /// Visits each user or assistant text message in `data`'s lines (empty
    /// lines skipped). A line naming neither marker is skipped before it is
    /// parsed.
    pub fn for_each_message(data: &[u8], mut body: impl FnMut(&str, &str)) {
        for line in data.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            if find_bytes(line, Self::TEXT_BLOCK_MARKER).is_none()
                && find_bytes(line, Self::STRING_CONTENT_MARKER).is_none()
            {
                continue;
            }
            let Some(json) = parse_object(line) else { continue };
            let Some(role) = TranscriptRecord::role(&json) else { continue };
            if role != "user" && role != "assistant" {
                continue;
            }
            let Some(content) = TranscriptRecord::message_content(&json) else { continue };
            let text = trim_ws(&content);
            if text.is_empty() {
                continue;
            }
            body(&role, text);
        }
    }
}

// MARK: - Session titler

/// One session the titler may title (`SessionTitler.Candidate`).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub path: String,
    pub modified: f64,
    pub project: Option<String>,
    pub folder: String,
}

/// The folder a candidate is titled under: the directory most of its
/// records ran in (a phone session starts in ~/Projects), else the one it
/// started in. Swift takes `max` over a dictionary, so between equal counts
/// the one it picks is the dictionary's order, which is not defined; here
/// ties go to the first key in Swift's string order, so the answer is the
/// same on every run.
pub fn title_folder(counts: Option<&HashMap<String, i64>>, project_path: &str) -> String {
    let Some(counts) = counts else { return project_path.to_string() };
    let mut keys: Vec<&String> = counts.keys().collect();
    keys.sort_by(|a, b| swift_string_cmp(a, b));
    let mut best: Option<(&String, i64)> = None;
    for k in keys {
        let v = counts[k];
        if best.map_or(true, |(_, b)| b < v) {
            best = Some((k, v));
        }
    }
    best.map_or(project_path.to_string(), |(k, _)| k.clone())
}

/// The candidates of one titling pass, from the listed sessions, each
/// session's filed project and the index's working directory tallies.
pub fn title_candidates(sessions: &[SessionInfo], filed: &HashMap<String, String>,
                        cwd_counts: &HashMap<String, HashMap<String, i64>>) -> Vec<Candidate> {
    sessions
        .iter()
        .map(|s| Candidate {
            id: s.id.clone(),
            path: s.file_path.clone(),
            modified: s.timestamp,
            project: filed.get(&s.id).cloned(),
            folder: title_folder(cwd_counts.get(&s.id), &s.project_path),
        })
        .collect()
}

/// The title call. The real one is [`ClaudeTitleGenerator`].
pub trait TitleGenerator: Send + Sync {
    /// Whether a call can be made at all (Swift: the claude binary is
    /// executable); a pass does nothing otherwise.
    fn available(&self) -> bool;
    /// One title, or what the failed call said.
    fn generate(&self, context: &SessionTitleContext) -> Result<String, String>;
}

/// `SessionTitler`: titles the sessions whose title is due, newest first,
/// one call at a time with a pause between them and at most `PER_PASS`
/// calls; a failure ends the pass and its session waits
/// `SessionTitleSchedule::RETRY_AFTER`.
pub struct SessionTitler {
    pub titles_dir: String,
    pub generator: Box<dyn TitleGenerator>,
    /// Swift sleeps one second after each title.
    pub pause: Duration,
    failed_at: HashMap<String, f64>,
}

impl SessionTitler {
    pub const PER_PASS: usize = 25;

    pub fn titles_dir(home: &str) -> String {
        format!("{home}/.claude/hud/session-titles")
    }

    pub fn new(home: &str, generator: Box<dyn TitleGenerator>) -> Self {
        SessionTitler { titles_dir: Self::titles_dir(home), generator, pause: Duration::from_secs(1),
                        failed_at: HashMap::new() }
    }

    /// One pass. `now` is read once, at the start, as in Swift; the failure
    /// time is read at the failure (`clock`). Returns the number of calls.
    pub fn refresh_titles(&mut self, candidates: &[Candidate], clock: &dyn Fn() -> f64,
                          on_title: &mut dyn FnMut(&str, &str)) -> usize {
        if !self.generator.available() {
            return 0;
        }
        let now = clock();
        let mut calls = 0;
        let mut sorted: Vec<&Candidate> = candidates.iter().collect();
        // Swift's `sorted(by: >)` is not stable either; equal times keep no
        // promised order there. A stable sort keeps the input order here.
        sorted.sort_by(|a, b| b.modified.partial_cmp(&a.modified).unwrap_or(std::cmp::Ordering::Equal));
        for c in sorted {
            if !SessionTitleSchedule::retry_due(self.failed_at.get(&c.id).copied(), now) {
                continue;
            }
            if calls >= Self::PER_PASS {
                break;
            }
            let sidecar = format!("{}/{}.txt", self.titles_dir, c.id);
            let written_at = super::mtime(Path::new(&sidecar));
            // Cheap first: a transcript untouched since its title has no new prompt.
            if let Some(w) = written_at {
                if c.modified <= w {
                    continue;
                }
            }
            let unused = written_at.is_some()
                && std::fs::read_to_string(&sidecar).ok().as_deref().map(trim_ws)
                    == Some(SessionTitleSchedule::UNUSED_TITLE);
            let titled_at = if unused { None } else { written_at };
            if let Some(t) = titled_at {
                if now - t < SessionTitleSchedule::REFRESH_EVERY {
                    continue;
                }
            }
            let mut context = SessionScan::title_context(&c.path);
            if SessionTitleSchedule::unused_due(titled_at, context.has_content()) {
                if !unused {
                    write_sidecar(&self.titles_dir, &c.id, SessionTitleSchedule::UNUSED_TITLE);
                    on_title(&c.id, SessionTitleSchedule::UNUSED_TITLE);
                }
                continue;
            }
            if !SessionTitleSchedule::due(titled_at, context.has_content(), c.modified, now) {
                continue;
            }
            context.project = c.project.clone();
            context.folder = Some(c.folder.clone());

            calls += 1;
            match self.generator.generate(&context) {
                Ok(title) => {
                    self.failed_at.remove(&c.id);
                    write_sidecar(&self.titles_dir, &c.id, &title);
                    on_title(&c.id, &title);
                    if !self.pause.is_zero() {
                        std::thread::sleep(self.pause);
                    }
                }
                Err(why) => {
                    crate::log::error("SessionHistory", &format!("session title: generation failed for {}: {why}", c.id));
                    self.failed_at.insert(c.id.clone(), clock());
                    break; // the cause is usually shared: the next pass tries again
                }
            }
        }
        if calls > 0 {
            crate::log::info("SessionHistory", &format!("session titles: {calls} generated"));
        }
        calls
    }
}

/// The titler's answer, read: its first non-empty line (trimmed of
/// spaces), trimmed of quotes, backticks, asterisks, hashes, underscores,
/// spaces and dots; nil when that is empty or longer than 120 characters,
/// else its first 90.
pub fn sanitize_title(raw: &str) -> Option<String> {
    let is_newline = |c: char| matches!(c, '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let line = raw.split(is_newline).map(trim_spaces).find(|l| !l.is_empty())?;
    let t = line.trim_matches(|c: char| "\"'`*#_ .".contains(c));
    if t.is_empty() || char_count(t) > 120 {
        return None;
    }
    Some(prefix(t, 90))
}

/// Writes `title` and a newline to `<dir>/<id>.txt` through `.tmp.<id>`.
/// Swift replaces the item and, if the temporary file is still there (the
/// replace failed, as it does when there is no title yet), moves it.
pub fn write_sidecar(dir: &str, id: &str, title: &str) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = format!("{dir}/.tmp.{id}");
    if std::fs::write(&tmp, format!("{title}\n")).is_err() {
        return;
    }
    let _ = std::fs::rename(&tmp, format!("{dir}/{id}.txt"));
}

/// The real title call: `~/.local/bin/claude` with
/// `SessionTitlePrompt::arguments`, in the temporary directory, without
/// CLAUDECODE in its environment, stopped (SIGTERM) after 90 seconds.
pub struct ClaudeTitleGenerator {
    pub claude_path: String,
    pub time_limit: Duration,
}

impl ClaudeTitleGenerator {
    pub fn new(home: &str) -> Self {
        ClaudeTitleGenerator { claude_path: format!("{home}/.local/bin/claude"), time_limit: Duration::from_secs(90) }
    }
}

impl TitleGenerator for ClaudeTitleGenerator {
    fn available(&self) -> bool {
        crate::procs::monitor::is_executable_file(&self.claude_path)
    }

    fn generate(&self, context: &SessionTitleContext) -> Result<String, String> {
        use std::process::{Command, Stdio};
        let mut child = match Command::new(&self.claude_path)
            .args(SessionTitlePrompt::arguments(context))
            .current_dir(std::env::temp_dir())
            .env_remove("CLAUDECODE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return Err(SessionTitleFailure::describe(None, "", "", Some(&e.to_string()))),
        };
        // Both pipes are read beside the wait, so a full pipe cannot stall the call.
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let out_reader = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = out.read_to_end(&mut v);
            v
        });
        let err_reader = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = err.read_to_end(&mut v);
            v
        });
        let status = match super::host::wait_timeout(&mut child, self.time_limit) {
            Some(s) => Some(s),
            None => {
                super::host::terminate(&child);
                child.wait().ok()
            }
        };
        let text = String::from_utf8_lossy(&out_reader.join().unwrap_or_default()).into_owned();
        let errs = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).into_owned();
        let code = status.map(crate::procs::monitor::termination_status);
        if code == Some(0) {
            if let Some(title) = sanitize_title(&text) {
                return Ok(title);
            }
        }
        Err(SessionTitleFailure::describe(code, &text, &errs, None))
    }
}

// MARK: - Transcript index

/// One full-text hit (`SessionSearchResult`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSearchResult {
    pub id: String,
    pub snippet: String,
}

/// The FTS5 query for a search: the lowercased query split on every
/// character outside Foundation's `alphanumerics`, each piece quoted as a
/// prefix term. Nil when nothing is left. `alphanumerics` is the general
/// categories L, M and N. `char::is_alphanumeric` is Alphabetic or Numeric:
/// it misses most marks (category M), and through Other_Alphabetic it holds
/// the circled and squared letters (category So), which
/// [`is_foundation_alphanumeric`] takes out.
pub fn fts_query(query: &str) -> Option<String> {
    let lower = query.to_lowercase();
    let tokens: Vec<String> = lower
        .split(|c: char| !is_foundation_alphanumeric(c))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if tokens.is_empty() { None } else { Some(tokens.join(" ")) }
}

/// `CharacterSet.alphanumerics`: general category L, M or N. Checked
/// against Python's unicodedata (Unicode 16) over every scalar: the two
/// agree on every assigned one.
pub(crate) fn is_foundation_alphanumeric(c: char) -> bool {
    // The Other_Alphabetic symbols (category So): circled Latin letters,
    // and the squared, negative circled and negative squared ones.
    let alphabetic_symbol = matches!(c as u32, 0x24B6..=0x24E9 | 0x1F130..=0x1F189);
    (c.is_alphanumeric() && !alphabetic_symbol) || unicode_normalization::char::is_combining_mark(c)
}

/// `TranscriptIndex`: the cached head verdicts and the incremental FTS5 index
/// of listed transcripts, in one SQLite file. Every call takes the one
/// connection's lock (Swift: one serial queue), so a search issued during an
/// update waits at most one file. A database that cannot be opened leaves
/// every call a no-op answering nothing.
pub struct TranscriptIndex {
    db: Mutex<Option<Connection>>,
}

impl TranscriptIndex {
    /// Bump when the schema or the extraction rule changes: a mismatch drops
    /// and rebuilds the index.
    pub const SCHEMA_VERSION: i32 = 4;

    /// `~/Library/Application Support/Loupe/transcript-index.sqlite`.
    pub fn default_path(home: &str) -> String {
        format!("{home}/Library/Application Support/Loupe/transcript-index.sqlite")
    }

    pub fn open(path: &str) -> Self {
        if let Some(dir) = Path::new(path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = match Connection::open(path) {
            Ok(c) => Some(c),
            Err(e) => {
                crate::log::error("SessionHistory", &format!("transcript index: cannot open {path}: {e}"));
                None
            }
        };
        if let Some(db) = &db {
            Self::prepare_schema(db);
        }
        TranscriptIndex { db: Mutex::new(db) }
    }

    /// The index opened for reading only, by a reader that runs beside the
    /// writer that owns the file (the HUD's session menu beside the live
    /// Swift helper): no directory is made, no file is created, and the
    /// schema is never prepared, so a version mismatch is never answered by
    /// dropping the writer's tables. A missing file, or one whose
    /// `user_version` is not this schema's, opens as no database, so every
    /// call answers nothing.
    pub fn open_read_only(path: &str) -> Self {
        use rusqlite::OpenFlags;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI;
        let db = Connection::open_with_flags(path, flags).ok().filter(|db| {
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0)).ok() == Some(Self::SCHEMA_VERSION)
        });
        TranscriptIndex { db: Mutex::new(db) }
    }

    /// [`Self::open_read_only`] for a run that may change nothing on disk
    /// (`loupe-hud --render`). SQLite makes the write-ahead log and its
    /// shared memory file for a plain read-only connection when no writer
    /// has them; here the shared memory is mapped read only when a writer's
    /// files are there, and the database is read alone (`immutable`) when
    /// they are not.
    pub fn open_untouched(path: &str) -> Self {
        let beside = |suffix: &str| Path::new(&format!("{path}{suffix}")).exists();
        let how = if beside("-shm") && beside("-wal") { "readonly_shm=1" } else { "immutable=1" };
        let escaped = path.replace('%', "%25").replace('?', "%3f").replace('#', "%23");
        Self::open_read_only(&format!("file:{escaped}?{how}"))
    }

    fn exec(db: &Connection, sql: &str) {
        if let Err(e) = db.execute_batch(sql) {
            crate::log::error("SessionHistory", &format!("transcript index: {e}"));
        }
    }

    fn prepare_schema(db: &Connection) {
        // journal_mode answers a row, so it is a query, not a batch.
        let _ = db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()));
        Self::exec(db, "PRAGMA synchronous=NORMAL");
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap_or(0);
        if version == Self::SCHEMA_VERSION {
            return;
        }
        Self::exec(db, "DROP TABLE IF EXISTS heads");
        Self::exec(db, "DROP TABLE IF EXISTS files");
        Self::exec(db, "DROP TABLE IF EXISTS messages");
        Self::exec(db, "CREATE TABLE heads(
                path TEXT PRIMARY KEY,
                mtime REAL NOT NULL,
                size INTEGER NOT NULL,
                kind TEXT NOT NULL,
                label TEXT)");
        Self::exec(db, "CREATE TABLE files(
                session_id TEXT PRIMARY KEY,
                mtime REAL NOT NULL,
                indexed_bytes INTEGER NOT NULL,
                cwds TEXT)");
        Self::exec(db, "CREATE VIRTUAL TABLE messages USING fts5(
                session_id UNINDEXED, body,
                tokenize = 'unicode61 remove_diacritics 2')");
        Self::exec(db, &format!("PRAGMA user_version = {}", Self::SCHEMA_VERSION));
    }

    fn with_db<T>(&self, default: T, work: impl FnOnce(&Connection) -> T) -> T {
        let guard = self.db.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_ref() {
            Some(db) => work(db),
            None => default,
        }
    }

    /// Index every listed session's new bytes and drop the sessions no
    /// longer listed. An empty list does nothing: a failed scan must not
    /// wipe the index. Returns how many files were read.
    pub fn update(&self, files: &[(String, String)]) -> usize {
        if files.is_empty() {
            return 0;
        }
        let started = std::time::Instant::now();
        let listed: HashSet<&str> = files.iter().map(|(id, _)| id.as_str()).collect();
        self.with_db((), |db| Self::prune_unlisted(db, &listed));
        let mut changed = 0;
        for (id, path) in files {
            if self.with_db(false, |db| Self::index_file(db, id, path)) {
                changed += 1;
            }
        }
        crate::log::info("SessionHistory", &format!("transcript index: {changed}/{} files updated in {} ms", files.len(), started.elapsed().as_millis()));
        changed
    }

    fn prune_unlisted(db: &Connection, listed: &HashSet<&str>) {
        let mut stale: Vec<String> = Vec::new();
        if let Ok(mut stmt) = db.prepare("SELECT session_id FROM files") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                stale = rows.flatten().filter(|id| !listed.contains(id.as_str())).collect();
            }
        }
        if stale.is_empty() {
            return;
        }
        Self::exec(db, "BEGIN");
        for id in &stale {
            Self::delete_rows(db, id);
        }
        Self::exec(db, "COMMIT");
    }

    fn delete_rows(db: &Connection, id: &str) {
        for sql in ["DELETE FROM messages WHERE session_id = ?", "DELETE FROM files WHERE session_id = ?"] {
            let _ = db.execute(sql, [id]);
        }
    }

    /// Index a file's unseen complete lines; false when unchanged. A file
    /// whose time matches and which has not shrunk is unchanged; a grown or
    /// retimed one is read from the last indexed byte; a shrunk one from
    /// zero, its old rows dropped. Only complete lines are read: a
    /// transcript being written may end mid-record. Oddity kept: a file
    /// retimed but the same size is "read" from its end, and its row's time
    /// updated.
    /// The size and time are the path's own, not a symlink's target
    /// (`attributesOfItem` does not follow a final symlink); the bytes read
    /// are the target's.
    fn index_file(db: &Connection, id: &str, path: &str) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
        let size = meta.len() as i64;
        let Some(mtime) = meta.modified().ok().map(super::system_time_secs) else { return false };

        let mut from: i64 = 0;
        let mut reset = false;
        let mut cwds: HashMap<String, i64> = HashMap::new();
        let stored = db
            .query_row("SELECT mtime, indexed_bytes, cwds FROM files WHERE session_id = ?", [id], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?))
            })
            .optional()
            .ok()
            .flatten();
        if let Some((stored_mtime, stored_bytes, stored_cwds)) = stored {
            if stored_mtime == mtime && stored_bytes <= size {
                return false; // unchanged
            }
            if size >= stored_bytes {
                from = stored_bytes;
                cwds = stored_cwds.map(|c| decode_counts(&c)).unwrap_or_default();
            } else {
                reset = true;
            }
        }

        let Ok(mut file) = std::fs::File::open(path) else { return false };
        let mut data = Vec::new();
        if file.seek(SeekFrom::Start(from as u64)).is_err() || file.read_to_end(&mut data).is_err() {
            // Swift's FileHandle reads what it can; an unreadable file reads as empty.
            data.clear();
        }
        let consumed = data.iter().rposition(|b| *b == b'\n').map_or(0, |nl| nl + 1);

        Self::exec(db, "BEGIN");
        if reset {
            Self::delete_rows(db, id);
        }
        if consumed > 0 {
            if let Ok(mut insert) = db.prepare("INSERT INTO messages(session_id, body) VALUES(?, ?)") {
                TranscriptText::for_each_message(&data[..consumed], |_, text| {
                    let _ = insert.execute(params![id, text]);
                });
            }
            TranscriptRecord::tally_cwds(&data[..consumed], &mut cwds);
        }
        let _ = db.execute(
            "INSERT INTO files(session_id, mtime, indexed_bytes, cwds) VALUES(?, ?, ?, ?)
             ON CONFLICT(session_id) DO UPDATE SET mtime = excluded.mtime,
                 indexed_bytes = excluded.indexed_bytes, cwds = excluded.cwds",
            params![id, mtime, from + consumed as i64, encode_counts(&cwds)],
        );
        Self::exec(db, "COMMIT");
        true
    }

    /// Sessions whose text matches every query token (prefix match), each
    /// with a snippet around its best-ranked matching message, newlines made
    /// spaces and trimmed of spaces.
    pub fn search(&self, query: &str) -> HashMap<String, SessionSearchResult> {
        let Some(m) = fts_query(query) else { return HashMap::new() };
        self.with_db(HashMap::new(), |db| {
            let mut ids: Vec<String> = Vec::new();
            if let Ok(mut stmt) = db.prepare("SELECT DISTINCT session_id FROM messages WHERE messages MATCH ?") {
                if let Ok(rows) = stmt.query_map([&m], |r| r.get::<_, String>(0)) {
                    ids = rows.flatten().collect();
                }
            }
            let mut out = HashMap::new();
            let Ok(mut stmt) = db.prepare(
                "SELECT snippet(messages, 1, '', '', '…', 14) FROM messages
                 WHERE messages MATCH ? AND session_id = ? ORDER BY rank LIMIT 1",
            ) else {
                return out;
            };
            for id in ids {
                let snippet = stmt
                    .query_row(params![m, id], |r| r.get::<_, Option<String>>(0))
                    .ok()
                    .flatten()
                    .map(|s| trim_spaces(&s.replace('\n', " ")).to_string())
                    .unwrap_or_default();
                out.insert(id.clone(), SessionSearchResult { id, snippet });
            }
            out
        })
    }

    /// Drops a session's rows (`remove(sessionID:)`).
    pub fn remove(&self, session_id: &str) {
        self.with_db((), |db| Self::delete_rows(db, session_id));
    }

    /// Session id, then working directory, then how many of its records ran
    /// there, for every indexed session.
    pub fn cwd_counts(&self) -> HashMap<String, HashMap<String, i64>> {
        self.with_db(HashMap::new(), |db| {
            let mut out = HashMap::new();
            let Ok(mut stmt) = db.prepare("SELECT session_id, cwds FROM files WHERE cwds IS NOT NULL") else {
                return out;
            };
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))) {
                for (id, c) in rows.flatten() {
                    if let (Some(id), Some(c)) = (id, c) {
                        out.insert(id, decode_counts(&c));
                    }
                }
            }
            out
        })
    }

    /// Every cached head verdict, keyed by transcript path. A row whose kind
    /// is not a known one is skipped.
    pub fn load_heads(&self) -> HashMap<String, CachedHead> {
        self.with_db(HashMap::new(), |db| {
            let mut out = HashMap::new();
            let Ok(mut stmt) = db.prepare("SELECT path, mtime, size, kind, label FROM heads") else { return out };
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, f64>(1)?, r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))
            });
            if let Ok(rows) = rows {
                for (p, mtime, size, k, label) in rows.flatten() {
                    let (Some(p), Some(kind)) = (p, k.as_deref().and_then(HeadKind::from_raw)) else { continue };
                    out.insert(p, CachedHead { mtime, size, kind, label });
                }
            }
            out
        })
    }

    pub fn save_heads(&self, changed: &HashMap<String, CachedHead>, removed: &[String]) {
        if changed.is_empty() && removed.is_empty() {
            return;
        }
        self.with_db((), |db| {
            Self::exec(db, "BEGIN");
            if let Ok(mut upsert) =
                db.prepare("INSERT OR REPLACE INTO heads(path, mtime, size, kind, label) VALUES(?, ?, ?, ?, ?)")
            {
                for (path, h) in changed {
                    let _ = upsert.execute(params![path, h.mtime, h.size, h.kind.raw_value(), h.label]);
                }
            }
            if let Ok(mut delete) = db.prepare("DELETE FROM heads WHERE path = ?") {
                for path in removed {
                    let _ = delete.execute([path]);
                }
            }
            Self::exec(db, "COMMIT");
        });
    }
}

/// The stored tally, read: an object whose every value is an integer;
/// anything else (Swift's `as? [String: Int]` failing) is empty.
pub fn decode_counts(json: &str) -> HashMap<String, i64> {
    let Ok(serde_json::Value::Object(m)) = serde_json::from_str::<serde_json::Value>(json) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (k, v) in m {
        match json_int(&v) {
            Some(n) => {
                out.insert(k, n);
            }
            None => return HashMap::new(),
        }
    }
    out
}

/// The tally as stored: JSON with sorted keys, written as Foundation's
/// JSONSerialization writes it, "/" escaped as "\/" (so a database the
/// Swift helper wrote reads the same). serde_json's map is ordered by key
/// bytes, which is Foundation's order for the ASCII paths stored here.
pub fn encode_counts(counts: &HashMap<String, i64>) -> String {
    let m: serde_json::Map<String, serde_json::Value> =
        counts.iter().map(|(k, v)| (k.clone(), serde_json::Value::from(*v))).collect();
    serde_json::to_string(&serde_json::Value::Object(m)).map_or("{}".into(), |s| s.replace('/', "\\/"))
}

// MARK: - The refresh's decisions

/// The mirror run of a refresh: the mirror's signature before and after one
/// run, and whether the list must be scanned again (it changed, even when
/// the run failed or was stopped at its limit with some files done).
pub fn mirror_pass(signature: &dyn Fn() -> u64, run: &dyn Fn() -> super::host::MirrorOutcome)
                   -> (super::host::MirrorOutcome, bool) {
    let before = signature();
    let outcome = run();
    let changed = signature() != before;
    (outcome, changed)
}

/// The published working directory tallies and their generation, bumped
/// (wrapping, Swift's `&+=`) whenever a new tally differs.
#[derive(Clone, Debug, Default)]
pub struct CwdTallies {
    pub counts: HashMap<String, HashMap<String, i64>>,
    pub generation: u64,
}

impl CwdTallies {
    /// True when `counts` changed the published tally.
    pub fn publish(&mut self, counts: HashMap<String, HashMap<String, i64>>) -> bool {
        if counts == self.counts {
            return false;
        }
        self.counts = counts;
        self.generation = self.generation.wrapping_add(1);
        true
    }
}

/// Deletes a session's transcript and drops it from the list and the index.
/// The Mac's own sessions only: an iMac session's file is the mirror's copy,
/// which the next mirror run would restore. False when nothing was done.
pub fn delete_session(sessions: &mut Vec<SessionInfo>, id: &str, index: Option<&TranscriptIndex>) -> bool {
    let Some(s) = sessions.iter().find(|s| s.id == id) else { return false };
    if s.host != SessionHost::Mac {
        return false;
    }
    let _ = std::fs::remove_file(&s.file_path);
    sessions.retain(|s| s.id != id);
    if let Some(index) = index {
        index.remove(id);
    }
    true
}

/// A row's title landing: the listed session of that id relabeled.
pub fn relabel(sessions: &mut [SessionInfo], id: &str, title: &str) {
    if let Some(s) = sessions.iter_mut().find(|s| s.id == id) {
        *s = s.relabeled(title);
    }
}

// MARK: - Relative dates

/// `Date.relativeString`: "just now" under a minute, then whole minutes,
/// hours and days ("5m ago", "3h ago", "2d ago"), then from a week the
/// month and day in local time ("Mar 4"). A date in the future is "just
/// now". The month and day are the user's locale's when a formatter is
/// installed ([`crate::dates`]), else the en_US ones.
pub fn relative_string(date: f64, now: f64) -> String {
    let diff = now - date;
    if diff < 60.0 {
        return "just now".into();
    }
    if diff < 3600.0 {
        return format!("{}m ago", (diff / 60.0) as i64);
    }
    if diff < 86400.0 {
        return format!("{}h ago", (diff / 3600.0) as i64);
    }
    if diff < 604800.0 {
        return format!("{}d ago", (diff / 86400.0) as i64);
    }
    month_day(date)
}

/// "MMM d" in local time.
pub fn month_day(date: f64) -> String {
    if let Some(d) = crate::dates::installed() {
        return d.pattern("MMM d", date);
    }
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let t = date.floor() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return String::new();
    }
    format!("{} {}", MONTHS[(tm.tm_mon.clamp(0, 11)) as usize], tm.tm_mday)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::test_support::{set_mtime, TempDir};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn line(v: serde_json::Value) -> String {
        format!("{}\n", serde_json::to_string(&v).unwrap())
    }

    fn user(text: &str, cwd: &str) -> String {
        line(json!({"type": "user", "promptSource": "typed", "cwd": cwd,
                    "message": {"role": "user", "content": text}}))
    }

    fn assistant(text: &str) -> String {
        line(json!({"type": "assistant", "message": {"role": "assistant",
                    "content": [{"type": "text", "text": text}]}}))
    }

    #[test]
    fn transcript_text_keeps_user_and_assistant_text_and_skips_tool_records() {
        let data = format!(
            "{}{}{}{}\n",
            user("  hello there  ", "/a"),
            assistant("a reply"),
            line(json!({"type": "user", "message": {"role": "user",
                        "content": [{"type": "tool_result", "content": "secret"}]}})),
            line(json!({"type": "progress", "data": "x"})),
        );
        let mut seen = Vec::new();
        TranscriptText::for_each_message(data.as_bytes(), |r, t| seen.push((r.to_string(), t.to_string())));
        assert_eq!(seen, vec![("user".into(), "hello there".into()), ("assistant".into(), "a reply".into())]);
    }

    #[test]
    fn a_title_is_the_first_line_trimmed_of_markup_and_cut_to_ninety() {
        assert_eq!(sanitize_title("\n  **\"Fix the index\".**  \nmore"), Some("Fix the index".into()));
        assert_eq!(sanitize_title("   \n\n"), None);
        assert_eq!(sanitize_title("**"), None);
        assert_eq!(sanitize_title(&"a".repeat(121)), None);
        assert_eq!(sanitize_title(&"a".repeat(120)), Some("a".repeat(90)));
    }

    #[test]
    fn the_sidecar_holds_the_title_and_a_newline_and_replaces_the_last() {
        let d = TempDir::new("sidecar");
        let dir = format!("{}/titles", d.str());
        write_sidecar(&dir, "abc", "First");
        write_sidecar(&dir, "abc", "Second");
        assert_eq!(std::fs::read_to_string(format!("{dir}/abc.txt")).unwrap(), "Second\n");
        assert!(!Path::new(&format!("{dir}/.tmp.abc")).exists());
    }

    #[test]
    fn the_title_folder_is_the_most_used_directory_else_the_start() {
        let mut c = HashMap::new();
        c.insert("/b".to_string(), 3);
        c.insert("/a".to_string(), 3);
        c.insert("/c".to_string(), 1);
        assert_eq!(title_folder(Some(&c), "/start"), "/a");
        assert_eq!(title_folder(None, "/start"), "/start");
        assert_eq!(title_folder(Some(&HashMap::new()), "/start"), "/start");
    }

    #[test]
    fn the_search_query_is_lowercased_prefix_terms() {
        assert_eq!(fts_query("Hello, World-2"), Some("\"hello\"* \"world\"* \"2\"*".into()));
        assert_eq!(fts_query("  ...  "), None);
        assert_eq!(fts_query(""), None);
    }

    #[test]
    fn a_search_token_keeps_every_mark_and_splits_on_a_circled_letter_as_foundation_does() {
        // A Thai tone mark (U+0E48, Mn) stays inside its token.
        assert_eq!(fts_query("\u{0E01}\u{0E48}\u{0E32}"), Some("\"\u{0E01}\u{0E48}\u{0E32}\"*".into()));
        // A circled letter (U+24B6, So) is not alphanumeric to Foundation.
        assert_eq!(fts_query("a\u{24B6}b"), Some("\"a\"* \"b\"*".into()));
        assert_eq!(fts_query("x\u{1F170}y"), Some("\"x\"* \"y\"*".into()));
        // Letters, digits of other scripts and letter numbers stay.
        assert_eq!(fts_query("\u{0663}\u{2163}\u{00E9}"), Some("\"\u{0663}\u{2173}\u{00E9}\"*".into()));
    }

    #[test]
    fn the_tally_is_stored_as_foundation_writes_it_and_read_back() {
        let mut c = HashMap::new();
        c.insert("/b/x".to_string(), 2);
        c.insert("/a".to_string(), 5);
        let s = encode_counts(&c);
        assert_eq!(s, r#"{"\/a":5,"\/b\/x":2}"#);
        assert_eq!(decode_counts(&s), c);
        assert!(decode_counts(r#"{"/a":"x"}"#).is_empty());
        assert!(decode_counts("[1]").is_empty());
    }

    #[test]
    fn the_index_reads_grown_files_from_where_it_stopped_and_shrunk_ones_from_zero() {
        let d = TempDir::new("index");
        let index = TranscriptIndex::open(&format!("{}/db/index.sqlite", d.str()));
        let t = format!("{}/s1.jsonl", d.str());
        std::fs::write(&t, format!("{}{}", user("zebra crossing", "/w/one"), assistant("quokka"))).unwrap();
        set_mtime(Path::new(&t), 1000.0);
        let files = vec![("s1".to_string(), t.clone())];
        assert_eq!(index.update(&files), 1);
        assert_eq!(index.update(&files), 0, "an unchanged file is not read again");
        assert!(index.search("zeb").contains_key("s1"));
        assert_eq!(index.search("quok")["s1"].snippet, "quokka");
        assert_eq!(index.cwd_counts()["s1"]["/w/one"], 1);

        // Grown, with a partial last line that is not read yet.
        let mut grown = std::fs::read_to_string(&t).unwrap();
        grown.push_str(&user("narwhal", "/w/one"));
        grown.push_str("{\"type\":\"user\",\"message\":{\"content\":\"pangolin");
        std::fs::write(&t, &grown).unwrap();
        set_mtime(Path::new(&t), 2000.0);
        assert_eq!(index.update(&files), 1);
        assert!(index.search("narwhal").contains_key("s1"));
        assert!(index.search("zebra").contains_key("s1"));
        assert!(index.search("pangolin").is_empty());
        assert_eq!(index.cwd_counts()["s1"]["/w/one"], 2);

        // Shrunk: indexed again from zero.
        std::fs::write(&t, user("okapi", "/w/two")).unwrap();
        set_mtime(Path::new(&t), 3000.0);
        assert_eq!(index.update(&files), 1);
        assert!(index.search("zebra").is_empty());
        assert!(index.search("okapi").contains_key("s1"));
        assert_eq!(index.cwd_counts()["s1"], HashMap::from([("/w/two".to_string(), 1)]));

        // Every token must match.
        assert!(index.search("okapi zebra").is_empty());
        assert!(index.search("!!").is_empty());
    }

    #[test]
    fn the_index_dates_a_symlinked_transcript_by_the_link_and_reads_the_target() {
        let d = TempDir::new("indexlink");
        let index = TranscriptIndex::open(&format!("{}/db/index.sqlite", d.str()));
        let target = format!("{}/target.jsonl", d.str());
        std::fs::write(&target, user("wombat burrow", "/w")).unwrap();
        set_mtime(Path::new(&target), 1000.0);
        let link = format!("{}/s1.jsonl", d.str());
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let files = vec![("s1".to_string(), link.clone())];
        assert_eq!(index.update(&files), 1);
        assert!(index.search("wombat").contains_key("s1"), "the target's text is indexed");
        // The link is shorter than the bytes indexed from its target, so the
        // change check (the link's own size and time, as Swift's lstat) finds
        // it shrunk and reads it again from zero on every pass. Following the
        // link would call it unchanged.
        assert!(std::fs::symlink_metadata(&link).unwrap().len() < std::fs::metadata(&target).unwrap().len());
        assert_eq!(index.update(&files), 1);
        assert!(index.search("wombat").contains_key("s1"));
    }

    #[test]
    fn the_index_drops_unlisted_sessions_but_an_empty_list_wipes_nothing() {
        let d = TempDir::new("prune");
        let index = TranscriptIndex::open(&format!("{}/index.sqlite", d.str()));
        let a = format!("{}/a.jsonl", d.str());
        let b = format!("{}/b.jsonl", d.str());
        std::fs::write(&a, user("alpha", "/x")).unwrap();
        std::fs::write(&b, user("bravo", "/x")).unwrap();
        index.update(&[("a".into(), a.clone()), ("b".into(), b.clone())]);
        assert_eq!(index.update(&[]), 0);
        assert!(index.search("alpha").contains_key("a"));
        index.update(&[("b".into(), b)]);
        assert!(index.search("alpha").is_empty());
        assert!(!index.cwd_counts().contains_key("a"));
        index.remove("b");
        assert!(index.search("bravo").is_empty());
    }

    #[test]
    fn the_heads_round_trip_and_an_old_schema_is_rebuilt() {
        let d = TempDir::new("heads");
        let path = format!("{}/index.sqlite", d.str());
        {
            let index = TranscriptIndex::open(&path);
            let mut changed = HashMap::new();
            changed.insert("/p/1.jsonl".to_string(),
                           CachedHead { mtime: 12.5, size: 40, kind: HeadKind::Listed, label: Some("A".into()) });
            changed.insert("/p/2.jsonl".to_string(),
                           CachedHead { mtime: 1.0, size: 2, kind: HeadKind::Machine, label: None });
            index.save_heads(&changed, &[]);
            index.save_heads(&HashMap::new(), &["/p/2.jsonl".to_string()]);
            let heads = index.load_heads();
            assert_eq!(heads.len(), 1);
            assert_eq!(heads["/p/1.jsonl"], changed["/p/1.jsonl"]);
        }
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("PRAGMA user_version = 3").unwrap();
        }
        let index = TranscriptIndex::open(&path);
        assert!(index.load_heads().is_empty());
    }

    #[test]
    fn the_read_only_index_reads_the_writers_tallies_and_never_prepares_a_schema() {
        let d = TempDir::new("readonly");
        // A missing file is not created, nor its folder.
        let missing = format!("{}/none/index.sqlite", d.str());
        assert!(TranscriptIndex::open_read_only(&missing).cwd_counts().is_empty());
        assert!(!Path::new(&format!("{}/none", d.str())).exists());

        let path = format!("{}/index.sqlite", d.str());
        let t = format!("{}/s1.jsonl", d.str());
        std::fs::write(&t, user("zebra crossing", "/w/one")).unwrap();
        {
            let writer = TranscriptIndex::open(&path);
            writer.update(&[("s1".to_string(), t.clone())]);
            let reader = TranscriptIndex::open_read_only(&path);
            assert_eq!(reader.cwd_counts()["s1"]["/w/one"], 1, "read beside the live writer");
        }
        // Another schema's file is left as it is: no tables dropped, the
        // version kept, and nothing answered.
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("PRAGMA user_version = 3").unwrap();
        }
        assert!(TranscriptIndex::open_read_only(&path).cwd_counts().is_empty());
        let c = Connection::open(&path).unwrap();
        assert_eq!(c.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0)).unwrap(), 3);
        let files: i64 = c.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0)).unwrap();
        assert_eq!(files, 1);
    }

    #[test]
    fn an_untouched_open_reads_the_index_and_leaves_its_folder_as_it_was() {
        let d = TempDir::new("untouched");
        let path = format!("{}/a%b #1/index.sqlite", d.str());
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        let listing = || {
            let mut names: Vec<_> = std::fs::read_dir(Path::new(&path).parent().unwrap())
                .unwrap()
                .map(|e| e.unwrap())
                .map(|e| (e.file_name(), e.metadata().unwrap().len()))
                .collect();
            names.sort();
            names
        };
        let missing = listing();
        assert!(TranscriptIndex::open_untouched(&path).cwd_counts().is_empty());
        assert_eq!(listing(), missing, "a missing index is not made");

        let t = format!("{}/s1.jsonl", d.str());
        std::fs::write(&t, user("zebra crossing", "/w/one")).unwrap();
        let writer = TranscriptIndex::open(&path);
        writer.update(&[("s1".to_string(), t.clone())]);
        let before = listing();
        assert!(before.len() == 3, "the writer's log and shared memory are there: {before:?}");
        assert_eq!(TranscriptIndex::open_untouched(&path).cwd_counts()["s1"]["/w/one"], 1, "beside the live writer");
        assert_eq!(listing(), before);

        drop(writer);
        let alone = listing();
        assert_eq!(alone.len(), 1, "the last writer took its files away: {alone:?}");
        let reader = TranscriptIndex::open_untouched(&path);
        assert_eq!(reader.cwd_counts()["s1"]["/w/one"], 1, "with no writer");
        assert_eq!(listing(), alone, "none is made while it is read");
    }

    #[test]
    fn an_index_that_cannot_open_answers_nothing() {
        let d = TempDir::new("noopen");
        std::fs::write(format!("{}/file", d.str()), "x").unwrap();
        let index = TranscriptIndex::open(&format!("{}/file/index.sqlite", d.str()));
        assert!(index.search("x").is_empty());
        assert!(index.load_heads().is_empty());
        assert_eq!(index.update(&[("a".into(), "/nonexistent".into())]), 0);
    }

    #[test]
    fn the_mirror_rescans_only_when_its_signature_changed() {
        use crate::sessions::host::MirrorOutcome;
        let n = AtomicUsize::new(0);
        let moving = || n.fetch_add(1, Ordering::SeqCst) as u64;
        let (_, changed) = mirror_pass(&moving, &|| MirrorOutcome::Failed("asleep".into()));
        assert!(changed, "a failed run that changed files still rescans");
        let (o, changed) = mirror_pass(&|| 7, &|| MirrorOutcome::Synced);
        assert_eq!(o, MirrorOutcome::Synced);
        assert!(!changed);
    }

    #[test]
    fn the_tallies_generation_moves_only_on_a_change_and_wraps() {
        let mut t = CwdTallies { counts: HashMap::new(), generation: u64::MAX };
        assert!(!t.publish(HashMap::new()));
        assert_eq!(t.generation, u64::MAX);
        assert!(t.publish(HashMap::from([("s".to_string(), HashMap::from([("/a".to_string(), 1)]))])));
        assert_eq!(t.generation, 0);
    }

    fn info(id: &str, host: SessionHost, file: &str) -> SessionInfo {
        SessionInfo { id: id.into(), project_path: "/p".into(), project_name: "p".into(), preview: "x".into(),
                      timestamp: 0.0, file_path: file.into(), host }
    }

    #[test]
    fn only_a_mac_session_is_deleted() {
        let d = TempDir::new("delete");
        let mac = format!("{}/m.jsonl", d.str());
        let imac = format!("{}/i.jsonl", d.str());
        std::fs::write(&mac, user("mango", "/x")).unwrap();
        std::fs::write(&imac, "x\n").unwrap();
        let index = TranscriptIndex::open(&format!("{}/index.sqlite", d.str()));
        index.update(&[("m".into(), mac.clone())]);
        let mut list = vec![info("m", SessionHost::Mac, &mac), info("i", SessionHost::IMac, &imac)];
        assert!(!delete_session(&mut list, "i", Some(&index)));
        assert!(Path::new(&imac).exists());
        assert!(delete_session(&mut list, "m", Some(&index)));
        assert!(!Path::new(&mac).exists());
        assert_eq!(list.len(), 1);
        assert!(index.search("mango").is_empty());
        assert!(!delete_session(&mut list, "gone", None));
    }

    #[test]
    fn relative_strings_step_from_minutes_to_a_date() {
        let now = 1_000_000_000.0;
        assert_eq!(relative_string(now - 59.0, now), "just now");
        assert_eq!(relative_string(now + 500.0, now), "just now");
        assert_eq!(relative_string(now - 60.0, now), "1m ago");
        assert_eq!(relative_string(now - 3599.0, now), "59m ago");
        assert_eq!(relative_string(now - 3600.0, now), "1h ago");
        assert_eq!(relative_string(now - 86399.0, now), "23h ago");
        assert_eq!(relative_string(now - 86400.0, now), "1d ago");
        assert_eq!(relative_string(now - 604799.0, now), "6d ago");
        let old = now - 604800.0;
        assert_eq!(relative_string(old, now), month_day(old));
        assert!(month_day(old).starts_with("Aug ") || month_day(old).starts_with("Sep "));
    }

    struct Fake {
        calls: Arc<AtomicUsize>,
        fail: bool,
    }

    impl TitleGenerator for Fake {
        fn available(&self) -> bool {
            true
        }
        fn generate(&self, c: &SessionTitleContext) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail { Err("exit 1".into()) } else { Ok(format!("About {}", c.prompts.join("+"))) }
        }
    }

    fn titler(home: &str, fail: bool) -> (SessionTitler, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut t = SessionTitler::new(home, Box::new(Fake { calls: calls.clone(), fail }));
        t.pause = Duration::ZERO;
        (t, calls)
    }

    fn write(path: &str, body: &str, mtime: f64) {
        std::fs::write(path, body).unwrap();
        set_mtime(Path::new(path), mtime);
    }

    #[test]
    fn the_titler_titles_due_sessions_and_marks_unused_ones() {
        let d = TempDir::new("titler");
        let home = d.str();
        let used = format!("{home}/u.jsonl");
        let empty = format!("{home}/e.jsonl");
        let now = 10_000.0;
        write(&used, &user("index the transcripts", "/x"), now - 10.0);
        write(&empty, "", now - 20.0);
        let (mut t, calls) = titler(&home, false);
        let cands = vec![
            Candidate { id: "e".into(), path: empty, modified: now - 20.0, project: None, folder: "/x".into() },
            Candidate { id: "u".into(), path: used.clone(), modified: now - 10.0, project: Some("P".into()),
                        folder: "/x".into() },
        ];
        let mut landed = Vec::new();
        let n = t.refresh_titles(&cands, &|| now, &mut |id, title| landed.push((id.to_string(), title.to_string())));
        assert_eq!(n, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(landed, vec![("u".to_string(), "About index the transcripts".to_string()),
                                ("e".to_string(), SessionTitleSchedule::UNUSED_TITLE.to_string())]);
        let dir = SessionTitler::titles_dir(&home);
        assert_eq!(std::fs::read_to_string(format!("{dir}/e.txt")).unwrap(),
                   format!("{}\n", SessionTitleSchedule::UNUSED_TITLE));

        // Titled after the transcript last changed: nothing is due.
        let mut landed = Vec::new();
        assert_eq!(t.refresh_titles(&cands, &|| now + 120.0, &mut |id, _| landed.push(id.to_string())), 0);
        assert!(landed.is_empty());
    }

    #[test]
    fn a_failed_title_ends_the_pass_and_waits_before_a_retry() {
        let d = TempDir::new("titlefail");
        let home = d.str();
        let a = format!("{home}/a.jsonl");
        let b = format!("{home}/b.jsonl");
        write(&a, &user("one", "/x"), 100.0);
        write(&b, &user("two", "/x"), 90.0);
        let (mut t, calls) = titler(&home, true);
        let cands = vec![
            Candidate { id: "a".into(), path: a, modified: 100.0, project: None, folder: "/x".into() },
            Candidate { id: "b".into(), path: b, modified: 90.0, project: None, folder: "/x".into() },
        ];
        let now = std::cell::Cell::new(1000.0);
        let clock = || now.get();
        assert_eq!(t.refresh_titles(&cands, &clock, &mut |_, _| {}), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the pass ends at the first failure");
        now.set(1000.0 + 60.0);
        assert_eq!(t.refresh_titles(&cands, &clock, &mut |_, _| {}), 1, "a is waiting; b is tried");
        now.set(1000.0 + SessionTitleSchedule::RETRY_AFTER);
        assert_eq!(t.refresh_titles(&cands, &clock, &mut |_, _| {}), 1, "a is due again");
    }

    #[test]
    fn a_titler_without_claude_does_nothing() {
        let d = TempDir::new("noclaude");
        let mut t = SessionTitler::new(&d.str(), Box::new(ClaudeTitleGenerator::new(&d.str())));
        let c = Candidate { id: "a".into(), path: "/none".into(), modified: 1.0, project: None, folder: "/".into() };
        assert_eq!(t.refresh_titles(&[c], &|| 5.0, &mut |_, _| panic!("no title")), 0);
    }
}
