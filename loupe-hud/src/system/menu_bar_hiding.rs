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
//! [`MenuBarClock`]); the real restrictor's logic,
//! [`AssessmentModeRestrictor`], which races macOS's answer against the 3
//! second timeout ([`AnswerOnce`]), hops to the main queue, invalidates the
//! assertion on a refusal or a timeout and holds it until released; and the
//! enforcer lookup by process name ([`first_pid_named`], and on macOS
//! [`menu_bar_agent_pid`] through libproc).
//!
//! The restrictor's [`AssessmentFramework`], which `dlopen`s
//! `/System/Library/PrivateFrameworks/MenuBarClientCore.framework/MenuBarClientCore`
//! (`RTLD_NOW | RTLD_LOCAL`), resolves `MBAssessmentModeConfiguration`
//! (`initWithAllowedSystemItems:allowedBundleIdentifiers:`, an NSArray of
//! NSNumber and an NSArray of NSString) and `MBAssessmentModeAssertion`
//! (`init`, `activateWithConfiguration:completionHandler:` with an escaping
//! `(NSError?)` block, `invalidate`), is `platform/menu_bar.rs` (slice D1).
//! The real timers (a one-shot and a repeating `Timer` on the main run
//! loop, common modes) are `platform/timers.rs`'s [`MenuBarClock`], and the
//! driver that owns the machine is the status item shell, `ui/shell.rs`.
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
        crate::log::notice("MenuBarHiding", "MenuBarHiding: MenuBarAgent restarted, so its allow-list is gone; asking again");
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
                crate::log::notice("MenuBarHiding", &format!("MenuBarHiding: macOS refused the allow-list: {error}"));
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

// MARK: - AssessmentModeRestrictor

/// One `MBAssessmentModeAssertion`, shared by the main thread and the
/// framework thread that answers.
pub trait AssessmentAssertion: Send + Sync + 'static {
    /// `invalidate`.
    fn invalidate(&self);
}

/// MenuBarClientCore's Objective-C surface, as [`AssessmentModeRestrictor`]
/// calls it: the classes Swift resolves with `dlopen` and `NSClassFromString`
/// and the three selectors it calls through their IMPs.
pub trait AssessmentFramework {
    /// An `MBAssessmentModeConfiguration`.
    type Configuration;
    type Assertion: AssessmentAssertion;
    /// The framework loaded and both classes answer the selectors.
    fn is_available(&self) -> bool;
    /// `alloc`, then `initWithAllowedSystemItems:allowedBundleIdentifiers:`
    /// with an NSArray of NSNumber and an NSArray of NSString; None when it
    /// returns nil.
    fn configuration(&self, system: &[i64], bundles: &[String]) -> Option<Self::Configuration>;
    /// `init` of the assertion class.
    fn assertion(&self) -> Self::Assertion;
    /// `activateWithConfiguration:completionHandler:`. The handler escapes:
    /// the framework keeps it and calls it once, later, on a thread of its
    /// own, with the error's `localizedDescription` or None for a grant.
    fn activate(
        &self,
        assertion: &Self::Assertion,
        configuration: Self::Configuration,
        completion: Box<dyn FnOnce(Option<String>) + Send>,
    );
}

/// The main queue: `DispatchQueue.main.async` and `asyncAfter`.
pub trait MainQueue: Send + Sync + 'static {
    fn post(&self, job: Box<dyn FnOnce() + Send>);
    fn post_after(&self, seconds: f64, job: Box<dyn FnOnce() + Send>);
}

/// An answer that can cross from the framework's thread to the main one;
/// the driver hands it to [`MenuBarHiding::answered`] as an [`Answer`].
pub type SentAnswer = Result<Box<dyn MenuBarRestriction + Send>, String>;

/// Where the restrictor's answers go, always called on the main queue.
pub type Deliver = std::sync::Arc<dyn Fn(Ticket, SentAnswer) + Send + Sync>;

/// The real restrictor's logic over the framework: Swift's
/// `AssessmentModeRestrictor`, less the Objective-C calls, which are its
/// [`AssessmentFramework`] (on macOS, `platform/menu_bar.rs`). The race, the main-queue hops, the
/// invalidation on a refusal or a timeout and the held handle are here.
pub struct AssessmentModeRestrictor<F: AssessmentFramework> {
    framework: F,
    main: std::sync::Arc<dyn MainQueue>,
    deliver: Deliver,
    enforcer: Box<dyn Fn() -> Option<i32>>,
}

impl<F: AssessmentFramework> AssessmentModeRestrictor<F> {
    /// `enforcer` is [`menu_bar_agent_pid`] on macOS.
    pub fn new(
        framework: F,
        main: std::sync::Arc<dyn MainQueue>,
        deliver: Deliver,
        enforcer: Box<dyn Fn() -> Option<i32>>,
    ) -> Self {
        Self { framework, main, deliver, enforcer }
    }

    fn finish(&self, ticket: Ticket, answer: SentAnswer) {
        let deliver = self.deliver.clone();
        self.main.post(Box::new(move || deliver(ticket, answer)));
    }
}

/// A held assertion. Invalidated once, by `invalidate()` or when dropped
/// (Swift's `Handle.deinit`).
struct Held<A: AssessmentAssertion>(Option<std::sync::Arc<A>>);

impl<A: AssessmentAssertion> MenuBarRestriction for Held<A> {
    fn invalidate(&mut self) {
        if let Some(a) = self.0.take() {
            a.invalidate();
        }
    }
}

impl<A: AssessmentAssertion> Drop for Held<A> {
    fn drop(&mut self) {
        MenuBarRestriction::invalidate(self);
    }
}

impl<F: AssessmentFramework> MenuBarRestricting for AssessmentModeRestrictor<F> {
    fn is_available(&self) -> bool {
        self.framework.is_available()
    }

    fn activate(&mut self, allowed_system_items: &[i64], allowed_bundle_identifiers: &[String], ticket: Ticket) {
        if !self.framework.is_available() {
            return self.finish(ticket, Err(UNAVAILABLE.to_string()));
        }
        // Both lists must be arrays: the framework indexes into them.
        let Some(configuration) = self.framework.configuration(allowed_system_items, allowed_bundle_identifiers) else {
            return self.finish(ticket, Err(NO_CONFIGURATION.to_string()));
        };
        let assertion = std::sync::Arc::new(self.framework.assertion());
        let once = std::sync::Arc::new(AnswerOnce::default());
        {
            let (once, answered, main, deliver) =
                (once.clone(), assertion.clone(), self.main.clone(), self.deliver.clone());
            let handler = Box::new(move |error: Option<String>| match once.answered(error) {
                None => {}
                Some(RaceOutcome::Granted) => {
                    main.post(Box::new(move || deliver(ticket, Ok(Box::new(Held(Some(answered)))))));
                }
                Some(RaceOutcome::InvalidateAndFail(e)) => {
                    answered.invalidate();
                    main.post(Box::new(move || deliver(ticket, Err(e))));
                }
            });
            self.framework.activate(&assertion, configuration, handler);
        }
        let deliver = self.deliver.clone();
        self.main.post_after(
            ANSWER_TIMEOUT,
            Box::new(move || {
                if let Some(RaceOutcome::InvalidateAndFail(e)) = once.timed_out() {
                    assertion.invalidate();
                    // Already on the main queue, so no second hop.
                    deliver(ticket, Err(e));
                }
            }),
        );
    }

    fn enforcer(&self) -> Option<i32> {
        (self.enforcer)()
    }
}

/// The enforcer pick: among the first `listed` of `pids` (Swift's
/// `pids.prefix(max(0, n))`), the first positive pid whose `proc_name`
/// (the bytes before the buffer's NUL, None when it fails) is exactly
/// `wanted`.
pub fn first_pid_named(
    pids: &[i32],
    listed: i32,
    wanted: &str,
    mut name_of: impl FnMut(i32) -> Option<Vec<u8>>,
) -> Option<i32> {
    pids.iter()
        .take(listed.max(0) as usize)
        .copied()
        .filter(|&pid| pid > 0)
        .find(|&pid| name_of(pid).is_some_and(|n| n == wanted.as_bytes()))
}

/// The process name [`menu_bar_agent_pid`] looks for.
pub const ENFORCER_NAME: &str = "MenuBarAgent";

/// MenuBarAgent's pid, by process name: `proc_listallpids` into 4096 slots,
/// then `proc_name` of each positive pid into a 64-byte buffer, the first
/// named exactly "MenuBarAgent". libproc, so no AppKit.
#[cfg(target_os = "macos")]
pub fn menu_bar_agent_pid() -> Option<i32> {
    let mut pids = vec![0 as libc::c_int; 4096];
    let bytes = (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int;
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    first_pid_named(&pids, n, ENFORCER_NAME, |pid| {
        let mut name = [0u8; 64];
        let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        (len > 0).then(|| {
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            name[..end].to_vec()
        })
    })
}

/// The running macOS's major version (`kern.osproductversion`), for the
/// test that only holds on macOS 27.
#[cfg(target_os = "macos")]
pub fn macos_major_version() -> Option<u32> {
    let mut buf = [0u8; 32];
    let mut len = buf.len();
    let r = unsafe {
        libc::sysctlbyname(c"kern.osproductversion".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0)
    };
    if r != 0 {
        return None;
    }
    let text = std::str::from_utf8(&buf[..len]).ok()?.trim_end_matches('\0');
    text.split('.').next()?.parse().ok()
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

    // AssessmentModeRestrictorTests: the restrictor's own path, against a
    // stand-in framework that, like MenuBarClientCore, keeps the completion
    // and calls it after `activate` has returned, from another thread.

    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc};

    struct StandInAssertion(Arc<AtomicU32>);
    impl AssessmentAssertion for StandInAssertion {
        fn invalidate(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// How the stand-in answers: grant, refuse, or never.
    #[derive(Clone, Copy)]
    enum Says {
        Grant,
        Refuse,
        Nothing,
    }

    struct StandInFramework {
        says: Says,
        available: bool,
        configures: bool,
        invalidated: Arc<AtomicU32>,
        /// The completion the stand-in kept when it says nothing, for a
        /// late answer.
        kept: Arc<Mutex<Option<Box<dyn FnOnce(Option<String>) + Send>>>>,
        configured_with: Arc<Mutex<Vec<(Vec<i64>, Vec<String>)>>>,
    }
    impl AssessmentFramework for StandInFramework {
        type Configuration = ();
        type Assertion = StandInAssertion;
        fn is_available(&self) -> bool {
            self.available
        }
        fn configuration(&self, system: &[i64], bundles: &[String]) -> Option<()> {
            self.configured_with.lock().unwrap().push((system.to_vec(), bundles.to_vec()));
            self.configures.then_some(())
        }
        fn assertion(&self) -> StandInAssertion {
            StandInAssertion(self.invalidated.clone())
        }
        fn activate(&self, _: &StandInAssertion, _: (), completion: Box<dyn FnOnce(Option<String>) + Send>) {
            let says = self.says;
            if let Says::Nothing = says {
                *self.kept.lock().unwrap() = Some(completion);
                return;
            }
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                completion(match says {
                    Says::Refuse => Some("The operation couldn’t be completed. (StandIn error 7.)".into()),
                    _ => None,
                })
            });
        }
    }

    /// The main queue as the test thread: posted jobs arrive on a channel
    /// the test runs them from; delayed ones wait for the test to fire them.
    struct TestQueue {
        now: Mutex<mpsc::Sender<Box<dyn FnOnce() + Send>>>,
        later: Mutex<Vec<(f64, Box<dyn FnOnce() + Send>)>>,
        on_main: AtomicBool,
    }
    impl MainQueue for TestQueue {
        fn post(&self, job: Box<dyn FnOnce() + Send>) {
            self.now.lock().unwrap().send(job).unwrap();
        }
        fn post_after(&self, seconds: f64, job: Box<dyn FnOnce() + Send>) {
            self.later.lock().unwrap().push((seconds, job));
        }
    }

    struct RestrictorRig {
        restrictor: AssessmentModeRestrictor<StandInFramework>,
        queue: Arc<TestQueue>,
        jobs: mpsc::Receiver<Box<dyn FnOnce() + Send>>,
        answers: Arc<Mutex<Vec<(Ticket, SentAnswer, bool)>>>,
        invalidated: Arc<AtomicU32>,
        kept: Arc<Mutex<Option<Box<dyn FnOnce(Option<String>) + Send>>>>,
        configured_with: Arc<Mutex<Vec<(Vec<i64>, Vec<String>)>>>,
    }

    impl RestrictorRig {
        fn new(says: Says) -> Self {
            Self::with(says, true, true)
        }
        fn with(says: Says, available: bool, configures: bool) -> Self {
            let (tx, jobs) = mpsc::channel();
            let queue = Arc::new(TestQueue { now: Mutex::new(tx), later: Mutex::new(vec![]), on_main: AtomicBool::new(false) });
            let answers = Arc::new(Mutex::new(vec![]));
            let invalidated = Arc::new(AtomicU32::new(0));
            let kept = Arc::new(Mutex::new(None));
            let configured_with = Arc::new(Mutex::new(vec![]));
            let framework = StandInFramework {
                says,
                available,
                configures,
                invalidated: invalidated.clone(),
                kept: kept.clone(),
                configured_with: configured_with.clone(),
            };
            let (a, q) = (answers.clone(), queue.clone());
            let deliver: Deliver = Arc::new(move |t, answer| {
                a.lock().unwrap().push((t, answer, q.on_main.load(Ordering::SeqCst)));
            });
            let restrictor = AssessmentModeRestrictor::new(framework, queue.clone(), deliver, Box::new(|| Some(648)));
            Self { restrictor, queue, jobs, answers, invalidated, kept, configured_with }
        }
        fn activate(&mut self, ticket: Ticket) {
            self.restrictor.activate(&system_items(), &["com.bbdaniels.loupe.hud".to_string()], ticket);
        }
        /// Runs the next job posted to the main queue, waiting up to 2 s
        /// (the Swift test's `wait(for:timeout: 2)`).
        fn run_main(&self) -> bool {
            match self.jobs.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(job) => {
                    self.queue.on_main.store(true, Ordering::SeqCst);
                    job();
                    self.queue.on_main.store(false, Ordering::SeqCst);
                    true
                }
                Err(_) => false,
            }
        }
        fn fire_timeout(&self) {
            let (after, job) = self.queue.later.lock().unwrap().remove(0);
            assert_eq!(after, ANSWER_TIMEOUT);
            self.queue.on_main.store(true, Ordering::SeqCst);
            job();
            self.queue.on_main.store(false, Ordering::SeqCst);
        }
        fn invalidations(&self) -> u32 {
            self.invalidated.load(Ordering::SeqCst)
        }
        fn take_answers(&self) -> Vec<(Ticket, SentAnswer, bool)> {
            std::mem::take(&mut *self.answers.lock().unwrap())
        }
    }

    #[test]
    fn a_later_answer_from_the_framework_grants_the_allow_list() {
        let mut r = RestrictorRig::new(Says::Grant);
        r.activate(7);
        assert!(r.take_answers().is_empty(), "the answer comes later");
        assert!(r.run_main());
        let mut answers = r.take_answers();
        assert_eq!(answers.len(), 1);
        let (ticket, answer, on_main) = answers.remove(0);
        assert_eq!(ticket, 7);
        assert!(on_main, "delivered on the main queue");
        let mut restriction = answer.expect("a grant");
        assert_eq!(r.invalidations(), 0);
        restriction.invalidate();
        assert_eq!(r.invalidations(), 1);
        drop(restriction);
        assert_eq!(r.invalidations(), 1, "invalidated once");
        // The timeout, when it fires after the grant, does nothing.
        r.fire_timeout();
        assert!(r.take_answers().is_empty());
        assert_eq!(r.invalidations(), 1);
    }

    #[test]
    fn a_later_refusal_is_reported_and_the_assertion_dropped() {
        let mut r = RestrictorRig::new(Says::Refuse);
        r.activate(3);
        assert!(r.run_main());
        let answers = r.take_answers();
        assert_eq!(answers.len(), 1);
        assert!(matches!(&answers[0], (3, Err(e), true) if e.contains("StandIn error 7")));
        assert_eq!(r.invalidations(), 1);
        r.fire_timeout();
        assert!(r.take_answers().is_empty());
        assert_eq!(r.invalidations(), 1, "the timeout does not invalidate it again");
    }

    #[test]
    fn dropping_a_held_allow_list_invalidates_it_as_the_swift_handle_deinit_does() {
        let mut r = RestrictorRig::new(Says::Grant);
        r.activate(1);
        assert!(r.run_main());
        let (_, answer, _) = r.take_answers().remove(0);
        let held: Answer = answer.map(|b| b as Box<dyn MenuBarRestriction>);
        assert_eq!(r.invalidations(), 0);
        drop(held);
        assert_eq!(r.invalidations(), 1);
    }

    #[test]
    fn a_framework_that_never_answers_is_a_refusal_after_three_seconds() {
        let mut r = RestrictorRig::new(Says::Nothing);
        r.activate(9);
        assert!(r.take_answers().is_empty());
        r.fire_timeout();
        let answers = r.take_answers();
        assert_eq!(answers.len(), 1);
        assert!(matches!(&answers[0], (9, Err(e), true) if e == NO_ANSWER));
        assert_eq!(r.invalidations(), 1);
        // A grant that arrives after the timeout is ignored.
        let late = r.kept.lock().unwrap().take().unwrap();
        late(None);
        assert!(r.jobs.try_recv().is_err());
        assert!(r.take_answers().is_empty());
        assert_eq!(r.invalidations(), 1);
    }

    #[test]
    fn without_the_framework_or_a_configuration_the_request_fails_on_the_main_queue() {
        let mut r = RestrictorRig::with(Says::Grant, false, true);
        assert!(!r.restrictor.is_available());
        r.activate(2);
        assert!(r.configured_with.lock().unwrap().is_empty());
        assert!(r.run_main());
        assert!(matches!(&r.take_answers()[..], [(2, Err(e), true)] if e == UNAVAILABLE));
        assert!(r.queue.later.lock().unwrap().is_empty(), "no timeout without a request");

        let mut r = RestrictorRig::with(Says::Grant, true, false);
        r.activate(4);
        assert!(r.run_main());
        assert!(matches!(&r.take_answers()[..], [(4, Err(e), true)] if e == NO_CONFIGURATION));
        let configured = r.configured_with.lock().unwrap();
        assert_eq!(configured[0], (system_items(), vec!["com.bbdaniels.loupe.hud".to_string()]));
        assert_eq!(r.restrictor.enforcer(), Some(648));
    }

    #[test]
    fn the_enforcer_is_the_first_listed_process_named_exactly_menu_bar_agent() {
        let names = |pid: i32| -> Option<Vec<u8>> {
            match pid {
                10 => Some(b"MenuBarAgen".to_vec()),
                11 => Some(b"MenuBarAgentX".to_vec()),
                12 => None,
                20 | 30 => Some(b"MenuBarAgent".to_vec()),
                _ => Some(b"launchd".to_vec()),
            }
        };
        let pids = [0, -5, 1, 10, 11, 12, 20, 30, 0, 0];
        assert_eq!(first_pid_named(&pids, 8, ENFORCER_NAME, names), Some(20));
        // Only the first `n` slots count, and a failed listing is empty.
        assert_eq!(first_pid_named(&pids, 6, ENFORCER_NAME, names), None);
        assert_eq!(first_pid_named(&pids, -1, ENFORCER_NAME, names), None);
        // A count beyond the buffer reads the buffer only.
        assert_eq!(first_pid_named(&pids, 10_000, ENFORCER_NAME, names), Some(20));
        // Non-positive pids are never asked about.
        let mut asked = vec![];
        first_pid_named(&pids, 10, "none", |pid| {
            asked.push(pid);
            None
        });
        assert!(asked.iter().all(|&p| p > 0));
    }

    /// Swift's testTheRealEnforcerIsMenuBarAgent: on macOS 27 MenuBarAgent
    /// always runs in a login session.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_enforcer_is_menu_bar_agent() {
        if macos_major_version().unwrap_or(0) < 27 {
            return;
        }
        assert!(menu_bar_agent_pid().is_some());
    }
}
