//! The menu bar gem and the chevron left of it (LoupeHUDApp.swift:
//! `setupStatusItem`, `statusItemClicked`, `showDictation`, `setupChevron`,
//! `showChevron`).

use crate::system::hotkeys::Shortcut;
use crate::system::menu_bar_hiding::REVEAL_FOR;

pub const GEM_TOOLTIP: &str = "LoupeHUD\nTalk to Claude anywhere: hold right ⌥ with right ⌘";
pub const CHEVRON_AUTOSAVE_NAME: &str = "LoupeChevron";
pub const MENU_BAR_LOG_CATEGORY: &str = "MenuBar";
/// The chevron's symbol, 11 points, semibold, a template
/// (`NSImage.SymbolConfiguration(pointSize: 11, weight: .semibold)`; the
/// shell applies it with `NSFontWeightSemibold`).
pub const CHEVRON_POINT_SIZE: f64 = 11.0;

/// What the event that sent the gem's action was (`NSApp.currentEvent?.type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickEvent {
    RightMouseUp,
    /// Any other event type.
    Other,
    /// No current event: an accessibility or synthetic click.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GemClick {
    ContextMenu,
    TogglePanel,
}

/// A right click opens the context menu; anything else, a missing event
/// included, toggles the panel.
pub fn gem_click(event: ClickEvent) -> GemClick {
    if event == ClickEvent::RightMouseUp {
        GemClick::ContextMenu
    } else {
        GemClick::TogglePanel
    }
}

/// The gem's image: its asset name and whether it is a template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GemImage {
    pub name: &'static str,
    pub template: bool,
}

/// Blue (not a template) while fn dictation listens, else the template gem
/// that follows the menu bar's appearance.
pub fn gem_image(listening: bool) -> GemImage {
    if listening {
        GemImage { name: "MenuBarIconListening", template: false }
    } else {
        GemImage { name: "MenuBarIcon", template: true }
    }
}

/// The info line each light change logs, category MenuBar.
pub fn dictation_log_line(listening: bool) -> String {
    format!(
        "fn dictation {}: gem {}",
        if listening { "listening" } else { "stopped" },
        if listening { "blue" } else { "normal" }
    )
}

/// The chevron as `showChevron` sets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chevron {
    pub visible: bool,
    pub symbol: &'static str,
    pub accessibility: &'static str,
    pub tooltip: String,
}

/// `showChevron` reads `isAvailable && isRemembered`, the stored choice, not
/// `isOn`: a chevron stays while a refusal has hiding off but the choice is
/// still on.
pub fn chevron_for(h: &super::menu::Hiding) -> Chevron {
    chevron(h.is_available, h.is_remembered, h.is_revealed)
}

/// Shown only while hiding is available and remembered on; points right
/// (hide again) while the items are revealed, left (show them) otherwise.
pub fn chevron(is_available: bool, is_remembered: bool, is_revealed: bool) -> Chevron {
    let keys = Shortcut::MENU_BAR_ITEMS_SYMBOLS;
    if is_revealed {
        Chevron {
            visible: is_available && is_remembered,
            symbol: "chevron.right",
            accessibility: "Hide menu bar items",
            tooltip: format!("Hide the other menu bar items again ({keys})"),
        }
    } else {
        Chevron {
            visible: is_available && is_remembered,
            symbol: "chevron.left",
            accessibility: "Show all menu bar items",
            tooltip: format!("Show all menu bar items for {} seconds ({keys})", REVEAL_FOR as i64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_right_click_opens_the_menu_and_any_other_click_toggles_the_panel() {
        assert_eq!(gem_click(ClickEvent::RightMouseUp), GemClick::ContextMenu);
        assert_eq!(gem_click(ClickEvent::Other), GemClick::TogglePanel);
        // No event (VoiceOver, performClick): a left click.
        assert_eq!(gem_click(ClickEvent::None), GemClick::TogglePanel);
    }

    #[test]
    fn the_gem_turns_blue_while_dictation_listens() {
        assert_eq!(gem_image(true), GemImage { name: "MenuBarIconListening", template: false });
        assert_eq!(gem_image(false), GemImage { name: "MenuBarIcon", template: true });
        assert_eq!(dictation_log_line(true), "fn dictation listening: gem blue");
        assert_eq!(dictation_log_line(false), "fn dictation stopped: gem normal");
    }

    #[test]
    fn the_chevron_shows_only_while_hiding_is_available_and_on() {
        assert!(chevron(true, true, false).visible);
        // Remembered but not on (macOS refused the allow-list): still shown.
        let refused = super::super::menu::Hiding { is_available: true, is_on: false, is_remembered: true, ..Default::default() };
        assert!(chevron_for(&refused).visible);
        let off = super::super::menu::Hiding { is_available: true, is_on: true, is_remembered: false, ..Default::default() };
        assert!(!chevron_for(&off).visible);
        assert_eq!(CHEVRON_POINT_SIZE, 11.0);
        assert!(!chevron(false, true, false).visible);
        assert!(!chevron(true, false, false).visible);
        let c = chevron(true, true, false);
        assert_eq!((c.symbol, c.accessibility), ("chevron.left", "Show all menu bar items"));
        assert_eq!(c.tooltip, "Show all menu bar items for 10 seconds (⌃⌥⌘B)");
        let c = chevron(true, true, true);
        assert_eq!((c.symbol, c.accessibility), ("chevron.right", "Hide menu bar items"));
        assert_eq!(c.tooltip, "Hide the other menu bar items again (⌃⌥⌘B)");
    }
}
