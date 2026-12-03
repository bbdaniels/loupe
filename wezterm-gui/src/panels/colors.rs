//! Ink colors: Claude Code draws light text for a dark theme, and a panel is
//! a light fill, so every glyph color is remapped to dark ink, muted ink or a
//! darkened accent, and cell backgrounds to a pale tint or nothing.

use super::{Rgb, BEN_BG, INK, INK_MUTED, PASTEL_LIGHTNESS, PASTEL_SATURATION};

/// Saturation below this counts as a grey.
const GREY_SATURATION: f32 = 0.15;
/// Lightness at or above this is Claude Code's near white foreground (a pale
/// tint such as #cdd6f4 included), not an accent, so it becomes plain ink
/// whatever its saturation.
const NEAR_WHITE_LIGHTNESS: f32 = 0.85;
/// A grey at or above this lightness becomes ink.
const LIGHT_GREY_LIGHTNESS: f32 = 0.75;
/// A grey at or above this lightness (and below the light grey one) becomes
/// muted ink; darker greys are kept.
const MID_GREY_LIGHTNESS: f32 = 0.35;
/// Minimum contrast ratio of a darkened accent against its fill.
const MIN_CONTRAST: f32 = 4.5;
/// Lightness lost per step while darkening an accent.
const DARKEN_STEP: f32 = 0.02;
/// Lightness of a cell background tint.
const BG_LIGHTNESS: f32 = 0.90;

fn linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.03928 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance((r, g, b): Rgb) -> f32 {
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// The WCAG contrast ratio of two colors, from 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Hue in degrees (0 to 360), saturation and lightness (0 to 1).
fn to_hsl((r, g, b): Rgb) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (byte(r), byte(g), byte(b))
}

/// The hue of a color in degrees.
#[cfg(test)]
fn hue(c: Rgb) -> f32 {
    to_hsl(c).0
}

/// A foreground color remapped for text on `fill`.
pub fn ink_fg(fg: Rgb, fill: Rgb) -> Rgb {
    let (h, s, l) = to_hsl(fg);
    if l >= NEAR_WHITE_LIGHTNESS {
        return INK;
    }
    if s < GREY_SATURATION {
        return if l >= LIGHT_GREY_LIGHTNESS {
            INK
        } else if l >= MID_GREY_LIGHTNESS {
            INK_MUTED
        } else {
            fg
        };
    }
    let mut l = l;
    let mut out = fg;
    while contrast(out, fill) < MIN_CONTRAST && l > 0.0 {
        l = (l - DARKEN_STEP).max(0.0);
        out = from_hsl(h, s, l);
    }
    out
}

/// A pale pastel of `bg`'s hue, for Claude's panels: the hue of the pane's
/// color at `PASTEL_SATURATION` and `PASTEL_LIGHTNESS`, whatever the pane's own
/// saturation and lightness, so the panel reads as that color even with no
/// white beside it. A grey pane, which has no hue to give, gets white.
pub fn pastel(bg: Rgb) -> Rgb {
    let (h, s, _) = to_hsl(bg);
    if s < GREY_SATURATION / 2.0 {
        return (0xff, 0xff, 0xff);
    }
    from_hsl(h, PASTEL_SATURATION, PASTEL_LIGHTNESS)
}

/// A cell background remapped for a panel; `None` means draw no cell
/// background (the default background and Ben's message background, which the
/// panel fill replaces).
pub fn ink_bg(bg: Option<Rgb>) -> Option<Rgb> {
    let bg = bg?;
    if BEN_BG.contains(&bg) {
        return None;
    }
    let (h, s, _) = to_hsl(bg);
    Some(from_hsl(h, s, BG_LIGHTNESS))
}

#[cfg(test)]
mod tests {
    use super::super::{BEN_FILL, CLAUDE_FILL};
    use super::*;

    #[test]
    fn greys_become_ink() {
        assert_eq!(ink_fg((255, 255, 255), CLAUDE_FILL), INK);
        assert_eq!(ink_fg((205, 214, 244), BEN_FILL), INK);
        assert_eq!(ink_fg((153, 153, 153), CLAUDE_FILL), INK_MUTED);
        assert_eq!(ink_fg((136, 136, 136), CLAUDE_FILL), INK_MUTED);
        assert_eq!(ink_fg((20, 20, 20), CLAUDE_FILL), (20, 20, 20));
    }

    #[test]
    fn near_white_is_ink_at_the_threshold() {
        // Saturated pale blue just above and just below the threshold.
        let above = from_hsl(220.0, 0.9, NEAR_WHITE_LIGHTNESS + 0.01);
        let below = from_hsl(220.0, 0.9, NEAR_WHITE_LIGHTNESS - 0.03);
        assert_eq!(ink_fg(above, CLAUDE_FILL), INK);
        assert_ne!(ink_fg(below, CLAUDE_FILL), INK);
    }

    #[test]
    fn accents_darken_to_4_5() {
        for fill in [CLAUDE_FILL, BEN_FILL] {
            for c in [(215, 119, 87), (78, 186, 101), (255, 107, 128)] {
                let d = ink_fg(c, fill);
                assert!(contrast(d, fill) >= 4.5, "{:?} on {:?}", c, fill);
                assert!((hue(d) - hue(c)).abs() < 3.0);
            }
        }
    }

    #[test]
    fn cell_backgrounds() {
        assert_eq!(ink_bg(None), None);
        assert_eq!(ink_bg(Some((55, 55, 55))), None);
        assert_eq!(ink_bg(Some((70, 70, 70))), None);
        let g = ink_bg(Some((2, 40, 0))).unwrap();
        assert!(contrast(INK, g) >= 7.0);
        assert!((hue(g) - hue((2, 40, 0))).abs() < 3.0);
    }
}
