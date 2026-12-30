//! `loupe-launcher --selftest`: the panel built and used as a person uses
//! it, held back from the screen, and each system source read once. Nothing
//! is opened, bound, moved or written: the panel here opens into a list and
//! keeps its uses in memory.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSAppearanceCustomization, NSApplication, NSApplicationWillTerminateNotification, NSColor, NSColorSpace, NSEventModifierFlags, NSScreen, NSTableCellView, NSTableViewStyle, NSTextField, NSTextInputClient,
};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSObject, NSRange, NSString};

use super::look::{appearance, guard, Held, ReadOnly};
use super::panel::{self, ready_icon, AppKitPanel, Showing};
use super::{environment, frame_rect, home, index_queue, live, ns_rect, run_shell, toggle_panel};
use crate::launcher::app::{self, BUNDLE_ID};
use crate::launcher::app_index::{self, candidates, indexed_line, AppIndex, DisplayNames, InfoPlistFiles, RunningApp};
use crate::launcher::hotkeys::{NO_ERR, SIGNATURE};
use crate::launcher::matcher::{self, Candidate, Defaults, Frecency};
use crate::launcher::panel::{self as plain, AppOpener, PanelWindow};
use crate::launcher::snap_layout::{self, Rect};
use crate::launcher::snapper::MAGNET;
use crate::launcher::Action;
use crate::platform::accessibility::{self, SystemPermissions};
use crate::platform::carbon;
use crate::platform::checks::{pump_until, Report};
use crate::platform::launcher::{self as system, FinderNames, RunningWatch, SpotlightApps, SystemSnap};
use crate::platform::timers::RunLoopTimer;
use crate::procs::{parent_watch, permission_report};

/// What the panel opened, in order.
#[derive(Clone, Default)]
struct Opened(Rc<RefCell<Vec<String>>>);

impl AppOpener for Opened {
    fn open_application(&mut self, path: &str) {
        self.0.borrow_mut().push(path.to_string());
    }
}

/// A record of uses in memory.
#[derive(Clone, Default)]
struct Memory(Rc<RefCell<HashMap<String, Vec<u8>>>>);

impl Defaults for Memory {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        self.0.borrow().get(key).cloned()
    }
    fn set_data(&mut self, key: &str, data: Vec<u8>) {
        self.0.borrow_mut().insert(key.to_string(), data);
    }
}

/// Apps to type at: plain names, two with accents, one read right to left.
fn typed_at() -> Vec<Candidate> {
    ["Mail", "Maps", "Messages", "Pokémon Café", "Éditeur", "الخرائط", "Calendar", "Cal 2", "Cal 3", "Cal 4", "Cal 5", "Cal 6", "Cal 7", "Cal 8", "Cal 9"]
        .iter()
        .map(|n| Candidate::new(n, &format!("/Applications/{n}.app")))
        .collect()
}

/// The panel used as a person uses it.
fn behavior(r: &mut Report, mtm: MainThreadMarker) {
    let (opened, memory) = (Opened::default(), Memory::default());
    let held = Held::new(mtm, Box::new(opened.clone()), Box::new(memory.clone()));
    let mail = RunningApp { regular: true, bundle_path: Some("/Applications/Mail.app".into()), localized_name: None };
    held.index.borrow_mut().indexed_built(typed_at(), &[]);
    held.index.borrow_mut().running_changed(&[mail]);
    let names = || held.controller.borrow().results().iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    let shown = || held.controller.borrow().is_shown();
    let height = || held.panel.frame().size.height;
    let row = || held.table.selectedRow();
    let query = || held.field.stringValue().to_string();

    // Place: on the screen under the pointer, else the main one.
    let main = NSScreen::mainScreen(mtm).map(|s| frame_rect(s.frame())).unwrap_or(Rect::new(0.0, 0.0, 1470.0, 956.0));
    let beside = Rect::new(main.max_x(), main.y, 1920.0, 1080.0);
    let corner = || {
        let f = frame_rect(held.panel.frame());
        (f.x, f.max_y())
    };
    held.show_on((main.x + 5.0, main.y + 5.0), &[main, beside], Some(main));
    let here = corner();
    held.hide();
    held.show_on((beside.x + 5.0, beside.y + 5.0), &[main, beside], Some(main));
    let there = corner();
    r.check(
        "place",
        here == plain::top_left(&main) && there.0 == plain::top_left(&beside).0,
        format!("top left {here:?} on the main screen, {there:?} with the pointer on one to its right"),
    );
    held.hide();
    held.show_on((main.x + 5.0, main.y + 5.0), &[main], Some(main));
    let top = corner().1;
    r.check(
        "shown",
        shown() && held.editor().is_some() && height() == plain::FIELD_HEIGHT && !held.panel.isVisible(),
        format!("the field has the keyboard: {}, {} high, on screen: {}", held.editor().is_some(), height(), held.panel.isVisible()),
    );

    held.type_text("ma");
    r.check(
        "typing",
        names() == ["Mail", "Maps", "Messages", "Pokémon Café"] && row() == 0 && height() == plain::layout(4).height && corner().1 == top,
        format!("\"ma\" gives {:?}, row {}, {} high, the top edge kept: {}", names(), row(), height(), corner().1 == top),
    );
    let cell = held.table.viewAtColumn_row_makeIfNecessary(0, 0, true).and_then(|v| v.downcast::<NSTableCellView>().ok());
    let label = cell.and_then(|c| c.viewWithTag(plain::STATE_TAG)).and_then(|v| v.downcast::<NSTextField>().ok());
    let label = label.map(|l| l.stringValue().to_string()).unwrap_or_default();
    r.check("running label", label == plain::RUNNING_LABEL, format!("{label:?} for an app that runs"));
    let read_out: Option<Retained<NSArray<NSObject>>> = unsafe { msg_send![&held.table, accessibilitySelectedRows] };
    r.check(
        "voiceover",
        read_out.as_ref().is_some_and(|a| a.count() == 1),
        format!("{} selected row told", read_out.map_or(0, |a| a.count())),
    );

    for _ in 0..5 {
        held.command(sel!(moveDown:));
    }
    let last = row();
    for _ in 0..5 {
        held.command(sel!(moveUp:));
    }
    r.check("arrows", last == 3 && row() == 0 && query() == "ma", format!("five down to row {last}, five up to row {}", row()));

    held.command(sel!(moveLeft:));
    held.type_text("X");
    r.check("the field's own keys", query() == "mXa" && row() == -1, format!("left, then X: {:?}, row {}", query(), row()));

    // An accent composed: a dead key marks it, the letter then takes it.
    held.command(sel!(selectAll:));
    held.type_text("caf");
    if let Some(e) = held.editor() {
        let none = NSRange::new(isize::MAX as usize, 0);
        unsafe { e.setMarkedText_selectedRange_replacementRange(&NSString::from_str("´"), NSRange::new(1, 0), none) };
        let marked = e.hasMarkedText();
        unsafe { e.insertText_replacementRange(&NSString::from_str("é"), none) };
        r.check(
            "dead key",
            marked && query() == "café" && names() == ["Pokémon Café"],
            format!("marked {marked}, then {:?} gives {:?}", query(), names()),
        );
    }
    held.command(sel!(selectAll:));
    held.type_text("الخ");
    r.check("right to left", names() == ["الخرائط"], format!("{:?} gives {:?}", query(), names()));

    held.command(sel!(selectAll:));
    held.type_text("cal");
    let eight = names().len();
    for _ in 0..9 {
        held.command(sel!(moveDown:));
    }
    let seen = held.table.rowsInRect(held.table.visibleRect());
    r.check(
        "eight rows",
        eight == plain::MAX_ROWS && row() == 7 && seen.length == 8,
        format!("{eight} of the 9 that match, row {} selected, {} in view", row(), seen.length),
    );

    // Return opens the row the table has, whoever selected it.
    held.command(sel!(selectAll:));
    held.type_text("ma");
    held.table.selectRowIndexes_byExtendingSelection(&objc2_foundation::NSIndexSet::indexSetWithIndex(1), false);
    held.command(sel!(insertNewline:));
    let uses = Frecency::from_defaults(&memory);
    r.check(
        "return",
        *opened.0.borrow() == ["/Applications/Maps.app"] && !shown() && uses.uses().len() == 1,
        format!("opened {:?}, hidden {}, {} use kept", opened.0.borrow(), !shown(), uses.uses().len()),
    );
    held.show();
    r.check(
        "shown again",
        query().is_empty() && names().is_empty() && row() == -1 && height() == plain::FIELD_HEIGHT,
        format!("query {:?}, {} rows, {} high", query(), names().len(), height()),
    );
    held.type_text("ma");
    r.check("recency", names()[..2] == ["Maps", "Mail"], format!("the app just opened is first: {:?}", names()));

    // A click: the table selects the row under it and sends its action.
    held.table.selectRowIndexes_byExtendingSelection(&objc2_foundation::NSIndexSet::indexSetWithIndex(1), false);
    let sent = unsafe { held.table.sendAction_to(held.table.action(), held.table.target().as_deref()) };
    r.check(
        "click",
        sent && opened.0.borrow().last().is_some_and(|p| p.ends_with("/Mail.app")) && !shown(),
        format!("opened {:?}", opened.0.borrow().last()),
    );
    // The same through the panel's own events: keys, then the mouse.
    let plain_key = NSEventModifierFlags::empty();
    let arrow = NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
    held.show();
    held.press("m", 46, plain_key);
    held.press("a", 0, plain_key);
    let typed = query();
    held.press("\u{F701}", 125, arrow);
    held.press("\u{F701}", 125, arrow);
    held.press("\u{F700}", 126, arrow);
    let after_arrows = row();
    held.press("n", 45, NSEventModifierFlags::Control);
    let after_control_n = row();
    held.press("\r", 36, plain_key);
    r.check(
        "keys",
        typed == "ma" && after_arrows == 1 && after_control_n == 2 && !shown() && opened.0.borrow().len() == 3,
        format!("m, a gives {typed:?}; down, down, up: row {after_arrows}; Control-N: row {after_control_n}; Return opened {:?}", opened.0.borrow().last()),
    );
    held.show();
    held.press("m", 46, plain_key);
    held.press("\u{1B}", 53, plain_key);
    r.check("escape key", !shown(), format!("hidden {}", !shown()));
    held.show();
    held.type_text("ma");
    let third = names()[2].clone();
    held.panel.contentView().inspect(|v| v.layoutSubtreeIfNeeded());
    let before = opened.0.borrow().len();
    held.click(2);
    r.check(
        "mouse",
        !shown() && opened.0.borrow()[before..] == [format!("/Applications/{third}.app")],
        format!("pressed on {third}, opened {:?}", &opened.0.borrow()[before..]),
    );
    let count = opened.0.borrow().len();
    held.show();
    held.type_text("zzz");
    held.command(sel!(insertNewline:));
    r.check("nothing to open", shown() && opened.0.borrow().len() == count, format!("Return over no rows leaves the panel: {}", shown()));
    held.command(sel!(cancelOperation:));
    r.check("escape", !shown(), format!("hidden {}", !shown()));
    held.show();
    held.panel.resignKeyWindow();
    r.check("click outside", !shown(), format!("the panel no longer key, hidden {}", !shown()));
    toggle_panel(mtm);
    let on = shown();
    toggle_panel(mtm);
    r.check("chord", on && !shown(), format!("pressed once, shown {on}; again, hidden {}", !shown()));
    r.check(
        "focus",
        held.panel.canBecomeKeyWindow() && !held.panel.canBecomeMainWindow() && !NSApplication::sharedApplication(mtm).isActive(),
        "the panel takes the keyboard and the launcher is not made active",
    );

    // The colors follow the appearance.
    let text = |dark: bool| {
        let light = Cell::new(0.0);
        let read = block2::RcBlock::new(|| {
            let c = NSColor::secondaryLabelColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace());
            light.set(c.map_or(-1.0, |c| c.redComponent()));
        });
        held.panel.setAppearance(Some(&appearance(dark)));
        held.panel.effectiveAppearance().performAsCurrentDrawingAppearance(&read);
        light.get()
    };
    let (light, dark) = (text(false), text(true));
    r.check("appearance", light < 0.5 && dark > 0.5, format!("the label's gray is {light:.2} in light and {dark:.2} in dark"));
    r.info("main menu", if NSApplication::sharedApplication(mtm).mainMenu().is_some() { "one" } else { "none, as Swift's" });
}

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
    guard();
    let mut r = Report::default();
    behavior(&mut r, mtm);

    r.info("bundle", format!("{BUNDLE_ID} ({}) {}", app::NAME, app::SHORT_VERSION));
    r.info("permissions", permission_report::line(&SystemPermissions));
    r.info("parent", match parent_watch::parent_pid(&environment()) {
        Some(pid) => format!("LOUPE_PID {pid}: would quit when it exits"),
        None => "no LOUPE_PID: runs alone".to_string(),
    });

    // The panel, held back.
    let index = Rc::new(RefCell::new(AppIndex::default()));
    let mut window = AppKitPanel::build(mtm, index.clone(), Showing::HeldBack);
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
        use crate::launcher::snapper::SnapSystem;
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

    let uses = Frecency::from_defaults(&ReadOnly::new());
    r.info("frecency", format!("{} apps with uses in {}", uses.uses().len(), Frecency::DEFAULTS_KEY));

    launched(r, mtm)
}

/// The program itself, started as Loupe starts it, but held back: AppKit
/// calls the delegate, Spotlight fills the index, a press of the chord's hot
/// key shows and hides the panel, and it quits when Loupe does. Loupe here is
/// a `sleep` of this run's own. Ends the process.
fn launched(r: Report, mtm: MainThreadMarker) -> i32 {
    let loupe = match std::process::Command::new("/bin/sleep").arg("60").spawn() {
        Ok(child) => child,
        Err(e) => {
            println!("FAIL  launch: no /bin/sleep: {e}");
            return r.failures + 1;
        }
    };
    std::env::set_var("LOUPE_PID", loupe.id().to_string());
    let (report, stage) = (Rc::new(RefCell::new(r)), Rc::new(Cell::new(false)));
    let (last, killed) = (report.clone(), stage.clone());
    let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
        last.borrow_mut().check("quits with Loupe", killed.get(), "terminated when the process in LOUPE_PID exited");
        std::process::exit(last.borrow().failures);
    });
    let _observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationWillTerminateNotification),
            None,
            None,
            &block,
        )
    };
    let started = std::time::Instant::now();
    let loupe = RefCell::new(loupe);
    // A timer, not the main queue: the index comes through that queue, which
    // waits while one of its own jobs runs.
    let _timer = RunLoopTimer::repeating(mtm, 0.02, None, move || {
        let Some(live) = live().filter(|_| !stage.get()) else { return };
        let filled = live.index.borrow().indexed() > 0;
        if !filled && started.elapsed() < Duration::from_secs(20) {
            return;
        }
        stage.set(true);
        report.borrow_mut().check(
            "launch",
            filled,
            format!("{} applications {} ms after the start", live.index.borrow().candidates().len(), started.elapsed().as_millis()),
        );
        let shown = || live.controller.as_ref().is_some_and(|c| c.borrow().is_shown());
        // The panel's action is the center's first.
        let first = carbon::press(1, SIGNATURE);
        let on = shown();
        let second = carbon::press(1, SIGNATURE);
        report.borrow_mut().check(
            "hot key",
            first == NO_ERR && second == NO_ERR && on && !shown(),
            format!("pressed once, shown {on}; again, hidden {}; handled {first}, {second}", !shown()),
        );
        let _ = loupe.borrow_mut().kill();
        let _ = loupe.borrow_mut().wait();
    });
    run_shell(mtm, Showing::HeldBack);
    println!("FAIL  launch: the run loop ended by itself");
    1
}
