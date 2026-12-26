//! The Ask tab's views (slice V5), built by hand from the plain values of
//! [`crate::today::ask`]: AskTabView.swift's exchanges, oldest first, each
//! with its date and status, question, what was in front, answer and the
//! permission buttons, and the line to type a question.
//!
//! SwiftUI redraws when the session publishes its log; here the session's
//! `on_change` (slice D1) posts a read of the log to the main thread, and
//! the exchanges are drawn again only when they changed, scrolling to the
//! last when the last changed (`onChange(of: entries.last)`). Where AppKit cannot draw
//! what SwiftUI draws alike, the nearest AppKit is used and the difference
//! named where it is made (listed as deferred in the slice's report): the
//! question field keeps one line's height rather than growing to five,
//! and `LazyVStack` is a plain stack. The text wraps at the panel's width
//! now, laid out again as the panel is resized.

use std::cell::RefCell;
use std::sync::Arc;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSButton, NSColor, NSControlTextEditingDelegate, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSScrollView, NSStackView, NSTextField, NSTextFieldDelegate, NSView,
};
use objc2_foundation::{NSEdgeInsets, NSNotification, NSObject, NSObjectProtocol, NSString};

use super::header::{add, app_font, clear, label, scrolling, spacer, summary, wrapping};
use super::markdown::stack;
use super::today::{as_view, row_stack, rule, scale};
use crate::askbox::ask_log::{Entry, State};
use crate::askbox::session::AskSession;
use crate::header::scale::AppFont;
use crate::terminal::agents::AgentsService;
use crate::today::ask as plain;

/// The width the exchanges wrap at: the panel's width now less the list's
/// 14 at each side.
fn text_width() -> f64 {
    super::header::panel_width() - 2.0 * plain::ENTRIES_PADDING
}

/// What the tab reads and acts through.
pub struct AskDeps {
    pub session: Option<Arc<AskSession>>,
    pub agents: Option<Arc<AgentsService>>,
}

pub struct Ivars {
    deps: Option<AskDeps>,
    /// The exchanges last drawn.
    entries: RefCell<Vec<Entry>>,
    body: RefCell<Option<Retained<NSStackView>>>,
    /// The last exchange's view, scrolled to.
    last_view: RefCell<Option<Retained<NSView>>>,
    field: RefCell<Option<Retained<NSTextField>>>,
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
        /// Send is off while the words are empty.
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _n: &NSNotification) {
            self.show_send();
        }
    }

    unsafe impl NSTextFieldDelegate for AskTarget {}

    impl AskTarget {
        /// Send and the field's Return (`onSubmit(send)`).
        #[unsafe(method(send:))]
        fn send_clicked(&self, _sender: Option<&AnyObject>) {
            self.send();
        }

        #[unsafe(method(openSession:))]
        fn open_session_clicked(&self, _sender: Option<&AnyObject>) {
            if let Some(agents) = self.ivars().deps.as_ref().and_then(|d| d.agents.clone()) {
                agents.open_session_link(&crate::askbox::ask_box::link());
            }
        }

        /// Allow (tag `2 * entry`) and Deny (tag `2 * entry + 1`).
        #[unsafe(method(decide:))]
        fn decide_clicked(&self, sender: &NSButton) {
            let tag = sender.tag() as usize;
            let id = self.ivars().entries.borrow().get(tag / 2).and_then(|e| e.request_id.clone());
            let session = self.ivars().deps.as_ref().and_then(|d| d.session.clone());
            if let (Some(id), Some(session)) = (id, session) {
                let _ = session.decide(&id, tag % 2 == 0, None);
                self.refresh();
            }
        }
    }
);

impl AskTarget {
    fn new(mtm: MainThreadMarker, deps: Option<AskDeps>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            deps,
            entries: RefCell::new(vec![]),
            body: RefCell::new(None),
            last_view: RefCell::new(None),
            field: RefCell::new(None),
            send_button: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn any(&self) -> &AnyObject {
        self.as_ref()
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
            f.setStringValue(&NSString::from_str(""));
        }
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
        if *self.ivars().entries.borrow() == entries && self.ivars().body.borrow().as_ref().is_some_and(|b| b.arrangedSubviews().count() > 0) {
            return;
        }
        let scroll = plain::last_changed(&self.ivars().entries.borrow(), &entries);
        *self.ivars().entries.borrow_mut() = entries;
        self.rebuild();
        if scroll {
            self.scroll_to_last();
        }
    }

    /// `proxy.scrollTo(entries.last?.id, anchor: .bottom)`, once laid out.
    fn scroll_to_last(&self) {
        let weak = Weak::from_retained(&self.retain());
        crate::platform::main_thread::post_local(self.mtm(), move || {
            let Some(t) = weak.load() else { return };
            let last = t.ivars().last_view.borrow().clone();
            if let Some(v) = last {
                if let Some(w) = v.window() {
                    w.layoutIfNeeded();
                }
                v.scrollRectToVisible(v.bounds());
            }
        });
    }

    /// The tab was chosen: SwiftUI's AskTabView is new, so the question
    /// starts over (Send disabled with it), and its `onAppear` reads and
    /// scrolls to the last exchange.
    fn appeared(&self) {
        if let Some(f) = self.ivars().field.borrow().as_ref() {
            f.setStringValue(&NSString::from_str(plain::DRAFT_WHEN_SHOWN));
        }
        self.show_send();
        self.refresh();
        self.scroll_to_last();
    }

    fn rebuild(&self) {
        let Some(body) = self.ivars().body.borrow().clone() else { return };
        let mtm = self.mtm();
        clear(&body);
        *self.ivars().last_view.borrow_mut() = None;
        let entries = self.ivars().entries.borrow().clone();
        let k = scale();
        if entries.is_empty() {
            let text = wrapping(mtm, plain::EMPTY_TEXT, &app_font(AppFont::Small, k), &NSColor::secondaryLabelColor(), super::header::panel_width() - 2.0 * plain::EMPTY_PADDING);
            text.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            let holder = stack(mtm, true, 0.0);
            holder.setAlignment(NSLayoutAttribute::CenterX);
            let p = plain::EMPTY_PADDING;
            holder.setEdgeInsets(NSEdgeInsets { top: p, left: p, bottom: p, right: p });
            add(&holder, &spacer(mtm));
            add(&holder, &text);
            add(&holder, &spacer(mtm));
            holder.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
            add(&body, &holder);
            return;
        }
        let list = stack(mtm, true, plain::ENTRY_SPACING);
        list.setAlignment(NSLayoutAttribute::Width);
        let p = plain::ENTRIES_PADDING;
        list.setEdgeInsets(NSEdgeInsets { top: p, left: p, bottom: p, right: p });
        for (i, e) in entries.iter().enumerate() {
            let v = self.entry_row(mtm, i, e);
            add(&list, &v);
            *self.ivars().last_view.borrow_mut() = Some(v);
        }
        let scroll: Retained<NSScrollView> = scrolling(mtm, &list);
        scroll.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Vertical);
        add(&body, &scroll);
    }

    /// `AskEntryRow`.
    fn entry_row(&self, mtm: MainThreadMarker, index: usize, e: &Entry) -> Retained<NSView> {
        let k = scale();
        let col = stack(mtm, true, plain::ROW_SPACING);
        let caption = app_font(AppFont::Caption, k);
        let meta = row_stack(mtm, plain::META_SPACING);
        add(&meta, &label(mtm, &plain::asked_at_text(e.asked_at), &caption, &NSColor::secondaryLabelColor()));
        if let Some(s) = plain::status(e.state) {
            let color = if plain::status_is_failure(e.state) { NSColor::systemRedColor() } else { NSColor::systemBlueColor() };
            add(&meta, &label(mtm, s, &caption, &color));
        }
        add(&col, &meta);
        let question = wrapping(mtm, &e.question, &app_font(AppFont::BodyMedium, k), &NSColor::labelColor(), text_width());
        question.setSelectable(true);
        add(&col, &question);
        if let Some(front) = &e.in_front {
            let f = wrapping(mtm, &plain::in_front_text(front), &caption, &NSColor::secondaryLabelColor(), text_width());
            f.setMaximumNumberOfLines(plain::IN_FRONT_LINES as isize);
            f.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
            add(&col, &f);
        }
        let answer = plain::answer(e);
        if !answer.is_empty() {
            let color = if plain::answer_is_primary(e.state) { NSColor::labelColor() } else { NSColor::secondaryLabelColor() };
            let a = wrapping(mtm, &answer, &app_font(AppFont::Body, k), &color, text_width());
            a.setSelectable(true);
            add(&col, &a);
        }
        if plain::shows_approval(e) {
            let small = app_font(AppFont::Small, k);
            let row = row_stack(mtm, plain::META_SPACING);
            if plain::shows_verdict(e) {
                for (text, offset) in [(plain::ALLOW_TEXT, 0), (plain::DENY_TEXT, 1)] {
                    let b = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(text), Some(self.any()), Some(sel!(decide:)), mtm) };
                    b.setFont(Some(&small));
                    b.setTag((index * 2 + offset) as isize);
                    add(&row, &b);
                }
            }
            // `.buttonStyle(.link)`: the link color, no bezel.
            let link = super::header::text_button(mtm, plain::ANSWER_IN_SESSION_TEXT, &small, &NSColor::linkColor(), self.any(), sel!(openSession:));
            add(&row, &link);
            add(&col, &row);
        }
        as_view(&col)
    }

    /// The question line: the field (Return sends), Send, "Open session".
    fn input_row(&self, mtm: MainThreadMarker) -> Retained<NSStackView> {
        let k = scale();
        let small = app_font(AppFont::Small, k);
        let row = row_stack(mtm, plain::INPUT_SPACING);
        row.setAlignment(NSLayoutAttribute::Bottom);
        row.setEdgeInsets(NSEdgeInsets { top: plain::INPUT_PADDING.1, left: plain::INPUT_PADDING.0, bottom: plain::INPUT_PADDING.1, right: plain::INPUT_PADDING.0 });
        let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        field.setPlaceholderString(Some(&NSString::from_str(plain::PLACEHOLDER)));
        field.setFont(Some(&app_font(AppFont::Body, k)));
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
        field.setUsesSingleLineMode(false);
        field.setMaximumNumberOfLines(plain::INPUT_MAX_LINES as isize);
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
        send.setFont(Some(&small));
        send.setEnabled(false);
        add(&row, &send);
        let open = super::header::text_button(mtm, plain::OPEN_SESSION_TEXT, &small, &NSColor::controlAccentColor(), self.any(), sel!(openSession:));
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
    target.rebuild();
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
/// kept (the field loses the keyboard focus).
pub(super) fn rescaled(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    let t = ASK.with(|a| a.borrow().clone())?;
    let draft = t.ivars().field.borrow().as_ref().map(|f| f.stringValue());
    let view = root(mtm, &t);
    if let (Some(draft), Some(f)) = (draft, t.ivars().field.borrow().as_ref()) {
        f.setStringValue(&draft);
    }
    t.show_send();
    Some(view)
}

/// The panel's width changed: the exchanges wrap at the new width.
pub(super) fn reflowed() {
    if let Some(t) = ASK.with(|a| a.borrow().clone()) {
        t.rebuild();
    }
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
    target.show(vec![reply, approval, failed]);
    if let Some(f) = target.ivars().field.borrow().as_ref() {
        f.setStringValue(&NSString::from_str("  a made-up question  "));
    }
    target.show_send();
    out.push(format!(
        "ask entries: send_enabled={} text=\"{}\"",
        target.ivars().send_button.borrow().as_ref().is_some_and(|b| b.isEnabled()),
        summary(&view)
    ));
    out
}
