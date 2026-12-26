//! Sets another app's window frame through Accessibility. Ported from
//! LoupeLauncher/WindowMover.swift.
//!
//! The order of the calls and what counts as success are here and tested.
//! The window itself (`AXUIElementCreateApplication(pid)`, its
//! `kAXFocusedWindowAttribute`, `kAXPositionAttribute` and `kAXSizeAttribute`
//! read and written as AXValue `cgPoint` and `cgSize`) is macOS interface
//! code and needs this helper's own Accessibility grant; the real
//! [`Window`] is `platform::accessibility::AxWindow` (macOS), whose tests
//! pin the AXValue round trip of the Swift tests (a point and a size survive
//! `AXValueCreate` and `AXValueGetValue`, and a size is never read as a
//! point, because `point` checks `AXValueGetType` first); they run only on
//! a Mac.

use super::snap_layout::Rect;

/// Something whose size and position can be set: a window through
/// Accessibility, or a recorder in the tests. Each call says whether it
/// was accepted.
pub trait FrameSettable {
    fn set_size(&mut self, width: f64, height: f64) -> bool;
    fn set_position(&mut self, x: f64, y: f64) -> bool;
}

/// A window as Accessibility reaches it: its frame is its position and size
/// read back, None when either cannot be read.
pub trait Window: FrameSettable {
    fn frame(&self) -> Option<Rect>;
}

/// The size is set, then the position, then the size again: an app that
/// clamps a window to its screen shrinks it on the first size when the old
/// position leaves no room, and takes the full size once it has moved.
/// Success is the move and either size.
pub fn apply(frame: &Rect, window: &mut dyn FrameSettable) -> bool {
    let first = window.set_size(frame.width, frame.height);
    let moved = window.set_position(frame.x, frame.y);
    let again = window.set_size(frame.width, frame.height);
    moved && (first || again)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        calls: Vec<String>,
        refuse_first_size: bool,
    }
    impl FrameSettable for Recorder {
        fn set_size(&mut self, width: f64, height: f64) -> bool {
            self.calls.push(format!("size {}x{}", width as i64, height as i64));
            !(self.refuse_first_size && self.calls.len() == 1)
        }
        fn set_position(&mut self, x: f64, y: f64) -> bool {
            self.calls.push(format!("position {},{}", x as i64, y as i64));
            true
        }
    }

    #[test]
    fn size_then_position_then_size_again() {
        let mut w = Recorder::default();
        assert!(apply(&Rect::new(490.0, 33.0, 490.0, 923.0), &mut w));
        assert_eq!(w.calls, ["size 490x923", "position 490,33", "size 490x923"]);
    }

    #[test]
    fn the_second_size_counts_when_the_first_is_refused() {
        let mut w = Recorder { refuse_first_size: true, ..Default::default() };
        assert!(apply(&Rect::new(0.0, 33.0, 735.0, 923.0), &mut w));
        assert_eq!(w.calls.len(), 3);
    }

    #[test]
    fn a_refused_move_fails_even_when_both_sizes_take() {
        struct NoMove;
        impl FrameSettable for NoMove {
            fn set_size(&mut self, _: f64, _: f64) -> bool {
                true
            }
            fn set_position(&mut self, _: f64, _: f64) -> bool {
                false
            }
        }
        assert!(!apply(&Rect::new(0.0, 0.0, 10.0, 10.0), &mut NoMove));
    }
}
