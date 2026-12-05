//! The drawer's peek, like Helium's side panel: the pointer rests at the
//! window's right edge and the drawer shows over the panes, without
//! resizing them; it hides once the pointer has left it a moment.
//!
//! This is the pure part: where the pointer is (`zone`) and the state
//! machine that turns pointer events and clock ticks into "shown" or
//! "hidden" (`Peek`). Every call takes the time explicitly, so that the
//! tests drive the clock. The window feeds it from its mouse handler and
//! from timers it schedules at the times `Step::wake` asks for.

use std::time::{Duration, Instant};

/// The width of the edge strip at the window's right edge, in points.
pub const STRIP_PT: f32 = 6.0;
/// How long the pointer must rest in the strip before the drawer shows.
pub const DWELL: Duration = Duration::from_millis(150);
/// How long after the pointer has left the drawer it hides.
pub const HIDE: Duration = Duration::from_millis(300);

/// A rectangle in window pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: isize,
    pub y: isize,
    pub width: isize,
    pub height: isize,
}

impl Area {
    pub fn contains(&self, x: isize, y: isize) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// The edge strip of a window `window_width` pixels wide: the `strip`
/// pixels at its right edge, over the rows `top..bottom` (the drawer's
/// rows: below the tab bar, full height).
pub fn strip_area(window_width: usize, strip: usize, top: isize, bottom: isize) -> Area {
    let width = strip.min(window_width) as isize;
    Area {
        x: window_width as isize - width,
        y: top,
        width,
        height: (bottom - top).max(0),
    }
}

/// Where the pointer is, as the peek sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Neither in the strip nor over the shown drawer.
    Away,
    /// In the edge strip.
    Strip,
    /// Over the drawer while it is shown.
    Drawer,
}

/// The zone of the point `(x, y)`. `drawer` is the shown drawer's area, if
/// it is shown. A point on a scroll bar thumb (`thumbs`) is not in the
/// strip: the strip overlaps the scroll bar's outer part, and resting on
/// the thumb, about to drag it, must not bring the drawer over it.
pub fn zone(x: isize, y: isize, strip: Option<Area>, drawer: Option<Area>, thumbs: &[Area]) -> Zone {
    if drawer.map_or(false, |d| d.contains(x, y)) {
        return Zone::Drawer;
    }
    match strip {
        Some(s) if s.contains(x, y) && !thumbs.iter().any(|t| t.contains(x, y)) => Zone::Strip,
        _ => Zone::Away,
    }
}

/// Whether a button release goes to the pane under the pointer instead of
/// to the peek's hit area there (the edge strip, or the drawer while it
/// peeks). It does when the pane captured the press: a text selection
/// dragged to the window's edge and let go there. Its release must reach
/// the pane, or WezTerm never copies the selection and tmux, with its
/// mouse mode, stays mid-drag. `on_peek_area` is false for every other hit
/// area, the pinned drawer among them, which keep their own handling.
pub fn release_goes_to_pane(pane_captured_press: bool, on_peek_area: bool) -> bool {
    pane_captured_press && on_peek_area
}

/// What a pointer event is, for the peek.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// A move with no mouse button held: the only event that can open it.
    PlainMove,
    /// Anything else: a press, a release, a wheel, or a move with a button
    /// held (a drag, such as a text selection).
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Hidden,
    /// The pointer has rested in the strip, with no button held, since.
    Dwelling(Instant),
    Shown,
    /// Shown, but the pointer left the drawer and the strip at this time.
    Hiding(Instant),
}

/// What the window does after feeding the peek.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Step {
    /// The drawer was shown or hidden by this call: repaint once.
    pub changed: bool,
    /// Call `tick` at this time (a dwell or a hide is pending).
    pub wake: Option<Instant>,
}

/// The peek's state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peek {
    state: State,
}

impl Default for Peek {
    fn default() -> Self {
        Self {
            state: State::Hidden,
        }
    }
}

impl Peek {
    /// Whether the drawer is shown by the peek.
    pub fn is_shown(&self) -> bool {
        matches!(self.state, State::Shown | State::Hiding(_))
    }

    /// Hides at once, with no delay (the drawer was pinned, or the peek
    /// turned off).
    pub fn reset(&mut self) -> Step {
        self.go(State::Hidden, None)
    }

    fn go(&mut self, state: State, wake: Option<Instant>) -> Step {
        let was = self.is_shown();
        self.state = state;
        Step {
            changed: was != self.is_shown(),
            wake,
        }
    }

    /// A pointer event at `now` in `zone`. While the drawer is `pinned` the
    /// peek does nothing.
    pub fn on_pointer(&mut self, now: Instant, zone: Zone, pointer: Pointer, pinned: bool) -> Step {
        if pinned {
            return self.reset();
        }
        let plain = pointer == Pointer::PlainMove;
        match (self.state, zone) {
            (State::Hidden, Zone::Strip) if plain => self.go(State::Dwelling(now), Some(now + DWELL)),
            (State::Hidden, _) => self.go(State::Hidden, None),
            (State::Dwelling(since), Zone::Strip) if plain => {
                if now >= since + DWELL {
                    self.go(State::Shown, None)
                } else {
                    self.go(State::Dwelling(since), Some(since + DWELL))
                }
            }
            (State::Dwelling(_), _) => self.go(State::Hidden, None),
            (State::Shown | State::Hiding(_), Zone::Strip | Zone::Drawer) => {
                self.go(State::Shown, None)
            }
            (State::Shown, Zone::Away) => self.go(State::Hiding(now), Some(now + HIDE)),
            (State::Hiding(since), Zone::Away) => self.tick_hiding(now, since),
        }
    }

    /// The pointer left the window at `now`: a dwell ends, a shown drawer
    /// hides after the delay.
    pub fn on_leave_window(&mut self, now: Instant, pinned: bool) -> Step {
        if pinned {
            return self.reset();
        }
        match self.state {
            State::Hidden | State::Dwelling(_) => self.go(State::Hidden, None),
            State::Shown => self.go(State::Hiding(now), Some(now + HIDE)),
            State::Hiding(since) => self.tick_hiding(now, since),
        }
    }

    /// A timer fired at `now`: a dwell long enough shows the drawer, a hide
    /// delay passed hides it. The pointer has not moved since the last
    /// event, or that event would have changed the state.
    pub fn tick(&mut self, now: Instant, pinned: bool) -> Step {
        if pinned {
            return self.reset();
        }
        match self.state {
            State::Hidden | State::Shown => self.go(self.state, None),
            State::Dwelling(since) => {
                if now >= since + DWELL {
                    self.go(State::Shown, None)
                } else {
                    self.go(State::Dwelling(since), Some(since + DWELL))
                }
            }
            State::Hiding(since) => self.tick_hiding(now, since),
        }
    }

    fn tick_hiding(&mut self, now: Instant, since: Instant) -> Step {
        if now >= since + HIDE {
            self.go(State::Hidden, None)
        } else {
            self.go(State::Hiding(since), Some(since + HIDE))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    /// Rests in the strip from `t0`, then ticks at `t0 + after`.
    fn rest_then_tick(after: u64) -> (Peek, Step) {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        let step = peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        assert_eq!(step.wake, Some(ms(t0, 150)));
        assert!(!step.changed);
        let step = peek.tick(ms(t0, after), false);
        (peek, step)
    }

    #[test]
    fn a_rest_of_the_dwell_opens_it_once() {
        let (peek, step) = rest_then_tick(150);
        assert!(peek.is_shown());
        assert!(step.changed);
        assert_eq!(step.wake, None);
    }

    #[test]
    fn a_rest_shorter_than_the_dwell_does_not_open_it() {
        let (peek, step) = rest_then_tick(149);
        assert!(!peek.is_shown());
        assert!(!step.changed);
        assert!(step.wake.is_some(), "the dwell is still pending");
    }

    #[test]
    fn crossing_the_strip_quickly_does_not_open_it() {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        let step = peek.on_pointer(ms(t0, 40), Zone::Away, Pointer::PlainMove, false);
        assert_eq!(step, Step::default());
        // The timer scheduled for the dwell fires later and finds nothing.
        let step = peek.tick(ms(t0, 150), false);
        assert!(!peek.is_shown());
        assert_eq!(step, Step::default());
        // Coming back starts the dwell afresh.
        let step = peek.on_pointer(ms(t0, 200), Zone::Strip, Pointer::PlainMove, false);
        assert_eq!(step.wake, Some(ms(t0, 350)));
        peek.tick(ms(t0, 300), false);
        assert!(!peek.is_shown());
    }

    #[test]
    fn a_held_button_never_opens_it() {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        // A selection drag reaching the edge and resting there.
        for n in [0, 100, 200, 400, 1000] {
            let step = peek.on_pointer(ms(t0, n), Zone::Strip, Pointer::Other, false);
            assert_eq!(step, Step::default());
            peek.tick(ms(t0, n + 1), false);
            assert!(!peek.is_shown());
        }
        // The release at the edge does not start a dwell either.
        peek.on_pointer(ms(t0, 1100), Zone::Strip, Pointer::Other, false);
        peek.tick(ms(t0, 2000), false);
        assert!(!peek.is_shown());
    }

    #[test]
    fn a_press_during_the_dwell_cancels_it() {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        peek.on_pointer(ms(t0, 100), Zone::Strip, Pointer::Other, false);
        peek.tick(ms(t0, 150), false);
        assert!(!peek.is_shown());
    }

    #[test]
    fn moves_within_the_strip_keep_the_dwell() {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        let step = peek.on_pointer(ms(t0, 100), Zone::Strip, Pointer::PlainMove, false);
        assert_eq!(step.wake, Some(ms(t0, 150)));
        let step = peek.on_pointer(ms(t0, 160), Zone::Strip, Pointer::PlainMove, false);
        assert!(step.changed && peek.is_shown());
    }

    fn shown() -> (Peek, Instant) {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        peek.tick(ms(t0, 150), false);
        assert!(peek.is_shown());
        (peek, ms(t0, 150))
    }

    #[test]
    fn it_stays_while_the_pointer_is_in_the_drawer() {
        let (mut peek, t) = shown();
        for n in [10, 500, 5000] {
            let step = peek.on_pointer(ms(t, n), Zone::Drawer, Pointer::PlainMove, false);
            assert_eq!(step, Step::default());
        }
        // A click in the drawer keeps it.
        let step = peek.on_pointer(ms(t, 6000), Zone::Drawer, Pointer::Other, false);
        assert_eq!(step, Step::default());
        assert!(peek.is_shown());
    }

    #[test]
    fn leaving_hides_it_after_the_delay() {
        let (mut peek, t) = shown();
        let step = peek.on_pointer(t, Zone::Away, Pointer::PlainMove, false);
        assert!(!step.changed && peek.is_shown());
        assert_eq!(step.wake, Some(ms(t, 300)));
        let step = peek.tick(ms(t, 299), false);
        assert!(!step.changed && peek.is_shown());
        let step = peek.tick(ms(t, 300), false);
        assert!(step.changed && !peek.is_shown());
        assert_eq!(step.wake, None);
    }

    #[test]
    fn coming_back_within_the_delay_keeps_it_open() {
        let (mut peek, t) = shown();
        peek.on_pointer(t, Zone::Away, Pointer::PlainMove, false);
        let step = peek.on_pointer(ms(t, 200), Zone::Drawer, Pointer::PlainMove, false);
        assert_eq!(step, Step::default());
        // The hide timer fires and finds the pointer back.
        let step = peek.tick(ms(t, 300), false);
        assert_eq!(step, Step::default());
        assert!(peek.is_shown());
        // Leaving again starts a fresh delay.
        let step = peek.on_pointer(ms(t, 400), Zone::Away, Pointer::PlainMove, false);
        assert_eq!(step.wake, Some(ms(t, 700)));
        peek.tick(ms(t, 650), false);
        assert!(peek.is_shown());
        peek.tick(ms(t, 700), false);
        assert!(!peek.is_shown());
    }

    #[test]
    fn leaving_the_window_hides_it_after_the_delay() {
        let (mut peek, t) = shown();
        let step = peek.on_leave_window(t, false);
        assert_eq!(step.wake, Some(ms(t, 300)));
        assert!(peek.is_shown());
        peek.tick(ms(t, 300), false);
        assert!(!peek.is_shown());
        // A dwell in progress just ends.
        let t0 = Instant::now();
        let mut peek = Peek::default();
        peek.on_pointer(t0, Zone::Strip, Pointer::PlainMove, false);
        peek.on_leave_window(ms(t0, 50), false);
        peek.tick(ms(t0, 150), false);
        assert!(!peek.is_shown());
    }

    #[test]
    fn it_is_inert_while_pinned() {
        let t0 = Instant::now();
        let mut peek = Peek::default();
        for n in [0, 150, 300, 1000] {
            let step = peek.on_pointer(ms(t0, n), Zone::Strip, Pointer::PlainMove, true);
            assert_eq!(step, Step::default());
            assert_eq!(peek.tick(ms(t0, n + 200), true), Step::default());
            assert!(!peek.is_shown());
        }
        // Pinning a shown peek takes it down at once.
        let (mut peek, t) = shown();
        let step = peek.on_pointer(t, Zone::Drawer, Pointer::PlainMove, true);
        assert!(step.changed && !peek.is_shown());
    }

    #[test]
    fn a_selection_let_go_in_the_strip_reaches_the_pane() {
        // The pane captured the press (a selection drag): the release goes
        // to it, in the strip or over the peeking drawer.
        assert!(release_goes_to_pane(true, true));
        // A release whose press the peek's area took stays with the peek.
        assert!(!release_goes_to_pane(false, true));
        // Elsewhere (the tab bar, the pinned drawer) nothing changes.
        assert!(!release_goes_to_pane(true, false));
        assert!(!release_goes_to_pane(false, false));
    }

    #[test]
    fn the_zone_leaves_the_scroll_thumb_alone() {
        let strip = strip_area(1000, 12, 40, 800);
        assert_eq!(strip, Area { x: 988, y: 40, width: 12, height: 760 });
        let thumb = Area { x: 984, y: 100, width: 16, height: 50 };
        assert_eq!(zone(995, 300, Some(strip), None, &[thumb]), Zone::Strip);
        assert_eq!(zone(995, 120, Some(strip), None, &[thumb]), Zone::Away);
        assert_eq!(zone(987, 300, Some(strip), None, &[thumb]), Zone::Away);
        // Not in the tab bar above it.
        assert_eq!(zone(995, 20, Some(strip), None, &[]), Zone::Away);
        // The shown drawer covers the thumb and wins over the strip.
        let drawer = Area { x: 600, y: 40, width: 394, height: 760 };
        assert_eq!(zone(990, 120, Some(strip), Some(drawer), &[thumb]), Zone::Drawer);
        assert_eq!(zone(700, 300, Some(strip), Some(drawer), &[]), Zone::Drawer);
        assert_eq!(zone(997, 300, Some(strip), Some(drawer), &[]), Zone::Strip);
        assert_eq!(zone(500, 300, Some(strip), Some(drawer), &[]), Zone::Away);
        // No strip (peek off, or pinned): always away.
        assert_eq!(zone(995, 300, None, None, &[]), Zone::Away);
    }
}
