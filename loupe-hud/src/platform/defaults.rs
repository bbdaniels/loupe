//! `UserDefaults`, standard or a named suite, for both `Defaults` traits:
//! the vault settings and secrets vault flag ([`crate::vault::access::Defaults`])
//! and the Launcher's frecency store ([`crate::launcher::matcher::Defaults`]).

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_foundation::{NSData, NSNumber, NSString, NSUserDefaults};

pub struct UserDefaults {
    inner: Retained<NSUserDefaults>,
}

// SAFETY: NSUserDefaults is documented as thread safe.
unsafe impl Send for UserDefaults {}
unsafe impl Sync for UserDefaults {}

impl UserDefaults {
    /// `UserDefaults.standard`: the app's own domain.
    pub fn standard() -> Self {
        Self { inner: NSUserDefaults::standardUserDefaults() }
    }

    /// `UserDefaults(suiteName:)`; None when Foundation refuses the name
    /// (the app's own bundle id, or NSGlobalDomain).
    pub fn suite(name: &str) -> Option<Self> {
        let inner = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&NSString::from_str(name)))?;
        Some(Self { inner })
    }

    fn set_object(&self, key: &str, value: &AnyObject) {
        unsafe { self.inner.setObject_forKey(Some(value), &NSString::from_str(key)) }
    }
}

/// `object as? Bool`: a Boolean, or a number that is exactly 0 or 1 (an
/// NSNumber bridges to Bool only then); anything else is None.
fn as_bool(object: Retained<AnyObject>) -> Option<bool> {
    let n = object.downcast::<NSNumber>().ok()?;
    let v = n.doubleValue();
    if v == 1.0 {
        Some(true)
    } else if v == 0.0 {
        Some(false)
    } else {
        None
    }
}

impl crate::vault::access::Defaults for UserDefaults {
    fn bool(&self, key: &str) -> bool {
        self.inner.boolForKey(&NSString::from_str(key))
    }
    fn bool_object(&self, key: &str) -> Option<bool> {
        self.inner.objectForKey(&NSString::from_str(key)).and_then(as_bool)
    }
    fn set_bool(&mut self, key: &str, value: bool) {
        self.inner.setBool_forKey(value, &NSString::from_str(key))
    }
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        self.inner.dataForKey(&NSString::from_str(key)).map(|d| d.to_vec())
    }
    fn set_data(&mut self, key: &str, value: Vec<u8>) {
        self.set_object(key, &NSData::with_bytes(&value))
    }
    /// `string(forKey:)`, which also answers a stored number as its text.
    fn string(&self, key: &str) -> Option<String> {
        self.inner.stringForKey(&NSString::from_str(key)).map(|s| s.to_string())
    }
    fn set_string(&mut self, key: &str, value: &str) {
        self.set_object(key, &NSString::from_str(value))
    }
    fn remove(&mut self, key: &str) {
        self.inner.removeObjectForKey(&NSString::from_str(key))
    }
}

impl crate::launcher::matcher::Defaults for UserDefaults {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        crate::vault::access::Defaults::data(self, key)
    }
    fn set_data(&mut self, key: &str, data: Vec<u8>) {
        crate::vault::access::Defaults::set_data(self, key, data)
    }
}
