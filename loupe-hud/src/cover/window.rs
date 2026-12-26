//! The cover windows' settings (ScreenCoverService.swift's `CoverWindow`,
//! `buildWindows`, `dismissWindows` and `concealCursor`): one borderless
//! window per screen, the first screen's the primary one.

use crate::system::screen_cover::WindowLevel;

/// `NSWindow.StyleMask.borderless`.
pub const STYLE_MASK_BORDERLESS: u64 = 0;
/// `NSWindow.CollectionBehavior` bits.
pub const CAN_JOIN_ALL_SPACES: u64 = 1 << 0;
pub const STATIONARY: u64 = 1 << 4;
pub const IGNORES_CYCLE: u64 = 1 << 6;
pub const FULL_SCREEN_AUXILIARY: u64 = 1 << 8;
/// `[.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]`.
pub const COLLECTION_BEHAVIOR: u64 = CAN_JOIN_ALL_SPACES | STATIONARY | FULL_SCREEN_AUXILIARY | IGNORES_CYCLE;
/// `NSWindow.Level.statusBar`'s raw value (`kCGStatusWindowLevel`).
pub const STATUS_BAR_LEVEL: isize = 25;
/// The closing fade ends, then the windows are ordered out this much later.
pub const ORDER_OUT_DELAY: f64 = 0.1;

/// Index 0 (`NSScreen.screens.first`, the screen with the menu bar) is the
/// primary display: it alone shows the agent and status lines and takes
/// the mouse.
pub fn is_primary(index: usize) -> bool {
    index == 0
}

/// `ignoresMouseEvents = !isPrimary`.
pub fn ignores_mouse_events(index: usize) -> bool {
    !is_primary(index)
}

/// The raw window level for `level`, given `CGShieldingWindowLevel()`.
pub fn raw_level(level: WindowLevel, shielding: isize) -> isize {
    match level {
        WindowLevel::Shield => shielding,
        WindowLevel::StatusBar => STATUS_BAR_LEVEL,
    }
}

/// The settings each cover window gets, in Swift's order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverWindowSpec {
    pub style_mask: u64,
    pub level: isize,
    pub collection_behavior: u64,
    pub is_opaque: bool,
    pub has_shadow: bool,
    pub is_restorable: bool,
    pub excluded_from_windows_menu: bool,
    pub ignores_mouse_events: bool,
    /// Borderless windows refuse key status, which
    /// `NSCursor.setHiddenUntilMouseMoves` needs, so `CoverWindow` takes it.
    pub can_become_key: bool,
    /// The alpha the window is ordered in at, before the fade to 1.
    pub initial_alpha: f64,
}

pub fn spec(index: usize, level: WindowLevel, shielding: isize) -> CoverWindowSpec {
    CoverWindowSpec {
        style_mask: STYLE_MASK_BORDERLESS,
        level: raw_level(level, shielding),
        collection_behavior: COLLECTION_BEHAVIOR,
        is_opaque: false,
        has_shadow: false,
        is_restorable: false,
        excluded_from_windows_menu: true,
        ignores_mouse_events: ignores_mouse_events(index),
        can_become_key: true,
        initial_alpha: 0.0,
    }
}

/// The views the cover keeps drawing: those of the windows up now, and
/// those of windows still fading out after an animated dismissal. Swift's
/// `dismissWindows` empties `windows` at once, but each fading window keeps
/// its hosting view until it is ordered out, and SwiftUI keeps redrawing
/// that view as the service changes, so the fade shows what `uncover` set
/// (the unlock hint, not "Authenticating…" or the error it cleared).
#[derive(Debug)]
pub struct ShownViews<V> {
    live: Vec<V>,
    fading: Vec<(u64, Vec<V>)>,
    next_batch: u64,
}

impl<V> Default for ShownViews<V> {
    fn default() -> Self {
        ShownViews { live: Vec::new(), fading: Vec::new(), next_batch: 0 }
    }
}

impl<V> ShownViews<V> {
    /// A window built: its view is drawn from now on.
    pub fn push(&mut self, view: V) {
        self.live.push(view);
    }

    /// `dismissWindows(animated:)`: the live views leave. Animated, with
    /// views to fade, they are kept as a batch, drawn until [`Self::faded`]
    /// gets the batch id returned here; else they go now.
    pub fn dismiss(&mut self, animated: bool) -> Option<u64> {
        let leaving = std::mem::take(&mut self.live);
        if !animated || leaving.is_empty() {
            return None;
        }
        self.next_batch += 1;
        self.fading.push((self.next_batch, leaving));
        Some(self.next_batch)
    }

    /// The batch's windows were ordered out and their content views cleared.
    pub fn faded(&mut self, batch: u64) {
        self.fading.retain(|(b, _)| *b != batch);
    }

    /// The views of the windows up now.
    pub fn live(&self) -> &[V] {
        &self.live
    }

    /// Every view still drawn, live first, then the fading ones.
    pub fn iter(&self) -> impl Iterator<Item = &V> {
        self.live.iter().chain(self.fading.iter().flat_map(|(_, v)| v.iter()))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.live.iter_mut().chain(self.fading.iter_mut().flat_map(|(_, v)| v.iter_mut()))
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.fading.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fading_window_is_still_drawn_until_it_is_ordered_out() {
        let mut views = ShownViews::default();
        views.push(1);
        views.push(2);
        let batch = views.dismiss(true).expect("two views to fade");
        assert!(views.live().is_empty(), "the windows list empties at once, as Swift's");
        assert_eq!(views.iter().copied().collect::<Vec<_>>(), [1, 2], "but both still redraw while they fade");
        // A rebuild while the fade runs: new windows go up beside it.
        views.push(3);
        assert_eq!(views.iter().copied().collect::<Vec<_>>(), [3, 1, 2]);
        views.faded(batch);
        assert_eq!(views.iter().copied().collect::<Vec<_>>(), [3]);
    }

    #[test]
    fn an_unanimated_dismissal_drops_the_views_at_once() {
        let mut views = ShownViews::default();
        views.push(1);
        assert_eq!(views.dismiss(false), None);
        assert!(views.is_empty());
        // Nothing to fade: no batch.
        assert_eq!(views.dismiss(true), None);
    }

    #[test]
    fn each_fade_is_its_own_batch() {
        let mut views = ShownViews::default();
        views.push(1);
        let first = views.dismiss(true).unwrap();
        views.push(2);
        let second = views.dismiss(true).unwrap();
        assert_ne!(first, second);
        views.faded(second);
        assert_eq!(views.iter().copied().collect::<Vec<_>>(), [1]);
        views.faded(first);
        assert!(views.is_empty());
    }

    #[test]
    fn the_first_screen_is_primary_and_alone_takes_the_mouse() {
        assert!(is_primary(0));
        assert!(!is_primary(1));
        assert!(!ignores_mouse_events(0));
        assert!(ignores_mouse_events(2));
    }

    #[test]
    fn the_windows_join_every_space_stay_put_and_skip_the_window_cycle() {
        assert_eq!(COLLECTION_BEHAVIOR, 0b1_0101_0001);
        assert_eq!(COLLECTION_BEHAVIOR, 0x151);
    }

    #[test]
    fn the_shield_level_is_the_systems_and_the_dialog_level_is_the_status_bar() {
        assert_eq!(raw_level(WindowLevel::Shield, 2_147_483_628), 2_147_483_628);
        assert_eq!(raw_level(WindowLevel::StatusBar, 2_147_483_628), 25);
    }

    #[test]
    fn each_window_is_borderless_clear_shadowless_unrestorable_and_starts_transparent() {
        let s = spec(1, WindowLevel::Shield, 1000);
        assert_eq!(s.style_mask, 0);
        assert_eq!(s.level, 1000);
        assert!(!s.is_opaque && !s.has_shadow && !s.is_restorable);
        assert!(s.excluded_from_windows_menu && s.can_become_key);
        assert!(s.ignores_mouse_events);
        assert_eq!(s.initial_alpha, 0.0);
        assert!(!spec(0, WindowLevel::StatusBar, 1000).ignores_mouse_events);
    }
}
