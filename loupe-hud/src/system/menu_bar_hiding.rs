//! "Hide Other Menu Bar Items" (Ben, 2026-11-08): the toggle's state
//! machine. Ported from LoupeHUD/Services/MenuBarHiding.swift.
//!
//! On macOS 27 one system process, MenuBarAgent, draws every status item.
//! What works for an unsandboxed app is the allow-list behind exam
//! "assessment mode", in the private MenuBarClientCore framework: while an
//! `MBAssessmentModeAssertion` is held, only the listed apps' items and the
//! listed system items show; invalidating it, or the holder dying, brings
//! them all back. The assertion gives no word when it stops working, and
//! what ends it from outside is MenuBarAgent ending, so while it is held the
//! toggle checks every 5 seconds that the MenuBarAgent that granted it is
//! still the one running, and asks the new one when it is not.
//!
//! What is here: [`MenuBarHiding`], the state machine, over three small
//! traits ([`MenuBarRestricting`], [`MenuBarRestriction`] and
//! [`MenuBarClock`]); the race between macOS's answer and the 3 second
//! timeout ([`AnswerOnce`]); and on macOS the enforcer lookup by process name
//! through libproc ([`menu_bar_agent_pid`]).
//!
//! Deferred: the real `AssessmentModeRestrictor`, which `dlopen`s
//! `/System/Library/PrivateFrameworks/MenuBarClientCore.framework/MenuBarClientCore`
//! (`RTLD_NOW | RTLD_LOCAL`), resolves `MBAssessmentModeConfiguration`
//! (`initWithAllowedSystemItems:allowedBundleIdentifiers:`, an NSArray of
//! NSNumber and an NSArray of NSString) and `MBAssessmentModeAssertion`
//! (`init`, `activateWithConfiguration:completionHandler:` with an escaping
//! `(NSError?)` block, `invalidate`) and calls them through objc2 and block2.
//! It is private Objective-C interface code with no Linux route. The real
//! timers (a one-shot and a repeating `Timer` on the main run loop, common
//! modes) are the app shell's run loop; see [`MenuBarClock`].
//!
//! Swift answers a request through a completion closure that holds `self`
//! weakly and runs on the main queue. Here the restrictor is handed a
//! [`Ticket`] and the driver calls [`MenuBarHiding::answered`] with it on
//! the main thread. A grant that arrives after the `MenuBarHiding` itself is
//! gone (Swift's `guard let self` failing) is the driver's to drop; dropping
//! the restriction must invalidate it, as Swift's `Handle.deinit` does.

use crate::vault::access::Defaults;
use std::sync::Mutex;

/// The setting's UserDefaults key (Bool; absent means on).
pub const DEFAULTS_KEY: &str = "hideOtherMenuBarItems";
/// MenuBarAgent's own items (clock, Wi-Fi, battery, Control Center...).
/// Numbers a Mac does not have are ignored; Hidden Bar checked 0..<64 on 27.0.
pub fn system_items() -> Vec<i64> {
    (0..64).collect()
}
/// Other apps whose items stay: Tot.
pub const OTHER_APPS: [&str; 1] = ["com.iconfactory.Tot"];
/// LoupeHUD's bundle id when `Bundle.main.bundleIdentifier` is nil.
pub const DEFAULT_OWN_BUNDLE_IDENTIFIER: &str = "com.bbdaniels.loupe.hud";
/// How long a reveal lasts, in seconds.
pub const REVEAL_FOR: f64 = 10.0;
/// How often a held allow-list is checked, in seconds, and the timer's
/// tolerance.
pub const CHECK_EVERY: f64 = 5.0;
pub const CHECK_TOLERANCE: f64 = 1.0;

/// A held allow-list; hiding lasts until `invalidate()` or until this
/// process exits.
pub trait MenuBarRestriction {
    fn invalidate(&mut self);
}

/// Which request an answer is for: the generation it was asked under.
pub type Ticket = u64;

/// What macOS answered: the held allow-list, or the error's
/// `localizedDescription`.
pub type Answer = Result<Box<dyn MenuBarRestriction>, String>;

pub trait MenuBarRestricting {
    fn is_available(&self) -> bool;
    /// Asks to show only these system items and apps. The answer comes later
    /// through [`MenuBarHiding::answered`] with `ticket`, on the main thread.
    fn activate(&mut self, allowed_system_items: &[i64], allowed_bundle_identifiers: &[String], ticket: Ticket);
    /// The process that keeps the allow-list (MenuBarAgent's pid), or None
    /// if none runs.
    fn enforcer(&self) -> Option<i32>;
}

/// A pending call to come back later; `cancel()` stops it.
pub trait MenuBarTimer {
    fn cancel(&mut self);
}

/// What a timer wakes the state machine for; the driver calls
/// [`MenuBarHiding::wake`] with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuBarWake {
    /// The reveal is over: hide again.
    RevealOver,
    /// The 5 second check of a held allow-list.
    Verify,
}

/// Swift has two clocks: the injected one-shot `schedule` (the tests' fake
/// timers) for the reveal, and a repeating `Timer` it makes itself for the
/// check, which the tests never see. Both are here, kept apart.
pub trait MenuBarClock {
    /// A one-shot timer `after` seconds from now.
    fn schedule(&mut self, after: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer>;
    /// A repeating timer every `every` seconds, with `tolerance`.
    fn repeating(&mut self, every: f64, tolerance: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer>;
}

/// The toggle: what it asks of macOS, what it holds, and what it remembers.
///
/// Bartender style (Ben, 2026-11-08): hiding is on unless Ben turns it off,
/// and the allow-list is LoupeHUD's own items (the gem and the chevron), Tot
/// and the system items. The chevron or Ctrl+Opt+Cmd+B reveals everything
/// for [`REVEAL_FOR`] seconds, or until pressed again, by releasing the
/// allow-list; then it is asked for again.
pub struct MenuBarHiding {
    restrictor: Box<dyn MenuBarRestricting>,
    defaults: Box<dyn Defaults>,
    own_bundle_identifier: String,
    clock: Box<dyn MenuBarClock>,

    held: Option<Box<dyn MenuBarRestriction>>,
    /// The enforcer that granted `held`; another one means the grant is gone.
    held_by: Option<i32>,
    watch: Option<Box<dyn MenuBarTimer>>,
    /// Bumped by every request; a grant for an older one is invalidated on
    /// arrival.
    generation: u64,
    /// A request macOS has not answered yet.
    asking: bool,
    reveal_timer: Option<Box<dyn MenuBarTimer>>,
    is_revealed: bool,
    last_error: Option<String>,
    /// Called whenever hidden, revealed or off changes, for the chevron.
    pub on_change: Option<Box<dyn FnMut()>>,
}

impl MenuBarHiding {
    pub fn new(
        restrictor: Box<dyn MenuBarRestricting>,
        defaults: Box<dyn Defaults>,
        own_bundle_identifier: &str,
        clock: Box<dyn MenuBarClock>,
    ) -> Self {
        Self {
            restrictor,
            defaults,
            own_bundle_identifier: own_bundle_identifier.to_string(),
            clock,
            held: None,
            held_by: None,
            watch: None,
            generation: 0,
            asking: false,
            reveal_timer: None,
            is_revealed: false,
            last_error: None,
            on_change: None,
        }
    }

    pub fn is_available(&self) -> bool {
        self.restrictor.is_available()
    }
    /// Hiding now: macOS granted the allow-list and it is held.
    pub fn is_on(&self) -> bool {
        self.held.is_some()
    }
    /// Everything shows for a while, and hides again after.
    pub fn is_revealed(&self) -> bool {
        self.is_revealed
    }
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }
    /// The setting a launch restores: on unless Ben turned it off.
    pub fn is_remembered(&self) -> bool {
        is_remembered(self.defaults.as_ref())
    }

    /// The menu item: on asks macOS for the allow-list, off releases it.
    pub fn toggle(&mut self) {
        if self.is_on() || self.is_revealed || self.asking {
            self.turn_off();
        } else {
            self.turn_on();
        }
    }

    /// The chevron and the shortcut: reveal everything, or hide it again.
    /// Nothing happens while hiding is off.
    pub fn toggle_reveal(&mut self) {
        if self.is_revealed {
            self.hide_again();
        } else if self.is_on() {
            self.generation += 1;
            self.drop_hold();
            self.is_revealed = true;
            self.reveal_timer = Some(self.clock.schedule(REVEAL_FOR, MenuBarWake::RevealOver));
            self.changed();
        }
    }

    /// At launch: hide, unless Ben turned it off.
    pub fn restore(&mut self) {
        if self.is_remembered() && !self.is_on() && !self.asking {
            self.turn_on();
        }
    }

    /// At quit: release, keep the setting for the next launch.
    pub fn release(&mut self) {
        self.generation += 1;
        self.asking = false;
        self.end_reveal();
        self.drop_hold();
        self.changed();
    }

    /// While held: if the MenuBarAgent that granted it has ended, the bar
    /// shows everything again, so let the checkmark say so and ask again.
    pub fn verify(&mut self) {
        if self.held.is_none() || self.restrictor.enforcer() == self.held_by {
            return;
        }
        eprintln!("MenuBarHiding: MenuBarAgent restarted, so its allow-list is gone; asking again");
        self.drop_hold();
        self.changed();
        if self.is_remembered() {
            self.turn_on();
        }
    }

    /// A timer fired.
    pub fn wake(&mut self, wake: MenuBarWake) {
        match wake {
            MenuBarWake::RevealOver => self.hide_again(),
            MenuBarWake::Verify => self.verify(),
        }
    }

    /// macOS answered the request asked under `ticket`.
    pub fn answered(&mut self, ticket: Ticket, answer: Answer) {
        if ticket != self.generation {
            if let Ok(mut stale) = answer {
                stale.invalidate();
            }
            return;
        }
        self.asking = false;
        match answer {
            Ok(restriction) => {
                if let Some(old) = self.held.as_mut() {
                    old.invalidate();
                }
                self.held = Some(restriction);
                self.held_by = self.restrictor.enforcer();
                self.last_error = None;
                if self.watch.is_none() {
                    self.watch = Some(self.clock.repeating(CHECK_EVERY, CHECK_TOLERANCE, MenuBarWake::Verify));
                }
            }
            Err(error) => {
                // Fail open: the bar stays as it was and the checkmark agrees.
                // The setting stays, so the menu item or the next launch asks
                // again.
                eprintln!("MenuBarHiding: macOS refused the allow-list: {error}");
                self.last_error = Some(error);
            }
        }
        self.changed();
    }

    fn changed(&mut self) {
        if let Some(f) = self.on_change.as_mut() {
            f();
        }
    }

    fn hide_again(&mut self) {
        if !self.is_revealed {
            return;
        }
        self.end_reveal();
        self.changed();
        if self.is_remembered() {
            self.turn_on();
        }
    }

    fn end_reveal(&mut self) {
        if let Some(mut t) = self.reveal_timer.take() {
            t.cancel();
        }
        self.is_revealed = false;
    }

    fn drop_hold(&mut self) {
        if let Some(mut w) = self.watch.take() {
            w.cancel();
        }
        if let Some(mut h) = self.held.take() {
            h.invalidate();
        }
        self.held_by = None;
    }

    fn turn_on(&mut self) {
        if !self.restrictor.is_available() {
            return;
        }
        self.defaults.set_bool(DEFAULTS_KEY, true);
        self.generation += 1;
        self.asking = true;
        let mut bundles = vec![self.own_bundle_identifier.clone()];
        bundles.extend(OTHER_APPS.iter().map(|s| s.to_string()));
        self.restrictor.activate(&system_items(), &bundles, self.generation);
    }

    fn turn_off(&mut self) {
        self.defaults.set_bool(DEFAULTS_KEY, false);
        self.release();
    }
}

/// `defaults.object(forKey:) as? Bool ?? true`.
pub fn is_remembered(defaults: &dyn Defaults) -> bool {
    defaults.bool_object(DEFAULTS_KEY).unwrap_or(true)
}

// MARK: - The real restrictor's pieces that need no Objective-C

/// The error domain of the restrictor's own failures.
pub const ERROR_DOMAIN: &str = "MenuBarHiding";
pub const UNAVAILABLE: &str = "MenuBarClientCore is not available on this macOS";
pub const NO_CONFIGURATION: &str = "Could not make the allow-list configuration";
pub const NO_ANSWER: &str = "macOS did not answer within 3 seconds";
/// macOS answers in 100 to 150 ms; one that never answers within this many
/// seconds is treated as a refusal.
pub const ANSWER_TIMEOUT: f64 = 3.0;

/// What the restrictor does when the race between macOS's answer and the
/// timeout is decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RaceOutcome {
    /// macOS granted it: hand back the held assertion.
    Granted,
    /// Invalidate the assertion, then report this failure.
    InvalidateAndFail(String),
}

/// The first of the answer and the timeout wins; the other is ignored. The
/// answer comes on a framework thread and the timeout on the main queue, so
/// the claim is under a lock, as Swift's `Once` is.
#[derive(Default)]
pub struct AnswerOnce {
    claimed: Mutex<bool>,
}

impl AnswerOnce {
    pub fn claim(&self) -> bool {
        let mut c = self.claimed.lock().unwrap_or_else(|e| e.into_inner());
        if *c {
            return false;
        }
        *c = true;
        true
    }

    /// macOS's completion handler ran with `error` (its
    /// `localizedDescription`, or None for a grant). None when the timeout
    /// already won.
    pub fn answered(&self, error: Option<String>) -> Option<RaceOutcome> {
        if !self.claim() {
            return None;
        }
        Some(match error {
            Some(e) => RaceOutcome::InvalidateAndFail(e),
            None => RaceOutcome::Granted,
        })
    }

    /// The 3 second timeout fired. None when the answer already won. (Swift
    /// calls the completion directly here, not through its `finish`, which
    /// hops to the main queue; the timeout already runs there.)
    pub fn timed_out(&self) -> Option<RaceOutcome> {
        self.claim().then(|| RaceOutcome::InvalidateAndFail(NO_ANSWER.to_string()))
    }
}

/// MenuBarAgent's pid, by process name: `proc_listallpids` into 4096 slots,
/// then `proc_name` of each positive pid into a 64-byte buffer, the first
/// named exactly "MenuBarAgent". libproc, so no AppKit.
#[cfg(target_os = "macos")]
pub fn menu_bar_agent_pid() -> Option<i32> {
    let mut pids = vec![0 as libc::c_int; 4096];
    let bytes = (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    let n = n.max(0) as usize;
    let mut name = [0u8; 64];
    for &pid in pids.iter().take(n) {
        if pid <= 0 {
            continue;
        }
        let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        if len > 0 {
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            if &name[..end] == b"MenuBarAgent" {
                return Some(pid);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::access::MemoryDefaults;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    // The fake restrictor: records each activation and answers when the test
    // says so.

    struct Handle(Rc<Cell<u32>>);
    impl MenuBarRestriction for Handle {
        fn invalidate(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    struct FakeState {
        is_available: bool,
        calls: Vec<(Vec<i64>, Vec<String>)>,
        pending: Vec<Ticket>,
        agent: Option<i32>,
    }

    #[derive(Clone)]
    struct Fake(Rc<RefCell<FakeState>>);

    impl Fake {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(FakeState { is_available: true, calls: vec![], pending: vec![], agent: Some(648) })))
        }
        fn calls(&self) -> usize {
            self.0.borrow().calls.len()
        }
        /// Answers the oldest unanswered activation; the count of the
        /// handle's invalidations.
        fn grant(&self, h: &mut MenuBarHiding) -> Rc<Cell<u32>> {
            let ticket = self.0.borrow_mut().pending.remove(0);
            let n = Rc::new(Cell::new(0));
            h.answered(ticket, Ok(Box::new(Handle(n.clone()))));
            n
        }
        fn refuse(&self, h: &mut MenuBarHiding) {
            let ticket = self.0.borrow_mut().pending.remove(0);
            h.answered(ticket, Err("The operation couldn’t be completed. (test error 1.)".into()));
        }
        fn set_agent(&self, pid: Option<i32>) {
            self.0.borrow_mut().agent = pid;
        }
    }

    impl MenuBarRestricting for Fake {
        fn is_available(&self) -> bool {
            self.0.borrow().is_available
        }
        fn activate(&mut self, system: &[i64], bundles: &[String], ticket: Ticket) {
            let mut s = self.0.borrow_mut();
            s.calls.push((system.to_vec(), bundles.to_vec()));
            s.pending.push(ticket);
        }
        fn enforcer(&self) -> Option<i32> {
            self.0.borrow().agent
        }
    }

    // Timers the test fires by hand.

    struct Pending {
        after: f64,
        wake: MenuBarWake,
        cancelled: Rc<Cell<bool>>,
    }
    struct Cancel(Rc<Cell<bool>>);
    impl MenuBarTimer for Cancel {
        fn cancel(&mut self) {
            self.0.set(true);
        }
    }

    #[derive(Clone, Default)]
    struct Timers {
        all: Rc<RefCell<Vec<Pending>>>,
        repeating: Rc<RefCell<Vec<Pending>>>,
    }
    impl Timers {
        fn all_count(&self) -> usize {
            self.all.borrow().len()
        }
        fn live_afters(&self) -> Vec<f64> {
            self.all.borrow().iter().filter(|p| !p.cancelled.get()).map(|p| p.after).collect()
        }
        /// Fires the oldest timer still live, as the run loop would.
        fn fire_next(&self, h: &mut MenuBarHiding) {
            let wake = {
                let all = self.all.borrow();
                let Some(p) = all.iter().find(|p| !p.cancelled.get()) else { return };
                p.cancelled.set(true);
                p.wake
            };
            h.wake(wake);
        }
    }
    impl MenuBarClock for Timers {
        fn schedule(&mut self, after: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer> {
            let c = Rc::new(Cell::new(false));
            self.all.borrow_mut().push(Pending { after, wake, cancelled: c.clone() });
            Box::new(Cancel(c))
        }
        fn repeating(&mut self, every: f64, _tolerance: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer> {
            let c = Rc::new(Cell::new(false));
            self.repeating.borrow_mut().push(Pending { after: every, wake, cancelled: c.clone() });
            Box::new(Cancel(c))
        }
    }

    /// One defaults suite that every `make()` shares, as the test's
    /// `UserDefaults(suiteName:)` is.
    #[derive(Clone, Default)]
    struct Shared(Rc<RefCell<MemoryDefaults>>);
    impl Defaults for Shared {
        fn bool(&self, key: &str) -> bool {
            self.0.borrow().bool(key)
        }
        fn bool_object(&self, key: &str) -> Option<bool> {
            self.0.borrow().bool_object(key)
        }
        fn set_bool(&mut self, key: &str, value: bool) {
            self.0.borrow_mut().set_bool(key, value)
        }
        fn data(&self, key: &str) -> Option<Vec<u8>> {
            self.0.borrow().data(key)
        }
        fn set_data(&mut self, key: &str, value: Vec<u8>) {
            self.0.borrow_mut().set_data(key, value)
        }
        fn string(&self, key: &str) -> Option<String> {
            self.0.borrow().string(key)
        }
        fn set_string(&mut self, key: &str, value: &str) {
            self.0.borrow_mut().set_string(key, value)
        }
        fn remove(&mut self, key: &str) {
            self.0.borrow_mut().remove(key)
        }
    }

    struct Rig {
        defaults: Shared,
        fake: Fake,
        timers: Timers,
    }

    impl Rig {
        fn new() -> Self {
            Self { defaults: Shared::default(), fake: Fake::new(), timers: Timers::default() }
        }
        fn make(&self) -> MenuBarHiding {
            MenuBarHiding::new(
                Box::new(self.fake.clone()),
                Box::new(self.defaults.clone()),
                "com.bbdaniels.loupe.hud",
                Box::new(self.timers.clone()),
            )
        }
        fn remembered(&self) -> bool {
            self.make().is_remembered()
        }
    }

    #[test]
    fn turning_on_allows_only_loupe_hud_tot_and_the_system_items() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        assert_eq!(r.fake.calls(), 1);
        assert_eq!(r.fake.0.borrow().calls[0].1, vec!["com.bbdaniels.loupe.hud", "com.iconfactory.Tot"]);
        assert_eq!(r.fake.0.borrow().calls[0].0, (0..64).collect::<Vec<i64>>());
        assert!(!h.is_on(), "on only once macOS grants it");
        r.fake.grant(&mut h);
        assert!(h.is_on());
        assert!(r.remembered());
    }

    #[test]
    fn turning_off_releases_it_and_is_remembered() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        let handle = r.fake.grant(&mut h);
        h.toggle();
        assert!(!h.is_on());
        assert_eq!(handle.get(), 1);
        assert!(!r.remembered());
    }

    #[test]
    fn a_launch_restores_what_was_remembered() {
        let r = Rig::new();
        let mut first = r.make();
        first.toggle();
        r.fake.grant(&mut first);
        first.release();

        let mut next = r.make();
        next.restore();
        assert_eq!(r.fake.calls(), 2);
        r.fake.grant(&mut next);
        assert!(next.is_on());
    }

    #[test]
    fn a_launch_with_it_off_asks_nothing() {
        let r = Rig::new();
        r.defaults.clone().set_bool(DEFAULTS_KEY, false);
        r.make().restore();
        assert_eq!(r.fake.calls(), 0);
    }

    #[test]
    fn hiding_is_on_by_default_at_launch() {
        let r = Rig::new();
        assert!(r.remembered());
        let mut h = r.make();
        h.restore();
        assert_eq!(r.fake.calls(), 1);
        r.fake.grant(&mut h);
        assert!(h.is_on());
    }

    #[test]
    fn the_chevron_reveals_for_ten_seconds_then_hides_again() {
        let r = Rig::new();
        let mut h = r.make();
        h.restore();
        let first = r.fake.grant(&mut h);
        h.toggle_reveal();
        assert!(h.is_revealed());
        assert!(!h.is_on());
        assert_eq!(first.get(), 1, "everything shows");
        assert_eq!(r.timers.live_afters(), vec![10.0]);
        r.timers.fire_next(&mut h);
        assert!(!h.is_revealed());
        assert_eq!(r.fake.calls(), 2, "asked again");
        r.fake.grant(&mut h);
        assert!(h.is_on());
        assert!(r.remembered());
    }

    #[test]
    fn a_second_press_hides_at_once_and_cancels_the_timer() {
        let r = Rig::new();
        let mut h = r.make();
        h.restore();
        r.fake.grant(&mut h);
        h.toggle_reveal();
        h.toggle_reveal();
        assert!(!h.is_revealed());
        assert!(r.timers.live_afters().is_empty());
        assert_eq!(r.fake.calls(), 2);
        r.fake.grant(&mut h);
        assert!(h.is_on());
        r.timers.fire_next(&mut h);
        assert_eq!(r.fake.calls(), 2, "the cancelled timer asks nothing");
    }

    #[test]
    fn reveal_does_nothing_while_hiding_is_off() {
        let r = Rig::new();
        r.defaults.clone().set_bool(DEFAULTS_KEY, false);
        let mut h = r.make();
        h.toggle_reveal();
        assert!(!h.is_revealed());
        assert_eq!(r.fake.calls(), 0);
        assert_eq!(r.timers.all_count(), 0);
    }

    #[test]
    fn turning_off_while_revealed_stays_off() {
        let r = Rig::new();
        let mut h = r.make();
        h.restore();
        r.fake.grant(&mut h);
        h.toggle_reveal();
        h.toggle();
        assert!(!h.is_revealed());
        assert!(!r.remembered());
        r.timers.fire_next(&mut h);
        assert_eq!(r.fake.calls(), 1, "no hiding comes back");
    }

    #[test]
    fn quit_while_revealed_keeps_the_setting() {
        let r = Rig::new();
        let mut h = r.make();
        h.restore();
        r.fake.grant(&mut h);
        h.toggle_reveal();
        h.release();
        assert!(r.timers.live_afters().is_empty());
        assert!(r.remembered());
    }

    #[test]
    fn a_restart_check_while_revealed_asks_nothing() {
        let r = Rig::new();
        let mut h = r.make();
        h.restore();
        r.fake.grant(&mut h);
        h.toggle_reveal();
        r.fake.set_agent(Some(9001));
        h.verify();
        assert_eq!(r.fake.calls(), 1);
    }

    #[test]
    fn changes_are_reported() {
        let r = Rig::new();
        let mut h = r.make();
        let changes = Rc::new(Cell::new(0));
        let c = changes.clone();
        h.on_change = Some(Box::new(move || c.set(c.get() + 1)));
        h.restore();
        r.fake.grant(&mut h);
        h.toggle_reveal();
        r.timers.fire_next(&mut h);
        r.fake.grant(&mut h);
        assert_eq!(changes.get(), 4, "granted, revealed, hiding again, granted");
    }

    #[test]
    fn quit_releases_but_keeps_the_setting() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        let handle = r.fake.grant(&mut h);
        h.release();
        assert_eq!(handle.get(), 1);
        assert!(!h.is_on());
        assert!(r.remembered(), "on again at the next launch");
    }

    #[test]
    fn a_refusal_leaves_the_bar_as_it_was() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        r.fake.refuse(&mut h);
        assert!(!h.is_on());
        assert!(h.last_error().is_some());
        assert!(r.remembered(), "the next launch asks again");
        h.toggle();
        assert_eq!(r.fake.calls(), 2, "the menu item asks again");
        r.fake.grant(&mut h);
        assert!(h.is_on());
        assert!(h.last_error().is_none());
    }

    #[test]
    fn a_grant_that_arrives_after_turning_off_is_dropped_at_once() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle(); // asked
        h.toggle(); // turned off before macOS answered
        let late = r.fake.grant(&mut h);
        assert_eq!(late.get(), 1);
        assert!(!h.is_on());
        assert!(!r.remembered());
    }

    #[test]
    fn a_restarted_menu_bar_agent_turns_the_checkmark_off_and_asks_again() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        let first = r.fake.grant(&mut h);
        h.verify();
        assert!(h.is_on(), "the same MenuBarAgent: still held");
        assert_eq!(r.fake.calls(), 1);

        r.fake.set_agent(Some(9001)); // launchd started a new MenuBarAgent
        h.verify();
        assert!(!h.is_on(), "the bar shows everything until the new one grants it");
        assert_eq!(first.get(), 1);
        assert_eq!(r.fake.calls(), 2);
        r.fake.grant(&mut h);
        assert!(h.is_on());
        h.verify();
        assert_eq!(r.fake.calls(), 2, "held by the new one: nothing more to ask");
    }

    #[test]
    fn a_restart_while_off_asks_nothing() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        r.fake.grant(&mut h);
        h.toggle();
        r.fake.set_agent(Some(9001));
        h.verify();
        assert_eq!(r.fake.calls(), 1);
        assert!(!h.is_on());
    }

    #[test]
    fn the_new_agent_refusing_leaves_it_off() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        r.fake.grant(&mut h);
        r.fake.set_agent(None); // MenuBarAgent gone, not yet back
        h.verify();
        r.fake.refuse(&mut h);
        assert!(!h.is_on());
        assert!(h.last_error().is_some());
    }

    #[test]
    fn without_the_framework_the_toggle_does_nothing() {
        let r = Rig::new();
        r.fake.0.borrow_mut().is_available = false;
        let mut h = r.make();
        assert!(!h.is_available());
        h.toggle();
        assert_eq!(r.fake.calls(), 0);
        assert!(!h.is_on());
    }

    // Beyond the Swift tests: the check timer, which the Swift tests never
    // see, is made once per hold and wakes `verify`.

    #[test]
    fn a_grant_starts_one_check_every_five_seconds_and_a_drop_cancels_it() {
        let r = Rig::new();
        let mut h = r.make();
        h.toggle();
        r.fake.grant(&mut h);
        {
            let rep = r.timers.repeating.borrow();
            assert_eq!(rep.len(), 1);
            assert_eq!((rep[0].after, rep[0].wake), (5.0, MenuBarWake::Verify));
            assert!(!rep[0].cancelled.get());
        }
        h.toggle();
        assert!(r.timers.repeating.borrow()[0].cancelled.get());
    }

    #[test]
    fn the_first_of_the_answer_and_the_timeout_wins() {
        let granted = AnswerOnce::default();
        assert_eq!(granted.answered(None), Some(RaceOutcome::Granted));
        assert_eq!(granted.timed_out(), None);

        let refused = AnswerOnce::default();
        assert_eq!(refused.answered(Some("no".into())), Some(RaceOutcome::InvalidateAndFail("no".into())));
        assert_eq!(refused.timed_out(), None, "the assertion is invalidated once");

        let silent = AnswerOnce::default();
        assert_eq!(silent.timed_out(), Some(RaceOutcome::InvalidateAndFail(NO_ANSWER.into())));
        assert_eq!(silent.answered(None), None, "a late grant is ignored");
    }
}
