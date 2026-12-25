//! The window's side of the Loupe trial features (`crate::trial`): their
//! actions, the line they ask Ben for, their marks over a pane and on the
//! tabs, clicks on those marks, and a trial feature's claim on a hold of fn
//! dictation's keys. Every entry here is reached only when a trial switch is
//! on, but for the claim's three functions, which fn dictation calls on each
//! hold and which return at once with every switch off.

use crate::panels::geometry::Grid;
use crate::panels::to_linear;
use crate::quad::TripleLayerQuadAllocator;
use crate::tabbar::TabBarItem;
use crate::termwindow::box_model::{
    BorderColor, BoxDimension, ComputedElement, ComputedElementContent, Element, ElementColors,
    ElementContent, LayoutContext, VerticalAlign,
};
use crate::utilsprites::RenderMetrics;
use crate::termwindow::{TermWindow, UIItem, UIItemType};
use crate::spawn::SpawnWhere;
use crate::trial::{
    ActionContext, DictationClaim, DictationHold, Hit, MarkStyle, NewTab, OnSpawned,
};
use ::window::{CursorIcon, MouseEventKind as WMEK, MousePress, RectF, WindowOps};
use config::keyassignment::SpawnCommand;
use config::{Dimension, DimensionContext, TermConfig};
use mux::pane::PaneId;
use mux::tab::{PositionedPane, TabId};
use mux::Mux;
use std::sync::Arc;
use std::time::Duration;
use wezterm_term::StableRowIndex;

/// The layer of the trial labels over a pane's text: above the pane's own
/// layer, 0, and below the palette's, 10, and the pane selection's, 100.
const LABEL_ZINDEX: i8 = 2;

impl TermWindow {
    /// The window's front pane: the active pane of the active tab, under
    /// any overlay.
    fn trial_front(&self) -> Option<PaneId> {
        Mux::get()
            .get_active_tab_for_window(self.mux_window_id)
            .and_then(|tab| tab.get_active_pane())
            .map(|pane| pane.pane_id())
    }

    /// `KeyAssignment::LoupeTrial(name)`.
    pub(crate) fn perform_trial_action(&mut self, name: &str) {
        let config = self.config.clone();
        let pane = self.trial_front();
        let mut ctx = ActionContext::new(self, pane);
        crate::trial::perform(&config, name, &mut ctx);
    }

    /// Opens `tab` as a new tab of this window, made active, with this
    /// window's size and configuration, as Ben's own new tab is; calls
    /// `on_spawned` on the GUI thread with its pane.
    pub(crate) fn trial_spawn_tab(&mut self, tab: NewTab, on_spawned: OnSpawned) {
        let spawn = SpawnCommand {
            cwd: tab.cwd.map(Into::into),
            args: tab.args,
            ..SpawnCommand::default()
        };
        let size = self.terminal_size;
        let term_config = Arc::new(TermConfig::with_config(self.config.clone()));
        let window = self.mux_window_id;
        promise::spawn::spawn(async move {
            let spawned = crate::spawn::spawn_command_internal(
                spawn,
                SpawnWhere::NewTab,
                size,
                Some(window),
                term_config,
            )
            .await;
            on_spawned(spawned);
        })
        .detach();
    }

    /// Scrolls pane `pane_id` so that scrollback row `row` shows a third of
    /// the way down, or back to the bottom when the row is on the live
    /// screen (`set_viewport` drops out of scrollback there).
    pub(crate) fn trial_scroll_to_row(&mut self, pane_id: PaneId, row: StableRowIndex) {
        let Some(pane) = Mux::get().get_pane(pane_id) else {
            return;
        };
        let dims = pane.get_dimensions();
        let top = row - (dims.viewport_rows / 3) as StableRowIndex;
        self.set_viewport(pane_id, Some(top), dims);
    }

    /// Asks for one line in an overlay over the active tab and calls
    /// `on_line` on the GUI thread with what Ben entered, `None` when he
    /// pressed Escape or the overlay failed.
    pub(crate) fn trial_read_line(
        &mut self,
        description: String,
        prompt: String,
        on_line: Box<dyn FnOnce(Option<String>) + Send>,
    ) {
        let mux = Mux::get();
        let Some(tab) = mux.get_active_tab_for_window(self.mux_window_id) else {
            on_line(None);
            return;
        };
        let (overlay, future) =
            crate::overlay::start_overlay(self, &tab, move |_tab_id, mut term| {
                crate::overlay::prompt::read_line(&mut term, &description, &prompt, None)
            });
        self.assign_overlay(tab.tab_id(), overlay);
        promise::spawn::spawn(async move {
            let line = match future.await {
                Ok(line) => line,
                Err(err) => {
                    log::error!("Loupe trial: reading a line: {err:#}");
                    None
                }
            };
            on_line(line);
        })
        .detach();
    }

    /// The tab under the mouse in this window's tab bar, or under one of
    /// its trial tab marks; None when the mouse is elsewhere or outside the
    /// window.
    pub(crate) fn trial_hovered_tab(&self) -> Option<TabId> {
        self.current_mouse_event.as_ref()?;
        match &self.last_ui_item.as_ref()?.item_type {
            UIItemType::TabBar(TabBarItem::Tab { tab_idx, .. }) => Mux::get()
                .get_window(self.mux_window_id)?
                .get_tab_at_idx(*tab_idx)
                .map(|tab| tab.tab_id()),
            UIItemType::Trial(Hit {
                tab: Some(tab),
                pane: None,
                ..
            }) => Some(*tab),
            _ => None,
        }
    }

    /// The claim on a hold of the dictation keys over pane `pane_id`, with
    /// the text selected in it.
    fn trial_claim_pane_dictation(&self, pane_id: PaneId) -> Option<DictationClaim> {
        let pane = Mux::get().get_pane(pane_id)?;
        let selection = Some(self.selection_text(&pane)).filter(|text| !text.is_empty());
        crate::trial::claim_dictation(
            &self.config,
            DictationHold::Pane {
                pane: pane_id,
                selection,
            },
        )
    }

    /// The claim on a let go of the session box keys over the tab under the
    /// mouse in this window.
    fn trial_claim_session_box_dictation(&self) -> Option<DictationClaim> {
        let tab = self.trial_hovered_tab()?;
        let panes = crate::trial::panes_of_tab(tab);
        crate::trial::claim_dictation(&self.config, DictationHold::SessionBox { tab, panes })
    }

    /// Redraws after a trial feature's marks or badges changed.
    pub(crate) fn trial_refresh(&mut self) {
        self.update_title_post_status();
        if let Some(window) = self.window.as_ref() {
            window.invalidate();
        }
    }

    /// A mouse event on a trial mark.
    pub(crate) fn mouse_event_trial(
        &mut self,
        hit: Hit,
        event: ::window::MouseEvent,
        context: &dyn WindowOps,
    ) {
        if let WMEK::Press(MousePress::Left) = event.kind {
            let config = self.config.clone();
            let pane = hit.pane.or_else(|| self.trial_front());
            let mut ctx = ActionContext::new(self, pane);
            crate::trial::click(&config, &hit, &mut ctx);
        }
        context.set_cursor(Some(CursorIcon::Pointer));
    }

    /// Draws the trial marks over pane `pos`, whose cell grid is `grid`.
    /// Rows count from the top of the visible screen, so nothing is drawn
    /// while the pane is scrolled back; pop panels' row plans move a mark
    /// with its row's text and drop it on a row they do not draw.
    pub(crate) fn paint_trial_marks(
        &mut self,
        pos: &PositionedPane,
        grid: &Grid,
        layers: &mut TripleLayerQuadAllocator,
    ) -> anyhow::Result<()> {
        let pane_id = pos.pane.pane_id();
        if self.get_viewport(pane_id).is_some() {
            return Ok(());
        }
        let marks = crate::trial::pane_marks(&self.config, pane_id);
        if marks.is_empty() {
            return Ok(());
        }
        let layout = self.panel_layouts.borrow().get(&pane_id).cloned();
        let tab = Mux::get()
            .resolve_pane_id(pane_id)
            .map(|(_, _, tab_id)| tab_id);
        let bar = (grid.cell_h / 10.).max(2.);
        for (feature, mark) in marks {
            if mark.row >= pos.height {
                continue;
            }
            let plan = layout
                .as_ref()
                .map(|layout| layout.row(mark.row))
                .unwrap_or_default();
            if plan.skip {
                continue;
            }
            let start = mark.cols.start + plan.shift;
            let end = (mark.cols.end + plan.shift).min(pos.width);
            if start >= end {
                continue;
            }
            let x = grid.left + start as f32 * grid.cell_w;
            let y = grid.top + mark.row as f32 * grid.cell_h;
            let mut w = (end - start) as f32 * grid.cell_w;
            let color = to_linear(mark.rgb).mul_alpha(mark.alpha);
            match &mark.style {
                MarkStyle::Fill => {
                    self.filled_rectangle(layers, 0, euclid::rect(x, y, w, grid.cell_h), color)?;
                }
                MarkStyle::Underline => {
                    self.filled_rectangle(
                        layers,
                        2,
                        euclid::rect(x, y + grid.cell_h - bar, w, bar),
                        color,
                    )?;
                }
                MarkStyle::Label(text) => {
                    let drawn =
                        self.paint_trial_label(text, mark.rgb, mark.alpha, (x, y), w, grid.cell_h)?;
                    w = drawn.width();
                }
            }
            if mark.clickable {
                self.ui_items.push(UIItem {
                    x: x as usize,
                    y: y as usize,
                    width: w as usize,
                    height: grid.cell_h as usize,
                    item_type: UIItemType::Trial(Hit {
                        feature,
                        mark: mark.id,
                        pane: Some(pane_id),
                        tab,
                    }),
                });
            }
        }
        Ok(())
    }

    /// Draws label `text` from `origin`, at least `width` wide and `height`
    /// tall, on a fill of `rgb` at `alpha` (`MarkStyle::Label`), above the
    /// pane's text; returns the box drawn.
    fn paint_trial_label(
        &self,
        text: &str,
        rgb: (u8, u8, u8),
        alpha: f32,
        origin: (f32, f32),
        width: f32,
        height: f32,
    ) -> anyhow::Result<RectF> {
        let font = self.fonts.title_font()?;
        let metrics = RenderMetrics::with_font_metrics(&font.metrics());
        let element = Element::new(&font, ElementContent::Text(text.to_string()))
            .colors(ElementColors {
                border: BorderColor::default(),
                bg: to_linear(rgb).mul_alpha(alpha).into(),
                text: to_linear(crate::trial::label_text_rgb(rgb)).into(),
            })
            .padding(BoxDimension {
                left: Dimension::Cells(0.25),
                right: Dimension::Cells(0.25),
                top: Dimension::Cells(0.),
                bottom: Dimension::Cells(0.),
            })
            .min_width(Some(Dimension::Pixels(width)))
            .min_height(Some(Dimension::Pixels(height)))
            .vertical_align(VerticalAlign::Middle);
        let dims = self.dimensions;
        let gl_state = self
            .render_state
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no render state"))?;
        let (x, y) = origin;
        let computed = self.compute_element(
            &LayoutContext {
                width: DimensionContext {
                    dpi: dims.dpi as f32,
                    pixel_max: dims.pixel_width as f32,
                    pixel_cell: metrics.cell_size.width as f32,
                },
                height: DimensionContext {
                    dpi: dims.dpi as f32,
                    pixel_max: dims.pixel_height as f32,
                    pixel_cell: metrics.cell_size.height as f32,
                },
                bounds: euclid::rect(x, y, (dims.pixel_width as f32 - x).max(width), height),
                metrics: &metrics,
                gl_state,
                zindex: LABEL_ZINDEX,
            },
            &element,
        )?;
        self.render_element(&computed, gl_state, None)?;
        Ok(computed.bounds)
    }

    /// Draws the trial tab marks and tab links of the fancy tab bar `bar`,
    /// each clickable: squares at the top right of each tab, right to left,
    /// strips on a tab's bottom edge (`crate::trial::tab_mark_box`), and
    /// links between two tabs (`crate::trial::tab_link_boxes`).
    pub(crate) fn paint_trial_tab_marks(
        &self,
        bar: &ComputedElement,
        gl_state: &crate::renderstate::RenderState,
        ui_items: &mut Vec<UIItem>,
    ) -> anyhow::Result<()> {
        let mut rects = vec![];
        collect_all_tab_rects(bar, &mut rects);
        if rects.is_empty() {
            return Ok(());
        }
        let tabs: Vec<(TabId, RectF)> = {
            let mux = Mux::get();
            let Some(window) = mux.get_window(self.mux_window_id) else {
                return Ok(());
            };
            rects
                .into_iter()
                .filter_map(|(idx, rect)| {
                    window.get_tab_at_idx(idx).map(|tab| (tab.tab_id(), rect))
                })
                .collect()
        };
        let layer = gl_state.layer_for_zindex(bar.zindex + 3)?;
        let mut layers = layer.quad_allocator();
        let hit = |feature, mark, tab, rect: RectF| UIItem {
            x: rect.min_x() as usize,
            y: rect.min_y() as usize,
            width: rect.width().ceil() as usize,
            height: rect.height().ceil() as usize,
            item_type: UIItemType::Trial(Hit {
                feature,
                mark,
                pane: None,
                tab,
            }),
        };
        for &(tab_id, rect) in &tabs {
            let panes = crate::trial::panes_of_tab(tab_id);
            let marks = crate::trial::tab_marks(&self.config, tab_id, &panes);
            let mut corner = 0;
            for (feature, mark) in marks {
                let placed = crate::trial::tab_mark_box(mark.along.as_ref(), rect, corner);
                corner += mark.along.is_none() as usize;
                let Some((drawn, clicks)) = placed else {
                    continue;
                };
                self.filled_rectangle(&mut layers, 0, drawn, to_linear(mark.rgb))?;
                ui_items.push(hit(feature, mark.id, Some(tab_id), clicks));
            }
        }
        let rect_of = |id: TabId| tabs.iter().find(|(tab, _)| *tab == id).map(|(_, r)| *r);
        let mut lane = 0;
        for (feature, link) in crate::trial::tab_links(&self.config) {
            let (Some(from), Some(to)) = (rect_of(link.from), rect_of(link.to)) else {
                continue;
            };
            let boxes = crate::trial::tab_link_boxes(from, to, lane);
            lane += 1;
            for part in boxes {
                self.filled_rectangle(&mut layers, 0, part, to_linear(link.rgb))?;
                ui_items.push(hit(feature, link.id, None, part));
            }
        }
        Ok(())
    }
}

/// Every tab's index and box under `element`.
fn collect_all_tab_rects(element: &ComputedElement, out: &mut Vec<(usize, RectF)>) {
    if let Some(UIItemType::TabBar(TabBarItem::Tab { tab_idx, .. })) = &element.item_type {
        out.push((*tab_idx, element.border_rect));
    }
    if let ComputedElementContent::Children(kids) = &element.content {
        for kid in kids {
            collect_all_tab_rects(kid, out);
        }
    }
}

/// The claim of a trial feature on a hold of fn, or right Option, over pane
/// `pane_id` of `window`, asked on the GUI thread; from fn dictation's
/// session thread. None at once with every trial switch off, and when no
/// feature takes the hold or no answer came within `wait`: the words are
/// then typed into the pane as before.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn claim_pane_dictation(
    window: &::window::Window,
    pane_id: PaneId,
    wait: Duration,
) -> Option<DictationClaim> {
    if !crate::trial::any_on(&config::configuration()) {
        return None;
    }
    let (answer_tx, answer) = std::sync::mpsc::channel();
    window.notify(super::TermWindowNotif::Apply(Box::new(move |term_window| {
        answer_tx
            .send(term_window.trial_claim_pane_dictation(pane_id))
            .ok();
    })));
    answer.recv_timeout(wait).ok().flatten()
}

/// The claim of a trial feature on the session box keys let go over a tab
/// in any Loupe window, asked of every window on the GUI thread; from fn
/// dictation's session thread. None at once with every trial switch off,
/// and when no feature takes the hold or no answer came within `wait`: the
/// session box then sends the words as before.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn claim_session_box_dictation(wait: Duration) -> Option<DictationClaim> {
    if !crate::trial::any_on(&config::configuration()) {
        return None;
    }
    super::dictation::ask_every_window(wait, |term_window| {
        term_window.trial_claim_session_box_dictation()
    })
}

/// Hands the final words of claimed hold `claim` to its feature on the GUI
/// thread (`crate::trial::dictated`); from any thread.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn deliver_dictation(claim: DictationClaim, text: String) {
    promise::spawn::spawn_into_main_thread(async move {
        crate::trial::dictated(&config::configuration(), &claim, &text);
    })
    .detach();
}
