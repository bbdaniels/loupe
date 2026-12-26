//! Loupe Launcher on AppKit (macOS): the `loupe-launcher` binary's
//! [`run`] and [`selftest`]. LoupeLauncherApp.swift's `main` and
//! `LauncherDelegate`, with LauncherController's system half (the timing
//! lines, the icon preload, the hot key actions) and AppIndex's queue.
//!
//! Every decision is in the plain modules ([`super::app`],
//! [`super::panel`], [`super::app_index`], [`super::snapper`]); this file
//! only connects them to AppKit, Carbon, Spotlight and the workspace. It
//! uses only Launcher code and the stateless platform helpers, never the
//! HUD's state, so the two programs share no running state.
//!
//! Lifetimes. The parts a callback reaches (the index, the controller, the
//! rows, the Snapper, the hot key center and `onChange`) are kept in
//! [`LIVE`] as `Rc`s and cloned out before each use, so no borrow of it is
//! held while AppKit runs; the watches and queries that keep the program
//! going are kept in [`SHELL`]. Callbacks borrow the controller with
//! `try_borrow_mut`: AppKit sends `windowDidResignKey:` from inside the
//! controller's own `hide`.

pub mod panel;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSEvent, NSImage, NSScreen, NSTableViewStyle,
};
use objc2_foundation::{NSFileManager, NSNotification, NSObject, NSObjectProtocol, NSProcessInfo, NSString};

use self::panel::{ready_icon, AppKitPanel, PanelEvent, Rows};
use super::app::{self, Level, Shell, BUNDLE_ID, IconGate};
use super::app_index::{self, candidates, indexed_line, AppIndex, DisplayNames, InfoPlistFiles};
use super::hotkeys::{HotKeyCenter, OsStatus, NO_ERR};
use super::matcher::{self, Candidate, Frecency};
use super::panel::{self as plain, LauncherController, PanelWindow, WorkspaceOpener};
use super::queue::SerialQueue;
use super::snap_layout::{self, Chord, Rect};
use super::snapper::{self, Snapper, MAGNET};
use super::Action;
use crate::platform::accessibility::{self, SystemPermissions};
use crate::platform::carbon::{self, CarbonEvents};
use crate::platform::checks::{pump_until, Report};
use crate::platform::defaults::UserDefaults;
use crate::platform::launcher::{self as system, FinderNames, RunningWatch, SpotlightApps, SystemSnap};
use crate::platform::logger::Logger;
use crate::platform::main_thread;
use crate::procs::{parent_watch, permission_report};

type Controller = LauncherController<AppKitPanel, WorkspaceOpener, UserDefaults>;
type Center = Rc<RefCell<HotKeyCenter<Action, CarbonEvents>>>;

fn log(category: &str, level: Level, line: &str) {
    Logger::new(BUNDLE_ID, category).log_public(level.into(), line);
}

/// The [`super::queue::Pool`] on macOS: an autorelease pool around each
/// job, as GCD drains one around each block.
fn autorelease(job: &mut dyn FnMut()) {
    objc2::rc::autoreleasepool(|_| job())
}

/// `FileManager.default.homeDirectoryForCurrentUser`, which reads
/// `CFFIXED_USER_HOME` or the account's entry in the user database before
/// `$HOME`.
fn home() -> std::path::PathBuf {
    let url = NSFileManager::defaultManager().homeDirectoryForCurrentUser();
    url.path().map(|p| p.to_string()).unwrap_or_default().into()
}

/// `ProcessInfo.processInfo.systemUptime`, the clock of an event's
/// timestamp.
fn uptime() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// `Date()`, in seconds since 1970, the frecency's clock.
fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn ns_rect(r: &Rect) -> objc2_foundation::NSRect {
    objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(r.x, r.y),
        objc2_foundation::NSSize::new(r.width, r.height),
    )
}

fn frame_rect(r: objc2_foundation::NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

// MARK: - What callbacks reach

#[derive(Clone)]
struct Live {
    index: Rc<RefCell<AppIndex>>,
    center: Option<Center>,
    controller: Option<Rc<RefCell<Controller>>>,
    rows: Option<Rc<RefCell<Rows>>>,
    on_change: Option<Rc<dyn Fn()>>,
    snapper: Rc<RefCell<Snapper>>,
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    static SHELL: RefCell<Option<AppKitShell>> = const { RefCell::new(None) };
}

fn live() -> Option<Live> {
    LIVE.with(|l| l.borrow().clone())
}

fn update_live(f: impl FnOnce(&mut Live)) {
    LIVE.with(|l| {
        if let Some(live) = l.borrow_mut().as_mut() {
            f(live)
        }
    })
}

// MARK: - The hot key actions

/// `controller.toggle()`, and the Timing line when it showed.
fn toggle_panel(mtm: MainThreadMarker) {
    let Some(controller) = live().and_then(|l| l.controller) else { return };
    let Ok(mut c) = controller.try_borrow_mut() else { return };
    let started = uptime();
    let mouse = NSEvent::mouseLocation();
    let screens: Vec<Rect> = NSScreen::screens(mtm).iter().map(|s| frame_rect(s.frame())).collect();
    let main = NSScreen::mainScreen(mtm).map(|s| frame_rect(s.frame()));
    let was_shown = c.is_shown();
    c.toggle((mouse.x, mouse.y), &screens, main);
    if !was_shown && c.is_shown() {
        log(plain::TIMING_CATEGORY, Level::Info, &plain::shown_line(uptime() - started));
    }
}

/// `Snapper.snap(chord)`, logged as Swift logs it.
fn snap(mtm: MainThreadMarker, chord: Chord) {
    let Some(live) = live() else { return };
    let outcome = live.snapper.borrow_mut().snap(chord, &mut SystemSnap::new(mtm));
    if let Some((level, line)) = snapper::snap_line(&outcome, |r| NSString::from_rect(ns_rect(r)).to_string()) {
        log(snapper::LOG_CATEGORY, level, &line);
    }
}

fn run_action(action: Action) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    match action {
        Action::TogglePanel => toggle_panel(mtm),
        Action::Snap(chord) => snap(mtm, chord),
    }
}

// MARK: - The panel's events

/// What the panel's target hands on: typing, the field editor's commands,
/// a click, losing the keyboard.
fn panel_events(controller: Weak<RefCell<Controller>>, index: Rc<RefCell<AppIndex>>, mtm: MainThreadMarker) -> panel::Events {
    Rc::new(move |event| {
        let Some(controller) = controller.upgrade() else { return false };
        // Busy means the controller itself is hiding the panel (resign key
        // from `orderOut:`), which it is already doing.
        let Ok(mut c) = controller.try_borrow_mut() else { return false };
        match event {
            PanelEvent::TextChanged => {
                let typed = NSApplication::sharedApplication(mtm).currentEvent().map(|e| e.timestamp());
                let query = c.window().query();
                let Ok(index) = index.try_borrow() else { return false };
                c.text_changed(&query, &index, now());
                if let Some(typed) = typed {
                    log(plain::TIMING_CATEGORY, Level::Info, &plain::keystroke_line(uptime() - typed, c.results().len()));
                }
                false
            }
            PanelEvent::Command(key) => c.key(key, now()),
            PanelEvent::Clicked(row) => {
                c.clicked(row, now());
                false
            }
            PanelEvent::ResignedKey => {
                c.did_resign_key();
                false
            }
        }
    })
}

// MARK: - The icon preload

/// The drawn icons, made on a background thread and handed to the main one.
struct Icons(Vec<(String, Retained<NSImage>)>);
// SAFETY: each image is made on the background thread, drawn there into its
// own bitmap and not touched again until the main thread takes the vector;
// no image is shared between threads while both hold it. Swift hands its
// images across the same way (`DispatchQueue.main.async`).
unsafe impl Send for Icons {}

/// `preloadIcons()`: every candidate's icon not yet read, drawn off the main
/// thread; the cache keeps what a row already read meanwhile.
fn preload_icons(index: &AppIndex, rows: &Rc<RefCell<Rows>>) {
    let paths = plain::icons_to_preload(index.candidates(), |p| rows.borrow().icons.contains_key(p));
    // A queue for this one job: dropped here, its thread ends when the job
    // does. Without a thread the icons are drawn here, on the main thread.
    let (queue, error) = SerialQueue::new("loupe-launcher icons", autorelease);
    if let Some(e) = error {
        log(plain::LOG_CATEGORY, Level::Error, &format!("the icon thread did not start, drawing on the main thread: {e}"));
    }
    queue.run(Box::new(move || {
        let loaded = Icons(paths.iter().map(|p| (p.clone(), ready_icon(p))).collect());
        main_thread::post(Box::new(move || {
            let loaded = loaded;
            if let Some(rows) = live().and_then(|l| l.rows) {
                plain::fill_missing(&mut rows.borrow_mut().icons, loaded.0);
            }
        }));
    }));
}

// MARK: - The index's queue

/// AppIndex's `work` queue. Without its thread, the candidates are built
/// on the main thread, so the index still fills.
fn index_queue() -> SerialQueue {
    let (queue, error) = SerialQueue::new(app_index::QUEUE_LABEL, autorelease);
    if let Some(e) = error {
        log(app_index::LOG_CATEGORY, Level::Error, &format!("the index queue did not start, building on the main thread: {e}"));
    }
    queue
}

/// One gathering on the `work` queue: builds the candidates from
/// Spotlight's paths off the main thread, then merges them on the main
/// thread, calls `onChange` and logs the count, in Swift's order.
fn index_gathering(queue: &SerialQueue, paths: Vec<String>) {
    queue.run(Box::new(move || {
        let built = candidates(&paths, &InfoPlistFiles, &FinderNames);
        main_thread::post(Box::new(move || {
            let Some(live) = live() else { return };
            let count = built.len();
            live.index.borrow_mut().indexed_built(built, &system::running_apps());
            if let Some(f) = live.on_change {
                f()
            }
            log(app_index::LOG_CATEGORY, Level::Info, &indexed_line(count));
        }));
    }));
}

// MARK: - The shell

/// What keeps the program going: the delegate (NSApp holds it weakly), the
/// parent watch, the Spotlight query and the two workspace watches.
struct AppKitShell {
    mtm: MainThreadMarker,
    delegate: Option<Retained<LauncherDelegate>>,
    parent_watch: Option<parent_watch::Watch>,
    spotlight: Option<SpotlightApps>,
    index_watch: Option<RunningWatch>,
    snap_watch: Option<RunningWatch>,
}

impl Shell for AppKitShell {
    fn make_delegate(&mut self) {
        let center = carbon::center(run_action);
        LIVE.with(|l| {
            *l.borrow_mut() = Some(Live {
                index: Rc::new(RefCell::new(AppIndex::default())),
                center: Some(center),
                controller: None,
                rows: None,
                on_change: None,
                snapper: Rc::new(RefCell::new(Snapper::default())),
            })
        });
        let delegate = LauncherDelegate::new(self.mtm);
        NSApplication::sharedApplication(self.mtm).setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        self.delegate = Some(delegate);
    }

    fn set_activation_policy_accessory(&mut self) {
        NSApplication::sharedApplication(self.mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }

    fn log(&mut self, category: &str, level: Level, line: String) {
        log(category, level, &line);
    }

    fn watch_parent(&mut self, pid: i32) {
        self.parent_watch = Some(parent_watch::watch(pid, move || {
            main_thread::post(Box::new(move || {
                log(app::LOG_CATEGORY, Level::Info, &app::parent_exit_line(pid));
                if let Some(mtm) = MainThreadMarker::new() {
                    NSApplication::sharedApplication(mtm).terminate(None);
                }
            }))
        }));
    }

    fn make_controller(&mut self) {
        let Some(live) = live() else { return };
        // Swift's warm-up rank runs here, before the index starts, so over
        // no candidates; kept.
        let window = AppKitPanel::build(self.mtm, live.index.clone(), true);
        let rows = window.rows.clone();
        let controller = Rc::new(RefCell::new(LauncherController::new(window, WorkspaceOpener, UserDefaults::standard())));
        let events = panel_events(Rc::downgrade(&controller), live.index.clone(), self.mtm);
        controller.borrow().window().set_events(events);
        update_live(|l| {
            l.controller = Some(controller);
            l.rows = Some(rows);
        });
    }

    fn arm_icon_preload(&mut self) {
        let gate = RefCell::new(IconGate::default());
        let on_change: Rc<dyn Fn()> = Rc::new(move || {
            let Some(live) = live() else { return };
            let Some(rows) = live.rows else { return };
            let Ok(index) = live.index.try_borrow() else { return };
            if gate.borrow_mut().changed(index.candidates().is_empty()) {
                preload_icons(&index, &rows);
            }
        });
        update_live(|l| l.on_change = Some(on_change));
    }

    fn start_index(&mut self) {
        // Observe the launches and quits, then `runningChanged()` once, then
        // the query, as `AppIndex.start()`.
        self.index_watch = Some(RunningWatch::start(|| {
            let Some(live) = live() else { return };
            live.index.borrow_mut().running_changed(&system::running_apps());
            if let Some(f) = live.on_change {
                f()
            }
        }));
        let queue = index_queue();
        self.spotlight = Some(SpotlightApps::start(&app_index::scopes(&home()), move |paths| {
            index_gathering(&queue, paths)
        }));
    }

    fn register_toggle(&mut self, chord: Chord) -> Result<(), OsStatus> {
        let Some(center) = live().and_then(|l| l.center) else { return Err(super::hotkeys::EVENT_NOT_HANDLED_ERR) };
        let id = center.borrow_mut().register(chord.key_code, chord.modifiers, Action::TogglePanel);
        id.map(|_| ())
    }

    fn start_snapper(&mut self) {
        // Swift's Snapper init observes first, then calls `appsChanged()`
        // once; RunningWatch's first call is that one.
        let mtm = self.mtm;
        self.snap_watch = Some(RunningWatch::start(move || {
            let Some(live) = live() else { return };
            let Some(center) = live.center else { return };
            let binding = live.snapper.borrow_mut().apps_changed(&mut center.borrow_mut(), &SystemSnap::new(mtm));
            for (level, line) in snapper::binding_lines(&binding) {
                log(snapper::LOG_CATEGORY, level, &line);
            }
        }));
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeLauncherDelegate"]
    struct LauncherDelegate;

    unsafe impl NSObjectProtocol for LauncherDelegate {}

    unsafe impl NSApplicationDelegate for LauncherDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _n: &NSNotification) {
            // Taken out while it runs, so nothing it calls finds it borrowed.
            let Some(mut shell) = SHELL.with(|s| s.borrow_mut().take()) else { return };
            let environment: HashMap<String, String> = std::env::vars().collect();
            app::did_finish_launching(&mut shell, &environment, &SystemPermissions);
            SHELL.with(|s| *s.borrow_mut() = Some(shell));
        }
    }
);

impl LauncherDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

/// `LoupeLauncherMain.main()`: runs until Loupe exits or the app is quit.
pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("loupe-launcher: not on the main thread");
        return;
    };
    let mut shell = AppKitShell { mtm, delegate: None, parent_watch: None, spotlight: None, index_watch: None, snap_watch: None };
    app::before_run(&mut shell);
    SHELL.with(|s| *s.borrow_mut() = Some(shell));
    NSApplication::sharedApplication(mtm).run();
}

// MARK: - The selftest

/// Three rows the selftest shows, apps every Mac has.
fn sample_rows() -> Vec<Candidate> {
    vec![
        Candidate::new("Calculator", "/System/Applications/Calculator.app"),
        Candidate::new("Calendar", "/System/Applications/Calendar.app"),
        Candidate::new("Finder", "/System/Library/CoreServices/Finder.app"),
    ]
}

/// Builds the panel and the index as `run` does, and reads each system
/// source once, without showing a window, registering a hot key or moving a
/// window; one line per part. Returns the number of failed checks.
pub fn selftest() -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("loupe-launcher: not on the main thread");
        return 1;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let mut r = Report::default();
    let environment: HashMap<String, String> = std::env::vars().collect();

    r.info("bundle", format!("{BUNDLE_ID} ({}) {}", app::NAME, app::SHORT_VERSION));
    r.info("permissions", permission_report::line(&SystemPermissions));
    r.info("parent", match parent_watch::parent_pid(&environment) {
        Some(pid) => format!("LOUPE_PID {pid}: would quit when it exits"),
        None => "no LOUPE_PID: runs alone".to_string(),
    });

    // The panel, built without the warm-up (which orders it in off screen).
    let index = Rc::new(RefCell::new(AppIndex::default()));
    let mut window = AppKitPanel::build(mtm, index.clone(), false);
    r.info("classes", panel::class_names().join(", "));
    let frame = window.panel.frame();
    r.check(
        "panel",
        frame.size.width == plain::WIDTH
            && frame.size.height == plain::FIELD_HEIGHT
            && window.panel.level() == plain::LEVEL_AFTER_FLOATING
            && window.panel.styleMask().0 == plain::STYLE_MASK
            && window.panel.collectionBehavior().0 == plain::COLLECTION_BEHAVIOR
            && !window.panel.isVisible(),
        format!(
            "{}x{}, level {}, style mask {:#x}, collection behavior {:#x}, visible {}",
            frame.size.width,
            frame.size.height,
            window.panel.level(),
            window.panel.styleMask().0,
            window.panel.collectionBehavior().0,
            window.panel.isVisible()
        ),
    );
    let font_size = window.field.font().map_or(0.0, |f| f.pointSize());
    let placeholder = window.field.placeholderString().map(|s| s.to_string()).unwrap_or_default();
    r.check(
        "field",
        font_size == plain::FIELD_FONT_SIZE && placeholder == plain::PLACEHOLDER,
        format!("{font_size} pt, placeholder {placeholder:?}"),
    );
    let column_width = window.table.tableColumns().firstObject().map_or(0.0, |c| c.width());
    r.check(
        "table",
        window.table.rowHeight() == plain::ROW_HEIGHT
            && column_width == plain::COLUMN_WIDTH
            && window.table.style() == NSTableViewStyle::Plain,
        format!("row height {}, column width {column_width}, style {:?}", window.table.rowHeight(), window.table.style()),
    );

    let sample = sample_rows();
    window.show_rows(&sample, Some(0));
    let height = window.panel.frame().size.height;
    r.check(
        "rows",
        window.table.numberOfRows() == 3
            && window.table.selectedRow() == 0
            && height == plain::layout(3).height
            && !window.panel.isVisible(),
        format!("{} rows, row {} selected, {height} high, visible {}", window.table.numberOfRows(), window.table.selectedRow(), window.panel.isVisible()),
    );
    window.select(2);
    r.check("selection", window.table.selectedRow() == 2, format!("row {} after selecting 2", window.table.selectedRow()));
    match window.target.cell(&window.table, 0) {
        Some(cell) => {
            let name = unsafe { cell.textField() }.map(|f| f.stringValue().to_string()).unwrap_or_default();
            let has_icon = unsafe { cell.imageView() }.is_some_and(|v| v.image().is_some());
            let state = cell.viewWithTag(plain::STATE_TAG).is_some();
            r.check(
                "cell",
                name == sample[0].name && has_icon && state,
                format!("name {name:?}, icon {has_icon}, state label {state}"),
            );
        }
        None => r.check("cell", false, "the data source made no cell for row 0"),
    }
    let icon = ready_icon(&sample[0].path);
    let pixels = icon.representations().firstObject().map_or(0, |rep| rep.pixelsWide());
    r.check(
        "icon",
        pixels == plain::ICON_PIXELS && icon.size().width == plain::ICON_POINTS,
        format!("{} pt drawn into {pixels} px", icon.size().width),
    );

    // The index: Spotlight gathered once, built as the queue builds it.
    let scopes = app_index::scopes(&home());
    r.info("scopes", scopes.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    let gathered: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let slot = gathered.clone();
    let query = SpotlightApps::start(&scopes, move |paths| {
        slot.borrow_mut().get_or_insert(paths);
    });
    let came = pump_until(Duration::from_secs(20), || gathered.borrow().is_some());
    drop(query);
    let paths = gathered.borrow_mut().take().unwrap_or_default();
    r.check("spotlight", came && !paths.is_empty(), format!("{} application bundles found", paths.len()));
    let running = system::running_apps();
    // Built on the index queue, inside its autorelease pool, as `run` does.
    let (send, receive) = std::sync::mpsc::channel();
    index_queue().run(Box::new(move || {
        let thread = std::thread::current().name().unwrap_or_default().to_string();
        let _ = send.send((thread, candidates(&paths, &InfoPlistFiles, &FinderNames)));
    }));
    let (thread, built) = receive.recv_timeout(Duration::from_secs(20)).unwrap_or_default();
    r.check("index queue", thread == app_index::QUEUE_LABEL, format!("built on thread {thread:?}"));
    let count = built.len();
    index.borrow_mut().indexed_built(built, &running);
    index.borrow_mut().running_changed(&running);
    r.check("index", count > 0, indexed_line(count));
    r.check(
        "running",
        !running.is_empty(),
        format!("{} running apps, {} of them in the index's running set", running.len(), index.borrow().running().len()),
    );
    let fired = Rc::new(Cell::new(0));
    let counter = fired.clone();
    let watch = RunningWatch::start(move || counter.set(counter.get() + 1));
    r.check("running watch", fired.get() == 1, format!("fired {} time(s) on start", fired.get()));
    drop(watch);
    let ranked = matcher::rank("calc", index.borrow().candidates(), matcher::DEFAULT_LIMIT, |_| 0);
    r.check(
        "rank",
        ranked.first().is_some_and(|c| c.name == "Calculator"),
        format!("\"calc\" gives {:?}", ranked.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
    );
    let finder = FinderNames.display_name("/System/Applications/Calculator.app");
    r.check("display name", !finder.is_empty(), format!("{finder:?}"));

    // The Snapper's system, read and not acted on.
    r.info("magnet", format!("{MAGNET} running: {}", system::is_running(MAGNET)));
    let screens = system::screens(mtm);
    r.check(
        "screens",
        !screens.is_empty(),
        screens
            .iter()
            .map(|s| format!("{:?} {}x{}", snap_layout::orientation(&s.visible), s.visible.width, s.visible.height))
            .collect::<Vec<_>>()
            .join(", "),
    );
    if accessibility::is_trusted() {
        use super::snapper::SnapSystem;
        let frame = SystemSnap::new(mtm).focused_window().and_then(|w| w.frame());
        r.info("front window", frame.map_or("none".to_string(), |f| NSString::from_rect(ns_rect(&f)).to_string()));
    } else {
        r.info("front window", "no Accessibility grant: not read");
    }

    // The center installs its handler; no chord is registered.
    let center = carbon::center::<Action>(|_| {});
    let status = center.borrow().install_status();
    r.check("hot keys", status == NO_ERR, format!("handler installed with status {status}, no chord registered"));
    drop(center);

    // An unbundled binary's defaults domain is its process name, not the
    // bundle identifier; inside Loupe Launcher.app it is BUNDLE_ID.
    let uses = Frecency::from_defaults(&UserDefaults::standard());
    r.info("frecency", format!("{} apps with uses in {}", uses.uses().len(), Frecency::DEFAULTS_KEY));

    r.failures
}
