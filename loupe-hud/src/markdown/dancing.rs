//! Dancing text (DancingText.swift): each glyph bobs on its own phase, so a
//! wave travels along the line. Every number and decision of the glyph
//! view is here; `ui/dancing_text.rs` builds its layers.

/// The default that turns the dance off when false; absent means on.
pub const DEFAULTS_KEY: &str = "dancingText";
/// The face asked for first; the system font when it is missing.
pub const FAMILY: &str = "Fira Sans";
/// DancingTextToggle's label, a mini switch in Fira Sans 12.
pub const TOGGLE_LABEL: &str = "Dancing project names";
pub const TOGGLE_FONT_SIZE: f64 = 12.0;

/// Vertical travel in points, either side of the baseline.
pub const LIFT: f64 = 0.7;
/// Seconds per full bob.
pub const PERIOD: f64 = 2.8;
/// Seconds each glyph lags its left neighbor: the wavelength of the wave.
pub const GLYPH_LAG: f64 = 0.25;
/// Room around each glyph layer so overhangs and the lift are not clipped.
pub const PAD: f64 = 2.0;
/// The animation's key on each glyph layer.
pub const ANIMATION_KEY: &str = "bob";
/// The animated key path.
pub const KEY_PATH: &str = "transform.translation.y";
/// The text a too-wide line is truncated with, at its end.
pub const TRUNCATION: &str = "…";

/// One glyph's bob: a `CABasicAnimation` on [`KEY_PATH`].
#[derive(Debug, Clone, PartialEq)]
pub struct Bob {
    pub from: f64,
    pub to: f64,
    pub duration: f64,
    pub autoreverses: bool,
    /// `.infinity`.
    pub repeat_count: f32,
    /// A fixed time on the media clock, so every glyph of every label is on
    /// one clock and a rebuilt label rejoins the wave in step.
    pub begin_time: f64,
    pub removed_on_completion: bool,
    /// `CAFrameRateRange(minimum: 15, maximum: 30, preferred: 30)`.
    pub frame_rate: (f32, f32, f32),
}

/// `bob(index:)`, ease in and out.
pub fn bob(index: usize) -> Bob {
    Bob {
        from: -LIFT,
        to: LIFT,
        duration: PERIOD / 2.0,
        autoreverses: true,
        repeat_count: f32::INFINITY,
        begin_time: 1.0 + index as f64 * GLYPH_LAG,
        removed_on_completion: false,
        frame_rate: (15.0, 30.0, 30.0),
    }
}

/// DancingText's body: the glyph view when the default is on (absent is
/// on) and Reduce Motion is off; else plain text on one line.
pub fn dances(enabled_default: Option<bool>, reduce_motion: bool) -> bool {
    enabled_default.unwrap_or(true) && !reduce_motion
}

/// DancingText's body is rebuilt the moment `@AppStorage("dancingText")`
/// or `accessibilityReduceMotion` changes: true when the body showing
/// (`showing_dance`, or None before the first) is no longer the one the
/// default and Reduce Motion now ask for.
pub fn body_changes(showing_dance: Option<bool>, enabled_default: Option<bool>, reduce_motion: bool) -> bool {
    showing_dance != Some(dances(enabled_default, reduce_motion))
}

/// `isFocused`: in a window, and that window is key or the app is active.
pub fn is_focused(in_window: bool, window_is_key: bool, app_is_active: bool) -> bool {
    in_window && (window_is_key || app_is_active)
}

/// `idealSize`: the line's width and the font's line height, each rounded
/// up.
pub fn ideal_size(line_width: f64, ascender: f64, descender: f64, leading: f64) -> (f64, f64) {
    (line_width.ceil(), (ascender - descender + leading).ceil())
}

/// `sizeThatFits`: the ideal width capped by the proposal, the ideal height.
pub fn size_that_fits(ideal: (f64, f64), proposed_width: Option<f64>) -> (f64, f64) {
    (ideal.0.min(proposed_width.unwrap_or(ideal.0)), ideal.1)
}

/// The baseline in the view, centering the font's ascender and descender
/// in the bounds' height (the descender is negative).
pub fn baseline(height: f64, ascender: f64, descender: f64) -> f64 {
    (height - (ascender - descender)) / 2.0 - descender
}

/// A glyph layer's frame (x, y, width, height), padded on every side.
pub fn glyph_frame(position_x: f64, advance_width: f64, height: f64) -> (f64, f64, f64, f64) {
    (position_x - PAD, -PAD, advance_width + 2.0 * PAD, height + 2.0 * PAD)
}

/// Where a glyph is drawn inside its layer.
pub fn glyph_origin(baseline: f64) -> (f64, f64) {
    (PAD, baseline + PAD)
}

/// `rebuild`'s guard: no glyphs for an empty string or a zero width.
pub fn builds_glyphs(width: f64, text: &str) -> bool {
    width > 0.0 && !text.is_empty()
}

/// The line is truncated when it is wider than the bounds.
pub fn truncates(line_width: f64, bounds_width: f64) -> bool {
    line_width > bounds_width
}

/// What the glyphs were last built for: `layout()` rebuilds only when the
/// text, the font or the width changed.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltFor {
    pub text: String,
    /// The font's name and size (NSFont equality).
    pub font: (String, f64),
    pub width: f64,
}

pub fn needs_rebuild(built: Option<&BuiltFor>, text: &str, font: &(String, f64), width: f64) -> bool {
    !matches!(built, Some(b) if b.text == text && &b.font == font && b.width == width)
}

/// What `updateDance` does to one glyph layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DanceStep {
    Add,
    Keep,
    Remove,
}

pub fn dance_step(focused: bool, has_animation: bool) -> DanceStep {
    match (focused, has_animation) {
        (true, false) => DanceStep::Add,
        (true, true) => DanceStep::Keep,
        (false, _) => DanceStep::Remove,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_glyph_lags_its_neighbor_by_a_quarter_second() {
        let b = bob(3);
        assert_eq!(b.begin_time, 1.75);
        assert_eq!((b.from, b.to, b.duration), (-0.7, 0.7, 1.4));
        assert!(b.autoreverses && !b.removed_on_completion && b.repeat_count.is_infinite());
        assert_eq!(b.frame_rate, (15.0, 30.0, 30.0));
    }

    #[test]
    fn the_dance_needs_the_default_on_and_motion_allowed() {
        assert!(dances(None, false));
        assert!(dances(Some(true), false));
        assert!(!dances(Some(false), false));
        assert!(!dances(None, true));
    }

    #[test]
    fn a_flip_of_the_toggle_or_reduce_motion_swaps_the_body_at_once() {
        assert!(body_changes(None, None, false));
        assert!(!body_changes(Some(true), None, false));
        assert!(body_changes(Some(true), Some(false), false));
        assert!(body_changes(Some(false), Some(true), false));
        assert!(body_changes(Some(true), Some(true), true));
        assert!(!body_changes(Some(false), Some(true), true));
    }

    #[test]
    fn focus_needs_a_window_that_is_key_or_an_active_app() {
        assert!(!is_focused(false, true, true));
        assert!(is_focused(true, false, true));
        assert!(is_focused(true, true, false));
        assert!(!is_focused(true, false, false));
    }

    #[test]
    fn sizes_round_up_and_the_proposal_caps_the_width() {
        assert_eq!(ideal_size(40.2, 13.6, -4.1, 0.0), (41.0, 18.0));
        assert_eq!(size_that_fits((41.0, 18.0), Some(30.0)), (30.0, 18.0));
        assert_eq!(size_that_fits((41.0, 18.0), None), (41.0, 18.0));
    }

    #[test]
    fn glyph_geometry_is_padded_around_the_baseline() {
        assert_eq!(baseline(18.0, 13.0, -4.0), 4.5);
        assert_eq!(glyph_frame(10.0, 7.0, 18.0), (8.0, -2.0, 11.0, 22.0));
        assert_eq!(glyph_origin(4.5), (2.0, 6.5));
    }

    #[test]
    fn rebuilds_follow_text_font_and_width() {
        let font = ("FiraSans-Regular".to_string(), 14.0);
        let b = BuiltFor { text: "a".into(), font: font.clone(), width: 10.0 };
        assert!(!needs_rebuild(Some(&b), "a", &font, 10.0));
        assert!(needs_rebuild(Some(&b), "a", &font, 11.0));
        assert!(needs_rebuild(None, "a", &font, 10.0));
        assert!(!builds_glyphs(0.0, "a") && !builds_glyphs(5.0, "") && builds_glyphs(5.0, "a"));
        assert!(truncates(11.0, 10.0) && !truncates(10.0, 10.0));
    }

    #[test]
    fn unfocused_glyphs_rest_and_focused_ones_start_once() {
        assert_eq!(dance_step(true, false), DanceStep::Add);
        assert_eq!(dance_step(true, true), DanceStep::Keep);
        assert_eq!(dance_step(false, true), DanceStep::Remove);
    }
}
