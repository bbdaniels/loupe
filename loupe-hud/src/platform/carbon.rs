//! [`CarbonHotKeys`] through Carbon itself (LoupeLauncher/HotKeyCenter.swift):
//! one handler for kEventClassKeyboard / kEventHotKeyPressed on the
//! application event target, and `RegisterEventHotKey` per chord.
//!
//! Swift gives the handler the center as unretained user data. Here the
//! user data is the press sink, a closure this object owns and frees after
//! `RemoveEventHandler`, so a handler can never outlive what it calls. The
//! sink reaches the center through a weak reference ([`center`] wires it),
//! so a press after the center is gone is not handled.
//!
//! Launcher code: it uses only launcher types, for the Launcher's own
//! binary.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::{Rc, Weak};

use crate::launcher::hotkeys::{CarbonHotKeys, HotKeyCenter, HotKeyId, OsStatus, EVENT_NOT_HANDLED_ERR, NO_ERR};

type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandlerUPP = extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OsStatus;

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

/// 'keyb'.
const K_EVENT_CLASS_KEYBOARD: u32 = 0x6B65_7962;
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
/// '----'.
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = 0x2D2D_2D2D;
/// 'hkid'.
const TYPE_EVENT_HOT_KEY_ID: u32 = 0x686B_6964;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandlerUPP,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OsStatus;
    fn RemoveEventHandler(handler: EventHandlerRef) -> OsStatus;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OsStatus;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OsStatus;
    fn UnregisterEventHotKey(r: EventHotKeyRef) -> OsStatus;
}

/// What a press is handed to: the hot key's id, or None when
/// `GetEventParameter` could not read it; the answer is the handler's.
pub type PressSink = Box<dyn Fn(Option<HotKeyId>) -> OsStatus>;

extern "C" fn dispatch(_call: EventHandlerCallRef, event: EventRef, user_data: *mut c_void) -> OsStatus {
    if event.is_null() || user_data.is_null() {
        return EVENT_NOT_HANDLED_ERR;
    }
    let mut id = EventHotKeyID::default();
    let read = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            std::ptr::null_mut(),
            &mut id as *mut EventHotKeyID as *mut c_void,
        )
    };
    let sink = unsafe { &*(user_data as *const PressSink) };
    let pressed = (read == NO_ERR).then_some(HotKeyId { signature: id.signature, id: id.id });
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(pressed))).unwrap_or(EVENT_NOT_HANDLED_ERR)
}

/// The real Carbon calls.
pub struct CarbonEvents {
    sink: Option<*mut PressSink>,
    pending: Option<PressSink>,
    handler: EventHandlerRef,
}

impl CarbonEvents {
    pub fn new(sink: PressSink) -> Self {
        Self { sink: None, pending: Some(sink), handler: std::ptr::null_mut() }
    }

    fn free_sink(&mut self) {
        if let Some(p) = self.sink.take() {
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

impl CarbonHotKeys for CarbonEvents {
    type Ref = usize;

    fn install_handler(&mut self) -> OsStatus {
        let Some(sink) = self.pending.take() else { return EVENT_NOT_HANDLED_ERR };
        let user_data = Box::into_raw(Box::new(sink));
        let spec = EventTypeSpec { event_class: K_EVENT_CLASS_KEYBOARD, event_kind: K_EVENT_HOT_KEY_PRESSED };
        let mut installed: EventHandlerRef = std::ptr::null_mut();
        let status = unsafe {
            InstallEventHandler(GetApplicationEventTarget(), dispatch, 1, &spec, user_data as *mut c_void, &mut installed)
        };
        self.sink = Some(user_data);
        if status == NO_ERR {
            self.handler = installed;
        } else {
            self.free_sink();
        }
        status
    }

    fn remove_handler(&mut self) {
        if !self.handler.is_null() {
            unsafe { RemoveEventHandler(self.handler) };
            self.handler = std::ptr::null_mut();
        }
        self.free_sink();
    }

    fn register(&mut self, key_code: u32, modifiers: u32, id: HotKeyId) -> Result<usize, OsStatus> {
        let mut r: EventHotKeyRef = std::ptr::null_mut();
        let status = unsafe {
            RegisterEventHotKey(
                key_code,
                modifiers,
                EventHotKeyID { signature: id.signature, id: id.id },
                GetApplicationEventTarget(),
                0,
                &mut r,
            )
        };
        if status != NO_ERR || r.is_null() {
            return Err(status);
        }
        Ok(r as usize)
    }

    fn unregister(&mut self, r: usize) {
        unsafe { UnregisterEventHotKey(r as EventHotKeyRef) };
    }
}

impl Drop for CarbonEvents {
    /// The center removes the handler when it goes; this is the backstop
    /// for a `CarbonEvents` never given to one.
    fn drop(&mut self) {
        self.remove_handler();
    }
}

/// A center on the application target whose presses run `run` with the
/// action, synchronously in the handler, as Swift's `fire` does. The
/// handler holds the center weakly.
pub fn center<A: Clone + 'static>(run: impl Fn(A) + 'static) -> Rc<RefCell<HotKeyCenter<A, CarbonEvents>>> {
    let slot: Rc<RefCell<Weak<RefCell<HotKeyCenter<A, CarbonEvents>>>>> = Rc::new(RefCell::new(Weak::new()));
    let seen = slot.clone();
    let sink: PressSink = Box::new(move |pressed| {
        let Some(center) = seen.borrow().upgrade() else { return EVENT_NOT_HANDLED_ERR };
        // The borrow ends before the action, which may bind or release chords.
        let answer = center.borrow().handle(pressed);
        match answer {
            Ok(action) => {
                run(action);
                NO_ERR
            }
            Err(status) => status,
        }
    });
    let center = Rc::new(RefCell::new(HotKeyCenter::new(CarbonEvents::new(sink))));
    *slot.borrow_mut() = Rc::downgrade(&center);
    center
}

/// A hot key press made by hand and sent to the application target of this
/// process, as the window server's would come: for the tests and the
/// selftest. The handler's answer.
pub fn press(id: u32, signature: u32) -> OsStatus {
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn CreateEvent(alloc: *const c_void, class: u32, kind: u32, when: f64, flags: u32, out: *mut EventRef) -> OsStatus;
        fn SetEventParameter(event: EventRef, name: u32, kind: u32, size: usize, data: *const c_void) -> OsStatus;
        fn SendEventToEventTarget(event: EventRef, target: EventTargetRef) -> OsStatus;
        fn ReleaseEvent(event: EventRef);
    }
    unsafe {
        let mut event: EventRef = std::ptr::null_mut();
        let made = CreateEvent(std::ptr::null(), K_EVENT_CLASS_KEYBOARD, K_EVENT_HOT_KEY_PRESSED, 0.0, 0, &mut event);
        if made != NO_ERR || event.is_null() {
            return EVENT_NOT_HANDLED_ERR;
        }
        let hk = EventHotKeyID { signature, id };
        SetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::mem::size_of::<EventHotKeyID>(),
            &hk as *const EventHotKeyID as *const c_void,
        );
        let status = SendEventToEventTarget(event, GetApplicationEventTarget());
        ReleaseEvent(event);
        status
    }
}

#[cfg(test)]
mod tests {
    //! HotKeyCenterTests.swift through Carbon itself (macOS only): a hot
    //! key event made by hand and sent to the application target reaches
    //! the action, as the window server's would.
    use super::*;
    use crate::launcher::hotkeys::SIGNATURE;

    fn recording() -> (Rc<RefCell<Vec<&'static str>>>, Rc<RefCell<HotKeyCenter<&'static str, CarbonEvents>>>) {
        let fired = Rc::new(RefCell::new(Vec::new()));
        let f = fired.clone();
        (fired, center(move |a| f.borrow_mut().push(a)))
    }

    #[test]
    fn a_press_reaches_its_action() {
        let (fired, center) = recording();
        assert_eq!(center.borrow().install_status(), NO_ERR);
        let a = center.borrow_mut().add("a");
        let b = center.borrow_mut().add("b");
        assert_eq!(press(b, SIGNATURE), NO_ERR);
        assert_eq!(press(a, SIGNATURE), NO_ERR);
        assert_eq!(*fired.borrow(), ["b", "a"]);
    }

    #[test]
    fn other_signatures_and_unknown_ids_pass_through() {
        let (fired, center) = recording();
        let a = center.borrow_mut().add("a");
        assert_ne!(press(a, 0x4F54_4852), NO_ERR);
        assert_ne!(press(a + 100, SIGNATURE), NO_ERR);
        center.borrow_mut().unregister(a);
        assert_ne!(press(a, SIGNATURE), NO_ERR);
        assert!(fired.borrow().is_empty());
    }

    #[test]
    fn a_gone_center_leaves_no_handler() {
        let (fired, center) = recording();
        let a = center.borrow_mut().add("a");
        let gone = Rc::downgrade(&center);
        drop(center);
        assert!(gone.upgrade().is_none());
        assert_ne!(press(a, SIGNATURE), NO_ERR);
        assert!(fired.borrow().is_empty());
    }

    #[test]
    fn a_real_chord_registers_and_releases() {
        let (_fired, center) = recording();
        // Control-Option-Shift-Command-F19 (kVK_F19 is 80): a chord nothing
        // else holds.
        let mods = 0x0100 | 0x0200 | 0x0800 | 0x1000;
        let id = center.borrow_mut().register(80, mods, "f19").expect("registered");
        center.borrow_mut().unregister(id);
    }
}
