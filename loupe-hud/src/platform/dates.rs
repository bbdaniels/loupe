//! [`LocaleDates`] on Foundation: a fresh formatter per string, in the
//! current locale, calendar and time zone, as each Swift site makes its own
//! (`DateFormatter()`, `RelativeDateTimeFormatter()`). Formatting with an
//! unshared formatter is safe on any thread.
//!
//! `Date.formatted(date: .abbreviated, time: .shortened)` is Swift's
//! FormatStyle, which has no Objective-C form; it is made here with
//! `DateFormatter`'s `.medium` date and `.short` time, which en_US writes the
//! same ("Dec 26, 2026 at 3:04 PM"). Other locales may differ in detail
//! between the two.

use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle, NSRelativeDateTimeFormatter, NSRelativeDateTimeFormatterUnitsStyle, NSString};

use crate::dates::LocaleDates;

pub struct FoundationDates;

fn date(t: f64) -> objc2::rc::Retained<NSDate> {
    NSDate::dateWithTimeIntervalSince1970(t)
}

fn styled(date_style: NSDateFormatterStyle, time_style: NSDateFormatterStyle, t: f64) -> String {
    let f = NSDateFormatter::new();
    f.setDateStyle(date_style);
    f.setTimeStyle(time_style);
    f.stringFromDate(&date(t)).to_string()
}

impl LocaleDates for FoundationDates {
    fn pattern(&self, format: &str, t: f64) -> String {
        let f = NSDateFormatter::new();
        f.setDateFormat(Some(&NSString::from_str(format)));
        f.stringFromDate(&date(t)).to_string()
    }

    fn full_date(&self, t: f64) -> String {
        styled(NSDateFormatterStyle::FullStyle, NSDateFormatterStyle::NoStyle, t)
    }

    fn abbreviated_date_short_time(&self, t: f64) -> String {
        styled(NSDateFormatterStyle::MediumStyle, NSDateFormatterStyle::ShortStyle, t)
    }

    fn relative_abbreviated(&self, d: f64, now: f64) -> String {
        let f = NSRelativeDateTimeFormatter::new();
        f.setUnitsStyle(NSRelativeDateTimeFormatterUnitsStyle::Abbreviated);
        f.localizedStringForDate_relativeToDate(&date(d), &date(now)).to_string()
    }
}

/// Installs Foundation's formatters for the HUD's strings.
pub fn install() {
    crate::dates::install(Box::new(FoundationDates));
}
