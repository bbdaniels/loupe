//! The macOS side: an accessory app with a status item and one panel that
//! lists the lights file's sessions. AppKit called directly through objc2.
//!
//! Two panel settings, both read from the Swift HUD:
//! - `hud`: HUDPanelController.createPanel, the main HUD panel. It is NOT
//!   non-activating: level normal, not floating, and `show()` makes it key
//!   and activates the app.
//! - `note`: FloatingNoteWindowManager, the HUD's non-activating floating
//!   panel (`.nonactivatingPanel`, level floating, floating panel).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::SystemTime;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSColor, NSFloatingWindowLevel,
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSLayoutAttribute,
    NSPanel, NSSquareStatusItemLength, NSStackView, NSStatusBar,
    NSStatusItem, NSUserInterfaceLayoutOrientation, NSView, NSWindowButton,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSEdgeInsets, NSMutableAttributedString, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSTimer,
};

use crate::lights::{self, DotColor, TabLight};

mod ask;
mod cover;
mod dancing_text;
mod editor;
mod header;
mod hud_tip;
mod katex;
mod markdown;
mod note;
mod projects;
mod remote_server;
mod render;
mod shell;
mod today;

pub use render::run as render;

pub struct Ivars {
    path: PathBuf,
    rows: RefCell<Vec<TabLight>>,
    stack: RefCell<Option<Retained<NSStackView>>>,
    panel: RefCell<Option<Retained<NSPanel>>>,
    /// The file's modification time at the last read; None before the first.
    seen: Cell<Option<SystemTime>>,
    /// The file is older than `lights::STALE_AFTER_SECS`: the HUD that
    /// writes it is not running. The rows are still listed.
    stale: Cell<bool>,
    nonactivating: bool,
}

define_class!(
    // The target of every control and the timer: a row's click, the status
    // item's click and the file poll.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudProbeTarget"]
    #[ivars = Ivars]
    pub struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, sender: &NSButton) {
            let i = sender.tag();
            if let Some(row) = self.ivars().rows.borrow().get(i as usize) {
                // A stand-in for raising the row's tab.
                println!("clicked {}", row.identity());
            }
        }

        #[unsafe(method(statusClicked:))]
        fn status_clicked(&self, _sender: Option<&AnyObject>) {
            if let Some(panel) = self.ivars().panel.borrow().as_ref() {
                if panel.isVisible() {
                    panel.orderOut(None);
                } else {
                    self.show(panel);
                }
            }
        }

        #[unsafe(method(poll:))]
        fn poll(&self, _timer: Option<&NSTimer>) {
            self.reload_if_changed();
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, path: &Path, nonactivating: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            path: path.to_path_buf(),
            rows: RefCell::new(Vec::new()),
            stack: RefCell::new(None),
            panel: RefCell::new(None),
            seen: Cell::new(None),
            stale: Cell::new(false),
            nonactivating,
        });
        unsafe { msg_send![super(this), init] }
    }

    fn show(&self, panel: &NSPanel) {
        if self.ivars().nonactivating {
            // The front app keeps focus.
            panel.orderFrontRegardless();
        } else {
            // HUDPanelController.show(): key and front, the app activated.
            panel.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }
    }

    /// Read the file again when its modification time moved. The writer
    /// replaces it atomically (a rename), so the time of the path is read,
    /// not a watch on the old file.
    fn reload_if_changed(&self) {
        let iv = self.ivars();
        let mtime = std::fs::metadata(&iv.path).and_then(|m| m.modified()).ok();
        if iv.seen.get().is_some() && mtime == iv.seen.get() {
            return;
        }
        iv.seen.set(mtime.or(Some(SystemTime::UNIX_EPOCH)));
        let rows = match lights::read(&iv.path) {
            Ok(l) => {
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64);
                iv.stale.set(l.is_stale(now));
                if iv.stale.get() {
                    eprintln!("loupe-hud: {} is stale (written at {})", iv.path.display(), l.at);
                }
                l.tabs
            }
            Err(e) => {
                eprintln!("loupe-hud: {}: {e}", iv.path.display());
                Vec::new()
            }
        };
        *iv.rows.borrow_mut() = rows;
        self.rebuild_rows();
    }

    fn rebuild_rows(&self) {
        let mtm = self.mtm();
        let iv = self.ivars();
        let stack = iv.stack.borrow();
        let Some(stack) = stack.as_ref() else { return };
        for v in stack.arrangedSubviews().iter() {
            stack.removeArrangedSubview(&v);
            v.removeFromSuperview();
        }
        for (i, row) in iv.rows.borrow().iter().enumerate() {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(""),
                    Some(self),
                    Some(sel!(rowClicked:)),
                    mtm,
                )
            };
            button.setBordered(false);
            button.setTag(i as isize);
            button.setAttributedTitle(&row_title(row));
            stack.addArrangedSubview(&button);
        }
    }
}

fn dot_color(c: DotColor) -> Retained<NSColor> {
    match c {
        DotColor::Green => NSColor::systemGreenColor(),
        DotColor::Orange => NSColor::systemOrangeColor(),
        DotColor::Red => NSColor::systemRedColor(),
        DotColor::Gray => NSColor::systemGrayColor(),
    }
}

fn piece(text: &str, color: &NSColor, font: &NSFont) -> Retained<NSAttributedString> {
    let keys = unsafe { [NSForegroundColorAttributeName, NSFontAttributeName] };
    let values: [&AnyObject; 2] = [color.as_ref(), font.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &values);
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    }
}

/// "●  tab  folder": the dot in the light's color, the tab in the label
/// color, the folder in the secondary label color.
fn row_title(row: &TabLight) -> Retained<NSAttributedString> {
    let title = NSMutableAttributedString::new();
    let font = NSFont::systemFontOfSize(13.0);
    let small = NSFont::systemFontOfSize(11.0);
    title.appendAttributedString(&piece("●  ", &dot_color(row.light.color()), &font));
    let tab = if row.tab.is_empty() { format!("pane {}", row.pane) } else { row.tab.clone() };
    title.appendAttributedString(&piece(&tab, &NSColor::labelColor(), &font));
    title.appendAttributedString(&piece(
        &format!("  {}", row.cwd),
        &NSColor::secondaryLabelColor(),
        &small,
    ));
    Retained::into_super(title)
}

/// `NSImage(named:)` for one of the catalog's images (slice B1), made from
/// the plain PNG files make-bundles.sh puts in the bundle's Resources
/// (`crate::assets`): one bitmap representation per scale, each sized in
/// points (its pixels over its scale), the image at the lowest scale's
/// size, a template when the catalog marks it one. None when the bundle has
/// no file of it or none decodes (a binary run outside a bundle), and the
/// caller shows its fallback glyph.
pub(crate) fn bundle_image(asset: crate::assets::Asset) -> Option<Retained<objc2_app_kit::NSImage>> {
    let image = objc2_app_kit::NSImage::new();
    let mut size = None;
    for (path, scale) in crate::assets::files(asset) {
        let Some(rep) = objc2_app_kit::NSImageRep::imageRepWithContentsOfFile(&NSString::from_str(&path.to_string_lossy()))
        else {
            continue;
        };
        let points = NSSize::new(rep.pixelsWide() as f64 / scale as f64, rep.pixelsHigh() as f64 / scale as f64);
        rep.setSize(points);
        image.addRepresentation(&rep);
        size.get_or_insert(points);
    }
    image.setSize(size?);
    image.setTemplate(asset.template);
    Some(image)
}

/// `NSColor.hudBackground` (HUDPanelController.swift): #282524 in dark
/// appearance, white in light, resolved per appearance by AppKit.
fn hud_background() -> Retained<NSColor> {
    let dark = NSColor::colorWithSRGBRed_green_blue_alpha(
        0x28 as f64 / 255.0,
        0x25 as f64 / 255.0,
        0x24 as f64 / 255.0,
        1.0,
    );
    let light = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0);
    let provider = RcBlock::new(move |appearance: NonNull<NSAppearance>| -> NonNull<NSColor> {
        let appearance = unsafe { appearance.as_ref() };
        let names = unsafe { NSArray::from_slice(&[NSAppearanceNameDarkAqua, NSAppearanceNameAqua]) };
        let best = appearance.bestMatchFromAppearancesWithNames(&names);
        let is_dark = best.is_some_and(|b| unsafe { &*b == NSAppearanceNameDarkAqua });
        // The block keeps both colors alive, and the dynamic color keeps the
        // block; AppKit does not take ownership of what the block returns.
        NonNull::from(if is_dark { &*dark } else { &*light })
    });
    unsafe {
        NSColor::colorWithName_dynamicProvider(Some(&NSString::from_str("hudBackground")), &provider)
    }
}

/// The panel with the Swift HUD's settings; never ordered front here.
fn make_panel(mtm: MainThreadMarker, nonactivating: bool) -> Retained<NSPanel> {
    if !nonactivating {
        // HUDPanelController.createPanel, with its placement
        // (PanelPlacement.rightThird and its minimum width): the app shell's.
        return shell::hud_panel(mtm);
    }
    // FloatingNoteWindowManager.
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(500.0, 600.0)),
        NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::NonactivatingPanel
            | NSWindowStyleMask::HUDWindow
            | NSWindowStyleMask::FullSizeContentView,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setHidesOnDeactivate(false);
    panel.setTitlebarAppearsTransparent(true);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(b) = panel.standardWindowButton(kind) {
            b.setHidden(true);
        }
    }
    panel.setLevel(NSFloatingWindowLevel);
    panel.setFloatingPanel(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(
        &NSColor::windowBackgroundColor().colorWithAlphaComponent(0.95),
    ));
    panel.setMovableByWindowBackground(true);
    panel.setMinSize(NSSize::new(300.0, 200.0));
    panel.center();
    panel
}

fn make_stack(mtm: MainThreadMarker) -> Retained<NSStackView> {
    let stack = NSStackView::new(mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setSpacing(6.0);
    stack.setEdgeInsets(NSEdgeInsets { top: 36.0, left: 14.0, bottom: 14.0, right: 14.0 });
    stack
}

/// Build the panel and its list for `target`.
fn build(mtm: MainThreadMarker, target: &Target) -> Retained<NSPanel> {
    build_with(mtm, target, |list| list.retain())
}

/// Build the panel for `target`, its content `wrap` of the list (the HUD
/// panel's header and tabs, slice V3, around the list as a tab's body).
fn build_with(
    mtm: MainThreadMarker,
    target: &Target,
    wrap: impl FnOnce(&NSView) -> Retained<NSView>,
) -> Retained<NSPanel> {
    let panel = make_panel(mtm, target.ivars().nonactivating);
    let stack = make_stack(mtm);
    let content = wrap(&stack);
    if !std::ptr::eq(&*content, &**stack as &NSView) {
        // Under the header the list needs no room for the title bar.
        stack.setEdgeInsets(NSEdgeInsets { top: 8.0, left: 14.0, bottom: 14.0, right: 14.0 });
    }
    panel.setContentView(Some(&content));
    *target.ivars().stack.borrow_mut() = Some(stack);
    *target.ivars().panel.borrow_mut() = Some(panel.clone());
    target.reload_if_changed();
    panel
}

fn style_names(m: NSWindowStyleMask) -> String {
    let mut names = vec![];
    for (bit, name) in [
        (NSWindowStyleMask::Titled, "titled"),
        (NSWindowStyleMask::Closable, "closable"),
        (NSWindowStyleMask::Resizable, "resizable"),
        (NSWindowStyleMask::NonactivatingPanel, "nonactivatingPanel"),
        (NSWindowStyleMask::HUDWindow, "hudWindow"),
        (NSWindowStyleMask::FullSizeContentView, "fullSizeContentView"),
    ] {
        if m.contains(bit) {
            names.push(name);
        }
    }
    names.join("|")
}

fn behavior_names(b: NSWindowCollectionBehavior) -> String {
    let mut names = vec![];
    for (bit, name) in [
        (NSWindowCollectionBehavior::CanJoinAllSpaces, "canJoinAllSpaces"),
        (NSWindowCollectionBehavior::MoveToActiveSpace, "moveToActiveSpace"),
        (NSWindowCollectionBehavior::Transient, "transient"),
        (NSWindowCollectionBehavior::FullScreenAuxiliary, "fullScreenAuxiliary"),
    ] {
        if b.contains(bit) {
            names.push(name);
        }
    }
    names.join("|")
}

/// Build both panels from `path`, order no window front, print what was
/// built and exit. A guard ends the process after five seconds whatever
/// happens.
pub fn selftest(path: &Path) -> i32 {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        eprintln!("loupe-hud: selftest did not finish in 5 seconds");
        std::process::exit(3);
    });
    let started = std::time::Instant::now();
    let mtm = MainThreadMarker::new().expect("main thread");
    if !path.exists() {
        eprintln!("loupe-hud: no lights file at {}", path.display());
        return 1;
    }
    let app = NSApplication::sharedApplication(mtm);
    let ok = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    println!("activation policy accessory set: {ok}");
    for (name, nonactivating) in [("hud", false), ("note", true)] {
        let target = Target::new(mtm, path, nonactivating);
        let panel = build(mtm, &target);
        let rows = target.ivars().stack.borrow().as_ref().unwrap().arrangedSubviews().count();
        println!(
            "panel {name}: level={} styleMask={:#x} ({}) collectionBehavior={:#x} ({}) floatingPanel={} visible={} stale={} rows={} rowsParsed={}",
            panel.level(),
            panel.styleMask().0,
            style_names(panel.styleMask()),
            panel.collectionBehavior().0,
            behavior_names(panel.collectionBehavior()),
            panel.isFloatingPanel(),
            panel.isVisible(),
            target.ivars().stale.get(),
            rows,
            target.ivars().rows.borrow().len(),
        );
        for row in target.ivars().rows.borrow().iter() {
            println!("  row {}", row.identity());
        }
    }
    for line in shell::selftest_lines(mtm) {
        println!("{line}");
    }
    // The V2 markdown views, built off screen.
    for line in markdown::selftest_lines(mtm) {
        println!("{line}");
    }
    println!("{}", katex::selftest_line(mtm));
    for line in dancing_text::selftest_lines(mtm) {
        println!("{line}");
    }
    // The V3 header, Sessions tab and popovers, built off screen.
    for line in header::selftest_lines(mtm) {
        println!("{line}");
    }
    // The V4 Projects tab, its rows, lines and new project sheet, off screen.
    for line in projects::selftest_lines(mtm) {
        println!("{line}");
    }
    // The V5 Today tab, note window, inline editor and Ask tab, off screen.
    for line in today::selftest_lines(mtm)
        .into_iter()
        .chain(note::selftest_lines(mtm))
        .chain(editor::selftest_lines(mtm))
        .chain(ask::selftest_lines(mtm))
    {
        println!("{line}");
    }
    // The V6 screen cover's views, built off screen: no window is ordered,
    // no event tap installed and no authentication asked for.
    for line in cover::selftest_lines(mtm) {
        println!("{line}");
    }
    // D1's Foundation dates for one fixed instant (2026-12-26 12:00 UTC),
    // in this Mac's locale; "none installed" would mean main did not run
    // platform::dates::install.
    let t = 1_798_286_400.0;
    match crate::dates::installed() {
        Some(d) => println!(
            "dates: full=\"{}\" abbreviated=\"{}\" day=\"{}\" relative=\"{}\"",
            d.full_date(t),
            d.abbreviated_date_short_time(t),
            d.pattern("EEEE, MMMM d", t),
            d.relative_abbreviated(t - 7200.0, t)
        ),
        None => println!("dates: none installed"),
    }
    println!("selftest done in {} ms", started.elapsed().as_millis());
    0
}

/// The probe as Ben sees it: the status item toggles the panel; the list
/// follows the file; a click on a row prints it. That is the `note` style;
/// the `hud` style is LoupeHUD itself, whose panel `show` opens at launch.
pub fn run(path: &Path, nonactivating: bool, show: bool) {
    if !nonactivating {
        // The main panel runs in the app shell, as LoupeHUD does.
        return shell::run(path, show);
    }
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let target = Target::new(mtm, path, nonactivating);
    let panel = build(mtm, &target);

    let item: Retained<NSStatusItem> =
        NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setTitle(&NSString::from_str("◆"));
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(sel!(statusClicked:)));
        }
    }
    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            1.0,
            &target,
            sel!(poll:),
            None,
            true,
        )
    };
    target.show(&panel);
    let _keep: (Retained<NSStatusItem>, Retained<Target>) = (item, target);
    app.run();
}
