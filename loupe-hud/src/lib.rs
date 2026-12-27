//! The loupe-hud crate's library: every module the two programs share.
//!
//! The crate builds two programs from it, which share code and never
//! running state:
//! - `loupe-hud` (src/main.rs): LoupeHUD, the panel and its services.
//! - `loupe-launcher` (src/bin/loupe-launcher.rs): Loupe Launcher, the
//!   Command-Space launcher and Magnet's window snapping, a separate process
//!   Loupe supervises so that either can crash alone. It runs only the
//!   [`launcher`] module (its AppKit shell is `launcher::appkit`) and the
//!   stateless helpers it names: `procs::parent_watch`,
//!   `procs::permission_report` and, on macOS, the `platform` files
//!   `accessibility`, `carbon`, `defaults`, `launcher`, `logger`,
//!   `main_thread` and `workspace`.

/// The change callback the services share, in place of SwiftUI's
/// observation (slice D1).
pub mod observe;

/// The date strings that follow the user's locale, through Foundation when
/// installed (slice D1).
pub mod dates;

pub mod lights;
// The process model (slice S1), ported and tested ahead of the panel that
// will use it.
#[allow(dead_code)]
pub mod procs;
// Claude Code sessions (slice S2), ported and tested ahead of the panel.
#[allow(dead_code)]
pub mod sessions;
// The vault: access, notes, projects, tasks and filing (slice S3), ported
// and tested ahead of the panel.
#[allow(dead_code)]
pub mod vault;
// The terminal: the live session list, WezTerm, the iMac launcher and the
// session opening (slice S4), ported and tested ahead of the panel.
#[allow(dead_code)]
pub mod terminal;
// The session box, the dictation light and the edit requests (slice S5),
// ported and tested ahead of the panel.
#[allow(dead_code)]
pub mod askbox;
// Secrets, claude.ai and usage (slice S6), ported and tested ahead of the
// panel.
#[allow(dead_code)]
pub mod account;
// System services: Remote Control, menu bar hiding, screen cover, hotkeys and
// the panel rules (slice S7), ported and tested ahead of the panel; only the
// `--remote-control on|off|status` command is wired in.
#[allow(dead_code)]
pub mod system;
// Loupe Launcher (slices S8 and L1): the `loupe-launcher` program. It uses
// no other module's state, so it can crash alone.
#[allow(dead_code)]
pub mod launcher;
// The app shell (slice V1): panel, ask box, tooltip, menu and status item
// rules as plain tested functions; `ui/shell.rs` builds their windows.
#[allow(dead_code)]
pub mod shell;

// Slice V3: the header, the Sessions tab, the launch path and usage.
#[allow(dead_code)]
pub mod header;
// Markdown rendering and its parsers (slice V2): the block, list, table,
// image, wikilink and LaTeX parsers, the KaTeX page and the dancing text's
// numbers as plain tested functions; `ui/markdown.rs` builds their views.
#[allow(dead_code)]
pub mod markdown;
// Slice V4: the Projects tab's model, filing inputs and clicks as plain
// tested functions; `ui/projects.rs` builds its views.
#[allow(dead_code)]
pub mod projects;
// Slice V5: the Today tab, the note windows, the inline editor and the Ask
// tab as plain tested values; `ui/today.rs`, `ui/note.rs`, `ui/editor.rs`
// and `ui/ask.rs` build their views.
#[allow(dead_code)]
pub mod today;
// Slice V6: the screen cover's view and windows as plain tested values;
// `ui/cover.rs` builds the view and runs the real cover system.
#[allow(dead_code)]
pub mod cover;
// The asset catalog's images, as the plain files bundle/make-bundles.sh puts
// in LoupeHUD.app's Resources, loaded from the main bundle.
#[allow(dead_code)]
pub mod assets;
// `loupe-hud --render`: what is drawn and the guards that keep it read
// only, as plain tested values; `ui/render.rs` draws.
#[allow(dead_code)]
pub mod render;
// The services' log lines, to the unified log.
pub mod log;
// The real macOS side of the service traits the slices above left to the
// system (`platform/mod.rs` maps each file to the Swift it replaces).
#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub mod platform;
// The HUD's AppKit views.
#[cfg(target_os = "macos")]
pub mod ui;
