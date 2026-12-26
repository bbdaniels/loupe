//! Timers on the main run loop in its common modes, so they fire while a
//! menu is tracking (Swift's `Timer(timeInterval:repeats:)` added with
//! `RunLoop.main.add(_, forMode: .common)`), or in its default mode only,
//! as `Timer.scheduledTimer` puts them; and the menu bar's
//! [`MenuBarClock`] on them (MenuBarHiding.swift's `runLoopTimer` and its
//! repeating check timer).

use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_foundation::{NSDefaultRunLoopMode, NSRunLoop, NSRunLoopCommonModes, NSTimer};

use crate::system::menu_bar_hiding::{MenuBarClock, MenuBarTimer, MenuBarWake};

/// A timer on the main run loop. Dropping it does not stop it (the run
/// loop holds it, as in Swift); `cancel` does.
pub struct RunLoopTimer {
    timer: Retained<NSTimer>,
}

/// The run loop modes a timer fires in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerModes {
    /// `.common`: also while a menu tracks.
    Common,
    /// `.default` alone (`Timer.scheduledTimer`): not while a menu tracks.
    Default,
}

impl RunLoopTimer {
    /// A timer firing after `every` seconds, again every `every` when
    /// `repeats`, in `modes`, with `tolerance` when given.
    pub fn add(
        _mtm: MainThreadMarker,
        every: f64,
        repeats: bool,
        modes: TimerModes,
        tolerance: Option<f64>,
        fire: impl Fn() + 'static,
    ) -> Self {
        let block = RcBlock::new(move |_t: NonNull<NSTimer>| fire());
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(every, repeats, &block) };
        if let Some(t) = tolerance {
            timer.setTolerance(t);
        }
        let mode = match modes {
            TimerModes::Common => unsafe { NSRunLoopCommonModes },
            TimerModes::Default => unsafe { NSDefaultRunLoopMode },
        };
        unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, mode) };
        Self { timer }
    }

    /// Fires once, `after` seconds from now, in the common modes.
    pub fn once(mtm: MainThreadMarker, after: f64, fire: impl Fn() + 'static) -> Self {
        Self::add(mtm, after, false, TimerModes::Common, None, fire)
    }

    /// Fires every `every` seconds in the common modes, with `tolerance`
    /// when given.
    pub fn repeating(mtm: MainThreadMarker, every: f64, tolerance: Option<f64>, fire: impl Fn() + 'static) -> Self {
        Self::add(mtm, every, true, TimerModes::Common, tolerance, fire)
    }

    /// `invalidate()`.
    pub fn cancel(&self) {
        self.timer.invalidate()
    }
}

impl MenuBarTimer for RunLoopTimer {
    fn cancel(&mut self) {
        RunLoopTimer::cancel(self)
    }
}

/// The menu bar's clock: each timer hands its wake to `wake`, which the
/// driver points at `MenuBarHiding::wake`.
pub struct RunLoopClock {
    mtm: MainThreadMarker,
    wake: Rc<dyn Fn(MenuBarWake)>,
}

impl RunLoopClock {
    pub fn new(mtm: MainThreadMarker, wake: Rc<dyn Fn(MenuBarWake)>) -> Self {
        Self { mtm, wake }
    }
}

impl MenuBarClock for RunLoopClock {
    fn schedule(&mut self, after: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer> {
        let w = self.wake.clone();
        Box::new(RunLoopTimer::once(self.mtm, after, move || w(wake)))
    }
    fn repeating(&mut self, every: f64, tolerance: f64, wake: MenuBarWake) -> Box<dyn MenuBarTimer> {
        let w = self.wake.clone();
        Box::new(RunLoopTimer::repeating(self.mtm, every, Some(tolerance), move || w(wake)))
    }
}
