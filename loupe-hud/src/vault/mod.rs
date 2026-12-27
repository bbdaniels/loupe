//! The vault (slice S3 of the parity checklist): access to the Obsidian
//! vault, its notes, its projects and their tasks, and the filing of
//! sessions under projects. Ported from helpers/LoupeHUD:
//! Services/ActiveTasks.swift, Services/VaultProjectTree.swift,
//! Services/VaultAccess.swift, Services/VaultManager.swift,
//! Services/VaultIngestService.swift, Services/VaultProjectService.swift,
//! Models/VaultSettings.swift and Models/NoteFile.swift.
//!
//! Plain types and no macOS dependency, so the tests run on Linux. What
//! needs a macOS interface (the open panel, security-scoped bookmarks,
//! UserDefaults, the FSEvents stream and the run loop timers) is left to the
//! panel; the decisions those effects rest on are here and tested.
//!
//! One divergence runs through every hand-written pattern in this module:
//! ICU's `\d` matches any Unicode decimal digit, and these match ASCII digits
//! only. Swift's `Int(_:)` parses ASCII digits only, so a non-ASCII digit
//! never made a valid date there either.

pub mod access;
pub mod active_tasks;
pub mod frontmatter;
pub mod ingest;
pub mod manager;
pub mod pane_color;
pub mod project;
pub mod resolver;
pub mod service;
pub mod tab_filing;
pub mod tree;

/// ICU's `\s` (NSRegularExpression): the White_Space property, which is
/// Rust's `char::is_whitespace` and the regex crate's `\s`. ICU's guide
/// writes `[\t\n\f\r\p{Z}]`, but its code builds the set from White_Space,
/// so U+000B and U+0085 are spaces too (ICU 78, probed 2026-12-26).
pub(crate) fn icu_space(c: char) -> bool {
    c.is_whitespace()
}

/// A line terminator to ICU's `.` and `$`.
fn icu_terminator(c: char) -> bool {
    matches!(c, '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// ICU `(.*)$` without multiline mode, from byte `from`: the text up to the
/// first line terminator, when `$` holds there (the end of the input, or
/// before one final terminator or a final "\r\n").
pub(crate) fn dot_star_dollar(s: &str, from: usize) -> Option<&str> {
    let rest = &s[from..];
    let k = rest.find(icu_terminator).unwrap_or(rest.len());
    let tail = &rest[k..];
    let ok = tail.is_empty() || tail == "\r\n" || tail.chars().count() == 1;
    ok.then(|| &rest[..k])
}

/// The byte index after the maximal run of ICU `\s` starting at `from`.
pub(crate) fn skip_icu_space(s: &str, from: usize) -> usize {
    from + s[from..].find(|c: char| !icu_space(c)).unwrap_or(s.len() - from)
}

/// `n` ASCII digits at byte `at` (see the module note on `\d`).
pub(crate) fn ascii_digits(s: &str, at: usize, n: usize) -> Option<i64> {
    let b = s.as_bytes();
    if at + n > b.len() || !b[at..at + n].iter().all(u8::is_ascii_digit) {
        return None;
    }
    s[at..at + n].parse().ok()
}

// MARK: - Calendar
//
// Foundation's `Calendar.current` and `DateFormatter` in the local time zone,
// read through the C library's `localtime_r` (the day and the UTC offset at
// an instant) as sessions::history::month_day does; a wall-clock reading is
// turned back into an instant by `instant_of_wall`. Dates are seconds since
// 1970.

pub const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];

/// A calendar day and its weekday (0 is Sunday).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub weekday: usize,
}

/// Which calendar's time zone a date is read in: the local one
/// (`Calendar.current`) or UTC, as a test passes a calendar in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Local,
    Utc,
}

fn local_tm(t: f64) -> Option<libc::tm> {
    let t = t.floor() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    ok.then_some(tm)
}

/// The calendar day `t` falls on in `zone`.
pub fn civil(t: f64, zone: Zone) -> Civil {
    match zone {
        Zone::Utc => {
            let days = (t / 86_400.0).floor() as i64;
            let (year, month, day) = crate::sessions::filing::civil_from_days(days);
            Civil { year, month, day, weekday: (days + 4).rem_euclid(7) as usize }
        }
        Zone::Local => match local_tm(t) {
            Some(tm) => Civil {
                year: tm.tm_year as i64 + 1900,
                month: tm.tm_mon as i64 + 1,
                day: tm.tm_mday as i64,
                weekday: tm.tm_wday.clamp(0, 6) as usize,
            },
            None => civil(t, Zone::Utc),
        },
    }
}

/// Days in a month of the proleptic Gregorian calendar.
pub fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// `DateComponents.isValidDate` for a year, month and day.
pub fn is_valid_date(year: i64, month: i64, day: i64) -> bool {
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

/// Midnight of a valid day in `zone` (`Calendar.date(from:)`); nil for an
/// impossible day, which Foundation would roll over and the callers skip.
pub fn midnight(year: i64, month: i64, day: i64, zone: Zone) -> Option<f64> {
    if !is_valid_date(year, month, day) {
        return None;
    }
    match zone {
        Zone::Utc => Some(crate::sessions::filing::days_from_civil(year, month, day) as f64 * 86_400.0),
        // Not `mktime`: what it does with a midnight a change of offset
        // skips (as where daylight time starts at midnight) differs between
        // C libraries, and the tzcode one the Mac has may answer -1.
        Zone::Local => {
            let wall = crate::sessions::filing::days_from_civil(year, month, day) * 86_400;
            Some(instant_of_wall(wall, &|t| utc_offset(t, Zone::Local)) as f64)
        }
    }
}

/// The zone's offset from UTC at the instant `t` (whole seconds since
/// 1970), in seconds east.
pub fn utc_offset(t: i64, zone: Zone) -> i64 {
    match zone {
        Zone::Utc => 0,
        Zone::Local => local_tm(t as f64).map(|tm| tm.tm_gmtoff as i64).unwrap_or(0),
    }
}

/// The instant a wall-clock reading names, in a zone whose offset at each
/// instant is `offset_at`. `wall` is the reading counted as seconds since
/// 1970 as if it were UTC. As Foundation's calendar resolves one: a reading
/// that occurs twice (when clocks go back) is its first occurrence, and one
/// a change skips (when clocks go forward) is moved forward by the gap, so
/// a skipped midnight is the first instant of the day that exists.
pub fn instant_of_wall(wall: i64, offset_at: &dyn Fn(i64) -> i64) -> i64 {
    // The reading's instants lie within 14 hours of `wall`, so the offsets a
    // day either side are the ones before and after any change between them
    // (no zone changes its offset twice in two days).
    let (before, after) = (offset_at(wall - 86_400), offset_at(wall + 86_400));
    let fits = |t: i64| t + offset_at(t) == wall;
    let (first, second) = (wall - before, wall - after);
    match (fits(first), fits(second)) {
        (true, true) => first.min(second),
        (false, true) => second,
        // In a gap, read with the offset before the change: that lands as
        // far past the change as the reading is past its start.
        _ => first,
    }
}

/// `Calendar.current.startOfDay(for:)`.
pub fn start_of_day(t: f64) -> f64 {
    let c = civil(t, Zone::Local);
    midnight(c.year, c.month, c.day, Zone::Local).unwrap_or(t)
}

/// `Calendar.current.isDateInToday(date)` with today read off `now`.
pub fn same_local_day(date: f64, now: f64) -> bool {
    let (a, b) = (civil(date, Zone::Local), civil(now, Zone::Local));
    (a.year, a.month, a.day) == (b.year, b.month, b.day)
}

/// `yyyy-MM-dd` of `t` in the local time zone.
pub fn local_ymd(t: f64) -> String {
    let c = civil(t, Zone::Local);
    format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
}

/// The current time, seconds since 1970.
pub fn now() -> f64 {
    crate::sessions::system_time_secs(std::time::SystemTime::now())
}

/// `FileManager.write(atomically: true)`: written to a temporary file beside
/// the target, then renamed over it.
pub(crate) fn write_atomically(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zone three hours behind UTC that moves to two hours behind at
    /// `change` (as São Paulo did at midnight, 2018-11-04).
    fn spring_forward(change: i64) -> impl Fn(i64) -> i64 {
        move |t| if t < change { -3 * 3600 } else { -2 * 3600 }
    }

    #[test]
    fn a_skipped_midnight_is_the_first_instant_of_its_day_that_exists() {
        let day = crate::sessions::filing::days_from_civil(2018, 11, 4) * 86_400;
        // Local midnight at -03:00 is 03:00 UTC; the clocks then read 01:00.
        let change = day + 3 * 3600;
        let zone = spring_forward(change);
        assert_eq!(instant_of_wall(day, &zone), change);
        assert_eq!(instant_of_wall(day + 1800, &zone), change + 1800);
        assert_eq!(instant_of_wall(day + 3600, &zone), change);
        assert_eq!(instant_of_wall(day + 12 * 3600, &zone), day + 14 * 3600);
        assert_eq!(instant_of_wall(day - 3600, &zone), day + 2 * 3600);
    }

    #[test]
    fn a_repeated_reading_is_its_first_occurrence() {
        let day = crate::sessions::filing::days_from_civil(2026, 2, 22) * 86_400;
        // Clocks go back from -02:00 to -03:00 at local midnight.
        let change = day + 2 * 3600;
        let zone = move |t: i64| if t < change { -2 * 3600 } else { -3 * 3600 };
        assert_eq!(instant_of_wall(day - 1800, &zone), change - 1800);
        // Past the repeat: 00:30 occurs once, at -03:00.
        assert_eq!(instant_of_wall(day + 1800, &zone), change + 5400);
    }

    #[test]
    fn midnight_in_the_local_zone_reads_back_as_midnight_on_that_day() {
        let m = midnight(2026, 3, 8, Zone::Local).unwrap();
        assert_eq!(civil(m, Zone::Local), civil(m + 1.0, Zone::Local));
        assert_ne!(civil(m - 1.0, Zone::Local), civil(m, Zone::Local));
    }

    #[test]
    fn dot_star_dollar_stops_at_a_line_end_and_needs_it_to_be_the_last() {
        assert_eq!(dot_star_dollar("abc", 0), Some("abc"));
        assert_eq!(dot_star_dollar("abc\r", 0), Some("abc"));
        assert_eq!(dot_star_dollar("abc\r\n", 0), Some("abc"));
        assert_eq!(dot_star_dollar("abc\rdef", 0), None);
        assert_eq!(dot_star_dollar("x abc", 2), Some("abc"));
    }

    #[test]
    fn icu_space_is_the_white_space_property_with_the_vertical_tab_and_next_line() {
        assert!(icu_space(' ') && icu_space('\t') && icu_space('\r') && icu_space('\u{2028}') && icu_space('\u{A0}'));
        assert!(icu_space('\u{0B}') && icu_space('\u{85}'));
        assert!(!icu_space('x') && !icu_space('\u{200B}') && !icu_space('\u{180E}') && !icu_space('\u{FEFF}'));
    }

    #[test]
    fn utc_days_and_weekdays_follow_the_proleptic_calendar() {
        // 1_762_560_000 is Saturday, November 8, 2025 at 00:00 UTC.
        assert_eq!(civil(1_762_560_000.0, Zone::Utc), Civil { year: 2025, month: 11, day: 8, weekday: 6 });
        assert_eq!(midnight(2025, 11, 8, Zone::Utc), Some(1_762_560_000.0));
        assert_eq!(midnight(2026, 2, 30, Zone::Utc), None);
        assert_eq!(midnight(2024, 2, 29, Zone::Local).is_some(), true);
    }

    #[test]
    fn local_midnight_is_its_own_start_of_day() {
        let m = midnight(2026, 10, 20, Zone::Local).unwrap();
        assert_eq!(start_of_day(m + 3600.0 * 13.0), m);
        assert_eq!(local_ymd(m), "2026-10-20");
    }
}
