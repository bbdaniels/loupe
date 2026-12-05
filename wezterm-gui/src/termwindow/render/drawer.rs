//! Loupe: paints the session drawer, the strip on the right of the window
//! below the tab bar (see `crate::drawer`).
//!
//! The drawer is built once into a `DrawerScene` (rectangles, dots and laid
//! out text, all in window pixels) and repainted from it every frame; it is
//! rebuilt only when it is invalidated, which happens with the fancy tab bar
//! (resize, config reload, a change of tabs or titles) and when the lister's
//! rows change. So a session that streams never rebuilds it.
//!
//! The drawer is shown in one of two ways. Pinned (the toggle), the panes
//! give up its strip. Peeking (`crate::drawer::peek`), it is drawn at the
//! same place and width over the panes, with a black rule down its left
//! edge, and the panes keep their size. Both are this one renderer.

use crate::customglyph::{BlockAlpha, BlockCoord, Poly, PolyCommand, PolyStyle};
use crate::drawer::rows::{self, SessionRow, TabFacts};
use crate::drawer::peek::{self, Area, Pointer, Step, Zone};
use crate::drawer::{layout, poller};
use crate::panels::colors::{contrast, pastel};
use crate::panels::{pt_to_px, to_linear, Rgb, CLAUDE_FILL, INK};
use mux::pane::PaneId;
use mux::Mux;
use std::sync::Arc;
use crate::termwindow::box_model::*;
use crate::termwindow::{UIItem, UIItemType};
use crate::utilsprites::RenderMetrics;
use ::window::{MouseButtons, MouseEvent, MouseEventKind, PointF, RectF, WindowOps};
use std::time::Instant;
use config::{Dimension, DimensionContext};
use wezterm_term::color::SrgbaTuple;
use window::color::LinearRgba;

/// The zindex of the drawer: above the panes (0), below the tab bar (10).
pub const DRAWER_ZINDEX: i8 = 5;

/// The horizontal inset of the drawer's content, in points.
const INSET_X_PT: f32 = 12.0;
/// The space above the drawer's first line, in points.
const INSET_TOP_PT: f32 = 10.0;
/// The space above a project's label, after the first, in points.
const GROUP_GAP_PT: f32 = 10.0;
/// The space between a project's label and its first panel, and between
/// its panels, in points.
const ROW_GAP_PT: f32 = 6.0;
/// The outline of a session panel, in points.
const OUTLINE_PT: f32 = 2.0;
/// The plate's offset down and right of its panel, in points.
const PLATE_PT: f32 = 3.0;
/// The space inside a panel, across and down, in points.
const PAD_X_PT: f32 = 6.0;
const PAD_Y_PT: f32 = 3.0;
/// The light's dot: its width, and the black ring around its color.
const DOT_PT: f32 = 8.0;
const DOT_RING_PX: f32 = 1.0;
/// The width of the rule down the left edge of a peeking drawer, in points.
const RULE_PT: f32 = 1.0;
/// The least contrast with the drawer at which a project's label is drawn
/// in its own color; below it the label is plain ink.
const LABEL_CONTRAST: f32 = 3.0;

/// What a hit in the drawer lands on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrawerItem {
    /// The drawer outside any row: it swallows the mouse, so that nothing
    /// under it (a pane) sees a click there.
    Background,
    /// The session row at this index of the drawer's rows.
    SessionRow(usize),
    /// The peek's edge strip at the window's right edge: it takes the
    /// mouse there, so that a pane (tmux with its mouse mode) never sees a
    /// move, click or wheel meant to bring up the drawer.
    EdgeStrip,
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
    /// What the scene was built from that can change without the drawer
    /// being invalidated: the rows' labels and which rows have a tab here.
    pub facts: DrawerFacts,
    /// The box it was built for, and whether it was built to peek (drawn
    /// over the panes, with the rule): a pinned and a peeking drawer may
    /// share a box.
    pub rect: RectF,
    pub overlay: bool,
}

/// The parts of the window's state a built drawer depends on that are read
/// afresh at each paint; when they differ the drawer is built again.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DrawerFacts {
    pub labels: Vec<String>,
    pub shown: Vec<bool>,
}

/// A pane title without Claude's leading status glyph (its spinner turns
/// while it works), so that a title that only spins is the same title and
/// the drawer is not rebuilt for it.
pub fn steady_title(title: &str) -> String {
    title
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim_end()
        .to_string()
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
        // A peek never takes width from the panes (`layout::placement`).
        layout::placement(
            window,
            self.drawer_min_px(dpi),
            chrome,
            self.render_metrics.cell_size.width as usize,
            self.drawer_open,
            self.drawer_peek.is_shown(),
        )
        .panes_give
    }

    /// The window's padding and border across, as `apply_dimensions`
    /// counts them.
    fn drawer_chrome(&self) -> usize {
        let border = self.get_os_border();
        let (padding_left, _) = self.padding_left_top();
        padding_left as usize
            + self.effective_right_padding(&self.config)
            + (border.left + border.right).get() as usize
    }

    /// Whether the peek can show the drawer: it is configured and the
    /// drawer is not pinned open.
    fn drawer_peek_enabled(&self) -> bool {
        self.config.loupe_drawer_peek && !self.drawer_open
    }

    /// The width the drawer is drawn at and whether it is drawn over the
    /// panes. Pinned: the width the panes gave up. Peeking: the same width
    /// over the panes. Else zero.
    fn drawer_drawn(&self) -> (usize, bool) {
        if self.drawer_px > 0 {
            return (self.drawer_px, false);
        }
        if self.drawer_peek_enabled() && self.drawer_peek.is_shown() {
            let place = layout::placement(
                self.dimensions.pixel_width,
                self.drawer_min_px(self.dimensions.dpi),
                self.drawer_chrome(),
                self.render_metrics.cell_size.width as usize,
                false,
                true,
            );
            return (place.drawn, place.overlay);
        }
        (0, false)
    }

    /// The width of the drawer as last laid out; zero while it is closed.
    pub fn drawer_width_px(&self) -> usize {
        self.drawer_px
    }

    /// The x where the panes end: the drawer's left edge while it is open,
    /// else the window's right edge, as before the drawer.
    /// A peeking drawer is drawn over the panes and leaves this alone.
    pub fn content_right_edge(&self) -> f32 {
        if self.drawer_px == 0 {
            self.dimensions.pixel_width as f32
        } else {
            self.drawer_left(self.drawer_px) as f32
        }
    }

    fn drawer_left(&self, width: usize) -> usize {
        let border = self.get_os_border();
        self.dimensions
            .pixel_width
            .saturating_sub(border.right.get() as usize + width)
    }

    /// The drawer's box in window pixels: below the tab bar (above it when
    /// the bar is at the bottom), inside the window border, full height.
    pub fn drawer_rect(&self) -> Option<RectF> {
        let (width, _) = self.drawer_drawn();
        if width == 0 {
            return None;
        }
        let (top, bottom) = self.drawer_span();
        Some(euclid::rect(
            self.drawer_left(width) as f32,
            top,
            width as f32,
            (bottom - top).max(0.),
        ))
    }

    /// The drawer's rows, top and bottom, in window pixels: below the tab
    /// bar (above it when the bar is at the bottom), inside the border.
    fn drawer_span(&self) -> (f32, f32) {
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
        (top, bottom)
    }

    /// Forgets the built drawer, so that the next paint builds it afresh.
    pub fn invalidate_drawer(&mut self) {
        self.drawer_scene.take();
    }

    /// Opens or closes the drawer. The window keeps its size: the panes
    /// give up the strip, or take it back.
    /// A peeking drawer that is toggled is pinned.
    pub fn toggle_drawer(&mut self) {
        self.drawer_peek.reset();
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

    /// The window's tabs as the drawer reads them, in tab order.
    pub fn drawer_tab_facts(&self) -> Vec<TabFacts> {
        let mux = Mux::get();
        let window = match mux.get_window(self.mux_window_id) {
            Some(window) => window,
            None => return vec![],
        };
        window
            .iter_tabs()
            .map(|tab| {
                let active = tab.get_active_pane();
                let title = tab.get_title();
                let title = if title.is_empty() {
                    active.as_ref().map(|p| p.get_title()).unwrap_or_default()
                } else {
                    title
                };
                TabFacts {
                    title,
                    active_pane: active.map(|p| p.pane_id()).unwrap_or(PaneId::MAX),
                    panes: tab.iter_panes_ignoring_zoom().iter().map(|p| p.pane.pane_id()).collect(),
                }
            })
            .collect()
    }

    /// The labels of the rows and which of them a tab in this window shows.
    fn drawer_facts(&self) -> DrawerFacts {
        let rows = &self.drawer_rows;
        let mux = Mux::get();
        let labels = rows
            .iter()
            .map(|row| {
                rows::row_label(row, |pane| {
                    mux.get_pane(pane).map(|p| steady_title(&p.get_title()))
                })
            })
            .collect();
        let mut shown = vec![false; rows.len()];
        for tab in self.drawer_tab_facts() {
            if let Some(idx) = rows::session_of_tab(rows, &tab.title, tab.active_pane) {
                shown[idx] = true;
            }
        }
        DrawerFacts { labels, shown }
    }

    /// Brings up the tab in this window that shows the session of `row`
    /// (`rows::tab_for_row`), and in it the session's pane when that sits in
    /// a split. A session no tab here shows does nothing.
    pub fn activate_drawer_row(&mut self, row: usize) {
        let rows = Arc::clone(&self.drawer_rows);
        let (tab_idx, pane) = match rows::tab_for_row(&rows, row, &self.drawer_tab_facts()) {
            Some(found) => found,
            None => return,
        };
        if let Some(pane_id) = pane {
            let mux = Mux::get();
            let tab = mux
                .get_window(self.mux_window_id)
                .and_then(|w| w.get_tab_at_idx(tab_idx).cloned());
            if let (Some(tab), Some(pane)) = (tab, mux.get_pane(pane_id)) {
                tab.set_active_pane(&pane);
            }
        }
        if let Err(err) = self.activate_tab(tab_idx as isize) {
            log::error!("loupe drawer: cannot activate tab {tab_idx}: {err:#}");
        }
    }

    /// Takes the lister's latest rows; the drawer is rebuilt only when they
    /// differ from the ones it has.
    pub fn set_drawer_rows(&mut self, rows: Arc<Vec<SessionRow>>) {
        if *rows == *self.drawer_rows {
            return;
        }
        self.drawer_rows = rows;
        self.invalidate_drawer();
        if self.drawer_rect().is_some() {
            if let Some(window) = self.window.as_ref() {
                window.invalidate();
            }
        }
    }

    fn build_drawer(
        &self,
        rect: RectF,
        overlay: bool,
        facts: DrawerFacts,
    ) -> anyhow::Result<DrawerScene> {
        let focused = self.focused.is_some();
        let dpi = self.dimensions.dpi;
        let px = |pt: f32| pt_to_px(pt, dpi);
        let bg = self.drawer_bg(focused);
        let ink = plain_ink(bg);

        let font = self.fonts.title_font()?;
        let metrics = RenderMetrics::with_font_metrics(&font.metrics());
        let line_height = metrics.cell_size.height as f32;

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
            facts: DrawerFacts::default(),
            rect,
            overlay,
        };
        if overlay {
            // Over the panes, a rule down the left edge reads it as a layer.
            scene.rects.push((
                euclid::rect(rect.min_x(), rect.min_y(), px(RULE_PT).round().max(1.), rect.height()),
                to_linear(INK),
            ));
        }

        let left = rect.min_x() + px(INSET_X_PT);
        // The panels leave room on the right for their plates.
        let width = (rect.width() - 2. * px(INSET_X_PT) - px(PLATE_PT)).max(0.);
        let panel_height = line_height + 2. * px(PAD_Y_PT) + 2. * px(OUTLINE_PT);
        let mut y = rect.min_y() + px(INSET_TOP_PT);
        let rows = Arc::clone(&self.drawer_rows);

        'groups: for (gidx, (project, members)) in rows::group_by_project(&rows).iter().enumerate() {
            if gidx > 0 {
                y += px(GROUP_GAP_PT);
            }
            if y + line_height > rect.max_y() {
                break;
            }
            let color = rows[members[0]].color;
            let label_ink = if contrast(color, bg) >= LABEL_CONTRAST {
                color
            } else {
                ink
            };
            scene.texts.push(self.drawer_text(
                &font,
                &metrics,
                project,
                label_ink,
                euclid::rect(left, y, width, line_height),
            )?);
            y += line_height;

            for &idx in members {
                y += px(ROW_GAP_PT);
                if y + panel_height + px(PLATE_PT) > rect.max_y() {
                    break 'groups;
                }
                let row = &rows[idx];
                let panel = euclid::rect(left, y, width, panel_height);
                if facts.shown.get(idx).copied().unwrap_or(false) {
                    scene.rects.push((
                        panel.translate(euclid::vec2(px(PLATE_PT), px(PLATE_PT))),
                        to_linear(row.color),
                    ));
                }
                scene.rects.push((panel, to_linear(INK)));
                scene.rects.push((
                    panel.inflate(-px(OUTLINE_PT), -px(OUTLINE_PT)),
                    to_linear(pastel(row.color)),
                ));

                let inner_left = left + px(OUTLINE_PT) + px(PAD_X_PT);
                let dot = px(DOT_PT).round();
                let dot_top = (y + (panel_height - dot) / 2.).round();
                scene.discs.push(Disc {
                    origin: euclid::point2(inner_left, dot_top),
                    size: dot,
                    color: to_linear(INK),
                });
                scene.discs.push(Disc {
                    origin: euclid::point2(inner_left + DOT_RING_PX, dot_top + DOT_RING_PX),
                    size: dot - 2. * DOT_RING_PX,
                    color: to_linear(rows::light_rgb(&row.light)),
                });

                let text_left = inner_left + dot + px(PAD_X_PT);
                let text_right = left + width - px(OUTLINE_PT) - px(PAD_X_PT);
                let label = facts.labels.get(idx).cloned().unwrap_or_default();
                scene.texts.push(self.drawer_text(
                    &font,
                    &metrics,
                    &label,
                    INK,
                    euclid::rect(
                        text_left,
                        y + px(OUTLINE_PT) + px(PAD_Y_PT),
                        (text_right - text_left).max(0.),
                        line_height,
                    ),
                )?);

                scene.items.push(UIItem {
                    x: panel.min_x() as usize,
                    y: panel.min_y() as usize,
                    width: (panel.width() + px(PLATE_PT)) as usize,
                    height: (panel.height() + px(PLATE_PT)) as usize,
                    item_type: UIItemType::LoupeDrawer(DrawerItem::SessionRow(idx)),
                });
                y += panel_height;
            }
        }

        scene.facts = facts;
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
        poller::ensure_started();
        let (_, overlay) = self.drawer_drawn();
        let facts = self.drawer_facts();
        let stale = match &self.drawer_scene {
            Some(scene) => {
                scene.focused != self.focused.is_some()
                    || scene.facts != facts
                    || scene.rect != rect
                    || scene.overlay != overlay
            }
            None => true,
        };
        if stale {
            let scene = self.build_drawer(rect, overlay, facts)?;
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

    /// The scroll bar's column while the drawer is not pinned, if the
    /// scroll bar is shown: where `render::pane` puts its thumb and track.
    fn drawer_peek_scroll_bar(&self) -> Option<Area> {
        let (top, bottom) = self.drawer_span();
        peek::scroll_bar_column(
            self.show_scroll_bar,
            self.dimensions.pixel_width,
            self.get_os_border().right.get() as usize,
            self.effective_right_padding(&self.config),
            top as isize,
            bottom as isize,
        )
    }

    /// The peek's edge strip, while the peek can show the drawer: at the
    /// window's right edge, or just left of the scroll bar when it is shown.
    fn drawer_peek_strip(&self) -> Option<Area> {
        if !self.drawer_peek_enabled() {
            return None;
        }
        let (top, bottom) = self.drawer_span();
        let strip = pt_to_px(peek::STRIP_PT, self.dimensions.dpi).round().max(1.) as usize;
        Some(peek::strip_area(
            self.dimensions.pixel_width,
            strip,
            top as isize,
            bottom as isize,
            self.drawer_peek_scroll_bar(),
        ))
    }

    /// Registers the edge strip as a hit area. Called first in a paint, so
    /// that everything painted after it (the drawer) wins over it, while it
    /// wins over the panes, which are not hit areas. It never overlaps the
    /// scroll bar (`peek::strip_area`).
    pub fn register_drawer_peek_strip(&mut self) {
        if let Some(strip) = self.drawer_peek_strip() {
            self.ui_items.push(UIItem {
                x: strip.x.max(0) as usize,
                y: strip.y.max(0) as usize,
                width: strip.width as usize,
                height: strip.height as usize,
                item_type: UIItemType::LoupeDrawer(DrawerItem::EdgeStrip),
            });
        }
    }

    /// Whether `item` is one of the peek's hit areas: the edge strip, or
    /// the drawer while it is drawn over the panes. Not the pinned drawer.
    pub fn is_drawer_peek_item(&self, item: &UIItemType) -> bool {
        match item {
            UIItemType::LoupeDrawer(DrawerItem::EdgeStrip) => true,
            UIItemType::LoupeDrawer(_) => self.drawer_drawn().1,
            _ => false,
        }
    }

    /// Feeds a mouse event to the peek. Only a move with no button held
    /// counts toward the rest in the strip; a drag (a selection) that
    /// reaches the edge never shows the drawer.
    pub fn drawer_peek_mouse(&mut self, event: &MouseEvent) {
        if !self.config.loupe_drawer_peek {
            let step = self.drawer_peek.reset();
            return self.drive_drawer_peek(step);
        }
        let held = event.mouse_buttons != MouseButtons::NONE
            || !self.current_mouse_buttons.is_empty()
            || matches!(
                self.current_mouse_capture,
                Some(crate::termwindow::MouseCapture::TerminalPane(_))
            );
        let pointer = if matches!(event.kind, MouseEventKind::Move) && !held {
            Pointer::PlainMove
        } else {
            Pointer::Other
        };
        let drawer = match self.drawer_drawn() {
            (_, true) => self.drawer_rect().map(|r| Area {
                x: r.min_x() as isize,
                y: r.min_y() as isize,
                width: r.width() as isize,
                height: r.height() as isize,
            }),
            _ => None,
        };
        let zone: Zone = peek::zone(
            event.coords.x,
            event.coords.y,
            self.drawer_peek_strip(),
            drawer,
            self.drawer_peek_scroll_bar(),
        );
        let step = self
            .drawer_peek
            .on_pointer(Instant::now(), zone, pointer, self.drawer_open);
        self.drive_drawer_peek(step);
    }

    /// The pointer left the window: a shown peek hides after the delay.
    pub fn drawer_peek_left_window(&mut self) {
        let step = self
            .drawer_peek
            .on_leave_window(Instant::now(), self.drawer_open);
        self.drive_drawer_peek(step);
    }

    /// Repaints once when the peek showed or hid, and sets a timer for the
    /// time it asks to be woken at. One timer is pending at a time: a later
    /// wake waits for the pending one, which wakes the peek and sets the
    /// next. Nothing repaints while it is idle.
    fn drive_drawer_peek(&mut self, step: Step) {
        if step.changed {
            if let Some(window) = self.window.as_ref() {
                window.invalidate();
            }
        }
        let at = match step.wake {
            Some(at) => at,
            None => return,
        };
        if matches!(self.drawer_peek_wake, Some(pending) if pending <= at) {
            return;
        }
        let window = match self.window.clone() {
            Some(window) => window,
            None => return,
        };
        self.drawer_peek_wake = Some(at);
        promise::spawn::spawn(async move {
            smol::Timer::at(at).await;
            window.notify(crate::termwindow::TermWindowNotif::Apply(Box::new(
                move |term_window| term_window.drawer_peek_timer(at),
            )));
            anyhow::Result::<()>::Ok(())
        })
        .detach();
    }

    fn drawer_peek_timer(&mut self, at: Instant) {
        if self.drawer_peek_wake == Some(at) {
            self.drawer_peek_wake = None;
        }
        let step = self.drawer_peek.tick(Instant::now(), self.drawer_open);
        self.drive_drawer_peek(step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spinning_title_is_one_title() {
        assert_eq!(steady_title("✳ Fix the drawer"), "Fix the drawer");
        assert_eq!(steady_title("⠐ Fix the drawer "), "Fix the drawer");
        assert_eq!(steady_title("Fix the drawer"), "Fix the drawer");
    }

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
