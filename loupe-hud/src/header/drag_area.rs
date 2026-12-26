//! `WindowDragArea` (Views/HUDPanel/HUDContentView.swift): the header row's
//! empty space moves the panel as a title bar does, and a double click
//! zooms it. Swift puts an NSView behind the row (`.background`), which
//! gets the presses no control in front takes; the port asks the same of
//! the row's hit test, view by view from the one hit up to the row.

/// A view between the one hit and the header row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitView {
    /// A control (a button, a field) takes its own presses.
    pub is_control: bool,
    /// A view with a click recognizer (the usage meter) takes them too.
    pub has_gestures: bool,
    /// A tab's press view takes them for its tap and its reorder drag.
    pub is_tab_press: bool,
}

/// Whether a press on `chain` (the view hit first, then its superviews up
/// to the row) falls through to the drag area.
pub fn moves_window(chain: &[HitView]) -> bool {
    !chain.iter().any(|v| v.is_control || v.has_gestures || v.is_tab_press)
}

/// What the drag area does with a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// `window?.performZoom(nil)`.
    Zoom,
    /// `window?.performDrag(with: event)`.
    Drag,
}

/// `if event.clickCount == 2 { zoom } else { drag }`. Kept from Swift: a
/// third click drags again rather than zooming.
pub fn press(click_count: isize) -> Press {
    if click_count == 2 {
        Press::Zoom
    } else {
        Press::Drag
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: HitView = HitView { is_control: false, has_gestures: false, is_tab_press: false };

    #[test]
    fn empty_space_and_labels_move_the_window_but_controls_keep_their_presses() {
        assert!(moves_window(&[]));
        assert!(moves_window(&[PLAIN, PLAIN]));
        assert!(!moves_window(&[HitView { is_control: true, ..PLAIN }]));
        // A segment of the meter: its stack has the click recognizer.
        assert!(!moves_window(&[PLAIN, HitView { has_gestures: true, ..PLAIN }]));
        assert!(!moves_window(&[HitView { is_tab_press: true, ..PLAIN }, PLAIN]));
    }

    #[test]
    fn only_a_double_click_zooms() {
        assert_eq!(press(1), Press::Drag);
        assert_eq!(press(2), Press::Zoom);
        assert_eq!(press(3), Press::Drag);
    }
}
