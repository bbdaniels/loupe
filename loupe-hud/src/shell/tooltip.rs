//! The HUD's own hover tooltip (Views/HUDPanel/Tooltip.swift): a chip that
//! appears 400 ms into a hover, above the control (below it when there is no
//! room above), kept inside the panel. Swift draws it in a SwiftUI overlay;
//! here the hover timing, the choice of chip and its place are plain, and
//! `ui/shell.rs` draws the chip as a view over the panel's content.
//!
//! Coordinates are SwiftUI's: origin at the top left, y growing down.

use crate::system::panel::Rect;

/// The hover delay before the chip shows.
pub const DELAY: f64 = 0.4;
/// The fade in and out (`.easeInOut(duration: 0.12)`).
pub const FADE: f64 = 0.12;
/// The chip's inner padding, horizontal and vertical.
pub const PADDING: (f64, f64) = (7.0, 4.0);
pub const CORNER_RADIUS: f64 = 4.0;
/// `windowBackgroundColor` at this opacity.
pub const BACKGROUND_OPACITY: f64 = 0.96;
/// Kept this far inside the container.
pub const EDGE_PAD: f64 = 8.0;
/// Between the control and the chip.
pub const GAP: f64 = 6.0;

/// One control's tooltip: `HUDTipModifier`.
#[derive(Clone, Debug, Default)]
pub struct HoverTip {
    pub text: String,
    armed: bool,
    /// The pending arm; a newer hover or the exit cancels it.
    ticket: u64,
}

impl HoverTip {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_string(), armed: false, ticket: 0 }
    }

    pub fn is_armed(&self) -> bool {
        self.armed && !self.text.is_empty()
    }

    /// The pointer entered (`true`) or left. On entry with text, returns the
    /// ticket to pass to [`fire`](Self::fire) after [`DELAY`] seconds.
    ///
    /// Swift oddity, kept: entering again while armed leaves the chip up
    /// (nothing sets `armed` false on entry) and arms it again.
    pub fn hover(&mut self, hovering: bool) -> Option<u64> {
        self.ticket += 1;
        if hovering && !self.text.is_empty() {
            Some(self.ticket)
        } else {
            self.armed = false;
            None
        }
    }

    /// The delay ran out; a cancelled ticket does nothing.
    pub fn fire(&mut self, ticket: u64) {
        if ticket == self.ticket {
            self.armed = true;
        }
    }
}

/// `HUDTooltipLayer`: of every armed tip, in view order, the last is shown.
pub fn shown<'a>(armed: impl IntoIterator<Item = (&'a str, Rect)>) -> Option<(&'a str, Rect)> {
    armed.into_iter().filter(|(t, _)| !t.is_empty()).last()
}

/// `PositionedTooltip`: the chip's top left for a control at `rect` in a
/// container of `container` (width, height), the chip being `size`. None
/// before the chip is measured (Swift shows it at opacity 0 for that frame).
pub fn position(rect: Rect, container: (f64, f64), size: (f64, f64)) -> Option<(f64, f64)> {
    if size == (0.0, 0.0) {
        return None;
    }
    let x = rect.x.max(EDGE_PAD).min(EDGE_PAD.max(container.0 - size.0 - EDGE_PAD));
    let above = rect.y - size.1 - GAP;
    let y = if above >= EDGE_PAD { above } else { rect.y + rect.height + GAP };
    Some((x, EDGE_PAD.max(y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hover_arms_the_tip_only_when_its_delay_runs_out_uncancelled() {
        let mut tip = HoverTip::new("Usage");
        let t = tip.hover(true).unwrap();
        assert!(!tip.is_armed());
        tip.fire(t);
        assert!(tip.is_armed());
        assert_eq!(tip.hover(false), None);
        assert!(!tip.is_armed());

        // Leaving before the delay cancels the pending arm.
        let t = tip.hover(true).unwrap();
        tip.hover(false);
        tip.fire(t);
        assert!(!tip.is_armed());
    }

    #[test]
    fn a_tip_without_text_never_arms() {
        let mut tip = HoverTip::new("");
        assert_eq!(tip.hover(true), None);
        assert!(!tip.is_armed());
    }

    #[test]
    fn entering_again_while_armed_keeps_the_chip_up() {
        let mut tip = HoverTip::new("Lock");
        let t = tip.hover(true).unwrap();
        tip.fire(t);
        let again = tip.hover(true).unwrap();
        assert!(tip.is_armed());
        tip.fire(again);
        assert!(tip.is_armed());
    }

    #[test]
    fn the_last_armed_tip_wins() {
        let a = Rect::new(10.0, 10.0, 20.0, 20.0);
        let b = Rect::new(50.0, 10.0, 20.0, 20.0);
        assert_eq!(shown([("first", a), ("second", b)]), Some(("second", b)));
        assert_eq!(shown(Vec::<(&str, Rect)>::new()), None);
    }

    #[test]
    fn the_chip_sits_above_the_control_and_inside_the_container() {
        let container = (420.0, 600.0);
        // Room above: 6 points above the control's top.
        assert_eq!(position(Rect::new(100.0, 200.0, 25.0, 25.0), container, (60.0, 20.0)), Some((100.0, 174.0)));
        // No room above (the header): below it.
        assert_eq!(position(Rect::new(100.0, 2.0, 25.0, 25.0), container, (60.0, 20.0)), Some((100.0, 33.0)));
        // Too far right: pulled in to 8 from the right edge.
        assert_eq!(position(Rect::new(390.0, 200.0, 25.0, 25.0), container, (60.0, 20.0)), Some((352.0, 174.0)));
        // Too far left: 8 from the left edge.
        assert_eq!(position(Rect::new(2.0, 200.0, 25.0, 25.0), container, (60.0, 20.0)), Some((8.0, 174.0)));
        // Wider than the container: the left pad wins.
        assert_eq!(position(Rect::new(100.0, 200.0, 25.0, 25.0), (50.0, 600.0), (60.0, 20.0)), Some((8.0, 174.0)));
        // Above lands exactly on the pad: it stays above.
        assert_eq!(position(Rect::new(0.0, 34.0, 25.0, 25.0), container, (60.0, 20.0)), Some((8.0, 8.0)));
        // Not yet measured.
        assert_eq!(position(Rect::new(0.0, 34.0, 25.0, 25.0), container, (0.0, 0.0)), None);
    }
}
