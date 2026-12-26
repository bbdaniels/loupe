//! The HUD panel's window (HUDPanelController.swift) and its header strip
//! (StripHosting.swift): every setting `createPanel` makes, as values the
//! AppKit side applies and the self test prints back.

use crate::system::panel::{right_third, PanelAction, Rect};

/// `NSWindow.StyleMask` bits, by raw value.
pub mod style {
    pub const BORDERLESS: u64 = 0;
    pub const TITLED: u64 = 1 << 0;
    pub const CLOSABLE: u64 = 1 << 1;
    pub const RESIZABLE: u64 = 1 << 3;
    pub const NONACTIVATING_PANEL: u64 = 1 << 7;
    pub const HUD_WINDOW: u64 = 1 << 13;
    pub const FULL_SIZE_CONTENT_VIEW: u64 = 1 << 15;
}

/// `NSWindow.CollectionBehavior` bits, by raw value.
pub mod behavior {
    pub const CAN_JOIN_ALL_SPACES: u64 = 1 << 0;
    pub const MOVE_TO_ACTIVE_SPACE: u64 = 1 << 1;
    pub const TRANSIENT: u64 = 1 << 3;
    pub const FULL_SCREEN_AUXILIARY: u64 = 1 << 8;
}

/// `NSWindow.Level` raw values.
pub mod level {
    pub const NORMAL: isize = 0;
    pub const FLOATING: isize = 3;
    pub const STATUS_BAR: isize = 25;
}

/// What a window is made with and set to.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    pub content_size: (f64, f64),
    pub style_mask: u64,
    /// `defer:` of the initializer.
    pub defer: bool,
    pub level: isize,
    pub floating_panel: bool,
    pub hides_on_deactivate: bool,
    pub tool_tips_when_inactive: bool,
    pub released_when_closed: bool,
    pub collection_behavior: u64,
    pub opaque: bool,
    pub has_shadow: bool,
    pub titlebar_transparent: bool,
    pub title_hidden: bool,
    /// Close, minimize and zoom hidden (kept in the mask, so `.closable`
    /// keeps Cmd-W and `.titled` the drag strip).
    pub window_buttons_hidden: bool,
    pub movable_by_background: bool,
    pub min_size: Option<(f64, f64)>,
}

/// `HUDPanelController.createPanel`.
pub fn hud_panel() -> WindowSpec {
    WindowSpec {
        content_size: (420.0, 600.0),
        // No .hudWindow: HUD-style panels suppress every tooltip.
        style_mask: style::TITLED | style::CLOSABLE | style::RESIZABLE | style::FULL_SIZE_CONTENT_VIEW,
        defer: false,
        level: level::NORMAL,
        floating_panel: false,
        hides_on_deactivate: false,
        tool_tips_when_inactive: true,
        released_when_closed: false,
        collection_behavior: behavior::MOVE_TO_ACTIVE_SPACE | behavior::FULL_SCREEN_AUXILIARY,
        opaque: true,
        // Not set in Swift; a titled NSPanel has a shadow by default.
        has_shadow: true,
        titlebar_transparent: true,
        title_hidden: true,
        window_buttons_hidden: true,
        movable_by_background: false,
        min_size: Some((380.0, 420.0)),
    }
}

/// `NSColor.hudBackground`: #282524 in a dark appearance, white in light, as
/// sRGB components.
pub const HUD_BACKGROUND_DARK: (u8, u8, u8) = (0x28, 0x25, 0x24);
pub const HUD_BACKGROUND_LIGHT: (u8, u8, u8) = (0xff, 0xff, 0xff);

/// Where the panel opens on every launch: the right third of the main
/// screen's visible frame, else the first screen's; no frame autosave. None
/// without a screen, when Swift leaves the 420 by 600 frame where AppKit put
/// it.
pub fn launch_frame(main_visible: Option<Rect>, first_visible: Option<Rect>) -> Option<Rect> {
    let min_width = hud_panel().min_size.map_or(0.0, |s| s.0);
    main_visible.or(first_visible).map(|f| right_third(f, min_width))
}

/// The os.Logger line of each toggle, category Panel.
pub fn toggle_log_line(visible: bool, on_space: bool, uncovered: bool, key: bool, action: PanelAction) -> String {
    format!(
        "panel toggle: visible {visible}, on this desktop {on_space}, uncovered {uncovered}, key {key}: {}",
        if action == PanelAction::Hide { "hide" } else { "show" }
    )
}

pub const PANEL_LOG_CATEGORY: &str = "Panel";

/// The header row in the title-bar strip (HUDContentView's header, sized as
/// StripHostingTests builds it): 29 points, 2 above and below 25-point
/// controls, 14 at each side.
pub mod header {
    pub const HEIGHT: f64 = 29.0;
    pub const VERTICAL_PADDING: f64 = 2.0;
    pub const HORIZONTAL_PADDING: f64 = 14.0;
    pub const CONTROL_SIZE: f64 = 25.0;
}

/// The frame of the header's rightmost control in a content view `width` by
/// `height` (AppKit coordinates, origin at the bottom left).
pub fn header_control_frame(width: f64, height: f64) -> Rect {
    Rect::new(
        width - header::HORIZONTAL_PADDING - header::CONTROL_SIZE,
        height - header::VERTICAL_PADDING - header::CONTROL_SIZE,
        header::CONTROL_SIZE,
        header::CONTROL_SIZE,
    )
}

/// `HUDPanelController`'s panel, made lazily: the launch makes only the
/// controller (`panelController = HUDPanelController(appState:)`), and
/// `show()` makes the window the first time it is needed (`if panel == nil
/// { createPanel() }`). A toggle before then reads a panel that is not
/// visible, so it shows, and that show makes it. Returns the panel to act on.
pub fn panel_to_show<P: Clone>(slot: &mut Option<P>, create: impl FnOnce() -> P) -> P {
    slot.get_or_insert_with(create).clone()
}

/// StripHostingTests' click point in a frame view `width` by `height`: the
/// middle of the info button.
pub fn strip_probe_point(width: f64, height: f64) -> (f64, f64) {
    (width - 26.5, height - 15.0)
}

/// What the frame view's hit test at the probe point returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripHit {
    Nothing,
    /// The content view itself: the click fell through the control.
    ContentView,
    /// The header's control, the one the click was aimed at.
    Control,
    /// Some other view (the title bar's own view, say), which takes the
    /// click away from the header.
    Other,
}

/// StripHostingTests' assertions, given what the window reports: the title
/// bar strip is taller than the 29-point header (so the header lies inside
/// it), and the click reached the header's control. Swift asserts only that
/// the hit is not the content view, its NSHostingView, since SwiftUI's
/// button is no NSView of its own; here the header's control is a real
/// view, so the check names it: a click that lands on the title bar's own
/// view, or anywhere but the control, fails.
pub fn strip_holds(frame_height: f64, content_layout_height: f64, hit: StripHit) -> bool {
    frame_height - content_layout_height > header::HEIGHT && hit == StripHit::Control
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hud_panel_keeps_the_swift_settings() {
        let p = hud_panel();
        assert_eq!(p.style_mask, 0x800b);
        assert_eq!(p.collection_behavior, 0x102);
        assert_eq!(p.level, 0);
        assert!(!p.floating_panel && !p.hides_on_deactivate && !p.released_when_closed);
        assert!(p.tool_tips_when_inactive && p.opaque && !p.movable_by_background);
        assert_eq!(p.min_size, Some((380.0, 420.0)));
        assert_eq!(p.content_size, (420.0, 600.0));
    }

    #[test]
    fn the_panel_opens_in_the_right_third_of_the_main_screen_else_the_first() {
        let main = Rect::new(0.0, 0.0, 1512.0, 944.0);
        let first = Rect::new(0.0, 0.0, 900.0, 600.0);
        assert_eq!(launch_frame(Some(main), Some(first)), Some(right_third(main, 380.0)));
        assert_eq!(launch_frame(None, Some(first)), Some(right_third(first, 380.0)));
        assert_eq!(launch_frame(None, None), None);
        // A narrow screen: never narrower than the minimum width.
        assert_eq!(launch_frame(Some(first), None).unwrap().width, 380.0);
    }

    /// The finding this answers: the panel had been built at launch. It is
    /// made at the first toggle, once, and later toggles reuse it.
    #[test]
    fn the_panel_is_made_at_the_first_toggle_and_only_once() {
        let mut made = 0;
        let mut slot: Option<u32> = None;
        assert_eq!(slot, None, "the launch makes no window");
        let first = panel_to_show(&mut slot, || {
            made += 1;
            7
        });
        let again = panel_to_show(&mut slot, || {
            made += 1;
            8
        });
        assert_eq!((first, again, made), (7, 7, 1));
        // With no panel yet a toggle reads not visible, which shows.
        assert_eq!(crate::system::panel::toggle_action(false, false, false), crate::system::panel::PanelAction::Show);
    }

    #[test]
    fn each_toggle_is_logged_with_what_it_read() {
        assert_eq!(
            toggle_log_line(true, false, false, false, PanelAction::Show),
            "panel toggle: visible true, on this desktop false, uncovered false, key false: show"
        );
        assert_eq!(
            toggle_log_line(true, true, true, true, PanelAction::Hide),
            "panel toggle: visible true, on this desktop true, uncovered true, key true: hide"
        );
    }

    // StripHostingTests.testAHeaderButtonInsideTheTitleBarStripGetsTheClick,
    // the geometry and its assertions: in the 380 by 452 window the test
    // makes, the click point lies inside the header's button. The hit test
    // itself needs a real AppKit window, which `cargo test` on Linux cannot
    // make; `--selftest` runs it on macOS (`ui::shell::strip_check`).
    #[test]
    fn the_strip_click_point_lies_on_the_header_button() {
        let (w, h) = (380.0, 452.0);
        let b = header_control_frame(w, h);
        let (x, y) = strip_probe_point(w, h);
        assert!(x >= b.x && x <= b.max_x() && y >= b.y && y <= b.y + b.height);
        assert_eq!(header::VERTICAL_PADDING * 2.0 + header::CONTROL_SIZE, header::HEIGHT);
        // A 32-point title bar holds the 29-point header; a 28-point one does not.
        assert!(strip_holds(452.0, 420.0, StripHit::Control));
        assert!(!strip_holds(448.0, 420.0, StripHit::Control));
        // Anything but the control loses the click.
        for hit in [StripHit::ContentView, StripHit::Other, StripHit::Nothing] {
            assert!(!strip_holds(452.0, 420.0, hit), "{hit:?}");
        }
    }
}
