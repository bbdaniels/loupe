//! The session box under the gem: the panel and view half of
//! Services/AskBoxWatch.swift (`show`, `makePanel`, `AskBoxView`). What the
//! box says in each phase, how tall it may be and where it sits are here;
//! `ui/shell.rs` draws it and implements `askbox::watch::BoxDisplay`.

use super::panel::{behavior, level, style, WindowSpec};
use crate::askbox::ask_box::Phase;
use crate::system::panel::Rect;
use unicode_segmentation::UnicodeSegmentation;

pub const WIDTH: f64 = 380.0;
pub const MAX_HEIGHT: f64 = 440.0;
pub const PADDING: f64 = 12.0;
pub const SPACING: f64 = 8.0;
pub const CORNER_RADIUS: f64 = 10.0;
pub const LABEL_FONT_SIZE: f64 = 11.0;
pub const TEXT_FONT_SIZE: f64 = 13.0;
pub const LOG_CATEGORY: &str = "AskBox";

/// `makePanel`: borderless and non-activating, over the menu bar's level,
/// on every Space, never key.
pub fn panel() -> WindowSpec {
    WindowSpec {
        content_size: (0.0, 0.0),
        style_mask: style::BORDERLESS | style::NONACTIVATING_PANEL,
        defer: true,
        level: level::STATUS_BAR,
        floating_panel: false,
        hides_on_deactivate: false,
        tool_tips_when_inactive: false,
        // Not set in Swift: an NSPanel's default.
        released_when_closed: false,
        collection_behavior: behavior::CAN_JOIN_ALL_SPACES | behavior::FULL_SCREEN_AUXILIARY | behavior::TRANSIENT,
        opaque: false,
        has_shadow: true,
        titlebar_transparent: false,
        title_hidden: false,
        window_buttons_hidden: false,
        movable_by_background: false,
        min_size: None,
    }
}

/// The colors the view names, resolved by AppKit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Blue,
    Primary,
    Secondary,
}

/// What `AskBoxView` shows for a phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxText {
    pub label: &'static str,
    pub label_tone: Tone,
    /// Empty: no question line.
    pub question: String,
    /// Secondary once there is an answer under it.
    pub question_tone: Tone,
    pub answer: Option<String>,
    /// "Open session", hidden while listening.
    pub shows_open_session: bool,
    /// Allow and Deny: a permission the gate can take a verdict on.
    pub can_decide: bool,
}

impl BoxText {
    /// `if !question.isEmpty` (AskBoxWatch.swift): an empty question, a box
    /// listening before any words arrive, shows no line at all, not a blank
    /// one that still takes its height and spacing.
    pub fn shows_question(&self) -> bool {
        !self.question.is_empty()
    }
}

pub fn text(phase: &Phase) -> BoxText {
    let label = match phase {
        Phase::Hidden => "",
        Phase::Listening(_) => "Listening",
        Phase::Sending(_) => "Sending",
        Phase::Working(_) => "Working",
        Phase::Reply { .. } => "Reply",
        Phase::Approval { .. } => "Waiting on a permission",
        Phase::Failed { .. } => "Not answered",
    };
    let question = match phase {
        Phase::Hidden => String::new(),
        Phase::Listening(t) | Phase::Sending(t) | Phase::Working(t) => t.clone(),
        Phase::Reply { question, .. } | Phase::Failed { question, .. } | Phase::Approval { question, .. } => {
            question.clone()
        }
    };
    let answer = match phase {
        Phase::Reply { text, .. } => Some(text.clone()),
        Phase::Approval { request, .. } => Some(request.clone()),
        Phase::Failed { reason, .. } => Some(capitalize_first(reason)),
        _ => None,
    };
    let listening = matches!(phase, Phase::Listening(_));
    BoxText {
        label,
        label_tone: if listening { Tone::Blue } else { Tone::Secondary },
        question,
        question_tone: if answer.is_none() { Tone::Primary } else { Tone::Secondary },
        answer,
        shows_open_session: !listening,
        can_decide: matches!(phase, Phase::Approval { id: Some(_), .. }),
    }
}

/// `reason.prefix(1).uppercased() + reason.dropFirst()`: the first
/// character (a grapheme cluster) upper-cased with the full mapping, so "ß"
/// becomes "SS".
pub fn capitalize_first(s: &str) -> String {
    let mut g = s.graphemes(true);
    match g.next() {
        Some(first) => first.to_uppercase() + g.as_str(),
        None => String::new(),
    }
}

/// How tall the box is and whether its text scrolls, given the height the
/// content asks for at [`WIDTH`]: past [`MAX_HEIGHT`] the box is that tall
/// and the text scrolls in what is left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxHeight {
    pub height: f64,
    /// The scroll view's height when the text scrolls.
    pub scroll: Option<f64>,
}

pub fn height(fitting: f64, can_decide: bool) -> BoxHeight {
    if fitting > MAX_HEIGHT {
        // The label row and the paddings, and the buttons' row when shown.
        BoxHeight { height: MAX_HEIGHT, scroll: Some(MAX_HEIGHT - if can_decide { 84.0 } else { 52.0 }) }
    } else {
        BoxHeight { height: fitting, scroll: None }
    }
}

/// The box's frame: centered under the gem's window, kept 8 points inside
/// the screen's visible frame, 6 points below the gem. `screen` is the
/// gem window's screen's visible frame, else the main screen's, else the
/// gem's own frame (Swift's fallback chain).
pub fn frame(under: Rect, screen: Option<Rect>, main_screen: Option<Rect>, height: f64) -> Rect {
    let screen = screen.or(main_screen).unwrap_or(under);
    let mid_x = under.x + under.width / 2.0;
    let x = (mid_x - WIDTH / 2.0).max(screen.x + 8.0).min(screen.max_x() - WIDTH - 8.0);
    Rect::new(x, under.min_y() - height - 6.0, WIDTH, height)
}

/// What `show()` does: hide the box (for `Phase::Hidden`, or no gem to sit
/// under), or show it.
pub fn shows(phase: &Phase, has_anchor: bool) -> bool {
    *phase != Phase::Hidden && has_anchor
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> String {
        x.to_string()
    }

    #[test]
    fn each_phase_says_what_the_box_is_doing() {
        let t = text(&Phase::Listening(s("what is")));
        assert_eq!((t.label, t.label_tone, t.question.as_str(), t.answer.as_deref()), ("Listening", Tone::Blue, "what is", None));
        assert!(!t.shows_open_session && !t.can_decide);
        assert_eq!(t.question_tone, Tone::Primary);

        let t = text(&Phase::Sending(s("q")));
        assert_eq!((t.label, t.label_tone), ("Sending", Tone::Secondary));
        assert!(t.shows_open_session);
        assert_eq!(text(&Phase::Working(s("q"))).label, "Working");

        let t = text(&Phase::Reply { question: s("q"), text: s("a") });
        assert_eq!((t.label, t.question.as_str(), t.answer.as_deref(), t.question_tone), ("Reply", "q", Some("a"), Tone::Secondary));

        let t = text(&Phase::Approval { question: s("q"), request: s("Bash: ls"), id: Some(s("r1")) });
        assert_eq!((t.label, t.answer.as_deref(), t.can_decide), ("Waiting on a permission", Some("Bash: ls"), true));
        let t = text(&Phase::Approval { question: s("q"), request: s("Bash: ls"), id: None });
        assert!(!t.can_decide);

        let t = text(&Phase::Failed { question: s("q"), reason: s("no session is open") });
        assert_eq!((t.label, t.answer.as_deref()), ("Not answered", Some("No session is open")));

        let t = text(&Phase::Hidden);
        assert_eq!((t.label, t.question.as_str(), t.answer), ("", "", None));
    }

    /// The box shows its question line only when there are words, as
    /// AskBoxWatch.swift's `if !question.isEmpty`: listening before any
    /// words arrive has none.
    #[test]
    fn an_empty_question_shows_no_line() {
        assert!(!text(&Phase::Listening(s(""))).shows_question());
        assert!(text(&Phase::Listening(s("what is"))).shows_question());
        assert!(text(&Phase::Reply { question: s("q"), text: s("a") }).shows_question());
    }

    #[test]
    fn the_first_character_is_upper_cased_whole() {
        assert_eq!(capitalize_first("straße"), "Straße");
        assert_eq!(capitalize_first("ßig"), "SSig");
        assert_eq!(capitalize_first("e\u{301}t\u{e9}"), "E\u{301}t\u{e9}");
        assert_eq!(capitalize_first(""), "");
    }

    #[test]
    fn a_tall_box_stops_at_440_and_its_text_scrolls() {
        assert_eq!(height(200.0, false), BoxHeight { height: 200.0, scroll: None });
        assert_eq!(height(440.0, true), BoxHeight { height: 440.0, scroll: None });
        assert_eq!(height(900.0, false), BoxHeight { height: 440.0, scroll: Some(388.0) });
        assert_eq!(height(900.0, true), BoxHeight { height: 440.0, scroll: Some(356.0) });
    }

    #[test]
    fn the_box_sits_under_the_gem_inside_the_screen() {
        let screen = Rect::new(0.0, 0.0, 1512.0, 944.0);
        // The gem in the middle of the menu bar: centered under it.
        let gem = Rect::new(1000.0, 944.0, 24.0, 24.0);
        assert_eq!(frame(gem, Some(screen), None, 100.0), Rect::new(822.0, 838.0, 380.0, 100.0));
        // At the right edge: 8 points in from it.
        let gem = Rect::new(1490.0, 944.0, 24.0, 24.0);
        assert_eq!(frame(gem, Some(screen), None, 100.0).x, 1124.0);
        // At the left edge: 8 points in.
        let gem = Rect::new(4.0, 944.0, 24.0, 24.0);
        assert_eq!(frame(gem, Some(screen), None, 100.0).x, 8.0);
        // No screen of its own: the main screen, else the gem's frame.
        assert_eq!(frame(gem, None, Some(screen), 100.0).x, 8.0);
        // The gem's own frame is narrower than the box, so the right-edge
        // clamp wins (Swift's min of max): 28 - 380 - 8.
        assert_eq!(frame(gem, None, None, 100.0).x, -360.0);
    }

    #[test]
    fn the_box_hides_without_a_phase_or_a_gem() {
        assert!(!shows(&Phase::Hidden, true));
        assert!(!shows(&Phase::Working(s("q")), false));
        assert!(shows(&Phase::Working(s("q")), true));
    }
}
