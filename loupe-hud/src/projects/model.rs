//! What each view of the Projects tab shows, from the services' state: the
//! General row, the recency sections and their rows, each row's header (its
//! light, due chip, age and launch controls) and the session and lost tree
//! lines beneath it, every text, color and padding decided here.

use super::*;
use crate::lights::{DotColor, Light};
use crate::procs::gate::SessionHost;
use crate::procs::host_procs::StrayTree;
use crate::sessions::agent::{AgentSession, DISTANT_PAST};
use crate::sessions::filing::{civil_from_days, days_from_civil};
use crate::vault::active_tasks::{days_until, due_label, NextDue};
use crate::vault::pane_color::{self, Rgb};
use crate::vault::project::VaultProject;
use crate::vault::service::VaultProjectService;
use crate::vault::tree::{project_tree, LiveSessionCounts, LiveSessionLine, Node};
use crate::vault::{civil, midnight, start_of_day, Zone, MONTHS, WEEKDAYS};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// MARK: - Colors

/// A color as the Swift views name it, before AppKit: `.primary` and
/// `.secondary` at an opacity, a system color at an opacity, or an sRGB
/// color at an opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Primary(f64),
    Secondary(f64),
    System(DotColor, f64),
    Rgb(Rgb, f64),
}

/// `PaneStyle`: a session panel's corner radius, outline width, the plate's
/// offset right and down, its ink and its muted ink.
pub const PANE_RADIUS: f64 = 2.0;
pub const PANE_OUTLINE: f64 = 2.0;
pub const PLATE_OFFSET: f64 = 3.0;
pub const INK: Rgb = Rgb { r: 0, g: 0, b: 0 };
pub const MUTED: Rgb = Rgb { r: 0x50, g: 0x50, b: 0x50 };

pub fn rgb(v: u32) -> Rgb {
    Rgb { r: (v >> 16 & 0xff) as u8, g: (v >> 8 & 0xff) as u8, b: (v & 0xff) as u8 }
}

/// `SessionLight.colorOnPastel`: the dot's hue darkened to read on a pastel.
/// An unknown light is grey, as `color` makes it.
pub fn on_pastel(light: &Light) -> Rgb {
    match light {
        Light::Running => rgb(0x15803d),
        Light::Holding => rgb(0xc2410c),
        Light::Attention => rgb(0xdc2626),
        Light::NoTab | Light::Other(_) => rgb(0x6b7280),
    }
}

/// The fixed colors of the bar, the section headers and the row controls,
/// as VaultTabView names them.
pub const BAR_SYMBOL_PAINT: Paint = Paint::Secondary(1.0);
pub const CHEVRON_PAINT: Paint = Paint::Secondary(0.5);
pub const SECTION_TITLE_PAINT: Paint = Paint::Secondary(0.7);
pub const COUNT_PAINT: Paint = Paint::Secondary(0.6);
pub const COUNT_FILL: Paint = Paint::Secondary(0.1);
pub const AGE_PAINT: Paint = Paint::Secondary(0.5);
/// The fold control: the folded count and the chevron.
pub const FOLD_PAINT: Paint = Paint::Secondary(0.6);
/// The launch button at rest.
pub const CONTROL_PAINT: Paint = Paint::Secondary(0.45);
/// The launch button under the pointer (`launchHovering`).
pub const CONTROL_HOVER_PAINT: Paint = Paint::Secondary(0.95);
pub const LAUNCHED_PAINT: Paint = Paint::System(DotColor::Green, 1.0);
/// The × in place of a dot (`.primary.opacity(0.8)`), and the number and
/// the × in a bubble (white).
pub const STOP_MARK_PAINT: Paint = Paint::Primary(0.8);
pub const BUBBLE_INK_PAINT: Paint = Paint::Rgb(Rgb { r: 0xff, g: 0xff, b: 0xff }, 1.0);

/// The bubble's width at font scale `k` for a number `text` wide: a circle,
/// or a capsule once the number needs the room.
pub fn bubble_width(text: f64, k: f64) -> f64 {
    (text + 2.0 * BUBBLE_PAD_H).max(BUBBLE_SIDE * k)
}

/// The light's trailing edge, from its line's left edge
/// (`max(inset - 2, 0)`), and how far it is moved down from the middle of the
/// whole line: up half the plate's offset on a panel, onto the panel's own
/// middle.
pub fn light_place(frame: &LineFrame, on_panel: bool) -> (f64, f64) {
    ((frame.leading - LIGHT_GAP).max(0.0), if on_panel { -PLATE_OFFSET / 2.0 } else { 0.0 })
}

/// The launch button's symbol and color: the check mark in green for
/// `LAUNCHED_SECONDS` after a launch, else the pencil, brighter under the
/// pointer.
pub fn launch_symbol(launched: bool, hovering: bool) -> (&'static str, Paint) {
    if launched {
        (SYMBOL_LAUNCHED, LAUNCHED_PAINT)
    } else if hovering {
        (SYMBOL_LAUNCH, CONTROL_HOVER_PAINT)
    } else {
        (SYMBOL_LAUNCH, CONTROL_PAINT)
    }
}

/// `showsClose`: the stop control shows its × in place of the dot or number only
/// while the pointer is on it and the session can be stopped from here
/// (`stop_enabled`: not stopping, and it has a session id).
pub fn shows_close(hovering: bool, stop_enabled: bool) -> bool {
    hovering && stop_enabled
}

/// Whether a view rebuilt under a still pointer starts hovered: the point,
/// in the view's own coordinates, lies in its visible rectangle (origin
/// and size) as `NSMouseInRect(point, rect, flipped)` counts it, which is
/// how a tracking area counts the pointer in. The left edge is in and the
/// right edge out; the top edge is in and the bottom edge out, so in a
/// flipped view (y down) the low y edge is in, and in an unflipped one
/// (y up) the high y edge is. SwiftUI keeps a line's `hovering` across a
/// republish since the line keeps its identity; AppKit's tracking areas on
/// a rebuilt line fire nothing until the pointer moves, so the look is
/// restored from where the pointer is.
pub fn under_pointer(origin: (f64, f64), size: (f64, f64), point: (f64, f64), flipped: bool) -> bool {
    let (min_y, max_y) = (origin.1, origin.1 + size.1);
    let y_in = if flipped { point.1 >= min_y && point.1 < max_y } else { point.1 > min_y && point.1 <= max_y };
    size.0 > 0.0 && size.1 > 0.0 && point.0 >= origin.0 && point.0 < origin.0 + size.0 && y_in
}

/// A lost tree line's ×: the ink on a panel, else `.secondary`, at 0.6, and
/// at 1 while the pointer is on the line.
pub fn lost_stop_paint(on_panel: bool, hovering: bool) -> Paint {
    let a = if hovering { 1.0 } else { 0.6 };
    if on_panel {
        Paint::Rgb(INK, a)
    } else {
        Paint::Secondary(a)
    }
}

/// The black wash `paneLine` lays over a panel's pastel under the pointer,
/// and the `.primary` wash of a plain line.
pub const PANEL_HOVER_WASH: f64 = 0.06;
pub const PLAIN_HOVER_WASH: f64 = 0.08;

/// The fill behind a line (`paneLine`): on a panel its pastel, darkened by
/// the black wash under the pointer (black at 0.06 over an opaque color is
/// the color times 0.94, rounded to the nearest 8 bit value); on a plain
/// line nothing at rest and the `.primary` wash under the pointer.
pub fn line_fill(pane: Option<&PaneLook>, hovering: bool) -> Option<Paint> {
    match pane {
        Some(p) if hovering => {
            let dim = |c: u8| (c as f64 * (1.0 - PANEL_HOVER_WASH)).round() as u8;
            Some(Paint::Rgb(Rgb { r: dim(p.fill.r), g: dim(p.fill.g), b: dim(p.fill.b) }, 1.0))
        }
        Some(p) => Some(Paint::Rgb(p.fill, 1.0)),
        None => hovering.then_some(Paint::Primary(PLAIN_HOVER_WASH)),
    }
}

// MARK: - Line frames

/// A line's panel when its pane color is known (`paneLine`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLook {
    /// The panel's fill: the pastel of the pane color.
    pub fill: Rgb,
    /// The plate behind it, offset right and down: the pane color, shown
    /// only while a tab here shows the session.
    pub plate: Option<Rgb>,
}

/// The paddings around a line (`paneLine`): inside the panel (zero for a
/// plain line) and outside it, and the hover wash's corner radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineFrame {
    pub inner_h: f64,
    pub inner_v: f64,
    pub leading: f64,
    pub trailing: f64,
    pub top: f64,
    pub bottom: f64,
    pub radius: f64,
}

pub fn line_frame(inset: f64, pane: Option<&PaneLook>) -> LineFrame {
    match pane {
        Some(_) => LineFrame {
            inner_h: 6.0,
            inner_v: 2.0,
            leading: inset,
            trailing: 4.0 + PLATE_OFFSET,
            top: 2.0,
            bottom: 2.0 + PLATE_OFFSET,
            radius: PANE_RADIUS,
        },
        None => LineFrame { inner_h: 0.0, inner_v: 0.0, leading: inset, trailing: 4.0, top: 2.0, bottom: 2.0, radius: 4.0 },
    }
}

fn pane_look(pane: Option<Rgb>, plate: bool) -> Option<PaneLook> {
    pane.map(|p| PaneLook { fill: pane_color::pastel(p), plate: plate.then_some(p) })
}

// MARK: - Session lines

/// One session line (`SessionLineView`), as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionLineModel {
    /// The roster row's id, which a click opens.
    pub id: String,
    pub session_id: Option<String>,
    pub is_imac: bool,
    pub name: String,
    pub machine: String,
    /// The light's color, outside the line.
    pub dot: Paint,
    /// The number of its tab, in a bubble of that color; None with no tab
    /// here, whose light is a dot.
    pub tab_number: Option<i64>,
    /// The stop control's name, which VoiceOver reads whether it shows the
    /// light or the ×.
    pub stop_label: String,
    /// The stop control works: not stopping and the session has an id.
    pub stop_enabled: bool,
    pub stopping: bool,
    pub name_paint: Paint,
    /// The clock shows: a click found it working and it opens when its turn ends.
    pub waiting: bool,
    pub meta_paint: Paint,
    pub tip: &'static str,
    pub pane: Option<PaneLook>,
    pub frame: LineFrame,
}

pub fn session_line(
    line: &LiveSessionLine,
    inset: f64,
    project_pane: Option<Rgb>,
    waiting: &BTreeSet<String>,
    stopping: bool,
) -> SessionLineModel {
    let pane = pane_color::session(line.cwd.as_deref(), project_pane);
    let on_panel = pane.is_some();
    let waiting = line.session_id.as_ref().is_some_and(|s| waiting.contains(s));
    let name_paint = if on_panel {
        Paint::Rgb(if stopping || !line.has_window { MUTED } else { INK }, 1.0)
    } else {
        Paint::Primary(if stopping { 0.45 } else if line.has_window { 0.85 } else { 0.6 })
    };
    let look = pane_look(pane, line.has_window);
    SessionLineModel {
        id: line.id.clone(),
        session_id: line.session_id.clone(),
        is_imac: line.is_imac,
        name: line.name.clone(),
        machine: line.machine.clone(),
        dot: Paint::System(line.light.color(), 1.0),
        tab_number: line.tab_number,
        stop_label: line.tab_number.map_or_else(|| STOP_SESSION.to_string(), |n| format!("{STOP_SESSION}, tab {n}")),
        stop_enabled: !stopping && line.session_id.is_some(),
        stopping,
        name_paint,
        waiting,
        meta_paint: if on_panel { Paint::Rgb(MUTED, 1.0) } else { Paint::Secondary(0.7) },
        tip: if waiting {
            LINE_TIP_WAITING
        } else if line.has_window {
            LINE_TIP_WINDOW
        } else {
            LINE_TIP_NO_TAB
        },
        frame: line_frame(inset, look.as_ref()),
        pane: look,
    }
}

/// The clock's color: muted ink on a panel, else `.secondary`.
pub fn clock_paint(on_panel: bool) -> Paint {
    if on_panel {
        Paint::Rgb(MUTED, 1.0)
    } else {
        Paint::Secondary(1.0)
    }
}

// MARK: - Lost tree lines

/// One lost tree line (`LostTreeLineView`), as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct LostLineModel {
    pub tree: StrayTree,
    pub id: String,
    pub dot: Paint,
    pub command: String,
    pub command_paint: Paint,
    /// "iMac · 12m".
    pub meta: String,
    pub meta_paint: Paint,
    /// The ×, at rest (`lost_stop_paint` under the pointer).
    pub stop_paint: Paint,
    pub stopping: bool,
    pub opacity: f64,
    pub tip: String,
    pub pane: Option<PaneLook>,
    pub frame: LineFrame,
}

/// `LostTreeLineView.age`: "12m" (at least 1m), "5h", "3d".
pub fn tree_age(seconds: i64) -> String {
    if seconds < 3600 {
        format!("{}m", (seconds / 60).max(1))
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}d", seconds / 86_400)
    }
}

/// The line's help: the command, then how many processes in which folder.
pub fn lost_tip(tree: &StrayTree) -> String {
    format!(
        "Left running by a session that has ended: {}\n{} process{} in {}",
        tree.command,
        tree.processes,
        if tree.processes == 1 { "" } else { "es" },
        if tree.cwd.is_empty() { "?" } else { &tree.cwd }
    )
}

pub fn lost_line(tree: &StrayTree, inset: f64, project_pane: Option<Rgb>, stopping: bool) -> LostLineModel {
    let cwd = (!tree.cwd.is_empty()).then_some(tree.cwd.as_str());
    // Swift passes `tree.cwd` as a non-optional; `session` reads an empty
    // one as no directory, so this is the same.
    let pane = pane_color::session(cwd, project_pane);
    let on_panel = pane.is_some();
    let machine = if tree.host == SessionHost::IMac { "iMac" } else { "MacBook" };
    // Its session is gone, so no tab shows it: never a plate.
    let look = pane_look(pane, false);
    LostLineModel {
        tree: tree.clone(),
        id: tree.id(),
        dot: if on_panel { Paint::Rgb(on_pastel(&Light::Attention), 1.0) } else { Paint::System(DotColor::Red, 1.0) },
        command: tree.command.clone(),
        command_paint: if on_panel { Paint::Rgb(MUTED, 1.0) } else { Paint::Primary(0.6) },
        meta: format!("{machine} · {}", tree_age(tree.seconds)),
        meta_paint: if on_panel { Paint::Rgb(MUTED, 1.0) } else { Paint::Secondary(0.7) },
        stop_paint: lost_stop_paint(on_panel, false),
        stopping,
        opacity: if stopping { LOST_STOPPING_OPACITY } else { 1.0 },
        tip: lost_tip(tree),
        frame: line_frame(inset, look.as_ref()),
        pane: look,
    }
}

// MARK: - Row headers

/// `HeaderLight`'s help.
pub fn header_light_tip(light: &Light) -> &'static str {
    match light {
        Light::Running => "A session is running: click to open it",
        Light::Holding => "A session is held by a long shell command, such as a dev server: click to open it",
        _ => "A session waits on you: click to open it",
    }
}

/// `DateFormatter.dateStyle = .full`: Foundation's in the user's locale
/// when installed ([`crate::dates`]), else en_US's "Saturday, December 26,
/// 2026".
pub fn full_date(t: f64) -> String {
    if let Some(d) = crate::dates::installed() {
        return d.full_date(t);
    }
    let c = civil(t, Zone::Local);
    format!("{}, {} {}, {}", WEEKDAYS[c.weekday], MONTHS[(c.month - 1).clamp(0, 11) as usize], c.day, c.year)
}

/// The due chip (`DueChip`).
#[derive(Clone, Debug, PartialEq)]
pub struct DueChipModel {
    pub text: String,
    pub text_paint: Paint,
    pub fill: Paint,
    pub tip: String,
}

/// Red when late, orange within two days, else `.secondary`; the text in
/// the tint at 0.95 (`.secondary` at 0.6), the fill in the tint at 0.12.
/// The help keeps Swift's em dash: it is the shipped text.
pub fn due_chip(due: &NextDue, today: f64) -> DueChipModel {
    let days = days_until(due.date, today);
    let tint = if days < 0 {
        Some(DotColor::Red)
    } else if days <= 2 {
        Some(DotColor::Orange)
    } else {
        None
    };
    DueChipModel {
        text: due_label(due.date, today),
        text_paint: match tint {
            Some(c) => Paint::System(c, 0.95),
            None => Paint::Secondary(0.6),
        },
        fill: match tint {
            Some(c) => Paint::System(c, 0.12),
            None => Paint::Secondary(0.12),
        },
        tip: format!("{} \u{2014} due {}", due.title, full_date(due.date)),
    }
}

/// `relativeAge`: whole elapsed days from `date` to the instant `today`
/// (`today.timeIntervalSince(date) / 86400`, as Swift; not counted to the
/// start of the day), "today" at none or fewer, then "3d", "2w", "4mo".
pub fn relative_age(date: f64, today: f64) -> String {
    let days = ((today - date) / 86_400.0) as i64;
    if days <= 0 {
        "today".into()
    } else if days < 7 {
        format!("{days}d")
    } else if days < 30 {
        format!("{}w", days / 7)
    } else {
        format!("{}mo", days / 30)
    }
}

/// What a row's launch button starts (`magicLaunchButton`).
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchModel {
    pub project_name: String,
    /// The project's first launchable `cwds:` path, else the home folder.
    pub cwd: String,
    pub has_cwd: bool,
    /// The project folder, handed on as the resolved vault path.
    pub vault_folder: String,
    pub tip: &'static str,
}

pub fn launch_model(project: &VaultProject, home: &str) -> LaunchModel {
    let primary = project.primary_cwd();
    LaunchModel {
        project_name: project.name.clone(),
        has_cwd: primary.is_some(),
        tip: if primary.is_some() { LAUNCH_TIP_CWD } else { LAUNCH_TIP_HOME },
        cwd: primary.unwrap_or_else(|| home.to_string()),
        vault_folder: project.folder.to_string_lossy().into_owned(),
    }
}

/// The dropdown on a first-level project with children or sessions
/// (`ProjectRowView.Fold`).
#[derive(Clone, Debug, PartialEq)]
pub struct FoldModel {
    /// Whether its sessions and children are listed.
    pub open: bool,
    /// The sessions beneath the row, its children's included, while a fold
    /// hides them: shown before the arrow.
    pub count: Option<usize>,
    pub chevron: &'static str,
    pub tip: &'static str,
    pub label: String,
}

pub fn fold(name: &str, open: bool, sessions: usize) -> FoldModel {
    FoldModel {
        open,
        count: (!open && sessions > 0).then_some(sessions),
        chevron: if open { SYMBOL_EXPANDED } else { SYMBOL_COLLAPSED },
        tip: if open { FOLD_TIP } else { UNFOLD_TIP },
        label: format!("{} {name}", if open { "Fold" } else { "Unfold" }),
    }
}

/// One project row (`ProjectRowView`), as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRowModel {
    pub name: String,
    pub is_child: bool,
    /// Semibold for a parent, regular for a child.
    pub semibold: bool,
    pub light: Option<Light>,
    pub light_tip: Option<&'static str>,
    pub due: Option<DueChipModel>,
    /// None on a child, and on a project with neither children nor sessions.
    pub fold: Option<FoldModel>,
    pub age: Option<String>,
    pub launch: LaunchModel,
    /// The folders whose sessions a click on the light chooses among: the
    /// family's for a parent, its own for a child.
    pub badge_folders: Vec<String>,
    pub leading: f64,
    pub vertical: f64,
    pub lines: Vec<SessionLineModel>,
    pub lost: Vec<LostLineModel>,
}

/// The General row (`GeneralRowView`).
#[derive(Clone, Debug, PartialEq)]
pub struct GeneralModel {
    pub light: Option<Light>,
    pub light_tip: Option<&'static str>,
    pub lines: Vec<SessionLineModel>,
    pub lost: Vec<LostLineModel>,
}

/// A recency section's header and, unless collapsed, its rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SectionModel {
    pub title: &'static str,
    /// The title as shown: uppercased.
    pub label: String,
    /// Rows, not families: children are counted. Always shown, unlike the
    /// Sessions tab's.
    pub count: usize,
    pub collapsed: bool,
    pub chevron: &'static str,
    pub tip: &'static str,
    pub rows: Vec<ProjectRowModel>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabModel {
    pub general: Option<GeneralModel>,
    /// How many of the first section's rows General stands below; None at the
    /// top of the list.
    pub general_after: Option<usize>,
    /// "No projects." or "No matches" when no section is left.
    pub empty_text: Option<&'static str>,
    pub sections: Vec<SectionModel>,
}

// MARK: - Recency sections

/// `effectiveUpdated`: the later of `updated:` and the folder's newest
/// history session, `distantPast` when neither.
pub fn effective_updated(p: &VaultProject, folder_latest: &HashMap<String, f64>) -> f64 {
    p.updated.unwrap_or(DISTANT_PAST).max(folder_latest.get(&p.name).copied().unwrap_or(DISTANT_PAST))
}

/// Local midnight `days` calendar days before the midnight `start`
/// (`Calendar.date(byAdding: .day)`, which keeps the wall clock across a
/// change of offset).
fn days_before(start: f64, days: i64) -> f64 {
    let c = civil(start, Zone::Local);
    let (y, m, d) = civil_from_days(days_from_civil(c.year, c.month, c.day) - days);
    midnight(y, m, d, Zone::Local).unwrap_or(start - days as f64 * 86_400.0)
}

/// The section a recency falls in: 0 today, 1 within the last seven days,
/// 2 within thirty, 3 older (`recencySections.rank`).
pub fn section_rank(recency: f64, today: f64) -> usize {
    let start = start_of_day(today);
    if recency >= start {
        0
    } else if recency >= days_before(start, 7) {
        1
    } else if recency >= days_before(start, 30) {
        2
    } else {
        3
    }
}

/// `recencySections`: the filtered tree grouped by its families' recency,
/// each group in `ProjectTree.ordered`'s order, empty groups dropped. A
/// family with a session in a tab is open now: it stands in the first
/// section, so the tab numbers read down the panel unbroken.
pub fn recency_sections(
    nodes: &[Node],
    live: &HashMap<String, LiveSessionCounts>,
    first_tabs: &HashMap<String, i64>,
    folder_latest: &HashMap<String, f64>,
    today: f64,
    now: f64,
) -> Vec<(&'static str, Vec<Node>)> {
    let activity = |p: &VaultProject| effective_updated(p, folder_latest);
    let first_tab = |n: &Node| n.first_tab(&|f| first_tabs.get(f).copied());
    let rank = |n: &Node| if first_tab(n).is_some() { 0 } else { section_rank(n.recency(&activity), today) };
    let mut out = Vec::new();
    for (idx, title) in SECTION_TITLES.iter().enumerate() {
        let group: Vec<Node> = nodes.iter().filter(|n| rank(n) == idx).cloned().collect();
        let group = project_tree::ordered(&group, live, &activity, now, &first_tab);
        if !group.is_empty() {
            out.push((*title, group));
        }
    }
    out
}

// MARK: - The whole tab

/// Everything the tab is built from, read once per redraw.
#[derive(Clone, Copy)]
pub struct TabInputs<'a> {
    pub service: &'a VaultProjectService,
    pub agents: &'a [AgentSession],
    pub lost_trees: &'a [StrayTree],
    pub search: &'a str,
    pub collapsed: &'a BTreeSet<String>,
    /// The first-level projects Ben opened, and folded away, himself.
    pub opened: &'a BTreeSet<String>,
    pub folded: &'a BTreeSet<String>,
    /// The day the chips and ages are read against (`VaultTabView.today`).
    pub today: f64,
    pub now: f64,
    pub folder_latest: &'a HashMap<String, f64>,
    /// Session ids that open when their turn ends (`IMacOpenWait.waiting`).
    pub waiting: &'a BTreeSet<String>,
    /// Line ids (roster ids and tree ids) whose stop was pressed.
    pub stopping: &'a HashSet<String>,
    pub home: &'a str,
}

fn lines_of(
    lines: &[LiveSessionLine],
    lost: &[StrayTree],
    inset: f64,
    pane: Option<Rgb>,
    inp: &TabInputs,
) -> (Vec<SessionLineModel>, Vec<LostLineModel>) {
    (
        lines.iter().map(|l| session_line(l, inset, pane, inp.waiting, inp.stopping.contains(&l.id))).collect(),
        lost.iter().map(|t| lost_line(t, inset, pane, inp.stopping.contains(&t.id()))).collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn project_row(
    project: &VaultProject,
    is_child: bool,
    effective: f64,
    counts: LiveSessionCounts,
    lines: &[LiveSessionLine],
    lost: &[StrayTree],
    badge_folders: Vec<String>,
    fold: Option<FoldModel>,
    inp: &TabInputs,
) -> ProjectRowModel {
    let pane = project.primary_cwd().map(|c| pane_color::color(&pane_color::folder_of(&c)));
    let leading = if is_child { CHILD_INSET } else { PARENT_LEADING };
    let (lines, lost) = lines_of(lines, lost, leading + LINE_INDENT, pane, inp);
    let light = counts.light();
    ProjectRowModel {
        name: project.name.clone(),
        is_child,
        semibold: !is_child,
        light_tip: light.as_ref().map(header_light_tip),
        light,
        due: project.next_due.as_ref().map(|d| due_chip(d, inp.today)),
        fold,
        age: (effective > DISTANT_PAST).then(|| relative_age(effective, inp.today)),
        launch: launch_model(project, inp.home),
        badge_folders,
        leading,
        vertical: if is_child { CHILD_VERTICAL } else { PARENT_VERTICAL },
        lines,
        lost,
    }
}

/// The tab's body (`VaultTabView.body`).
pub fn build(inp: &TabInputs) -> TabModel {
    let by_folder = inp.service.live_sessions_by_folder(inp.agents);
    let live: HashMap<String, LiveSessionCounts> = by_folder
        .iter()
        .map(|(k, v)| {
            let mut c = LiveSessionCounts::default();
            for a in v {
                c.add(&a.light(inp.now));
            }
            (k.clone(), c)
        })
        .collect();
    let lines: HashMap<String, Vec<LiveSessionLine>> =
        by_folder.iter().map(|(k, v)| (k.clone(), LiveSessionLine::lines(v, inp.now))).collect();
    let lost = super::filing::lost_trees_by_folder(inp.service, inp.lost_trees);
    let nodes = project_tree::filter(&project_tree::build(inp.service.projects()), inp.search);
    // Folder name to the lowest tab number among its sessions.
    let first_tabs: HashMap<String, i64> =
        lines.iter().filter_map(|(k, v)| Some((k.clone(), v.iter().filter_map(|l| l.tab_number).min()?))).collect();
    let sections = recency_sections(&nodes, &live, &first_tabs, inp.folder_latest, inp.today, inp.now);

    let general_sessions = inp.service.general_sessions(inp.agents);
    let general_lost = lost.get("").cloned().unwrap_or_default();
    let general_lines = LiveSessionLine::lines(&general_sessions, inp.now);
    let general = ((!general_sessions.is_empty() || !general_lost.is_empty()) && inp.search.is_empty()).then(|| {
        let mut counts = LiveSessionCounts::default();
        for l in &general_lines {
            counts.add(&l.light);
        }
        let (lines, lost) = lines_of(&general_lines, &general_lost, GENERAL_LINE_INSET, None, inp);
        let light = counts.light();
        GeneralModel { light_tip: light.as_ref().map(header_light_tip), light, lines, lost }
    });

    // Tab numbers read 1, 2, 3 down the panel, so General stands after the
    // last family whose first tab comes before its own; at the top when there
    // is none, or when that family's section is shut.
    let general_family = sections.first().filter(|_| general.is_some()).and_then(|(title, nodes)| {
        if inp.collapsed.contains(*title) {
            return None;
        }
        let tab = general_lines.iter().filter_map(|l| l.tab_number).min();
        project_tree::last_before(tab, nodes, |n| n.first_tab(&|f| first_tabs.get(f).copied())).map(|n| n.project.name.clone())
    });
    let mut general_after = None;

    let activity = |p: &VaultProject| effective_updated(p, inp.folder_latest);
    let empty: Vec<LiveSessionLine> = Vec::new();
    let no_trees: Vec<StrayTree> = Vec::new();
    let sections: Vec<SectionModel> = sections
        .into_iter()
        .map(|(title, nodes)| {
            let collapsed = inp.collapsed.contains(title);
            let mut rows = Vec::new();
            if !collapsed {
                for node in &nodes {
                    let name = &node.project.name;
                    let children =
                        project_tree::tab_ordered(&node.children_by_recency(&activity), |c| first_tabs.get(&c.name).copied());
                    // The sessions beneath the row, its children's included:
                    // what a fold hides and counts.
                    let beneath: usize = node.folder_names().iter().filter_map(|n| lines.get(n)).map(Vec::len).sum();
                    let open = !inp.search.is_empty() || project_tree::is_open(name, inp.opened, inp.folded, beneath > 0);
                    rows.push(project_row(
                        &node.project,
                        false,
                        node.recency(&activity),
                        node.live_counts(&live),
                        lines.get(name).filter(|_| open).unwrap_or(&empty),
                        lost.get(name).filter(|_| open).unwrap_or(&no_trees),
                        node.folder_names(),
                        (!children.is_empty() || beneath > 0).then(|| fold(name, open, beneath)),
                        inp,
                    ));
                    for child in children.iter().filter(|_| open) {
                        rows.push(project_row(
                            child,
                            true,
                            activity(child),
                            live.get(&child.name).copied().unwrap_or_default(),
                            lines.get(&child.name).unwrap_or(&empty),
                            lost.get(&child.name).unwrap_or(&no_trees),
                            vec![child.name.clone()],
                            None,
                            inp,
                        ));
                    }
                    if general_family.as_ref() == Some(name) {
                        general_after = Some(rows.len());
                    }
                }
            }
            SectionModel {
                title,
                label: title.to_uppercase(),
                count: nodes.iter().map(|n| 1 + n.children.len()).sum(),
                collapsed,
                chevron: if collapsed { SYMBOL_COLLAPSED } else { SYMBOL_EXPANDED },
                tip: if collapsed { EXPAND_TIP } else { COLLAPSE_TIP },
                rows,
            }
        })
        .collect();
    TabModel {
        general,
        general_after,
        empty_text: sections.is_empty().then_some(if inp.search.is_empty() { NO_PROJECTS } else { NO_MATCHES }),
        sections,
    }
}

/// `toggleSection`: a collapsed title opens, an open one collapses.
pub fn toggle_section(collapsed: &mut BTreeSet<String>, title: &str) {
    if !collapsed.remove(title) {
        collapsed.insert(title.to_string());
    }
}

/// The folder names a defaults key holds, one per line (`names`).
pub fn families(raw: Option<&str>) -> BTreeSet<String> {
    raw.unwrap_or("").split('\n').filter(|n| !n.is_empty()).map(String::from).collect()
}

/// `toggleFamily`: flips a family from how it is shown now (`open`); the
/// choice is kept for it in one of the two sets.
pub fn toggle_family(opened: &mut BTreeSet<String>, folded: &mut BTreeSet<String>, family: &str, open: bool) {
    let (from, to) = if open { (opened, folded) } else { (folded, opened) };
    from.remove(family);
    to.insert(family.to_string());
}

/// The text a set is kept as, which [`families`] reads.
pub fn families_text(set: &BTreeSet<String>) -> String {
    set.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
}

/// The stopping marks still meaningful: Swift's `stopping` is a view's own
/// state and goes with the view, so a mark whose line has left the list is
/// dropped here. The list holds only live sessions, while a stopped daemon
/// session keeps a dead row in the roster and may be started again under the
/// same id: the dead row keeps no mark.
pub fn prune_stopping(stopping: &mut HashSet<String>, agents: &[AgentSession], trees: &[StrayTree]) {
    let live: HashSet<String> =
        agents.iter().filter(|a| a.is_alive).map(|a| a.id.clone()).chain(trees.iter().map(StrayTree::id)).collect();
    stopping.retain(|id| live.contains(id));
}

/// What the drawn controls act on, each under a number no later drawing
/// gives again (a control carries only a number, its tag). A SwiftUI button
/// holds its own project or process tree; here a control drawn before the
/// last redraw still finds its own, never another row's.
#[derive(Clone, Debug)]
pub struct Kept<T> {
    items: BTreeMap<usize, T>,
    next: usize,
    /// Where the last drawing's numbers start.
    drawing: usize,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self { items: BTreeMap::new(), next: 0, drawing: 0 }
    }
}

impl<T> Kept<T> {
    /// A new drawing starts: the last one's are kept, older ones dropped.
    pub fn redraw(&mut self) {
        self.items = self.items.split_off(&self.drawing);
        self.drawing = self.next;
    }

    pub fn keep(&mut self, item: T) -> usize {
        self.items.insert(self.next, item);
        self.next += 1;
        self.next - 1
    }

    pub fn get(&self, number: usize) -> Option<&T> {
        self.items.get(&number)
    }
}

/// One line per visible view, for `--selftest`.
pub fn summary(m: &TabModel) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(g) = &m.general {
        out.push(format!("general: {} lines, {} lost", g.lines.len(), g.lost.len()));
    }
    if let Some(e) = m.empty_text {
        out.push(format!("empty: {e}"));
    }
    for s in &m.sections {
        out.push(format!("section {} ({}): {} rows", s.label, s.count, s.rows.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::filing::tests::{project, service, tree};
    use super::*;

    #[test]
    fn a_rebuilt_line_under_a_still_pointer_starts_hovered() {
        for flipped in [true, false] {
            assert!(under_pointer((0.0, 0.0), (100.0, 20.0), (0.0, 10.0), flipped), "the left edge is in");
            assert!(under_pointer((0.0, 0.0), (100.0, 20.0), (99.5, 10.0), flipped));
            assert!(!under_pointer((0.0, 0.0), (100.0, 20.0), (100.0, 10.0), flipped), "the right edge is out");
            assert!(!under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, -0.5), flipped));
            assert!(!under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, 20.5), flipped));
            assert!(!under_pointer((0.0, 0.0), (0.0, 20.0), (0.0, 0.0), flipped), "an empty rectangle holds nothing");
        }
    }

    #[test]
    fn the_top_edge_is_in_and_the_bottom_edge_out_as_ns_mouse_in_rect_counts() {
        // Flipped (y down): the top edge is y = 0.
        assert!(under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, 0.0), true));
        assert!(!under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, 20.0), true));
        // Unflipped (y up): the top edge is y = 20.
        assert!(under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, 20.0), false));
        assert!(!under_pointer((0.0, 0.0), (100.0, 20.0), (50.0, 0.0), false));
    }
    use crate::sessions::test_support::TempDir;
    use crate::vault::midnight;

    #[test]
    fn the_launch_button_shows_the_green_check_after_a_launch() {
        assert_eq!(launch_symbol(false, false), ("pencil.and.outline", Paint::Secondary(0.45)));
        assert_eq!(launch_symbol(true, false), ("checkmark.circle.fill", Paint::System(DotColor::Green, 1.0)));
    }

    #[test]
    fn the_pointer_brightens_the_launch_button_but_not_the_check_mark() {
        assert_eq!(launch_symbol(false, true), ("pencil.and.outline", Paint::Secondary(0.95)));
        assert_eq!(launch_symbol(true, true), launch_symbol(true, false));
    }

    #[test]
    fn the_dot_turns_into_the_x_only_under_the_pointer_and_when_it_can_stop() {
        assert!(shows_close(true, true));
        assert!(!shows_close(false, true), "at rest the dot shows");
        assert!(!shows_close(true, false), "stopping, or no session id: the dot stays");
    }

    #[test]
    fn the_pointer_brightens_a_lost_lines_x() {
        assert_eq!(lost_stop_paint(false, false), Paint::Secondary(0.6));
        assert_eq!(lost_stop_paint(false, true), Paint::Secondary(1.0));
        assert_eq!(lost_stop_paint(true, false), Paint::Rgb(INK, 0.6));
        assert_eq!(lost_stop_paint(true, true), Paint::Rgb(INK, 1.0));
    }

    #[test]
    fn the_pointer_darkens_a_panel_and_washes_a_plain_line() {
        let look = PaneLook { fill: Rgb { r: 200, g: 100, b: 0 }, plate: None };
        assert_eq!(line_fill(Some(&look), false), Some(Paint::Rgb(look.fill, 1.0)));
        // 200 * 0.94 = 188, 100 * 0.94 = 94.
        assert_eq!(line_fill(Some(&look), true), Some(Paint::Rgb(Rgb { r: 188, g: 94, b: 0 }, 1.0)));
        assert_eq!(line_fill(None, false), None);
        assert_eq!(line_fill(None, true), Some(Paint::Primary(0.08)));
    }

    fn agent(id: &str, cwd: &str, state: &str, sid: Option<&str>) -> AgentSession {
        AgentSession {
            id: id.into(),
            cwd: cwd.into(),
            raw_state: state.into(),
            is_alive: true,
            session_id: sid.map(String::from),
            attached_tab: Some("1".into()),
            ..Default::default()
        }
    }

    fn day(y: i64, m: i64, d: i64) -> f64 {
        midnight(y, m, d, Zone::Local).unwrap()
    }

    #[test]
    fn ranks_split_at_today_seven_and_thirty_calendar_days() {
        let today = day(2026, 12, 26) + 15.0 * 3600.0;
        assert_eq!(section_rank(day(2026, 12, 26), today), 0);
        assert_eq!(section_rank(day(2026, 12, 26) - 1.0, today), 1);
        assert_eq!(section_rank(day(2026, 12, 19), today), 1);
        assert_eq!(section_rank(day(2026, 12, 19) - 1.0, today), 2);
        assert_eq!(section_rank(day(2026, 11, 26), today), 2);
        assert_eq!(section_rank(day(2026, 11, 26) - 1.0, today), 3);
        assert_eq!(section_rank(DISTANT_PAST, today), 3);
    }

    #[test]
    fn ages_count_whole_days_back_from_today() {
        let today = 1_000_000_000.0;
        assert_eq!(relative_age(today + 50.0, today), "today");
        assert_eq!(relative_age(today - 86_399.0, today), "today");
        assert_eq!(relative_age(today - 86_400.0, today), "1d");
        assert_eq!(relative_age(today - 6.9 * 86_400.0, today), "6d");
        assert_eq!(relative_age(today - 7.0 * 86_400.0, today), "1w");
        assert_eq!(relative_age(today - 29.0 * 86_400.0, today), "4w");
        assert_eq!(relative_age(today - 30.0 * 86_400.0, today), "1mo");
        assert_eq!(relative_age(today - 95.0 * 86_400.0, today), "3mo");
        // Elapsed time, not calendar days: two hours back across midnight is
        // still "today".
        let one_am = day(2026, 12, 26) + 3_600.0;
        assert_eq!(relative_age(one_am - 7_200.0, one_am), "today");
    }

    #[test]
    fn tree_ages_and_help() {
        assert_eq!(tree_age(0), "1m");
        assert_eq!(tree_age(59), "1m");
        assert_eq!(tree_age(600), "10m");
        assert_eq!(tree_age(3599), "59m");
        assert_eq!(tree_age(3600), "1h");
        assert_eq!(tree_age(86_399), "23h");
        assert_eq!(tree_age(86_400 * 3), "3d");
        let mut t = tree("", None, 1);
        t.processes = 1;
        assert_eq!(lost_tip(&t), "Left running by a session that has ended: npm run dev\n1 process in ?");
        t.processes = 4;
        t.cwd = "/w/x".into();
        assert_eq!(lost_tip(&t), "Left running by a session that has ended: npm run dev\n4 processes in /w/x");
    }

    #[test]
    fn header_light_help_names_the_state() {
        assert_eq!(header_light_tip(&Light::Running), "A session is running: click to open it");
        assert!(header_light_tip(&Light::Holding).starts_with("A session is held by a long shell command"));
        assert_eq!(header_light_tip(&Light::Attention), "A session waits on you: click to open it");
    }

    #[test]
    fn the_due_chip_tints_late_and_near_tasks() {
        let today = day(2026, 12, 26) + 9.0 * 3600.0;
        let due = |date: f64| NextDue { date, title: "Send the draft".into() };
        let late = due_chip(&due(day(2026, 12, 23)), today);
        assert_eq!(late.text, "3d late");
        assert_eq!(late.text_paint, Paint::System(DotColor::Red, 0.95));
        assert_eq!(late.fill, Paint::System(DotColor::Red, 0.12));
        let near = due_chip(&due(day(2026, 12, 28)), today);
        assert_eq!(near.text_paint, Paint::System(DotColor::Orange, 0.95));
        let far = due_chip(&due(day(2027, 1, 20)), today);
        assert_eq!(far.text, "Jan 20");
        assert_eq!(far.text_paint, Paint::Secondary(0.6));
        assert_eq!(far.fill, Paint::Secondary(0.12));
        assert_eq!(far.tip, "Send the draft \u{2014} due Wednesday, January 20, 2027");
        assert_eq!(full_date(day(2026, 12, 26)), "Saturday, December 26, 2026");
    }

    #[test]
    fn pane_lines_pad_for_the_plate_and_plain_lines_do_not() {
        let look = PaneLook { fill: rgb(0xffffff), plate: None };
        assert_eq!(
            line_frame(16.0, Some(&look)),
            LineFrame { inner_h: 6.0, inner_v: 2.0, leading: 16.0, trailing: 7.0, top: 2.0, bottom: 5.0, radius: 2.0 }
        );
        assert_eq!(
            line_frame(16.0, None),
            LineFrame { inner_h: 0.0, inner_v: 0.0, leading: 16.0, trailing: 4.0, top: 2.0, bottom: 2.0, radius: 4.0 }
        );
        assert_eq!(on_pastel(&Light::Running), Rgb { r: 0x15, g: 0x80, b: 0x3d });
        assert_eq!(on_pastel(&Light::Other("x".into())), rgb(0x6b7280));
    }

    fn line(cwd: Option<&str>, has_window: bool, sid: Option<&str>) -> LiveSessionLine {
        LiveSessionLine {
            id: "row".into(),
            session_id: sid.map(String::from),
            name: "Fix the build".into(),
            machine: "iMac".into(),
            is_imac: true,
            light: Light::Running,
            has_window,
            cwd: cwd.map(String::from),
            tab_number: None,
        }
    }

    #[test]
    fn a_session_line_on_a_panel_uses_ink_and_a_plate_while_its_tab_shows() {
        let waiting = BTreeSet::from(["s1".to_string()]);
        let m = session_line(&line(Some("/w/alpha"), true, Some("s1")), 16.0, None, &waiting, false);
        let pane = pane_color::color(&pane_color::folder_of("/w/alpha"));
        assert_eq!(m.pane, Some(PaneLook { fill: pane_color::pastel(pane), plate: Some(pane) }));
        assert_eq!(m.name_paint, Paint::Rgb(INK, 1.0));
        assert_eq!(m.dot, Paint::System(DotColor::Green, 1.0), "the light stands outside the panel");
        assert!(m.waiting);
        assert_eq!(m.tip, LINE_TIP_WAITING);
        assert!(m.stop_enabled);

        let stopping = session_line(&line(Some("/w/alpha"), true, Some("s1")), 16.0, None, &BTreeSet::new(), true);
        assert_eq!(stopping.name_paint, Paint::Rgb(MUTED, 1.0));
        assert!(!stopping.stop_enabled);
        assert_eq!(stopping.tip, LINE_TIP_WINDOW);
    }

    #[test]
    fn a_plain_session_line_fades_with_no_tab_and_while_stopping() {
        let none = BTreeSet::new();
        let m = session_line(&line(None, false, None), 16.0, None, &none, false);
        assert_eq!(m.pane, None);
        assert_eq!(m.name_paint, Paint::Primary(0.6));
        assert_eq!(m.dot, Paint::System(DotColor::Green, 1.0));
        assert_eq!(m.meta_paint, Paint::Secondary(0.7));
        assert_eq!(m.tip, LINE_TIP_NO_TAB);
        assert!(!m.stop_enabled, "no session id, nothing to stop");
        assert_eq!(session_line(&line(None, true, None), 16.0, None, &none, false).name_paint, Paint::Primary(0.85));
        assert_eq!(session_line(&line(None, true, None), 16.0, None, &none, true).name_paint, Paint::Primary(0.45));
        // With no directory, the project's pane color is the line's.
        let p = rgb(0x336699);
        let m = session_line(&line(None, false, None), 16.0, Some(p), &none, false);
        assert_eq!(m.pane, Some(PaneLook { fill: pane_color::pastel(p), plate: None }));
        assert_eq!(m.name_paint, Paint::Rgb(MUTED, 1.0));
        // With both, still the project's: the tab wears it too.
        let m = session_line(&line(Some("/w/alpha"), true, None), 16.0, Some(p), &none, false);
        assert_eq!(m.pane, Some(PaneLook { fill: pane_color::pastel(p), plate: Some(p) }));
    }

    #[test]
    fn a_tabbed_lines_light_is_a_bubble_with_the_tabs_number_left_of_the_line() {
        let none = BTreeSet::new();
        let tabbed = LiveSessionLine { tab_number: Some(3), ..line(Some("/w/alpha"), true, Some("s1")) };
        let m = session_line(&tabbed, 16.0, None, &none, false);
        assert_eq!((m.tab_number, m.stop_label.as_str()), (Some(3), "Stop this session, tab 3"));
        // Two points left of the panel, on the panel's middle rather than
        // the plate's.
        assert_eq!(light_place(&m.frame, true), (14.0, -1.5));
        let bare = session_line(&line(None, false, Some("s1")), 16.0, None, &none, false);
        assert_eq!((bare.tab_number, bare.stop_label.as_str()), (None, "Stop this session"));
        assert_eq!(light_place(&bare.frame, false), (14.0, 0.0));
        assert_eq!(light_place(&line_frame(1.0, None), false).0, 0.0);
        // A circle for one digit, a capsule for a wider number.
        assert_eq!(bubble_width(6.0, 1.0), 14.0);
        assert_eq!(bubble_width(12.0, 1.0), 18.0);
        assert_eq!(bubble_width(6.0, 1.5), 21.0);
    }

    #[test]
    fn a_fold_counts_what_it_hides() {
        let shut = fold("Alpha", false, 2);
        assert_eq!((shut.count, shut.chevron, shut.tip), (Some(2), "chevron.right", "List its sessions and projects"));
        assert_eq!(shut.label, "Unfold Alpha");
        assert_eq!(fold("Alpha", false, 0).count, None);
        let open = fold("Alpha", true, 2);
        assert_eq!((open.count, open.chevron, open.tip), (None, "chevron.down", "Fold its sessions and projects away"));
        assert_eq!(open.label, "Fold Alpha");
    }

    #[test]
    fn a_familys_choice_is_kept_in_one_of_two_lists() {
        let (mut opened, mut folded) = (families(Some("B\nA\n\n")), families(None));
        assert_eq!(families_text(&opened), "A\nB");
        toggle_family(&mut opened, &mut folded, "A", true);
        assert_eq!((families_text(&opened).as_str(), families_text(&folded).as_str()), ("B", "A"));
        toggle_family(&mut opened, &mut folded, "A", false);
        assert_eq!((families_text(&opened).as_str(), families_text(&folded).as_str()), ("A\nB", ""));
    }

    /// Five sessions: tabs 1 and 4 in General, 2 in Gamma (Alpha's child),
    /// 3 in Beta, whose activity is old, and one with no tab in Delta.
    #[test]
    fn tab_numbers_read_down_the_whole_panel() {
        let d = TempDir::new("tabnumbers");
        let vault = d.path().join("vault");
        for n in ["alpha", "beta", "delta", "gamma"] {
            std::fs::create_dir_all(d.path().join("w").join(n)).unwrap();
        }
        let cwd = |n: &str| d.path().join("w").join(n).to_str().unwrap().to_string();
        project(&vault, "Alpha", &[&cwd("alpha")]);
        project(&vault, "Beta", &[&cwd("beta")]);
        project(&vault, "Delta", &[&cwd("delta")]);
        project(&vault, "Gamma", &[&cwd("gamma")]);
        let tasks = vault.join("Gamma/Tasks.md");
        let text = std::fs::read_to_string(&tasks).unwrap().replace("status:", "parent: Alpha\nstatus:");
        std::fs::write(&tasks, text).unwrap();
        let mut s = service(&vault);
        let tabbed = |id: &str, cwd: &str, tab: i64| AgentSession { tab_number: Some(tab), ..agent(id, cwd, "working", Some(id)) };
        let agents = vec![
            tabbed("g4", "/nowhere", 4),
            tabbed("b3", &cwd("beta"), 3),
            tabbed("g1", "/nowhere", 1),
            tabbed("c2", &cwd("gamma"), 2),
            AgentSession { attached_tab: None, ..agent("d", &cwd("delta"), "working", Some("d")) },
        ];
        s.prime_live(&agents, &[], Vec::new(), HashMap::new(), "/home/u");
        let today = day(2026, 12, 26) + 12.0 * 3600.0;
        let latest = HashMap::from([("Beta".to_string(), today - 90.0 * 86_400.0), ("Delta".to_string(), today - 60.0)]);
        let (none, waiting, stopping) = (BTreeSet::new(), BTreeSet::new(), HashSet::new());
        let inp = TabInputs {
            service: &s,
            agents: &agents,
            lost_trees: &[],
            search: "",
            collapsed: &none,
            opened: &none,
            folded: &none,
            today,
            now: today,
            folder_latest: &latest,
            waiting: &waiting,
            stopping: &stopping,
            home: "/home/u",
        };
        let names = |m: &TabModel| m.sections[0].rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        let m = build(&inp);
        assert_eq!(m.sections.len(), 1, "a family in a tab stands in the first section: {:?}", summary(&m));
        assert_eq!(names(&m), ["Alpha", "Gamma", "Beta", "Delta"]);
        let general = m.general.as_ref().unwrap();
        assert_eq!(general.lines.iter().map(|l| l.tab_number).collect::<Vec<_>>(), [Some(1), Some(4)]);
        assert_eq!(m.general_after, None, "General holds tab 1");
        assert!(m.sections[0].rows[0].fold.as_ref().is_some_and(|f| f.open), "a live session keeps the family listed");
        assert!(m.sections[0].rows[1].fold.is_none(), "a child has no fold");

        // Without tab 1, General stands after Beta (3), before Delta.
        let fewer: Vec<AgentSession> = agents.iter().filter(|a| a.id != "g1").cloned().collect();
        let m = build(&TabInputs { agents: &fewer, ..inp });
        assert_eq!(m.general_after, Some(3));
        // Alpha folded: its child goes, the count stays, General moves up.
        let folded = BTreeSet::from(["Alpha".to_string()]);
        let m = build(&TabInputs { agents: &fewer, folded: &folded, ..inp });
        assert_eq!(names(&m), ["Alpha", "Beta", "Delta"]);
        assert_eq!(m.sections[0].rows[0].fold, Some(fold("Alpha", false, 1)));
        assert_eq!(m.sections[0].rows[0].light, Some(Light::Running), "the light still speaks for the family");
        assert_eq!((m.general_after, m.sections[0].count), (Some(2), 4));
        // The section shut: General at the top.
        let shut = BTreeSet::from(["Today".to_string()]);
        assert_eq!(build(&TabInputs { agents: &fewer, collapsed: &shut, ..inp }).general_after, None);
        // A search lists a folded family.
        let m = build(&TabInputs { agents: &fewer, folded: &folded, search: "alpha", ..inp });
        assert_eq!(names(&m), ["Alpha", "Gamma"]);
        assert_eq!(m.general_after, None);
        // With no session, a family is folded until Ben opens it.
        let m = build(&TabInputs { agents: &[], ..inp });
        let alpha = m.sections.iter().flat_map(|s| &s.rows).find(|r| r.name == "Alpha").unwrap();
        assert_eq!(alpha.fold, Some(fold("Alpha", false, 0)));
        assert!(!m.sections.iter().flat_map(|s| &s.rows).any(|r| r.name == "Gamma"));
        let m = build(&TabInputs { agents: &[], opened: &folded, ..inp });
        assert!(m.sections.iter().flat_map(|s| &s.rows).any(|r| r.name == "Gamma"));
        let beta = m.sections.iter().flat_map(|s| &s.rows).find(|r| r.name == "Beta").unwrap();
        assert_eq!(beta.fold, None, "neither children nor sessions");
    }

    #[test]
    fn a_lost_line_is_red_never_plated_and_dims_while_stopping() {
        let t = tree("", None, 7);
        let m = lost_line(&t, 16.0, None, false);
        assert_eq!(m.dot, Paint::System(DotColor::Red, 1.0));
        assert_eq!(m.meta, "MacBook · 2m");
        assert_eq!(m.opacity, 1.0);
        assert_eq!(m.stop_paint, Paint::Secondary(0.6));
        let p = rgb(0x336699);
        let m = lost_line(&t, 16.0, Some(p), true);
        assert_eq!(m.pane, Some(PaneLook { fill: pane_color::pastel(p), plate: None }));
        assert_eq!(m.dot, Paint::Rgb(on_pastel(&Light::Attention), 1.0));
        assert_eq!(m.opacity, 0.35);
        assert_eq!(m.frame.bottom, 5.0);
    }

    #[test]
    fn the_tab_groups_families_counts_rows_and_lists_general() {
        let d = TempDir::new("tabmodel");
        let vault = d.path().join("vault");
        let alpha = d.path().join("w/alpha");
        let beta = d.path().join("w/beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        project(&vault, "Alpha", &[alpha.to_str().unwrap()]);
        project(&vault, "Beta", &[beta.to_str().unwrap()]);
        // Gamma is Alpha's child.
        std::fs::create_dir_all(vault.join("Gamma")).unwrap();
        std::fs::write(vault.join("Gamma/Tasks.md"), "---\nproject: Gamma\nstatus: active\nparent: Alpha\n---\n\n## Active\n").unwrap();
        let mut s = service(&vault);
        let (a, b) = (alpha.to_str().unwrap().to_string(), beta.to_str().unwrap().to_string());
        let agents = vec![
            agent("x", &a, "needs_input", Some("s1")),
            agent("y", &b, "working", Some("s2")),
            agent("z", "/nowhere", "idle", Some("s3")),
        ];
        s.prime_live(&agents, &[], Vec::new(), HashMap::new(), "/home/u");
        let today = day(2026, 12, 26) + 12.0 * 3600.0;
        let latest = HashMap::from([("Alpha".to_string(), today - 3600.0), ("Beta".to_string(), today - 3.0 * 86_400.0)]);
        let (collapsed, waiting, stopping) = (BTreeSet::new(), BTreeSet::new(), HashSet::new());
        let trees = vec![tree("", None, 9)];
        let inp = TabInputs {
            service: &s,
            agents: &agents,
            lost_trees: &trees,
            search: "",
            collapsed: &collapsed,
            opened: &BTreeSet::new(),
            folded: &BTreeSet::new(),
            today,
            now: today,
            folder_latest: &latest,
            waiting: &waiting,
            stopping: &stopping,
            home: "/home/u",
        };
        let m = build(&inp);
        let g = m.general.as_ref().expect("the unfiled session and the tree with no cwd");
        assert_eq!((g.lines.len(), g.lost.len()), (1, 1));
        assert_eq!(g.lines[0].frame.leading, 16.0);
        assert_eq!(m.empty_text, None);
        let titles: Vec<_> = m.sections.iter().map(|s| (s.label.as_str(), s.count)).collect();
        assert_eq!(titles, vec![("TODAY", 2), ("THIS WEEK", 1)]);
        let today_rows = &m.sections[0].rows;
        assert_eq!(today_rows.iter().map(|r| (r.name.as_str(), r.is_child)).collect::<Vec<_>>(),
                   vec![("Alpha", false), ("Gamma", true)]);
        assert_eq!(today_rows[0].light, Some(Light::Attention));
        assert_eq!(today_rows[0].badge_folders, vec!["Alpha".to_string(), "Gamma".to_string()]);
        assert_eq!(today_rows[0].age.as_deref(), Some("today"));
        assert_eq!(today_rows[0].lines[0].frame.leading, 16.0);
        assert_eq!(today_rows[1].leading, 18.0);
        assert_eq!(today_rows[1].vertical, 5.0);
        assert_eq!(today_rows[1].age, None, "no updated: and no session");
        assert_eq!(today_rows[0].launch.cwd, a);
        assert_eq!(today_rows[1].launch.cwd, "/home/u");
        assert_eq!(today_rows[1].launch.tip, LAUNCH_TIP_HOME);
        assert_eq!(m.sections[1].rows[0].age.as_deref(), Some("3d"));

        // A collapsed section keeps its header and count, not its rows; a
        // search hides General.
        let collapsed = BTreeSet::from(["Today".to_string()]);
        let m = build(&TabInputs { collapsed: &collapsed, search: "bet", ..inp });
        assert!(m.general.is_none());
        assert_eq!(m.sections.len(), 1);
        assert_eq!(m.sections[0].title, "This Week");
        let m = build(&TabInputs { collapsed: &collapsed, search: "", ..inp });
        assert!(m.sections[0].collapsed && m.sections[0].rows.is_empty());
        assert_eq!(m.sections[0].count, 2);
        assert_eq!(m.sections[0].chevron, SYMBOL_COLLAPSED);
        assert_eq!(m.sections[0].tip, EXPAND_TIP);
        let m = build(&TabInputs { search: "zzz", ..inp });
        assert_eq!(m.empty_text, Some(NO_MATCHES));
    }

    #[test]
    fn an_empty_vault_says_no_projects_and_sections_toggle() {
        let d = TempDir::new("tabempty");
        let s = service(&d.path().join("vault"));
        let (collapsed, waiting, stopping) = (BTreeSet::new(), BTreeSet::new(), HashSet::new());
        let latest = HashMap::new();
        let m = build(&TabInputs {
            service: &s,
            agents: &[],
            lost_trees: &[],
            search: "",
            collapsed: &collapsed,
            opened: &BTreeSet::new(),
            folded: &BTreeSet::new(),
            today: 0.0,
            now: 0.0,
            folder_latest: &latest,
            waiting: &waiting,
            stopping: &stopping,
            home: "/h",
        });
        assert_eq!(m.empty_text, Some(NO_PROJECTS));
        assert!(m.general.is_none());
        assert_eq!(summary(&m), vec!["empty: No projects.".to_string()]);
        let mut c = BTreeSet::new();
        toggle_section(&mut c, "Today");
        assert!(c.contains("Today"));
        toggle_section(&mut c, "Today");
        assert!(c.is_empty());
    }

    #[test]
    fn stopping_marks_go_with_their_lines() {
        let mut stopping = HashSet::from(["x".to_string(), "gone".to_string(), "mac:1:1".to_string()]);
        let agents = vec![agent("x", "/w", "working", None)];
        prune_stopping(&mut stopping, &agents, &[tree("/w", None, 1)]);
        assert_eq!(stopping, HashSet::from(["x".to_string(), "mac:1:1".to_string()]));
        // Stopped, its dead row still in the roster: started again under the
        // same id it is not struck through.
        let mut dead = agent("x", "/w", "working", None);
        dead.is_alive = false;
        prune_stopping(&mut stopping, &[dead], &[]);
        assert!(stopping.is_empty());
    }

    #[test]
    fn a_control_drawn_before_a_redraw_still_acts_on_its_own() {
        let mut k = Kept::default();
        let a = k.keep("alpha");
        k.redraw();
        let b = k.keep("beta");
        assert_eq!((k.get(a), k.get(b)), (Some(&"alpha"), Some(&"beta")));
        k.redraw();
        assert_eq!((k.get(a), k.get(b)), (None, Some(&"beta")));
        assert_ne!(k.keep("gamma"), a);
    }
}
