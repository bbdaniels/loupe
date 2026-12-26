//! Every number, font and color of the markdown views
//! (ObsidianMarkdownView.swift, MarkdownBlocks.swift, and the app fonts of
//! HUDContentView.swift), so the AppKit side only reads them.

/// A font weight, as SwiftUI names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// A font: family, size in points, weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSpec {
    pub family: &'static str,
    pub size: f64,
    pub weight: Weight,
}

pub const BODY_FAMILY: &str = "Fira Sans";
pub const CODE_FAMILY: &str = "Fira Code";

const fn font(family: &'static str, size: f64, weight: Weight) -> FontSpec {
    FontSpec { family, size, weight }
}

/// `.bodyFont(s)`: Fira Sans 17.
pub fn body_font(s: f64) -> FontSpec {
    font(BODY_FAMILY, 17.0 * s, Weight::Regular)
}
/// `.bodySemibold(s)`.
pub fn body_semibold(s: f64) -> FontSpec {
    font(BODY_FAMILY, 17.0 * s, Weight::Semibold)
}
/// `.smallFont(s)`: Fira Sans 14.
pub fn small_font(s: f64) -> FontSpec {
    font(BODY_FAMILY, 14.0 * s, Weight::Regular)
}
/// `.codeFont(s)`: Fira Code 15.5.
pub fn code_font(s: f64) -> FontSpec {
    font(CODE_FAMILY, 15.5 * s, Weight::Regular)
}

/// SwiftUI's `.caption`: the system's 10 point caption (ObsidianImageView's
/// placeholder text).
pub const CAPTION_SYSTEM_SIZE: f64 = 10.0;

/// A semantic color with an opacity, resolved by the AppKit side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tint {
    /// `.primary`: the label color.
    Primary,
    /// `.secondary`: the secondary label color.
    Secondary(f64),
    /// `NSColor.windowBackgroundColor` at an opacity.
    WindowBackground(f64),
    /// `.green`: the system green.
    Green,
    /// `NSColor.systemYellow` at an opacity (the link highlight).
    Yellow(f64),
    Clear,
}

/// ObsidianMarkdownView's top stack.
pub const BLOCK_SPACING: f64 = 8.0;
/// A horizontal rule: a divider at this opacity.
pub const RULE_OPACITY: f64 = 0.5;
/// HighlightedMarkdownText's line spacing.
pub const LINE_SPACING: f64 = 3.0;
/// The link highlight: system yellow at 0.35, text in the label color.
pub const LINK_HIGHLIGHT: Tint = Tint::Yellow(0.35);

// MARK: - Headings

/// HeadingView's size before the scale: 24, 21, 18, then 16.
pub fn heading_size(level: usize) -> f64 {
    match level {
        1 => 24.0,
        2 => 21.0,
        3 => 18.0,
        _ => 16.0,
    }
}

/// Bold for levels 1 and 2, semibold below.
pub fn heading_font(level: usize, s: f64) -> FontSpec {
    font(BODY_FAMILY, heading_size(level) * s, if level <= 2 { Weight::Bold } else { Weight::Semibold })
}

/// Levels 1 and 2 have a divider under them, at this opacity.
pub fn heading_has_divider(level: usize) -> bool {
    level <= 2
}
pub const HEADING_DIVIDER_OPACITY: f64 = 0.3;
pub const HEADING_SPACING: f64 = 4.0;

// MARK: - Quotes

/// BlockquoteView: a 3 point bar, radius 1, secondary at 0.4; the text
/// italic and secondary, 10 points in.
pub const QUOTE_BAR_WIDTH: f64 = 3.0;
pub const QUOTE_BAR_RADIUS: f64 = 1.0;
pub const QUOTE_BAR: Tint = Tint::Secondary(0.4);
pub const QUOTE_TEXT_INSET: f64 = 10.0;

// MARK: - Code

/// CodeBlockView: 10 points of padding; window background at 0.6; a border
/// of secondary at 0.2, half a point wide; radius 6; scrolls sideways with
/// no indicators.
pub const CODE_PADDING: f64 = 10.0;
pub const CODE_BACKGROUND: Tint = Tint::WindowBackground(0.6);
pub const CODE_BORDER: Tint = Tint::Secondary(0.2);
pub const BORDER_WIDTH: f64 = 0.5;
pub const CORNER_RADIUS: f64 = 6.0;

// MARK: - Tables

/// MarkdownTableView's header cells: semibold body, two lines at most, 8 by
/// 5 points of padding, on secondary at 0.12.
pub const HEADER_LINE_LIMIT: usize = 2;
pub const HEADER_PADDING: (f64, f64) = (8.0, 5.0);
pub const HEADER_BACKGROUND: Tint = Tint::Secondary(0.12);
/// Body cells: small font, three lines, 8 by 4 points.
pub const CELL_LINE_LIMIT: usize = 3;
pub const CELL_PADDING: (f64, f64) = (8.0, 4.0);
pub const TABLE_BORDER: Tint = Tint::Secondary(0.2);

/// Odd rows (the second, the fourth) are shaded with secondary at 0.05.
pub fn row_background(row_index: usize) -> Tint {
    if row_index % 2 == 0 { Tint::Clear } else { Tint::Secondary(0.05) }
}

// MARK: - Lists

/// ObsidianListBlockView: 4 points between items, 6 between the marker and
/// the text, the marker at least 14 wide and right aligned, 16 points of
/// indent per level.
pub const LIST_SPACING: f64 = 4.0;
pub const MARKER_SPACING: f64 = 6.0;
pub const MARKER_MIN_WIDTH: f64 = 14.0;
pub const LEVEL_INDENT: f64 = 16.0;

pub fn list_indent(level: usize) -> f64 {
    level as f64 * LEVEL_INDENT
}

/// The checkbox's symbol and tint, checked or not. A checked item's text is
/// struck through in the secondary color.
pub fn checkbox_symbol(checked: bool) -> (&'static str, Tint) {
    if checked { ("checkmark.square.fill", Tint::Green) } else { ("square", Tint::Secondary(1.0)) }
}

// MARK: - Images

/// What ObsidianImageView shows for a resolved path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageLook {
    /// A remote image is not fetched: the "photo" symbol and the alt text,
    /// else the URL, in the caption font and secondary color.
    Remote { symbol: &'static str, text: String },
    /// The image, fit to the width, radius 6, labeled with the alt text.
    Loaded { accessibility_label: String },
    /// "photo.badge.exclamationmark" and the alt, else "Image not found".
    Missing { symbol: &'static str, text: String },
}

pub const IMAGE_CORNER_RADIUS: f64 = 6.0;

/// The look for `path`, given whether an image loads from it.
pub fn image_look(alt: &str, path: &str, loads: bool) -> ImageLook {
    if path.contains("://") {
        ImageLook::Remote { symbol: "photo", text: if alt.is_empty() { path.into() } else { alt.into() } }
    } else if loads {
        ImageLook::Loaded { accessibility_label: alt.into() }
    } else {
        ImageLook::Missing {
            symbol: "photo.badge.exclamationmark",
            text: if alt.is_empty() { "Image not found".into() } else { alt.into() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_fonts_scale() {
        assert_eq!(body_font(2.0).size, 34.0);
        assert_eq!(code_font(1.0), FontSpec { family: "Fira Code", size: 15.5, weight: Weight::Regular });
        assert_eq!(small_font(1.0).size, 14.0);
        assert_eq!(body_semibold(1.0).weight, Weight::Semibold);
    }

    #[test]
    fn headings_shrink_and_lighten_by_level() {
        assert_eq!(heading_font(1, 1.0).size, 24.0);
        assert_eq!(heading_font(2, 1.0).weight, Weight::Bold);
        assert_eq!(heading_font(3, 1.0), FontSpec { family: "Fira Sans", size: 18.0, weight: Weight::Semibold });
        assert_eq!(heading_size(6), 16.0);
        assert!(heading_has_divider(2) && !heading_has_divider(3));
    }

    #[test]
    fn table_rows_alternate() {
        assert_eq!(row_background(0), Tint::Clear);
        assert_eq!(row_background(1), Tint::Secondary(0.05));
    }

    #[test]
    fn list_geometry() {
        assert_eq!(list_indent(2), 32.0);
        assert_eq!(checkbox_symbol(true), ("checkmark.square.fill", Tint::Green));
        assert_eq!(checkbox_symbol(false).0, "square");
    }

    #[test]
    fn images_show_remote_loaded_or_missing() {
        assert_eq!(image_look("", "https://x/p.png", true), ImageLook::Remote { symbol: "photo", text: "https://x/p.png".into() });
        assert_eq!(image_look("cat", "/p.png", true), ImageLook::Loaded { accessibility_label: "cat".into() });
        assert_eq!(
            image_look("", "/p.png", false),
            ImageLook::Missing { symbol: "photo.badge.exclamationmark", text: "Image not found".into() }
        );
    }
}
