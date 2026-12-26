//! The launcher's global chords, through Carbon's `RegisterEventHotKey`.
//! Ported from LoupeLauncher/HotKeyCenter.swift.
//!
//! Carbon's hot keys need no permission, consume the chord, and arrive on
//! the main run loop with no event tap in the way of other keystrokes. One
//! application event handler serves every chord and finds the action by the
//! hot key's id; a press with another signature, or an id with no action,
//! is passed on (`eventNotHandledErr`).
//!
//! The bookkeeping (ids, actions, refs, the dispatch decision and the
//! teardown order) is here and tested. Carbon itself sits behind
//! [`CarbonHotKeys`]: its real implementation (`InstallEventHandler` on
//! `GetApplicationEventTarget()` with a C callback given the center as
//! unretained user data, `GetEventParameter` for the `EventHotKeyID`,
//! `RegisterEventHotKey`, `UnregisterEventHotKey`, `RemoveEventHandler`) is
//! macOS interface code and is deferred to the Launcher's shell. That shell
//! must keep the Swift rule the handler depends on: the center outlives its
//! handler, so dropping it removes the handler and releases every chord.
//!
//! One change of form: Swift's `fire` runs the action itself; here the
//! action is a value the caller runs, as in the HUD's hotkeys port.

/// Carbon's `OSStatus`.
pub type OsStatus = i32;
pub const NO_ERR: OsStatus = 0;
/// `eventNotHandledErr`.
pub const EVENT_NOT_HANDLED_ERR: OsStatus = -9874;
/// `eventHotKeyExistsErr`: another app holds the chord.
pub const EVENT_HOT_KEY_EXISTS_ERR: OsStatus = -9878;

/// 'TPLN'.
pub const SIGNATURE: u32 = 0x5450_4C4E;

/// `EventHotKeyID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotKeyId {
    pub signature: u32,
    pub id: u32,
}

/// Carbon's hot key calls, on the application event target.
pub trait CarbonHotKeys {
    /// What `RegisterEventHotKey` hands back (`EventHotKeyRef`).
    type Ref;
    /// `InstallEventHandler` for kEventClassKeyboard / kEventHotKeyPressed.
    fn install_handler(&mut self) -> OsStatus;
    /// `RemoveEventHandler`, for an installed handler.
    fn remove_handler(&mut self);
    /// `RegisterEventHotKey(keyCode, modifiers, id, target, 0, &ref)`.
    fn register(&mut self, key_code: u32, modifiers: u32, id: HotKeyId) -> Result<Self::Ref, OsStatus>;
    /// `UnregisterEventHotKey`.
    fn unregister(&mut self, r: Self::Ref);
}

pub struct HotKeyCenter<A: Clone, C: CarbonHotKeys> {
    carbon: C,
    actions: std::collections::HashMap<u32, A>,
    refs: std::collections::HashMap<u32, C::Ref>,
    next_id: u32,
    handler_installed: bool,
    install_status: OsStatus,
}

impl<A: Clone, C: CarbonHotKeys> HotKeyCenter<A, C> {
    pub fn new(mut carbon: C) -> Self {
        let install_status = carbon.install_handler();
        Self {
            carbon,
            actions: Default::default(),
            refs: Default::default(),
            next_id: 1,
            handler_installed: install_status == NO_ERR,
            install_status,
        }
    }

    /// `NO_ERR` once the handler is installed.
    pub fn install_status(&self) -> OsStatus {
        self.install_status
    }

    /// What the handler answers a hot key press with: the event's
    /// `EventHotKeyID`, or None when `GetEventParameter` could not read it.
    /// `Ok` is `noErr` with the action to run.
    pub fn handle(&self, pressed: Option<HotKeyId>) -> Result<A, OsStatus> {
        match pressed {
            Some(id) if id.signature == SIGNATURE => self.fire(id.id).ok_or(EVENT_NOT_HANDLED_ERR),
            _ => Err(EVENT_NOT_HANDLED_ERR),
        }
    }

    /// Adds `action` under a new id, without binding a chord to it yet.
    pub fn add(&mut self, action: A) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.actions.insert(id, action);
        id
    }

    /// Binds `key_code` with Carbon `modifiers` to `action`: the id, or the
    /// status Carbon refused it with (`EVENT_HOT_KEY_EXISTS_ERR` when
    /// another app holds the chord). A refused id keeps no action; the id is
    /// not reused.
    pub fn register(&mut self, key_code: u32, modifiers: u32, action: A) -> Result<u32, OsStatus> {
        let id = self.add(action);
        match self.carbon.register(key_code, modifiers, HotKeyId { signature: SIGNATURE, id }) {
            Ok(r) => {
                self.refs.insert(id, r);
                Ok(id)
            }
            Err(status) => {
                self.actions.remove(&id);
                Err(status)
            }
        }
    }

    pub fn unregister(&mut self, id: u32) {
        if let Some(r) = self.refs.remove(&id) {
            self.carbon.unregister(r);
        }
        self.actions.remove(&id);
    }

    /// The action for `id`; None if there is none.
    pub fn fire(&self, id: u32) -> Option<A> {
        self.actions.get(&id).cloned()
    }
}

impl<A: Clone, C: CarbonHotKeys> Drop for HotKeyCenter<A, C> {
    /// Swift's deinit: every chord released, then the handler removed.
    fn drop(&mut self) {
        for (_, r) in self.refs.drain() {
            self.carbon.unregister(r);
        }
        if self.handler_installed {
            self.carbon.remove_handler();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// The application event target as these tests see it: whether a
    /// handler is installed, and which chords are held (by id).
    #[derive(Default)]
    struct Target {
        handler: bool,
        held: Vec<(u32, u32, HotKeyId)>,
        refuse: Option<OsStatus>,
    }
    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<Target>>);
    impl CarbonHotKeys for Fake {
        type Ref = u32;
        fn install_handler(&mut self) -> OsStatus {
            self.0.borrow_mut().handler = true;
            NO_ERR
        }
        fn remove_handler(&mut self) {
            self.0.borrow_mut().handler = false;
        }
        fn register(&mut self, key_code: u32, modifiers: u32, id: HotKeyId) -> Result<u32, OsStatus> {
            let mut t = self.0.borrow_mut();
            if let Some(s) = t.refuse {
                return Err(s);
            }
            t.held.push((key_code, modifiers, id));
            Ok(id.id)
        }
        fn unregister(&mut self, r: u32) {
            self.0.borrow_mut().held.retain(|(_, _, id)| id.id != r);
        }
    }

    /// A press sent to the application target, as the Swift tests send a
    /// hand-made kEventHotKeyPressed: with no handler installed, nothing
    /// handles it. A handler still installed when its center is gone would,
    /// in Swift, read freed memory through its unretained user data; here
    /// that press panics, so a test that presses after the center is gone
    /// fails if the handler was left behind.
    fn press<C: CarbonHotKeys>(
        target: &Fake,
        center: Option<&HotKeyCenter<&'static str, C>>,
        id: u32,
        signature: u32,
        fired: &mut Vec<&'static str>,
    ) -> OsStatus {
        if !target.0.borrow().handler {
            return EVENT_NOT_HANDLED_ERR;
        }
        let center = center.expect("a handler outlived its center: Swift would read freed user data");
        match center.handle(Some(HotKeyId { signature, id })) {
            Ok(a) => {
                fired.push(a);
                NO_ERR
            }
            Err(s) => s,
        }
    }

    #[test]
    fn a_press_reaches_its_action() {
        let target = Fake::default();
        let mut center = HotKeyCenter::new(target.clone());
        assert_eq!(center.install_status(), NO_ERR);
        let mut fired = Vec::new();
        let a = center.add("a");
        let b = center.add("b");
        assert_eq!(press(&target, Some(&center), b, SIGNATURE, &mut fired), NO_ERR);
        assert_eq!(press(&target, Some(&center), a, SIGNATURE, &mut fired), NO_ERR);
        assert_eq!(fired, ["b", "a"]);
    }

    #[test]
    fn other_signatures_and_unknown_ids_pass_through() {
        let target = Fake::default();
        let mut center = HotKeyCenter::new(target.clone());
        let mut fired = Vec::new();
        let a = center.add("a");
        assert_ne!(press(&target, Some(&center), a, 0x4F54_4852, &mut fired), NO_ERR);
        assert_ne!(press(&target, Some(&center), a + 100, SIGNATURE, &mut fired), NO_ERR);
        center.unregister(a);
        assert_ne!(press(&target, Some(&center), a, SIGNATURE, &mut fired), NO_ERR);
        assert!(fired.is_empty());
        // An event whose hot key id cannot be read is not handled either.
        assert_eq!(center.handle(None), Err(EVENT_NOT_HANDLED_ERR));
    }

    #[test]
    fn a_gone_center_leaves_no_handler() {
        let target = Fake::default();
        let mut fired = Vec::new();
        let mut center = HotKeyCenter::new(target.clone());
        let a = center.add("a");
        center.register(1, 2, "chord").unwrap();
        assert_eq!(press(&target, Some(&center), a, SIGNATURE, &mut fired), NO_ERR);
        assert_eq!(fired, ["a"]);
        fired.clear();
        drop(center);
        assert!(!target.0.borrow().handler, "the handler is removed");
        assert!(target.0.borrow().held.is_empty(), "every chord is released");
        assert_ne!(press::<Fake>(&target, None, a, SIGNATURE, &mut fired), NO_ERR);
        assert!(fired.is_empty());
    }

    #[test]
    fn a_chord_registers_and_releases() {
        // The Swift test binds Control-Option-Shift-Command-F19 (kVK_F19 is
        // 80) through Carbon itself; here the same call reaches the fake,
        // which accepts it. Whether Carbon really accepts the chord is a
        // property of the deferred Carbon implementation and is tested only
        // once that exists, on macOS; a refusal's handling is pinned below.
        let target = Fake::default();
        let mut center = HotKeyCenter::new(target.clone());
        let mods = 0x0100 | 0x0200 | 0x0800 | 0x1000;
        let id = center.register(80, mods, "f19").expect("registered");
        assert_eq!(target.0.borrow().held, [(80, mods, HotKeyId { signature: SIGNATURE, id })]);
        assert_eq!(center.fire(id), Some("f19"));
        center.unregister(id);
        assert!(target.0.borrow().held.is_empty());
        assert_eq!(center.fire(id), None);
    }

    #[test]
    fn a_press_after_a_center_that_left_its_handler_is_caught() {
        // The guard the test above relies on: were the handler left
        // installed, the press after the center is gone would not pass.
        let target = Fake::default();
        target.0.borrow_mut().handler = true;
        let mut fired = Vec::new();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            press::<Fake>(&target, None, 1, SIGNATURE, &mut fired)
        }));
        assert!(caught.is_err());
    }

    #[test]
    fn a_failed_handler_install_is_reported_and_not_removed() {
        // Swift keeps InstallEventHandler's status in `installStatus` and
        // removes a handler on deinit only if one was installed.
        struct Failing(Rc<RefCell<u32>>);
        impl CarbonHotKeys for Failing {
            type Ref = u32;
            fn install_handler(&mut self) -> OsStatus {
                -50 // paramErr
            }
            fn remove_handler(&mut self) {
                *self.0.borrow_mut() += 1;
            }
            fn register(&mut self, _: u32, _: u32, id: HotKeyId) -> Result<u32, OsStatus> {
                Ok(id.id)
            }
            fn unregister(&mut self, _: u32) {}
        }
        let removed = Rc::new(RefCell::new(0));
        let center: HotKeyCenter<&str, _> = HotKeyCenter::new(Failing(removed.clone()));
        assert_eq!(center.install_status(), -50);
        drop(center);
        assert_eq!(*removed.borrow(), 0);
    }

    #[test]
    fn a_refused_chord_keeps_no_action_and_reports_carbons_status() {
        let target = Fake::default();
        target.0.borrow_mut().refuse = Some(EVENT_HOT_KEY_EXISTS_ERR);
        let mut center = HotKeyCenter::new(target.clone());
        assert_eq!(center.register(49, 0x0100, "space"), Err(EVENT_HOT_KEY_EXISTS_ERR));
        assert_eq!(center.fire(1), None);
        // The refused id is not handed out again.
        assert_eq!(center.add("next"), 2);
    }
}
