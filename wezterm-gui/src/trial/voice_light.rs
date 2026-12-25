//! Voice light (`loupe_trial_voice_light`): Loupe scores each passage of a
//! reply with an outside scorer, colors the text by score, and on a click
//! asks the session to rewrite the passage following
//! ~/.claude/style/voice-digest.md. The scorer is aidetect's score.py in
//! `--serve` mode (one JSON object per line in, sentence spans with scores
//! and bands out), run by `loupe_trial_voice_light_scorer_command` and kept
//! as one long-lived child process (`LineChild`).
//!
//! The text scored is the prose of the newest reply on screen (`prose`), in
//! a pane with a Claude session the HUD knows (a shell or an editor is never
//! read):
//! the rows after a reply's dot and their indented continuations, without
//! tool blocks, their output, tables, the status line or the timestamp row.
//! It is scored once the screen shows the session no longer at work, one
//! request at a time; each answer is kept by the exact text, so the marks
//! come back as soon as the same reply is on screen again. Each sentence is
//! filled by its band: faint green for human written, amber for AI edited,
//! red for AI generated. A click on an amber or red sentence sends the
//! rewrite prompt (`loupe_trial_voice_light_rewrite_prompt`) with that
//! sentence and the flagged sentences next to it in its paragraph.

use super::{
    refresh_windows, send_prompt, session, ActionContext, ActionSpec, Badge, ChildEvent, Feature,
    Hit, LineChild, Mark, MarkStyle, Notices, Refusal, Screen, ScreenCache, SessionState, Tick,
};
use config::Config;
use mux::pane::PaneId;
use mux::tab::TabId;
use serde::Deserialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const NAME: &str = "voice_light";

const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "voice_light.score",
        brief: "Voice light: score the newest reply again",
        doc: "Forgets the scores of the newest reply on screen and asks the scorer again, \
              starting the scorer again if it stopped.",
        keys: &[],
    },
    ActionSpec {
        name: "voice_light.rewrite_selection",
        brief: "Voice light: ask the session to rewrite the selected text",
        doc: "Sends the rewrite prompt with the text selected in the pane.",
        keys: &[],
    },
];

/// A reply with fewer words is not scored: the scorer's README says short
/// texts are unreliable. A guess.
const MIN_WORDS: usize = 20;
/// A longer text is not scored, so one huge reply cannot hold the scorer.
const MAX_CHARS: usize = 20_000;
/// How long one request may take before it counts as failed; the README
/// gives 6 to 18 seconds on the iMac.
const REQUEST_LIMIT: Duration = Duration::from_secs(120);
/// How many answers are kept, by text.
const KEEP_SCORES: usize = 64;
/// After this many closes in a row with no answer between, the scorer is
/// not started again until `voice_light.score`.
const MAX_STARTS: u32 = 4;
/// The wait before starting the scorer again after its first close; it
/// doubles with each close after.
const RESTART_AFTER: Duration = Duration::from_secs(5);

const NOTICE_FOR: Duration = Duration::from_secs(8);
const NOTICE_COLOR: &str = "#e0a040";
const FLAGGED_COLOR: &str = "#e0a040";

/// A sentence's band, as the scorer names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Band {
    Human,
    Edited,
    Generated,
}

impl Band {
    fn parse(band: &str) -> Option<Band> {
        match band {
            "human_written" => Some(Band::Human),
            "ai_edited" => Some(Band::Edited),
            "ai_generated" => Some(Band::Generated),
            _ => None,
        }
    }

    fn flagged(self) -> bool {
        self != Band::Human
    }

    /// Its fill: color and opacity. Guesses, to be tuned on screen.
    fn fill(self) -> ((u8, u8, u8), f32) {
        match self {
            Band::Human => ((80, 170, 90), 0.10),
            Band::Edited => ((224, 160, 64), 0.25),
            Band::Generated => ((220, 70, 60), 0.30),
        }
    }
}

/// One sentence of a scored text: its code points `start..end`.
#[derive(Clone, Debug, PartialEq)]
struct Sentence {
    chars: Range<usize>,
    score: f64,
    band: Band,
}

/// What the scorer made of a text.
#[derive(Clone, Debug, PartialEq)]
enum Scored {
    Sentences(Vec<Sentence>),
    Failed(String),
}

// ------------------------------------------------------------------ Prose

/// The prose of a reply: its text, paragraphs split by a blank line and rows
/// joined by a space, and for each of its code points the screen cell
/// `(row, col)` it came from, `None` for a space or break put in.
#[derive(Clone, Debug, Default, PartialEq)]
struct Reading {
    text: String,
    cells: Vec<Option<(usize, usize)>>,
    /// Whether the screen showed the session at work on a turn.
    working: bool,
}

impl Reading {
    fn words(&self) -> usize {
        self.text.split_whitespace().count()
    }

    fn push(&mut self, c: char, cell: Option<(usize, usize)>) {
        self.text.push(c);
        self.cells.push(cell);
    }

    /// The text of code points `chars`.
    fn slice(&self, chars: Range<usize>) -> String {
        self.text
            .chars()
            .skip(chars.start)
            .take(chars.end.saturating_sub(chars.start))
            .collect()
    }
}

/// What a reply row is.
enum Block {
    /// Not part of the prose: the start of the reply, a status line, a
    /// timestamp.
    None,
    Prose,
    /// A tool block or its output.
    Tool,
}

fn is_dot(c: char) -> bool {
    c == '●' || c == '⏺'
}

fn is_box(c: char) -> bool {
    matches!(
        c,
        '│' | '┃'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '─'
            | '━'
            | '╭'
            | '╮'
            | '╯'
            | '╰'
    )
}

/// Whether `rest`, a row's text from its first ink, starts a list item:
/// `- `, `* `, `• `, or a number or letter and `.` or `)` and a space.
fn starts_item(rest: &[char]) -> bool {
    match rest {
        ['-' | '*' | '•' | '◦', ' ', ..] => true,
        _ => {
            let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            n > 0 && matches!(rest.get(n..n + 2), Some(['.' | ')', ' ']))
        }
    }
}

/// The prose of the reply in `rows` at `reply`, its cells counted on a
/// screen `ncols` wide.
fn prose(rows: &[Vec<char>], reply: Range<usize>, ncols: usize) -> Reading {
    let mut reading = Reading::default();
    let mut block = Block::None;
    let mut gap = false;
    for r in reply {
        let Some(row) = rows.get(r) else {
            break;
        };
        let end = row.len() - row.iter().rev().take_while(|c| c.is_whitespace()).count();
        let Some(ink) = row[..end].iter().position(|c| !c.is_whitespace()) else {
            gap = true;
            continue;
        };
        let line: String = row[..end].iter().collect();
        let mut from = ink;
        let mut paragraph = gap;
        if ink == 0 && is_dot(row[0]) {
            if super::tool_header(&line).is_some() {
                block = Block::Tool;
                continue;
            }
            block = Block::Prose;
            paragraph = true;
            from = 1 + row[1..end].iter().take_while(|c| c.is_whitespace()).count();
        } else if row[ink] == '⎿' {
            block = Block::Tool;
            continue;
        } else if ink == 0 || ink >= ncols / 3 {
            // A status line (`✻ Worked for 8s`), a timestamp at the right,
            // or something else that is not the reply's text.
            block = Block::None;
            continue;
        } else if row[ink..end].iter().any(|c| is_box(*c)) {
            // A table: kept in its block, but not scored.
            gap = true;
            continue;
        } else if starts_item(&row[ink..end]) {
            paragraph = true;
        }
        gap = false;
        if !matches!(block, Block::Prose) {
            continue;
        }
        if !reading.text.is_empty() {
            if paragraph {
                reading.push('\n', None);
                reading.push('\n', None);
            } else {
                reading.push(' ', None);
            }
        }
        let mut space = false;
        for (col, c) in row.iter().enumerate().take(end).skip(from) {
            if c.is_whitespace() {
                if !space {
                    reading.push(' ', Some((r, col)));
                }
                space = true;
            } else {
                reading.push(*c, Some((r, col)));
                space = false;
            }
        }
    }
    reading
}

/// The prose of the newest reply on `screen`, when there is one.
fn read_screen(screen: &Screen) -> Option<Arc<Reading>> {
    let reply = screen.last_reply_rows()?;
    let rows: Vec<Vec<char>> = screen.rows.iter().map(|row| row.text.clone()).collect();
    let mut reading = prose(&rows, reply, screen.ncols);
    reading.working = screen.working();
    (!reading.text.is_empty()).then(|| Arc::new(reading))
}

/// Whether `reading` is worth a request: settled, and long enough.
fn worth_scoring(reading: &Reading) -> bool {
    !reading.working && reading.words() >= MIN_WORDS && reading.text.chars().count() <= MAX_CHARS
}

// ------------------------------------------------------------------ Marks

/// The cells of code points `chars` of a reading whose code points are
/// `text` and whose cells are `cells`, a column range per row. A space no
/// later code point of `chars` shares a row with is not filled, so a
/// sentence that ends a row stops at its last ink. One pass from the end,
/// so a reply of `MAX_CHARS` costs as little as a short one.
fn cell_runs(
    text: &[char],
    cells: &[Option<(usize, usize)>],
    chars: Range<usize>,
) -> Vec<(usize, Range<usize>)> {
    let end = chars.end.min(cells.len()).min(text.len());
    let start = chars.start.min(end);
    // Each filled cell, from the last back.
    let mut filled: Vec<(usize, usize)> = Vec::with_capacity(end - start);
    let mut rows_after: HashSet<usize> = HashSet::new();
    for i in (start..end).rev() {
        let Some((row, col)) = cells[i] else {
            continue;
        };
        if text[i] != ' ' || rows_after.contains(&row) {
            filled.push((row, col));
        }
        rows_after.insert(row);
    }
    let mut runs: Vec<(usize, Range<usize>)> = vec![];
    for (row, col) in filled.into_iter().rev() {
        match runs.last_mut() {
            Some((r, cols)) if *r == row => {
                cols.start = cols.start.min(col);
                cols.end = cols.end.max(col + 1);
            }
            _ => runs.push((row, col..col + 1)),
        }
    }
    runs
}

/// The low half of a mark's id: the sentence's index. The high half is the
/// reading's `text_key`, so a click on a mark drawn for one reply is not
/// taken for the sentence of that index in the reply on screen by then.
fn mark_id(text_key: u32, sentence: usize) -> u64 {
    (u64::from(text_key) << 32) | (sentence as u64 & 0xffff_ffff)
}

/// The reading's key in its marks' ids: a hash of its text.
fn text_key(text: &str) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish() as u32
}

/// The sentence a click on mark `id` names in a reading whose text has the
/// key `text_key`; `None` when the mark was drawn for another reading.
fn clicked_sentence(id: u64, text_key: u32) -> Option<usize> {
    ((id >> 32) as u32 == text_key).then(|| (id & 0xffff_ffff) as usize)
}

/// The marks of `sentences` over `reading`: a fill per sentence per row,
/// its id the reading's key and the sentence's index (`mark_id`); only
/// flagged sentences take clicks.
fn marks(reading: &Reading, sentences: &[Sentence]) -> Vec<Mark> {
    let text: Vec<char> = reading.text.chars().collect();
    let key = text_key(&reading.text);
    let mut marks = vec![];
    for (i, sentence) in sentences.iter().enumerate() {
        let (rgb, alpha) = sentence.band.fill();
        for (row, cols) in cell_runs(&text, &reading.cells, sentence.chars.clone()) {
            marks.push(Mark {
                id: mark_id(key, i),
                row,
                cols,
                rgb,
                alpha,
                style: MarkStyle::Fill,
                clickable: sentence.band.flagged(),
            });
        }
    }
    marks
}

/// The passage a click on sentence `index` asks to rewrite: that sentence
/// and the flagged sentences next to it, up to a paragraph break.
fn passage(reading: &Reading, sentences: &[Sentence], index: usize) -> Option<String> {
    let clicked = sentences.get(index)?;
    if !clicked.band.flagged() {
        return None;
    }
    let joined = |a: &Sentence, b: &Sentence| {
        a.band.flagged()
            && b.band.flagged()
            && !reading.slice(a.chars.end..b.chars.start).contains('\n')
    };
    let mut first = index;
    while first > 0 && joined(&sentences[first - 1], &sentences[first]) {
        first -= 1;
    }
    let mut last = index;
    while last + 1 < sentences.len() && joined(&sentences[last], &sentences[last + 1]) {
        last += 1;
    }
    let text = reading.slice(sentences[first].chars.start..sentences[last].chars.end);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The rewrite prompt `template` with `passage` put at `{passage}`, or after
/// it when it has no place for it.
fn rewrite_prompt(template: &str, passage: &str) -> String {
    if template.contains("{passage}") {
        template.replace("{passage}", passage)
    } else {
        format!("{}\n\n{}", template.trim_end(), passage)
    }
}

// ----------------------------------------------------------------- Scorer

#[derive(Deserialize)]
struct WireSentence {
    start: usize,
    end: usize,
    score: f64,
    band: String,
}

#[derive(Deserialize)]
struct WireAnswer {
    id: Option<u64>,
    sentences: Option<Vec<WireSentence>>,
    error: Option<String>,
}

/// One line the scorer printed: the request id it answers (`None` for an
/// error about a line that was not a request) and what it made of the text.
/// `None` for a line that is no answer at all.
fn parse_answer(line: &str) -> Option<(Option<u64>, Scored)> {
    let answer: WireAnswer = serde_json::from_str(line.trim()).ok()?;
    let scored = match (answer.sentences, answer.error) {
        (_, Some(error)) => Scored::Failed(error),
        (Some(sentences), None) => Scored::Sentences(
            sentences
                .into_iter()
                .filter(|s| s.end > s.start)
                .filter_map(|s| {
                    Some(Sentence {
                        chars: s.start..s.end,
                        score: s.score,
                        band: Band::parse(&s.band)?,
                    })
                })
                .collect(),
        ),
        (None, None) => return None,
    };
    Some((answer.id, scored))
}

/// The request line for text `text`.
fn request_line(id: u64, text: &str) -> String {
    serde_json::json!({ "id": id, "text": text }).to_string()
}

/// The scorer's book: what each pane wants scored, the one request out, the
/// answers kept, and when the child may be started again. Pure: the feature
/// feeds it the time, the lines the child prints and its closes, and does
/// what it asks.
#[derive(Default)]
struct Book {
    wanted: HashMap<PaneId, String>,
    pending: Option<(u64, String, Instant)>,
    next_id: u64,
    scores: HashMap<String, Scored>,
    order: VecDeque<String>,
    /// Closes in a row with no answer between.
    closes: u32,
    retry_at: Option<Instant>,
}

impl Book {
    /// Pane `pane` shows `text` now, `None` when it shows nothing worth a
    /// request.
    fn want(&mut self, pane: PaneId, text: Option<&str>) {
        match text {
            Some(text) if !self.scores.contains_key(text) => {
                if self.wanted.get(&pane).map(String::as_str) != Some(text) {
                    self.wanted.insert(pane, text.to_string());
                }
            }
            _ => {
                self.wanted.remove(&pane);
            }
        }
    }

    fn forget(&mut self, pane: PaneId) {
        self.wanted.remove(&pane);
    }

    fn stopped(&self) -> bool {
        self.closes >= MAX_STARTS
    }

    /// Whether the child may be started at `now`.
    fn may_start(&self, now: Instant) -> bool {
        !self.stopped() && self.retry_at.map_or(true, |at| now >= at)
    }

    /// The request to send at `now`, if one is due and none is out: the
    /// text of the lowest numbered pane that wants one.
    fn next_request(&mut self, now: Instant) -> Option<(u64, String)> {
        if let Some((_, text, at)) = &self.pending {
            if now.saturating_duration_since(*at) < REQUEST_LIMIT {
                return None;
            }
            let text = text.clone();
            self.pending = None;
            self.keep(text, Scored::Failed("no answer in time".to_string()));
        }
        let mut panes: Vec<&PaneId> = self.wanted.keys().collect();
        panes.sort();
        let text = panes
            .into_iter()
            .map(|pane| &self.wanted[pane])
            .find(|text| !self.scores.contains_key(*text))?
            .clone();
        self.next_id += 1;
        self.pending = Some((self.next_id, text.clone(), now));
        Some((self.next_id, text))
    }

    fn keep(&mut self, text: String, scored: Scored) {
        self.wanted.retain(|_, t| *t != text);
        if self.scores.insert(text.clone(), scored).is_none() {
            self.order.push_back(text);
        }
        while self.order.len() > KEEP_SCORES {
            if let Some(old) = self.order.pop_front() {
                self.scores.remove(&old);
            }
        }
    }

    /// The child printed `line`; whether it answered the request out.
    fn answered(&mut self, line: &str) -> bool {
        let Some((id, scored)) = parse_answer(line) else {
            return false;
        };
        let Some((out, _, _)) = &self.pending else {
            return false;
        };
        // An error with no id is about a line that was not a request, which
        // can only be the one out.
        if id.map_or(false, |id| id != *out) {
            return false;
        }
        let (_, text, _) = self.pending.take().expect("a request is out");
        if matches!(scored, Scored::Sentences(_)) {
            self.closes = 0;
            self.retry_at = None;
        }
        self.keep(text, scored);
        true
    }

    /// The child closed at `now`: the request out is asked again from a new
    /// child, after a wait that doubles with each close.
    fn closed(&mut self, now: Instant) {
        self.pending = None;
        self.closes += 1;
        let wait = RESTART_AFTER * 2u32.pow(self.closes.saturating_sub(1).min(6));
        self.retry_at = Some(now + wait);
    }

    /// Forgets the answer for `text` and the closes, for a new try.
    fn again(&mut self, pane: PaneId, text: &str) {
        if self.scores.remove(text).is_some() {
            self.order.retain(|t| t != text);
        }
        if self.pending.as_ref().map_or(false, |(_, t, _)| t == text) {
            self.pending = None;
        }
        self.closes = 0;
        self.retry_at = None;
        self.wanted.insert(pane, text.to_string());
    }

    /// What the badge says for a pane showing `text`.
    fn state_of(&self, text: &str) -> Option<String> {
        match self.scores.get(text) {
            Some(Scored::Sentences(sentences)) => {
                let flagged = sentences.iter().filter(|s| s.band.flagged()).count();
                (flagged > 0).then(|| format!("Voice: {flagged} flagged"))
            }
            Some(Scored::Failed(_)) => Some("Voice: not scored".to_string()),
            None if self.stopped() => Some("Voice: scorer stopped".to_string()),
            None if self.pending.as_ref().map_or(false, |(_, t, _)| t == text) => {
                Some("Voice: scoring".to_string())
            }
            None if self.wanted.values().any(|t| t == text) => {
                Some("Voice: waiting to score".to_string())
            }
            None => None,
        }
    }
}

/// The running scorer: the child, its command, and which start it is, so a
/// close from a child already ended is not taken for the new one's.
#[derive(Default)]
struct Child {
    child: Option<LineChild>,
    command: String,
    generation: u64,
}

lazy_static::lazy_static! {
    static ref BOOK: Mutex<Book> = Mutex::new(Book::default());
    static ref CHILD: Mutex<Child> = Mutex::new(Child::default());
}

static READINGS: ScreenCache<Option<Arc<Reading>>> = ScreenCache::new();
static NOTICES: Notices = Notices::new(NOTICE_FOR);

fn book() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
}

fn child() -> MutexGuard<'static, Child> {
    CHILD.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the child printed or that it closed, on the GUI thread.
fn on_child(generation: u64, event: ChildEvent) {
    if child().generation != generation {
        return;
    }
    match event {
        ChildEvent::Line(line) => {
            if book().answered(&line) {
                refresh_windows();
            } else {
                log::debug!("Loupe voice_light: scorer line not taken: {line}");
            }
        }
        ChildEvent::Closed => {
            log::warn!("Loupe voice_light: the scorer closed");
            child().child = None;
            book().closed(Instant::now());
            refresh_windows();
        }
    }
}

/// Sends the request due, starting the scorer when it is not running.
fn pump(now: Instant) {
    let command = config::configuration()
        .loupe_trial_voice_light_scorer_command
        .clone();
    let mut running = child();
    if running.child.is_some() && running.command != command {
        running.generation += 1;
        running.child = None;
    }
    if running.child.as_mut().map_or(false, |c| !c.is_running()) {
        // Its close is on the way; wait for it.
        return;
    }
    let mut book = book();
    if book.pending.is_some() && running.child.is_none() {
        book.pending = None;
    }
    if running.child.is_none() {
        if book.wanted.is_empty() || !book.may_start(now) || command.trim().is_empty() {
            return;
        }
        running.generation += 1;
        let generation = running.generation;
        match LineChild::start(&command, move |event| on_child(generation, event)) {
            Ok(started) => {
                running.child = Some(started);
                running.command = command;
            }
            Err(err) => {
                log::warn!("Loupe voice_light: cannot start the scorer: {err:#}");
                book.closed(now);
                return;
            }
        }
    }
    let Some((id, text)) = book.next_request(now) else {
        return;
    };
    let sent = running
        .child
        .as_mut()
        .map(|c| c.send_line(&request_line(id, &text)));
    if let Some(Err(err)) = sent {
        log::warn!("Loupe voice_light: cannot write to the scorer: {err:#}");
        running.generation += 1;
        running.child = None;
        book.closed(now);
    }
    drop(book);
    drop(running);
    refresh_windows();
}

/// Ends the scorer and forgets every pane.
fn end() {
    {
        let mut running = child();
        running.generation += 1;
        running.child = None;
    }
    *book() = Book::default();
}

/// Shows that the rewrite prompt for pane `pane` was not sent.
fn not_sent(pane: PaneId, refusal: Refusal) {
    log::info!("Loupe voice_light: pane {pane}: not sent: {refusal:?}");
    NOTICES.show(
        pane,
        format!("Voice: not sent, {}", refusal.words()),
        Instant::now(),
    );
    refresh_windows();
}

/// Asks the session in pane `pane` to rewrite `passage`.
fn ask_rewrite(pane: PaneId, passage: &str) {
    let template = config::configuration()
        .loupe_trial_voice_light_rewrite_prompt
        .clone();
    let prompt = rewrite_prompt(&template, passage);
    if let Err(refusal) = send_prompt(pane, &prompt, move |result| {
        if let Err(refusal) = result {
            not_sent(pane, refusal);
        }
    }) {
        not_sent(pane, refusal);
    }
}

/// The prose on pane `pane`'s screen and the answer for it, as last drawn.
fn scored_of(pane: PaneId) -> Option<(Arc<Reading>, Vec<Sentence>)> {
    let reading = READINGS.latest(pane)??;
    match book().scores.get(&reading.text) {
        Some(Scored::Sentences(sentences)) => Some((reading.clone(), sentences.clone())),
        _ => None,
    }
}

pub struct VoiceLight;
pub static FEATURE: VoiceLight = VoiceLight;

impl Feature for VoiceLight {
    fn name(&self) -> &'static str {
        NAME
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_voice_light
    }

    fn actions(&self) -> &'static [ActionSpec] {
        ACTIONS
    }

    fn on_action(&self, action: &str, ctx: &mut ActionContext) {
        let Some(pane) = ctx.pane else {
            return;
        };
        let now = Instant::now();
        match action {
            "voice_light.score" => {
                let reading = READINGS.get(pane, read_screen).flatten();
                match reading {
                    Some(reading) if worth_scoring(&reading) => {
                        book().again(pane, &reading.text);
                        pump(now);
                    }
                    Some(reading) if reading.working => {
                        NOTICES.show(pane, "Voice: the reply is not done".to_string(), now)
                    }
                    Some(_) => NOTICES.show(pane, "Voice: too short to score".to_string(), now),
                    None => NOTICES.show(pane, "Voice: no reply on screen".to_string(), now),
                }
                refresh_windows();
            }
            "voice_light.rewrite_selection" => match ctx.selection_text(pane) {
                Some(text) if !text.trim().is_empty() => ask_rewrite(pane, text.trim()),
                _ => {
                    NOTICES.show(pane, "Voice: nothing selected".to_string(), now);
                    refresh_windows();
                }
            },
            _ => {}
        }
    }

    fn pane_marks(&self, pane: PaneId) -> Vec<Mark> {
        let state = session(pane).state;
        if state == SessionState::NoSession {
            // A shell or an editor is not a reply: nothing is read or scored.
            book().forget(pane);
            return vec![];
        }
        let Some(reading) = READINGS.get(pane, read_screen).flatten() else {
            book().forget(pane);
            return vec![];
        };
        let mut book = book();
        let busy = state == SessionState::Working;
        let wanted = (worth_scoring(&reading) && !busy).then_some(reading.text.as_str());
        book.want(pane, wanted);
        match book.scores.get(&reading.text) {
            Some(Scored::Sentences(sentences)) => marks(&reading, sentences),
            _ => vec![],
        }
    }

    fn on_click(&self, hit: &Hit, _ctx: &mut ActionContext) {
        let Some(pane) = hit.pane else {
            return;
        };
        let Some((reading, sentences)) = scored_of(pane) else {
            return;
        };
        let Some(index) = clicked_sentence(hit.mark, text_key(&reading.text)) else {
            log::info!("Loupe voice_light: pane {pane}: the reply changed under the click");
            return;
        };
        if let Some(text) = passage(&reading, &sentences, index) {
            ask_rewrite(pane, &text);
        }
    }

    fn on_tick(&self, tick: &Tick) {
        pump(tick.now);
        if NOTICES.expire(tick.now) {
            refresh_windows();
        }
    }

    fn on_pane_closed(&self, pane: PaneId) {
        READINGS.forget(pane);
        NOTICES.forget(pane);
        book().forget(pane);
    }

    fn on_off(&self) {
        end();
    }

    fn tab_badge(&self, _tab: TabId, panes: &[PaneId]) -> Option<Badge> {
        if let Some(text) = NOTICES.text(panes, Instant::now()) {
            return Some(Badge {
                text,
                color: Some(NOTICE_COLOR.to_string()),
            });
        }
        let book = book();
        panes.iter().find_map(|pane| {
            let reading = READINGS.latest(*pane)??;
            let text = book.state_of(&reading.text)?;
            let color = text.ends_with("flagged").then(|| FLAGGED_COLOR.to_string());
            Some(Badge { text, color })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures::screen;
    use crate::panels::RowView;

    fn fixture(name: &str) -> Screen {
        Screen::from_rows(screen(name), 120, &[])
    }

    /// The one-line fixture with its reply, row 8, made `reply`, the rows
    /// after it in place of the blank rows below.
    fn with_reply(reply: &[&str]) -> Screen {
        let mut rows = screen("one-line");
        for (i, text) in reply.iter().enumerate() {
            rows[8 + i] = RowView::plain(text, 120);
        }
        Screen::from_rows(rows, 120, &[])
    }

    fn text_of(screen: &Screen) -> Option<String> {
        read_screen(screen).map(|r| r.text.clone())
    }

    fn sentence(chars: Range<usize>, band: Band) -> Sentence {
        Sentence {
            chars,
            score: 0.5,
            band,
        }
    }

    #[test]
    fn the_fixture_replies_are_read_without_their_tool_blocks() {
        assert_eq!(text_of(&fixture("one-line")).as_deref(), Some("ok"));
        assert_eq!(text_of(&fixture("tmux")).as_deref(), Some("ok"));
        assert_eq!(text_of(&fixture("cutoff")).as_deref(), Some("ok"));
        // `Listed 1 directory`, a folded tool block, is not prose.
        assert_eq!(text_of(&fixture("tool-call")).as_deref(), Some("done"));
        // Two Bash blocks, a Read, an Update with its diff and the
        // timestamp row come before the reply's one word.
        assert_eq!(text_of(&fixture("diff")).as_deref(), Some("done"));
        assert_eq!(text_of(&fixture("multiline-paste")), None);
    }

    #[test]
    fn a_reply_word_maps_to_its_cells() {
        let reading = read_screen(&fixture("diff")).unwrap();
        assert_eq!(
            reading.cells,
            vec![Some((31, 2)), Some((31, 3)), Some((31, 4)), Some((31, 5))]
        );
        assert!(!reading.working);
        assert!(!worth_scoring(&reading));
    }

    #[test]
    fn paragraphs_items_tools_and_tables_are_told_apart() {
        let screen = with_reply(&[
            "● The first paragraph runs over",
            "  two rows of the screen.",
            "",
            "  A second paragraph.",
            "  - an item",
            "  - another   item",
            "",
            "● Bash(ls)",
            "  ⎿  notes.txt",
            "     more output",
            "",
            "  ┌─────┬─────┐",
            "  │ a   │ b   │",
            "  └─────┴─────┘",
            "● After the tool.",
            "",
            "✻ Worked for 3s · done 1:40 PM",
        ]);
        assert_eq!(
            text_of(&screen).as_deref(),
            Some(
                "The first paragraph runs over two rows of the screen.\n\n\
                 A second paragraph.\n\n- an item\n\n- another item\n\nAfter the tool."
            )
        );
    }

    #[test]
    fn list_items_are_found_by_their_markers() {
        let item = |s: &str| starts_item(&s.chars().collect::<Vec<_>>());
        assert!(item("- a"));
        assert!(item("12. a"));
        assert!(item("3) a"));
        assert!(!item("2026 was a year"));
        assert!(!item("-flag"));
    }

    #[test]
    fn a_sentence_is_filled_row_by_row_and_only_flagged_ones_take_clicks() {
        let screen = with_reply(&["● One two three. Four five", "  six seven."]);
        let reading = read_screen(&screen).unwrap();
        assert_eq!(reading.text, "One two three. Four five six seven.");
        let sentences = vec![
            sentence(0..14, Band::Human),
            sentence(15..35, Band::Generated),
        ];
        let marks = marks(&reading, &sentences);
        let key = text_key(&reading.text);
        let laid: Vec<(Option<usize>, usize, Range<usize>, bool)> = marks
            .iter()
            .map(|m| {
                (
                    clicked_sentence(m.id, key),
                    m.row,
                    m.cols.clone(),
                    m.clickable,
                )
            })
            .collect();
        assert_eq!(
            laid,
            vec![
                (Some(0), 8, 2..16, false),
                (Some(1), 8, 17..26, true),
                (Some(1), 9, 2..12, true)
            ]
        );
        assert_eq!(marks[1].rgb, Band::Generated.fill().0);
        // A mark drawn for this reply names no sentence of another.
        let other = text_key("Another reply on screen by the time of the click.");
        assert_ne!(other, key);
        assert_eq!(clicked_sentence(marks[1].id, other), None);
    }

    /// `cell_runs` as it was first written, a scan to the end for each
    /// space: the reference the one pass must match.
    fn cell_runs_by_scan(reading: &Reading, chars: Range<usize>) -> Vec<(usize, Range<usize>)> {
        let mut runs: Vec<(usize, Range<usize>)> = vec![];
        let end = chars.end.min(reading.cells.len());
        let start = chars.start.min(end);
        for (i, cell) in reading.cells[start..end].iter().enumerate() {
            let Some((row, col)) = *cell else {
                continue;
            };
            if reading.text.chars().nth(start + i) == Some(' ')
                && reading.cells[start + i + 1..end]
                    .iter()
                    .all(|c| c.map_or(true, |(r, _)| r != row))
            {
                continue;
            }
            match runs.last_mut() {
                Some((r, cols)) if *r == row => cols.end = cols.end.max(col + 1),
                _ => runs.push((row, col..col + 1)),
            }
        }
        runs
    }

    #[test]
    fn a_long_reply_is_filled_in_one_pass_as_by_the_scan() {
        // A reply of many rows, words of varied length, a paragraph break
        // now and then, read as prose reads a screen.
        let words = [
            "the", "session", "wrote", "a", "fairly", "long", "reply", "here.",
        ];
        let mut rows: Vec<Vec<char>> = vec![];
        let mut row = String::from("● ");
        for i in 0..1500 {
            let word = words[i % words.len()];
            if row.len() + word.len() + 1 > 78 {
                rows.push(row.chars().collect());
                row = String::from("  ");
                if i % 97 == 0 {
                    rows.push(vec![]);
                }
            }
            row.push_str(word);
            row.push(' ');
        }
        rows.push(row.chars().collect());
        let reading = prose(&rows, 0..rows.len(), 80);
        let text: Vec<char> = reading.text.chars().collect();
        assert!(text.len() > 5000, "{}", text.len());
        let mut start = 0;
        let mut checked = 0;
        for (i, c) in text.iter().enumerate() {
            if *c == '.' || i + 1 == text.len() {
                let end = (i + 2).min(text.len());
                assert_eq!(
                    cell_runs(&text, &reading.cells, start..end),
                    cell_runs_by_scan(&reading, start..end),
                    "sentence {start}..{end}"
                );
                start = end;
                checked += 1;
            }
        }
        assert!(checked > 100, "{}", checked);
        // Ranges past the end are cut to it.
        assert_eq!(
            cell_runs(&text, &reading.cells, 0..usize::MAX),
            cell_runs_by_scan(&reading, 0..usize::MAX)
        );
    }

    #[test]
    fn a_click_asks_for_the_flagged_run_in_its_paragraph() {
        let screen = with_reply(&["● Alpha one. Beta two. Gamma three.", "", "  Delta four."]);
        let reading = read_screen(&screen).unwrap();
        assert_eq!(
            reading.text,
            "Alpha one. Beta two. Gamma three.\n\nDelta four."
        );
        let sentences = vec![
            sentence(0..10, Band::Human),
            sentence(11..20, Band::Edited),
            sentence(21..33, Band::Generated),
            sentence(35..46, Band::Generated),
        ];
        assert_eq!(
            passage(&reading, &sentences, 1).as_deref(),
            Some("Beta two. Gamma three.")
        );
        assert_eq!(
            passage(&reading, &sentences, 3).as_deref(),
            Some("Delta four.")
        );
        assert_eq!(passage(&reading, &sentences, 0), None);
        assert_eq!(passage(&reading, &sentences, 9), None);
    }

    #[test]
    fn the_rewrite_prompt_holds_the_passage() {
        assert_eq!(
            rewrite_prompt("Rewrite:\n\n{passage}", "It is."),
            "Rewrite:\n\nIt is."
        );
        assert_eq!(
            rewrite_prompt("Rewrite this. ", "It is."),
            "Rewrite this.\n\nIt is."
        );
        let default = config::Config::default_config().loupe_trial_voice_light_rewrite_prompt;
        assert!(default.contains("voice-digest.md"));
        assert!(default.contains("{passage}"));
    }

    #[test]
    fn the_scorers_answers_are_read() {
        // An answer as score.py --serve gave it on the iMac.
        let line = r#"{"id": 1, "sentences": [{"start": 0, "end": 52, "score": 0.1311, "band": "ai_edited"}, {"start": 53, "end": 84, "score": 0.02, "band": "human_written"}]}"#;
        assert_eq!(
            parse_answer(line),
            Some((
                Some(1),
                Scored::Sentences(vec![
                    Sentence {
                        chars: 0..52,
                        score: 0.1311,
                        band: Band::Edited
                    },
                    Sentence {
                        chars: 53..84,
                        score: 0.02,
                        band: Band::Human
                    },
                ])
            ))
        );
        assert_eq!(
            parse_answer(r#"{"id": null, "error": "not JSON: x"}"#),
            Some((None, Scored::Failed("not JSON: x".to_string())))
        );
        assert_eq!(parse_answer("ready: model on cpu"), None);
        assert_eq!(parse_answer(r#"{"id": 2}"#), None);
        let request = request_line(3, "a\nb \"c\"");
        assert!(!request.contains('\n'));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&request).unwrap(),
            serde_json::json!({"id": 3, "text": "a\nb \"c\""})
        );
    }

    #[test]
    fn the_book_sends_one_request_at_a_time_and_keeps_the_answer() {
        let t0 = Instant::now();
        let mut book = Book::default();
        book.want(2, Some("second"));
        book.want(1, Some("first"));
        assert_eq!(book.next_request(t0), Some((1, "first".to_string())));
        assert_eq!(book.next_request(t0), None);
        assert_eq!(book.state_of("first").as_deref(), Some("Voice: scoring"));
        assert_eq!(
            book.state_of("second").as_deref(),
            Some("Voice: waiting to score")
        );
        // An answer to another id is not this one's.
        assert!(!book.answered(r#"{"id": 9, "sentences": []}"#));
        assert!(book.answered(
            r#"{"id": 1, "sentences": [{"start": 0, "end": 5, "score": 0.9, "band": "ai_generated"}]}"#
        ));
        assert_eq!(book.state_of("first").as_deref(), Some("Voice: 1 flagged"));
        // A text scored is not wanted again.
        book.want(1, Some("first"));
        assert_eq!(book.next_request(t0), Some((2, "second".to_string())));
        assert!(book.answered(r#"{"id": null, "error": "not JSON"}"#));
        assert_eq!(
            book.state_of("second").as_deref(),
            Some("Voice: not scored")
        );
        assert_eq!(book.next_request(t0), None);
    }

    #[test]
    fn a_request_with_no_answer_in_time_fails() {
        let t0 = Instant::now();
        let mut book = Book::default();
        book.want(1, Some("slow"));
        assert!(book.next_request(t0).is_some());
        assert_eq!(
            book.next_request(t0 + REQUEST_LIMIT - Duration::from_secs(1)),
            None
        );
        assert_eq!(book.next_request(t0 + REQUEST_LIMIT), None);
        assert_eq!(book.state_of("slow").as_deref(), Some("Voice: not scored"));
    }

    #[test]
    fn a_closing_scorer_is_started_again_later_and_then_not_at_all() {
        let t0 = Instant::now();
        let mut book = Book::default();
        book.want(1, Some("text"));
        assert!(book.may_start(t0));
        assert!(book.next_request(t0).is_some());
        book.closed(t0);
        assert!(book.pending.is_none());
        assert!(!book.may_start(t0 + Duration::from_secs(4)));
        assert!(book.may_start(t0 + RESTART_AFTER));
        // The text is asked again from the new child.
        assert_eq!(
            book.next_request(t0 + RESTART_AFTER),
            Some((2, "text".to_string()))
        );
        book.closed(t0);
        assert!(!book.may_start(t0 + RESTART_AFTER));
        assert!(book.may_start(t0 + RESTART_AFTER * 2));
        book.closed(t0);
        book.closed(t0);
        assert!(book.stopped());
        assert!(!book.may_start(t0 + Duration::from_secs(3600)));
        assert_eq!(
            book.state_of("text").as_deref(),
            Some("Voice: scorer stopped")
        );
        // Scoring again starts afresh.
        book.again(1, "text");
        assert!(book.may_start(t0));
    }

    #[test]
    fn scoring_again_forgets_the_answer() {
        let t0 = Instant::now();
        let mut book = Book::default();
        book.want(1, Some("text"));
        book.next_request(t0);
        assert!(book.answered(r#"{"id": 1, "sentences": []}"#));
        assert_eq!(book.state_of("text"), None);
        book.again(1, "text");
        assert_eq!(book.next_request(t0), Some((2, "text".to_string())));
    }

    #[test]
    fn a_pane_that_shows_nothing_worth_scoring_wants_nothing() {
        let mut book = Book::default();
        book.want(1, Some("text"));
        book.want(1, None);
        assert_eq!(book.next_request(Instant::now()), None);
    }

    #[test]
    fn the_switch_offers_its_actions_and_a_scorer() {
        let names: Vec<&str> = FEATURE.actions().iter().map(|a| a.name).collect();
        assert_eq!(
            names,
            ["voice_light.score", "voice_light.rewrite_selection"]
        );
        let config = config::Config::default_config();
        assert!(!FEATURE.enabled(&config));
        assert!(config
            .loupe_trial_voice_light_scorer_command
            .contains("score.py --serve"));
    }
}
