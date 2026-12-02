//! Paints the pop panels of a pane (its plates, outlines and fills) and the
//! dot screen in the gutters, in the background layer before the text.

use crate::panels::classify::PanelLayout;
use crate::panels::geometry::{self, dot_positions, panel_rects, Grid};
use crate::panels::{to_linear, PanelKind, BEN_FILL, CLAUDE_FILL, DOT_ALPHA, DOT_TINT, INK, PLATE};
use crate::quad::{QuadTrait, TripleLayerQuadAllocator, TripleLayerQuadAllocatorTrait};
use ::window::RectF;
use anyhow::Context;
use mux::tab::PositionedPane;
use wezterm_term::color::{ColorPalette, SrgbaTuple};
use window::color::LinearRgba;

impl crate::TermWindow {
    /// Paints the panels of `layout` and the dot screen over the pane's
    /// `background_rect`, clipped to it. `grid` is the pane's cell grid,
    /// as its lines are drawn. `palette` is the pane's, read before its lines
    /// were locked, since this runs while they are.
    pub fn paint_panels(
        &self,
        pos: &PositionedPane,
        layout: &PanelLayout,
        palette: &ColorPalette,
        layers: &mut TripleLayerQuadAllocator,
        background_rect: RectF,
        grid: &Grid,
    ) -> anyhow::Result<()> {
        let hsv = if pos.is_active {
            None
        } else {
            Some(self.config.inactive_pane_hsb)
        };
        let pane_area = geometry::RectF {
            x: background_rect.min_x(),
            y: background_rect.min_y(),
            w: background_rect.width(),
            h: background_rect.height(),
        };
        let panels = panel_rects(layout, grid, pane_area.y);

        for (panel, zone) in panels.iter().zip(&layout.zones) {
            let fill = match panel.kind {
                PanelKind::Ben => BEN_FILL,
                PanelKind::Claude | PanelKind::PromptBox => CLAUDE_FILL,
            };
            // A label set into a rule sits on a tag of the fill over the
            // outline, so its text reads.
            let tag = geometry::label_rect(zone, grid).map(|tag| (tag, fill));
            for (rect, color) in std::array::IntoIter::new([
                (panel.plate, PLATE),
                (panel.outline, INK),
                (panel.fill, fill),
            ])
            .chain(tag)
            {
                if let Some(rect) = clip(rect, pane_area) {
                    self.filled_rectangle(layers, 0, rect, to_linear(color))
                        .context("filled_rectangle")?
                        .set_hsv(hsv);
                }
            }
        }

        let gl_state = self.render_state.as_ref().unwrap();
        let dot = gl_state.util_sprites.dot.texture_coords();
        let size = gl_state.util_sprites.dot_size as f32;
        let color = dot_color(palette.background);
        let left_offset = self.dimensions.pixel_width as f32 / 2.;
        let top_offset = self.dimensions.pixel_height as f32 / 2.;
        for (x, y) in dot_positions(pane_area, grid, &panels, &layout.text_rows()) {
            // On whole pixels, so the sprite is sampled one to one.
            let left = (x - size / 2.).round();
            let top = (y - size / 2.).round();
            let mut quad = layers.allocate(0)?;
            quad.set_position(
                left - left_offset,
                top - top_offset,
                left + size - left_offset,
                top + size - top_offset,
            );
            quad.set_texture(dot);
            quad.set_grayscale();
            quad.set_fg_color(color);
            quad.set_hsv(hsv);
        }
        Ok(())
    }
}

/// The color of a dot: the pane background mixed `DOT_TINT` toward white, at
/// `DOT_ALPHA` opacity.
fn dot_color(background: SrgbaTuple) -> LinearRgba {
    let SrgbaTuple(r, g, b, _) = background;
    let tint = |c: f32| c + (1. - c) * DOT_TINT;
    SrgbaTuple(tint(r), tint(g), tint(b), 1.)
        .to_linear()
        .mul_alpha(DOT_ALPHA)
}

/// The part of `rect` inside `area`, `None` when nothing is.
fn clip(rect: geometry::RectF, area: geometry::RectF) -> Option<RectF> {
    let left = rect.x.max(area.x);
    let top = rect.y.max(area.y);
    let right = (rect.x + rect.w).min(area.x + area.w);
    let bottom = (rect.y + rect.h).min(area.y + area.h);
    (right > left && bottom > top).then(|| euclid::rect(left, top, right - left, bottom - top))
}
