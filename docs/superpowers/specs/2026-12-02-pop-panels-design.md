# Pop panels for Claude sessions: design

Date: 2026-12-02. Status: draft for Ben's approval.

## Intent

Ben finds the look of a Claude session in Loupe outdated ("i'm feeling its a little outdated"). Over five rounds of mockups he chose a pop art look: each turn of the conversation printed as a panel, with his own turns told apart by color and by sitting on the right, without becoming chat bubbles. The chosen study is X1 with panel length D:

- X1: https://claude.ai/artifact/FL2nnbhk2U7rWa8TY27L6w (section Crossings)
- D: https://claude.ai/artifact/M5QyGPJWDNeS3PtHsiZsLh (version D, "Yours fit to text")

Success: a Claude session in a Mac tab of Loupe looks like version D on that page, with no change to what Claude Code prints and nothing lost in reading, selecting or copying text.

## The look

Sizes are in points at Loupe's font (Recursive Dance, 14 pt, line height 1.1, window padding 10 pt left and right, 8 pt top and bottom; `~/Projects/personal/deploy/mac/wezterm/wezterm.lua`). The builder may tune sizes within a point to fit the cell grid.

- **Pane.** Filled with the project color, as now (OSC 11 from LoupeHUD). Behind everything that is not a panel, a dot screen: dots of the project color mixed 62% toward white, at 35% opacity, 1.5 pt radius on an 8 pt grid. Dots never sit under text: they are drawn only outside panels.
- **Claude's turn.** A white panel (#ffffff) across the full text width, with a 2.5 pt black outline (#151515) and a hard pink plate (#ff3d8b) offset 5 pt right and 4 pt down. Text inside is dark ink (see Colors).
- **Ben's turn.** A yellow panel (#ffe135) with the same outline and plate. Its text is right-aligned. Its width is its longest line plus one cell of padding on each side, at most 75% of the text width, anchored to the right edge. A one-word reply becomes a small tag at the right. A message whose longest line is wider than that (Claude Code wraps Ben's text at nearly the full width, and Loupe does not rewrap it) gets a panel as wide as the line needs, up to the full text width. (Claude's call: rewrapping would change the rows Claude Code laid out.) Claude Code's `❯` marker at the start of the message is hidden in the panel; it is still in the cells, so a copy includes it.
- **The prompt box.** Claude Code's input area (between its two horizontal rules) is drawn as a white panel with the same outline and plate. The two `─` rule rows are not drawn as text; the outline sits on them. (Claude's call, matching the mockup.)
- **Dialogs and menus.** Anything Claude Code draws that is not a turn, the prompt box, the header or the status lines (a question dialog, the plan approval box, the `/resume` or `/model` picker, the slash-command menu, the full transcript view) is drawn plain on the project color, with no dots under its text, while the turn panels above it stay. The look never switches off and on as a dialog opens. (Claude's call.)
- **Below the prompt box** (Claude Code's status lines) and **above the first turn** (Claude Code's logo header): unchanged, on the project color without dots under text.
- **Tabs.** Unchanged in color, status dot and text (`format-tab-title`). Each tab gets a pink plate (#ff3d8b) offset 3 pt right and 2 pt up behind it. The tab bar background stays `HUD_BG`, matching LoupeHUD (Ben, 2026-11-08).

## Colors inside a panel

Claude Code chooses its colors for a dark background (its theme is `dark` in the shared `~/.claude/settings.json`). Inside a panel Loupe remaps colors at render time:

- The default foreground, white and the light greys (Claude Code's #ffffff, #999999, #888888 and the like) become ink: #151515 for default and white, #6b6b6b for greys.
- Claude Code's accent colors (its orange #d77757 and the like, diff green and red) are darkened just enough to reach a contrast of at least 4.5 to 1 on the panel's fill.
- Background colors Claude Code paints inside a panel (diff lines) are kept, lightened if needed so ink reads on them.

The builder writes the exact table; the rule is that every glyph inside a panel reads as dark ink or a darkened accent on a light fill.

## How Loupe finds the turns

Probed 2026-12-02 on the iMac with Claude Code 2.1.334, theme dark, by recording its raw output in a 120 by 40 pseudo terminal (two runs: a one-line message, and a two-line message with a tool call):

- Claude Code runs in the alternate screen (`ESC[?1049h`) with mouse reporting on (modes 1000, 1002, 1003, 1006). There is no terminal scrollback: Claude Code draws the whole screen and scrolls its own transcript.
- Every row of Ben's message has background rgb(55,55,55) (#373737) across the full row. The first row starts with `❯ `; following rows of the same message are indented two spaces.
- A blank row separates turns.
- Claude's turn runs from after Ben's message to the next one, and includes tool lines (`Listed 1 directory`), replies starting with `●`, and the closing line (`✻ Cogitated for 2s · done 1:16 PM`).
- The prompt box is a row of `─` (fg rgb(136,136,136)) across the full width, the input row starting with `❯`, and another row of `─`. Status lines follow.

Classification, per frame, over the visible rows of a pane that runs Claude Code:

1. A **Ben turn** is a maximal run of rows whose cells carry background #373737, or #464646, the color Claude Code's dark theme defines for a message under the pointer (`userMessageBackgroundHover`).
2. The **prompt box** is the last pair of full-width `─` rows and what lies between them. With no prompt box on screen (a dialog replaced it), turns run to the last Ben or Claude row before the dialog, and the dialog is drawn plain.
3. A **Claude turn** is every nonblank row between the end of a Ben turn (or the top of the transcript) and the next Ben turn or the prompt box, excluding the header. A Claude turn cut off at the top of the screen is drawn as a panel open at the top.
4. The **header** is everything above the first Ben turn when the screen starts with Claude Code's logo.
5. If no row matches rule 1 or rule 2 and the logo header is not on screen, nothing is classified and the pane renders exactly as today.

The blank row between turns is the gutter: the outline, plate and dots live there, so panels never cover text.

Ben's turn is drawn in his own colors, not the #373737 Claude Code paints: that background is replaced by the yellow fill.

Which panes get panels: every Claude session tab, both the Mac's own sessions (`claude attach`) and the iMac sessions reached through `ssh imac` and the pi-gate tmux, and no other pane. (Claude's call: one look everywhere.) `wezterm.lua` already knows these tabs (`session_of`, which also gives the project color); the renderer learns it from the Lua side (a user variable or a field Lua sets), not from the pane's foreground process, which is `ssh` for an iMac tab. The pi-gate tmux on the iMac has its status bar off, mouse on and `terminal-features` with `xterm*:RGB` (checked 2026-12-02), so Claude Code's colors pass through unchanged; the fixtures must include recordings made through ssh and tmux, and the mouse mapping is checked there too.

A switch in `wezterm.lua` (for example `config.loupe_panels = true`) turns the whole look on and off without a rebuild of Loupe.

## Approaches considered

1. **Read Claude Code's own marking** (chosen by Ben, 2026-12-02: "yep lets try"). Loupe classifies rows from the background Claude Code paints behind his messages. Needs nothing from Claude Code; the risk is a Claude Code update changing that styling, caught by the fixture tests below, and the fallback is today's look.
2. **Marks from a hook.** A Claude Code hook writes an invisible marker into the terminal when a message is sent. Rejected: the hook runs apart from Claude Code's drawing, so the marker can land on the wrong row, and Claude Code redraws the alternate screen freely.
3. **Match against the transcript file.** Loupe reads the session's saved transcript and matches messages to rows. Rejected: much more code for a result rule 1 already gives.

## Where it is built

All in the Loupe fork (this repository), branch `dance`:

- `wezterm-gui/src/termwindow/render/pane.rs` (`paint_pane`): the per-frame classification of the pane's visible rows, and the panels, plates and dot screen painted in the background layer before the text.
- `wezterm-gui/src/termwindow/render/screen_line.rs` (`render_screen_line`): the color remapping inside panels, and the display offset that right-aligns Ben's rows. The offset is display only: the cells keep their columns in the terminal model.
- `wezterm-gui/src/termwindow/render/fancy_tab_bar.rs`: the pink plate behind each tab.
- `config/`: the `loupe_panels` switch.
- `~/Projects/personal/deploy/mac/wezterm/wezterm.lua`: turn the switch on; widen the window padding if the panel outline and plate need more room than 10 pt.

## Mouse and selection

Claude Code takes the mouse, so a click is reported to it by cell. Because Ben's rows are drawn shifted to the right, a click or a selection on those rows must map from where the text is drawn back to its cell in the model, so clicking or selecting the text he sees acts on that text. Selection on Claude's rows is unchanged, since they are not moved.

## Goals, non-goals, anti-goals

Goals: the look above, in every Claude session tab, at no cost to reading, selecting or copying.

Non-goals: any change to Claude Code or its settings; panels for any other program; a light appearance of the panels; changes to LoupeHUD.

Anti-goals, any of which makes the work a failure even if it draws: Claude's turns narrowed (they stay full width; Ben ruled out chat bubbles); texture under text (Ben, 2026-12-02: "textures under text is too much, unless the text gets white backround"); the project-colored tabs, status dots, or the pane matching its tab changed (Ben, 2026-12-02: "we must maintain the color tabs, color indicators, and background match"); a translucent window (Ben, 2026-11-08); visible flicker or misplaced panels while Claude Code redraws or streams; a misclassified pane that is not Claude Code.

## Tests

- Fixture tests for the classifier: recorded Claude Code screens (the two probe recordings, plus recordings of a long session with a diff, a pasted multi-line message, a turn cut off at the top, and the logo header) fed through the terminal model, asserting the zones found. A Claude Code update that changes its styling fails these first.
- A test that a pane with no match renders as today.
- A visual check on the Mac, in a real session, against version D, signed and installed from a window of the Mac's pi-gate tmux as usual.

## Left to the builder

Hiding the `❯` and `─` glyphs is display only, like the right-align offset, and copying keeps them. Exact point sizes within a point; the color remap table under the rule above; how the renderer learns a pane is a Claude session; caching the classification per frame or per line sequence number; whether the dot screen is a shader or quads.
