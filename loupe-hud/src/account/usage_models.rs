//! The claude.ai usage payload (helpers/LoupeHUD/Models/UsageModels.swift),
//! decoded as UsageService's `JSONDecoder` reads it, and its cache file.
//!
//! The response of `GET claude.ai/api/organizations/{uuid}/usage`:
//! `five_hour`, `seven_day`, `seven_day_oauth_apps`, `seven_day_opus`,
//! `seven_day_sonnet`, `seven_day_fable`, `seven_day_cowork` (each
//! `{utilization, resets_at}`, both optional, utilization 0 when absent),
//! `extra_usage {is_enabled, monthly_limit, used_credits, utilization}` and
//! `limits[] {kind, percent, severity, resets_at, is_active,
//! scope.model.{id, display_name}}`. Every field is optional but `kind` and
//! `is_enabled`; a field of the wrong type fails the whole decode, as
//! `decodeIfPresent` does. Keys it does not know are ignored.
//!
//! Dates go through UsageService's date strategy ([`parse_api_date`]):
//! claude.ai writes microseconds ("2026-04-05T02:00:00.352727+00:00"), which
//! `ISO8601DateFormatter` cannot read, so the fraction is cut to three
//! digits first. Dates are seconds since 1970 as `f64`, as in the earlier
//! slices.
//!
//! Errors carry the two descriptions Foundation's `DecodingError` gives,
//! because UsageService shows one as "Failed: …".

use crate::procs::snapshot::parse_iso8601;
use crate::askbox::ask_log::format_whole_seconds;
use serde_json::{Map, Value};

/// Why a decode failed, as `DecodingError`'s localized description sorts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// `keyNotFound` or `valueNotFound`: a required value is absent or null.
    Missing,
    /// `typeMismatch` or `dataCorrupted`: a value of the wrong type, a date
    /// that does not parse, or text that is not JSON.
    Format,
}

impl DecodeError {
    pub fn localized_description(self) -> &'static str {
        match self {
            DecodeError::Missing => "The data couldn\u{2019}t be read because it is missing.",
            DecodeError::Format => "The data couldn\u{2019}t be read because it isn\u{2019}t in the correct format.",
        }
    }
}

pub(crate) type R<T> = Result<T, DecodeError>;

/// One usage window.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageWindow {
    pub utilization: f64,
    /// None between windows: right after a window resets and before the next
    /// activity opens one, the API returns `"resets_at": null`.
    pub resets_at: Option<f64>,
}

/// One entry of `limits`. Since about 2026-07 claude.ai reports per-model
/// weekly usage here (a `weekly_scoped` limit with `scope.model.display_name`,
/// for example "Fable"), not in the flat `seven_day_<model>` keys. Only
/// `kind` is required.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageLimit {
    pub kind: String,
    pub percent: Option<f64>,
    pub severity: Option<String>,
    pub resets_at: Option<f64>,
    pub is_active: Option<bool>,
    pub scope: Option<Scope>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scope {
    pub model: Option<Model>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: Option<String>,
    pub display_name: Option<String>,
}

impl UsageLimit {
    /// The model's display name for a scoped limit, else None.
    pub fn model_name(&self) -> Option<&str> {
        self.scope.as_ref()?.model.as_ref()?.display_name.as_deref()
    }

    /// The row label: "5-hour window", "Weekly (all)", "Weekly (<model>)".
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "session" => "5-hour window".into(),
            "weekly_all" => "Weekly (all)".into(),
            "weekly_scoped" => format!("Weekly ({})", self.model_name().unwrap_or("scoped")),
            _ => self.model_name().map(|m| format!("Weekly ({m})")).unwrap_or_else(|| self.kind.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExtraUsage {
    pub is_enabled: bool,
    pub monthly_limit: Option<f64>,
    pub used_credits: Option<f64>,
    pub utilization: Option<f64>,
}

/// The response of `GET /api/organizations/{uuid}/usage`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageResponse {
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    pub seven_day_oauth_apps: Option<UsageWindow>,
    pub seven_day_opus: Option<UsageWindow>,
    pub seven_day_sonnet: Option<UsageWindow>,
    /// A legacy flat per-model key, null in the live payload since
    /// 2026-07-20; kept as a fallback.
    pub seven_day_fable: Option<UsageWindow>,
    pub seven_day_cowork: Option<UsageWindow>,
    pub extra_usage: Option<ExtraUsage>,
    pub limits: Option<Vec<UsageLimit>>,
}

/// The cache file's snapshot: `{usage, orgUUID, fetchedAt}`.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedUsage {
    pub usage: UsageResponse,
    pub org_uuid: String,
    pub fetched_at: f64,
}

// MARK: - Dates

/// UsageService's `parseAPIDate`: the fraction after the first "." cut to
/// three digits, then `ISO8601DateFormatter` with and without fractional
/// seconds ([`parse_iso8601`], ported in slice S1).
///
/// Kept from Swift: the digits counted are Swift's `isNumber` characters,
/// so a fraction written in other scripts' digits is cut too (here
/// `char::is_numeric`); and when the string ends in the fraction, with no
/// zone after it, nothing is cut (the parse then fails for want of a zone).
pub fn parse_api_date(s: &str) -> Option<f64> {
    let mut trimmed = s.to_string();
    if let Some(dot) = trimmed.find('.') {
        let after = dot + 1;
        if let Some(rel) = trimmed[after..].find(|c: char| !c.is_numeric()) {
            let offset_start = after + rel;
            let digits: Vec<(usize, char)> = trimmed[after..offset_start].char_indices().collect();
            if digits.len() > 3 {
                let keep_end = after + digits[3].0;
                trimmed.replace_range(keep_end..offset_start, "");
            }
        }
    }
    parse_iso8601(&trimmed)
}

// MARK: - Decoding

pub(crate) fn input(data: &[u8]) -> R<Value> {
    let data = crate::procs::json_decoder_input(data).ok_or(DecodeError::Format)?;
    serde_json::from_slice(&data).map_err(|_| DecodeError::Format)
}

pub(crate) fn object(v: &Value) -> R<&Map<String, Value>> {
    v.as_object().ok_or(DecodeError::Format)
}

/// `decodeIfPresent`: missing or null is None; anything else must decode.
pub(crate) fn if_present<'a, T>(o: &'a Map<String, Value>, key: &str, f: impl FnOnce(&'a Value) -> R<T>) -> R<Option<T>> {
    match o.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => f(v).map(Some),
    }
}

/// `decode`: missing or null is `Missing`.
pub(crate) fn required<'a, T>(o: &'a Map<String, Value>, key: &str, f: impl FnOnce(&'a Value) -> R<T>) -> R<T> {
    if_present(o, key, f)?.ok_or(DecodeError::Missing)
}

pub(crate) fn double(v: &Value) -> R<f64> {
    v.as_f64().ok_or(DecodeError::Format)
}

pub(crate) fn string(v: &Value) -> R<String> {
    v.as_str().map(str::to_string).ok_or(DecodeError::Format)
}

fn boolean(v: &Value) -> R<bool> {
    v.as_bool().ok_or(DecodeError::Format)
}

fn date(v: &Value) -> R<f64> {
    parse_api_date(v.as_str().ok_or(DecodeError::Format)?).ok_or(DecodeError::Format)
}

impl UsageWindow {
    fn from_value(v: &Value) -> R<Self> {
        let o = object(v)?;
        Ok(Self {
            utilization: if_present(o, "utilization", double)?.unwrap_or(0.0),
            resets_at: if_present(o, "resets_at", date)?,
        })
    }
}

impl UsageLimit {
    fn from_value(v: &Value) -> R<Self> {
        let o = object(v)?;
        let scope = if_present(o, "scope", |v| {
            let s = object(v)?;
            Ok(Scope {
                model: if_present(s, "model", |v| {
                    let m = object(v)?;
                    Ok(Model { id: if_present(m, "id", string)?, display_name: if_present(m, "display_name", string)? })
                })?,
            })
        })?;
        Ok(Self {
            kind: required(o, "kind", string)?,
            percent: if_present(o, "percent", double)?,
            severity: if_present(o, "severity", string)?,
            resets_at: if_present(o, "resets_at", date)?,
            is_active: if_present(o, "is_active", boolean)?,
            scope,
        })
    }
}

impl ExtraUsage {
    fn from_value(v: &Value) -> R<Self> {
        let o = object(v)?;
        Ok(Self {
            is_enabled: required(o, "is_enabled", boolean)?,
            monthly_limit: if_present(o, "monthly_limit", double)?,
            used_credits: if_present(o, "used_credits", double)?,
            utilization: if_present(o, "utilization", double)?,
        })
    }
}

impl UsageResponse {
    pub fn decode(data: &[u8]) -> R<Self> {
        Self::from_value(&input(data)?)
    }

    fn from_value(v: &Value) -> R<Self> {
        let o = object(v)?;
        let w = |k: &str| if_present(o, k, UsageWindow::from_value);
        Ok(Self {
            five_hour: w("five_hour")?,
            seven_day: w("seven_day")?,
            seven_day_oauth_apps: w("seven_day_oauth_apps")?,
            seven_day_opus: w("seven_day_opus")?,
            seven_day_sonnet: w("seven_day_sonnet")?,
            seven_day_fable: w("seven_day_fable")?,
            seven_day_cowork: w("seven_day_cowork")?,
            extra_usage: if_present(o, "extra_usage", ExtraUsage::from_value)?,
            limits: if_present(o, "limits", |v| {
                v.as_array().ok_or(DecodeError::Format)?.iter().map(UsageLimit::from_value).collect()
            })?,
        })
    }

    /// UsageService's drift guard: every window it checks is absent, so a
    /// renamed or wrapped schema would show an empty panel.
    ///
    /// Kept from Swift: `seven_day_fable`, `extra_usage` and `limits` are not
    /// checked, so a payload holding only those still counts as drift.
    pub fn is_schema_drift(&self) -> bool {
        self.five_hour.is_none()
            && self.seven_day.is_none()
            && self.seven_day_sonnet.is_none()
            && self.seven_day_opus.is_none()
            && self.seven_day_oauth_apps.is_none()
            && self.seven_day_cowork.is_none()
    }
}

impl CachedUsage {
    /// The cache file, read with UsageService's decoder (dates through
    /// [`parse_api_date`]).
    pub fn decode(data: &[u8]) -> R<Self> {
        let v = input(data)?;
        let o = object(&v)?;
        Ok(Self {
            usage: required(o, "usage", UsageResponse::from_value)?,
            org_uuid: required(o, "orgUUID", string)?,
            fetched_at: required(o, "fetchedAt", date)?,
        })
    }

    /// The cache file as `JSONEncoder` with `.iso8601` dates writes it: no
    /// spaces, the keys in their declared order, a nil field left out, "/"
    /// as "\/", whole seconds. None when a number is not finite (Foundation
    /// throws then, and the cache is not written).
    ///
    /// Kept from Swift: `.iso8601` writes whole seconds, so a reset time read
    /// back from the cache has lost its fraction.
    pub fn encoded(&self) -> Option<String> {
        let mut w = Writer::default();
        w.open();
        w.key("usage");
        self.usage.write(&mut w)?;
        w.key("orgUUID");
        w.string(&self.org_uuid);
        w.key("fetchedAt");
        w.string(&format_whole_seconds(self.fetched_at));
        w.close();
        Some(w.out)
    }
}

// MARK: - Encoding

/// A compact JSON writer, in the order fields are given.
#[derive(Default)]
struct Writer {
    out: String,
    first: bool,
}

impl Writer {
    fn open(&mut self) {
        self.out.push('{');
        self.first = true;
    }
    fn close(&mut self) {
        self.out.push('}');
        self.first = false;
    }
    fn key(&mut self, k: &str) {
        if !self.first {
            self.out.push(',');
        }
        self.first = false;
        self.string(k);
        self.out.push(':');
    }
    fn string(&mut self, s: &str) {
        self.out += &serde_json::to_string(s).unwrap_or_default().replace('/', "\\/");
    }
    fn number(&mut self, x: f64) -> Option<()> {
        self.out += &swift_double(x)?;
        Some(())
    }
    fn opt_number(&mut self, k: &str, x: Option<f64>) -> Option<()> {
        if let Some(x) = x {
            self.key(k);
            self.number(x)?;
        }
        Some(())
    }
    fn opt_string(&mut self, k: &str, s: Option<&str>) {
        if let Some(s) = s {
            self.key(k);
            self.string(s);
        }
    }
    fn opt_date(&mut self, k: &str, t: Option<f64>) {
        if let Some(t) = t {
            self.key(k);
            self.string(&format_whole_seconds(t));
        }
    }
}

/// A Double as JSONEncoder writes it: Swift's `description`, less a
/// trailing ".0". Exponent form below 1e-4 ("1e-05") and above 2^53
/// ("9.5e+15", "1e+16"), with 2^53 itself in full: the standard library's
/// FloatingPointToString.swift forces it when the binary exponent of the
/// 53-bit significand is over 1, or is 1 and the significand is not the
/// boundary 2^52, and otherwise uses it only when the leading digit's power
/// of ten is under -4.
fn swift_double(x: f64) -> Option<String> {
    if !x.is_finite() {
        return None;
    }
    const TWO_53: f64 = 9007199254740992.0;
    let a = x.abs();
    if a != 0.0 && (a < 1e-4 || a > TWO_53) {
        let e = format!("{x:e}");
        let (mantissa, exp) = e.split_once('e')?;
        let (sign, digits) = match exp.strip_prefix('-') {
            Some(d) => ('-', d),
            None => ('+', exp),
        };
        return Some(format!("{mantissa}e{sign}{digits:0>2}"));
    }
    let s = format!("{x}");
    Some(s.strip_suffix(".0").map(str::to_string).unwrap_or(s))
}

impl UsageWindow {
    fn write(&self, w: &mut Writer) -> Option<()> {
        w.open();
        w.key("utilization");
        w.number(self.utilization)?;
        w.opt_date("resets_at", self.resets_at);
        w.close();
        Some(())
    }
}

impl UsageResponse {
    /// The synthesized `encode(to:)` follows the order of the CodingKeys.
    fn write(&self, w: &mut Writer) -> Option<()> {
        w.open();
        for (k, win) in [
            ("five_hour", &self.five_hour),
            ("seven_day", &self.seven_day),
            ("seven_day_oauth_apps", &self.seven_day_oauth_apps),
            ("seven_day_opus", &self.seven_day_opus),
            ("seven_day_sonnet", &self.seven_day_sonnet),
            ("seven_day_fable", &self.seven_day_fable),
            ("seven_day_cowork", &self.seven_day_cowork),
        ] {
            if let Some(win) = win {
                w.key(k);
                win.write(w)?;
            }
        }
        if let Some(x) = &self.extra_usage {
            w.key("extra_usage");
            w.open();
            w.key("is_enabled");
            w.out += if x.is_enabled { "true" } else { "false" };
            w.opt_number("monthly_limit", x.monthly_limit)?;
            w.opt_number("used_credits", x.used_credits)?;
            w.opt_number("utilization", x.utilization)?;
            w.close();
        }
        if let Some(limits) = &self.limits {
            w.key("limits");
            w.out.push('[');
            for (n, l) in limits.iter().enumerate() {
                if n > 0 {
                    w.out.push(',');
                }
                w.open();
                w.key("kind");
                w.string(&l.kind);
                w.opt_number("percent", l.percent)?;
                w.opt_string("severity", l.severity.as_deref());
                if let Some(scope) = &l.scope {
                    w.key("scope");
                    w.open();
                    if let Some(m) = &scope.model {
                        w.key("model");
                        w.open();
                        w.opt_string("id", m.id.as_deref());
                        w.opt_string("display_name", m.display_name.as_deref());
                        w.close();
                    }
                    w.close();
                }
                w.opt_date("resets_at", l.resets_at);
                if let Some(b) = l.is_active {
                    w.key("is_active");
                    w.out += if b { "true" } else { "false" };
                }
                w.close();
            }
            w.out.push(']');
        }
        w.close();
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD: &str = r#"{
        "five_hour": {"utilization": 12.5, "resets_at": "2026-04-05T02:00:00.352727+00:00"},
        "seven_day": {"utilization": 41, "resets_at": null},
        "seven_day_oauth_apps": null,
        "seven_day_opus": {"resets_at": "2026-04-09T00:00:00Z"},
        "seven_day_sonnet": {},
        "seven_day_fable": null,
        "extra_usage": {"is_enabled": false, "monthly_limit": null, "used_credits": 0, "utilization": null},
        "limits": [
            {"kind": "session", "percent": 12, "severity": "normal", "resets_at": "2026-04-05T02:00:00.352727+00:00", "is_active": true},
            {"kind": "weekly_all", "percent": 41},
            {"kind": "weekly_scoped", "percent": 7, "scope": {"model": {"id": "claude-fable", "display_name": "Fable"}}},
            {"kind": "weekly_scoped", "scope": {"model": {"id": "x"}}},
            {"kind": "monthly", "scope": {"model": {"display_name": "Opus"}}},
            {"kind": "monthly"}
        ],
        "something_new": [1, 2]
    }"#;

    fn at(s: &str) -> f64 {
        parse_iso8601(s).unwrap()
    }

    #[test]
    fn the_usage_payload_decodes_with_absent_fields_as_none_and_utilization_zero() {
        let u = UsageResponse::decode(PAYLOAD.as_bytes()).unwrap();
        let five = u.five_hour.as_ref().unwrap();
        assert_eq!(five.utilization, 12.5);
        assert_eq!(five.resets_at, Some(at("2026-04-05T02:00:00Z") + 0.352));
        assert_eq!(u.seven_day, Some(UsageWindow { utilization: 41.0, resets_at: None }));
        assert_eq!(u.seven_day_oauth_apps, None);
        assert_eq!(u.seven_day_opus, Some(UsageWindow { utilization: 0.0, resets_at: Some(at("2026-04-09T00:00:00Z")) }));
        assert_eq!(u.seven_day_sonnet, Some(UsageWindow { utilization: 0.0, resets_at: None }));
        assert_eq!(u.seven_day_cowork, None);
        assert_eq!(
            u.extra_usage,
            Some(ExtraUsage { is_enabled: false, monthly_limit: None, used_credits: Some(0.0), utilization: None })
        );
        let limits = u.limits.as_ref().unwrap();
        assert_eq!(limits[0].is_active, Some(true));
        assert_eq!(limits[2].model_name(), Some("Fable"));
        let labels: Vec<String> = limits.iter().map(UsageLimit::label).collect();
        assert_eq!(labels, ["5-hour window", "Weekly (all)", "Weekly (Fable)", "Weekly (scoped)", "Weekly (Opus)", "monthly"]);
        assert!(!u.is_schema_drift());
    }

    #[test]
    fn a_field_of_the_wrong_type_or_a_missing_kind_fails_the_whole_decode() {
        let fmt = Err(DecodeError::Format);
        assert_eq!(UsageResponse::decode(br#"{"five_hour": {"utilization": "12"}}"#), fmt);
        assert_eq!(UsageResponse::decode(br#"{"five_hour": {"resets_at": "tomorrow"}}"#), fmt);
        assert_eq!(UsageResponse::decode(br#"{"five_hour": {"resets_at": 5}}"#), fmt);
        assert_eq!(UsageResponse::decode(br#"{"limits": [{"percent": 3}]}"#), Err(DecodeError::Missing));
        assert_eq!(UsageResponse::decode(br#"{"limits": [{"kind": null}]}"#), Err(DecodeError::Missing));
        assert_eq!(UsageResponse::decode(br#"{"extra_usage": {}}"#), Err(DecodeError::Missing));
        assert_eq!(UsageResponse::decode(br#"{"extra_usage": {"is_enabled": 1}}"#), fmt);
        assert_eq!(UsageResponse::decode(b"[]"), fmt);
        assert_eq!(UsageResponse::decode(b"<html>"), fmt);
        assert_eq!(
            DecodeError::Missing.localized_description(),
            "The data couldn\u{2019}t be read because it is missing."
        );
    }

    #[test]
    fn a_payload_with_none_of_the_checked_windows_is_schema_drift() {
        assert!(UsageResponse::decode(b"{}").unwrap().is_schema_drift());
        // The guard does not look at seven_day_fable, extra_usage or limits.
        let only = br#"{"seven_day_fable": {"utilization": 3}, "limits": [{"kind": "session"}]}"#;
        assert!(UsageResponse::decode(only).unwrap().is_schema_drift());
        assert!(!UsageResponse::decode(br#"{"seven_day_cowork": {}}"#).unwrap().is_schema_drift());
    }

    #[test]
    fn api_dates_are_cut_to_milliseconds_before_parsing() {
        let base = at("2026-04-05T02:00:00Z");
        assert_eq!(parse_api_date("2026-04-05T02:00:00.352727+00:00"), Some(base + 0.352));
        assert_eq!(parse_api_date("2026-04-05T02:00:00.352+00:00"), Some(base + 0.352));
        assert_eq!(parse_api_date("2026-04-05T02:00:00.5Z"), Some(base + 0.5));
        assert_eq!(parse_api_date("2026-04-05T02:00:00Z"), Some(base));
        assert_eq!(parse_api_date("2026-04-05T04:00:00+02:00"), Some(base));
        // Nothing follows the fraction, so nothing is cut, and there is no zone.
        assert_eq!(parse_api_date("2026-04-05T02:00:00.352727"), None);
        assert_eq!(parse_api_date("April 5"), None);
    }

    #[test]
    fn the_cache_round_trips_and_is_written_as_foundation_writes_it() {
        let usage = UsageResponse::decode(PAYLOAD.as_bytes()).unwrap();
        let cached = CachedUsage { usage, org_uuid: "org-made-up".into(), fetched_at: at("2026-04-05T01:00:00Z") + 0.75 };
        let text = cached.encoded().unwrap();
        assert!(text.starts_with(
            r#"{"usage":{"five_hour":{"utilization":12.5,"resets_at":"2026-04-05T02:00:00Z"},"seven_day":{"utilization":41},"#
        ));
        assert!(text.contains(r#""limits":[{"kind":"session","percent":12,"severity":"normal","resets_at":"2026-04-05T02:00:00Z","is_active":true},"#));
        assert!(text.contains(r#"{"kind":"weekly_scoped","percent":7,"scope":{"model":{"id":"claude-fable","display_name":"Fable"}}}"#));
        assert!(text.ends_with(r#"},"orgUUID":"org-made-up","fetchedAt":"2026-04-05T01:00:00Z"}"#));
        let back = CachedUsage::decode(text.as_bytes()).unwrap();
        // Whole seconds on the way to the file (kept from Swift).
        assert_eq!(back.fetched_at, at("2026-04-05T01:00:00Z"));
        assert_eq!(back.usage.five_hour.unwrap().resets_at, Some(at("2026-04-05T02:00:00Z")));
        assert_eq!(back.org_uuid, "org-made-up");
        assert_eq!(back.usage.limits.unwrap().len(), 6);
    }

    #[test]
    fn doubles_are_written_as_swift_describes_them() {
        assert_eq!(swift_double(41.0).as_deref(), Some("41"));
        assert_eq!(swift_double(12.5).as_deref(), Some("12.5"));
        assert_eq!(swift_double(0.0).as_deref(), Some("0"));
        assert_eq!(swift_double(1e16).as_deref(), Some("1e+16"));
        // The switch is just past 2^53, not at 1e16.
        assert_eq!(swift_double(9.5e15).as_deref(), Some("9.5e+15"));
        assert_eq!(swift_double(-9.5e15).as_deref(), Some("-9.5e+15"));
        assert_eq!(swift_double(9007199254740992.0).as_deref(), Some("9007199254740992"));
        assert_eq!(swift_double(9007199254740994.0).as_deref(), Some("9.007199254740994e+15"));
        assert_eq!(swift_double(9007199254740990.0).as_deref(), Some("9007199254740990"));
        assert_eq!(swift_double(1e-4).as_deref(), Some("0.0001"));
        assert_eq!(swift_double(1.5e-5).as_deref(), Some("1.5e-05"));
        assert_eq!(swift_double(f64::NAN), None);
    }
}
