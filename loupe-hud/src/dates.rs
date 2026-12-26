//! The date and time strings Swift makes with formatters in the user's
//! locale (slice D1): `DateFormatter` with a `dateFormat` or a `dateStyle`,
//! `Date.formatted(date:time:)` and `RelativeDateTimeFormatter`. The HUD
//! installs Foundation's at launch (`platform/dates.rs`), so its strings
//! follow the Mac's locale, calendar and time zone as Swift's do. Where none
//! is installed (the tests, on Linux and on the Mac alike) each site keeps
//! its plain English form, the strings an en_US Mac shows, and the tests
//! pin those.
//!
//! The formats Swift fixes to en_US_POSIX (file names read back, ISO dates,
//! the iMac session names) are not here: they never followed the locale.

use std::sync::OnceLock;

/// Foundation's formatters, in the current locale, calendar and time zone.
/// `t` is seconds since 1970.
pub trait LocaleDates: Send + Sync {
    /// `DateFormatter()` with `dateFormat = format`.
    fn pattern(&self, format: &str, t: f64) -> String;
    /// `DateFormatter()` with `dateStyle = .full`.
    fn full_date(&self, t: f64) -> String;
    /// `Date.formatted(date: .abbreviated, time: .shortened)`.
    fn abbreviated_date_short_time(&self, t: f64) -> String;
    /// `RelativeDateTimeFormatter()` with `unitsStyle = .abbreviated`:
    /// `localizedString(for: date, relativeTo: now)`.
    fn relative_abbreviated(&self, date: f64, now: f64) -> String;
}

/// The ICU skeleton of `Date.FormatStyle(date: .abbreviated, time:
/// .shortened)`, field by field as swift-foundation writes them: the year
/// in default digits (`y`), the month abbreviated (`MMM`), the day in
/// default digits (`d`), the hour in the locale's own cycle with an
/// abbreviated day period (`j`), the minute in two digits (`mm`).
pub const ABBREVIATED_DATE_SHORT_TIME: &str = "yMMMdjmm";

static INSTALLED: OnceLock<Box<dyn LocaleDates>> = OnceLock::new();

/// Sets the formatters for the life of the process; a second call is
/// ignored.
pub fn install(dates: Box<dyn LocaleDates>) {
    let _ = INSTALLED.set(dates);
}

/// The installed formatters, or None for the plain English forms.
pub fn installed() -> Option<&'static dyn LocaleDates> {
    #[cfg(test)]
    if let Some(d) = THIS_THREAD.with(|t| t.get()) {
        return Some(d);
    }
    INSTALLED.get().map(|b| b.as_ref())
}

#[cfg(test)]
thread_local! {
    static THIS_THREAD: std::cell::Cell<Option<&'static dyn LocaleDates>> = const { std::cell::Cell::new(None) };
}

/// For a test: `dates` stand in for Foundation's on this thread alone, so
/// a site's locale form can be pinned without touching the other tests.
#[cfg(test)]
pub fn install_on_this_thread(dates: Box<dyn LocaleDates>) {
    THIS_THREAD.with(|t| t.set(Some(Box::leak(dates))));
}

/// `format` through the installed formatter, else `english()`.
pub fn pattern_or(format: &str, t: f64, english: impl FnOnce() -> String) -> String {
    installed().map(|d| d.pattern(format, t)).unwrap_or_else(english)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_abbreviated_date_and_short_time_skeleton_has_each_field_once_in_swifts_widths() {
        // FormatStyle's fields, not DateFormatter's `.medium` and `.short`
        // styles: no style names, every field once, the hour the locale's.
        let s = ABBREVIATED_DATE_SHORT_TIME;
        let runs: Vec<String> = s.chars().fold(Vec::<String>::new(), |mut v, c| {
            match v.last_mut() {
                Some(r) if r.ends_with(c) => r.push(c),
                _ => v.push(c.to_string()),
            }
            v
        });
        assert_eq!(runs, ["y", "MMM", "d", "j", "mm"]);
    }

    #[test]
    fn without_an_installed_formatter_the_english_form_is_used() {
        assert!(installed().is_none());
        assert_eq!(pattern_or("MMM d", 0.0, || "Jan 1".to_string()), "Jan 1");
    }
}
