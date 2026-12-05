//! The geometry of the drawer, in pixels.
//!
//! `chrome` is everything across the window that is not cells: the left and
//! right window padding plus the left and right OS border.

/// The width of the drawer in a window `window` pixels wide: one third of
/// the window and at least `min`, but never so wide that less than one
/// terminal column (`cell`) is left beside it. Zero while it is closed.
pub fn drawer_width(window: usize, min: usize, chrome: usize, cell: usize, open: bool) -> usize {
    if !open {
        return 0;
    }
    let want = (window / 3).max(min);
    let cap = window.saturating_sub(chrome + cell.max(1));
    want.min(cap)
}

/// The width of a window whose panes, beside an open drawer, are `content`
/// pixels wide (cells plus chrome): the inverse of `drawer_width`, so that
/// opening a window with the drawer keeps the configured columns. The
/// result may be a pixel wider than the exact inverse, never narrower.
pub fn window_width_for_content(content: usize, min: usize, open: bool) -> usize {
    if !open {
        return content;
    }
    // drawer = max(W / 3, min) and W = content + drawer give
    // W = max(content * 3 / 2, content + min).
    (content + (content + 1) / 2).max(content + min)
}

/// Where the drawer sits in a window: the width the panes give up to it,
/// the width it is drawn at, and whether it is drawn over the panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Placement {
    pub panes_give: usize,
    pub drawn: usize,
    pub overlay: bool,
}

/// The drawer's placement. Pinned, the panes give up its width (the
/// toggle). Peeking and not pinned, it is drawn at the same width over the
/// panes, which give up nothing: no cell reflows, no pty is resized.
pub fn placement(
    window: usize,
    min: usize,
    chrome: usize,
    cell: usize,
    pinned: bool,
    peeking: bool,
) -> Placement {
    let width = drawer_width(window, min, chrome, cell, pinned || peeking);
    if pinned {
        Placement {
            panes_give: width,
            drawn: width,
            overlay: false,
        }
    } else if peeking {
        Placement {
            panes_give: 0,
            drawn: width,
            overlay: true,
        }
    } else {
        Placement::default()
    }
}

/// The pixels left for cells across a window `window` wide.
pub fn terminal_avail(window: usize, chrome: usize, drawer: usize) -> usize {
    window.saturating_sub(chrome + drawer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: usize = 560; // 280pt at 144 dpi
    const CHROME: usize = 48;
    const CELL: usize = 17;

    #[test]
    fn closed_takes_nothing() {
        assert_eq!(drawer_width(3000, MIN, CHROME, CELL, false), 0);
        assert_eq!(window_width_for_content(1200, MIN, false), 1200);
        assert_eq!(terminal_avail(1200, CHROME, 0), 1200 - CHROME);
    }

    #[test]
    fn a_third_of_a_wide_window() {
        assert_eq!(drawer_width(3000, MIN, CHROME, CELL, true), 1000);
    }

    #[test]
    fn at_least_the_minimum_in_a_narrow_window() {
        assert_eq!(drawer_width(1200, MIN, CHROME, CELL, true), MIN);
    }

    #[test]
    fn one_column_always_remains() {
        for window in [0, 10, 100, 600, 625, 700] {
            let d = drawer_width(window, MIN, CHROME, CELL, true);
            if window >= CHROME + CELL {
                assert!(terminal_avail(window, CHROME, d) >= CELL, "window {window}");
            } else {
                assert_eq!(d, 0, "window {window}");
            }
        }
    }

    #[test]
    fn a_peek_leaves_the_panes_as_they_were() {
        for window in [700, 1200, 3000] {
            let closed = placement(window, MIN, CHROME, CELL, false, false);
            let peek = placement(window, MIN, CHROME, CELL, false, true);
            let pinned = placement(window, MIN, CHROME, CELL, true, false);
            assert_eq!(closed, Placement::default());
            assert_eq!(peek.panes_give, 0, "window {window}");
            assert_eq!(
                terminal_avail(window, CHROME, peek.panes_give),
                terminal_avail(window, CHROME, closed.panes_give),
                "window {window}"
            );
            assert!(peek.overlay && !pinned.overlay);
            // The same drawer, drawn at the pinned width.
            assert_eq!(peek.drawn, pinned.drawn, "window {window}");
            assert_eq!(pinned.panes_give, drawer_width(window, MIN, CHROME, CELL, true));
            // Pinned wins over a peek.
            assert_eq!(placement(window, MIN, CHROME, CELL, true, true), pinned);
        }
    }

    #[test]
    fn widening_for_the_drawer_keeps_the_content() {
        for content in [CHROME + CELL, 500, 1000, 1119, 1120, 1121, 2000, 3001] {
            let w = window_width_for_content(content, MIN, true);
            let d = drawer_width(w, MIN, CHROME, CELL, true);
            let left = w - d;
            assert!(left >= content, "content {content}: window {w} drawer {d}");
            assert!(left <= content + 1, "content {content}: window {w} drawer {d}");
        }
    }
}
