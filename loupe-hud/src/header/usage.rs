//! The header's usage meter and its popover: what each shows, from a
//! snapshot of the usage service. Ported from
//! helpers/LoupeHUD/Views/HUDPanel/UsageBadge.swift.
//!
//! Swift oddities kept:
//! - The popover's "Updated" line and the tooltip's stale line read the
//!   reading's age with the abbreviated relative formatter
//!   ([`super::relative`]), so they say "5 min. ago" while the session rows
//!   say "5m ago".
//! - A per-model limit with no percent is drawn at 0%.

use super::relative::abbreviated;
use crate::account::usage_models::{UsageResponse, UsageWindow};

pub const SEGMENT_COUNT: usize = 10;
/// A segment's size and corner radius, times the font scale; the gap
/// between segments is 2 times the scale and the meter's padding 4 by 3.
pub const SEGMENT_WIDTH: f64 = 5.0;
pub const SEGMENT_HEIGHT: f64 = 10.0;
pub const SEGMENT_RADIUS: f64 = 1.5;
pub const SEGMENT_GAP: f64 = 2.0;
/// An empty segment's fill: secondary at this opacity.
pub const EMPTY_SEGMENT_OPACITY: f64 = 0.25;
/// The popover's width, its padding included, and the padding.
pub const POPOVER_WIDTH: f64 = 260.0;
pub const POPOVER_PADDING: f64 = 14.0;
pub const OVERAGE: &str = "Overage";

/// What the meter and popover read from the usage service.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageSnapshot {
    pub has_cookie: bool,
    pub usage: Option<UsageResponse>,
    pub is_stale: bool,
    pub last_fetched: Option<f64>,
    pub error_message: Option<String>,
    pub is_loading: bool,
}

/// The bands' colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Secondary,
    Green,
    Orange,
    Red,
}

/// Green under 60%, orange under 85%, red from there.
pub fn band(pct: f64) -> Band {
    if pct < 60.0 {
        Band::Green
    } else if pct < 85.0 {
        Band::Orange
    } else {
        Band::Red
    }
}

impl UsageSnapshot {
    /// What the badge reads of `UsageService` at `now` (its published
    /// properties and `isStale`).
    pub fn of(service: &crate::account::usage_service::UsageService, now: f64) -> Self {
        UsageSnapshot {
            has_cookie: service.has_cookie,
            usage: service.usage.clone(),
            is_stale: service.is_stale(now),
            last_fetched: service.last_fetched,
            error_message: service.error_message.clone(),
            is_loading: service.is_loading,
        }
    }

    fn weekly(&self) -> Option<&UsageWindow> {
        self.usage.as_ref()?.seven_day.as_ref()
    }

    /// Whole tenths of the weekly allowance used, 0 to 10. (Swift's `Int()`
    /// would trap on NaN; `as` gives 0.)
    pub fn filled(&self) -> usize {
        let Some(w) = self.weekly() else { return 0 };
        ((w.utilization / 100.0 * SEGMENT_COUNT as f64) as i64).clamp(0, SEGMENT_COUNT as i64) as usize
    }

    /// The filled segments' color: secondary without a cookie, a reading or
    /// with a stale one.
    pub fn tint(&self) -> Band {
        match self.weekly() {
            Some(w) if self.has_cookie && !self.is_stale => band(w.utilization),
            _ => Band::Secondary,
        }
    }

    /// The warning triangle shows beside a stale reading.
    pub fn shows_warning(&self) -> bool {
        self.is_stale
    }

    pub fn tooltip(&self, now: f64) -> String {
        if !self.has_cookie {
            return "Log in to claude.ai in Arc, or set the cookie in the info popover, to enable usage tracking".into();
        }
        let Some(u) = &self.usage else { return "Fetching usage\u{2026}".into() };
        let mut parts = vec![];
        match &u.seven_day {
            Some(wd) => parts.push(format!(
                "Weekly: {}% (resets {})",
                wd.utilization.round() as i64,
                relative_reset(wd.resets_at, now)
            )),
            None => parts.push("No weekly reading".into()),
        }
        if let (true, Some(fetched)) = (self.is_stale, self.last_fetched) {
            parts.push(format!("Stale \u{2014} last updated {}", abbreviated(fetched, now)));
        }
        parts.push("Click for the full breakdown".into());
        parts.join("\n")
    }

    /// The meter's summary line for the selftest.
    pub fn meter_summary(&self) -> String {
        format!("{}/{} {:?}{}", self.filled(), SEGMENT_COUNT, self.tint(), if self.shows_warning() { " stale" } else { "" })
    }

    /// What the popover shows under its title.
    pub fn popover(&self, now: f64) -> PopoverBody {
        if !self.has_cookie {
            return PopoverBody::NoCookie;
        }
        match (&self.usage, &self.error_message) {
            (None, Some(err)) => PopoverBody::Error(err.clone()),
            (Some(u), err) => PopoverBody::Usage {
                warning: err.clone().filter(|_| self.is_stale),
                rows: rows(u, now),
                overage: u.extra_usage.as_ref().filter(|e| e.is_enabled).map(|e| e.utilization.map(|p| format!("{}%", p.round() as i64))),
                updated: self.last_fetched.map(|f| format!("Updated {}", abbreviated(f, now))),
            },
            (None, None) => PopoverBody::Loading,
        }
    }
}

/// `relativeReset`: the tooltip's reset clause.
pub fn relative_reset(date: Option<f64>, now: f64) -> String {
    match date {
        None => "window inactive".into(),
        Some(d) if d <= now => "window reset".into(),
        Some(d) => abbreviated(d, now),
    }
}

pub const NO_COOKIE_TITLE: &str = "No cookie configured.";
pub const NO_COOKIE_TEXT: &str = "Log in to claude.ai in Arc and the HUD reads the cookie itself, or paste your claude.ai sessionKey cookie in the info popover (i).";
pub const LOADING: &str = "Loading\u{2026}";

#[derive(Clone, Debug, PartialEq)]
pub enum PopoverBody {
    NoCookie,
    Error(String),
    /// `overage` when extra usage is on: its percent, or none given
    /// ("enabled").
    Usage { warning: Option<String>, rows: Vec<UsageRow>, overage: Option<Option<String>>, updated: Option<String> },
    Loading,
}

/// One `UsageRow`: label, rounded percent, bar fraction, color, reset line.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageRow {
    pub label: String,
    pub percent: String,
    pub fraction: f64,
    pub tint: Band,
    pub reset: String,
}

pub fn row(label: &str, w: &UsageWindow, now: f64) -> UsageRow {
    UsageRow {
        label: label.into(),
        percent: format!("{}%", w.utilization.round() as i64),
        fraction: (w.utilization / 100.0).clamp(0.0, 1.0),
        tint: band(w.utilization),
        reset: reset_string(w.resets_at, now),
    }
}

/// `UsageRow.resetString`.
pub fn reset_string(resets_at: Option<f64>, now: f64) -> String {
    match resets_at {
        None => "no active window".into(),
        Some(d) if d <= now => "window reset".into(),
        Some(d) => format!("resets {}", abbreviated(d, now)),
    }
}

/// The weekly row, then the per-model rows: the `weekly_scoped` limits when
/// there are any, else the legacy flat fields.
pub fn rows(u: &UsageResponse, now: f64) -> Vec<UsageRow> {
    let mut out = vec![];
    if let Some(wd) = &u.seven_day {
        out.push(row("Weekly (all)", wd, now));
    }
    let scoped: Vec<_> = u.limits.iter().flatten().filter(|l| l.kind == "weekly_scoped").collect();
    if !scoped.is_empty() {
        for l in scoped {
            let w = UsageWindow { utilization: l.percent.unwrap_or(0.0), resets_at: l.resets_at };
            out.push(row(&l.label(), &w, now));
        }
    } else {
        for (label, w) in [
            ("Weekly (Opus)", &u.seven_day_opus),
            ("Weekly (Sonnet)", &u.seven_day_sonnet),
            ("Weekly (Fable)", &u.seven_day_fable),
        ] {
            if let Some(w) = w {
                out.push(row(label, w, now));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::usage_models::{ExtraUsage, Model, Scope, UsageLimit};

    const NOW: f64 = 2_000_000_000.0;

    #[test]
    fn the_badge_reads_the_service_as_published_with_staleness_at_now() {
        let mut service = crate::account::usage_service::UsageService {
            usage: snapshot(40.0).usage,
            last_fetched: Some(NOW - 1801.0),
            error_message: Some("claude.ai timed out. Will retry on the next poll.".into()),
            has_cookie: true,
            is_loading: false,
            org_uuid: Some("org-made-up".into()),
            cache_path: std::path::PathBuf::from("/nonexistent/usage-cache.json"),
        };
        let s = UsageSnapshot::of(&service, NOW);
        assert!(s.is_stale && s.has_cookie && s.filled() == 4);
        assert_eq!(s.error_message.as_deref(), Some("claude.ai timed out. Will retry on the next poll."));
        service.last_fetched = Some(NOW - 60.0);
        assert!(!UsageSnapshot::of(&service, NOW).is_stale);
    }

    fn snapshot(pct: f64) -> UsageSnapshot {
        UsageSnapshot {
            has_cookie: true,
            usage: Some(UsageResponse {
                seven_day: Some(UsageWindow { utilization: pct, resets_at: Some(NOW + 2.0 * 86_400.0 + 60.0) }),
                ..Default::default()
            }),
            last_fetched: Some(NOW - 120.0),
            ..Default::default()
        }
    }

    #[test]
    fn a_segment_fills_once_its_tenth_is_reached() {
        assert_eq!(snapshot(64.0).filled(), 6);
        assert_eq!(snapshot(9.99).filled(), 0);
        assert_eq!(snapshot(100.0).filled(), 10);
        assert_eq!(snapshot(140.0).filled(), 10);
        assert_eq!(UsageSnapshot::default().filled(), 0);
    }

    #[test]
    fn the_meter_is_green_orange_then_red_and_gray_when_stale_or_without_a_cookie() {
        assert_eq!(snapshot(59.9).tint(), Band::Green);
        assert_eq!(snapshot(60.0).tint(), Band::Orange);
        assert_eq!(snapshot(85.0).tint(), Band::Red);
        let mut stale = snapshot(90.0);
        stale.is_stale = true;
        assert_eq!(stale.tint(), Band::Secondary);
        assert!(stale.shows_warning());
        let mut none = snapshot(90.0);
        none.has_cookie = false;
        assert_eq!(none.tint(), Band::Secondary);
    }

    #[test]
    fn the_tooltip_gives_the_weekly_percent_its_reset_and_staleness() {
        assert_eq!(snapshot(63.6).tooltip(NOW), "Weekly: 64% (resets in 2 days)\nClick for the full breakdown");
        let mut stale = snapshot(10.0);
        stale.is_stale = true;
        assert!(stale.tooltip(NOW).contains("\nStale \u{2014} last updated 2 min. ago\n"));
        assert!(UsageSnapshot::default().tooltip(NOW).starts_with("Log in to claude.ai in Arc"));
        let fetching = UsageSnapshot { has_cookie: true, ..Default::default() };
        assert_eq!(fetching.tooltip(NOW), "Fetching usage\u{2026}");
        assert_eq!(relative_reset(None, NOW), "window inactive");
        assert_eq!(relative_reset(Some(NOW - 1.0), NOW), "window reset");
    }

    #[test]
    fn the_popover_prefers_scoped_limits_to_the_legacy_model_fields() {
        let mut s = snapshot(30.0);
        let u = s.usage.as_mut().unwrap();
        u.seven_day_opus = Some(UsageWindow { utilization: 5.0, resets_at: None });
        u.limits = Some(vec![UsageLimit {
            kind: "weekly_scoped".into(),
            percent: None,
            severity: None,
            resets_at: Some(NOW - 5.0),
            is_active: None,
            scope: Some(Scope { model: Some(Model { id: None, display_name: Some("Fable".into()) }) }),
        }]);
        u.extra_usage = Some(ExtraUsage { is_enabled: true, monthly_limit: None, used_credits: None, utilization: None });
        let PopoverBody::Usage { rows, overage, updated, warning } = s.popover(NOW) else { panic!() };
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Weekly (all)", "Weekly (Fable)"]);
        assert_eq!(rows[1].percent, "0%");
        assert_eq!(rows[1].reset, "window reset");
        assert_eq!(rows[0].reset, "resets in 2 days");
        assert_eq!(overage, Some(None), "on, with no percent given");
        assert_eq!(updated.as_deref(), Some("Updated 2 min. ago"));
        assert_eq!(warning, None);
        u_legacy();
    }

    fn u_legacy() {
        let u = UsageResponse {
            seven_day_opus: Some(UsageWindow { utilization: 99.6, resets_at: None }),
            seven_day_fable: Some(UsageWindow { utilization: 1.0, resets_at: None }),
            ..Default::default()
        };
        let r = rows(&u, NOW);
        assert_eq!(r.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Weekly (Opus)", "Weekly (Fable)"]);
        assert_eq!((r[0].percent.as_str(), r[0].tint, r[0].reset.as_str()), ("100%", Band::Red, "no active window"));
    }

    #[test]
    fn the_popover_says_why_there_is_no_reading() {
        assert_eq!(UsageSnapshot::default().popover(NOW), PopoverBody::NoCookie);
        let err = UsageSnapshot { has_cookie: true, error_message: Some("HTTP 403".into()), ..Default::default() };
        assert_eq!(err.popover(NOW), PopoverBody::Error("HTTP 403".into()));
        let loading = UsageSnapshot { has_cookie: true, ..Default::default() };
        assert_eq!(loading.popover(NOW), PopoverBody::Loading);
        let mut stale = snapshot(1.0);
        stale.is_stale = true;
        stale.error_message = Some("HTTP 403".into());
        let PopoverBody::Usage { warning, .. } = stale.popover(NOW) else { panic!() };
        assert_eq!(warning.as_deref(), Some("HTTP 403"));
    }
}
