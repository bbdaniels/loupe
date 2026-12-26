//! `DictationLight`: the menu bar gem shows blue while Loupe's fn dictation
//! is listening (Ben, 2026-11-08), from the instant fn is pressed until fn
//! is released or the session ends however it ends. Loupe posts the
//! distributed notification [`NAME`] with userInfo `state` ("listening" or
//! "stopped") and `pid` (its own), and refreshes "listening" every second
//! (wezterm-gui/src/dictation/light.rs).
//!
//! A gem can never stay blue by mistake: without a refresh for [`STALE`]
//! seconds it goes back by itself. Launched by Loupe, only notifications
//! carrying its LOUPE_PID count. Ported from
//! helpers/LoupeHUD/Services/DictationLight.swift.
//!
//! `DictationWatch`'s decisions are [`DictationWatch`] here: on each
//! notification or timer firing, whether the light changed and when to fire
//! the timer next. Deferred to the interface slices (checklist row V1
//! "Dictation gem light"), since each needs macOS interface code: observing
//! the distributed notification, the run loop timer, and the gem itself.

use super::{info_pid, UserInfo};
use serde_json::Value;

pub const NAME: &str = "com.bbdaniels.loupe.dictation";
/// Seconds.
pub const STALE: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub struct DictationLight {
    /// The Loupe whose notifications count; nil counts any.
    pub loupe_pid: Option<i32>,
    /// The last "listening", while no "stopped" has come since.
    last_listening: Option<f64>,
}

impl DictationLight {
    pub fn new(loupe_pid: Option<i32>) -> Self {
        DictationLight { loupe_pid, last_listening: None }
    }

    pub fn last_listening(&self) -> Option<f64> {
        self.last_listening
    }

    pub fn receive(&mut self, info: Option<&UserInfo>, now: f64) {
        let Some(info) = info else { return };
        let Some(state) = info.get("state").and_then(Value::as_str) else { return };
        if let Some(want) = self.loupe_pid {
            if info_pid(info) != Some(want) {
                return;
            }
        }
        match state {
            "listening" => self.last_listening = Some(now),
            "stopped" => self.last_listening = None,
            _ => {}
        }
    }

    pub fn is_lit(&self, now: f64) -> bool {
        self.last_listening.is_some_and(|at| now - at < STALE)
    }

    /// When the gem goes back by itself unless a refresh comes first.
    pub fn expires(&self) -> Option<f64> {
        self.last_listening.map(|t| t + STALE)
    }
}

/// What one pass of `DictationWatch.update()` decided.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    /// The light's new state, when it changed (`onChange`).
    pub changed: Option<bool>,
    /// The timer is always invalidated; this is the delay of the new one,
    /// in seconds, when the light is on.
    pub rearm_after: Option<f64>,
}

/// `DictationWatch`'s state: the light, and what the gem shows.
#[derive(Clone, Debug)]
pub struct DictationWatch {
    light: DictationLight,
    lit: bool,
}

impl DictationWatch {
    pub fn new(loupe_pid: Option<i32>) -> Self {
        DictationWatch { light: DictationLight::new(loupe_pid), lit: false }
    }

    pub fn light(&self) -> &DictationLight {
        &self.light
    }

    /// A notification (`received(_:)`).
    pub fn received(&mut self, info: Option<&UserInfo>, now: f64) -> Update {
        self.light.receive(info, now);
        self.update(now)
    }

    /// The timer fired, or a notification came (`update()`).
    pub fn update(&mut self, now: f64) -> Update {
        let on = self.light.is_lit(now);
        let changed = (on != self.lit).then(|| {
            self.lit = on;
            on
        });
        let rearm_after = if on { self.light.expires().map(|at| (at - now).max(0.05)) } else { None };
        Update { changed, rearm_after }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `Date(timeIntervalSinceReferenceDate: 1000)`, since 1970.
    const T0: f64 = 978_307_200.0 + 1000.0;

    fn info(state: &str, pid: &str) -> UserInfo {
        json!({"state": state, "pid": pid}).as_object().unwrap().clone()
    }

    fn i(state: &str) -> UserInfo {
        info(state, "4242")
    }

    fn obj(v: serde_json::Value) -> UserInfo {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn listening_lights_and_stopped_puts_it_out() {
        let mut light = DictationLight::new(Some(4242));
        assert!(!light.is_lit(T0));
        light.receive(Some(&i("listening")), T0);
        assert!(light.is_lit(T0));
        light.receive(Some(&i("stopped")), T0 + 0.5);
        assert!(!light.is_lit(T0 + 0.5));
        assert_eq!(light.expires(), None);
    }

    /// A lost "stopped" leaves the gem blue for at most `STALE`.
    #[test]
    fn without_a_refresh_the_light_goes_out_by_itself() {
        let mut light = DictationLight::new(Some(4242));
        light.receive(Some(&i("listening")), T0);
        assert!(light.is_lit(T0 + STALE - 0.01));
        assert!(!light.is_lit(T0 + STALE));
        assert_eq!(light.expires(), Some(T0 + STALE));
    }

    #[test]
    fn a_refresh_keeps_it_lit() {
        let mut light = DictationLight::new(Some(4242));
        light.receive(Some(&i("listening")), T0);
        light.receive(Some(&i("listening")), T0 + 2.0);
        assert!(light.is_lit(T0 + 4.0));
        assert_eq!(light.expires(), Some(T0 + 2.0 + STALE));
    }

    /// Only the Loupe that launched this app counts.
    #[test]
    fn another_loupe_is_ignored() {
        let mut light = DictationLight::new(Some(4242));
        light.receive(Some(&info("listening", "999")), T0);
        assert!(!light.is_lit(T0));
        light.receive(Some(&i("listening")), T0);
        light.receive(Some(&info("stopped", "999")), T0);
        assert!(light.is_lit(T0), "another Loupe's stop put it out");
        light.receive(Some(&obj(json!({"state": "listening"}))), T0 + 1.0);
        assert_eq!(light.last_listening(), Some(T0), "a notification without a pid counted");
    }

    #[test]
    fn without_loupe_any_poster_counts() {
        let mut light = DictationLight::new(None);
        light.receive(Some(&obj(json!({"state": "listening"}))), T0);
        assert!(light.is_lit(T0));
    }

    #[test]
    fn unknown_or_missing_states_change_nothing() {
        let mut light = DictationLight::new(Some(4242));
        light.receive(Some(&i("listening")), T0);
        light.receive(Some(&i("paused")), T0 + 1.0);
        light.receive(None, T0 + 1.0);
        light.receive(Some(&obj(json!({"pid": "4242"}))), T0 + 1.0);
        assert_eq!(light.last_listening(), Some(T0));
    }

    #[test]
    fn the_watch_reports_each_change_once_and_rearms_until_the_light_goes_out() {
        let mut w = DictationWatch::new(Some(4242));
        assert_eq!(w.received(Some(&i("listening")), T0), Update { changed: Some(true), rearm_after: Some(STALE) });
        assert_eq!(w.received(Some(&i("listening")), T0 + 1.0), Update { changed: None, rearm_after: Some(STALE) });
        // The timer fires at the expiry: the light goes out.
        assert_eq!(w.update(T0 + 1.0 + STALE), Update { changed: Some(false), rearm_after: None });
        assert_eq!(w.update(T0 + 10.0), Update { changed: None, rearm_after: None });
        w.received(Some(&i("listening")), T0 + 20.0);
        assert_eq!(w.update(T0 + 22.99).rearm_after, Some(0.05), "never less than 0.05 seconds");
        assert_eq!(w.received(Some(&i("stopped")), T0 + 23.0), Update { changed: Some(false), rearm_after: None });
    }
}
