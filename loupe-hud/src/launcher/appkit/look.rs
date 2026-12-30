//! `loupe-launcher --render FOLDER` and `--timings`: the panel over the real
//! index, typed into as a person types and drawn into PNG files, or
//! measured, with no window shown. What is drawn and measured is
//! [`crate::launcher::look`]'s, as it was of the Swift launcher.
//!
//! [`Held`] is the launcher as `run` makes it, except that the panel is held
//! back ([`Showing::HeldBack`]), nothing opens, the record of uses is read
//! and never written, no hotkey is bound and no snapping starts.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send, sel, Encode, Encoding, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSColorSpace, NSEvent,
    NSEventModifierFlags, NSEventType, NSGraphicsContext, NSTableView, NSTextField, NSTextInputClient, NSTextView, NSView,
};
use objc2_foundation::{
    NSBundle, NSDate, NSDefaultRunLoopMode, NSDictionary, NSNumber, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
use objc2_quartz_core::{CALayer, CATransaction};

use super::panel::{bitmap, look_key, LauncherPanel, Showing};
use super::{live, now, pointer_and_screens, preload_icons, start_live, uptime, AppKitShell, Controller, Live};
use crate::launcher::app::{Shell, BUNDLE_ID};
use crate::launcher::app_index::{candidates, AppIndex, InfoPlistFiles};
use crate::launcher::look::{timing_line, Shot, Then, COMPOSITED, SHOTS, STAGED, TIMED};
use crate::launcher::matcher::{self, Candidate, Defaults};
use crate::launcher::panel::{AppOpener, PanelWindow, MAX_ROWS};
use crate::launcher::snap_layout::Rect;
use crate::platform::checks::pump_until;
use crate::platform::defaults::UserDefaults;
use crate::platform::launcher::{running_apps, FinderNames};

/// Between a change and its picture.
const SETTLE: Duration = Duration::from_millis(400);
/// For Spotlight, and for the icons after it.
const LOAD_LIMIT: Duration = Duration::from_secs(30);
/// A run still going then is stuck.
const RUN_LIMIT: Duration = Duration::from_secs(240);

/// Nothing opens.
struct Refuse;

impl AppOpener for Refuse {
    fn open_application(&mut self, path: &str) {
        eprintln!("loupe-launcher: held back: opening {path}");
    }
}

/// The launcher's own defaults, never written.
pub(super) struct ReadOnly(UserDefaults);

impl ReadOnly {
    /// The app's domain, also for the program run outside its bundle.
    pub(super) fn new() -> Self {
        // Foundation refuses the app's own identifier as a suite, aloud.
        let own = NSBundle::mainBundle().bundleIdentifier().is_some_and(|b| b.to_string() == BUNDLE_ID);
        let suite = if own { None } else { UserDefaults::suite(BUNDLE_ID) };
        ReadOnly(suite.unwrap_or_else(UserDefaults::standard))
    }
}

impl Defaults for ReadOnly {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        Defaults::data(&self.0, key)
    }
    fn set_data(&mut self, _key: &str, _data: Vec<u8>) {}
}

/// The launcher, its panel held back.
pub(super) struct Held {
    mtm: MainThreadMarker,
    pub(super) shell: AppKitShell,
    pub(super) controller: Rc<RefCell<Controller>>,
    pub(super) index: Rc<RefCell<AppIndex>>,
    pub(super) panel: Retained<LauncherPanel>,
    pub(super) field: Retained<NSTextField>,
    pub(super) table: Retained<NSTableView>,
}

impl Held {
    pub(super) fn new(mtm: MainThreadMarker, opener: Box<dyn AppOpener>, defaults: Box<dyn Defaults>) -> Self {
        NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        look_key();
        start_live(None);
        let mut shell = AppKitShell::new(mtm, Showing::HeldBack);
        shell.wire_controller(opener, defaults);
        let Live { index, controller, .. } = live().expect("just made");
        let controller = controller.expect("just wired");
        let (panel, field, table) = {
            let c = controller.borrow();
            let w = c.window();
            (w.panel.clone(), w.field.clone(), w.table.clone())
        };
        Held { mtm, shell, controller, index, panel, field, table }
    }

    /// Spotlight's apps and every icon, as they are a moment after launch.
    fn load(&mut self) -> bool {
        self.shell.arm_icon_preload();
        self.shell.start_index();
        if !pump_until(LOAD_LIMIT, || self.index.borrow().indexed() > 0) {
            eprintln!("loupe-launcher: Spotlight gave no applications");
            return false;
        }
        let rows = self.controller.borrow().window().rows.clone();
        preload_icons(&self.index.borrow(), &rows);
        let all = self.index.borrow().candidates().len();
        if !pump_until(LOAD_LIMIT, || rows.borrow().icons.len() >= all) {
            eprintln!("loupe-launcher: the icons were not all read in time");
        }
        true
    }

    pub(super) fn show(&self) {
        let (mouse, screens, main) = pointer_and_screens(self.mtm);
        self.show_on(mouse, &screens, main);
    }

    pub(super) fn show_on(&self, mouse: (f64, f64), screens: &[Rect], main: Option<Rect>) {
        self.controller.borrow_mut().show(mouse, screens, main);
    }

    pub(super) fn hide(&self) {
        self.controller.borrow_mut().hide();
    }

    /// The field editor, there while the field has the keyboard.
    pub(super) fn editor(&self) -> Option<Retained<NSTextView>> {
        self.field.currentEditor()?.downcast::<NSTextView>().ok()
    }

    /// Typed through the field editor, a letter at a time, so that the
    /// panel's own `controlTextDidChange:` answers.
    pub(super) fn type_text(&self, text: &str) {
        let Some(editor) = self.editor() else {
            eprintln!("loupe-launcher: the field has no editor");
            return;
        };
        for c in text.chars() {
            let c = NSString::from_str(&c.to_string());
            unsafe { editor.insertText_replacementRange(&c, editor.selectedRange()) };
        }
    }

    /// An arrow, Return or Escape as the field editor hands it on.
    pub(super) fn command(&self, selector: objc2::runtime::Sel) {
        if let Some(editor) = self.editor() {
            unsafe { NSTextInputClient::doCommandBySelector(&*editor, selector) };
        }
    }

    /// A key going down, handed to the panel itself, in this process only, as
    /// NSApplication hands on the keyboard's.
    pub(super) fn press(&self, characters: &str, key_code: u16, flags: NSEventModifierFlags) {
        let s = NSString::from_str(characters);
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            flags,
            uptime(),
            self.panel.windowNumber(),
            None,
            &s,
            &s,
            false,
            key_code,
        );
        if let Some(e) = e {
            self.panel.sendEvent(&e);
        }
    }

    /// The mouse button down and up on `row`, in this process only. The down
    /// goes to the view under the pointer, since a window that is not on
    /// screen passes no press on; the up waits in the program's own queue,
    /// where the table looks for it.
    pub(super) fn click(&self, row: usize) {
        let r = self.table.rectOfRow(row as isize);
        let middle = NSPoint::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
        let p = self.table.convertPoint_toView(middle, None);
        let event = |kind| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, p, NSEventModifierFlags::empty(), uptime(), self.panel.windowNumber(), None, 0, 1, 1.0,
            )
        };
        if let (Some(down), Some(up)) = (event(NSEventType::LeftMouseDown), event(NSEventType::LeftMouseUp)) {
            let Some(under) = self.content().hitTest(p) else { return };
            NSApplication::sharedApplication(self.mtm).postEvent_atStart(&up, true);
            under.mouseDown(&down);
        }
    }

    fn content(&self) -> Retained<NSView> {
        self.panel.contentView().expect("the panel has a content view")
    }

    /// A pointer resting on `row`: moved events handed to the panel itself,
    /// in this process only; the pointer does not move.
    fn rest(&self, row: usize) {
        let r = self.table.rectOfRow(row as isize);
        let middle = NSPoint::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
        let p = self.table.convertPoint_toView(middle, None);
        for d in 0..3 {
            let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::MouseMoved,
                NSPoint::new(p.x + d as f64, p.y),
                NSEventModifierFlags::empty(),
                uptime(),
                self.panel.windowNumber(),
                None,
                0,
                0,
                0.0,
            );
            if let Some(e) = e {
                self.panel.sendEvent(&e);
                self.table.mouseMoved(&e);
            }
        }
    }
}

/// Ends a run that is stuck.
pub(super) fn guard() {
    std::thread::spawn(|| {
        std::thread::sleep(RUN_LIMIT);
        eprintln!("loupe-launcher: not finished in {} seconds", RUN_LIMIT.as_secs());
        std::process::exit(3);
    });
}

pub(super) fn appearance(dark: bool) -> Retained<NSAppearance> {
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    NSAppearance::appearanceNamed(name).expect("AppKit has both appearances")
}

// MARK: - The pictures

/// Draws every picture into `folder` and prints each file. The exit code: 0,
/// or 1 when one could not be drawn or written.
pub fn render(folder: &Path) -> i32 {
    guard();
    let mtm = MainThreadMarker::new().expect("main thread");
    let composited = folder.join(COMPOSITED);
    if let Err(e) = std::fs::create_dir_all(&composited) {
        eprintln!("loupe-launcher: {}: {e}", composited.display());
        return 1;
    }
    let mut held = Held::new(mtm, Box::new(Refuse), Box::new(ReadOnly::new()));
    if !held.load() {
        return 1;
    }
    let mut failed = false;
    if let Err(e) = std::fs::write(folder.join("index.tsv"), index_table(&held)) {
        eprintln!("loupe-launcher: index.tsv: {e}");
        failed = true;
    }
    for layers in [false, true] {
        for dark in [false, true] {
            let look = appearance(dark);
            NSApplication::sharedApplication(mtm).setAppearance(Some(&look));
            for shot in SHOTS {
                let path = if layers { &composited } else { folder }.join(shot.file_name(dark));
                match held.picture(&shot, &look, layers).and_then(|png| std::fs::write(&path, png).map_err(|e| e.to_string())) {
                    Ok(()) => println!("{}", path.display()),
                    Err(e) => {
                        eprintln!("loupe-launcher: {}: {e}", path.display());
                        failed = true;
                    }
                }
            }
        }
    }
    if held.panel.isVisible() {
        eprintln!("loupe-launcher: the panel came on screen");
        failed = true;
    }
    i32::from(failed)
}

/// The index as the launcher holds it: each app in order, its recency, and
/// whether it runs.
fn index_table(held: &Held) -> String {
    let index = held.index.borrow();
    let c = held.controller.borrow();
    let mut s = String::from("order\tname\tbonus\trunning\tpath\n");
    for (i, a) in index.candidates().iter().enumerate() {
        let running = u8::from(index.running().contains(&a.path));
        s += &format!("{i}\t{}\t{}\t{running}\t{}\n", a.name, c.frecency().bonus(&a.path, now()), a.path);
    }
    s
}

impl Held {
    fn picture(&self, shot: &Shot, look: &NSAppearance, layers: bool) -> Result<Vec<u8>, String> {
        if shot.then == Then::Staged {
            let mut index = self.index.borrow_mut();
            let staged = index.candidates().iter().cloned().chain([Candidate::new(STAGED.0, STAGED.1)]).collect();
            index.indexed_built(staged, &[]);
        }
        self.show();
        self.type_text(shot.query);
        for _ in 0..shot.down {
            self.command(sel!(moveDown:));
        }
        if shot.then == Then::SelectAll {
            if let Some(e) = self.editor() {
                unsafe { e.selectAll(None) };
            }
        }
        pump_until(SETTLE, || false);
        if let Some(row) = shot.pointer {
            self.rest(row);
            pump_until(SETTLE, || false);
        }
        let view = self.content();
        let drawn = if layers { composite(&view, look) } else { draw(&view, look) };
        self.hide();
        if shot.then == Then::Staged {
            let mut index = self.index.borrow_mut();
            let rest = index.candidates().iter().filter(|c| c.name != STAGED.0).cloned().collect();
            index.indexed_built(rest, &running_apps());
        }
        drawn
    }
}

fn png(rep: &NSBitmapImageRep) -> Result<Vec<u8>, String> {
    let none = NSDictionary::<NSString, AnyObject>::new();
    let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &none) };
    data.map(|d| d.to_vec()).ok_or("the bitmap could not be written as PNG".into())
}

/// A bitmap of two pixels to a point.
fn bitmap_of(size: NSSize) -> Result<Retained<NSBitmapImageRep>, String> {
    let rep = bitmap((size.width * 2.0) as isize, (size.height * 2.0) as isize).ok_or("no bitmap could be made")?;
    rep.setSize(size);
    Ok(rep)
}

/// `view` over the window's background color, as its views draw it. The
/// blur behind the panel is that plain color.
fn draw(view: &NSView, look: &NSAppearance) -> Result<Vec<u8>, String> {
    view.layoutSubtreeIfNeeded();
    let bounds = view.bounds();
    let rep = bitmap_of(bounds.size)?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep).ok_or("the bitmap has no context")?;
    let block = RcBlock::new(|| {
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        NSColor::windowBackgroundColor().setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), bounds.size));
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    });
    look.performAsCurrentDrawingAppearance(&block);
    png(&rep)
}

/// `MTLRegion`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Region([usize; 6]);

// SAFETY: two C structs of three NSUIntegers each.
unsafe impl Encode for Region {
    const ENCODING: Encoding = {
        const TRIPLE: Encoding = Encoding::Struct("?", &[usize::ENCODING, usize::ENCODING, usize::ENCODING]);
        Encoding::Struct("?", &[TRIPLE, TRIPLE])
    };
}

/// `MTLCreateSystemDefaultDevice()`, from the Metal that QuartzCore loads;
/// looked up here so that the launcher does not link it.
fn metal_device() -> Option<Retained<AnyObject>> {
    let f = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"MTLCreateSystemDefaultDevice".as_ptr()) };
    if f.is_null() {
        return None;
    }
    // SAFETY: the C function takes nothing and returns a retained object.
    unsafe {
        let make = std::mem::transmute::<*mut c_void, extern "C" fn() -> *mut AnyObject>(f);
        Retained::from_raw(make())
    }
}

/// `view`'s layers composited by Core Animation into a texture, as the
/// window server composites them: the corners, the selection's own layer.
fn composite(view: &NSView, look: &NSAppearance) -> Result<Vec<u8>, String> {
    let layer = view.layer().ok_or("the panel has no layer")?;
    let device = metal_device().ok_or("no Metal device")?;
    view.layoutSubtreeIfNeeded();
    view.displayIfNeeded();
    CATransaction::flush();
    let size = view.bounds().size;
    let (w, h) = ((size.width * 2.0) as usize, (size.height * 2.0) as usize);
    let pixels = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w as f64, h as f64));
    let mut bytes = vec![0u8; w * h * 4];
    // SAFETY: each message is Metal's or Core Animation's documented one,
    // with the types of its declaration; `getBytes` writes w * h * 4 bytes.
    unsafe {
        let descriptor: Retained<AnyObject> = msg_send![class!(MTLTextureDescriptor),
            texture2DDescriptorWithPixelFormat: 80usize, width: w, height: h, mipmapped: false];
        let _: () = msg_send![&descriptor, setUsage: 5usize];
        let _: () = msg_send![&descriptor, setStorageMode: 0usize];
        let texture: Option<Retained<AnyObject>> = msg_send![&device, newTextureWithDescriptor: &*descriptor];
        let texture = texture.ok_or("no texture could be made")?;
        let srgb: *mut c_void = msg_send![&NSColorSpace::sRGBColorSpace(), CGColorSpace];
        let options: Retained<NSDictionary> = msg_send![class!(NSDictionary),
            dictionaryWithObject: srgb as *mut AnyObject, forKey: &*NSString::from_str("kCARendererColorSpace")];
        let renderer = AnyClass::get(c"CARenderer").ok_or("no CARenderer")?;
        let renderer: Retained<AnyObject> = msg_send![renderer, rendererWithMTLTexture: &*texture, options: &*options];
        let (root, holder) = (CALayer::new(), CALayer::new());
        root.setFrame(pixels);
        let paint = RcBlock::new(|| root.setBackgroundColor(Some(&NSColor::windowBackgroundColor().CGColor())));
        look.performAsCurrentDrawingAppearance(&paint);
        holder.setAnchorPoint(NSPoint::new(0.0, 0.0));
        holder.setBounds(view.bounds());
        let _: () = msg_send![&holder, setValue: &*NSNumber::new_f64(2.0), forKeyPath: &*NSString::from_str("transform.scale")];
        let parent = layer.superlayer();
        let at = parent.as_ref().and_then(|p| p.sublayers()).and_then(|all| all.iter().position(|l| *l == *layer));
        root.addSublayer(&holder);
        holder.addSublayer(&layer);
        let _: () = msg_send![&renderer, setLayer: &*root];
        let _: () = msg_send![&renderer, setBounds: pixels];
        CATransaction::flush();
        for _ in 0..2 {
            let _: () = msg_send![&renderer, beginFrameAtTime: uptime(), timeStamp: std::ptr::null_mut::<c_void>()];
            let _: () = msg_send![&renderer, addUpdateRect: pixels];
            let _: () = msg_send![&renderer, render];
            let _: () = msg_send![&renderer, endFrame];
            pump_until(Duration::from_millis(100), || false);
        }
        let _: () = msg_send![&texture, getBytes: bytes.as_mut_ptr() as *mut c_void, bytesPerRow: w * 4,
            fromRegion: Region([0, 0, 0, w, h, 1]), mipmapLevel: 0usize];
        let _: () = msg_send![&renderer, setLayer: std::ptr::null_mut::<AnyObject>()];
        match (parent, at) {
            (Some(p), Some(at)) => p.insertSublayer_atIndex(&layer, at as u32),
            _ => layer.removeFromSuperlayer(),
        }
    }
    let rep = bitmap(w as isize, h as isize).ok_or("no bitmap could be made")?;
    let (row, data) = (rep.bytesPerRow() as usize, rep.bitmapData());
    // SAFETY: the bitmap holds h rows of `row` bytes, 4 bytes a pixel. The
    // texture's first row is the picture's last, its order blue, green, red.
    unsafe {
        for y in 0..h {
            for x in 0..w {
                let from = ((h - 1 - y) * w + x) * 4;
                let to = data.add(y * row + x * 4);
                for (i, c) in [2, 1, 0, 3].into_iter().enumerate() {
                    *to.add(i) = bytes[from + c];
                }
            }
        }
    }
    let tagged = rep.bitmapImageRepByRetaggingWithColorSpace(&NSColorSpace::sRGBColorSpace());
    png(tagged.as_deref().unwrap_or(&rep))
}

// MARK: - The timings

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn report(name: String, times: Vec<f64>) {
    println!("{}", timing_line(&name, &times));
}

fn timed(n: usize, mut f: impl FnMut()) -> Vec<f64> {
    (0..n)
        .map(|_| {
            objc2::rc::autoreleasepool(|_| {
                let t = Instant::now();
                f();
                ms(t)
            })
        })
        .collect()
}

/// Measures what the Swift reference measured, line for line.
pub fn timings() -> i32 {
    guard();
    let mtm = MainThreadMarker::new().expect("main thread");
    let start = Instant::now();
    let mut held = Held::new(mtm, Box::new(Refuse), Box::new(ReadOnly::new()));
    println!("the panel built {:.1} ms after the first line of code", ms(start));
    if !held.load() {
        return 1;
    }
    let found = held.index.borrow().indexed();
    println!("applications: {} ({found} from Spotlight)", held.index.borrow().candidates().len());

    let paths = held.shell.spotlight.as_ref().map(|s| s.paths()).unwrap_or_default();
    report(format!("index: names and filters for {} paths Spotlight gave", paths.len()), timed(30, || {
        std::hint::black_box(candidates(&paths, &InfoPlistFiles, &FinderNames));
    }));
    let whole = (0..20)
        .map(|_| {
            *held.index.borrow_mut() = AppIndex::default();
            let t = Instant::now();
            held.shell.start_index();
            pump_until(Duration::from_secs(10), || held.index.borrow().indexed() > 0);
            ms(t)
        })
        .collect();
    report("index: whole, from start() to the merged candidates, Spotlight query included".into(), whole);

    let rank = |q: &str| {
        let (index, c) = (held.index.borrow(), held.controller.borrow());
        matcher::rank(q, index.candidates(), MAX_ROWS, |a| c.frecency().bonus(&a.path, now()))
    };
    let first = timed(1, || drop(rank(TIMED[0])));
    println!("the first match: {:.4} ms", first[0]);
    for q in TIMED {
        let n = rank(q).len();
        report(format!("match \"{q}\" ({} letters, {n} rows, recency included)", q.len()), timed(200, || {
            std::hint::black_box(rank(q));
        }));
    }

    held.show();
    let content = held.content();
    let lay = |rows: &[Candidate]| {
        held.controller.borrow_mut().window_mut().show_rows(rows, (!rows.is_empty()).then_some(0));
        content.layoutSubtreeIfNeeded();
    };
    // No longer than asked, which `pump_until` may overrun: after a longer
    // rest the processor is slower to its next work.
    let moment = || {
        let until = NSDate::dateWithTimeIntervalSinceNow(0.005);
        while until.timeIntervalSinceNow() > 0.0 {
            NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
        }
    };
    for q in TIMED {
        let all = rank(q);
        let (mut laid, mut painted) = (vec![], vec![]);
        for _ in 0..200 {
            // From the panel with no rows, the most a keystroke changes.
            lay(&[]);
            moment();
            laid.extend(timed(1, || lay(&all)));
            let Ok(rep) = bitmap_of(content.bounds().size) else { return 1 };
            painted.extend(timed(1, || content.cacheDisplayInRect_toBitmapImageRep(content.bounds(), &rep)));
        }
        report(format!("after a 5 ms pause: lay out \"{q}\" ({} rows) from no rows: reload, select, resize, views laid out", all.len()), laid);
        report(format!("draw \"{q}\" ({} rows) into a bitmap at 2x (cacheDisplay)", all.len()), painted);
    }
    for q in TIMED {
        let all = rank(q);
        lay(&[]);
        pump_until(SETTLE, || false);
        let laid = (0..200)
            .map(|_| {
                lay(&[]);
                timed(1, || lay(&all))[0]
            })
            .collect();
        report(format!("back to back: lay out \"{q}\" ({} rows) from no rows", all.len()), laid);
    }
    let Some(editor) = held.editor() else { return 1 };
    let put = |text: &str| unsafe { editor.insertText_replacementRange(&NSString::from_str(text), editor.selectedRange()) };
    for q in TIMED {
        let (but_last, last) = q.split_at(q.len() - 1);
        let whole = (0..200)
            .map(|_| {
                unsafe { editor.selectAll(None) };
                put(but_last);
                content.layoutSubtreeIfNeeded();
                moment();
                timed(1, || {
                    put(last);
                    content.layoutSubtreeIfNeeded();
                })[0]
            })
            .collect();
        let n = held.controller.borrow().results().len();
        report(format!("keystroke completing \"{q}\" ({n} rows): field, match, rows, layout; not drawn"), whole);
    }
    held.hide();
    let shown = (0..40)
        .map(|_| {
            let t = timed(1, || held.show());
            held.hide();
            t[0]
        })
        .collect();
    report("show(): the panel emptied and placed, up to the order-front held back here".into(), shown);
    0
}
