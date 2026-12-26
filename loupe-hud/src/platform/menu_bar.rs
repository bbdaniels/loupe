//! `AssessmentModeRestrictor`'s Objective-C half
//! (LoupeHUD/Services/MenuBarHiding.swift): MenuBarClientCore, resolved at
//! run time so a macOS that moves or drops it reads as unavailable rather
//! than failing to launch. This is the [`AssessmentFramework`] that
//! [`AssessmentModeRestrictor`](crate::system::menu_bar_hiding::AssessmentModeRestrictor)
//! drives; the race against the 3 second timeout, the main-queue hops and
//! the held handle are there.
//!
//! Two lookups differ in form from Swift's, not in what they find:
//! `NSClassFromString(...) as? NSObject.Type` is `objc_getClass` here
//! ([`AnyClass::get`]; both classes are NSObject subclasses in the
//! framework), and Swift's calls through the IMPs it fetched with
//! `instanceMethod(for:)` are ordinary message sends of the same
//! selectors. Swift's `classes.assertion.init()` is not optional, so a nil
//! from `init` traps there; here it panics, which the main queue's job
//! guard catches.
//!
//! Nothing here runs in a selftest: resolving the classes `dlopen`s a
//! private framework, and activating asks MenuBarAgent to hide the bar.

use std::sync::{Mutex, OnceLock};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel};
use objc2_foundation::{NSArray, NSError, NSNumber, NSString};

use crate::system::menu_bar_hiding::{AssessmentAssertion, AssessmentFramework};

/// `frameworkPath`.
const FRAMEWORK_PATH: &std::ffi::CStr = c"/System/Library/PrivateFrameworks/MenuBarClientCore.framework/MenuBarClientCore";

#[derive(Clone, Copy)]
struct Classes {
    configuration: &'static AnyClass,
    assertion: &'static AnyClass,
}

/// Swift's `static let classes`: resolved once, on first use.
fn classes() -> Option<Classes> {
    static CLASSES: OnceLock<Option<Classes>> = OnceLock::new();
    *CLASSES.get_or_init(|| {
        if unsafe { libc::dlopen(FRAMEWORK_PATH.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) }.is_null() {
            return None;
        }
        let configuration = AnyClass::get(c"MBAssessmentModeConfiguration")?;
        let assertion = AnyClass::get(c"MBAssessmentModeAssertion")?;
        let answers = configuration.responds_to(sel!(initWithAllowedSystemItems:allowedBundleIdentifiers:))
            && assertion.responds_to(sel!(activateWithConfiguration:completionHandler:))
            && assertion.responds_to(sel!(invalidate));
        answers.then_some(Classes { configuration, assertion })
    })
}

/// MenuBarClientCore, or nothing where this macOS lacks it.
#[derive(Clone, Copy)]
pub struct ClientCore {
    classes: Option<Classes>,
}

impl ClientCore {
    /// `init()`: the framework's classes, loaded on first use.
    pub fn resolve() -> Self {
        Self { classes: classes() }
    }
}

/// One `MBAssessmentModeAssertion`. Swift calls `invalidate` on it from
/// the framework's answering thread and from the main queue alike; so does
/// the restrictor here.
pub struct Assertion(Retained<AnyObject>);

// SAFETY: as in Swift, the assertion is messaged from the framework's
// thread and the main one; MenuBarClientCore's assertion is an XPC handle
// that takes `invalidate` from any thread.
unsafe impl Send for Assertion {}
unsafe impl Sync for Assertion {}

impl AssessmentAssertion for Assertion {
    fn invalidate(&self) {
        let _: () = unsafe { msg_send![&*self.0, invalidate] };
    }
}

impl AssessmentFramework for ClientCore {
    type Configuration = Retained<AnyObject>;
    type Assertion = Assertion;

    fn is_available(&self) -> bool {
        self.classes.is_some()
    }

    fn configuration(&self, system: &[i64], bundles: &[String]) -> Option<Retained<AnyObject>> {
        let classes = self.classes?;
        // `NSNumber(value: Int)` each, and the identifiers as NSStrings:
        // both must be arrays, as the framework indexes into them.
        let numbers: Vec<Retained<NSNumber>> = system.iter().map(|&n| NSNumber::new_isize(n as isize)).collect();
        let strings: Vec<Retained<NSString>> = bundles.iter().map(|b| NSString::from_str(b)).collect();
        let numbers = NSArray::from_retained_slice(&numbers);
        let strings = NSArray::from_retained_slice(&strings);
        let allocated: Allocated<AnyObject> = unsafe { msg_send![classes.configuration, alloc] };
        unsafe { msg_send![allocated, initWithAllowedSystemItems: &*numbers, allowedBundleIdentifiers: &*strings] }
    }

    fn assertion(&self) -> Assertion {
        let classes = self.classes.expect("the restrictor asks for an assertion only when available");
        let allocated: Allocated<AnyObject> = unsafe { msg_send![classes.assertion, alloc] };
        Assertion(unsafe { msg_send![allocated, init] })
    }

    fn activate(&self, assertion: &Assertion, configuration: Retained<AnyObject>, completion: Box<dyn FnOnce(Option<String>) + Send>) {
        // The handler escapes and is called once; the slot makes a second
        // call (which the framework does not make) a no-op.
        let slot = Mutex::new(Some(completion));
        let handler = RcBlock::new(move |error: *mut NSError| {
            let Some(f) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
            let text = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            f(text);
        });
        let _: () = unsafe {
            msg_send![&*assertion.0, activateWithConfiguration: &*configuration, completionHandler: &*handler]
        };
    }
}
