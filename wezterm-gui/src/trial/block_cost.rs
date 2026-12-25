//! Block cost (`loupe_trial_block_cost`): each tool block in a session's
//! view shows, after its first row, what it cost: how long it ran and the
//! tokens it added, as a label (`8.4s · 4.1k tok`) and a small bar whose
//! length grows with the time (red where the call failed). A call still
//! running shows how long it has run so far.
//!
//! Claude Code draws a tool call two ways. A call shown on its own has a
//! header row, `● Bash(ls -la)` (`tool_header`), matched to its call in the
//! transcript (`pane_transcript`) by its name and argument
//! (`ToolCall::shown_by`). A run of reads and searches is folded into one
//! summary row, `Read 3 files, listed 1 directory · 1 failed`
//! (`group_line`); it is matched to as many calls in a row as it counts,
//! of tools that fit its words and with as many failures, and shows their
//! time from the first start to the last end and their tokens added
//! together. The rows are matched from the bottom of the screen up, each to
//! calls older than the one below it, so a command run twice is matched to
//! the right run. A row that matches no call (an MCP tool's header, a
//! summary whose counts do not add up) shows nothing.
//!
//! The tokens are a call's share of what its results added to the session's
//! context: the next reply's input, cached or not, less all of the asking
//! reply, divided among the asking reply's calls. A call whose results no
//! reply has read yet shows its time alone.

use super::{
    pane_transcript, session, tool_header, Feature, Mark, MarkStyle, Screen, ScreenCache,
    SessionState, ToolCall, ToolHeader, Transcript,
};
use crate::panels::PanelKind;
use chrono::{DateTime, Utc};
use config::Config;
use mux::pane::PaneId;
use std::sync::{Arc, Mutex};

pub struct BlockCost;
pub static FEATURE: BlockCost = BlockCost;

/// The colors: the label's fill, the bar of a call that worked, the bar of
/// one that failed.
const LABEL_RGB: (u8, u8, u8) = (60, 60, 60);
const LABEL_ALPHA: f32 = 0.85;
const BAR_RGB: (u8, u8, u8) = (97, 175, 239);
const FAILED_RGB: (u8, u8, u8) = (224, 108, 117);
const BAR_ALPHA: f32 = 0.8;

/// The longest bar, in cells, and how many cells each doubling of the time
/// adds: 1 s is about 2 cells, 10 s 5, a minute 8, ten minutes 12.
const BAR_MOST_CELLS: usize = 12;
const BAR_CELLS_PER_DOUBLING: f64 = 1.25;

/// How many of the newest calls a row is looked for among, and how far back
/// from the call below it a summary row's run may start.
const CALLS_LOOKED_AT: usize = 400;
const GROUP_REACH: usize = 60;

/// The kinds of work a summary row counts, each with the tools it may be:
/// read from Claude Code 2.1 screens for `Listed`, `Edited`, `searched for`
/// and `read` (`panels/fixtures/diff.log`, `tool-call.log`), where a Bash
/// call that runs `find` or `ls` counts as a search or a listing; the
/// rest are guesses. Bash fits every kind.
const GROUP_VERBS: [(&str, &[&str]); 9] = [
    ("read", &["Read", "NotebookRead"]),
    ("listed", &["LS", "Glob"]),
    ("searched for", &["Grep", "Glob", "ToolSearch"]),
    ("edited", &["Edit", "MultiEdit", "NotebookEdit", "Write"]),
    ("updated", &["Edit", "MultiEdit", "NotebookEdit", "Write"]),
    ("wrote", &["Write"]),
    ("created", &["Write"]),
    ("ran", &[]),
    ("fetched", &["WebFetch", "WebSearch"]),
];

/// The things a summary row counts.
const GROUP_NOUNS: [&str; 14] = [
    "file",
    "files",
    "directory",
    "directories",
    "pattern",
    "patterns",
    "command",
    "commands",
    "shell command",
    "shell commands",
    "page",
    "pages",
    "query",
    "queries",
];

/// A summary row: how many calls of each kind it folds, and how many of
/// them failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub counts: Vec<(&'static str, usize)>,
    pub failed: usize,
}

impl Group {
    fn calls(&self) -> usize {
        self.counts.iter().map(|(_, n)| n).sum()
    }

    /// Whether `calls` are what this row folds: as many as it counts, each
    /// of a tool one of its kinds may be, with as many failures.
    fn fits(&self, calls: &[&ToolCall]) -> bool {
        let tools = |verb: &str| {
            GROUP_VERBS
                .iter()
                .find(|(v, _)| *v == verb)
                .map_or(&[][..], |(_, tools)| *tools)
        };
        calls.len() == self.calls()
            && calls.iter().filter(|c| c.is_error).count() == self.failed
            && calls.iter().all(|call| {
                call.name == "Bash"
                    || self
                        .counts
                        .iter()
                        .any(|(verb, _)| tools(verb).contains(&call.name.as_str()))
            })
    }
}

/// The summary row `text` is, if it is one: kinds of work with their
/// counts, `Edited 1 file +1 -1, read 2 files`, then perhaps how many
/// failed, `· 1 failed`, and nothing else. A row of work still under way
/// (`Reading 1 file…`) is not one.
pub fn group_line(text: &str) -> Option<Group> {
    let text = text.trim_start();
    let text = text.strip_prefix(['●', '⏺']).unwrap_or(text).trim();
    let text = text
        .strip_suffix("(ctrl+o to expand)")
        .unwrap_or(text)
        .trim();
    if !text.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let mut parts = text.split(" · ");
    let clauses = parts.next()?;
    let failed = match parts.next() {
        Some(failed) => failed.strip_suffix(" failed")?.trim().parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let counts = clauses
        .split(", ")
        .map(group_clause)
        .collect::<Option<Vec<_>>>()?;
    Some(Group { counts, failed })
}

/// One kind of work of a summary row: `searched for 1 pattern`, `Edited 1
/// file +1 -1`.
fn group_clause(clause: &str) -> Option<(&'static str, usize)> {
    let lower = clause.trim().to_lowercase();
    let (verb, rest) = GROUP_VERBS
        .iter()
        .find_map(|(verb, _)| Some((*verb, lower.strip_prefix(verb)?.strip_prefix(' ')?)))?;
    let (count, rest) = rest.split_once(' ')?;
    let count: usize = count.parse().ok()?;
    // The lines an edit added and took out: `+1 -1`.
    let noun = rest
        .split(' ')
        .take_while(|word| !word.starts_with(['+', '-']))
        .collect::<Vec<_>>()
        .join(" ");
    let changes_only = rest[noun.len()..]
        .split_whitespace()
        .all(|w| w.len() > 1 && w.starts_with(['+', '-']) && w[1..].parse::<u64>().is_ok());
    (count > 0 && GROUP_NOUNS.contains(&noun.as_str()) && changes_only).then_some((verb, count))
}

/// How a tool block shows on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    Call(ToolHeader),
    Group(Group),
}

/// A tool block's first row on screen: its row, the column after its text,
/// and what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub row: usize,
    pub end: usize,
    pub shown: Shown,
}

/// The tool blocks on `screen`, top to bottom; the rows of Ben's prompts
/// and of the prompt box are not read.
fn blocks_on(screen: &Screen) -> Vec<Block> {
    let skipped: Vec<_> = screen
        .layout
        .iter()
        .flat_map(|layout| layout.zones.iter())
        .filter(|zone| matches!(zone.kind, PanelKind::Ben | PanelKind::PromptBox))
        .map(|zone| zone.rows.clone())
        .collect();
    screen
        .rows
        .iter()
        .enumerate()
        .filter(|(i, _)| !skipped.iter().any(|rows| rows.contains(i)))
        .filter_map(|(row, view)| {
            let text: String = view.text.iter().collect();
            let shown = match tool_header(&text) {
                Some(header) => Shown::Call(header),
                None => Shown::Group(group_line(&text)?),
            };
            let end = view.text.iter().rposition(|c| !c.is_whitespace())? + 1;
            Some(Block { row, end, shown })
        })
        .collect()
}

/// Which calls of `t` (by index) each of `blocks` shows, matched from the
/// bottom up, each block to calls older than those of the block below it;
/// a block that matches none is left out.
pub fn match_blocks(blocks: &[Block], t: &Transcript) -> Vec<(usize, Vec<usize>)> {
    let oldest = t.tools.len().saturating_sub(CALLS_LOOKED_AT);
    let mut below = t.tools.len();
    let mut matched = vec![];
    for (b, block) in blocks.iter().enumerate().rev() {
        let calls = match &block.shown {
            Shown::Call(header) => (oldest..below)
                .rev()
                .find(|i| t.tools[*i].shown_by(header))
                .map(|i| vec![i]),
            Shown::Group(group) => {
                let n = group.calls();
                let reach = below.saturating_sub(GROUP_REACH).max(oldest);
                (reach..below)
                    .rev()
                    .filter(|end| end + 1 >= n + reach)
                    .map(|end| end + 1 - n..end + 1)
                    .find(|run| group.fits(&t.tools[run.clone()].iter().collect::<Vec<_>>()))
                    .map(|run| run.collect())
            }
        };
        if let Some(calls) = calls {
            below = calls[0];
            matched.push((b, calls));
        }
    }
    matched.reverse();
    matched
}

/// What a block cost.
#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    /// How long it ran, or has run so far.
    pub secs: Option<f64>,
    /// Still running: a call has no result yet and no stop came after it.
    pub running: bool,
    pub tokens: Option<u64>,
    pub failed: bool,
}

/// The tokens call `call`'s results added to the context, its share of its
/// reply's (see the module's doc).
fn call_tokens(t: &Transcript, call: &ToolCall) -> Option<u64> {
    let asking = t.replies.iter().rposition(|r| r.id == call.reply)?;
    let next = t.replies.get(asking + 1)?;
    let before = t.replies[asking].usage.context();
    let after = next.usage.input + next.usage.cache_read + next.usage.cache_creation;
    let added = after.checked_sub(before)?;
    let siblings = t
        .tools
        .iter()
        .rev()
        .take(CALLS_LOOKED_AT)
        .filter(|c| c.reply == call.reply)
        .count()
        .max(1) as u64;
    Some(added / siblings)
}

/// What the calls `calls` of `t` cost, as of `now`.
pub fn cost(t: &Transcript, calls: &[usize], now: DateTime<Utc>) -> Cost {
    let calls: Vec<&ToolCall> = calls.iter().map(|i| &t.tools[*i]).collect();
    let start = calls.iter().filter_map(|c| c.started).min();
    let stopped = |c: &ToolCall| {
        c.started
            .map_or(true, |at| t.stops.iter().any(|stop| *stop >= at))
    };
    let running = calls.iter().any(|c| c.ended.is_none() && !stopped(c));
    let end = if running {
        Some(now)
    } else {
        calls.iter().filter_map(|c| c.ended).max()
    };
    let secs = match (start, end) {
        (Some(start), Some(end)) => Some((end - start).num_milliseconds().max(0) as f64 / 1000.),
        _ => None,
    };
    let tokens = calls
        .iter()
        .map(|c| call_tokens(t, c))
        .collect::<Option<Vec<_>>>()
        .map(|each| each.into_iter().sum());
    Cost {
        secs,
        running,
        tokens: if running { None } else { tokens },
        failed: calls.iter().any(|c| c.is_error),
    }
}

/// A time as the label gives it: `0.4s`, `8.4s`, `42s`, `3m 05s`, `1h 02m`.
fn secs_text(secs: f64) -> String {
    if secs < 10. {
        format!("{secs:.1}s")
    } else if secs < 60. {
        format!("{}s", secs as u64)
    } else if secs < 3600. {
        let secs = secs as u64;
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        let mins = secs as u64 / 60;
        format!("{}h {:02}m", mins / 60, mins % 60)
    }
}

/// A count of tokens as the label gives it: `840 tok`, `4.1k tok`, `52k
/// tok`, `1.2M tok`.
fn tokens_text(tokens: u64) -> String {
    let n = tokens as f64;
    if tokens < 1000 {
        format!("{tokens} tok")
    } else if tokens < 10_000 {
        format!("{:.1}k tok", n / 1000.)
    } else if tokens < 1_000_000 {
        format!("{}k tok", tokens / 1000)
    } else {
        format!("{:.1}M tok", n / 1_000_000.)
    }
}

/// The label of a block that cost `cost`; `None` when there is nothing to
/// show.
fn label(cost: &Cost) -> Option<String> {
    let secs = cost.secs.map(secs_text);
    let parts: Vec<String> = match (cost.running, secs) {
        (true, Some(secs)) => vec![format!("running {secs}")],
        (true, None) => vec!["running".to_string()],
        (false, secs) => secs
            .into_iter()
            .chain(cost.tokens.map(tokens_text))
            .collect(),
    };
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// How many cells long the bar of a block that ran `secs` is.
fn bar_cells(secs: f64) -> usize {
    let cells = 1. + BAR_CELLS_PER_DOUBLING * (1. + secs.max(0.)).log2();
    (cells.round() as usize).clamp(1, BAR_MOST_CELLS)
}

/// The marks of a block whose first row ends at column `end` of `row` on a
/// screen `ncols` wide: the bar two cells after the row's text, the label
/// after the bar; both moved left, over the row's text, where the row has
/// no room for them. The label's width is a guess from its characters,
/// since it is drawn in the tab bar's font.
fn block_marks(id: u64, row: usize, end: usize, ncols: usize, cost: &Cost) -> Vec<Mark> {
    let Some(text) = label(cost) else {
        return vec![];
    };
    let cells = cost.secs.map_or(1, bar_cells);
    let need = cells + 1 + text.chars().count() + 1;
    let start = (end + 2).min(ncols.saturating_sub(need));
    let bar = start..start + cells;
    let rgb = if cost.failed { FAILED_RGB } else { BAR_RGB };
    vec![
        Mark {
            id,
            row,
            cols: bar.clone(),
            rgb,
            alpha: BAR_ALPHA,
            style: MarkStyle::Fill,
            clickable: false,
        },
        Mark {
            id,
            row,
            cols: bar.end + 1..bar.end + 1 + text.chars().count(),
            rgb: LABEL_RGB,
            alpha: LABEL_ALPHA,
            style: MarkStyle::Label(text),
            clickable: false,
        },
    ]
}

/// The marks of every block of `blocks` that matches a call of `t`.
#[cfg(test)]
pub fn marks(blocks: &[Block], t: &Transcript, ncols: usize, now: DateTime<Utc>) -> Vec<Mark> {
    marks_matched(blocks, t, &match_blocks(blocks, t), ncols, now)
}

/// The marks of the blocks of `blocks` matched to calls of `t` as
/// `matched` (`match_blocks`).
fn marks_matched(
    blocks: &[Block],
    t: &Transcript,
    matched: &[(usize, Vec<usize>)],
    ncols: usize,
    now: DateTime<Utc>,
) -> Vec<Mark> {
    matched
        .iter()
        .flat_map(|(b, calls)| {
            let block = &blocks[*b];
            block_marks(*b as u64, block.row, block.end, ncols, &cost(t, calls, now))
        })
        .collect()
}

/// The tool blocks on each pane's screen, with its width.
static BLOCKS: ScreenCache<(Arc<Vec<Block>>, usize)> = ScreenCache::new();

/// The calls a pane's blocks were last matched to, with the blocks and the
/// transcript they were matched from.
struct Matched {
    pane: PaneId,
    blocks: Arc<Vec<Block>>,
    from: Arc<Transcript>,
    calls: Arc<Vec<(usize, Vec<usize>)>>,
}

/// The matches of each pane, kept until its screen changes or its
/// transcript is read further, so a paint does not match the blocks again.
static MATCHED: Mutex<Vec<Matched>> = Mutex::new(Vec::new());

/// The calls `blocks` show of `t` for pane `pane`, from `kept` when they
/// were matched from these blocks and this transcript, else matched by
/// `work_out` and kept.
fn matched_in(
    kept: &mut Vec<Matched>,
    pane: PaneId,
    blocks: &Arc<Vec<Block>>,
    t: &Arc<Transcript>,
    work_out: impl FnOnce() -> Vec<(usize, Vec<usize>)>,
) -> Arc<Vec<(usize, Vec<usize>)>> {
    if let Some(m) = kept.iter().find(|m| m.pane == pane) {
        if Arc::ptr_eq(&m.blocks, blocks) && Arc::ptr_eq(&m.from, t) {
            return m.calls.clone();
        }
    }
    let calls = Arc::new(work_out());
    kept.retain(|m| m.pane != pane);
    kept.push(Matched {
        pane,
        blocks: blocks.clone(),
        from: t.clone(),
        calls: calls.clone(),
    });
    calls
}

fn matched(
    pane: PaneId,
    blocks: &Arc<Vec<Block>>,
    t: &Arc<Transcript>,
) -> Arc<Vec<(usize, Vec<usize>)>> {
    let mut kept = MATCHED.lock().unwrap_or_else(|e| e.into_inner());
    matched_in(&mut kept, pane, blocks, t, || match_blocks(blocks, t))
}

impl Feature for BlockCost {
    fn name(&self) -> &'static str {
        "block_cost"
    }

    fn enabled(&self, config: &Config) -> bool {
        config.loupe_trial_block_cost
    }

    fn on_pane_closed(&self, pane: PaneId) {
        BLOCKS.forget(pane);
        MATCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|m| m.pane != pane);
    }

    fn pane_marks(&self, pane: PaneId) -> Vec<Mark> {
        if session(pane).state == SessionState::NoSession {
            return vec![];
        }
        let Some(transcript) = pane_transcript(pane) else {
            return vec![];
        };
        let Some((blocks, ncols)) =
            BLOCKS.get(pane, |screen| (Arc::new(blocks_on(screen)), screen.ncols))
        else {
            return vec![];
        };
        let calls = matched(pane, &blocks, &transcript);
        marks_matched(&blocks, &transcript, &calls, ncols, Utc::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::fixtures;

    fn screen(name: &str) -> Screen {
        Screen::from_rows(fixtures::screen(name), 120, &[])
    }

    fn line(kind: &str, json: serde_json::Value) -> String {
        let mut json = json;
        json["type"] = kind.into();
        json.to_string()
    }

    /// A reply `id` at second `at` that asks for `calls` (name, input) and
    /// holds `context` tokens of context in all, of which `output` it wrote.
    fn ask(id: &str, at: u32, context: u64, calls: &[(&str, &str, serde_json::Value)]) -> String {
        let content: Vec<_> = calls
            .iter()
            .map(|(tool, name, input)| {
                serde_json::json!({"type": "tool_use", "id": tool, "name": name, "input": input})
            })
            .collect();
        line(
            "assistant",
            serde_json::json!({
                "message": {"id": id, "content": content, "usage": {
                    "input_tokens": 10, "cache_read_input_tokens": context - 110,
                    "cache_creation_input_tokens": 0, "output_tokens": 100}},
                "timestamp": format!("2026-12-02T18:40:{at:02}.000Z"),
            }),
        )
    }

    fn result(tool: &str, at: u32, failed: bool) -> String {
        line(
            "user",
            serde_json::json!({
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": tool, "content": "x", "is_error": failed}]},
                "timestamp": format!("2026-12-02T18:40:{at:02}.000Z"),
            }),
        )
    }

    /// The session of the `diff` fixture: two Bash calls, the first failing,
    /// a read and an edit, each in a reply of its own, then the answer.
    fn diff_session() -> Transcript {
        let work = "/data/loupe-fixtures/work";
        let lines = [
            ask(
                "m1",
                1,
                20_000,
                &[(
                    "t1",
                    "Bash",
                    serde_json::json!({"command": format!(
                        "find {work} -name notes.txt -not -path '*/.git/*' 2>/dev/null")}),
                )],
            ),
            result("t1", 2, true),
            ask(
                "m2",
                3,
                20_300,
                &[(
                    "t2",
                    "Bash",
                    serde_json::json!({"command": format!(
                        "ls -la {work}; find /data/loupe-fixtures -maxdepth 4 -iname 'notes*' 2>/dev/null | head -20")}),
                )],
            ),
            result("t2", 4, false),
            ask(
                "m3",
                5,
                21_000,
                &[(
                    "t3",
                    "Read",
                    serde_json::json!({"file_path": format!("{work}/notes.txt")}),
                )],
            ),
            result("t3", 5, false),
            ask(
                "m4",
                6,
                25_100,
                &[(
                    "t4",
                    "Edit",
                    serde_json::json!({"file_path": format!("{work}/notes.txt"), "old_string": "hello"}),
                )],
            ),
            result("t4", 7, false),
            ask("m5", 8, 25_500, &[]),
        ];
        Transcript::parse(&lines.join("\n"))
    }

    #[test]
    fn the_blocks_of_the_fixture_screens_are_read() {
        let diff = blocks_on(&screen("diff"));
        let rows: Vec<usize> = diff.iter().map(|b| b.row).collect();
        assert_eq!(rows, vec![8, 11, 19, 22]);
        assert_eq!(
            diff[2].end,
            "● Read(/data/loupe-fixtures/work/notes.txt)"
                .chars()
                .count()
        );
        let listed = blocks_on(&screen("tool-call"));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].row, 9);
        assert_eq!(
            listed[0].shown,
            Shown::Group(Group {
                counts: vec![("listed", 1)],
                failed: 0
            })
        );
        // Ben's prompts and the prompt box are not read, nor a reply's text.
        for name in [
            "one-line",
            "tmux-dec16",
            "cutoff",
            "multiline-paste",
            "dialog",
        ] {
            assert_eq!(blocks_on(&screen(name)), vec![], "{name}");
        }
    }

    #[test]
    fn a_summary_row_counts_its_calls_and_failures() {
        let group = group_line(
            "   Edited 1 file +1 -1, searched for 1 pattern, read 1 file, listed 1 directory · 1 failed",
        )
        .unwrap();
        assert_eq!(group.calls(), 4);
        assert_eq!(group.failed, 1);
        assert_eq!(
            group_line("  Read 3 files (ctrl+o to expand)")
                .unwrap()
                .counts,
            vec![("read", 3)]
        );
        for not in [
            "  Reading 1 file…",
            "  Running 1 shell command…",
            "  Fixed 2 bugs in the parser",
            "  Read the notes and then 3 files",
            "  listed 1 directory",
            "  Read 0 files",
            "  Read 2 files · and more",
            "✻ Worked for 8s · done 1:40 PM",
        ] {
            assert_eq!(group_line(not), None, "{not}");
        }
    }

    #[test]
    fn each_header_is_matched_to_its_call_from_the_bottom_up() {
        let t = diff_session();
        let blocks = blocks_on(&screen("diff"));
        let matched = match_blocks(&blocks, &t);
        assert_eq!(
            matched,
            vec![(0, vec![0]), (1, vec![1]), (2, vec![2]), (3, vec![3])]
        );
        // A command run twice: each header takes the run nearest below it.
        let twice = Transcript::parse(
            &[
                ask(
                    "a",
                    1,
                    1000,
                    &[("x1", "Bash", serde_json::json!({"command": "ls"}))],
                ),
                result("x1", 2, false),
                ask(
                    "b",
                    3,
                    1100,
                    &[("x2", "Bash", serde_json::json!({"command": "ls"}))],
                ),
                result("x2", 9, false),
            ]
            .join("\n"),
        );
        let header = |row| Block {
            row,
            end: 9,
            shown: Shown::Call(tool_header("● Bash(ls)").unwrap()),
        };
        assert_eq!(
            match_blocks(&[header(3)], &twice),
            vec![(0, vec![1])],
            "the newest"
        );
        assert_eq!(
            match_blocks(&[header(3), header(8)], &twice),
            vec![(0, vec![0]), (1, vec![1])]
        );
    }

    #[test]
    fn a_summary_row_is_matched_to_a_run_of_calls_that_fits_it() {
        let t = diff_session();
        let group = Block {
            row: 8,
            end: 40,
            shown: Shown::Group(
                group_line("Edited 1 file +1 -1, searched for 1 pattern, read 1 file, listed 1 directory · 1 failed")
                    .unwrap(),
            ),
        };
        assert_eq!(
            match_blocks(&[group.clone()], &t),
            vec![(0, vec![0, 1, 2, 3])]
        );
        // No run of calls fits two edits: the one edit has a read before it,
        // and the two Bash calls before that hold a failure.
        let wrong = Block {
            shown: Shown::Group(group_line("Edited 2 files").unwrap()),
            ..group.clone()
        };
        assert_eq!(match_blocks(&[wrong], &t), vec![]);
        // `Read 1 file` alone is the read.
        let read = Block {
            shown: Shown::Group(group_line("Read 1 file").unwrap()),
            ..group
        };
        assert_eq!(match_blocks(&[read], &t), vec![(0, vec![2])]);
    }

    fn now() -> DateTime<Utc> {
        "2026-12-02T18:41:00Z".parse().unwrap()
    }

    #[test]
    fn a_call_costs_its_time_and_what_its_result_added_to_the_context() {
        let t = diff_session();
        // The failed find: 1 s, and the next reply's 20,200 tokens of input
        // less the 20,000 of the asking reply.
        assert_eq!(
            cost(&t, &[0], now()),
            Cost {
                secs: Some(1.),
                running: false,
                tokens: Some(200),
                failed: true
            }
        );
        // The edit's result came back with 300 tokens more.
        assert_eq!(cost(&t, &[3], now()).tokens, Some(300));
        // The four together: 1 s to 7 s.
        let all = cost(&t, &[0, 1, 2, 3], now());
        assert_eq!(all.secs, Some(6.));
        assert_eq!(all.tokens, Some(200 + 600 + 4000 + 300));
        assert!(all.failed);
    }

    #[test]
    fn calls_of_one_reply_share_its_tokens_and_a_call_with_no_result_is_running() {
        let lines = [
            ask(
                "m1",
                1,
                10_000,
                &[
                    ("a", "Read", serde_json::json!({"file_path": "/a"})),
                    ("b", "Read", serde_json::json!({"file_path": "/b"})),
                ],
            ),
            result("a", 3, false),
            result("b", 4, false),
            ask(
                "m2",
                5,
                12_000,
                &[("c", "Bash", serde_json::json!({"command": "sleep 60"}))],
            ),
        ];
        let t = Transcript::parse(&lines.join("\n"));
        assert_eq!(cost(&t, &[0], now()).tokens, Some(950));
        assert_eq!(cost(&t, &[0, 1], now()).tokens, Some(1900));
        let running = cost(&t, &[2], now());
        assert!(running.running);
        assert_eq!(running.secs, Some(55.));
        assert_eq!(label(&running).as_deref(), Some("running 55s"));
        // A stop after it: the call was cut off, not running.
        let stopped = Transcript::parse(
            &[
                lines.join("\n"),
                r#"{"type":"system","subtype":"turn_duration","timestamp":"2026-12-02T18:40:30.000Z"}"#
                    .to_string(),
            ]
            .join("\n"),
        );
        let cut = cost(&stopped, &[2], now());
        assert!(!cut.running);
        assert_eq!(label(&cut), None);
    }

    #[test]
    fn the_label_and_the_bar_say_the_time_and_the_tokens() {
        assert_eq!(secs_text(0.42), "0.4s");
        assert_eq!(secs_text(8.43), "8.4s");
        assert_eq!(secs_text(42.9), "42s");
        assert_eq!(secs_text(185.), "3m 05s");
        assert_eq!(secs_text(3725.), "1h 02m");
        assert_eq!(tokens_text(840), "840 tok");
        assert_eq!(tokens_text(4130), "4.1k tok");
        assert_eq!(tokens_text(52_400), "52k tok");
        assert_eq!(tokens_text(1_250_000), "1.2M tok");
        let cost = Cost {
            secs: Some(8.43),
            running: false,
            tokens: Some(4130),
            failed: false,
        };
        assert_eq!(label(&cost).as_deref(), Some("8.4s · 4.1k tok"));
        assert_eq!(bar_cells(0.), 1);
        assert_eq!(bar_cells(1.), 2);
        assert_eq!(bar_cells(10.), 5);
        assert_eq!(bar_cells(60.), 8);
        assert_eq!(bar_cells(600.), 12);
        assert_eq!(bar_cells(1e9), BAR_MOST_CELLS);
    }

    #[test]
    fn the_marks_sit_after_the_header_and_move_left_where_there_is_no_room() {
        let cost = Cost {
            secs: Some(1.),
            running: false,
            tokens: Some(300),
            failed: true,
        };
        let marks = block_marks(7, 8, 40, 120, &cost);
        assert_eq!(marks.len(), 2);
        assert_eq!(marks[0].cols, 42..44);
        assert_eq!(marks[0].rgb, FAILED_RGB);
        assert_eq!(marks[0].style, MarkStyle::Fill);
        assert_eq!(marks[1].cols, 45..45 + "1.0s · 300 tok".chars().count());
        assert_eq!(marks[1].style, MarkStyle::Label("1.0s · 300 tok".into()));
        assert!(marks
            .iter()
            .all(|m| m.row == 8 && m.id == 7 && !m.clickable));
        // A header that fills the row: the marks end at its right edge.
        let full = block_marks(0, 8, 118, 120, &cost);
        assert!(full[1].cols.end <= 120);
        assert!(full[0].cols.start < 118);
    }

    #[test]
    fn the_diff_screen_gets_a_bar_and_a_label_on_each_tool_block() {
        let t = diff_session();
        let blocks = blocks_on(&screen("diff"));
        let marks = marks(&blocks, &t, 120, now());
        let labels: Vec<(usize, String)> = marks
            .iter()
            .filter_map(|m| match &m.style {
                MarkStyle::Label(text) => Some((m.row, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                (8, "1.0s · 200 tok".to_string()),
                (11, "1.0s · 600 tok".to_string()),
                (19, "0.0s · 4.0k tok".to_string()),
                (22, "1.0s · 300 tok".to_string()),
            ]
        );
    }

    #[test]
    fn the_blocks_are_matched_again_only_when_the_screen_or_the_transcript_changed() {
        let t = Arc::new(diff_session());
        let blocks = Arc::new(blocks_on(&screen("diff")));
        let mut kept = vec![];
        let mut works = 0;
        let mut get = |kept: &mut Vec<Matched>, pane, b: &Arc<Vec<Block>>, t: &Arc<Transcript>| {
            matched_in(kept, pane, b, t, || {
                works += 1;
                match_blocks(b, t)
            })
        };
        let first = get(&mut kept, 1, &blocks, &t);
        assert_eq!(*first, match_blocks(&blocks, &t));
        get(&mut kept, 1, &blocks, &t);
        assert_eq!(kept.len(), 1);
        get(&mut kept, 1, &Arc::new(blocks_on(&screen("diff"))), &t);
        get(&mut kept, 1, &blocks, &Arc::new(diff_session()));
        get(&mut kept, 2, &blocks, &t);
        assert_eq!(kept.len(), 2);
        drop(get);
        assert_eq!(
            works, 4,
            "matched once, then for a new screen, a new read and a new pane"
        );
        let drawn = marks_matched(&blocks, &t, &first, 120, now());
        assert_eq!(drawn, marks(&blocks, &t, 120, now()));
    }
}
