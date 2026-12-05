//! Loupe: the lister's rows, as the drawer reads them.
//!
//! The lister is the config's `sessions.py` (its one implementation): each
//! line is `key<TAB>project<TAB>#project color<TAB>light<TAB>#text color`.
//! An iMac session's key is its tmux session name, `rc-...`, which is its
//! tab's title; a Mac session's key is `pane:<id>`, its WezTerm pane. Here
//! the lines are parsed, grouped by project and matched to tabs; nothing is
//! derived that the lister already says.

use crate::panels::Rgb;
use mux::pane::PaneId;

/// Which tab shows a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionKey {
    /// An iMac session: the title of its tab, its tmux session name.
    Title(String),
    /// A Mac session: its WezTerm pane.
    Pane(PaneId),
}

impl SessionKey {
    pub fn parse(key: &str) -> SessionKey {
        match key.strip_prefix("pane:").and_then(|id| id.parse().ok()) {
            Some(id) => SessionKey::Pane(id),
            None => SessionKey::Title(key.to_string()),
        }
    }
}

/// One line of the lister.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub key: SessionKey,
    /// The key as the lister wrote it.
    pub raw_key: String,
    /// The vault project's name.
    pub project: String,
    /// The project's color.
    pub color: Rgb,
    /// LoupeHUD's light for the session: running, holding, attention,
    /// no-tab or none.
    pub light: String,
    /// The terminal text color the lister paints the session's tab with.
    pub text: Rgb,
}

/// `#rrggbb` as 8 bit components.
pub fn parse_hex(hex: &str) -> Option<Rgb> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some((byte(0)?, byte(2)?, byte(4)?))
}

/// The lister's output as rows, in its order. A line without its five
/// fields, or with a color that does not parse, is skipped, as the config's
/// own reading of the lister skips it.
pub fn parse_rows(out: &str) -> Vec<SessionRow> {
    out.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 5 || fields[..5].iter().any(|f| f.is_empty()) {
                return None;
            }
            Some(SessionRow {
                key: SessionKey::parse(fields[0]),
                raw_key: fields[0].to_string(),
                project: fields[1].to_string(),
                color: parse_hex(fields[2])?,
                light: fields[3].to_string(),
                text: parse_hex(fields[4])?,
            })
        })
        .collect()
}

/// The rows grouped by project: the projects in the order they first
/// appear, each with the indices of its rows in the lister's order.
pub fn group_by_project(rows: &[SessionRow]) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = vec![];
    for (idx, row) in rows.iter().enumerate() {
        match groups.iter_mut().find(|(project, _)| *project == row.project) {
            Some((_, members)) => members.push(idx),
            None => groups.push((row.project.clone(), vec![idx])),
        }
    }
    groups
}

/// The color of a light. A second copy of the config's LIGHT table
/// (wezterm.lua, the tab dot), which this must match; anything else is the
/// grey of no light.
pub fn light_rgb(light: &str) -> Rgb {
    match light {
        "running" => (0x4a, 0xde, 0x80),
        "holding" => (0xfb, 0xbf, 0x24),
        "attention" => (0xf8, 0x71, 0x71),
        _ => (0x88, 0x88, 0x88),
    }
}

/// The session a tab shows, as the config decides it for the tab's color
/// and dot (wezterm.lua `session_of`): the row keyed by the tab's title
/// (its own title, else its active pane's), else the row keyed by its
/// active pane.
pub fn session_of_tab(rows: &[SessionRow], title: &str, active_pane: PaneId) -> Option<usize> {
    rows.iter()
        .position(|row| row.key == SessionKey::Title(title.to_string()))
        .or_else(|| {
            rows.iter()
                .position(|row| row.key == SessionKey::Pane(active_pane))
        })
}

/// What a tab tells the drawer: its title as the config reads it, its
/// active pane and all its panes.
#[derive(Clone, Debug)]
pub struct TabFacts {
    pub title: String,
    pub active_pane: PaneId,
    pub panes: Vec<PaneId>,
}

/// The tab, by its index in the window, that a click on `row` activates,
/// and the pane in it to activate when that is not already its active one.
/// First the tab that shows the session (`session_of_tab`); else, for a Mac
/// session, the tab that holds its pane in a split.
pub fn tab_for_row(
    rows: &[SessionRow],
    row: usize,
    tabs: &[TabFacts],
) -> Option<(usize, Option<PaneId>)> {
    if let Some(idx) = tabs
        .iter()
        .position(|tab| session_of_tab(rows, &tab.title, tab.active_pane) == Some(row))
    {
        return Some((idx, None));
    }
    match rows.get(row)?.key {
        SessionKey::Pane(pane) => tabs
            .iter()
            .position(|tab| tab.panes.contains(&pane))
            .map(|idx| (idx, Some(pane))),
        SessionKey::Title(_) => None,
    }
}

/// The name a session row shows: an iMac session's name without the
/// launcher's `rc-`; a Mac session's pane title, else its pane number.
pub fn row_label(row: &SessionRow, pane_title: impl FnOnce(PaneId) -> Option<String>) -> String {
    match &row.key {
        SessionKey::Title(title) => title.strip_prefix("rc-").unwrap_or(title).to_string(),
        SessionKey::Pane(pane) => pane_title(*pane)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format!("pane {pane}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "rc-triage-1205\tPersonal\t#5d7331\tattention\t#cdd6f4\n\
        rc-qutub-india-1122-1451\tQutub India\t#0d6e48\tnone\t#cdd6f4\n\
        pane:7\tPersonal\t#5d7331\trunning\t#cdd6f4\n\
        a line the lister would never write\n\
        rc-bad\tBad\tnot-a-color\tnone\t#cdd6f4\n";

    #[test]
    fn rows_parse_and_bad_lines_are_skipped() {
        let rows = parse_rows(SAMPLE);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].key, SessionKey::Title("rc-triage-1205".into()));
        assert_eq!(rows[0].color, (0x5d, 0x73, 0x31));
        assert_eq!(rows[0].light, "attention");
        assert_eq!(rows[2].key, SessionKey::Pane(7));
        assert_eq!(rows[2].raw_key, "pane:7");
    }

    #[test]
    fn a_pane_key_that_is_not_a_number_is_a_title() {
        assert_eq!(
            SessionKey::parse("pane:x"),
            SessionKey::Title("pane:x".into())
        );
    }

    #[test]
    fn projects_group_in_first_appearance_order() {
        let rows = parse_rows(SAMPLE);
        assert_eq!(
            group_by_project(&rows),
            vec![
                ("Personal".to_string(), vec![0, 2]),
                ("Qutub India".to_string(), vec![1]),
            ]
        );
    }

    #[test]
    fn lights_match_the_config_table() {
        assert_eq!(light_rgb("running"), (0x4a, 0xde, 0x80));
        assert_eq!(light_rgb("holding"), (0xfb, 0xbf, 0x24));
        assert_eq!(light_rgb("attention"), (0xf8, 0x71, 0x71));
        assert_eq!(light_rgb("no-tab"), (0x88, 0x88, 0x88));
        assert_eq!(light_rgb("none"), (0x88, 0x88, 0x88));
    }

    #[test]
    fn a_tab_resolves_by_title_before_pane() {
        let rows = parse_rows(SAMPLE);
        assert_eq!(session_of_tab(&rows, "rc-triage-1205", 7), Some(0));
        assert_eq!(session_of_tab(&rows, "claude", 7), Some(2));
        assert_eq!(session_of_tab(&rows, "claude", 8), None);
    }

    fn tab(title: &str, active: PaneId, panes: &[PaneId]) -> TabFacts {
        TabFacts {
            title: title.into(),
            active_pane: active,
            panes: panes.to_vec(),
        }
    }

    #[test]
    fn a_click_finds_the_tab_that_shows_the_session() {
        let rows = parse_rows(SAMPLE);
        let tabs = vec![
            tab("zsh", 1, &[1]),
            tab("claude", 7, &[7]),
            tab("rc-qutub-india-1122-1451", 3, &[3]),
        ];
        assert_eq!(tab_for_row(&rows, 1, &tabs), Some((2, None)));
        assert_eq!(tab_for_row(&rows, 2, &tabs), Some((1, None)));
        assert_eq!(tab_for_row(&rows, 0, &tabs), None);
    }

    #[test]
    fn a_click_on_a_mac_session_in_a_split_activates_its_pane() {
        let rows = parse_rows(SAMPLE);
        let tabs = vec![tab("zsh", 1, &[1, 7])];
        assert_eq!(tab_for_row(&rows, 2, &tabs), Some((0, Some(7))));
    }

    #[test]
    fn labels() {
        let rows = parse_rows(SAMPLE);
        assert_eq!(row_label(&rows[0], |_| None), "triage-1205");
        assert_eq!(row_label(&rows[2], |_| Some("✳ Fix it".into())), "✳ Fix it");
        assert_eq!(row_label(&rows[2], |_| Some(" ".into())), "pane 7");
    }
}
