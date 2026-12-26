//! Where the HUD panel opens and what a click on the gem does to it.
//! Ported from LoupeHUD/Services/PanelPlacement.swift and
//! LoupeHUD/Services/PanelToggle.swift; both are pure, and
//! `HUDPanelController` (slice V1) reads the screen and the window state and
//! acts.

/// A rectangle in screen points, as CoreGraphics' `CGRect` with a
/// non-negative size (origin at the bottom left, as AppKit's screens are).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }
    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }
    pub fn min_y(&self) -> f64 {
        self.y
    }
}

/// The full right third of the screen's visible frame, beside Loupe, which
/// takes the left two thirds (Ben, 2026-11-08); never narrower than
/// `min_width`. Swift's `.rounded()` rounds half away from zero, as
/// `f64::round` does.
pub fn right_third(visible_frame: Rect, min_width: f64) -> Rect {
    let width = (visible_frame.width / 3.0).round().max(min_width);
    Rect::new(visible_frame.max_x() - width, visible_frame.min_y(), width, visible_frame.height)
}

/// What a menu bar click or the hotkey does to the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    Show,
    Hide,
}

/// Hide the panel whenever it can be seen: shown, on this desktop, and not
/// wholly covered by another window (Ben, 2026-11-08: the close button is
/// gone, so a click on the gem is how its part of the screen comes back). A
/// panel buried under another app's window is brought forward instead
/// (2026-11-06).
pub fn toggle_action(is_visible: bool, is_on_active_space: bool, is_uncovered: bool) -> PanelAction {
    if is_visible && is_on_active_space && is_uncovered {
        PanelAction::Hide
    } else {
        PanelAction::Show
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // PanelPlacementTests

    #[test]
    fn the_panel_takes_the_full_right_third_of_the_screen() {
        // Ben's MacBook screen, 2026-11-08: visible frame 1470 by 923.
        let frame = right_third(Rect::new(0.0, 0.0, 1470.0, 923.0), 380.0);
        assert_eq!(frame, Rect::new(980.0, 0.0, 490.0, 923.0));
    }

    #[test]
    fn the_third_is_of_the_screen_the_panel_is_on() {
        let frame = right_third(Rect::new(1470.0, 40.0, 1920.0, 1040.0), 380.0);
        assert_eq!(frame, Rect::new(2750.0, 40.0, 640.0, 1040.0));
    }

    #[test]
    fn a_narrow_screen_still_gets_the_panel_at_its_minimum_width() {
        let frame = right_third(Rect::new(0.0, 0.0, 1024.0, 700.0), 380.0);
        assert_eq!(frame, Rect::new(644.0, 0.0, 380.0, 700.0));
    }

    // PanelToggleTests

    #[test]
    fn a_panel_beside_loupe_is_hidden_though_not_key() {
        assert_eq!(toggle_action(true, true, true), PanelAction::Hide);
    }

    #[test]
    fn a_panel_buried_under_another_app_is_brought_forward() {
        assert_eq!(toggle_action(true, true, false), PanelAction::Show);
    }

    #[test]
    fn a_panel_on_another_desktop_or_closed_is_shown() {
        assert_eq!(toggle_action(true, false, true), PanelAction::Show);
        assert_eq!(toggle_action(false, false, false), PanelAction::Show);
    }
}
