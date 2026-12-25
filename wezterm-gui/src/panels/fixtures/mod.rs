//! Recorded Claude Code screens for the panel tests.
//!
//! Each `<name>.log` holds the raw bytes a terminal received from a program
//! (recorded by `record.py`); `screen` replays one into a terminal model and
//! returns its visible rows.

use super::RowView;
use std::sync::Arc;
use wezterm_term::color::ColorPalette;
use wezterm_term::{Terminal, TerminalConfiguration, TerminalSize};

#[derive(Debug)]
struct FixtureConfig;

impl TerminalConfiguration for FixtureConfig {
    fn scrollback_size(&self) -> usize {
        0
    }

    fn color_palette(&self) -> ColorPalette {
        ColorPalette::default()
    }
}

const COLUMNS: usize = 120;

fn rows_of(name: &str) -> usize {
    if name == "cutoff" {
        20
    } else {
        40
    }
}

fn log_bytes(name: &str) -> Vec<u8> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels/fixtures/");
    std::fs::read(format!("{path}{name}.log")).unwrap_or_else(|e| panic!("fixture {}: {}", name, e))
}

/// The visible rows of fixture `name` after replaying its log.
pub fn screen(name: &str) -> Vec<RowView> {
    replay(name, &log_bytes(name))
}

/// The visible rows of fixture `name` partway through its log: replayed to
/// the end of the frame in which `needle` first appears, the next point
/// where Claude Code shows the cursor again (`ESC [ ? 25 h`), or the log's
/// end. A screen Claude Code drew and then drew over, such as a brand new
/// session's placeholder or a turn still working.
pub fn screen_at(name: &str, needle: &str) -> Vec<RowView> {
    let bytes = log_bytes(name);
    let find = |hay: &[u8], what: &[u8], from: usize| {
        hay[from..]
            .windows(what.len())
            .position(|w| w == what)
            .map(|i| from + i)
    };
    let at = find(&bytes, needle.as_bytes(), 0)
        .unwrap_or_else(|| panic!("fixture {}: no {:?}", name, needle));
    let end = find(&bytes, b"\x1b[?25h", at).map_or(bytes.len(), |i| i + 6);
    replay(name, &bytes[..end])
}

fn replay(name: &str, bytes: &[u8]) -> Vec<RowView> {
    let rows = rows_of(name);
    let mut term = Terminal::new(
        TerminalSize {
            rows,
            cols: COLUMNS,
            pixel_width: COLUMNS * 8,
            pixel_height: rows * 16,
            dpi: 0,
        },
        Arc::new(FixtureConfig),
        "WezTerm",
        "fixture",
        Box::new(Vec::new()),
    );
    term.advance_bytes(bytes);
    let palette = ColorPalette::default();
    let screen = term.screen();
    let lines = screen.lines_in_phys_range(screen.phys_row(0)..screen.phys_row(rows as i64));
    lines
        .iter()
        .map(|line| {
            let mut row = RowView::from_line(line, &palette);
            // The terminal model keeps a row as short as what was written to it.
            row.text.resize(COLUMNS, ' ');
            row.bg.resize(COLUMNS, None);
            row.dim.resize(COLUMNS, false);
            row
        })
        .collect()
}

/// Prints one fixture's screen: row index, whether the row carries Claude
/// Code's message background, the trimmed text, and its dim cells. Run with
/// `cargo test -p wezterm-gui dump_fixture -- --ignored --nocapture`, with the
/// fixture name in the environment variable `FIXTURE`, and to see the screen
/// partway through, the text that first appears there in `FIXTURE_AT`
/// (`screen_at`).
#[test]
#[ignore]
fn dump_fixture() {
    let name = std::env::var("FIXTURE").expect("set FIXTURE to a fixture name");
    let rows = match std::env::var("FIXTURE_AT") {
        Ok(needle) => screen_at(&name, &needle),
        Err(_) => screen(&name),
    };
    for (i, row) in rows.iter().enumerate() {
        let ben = row.bg.iter().any(|b| *b == Some((55, 55, 55)));
        let text: String = row.text.iter().collect();
        let mut others: Vec<_> = row
            .bg
            .iter()
            .flatten()
            .filter(|c| **c != (55, 55, 55))
            .collect();
        others.sort();
        others.dedup();
        let others = if others.is_empty() {
            String::new()
        } else {
            format!(" [other backgrounds {:?}]", others)
        };
        let dim: String = row
            .text
            .iter()
            .zip(&row.dim)
            .filter(|(_, d)| **d)
            .map(|(c, _)| *c)
            .collect();
        let dim = if dim.trim().is_empty() {
            String::new()
        } else {
            format!(" [dim {:?}]", dim.trim())
        };
        println!(
            "{:2} {} {}{}{}",
            i,
            if ben { "B" } else { "." },
            text.trim_end(),
            others,
            dim
        );
    }
}
