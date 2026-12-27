//! The info popover ("Setup & Info"): its requirement checks, its sections'
//! text, the Launch row and the claude.ai cookie row. Ported from
//! `InfoPopover`, `StatusRow`, `InfoRow`, `LaunchSection`,
//! `TabToggleSection` and `ClaudeAICookieSection` in
//! helpers/LoupeHUD/Views/HUDPanel/HUDContentView.swift.
//!
//! Swift oddities kept:
//! - Python 3 is still looked for, though its row is commented out.
//! - The Fira check asks only for "Fira Sans" and the row names both.

use std::path::Path;

pub const WIDTH: f64 = 320.0;
pub const PADDING: f64 = 14.0;
pub const TITLE: &str = "LoupeHUD";
pub const REQUIREMENTS: &str = "Requirements";
pub const TABS: &str = "Tabs";
pub const LAUNCH: &str = "Launch";
pub const USAGE: &str = "Claude.ai Usage";
pub const FEATURES: &str = "Features";
/// Between the sections, and between a section's rows (the Tabs section's
/// are closer).
pub const SECTION_SPACING: f64 = 14.0;
pub const ROW_SPACING: f64 = 8.0;
pub const TAB_ROW_SPACING: f64 = 6.0;
pub const GITHUB: &str = "GitHub";
pub const GITHUB_URL: &str = "https://github.com/bbdaniels/ClaudeHUD";

/// Where `claude` may be installed.
pub fn cli_paths(home: &str) -> [String; 5] {
    [
        format!("{home}/.local/bin/claude"),
        "/usr/local/bin/claude".into(),
        "/opt/homebrew/bin/claude".into(),
        format!("{home}/.npm-global/bin/claude"),
        format!("{home}/.claude/local/claude"),
    ]
}

pub fn cli_found(home: &str, exists: &dyn Fn(&str) -> bool) -> bool {
    cli_paths(home).iter().any(|p| exists(p))
}

/// Computed as in Swift; no row shows it.
pub fn python3_found(exists: &dyn Fn(&str) -> bool) -> bool {
    ["/usr/bin/python3", "/opt/homebrew/bin/python3", "/usr/local/bin/python3"].iter().any(|p| exists(p))
}

pub fn fira_found(families: &[String]) -> bool {
    families.iter().any(|f| f == "Fira Sans")
}

pub fn file_exists(p: &str) -> bool {
    Path::new(p).exists()
}

/// One `StatusRow`: symbol, its color name, label, detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusRow {
    pub symbol: &'static str,
    pub color: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
}

pub fn status_rows(cli: bool, fira: bool) -> [StatusRow; 2] {
    let row = |ok: bool, label, yes, no| StatusRow {
        symbol: if ok { "checkmark.circle.fill" } else { "xmark.circle" },
        color: if ok { "green" } else { "orange" },
        label,
        detail: if ok { yes } else { no },
    };
    [
        row(cli, "Claude CLI", "Installed", "Not found -- install from claude.ai"),
        row(fira, "Fira Sans / Code", "Installed", "Optional -- using system fonts"),
    ]
}

/// The Features rows: symbol and inline Markdown text. The dancing text
/// switch follows them (slice V2's row).
pub const FEATURE_ROWS: [(&str, &str); 2] = [
    ("star.fill", "**Star:** Pin projects to a Starred section at the top of history"),
    ("terminal", "**Terminal:** Sessions open as tabs in Loupe; click `>_` for a new one, right-click to choose the machine"),
];

/// The Remote Control glyph's color: green running, orange enabled but
/// down, gray off.
pub fn server_color(pid: Option<i64>, is_enabled: bool) -> &'static str {
    if pid.is_some() {
        "green"
    } else if is_enabled {
        "orange"
    } else {
        "secondary"
    }
}

pub const PERMISSION_MODE: &str = "Permission mode";
pub const REMOTE_CONTROL: &str = "Remote Control";
pub const REMOTE_CONTROL_SYMBOL: &str = "dot.radiowaves.left.and.right";

/// The tab row's label (bold in Swift) and whether it has a switch.
pub fn tab_row(tab: super::tabs::FixedTab) -> (String, bool) {
    (format!("{}:", tab.label()), !tab.is_required())
}

/// The opacities of a tab row's icon and label (secondary, primary), shown
/// and hidden.
pub fn tab_row_opacities(hidden: bool) -> (f64, f64) {
    if hidden {
        (0.3, 0.4)
    } else {
        (1.0, 1.0)
    }
}

/// The cookie row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CookieRow {
    /// "Cookie configured" and a Remove button.
    Configured,
    /// The explanation, the field and a Save button enabled only with text.
    Entry { save_enabled: bool },
}

pub const COOKIE_CONFIGURED: &str = "Cookie configured";
pub const COOKIE_REMOVE: &str = "Remove";
pub const COOKIE_EXPLANATION: &str =
    "Read from Arc automatically when it expires; or paste your claude.ai sessionKey cookie:";
pub const COOKIE_PLACEHOLDER: &str = "sessionKey value";
pub const COOKIE_SAVE: &str = "Save";

pub fn cookie_row(has_cookie: bool, typed: &str) -> CookieRow {
    if has_cookie {
        CookieRow::Configured
    } else {
        CookieRow::Entry { save_enabled: !typed.is_empty() }
    }
}

/// What Save does with the typed text: nothing when empty (Swift's guard),
/// else save exactly what was typed.
pub fn cookie_to_save(typed: &str) -> Option<&str> {
    (!typed.is_empty()).then_some(typed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::tabs::FixedTab;

    #[test]
    fn the_cli_is_found_in_any_of_its_five_places() {
        let home = "/Users/u";
        assert!(!cli_found(home, &|_| false));
        assert!(cli_found(home, &|p| p == "/Users/u/.claude/local/claude"));
        assert!(cli_found(home, &|p| p == "/opt/homebrew/bin/claude"));
        assert!(python3_found(&|p| p == "/usr/bin/python3"));
    }

    #[test]
    fn the_requirement_rows_say_installed_or_what_to_do() {
        let [cli, fira] = status_rows(false, true);
        assert_eq!((cli.symbol, cli.color, cli.detail), ("xmark.circle", "orange", "Not found -- install from claude.ai"));
        assert_eq!((fira.label, fira.detail), ("Fira Sans / Code", "Installed"));
        assert!(fira_found(&["Fira Sans".into()]));
        assert!(!fira_found(&["Fira Code".into()]));
    }

    #[test]
    fn the_server_glyph_is_green_running_orange_down_and_gray_off() {
        assert_eq!(server_color(Some(4), false), "green");
        assert_eq!(server_color(None, true), "orange");
        assert_eq!(server_color(None, false), "secondary");
    }

    #[test]
    fn the_cookie_row_saves_only_typed_text_and_projects_has_no_switch() {
        assert_eq!(cookie_row(true, "x"), CookieRow::Configured);
        assert_eq!(cookie_row(false, ""), CookieRow::Entry { save_enabled: false });
        assert_eq!(cookie_to_save(""), None);
        assert_eq!(cookie_to_save("made-up"), Some("made-up"));
        assert_eq!(tab_row(FixedTab::Vault), ("Projects:".into(), false));
        assert_eq!(tab_row(FixedTab::Ask).1, true);
    }
}
