//! The Ask tab's views (slice V5), built by hand from the plain values of
//! [`crate::today::ask`]: AskTabView.swift's exchanges, oldest first, each
//! with its date and status, question, what was in front, answer and the
//! permission buttons, and the line to type a question.
//!
//! SwiftUI redraws when the session publishes its log; here the session's
//! `on_change` (slice D1) posts a read of the log to the main thread, and
//! only the exchanges that changed are drawn again, each in its place, so
//! that the scroll and a selection stay; it scrolls to the last when the last
//! changed (`onChange(of: entries.last)`). `LazyVStack` is a plain stack.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing,
    NSButton, NSCell, NSColor, NSControlTextEditingDelegate, NSLayoutAttribute, NSLayoutConstraintOrientation, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScrollView, NSStackView, NSStackViewDistribution, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSView, NSViewNoIntrinsicMetric,
};
use objc2_foundation::{NSEdgeInsets, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize, NSString};

use super::button::{hand, text_button};
use super::header::{add, app_font, clear, label, scrolling, spacer, summary};
use super::kit::{scroll_to, text_piece};
use super::markdown::{plain_text, refitted_text, stack, wide_column};
use super::today::{as_view, empty_field, row_stack, rule, scale};
use crate::askbox::ask_log::{Entry, State};
use crate::askbox::session::AskSession;
use crate::header::scale::AppFont;
use crate::terminal::agents::AgentsService;
use crate::today::ask as plain;

#[derive(Default)]
pub struct FieldIvars {
    /// The width the height was last measured at.
    width: Cell<f64>,
}

define_class!(
    // `TextField(axis: .vertical).lineLimit(1...5)`: a field that wraps its
    // text and is as high as it, up to five lines.
    #[unsafe(super(NSTextField, objc2_app_kit::NSControl, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudGrowingField"]
    #[ivars = FieldIvars]
    struct GrowingField;

    impl GrowingField {
        #[unsafe(method(intrinsicContentSize))]
        fn intrinsic_content_size(&self) -> NSSize {
            NSSize::new(unsafe { NSViewNoIntrinsicMetric }, self.fitting_height())
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            if (self.ivars().width.replace(size.width) - size.width).abs() > 0.01 {
                self.invalidateIntrinsicContentSize();
            }
        }
    }
);

impl GrowingField {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(FieldIvars::default());
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// The height of the text as typed so far, of one line at least and
    /// [`plain::INPUT_MAX_LINES`] at most.
    fn fitting_height(&self) -> f64 {
        let Some(cell) = self.cell() else { return 0.0 };
        // A copy, so that the cell being edited is left alone.
        let cell: Retained<NSCell> = unsafe { msg_send![&*cell, copy] };
        let width = match self.ivars().width.get() {
            w if w > 0.0 => w,
            _ => f64::MAX,
        };
        let height = |text: &str| {
            cell.setStringValue(&NSString::from_str(text));
            cell.cellSizeForBounds(NSRect::new(NSPoint::ZERO, NSSize::new(width, f64::MAX))).height
        };
        let most = height(&vec!["x"; plain::INPUT_MAX_LINES].join("\n"));
        height(&self.stringValue().to_string()).clamp(height("x"), most).ceil()
    }
}

/// An exchange as drawn: its date and status, question and what was in front
/// stay; the answer and the buttons under them are made again.
struct Drawn {
    entry: Entry,
    view: Retained<NSStackView>,
    meta: Retained<NSStackView>,
    /// How many of the view's first subviews stay.
    kept: usize,
}

/// What the tab reads and acts through.
pub struct AskDeps {
    pub session: Option<Arc<AskSession>>,
    pub agents: Option<Arc<AgentsService>>,
}

pub struct Ivars {
    deps: Option<AskDeps>,
    /// The exchanges last drawn, and the list and scroll view they are in.
    drawn: RefCell<Vec<Drawn>>,
    list: RefCell<Option<(Retained<NSStackView>, Retained<NSScrollView>)>>,
    body: RefCell<Option<Retained<NSStackView>>>,
    field: RefCell<Option<Retained<GrowingField>>>,
    send_button: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    // The Ask tab's controls and question field.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudAskTarget"]
    #[ivars = Ivars]
    pub struct AskTarget;

    unsafe impl NSObjectProtocol for AskTarget {}

    unsafe impl NSControlTextEditingDelegate for AskTarget {
        /// Send is off while the words are empty, and the field is as high
        /// as they are.
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _n: &NSNotification) {
            self.show_send();
            self.grow();
        }
    }

    unsafe impl NSTextFieldDelegate for AskTarget {}

    impl AskTarget {
        /// Send and the field's Return (`onSubmit(send)`).
        #[unsafe(method(send:))]
        fn send_clicked(&self, _sender: Option<&AnyObject>) {
            self.send();
        }

        #[unsafe(method(allow:))]
        fn allow_clicked(&self, sender: &NSButton) {
            self.decide(sender.tag() as _, true);
        }

        #[unsafe(method(deny:))]
        fn deny_clicked(&self, sender: &NSButton) {
            self.decide(sender.tag() as _, false);
        }
    }
);

impl AskTarget {
    fn new(mtm: MainThreadMarker, deps: Option<AskDeps>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            deps,
            drawn: RefCell::new(vec![]),
            list: RefCell::new(None),
            body: RefCell::new(None),
            field: RefCell::new(None),
            send_button: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
    }

    /// `f` on this tab, for a button it holds.
    fn action(&self, f: impl Fn(&AskTarget) + 'static) -> impl Fn() + 'static {
        let weak = Weak::from_retained(&self.retain());
        move || {
            if let Some(t) = weak.load() {
                f(&t);
            }
        }
    }

    fn open_session(&self) {
        if let Some(agents) = self.ivars().deps.as_ref().and_then(|d| d.agents.clone()) {
            agents.open_session_link(&crate::askbox::ask_box::link());
        }
    }

    /// Allow and Deny, for the request the exchange `id` waits on.
    fn decide(&self, id: i64, allow: bool) {
        let request = self.ivars().drawn.borrow().iter().find(|d| d.entry.id == id).and_then(|d| d.entry.request_id.clone());
        let session = self.ivars().deps.as_ref().and_then(|d| d.session.clone());
        if let (Some(request), Some(session)) = (request, session) {
            let _ = session.decide(&request, allow, None);
            self.refresh();
        }
    }

    fn grow(&self) {
        if let Some(f) = self.ivars().field.borrow().as_ref() {
            f.invalidateIntrinsicContentSize();
        }
    }

    fn draft(&self) -> String {
        self.ivars().field.borrow().as_ref().map(|f| f.stringValue().to_string()).unwrap_or_default()
    }

    fn show_send(&self) {
        let on = plain::words(&self.draft()).is_some();
        if let Some(b) = self.ivars().send_button.borrow().as_ref() {
            b.setEnabled(on);
        }
    }

    /// `send()`: the words to the session, typed, and the field cleared.
    fn send(&self) {
        let draft = self.draft();
        let Some(words) = plain::words(&draft) else { return };
        if let Some(session) = self.ivars().deps.as_ref().and_then(|d| d.session.clone()) {
            let _ = session.send(words, None, true, None);
        }
        if let Some(f) = self.ivars().field.borrow().as_ref() {
            empty_field(f);
        }
        self.grow();
        self.show_send();
        self.refresh();
    }

    /// The log read; drawn again when it changed.
    fn refresh(&self) {
        let Some(session) = self.ivars().deps.as_ref().and_then(|d| d.session.clone()) else { return };
        let entries = session.log().entries().to_vec();
        self.show(entries);
    }

    fn show(&self, entries: Vec<Entry>) {
        let before: Vec<Entry> = self.ivars().drawn.borrow().iter().map(|d| d.entry.clone()).collect();
        if before == entries && self.ivars().body.borrow().as_ref().is_some_and(|b| b.arrangedSubviews().count() > 0) {
            return;
        }
        self.draw(&before, &entries);
        if plain::last_changed(&before, &entries) {
            self.scroll_to_last();
        }
    }

    /// `proxy.scrollTo(entries.last?.id, anchor: .bottom)`, once laid out:
    /// the last exchange's bottom at the bottom of the view.
    fn scroll_to_last(&self) {
        crate::platform::main_thread::post_local(
            self.mtm(),
            self.action(|t| {
                let Some((list, scroll)) = t.ivars().list.borrow().clone() else { return };
                let Some(last) = t.ivars().drawn.borrow().last().map(|d| d.view.clone()) else { return };
                match scroll.window() {
                    Some(w) => w.layoutIfNeeded(),
                    None => scroll.layoutSubtreeIfNeeded(),
                }
                let r = last.convertRect_toView(last.bounds(), Some(&list));
                let bottom = if list.isFlipped() { r.origin.y + r.size.height } else { list.bounds().size.height - r.origin.y };
                scroll_to(&scroll, bottom - scroll.contentView().bounds().size.height);
            }),
        );
    }

    /// The tab was chosen: SwiftUI's AskTabView is new, so the question
    /// starts over (Send disabled with it), and its `onAppear` reads and
    /// scrolls to the last exchange.
    fn appeared(&self) {
        if let Some(f) = self.ivars().field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(plain::DRAFT_WHEN_SHOWN));
        }
        self.grow();
        self.show_send();
        self.refresh();
        self.scroll_to_last();
    }

    /// The exchanges now, over those drawn: the ones gone are taken away,
    /// the ones that changed are changed where they are, and the new ones
    /// are put at the end.
    fn draw(&self, before: &[Entry], entries: &[Entry]) {
        let Some(body) = self.ivars().body.borrow().clone() else { return };
        let mtm = self.mtm();
        if entries.is_empty() {
            clear(&body);
            self.ivars().drawn.borrow_mut().clear();
            *self.ivars().list.borrow_mut() = None;
            add(&body, &empty_view(mtm));
            return;
        }
        let list = self.ivars().list.borrow().as_ref().map(|l| l.0.clone());
        let list = list.unwrap_or_else(|| {
            clear(&body);
            let list = wide_column(mtm, plain::ENTRY_SPACING);
            let p = plain::ENTRIES_PADDING;
            list.setEdgeInsets(NSEdgeInsets { top: p, left: p, bottom: p, right: p });
            let scroll = scrolling(mtm, &list);
            add(&body, &scroll);
            *self.ivars().list.borrow_mut() = Some((list.clone(), scroll));
            list
        });
        let mut drawn = self.ivars().drawn.borrow_mut();
        let plain::Redraw { gone, kept } = plain::redraw(before, entries);
        for d in drawn.drain(..gone) {
            list.removeArrangedSubview(&d.view);
            d.view.removeFromSuperview();
        }
        for d in drawn.drain(kept..) {
            list.removeArrangedSubview(&d.view);
            d.view.removeFromSuperview();
        }
        for (i, e) in entries.iter().enumerate() {
            match drawn.get_mut(i) {
                Some(d) if d.entry == *e => {}
                Some(d) => {
                    d.entry = e.clone();
                    self.fill_entry(mtm, d);
                }
                None => {
                    let d = self.entry_row(mtm, e);
                    add(&list, &d.view);
                    drawn.push(d);
                }
            }
        }
    }

    /// `AskEntryRow`.
    fn entry_row(&self, mtm: MainThreadMarker, e: &Entry) -> Drawn {
        let k = scale();
        let view = wide_column(mtm, plain::ROW_SPACING);
        let meta = row_stack(mtm, plain::META_SPACING);
        add(&view, &meta);
        add(&view, &plain_text(mtm, &e.question, &app_font(AppFont::BodyMedium, k), &NSColor::labelColor()));
        let mut kept = 2;
        if let Some(front) = &e.in_front {
            let (font, color) = (app_font(AppFont::Caption, k), NSColor::secondaryLabelColor());
            let text = plain::in_front_text(front);
            let refit = move |width: f64| {
                let wide = |s: &str| text_piece(s, &color, &font, None).size().width;
                Retained::into_super(text_piece(&plain::two_lines(&text, width, wide), &color, &font, None))
            };
            add(&view, &refitted_text(mtm, refit));
            kept += 1;
        }
        let drawn = Drawn { entry: e.clone(), view, meta, kept };
        self.fill_entry(mtm, &drawn);
        drawn
    }

    /// The parts of an exchange that change as it is answered.
    fn fill_entry(&self, mtm: MainThreadMarker, drawn: &Drawn) {
        let k = scale();
        let (e, view, meta) = (&drawn.entry, &drawn.view, &drawn.meta);
        let caption = app_font(AppFont::Caption, k);
        clear(meta);
        add(meta, &label(mtm, &plain::asked_at_text(e.asked_at), &caption, &NSColor::secondaryLabelColor()));
        if let Some(s) = plain::status(e.state) {
            let color = if plain::status_is_failure(e.state) { NSColor::systemRedColor() } else { NSColor::systemBlueColor() };
            add(meta, &label(mtm, s, &caption, &color));
        }
        add(meta, &spacer(mtm));
        for v in view.arrangedSubviews().iter().skip(drawn.kept) {
            view.removeArrangedSubview(&v);
            v.removeFromSuperview();
        }
        let answer = plain::answer(e);
        if !answer.is_empty() {
            let color = if plain::answer_is_primary(e.state) { NSColor::labelColor() } else { NSColor::secondaryLabelColor() };
            add(view, &plain_text(mtm, &answer, &app_font(AppFont::Body, k), &color));
        }
        if plain::shows_approval(e) {
            let row = row_stack(mtm, plain::META_SPACING);
            if plain::shows_verdict(e) {
                // The entry's id, which an exchange keeps as others go.
                let allow = decide_button(mtm, plain::ALLOW_TEXT, self.any(), sel!(allow:), e.id);
                let deny = decide_button(mtm, plain::DENY_TEXT, self.any(), sel!(deny:), e.id);
                add(&row, &allow);
                add(&row, &deny);
            }
            // `.buttonStyle(.link)`: the link color, no bezel.
            let link = text_button(mtm, plain::ANSWER_IN_SESSION_TEXT, &app_font(AppFont::Small, k), &NSColor::linkColor(), self.action(|t| t.open_session()));
            hand(&link);
            add(&row, &link);
            add(&row, &spacer(mtm));
            add(view, &row);
        }
    }

    /// The question line: the field (Return sends), Send, "Open session".
    fn input_row(&self, mtm: MainThreadMarker) -> Retained<NSStackView> {
        let k = scale();
        let small = app_font(AppFont::Small, k);
        let row = row_stack(mtm, plain::INPUT_SPACING);
        row.setAlignment(NSLayoutAttribute::Bottom);
        row.setDistribution(NSStackViewDistribution::Fill);
        row.setEdgeInsets(NSEdgeInsets { top: plain::INPUT_PADDING.1, left: plain::INPUT_PADDING.0, bottom: plain::INPUT_PADDING.1, right: plain::INPUT_PADDING.0 });
        let field = GrowingField::new(mtm);
        field.setEditable(true);
        field.setSelectable(true);
        field.setPlaceholderString(Some(&NSString::from_str(plain::PLACEHOLDER)));
        field.setFont(Some(&app_font(AppFont::Body, k)));
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        field.setUsesSingleLineMode(false);
        field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        field.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
        unsafe {
            field.setDelegate(Some(ProtocolObject::from_ref(self)));
            field.setTarget(Some(self.any()));
            field.setAction(Some(sel!(send:)));
        }
        if let Some(cell) = field.cell() {
            cell.setWraps(true);
            cell.setSendsActionOnEndEditing(false);
        }
        add(&row, &field);
        let send = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(plain::SEND_TEXT), Some(self.any()), Some(sel!(send:)), mtm) };
        send.setEnabled(false);
        add(&row, &send);
        let open = text_button(mtm, plain::OPEN_SESSION_TEXT, &small, &NSColor::secondaryLabelColor(), self.action(|t| t.open_session()));
        super::hud_tip::hud_tip(mtm, &open, plain::OPEN_SESSION_TIP);
        add(&row, &open);
        *self.ivars().field.borrow_mut() = Some(field);
        *self.ivars().send_button.borrow_mut() = Some(send);
        row
    }

    /// The session's listener: each write of the log, on whatever thread
    /// wrote it, posts a read to the main thread.
    fn start_watching(&self) {
        let Some(session) = self.ivars().deps.as_ref().and_then(|d| d.session.clone()) else { return };
        session.on_change(Arc::new(|| {
            crate::platform::main_thread::post(Box::new(|| {
                if let Some(t) = ASK.with(|a| a.borrow().clone()) {
                    t.refresh();
                }
            }));
        }));
    }
}

/// Allow or Deny of the exchange `id`. The row's font does not reach a
/// bordered button, which keeps the system's.
fn decide_button(mtm: MainThreadMarker, text: &str, target: &AnyObject, action: objc2::runtime::Sel, id: i64) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(text), Some(target), Some(action), mtm) };
    b.setTag(id as isize);
    b
}

/// The text shown before anything is asked, in the middle of the tab.
fn empty_view(mtm: MainThreadMarker) -> Retained<NSStackView> {
    let s = text_piece(plain::EMPTY_TEXT, &NSColor::secondaryLabelColor(), &app_font(AppFont::Small, scale()), None);
    let style = NSMutableParagraphStyle::new();
    style.setAlignment(NSTextAlignment::Center);
    unsafe { s.addAttribute_value_range(NSParagraphStyleAttributeName, &style, NSRange::new(0, s.length())) };
    let text = super::markdown::text_field(mtm, &s, None);
    text.setSelectable(false);
    let holder = wide_column(mtm, 0.0);
    let p = plain::EMPTY_PADDING;
    holder.setEdgeInsets(NSEdgeInsets { top: p, left: p, bottom: p, right: p });
    add(&holder, &spacer(mtm));
    add(&holder, &text);
    add(&holder, &spacer(mtm));
    holder.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
    holder
}

/// The tab's root: the exchanges (or the empty text), the divider, the
/// question line.
fn root(mtm: MainThreadMarker, target: &AskTarget) -> Retained<NSView> {
    let root = stack(mtm, true, 0.0);
    root.setAlignment(NSLayoutAttribute::Width);
    let body = stack(mtm, true, 0.0);
    body.setAlignment(NSLayoutAttribute::Width);
    body.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
    add(&root, &body);
    add(&root, &rule(mtm, plain::DIVIDER_OPACITY));
    add(&root, &target.input_row(mtm));
    *target.ivars().body.borrow_mut() = Some(body);
    let entries: Vec<Entry> = target.ivars().drawn.take().into_iter().map(|d| d.entry).collect();
    *target.ivars().list.borrow_mut() = None;
    target.draw(&[], &entries);
    as_view(&root)
}

// MARK: - The tab's entry points

thread_local! {
    static ASK: RefCell<Option<Retained<AskTarget>>> = const { RefCell::new(None) };
}

/// The Ask tab, wired to the session box's session: built once with the
/// panel and its log read again each time the session writes it.
pub fn ask_view(mtm: MainThreadMarker, deps: AskDeps) -> Retained<NSView> {
    let target = AskTarget::new(mtm, Some(deps));
    let view = root(mtm, &target);
    target.refresh();
    target.start_watching();
    ASK.with(|a| *a.borrow_mut() = Some(target));
    view
}

/// The panel's font scale changed: the tab built again at it, the draft
/// kept (the header puts the keyboard and the scroll back).
pub(super) fn rescaled(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    let t = ASK.with(|a| a.borrow().clone())?;
    let draft = t.ivars().field.borrow().as_ref().map(|f| f.stringValue());
    let view = root(mtm, &t);
    if let (Some(draft), Some(f)) = (draft, t.ivars().field.borrow().as_ref()) {
        f.setStringValue(&draft);
    }
    t.grow();
    t.show_send();
    Some(view)
}

/// The tab was chosen.
pub fn appeared() {
    if let Some(t) = ASK.with(|a| a.borrow().clone()) {
        t.appeared();
    }
}

// MARK: - Selftest

/// The tab with no exchanges, then with made-up ones: a reply, a
/// permission waiting with its id, and a failure.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let target = AskTarget::new(mtm, None);
    let view = root(mtm, &target);
    let mut out = vec![format!("ask empty: text=\"{}\"", summary(&view))];
    let t = 1_798_300_000.0;
    let mut reply = Entry::new(1, t, "What is due today?");
    reply.state = State::Reply;
    reply.text = "Two tasks are due.".into();
    reply.in_front = Some("Mail: a made-up inbox".into());
    let mut approval = Entry::new(2, t + 60.0, "Run the build");
    approval.state = State::Approval;
    approval.text = "Bash: cargo build".into();
    approval.request_id = Some("req-made-up".into());
    let mut failed = Entry::new(3, t + 120.0, "And then?");
    failed.state = State::Failed;
    failed.text = "the session did not answer".into();
    let rows = |t: &AskTarget| -> Vec<Retained<NSStackView>> { t.ivars().drawn.borrow().iter().map(|d| d.view.clone()).collect() };
    target.show(vec![reply.clone(), approval.clone(), failed.clone()]);
    let first = rows(&target);
    // The permission is answered and the oldest exchange dropped: the two
    // left are the same views.
    let mut answered = approval.clone();
    answered.state = State::Reply;
    answered.text = "The build passed.".into();
    target.show(vec![answered, failed.clone()]);
    let second = rows(&target);
    out.push(format!(
        "ask answered: rows={} same_views={} text=\"{}\"",
        second.len(),
        second.iter().zip(&first[1..]).all(|(a, b)| std::ptr::eq(&**a, &**b)),
        summary(&second[0])
    ));
    target.show(vec![reply.clone(), approval.clone(), failed.clone()]);
    if let Some(f) = target.ivars().field.borrow().as_ref() {
        // Typed in a window not shown: the field grows as it is typed in, and
        // an exchange redrawn and the question sent leave it the keyboard.
        let window = super::shell::make_window(mtm, &crate::today::note::window_spec());
        window.setContentView(Some(&view));
        window.makeFirstResponder(Some(f));
        if let Some(e) = f.currentEditor() {
            e.setString(&NSString::from_str("one\ntwo\nthree"));
        }
        let typed = f.intrinsicContentSize().height;
        target.show(vec![failed.clone()]);
        let kept = f.currentEditor().is_some();
        empty_field(f);
        out.push(format!("ask typing: height={typed} redrawn keyboard={kept} emptied keyboard={}", f.currentEditor().is_some()));
        window.makeFirstResponder(None);
        window.setContentView(None);
        window.close();
        let heights: Vec<f64> = [1, 3, 5, 9]
            .iter()
            .map(|&n| {
                f.setStringValue(&NSString::from_str(&vec!["a line"; n].join("\n")));
                f.intrinsicContentSize().height
            })
            .collect();
        out.push(format!("ask field: heights of 1, 3, 5 and 9 lines={heights:?}"));
    }
    if let Some(f) = target.ivars().field.borrow().as_ref() {
        f.setStringValue(&NSString::from_str("  a made-up question  "));
    }
    target.show(vec![reply, approval, failed]);
    target.show_send();
    out.push(format!(
        "ask entries: send_enabled={} text=\"{}\"",
        target.ivars().send_button.borrow().as_ref().is_some_and(|b| b.isEnabled()),
        summary(&view)
    ));
    out
}
