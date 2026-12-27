//! `error.localizedDescription` for a file write made with the standard
//! library: the Cocoa error FileManager throws for the same system error,
//! which Foundation words in the user's language.

use std::path::Path;

use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSError, NSString};

/// Foundation's file write error codes (FoundationErrors.h).
const NO_SUCH_FILE: isize = 4;
const WRITE_UNKNOWN: isize = 512;
const WRITE_NO_PERMISSION: isize = 513;
const WRITE_FILE_EXISTS: isize = 516;
const WRITE_OUT_OF_SPACE: isize = 640;
const WRITE_VOLUME_READ_ONLY: isize = 642;

/// The Cocoa code of a failed write's errno.
fn cocoa_code(errno: Option<i32>) -> isize {
    match errno {
        Some(libc::ENOENT) => NO_SUCH_FILE,
        Some(libc::EACCES | libc::EPERM) => WRITE_NO_PERMISSION,
        Some(libc::EEXIST) => WRITE_FILE_EXISTS,
        Some(libc::ENOSPC | libc::EDQUOT) => WRITE_OUT_OF_SPACE,
        Some(libc::EROFS) => WRITE_VOLUME_READ_ONLY,
        _ => WRITE_UNKNOWN,
    }
}

pub fn write_failure(path: &Path, errno: Option<i32>) -> String {
    let key = NSString::from_str("NSFilePath");
    let value = NSString::from_str(&path.to_string_lossy());
    let info = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[value.as_ref()]);
    let domain = NSString::from_str("NSCocoaErrorDomain");
    let e = unsafe { NSError::errorWithDomain_code_userInfo(&domain, cocoa_code(errno), Some(&info)) };
    e.localizedDescription().to_string()
}
