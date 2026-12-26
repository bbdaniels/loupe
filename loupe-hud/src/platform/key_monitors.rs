//! [`KeyMonitors`] through NSEvent (LoupeHUD/Services/HotkeyService.swift):
//! a global keyDown monitor, which sees keys sent to other apps and passes
//! them on, and a local one, which sees this app's keys and swallows a key
//! that fired a shortcut.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask};

use super::main_thread;
use crate::system::hotkeys::{HotkeyService, KeyEvent, KeyMonitors, ModifierFlags};

/// Is handed each keyDown; true when a shortcut fired.
pub type KeySink = Rc<dyn Fn(&KeyEvent) -> bool>;

fn key_event(event: &NSEvent) -> KeyEvent {
    KeyEvent { key_code: event.keyCode(), modifier_flags: ModifierFlags(event.modifierFlags().0 as u64) }
}

pub struct EventMonitors {
    sink: KeySink,
    global: Option<Retained<AnyObject>>,
    local: Option<Retained<AnyObject>>,
}

impl EventMonitors {
    pub fn new(sink: KeySink) -> Self {
        Self { sink, global: None, local: None }
    }
}

impl KeyMonitors for EventMonitors {
    fn install(&mut self) {
        let sink = self.sink.clone();
        let global = RcBlock::new(move |event: NonNull<NSEvent>| {
            let _ = sink(&key_event(unsafe { event.as_ref() }));
        });
        self.global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &global);
        let sink = self.sink.clone();
        let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // A shortcut is consumed; anything else passes through.
            if sink(&key_event(unsafe { event.as_ref() })) { std::ptr::null_mut() } else { event.as_ptr() }
        });
        self.local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &local) };
    }

    fn remove(&mut self) {
        for monitor in [self.global.take(), self.local.take()].into_iter().flatten() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

impl Drop for EventMonitors {
    fn drop(&mut self) {
        self.remove();
    }
}

/// A HotkeyService on the real monitors: a matching key runs `run` with
/// its action on the main queue after the event, as Swift's `fire` does.
/// The monitors hold the service weakly.
pub fn service<A: Clone + Send + 'static>(run: impl Fn(A) + Send + Sync + 'static) -> Rc<RefCell<HotkeyService<A>>> {
    let slot: Rc<RefCell<Weak<RefCell<HotkeyService<A>>>>> = Rc::new(RefCell::new(Weak::new()));
    let seen = slot.clone();
    let run = std::sync::Arc::new(run);
    let sink: KeySink = Rc::new(move |event| {
        let Some(service) = seen.borrow().upgrade() else { return false };
        let Some(action) = service.borrow().fire(event) else { return false };
        let run = run.clone();
        main_thread::post(Box::new(move || run(action)));
        true
    });
    let service = Rc::new(RefCell::new(HotkeyService::new(Box::new(EventMonitors::new(sink)))));
    *slot.borrow_mut() = Rc::downgrade(&service);
    service
}
