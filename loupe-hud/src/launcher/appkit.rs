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

pub mod look;
pub mod panel;
mod selftest;

pub use selftest::selftest;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSEvent, NSImage, NSScreen,
};
use objc2_foundation::{NSFileManager, NSNotification, NSObject, NSObjectProtocol, NSProcessInfo, NSString};

use self::panel::{ready_icon, AppKitPanel, PanelEvent, Rows, Showing};
use super::app::{self, Level, Shell, BUNDLE_ID, IconGate};
use super::app_index::{self, candidates, indexed_line, AppIndex, InfoPlistFiles};
use super::hotkeys::{HotKeyCenter, OsStatus};
use super::matcher::Defaults;
use super::panel::{self as plain, AppOpener, LauncherController, WorkspaceOpener};
use super::queue::SerialQueue;
use super::snap_layout::{Chord, Rect};
use super::snapper::{self, Snapper};
use super::Action;
use crate::platform::accessibility::SystemPermissions;
use crate::platform::carbon::{self, CarbonEvents};
use crate::platform::defaults::UserDefaults;
use crate::platform::launcher::{self as system, FinderNames, RunningWatch, SpotlightApps, SystemSnap};
use crate::platform::logger::Logger;
use crate::platform::main_thread;
use crate::procs::parent_watch;

type Controller = LauncherController<AppKitPanel, Box<dyn AppOpener>, Box<dyn Defaults>>;
type Center = Rc<RefCell<HotKeyCenter<Action, CarbonEvents>>>;

fn log(category: &str, level: Level, line: &str) {
    Logger::new(BUNDLE_ID, category).log_public(level.into(), line);
}

/// The [`super::queue::Pool`] on macOS: an autorelease pool around each
/// job, as GCD drains one around each block.
fn autorelease(job: &mut dyn FnMut()) {
    objc2::rc::autoreleasepool(|_| job())
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
}

/// `qos: .userInitiated`, for the index.
fn user_initiated() {
    unsafe { pthread_set_qos_class_self_np(0x19, 0) };
}

/// `qos: .utility`, for the icons: they give way to typing.
fn utility() {
    unsafe { pthread_set_qos_class_self_np(0x11, 0) };
}

/// `ProcessInfo.processInfo.environment`. Lossy, as Foundation is: a variable
/// that is not UTF-8 must not stop the launcher.
fn environment() -> HashMap<String, String> {
    std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect()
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

/// The parts callbacks reach, made anew: an empty index and `center`.
fn start_live(center: Option<Center>) {
    LIVE.with(|l| {
        *l.borrow_mut() = Some(Live {
            index: Rc::new(RefCell::new(AppIndex::default())),
            center,
            controller: None,
            rows: None,
            on_change: None,
            snapper: Rc::new(RefCell::new(Snapper::default())),
        })
    });
}

// MARK: - The hot key actions

/// The pointer, each screen's frame, and the main screen's.
fn pointer_and_screens(mtm: MainThreadMarker) -> ((f64, f64), Vec<Rect>, Option<Rect>) {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm).iter().map(|s| frame_rect(s.frame())).collect();
    ((mouse.x, mouse.y), screens, NSScreen::mainScreen(mtm).map(|s| frame_rect(s.frame())))
}

/// `controller.toggle()`, and the Timing line when it showed.
fn toggle_panel(mtm: MainThreadMarker) {
    let Some(controller) = live().and_then(|l| l.controller) else { return };
    let Ok(mut c) = controller.try_borrow_mut() else { return };
    let started = uptime();
    let (mouse, screens, main) = pointer_and_screens(mtm);
    let was_shown = c.is_shown();
    c.toggle(mouse, &screens, main);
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
            PanelEvent::Clicked => {
                c.clicked(now());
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
    let (queue, error) = SerialQueue::new("loupe-launcher icons", utility, autorelease);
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
    let (queue, error) = SerialQueue::new(app_index::QUEUE_LABEL, user_initiated, autorelease);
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
            // Read before the index is borrowed: nothing AppKit does then
            // may find it held.
            let running = system::running_apps();
            live.index.borrow_mut().indexed_built(built, &running);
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
    showing: Showing,
    delegate: Option<Retained<LauncherDelegate>>,
    parent_watch: Option<parent_watch::Watch>,
    spotlight: Option<SpotlightApps>,
    index_watch: Option<RunningWatch>,
    snap_watch: Option<RunningWatch>,
}

impl AppKitShell {
    fn new(mtm: MainThreadMarker, showing: Showing) -> Self {
        AppKitShell { mtm, showing, delegate: None, parent_watch: None, spotlight: None, index_watch: None, snap_watch: None }
    }

    /// The controller over the panel, wired to the live index: it opens
    /// through `opener` and keeps the uses in `defaults`.
    fn wire_controller(&mut self, opener: Box<dyn AppOpener>, defaults: Box<dyn Defaults>) {
        let Some(live) = live() else { return };
        // Swift's warm-up rank runs here, before the index starts, so over
        // no candidates; kept.
        let window = AppKitPanel::build(self.mtm, live.index.clone(), self.showing);
        let rows = window.rows.clone();
        let controller = Rc::new(RefCell::new(LauncherController::new(window, opener, defaults)));
        let events = panel_events(Rc::downgrade(&controller), live.index.clone(), self.mtm);
        controller.borrow().window().set_events(events);
        update_live(|l| {
            l.controller = Some(controller);
            l.rows = Some(rows);
        });
    }
}

impl Shell for AppKitShell {
    fn make_delegate(&mut self) {
        start_live(Some(carbon::center(run_action)));
        let delegate = LauncherDelegate::new(self.mtm);
        NSApplication::sharedApplication(self.mtm).setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        self.delegate = Some(delegate);
    }

    fn set_activation_policy_accessory(&mut self) {
        NSApplication::sharedApplication(self.mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }

    fn log(&mut self, category: &str, level: Level, line: String) {
        // Held back, "Command-Space bound" would be untrue.
        if self.showing == Showing::OnScreen {
            log(category, level, &line);
        }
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
        self.wire_controller(Box::new(WorkspaceOpener), Box::new(UserDefaults::standard()));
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
            let running = system::running_apps();
            live.index.borrow_mut().running_changed(&running);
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
        if self.showing == Showing::HeldBack {
            // The action, with no chord bound to it.
            center.borrow_mut().add(Action::TogglePanel);
            return Ok(());
        }
        let id = center.borrow_mut().register(chord.key_code, chord.modifiers, Action::TogglePanel);
        id.map(|_| ())
    }

    fn start_snapper(&mut self) {
        if self.showing == Showing::HeldBack {
            return;
        }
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
            app::did_finish_launching(&mut shell, &environment(), &SystemPermissions);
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
    run_shell(mtm, Showing::OnScreen);
}

/// The program itself; held back, it shows nothing and binds no chord.
fn run_shell(mtm: MainThreadMarker, showing: Showing) {
    let mut shell = AppKitShell::new(mtm, showing);
    app::before_run(&mut shell);
    SHELL.with(|s| *s.borrow_mut() = Some(shell));
    NSApplication::sharedApplication(mtm).run();
}
