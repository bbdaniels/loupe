//! Loupe: paints the session drawer, the strip on the right of the window
//! below the tab bar (see `crate::drawer`).
//!
//! The drawer is built once into a `DrawerScene` (rectangles, dots and laid
//! out text, all in window pixels) and repainted from it every frame; it is
//! rebuilt only when it is invalidated, which happens with the fancy tab bar
//! (resize, config reload, a change of tabs or titles) and when the lister's
//! rows change. So a session that streams never rebuilds it.

use crate::customglyph::{BlockAlpha, BlockCoord, Poly, PolyCommand, PolyStyle};
use crate::drawer::layout;
use crate::panels::colors::contrast;
use crate::panels::{pt_to_px, to_linear, Rgb, CLAUDE_FILL, INK};
use crate::termwindow::box_model::*;
use crate::termwindow::{UIItem, UIItemType};
use crate::utilsprites::RenderMetrics;
use ::window::{PointF, RectF, WindowOps};
use config::{Dimension, DimensionContext};
use wezterm_term::color::SrgbaTuple;
use window::color::LinearRgba;

/// The zindex of the drawer: above the panes (0), below the tab bar (10).
pub const DRAWER_ZINDEX: i8 = 5;

/// The horizontal inset of the drawer's content, in points.
const INSET_X_PT: f32 = 12.0;
/// The space above the drawer's first line, in points.
const INSET_TOP_PT: f32 = 10.0;

/// What a hit in the drawer lands on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrawerItem {
    /// The drawer outside any row: it swallows the mouse, so that nothing
    /// under it (a pane) sees a click there.
    Background,
    /// The session row at this index of the drawer's rows.
    SessionRow(usize),
}

/// A disc of `color`, drawn with the antialiased poly sprite.
pub struct Disc {
    pub origin: PointF,
    pub size: f32,
    pub color: LinearRgba,
}

/// The drawer as painted: built once, painted every frame.
pub struct DrawerScene {
    /// Filled rectangles, in paint order, on the background sub-layer.
    pub rects: Vec<(RectF, LinearRgba)>,
    /// Discs, in paint order, above the rectangles.
    pub discs: Vec<Disc>,
    /// Laid out text.
    pub texts: Vec<ComputedElement>,
    /// Hit areas, the background first so the rows win over it.
    pub items: Vec<UIItem>,
    /// Whether the window had focus when this was built: the background is
    /// the tab bar's, which differs with focus.
    pub focused: bool,
}

/// A filled circle filling its cell.
pub const DISC: &[Poly] = &[Poly {
    path: &[PolyCommand::Circle {
        center: (BlockCoord::Frac(1, 2), BlockCoord::Frac(1, 2)),
        radius: BlockCoord::Frac(1, 2),
    }],
    intensity: BlockAlpha::Full,
    style: PolyStyle::Fill,
}];

/// The plain ink that reads on `bg`: black or white, whichever contrasts
/// more (the configured titlebar foreground need not suit the background).
pub fn plain_ink(bg: Rgb) -> Rgb {
    if contrast(INK, bg) >= contrast(CLAUDE_FILL, bg) {
        INK
    } else {
        CLAUDE_FILL
    }
}

/// An sRGB color as 8 bit components.
pub fn rgb_of(color: config::RgbaColor) -> Rgb {
    let SrgbaTuple(r, g, b, _) = *color;
    let byte = |c: f32| (c.clamp(0., 1.) * 255.).round() as u8;
    (byte(r), byte(g), byte(b))
}

impl crate::TermWindow {
    /// The least width of the drawer, in pixels, at `dpi`.
    pub fn drawer_min_px(&self, dpi: usize) -> usize {
        pt_to_px(self.config.loupe_drawer_min_width_pt as f32, dpi).round() as usize
    }

    /// The width of the drawer in a window `window` pixels wide whose
    /// padding and border across come to `chrome`; zero while it is closed.
    pub fn drawer_width_for(&self, window: usize, dpi: usize, chrome: usize) -> usize {
        layout::drawer_width(
            window,
            self.drawer_min_px(dpi),
            chrome,
            self.render_metrics.cell_size.width as usize,
            self.drawer_open,
        )
    }

    /// The width of the drawer as last laid out; zero while it is closed.
    pub fn drawer_width_px(&self) -> usize {
        self.drawer_px
    }

    /// The x where the panes end: the drawer's left edge while it is open,
    /// else the window's right edge, as before the drawer.
    pub fn content_right_edge(&self) -> f32 {
        if self.drawer_px == 0 {
            self.dimensions.pixel_width as f32
        } else {
            self.drawer_left() as f32
        }
    }

    fn drawer_left(&self) -> usize {
        let border = self.get_os_border();
        self.dimensions
            .pixel_width
            .saturating_sub(border.right.get() as usize + self.drawer_px)
    }

    /// The drawer's box in window pixels: below the tab bar (above it when
    /// the bar is at the bottom), inside the window border, full height.
    pub fn drawer_rect(&self) -> Option<RectF> {
        if self.drawer_px == 0 {
            return None;
        }
        let border = self.get_os_border();
        let tab_bar = if self.show_tab_bar {
            self.tab_bar_pixel_height().unwrap_or(0.)
        } else {
            0.
        };
        let (top_bar, bottom_bar) = if self.config.tab_bar_at_bottom {
            (0., tab_bar)
        } else {
            (tab_bar, 0.)
        };
        let top = border.top.get() as f32 + top_bar;
        let bottom = self.dimensions.pixel_height as f32 - border.bottom.get() as f32 - bottom_bar;
        Some(euclid::rect(
            self.drawer_left() as f32,
            top,
            self.drawer_px as f32,
            (bottom - top).max(0.),
        ))
    }

    /// Forgets the built drawer, so that the next paint builds it afresh.
    pub fn invalidate_drawer(&mut self) {
        self.drawer_scene.take();
    }

    /// Opens or closes the drawer. The window keeps its size: the panes
    /// give up the strip, or take it back.
    pub fn toggle_drawer(&mut self) {
        self.drawer_open = !self.drawer_open;
        self.invalidate_drawer();
        if let Some(window) = self.window.clone() {
            let dimensions = self.dimensions;
            self.apply_dimensions(&dimensions, None, &window);
            window.invalidate();
        }
    }

    /// The drawer's background: the tab bar's, as configured for the
    /// window frame, so that the drawer reads as part of the chrome.
    fn drawer_bg(&self, focused: bool) -> Rgb {
        rgb_of(if focused {
            self.config.window_frame.active_titlebar_bg
        } else {
            self.config.window_frame.inactive_titlebar_bg
        })
    }

    fn build_drawer(&self, rect: RectF) -> anyhow::Result<DrawerScene> {
        let focused = self.focused.is_some();
        let dpi = self.dimensions.dpi;
        let bg = self.drawer_bg(focused);
        let ink = plain_ink(bg);

        let font = self.fonts.title_font()?;
        let metrics = RenderMetrics::with_font_metrics(&font.metrics());
        let line_height = metrics.cell_size.height as f32;

        let inset_x = pt_to_px(INSET_X_PT, dpi);
        let mut scene = DrawerScene {
            rects: vec![(rect, to_linear(bg))],
            discs: vec![],
            texts: vec![],
            items: vec![UIItem {
                x: rect.min_x() as usize,
                y: rect.min_y() as usize,
                width: rect.width() as usize,
                height: rect.height() as usize,
                item_type: UIItemType::LoupeDrawer(DrawerItem::Background),
            }],
            focused,
        };

        let y = rect.min_y() + pt_to_px(INSET_TOP_PT, dpi);
        let heading = self.drawer_text(
            &font,
            &metrics,
            "Sessions",
            ink,
            euclid::rect(
                rect.min_x() + inset_x,
                y,
                (rect.width() - 2. * inset_x).max(0.),
                line_height,
            ),
        )?;
        scene.texts.push(heading);

        Ok(scene)
    }

    /// `text` in `color`, laid out from the top left of `bounds` and cut
    /// where it would leave them.
    fn drawer_text(
        &self,
        font: &std::rc::Rc<wezterm_font::LoadedFont>,
        metrics: &RenderMetrics,
        text: &str,
        color: Rgb,
        bounds: RectF,
    ) -> anyhow::Result<ComputedElement> {
        let element = Element::new(font, ElementContent::Text(text.to_string())).colors(
            ElementColors {
                border: BorderColor::default(),
                bg: LinearRgba::TRANSPARENT.into(),
                text: to_linear(color).into(),
            },
        );
        self.compute_element(
            &LayoutContext {
                height: DimensionContext {
                    dpi: self.dimensions.dpi as f32,
                    pixel_max: self.dimensions.pixel_height as f32,
                    pixel_cell: metrics.cell_size.height as f32,
                },
                width: DimensionContext {
                    dpi: self.dimensions.dpi as f32,
                    pixel_max: bounds.max_x(),
                    pixel_cell: metrics.cell_size.width as f32,
                },
                bounds,
                metrics,
                gl_state: self.render_state.as_ref().unwrap(),
                zindex: DRAWER_ZINDEX,
            },
            &element.max_width(Some(Dimension::Pixels(bounds.width()))),
        )
    }

    /// Paints the drawer, building it first if it was invalidated, and
    /// registers its hit areas. Nothing at all while it is closed.
    pub fn paint_drawer(&mut self) -> anyhow::Result<()> {
        let rect = match self.drawer_rect() {
            Some(rect) if rect.width() > 0. && rect.height() > 0. => rect,
            _ => return Ok(()),
        };
        let stale = match &self.drawer_scene {
            Some(scene) => scene.focused != self.focused.is_some(),
            None => true,
        };
        if stale {
            let scene = self.build_drawer(rect)?;
            self.drawer_scene.replace(scene);
        }
        let scene = self.drawer_scene.as_ref().unwrap();

        let gl_state = self.render_state.as_ref().unwrap();
        {
            let layer = gl_state.layer_for_zindex(DRAWER_ZINDEX)?;
            let mut layers = layer.quad_allocator();
            for (rect, color) in &scene.rects {
                self.filled_rectangle(&mut layers, 0, *rect, *color)?;
            }
            let underline = self.render_metrics.underline_height;
            for disc in &scene.discs {
                self.poly_quad(
                    &mut layers,
                    1,
                    disc.origin,
                    DISC,
                    underline,
                    euclid::size2(disc.size, disc.size),
                    disc.color,
                )?;
            }
        }
        for text in &scene.texts {
            self.render_element(text, gl_state, None)?;
        }
        let mut items = scene.items.clone();
        self.ui_items.append(&mut items);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_colors_come_back_as_written() {
        let hud: config::RgbaColor = (0x28, 0x25, 0x24).into();
        assert_eq!(rgb_of(hud), (0x28, 0x25, 0x24));
    }

    #[test]
    fn plain_ink_reads_on_both_hud_backgrounds() {
        // HUD_BG in Ben's config: dark and light.
        assert_eq!(plain_ink((0x28, 0x25, 0x24)), CLAUDE_FILL);
        assert_eq!(plain_ink((0xff, 0xff, 0xff)), INK);
    }
}
