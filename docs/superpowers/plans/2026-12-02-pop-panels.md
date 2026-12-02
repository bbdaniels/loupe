# Pop Panels Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Draw every Claude session tab in Loupe as study X1 with panel length D: outlined white panels for Claude's turns, yellow right-aligned panels for Ben's, a pink plate behind each, a dot screen only between panels, and a pink plate behind each tab.

**Architecture:** A pure classifier (`wezterm-gui/src/panels/`) reads the visible rows of a marked pane each frame and returns a `PanelLayout` (zones and a per-row plan). `paint_pane` paints plates, outlines, fills and dots in the background layer from that layout, and passes each row's plan (shift, hidden cells, color remap) to `render_screen_line`. Lua marks Claude panes with the user variable `LOUPE_PANELS`; `config.loupe_panels` switches the whole look.

**Tech Stack:** Rust (the WezTerm fork), `wezterm-term` for fixture tests, Lua config in `~/Projects/personal`, Python 3 for the fixture recorder.

**Spec:** `docs/superpowers/specs/2026-12-02-pop-panels-design.md` (commit a9cc9e55f). Read it before any task.

## Global Constraints

- Colors: Claude fill #ffffff, Ben fill #ffe135, outline and ink #151515, muted ink #6b6b6b, plate #ff3d8b; Ben's background as Claude Code paints it #373737, hover #464646.
- Sizes in points, converted with `pt_to_px(pt, dpi) = pt * dpi / 72`: outline 2.5, plate offset 5 right and 4 down, fill padding 4 horizontal and 3 vertical, dots radius 1.5 on an 8 grid, dot color the pane background mixed 62% toward white at 35% opacity, tab plate offset 3 right and 2 up.
- Claude's panels are full width; Ben's panel is `min(longest text + 2 cells, pane columns)` wide, anchored right, each row right-aligned one cell from the right edge.
- Nothing changes in the terminal model: shifts, hidden `❯` and hidden `─` rows are display only; copy keeps them.
- With `loupe_panels` off, or a pane without `LOUPE_PANELS=1`, or no match, the pane renders exactly as today.
- Tests and builds run on the iMac with `export RUSTUP_HOME=/data/rust/rustup CARGO_HOME=/data/rust/cargo PATH=/data/rust/cargo/bin:$PATH CARGO_TARGET_DIR=/data/loupe-target` (Rust and the Debian build dependencies were installed 2026-12-02). Signing and installing happen only on the Mac, from a window of its pi-gate tmux, with `./loupe-build.sh`.
- No dashes as punctuation in comments or docs; names in full.

## Review Focus

1. A permission dialog or a picker (`/model`) with no prompt box on screen: the completed turns above it stay panels, the dialog is plain, and nothing above it flickers when it opens or closes (Task 2, fixtures `dialog`, `picker`).
2. Streaming: the spinner and partial reply rows directly above the prompt box, with no blank row between, stay inside one Claude panel (Task 2, `streaming_rows_stay_in_the_claude_panel`).
3. A narrow window or a Ben line wider than the pane: the panel never exceeds the pane and no shift is negative (Task 2, `ben_line_at_full_width_is_not_shifted`).
4. A marked pane that now runs something else (Claude exited to the shell, or a program that paints #373737 rows): nothing is classified (Task 2, fixture `shell` and `grey_row_without_prompt_marker_is_not_ben`).
5. A click or drag left of right-aligned text in Ben's panel: it lands on a real cell of that row, and a selection across Ben's and Claude's rows copies the model text, `❯` included (Task 2 `model_column`, Task 6).

---

### Task 1: Panel types, row view and recorded fixtures

**Files:**
- Create: `wezterm-gui/src/panels/mod.rs`, `wezterm-gui/src/panels/fixtures/record.py`, `wezterm-gui/src/panels/fixtures/*.log`, `wezterm-gui/src/panels/fixtures/mod.rs` (test only)
- Modify: `wezterm-gui/src/main.rs` (add `mod panels;`)

**Interfaces:**
- Produces, in `panels/mod.rs`: the look constants above as `pub const` (`INK`, `INK_MUTED`, `CLAUDE_FILL`, `BEN_FILL`, `PLATE`, `BEN_BG: [Rgb; 2]`, `OUTLINE_PT`, `PLATE_DX_PT`, `PLATE_DY_PT`, `PAD_X_PT`, `PAD_Y_PT`, `DOT_RADIUS_PT`, `DOT_GRID_PT`, `DOT_TINT`, `DOT_ALPHA`, `TAB_PLATE_DX_PT`, `TAB_PLATE_DY_PT`); `pub type Rgb = (u8, u8, u8)`; `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum PanelKind { Ben, Claude, PromptBox }`; `pub struct RowView { pub text: Vec<char>, pub bg: Vec<Option<Rgb>> }` (one entry per cell, `None` for the default background, a wide glyph's second cell is `' '`) with `RowView::from_line(line: &Line, palette: &ColorPalette) -> RowView`, `fn is_blank(&self) -> bool`, `fn last_nonblank(&self) -> Option<usize>`; `pub fn pt_to_px(pt: f32, dpi: usize) -> f32`; `pub fn panels_enabled(switch: bool, user_vars: &HashMap<String, String>) -> bool` (true when `switch` and `LOUPE_PANELS` is `"1"`).
- Produces, in `fixtures/mod.rs` (`#[cfg(test)]`): `pub fn screen(name: &str) -> Vec<RowView>`: feeds `fixtures/<name>.log` into a `wezterm_term::Terminal` of 120 columns by 40 rows (20 rows for `cutoff`) with a minimal `TerminalConfiguration` returning `ColorPalette::default()`, then maps `term.screen().visible_lines()` through `RowView::from_line`.

- [ ] **Step 1: Write `record.py`.** Adapt the probe at `/tmp/claude-1000/-home-bbdaniels-Projects-loupe/da65e694-332e-4480-ae93-f9154b096456/scratchpad/probe.py` (pty, `TERM=xterm-256color`, `COLORTERM=truecolor`, answers OSC 10 and 11) to `record.py <name> <rows> <cols> [--tmux] [-- claude args]`, scripted per name, that writes the bytes up to the snapshot and then kills Claude Code with SIGTERM without sending Ctrl-C, so the log ends on the alternate screen. It runs Claude Code with `--model haiku` in the scratch folder `/data/loupe-fixtures/work` (a git repository with one small text file), never in a real project. `--tmux` runs it inside `tmux -L loupe-fixture -f ~/.pi-gate/tmux.conf new-session` so the bytes pass through the same tmux settings as the iMac tabs.

- [ ] **Step 2: Record the fixtures** on the iMac: `one-line` ("reply with only the word ok"), `tool-call` (two-line message that runs `ls`), `diff` (ask it to change one line of the text file, snapshot after the diff shows), `multiline-paste` (three lines sent as one bracketed paste), `cutoff` (20 rows, ask for a 30-line reply, snapshot after a second short message so the first turn is cut off at the top), `tmux` (as `one-line`, with `--tmux`), `dialog` (`--permission-mode default`, ask it to run `ls`, snapshot while the permission dialog shows), `picker` (type `/model` and Enter, snapshot while the picker shows), `shell` (bash, `ls -la /`, no Claude Code). Read each log's visible screen once (render it with the Step 3 helper) and drop any that did not reach its intended state.

- [ ] **Step 3: Write the failing tests** in `panels/mod.rs`:

```rust
#[test] fn every_fixture_loads_at_its_size() {
    for name in ["one-line","tool-call","diff","multiline-paste","tmux","dialog","picker","shell"] {
        let rows = fixtures::screen(name);
        assert_eq!(rows.len(), 40, "{name}");
        assert!(rows.iter().all(|r| r.text.len() == 120 && r.bg.len() == 120), "{name}");
    }
    assert_eq!(fixtures::screen("cutoff").len(), 20);
}
#[test] fn bens_row_reads_as_373737() {
    let rows = fixtures::screen("one-line");
    let ben = rows.iter().find(|r| r.text.starts_with(&['❯', ' '])
        && r.bg[0] == Some((55, 55, 55))).expect("a Ben row");
    assert!(ben.bg.iter().filter(|b| **b == Some((55, 55, 55))).count() >= 60);
}
#[test] fn panels_need_switch_and_mark() {
    let mut v = HashMap::new();
    assert!(!panels_enabled(true, &v));
    v.insert("LOUPE_PANELS".into(), "1".into());
    assert!(panels_enabled(true, &v));
    assert!(!panels_enabled(false, &v));
}
#[test] fn points_to_pixels() { assert_eq!(pt_to_px(2.5, 144), 5.0); }
```

- [ ] **Step 4: Run them to see them fail.** `cargo test -p wezterm-gui panels::` ; expected: compile errors for the missing items.

- [ ] **Step 5: Implement** the items in Interfaces. `RowView::from_line` resolves each cell's background with `palette.resolve_bg(attrs.background())` and maps the default background to `None` (compare the attribute with `ColorAttribute::Default`, not the color).

- [ ] **Step 6: Run** `cargo test -p wezterm-gui panels::`; expected: 4 passed.

- [ ] **Step 7: Commit** `wezterm-gui/src/panels wezterm-gui/src/main.rs` with the message "Pop panels: row view, look constants and recorded Claude Code fixtures".

### Task 2: Classifier and row plan

**Files:**
- Create: `wezterm-gui/src/panels/classify.rs`

**Interfaces:**
- Consumes: `RowView`, `PanelKind`, `BEN_BG`, `fixtures::screen` (Task 1).
- Produces: `pub struct Zone { pub kind: PanelKind, pub rows: Range<usize>, pub cols: Range<usize>, pub open_top: bool }`; `#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)] pub struct RowPlan { pub panel: Option<PanelKind>, pub shift: usize, pub hidden: Range<usize>, pub skip: bool }`; `#[derive(Clone, Debug)] pub struct PanelLayout { pub zones: Vec<Zone>, pub ncols: usize, /* private per-row plans */ }`; `pub fn classify(rows: &[RowView]) -> Option<PanelLayout>`; `impl PanelLayout { pub fn row(&self, idx: usize) -> RowPlan; pub fn model_column(&self, row: usize, drawn: usize) -> usize; pub fn text_rows(&self) -> Vec<usize> }` (`row` returns the default plan out of range; `model_column` is `drawn.saturating_sub(shift)`; `text_rows` lists nonblank rows that are in no zone, for the dot screen).

The rules, which the tests pin (spec, "How Loupe finds the turns"):
- A Ben row: `bg[0]` is one of `BEN_BG` and at least half its cells are. A Ben turn is a maximal run of Ben rows whose first row starts with `❯ `; a run without it is not a turn.
- A rule row: its text, trimmed, is all `─` and at least `ncols - 2` long. The prompt box is the last two rule rows with no rule row between them, and the rows between; the rule rows get `skip: true`.
- The logo header is present when one of the first 6 rows contains `▐▛`; then no Claude turn starts above the first Ben turn.
- A Claude turn: the nonblank rows after a Ben turn (or row 0, when no header) up to the next Ben turn, the prompt box, or, with no prompt box, the first full-width rule row after the last Ben turn (where a dialog begins). Blank rows inside it are part of it; leading and trailing blank rows are not. `open_top` when it starts at row 0 with no Ben turn or header above.
- Return `None` unless there is at least one Ben turn or a prompt box.
- Ben's zone: `w` = the most of `last_nonblank + 1 - 2` over its rows; `cols = ncols - min(w + 2, ncols) .. ncols`; each row's `shift = (ncols - 1).saturating_sub(last_nonblank + 1)`; its first row gets `hidden: 0..1`. Claude and prompt box zones: `cols = 0..ncols`, `shift: 0`.

- [ ] **Step 1: Write the failing tests** in `classify.rs`:

```rust
fn kinds(l: &PanelLayout) -> Vec<PanelKind> { l.zones.iter().map(|z| z.kind).collect() }

#[test] fn one_line_session() {
    let l = classify(&screen("one-line")).unwrap();
    assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
    let ben = &l.zones[0];
    assert_eq!(ben.rows.len(), 1);
    assert!(ben.cols.len() < 120 * 3 / 4);
    assert!(l.row(ben.rows.start).shift > 0);
    assert_eq!(l.row(ben.rows.start).hidden, 0..1);
}
#[test] fn tool_call_session_keeps_tools_in_one_claude_panel() {
    let l = classify(&screen("tool-call")).unwrap();
    assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
    assert_eq!(l.zones[0].rows.len(), 2);
}
#[test] fn tmux_matches_direct() {
    let (a, b) = (classify(&screen("one-line")).unwrap(), classify(&screen("tmux")).unwrap());
    assert_eq!(kinds(&a), kinds(&b));
}
#[test] fn diff_and_paste_sessions() {
    assert_eq!(kinds(&classify(&screen("diff")).unwrap()), [Ben, Claude, PromptBox]);
    let l = classify(&screen("multiline-paste")).unwrap();
    assert_eq!(l.zones[0].rows.len(), 3);
}
#[test] fn cutoff_turn_is_open_at_the_top() {
    let l = classify(&screen("cutoff")).unwrap();
    assert_eq!(l.zones[0].kind, Claude);
    assert!(l.zones[0].open_top && l.zones[0].rows.start == 0);
}
#[test] fn header_rows_are_in_no_zone() {
    let l = classify(&screen("one-line")).unwrap();
    assert!(l.zones[0].rows.start > 0);
    assert!(!l.text_rows().is_empty());
}
#[test] fn prompt_rules_are_skipped() {
    let l = classify(&screen("one-line")).unwrap();
    let pb = l.zones.last().unwrap();
    assert!(l.row(pb.rows.start).skip && l.row(pb.rows.end - 1).skip);
}
#[test] fn dialog_and_picker_keep_turns_above() {
    for name in ["dialog", "picker"] {
        let l = classify(&screen(name)).unwrap();
        assert_eq!(&kinds(&l)[..2], [Ben, Claude], "{name}");
        assert!(!kinds(&l).contains(&PromptBox), "{name}");
    }
}
#[test] fn shell_is_not_classified() { assert!(classify(&screen("shell")).is_none()); }
#[test] fn grey_row_without_prompt_marker_is_not_ben() {
    let row = RowView { text: "  hello".chars().chain(std::iter::repeat(' ')).take(40).collect(),
                        bg: vec![Some((55, 55, 55)); 40] };
    assert!(classify(&[row]).is_none());
}
#[test] fn streaming_rows_stay_in_the_claude_panel() {
    // Ben turn, blank, "● partial", "✻ Calculating…", rule, "❯ ", rule; built from text with ben_row()/plain_row() helpers
    let l = classify(&streaming_screen()).unwrap();
    assert_eq!(kinds(&l), [Ben, Claude, PromptBox]);
    assert_eq!(l.zones[1].rows, 2..4);
}
#[test] fn ben_line_at_full_width_is_not_shifted() {
    let l = classify(&ben_screen_with_last_nonblank(39, 40)).unwrap();
    assert_eq!(l.zones[0].cols, 0..40);
    assert_eq!(l.row(0).shift, 0);
}
#[test] fn clicks_left_of_shifted_text_land_in_the_row() {
    let l = classify(&screen("one-line")).unwrap();
    let r = l.zones[0].rows.start; let s = l.row(r).shift;
    assert_eq!(l.model_column(r, s + 2), 2);
    assert_eq!(l.model_column(r, 0), 0);
    assert_eq!(l.model_column(l.zones[1].rows.start, 7), 7);
}
```

- [ ] **Step 2: Run** `cargo test -p wezterm-gui panels::classify`; expected: compile failure for `classify`.
- [ ] **Step 3: Implement** `classify` and the `PanelLayout` methods by the rules above, with the small synthetic screen builders the tests name.
- [ ] **Step 4: Run** `cargo test -p wezterm-gui panels::`; expected: all pass. If a fixture disagrees with a rule, read that fixture's screen before changing either; the rules are the spec's.
- [ ] **Step 5: Commit** "Pop panels: classify Claude Code's screen into turns and the prompt box".

### Task 3: Ink colors inside panels

**Files:**
- Create: `wezterm-gui/src/panels/colors.rs`

**Interfaces:**
- Consumes: `Rgb`, `INK`, `INK_MUTED`, `BEN_BG`, `CLAUDE_FILL`, `BEN_FILL`.
- Produces: `pub fn contrast(a: Rgb, b: Rgb) -> f32` (WCAG ratio); `pub fn ink_fg(fg: Rgb, fill: Rgb) -> Rgb`; `pub fn ink_bg(bg: Option<Rgb>) -> Option<Rgb>` (`None` means draw no cell background).

Rules: `ink_fg`: HSL saturation below 0.15 and lightness at least 0.75 gives `INK`; saturation below 0.15 and lightness from 0.35 to 0.75 gives `INK_MUTED`; other low saturation colors are kept; a saturated color keeps hue and saturation and loses lightness in steps of 0.02 until `contrast(.., fill) >= 4.5`. `ink_bg`: `None` and `BEN_BG` give `None`; any other color keeps hue and saturation at lightness 0.90.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn greys_become_ink() {
    assert_eq!(ink_fg((255,255,255), CLAUDE_FILL), INK);
    assert_eq!(ink_fg((205,214,244), BEN_FILL), INK);
    assert_eq!(ink_fg((153,153,153), CLAUDE_FILL), INK_MUTED);
    assert_eq!(ink_fg((136,136,136), CLAUDE_FILL), INK_MUTED);
    assert_eq!(ink_fg((20,20,20), CLAUDE_FILL), (20,20,20));
}
#[test] fn accents_darken_to_4_5() {
    for fill in [CLAUDE_FILL, BEN_FILL] {
        for c in [(215,119,87), (78,186,101), (255,107,128)] {
            let d = ink_fg(c, fill);
            assert!(contrast(d, fill) >= 4.5, "{c:?} on {fill:?}");
            assert!((hue(d) - hue(c)).abs() < 3.0);
        }
    }
}
#[test] fn cell_backgrounds() {
    assert_eq!(ink_bg(None), None);
    assert_eq!(ink_bg(Some((55,55,55))), None);
    assert_eq!(ink_bg(Some((70,70,70))), None);
    let g = ink_bg(Some((2,40,0))).unwrap();
    assert!(contrast(INK, g) >= 7.0);
    assert!((hue(g) - hue((2,40,0))).abs() < 3.0);
}
```

- [ ] **Step 2: Run** `cargo test -p wezterm-gui panels::colors`; expected: compile failure.
- [ ] **Step 3: Implement** the three functions and a private `hue` (and HSL conversion) in `colors.rs`.
- [ ] **Step 4: Run** `cargo test -p wezterm-gui panels::colors`; expected: 3 passed.
- [ ] **Step 5: Commit** "Pop panels: ink colors for text inside a panel".

### Task 4: The switch, the mark and the rows drawn inside panels

**Files:**
- Modify: `config/src/config.rs` (beside `use_box_model_render`, about line 785), `wezterm-gui/src/termwindow/mod.rs` (a field), `wezterm-gui/src/termwindow/render/mod.rs` (`RenderScreenLineParams`, `LineQuadCacheKey`, `LineToEleShapeCacheKey`), `wezterm-gui/src/termwindow/render/pane.rs` (`paint_pane`, `LineRender::render_line`), `wezterm-gui/src/termwindow/render/screen_line.rs`, and every other `RenderScreenLineParams` literal (`git grep -n "RenderScreenLineParams {"`), which passes `panel: None`.

**Interfaces:**
- Consumes: `panels_enabled`, `RowView::from_line`, `classify`, `PanelLayout::row`, `ink_fg`, `ink_bg`.
- Produces: `config.loupe_panels: bool` (`#[dynamic(default)]`, off); `TermWindow::panel_layouts: RefCell<HashMap<PaneId, PanelLayout>>`, set each frame for a classified pane and removed otherwise; `#[derive(Clone, Debug, PartialEq, Eq, Hash)] pub struct PanelLine { pub kind: PanelKind, pub fill: Rgb, pub hidden: Range<usize> }` in `panels/mod.rs`; `RenderScreenLineParams::panel: Option<PanelLine>`; both cache keys gain `panel: Option<PanelLine>`.

- [ ] **Step 1: Write the failing test** in `panels/mod.rs`: `panel_line_for(plan: &RowPlan) -> Option<PanelLine>` gives `None` for a plan with no panel, `fill == BEN_FILL` for Ben, `CLAUDE_FILL` for Claude and the prompt box, and carries `hidden`.
- [ ] **Step 2: Run** `cargo test -p wezterm-gui panels::`; expected: compile failure.
- [ ] **Step 3: Implement** `panel_line_for`, the config field and the `TermWindow` field.
- [ ] **Step 4: Wire `paint_pane`.** Before the `with_lines_mut` pass, when `panels_enabled(config.loupe_panels, &pos.pane.copy_user_vars())`, take `pos.pane.get_lines(stable_range.clone())`, map through `RowView::from_line` with the pane palette, `classify`, and store or remove the layout. In `render_line`: a `skip` row returns at once; otherwise `left_pixel_x + plan.shift as f32 * cell_width` is the left edge passed to `render_screen_line` and used in `LineQuadCacheKey`, and `panel_line_for(&plan)` is passed as `panel` and into both keys. A pane with no layout passes `panel: None` and no shift, so its quads and keys are as today.
- [ ] **Step 5: Wire `render_screen_line`.** Where a cell's background is resolved (the background rectangle loop, about line 203) and where fg and bg are resolved for shaping (`build_line_element_shape`, about line 800), apply `ink_bg` and `ink_fg(fg, panel.fill)` when `params.panel` is set; skip the glyphs of clusters whose first cell is in `panel.hidden`. The cursor keeps its own colors.
- [ ] **Step 6: Run** `cargo test -p wezterm-gui` and `cargo check -p wezterm-gui`; expected: all pass, no warnings added in the files touched.
- [ ] **Step 7: Commit** "Pop panels: switch, pane mark, and ink, shift and hiding for rows in a panel".

### Task 5: Panels, plates and the dot screen

**Files:**
- Create: `wezterm-gui/src/panels/geometry.rs`, `wezterm-gui/src/termwindow/render/panels.rs`
- Modify: `wezterm-gui/src/termwindow/render/mod.rs` (`mod panels;`), `wezterm-gui/src/termwindow/render/pane.rs` (call after the pane background, before the lines), `wezterm-gui/src/utilsprites.rs` (a `dot` sprite)

**Interfaces:**
- Consumes: `PanelLayout`, `Zone`, the look constants, `pt_to_px`.
- Produces: `#[derive(Clone, Copy, Debug, PartialEq)] pub struct RectF { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }`; `pub struct Grid { pub left: f32, pub top: f32, pub cell_w: f32, pub cell_h: f32, pub dpi: usize }`; `pub struct PanelRects { pub kind: PanelKind, pub fill: RectF, pub outline: RectF, pub plate: RectF }`; `pub fn panel_rects(layout: &PanelLayout, grid: &Grid, pane_top: f32) -> Vec<PanelRects>`; `pub fn dot_positions(area: RectF, grid: &Grid, panels: &[PanelRects], text_rows: &[usize]) -> Vec<(f32, f32)>`; `TermWindow::paint_panels(&self, pos: &PositionedPane, layout: &PanelLayout, layers: &mut TripleLayerQuadAllocator, background_rect: RectF) -> anyhow::Result<()>`; `UtilSprites::dot: Sprite`.

Geometry: `fill` covers the zone's cells padded by `PAD_X_PT` and `PAD_Y_PT`; for the prompt box it runs from the vertical center of its first rule row to the center of its last; an `open_top` zone's fill starts at `pane_top`. `outline` is `fill` grown by `OUTLINE_PT` on each side (not upward when `open_top`). `plate` is `outline` moved by `PLATE_DX_PT`, `PLATE_DY_PT`. A dot lies on the `DOT_GRID_PT` grid over `area`, and is dropped when its disc touches any `outline` or `plate`, or any row in `text_rows`.

- [ ] **Step 1: Write the failing tests** in `geometry.rs` with `grid = Grid { left: 10., top: 46., cell_w: 8.4, cell_h: 18.5, dpi: 72 }`:

```rust
#[test] fn turns_one_blank_row_apart_do_not_touch() {
    let l = classify(&screen("one-line")).unwrap();
    let r = panel_rects(&l, &grid, 46.);
    for w in r.windows(2) {
        let lower_edge = (w[0].plate.y + w[0].plate.h).max(w[0].outline.y + w[0].outline.h);
        assert!(lower_edge < w[1].outline.y, "{:?} {:?}", w[0].kind, w[1].kind);
    }
}
#[test] fn bens_panel_is_anchored_right() {
    let l = classify(&screen("one-line")).unwrap();
    let ben = &panel_rects(&l, &grid, 46.)[0];
    assert!((ben.fill.x + ben.fill.w - (10. + 120. * 8.4 + 4.)).abs() < 0.01);
}
#[test] fn open_top_reaches_the_pane_top() {
    let l = classify(&screen("cutoff")).unwrap();
    assert_eq!(panel_rects(&l, &grid, 46.)[0].fill.y, 46.);
}
#[test] fn no_dot_under_a_panel_or_text() {
    let l = classify(&screen("one-line")).unwrap();
    let r = panel_rects(&l, &grid, 46.);
    let area = RectF { x: 0., y: 46., w: 1030., h: 760. };
    let dots = dot_positions(area, &grid, &r, &l.text_rows());
    assert!(!dots.is_empty());
    for (x, y) in dots {
        for p in &r { assert!(!inside(p.outline, x, y, 1.5) && !inside(p.plate, x, y, 1.5)); }
        for row in l.text_rows() { let t = 46. + row as f32 * 18.5; assert!(y + 1.5 <= t || y - 1.5 >= t + 18.5); }
    }
}
```

- [ ] **Step 2: Run** `cargo test -p wezterm-gui panels::geometry`; expected: compile failure.
- [ ] **Step 3: Implement** `panel_rects` and `dot_positions`.
- [ ] **Step 4: Run** `cargo test -p wezterm-gui panels::`; expected: all pass.
- [ ] **Step 5: Implement the dot sprite** in `UtilSprites::new`: an antialiased white disc of radius `pt_to_px(DOT_RADIUS_PT, dpi)`, drawn as `white_space` and `filled_box` are; add a `dpi` parameter at its call sites if it has none.
- [ ] **Step 6: Implement `paint_panels`** in layer 0, in order for each zone: plate (`PLATE`), outline (`INK`), fill (`BEN_FILL` or `CLAUDE_FILL`); then each dot as a quad with the `dot` texture in the pane background mixed `DOT_TINT` toward white at `DOT_ALPHA`. Call it from `paint_pane` right after the pane background (and bell) rectangles, only when the pane has a layout. Respect `inactive_pane_hsb` as the background quad does.
- [ ] **Step 7: Run** `cargo test -p wezterm-gui` and `cargo check -p wezterm-gui`; expected: pass.
- [ ] **Step 8: Commit** "Pop panels: paint panels, plates and the dot screen".

### Task 6: Clicks and selection on Ben's shifted rows

**Files:**
- Modify: `wezterm-gui/src/termwindow/mouseevent.rs` (`mouse_event_terminal`, after the column is made pane relative, about line 859)

**Interfaces:**
- Consumes: `TermWindow::panel_layouts`, `PanelLayout::model_column` (Task 2).

- [ ] **Step 1: Implement:** when the pane has a layout and `row` is within the viewport, replace `column` with `layout.model_column(row as usize, column)` before the event is used for selection, hyperlinks or mouse reporting. The pane's viewport row is the layout's row index (Claude Code runs in the alternate screen, which has no scrollback).
- [ ] **Step 2: Verify** with `cargo check -p wezterm-gui`; behavior is checked on the Mac in Task 8 (the mapping itself is tested in Task 2).
- [ ] **Step 3: Commit** "Pop panels: clicks on Ben's shifted rows land on their cells".

### Task 7: A pink plate behind each tab

**Files:**
- Modify: `wezterm-gui/src/termwindow/render/fancy_tab_bar.rs` (`paint_fancy_tab_bar`, about line 540, and where tab elements are built)

**Interfaces:**
- Consumes: `PLATE`, `TAB_PLATE_DX_PT`, `TAB_PLATE_DY_PT`, `pt_to_px`, `loupe_panels`.

- [ ] **Step 1: Implement:** when `config.loupe_panels` is on, give each tab element a `zindex` one above the bar so it draws in a later layer, and after `render_element` draw for each `UIItemType::Tab` item a `PLATE` rectangle of the tab's size, moved `TAB_PLATE_DX_PT` right and `TAB_PLATE_DY_PT` up, in the bar's own layer above its background. The tab colors, status dots and `HUD_BG` are untouched.
- [ ] **Step 2: Verify** with `cargo check -p wezterm-gui`; the look is checked in Task 8.
- [ ] **Step 3: Commit** "Pop panels: a pink plate behind each tab".

### Task 8: Turn it on, install and check against version D

**Files:**
- Modify: `~/Projects/personal/deploy/mac/wezterm/wezterm.lua` (`paint`, about line 236; the config block with `window_padding`)

- [ ] **Step 1: Mark Claude panes.** In `paint`, with the OSC 10 and 11 injection for a session pane also inject `'\x1b]1337;SetUserVar=LOUPE_PANELS=MQ==\x07'` (`MQ==` is base64 for `1`), and with the reset inject `'\x1b]1337;SetUserVar=LOUPE_PANELS=\x07'`.
- [ ] **Step 2: Switch it on:** `config.loupe_panels = true`; set `window_padding.right` to 14 (the plate and outline need 11.5 pt to the right of the text).
- [ ] **Step 3: Commit and push `personal`** with a message naming the change (a push there deploys; the Lua is read on the Mac only after `--install`).
- [ ] **Step 4: Push `loupe`** (`dance`), then on the Mac, in a window of its pi-gate tmux, `cd ~/Projects/loupe && git pull && ./loupe-build.sh`. Expected: build, sign, install, Loupe reopens.
- [ ] **Step 5: Visual check** in a real Mac session and an iMac tab, against version D (https://claude.ai/artifact/M5QyGPJWDNeS3PtHsiZsLh): panels, plates, dots only between panels, right-aligned yellow panel, prompt box panel, tab plates, unchanged tab colors and dots; a permission dialog opening without flicker; a click and a drag selection on Ben's text; a copy that includes `❯`; `config.loupe_panels = false` restoring today's look on reload. Screenshot each and send them to Ben.
- [ ] **Step 6: Record** in the vault (main line only): close "Approve the pop panels design", add the result under the 2026-12-02 pop panels section of `Loupe/Technical Notes.md`, and the daily note.
