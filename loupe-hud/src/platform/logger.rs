//! `os.Logger`: a subsystem and category, and a line at a level. Through
//! the C shim `os_log_shim.c` (see build.rs).

use std::ffi::{c_void, CString};

unsafe extern "C" {
    fn loupe_os_log_create(subsystem: *const i8, category: *const i8) -> *mut c_void;
    fn loupe_os_log_write(log: *mut c_void, kind: u8, is_public: i32, message: *const i8);
}

/// Swift's Logger levels, as `os_log_type_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Debug,
    Info,
    /// `notice` and `log`: the default type.
    Notice,
    Error,
    Fault,
}

impl Level {
    fn os_log_type(self) -> u8 {
        match self {
            Level::Notice => 0x00,
            Level::Info => 0x01,
            Level::Debug => 0x02,
            Level::Error => 0x10,
            Level::Fault => 0x11,
        }
    }
}

impl From<crate::launcher::app::Level> for Level {
    fn from(l: crate::launcher::app::Level) -> Self {
        match l {
            crate::launcher::app::Level::Info => Level::Info,
            crate::launcher::app::Level::Notice => Level::Notice,
            crate::launcher::app::Level::Error => Level::Error,
        }
    }
}

/// Whether the message shows in the log or reads `<private>`. Swift marks
/// a value `privacy: .public`; an interpolated string left unmarked is
/// private, and a line that is all literal text is public.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    Public,
    Private,
}

pub struct Logger {
    log: *mut c_void,
}

// SAFETY: an os_log_t may be used from any thread.
unsafe impl Send for Logger {}
unsafe impl Sync for Logger {}

/// A NUL inside a message would cut it; it is written as U+FFFD instead.
fn c_text(s: &str) -> CString {
    CString::new(s.replace('\0', "\u{FFFD}")).expect("no NUL left")
}

impl Logger {
    /// `Logger(subsystem:category:)`. The handle lives as long as the
    /// process, as os_log's own handles do.
    pub fn new(subsystem: &str, category: &str) -> Self {
        let (s, c) = (c_text(subsystem), c_text(category));
        Self { log: unsafe { loupe_os_log_create(s.as_ptr(), c.as_ptr()) } }
    }

    pub fn write(&self, level: Level, privacy: Privacy, message: &str) {
        let m = c_text(message);
        unsafe { loupe_os_log_write(self.log, level.os_log_type(), (privacy == Privacy::Public) as i32, m.as_ptr()) }
    }

    /// A line shown in full. Named for its privacy so a caller cannot write
    /// a private value publicly by default: use it only when Swift's line
    /// is literal text, or every value in it is a number or is marked
    /// `privacy: .public`; otherwise [`Logger::write`] with
    /// [`Privacy::Private`].
    pub fn log_public(&self, level: Level, message: &str) {
        self.write(level, Privacy::Public, message)
    }
}
