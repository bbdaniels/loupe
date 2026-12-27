//! LoupeHUD's lights file, parsed into plain Rust types. No macOS dependency:
//! the tests run on the Linux host.
//!
//! The writer is `WezTerm.lightsJSON` and `WezTerm.publishLights` in
//! helpers/LoupeHUD/Services/WezTermService.swift: a JSON object
//! `{"at": <seconds since 1970>, "tabs": [{"pane", "tab", "light", "cwd",
//! "project", "color"}]}` (the last two left out while unknown),
//! keys sorted, rows sorted by pane, written atomically on each change and at
//! least every 30 seconds, at `~/Library/Caches/Loupe/wezterm-lights.json`.
//! The light names are `SessionLight.name` (VaultProjectTree.swift). The other
//! reader, wezterm-gui's trial module (`parse_lights`), takes a file older
//! than 90 seconds to mean the HUD is not running; so does this one.

use serde::Deserialize;
use std::path::PathBuf;

/// Older than this, the HUD is not writing the file (wezterm-gui
/// `LIGHTS_STALE_AFTER_SECS`).
pub const STALE_AFTER_SECS: i64 = 90;

/// The file's path under a home folder.
pub fn path_under(home: &std::path::Path) -> PathBuf {
    home.join("Library/Caches/Loupe/wezterm-lights.json")
}

/// A session's light (`SessionLight` in helpers/LoupeHUD).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Light {
    Running,
    Holding,
    Attention,
    NoTab,
    /// A name this reader does not know; kept so a new light shows as itself.
    Other(String),
}

impl Light {
    pub fn from_name(name: &str) -> Self {
        match name {
            "running" => Self::Running,
            "holding" => Self::Holding,
            "attention" => Self::Attention,
            "no-tab" => Self::NoTab,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Holding => "holding",
            Self::Attention => "attention",
            Self::NoTab => "no-tab",
            Self::Other(name) => name,
        }
    }

    /// The dot's color as the Swift HUD names it (`SessionLight.color`,
    /// VaultTabView.swift: SwiftUI's system green, orange, red and gray).
    pub fn color(&self) -> DotColor {
        match self {
            Self::Running => DotColor::Green,
            Self::Holding => DotColor::Orange,
            Self::Attention => DotColor::Red,
            Self::NoTab | Self::Other(_) => DotColor::Gray,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DotColor {
    Green,
    Orange,
    Red,
    Gray,
}

/// One row: a WezTerm pane, its tab's title, its light and folder, and what
/// the tab wears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabLight {
    pub pane: u64,
    pub tab: String,
    pub light: Light,
    pub cwd: String,
    /// The row the panel files the session under, a project's folder or
    /// "General", which the tab shows as its name; None until it is filed.
    pub project: Option<String>,
    /// Its project's color as `#rrggbb`, which the tab and its pane wear;
    /// None leaves `sessions.py` the color of the session's own folder.
    pub color: Option<String>,
}

impl TabLight {
    /// The row's identity, printed on a click.
    pub fn identity(&self) -> String {
        format!(
            "pane={} light={} tab={:?} cwd={:?}",
            self.pane,
            self.light.name(),
            self.tab,
            self.cwd
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lights {
    /// When the HUD wrote the file, seconds since 1970.
    pub at: i64,
    /// Sorted by pane, as the writer sorts them.
    pub tabs: Vec<TabLight>,
}

impl Lights {
    pub fn is_stale(&self, now: i64) -> bool {
        now - self.at > STALE_AFTER_SECS
    }
}

#[derive(Deserialize)]
struct RawFile {
    at: i64,
    tabs: Vec<RawRow>,
}

#[derive(Deserialize)]
struct RawRow {
    pane: u64,
    #[serde(default)]
    tab: String,
    light: String,
    #[serde(default)]
    cwd: String,
    project: Option<String>,
    color: Option<String>,
}

pub fn parse(json: &str) -> Result<Lights, serde_json::Error> {
    let raw: RawFile = serde_json::from_str(json)?;
    let mut tabs: Vec<TabLight> = raw
        .tabs
        .into_iter()
        .map(|r| TabLight {
            pane: r.pane,
            tab: r.tab,
            light: Light::from_name(&r.light),
            cwd: r.cwd,
            project: r.project,
            color: r.color,
        })
        .collect();
    tabs.sort_by_key(|t| t.pane);
    Ok(Lights { at: raw.at, tabs })
}

pub fn read(path: &std::path::Path) -> std::io::Result<Lights> {
    let text = std::fs::read_to_string(path)?;
    parse(&text).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written from `WezTerm.lightsJSON` and its test
    /// (helpers/HelpersTests/WezTermServiceTests.swift): sorted keys, rows by
    /// pane, `at` in whole seconds.
    const FIXTURE: &str = include_str!("../fixtures/wezterm-lights.json");

    #[test]
    fn the_fixture_parses_into_rows_by_pane() {
        let lights = parse(FIXTURE).unwrap();
        assert_eq!(lights.at, 1_766_620_800);
        assert_eq!(
            lights.tabs.iter().map(|t| t.pane).collect::<Vec<_>>(),
            [1, 7, 12, 30]
        );
        assert_eq!(lights.tabs[1].tab, "projects (Mac)");
        assert_eq!(lights.tabs[1].cwd, "/Users/u/Projects");
        assert_eq!(
            lights.tabs.iter().map(|t| t.light.clone()).collect::<Vec<_>>(),
            [Light::Running, Light::Holding, Light::Attention, Light::NoTab]
        );
    }

    #[test]
    fn each_light_has_the_swift_huds_color_and_name() {
        for (name, color) in [
            ("running", DotColor::Green),
            ("holding", DotColor::Orange),
            ("attention", DotColor::Red),
            ("no-tab", DotColor::Gray),
        ] {
            let light = Light::from_name(name);
            assert_eq!(light.name(), name);
            assert_eq!(light.color(), color);
        }
    }

    #[test]
    fn an_unknown_light_is_kept_by_name_and_drawn_gray() {
        let lights = parse(r#"{"at": 5, "tabs": [{"pane": 2, "light": "dancing"}]}"#).unwrap();
        assert_eq!(lights.tabs[0].light, Light::Other("dancing".into()));
        assert_eq!(lights.tabs[0].light.color(), DotColor::Gray);
        assert_eq!(lights.tabs[0].cwd, "");
        assert_eq!(lights.tabs[0].tab, "");
        assert_eq!((&lights.tabs[0].project, &lights.tabs[0].color), (&None, &None));
    }

    #[test]
    fn rows_out_of_order_are_sorted_by_pane() {
        let lights = parse(
            r#"{"at": 5, "tabs": [{"pane": 9, "light": "running"}, {"pane": 3, "light": "holding"}]}"#,
        )
        .unwrap();
        assert_eq!(lights.tabs.iter().map(|t| t.pane).collect::<Vec<_>>(), [3, 9]);
    }

    #[test]
    fn a_file_older_than_ninety_seconds_is_stale() {
        let lights = parse(FIXTURE).unwrap();
        assert!(!lights.is_stale(lights.at + 90));
        assert!(lights.is_stale(lights.at + 91));
    }

    #[test]
    fn a_broken_file_is_an_error_not_an_empty_list() {
        assert!(parse("").is_err());
        assert!(parse(r#"{"tabs": []}"#).is_err());
        assert!(parse(r#"{"at": 1, "tabs": [{"light": "running"}]}"#).is_err());
    }

    #[test]
    fn an_empty_list_parses() {
        assert_eq!(parse(r#"{"at": 1, "tabs": []}"#).unwrap().tabs, vec![]);
    }

    #[test]
    fn the_identity_names_pane_light_tab_and_folder() {
        let lights = parse(FIXTURE).unwrap();
        assert_eq!(
            lights.tabs[1].identity(),
            r#"pane=7 light=holding tab="projects (Mac)" cwd="/Users/u/Projects""#
        );
    }

    #[test]
    fn the_path_is_under_library_caches_loupe() {
        assert_eq!(
            path_under(std::path::Path::new("/Users/u")),
            PathBuf::from("/Users/u/Library/Caches/Loupe/wezterm-lights.json")
        );
    }
}
