# loupe-hud

LoupeHUD and Loupe Launcher as Rust programs. They are written to replace the Swift helpers in `helpers/LoupeHUD` and `helpers/LoupeLauncher`, whose source is the specification. `loupe-build.sh` installs both in Loupe.app, LoupeHUD since 2026-12-29 and Loupe Launcher since 2026-12-30 (`LOUPE_HUD=swift` and `LOUPE_LAUNCHER=swift` put the Swift ones back). They call AppKit directly through the objc2 crates, are cross-compiled on the iMac for `aarch64-apple-darwin`, and run as their own processes beside Loupe.

| Binary | Replaces | What it is |
|---|---|---|
| `loupe-hud` | LoupeHUD | The gem in the menu bar and its menu, the main panel (Projects, Sessions, Today and Ask), note windows, the inline editor, the ask box, the hotkeys, the screen cover, the menu bar hiding, and the services behind them |
| `loupe-launcher` | Loupe Launcher | The application launcher (Command-Space) and the window snapping |

Left out on purpose: the Agents tab, which the Swift app no longer shows, and the MCP and Slack code. The remaining differences from Swift are named in the comments where they are made: AppKit does not draw everything as SwiftUI does.

## Run

    loupe-hud [--show] [--style hud|note] [LIGHTS_FILE]

With no flag the program does what the Swift app does: it puts the gem in the menu bar and waits for a click on it or the hotkey. Started by Loupe with `LOUPE_PID` set, it quits when Loupe does.

This is the real app, not a preview. At launch it sweeps stale sessions with `claude rm`, makes today's note if it is missing, titles past sessions and keeps the Remote Control server in step, as the Swift app does. Quit the Swift LoupeHUD before starting it, since both would claim the same hotkeys and write the same files.

| Flag | What it does |
|---|---|
| `--show` | Also opens the panel once at launch |
| `--render FOLDER` | Draws the views into PNG files in FOLDER and exits; see below |
| `--selftest` | Builds each window, view and menu without showing one, says what was built, and exits |
| `--selftest-platform` | Tries each macOS service that needs no window, setting or prompt, and exits |
| `--style note` | Shows only the lights list, in a floating panel that does not take focus |
| `--process-report` | Prints the Claude processes on this machine and exits, as the Swift app does |
| `--remote-control on\|off\|status` | Switches or reports the Remote Control server and exits, as the Swift app does |

`LIGHTS_FILE` is the lights file the list reads; the default is `~/Library/Caches/Loupe/wezterm-lights.json`.

## Look at it without opening it

    loupe-hud --render ~/Desktop/hud

This writes 18 files, each of these views in light and in dark (`projects-light.png`, `projects-dark.png`), at two pixels a point, and prints the path of each:

- `projects`, `sessions`, `today`, `ask`: the main panel on that tab, 490 by 923 points.
- `note-window`: the latest daily note.
- `inline-editor`: the opening lines of that note.
- `ask-box`: the last exchange with the Ask session, or a made-up one when there is none.
- `usage-popover`, `info-popover`: the two popovers of the header.

The pictures hold real project names, sessions and notes, so treat them as private.

The views are filled from the real vault, sessions, ask log and usage cache. The run shows no window and no menu bar item, registers no hotkey, changes no setting, writes only in FOLDER, and stops, starts and titles nothing. The two gates (this Mac's and the iMac's) are asked only for their `live` and `procs` reports. It does not ask claude.ai, the Keychain, `launchctl` or `claude` anything.

It waits up to 17 seconds for the data, draws what has loaded and names on stderr what has not. The exit code is 0 when every file was written, 1 when one was not, 2 for a wrong command line, and 3 when the run was still going after 29 seconds.

A picture differs from the screen in these ways:

- The translucent backgrounds of the ask box and the popovers are plain, and the popovers have no arrow.
- Project names stand still.
- A formula in a note is shown as its fallback.
- The Remote Control row says only whether the server is installed.

## The Launcher

    loupe-launcher [--selftest | --timings | --render FOLDER]

With no flag it is the real launcher: it binds Command-Space, and the snapping chords when Magnet is not running. **It ignores an argument it does not know, as the Swift one does, and starts for real**, so a mistyped flag beside the installed launcher leaves two of them answering the same keys.

| Flag | What it does |
|---|---|
| `--render FOLDER` | Draws the panel into PNG files in FOLDER and exits |
| `--timings` | Times the index, the match, the rows, a keystroke and `show()`, prints a line for each, and exits |
| `--selftest` | Uses the panel as a person does (types, composes an accent, moves, opens, clicks, leaves), reads each system source once, then starts the whole program as Loupe does, sends itself the hot key and quits when a stand-in for Loupe exits. It says what came of each step. The exit code is the number of failures |

None of the three shows a window, binds a hotkey, moves a window, opens an app or writes the record of uses.

`--render` draws 13 views, each in light and in dark, at two pixels a point: the empty panel, one, two and eight rows, another row selected, no result, long names and a long query. FOLDER holds them as the views draw themselves; `composited/` holds the same ones as Core Animation puts the layers together, nearer the screen. `index.tsv` lists the apps in order with their recency. The pictures and the list hold the real apps and their use, so treat them as private. The blur behind the panel is a plain color, there is no shadow, and the insertion point is caught at some moment of its blink. The names, queries and measurements are in `src/launcher/look.rs`; the same were made of the Swift launcher on 2026-12-29.

## Build and test, on the iMac

    source ~/.cargo/env
    CARGO_TARGET_DIR=/data/loupe-try/target-parity cargo test -p loupe-hud

This runs everything that needs no Mac. The macOS code compiles only with the cross environment:

    source /data/loupe-probe/env.sh
    cargo check --bins --tests --target aarch64-apple-darwin -p loupe-hud
    cargo build --release --target aarch64-apple-darwin -p loupe-hud

`bundle/make-bundles.sh <binaries folder> <output folder>` puts the two binaries into `LoupeHUD.app` and `Loupe Launcher.app`, laid out as Xcode lays out the Swift ones. It runs on Linux and does not sign them.

## Where things are

- `src/<area>/` (`account`, `askbox`, `cover`, `header`, `launcher`, `markdown`, `procs`, `projects`, `sessions`, `shell`, `system`, `terminal`, `today`, `vault`): what the program decides, as plain Rust tested on Linux. Each file names the Swift it ports.
- `src/platform/`: the macOS side of the services (defaults, key monitors, timers, workspace, file watching).
- `src/ui/`: the views and windows. `src/launcher/appkit/` holds the Launcher's.
- `src/render.rs` and `src/ui/render.rs`: `--render`.
