//! Magnet's keyboard snapping, bound only while Magnet is not running.
//! Ported from LoupeLauncher/Snapper.swift.
//!
//! Every chord Ben uses is Magnet's, and Magnet stays in charge until he
//! quits it at the cutover. When Magnet quits the chords are bound; when it
//! launches they are released, so the two never fight for a key.
//!
//! Accessibility is never asked for at launch. A snap chord pressed without
//! the grant opens the system's prompt once, and that cannot happen while
//! Magnet runs, since the chords are not bound then.
//!
//! The decisions are here and tested. What they read and do sits behind
//! [`SnapSystem`]; its real implementation is macOS interface code and is
//! deferred to the Launcher's shell: NSWorkspace's didLaunch and
//! didTerminate notifications calling [`Snapper::apps_changed`],
//! `NSRunningApplication.runningApplications(withBundleIdentifier:)` for
//! Magnet, `AXIsProcessTrusted` and `AXIsProcessTrustedWithOptions` with
//! the prompt, the frontmost app's focused window (window_mover), and
//! `NSScreen.screens`. The os.Logger lines (category Snap) are returned as
//! [`SnapOutcome`] and [`Snapper::apps_changed`]'s answer rather than logged.

use super::hotkeys::{CarbonHotKeys, HotKeyCenter, OsStatus};
use super::snap_layout::{self, Chord, Rect, Screen};
use super::window_mover::{self, Window};
use super::Action;

/// Magnet's bundle id.
pub const MAGNET: &str = "com.crowdcafe.windowmagnet";

pub trait SnapSystem {
    /// Some app with Magnet's bundle id is running.
    fn magnet_running(&self) -> bool;
    /// `AXIsProcessTrusted()`.
    fn accessibility_trusted(&self) -> bool;
    /// `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])`.
    fn prompt_for_accessibility(&mut self);
    /// The focused window of the frontmost app, None when there is no
    /// frontmost app or it has no focused window.
    fn focused_window(&mut self) -> Option<Box<dyn Window>>;
    /// `NSScreen.screens`, the primary first.
    fn screens(&self) -> Vec<Screen>;
}

/// What a change in the running apps did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Magnet is not running: these chords were bound (count logged), and
    /// these were refused with Carbon's status.
    Bound { bound: usize, refused: Vec<(Chord, OsStatus)> },
    /// Magnet is running: the chords were released.
    Released,
    Unchanged,
}

/// What a snap chord did.
#[derive(Clone, Debug, PartialEq)]
pub enum SnapOutcome {
    /// No Accessibility grant; `prompted` when this press opened the prompt.
    NoGrant { prompted: bool },
    /// No frontmost app, focused window, or readable frame.
    NoWindow,
    /// The list for the window's screen binds nothing to the chord.
    Unbound,
    Moved(Rect),
    /// "the window did not take <target>".
    Refused(Rect),
}

#[derive(Debug, Default)]
pub struct Snapper {
    bound: Vec<u32>,
    prompted: bool,
}

impl Snapper {
    /// Swift's init: the first look at the running apps.
    pub fn start<C: CarbonHotKeys>(hot_keys: &mut HotKeyCenter<Action, C>, system: &dyn SnapSystem) -> (Self, Binding) {
        let mut s = Self::default();
        let b = s.apps_changed(hot_keys, system);
        (s, b)
    }

    pub fn bound(&self) -> &[u32] {
        &self.bound
    }

    /// Binds when Magnet is gone and nothing is bound; releases when Magnet
    /// is there and something is bound. When every chord was refused,
    /// nothing is bound, so the next change tries again (as in Swift).
    pub fn apps_changed<C: CarbonHotKeys>(&mut self, hot_keys: &mut HotKeyCenter<Action, C>, system: &dyn SnapSystem) -> Binding {
        let want = !system.magnet_running();
        if want && self.bound.is_empty() {
            let mut refused = Vec::new();
            for chord in snap_layout::chords() {
                match hot_keys.register(chord.key_code, chord.modifiers, Action::Snap(chord)) {
                    Ok(id) => self.bound.push(id),
                    Err(status) => refused.push((chord, status)),
                }
            }
            Binding::Bound { bound: self.bound.len(), refused }
        } else if !want && !self.bound.is_empty() {
            for id in self.bound.drain(..) {
                hot_keys.unregister(id);
            }
            Binding::Released
        } else {
            Binding::Unchanged
        }
    }

    pub fn snap(&mut self, chord: Chord, system: &mut dyn SnapSystem) -> SnapOutcome {
        if !system.accessibility_trusted() {
            let prompted = !self.prompted;
            if prompted {
                self.prompted = true;
                system.prompt_for_accessibility();
            }
            return SnapOutcome::NoGrant { prompted };
        }
        let Some(mut window) = system.focused_window() else { return SnapOutcome::NoWindow };
        let Some(now) = window.frame() else { return SnapOutcome::NoWindow };
        let Some(target) = snap_layout::target(chord, &now, &system.screens()) else { return SnapOutcome::Unbound };
        if window_mover::apply(&target, window.as_mut()) {
            SnapOutcome::Moved(target)
        } else {
            SnapOutcome::Refused(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::hotkeys::{HotKeyId, NO_ERR};
    use super::super::window_mover::FrameSettable;
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Carbon(Rc<RefCell<Vec<u32>>>);
    impl CarbonHotKeys for Carbon {
        type Ref = u32;
        fn install_handler(&mut self) -> OsStatus {
            NO_ERR
        }
        fn remove_handler(&mut self) {}
        fn register(&mut self, key_code: u32, _: u32, id: HotKeyId) -> Result<u32, OsStatus> {
            // Command-Up is held by another app.
            if key_code == snap_layout::UP {
                return Err(-9878);
            }
            self.0.borrow_mut().push(id.id);
            Ok(id.id)
        }
        fn unregister(&mut self, r: u32) {
            self.0.borrow_mut().retain(|&i| i != r);
        }
    }

    #[derive(Default)]
    struct Log {
        calls: Vec<String>,
    }
    struct FakeWindow(Rect, Rc<RefCell<Log>>);
    impl FrameSettable for FakeWindow {
        fn set_size(&mut self, w: f64, h: f64) -> bool {
            self.1.borrow_mut().calls.push(format!("size {w}x{h}"));
            true
        }
        fn set_position(&mut self, x: f64, y: f64) -> bool {
            self.1.borrow_mut().calls.push(format!("position {x},{y}"));
            true
        }
    }
    impl Window for FakeWindow {
        fn frame(&self) -> Option<Rect> {
            Some(self.0)
        }
    }

    struct System {
        magnet: bool,
        trusted: bool,
        prompts: u32,
        window: Option<Rect>,
        log: Rc<RefCell<Log>>,
    }
    impl SnapSystem for System {
        fn magnet_running(&self) -> bool {
            self.magnet
        }
        fn accessibility_trusted(&self) -> bool {
            self.trusted
        }
        fn prompt_for_accessibility(&mut self) {
            self.prompts += 1;
        }
        fn focused_window(&mut self) -> Option<Box<dyn Window>> {
            self.window.map(|r| Box::new(FakeWindow(r, self.log.clone())) as Box<dyn Window>)
        }
        fn screens(&self) -> Vec<Screen> {
            vec![Screen { frame: Rect::new(0.0, 0.0, 1470.0, 956.0), visible: Rect::new(0.0, 0.0, 1470.0, 923.0) }]
        }
    }
    fn system(magnet: bool) -> System {
        System { magnet, trusted: true, prompts: 0, window: None, log: Default::default() }
    }

    #[test]
    fn the_chords_are_bound_only_while_magnet_is_not_running() {
        let carbon = Carbon::default();
        let mut center = HotKeyCenter::new(carbon.clone());
        let mut sys = system(true);
        let (mut s, first) = Snapper::start(&mut center, &sys);
        assert_eq!(first, Binding::Unchanged);
        assert!(carbon.0.borrow().is_empty());
        sys.magnet = false;
        let up = Chord { key_code: snap_layout::UP, modifiers: snap_layout::CMD };
        assert_eq!(s.apps_changed(&mut center, &sys), Binding::Bound { bound: 7, refused: vec![(up, -9878)] });
        assert_eq!(carbon.0.borrow().len(), 7);
        assert_eq!(s.apps_changed(&mut center, &sys), Binding::Unchanged, "bound once");
        let id = s.bound()[0];
        assert_eq!(center.fire(id), Some(Action::Snap(snap_layout::chords()[0])));
        sys.magnet = true;
        assert_eq!(s.apps_changed(&mut center, &sys), Binding::Released);
        assert!(carbon.0.borrow().is_empty());
        assert_eq!(center.fire(id), None);
    }

    #[test]
    fn without_the_grant_a_snap_prompts_once_and_moves_nothing() {
        let mut sys = system(false);
        sys.trusted = false;
        sys.window = Some(Rect::new(10.0, 50.0, 300.0, 300.0));
        let mut s = Snapper::default();
        let chord = Chord { key_code: snap_layout::RIGHT, modifiers: snap_layout::CMD };
        assert_eq!(s.snap(chord, &mut sys), SnapOutcome::NoGrant { prompted: true });
        assert_eq!(s.snap(chord, &mut sys), SnapOutcome::NoGrant { prompted: false });
        assert_eq!(sys.prompts, 1);
        assert!(sys.log.borrow().calls.is_empty());
    }

    #[test]
    fn a_granted_snap_moves_the_focused_window_to_its_target() {
        let mut sys = system(false);
        let mut s = Snapper::default();
        let chord = Chord { key_code: snap_layout::RIGHT, modifiers: snap_layout::CMD };
        assert_eq!(s.snap(chord, &mut sys), SnapOutcome::NoWindow);
        sys.window = Some(Rect::new(10.0, 50.0, 300.0, 300.0));
        assert_eq!(s.snap(chord, &mut sys), SnapOutcome::Moved(Rect::new(980.0, 33.0, 490.0, 923.0)));
        assert_eq!(sys.log.borrow().calls, ["size 490x923", "position 980,33", "size 490x923"]);
        let unbound = Chord { key_code: snap_layout::DOWN, modifiers: snap_layout::CONTROL };
        assert_eq!(s.snap(unbound, &mut sys), SnapOutcome::Unbound);
    }
}
