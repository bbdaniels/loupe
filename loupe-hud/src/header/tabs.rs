//! The header's tab strip: `FixedTab`, the hidden set and the saved order in
//! UserDefaults, the drag that reorders, and the slot geometry. Ported from
//! `FixedTab` and `TabBar` in helpers/LoupeHUD/Views/HUDPanel/HUDContentView.swift.
//!
//! Swift oddities kept:
//! - `orderedTabs` keeps a raw value saved twice twice (`"vault,vault"` gives
//!   Projects twice), since `compactMap` does not drop repeats.
//! - The strip's visible tabs drop every hidden tab, the required one too:
//!   only the info popover refuses to hide Projects (it shows no switch for
//!   it), so a `hiddenTabs` value written elsewhere can hide it.

use crate::vault::access::Defaults;
use std::collections::BTreeSet;

pub const HIDDEN_TABS_KEY: &str = "hiddenTabs";
pub const TAB_ORDER_KEY: &str = "tabOrder";

/// One slot's width and height (`tabSlotWidth`, the icon frame).
pub const SLOT_WIDTH: f64 = 28.0;
pub const SLOT_HEIGHT: f64 = 24.0;
pub const SLOT_CORNER_RADIUS: f64 = 5.0;
/// The active slot's accent fill.
pub const ACTIVE_FILL_OPACITY: f64 = 0.12;
/// The asset icon's size (times the font scale) and its opacity when inactive.
pub const ASSET_ICON_SIZE: f64 = 15.0;
pub const INACTIVE_ASSET_OPACITY: f64 = 0.55;
/// The dragged slot's opacity.
pub const DRAGGING_OPACITY: f64 = 0.6;
/// `DragGesture(minimumDistance: 6)`.
pub const DRAG_MINIMUM_DISTANCE: f64 = 6.0;
/// The reorder animation, seconds.
pub const REORDER_ANIMATION: f64 = 0.18;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FixedTab {
    History,
    Vault,
    Today,
    Ask,
}

impl FixedTab {
    /// Declaration order (`allCases`).
    pub const ALL: [Self; 4] = [Self::History, Self::Vault, Self::Today, Self::Ask];

    /// The panel opens on Projects (`activeFixedTab = .vault`).
    pub const DEFAULT: Self = Self::Vault;

    pub fn raw_value(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Vault => "vault",
            Self::Today => "today",
            Self::Ask => "ask",
        }
    }

    pub fn from_raw(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.raw_value() == raw)
    }

    /// The SF Symbol (Projects wears its asset instead).
    pub fn icon(self) -> &'static str {
        match self {
            Self::History => "clock.arrow.circlepath",
            Self::Vault => "briefcase",
            Self::Today => "calendar",
            Self::Ask => "bubble.left",
        }
    }

    /// The image asset shown instead of the symbol: the Loupe gem.
    pub fn asset_icon(self) -> Option<&'static str> {
        (self == Self::Vault).then_some("LoupeLogo")
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::History => "Sessions",
            Self::Vault => "Projects",
            Self::Today => "Today",
            Self::Ask => "Ask",
        }
    }

    /// The slot's tooltip: the label.
    pub fn help(self) -> &'static str {
        self.label()
    }

    /// The info popover's description.
    pub fn detail(self) -> &'static str {
        match self {
            Self::History => "Browse and resume past Claude Code sessions",
            Self::Vault => "Per-project status, tasks, and notes from the Karpathy archive",
            Self::Today => "Schedule, AI briefing, and today's daily note",
            Self::Ask => "What you asked the session box's session and what it answered",
        }
    }

    /// Projects cannot be hidden.
    pub fn is_required(self) -> bool {
        self == Self::Vault
    }
}

/// `FixedTab.hiddenTabs()`: the comma-separated raw values, empty dropped.
/// Unknown values are kept, as Swift keeps them.
pub fn hidden_tabs(defaults: &dyn Defaults) -> BTreeSet<String> {
    parse_hidden(&defaults.string(HIDDEN_TABS_KEY).unwrap_or_default())
}

pub fn parse_hidden(raw: &str) -> BTreeSet<String> {
    raw.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// The stored form: sorted and joined by commas.
pub fn serialize_hidden(set: &BTreeSet<String>) -> String {
    set.iter().cloned().collect::<Vec<_>>().join(",")
}

/// `FixedTab.setHidden(_:hidden:)`.
pub fn set_hidden(defaults: &mut dyn Defaults, tab: FixedTab, hidden: bool) {
    let mut current = hidden_tabs(defaults);
    if hidden {
        current.insert(tab.raw_value().into());
    } else {
        current.remove(tab.raw_value());
    }
    defaults.set_string(HIDDEN_TABS_KEY, &serialize_hidden(&current));
}

pub fn is_hidden(defaults: &dyn Defaults, tab: FixedTab) -> bool {
    hidden_tabs(defaults).contains(tab.raw_value())
}

/// `FixedTab.orderedTabs()`: the saved order, then every tab it leaves out in
/// declaration order.
pub fn ordered_tabs(defaults: &dyn Defaults) -> Vec<FixedTab> {
    parse_order(&defaults.string(TAB_ORDER_KEY).unwrap_or_default())
}

pub fn parse_order(raw: &str) -> Vec<FixedTab> {
    let saved: Vec<FixedTab> = raw.split(',').filter(|s| !s.is_empty()).filter_map(FixedTab::from_raw).collect();
    let mut result = saved.clone();
    result.extend(FixedTab::ALL.into_iter().filter(|t| !saved.contains(t)));
    if result.is_empty() {
        FixedTab::ALL.to_vec()
    } else {
        result
    }
}

pub fn serialize_order(tabs: &[FixedTab]) -> String {
    tabs.iter().map(|t| t.raw_value()).collect::<Vec<_>>().join(",")
}

/// `FixedTab.setOrder(_:)`.
pub fn set_order(defaults: &mut dyn Defaults, tabs: &[FixedTab]) {
    defaults.set_string(TAB_ORDER_KEY, &serialize_order(tabs));
}

/// `TabBar.visibleTabs`.
pub fn visible_tabs(order: &[FixedTab], hidden: &BTreeSet<String>) -> Vec<FixedTab> {
    order.iter().copied().filter(|t| !hidden.contains(t.raw_value())).collect()
}

/// `TabBar.moveTab(_:by:)`: the full order after moving `tab` by `slots`
/// among the visible tabs, hidden tabs keeping their spots; None when it
/// does not move.
pub fn move_tab(order: &[FixedTab], hidden: &BTreeSet<String>, tab: FixedTab, slots: i64) -> Option<Vec<FixedTab>> {
    let vis = visible_tabs(order, hidden);
    let idx = vis.iter().position(|t| *t == tab)? as i64;
    let new_idx = (idx + slots).clamp(0, vis.len() as i64 - 1);
    if new_idx == idx {
        return None;
    }
    let land_on = vis[new_idx as usize];
    let mut order = order.to_vec();
    let from = order.iter().position(|t| *t == tab)?;
    order.remove(from);
    let to = order.iter().position(|t| *t == land_on)? as i64;
    let insert_at = if slots > 0 { to + 1 } else { to };
    let at = insert_at.clamp(0, order.len() as i64) as usize;
    order.insert(at, tab);
    Some(order)
}

/// The slots a drag of `translation` points moves: rounded to the nearest
/// slot, half away from zero as Swift's `rounded()`.
pub fn slots_for_drag(translation: f64) -> i64 {
    (translation / SLOT_WIDTH).round() as i64
}

/// Whether a press has moved far enough to be a drag.
pub fn is_drag(dx: f64, dy: f64) -> bool {
    (dx * dx + dy * dy).sqrt() >= DRAG_MINIMUM_DISTANCE
}

/// Whether choosing `chosen` while `active` is shown builds its body anew.
/// HUDContentView's `switch activeFixedTab` makes a new view, with fresh
/// `@State` and its `onAppear`, only when the tab changes; a click on the
/// tab already shown sets the same value, and the view and what was typed
/// in it stay.
pub fn shows_anew(active: FixedTab, chosen: FixedTab) -> bool {
    active != chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_different_tab_is_shown_anew() {
        assert!(shows_anew(FixedTab::Today, FixedTab::Ask));
        assert!(!shows_anew(FixedTab::Ask, FixedTab::Ask));
    }
    use crate::vault::access::MemoryDefaults;
    use FixedTab::*;

    #[test]
    fn with_nothing_saved_the_tabs_come_in_declaration_order_and_projects_opens() {
        let d = MemoryDefaults::default();
        assert_eq!(ordered_tabs(&d), vec![History, Vault, Today, Ask]);
        assert!(hidden_tabs(&d).is_empty());
        assert_eq!(FixedTab::DEFAULT, Vault);
    }

    #[test]
    fn a_saved_order_comes_first_and_unknown_names_are_dropped_and_new_tabs_appended() {
        assert_eq!(parse_order("today,claude,history"), vec![Today, History, Vault, Ask]);
    }

    #[test]
    fn a_name_saved_twice_shows_twice_as_in_swift() {
        assert_eq!(parse_order("vault,vault"), vec![Vault, Vault, History, Today, Ask]);
    }

    #[test]
    fn hiding_writes_the_set_sorted_and_showing_removes_it() {
        let mut d = MemoryDefaults::default();
        set_hidden(&mut d, Today, true);
        set_hidden(&mut d, Ask, true);
        assert_eq!(d.string(HIDDEN_TABS_KEY).as_deref(), Some("ask,today"));
        assert!(is_hidden(&d, Today));
        set_hidden(&mut d, Today, false);
        assert_eq!(d.string(HIDDEN_TABS_KEY).as_deref(), Some("ask"));
        assert_eq!(parse_hidden(",ask,,"), BTreeSet::from(["ask".to_string()]));
    }

    #[test]
    fn the_strip_drops_hidden_tabs_even_the_required_one() {
        let hidden = parse_hidden("vault,today");
        assert_eq!(visible_tabs(&FixedTab::ALL, &hidden), vec![History, Ask]);
        assert!(Vault.is_required() && !History.is_required());
    }

    #[test]
    fn a_drag_to_the_right_puts_the_tab_after_the_one_it_lands_on() {
        let none = BTreeSet::new();
        assert_eq!(move_tab(&FixedTab::ALL, &none, History, 2), Some(vec![Vault, Today, History, Ask]));
        assert_eq!(move_tab(&FixedTab::ALL, &none, Ask, -3), Some(vec![Ask, History, Vault, Today]));
        assert_eq!(move_tab(&FixedTab::ALL, &none, Ask, 5), None);
        assert_eq!(move_tab(&FixedTab::ALL, &none, History, -1), None);
    }

    #[test]
    fn hidden_tabs_keep_their_places_when_a_visible_tab_moves_past_them() {
        let hidden = parse_hidden("vault");
        // Visible: History, Today, Ask. History by one lands after Today.
        assert_eq!(move_tab(&FixedTab::ALL, &hidden, History, 1), Some(vec![Vault, Today, History, Ask]));
    }

    #[test]
    fn a_drag_moves_by_whole_slots_after_six_points() {
        assert_eq!(slots_for_drag(13.9), 0);
        assert_eq!(slots_for_drag(14.0), 1);
        assert_eq!(slots_for_drag(-42.0), -2);
        assert!(!is_drag(5.9, 0.0));
        assert!(is_drag(6.0, 0.0));
    }

    #[test]
    fn each_tab_has_the_swift_label_icon_and_detail() {
        assert_eq!(History.label(), "Sessions");
        assert_eq!(Vault.asset_icon(), Some("LoupeLogo"));
        assert_eq!(Today.asset_icon(), None);
        assert_eq!(Ask.icon(), "bubble.left");
        assert_eq!(Today.detail(), "Schedule, AI briefing, and today's daily note");
        assert_eq!(FixedTab::from_raw("claude"), None);
    }
}
