//! Accessibility (ApplicationServices): whether this process is trusted,
//! the prompt, the AXValue round trip and the focused window of an app
//! (LoupeLauncher/WindowMover.swift), the front window's title
//! (AskBoxWatch.swift's `windowTitle`), and the permission report's check
//! (LoupeKit/PermissionReport.swift).

use std::ffi::c_void;

use objc2_foundation::NSString;

use super::cf::{self, bridge, CFTypeID, CFTypeRef, Owned};
use super::logger::{Level, Logger};
use crate::launcher::snap_layout::Rect;
use crate::launcher::window_mover::{FrameSettable, Window};
use crate::procs::permission_report::{self, PermissionCheck};

type AXError = i32;
const AX_SUCCESS: AXError = 0;
/// `kAXValueCGPointType` and `kAXValueCGSizeType`.
const AX_VALUE_CG_POINT: u32 = 1;
const AX_VALUE_CG_SIZE: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(element: CFTypeRef, attribute: CFTypeRef, value: *mut CFTypeRef) -> AXError;
    fn AXUIElementSetAttributeValue(element: CFTypeRef, attribute: CFTypeRef, value: CFTypeRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> AXError;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetType(value: CFTypeRef) -> u32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> u8;
    fn AXValueGetTypeID() -> CFTypeID;
}

/// `AXIsProcessTrusted()`: what macOS applies to this process now.
pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

/// `AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt: true])`:
/// shows the system's prompt when the process is not trusted. The answer
/// is ignored, as Swift's `_ =` does.
pub fn prompt_for_trust() {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [cf::kCFBooleanTrue];
        let options = cf::CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const cf::kCFTypeDictionaryKeyCallBacks,
            &raw const cf::kCFTypeDictionaryValueCallBacks,
        );
        let options = Owned::from_create(options);
        AXIsProcessTrustedWithOptions(options.as_ref().map_or(std::ptr::null(), Owned::as_ptr));
    }
}

/// The permission report's check, against this process.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemPermissions;

impl PermissionCheck for SystemPermissions {
    fn accessibility(&self) -> bool {
        is_trusted()
    }
}

/// `PermissionReport.log(subsystem:)`: the line, under category
/// Permissions at notice level, its value public.
pub fn log_permission_report(subsystem: &str) {
    Logger::new(subsystem, permission_report::CATEGORY).log_public(Level::Notice, &permission_report::line(&SystemPermissions));
}

// MARK: - AXValue

/// A CGPoint or CGSize: two doubles.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pair(pub f64, pub f64);

/// `WindowMover.value(_: CGPoint)`.
pub fn point_value(x: f64, y: f64) -> Option<Owned> {
    let p = Pair(x, y);
    unsafe { Owned::from_create(AXValueCreate(AX_VALUE_CG_POINT, &p as *const Pair as *const c_void)) }
}

/// `WindowMover.value(_: CGSize)`.
pub fn size_value(width: f64, height: f64) -> Option<Owned> {
    let s = Pair(width, height);
    unsafe { Owned::from_create(AXValueCreate(AX_VALUE_CG_SIZE, &s as *const Pair as *const c_void)) }
}

fn read(value: &Owned, kind: u32) -> Option<Pair> {
    let mut out = Pair::default();
    let ok = unsafe {
        AXValueGetType(value.as_ptr()) == kind
            && AXValueGetValue(value.as_ptr(), kind, &mut out as *mut Pair as *mut c_void) != 0
    };
    ok.then_some(out)
}

/// `WindowMover.point`: None unless the value holds a point.
pub fn point(value: &Owned) -> Option<Pair> {
    read(value, AX_VALUE_CG_POINT)
}

/// `WindowMover.size`: None unless the value holds a size.
pub fn size(value: &Owned) -> Option<Pair> {
    read(value, AX_VALUE_CG_SIZE)
}

// MARK: - Elements

fn copy_attribute(element: &Owned, attribute: &str) -> Option<Owned> {
    let name = NSString::from_str(attribute);
    let mut value: CFTypeRef = std::ptr::null();
    let status = unsafe { AXUIElementCopyAttributeValue(element.as_ptr(), bridge(&*name), &mut value) };
    let value = unsafe { Owned::from_create(value) };
    if status == AX_SUCCESS { value } else { None }
}

fn application(pid: i32) -> Option<Owned> {
    unsafe { Owned::from_create(AXUIElementCreateApplication(pid)) }
}

fn focused_window_element(app: &Owned) -> Option<Owned> {
    copy_attribute(app, "AXFocusedWindow").filter(|w| w.type_id() == unsafe { AXUIElementGetTypeID() })
}

/// `WindowMover.focusedWindow(of:)`.
pub fn focused_window(pid: i32) -> Option<AxWindow> {
    focused_window_element(&application(pid)?).map(|element| AxWindow { element })
}

/// A window as Accessibility reaches it (Swift's `AXWindow`).
pub struct AxWindow {
    element: Owned,
}

impl AxWindow {
    fn value(&self, attribute: &str) -> Option<Owned> {
        copy_attribute(&self.element, attribute).filter(|v| v.type_id() == unsafe { AXValueGetTypeID() })
    }

    fn set(&self, attribute: &str, value: Option<Owned>) -> bool {
        let Some(v) = value else { return false };
        let name = NSString::from_str(attribute);
        unsafe { AXUIElementSetAttributeValue(self.element.as_ptr(), bridge(&*name), v.as_ptr()) == AX_SUCCESS }
    }
}

impl FrameSettable for AxWindow {
    fn set_size(&mut self, width: f64, height: f64) -> bool {
        self.set("AXSize", size_value(width, height))
    }
    fn set_position(&mut self, x: f64, y: f64) -> bool {
        self.set("AXPosition", point_value(x, y))
    }
}

impl Window for AxWindow {
    fn frame(&self) -> Option<Rect> {
        let p = point(&self.value("AXPosition")?)?;
        let s = size(&self.value("AXSize")?)?;
        Some(Rect::new(p.0, p.1, s.0, s.1))
    }
}

/// AskBoxWatch's `windowTitle(pid:)`: None without the grant, else the
/// app's focused window's title, with Accessibility's messaging timeout at
/// half a second so a hung app does not hold the read.
pub fn window_title(pid: i32) -> Option<String> {
    if !is_trusted() {
        return None;
    }
    let app = application(pid)?;
    unsafe { AXUIElementSetMessagingTimeout(app.as_ptr(), 0.5) };
    let window = focused_window_element(&app)?;
    copy_attribute(&window, "AXTitle")?.to_string()
}

/// The ask box's [`crate::askbox::watch::WindowTitles`].
#[derive(Clone, Copy, Debug, Default)]
pub struct AxWindowTitles;

impl crate::askbox::watch::WindowTitles for AxWindowTitles {
    fn window_title(&self, pid: i32) -> Option<String> {
        window_title(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // WindowMoverTests.testAccessibilityValuesRoundTrip, through the real
    // AXValue calls (macOS only).
    #[test]
    fn accessibility_values_round_trip() {
        let (p, s) = (Pair(245.0, -99.0), Pair(980.0, 923.0));
        assert_eq!(point_value(p.0, p.1).as_ref().and_then(point), Some(p));
        assert_eq!(size_value(s.0, s.1).as_ref().and_then(size), Some(s));
        // A size is never read as a point.
        assert_eq!(size_value(s.0, s.1).as_ref().and_then(point), None);
    }
}
