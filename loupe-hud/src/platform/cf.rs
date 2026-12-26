//! The few CoreFoundation calls the C frameworks here need, declared by
//! hand, and an owned reference that releases on drop. Foundation objects
//! are toll-free bridged, so an `NSString` is passed where a `CFStringRef`
//! is asked for.

use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSNumber, NSString};

pub type CFTypeRef = *const c_void;
pub type CFTypeID = usize;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFTypeDictionaryKeyCallBacks: c_void;
    pub static kCFTypeDictionaryValueCallBacks: c_void;
}

/// A CoreFoundation object this side owns (a Create or Copy result).
pub struct Owned(CFTypeRef);

impl Owned {
    /// Takes ownership of a +1 reference; None for NULL.
    ///
    /// # Safety
    /// `r` is NULL or a CoreFoundation object the caller owns.
    pub unsafe fn from_create(r: CFTypeRef) -> Option<Self> {
        if r.is_null() { None } else { Some(Self(r)) }
    }

    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }

    pub fn type_id(&self) -> CFTypeID {
        unsafe { CFGetTypeID(self.0) }
    }

    /// The object as the NSString it is bridged to, when it is a CFString.
    pub fn to_string(&self) -> Option<String> {
        if self.type_id() != unsafe { CFStringGetTypeID() } {
            return None;
        }
        // SAFETY: a CFString is an NSString; retaining it as one is the
        // toll-free bridge.
        let s: Option<Retained<NSString>> = unsafe { Retained::retain(self.0 as *mut NSString) };
        s.map(|s| s.to_string())
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

// SAFETY: the CoreFoundation objects held here (AXUIElement, AXValue,
// CFString) are immutable and may be retained and released on any thread.
unsafe impl Send for Owned {}

/// A Foundation object as the CoreFoundation reference it bridges to.
pub fn bridge<T: ?Sized + objc2::Message>(obj: &T) -> CFTypeRef {
    obj as *const T as *const AnyObject as CFTypeRef
}

/// A Foundation object read as Swift's `as? Bool`: an NSNumber (a
/// CFBoolean or a CFNumber, both bridged to it) of exactly 1 or 0
/// ([`crate::procs::number_as_bool`]); None for any other object.
pub fn object_as_bool(object: &AnyObject) -> Option<bool> {
    let n = object.downcast_ref::<NSNumber>()?;
    crate::procs::number_as_bool(n.doubleValue())
}

/// A borrowed CF value read as Swift's `as? Bool`; None for null.
pub fn as_bool(value: CFTypeRef) -> Option<bool> {
    // SAFETY: a CF object is the Foundation object it bridges to, and the
    // caller's reference outlives this call.
    let object = unsafe { (value as *const AnyObject).as_ref() }?;
    object_as_bool(object)
}
