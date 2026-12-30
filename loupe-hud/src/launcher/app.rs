//! The Launcher's lifecycle and bundle. Ported from
//! LoupeLauncher/LoupeLauncherApp.swift, LoupeLauncher/Info.plist and the
//! LoupeLauncher target in helpers/project.yml.
//!
//! `main` first makes the delegate, whose stored properties make the
//! HotKeyCenter (installing its Carbon event handler) and the AppIndex, then
//! sets the activation policy to accessory (no Dock icon, no menu) and runs
//! the app; `applicationDidFinishLaunching` then logs the permission
//! line, watches Loupe through `LOUPE_PID` (quitting when it exits), makes the
//! controller, arms the one-time icon preload, starts the index, binds
//! Command-Space to the panel and starts the Snapper. [`before_run`] and
//! [`did_finish_launching`] keep that order against a [`Shell`]; the real
//! one is `super::appkit` (macOS), the `loupe-launcher` binary. The bundle
//! build and signing (hardened runtime, identity "Loupe Dev") belong to
//! the packaging slice, not here.

use super::hotkeys::OsStatus;
use super::snap_layout::{Chord, CMD};
use crate::procs::{parent_watch, permission_report};
use std::collections::HashMap;

/// Bundle identifier, also the os.Logger subsystem.
pub const BUNDLE_ID: &str = "com.bbdaniels.loupe.launcher";
/// `PRODUCT_NAME`, `CFBundleName` and `CFBundleDisplayName`.
pub const NAME: &str = "Loupe Launcher";
pub const SHORT_VERSION: &str = "1.0";
pub const BUILD: &str = "1";
/// `MACOSX_DEPLOYMENT_TARGET`.
pub const MINIMUM_SYSTEM: &str = "14.0";
/// Logger category of the delegate.
pub const LOG_CATEGORY: &str = "App";

/// Command-Space (key code 49), since the cutover from Raycast on 2026-11-08.
pub const COMMAND_SPACE: Chord = Chord { key_code: 49, modifiers: CMD };

/// The Info.plist the bundle ships: loupe-hud/bundle/launcher/Info.plist,
/// which loupe-hud/bundle/make-bundles.sh puts in Loupe Launcher.app. It is
/// LoupeLauncher/Info.plist with the Xcode build settings substituted
/// (`$(EXECUTABLE_NAME)` is the product name). One copy: this parses it.
pub fn info_plist() -> plist::Dictionary {
    plist::Value::from_reader_xml(&include_bytes!("../../bundle/launcher/Info.plist")[..])
        .ok()
        .and_then(plist::Value::into_dictionary)
        .expect("bundle/launcher/Info.plist is a dictionary")
}

/// Log levels the delegate uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Notice,
    Error,
}

/// The effects of launching. The real one is NSApplication, os.Logger,
/// `parent_watch::watch` with `NSApp.terminate`, the AppIndex queries, the
/// HotKeyCenter and the Snapper: `super::appkit` (macOS).
pub trait Shell {
    /// `LauncherDelegate()`: make the HotKeyCenter, which installs its
    /// handler on the application event target, and the AppIndex.
    fn make_delegate(&mut self);
    fn set_activation_policy_accessory(&mut self);
    fn log(&mut self, category: &str, level: Level, line: String);
    /// Watch `pid`; on its exit log [`parent_exit_line`] and terminate.
    fn watch_parent(&mut self, pid: i32);
    /// Make the LauncherController.
    fn make_controller(&mut self);
    /// Arm `index.onChange` with an [`IconGate`].
    fn arm_icon_preload(&mut self);
    fn start_index(&mut self);
    /// Bind `chord` to [`super::Action::TogglePanel`].
    fn register_toggle(&mut self, chord: Chord) -> Result<(), OsStatus>;
    fn start_snapper(&mut self);
}

/// `main` and then `applicationDidFinishLaunching`, in Swift's order.
pub fn launch(
    shell: &mut dyn Shell,
    environment: &HashMap<String, String>,
    check: &dyn permission_report::PermissionCheck,
) {
    before_run(shell);
    did_finish_launching(shell, environment, check);
}

/// `main` before `app.run()`.
pub fn before_run(shell: &mut dyn Shell) {
    shell.make_delegate();
    shell.set_activation_policy_accessory();
}

/// `applicationDidFinishLaunching`. Swift makes the controller before the
/// index starts, so the controller's warm-up rank runs over an empty index;
/// kept.
pub fn did_finish_launching(
    shell: &mut dyn Shell,
    environment: &HashMap<String, String>,
    check: &dyn permission_report::PermissionCheck,
) {
    shell.log(permission_report::CATEGORY, Level::Notice, permission_report::line(check));
    if let Some(pid) = parent_watch::parent_pid(environment) {
        shell.watch_parent(pid);
    }
    shell.make_controller();
    shell.arm_icon_preload();
    shell.start_index();
    let line = match shell.register_toggle(COMMAND_SPACE) {
        Ok(()) => (Level::Info, "Command-Space bound".to_string()),
        Err(status) => (Level::Error, format!("Command-Space refused: {status}")),
    };
    shell.log(LOG_CATEGORY, line.0, line.1);
    shell.start_snapper();
}

/// What `loupe-launcher` was asked to do. The Swift app ignores its
/// arguments; `--selftest` and `--help` are the port's, as loupe-hud's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Run, as Swift does whatever it is given; `ignored` holds the
    /// arguments that chose nothing, for a line on standard error.
    Run { ignored: Vec<String> },
    /// Build the panel and the index, show nothing, bind nothing, move
    /// nothing; one line per part.
    Selftest,
    /// Draw the panel into PNG files in the folder and exit.
    Render(std::path::PathBuf),
    /// Measure the index, the matching and the drawing, and exit.
    Timings,
    Help,
    /// `--render` without its folder: the usage on standard error, exit 2.
    Misused,
}

// Written without line continuations, which would strip the indentation.
pub const USAGE: &str = concat!(
    "usage: loupe-launcher [--render FOLDER | --timings | --selftest | --help]\n",
    "\n",
    "  (no argument)  run Loupe Launcher: Command-Space opens the panel, and\n",
    "                 Magnet's snapping chords are bound while Magnet is not running\n",
    "  --render FOLDER\n",
    "                 draw the panel into PNG files in FOLDER, showing no window\n",
    "  --timings      measure the index, the matching and the drawing, showing no\n",
    "                 window\n",
    "  --selftest     build the panel and the app index without showing a window,\n",
    "                 binding a hot key or moving a window; one line per part\n",
    "  --help, -h     print this text\n",
    "\n",
    "Any other arguments are ignored, as the Swift app ignores them, so that one\n",
    "passed at launch (an AppKit -NS default) cannot stop it starting.\n",
);

/// The arguments after the program name. Only a flag of its own, alone,
/// chooses something else than running: an argument nobody
/// expected must not stop the program at launch, where Loupe's supervisor
/// would relaunch it into the same stop.
pub fn parse_args(args: &[String]) -> Command {
    match args {
        [a] if a == "--selftest" => Command::Selftest,
        [a] if a == "--timings" => Command::Timings,
        [a, folder] if a == "--render" => Command::Render(folder.into()),
        [a] if a == "--render" => Command::Misused,
        [a] if a == "--help" || a == "-h" => Command::Help,
        _ => Command::Run { ignored: args.to_vec() },
    }
}

/// The line `loupe-launcher` writes to standard error before running with
/// arguments it ignores.
pub fn ignored_line(ignored: &[String]) -> Option<String> {
    (!ignored.is_empty()).then(|| format!("loupe-launcher: ignoring arguments: {}", ignored.join(" ")))
}

/// What the parent watch logs before it terminates the app.
pub fn parent_exit_line(pid: i32) -> String {
    format!("Loupe ({pid}) exited: quitting")
}

/// `iconsLoaded`: the icons are preloaded once, at the first index change
/// that leaves candidates.
#[derive(Debug, Default)]
pub struct IconGate {
    loaded: bool,
}

impl IconGate {
    /// True when this change should preload the icons.
    pub fn changed(&mut self, candidates_empty: bool) -> bool {
        if !self.loaded && !candidates_empty {
            self.loaded = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        steps: Vec<String>,
        refuse: Option<OsStatus>,
    }
    impl Shell for Recorder {
        fn make_delegate(&mut self) {
            self.steps.push("delegate".into());
        }
        fn set_activation_policy_accessory(&mut self) {
            self.steps.push("accessory".into());
        }
        fn log(&mut self, category: &str, level: Level, line: String) {
            self.steps.push(format!("log {category} {level:?} {line}"));
        }
        fn watch_parent(&mut self, pid: i32) {
            self.steps.push(format!("watch {pid}"));
        }
        fn make_controller(&mut self) {
            self.steps.push("controller".into());
        }
        fn arm_icon_preload(&mut self) {
            self.steps.push("icons".into());
        }
        fn start_index(&mut self) {
            self.steps.push("index".into());
        }
        fn register_toggle(&mut self, chord: Chord) -> Result<(), OsStatus> {
            self.steps.push(format!("register {} {:#x}", chord.key_code, chord.modifiers));
            self.refuse.map_or(Ok(()), Err)
        }
        fn start_snapper(&mut self) {
            self.steps.push("snapper".into());
        }
    }

    struct Trusted(bool);
    impl permission_report::PermissionCheck for Trusted {
        fn accessibility(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn launch_runs_the_swift_order_and_watches_loupe() {
        let mut r = Recorder::default();
        let env = HashMap::from([("LOUPE_PID".to_string(), "4242".to_string())]);
        launch(&mut r, &env, &Trusted(true));
        assert_eq!(
            r.steps,
            [
                "delegate",
                "accessory",
                "log Permissions Notice permissions: Accessibility=yes",
                "watch 4242",
                "controller",
                "icons",
                "index",
                "register 49 0x100",
                "log App Info Command-Space bound",
                "snapper",
            ]
        );
    }

    #[test]
    fn launch_without_loupe_skips_the_watch_and_logs_a_refused_chord() {
        let mut r = Recorder { refuse: Some(-9878), ..Default::default() };
        launch(&mut r, &HashMap::new(), &Trusted(false));
        assert!(!r.steps.iter().any(|s| s.starts_with("watch")));
        assert!(r.steps.contains(&"log App Error Command-Space refused: -9878".to_string()));
        assert_eq!(r.steps.last().unwrap(), "snapper");
    }

    #[test]
    fn icons_preload_once_at_the_first_change_with_candidates() {
        let mut g = IconGate::default();
        assert!(!g.changed(true));
        assert!(g.changed(false));
        assert!(!g.changed(false));
    }

    #[test]
    fn info_plist_matches_the_bundle() {
        let d = info_plist();
        assert_eq!(d.get("CFBundleIdentifier").and_then(|v| v.as_string()), Some(BUNDLE_ID));
        assert_eq!(d.get("LSUIElement").and_then(|v| v.as_boolean()), Some(true));
        assert_eq!(d.get("LSMinimumSystemVersion").and_then(|v| v.as_string()), Some("14.0"));
        assert_eq!(d.get("CFBundleExecutable").and_then(|v| v.as_string()), Some(NAME));
        assert_eq!(d.get("CFBundleName").and_then(|v| v.as_string()), Some(NAME));
        assert_eq!(d.get("CFBundleDisplayName").and_then(|v| v.as_string()), Some(NAME));
        assert_eq!(d.get("CFBundleShortVersionString").and_then(|v| v.as_string()), Some(SHORT_VERSION));
        assert_eq!(d.get("CFBundleVersion").and_then(|v| v.as_string()), Some(BUILD));
        assert_eq!(d.get("LSMinimumSystemVersion").and_then(|v| v.as_string()), Some(MINIMUM_SYSTEM));
        assert_eq!(d.get("NSPrincipalClass").and_then(|v| v.as_string()), Some("NSApplication"));
        assert_eq!(d.len(), 12);
        assert_eq!(parent_exit_line(7), "Loupe (7) exited: quitting");
    }

    /// The first `MACOSX_DEPLOYMENT_TARGET` in a stretch of project.yml,
    /// quoted or not.
    fn deployment_target(yml: &str) -> Option<&str> {
        let line = yml.lines().find_map(|l| l.trim().strip_prefix("MACOSX_DEPLOYMENT_TARGET:"))?;
        Some(line.trim().trim_matches('"'))
    }

    #[test]
    fn the_deployment_target_is_read_quoted_or_not_and_only_where_set() {
        assert_eq!(deployment_target("  a: 1\n    MACOSX_DEPLOYMENT_TARGET: \"15.2\"\n"), Some("15.2"));
        assert_eq!(deployment_target("    MACOSX_DEPLOYMENT_TARGET: 13.0\n"), Some("13.0"));
        assert_eq!(deployment_target("    PRODUCT_NAME: x\n"), None);
    }

    /// The Swift helper's own Info.plist (read only; it is in this
    /// repository, so its absence fails the test): every key and value the
    /// same once Xcode's three build settings are filled in, each as
    /// project.yml's LoupeLauncher target sets it. The Launcher has no asset
    /// catalog, so actool adds no icon key.
    #[test]
    fn the_bundle_matches_the_swift_helpers_info_plist() {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../helpers/LoupeLauncher/Info.plist");
        let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}; this test compares against the Swift helper's file", p.display()));
        for setting in ["$(EXECUTABLE_NAME)", "$(PRODUCT_BUNDLE_IDENTIFIER)", "$(MACOSX_DEPLOYMENT_TARGET)"] {
            assert!(text.contains(setting), "{setting}");
        }
        let text = text
            .replace("$(EXECUTABLE_NAME)", NAME)
            .replace("$(PRODUCT_BUNDLE_IDENTIFIER)", BUNDLE_ID)
            .replace("$(MACOSX_DEPLOYMENT_TARGET)", MINIMUM_SYSTEM);
        let swift = plist::Value::from_reader_xml(text.as_bytes()).unwrap().into_dictionary().unwrap();
        assert_eq!(swift, info_plist());
        let yml = std::fs::read_to_string(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../helpers/project.yml")).unwrap();
        let start = yml.find("  LoupeLauncher:").unwrap();
        // To the next target (HelpersTests sets its own deployment target).
        let end = yml[start + 1..].find("\n  HelpersTests:").map_or(yml.len(), |i| start + 1 + i);
        let launcher = &yml[start..end];
        assert!(launcher.contains(&format!("PRODUCT_BUNDLE_IDENTIFIER: {BUNDLE_ID}\n")));
        assert!(launcher.contains(&format!("PRODUCT_NAME: \"{NAME}\"\n")) || launcher.contains(&format!("PRODUCT_NAME: {NAME}\n")));
        assert_eq!(deployment_target(launcher), Some(MINIMUM_SYSTEM), "the Launcher's MACOSX_DEPLOYMENT_TARGET");
    }

    #[test]
    fn the_launch_splits_at_the_run_loop() {
        let mut r = Recorder::default();
        before_run(&mut r);
        assert_eq!(r.steps, ["delegate", "accessory"]);
        did_finish_launching(&mut r, &HashMap::new(), &Trusted(true));
        assert_eq!(r.steps[2], "log Permissions Notice permissions: Accessibility=yes");
        assert_eq!(r.steps.last().unwrap(), "snapper");
    }

    #[test]
    fn the_arguments_choose_run_selftest_or_help() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(a(&[]), Command::Run { ignored: vec![] });
        assert_eq!(a(&["--selftest"]), Command::Selftest);
        assert_eq!(a(&["--timings"]), Command::Timings);
        assert_eq!(a(&["--render", "/tmp/x"]), Command::Render("/tmp/x".into()));
        assert_eq!(a(&["--render"]), Command::Misused, "a picture asked for never starts the launcher");
        assert_eq!(a(&["-h"]), Command::Help);
        assert_eq!(a(&["--help"]), Command::Help);
        assert_eq!(ignored_line(&[]), None);
    }

    #[test]
    fn an_argument_nobody_expected_runs_the_launcher_as_swift_does() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let run = |v: &[&str]| Command::Run { ignored: v.iter().map(|s| s.to_string()).collect() };
        // An AppKit default passed at launch, a typo, and a known option
        // with something after it all run rather than stop.
        assert_eq!(a(&["-NSDocumentRevisionsDebugMode", "YES"]), run(&["-NSDocumentRevisionsDebugMode", "YES"]));
        assert_eq!(a(&["--selftest-platform"]), run(&["--selftest-platform"]));
        assert_eq!(a(&["--selftest", "x"]), run(&["--selftest", "x"]));
        assert_eq!(
            ignored_line(&["-NSQuitAlwaysKeepsWindows".into(), "NO".into()]).as_deref(),
            Some("loupe-launcher: ignoring arguments: -NSQuitAlwaysKeepsWindows NO")
        );
    }

    #[test]
    fn the_usage_keeps_its_columns() {
        let lines: Vec<&str> = USAGE.lines().collect();
        assert_eq!(lines[0], "usage: loupe-launcher [--render FOLDER | --timings | --selftest | --help]");
        assert_eq!(lines[1], "");
        // Each option starts two spaces in; each description, and its
        // wrapped line, starts at column 17.
        for line in lines[2..].iter().take_while(|l| !l.is_empty()) {
            assert!(line.starts_with("  "), "{line:?} is not indented");
            if *line == "  --render FOLDER" {
                continue;
            }
            assert_eq!(line.char_indices().nth(17).map(|(_, c)| c != ' '), Some(true), "{line:?}");
            assert_eq!(&line[15..17], "  ", "{line:?}");
        }
        assert!(lines[3].starts_with("                 Magnet's snapping chords"));
        assert!(lines[9].starts_with("                 binding a hot key"));
        assert!(USAGE.ends_with("cannot stop it starting.\n"));
    }
}
