//! `showPopover.toggle()` and `showInfoPopover.toggle()`: a click on a
//! popover's button opens it, or closes it when it is open.
//!
//! A click outside a transient popover closes it, and AppKit does that as the
//! pointer goes down, before the button under it hears of the click. So the
//! button also has to know whether its popover was closed by this very click:
//! it was when it closed after the pointer went down.

/// Which popover: the meter's or the info button's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Usage,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Open,
    Close,
    /// This click has closed it already.
    Stay,
}

/// What a click on `which`'s button does: `open` is the popover shown now,
/// `closed` the last one closed and when, `down` when the pointer went down.
/// Times are seconds since the machine started, as an event's are.
pub fn press(which: Which, open: Option<Which>, closed: Option<(Which, f64)>, down: f64) -> Press {
    if open == Some(which) {
        Press::Close
    } else if closed.is_some_and(|(w, at)| w == which && at >= down) {
        Press::Stay
    } else {
        Press::Open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_click_closes_the_popover_whoever_closed_it_first() {
        use Which::*;
        assert_eq!(press(Usage, None, None, 10.0), Press::Open);
        // AppKit left it open for the button to close.
        assert_eq!(press(Usage, Some(Usage), None, 10.0), Press::Close);
        // AppKit closed it as the pointer went down.
        assert_eq!(press(Usage, None, Some((Usage, 10.01)), 10.0), Press::Stay);
        // Closed by an earlier click elsewhere, or the other one was.
        assert_eq!(press(Usage, None, Some((Usage, 9.0)), 10.0), Press::Open);
        assert_eq!(press(Usage, None, Some((Info, 10.01)), 10.0), Press::Open);
        assert_eq!(press(Usage, Some(Info), None, 10.0), Press::Open);
    }
}
