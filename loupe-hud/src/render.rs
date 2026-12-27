//! `loupe-hud --render <folder>`: the panel's tabs, the note window, the
//! inline editor, the ask box and the popovers drawn from the real services
//! and the vault into PNG files, with no window ordered on screen. What is
//! drawn, at what size and under what name, and the guards that keep the run
//! read only, are here and tested on Linux; `ui/render.rs` builds the views
//! and draws them.

use std::sync::Arc;
use std::time::Duration;

use crate::procs::gate::{GateRunner, SessionHost};
use crate::terminal::{Programs, Workspace};

/// The main panel as Ben keeps it, in points.
pub const PANEL_SIZE: (f64, f64) = (490.0, 923.0);
/// Pixels to a point.
pub const PIXELS_PER_POINT: f64 = 2.0;

/// How long the two gates may take to answer before the roster is drawn
/// without them.
pub const GATE_LIMIT: Duration = Duration::from_secs(10);
/// How long the run waits for the vault, the sessions and their filing.
/// What has not loaded by then is drawn as it stands.
pub const LOAD_LIMIT: Duration = Duration::from_secs(17);
/// The whole run: a run still going then is stuck, and ends with exit 3.
pub const RUN_LIMIT: Duration = Duration::from_secs(29);

/// One picture of each appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Projects,
    Sessions,
    Today,
    Ask,
    Note,
    Editor,
    AskBox,
    UsagePopover,
    InfoPopover,
    NewProject,
}

impl View {
    pub const ALL: [View; 10] = [
        View::Projects,
        View::Sessions,
        View::Today,
        View::Ask,
        View::Note,
        View::Editor,
        View::AskBox,
        View::UsagePopover,
        View::InfoPopover,
        View::NewProject,
    ];

    pub fn name(self) -> &'static str {
        match self {
            View::Projects => "projects",
            View::Sessions => "sessions",
            View::Today => "today",
            View::Ask => "ask",
            View::Note => "note-window",
            View::Editor => "inline-editor",
            View::AskBox => "ask-box",
            View::UsagePopover => "usage-popover",
            View::InfoPopover => "info-popover",
            View::NewProject => "new-project",
        }
    }

    /// `projects-light.png`, `projects-dark.png`.
    pub fn file_name(self, dark: bool) -> String {
        format!("{}-{}.png", self.name(), if dark { "dark" } else { "light" })
    }
}

/// A length in points as whole pixels.
pub fn pixels(points: f64) -> isize {
    (points * PIXELS_PER_POINT).round().max(1.0) as isize
}

/// The gate for a run that changes nothing: `live` and `procs`, which only
/// report, pass; every other verb (`ask`, `end`, `reap`, `launch`) is refused
/// as a gate that could not start.
pub struct ReadOnlyGate(pub Arc<dyn GateRunner>);

impl GateRunner for ReadOnlyGate {
    fn run_gate(&self, host: SessionHost, args: &[String], stdin: Option<&[u8]>, timeout: Duration)
        -> Option<(i32, Vec<u8>)> {
        match args {
            [verb] if verb == "live" || verb == "procs" => self.0.run_gate(host, args, stdin, timeout),
            _ => None,
        }
    }
}

/// No program runs, no app opens and no alert shows.
pub struct Nothing;

impl Programs for Nothing {
    fn run(&self, program: &str, _: &[String], _: Option<&[u8]>, _: Option<&str>) -> Result<(i32, Vec<u8>), String> {
        Err(format!("{program}: this run only reads"))
    }
}

impl Workspace for Nothing {
    fn activate_loupe(&self) -> bool {
        false
    }
    fn open(&self, _: &str) -> bool {
        false
    }
    fn alert(&self, _: &str, _: &str) {}
}

/// The opening paragraphs of a note, for the inline editor, which edits a
/// passage and never a whole note: the first `max` characters of the text
/// after its front matter, cut at a line's end.
pub fn passage(note: &str, max: usize) -> String {
    let body = match note.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")) {
        Some((_, body)) => body,
        None => note,
    };
    let mut out = String::new();
    for line in body.trim().lines() {
        if !out.is_empty() && out.chars().count() + line.chars().count() > max {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    #[test]
    fn each_view_has_a_file_of_its_own_in_each_appearance() {
        let names: BTreeSet<String> =
            View::ALL.iter().flat_map(|v| [v.file_name(false), v.file_name(true)]).collect();
        assert_eq!(names.len(), 20);
        assert!(names.contains("projects-light.png") && names.contains("ask-box-dark.png"));
    }

    #[test]
    fn the_panel_is_drawn_at_two_pixels_a_point() {
        assert_eq!((pixels(PANEL_SIZE.0), pixels(PANEL_SIZE.1)), (980, 1846));
        assert_eq!(pixels(0.0), 1, "never an empty bitmap");
    }

    #[test]
    fn the_waits_end_before_the_run_does_and_the_run_within_thirty_seconds() {
        assert!(GATE_LIMIT < LOAD_LIMIT && LOAD_LIMIT < RUN_LIMIT);
        assert!(RUN_LIMIT < Duration::from_secs(30));
    }

    #[test]
    fn only_the_gates_reports_pass() {
        #[derive(Default)]
        struct Seen(Mutex<Vec<String>>);
        impl GateRunner for Seen {
            fn run_gate(&self, _: SessionHost, args: &[String], _: Option<&[u8]>, _: Duration) -> Option<(i32, Vec<u8>)> {
                self.0.lock().unwrap().push(args.join(" "));
                Some((0, vec![]))
            }
        }
        let seen = Arc::new(Seen::default());
        let gate = ReadOnlyGate(seen.clone());
        for args in [vec!["live"], vec!["procs"], vec!["reap", "12", "34"], vec!["end", "s1"], vec!["ask"], vec!["launch"]] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            gate.run_gate(SessionHost::Mac, &args, None, Duration::ZERO);
        }
        assert_eq!(*seen.0.lock().unwrap(), ["live", "procs"]);
    }

    #[test]
    fn the_editors_passage_is_the_notes_opening_without_its_front_matter() {
        assert_eq!(passage("---\ntags: [a]\n---\n\nOne.\nTwo.\n", 600), "One.\nTwo.");
        assert_eq!(passage("aaaa\nbbbb\ncccc", 10), "aaaa\nbbbb");
        assert_eq!(passage("a line longer than the limit", 5), "a line longer than the limit");
        assert_eq!(passage("", 5), "");
    }
}
