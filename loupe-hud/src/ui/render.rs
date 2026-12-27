//! `loupe-hud --render <folder>`: draws each tab of the main panel, a note
//! window, the inline editor, the ask box, the popovers and the new project
//! sheet into PNG files,
//! in light and dark appearance, from the real services and the vault. What
//! is drawn and at what size is [`crate::render`]'s.
//!
//! No window is ordered on screen, no status item made, no hotkey
//! registered, no setting changed and no file written outside the folder.
//! The app is never run or activated. Each service is loaded the way it can
//! be read: the roster by [`AgentsService::load_read_only`] through gates
//! that only report ([`ReadOnlyGate`]), the history by
//! [`SessionHistory::load_read_only`], the ask log and the usage from their
//! files; none of them polls, titles, mirrors, stops or launches anything.
//!
//! What a bitmap cannot show as the screen does: the blur behind the ask box
//! and the popovers is the plain window background, project names stand
//! still, and a formula in a note is its fallback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType,
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSGraphicsContext, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSBundle, NSDictionary, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};

use super::header::{HeaderServices, TabBodies};
use crate::askbox::ask_box::Phase;
use crate::askbox::ask_log::{Entry, State};
use crate::askbox::session::{default_file, AskSession};
use crate::askbox::SystemClock;
use crate::header::tabs::FixedTab;
use crate::platform::checks::pump_until;
use crate::platform::launch::PlatformLaunch;
use crate::platform::projects::PlatformProjects;
use crate::platform::usage::PlatformUsage;
use crate::procs::gate::{GateRunner, SessionHost, SystemGate};
use crate::procs::host_procs::HostProcs;
use crate::procs::monitor::{ProcessControl, SystemControl};
use crate::render::{passage, pixels, Nothing, ReadOnlyGate, View, GATE_LIMIT, LOAD_LIMIT, PANEL_SIZE, RUN_LIMIT};
use crate::sessions::filing::ClaudeSessionRecords;
use crate::sessions::host::GateLive;
use crate::sessions::refresh::{HistoryHooks, SessionHistory};
use crate::system::remote_control::{defaults_store, DefaultsStore, DEFAULTS_DOMAIN};
use crate::terminal::agents::{AgentsDeps, AgentsService};
use crate::terminal::wezterm::SystemWezTerm;
use crate::today::daily;
use crate::vault::service::VaultProjectService;

/// Turns of the main queue between a change and its picture: the panel's
/// scale, a tab's scroll to its end and a redraw are each posted there.
const SETTLE: Duration = Duration::from_millis(150);
/// Between the editor's text and its spelling marks, which AppKit draws a
/// moment after it.
const SPELLING: Duration = Duration::from_millis(1500);
/// The longest passage of the note the inline editor is drawn with.
const PASSAGE_LENGTH: usize = 600;
/// How far back the note window looks for a daily note.
const NOTE_DAYS: i64 = 60;

/// Draws every view in both appearances into `folder` and prints each file.
/// The exit code: 0, or 1 when a picture could not be drawn or written. A
/// guard ends a run that is stuck.
pub fn run(folder: &Path) -> i32 {
    std::thread::spawn(|| {
        std::thread::sleep(RUN_LIMIT);
        eprintln!("loupe-hud: render did not finish in {} seconds", RUN_LIMIT.as_secs());
        std::process::exit(3);
    });
    let deadline = Instant::now() + LOAD_LIMIT;
    let mtm = MainThreadMarker::new().expect("main thread");
    if let Err(e) = std::fs::create_dir_all(folder) {
        eprintln!("loupe-hud: {}: {e}", folder.display());
        return 1;
    }
    let app = NSApplication::sharedApplication(mtm);
    read_the_apps_defaults();
    super::dancing_text::hold_still();

    let services = Services::load(deadline);
    let stage = Stage::new(mtm);
    let panel = services.panel(mtm);
    stage.window.setContentView(Some(&panel));
    stage.window.setContentSize(NSSize::new(PANEL_SIZE.0, PANEL_SIZE.1));
    super::header::show_tab(FixedTab::Vault);
    // The scale of the panel's width, then the sessions filed at least once.
    pump_until(SETTLE, || false);
    if !pump_until(left(deadline), super::projects::settled) {
        eprintln!("loupe-hud: the sessions were not all filed in time; drawn as they stand");
    }

    let mut failed = 0;
    for dark in [false, true] {
        let Some(appearance) = appearance(dark) else {
            eprintln!("loupe-hud: AppKit has no {} appearance", if dark { "dark" } else { "light" });
            failed += View::ALL.len();
            continue;
        };
        app.setAppearance(Some(&appearance));
        for view in View::ALL {
            let path = folder.join(view.file_name(dark));
            match services.draw(mtm, &stage, view, &panel, &appearance).and_then(|png| {
                std::fs::write(&path, png).map_err(|e| e.to_string())
            }) {
                Ok(()) => println!("{}", path.display()),
                Err(e) => {
                    eprintln!("loupe-hud: {}: {e}", path.display());
                    failed += 1;
                }
            }
        }
    }
    i32::from(failed > 0)
}

fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn appearance(dark: bool) -> Option<Retained<NSAppearance>> {
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    NSAppearance::appearanceNamed(name)
}

/// A binary run outside LoupeHUD.app reads the app's settings (the vault,
/// the tabs) as the app does: its domain joins this process's search list.
/// Nothing is written.
fn read_the_apps_defaults() {
    let bundle = NSBundle::mainBundle().bundleIdentifier().map(|b| b.to_string());
    if defaults_store(bundle.as_deref()) == DefaultsStore::Suite {
        NSUserDefaults::standardUserDefaults().addSuiteNamed(&NSString::from_str(DEFAULTS_DOMAIN));
    }
}

/// The services as [`super::shell`] makes them, loaded once and read only.
struct Services {
    projects: Arc<Mutex<VaultProjectService>>,
    agents: Arc<AgentsService>,
    gate_live: Arc<GateLive>,
    history: Arc<SessionHistory>,
    usage: Arc<PlatformUsage>,
    ask: Arc<AskSession>,
}

impl Services {
    fn load(deadline: Instant) -> Self {
        let home = crate::procs::home_dir();
        let gate: Arc<dyn GateRunner> = Arc::new(ReadOnlyGate(Arc::new(SystemGate::new())));
        let gate_live = GateLive::new(gate.clone());
        let host_procs = HostProcs::new(gate.clone(), home.clone());
        let agents = AgentsService::new(AgentsDeps {
            home: home.clone(),
            cli: Arc::new(SystemWezTerm::default()),
            workspace: Arc::new(Nothing),
            programs: Arc::new(Nothing),
            gate_live: gate_live.clone(),
            host_procs: host_procs.clone(),
            process_table: Arc::new(|| SystemControl::new().process_table()),
            loupe_launch: Arc::new(|| None),
        });
        let live_home = home.clone();
        let history = SessionHistory::read_only(
            &home,
            HistoryHooks {
                live_session_ids: Box::new(move || {
                    let dir = ClaudeSessionRecords::dir(&live_home);
                    ClaudeSessionRecords::read_live(Path::new(&dir), &ClaudeSessionRecords::is_running)
                        .into_iter()
                        .map(|r| r.session_id)
                        .collect()
                }),
                ..HistoryHooks::default()
            },
        );
        let projects = Arc::new(Mutex::new(VaultProjectService::shared_locator()));

        let vault = {
            let (projects, path) = (projects.clone(), super::today::vault_path());
            if path.is_none() {
                eprintln!("loupe-hud: no vault is set for LoupeHUD, or its folder is gone");
            }
            background(move || {
                projects.lock().unwrap_or_else(|e| e.into_inner()).point_at(path);
                crate::projects::actions::rescan(&projects);
            })
        };
        let roster = {
            let (agents, gate_live) = (agents.clone(), gate_live.clone());
            background(move || {
                let (tx, rx) = mpsc::channel();
                for host in SessionHost::ALL {
                    let tx = tx.clone();
                    gate_live.refresh(host, true, Box::new(move || tx.send(()).unwrap_or(())));
                }
                host_procs.refresh(move || tx.send(()).unwrap_or(()));
                let until = Instant::now() + GATE_LIMIT;
                for _ in 0..SessionHost::ALL.len() + 1 {
                    if rx.recv_timeout(left(until)).is_err() {
                        eprintln!("loupe-hud: a gate did not answer in {} seconds", GATE_LIMIT.as_secs());
                        break;
                    }
                }
                agents.load_read_only();
            })
        };
        let sessions = {
            let history = history.clone();
            background(move || history.load_read_only())
        };
        for (what, done) in [("the vault", vault), ("the live sessions", roster), ("the past sessions", sessions)] {
            if !pump_until(left(deadline), || done.load(Ordering::SeqCst)) {
                eprintln!("loupe-hud: {what} did not load in time; drawn without");
            }
        }
        Services {
            projects,
            agents,
            gate_live,
            history,
            usage: PlatformUsage::from_cache(),
            ask: AskSession::read_only(default_file(), gate, Arc::new(SystemClock)),
        }
    }

    /// The main panel's content, as `toggle_panel` builds it.
    fn panel(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let bodies = TabBodies {
            projects: super::projects::projects_view(
                mtm,
                super::projects::ProjectsDeps {
                    projects: self.projects.clone(),
                    agents: Some(self.agents.clone()),
                    history: Some(self.history.clone()),
                    fx: Arc::new(PlatformProjects {
                        agents: Some(self.agents.clone()),
                        gate_live: Some(self.gate_live.clone()),
                    }),
                    read_only: true,
                },
            ),
            today: super::today::today_view(
                mtm,
                super::today::TodayDeps { projects: self.projects.clone(), read_only: true },
            ),
            ask: super::ask::ask_view(
                mtm,
                super::ask::AskDeps { session: Some(self.ask.clone()), agents: Some(self.agents.clone()) },
            ),
        };
        let services = HeaderServices {
            read_only: true,
            launch: Arc::new(PlatformLaunch { gate_live: self.gate_live.clone() }),
            gate_live: self.gate_live.clone(),
            usage: Some(self.usage.clone()),
            history: Some(self.history.clone()),
            projects: self.projects.clone(),
        };
        super::header::panel_content(mtm, services, bodies)
    }

    /// `view` drawn in `appearance`: the PNG file's bytes.
    fn draw(
        &self,
        mtm: MainThreadMarker,
        stage: &Stage,
        view: View,
        panel: &NSView,
        appearance: &NSAppearance,
    ) -> Result<Vec<u8>, String> {
        let tab = |tab: FixedTab| {
            super::header::show_tab(tab);
            stage.window.setAppearance(Some(appearance));
            picture(panel, &super::hud_background(), appearance)
        };
        let plain = NSColor::windowBackgroundColor();
        let gone = || "the header is not built".to_string();
        match view {
            View::Projects => tab(FixedTab::Vault),
            View::Sessions => tab(FixedTab::History),
            View::Today => tab(FixedTab::Today),
            View::Ask => tab(FixedTab::Ask),
            View::Note => {
                let path = latest_daily_note().ok_or("the vault has no daily note to show")?;
                let note = daily::window_note(&path, daily::modification_date(&path));
                let (_target, v) = super::note::content_to_draw(mtm, note).ok_or("the note window has no content")?;
                in_its_window(&v, &plain, appearance)
            }
            View::Editor => {
                let note = latest_daily_note().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
                let (_target, v) = super::editor::content_to_draw(mtm, passage(&note, PASSAGE_LENGTH))
                    .ok_or("the editor has no content")?;
                pump_until(SPELLING, || false);
                in_its_window(&v, &plain, appearance)
            }
            View::AskBox => {
                let (_target, v, size) = super::shell::box_to_draw(mtm, &last_phase(self.ask.log().entries()));
                on_a_stage(mtm, &v, size, &plain, appearance)
            }
            View::UsagePopover => {
                let (v, _) = super::header::popover_contents(mtm).ok_or_else(gone)?;
                on_a_stage(mtm, &v, v.fittingSize(), &plain, appearance)
            }
            View::InfoPopover => {
                let (_, v) = super::header::popover_contents(mtm).ok_or_else(gone)?;
                on_a_stage(mtm, &v, v.fittingSize(), &plain, appearance)
            }
            View::NewProject => {
                let (_target, v) = super::projects::sheet_to_draw(mtm);
                in_its_window(&v, &plain, appearance)
            }
        }
    }
}

/// `work` on a thread of its own, and whether it has ended.
fn background(work: impl FnOnce() + Send + 'static) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        work();
        flag.store(true, Ordering::SeqCst);
    });
    done
}

/// Today's note, or the latest before it.
fn latest_daily_note() -> Option<PathBuf> {
    let vault = super::today::vault_path()?;
    let now = crate::vault::now();
    (0..NOTE_DAYS)
        .filter_map(|back| daily::note_path(Some(&vault), daily::selected_date(now, -back)))
        .find(|p| p.is_file())
}

/// The box as it stood for the last exchange, or a made-up reply when there
/// has been none.
fn last_phase(entries: &[Entry]) -> Phase {
    let Some(e) = entries.last() else {
        return Phase::Reply { question: "What is due today?".into(), text: "Nothing is due today.".into() };
    };
    let question = e.question.clone();
    match e.state {
        State::Sending => Phase::Sending(question),
        State::Working => Phase::Working(question),
        State::Reply => Phase::Reply { question, text: e.text.clone() },
        State::Approval => Phase::Approval { question, request: e.text.clone(), id: e.request_id.clone() },
        State::Failed => Phase::Failed { question, reason: e.text.clone() },
    }
}

// MARK: - Drawing

/// A window that is never shown, to lay a view out in.
struct Stage {
    window: Retained<NSWindow>,
}

impl Stage {
    fn new(mtm: MainThreadMarker) -> Self {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PANEL_SIZE.0, PANEL_SIZE.1)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        Stage { window }
    }
}

/// `view` alone on a stage of its own, `size` points.
fn on_a_stage(
    mtm: MainThreadMarker,
    view: &NSView,
    size: NSSize,
    background: &NSColor,
    appearance: &NSAppearance,
) -> Result<Vec<u8>, String> {
    let stage = Stage::new(mtm);
    stage.window.setContentView(Some(view));
    stage.window.setContentSize(size);
    in_its_window(view, background, appearance)
}

/// `view` in the window it was built in, which is not shown.
fn in_its_window(view: &NSView, background: &NSColor, appearance: &NSAppearance) -> Result<Vec<u8>, String> {
    if let Some(w) = view.window() {
        w.setAppearance(Some(appearance));
    }
    picture(view, background, appearance)
}

/// A label draws its text in a view of its own, and `cacheDisplay` has the
/// label draw it once more under that, which doubles the text's alpha and
/// weight as the screen never does (SwiftUI's fields too). The inner view is
/// left out of the picture; the label's own drawing stays.
fn draw_labels_once(view: &NSView) {
    if view.downcast_ref::<objc2_app_kit::NSTextField>().is_some() {
        for inner in view.subviews().iter() {
            // Hidden is not enough: it is drawn all the same.
            inner.setAlphaValue(0.0);
        }
        return;
    }
    for v in view.subviews().iter() {
        draw_labels_once(&v);
    }
}

/// `view` over `background`, two pixels to a point, as a PNG file.
fn picture(view: &NSView, background: &NSColor, appearance: &NSAppearance) -> Result<Vec<u8>, String> {
    view.layoutSubtreeIfNeeded();
    pump_until(SETTLE, || false);
    view.layoutSubtreeIfNeeded();
    let bounds = view.bounds();
    let size = bounds.size;
    if size.width < 1.0 || size.height < 1.0 {
        return Err("the view has no size".into());
    }
    draw_labels_once(view);
    // SAFETY: no planes are passed, so AppKit allocates the bitmap itself.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            pixels(size.width),
            pixels(size.height),
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
    .ok_or("no bitmap could be made")?;
    // The bitmap's size in points, so that it is drawn at two pixels each.
    rep.setSize(size);
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).ok_or("the bitmap has no context")?;
    let draw = RcBlock::new(|| {
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        background.setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), size));
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    });
    appearance.performAsCurrentDrawingAppearance(&draw);
    let none = NSDictionary::<NSString, AnyObject>::new();
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &none) };
    png.map(|d| d.to_vec()).ok_or("the bitmap could not be written as PNG".into())
}
