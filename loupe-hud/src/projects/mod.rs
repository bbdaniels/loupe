//! The Projects tab (slice V4): one row per vault project, its live session
//! lines and the process trees its ended sessions left running, grouped in
//! recency sections, with the General row and the new project sheet. A
//! first-level project folds its sessions and children away behind the
//! chevron after its name, with the count of the sessions folded before it.
//! Ported from helpers/LoupeHUD/Views/Vault/VaultTabView.swift.
//!
//! Every decision, text and layout number is here, in plain functions the
//! tests call: [`model`] turns the services' state into what each view
//! shows, [`filing`] holds the filing prime's inputs and outputs, and
//! [`actions`] holds the clicks (open, stop, launch, create) behind the
//! small [`actions::ProjectEffects`] trait. The AppKit views are
//! `ui/projects.rs`; the real effects are `platform/projects.rs`.

pub mod actions;
pub mod filing;
pub mod model;

// MARK: - Texts

pub const SEARCH_PLACEHOLDER: &str = "Search projects...";
pub const GENERAL_TITLE: &str = "General";
pub const CLEAR_SEARCH_TIP: &str = "Clear search";
pub const NEW_PROJECT_TIP: &str = "New project";
pub const REFRESH_TIP: &str = "Refresh vault project list";
pub const NO_PROJECTS: &str = "No projects.";
pub const NO_MATCHES: &str = "No matches";
pub const EXPAND_TIP: &str = "Expand section";
pub const COLLAPSE_TIP: &str = "Collapse section";
pub const FOLD_TIP: &str = "Fold its sessions and projects away";
pub const UNFOLD_TIP: &str = "List its sessions and projects";
pub const SECTION_TITLES: [&str; 4] = ["Today", "This Week", "This Month", "Older"];
pub const LAUNCH_TIP_CWD: &str =
    "New session on the iMac, loading project context from the wiki; right-click to choose the machine";
pub const LAUNCH_TIP_HOME: &str = "New session in ~ (no cwds: set yet), loading project context from the wiki";
pub const LAUNCH_ON_IMAC: &str = "New session on the iMac";
pub const LAUNCH_ON_MACBOOK: &str = "New session on the MacBook";
pub const STOP_SESSION: &str = "Stop this session";
pub const OPENS_WHEN_TURN_ENDS: &str = "Opens when its turn ends";
pub const LINE_TIP_WAITING: &str = "Working: it opens in a tab when its turn ends. Click to call that off.";
pub const LINE_TIP_WINDOW: &str = "Click to bring its tab forward.";
pub const LINE_TIP_NO_TAB: &str = "Not open in a terminal here: click to open it in a new tab.";
pub const STOP_TREE_TIP: &str = "Stop this process and everything it started";
pub const SESSION_DID_NOT_STOP: &str = "The session did not stop";
pub const PROCESS_DID_NOT_STOP: &str = "The process did not stop";

pub const SHEET_TITLE: &str = "New Project";
pub const SHEET_NAME_PLACEHOLDER: &str = "Project name";
pub const SHEET_PARENT_LABEL: &str = "Parent";
pub const SHEET_PARENT_NONE: &str = "None";
pub const SHEET_NOTE: &str = "Creates a vault folder with Tasks, Dashboard, and Technical Notes. Set the working directory (cwds:) later in Obsidian.";
pub const SHEET_CANCEL: &str = "Cancel";
pub const SHEET_CREATE: &str = "Create";

/// The defaults keys of the first-level projects Ben opened and folded away
/// himself (`@AppStorage`), folder names, one per line.
pub const OPEN_FAMILIES_KEY: &str = "openProjectFamilies";
pub const FOLDED_FAMILIES_KEY: &str = "foldedProjectFamilies";

// MARK: - Symbols

pub const SYMBOL_SEARCH: &str = "magnifyingglass";
pub const SYMBOL_CLEAR: &str = "xmark.circle.fill";
pub const SYMBOL_NEW_PROJECT: &str = "folder.badge.plus";
pub const SYMBOL_REFRESH: &str = "arrow.clockwise";
pub const SYMBOL_COLLAPSED: &str = "chevron.right";
pub const SYMBOL_EXPANDED: &str = "chevron.down";
pub const SYMBOL_LAUNCH: &str = "pencil.and.outline";
pub const SYMBOL_LAUNCHED: &str = "checkmark.circle.fill";
pub const SYMBOL_CLOCK: &str = "clock";
pub const SYMBOL_STOP: &str = "xmark";

// MARK: - Layout (before the font scale)

/// The header bar: HStack spacing, horizontal and vertical padding, its
/// background (`textBackgroundColor` at this opacity) and the divider's.
pub const BAR_SPACING: f64 = 6.0;
pub const BAR_PAD_H: f64 = 14.0;
pub const BAR_PAD_V: f64 = 6.0;
pub const BAR_BACKGROUND_OPACITY: f64 = 0.3;
pub const DIVIDER_OPACITY: f64 = 0.3;
/// The search and clear symbols, the new project and refresh symbols.
pub const BAR_SYMBOL_SIZE: f64 = 11.0;
pub const NEW_PROJECT_SYMBOL_SIZE: f64 = 12.0;
/// The list's horizontal padding.
pub const LIST_PAD_H: f64 = 10.0;
/// "No projects." sits this far below the top.
pub const EMPTY_TOP: f64 = 40.0;

/// A section header: chevron size, HStack spacing, count font size and its
/// chip padding and radius, the header's padding.
pub const CHEVRON_SIZE: f64 = 9.0;
pub const SECTION_SPACING: f64 = 4.0;
pub const COUNT_SIZE: f64 = 10.0;
pub const CHIP_PAD_H: f64 = 4.0;
pub const CHIP_PAD_V: f64 = 1.0;
pub const CHIP_RADIUS: f64 = 3.0;
pub const SECTION_PAD_H: f64 = 4.0;
pub const SECTION_PAD_TOP: f64 = 10.0;
pub const SECTION_PAD_BOTTOM: f64 = 4.0;

/// A project row's name size, its HStack spacing, the child inset, the
/// age's and the due chip's font size, the controls' symbol size.
pub const ROW_NAME_SIZE: f64 = 14.0;
pub const ROW_SPACING: f64 = 6.0;
pub const CHILD_INSET: f64 = 18.0;
pub const PARENT_LEADING: f64 = 4.0;
pub const PARENT_VERTICAL: f64 = 8.0;
pub const CHILD_VERTICAL: f64 = 5.0;
/// The fold control after a first-level project's name: its spacing, the
/// folded count's and the chevron's size, its padding.
pub const FOLD_SPACING: f64 = 2.0;
pub const FOLD_COUNT_SIZE: f64 = 10.0;
pub const FOLD_CHEVRON_SIZE: f64 = 9.0;
pub const FOLD_PAD_H: f64 = 3.0;
pub const FOLD_PAD_V: f64 = 4.0;
pub const AGE_SIZE: f64 = 10.0;
pub const DUE_SIZE: f64 = 10.0;
pub const CONTROL_SYMBOL_SIZE: f64 = 11.0;
/// The launch button's check mark shows this long after a launch.
pub const LAUNCHED_SECONDS: f64 = 2.5;
/// The header light: a dot this wide, padded this much.
pub const HEADER_DOT: f64 = 7.0;
pub const HEADER_DOT_PAD: f64 = 3.0;
/// The General row's header padding (leading, vertical) and its lines' inset.
pub const GENERAL_LEADING: f64 = 4.0;
pub const GENERAL_VERTICAL: f64 = 8.0;
pub const GENERAL_LINE_INSET: f64 = 16.0;
/// A line under a project row starts this far right of the row's leading.
pub const LINE_INDENT: f64 = 12.0;

/// A session line's light, which is its stop control, outside the line in
/// the space to its left: the side of the bubble holding the tab's number (and
/// of the frame of the dot a session with no tab has), the number's size and
/// its padding, the bubble's × and the dot (not scaled), and the gap between
/// the light and the line.
pub const BUBBLE_SIDE: f64 = 14.0;
pub const BUBBLE_NUMBER_SIZE: f64 = 9.5;
pub const BUBBLE_PAD_H: f64 = 3.0;
pub const BUBBLE_STOP_SIZE: f64 = 8.0;
pub const LIGHT_DOT: f64 = 7.0;
pub const LIGHT_GAP: f64 = 2.0;
/// A line's spacing, the name's size, the clock's and the machine's size,
/// a ×'s size, the minimum gap before the machine.
pub const LINE_SPACING: f64 = 6.0;
pub const LINE_NAME_SIZE: f64 = 11.5;
pub const LINE_META_SIZE: f64 = 9.5;
pub const LINE_STOP_SIZE: f64 = 9.0;
pub const LINE_SPACER_MIN: f64 = 8.0;
/// A lost tree line: the dot and its frame, the ×'s frame, the command's
/// size, the opacity while stopping.
pub const LOST_DOT: f64 = 6.0;
pub const LOST_STOP_FRAME: f64 = 12.0;
pub const LOST_DOT_FRAME: f64 = 10.0;
pub const LOST_COMMAND_SIZE: f64 = 10.5;
pub const LOST_STOPPING_OPACITY: f64 = 0.35;

/// The new project sheet: width, padding, spacings.
pub const SHEET_WIDTH: f64 = 360.0;
pub const SHEET_PADDING: f64 = 20.0;
pub const SHEET_SPACING: f64 = 14.0;
pub const SHEET_INNER_SPACING: f64 = 5.0;
