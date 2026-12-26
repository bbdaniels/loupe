//! The screen cover's power and session calls (LoupeHUD/Services/
//! ScreenCoverService.swift: `SleepAssertionBox` and `screenIsLocked`).
//! The rest of [`crate::system::screen_cover::CoverSystem`] (the cover
//! windows, the event tap, `LAContext`) waits for the app shell.

use objc2_foundation::NSString;

use super::cf::{bridge, Owned, CFTypeRef};
use super::logger::{Level, Logger};

type IOReturn = i32;
type AssertionId = u32;
const IO_RETURN_SUCCESS: IOReturn = 0;
/// `kIOPMAssertionLevelOn`.
const LEVEL_ON: u32 = 255;
/// `kIOPMUserActiveLocal`.
const USER_ACTIVE_LOCAL: u32 = 0;
/// `kIOPMAssertionTypeNoDisplaySleep`.
const NO_DISPLAY_SLEEP: &str = "NoDisplaySleepAssertion";

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPMAssertionCreateWithName(kind: CFTypeRef, level: u32, name: CFTypeRef, id: *mut AssertionId) -> IOReturn;
    fn IOPMAssertionDeclareUserActivity(name: CFTypeRef, kind: u32, id: *mut AssertionId) -> IOReturn;
    fn IOPMAssertionRelease(id: AssertionId) -> IOReturn;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
}

fn logger() -> Logger {
    Logger::new("com.bbdaniels.loupe.hud", "ScreenCover")
}

/// `SleepAssertionBox`: the no-display-sleep assertion, released on drop.
#[derive(Debug, Default)]
pub struct SleepAssertion {
    assertion: AssertionId,
    /// Kept and passed back on each declaration, as Swift does; never
    /// released (macOS lets the activity assertion time out on its own).
    activity: AssertionId,
    active: bool,
}

impl SleepAssertion {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn prevent(&mut self, reason: &str) {
        if self.active {
            return;
        }
        let kind = NSString::from_str(NO_DISPLAY_SLEEP);
        let name = NSString::from_str(reason);
        let result = unsafe { IOPMAssertionCreateWithName(bridge(&*kind), LEVEL_ON, bridge(&*name), &mut self.assertion) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("Display-sleep assertion failed: {result}"));
            return;
        }
        self.active = true;
    }

    /// The display assertion alone does not defeat the screensaver idle
    /// timer; declaring user activity does.
    pub fn declare_user_activity(&mut self) {
        let name = NSString::from_str("LoupeHUD screen cover");
        let result = unsafe { IOPMAssertionDeclareUserActivity(bridge(&*name), USER_ACTIVE_LOCAL, &mut self.activity) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("DeclareUserActivity failed: {result}"));
        }
    }

    pub fn release(&mut self) {
        if !self.active {
            return;
        }
        let result = unsafe { IOPMAssertionRelease(self.assertion) };
        if result != IO_RETURN_SUCCESS {
            logger().log_public(Level::Error, &format!("Failed to release display-sleep assertion: {result}"));
        }
        // Swift clears the flag even when the release failed.
        self.active = false;
    }
}

impl Drop for SleepAssertion {
    fn drop(&mut self) {
        self.release()
    }
}

/// `CGSSessionScreenIsLocked` in the current session's dictionary; false
/// when there is no session or the key is missing or not a boolean.
pub fn screen_is_locked() -> bool {
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    let Some(session) = (unsafe { Owned::from_create(session) }) else { return false };
    let key = NSString::from_str("CGSSessionScreenIsLocked");
    let value = unsafe { super::cf::CFDictionaryGetValue(session.as_ptr(), bridge(&*key)) };
    super::cf::as_bool(value).unwrap_or(false)
}
