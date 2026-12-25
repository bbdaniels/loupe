//! The window's side of the Loupe trial features (`crate::trial`): their
//! actions, the line they ask Ben for, their marks over a pane and on the
//! tabs, and clicks on those marks. Every entry here is reached only when a
//! trial switch is on.

use crate::panels::geometry::Grid;
use crate::panels::to_linear;
use crate::quad::TripleLayerQuadAllocator;
use crate::tabbar::TabBarItem;
use crate::termwindow::box_model::{ComputedElement, ComputedElementContent};
use crate::termwindow::{TermWindow, UIItem, UIItemType};
use crate::trial::{ActionContext, Hit, MarkStyle};
use ::window::{CursorIcon, MouseEventKind as WMEK, MousePress, RectF, WindowOps};
use mux::tab::{PositionedPane, TabId};
use mux::Mux;

impl TermWindow {
    /// The window's front pane and its tab: the active pane of the active
    /// tab, under any overlay.
    fn trial_front(&self) -> (Option<mux::pane::PaneId>, Option<TabId>) {
        let mux = Mux::get();
        match mux.get_active_tab_for_window(self.mux_window_id) {
            Some(tab) => (
                tab.get_active_pane().map(|pane| pane.pane_id()),
                Some(tab.tab_id()),
            ),
            None => (None, None),
        }
    }

    /// `KeyAssignment::LoupeTrial(name)`.
    pub(crate) fn perform_trial_action(&mut self, name: &str) {
        let config = self.config.clone();
        let (pane, tab) = self.trial_front();
        let mut ctx = ActionContext::new(self, pane, tab);
        crate::trial::perform(&config, name, &mut ctx);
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
            let (front, front_tab) = self.trial_front();
            let pane = hit.pane.or(front);
            let tab = hit.tab.or(front_tab);
            let mut ctx = ActionContext::new(self, pane, tab);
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
            let w = (end - start) as f32 * grid.cell_w;
            let color = to_linear(mark.rgb).mul_alpha(mark.alpha);
            match mark.style {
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

    /// Draws the trial tab marks of the fancy tab bar `bar`: small squares
    /// at the top right of each tab, right to left, each clickable.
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
        for (tab_id, rect) in tabs {
            let panes = crate::trial::panes_of_tab(tab_id);
            let marks = crate::trial::tab_marks(&self.config, tab_id, &panes);
            let size = (rect.height() / 5.).max(4.);
            let gap = size / 2.;
            for (i, (feature, mark)) in marks.into_iter().enumerate() {
                let x = rect.max_x() - gap - (i + 1) as f32 * (size + gap);
                let y = rect.min_y() + gap;
                if x < rect.min_x() {
                    break;
                }
                self.filled_rectangle(
                    &mut layers,
                    0,
                    euclid::rect(x, y, size, size),
                    to_linear(mark.rgb),
                )?;
                ui_items.push(UIItem {
                    x: x as usize,
                    y: y as usize,
                    width: size.ceil() as usize,
                    height: size.ceil() as usize,
                    item_type: UIItemType::Trial(Hit {
                        feature,
                        mark: mark.id,
                        pane: None,
                        tab: Some(tab_id),
                    }),
                });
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
