//! loupe-hud: LoupeHUD rebuilt in Rust, a separate process with its own
//! panel. See README.md. Its modules are the crate's library (src/lib.rs),
//! which the `loupe-launcher` program shares; the two share no running
//! state.

use loupe_hud::{lights, system};
#[cfg(target_os = "macos")]
use loupe_hud::{platform, ui};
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
    // The HUD's dates follow the Mac's locale, as Swift's formatters do.
    platform::dates::install();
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
