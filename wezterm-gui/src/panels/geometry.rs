//! Where the panels, their plates and the dots of the dot screen lie on the
//! screen, in pixels (spec, "The look").

use super::classify::{PanelLayout, Zone};
use super::{
    pt_to_px, PanelKind, DOT_GRID_PT, DOT_RADIUS_PT, OUTLINE_PT, PAD_X_PT, PAD_Y_PT, PLATE_DX_PT,
    PLATE_DY_PT,
};

/// A rectangle in pixels: its top left corner, width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    /// True when a disc of radius `r` at (`x`, `y`) overlaps or touches the
    /// rectangle.
    fn touches_disc(&self, x: f32, y: f32, r: f32) -> bool {
        x + r >= self.x && x - r <= self.x + self.w && y + r >= self.y && y - r <= self.y + self.h
    }
}

/// The cell grid of a pane: where its column 0 and row 0 begin, the size of
/// a cell, and the dots per inch that turn points into pixels.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub left: f32,
    pub top: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub dpi: usize,
}

impl Grid {
    fn px(&self, pt: f32) -> f32 {
        pt_to_px(pt, self.dpi)
    }

    /// The top of row `row`.
    fn row_top(&self, row: usize) -> f32 {
        self.top + row as f32 * self.cell_h
    }

    /// The left edge of column `col`.
    fn col_left(&self, col: usize) -> f32 {
        self.left + col as f32 * self.cell_w
    }
}

/// The three rectangles of one panel, drawn plate first, then outline, then
/// fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelRects {
    pub kind: PanelKind,
    pub fill: RectF,
    pub outline: RectF,
    pub plate: RectF,
}

/// The rectangles of every zone of `layout`, in the layout's order.
/// `pane_top` is the top of the pane's rectangle. A panel open at the top
/// begins one pad above its first row, flat and with no top edge, so the
/// strip of pane above it (under the tabs) keeps the project color.
///
/// Two zones with no blank row between them (a queued message and Claude's
/// note under it) share one edge on the line between their rows: each fill
/// stops half an outline short of it, and the upper plate stops there, so
/// neither panel covers the other's text.
pub fn panel_rects(layout: &PanelLayout, grid: &Grid, pane_top: f32) -> Vec<PanelRects> {
    let pad_x = grid.px(PAD_X_PT);
    let pad_y = grid.px(PAD_Y_PT);
    let outline_w = grid.px(OUTLINE_PT);
    let (plate_dx, plate_dy) = (grid.px(PLATE_DX_PT), grid.px(PLATE_DY_PT));
    let zones = &layout.zones;
    let touches = |upper: usize| {
        zones.get(upper + 1).map_or(false, |next| {
            zones[upper].kind != PanelKind::PromptBox
                && next.kind != PanelKind::PromptBox
                && zones[upper].rows.end == next.rows.start
        })
    };

    zones
        .iter()
        .enumerate()
        .map(|(i, zone)| {
            let left = grid.col_left(zone.cols.start) - pad_x;
            let right = grid.col_left(zone.cols.end) + pad_x;
            let shared_top = i > 0 && touches(i - 1);
            let shared_bottom = touches(i);
            // The prompt box's top outline runs through the middle of its
            // top rule row (where a session label sits on a tag); its
            // bottom pads the input rows like any panel, so the bottom rule
            // row is a gutter that keeps the plate off the status lines. A
            // dialog drawn with no bottom rule pads its footer instead.
            // Every other panel pads its rows, or meets its neighbor on a
            // shared edge.
            let (top, bottom) = if zone.kind == PanelKind::PromptBox {
                (
                    grid.row_top(zone.rows.start) + grid.cell_h / 2.,
                    if zone.bottom_rule {
                        grid.row_top(zone.rows.end.saturating_sub(1)) + pad_y
                    } else {
                        grid.row_top(zone.rows.end) + pad_y
                    },
                )
            } else {
                let top = if shared_top {
                    grid.row_top(zone.rows.start) + outline_w / 2.
                } else {
                    (grid.row_top(zone.rows.start) - pad_y).max(pane_top)
                };
                let bottom = if shared_bottom {
                    grid.row_top(zone.rows.end) - outline_w / 2.
                } else {
                    grid.row_top(zone.rows.end) + pad_y
                };
                (top, bottom)
            };
            let fill = RectF {
                x: left,
                y: top,
                w: right - left,
                h: bottom - top,
            };
            // A panel open at the top has no top edge: its outline and plate
            // start with the fill.
            let grow_up = if zone.open_top { 0. } else { outline_w };
            let outline = RectF {
                x: fill.x - outline_w,
                y: fill.y - grow_up,
                w: fill.w + 2. * outline_w,
                h: fill.h + grow_up + outline_w,
            };
            let plate_top = if zone.open_top {
                outline.y
            } else {
                outline.y + plate_dy
            };
            let plate_bottom = if shared_bottom {
                outline.y + outline.h
            } else {
                outline.y + outline.h + plate_dy
            };
            let plate = RectF {
                x: outline.x + plate_dx,
                y: plate_top,
                w: outline.w,
                h: plate_bottom - plate_top,
            };
            PanelRects {
                kind: zone.kind,
                fill,
                outline,
                plate,
            }
        })
        .collect()
}

/// Where the label set into a prompt box rule is drawn: a fill-colored tag
/// over the outline, one pad wider than the label on each side.
pub fn label_rect(zone: &Zone, grid: &Grid) -> Option<RectF> {
    let (row, cols) = zone.label.as_ref()?;
    let pad_x = grid.px(PAD_X_PT);
    let left = grid.col_left(cols.start) - pad_x;
    Some(RectF {
        x: left,
        y: grid.row_top(*row),
        w: grid.col_left(cols.end) + pad_x - left,
        h: grid.cell_h,
    })
}

/// The centers of the dots of the dot screen over `area`: points of a grid
/// `DOT_GRID_PT` apart, starting half a step inside the area's top left
/// corner, less every dot whose disc touches a panel's outline or plate or
/// one of `text_rows`.
pub fn dot_positions(
    area: RectF,
    grid: &Grid,
    panels: &[PanelRects],
    text_rows: &[usize],
) -> Vec<(f32, f32)> {
    let step = grid.px(DOT_GRID_PT);
    let r = grid.px(DOT_RADIUS_PT);
    if step <= 0. || area.w <= 0. || area.h <= 0. {
        return vec![];
    }
    // The top and bottom of each text row.
    let text_bands: Vec<(f32, f32)> = text_rows
        .iter()
        .map(|&row| (grid.row_top(row), grid.row_top(row) + grid.cell_h))
        .collect();
    let columns = (area.w / step).floor() as usize;
    let rows = (area.h / step).floor() as usize;

    let mut dots = Vec::new();
    for j in 0..rows {
        let y = area.y + (j as f32 + 0.5) * step;
        // Whole rows of dots fall in a text band or none do; test once.
        if text_bands
            .iter()
            .any(|&(top, bottom)| y + r > top && y - r < bottom)
        {
            continue;
        }
        for i in 0..columns {
            let x = area.x + (i as f32 + 0.5) * step;
            let covered = panels
                .iter()
                .any(|p| p.outline.touches_disc(x, y, r) || p.plate.touches_disc(x, y, r));
            if !covered {
                dots.push((x, y));
            }
        }
    }
    dots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::classify::classify;
    use crate::panels::fixtures::screen;

    const GRID: Grid = Grid {
        left: 10.,
        top: 46.,
        cell_w: 8.4,
        cell_h: 18.5,
        dpi: 72,
    };

    /// True when a disc of radius `r` at (`x`, `y`) overlaps `rect`.
    fn inside(rect: RectF, x: f32, y: f32, r: f32) -> bool {
        x + r > rect.x && x - r < rect.x + rect.w && y + r > rect.y && y - r < rect.y + rect.h
    }

    #[test]
    fn turns_one_blank_row_apart_do_not_touch() {
        let grid = GRID;
        let l = classify(&screen("one-line")).unwrap();
        let r = panel_rects(&l, &grid, 46.);
        for w in r.windows(2) {
            let lower_edge = (w[0].plate.y + w[0].plate.h).max(w[0].outline.y + w[0].outline.h);
            assert!(
                lower_edge < w[1].outline.y,
                "{:?} {:?}",
                w[0].kind,
                w[1].kind
            );
        }
    }

    #[test]
    fn the_prompt_box_plate_stays_off_the_row_under_it() {
        let grid = GRID;
        let l = classify(&screen("one-line")).unwrap();
        let r = panel_rects(&l, &grid, 46.);
        let (pb, rects) = l
            .zones
            .iter()
            .zip(&r)
            .find(|(z, _)| z.kind == PanelKind::PromptBox)
            .unwrap();
        let under = 46. + pb.rows.end as f32 * 18.5;
        assert!(rects.plate.y + rects.plate.h < under - 3.);
    }

    #[test]
    fn bens_panel_is_anchored_right() {
        let grid = GRID;
        let l = classify(&screen("one-line")).unwrap();
        let ben = &panel_rects(&l, &grid, 46.)[0];
        assert!((ben.fill.x + ben.fill.w - (10. + 120. * 8.4 + 4.)).abs() < 0.01);
    }

    #[test]
    fn open_top_begins_one_pad_above_its_row_under_a_strip() {
        let grid = GRID;
        let l = classify(&screen("cutoff")).unwrap();
        // Row 0 at 46, pad 3: the fill begins at 43, below a strip from 30.
        let r = &panel_rects(&l, &grid, 30.)[0];
        assert!((r.fill.y - 43.).abs() < 0.01);
        assert_eq!(r.outline.y, r.fill.y);
        assert_eq!(r.plate.y, r.fill.y);
        // With no room above the row, it begins at the pane top.
        assert_eq!(panel_rects(&l, &grid, 46.)[0].fill.y, 46.);
    }

    #[test]
    fn back_to_back_zones_share_an_edge_off_each_others_text() {
        use crate::panels::classify::Zone;
        let grid = GRID;
        let mut l = classify(&screen("one-line")).unwrap();
        // A queued message (rows 5..7) and Claude's note right under it.
        l.zones = vec![
            Zone {
                kind: PanelKind::Ben,
                rows: 5..7,
                cols: 60..120,
                open_top: false,
                bottom_rule: false,
                label: None,
            },
            Zone {
                kind: PanelKind::Claude,
                rows: 7..8,
                cols: 0..120,
                open_top: false,
                bottom_rule: false,
                label: None,
            },
        ];
        let r = panel_rects(&l, &grid, 46.);
        let line = 46. + 7. * 18.5;
        for (rect, name) in [
            (r[0].fill, "upper fill"),
            (r[0].outline, "upper outline"),
            (r[0].plate, "upper plate"),
        ] {
            assert!(rect.y + rect.h <= line + 1.26, "{} crosses row 7", name);
        }
        for (rect, name) in [(r[1].fill, "lower fill"), (r[1].outline, "lower outline")] {
            assert!(rect.y >= line - 1.26, "{} crosses row 6", name);
        }
    }

    #[test]
    fn no_dot_under_a_panel_or_text() {
        let grid = GRID;
        let l = classify(&screen("one-line")).unwrap();
        let r = panel_rects(&l, &grid, 46.);
        let area = RectF {
            x: 0.,
            y: 46.,
            w: 1030.,
            h: 760.,
        };
        let dots = dot_positions(area, &grid, &r, &l.text_rows());
        assert!(!dots.is_empty());
        for (x, y) in dots {
            for p in &r {
                assert!(!inside(p.outline, x, y, 1.5) && !inside(p.plate, x, y, 1.5));
            }
            for row in l.text_rows() {
                let t = 46. + row as f32 * 18.5;
                assert!(y + 1.5 <= t || y - 1.5 >= t + 18.5);
            }
        }
    }
}
