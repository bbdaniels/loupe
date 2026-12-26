//! `RelativeDateTimeFormatter` with `unitsStyle = .abbreviated`, as the usage
//! meter and its popover use it, in en_US: "in 3 days", "5 min. ago".
//!
//! Foundation takes the calendar difference from now to the date in years,
//! months, weeks, days, hours, minutes and seconds, and shows the largest
//! unit whose count is at least one, truncated. The calendar units are
//! counted as the calendar adds them, in the local zone: a month from
//! January 31 is February 28, and a day keeps the time of day across a
//! change of offset (two days over the spring change are 47 hours). Hours
//! and smaller are elapsed time. The HUD formats through Foundation in the
//! user's locale ([`crate::dates`]); this English form is what the tests
//! pin and what runs where none is installed.

use crate::sessions::filing::{civil_from_days, days_from_civil};
use crate::vault::{days_in_month, instant_of_wall, utc_offset, Zone};

/// The abbreviated relative string for `date` seen from `now`, in the local
/// zone: Foundation's in the user's locale when installed
/// ([`crate::dates`]), else the English form.
pub fn abbreviated(date: f64, now: f64) -> String {
    if let Some(d) = crate::dates::installed() {
        return d.relative_abbreviated(date, now);
    }
    abbreviated_in(date, now, &|t| utc_offset(t, Zone::Local))
}

#[derive(Clone, Copy)]
enum CalendarUnit {
    Year,
    Month,
    Week,
    Day,
}

/// `t` moved by `n` of `unit` as the calendar adds it: the wall-clock time
/// is kept, a day past the new month's end is pinned to its last day, and a
/// reading a change of offset skips moves forward.
fn add(t: f64, unit: CalendarUnit, n: i64, offset_at: &dyn Fn(i64) -> i64) -> f64 {
    let whole = t.floor() as i64;
    let fraction = t - whole as f64;
    let wall = whole + offset_at(whole);
    let (days, time_of_day) = (wall.div_euclid(86_400), wall.rem_euclid(86_400));
    let new_days = match unit {
        CalendarUnit::Year | CalendarUnit::Month => {
            let (y, m, d) = civil_from_days(days);
            let months = y * 12
                + (m - 1)
                + if matches!(unit, CalendarUnit::Year) {
                    n * 12
                } else {
                    n
                };
            let (ny, nm) = (months.div_euclid(12), months.rem_euclid(12) + 1);
            days_from_civil(ny, nm, d.min(days_in_month(ny, nm)))
        }
        CalendarUnit::Week => days + 7 * n,
        CalendarUnit::Day => days + n,
    };
    instant_of_wall(new_days * 86_400 + time_of_day, offset_at) as f64 + fraction
}

/// [`abbreviated`] in a zone whose offset at each instant is `offset_at`.
pub fn abbreviated_in(date: f64, now: f64, offset_at: &dyn Fn(i64) -> i64) -> String {
    let forward = date >= now;
    let sign = if forward { 1 } else { -1 };
    // The most of `unit` that can be added to now without passing the date
    // (each count added to now itself, as ICU's field difference does).
    let count = |unit: CalendarUnit| {
        let mut n = 0;
        loop {
            let next = add(now, unit, sign * (n + 1), offset_at);
            if (forward && next <= date) || (!forward && next >= date) {
                n += 1;
            } else {
                return n;
            }
        }
    };
    let calendar = [
        (CalendarUnit::Year, "yr.", "yr."),
        (CalendarUnit::Month, "mo.", "mo."),
        (CalendarUnit::Week, "wk.", "wk."),
        (CalendarUnit::Day, "day", "days"),
    ];
    let secs = (date - now).abs();
    let elapsed: [(f64, &str, &str); 3] = [
        (3_600.0, "hr.", "hr."),
        (60.0, "min.", "min."),
        (1.0, "sec.", "sec."),
    ];
    let (count, unit) = calendar
        .iter()
        .find_map(|&(unit, one, many)| {
            let n = count(unit);
            (n >= 1).then(|| (n, if n == 1 { one } else { many }))
        })
        .or_else(|| {
            elapsed.iter().find_map(|(len, one, many)| {
                let n = (secs / len).floor() as i64;
                (n >= 1).then(|| (n, if n == 1 { *one } else { *many }))
            })
        })
        .unwrap_or((0, "sec."));
    if forward {
        format!("in {count} {unit}")
    } else {
        format!("{count} {unit} ago")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: i64) -> i64 {
        0
    }

    #[test]
    fn a_future_date_reads_in_the_largest_whole_unit() {
        let now = 1_000_000.0;
        let f = |d: f64| abbreviated_in(d, now, &utc);
        assert_eq!(f(now + 2.0 * 86_400.0 + 5.0), "in 2 days");
        assert_eq!(f(now + 86_400.0), "in 1 day");
        assert_eq!(f(now + 3.5 * 3_600.0), "in 3 hr.");
        assert_eq!(f(now + 8.0 * 86_400.0), "in 1 wk.");
    }

    #[test]
    fn a_past_date_reads_ago_and_now_reads_zero_seconds() {
        let now = 1_000_000.0;
        let f = |d: f64| abbreviated_in(d, now, &utc);
        assert_eq!(f(now - 300.0), "5 min. ago");
        assert_eq!(f(now - 40.0 * 86_400.0), "1 mo. ago");
        assert_eq!(f(now), "in 0 sec.");
    }

    #[test]
    fn months_and_years_are_counted_on_the_calendar_not_as_fixed_lengths() {
        let at = |y, m, d| days_from_civil(y, m, d) as f64 * 86_400.0;
        let f = |d: f64, now: f64| abbreviated_in(d, now, &utc);
        // February holds 28 days: a month from February 1 is March 1.
        assert_eq!(f(at(2026, 3, 1), at(2026, 2, 1)), "in 1 mo.");
        assert_eq!(f(at(2026, 2, 1), at(2026, 3, 1)), "1 mo. ago");
        // A month from January 31 is pinned to February 28.
        assert_eq!(f(at(2026, 2, 28), at(2026, 1, 31)), "in 1 mo.");
        assert_eq!(f(at(2026, 2, 27), at(2026, 1, 31)), "in 3 wk.");
        // A year from February 29 is pinned to February 28.
        assert_eq!(f(at(2025, 2, 28), at(2024, 2, 29)), "in 1 yr.");
        assert_eq!(f(at(2025, 2, 27), at(2024, 2, 29)), "in 11 mo.");
        assert_eq!(f(at(2025, 3, 1), at(2024, 3, 1)), "in 1 yr.");
        assert_eq!(f(at(2025, 3, 1) - 1.0, at(2024, 3, 1)), "in 11 mo.");
    }

    #[test]
    fn two_calendar_days_over_the_spring_change_are_two_days_though_47_hours() {
        // Clocks go from -03:00 to -02:00 at local midnight, 2018-11-04.
        let day = days_from_civil(2018, 11, 4) as f64 * 86_400.0;
        let change = (day + 3.0 * 3600.0) as i64;
        let zone = move |t: i64| if t < change { -3 * 3600 } else { -2 * 3600 };
        // Noon on 2018-11-02 (-03:00) and noon on 2018-11-04 (-02:00).
        let now = day - 2.0 * 86_400.0 + 15.0 * 3600.0;
        let date = day + 14.0 * 3600.0;
        assert_eq!(date - now, 47.0 * 3600.0);
        assert_eq!(abbreviated_in(date, now, &zone), "in 2 days");
        assert_eq!(abbreviated_in(now, date, &zone), "2 days ago");
        assert_eq!(abbreviated_in(date - 1.0, now, &zone), "in 1 day");
    }
}
