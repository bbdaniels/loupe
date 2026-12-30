//! The launcher's NSPanel, built by hand from the values in
//! [`crate::launcher::panel`], as LauncherPanel.swift's `build()` and
//! `makeCell` build it. [`AppKitPanel`] is the real
//! [`PanelWindow`]; [`PanelTarget`] is the field's, the table's and the
//! window's delegate, the table's data source and its click target, and
//! hands each event to the controller through a [`PanelEvent`].
//!
//! Swift's controller is all of these at once. Here the controller is
//! plain code, so the target holds only what the data source reads (the
//! rows, their icons and the index) and a callback for the rest. The
//! callback borrows the controller with `try_borrow_mut`: AppKit sends
//! `windowDidResignKey:` from inside `orderOut:`, that is from inside the
//! controller's own `hide`, and the controller is already hiding then.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBitmapImageRep, NSBox, NSBoxType, NSColor, NSControl,
    NSControlTextEditingDelegate, NSDeviceRGBColorSpace, NSFocusRingType, NSFont, NSFontWeightLight,
    NSGraphicsContext, NSImage, NSImageView, NSPanel, NSScrollElasticity, NSScrollView, NSTableCellView,
    NSTableColumn, NSTableRowView, NSTableView, NSTableViewDataSource, NSTableViewDelegate,
    NSTableViewSelectionHighlightStyle, NSTableViewStyle, NSTextAlignment, NSTextField, NSTextFieldDelegate,
    NSTextView, NSUserInterfaceItemIdentification, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowDelegate, NSWindowLevel, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSIndexSet, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::launcher::app_index::AppIndex;
use crate::launcher::matcher::{self, Candidate};
use crate::launcher::panel::{self as plain, Key, PanelWindow};
use crate::launcher::snap_layout::Rect;

fn ns_rect(r: Rect) -> NSRect {
    NSRect::new(NSPoint::new(r.x, r.y), NSSize::new(r.width, r.height))
}

fn rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

define_class!(
    // `LauncherPanel`: takes the keyboard without activating the launcher,
    // so the app Ben was in stays frontmost until he picks another.
    #[unsafe(super(NSPanel, objc2_app_kit::NSWindow, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeLauncherPanel"]
    pub struct LauncherPanel;

    impl LauncherPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }
    }
);

define_class!(
    // `RowView`: the row's selection stays blue while the search field,
    // not the table, has the keyboard.
    #[unsafe(super(NSTableRowView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeLauncherRowView"]
    pub struct RowView;

    impl RowView {
        #[unsafe(method(isEmphasized))]
        fn is_emphasized(&self) -> bool {
            true
        }

        #[unsafe(method(setEmphasized:))]
        fn set_emphasized(&self, _emphasized: bool) {}
    }
);

/// Whether the panel may come on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Showing {
    OnScreen,
    /// Never: for `--render`, `--timings` and `--selftest`. `show` does all
    /// but order the panel in.
    HeldBack,
}

/// The panel answers that it is key though it is never shown, so that its
/// field draws the insertion point and the selection as on screen. Only in
/// a run that holds it back.
pub fn look_key() {
    extern "C-unwind" fn yes(_this: &AnyObject, _cmd: Sel) -> Bool {
        Bool::YES
    }
    let imp: extern "C-unwind" fn(&AnyObject, Sel) -> Bool = yes;
    let class = LauncherPanel::class();
    for name in [
        c"isKeyWindow", c"hasKeyAppearance", c"hasMainAppearance", c"_hasActiveAppearance", c"_hasKeyAppearance", c"_hasActiveControls",
    ] {
        let sel = Sel::register(name);
        if class.instance_method(sel).is_some() {
            // SAFETY: each is a getter of a BOOL ("B@:") that the class
            // already answers, and `yes` has that signature.
            unsafe {
                objc2::ffi::class_replaceMethod(
                    class as *const AnyClass as *mut AnyClass,
                    sel,
                    std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(imp),
                    c"B@:".as_ptr(),
                )
            };
        }
    }
}

impl RowView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// What the rows show: the results, and each app's icon once read.
#[derive(Default)]
pub struct Rows {
    pub rows: Vec<Candidate>,
    pub icons: HashMap<String, Retained<NSImage>>,
}

/// What the target hands on to the controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    /// `controlTextDidChange:` from the field.
    TextChanged,
    /// The field editor's command; the answer is whether it was taken.
    Command(Key),
    /// The table's action.
    Clicked,
    /// `windowDidResignKey:`.
    ResignedKey,
}

pub type Events = Rc<dyn Fn(PanelEvent) -> bool>;

pub struct TargetIvars {
    rows: Rc<RefCell<Rows>>,
    index: Rc<RefCell<AppIndex>>,
    field: RefCell<Option<Retained<NSTextField>>>,
    events: RefCell<Option<Events>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeLauncherPanelTarget"]
    #[ivars = TargetIvars]
    pub struct PanelTarget;

    unsafe impl NSObjectProtocol for PanelTarget {}

    unsafe impl NSControlTextEditingDelegate for PanelTarget {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, n: &NSNotification) {
            // Only the field has this target as its delegate; checked all
            // the same, as the table's cells are text fields too.
            let from_field = match (n.object(), self.ivars().field.borrow().as_ref()) {
                (Some(o), Some(f)) => std::ptr::eq(&*o as *const AnyObject, &**f as *const NSTextField as *const AnyObject),
                _ => false,
            };
            if from_field {
                self.send(PanelEvent::TextChanged);
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _text_view: &NSTextView, selector: Sel) -> bool {
            match plain::key_for_selector(&selector.name().to_string_lossy()) {
                Key::Other => false,
                key => self.send(PanelEvent::Command(key)),
            }
        }
    }

    unsafe impl NSTextFieldDelegate for PanelTarget {}

    unsafe impl NSTableViewDataSource for PanelTarget {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> isize {
            self.ivars().rows.borrow().rows.len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for PanelTarget {
        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view(&self, _table: &NSTableView, _row: isize) -> Option<Retained<NSTableRowView>> {
            Some(Retained::into_super(RowView::new(self.mtm())))
        }

        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(&self, table: &NSTableView, _column: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            self.cell(table, row).map(|cell| Retained::into_super(cell))
        }
    }

    unsafe impl NSWindowDelegate for PanelTarget {
        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _n: &NSNotification) {
            self.send(PanelEvent::ResignedKey);
        }
    }

    impl PanelTarget {
        #[unsafe(method(clicked:))]
        fn clicked(&self, _sender: Option<&AnyObject>) {
            self.send(PanelEvent::Clicked);
        }
    }
);

impl PanelTarget {
    fn new(mtm: MainThreadMarker, rows: Rc<RefCell<Rows>>, index: Rc<RefCell<AppIndex>>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            rows,
            index,
            field: RefCell::new(None),
            events: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn send(&self, event: PanelEvent) -> bool {
        // The callback is cloned out first: it may reach AppKit, which may
        // call this target again.
        let events = self.ivars().events.borrow().clone();
        events.is_some_and(|f| f(event))
    }

    /// `tableView(_:viewFor:row:)`. Swift indexes `results[row]` and would
    /// trap past the end; a row AppKit asks for that is not there gets no
    /// view here.
    pub fn cell(&self, table: &NSTableView, row: isize) -> Option<Retained<NSTableCellView>> {
        let mtm = self.mtm();
        let id = NSString::from_str(plain::CELL_IDENTIFIER);
        let reused = unsafe { table.makeViewWithIdentifier_owner(&id, None) }.and_then(|v| v.downcast::<NSTableCellView>().ok());
        let cell = reused.unwrap_or_else(|| make_cell(mtm, &id));
        let (name, path) = {
            let rows = self.ivars().rows.borrow();
            let c = rows.rows.get(usize::try_from(row).ok()?)?;
            (c.name.clone(), c.path.clone())
        };
        let label = plain::running_label(&self.ivars().index.borrow(), &path);
        if let Some(f) = unsafe { cell.textField() } {
            f.setStringValue(&NSString::from_str(&name));
        }
        let image = self.icon(&path);
        if let Some(v) = unsafe { cell.imageView() } {
            v.setImage(Some(&image));
        }
        if let Some(state) = cell.viewWithTag(plain::STATE_TAG).and_then(|v| v.downcast::<NSTextField>().ok()) {
            state.setStringValue(&NSString::from_str(label));
        }
        Some(cell)
    }

    /// Each app's icon, read from its bundle the first time it is shown.
    fn icon(&self, path: &str) -> Retained<NSImage> {
        if let Some(cached) = self.ivars().rows.borrow().icons.get(path) {
            return cached.clone();
        }
        let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
        image.setSize(NSSize::new(plain::ICON_POINTS, plain::ICON_POINTS));
        self.ivars().rows.borrow_mut().icons.insert(path.to_string(), image.clone());
        image
    }
}

/// `makeCell`.
fn make_cell(mtm: MainThreadMarker, id: &NSString) -> Retained<NSTableCellView> {
    let frames = plain::cell_frames();
    let cell = NSTableCellView::new(mtm);
    cell.setIdentifier(Some(id));
    let image = NSImageView::initWithFrame(NSImageView::alloc(mtm), ns_rect(frames.image));
    let name = NSTextField::labelWithString(&NSString::new(), mtm);
    name.setFont(Some(&NSFont::systemFontOfSize(plain::NAME_FONT_SIZE)));
    name.setFrame(ns_rect(frames.name));
    name.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    let state = NSTextField::labelWithString(&NSString::new(), mtm);
    state.setTag(plain::STATE_TAG);
    state.setFont(Some(&NSFont::systemFontOfSize(plain::STATE_FONT_SIZE)));
    state.setTextColor(Some(&NSColor::secondaryLabelColor()));
    state.setAlignment(NSTextAlignment::Right);
    state.setFrame(ns_rect(frames.state));
    state.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    cell.addSubview(&image);
    cell.addSubview(&name);
    cell.addSubview(&state);
    unsafe {
        cell.setImageView(Some(&image));
        cell.setTextField(Some(&name));
    }
    cell
}

/// An icon drawn once at the row's size, so the first row that shows it
/// draws a ready bitmap (`preloadIcons`' per-path work, run off the main
/// thread there and here). When the bitmap or its context cannot be made,
/// the icon as read.
pub fn ready_icon(path: &str) -> Retained<NSImage> {
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    image.setSize(NSSize::new(plain::ICON_POINTS, plain::ICON_POINTS));
    let px = plain::ICON_PIXELS;
    let Some(rep) = bitmap(px, px) else { return image };
    let Some(context) = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep) else { return image };
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    image.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(px as f64, px as f64)));
    NSGraphicsContext::restoreGraphicsState_class();
    let ready = NSImage::initWithSize(NSImage::alloc(), NSSize::new(plain::ICON_POINTS, plain::ICON_POINTS));
    ready.addRepresentation(&rep);
    ready
}

/// An empty bitmap of 8 bit RGBA in the device's colors.
pub fn bitmap(wide: isize, high: isize) -> Option<Retained<NSBitmapImageRep>> {
    // SAFETY: no planes are passed, so AppKit allocates the bitmap itself.
    unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            wide,
            high,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }
}

/// The panel and its views, kept for the program's life.
pub struct AppKitPanel {
    pub panel: Retained<LauncherPanel>,
    pub field: Retained<NSTextField>,
    pub table: Retained<NSTableView>,
    pub scroll: Retained<NSScrollView>,
    pub divider: Retained<NSBox>,
    pub target: Retained<PanelTarget>,
    pub rows: Rc<RefCell<Rows>>,
    showing: Showing,
}

impl AppKitPanel {
    /// `init` and `build()`. The panel is ordered in once off screen at
    /// alpha 0 and out again, and [`plain::WARM_UP_QUERY`] ranked once, as
    /// Swift does at every launch; not when it is held back, since that puts
    /// a window on screen, if an invisible one.
    pub fn build(mtm: MainThreadMarker, index: Rc<RefCell<AppIndex>>, showing: Showing) -> Self {
        let rows = Rc::new(RefCell::new(Rows::default()));
        let target = PanelTarget::new(mtm, rows.clone(), index.clone());
        let panel: Retained<LauncherPanel> = unsafe {
            msg_send![
                LauncherPanel::alloc(mtm),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(plain::WIDTH, plain::FIELD_HEIGHT)),
                styleMask: NSWindowStyleMask(plain::STYLE_MASK),
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        panel.setLevel(plain::LEVEL as NSWindowLevel);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(NSWindowCollectionBehavior(plain::COLLECTION_BEHAVIOR));
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        let effect = NSVisualEffectView::new(mtm);
        effect.setMaterial(NSVisualEffectMaterial::Popover);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        if let Some(layer) = effect.layer() {
            layer.setCornerRadius(plain::CORNER_RADIUS);
            layer.setMasksToBounds(true);
        }
        panel.setContentView(Some(&effect));

        let field = NSTextField::new(mtm);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&NSFont::systemFontOfSize_weight(plain::FIELD_FONT_SIZE, unsafe { NSFontWeightLight })));
        field.setPlaceholderString(Some(&NSString::from_str(plain::PLACEHOLDER)));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*target))) };
        if let Some(cell) = field.cell() {
            cell.setUsesSingleLineMode(true);
            cell.setWraps(false);
            cell.setScrollable(true);
        }
        effect.addSubview(&field);
        *target.ivars().field.borrow_mut() = Some(field.clone());

        let divider = NSBox::new(mtm);
        divider.setBoxType(NSBoxType::Separator);
        effect.addSubview(&divider);

        let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &NSString::from_str(plain::COLUMN_IDENTIFIER));
        column.setWidth(plain::COLUMN_WIDTH);
        let table = NSTableView::new(mtm);
        table.addTableColumn(&column);
        table.setHeaderView(None);
        table.setRowHeight(plain::ROW_HEIGHT);
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        table.setBackgroundColor(&NSColor::clearColor());
        table.setStyle(NSTableViewStyle::Plain);
        table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::Regular);
        table.setRefusesFirstResponder(true);
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*target)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*target)));
            table.setTarget(Some(&target));
            table.setAction(Some(sel!(clicked:)));
        }
        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&table));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(false);
        scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        effect.addSubview(&scroll);

        let this = Self { panel, field, table, scroll, divider, target, rows, showing };
        this.layout(0);
        if showing == Showing::OnScreen {
            // Warm the window server and the drawing path once, off screen
            // and invisible, so the first hotkey costs no more than the others.
            this.panel.setAlphaValue(0.0);
            this.panel.setFrameOrigin(NSPoint::new(plain::WARM_UP_ORIGIN.0, plain::WARM_UP_ORIGIN.1));
            this.panel.orderFrontRegardless();
            this.panel.displayIfNeeded();
            this.panel.orderOut(None);
            let _ = matcher::rank(plain::WARM_UP_QUERY, index.borrow().candidates(), matcher::DEFAULT_LIMIT, |_| 0);
        }
        this
    }

    /// Where the controller's events go.
    pub fn set_events(&self, events: Events) {
        *self.target.ivars().events.borrow_mut() = Some(events);
    }

    pub fn query(&self) -> String {
        self.field.stringValue().to_string()
    }

    /// `layout(rows:)`: the height for `rows`, its top edge kept.
    pub fn layout(&self, rows: usize) {
        let l = plain::layout(rows);
        if let Some(frame) = plain::resized(&rect(self.panel.frame()), l.height) {
            self.panel.setFrame_display_animate(ns_rect(frame), false, false);
        }
        self.field.setFrame(ns_rect(l.field));
        self.divider.setHidden(l.divider_hidden);
        self.divider.setFrame(ns_rect(l.divider));
        self.scroll.setFrame(ns_rect(l.scroll));
    }

    fn select_row(&self, row: usize) {
        self.table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
    }
}

impl PanelWindow for AppKitPanel {
    fn show(&mut self, top_left: Option<(f64, f64)>) {
        self.field.setStringValue(&NSString::new());
        self.rows.borrow_mut().rows.clear();
        self.table.reloadData();
        self.layout(0);
        if let Some((x, y)) = top_left {
            self.panel.setFrameTopLeftPoint(NSPoint::new(x, y));
        }
        self.panel.setAlphaValue(1.0);
        if self.showing == Showing::OnScreen {
            self.panel.makeKeyAndOrderFront(None);
        }
        self.panel.makeFirstResponder(Some(&self.field));
    }

    fn hide(&mut self) {
        self.panel.orderOut(None);
        self.panel.setAlphaValue(0.0);
    }

    fn show_rows(&mut self, rows: &[Candidate], selected: Option<usize>) {
        self.rows.borrow_mut().rows = rows.to_vec();
        self.table.reloadData();
        if let Some(row) = selected {
            self.select_row(row);
        }
        self.layout(rows.len());
        self.panel.displayIfNeeded();
    }

    fn select(&mut self, row: usize) {
        self.select_row(row);
        self.table.scrollRowToVisible(row as isize);
    }

    fn selected_row(&self) -> Option<usize> {
        usize::try_from(self.table.selectedRow()).ok()
    }
}

/// The class names, for the selftest's line.
pub fn class_names() -> [&'static str; 3] {
    [LauncherPanel::class().name().to_str().unwrap_or("?"), RowView::class().name().to_str().unwrap_or("?"), PanelTarget::class().name().to_str().unwrap_or("?")]
}
