//! ScreenCoverView.swift's values: the agent line and the activity
//! signature, the breath, the glow and its pulse, the layout from the
//! screen's size, and each text with its font and color.

use crate::sessions::agent::{AgentDisplayState, AgentSession};

/// `glowRest`: the glow between pulses.
pub const GLOW_REST: f64 = 0.06;
/// `phaseTarget`: the phase the linear animation runs to.
pub const PHASE_TARGET: f64 = 100_000.0;
/// One phase unit lasts this long: one breath.
pub const BREATH_PERIOD: f64 = 12.0;
/// The pulse's rise to full glow, `easeInOut(duration: 1.1)`, and the
/// delay before the fall.
pub const PULSE_RISE: f64 = 1.1;
/// The fall back to rest, `easeInOut(duration: 1.5)`.
pub const PULSE_FALL: f64 = 1.5;
/// `statusLine.frame(height: 22)`.
pub const STATUS_LINE_HEIGHT: f64 = 22.0;
/// The gem's `accessibilityLabel`.
pub const GEM_ACCESSIBILITY_LABEL: &str = "Loupe";
/// The asset the gem is drawn from.
pub const GEM_IMAGE: crate::assets::Asset = crate::assets::LOUPE_GEM;
pub const AUTHENTICATING_TEXT: &str = "Authenticating… Escape cancels";
pub const UNLOCK_WITH_TOUCH_ID_TEXT: &str = "Press any key to unlock with Touch ID";
pub const UNLOCK_TEXT: &str = "Press any key to unlock";

/// `breathe`: 0.5 under Reduce Motion, else `(sin(phase * 2π) + 1) / 2`.
pub fn breathe(phase: f64, reduce_motion: bool) -> f64 {
    if reduce_motion {
        return 0.5;
    }
    ((phase * 2.0 * std::f64::consts::PI).sin() + 1.0) / 2.0
}

/// The phase `elapsed` seconds into the linear animation, which runs from 0
/// to [`PHASE_TARGET`] over `12 * PHASE_TARGET` seconds and then repeats
/// from 0 (`repeatForever(autoreverses: false)`; it lasts about two weeks).
pub fn phase_at(elapsed: f64) -> f64 {
    let duration = BREATH_PERIOD * PHASE_TARGET;
    elapsed.max(0.0).rem_euclid(duration) / BREATH_PERIOD
}

/// Whether the gem breathes now. `startBreathing` sets the phase running
/// once, on appear, and not at all when Reduce Motion is on then; `breathe`
/// reads Reduce Motion live after that. So turning Reduce Motion on while
/// the cover is up stills the gem at half at once, and turning it off
/// again resumes the breath where the running phase is, while a phase that
/// was never set running (Reduce Motion on at appear) keeps the gem still.
pub fn gem_breathes(phase_running: bool, reduce_motion_now: bool) -> bool {
    phase_running && !reduce_motion_now
}

/// `.grayscale(1)` on premultiplied 8 bit RGBA pixels, in place: each
/// pixel's color becomes its Rec. 709 luma (0.2126 R + 0.7152 G +
/// 0.0722 B, on the stored values), alpha kept. Taken as SwiftUI's
/// grayscale, which Apple does not document; Core Image's desaturation and
/// the CSS grayscale filter use these weights. Premultiplied values stay
/// valid, since the weights sum to one.
pub fn grayscale_rgba(pixels: &mut [u8]) {
    for p in pixels.chunks_exact_mut(4) {
        let luma = 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
        let y = (luma.round() as u8).min(p[3]);
        p[0] = y;
        p[1] = y;
        p[2] = y;
    }
}

/// `liveAgents`: the agents whose process is alive.
pub fn live_agents(agents: &[AgentSession]) -> Vec<&AgentSession> {
    agents.iter().filter(|a| a.is_alive).collect()
}

/// `needsInputCount`: the live agents in the Needs input bucket.
pub fn needs_input_count(agents: &[AgentSession]) -> usize {
    live_agents(agents).iter().filter(|a| a.bucket() == AgentDisplayState::NeedsInput).count()
}

/// `activitySignature`: each live agent's `id:bucket label`, sorted and
/// joined by `|`. A change pulses the glow.
pub fn activity_signature(agents: &[AgentSession]) -> String {
    let mut parts: Vec<String> = live_agents(agents).iter().map(|a| format!("{}:{}", a.id, a.bucket().label())).collect();
    parts.sort();
    parts.join("|")
}

/// `agentLine`. Kept as Swift has it: the count after the dot is not
/// inflected ("2 needs input").
pub fn agent_line(agents: &[AgentSession]) -> String {
    let count = live_agents(agents).len();
    let base = if count == 1 { "1 agent running".to_string() } else { format!("{count} agents running") };
    let needs = needs_input_count(agents);
    if needs == 0 {
        return base;
    }
    format!("{base} · {needs} needs input")
}

/// `startBreathing`'s glow: twice the rest when an agent needs input and no
/// error shows, else the rest it starts at.
pub fn initial_glow(last_error: Option<&str>, needs_input: usize) -> f64 {
    if last_error.is_none() && needs_input > 0 { GLOW_REST * 2.0 } else { GLOW_REST }
}

/// What a pulse does now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PulseStart {
    /// Reduce Motion: the glow is set to rest, unanimated.
    Rest,
    /// Ease to full glow over [`PULSE_RISE`], then after [`PULSE_RISE`]
    /// call [`Glow::settle`] with this generation.
    Rise { generation: u64 },
}

/// `glowGeneration`: a newer pulse cancels an older one's fall.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Glow {
    pub generation: u64,
}

impl Glow {
    /// `pulse()`.
    pub fn pulse(&mut self, reduce_motion: bool) -> PulseStart {
        self.generation += 1;
        if reduce_motion { PulseStart::Rest } else { PulseStart::Rise { generation: self.generation } }
    }

    /// The delayed half of `pulse()`: the glow to fall to, and over how
    /// long, when no newer pulse came.
    pub fn settle(&self, generation: u64) -> Option<(f64, f64)> {
        (generation == self.generation).then_some((GLOW_REST, PULSE_FALL))
    }
}

/// The view's geometry from its size (`GeometryReader`), in points, with y
/// measured down from the top as SwiftUI does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The gem's side: `min(w * 0.16, h * 0.26)`.
    pub paw_size: f64,
    /// `max(pawSize * 0.12, 8)`: the stack's spacing.
    pub unit: f64,
    /// `unit * 0.55`: the primary content's spacing.
    pub primary_spacing: f64,
    /// `frame(maxWidth: w * 0.8)`.
    pub max_width: f64,
    /// `position(x: w / 2, y: h * 0.44)`: the stack's center.
    pub center_x: f64,
    pub center_y: f64,
    /// The glow's `endRadius`: `max(w, h) * 0.8`.
    pub glow_radius: f64,
}

pub fn layout(width: f64, height: f64) -> Layout {
    let paw_size = (width * 0.16).min(height * 0.26);
    let unit = (paw_size * 0.12).max(8.0);
    Layout {
        paw_size,
        unit,
        primary_spacing: unit * 0.55,
        max_width: width * 0.8,
        center_x: width / 2.0,
        center_y: height * 0.44,
        glow_radius: width.max(height) * 0.8,
    }
}

/// The radial gradient's stops as (accent opacity, location): the last is
/// `.clear`, which is the accent at zero.
pub fn glow_stops(glow: f64) -> [(f64, f64); 3] {
    [(0.26 * glow, 0.0), (0.12 * glow, 0.45), (0.0, 1.0)]
}

/// A shadow: color opacity, blur radius and downward offset, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub opacity: f64,
    pub radius: f64,
    pub y: f64,
}

/// The gem at one breath: its accent shadow, then the black one over it,
/// its downward offset and its opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GemLook {
    pub accent_shadow: Shadow,
    pub black_shadow: Shadow,
    pub offset_y: f64,
    pub opacity: f64,
}

pub fn gem_look(breathe: f64) -> GemLook {
    GemLook {
        accent_shadow: Shadow { opacity: 0.18 + breathe * 0.10, radius: 34.0 + breathe * 8.0, y: 10.0 },
        black_shadow: Shadow { opacity: 0.15, radius: 45.0, y: 30.0 },
        offset_y: breathe * 4.0,
        opacity: 0.55 + breathe * 0.25,
    }
}

/// A text's color: white, the system yellow or the system red, at an
/// opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    White(f64),
    Yellow(f64),
    Red(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
}

/// One line of text on the cover.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub size: f64,
    pub weight: Weight,
    pub monospaced: bool,
    pub tone: Tone,
    /// `multilineTextAlignment(.center)`; SwiftUI centers a single line in
    /// its stack either way.
    pub centered: bool,
}

/// What the status line reads from the service.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CoverStatus {
    pub is_authenticating: bool,
    pub last_error: Option<String>,
    pub requires_authentication: bool,
}

/// `statusLine`: authenticating, else the error, else the unlock hint.
pub fn status_line(status: &CoverStatus) -> Line {
    let (text, tone) = if status.is_authenticating {
        (AUTHENTICATING_TEXT.to_string(), Tone::White(0.45))
    } else if let Some(error) = &status.last_error {
        (error.clone(), Tone::Red(0.8))
    } else if status.requires_authentication {
        (UNLOCK_WITH_TOUCH_ID_TEXT.to_string(), Tone::White(0.22))
    } else {
        (UNLOCK_TEXT.to_string(), Tone::White(0.22))
    };
    Line { text, size: 13.0, weight: Weight::Regular, monospaced: false, tone, centered: false }
}

/// The primary display's three lines: the message, the agent line and the
/// status line.
pub fn primary_lines(lock_message: &str, agents: &[AgentSession], status: &CoverStatus) -> [Line; 3] {
    let needs = needs_input_count(agents);
    [
        Line {
            text: lock_message.to_string(),
            size: 24.0,
            weight: Weight::Medium,
            monospaced: false,
            tone: Tone::White(0.72),
            centered: true,
        },
        Line {
            text: agent_line(agents),
            size: 15.0,
            weight: Weight::Regular,
            monospaced: true,
            tone: if needs > 0 { Tone::Yellow(0.75) } else { Tone::White(0.40) },
            centered: false,
        },
        status_line(status),
    ]
}

/// Another display's one line: the message, smaller and dimmer.
pub fn secondary_line(lock_message: &str) -> Line {
    Line {
        text: lock_message.to_string(),
        size: 17.0,
        weight: Weight::Medium,
        monospaced: false,
        tone: Tone::White(0.32),
        centered: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, raw_state: &str, alive: bool) -> AgentSession {
        AgentSession { id: id.into(), raw_state: raw_state.into(), is_alive: alive, is_open: true, ..Default::default() }
    }

    fn needs_input(id: &str) -> AgentSession {
        let a = agent(id, "needs_input", true);
        assert_eq!(a.bucket(), AgentDisplayState::NeedsInput, "the fixture must be in the Needs input bucket");
        a
    }

    #[test]
    fn the_breath_is_still_at_half_under_reduce_motion() {
        assert_eq!(breathe(0.25, true), 0.5);
        assert_eq!(breathe(0.0, true), 0.5);
    }

    #[test]
    fn the_breath_follows_the_sine_from_half_through_full_and_empty() {
        assert!((breathe(0.0, false) - 0.5).abs() < 1e-12);
        assert!((breathe(0.25, false) - 1.0).abs() < 1e-12);
        assert!((breathe(0.5, false) - 0.5).abs() < 1e-12);
        assert!((breathe(0.75, false) - 0.0).abs() < 1e-12);
    }

    #[test]
    fn one_phase_unit_lasts_twelve_seconds_and_the_run_lasts_about_two_weeks() {
        assert_eq!(phase_at(0.0), 0.0);
        assert_eq!(phase_at(12.0), 1.0);
        assert_eq!(phase_at(3.0), 0.25);
        let run = BREATH_PERIOD * PHASE_TARGET;
        assert!((run / 86_400.0 - 13.9).abs() < 0.1);
        assert_eq!(phase_at(run + 6.0), 0.5);
    }

    #[test]
    fn only_live_agents_count_and_one_reads_singular() {
        let agents = vec![agent("a", "working", true), agent("b", "working", false)];
        assert_eq!(live_agents(&agents).len(), 1);
        assert_eq!(agent_line(&agents), "1 agent running");
        assert_eq!(agent_line(&[]), "0 agents running");
    }

    #[test]
    fn the_agent_line_adds_the_needs_input_count_without_inflecting_it() {
        let agents = vec![agent("a", "working", true), needs_input("b"), needs_input("c")];
        assert_eq!(needs_input_count(&agents), 2);
        assert_eq!(agent_line(&agents), "3 agents running · 2 needs input");
    }

    #[test]
    fn a_dead_agent_that_needs_input_is_not_counted() {
        let mut dead = needs_input("b");
        dead.is_alive = false;
        assert_eq!(needs_input_count(&[dead]), 0);
    }

    #[test]
    fn the_activity_signature_sorts_each_live_agents_id_and_bucket() {
        let agents = vec![agent("z", "working", true), needs_input("a"), agent("m", "working", false)];
        assert_eq!(activity_signature(&agents), "a:Needs input|z:Working");
        let reordered = vec![agents[1].clone(), agents[0].clone()];
        assert_eq!(activity_signature(&reordered), activity_signature(&agents));
        assert_eq!(activity_signature(&[]), "");
    }

    #[test]
    fn the_glow_starts_doubled_only_when_an_agent_needs_input_and_no_error_shows() {
        assert_eq!(initial_glow(None, 1), 0.12);
        assert_eq!(initial_glow(Some("Try again"), 1), GLOW_REST);
        assert_eq!(initial_glow(None, 0), GLOW_REST);
    }

    #[test]
    fn a_pulse_rises_then_falls_unless_a_newer_pulse_came() {
        let mut glow = Glow::default();
        let first = glow.pulse(false);
        assert_eq!(first, PulseStart::Rise { generation: 1 });
        assert_eq!(glow.settle(1), Some((GLOW_REST, PULSE_FALL)));
        let second = glow.pulse(false);
        assert_eq!(second, PulseStart::Rise { generation: 2 });
        assert_eq!(glow.settle(1), None);
        assert_eq!(glow.settle(2), Some((0.06, 1.5)));
    }

    #[test]
    fn under_reduce_motion_a_pulse_rests_and_still_cancels_an_older_fall() {
        let mut glow = Glow::default();
        let PulseStart::Rise { generation } = glow.pulse(false) else { panic!("expected a rise") };
        assert_eq!(glow.pulse(true), PulseStart::Rest);
        assert_eq!(glow.settle(generation), None);
    }

    #[test]
    fn the_layout_takes_the_gem_from_the_narrower_side() {
        let wide = layout(1440.0, 900.0);
        assert!((wide.paw_size - 230.4).abs() < 1e-9);
        assert!((wide.unit - 27.648).abs() < 1e-9);
        assert!((wide.primary_spacing - 27.648 * 0.55).abs() < 1e-9);
        assert_eq!(wide.max_width, 1152.0);
        assert_eq!((wide.center_x, wide.center_y), (720.0, 396.0));
        assert_eq!(wide.glow_radius, 1152.0);
        let tall = layout(1000.0, 500.0);
        assert_eq!(tall.paw_size, 130.0);
        assert_eq!(tall.glow_radius, 800.0);
    }

    #[test]
    fn the_unit_never_drops_below_eight_points() {
        let tiny = layout(200.0, 100.0);
        assert_eq!(tiny.paw_size, 26.0);
        assert_eq!(tiny.unit, 8.0);
    }

    #[test]
    fn the_glow_stops_scale_with_the_glow_and_end_clear() {
        assert_eq!(glow_stops(1.0), [(0.26, 0.0), (0.12, 0.45), (0.0, 1.0)]);
        let rest = glow_stops(GLOW_REST);
        assert!((rest[0].0 - 0.0156).abs() < 1e-12);
        assert!((rest[1].0 - 0.0072).abs() < 1e-12);
    }

    #[test]
    fn the_gem_brightens_lowers_and_spreads_its_shadow_with_the_breath() {
        let low = gem_look(0.0);
        assert_eq!(low.accent_shadow, Shadow { opacity: 0.18, radius: 34.0, y: 10.0 });
        assert_eq!(low.offset_y, 0.0);
        assert_eq!(low.opacity, 0.55);
        let high = gem_look(1.0);
        assert!((high.accent_shadow.opacity - 0.28).abs() < 1e-12);
        assert_eq!(high.accent_shadow.radius, 42.0);
        assert_eq!(high.offset_y, 4.0);
        assert_eq!(high.opacity, 0.80);
        assert_eq!(high.black_shadow, Shadow { opacity: 0.15, radius: 45.0, y: 30.0 });
    }

    #[test]
    fn the_status_line_prefers_authenticating_then_the_error_then_the_hint() {
        let mut s = CoverStatus { is_authenticating: true, last_error: Some("Try again".into()), requires_authentication: true };
        assert_eq!(status_line(&s).text, "Authenticating… Escape cancels");
        assert_eq!(status_line(&s).tone, Tone::White(0.45));
        s.is_authenticating = false;
        assert_eq!(status_line(&s).text, "Try again");
        assert_eq!(status_line(&s).tone, Tone::Red(0.8));
        s.last_error = None;
        assert_eq!(status_line(&s).text, "Press any key to unlock with Touch ID");
        s.requires_authentication = false;
        assert_eq!(status_line(&s).text, "Press any key to unlock");
        assert_eq!(status_line(&s).tone, Tone::White(0.22));
        assert_eq!(status_line(&s).size, 13.0);
    }

    #[test]
    fn the_primary_display_shows_the_message_large_and_the_agent_line_yellow_when_needed() {
        let status = CoverStatus { requires_authentication: true, ..Default::default() };
        let [message, agents_line, hint] = primary_lines("Hold on", &[needs_input("a")], &status);
        assert_eq!((message.text.as_str(), message.size, message.weight), ("Hold on", 24.0, Weight::Medium));
        assert_eq!(message.tone, Tone::White(0.72));
        assert!(message.centered);
        assert_eq!(agents_line.text, "1 agent running · 1 needs input");
        assert!(agents_line.monospaced);
        assert_eq!((agents_line.size, agents_line.tone), (15.0, Tone::Yellow(0.75)));
        assert_eq!(hint.text, UNLOCK_WITH_TOUCH_ID_TEXT);
        let [_, quiet, _] = primary_lines("Hold on", &[agent("a", "working", true)], &status);
        assert_eq!(quiet.tone, Tone::White(0.40));
    }

    #[test]
    fn another_display_shows_only_the_message_small_and_dim() {
        let line = secondary_line("Hold on");
        assert_eq!((line.text.as_str(), line.size, line.weight, line.tone), ("Hold on", 17.0, Weight::Medium, Tone::White(0.32)));
    }

    #[test]
    fn reduce_motion_turned_on_while_covered_stills_the_gem_and_turned_off_resumes_only_a_running_breath() {
        // Appeared with Reduce Motion off: the phase runs.
        assert!(gem_breathes(true, false));
        assert!(!gem_breathes(true, true), "turned on: still at half at once");
        assert!(gem_breathes(true, false), "turned off again: the breath resumes");
        // Appeared under Reduce Motion: the phase never ran, so the gem
        // stays still even once Reduce Motion is off.
        assert!(!gem_breathes(false, true));
        assert!(!gem_breathes(false, false));
    }

    #[test]
    fn the_gem_is_drawn_in_grays_with_its_alpha_kept() {
        // Opaque red, green and blue, a half transparent premultiplied
        // orange, and a clear pixel.
        let mut pixels = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 120, 60, 0, 128, 0, 0, 0, 0];
        grayscale_rgba(&mut pixels);
        assert_eq!(&pixels[0..4], &[54, 54, 54, 255]);
        assert_eq!(&pixels[4..8], &[182, 182, 182, 255]);
        assert_eq!(&pixels[8..12], &[18, 18, 18, 255]);
        // 0.2126 * 120 + 0.7152 * 60 = 68.4.
        assert_eq!(&pixels[12..16], &[68, 68, 68, 128]);
        assert_eq!(&pixels[16..20], &[0, 0, 0, 0]);
        // White stays white: the weights sum to one.
        let mut white = [255, 255, 255, 255];
        grayscale_rgba(&mut white);
        assert_eq!(white, [255, 255, 255, 255]);
    }
}
