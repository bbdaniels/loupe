//! Pop panels: outlined panels for the turns of a Claude Code session.
//!
//! This module holds the look constants, the plain row view the classifier
//! reads, and the switch that decides which panes get panels. The classifier
//! and the painting are built on these in later tasks, so some items are not
//! yet used.
#![allow(dead_code)]

use classify::RowPlan;
use std::collections::HashMap;
use std::ops::Range;
use termwiz::color::LinearRgba;
use wezterm_term::color::{ColorAttribute, ColorPalette, SrgbaTuple};
use wezterm_term::Line;

pub mod classify;
pub mod colors;
#[cfg(test)]
pub(crate) mod fixtures;
pub mod geometry;
pub mod sent;

/// An opaque color as red, green and blue bytes.
pub type Rgb = (u8, u8, u8);

/// Dark ink: text and outlines (#000000; #151515 until Ben asked for
/// "slightly darker text", 2026-12-02).
pub const INK: Rgb = (0x00, 0x00, 0x00);
/// Muted ink for the greys Claude Code draws (#505050; was #6b6b6b).
pub const INK_MUTED: Rgb = (0x50, 0x50, 0x50);
/// White, the fill of Claude's panels in a pane with no color of its own
/// (#ffffff); in a colored pane the fill is `colors::pastel` of its color.
pub const CLAUDE_FILL: Rgb = (0xff, 0xff, 0xff);
/// Claude's panels are a pale pastel of the pane's hue at this lightness and
/// saturation (Ben, 2026-12-02: "The white behind the model turns a little too
/// bright"). A first try mixed white 8%, then 16%, toward the pane color: on a
/// #3f6b63 pane that gave #e0e7e6, a grey Ben saw as "still pure white".
pub const PASTEL_LIGHTNESS: f32 = 0.92;
pub const PASTEL_SATURATION: f32 = 0.55;
/// Fill of Ben's panels (#ffe135).
pub const BEN_FILL: Rgb = (0xff, 0xe1, 0x35);
/// The hard plate behind every panel and tab (#ff3d8b).
pub const PLATE: Rgb = (0xff, 0x3d, 0x8b);
/// Outline width in points.
pub const OUTLINE_PT: f32 = 2.5;
/// The plate sits this far right of the outline, in points.
pub const PLATE_DX_PT: f32 = 5.0;
/// The plate sits this far below the outline, in points.
pub const PLATE_DY_PT: f32 = 4.0;
/// Fill padding left and right of the text, in points.
pub const PAD_X_PT: f32 = 4.0;
/// Fill padding above and below the text, in points.
pub const PAD_Y_PT: f32 = 3.0;
/// Dot radius in points.
pub const DOT_RADIUS_PT: f32 = 1.5;
/// Dot grid spacing in points.
pub const DOT_GRID_PT: f32 = 8.0;
/// A dot is the pane background mixed this fraction toward white.
pub const DOT_TINT: f32 = 0.62;
/// A dot is drawn at this opacity.
pub const DOT_ALPHA: f32 = 0.35;
/// A tab's plate sits this far right of the tab, in points.
pub const TAB_PLATE_DX_PT: f32 = 3.0;
/// A tab's plate sits this far above the tab, in points (a distance, upward).
pub const TAB_PLATE_DY_PT: f32 = 2.0;

/// What a drawn panel holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelKind {
    Ben,
    Claude,
    PromptBox,
}

/// How a row inside a panel is drawn: what the panel holds, the fill its
/// colors are remapped against, and the model columns whose glyphs are not
/// drawn.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PanelLine {
    pub kind: PanelKind,
    pub fill: Rgb,
    pub hidden: Vec<Range<usize>>,
    /// The background Claude Code painted behind the row, which the fill
    /// replaces (Ben's message background).
    pub clear_bg: Option<Rgb>,
}

impl PanelLine {
    /// The colors of a cell inside the panel, before reverse video is
    /// applied. `fg` is the resolved foreground and `bg` the resolved
    /// background, `None` for the default. Returns the foreground as ink, the
    /// background, and whether the background is left undrawn so the panel's
    /// fill shows (it is then the fill itself, for anything that compares a
    /// glyph against its background).
    pub fn ink(&self, fg: LinearRgba, bg: Option<Rgb>) -> (LinearRgba, LinearRgba, bool) {
        let (.., alpha) = fg.tuple();
        let ink = to_linear(colors::ink_fg(to_rgb(fg), self.fill)).mul_alpha(alpha);
        match colors::ink_bg(bg.filter(|c| Some(*c) != self.clear_bg)) {
            Some(tint) => (ink, to_linear(tint), false),
            None => (ink, to_linear(self.fill), true),
        }
    }
}

/// The fill of a panel of `kind` in a pane whose background is
/// `background`: Ben's yellow, or a pastel of the background's hue for Claude.
pub fn fill_for(kind: PanelKind, background: SrgbaTuple) -> Rgb {
    match kind {
        PanelKind::Ben => BEN_FILL,
        PanelKind::Claude | PanelKind::PromptBox => {
            let SrgbaTuple(r, g, b, _) = background;
            let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            colors::pastel((byte(r), byte(g), byte(b)))
        }
    }
}

/// The panel line of a row plan in a pane whose background is `background`,
/// `None` for a row in no panel.
pub fn panel_line_for(plan: &RowPlan, background: SrgbaTuple) -> Option<PanelLine> {
    let kind = plan.panel?;
    Some(PanelLine {
        kind,
        fill: fill_for(kind, background),
        hidden: plan.hidden.clone(),
        clear_bg: plan.clear_bg,
    })
}

/// An sRGB color as the renderer's linear color, opaque.
pub fn to_linear((r, g, b): Rgb) -> LinearRgba {
    LinearRgba::with_srgba(r, g, b, 255)
}

/// Back to sRGB bytes. `LinearRgba::to_srgb` misplaces the threshold of the
/// sRGB curve and lifts dark colors (#373737 comes back as #7e7e7e), so this
/// goes through `srgba_pixel`, which the renderer's own table backs.
fn to_rgb(color: LinearRgba) -> Rgb {
    let (r, g, b, _) = color.srgba_pixel().as_rgba();
    (r, g, b)
}

/// One screen row as the classifier reads it: one entry per cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    /// The character of each cell; the second cell of a wide glyph is `' '`.
    pub text: Vec<char>,
    /// The resolved background of each cell, `None` for the default background.
    pub bg: Vec<Option<Rgb>>,
    /// Whether each cell is drawn at half intensity (SGR 2): Claude Code's
    /// placeholder in an empty prompt box, such as `Try "write a test for
    /// <filepath>"`, is the dim text on screen that nobody typed.
    pub dim: Vec<bool>,
}

impl RowView {
    pub fn from_line(line: &Line, palette: &ColorPalette) -> RowView {
        let mut text = vec![' '; line.len()];
        let mut bg = vec![None; line.len()];
        let mut dim = vec![false; line.len()];
        for cell in line.visible_cells() {
            let color = resolve_bg(cell.attrs().background(), palette);
            let half = cell.attrs().intensity() == wezterm_term::Intensity::Half;
            // One cell, one entry: the first character of the cell's
            // grapheme stands for it, so a combining mark, variation selector
            // or joined sequence never moves the columns after it. A wide
            // cell carries its background across its whole span.
            let column = cell.cell_index();
            if let Some(slot) = text.get_mut(column) {
                *slot = cell.str().chars().next().unwrap_or(' ');
            }
            for offset in 0..cell.width().max(1) {
                if let Some(slot) = bg.get_mut(column + offset) {
                    *slot = color;
                }
                if let Some(slot) = dim.get_mut(column + offset) {
                    *slot = half;
                }
            }
        }
        RowView { text, bg, dim }
    }

    /// A row of `text` on the default background, padded with spaces to
    /// `ncols`, no cell dim: for tests and for rows built from plain text.
    pub fn plain(text: &str, ncols: usize) -> RowView {
        let mut chars: Vec<char> = text.chars().collect();
        chars.resize(ncols.max(chars.len()), ' ');
        let n = chars.len();
        RowView {
            text: chars,
            bg: vec![None; n],
            dim: vec![false; n],
        }
    }

    /// Whether cell `col` is drawn at half intensity.
    pub fn is_dim(&self, col: usize) -> bool {
        self.dim.get(col).copied().unwrap_or(false)
    }

    /// True when every cell is a space.
    pub fn is_blank(&self) -> bool {
        self.text.iter().all(|c| *c == ' ')
    }

    /// The column of the last cell that is not a space.
    pub fn last_nonblank(&self) -> Option<usize> {
        self.text.iter().rposition(|c| *c != ' ')
    }
}

/// A cell background as the classifier and the ink remap read it: `None` for
/// the default background.
pub fn resolve_bg(attr: ColorAttribute, palette: &ColorPalette) -> Option<Rgb> {
    match attr {
        ColorAttribute::Default => None,
        other => {
            let (r, g, b, _) = palette.resolve_bg(other).to_srgb_u8();
            Some((r, g, b))
        }
    }
}

/// Converts points to pixels at the given dots per inch.
pub fn pt_to_px(pt: f32, dpi: usize) -> f32 {
    pt * dpi as f32 / 72.0
}

/// A pane's visible rows now (not where it is scrolled to), as the
/// classifier reads them, and its width in cells. The one reading of a live
/// pane's rows, for the message Ben sends (`note_sent`) and the trial
/// features' `trial::Screen`; painting reads the lines it is drawing.
pub fn visible_rows(pane: &dyn mux::pane::Pane) -> (Vec<RowView>, usize) {
    let dims = pane.get_dimensions();
    let top = dims.physical_top;
    let (_, lines) = pane.get_lines(top..top + dims.viewport_rows as isize);
    let palette = pane.palette();
    let rows = lines
        .iter()
        .map(|line| RowView::from_line(line, &palette))
        .collect();
    (rows, dims.cols)
}

/// A message is being sent from `pane`'s prompt box, by Ben's Enter or by a
/// trial feature's (`trial::send_prompt`): in a Claude session with pop
/// panels (`switch` is `loupe_panels`), the box's text is the message, which
/// the panels then find by its text (`sent`). Read just before the Enter.
pub fn note_sent(pane: &dyn mux::pane::Pane, switch: bool) {
    if !panels_enabled(switch, || pane.copy_user_vars()) {
        return;
    }
    let (rows, ncols) = visible_rows(pane);
    if let Some(text) = classify::prompt_input(&rows, ncols) {
        sent::record(pane.pane_id(), text);
    }
}

/// Panels are drawn when the configuration switch is on and Lua has marked
/// the pane with the user variable `LOUPE_PANELS=1`. The pane's user
/// variables are read only when the switch is on.
pub fn panels_enabled(switch: bool, user_vars: impl FnOnce() -> HashMap<String, String>) -> bool {
    switch && user_vars().get("LOUPE_PANELS").map(String::as_str) == Some("1")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white pane background, under which Claude's fill stays white.
    const WHITE: SrgbaTuple = SrgbaTuple(1.0, 1.0, 1.0, 1.0);

    #[test]
    fn claude_fill_is_a_pastel_of_the_background_hue() {
        let srgb = |(r, g, b): Rgb| {
            SrgbaTuple(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
        };
        // A project blue and the teal of Ben's screenshot (2026-12-02).
        assert_eq!(fill_for(PanelKind::Claude, srgb((0x1e, 0x3a, 0x5f))), (0xdf, 0xe9, 0xf6));
        assert_eq!(fill_for(PanelKind::PromptBox, srgb((0x3f, 0x6b, 0x63))), (0xdf, 0xf6, 0xf2));
        assert_eq!(fill_for(PanelKind::Ben, srgb((0x3f, 0x6b, 0x63))), BEN_FILL);
        // A grey pane has no hue to give: white.
        assert_eq!(fill_for(PanelKind::Claude, WHITE), CLAUDE_FILL);
        assert_eq!(fill_for(PanelKind::Claude, srgb((0x30, 0x30, 0x30))), CLAUDE_FILL);
    }

    #[test]
    fn every_fixture_loads_at_its_size() {
        for name in [
            "one-line",
            "tool-call",
            "diff",
            "multiline-paste",
            "tmux",
            "dialog",
            "picker",
            "shell",
        ] {
            let rows = fixtures::screen(name);
            assert_eq!(rows.len(), 40, "{}", name);
            assert!(
                rows.iter()
                    .all(|r| r.text.len() == 120 && r.bg.len() == 120),
                "{}",
                name
            );
        }
        assert_eq!(fixtures::screen("cutoff").len(), 20);
    }

    #[test]
    fn bens_row_reads_as_373737() {
        let rows = fixtures::screen("one-line");
        let ben = rows
            .iter()
            .find(|r| r.text.starts_with(&['❯', ' ']) && r.bg[0] == Some((55, 55, 55)))
            .expect("a Ben row");
        assert!(ben.bg.iter().filter(|b| **b == Some((55, 55, 55))).count() >= 60);
    }

    #[test]
    fn a_grapheme_of_several_codepoints_is_one_cell() {
        // "❤️" is a heart and a variation selector: two codepoints, one
        // wide grapheme. The columns after it must stay in place.
        let mut attrs = wezterm_term::CellAttributes::default();
        attrs.set_background(ColorAttribute::PaletteIndex(1));
        let line = Line::from_text("a❤️b", &attrs, termwiz::surface::SEQ_ZERO, None);
        let palette = ColorPalette::default();
        let row = RowView::from_line(&line, &palette);
        assert_eq!(row.text, ['a', '❤', ' ', 'b']);
        let red = palette
            .resolve_bg(ColorAttribute::PaletteIndex(1))
            .to_srgb_u8();
        assert!(row.bg.iter().all(|b| *b == Some((red.0, red.1, red.2))));
        assert_eq!(row.last_nonblank(), Some(3));
    }

    #[test]
    fn tmux_paints_bens_rows_in_palette_237() {
        let ben_bg = |name: &str| {
            fixtures::screen(name)
                .iter()
                .find(|r| r.text.starts_with(&['❯', ' ']) && r.bg[0].is_some())
                .map(|r| r.bg[0])
                .expect("a Ben row")
        };
        assert_eq!(ben_bg("tmux"), Some((58, 58, 58)));
        assert_eq!(ben_bg("tmux-truecolor"), Some((55, 55, 55)));
    }

    #[test]
    fn panels_need_switch_and_mark() {
        let mut v = HashMap::new();
        assert!(!panels_enabled(true, || v.clone()));
        v.insert("LOUPE_PANELS".into(), "1".into());
        assert!(panels_enabled(true, || v.clone()));
        assert!(!panels_enabled(false, || v.clone()));
        // With the switch off, the user variables are never read.
        assert!(!panels_enabled(false, || unreachable!()));
    }

    #[test]
    fn a_row_outside_a_panel_has_no_panel_line() {
        assert_eq!(panel_line_for(&RowPlan::default(), WHITE), None);
    }

    #[test]
    fn a_panel_line_carries_its_fill_and_hidden_columns() {
        let plan = |kind| RowPlan {
            panel: Some(kind),
            shift: 7,
            hidden: vec![0..2],
            skip: false,
            clear_bg: None,
        };
        let ben = panel_line_for(&plan(PanelKind::Ben), WHITE).unwrap();
        assert_eq!(ben.kind, PanelKind::Ben);
        assert_eq!(ben.fill, BEN_FILL);
        assert_eq!(ben.hidden, vec![0..2]);
        assert_eq!(
            panel_line_for(&plan(PanelKind::Claude), WHITE).unwrap().fill,
            CLAUDE_FILL
        );
        assert_eq!(
            panel_line_for(&plan(PanelKind::PromptBox), WHITE).unwrap().fill,
            CLAUDE_FILL
        );
    }

    #[test]
    fn ink_turns_light_text_dark_and_lets_the_fill_show() {
        let claude = panel_line_for(
            &RowPlan {
                panel: Some(PanelKind::Claude),
                ..RowPlan::default()
            },
            WHITE,
        )
        .unwrap();
        let white = to_linear((0xff, 0xff, 0xff));
        let (fg, bg, bg_is_default) = claude.ink(white, None);
        assert_eq!(to_rgb(fg), INK);
        assert_eq!(to_rgb(bg), CLAUDE_FILL);
        assert!(bg_is_default);
        // The background painted behind Ben's row, whatever its color, gives
        // way to the fill; the same grey on another row is kept.
        let painted = (0x32, 0x32, 0x32);
        let ben = panel_line_for(
            &RowPlan {
                panel: Some(PanelKind::Ben),
                clear_bg: Some(painted),
                ..RowPlan::default()
            },
            WHITE,
        )
        .unwrap();
        assert!(ben.ink(white, Some(painted)).2);
        assert!(!claude.ink(white, Some(painted)).2);
        // A diff background is kept as a pale tint, drawn.
        let (_, tint, drawn_default) = claude.ink(white, Some((0x22, 0x5c, 0x2b)));
        assert!(!drawn_default);
        assert!(colors::contrast(INK, to_rgb(tint)) >= 4.5);
    }

    #[test]
    fn colors_survive_the_linear_round_trip() {
        for v in 0..=255u8 {
            for c in [(v, 0, 0), (0, v, 0), (0, 0, v), (v, v, v)] {
                assert_eq!(to_rgb(to_linear(c)), c);
            }
        }
    }

    #[test]
    fn points_to_pixels() {
        assert_eq!(pt_to_px(2.5, 144), 5.0);
    }
}
