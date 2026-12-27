//! loupe-hud: LoupeHUD rebuilt in Rust, a separate process with its own
//! panel. See README.md. Its modules are the crate's library (src/lib.rs),
//! which the `loupe-launcher` program shares; the two share no running
//! state.

use loupe_hud::{lights, system};
#[cfg(target_os = "macos")]
use loupe_hud::{platform, ui};
use std::path::PathBuf;

/// What the program was asked to do.
#[derive(Clone, Debug, Default, PartialEq)]
struct Args {
    selftest: bool,
    selftest_platform: bool,
    nonactivating: bool,
    /// `--render <folder>`: draw the views into PNG files there and exit.
    render: Option<PathBuf>,
    /// `--show`: open the panel once at launch.
    show: bool,
    path: Option<PathBuf>,
}

fn usage() -> ! {
    eprintln!(
        "usage: loupe-hud [--show] [--selftest | --selftest-platform | --render FOLDER] [--style hud|note] [LIGHTS_FILE]\n\
         default LIGHTS_FILE: ~/Library/Caches/Loupe/wezterm-lights.json\n\
         --show        open the panel once at launch\n\
         --render FOLDER  draw the panel's tabs, the note window, the inline editor, the ask box and\n\
         \x20             the popovers into PNG files in FOLDER, showing no window (macOS only)\n\
         --selftest    build every window and view without showing one, and say what was built (macOS only)\n\
         --selftest-platform  exercise each macOS service that needs no window, setting or prompt (macOS only)\n\
         --style hud   the main HUD panel, the default\n\
         --style note  the lights list alone, in a floating panel that does not take focus\n\
         --process-report, --remote-control on|off|status  print or act, and exit"
    );
    std::process::exit(2)
}

/// The arguments after the program's name; None for a usage error or a
/// request for the usage.
fn parse(args: impl IntoIterator<Item = String>) -> Option<Args> {
    let mut a = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--selftest" => a.selftest = true,
            "--selftest-platform" => a.selftest_platform = true,
            "--show" => a.show = true,
            "--render" => a.render = Some(PathBuf::from(it.next().filter(|f| !f.is_empty() && !f.starts_with('-'))?)),
            "--style" => match it.next().as_deref() {
                Some("hud") => a.nonactivating = false,
                Some("note") => a.nonactivating = true,
                _ => return None,
            },
            s if s.starts_with('-') => return None,
            s => a.path = Some(PathBuf::from(s)),
        }
    }
    // A run that shows nothing cannot also show the panel.
    if a.show && (a.render.is_some() || a.selftest || a.selftest_platform) {
        return None;
    }
    Some(a)
}

fn parse_args() -> Args {
    parse(std::env::args().skip(1)).unwrap_or_else(|| usage())
}

fn lights_file(args: &Args) -> PathBuf {
    args.path.clone().unwrap_or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        lights::path_under(&home)
    })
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
    if let Some(folder) = &args.render {
        std::process::exit(ui::render(folder));
    }
    let path = lights_file(&args);
    if args.selftest {
        std::process::exit(ui::selftest(&path));
    }
    ui::run(&path, args.nonactivating, args.show);
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let argv: Vec<String> = std::env::args().collect();
    if let Some(c) = system::launch::cli_command(&argv) {
        std::process::exit(system::launch::run_cli_command(&c));
    }
    let args = parse_args();
    if args.show || args.render.is_some() {
        eprintln!("loupe-hud: the panel is macOS only");
        std::process::exit(2);
    }
    // Off macOS there is no panel; print what the panel would list.
    let path = lights_file(&args);
    match lights::read(&path) {
        Ok(l) => {
            for t in &l.tabs {
                println!("{:?} {}", t.light.color(), t.identity());
            }
            println!("rows: {}", l.tabs.len());
        }
        Err(e) => {
            eprintln!("loupe-hud: {}: {e}", path.display());
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Option<Args> {
        parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn with_no_flag_the_program_runs_as_the_swift_one_does() {
        assert_eq!(args(""), Some(Args::default()));
        assert_eq!(args("/l.json").unwrap().path, Some(PathBuf::from("/l.json")));
    }

    #[test]
    fn show_opens_the_panel_and_render_takes_a_folder() {
        assert!(args("--show").unwrap().show);
        assert_eq!(args("--render out").unwrap().render, Some(PathBuf::from("out")));
        for wrong in ["--render", "--render --show", "--show --render out", "--show --selftest", "--style", "--other"] {
            assert_eq!(args(wrong), None, "{wrong}");
        }
    }
}
