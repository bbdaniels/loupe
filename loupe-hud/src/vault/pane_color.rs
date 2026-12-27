//! The color a session's terminal pane gets, and the pastel its Claude panels
//! are filled with (`PaneColor` in VaultProjectTree.swift). `color` is a port
//! of `project_color` in bbdaniels/personal, `deploy/mac/wezterm/sessions.py`;
//! `pastel` is Loupe's rule for a Claude panel's fill
//! (`wezterm-gui/src/panels/colors.rs`), in the same 32-bit float arithmetic.

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// The key `sessions.py` colors a pane by: the last component of the
/// session's directory, after dropping one trailing "/"; "Projects" when that
/// is empty.
pub fn folder_of(path: &str) -> String {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    let last = trimmed.rsplit('/').next().unwrap_or("");
    if last.is_empty() { "Projects".to_string() } else { last.to_string() }
}

/// `project_color(name)`: hue from the first four bytes of the name's
/// SHA-256 times the golden ratio, saturation 0.55 to 0.90 and value 0.40 to
/// 0.52 from the next two, each channel truncated as Python's `int()` does.
pub fn color(folder: &str) -> Rgb {
    let b = Sha256::digest(folder.as_bytes());
    let seed = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let hue = (seed as f64 * 0.618033988749895) % 1.0;
    let sat = 0.55 + b[4] as f64 / 255.0 * 0.35;
    let light = 0.20 + b[5] as f64 / 255.0 * 0.06;
    let (r, g, bl) = hsv_to_rgb(hue, sat, light * 2.0);
    // Swift's UInt8(_:) truncates toward zero, as `as u8` does here; the
    // values are within 0 to 255, so neither traps nor saturates.
    Rgb { r: (r * 255.0) as u8, g: (g * 255.0) as u8, b: (bl * 255.0) as u8 }
}

/// The color of a session's own pane, which its Projects line is drawn in:
/// its project's, as the lights file tells `sessions.py`
/// (`VaultProjectService::tab_color`), or its own directory's when it is
/// filed under no project or one with no launch directory (None when neither
/// is known).
pub fn session(cwd: Option<&str>, project: Option<Rgb>) -> Option<Rgb> {
    project.or_else(|| cwd.filter(|c| !c.is_empty()).map(|c| color(&folder_of(c))))
}

/// Python's `colorsys.hsv_to_rgb`.
fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        return (v, v, v);
    }
    let i = (h * 6.0) as i64;
    let f = h * 6.0 - i as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

const GREY_SATURATION: f32 = 0.15;
const PASTEL_SATURATION: f32 = 0.55;
const PASTEL_LIGHTNESS: f32 = 0.92;

/// Loupe's Claude panel fill on a pane of this color: its hue at saturation
/// 0.55 and lightness 0.92, or white for a grey, which has no hue to give.
pub fn pastel(c: Rgb) -> Rgb {
    let (h, s, _) = to_hsl(c);
    if s < GREY_SATURATION / 2.0 {
        return Rgb { r: 255, g: 255, b: 255 };
    }
    from_hsl(h, PASTEL_SATURATION, PASTEL_LIGHTNESS)
}

fn to_hsl(c: Rgb) -> (f32, f32, f32) {
    let r = c.r as f32 / 255.0;
    let g = c.g as f32 / 255.0;
    let b = c.b as f32 / 255.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = (mx + mn) / 2.0;
    let d = mx - mn;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if mx == r {
        euclid_mod((g - b) / d, 6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> Rgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (euclid_mod(h / 60.0, 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0).floor() as i64 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    // Swift's `.rounded()` rounds half away from zero, as f32::round does.
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgb { r: byte(r), g: byte(g), b: byte(b) }
}

fn euclid_mod(a: f32, n: f32) -> f32 {
    let r = a % n;
    if r < 0.0 { r + n } else { r }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(hex: &str) -> Rgb {
        let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap();
        Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
    }

    #[test]
    fn color_matches_sessions_py() {
        let cases = [
            ("loupe", "#2f6c63"),
            ("personal", "#5d7331"),
            ("obsidian", "#1e5878"),
            ("dissertation", "#462c6e"),
            ("qutub-india", "#0d6e48"),
            (".claude", "#6a8038"),
            ("cv", "#3f7610"),
            ("career", "#497812"),
            ("Projects", "#22835e"),
            ("bbdaniels", "#256575"),
            ("estonia-qbs", "#2e6c3c"),
            ("sportspredict-nfl", "#247f67"),
            ("ppol-6818", "#1a117f"),
        ];
        for (name, hex) in cases {
            assert_eq!(color(name).hex(), hex, "{name}");
        }
    }

    #[test]
    fn folder_is_the_last_component_as_sessions_py_takes_it() {
        assert_eq!(folder_of("/Users/bbdaniels/Projects/loupe"), "loupe");
        assert_eq!(folder_of("/home/bbdaniels/Projects/loupe/"), "loupe");
        assert_eq!(folder_of("/Users/bbdaniels/.claude"), ".claude");
        assert_eq!(folder_of("/"), "Projects");
    }

    #[test]
    fn session_color_is_its_projects_then_its_own_folders() {
        let personal = color("personal");
        // Its project colors it, wherever the session started.
        assert_eq!(session(Some("/home/bbdaniels/Projects/loupe"), Some(personal)), Some(personal));
        assert_eq!(session(None, Some(personal)), Some(personal));
        assert_eq!(session(Some(""), Some(personal)), Some(personal));
        // No project color: its own directory's, else none.
        assert_eq!(session(Some("/Users/bbdaniels/Projects/loupe/"), None).map(|c| c.hex()).as_deref(), Some("#2f6c63"));
        assert_eq!(session(None, None), None);
    }

    #[test]
    fn pastel_matches_loupes_panel_fill() {
        assert_eq!(pastel(rgb("#1e3a5f")).hex(), "#dfe9f6");
        assert_eq!(pastel(rgb("#3f6b63")).hex(), "#dff6f2");
        assert_eq!(pastel(rgb("#376473")).hex(), "#dff0f6");
        assert_eq!(pastel(color("loupe")).hex(), "#dff6f3");
        assert_eq!(pastel(color("ppol-6818")).hex(), "#e1dff6");
        assert_eq!(pastel(rgb("#303030")).hex(), "#ffffff");
        assert_eq!(pastel(rgb("#ffffff")).hex(), "#ffffff");
    }
}
