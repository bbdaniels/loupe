//! Loupe Launcher: Loupe's application launcher (Command-Space) and
//! Magnet's window snapping, as its own program, so that it can crash
//! without taking the HUD with it. Loupe starts it from
//! `Loupe.app/Contents/Helpers` with `LOUPE_PID` set, and it quits when
//! Loupe does. Everything it runs is `loupe_hud::launcher`; it shares the
//! crate's code with loupe-hud and none of its running state.

use loupe_hud::launcher::app::{self, Command};

fn main() {
    // Lossy: an argument that is not UTF-8 must not stop the launcher.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match app::parse_args(&args) {
        Command::Help => print!("{}", app::USAGE),
        Command::Misused => {
            eprint!("{}", app::USAGE);
            std::process::exit(2)
        }
        command => {
            if let Command::Run { ignored } = &command {
                if let Some(line) = app::ignored_line(ignored) {
                    eprintln!("{line}");
                }
            }
            std::process::exit(run(command))
        }
    }
}

#[cfg(target_os = "macos")]
fn run(command: Command) -> i32 {
    use loupe_hud::launcher::appkit;
    match command {
        Command::Selftest => appkit::selftest(),
        Command::Render(folder) => appkit::look::render(&folder),
        Command::Timings => appkit::look::timings(),
        _ => {
            appkit::run();
            0
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn run(_command: Command) -> i32 {
    eprintln!("loupe-launcher is a macOS program: it runs only on a Mac");
    2
}
