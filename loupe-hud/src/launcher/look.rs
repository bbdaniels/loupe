//! `loupe-launcher --render FOLDER` and `--timings`: what is drawn, under
//! what name, and what is measured. The same views and measurements were
//! made of the Swift launcher on 2026-12-29, so the two can be laid side by
//! side. The drawing itself is `super::appkit::look` (macOS).

/// One picture: what is typed, what is done then, and its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    pub name: &'static str,
    pub query: &'static str,
    /// Presses of the down arrow.
    pub down: usize,
    /// The row a pointer rests on.
    pub pointer: Option<usize>,
    pub then: Then,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Nothing,
    /// The query itself is selected.
    SelectAll,
    /// The index holds [`STAGED`] for this picture.
    Staged,
}

/// An app whose name is wider than its label, which no Mac has.
pub const STAGED: (&str, &str) = (
    "Zyxwv Made Up Application With a Name Far Longer Than the Label That Holds It Can Show in One Row",
    "/System/Applications/Utilities/Terminal.app",
);

const fn shot(name: &'static str, query: &'static str) -> Shot {
    Shot { name, query, down: 0, pointer: None, then: Then::Nothing }
}

pub const SHOTS: [Shot; 13] = [
    shot("empty", ""),
    shot("spaces", "  "),
    shot("several", "s"),
    Shot { down: 3, ..shot("several-lower-selected", "s") },
    Shot { pointer: Some(5), ..shot("several-pointer-on-row-6", "s") },
    Shot { down: 9, ..shot("last-row-selected", "s") },
    shot("two", "saf"),
    shot("one", "obsidian"),
    Shot { then: Then::SelectAll, ..shot("one-query-selected", "obsidian") },
    shot("none", "zqx"),
    shot("long-name", "adobe creative"),
    Shot { then: Then::Staged, ..shot("long-name-staged", "zyxwv") },
    shot("long-query", "the quick brown fox jumps over the lazy dog and then opens an app that nobody has installed"),
];

/// The folder within the asked for one that holds the same pictures as Core
/// Animation composites them, as the screen does.
pub const COMPOSITED: &str = "composited";

impl Shot {
    /// `several-light.png`, `several-dark.png`.
    pub fn file_name(&self, dark: bool) -> String {
        format!("{}-{}.png", self.name, if dark { "dark" } else { "light" })
    }
}

/// The queries `--timings` types.
pub const TIMED: [&str; 3] = ["s", "saf", "safari"];

/// One line of `--timings`, as the Swift reference wrote it.
pub fn timing_line(name: &str, ms: &[f64]) -> String {
    let mut s = ms.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    let median = if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 };
    format!(
        "TIME\t{name}\tn={n}\tmedian {median:.4} ms\tlowest {:.4}\t90th percentile {:.4}\thighest {:.4}\tfirst {:.4}",
        s[0],
        s[(n * 9 / 10).min(n - 1)],
        s[n - 1],
        ms[0]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_picture_has_a_name_of_its_own() {
        let names: std::collections::BTreeSet<String> =
            SHOTS.iter().flat_map(|s| [s.file_name(false), s.file_name(true)]).collect();
        assert_eq!(names.len(), 26);
        assert!(names.contains("several-lower-selected-dark.png"));
    }

    #[test]
    fn a_timing_line_gives_the_median_and_the_spread() {
        assert_eq!(
            timing_line("x", &[3.0, 1.0, 2.0, 10.0]),
            "TIME\tx\tn=4\tmedian 2.5000 ms\tlowest 1.0000\t90th percentile 10.0000\thighest 10.0000\tfirst 3.0000"
        );
        assert!(timing_line("x", &[3.0, 1.0, 2.0]).contains("median 2.0000"));
    }
}
