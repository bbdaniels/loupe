# loupe-hud probe

A feasibility probe, built on the iMac on 2026-12-25: can LoupeHUD be rebuilt as a separate Rust program, cross-compiled here for `aarch64-apple-darwin`, keeping its own process and its own panel? The probe calls AppKit directly through the objc2 crates (`objc2 0.6.5`, `objc2-foundation 0.3.2`, `objc2-app-kit 0.3.2`, `block2 0.6.2`).

## Build (on the iMac)

    source ~/.cargo/env && source /data/loupe-probe/env.sh
    cd ~/Projects/loupe/loupe-hud
    cargo test                                            # the lights parser, on Linux
    cargo build --release --target aarch64-apple-darwin   # the macOS binary

The binary is `target/aarch64-apple-darwin/release/loupe-hud`. It was copied to the MacBook at `~/Library/Caches/loupe-try/hud-probe/loupe-hud`.

## See it (on the MacBook, from a Loupe tab)

    ~/Library/Caches/loupe-try/hud-probe/loupe-hud --style note

A diamond appears in the menu bar and a floating panel lists the sessions in `~/Library/Caches/Loupe/wezterm-lights.json`, each with its light. A click on a row prints the row to the tab. The diamond hides and shows the panel. Ctrl-C ends it. `--style hud` (the default) uses the main HUD panel's settings instead, which take focus as the Swift HUD's do.

`--selftest [FILE]` builds both panels and the list, orders no window front, prints each panel's level, style mask, collection behavior and row count, and exits (a guard ends it at five seconds).

## The two panel styles

The brief assumed the main HUD panel is a non-activating panel. It is not: `HUDPanelController.createPanel` makes an `NSPanel` with style mask `titled|closable|resizable|fullSizeContentView`, level normal, `isFloatingPanel = false`, collection behavior `moveToActiveSpace|fullScreenAuxiliary`, and `show()` calls `makeKeyAndOrderFront` and `NSApp.activate`. The HUD's non-activating floating panels are elsewhere: `FloatingNoteWindowManager` (note windows) and `AskBoxWatch` (the ask box). The probe builds both:

| Style | Swift source | Level | Style mask | Collection behavior |
|---|---|---|---|---|
| `hud` | HUDPanelController | 0 (normal) | 0x800b titled, closable, resizable, fullSizeContentView | 0x102 moveToActiveSpace, fullScreenAuxiliary |
| `note` | FloatingNoteWindowManager | 3 (floating) | 0xa09b as above plus nonactivatingPanel, hudWindow | 0x101 canJoinAllSpaces, fullScreenAuxiliary |

The `note` mask reads 0xa09b, not the 0xa08b the six flags add up to: AppKit itself adds `utilityWindow` (0x10) to a `hudWindow` panel.

## What it proves

- The lights file (`WezTerm.lightsJSON` in helpers/LoupeHUD/Services/WezTermService.swift) parses into plain Rust types with no macOS dependency (`src/lights.rs`, 9 tests on Linux). The 90 second stale rule is wezterm-gui's (`LIGHTS_STALE_AFTER_SECS`). On the MacBook it parsed Ben's live file (3 rows, not stale).
- objc2 cross-compiles here with the existing kit and runs on the MacBook (macOS 27.3) from an ssh login: the app sets the accessory policy, creates both `NSPanel`s with the Swift settings read back exactly, builds the rows (`NSStackView` of borderless `NSButton`s with attributed titles), and defines its own Objective-C class (`define_class!`) as target for rows, the status item and an `NSTimer`. The HUD's dynamic background color (`colorWithName:dynamicProvider:`, a block) builds too.

## What it does not prove

- Nothing was drawn or clicked on the MacBook: the selftest shows no window and makes no status item, which would appear in Ben's menu bar. Drawing, the status item, the click printing a row, the panel keeping the front app's focus and the live refresh are written but untried until Ben runs the command above.
- Refresh is a one second poll of the file's modification time (the writer replaces the file by a rename), not a file system event watch.
- No scrolling, no hotkey, no Accessibility, no SwiftUI-like views.

## Numbers

- Binary: 517,456 bytes (release, stripped, thin LTO).
- Dependencies: 18 crates built for macOS (5 of them build-time only: proc-macro2, quote, syn, unicode-ident, serde_derive); 11 on the Linux host.
- Cold build: 11.3 seconds wall for `cargo build --release --target aarch64-apple-darwin` from an empty target folder, crates already downloaded, on the iMac's 4 cores.
- Selftest on the MacBook: 0.83 seconds wall with the fixture, exit 0.
