//! Magnet's window snapping, as Ben had it set on 2026-11-08. Ported from
//! LoupeLauncher/SnapLayout.swift.
//!
//! The bindings were read from Magnet 3.0.7's own preferences
//! (`defaults export com.crowdcafe.windowmagnet`, the `horizontalCommands`
//! and `verticalCommands` lists) and keep Magnet's grid: a landscape screen
//! is 24 columns by 12 rows, a portrait one 12 by 24, counted from the top
//! left of the screen's visible frame (below the menu bar, beside the Dock).
//! Magnet keeps a list for each orientation and binds a chord in each, so a
//! chord does what that list says for the screen the window is on, and
//! nothing where that list has no binding. Commands Ben left unbound (the
//! quarters, top and bottom halves, the displays, center, restore) are left
//! out.

/// A rectangle, as CGRect: an origin and a size, in points. Every rectangle
/// here has a width and height of zero or more, so CGRect's standardizing of
/// negative sizes is not needed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }
    pub fn min_x(&self) -> f64 {
        self.x
    }
    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }
    pub fn min_y(&self) -> f64 {
        self.y
    }
    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }
    pub fn mid_x(&self) -> f64 {
        self.x + self.width / 2.0
    }

    /// `CGRect.intersection`: None where CoreGraphics gives the null
    /// rectangle. Rectangles that only touch give an empty one here; either
    /// way its area is 0, which is all `target` reads.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.min_x().max(other.min_x());
        let x1 = self.max_x().min(other.max_x());
        let y0 = self.min_y().max(other.min_y());
        let y1 = self.max_y().min(other.max_y());
        (x0 <= x1 && y0 <= y1).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

/// A chord as Carbon names it, as Magnet stores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key_code: u32,
    pub modifiers: u32,
}

/// A rectangle in grid cells, from the top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cells {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    pub chord: Chord,
    pub cells: Cells,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Landscape,
    Portrait,
}

impl Orientation {
    pub fn columns(self) -> i32 {
        if self == Self::Landscape { 24 } else { 12 }
    }
    pub fn rows(self) -> i32 {
        if self == Self::Landscape { 12 } else { 24 }
    }
}

// Carbon's modifier bits and key codes (Carbon.HIToolbox), spelled out.
pub const CMD: u32 = 0x0100;
pub const SHIFT: u32 = 0x0200;
pub const OPTION: u32 = 0x0800;
pub const CONTROL: u32 = 0x1000;
pub const LEFT: u32 = 123;
pub const RIGHT: u32 = 124;
pub const DOWN: u32 = 125;
pub const UP: u32 = 126;
pub const KEY_R: u32 = 15;

const fn cmd(name: &'static str, key_code: u32, modifiers: u32, x: i32, y: i32, w: i32, h: i32) -> Command {
    Command { name, chord: Chord { key_code, modifiers }, cells: Cells { x, y, w, h } }
}

pub const LANDSCAPE: [Command; 8] = [
    cmd("Left half", LEFT, CMD | SHIFT, 0, 0, 12, 12),
    cmd("Right half", RIGHT, CMD | SHIFT, 12, 0, 12, 12),
    cmd("Left third", DOWN, CMD | SHIFT, 0, 0, 8, 12),
    cmd("Center third", DOWN, CMD, 8, 0, 8, 12),
    cmd("Right third", RIGHT, CMD, 16, 0, 8, 12),
    cmd("Left two thirds", LEFT, CMD, 0, 0, 16, 12),
    cmd("Center two thirds", KEY_R, CONTROL | OPTION, 4, 0, 16, 12),
    cmd("Maximize", UP, CMD, 0, 0, 24, 12),
];

pub const PORTRAIT: [Command; 6] = [
    cmd("Left half", LEFT, CMD | SHIFT, 0, 0, 6, 24),
    cmd("Right half", RIGHT, CMD | SHIFT, 6, 0, 6, 24),
    cmd("Bottom third", RIGHT, CMD, 0, 16, 12, 8),
    cmd("Top two thirds", LEFT, CMD, 0, 0, 12, 16),
    cmd("Center two thirds", KEY_R, CONTROL | OPTION, 0, 4, 12, 16),
    cmd("Maximize", UP, CMD, 0, 0, 12, 24),
];

/// Every chord either list binds, each once, in a stable order.
pub fn chords() -> Vec<Chord> {
    let mut out: Vec<Chord> = Vec::new();
    for c in LANDSCAPE.iter().chain(PORTRAIT.iter()) {
        if !out.contains(&c.chord) {
            out.push(c.chord);
        }
    }
    out
}

pub fn orientation(visible: &Rect) -> Orientation {
    if visible.width >= visible.height { Orientation::Landscape } else { Orientation::Portrait }
}

pub fn command(chord: Chord, orientation: Orientation) -> Option<Command> {
    let list: &[Command] = if orientation == Orientation::Landscape { &LANDSCAPE } else { &PORTRAIT };
    list.iter().find(|c| c.chord == chord).copied()
}

/// The frame for `cells` within `visible`, both with a top-left origin
/// (Accessibility's coordinates), on whole points, so neighbours meet with
/// no gap and no overlap. Rounded half away from zero, as `CGFloat.rounded()`.
pub fn frame(cells: Cells, orientation: Orientation, visible: &Rect) -> Rect {
    let edge = |start: f64, length: f64, n: i32, of: i32| (start + length * n as f64 / of as f64).round();
    let x0 = edge(visible.min_x(), visible.width, cells.x, orientation.columns());
    let x1 = edge(visible.min_x(), visible.width, cells.x + cells.w, orientation.columns());
    let y0 = edge(visible.min_y(), visible.height, cells.y, orientation.rows());
    let y1 = edge(visible.min_y(), visible.height, cells.y + cells.h, orientation.rows());
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// AppKit's screen rectangles (bottom-left origin, the primary screen's
/// bottom at 0) in Accessibility's (top-left origin, the primary screen's
/// top at 0).
pub fn flipped(r: &Rect, primary_height: f64) -> Rect {
    Rect::new(r.min_x(), primary_height - r.max_y(), r.width, r.height)
}

/// A screen as NSScreen gives it: its frame and visible frame, in AppKit
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub frame: Rect,
    pub visible: Rect,
}

/// Where `chord` puts a window now at `window` (Accessibility coordinates),
/// given each screen (AppKit coordinates, the primary screen first); None
/// when the list for that screen binds nothing to the chord, or there is no
/// screen. The window's screen is the one it overlaps most, else the primary.
pub fn target(chord: Chord, window: &Rect, screens: &[Screen]) -> Option<Rect> {
    let primary = screens.first()?;
    let h = primary.frame.height;
    let mut best = 0;
    let mut best_area = 0.0;
    for (i, s) in screens.iter().enumerate() {
        let f = flipped(&s.frame, h);
        let area = f.intersection(window).map_or(0.0, |o| o.width * o.height);
        if area > best_area {
            best = i;
            best_area = area;
        }
    }
    let visible = flipped(&screens[best].visible, h);
    let o = orientation(&visible);
    let command = command(chord, o)?;
    Some(frame(command.cells, o, &visible))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Mac's screen: 1470 by 956 points, a 33 point menu bar, no Dock.
    const SCREEN: Rect = Rect::new(0.0, 0.0, 1470.0, 956.0);
    const VISIBLE_APPKIT: Rect = Rect::new(0.0, 0.0, 1470.0, 923.0);
    fn visible() -> Rect {
        flipped(&VISIBLE_APPKIT, 956.0)
    }

    fn frame_named(name: &str, list: &[Command], v: Option<Rect>) -> Rect {
        let v = v.unwrap_or_else(visible);
        let c = list.iter().find(|c| c.name == name).unwrap();
        frame(c.cells, orientation(&v), &v)
    }

    fn land(name: &str) -> Rect {
        frame_named(name, &LANDSCAPE, None)
    }

    #[test]
    fn the_flip_puts_the_visible_frame_below_the_menu_bar() {
        assert_eq!(visible(), Rect::new(0.0, 33.0, 1470.0, 923.0));
        // A screen above the primary has negative top-left y.
        assert_eq!(
            flipped(&Rect::new(0.0, 956.0, 1920.0, 1080.0), 956.0),
            Rect::new(0.0, -1080.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn halves_tile_the_screen() {
        let (l, r) = (land("Left half"), land("Right half"));
        assert_eq!(l.min_x(), 0.0);
        assert_eq!(l.max_x(), r.min_x());
        assert_eq!(r.max_x(), 1470.0);
        assert_eq!(l.min_y(), 33.0);
        assert_eq!(l.height, 923.0);
        assert_eq!(r.height, 923.0);
    }

    #[test]
    fn thirds_tile_with_no_gap_or_overlap() {
        let (a, b, c) = (land("Left third"), land("Center third"), land("Right third"));
        assert_eq!(a.min_x(), 0.0);
        assert_eq!(a.max_x(), b.min_x());
        assert_eq!(b.max_x(), c.min_x());
        assert_eq!(c.max_x(), 1470.0);
        assert_eq!((a.width, b.width, c.width), (490.0, 490.0, 490.0));
        for f in [a, b, c] {
            assert_eq!(f.x, f.x.round());
        }
    }

    #[test]
    fn two_thirds_meet_the_thirds() {
        assert_eq!(land("Left two thirds").max_x(), land("Right third").min_x());
        let center = land("Center two thirds");
        assert_eq!(center.min_x(), 245.0);
        assert_eq!(center.max_x(), 1225.0);
        assert_eq!(land("Maximize"), visible());
    }

    #[test]
    fn edges_are_whole_points_on_an_odd_width() {
        let v = Some(Rect::new(0.0, 25.0, 1001.0, 700.0));
        let a = frame_named("Left third", &LANDSCAPE, v);
        let b = frame_named("Center third", &LANDSCAPE, v);
        let c = frame_named("Right third", &LANDSCAPE, v);
        assert_eq!(a.max_x(), b.min_x());
        assert_eq!(b.max_x(), c.min_x());
        assert_eq!(c.max_x(), 1001.0);
        for f in [a, b, c] {
            assert_eq!(f.width, f.width.round());
        }
    }

    #[test]
    fn portrait_uses_its_own_list() {
        let v = Rect::new(0.0, 25.0, 1080.0, 1895.0);
        assert_eq!(orientation(&v), Orientation::Portrait);
        let bottom = frame_named("Bottom third", &PORTRAIT, Some(v));
        assert_eq!(bottom.max_y(), v.max_y());
        assert_eq!(bottom.width, 1080.0);
        assert_eq!(frame_named("Top two thirds", &PORTRAIT, Some(v)).max_y(), bottom.min_y());
        // Command-Down is the center third only on a landscape screen.
        assert_eq!(command(Chord { key_code: DOWN, modifiers: CMD }, Orientation::Portrait), None);
    }

    #[test]
    fn magnets_chords_are_all_bound_once() {
        assert_eq!(chords().len(), 8);
        let name = |key_code, modifiers| command(Chord { key_code, modifiers }, Orientation::Landscape).map(|c| c.name);
        assert_eq!(name(RIGHT, CMD), Some("Right third"));
        assert_eq!(name(KEY_R, CONTROL | OPTION), Some("Center two thirds"));
    }

    #[test]
    fn the_windows_screen_is_the_one_it_overlaps_most() {
        let primary = Screen { frame: SCREEN, visible: VISIBLE_APPKIT };
        let right = Screen {
            frame: Rect::new(1470.0, 0.0, 1920.0, 1080.0),
            visible: Rect::new(1470.0, 0.0, 1920.0, 1055.0),
        };
        let chord = Chord { key_code: UP, modifiers: CMD };
        let screens = [primary, right];
        assert_eq!(
            target(chord, &Rect::new(1400.0, 100.0, 800.0, 600.0), &screens),
            Some(Rect::new(1470.0, -99.0, 1920.0, 1055.0))
        );
        assert_eq!(target(chord, &Rect::new(100.0, 100.0, 800.0, 600.0), &screens), Some(visible()));
        // A window off every screen goes to the primary.
        assert_eq!(target(chord, &Rect::new(-5000.0, 0.0, 10.0, 10.0), &screens), Some(visible()));
    }

    #[test]
    fn no_screen_or_an_unbound_chord_gives_no_target() {
        let chord = Chord { key_code: UP, modifiers: CMD };
        assert_eq!(target(chord, &Rect::new(0.0, 0.0, 10.0, 10.0), &[]), None);
        let primary = Screen { frame: SCREEN, visible: VISIBLE_APPKIT };
        let unbound = Chord { key_code: DOWN, modifiers: CMD | CONTROL };
        assert_eq!(target(unbound, &Rect::new(0.0, 0.0, 10.0, 10.0), &[primary]), None);
    }
}
