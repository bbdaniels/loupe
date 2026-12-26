//! loupe-hud: a feasibility probe for LoupeHUD rebuilt in Rust, a separate
//! process with its own panel. See README.md.

mod lights;
// The process model (slice S1), ported and tested ahead of the panel that
// will use it; nothing in the binary calls it yet.
#[allow(dead_code)]
mod procs;
// Claude Code sessions (slice S2), ported and tested ahead of the panel.
#[allow(dead_code)]
mod sessions;
// The vault: access, notes, projects, tasks and filing (slice S3), ported
// and tested ahead of the panel.
#[allow(dead_code)]
mod vault;
// The terminal: the live session list, WezTerm, the iMac launcher and the
// session opening (slice S4), ported and tested ahead of the panel.
#[allow(dead_code)]
mod terminal;
// The session box, the dictation light and the edit requests (slice S5),
// ported and tested ahead of the panel.
#[allow(dead_code)]
mod askbox;
// Secrets, claude.ai and usage (slice S6), ported and tested ahead of the
// panel.
#[allow(dead_code)]
mod account;
// System services: Remote Control, menu bar hiding, screen cover, hotkeys and
// the panel rules (slice S7), ported and tested ahead of the panel; only the
// `--remote-control on|off|status` command is wired in.
#[allow(dead_code)]
mod system;
// Loupe Launcher (slice S8), ported and tested here; it uses no other
// module's state and will be built as its own binary, so it can crash alone.
#[allow(dead_code)]
mod launcher;
// The app shell (slice V1): panel, ask box, tooltip, menu and status item
// rules as plain tested functions; `ui/shell.rs` builds their windows.
#[allow(dead_code)]
mod shell;

// Slice V3: the header, the Sessions tab, the launch path and usage.
#[allow(dead_code)]
mod header;
// Markdown rendering and its parsers (slice V2): the block, list, table,
// image, wikilink and LaTeX parsers, the KaTeX page and the dancing text's
// numbers as plain tested functions; `ui/markdown.rs` builds their views.
#[allow(dead_code)]
mod markdown;
// Slice V4: the Projects tab's model, filing inputs and clicks as plain
// tested functions; `ui/projects.rs` builds its views.
#[allow(dead_code)]
mod projects;
// Slice V5: the Today tab, the note windows, the inline editor and the Ask
// tab as plain tested values; `ui/today.rs`, `ui/note.rs`, `ui/editor.rs`
// and `ui/ask.rs` build their views.
#[allow(dead_code)]
mod today;
// Slice V6: the screen cover's view and windows as plain tested values;
// `ui/cover.rs` builds the view and runs the real cover system.
#[allow(dead_code)]
mod cover;
// The asset catalog's images, carried in the binary (the screen cover's
// gem so far).
#[allow(dead_code)]
mod assets;
// The real macOS side of the service traits the slices above left to the
// system (`platform/mod.rs` maps each file to the Swift it replaces);
// nothing in the binary uses it but `--selftest-platform`.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod platform;
#[cfg(target_os = "macos")]
mod ui;

use std::path::PathBuf;

struct Args {
    selftest: bool,
    selftest_platform: bool,
    nonactivating: bool,
    path: PathBuf,
}

fn usage() -> ! {
    eprintln!(
        "usage: loupe-hud [--selftest | --selftest-platform] [--style hud|note] [LIGHTS_FILE]\n\
         default LIGHTS_FILE: ~/Library/Caches/Loupe/wezterm-lights.json\n\
         --style hud   the main HUD panel's settings (HUDPanelController), the default\n\
         --style note  the non-activating floating panel (FloatingNoteWindowManager)\n\
         --selftest-platform  exercise each macOS service that needs no window, setting or prompt (macOS only)"
    );
    std::process::exit(2)
}

fn parse_args() -> Args {
    let mut selftest = false;
    let mut selftest_platform = false;
    let mut nonactivating = false;
    let mut path = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--selftest" => selftest = true,
            "--selftest-platform" => selftest_platform = true,
            "--style" => match it.next().as_deref() {
                Some("hud") => nonactivating = false,
                Some("note") => nonactivating = true,
                _ => usage(),
            },
            "-h" | "--help" => usage(),
            s if s.starts_with('-') => usage(),
            s => path = Some(PathBuf::from(s)),
        }
    }
    let path = path.unwrap_or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        lights::path_under(&home)
    });
    Args { selftest, selftest_platform, nonactivating, path }
}

#[cfg(target_os = "macos")]
fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if let Some(c) = system::launch::cli_command(&argv) {
        std::process::exit(system::launch::run_cli_command(&c));
    }
    let args = parse_args();
    if args.selftest_platform {
        std::process::exit(platform::selftest::run());
    }
    if args.selftest {
        std::process::exit(ui::selftest(&args.path));
    }
    ui::run(&args.path, args.nonactivating);
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if let Some(c) = system::launch::cli_command(&argv) {
        std::process::exit(system::launch::run_cli_command(&c));
    }
    let args = parse_args();
    // Off macOS there is no panel; print what the panel would list.
    match lights::read(&args.path) {
        Ok(l) => {
            for t in &l.tabs {
                println!("{:?} {}", t.light.color(), t.identity());
            }
            println!("rows: {}", l.tabs.len());
        }
        Err(e) => {
            eprintln!("loupe-hud: {}: {e}", args.path.display());
            std::process::exit(1);
        }
    }
    let _ = (args.selftest, args.selftest_platform, args.nonactivating);
}
