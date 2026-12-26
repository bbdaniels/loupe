//! `RelativeDateTimeFormatter` with `unitsStyle = .abbreviated`, as the usage
//! meter and its popover use it, in en_US: "in 3 days", "5 min. ago".
//!
//! Foundation picks the largest calendar unit whose difference is at least
//! one (years, months, weeks, days, hours, minutes, seconds) and truncates.
//! Known difference: months and years are counted here as 30 and 365 days,
//! not by calendar arithmetic, so near a month's end the unit can differ
//! from Foundation's by one; the strings are English only, where Swift
//! follows the user's locale.

/// The abbreviated relative string for `date` seen from `now`.
pub fn abbreviated(date: f64, now: f64) -> String {
    let diff = date - now;
    let secs = diff.abs();
    const UNITS: [(f64, &str, &str); 7] = [
        (365.0 * 86_400.0, "yr.", "yr."),
        (30.0 * 86_400.0, "mo.", "mo."),
        (7.0 * 86_400.0, "wk.", "wk."),
        (86_400.0, "day", "days"),
        (3_600.0, "hr.", "hr."),
        (60.0, "min.", "min."),
        (1.0, "sec.", "sec."),
    ];
    let (count, unit) = UNITS
        .iter()
        .find_map(|(len, one, many)| {
            let n = (secs / len).floor() as i64;
            (n >= 1).then(|| (n, if n == 1 { *one } else { *many }))
        })
        .unwrap_or((0, "sec."));
    if diff < 0.0 {
        format!("{count} {unit} ago")
    } else {
        format!("in {count} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_future_date_reads_in_the_largest_whole_unit() {
        let now = 1_000_000.0;
        assert_eq!(abbreviated(now + 2.0 * 86_400.0 + 5.0, now), "in 2 days");
        assert_eq!(abbreviated(now + 86_400.0, now), "in 1 day");
        assert_eq!(abbreviated(now + 3.5 * 3_600.0, now), "in 3 hr.");
        assert_eq!(abbreviated(now + 8.0 * 86_400.0, now), "in 1 wk.");
    }

    #[test]
    fn a_past_date_reads_ago_and_now_reads_zero_seconds() {
        let now = 1_000_000.0;
        assert_eq!(abbreviated(now - 300.0, now), "5 min. ago");
        assert_eq!(abbreviated(now - 40.0 * 86_400.0, now), "1 mo. ago");
        assert_eq!(abbreviated(now, now), "in 0 sec.");
    }
}
