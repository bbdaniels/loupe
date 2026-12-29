//! What every view of the panel is laid out and colored with, where AppKit's
//! own behavior differs from SwiftUI's. Each fault these helpers close was
//! seen in the pictures `--render` draws (2026-12-27):
//!
//! - `NSStackView` takes no `Width` alignment: it reads back as none, and
//!   nothing says where the views start or how wide they are, so a tab's body
//!   sat at the right edge, as wide as its text: [`add`] pins both edges in
//!   such a column, as a SwiftUI view of infinite width fills its `VStack`;
//! - an `NSBox` has no size of its own, so a chip stretched or squashed with
//!   its row: [`padded`] ties the box to its content;
//! - `colorWithAlphaComponent` resolves a dynamic color once, in whatever
//!   appearance is current, so in light appearance (and in the open panel
//!   when the appearance changes) texts kept the other appearance's color:
//!   [`Faded::faded`] stays dynamic;
//! - a text field gives the heavier faces of Fira Sans a fifth more height a
//!   line, so rows stood apart and their texts low: [`label`] and the others
//!   hold the lines ([`line_height`]);
//! - a scroll view starts at the bottom of a short document and moves it
//!   under the title bar: [`scrolling`] starts at the top;
//! - since macOS 14 a view does not clip to its bounds, so its visible rect,
//!   which a tracking area follows, reaches over its neighbors, and the
//!   pointer anywhere in the list turned every tab number into a × (Ben,
//!   2026-12-28): [`hover_area`] ends at the view's own edges.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, AllocAnyThread, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAppearance, NSBox, NSClipView, NSColor, NSColorSpace, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSButton, NSImageView, NSLayoutAttribute,
    NSLayoutConstraintOrientation, NSLineBreakMode, NSLineBreakStrategy, NSMutableParagraphStyle, NSParagraphStyle, NSParagraphStyleAttributeName, NSScrollView, NSStackView, NSStackViewDistribution, NSTextField, NSTrackingArea, NSTrackingAreaOptions,
    NSEventMask, NSEventType, NSUserInterfaceLayoutOrientation, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize, NSString,
};
use objc2_quartz_core::{kCAMediaTimingFunctionEaseInEaseOut, CABasicAnimation, CAMediaTiming, CAMediaTimingFunction};

use super::markdown::custom_box;
use crate::markdown::layout::Tint;

// MARK: - Colors

/// SwiftUI's `color.opacity(a)`.
pub(super) trait Faded {
    /// The color with its own alpha multiplied by `opacity`, resolved each
    /// time it is drawn, in the appearance it is drawn in.
    fn faded(&self, opacity: f64) -> Retained<NSColor>;
}

impl Faded for NSColor {
    fn faded(&self, opacity: f64) -> Retained<NSColor> {
        let base = self.retain();
        if opacity >= 1.0 {
            return base;
        }
        let provider = RcBlock::new(move |appearance: NonNull<NSAppearance>| -> NonNull<NSColor> {
            let out = RefCell::new(base.clone());
            let resolve = RcBlock::new(|| {
                let now = base.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace()).unwrap_or_else(|| base.clone());
                *out.borrow_mut() = now.colorWithAlphaComponent(now.alphaComponent() * opacity);
            });
            unsafe { appearance.as_ref() }.performAsCurrentDrawingAppearance(&resolve);
            drop(resolve);
            // Autoreleased, as a block's returned object is.
            NonNull::new(Retained::autorelease_ptr(out.into_inner())).expect("a color")
        });
        unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
    }
}

// MARK: - Texts

/// The height of a line of `font` in SwiftUI, its ascender and descender,
/// for the faces AppKit draws higher: a text field gives a line of Fira Sans
/// Medium, SemiBold or Bold a fifth more than one of Regular, whose metrics
/// are the same (29 points against 24 at 20, measured 2026-12-27). None for
/// a font whose lines are already as high as SwiftUI's.
pub(super) fn line_height(font: &NSFont) -> Option<f64> {
    let name = font.fontName().to_string();
    (name.starts_with("Fira") && !name.ends_with("-Regular")).then(|| (font.ascender() - font.descender()).round())
}

/// `style` holding its lines to `height`, broken as SwiftUI and a text field
/// break them, with no word left alone on the last.
fn hold_lines(style: &NSMutableParagraphStyle, height: f64) {
    style.setLineBreakStrategy(NSLineBreakStrategy::Standard);
    style.setMinimumLineHeight(height);
    style.setMaximumLineHeight(height);
}

/// `text` in a color and font, on lines as high as SwiftUI's and, past the
/// width it is given, wrapped or cut as `breaks` says.
pub(super) fn text_piece(text: &str, color: &NSColor, font: &NSFont, breaks: Option<NSLineBreakMode>) -> Retained<NSMutableAttributedString> {
    let s = NSMutableAttributedString::from_nsstring(&NSString::from_str(text));
    let all = NSRange::new(0, s.length());
    unsafe {
        s.addAttribute_value_range(NSForegroundColorAttributeName, color, all);
        s.addAttribute_value_range(NSFontAttributeName, font, all);
    }
    let height = line_height(font);
    if height.is_some() || breaks.is_some() {
        let style = NSMutableParagraphStyle::new();
        if let Some(h) = height {
            hold_lines(&style, h);
        }
        if let Some(b) = breaks {
            style.setLineBreakMode(b);
        }
        unsafe { s.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all) };
    }
    s
}

/// The lines of a drawn paragraph as high as SwiftUI's when one of its runs
/// is in a face AppKit draws higher ([`line_height`]).
pub(super) fn natural_lines(s: &NSAttributedString) -> Retained<NSMutableAttributedString> {
    lines_held(s, line_height)
}

/// The lines of a drawn paragraph as high as `line_height` says for the
/// highest of its runs.
pub(super) fn lines_held(s: &NSAttributedString, line_height: impl Fn(&NSFont) -> Option<f64>) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::from_attributed_nsstring(s);
    let mut height: Option<f64> = None;
    let mut at = 0;
    while at < s.length() {
        let mut run = NSRange::new(at, 1);
        let attrs = unsafe { s.attributesAtIndex_effectiveRange(at, &mut run) };
        if let Some(f) = attrs.objectForKey(unsafe { NSFontAttributeName }).and_then(|f| f.downcast::<NSFont>().ok()) {
            height = line_height(&f).into_iter().chain(height).reduce(f64::max);
        }
        at = run.location + run.length.max(1);
    }
    if let Some(h) = height {
        let old = unsafe { s.attribute_atIndex_effectiveRange(NSParagraphStyleAttributeName, 0, std::ptr::null_mut()) };
        let style = NSMutableParagraphStyle::new();
        if let Some(old) = old.and_then(|o| o.downcast::<NSParagraphStyle>().ok()) {
            style.setParagraphStyle(&old);
        }
        hold_lines(&style, h);
        unsafe { out.addAttribute_value_range(NSParagraphStyleAttributeName, &style, NSRange::new(0, out.length())) };
    }
    out
}

/// A text on one line, as wide as it is.
pub(super) fn label(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor) -> Retained<NSTextField> {
    let f = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    dress(&f, text, font, color, None);
    f
}

/// A label's font and color, and its text itself in a face whose lines are
/// to be held.
fn dress(f: &NSTextField, text: &str, font: &NSFont, color: &NSColor, breaks: Option<NSLineBreakMode>) {
    f.setFont(Some(font));
    f.setTextColor(Some(color));
    f.setSelectable(false);
    if line_height(font).is_some() {
        f.setAttributedStringValue(&text_piece(text, color, font, breaks));
    }
}

/// A one-line label truncated at the tail.
pub(super) fn line(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor) -> Retained<NSTextField> {
    let f = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    dress(&f, text, font, color, Some(NSLineBreakMode::ByTruncatingTail));
    f.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    f.setMaximumNumberOfLines(1);
    f.setContentCompressionResistancePriority_forOrientation(250.0, HORIZONTAL);
    f
}

/// A wrapping label at most `width` wide.
pub(super) fn wrapping(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, width: f64) -> Retained<NSTextField> {
    let f = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
    dress(&f, text, font, color, None);
    f.setPreferredMaxLayoutWidth(width);
    f
}

// MARK: - Stacks

define_class!(
    // SwiftUI's `Spacer()`: an empty view that takes the slack.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudSpacer"]
    struct Spacer;

    unsafe impl NSObjectProtocol for Spacer {}
);

const HORIZONTAL: NSLayoutConstraintOrientation = NSLayoutConstraintOrientation::Horizontal;
const VERTICAL: NSLayoutConstraintOrientation = NSLayoutConstraintOrientation::Vertical;

/// How strongly a row keeps to its height, above the column of 250 or the
/// scroll view of 1 under it, which take the slack.
const ROW_HUGGING: f32 = 500.0;

/// Over the stack's own centering, and no more than a wish: the insets and
/// the row's height come first.
const MIDDLE: f32 = 999.0;

/// A flexible empty view (SwiftUI's `Spacer()`).
pub(super) fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let this: Retained<Spacer> = unsafe { msg_send![Spacer::alloc(mtm), initWithFrame: NSRect::ZERO] };
    let v: Retained<NSView> = Retained::into_super(this);
    v.setContentHuggingPriority_forOrientation(1.0, HORIZONTAL);
    v.setContentHuggingPriority_forOrientation(1.0, VERTICAL);
    v
}

fn is_spacer(v: &NSView) -> bool {
    v.downcast_ref::<Spacer>().is_some()
}

/// A column whose alignment was set to `Width`, which AppKit reads back as no
/// alignment at all.
fn fills_its_width(stack: &NSStackView) -> bool {
    let a = stack.alignment();
    stack.orientation() == NSUserInterfaceLayoutOrientation::Vertical
        && (a == NSLayoutAttribute::Width || a == NSLayoutAttribute::NotAnAttribute)
}

/// `view` at the end of `stack`. In a column aligned to its width the view
/// fills the column between its insets, and the column its height. Spacers
/// share the slack of a row or column equally.
pub(super) fn add(stack: &NSStackView, view: &NSView) {
    let vertical = stack.orientation() == NSUserInterfaceLayoutOrientation::Vertical;
    let earlier = is_spacer(view).then(|| stack.arrangedSubviews().iter().find(|v| is_spacer(v))).flatten();
    stack.addArrangedSubview(view);
    if is_spacer(view) {
        stack.setDistribution(NSStackViewDistribution::Fill);
        if let Some(first) = earlier {
            let same = if vertical {
                view.heightAnchor().constraintEqualToAnchor(&first.heightAnchor())
            } else {
                view.widthAnchor().constraintEqualToAnchor(&first.widthAnchor())
            };
            // A spacer with a least length may be longer.
            same.setPriority(ROW_HUGGING);
            same.setActive(true);
        }
    }
    // A stack holds its insets only along its length; across it they are
    // held here, or a padded row is as low as its text.
    let insets = stack.edgeInsets();
    if vertical {
        view.leadingAnchor().constraintGreaterThanOrEqualToAnchor_constant(&stack.leadingAnchor(), insets.left).setActive(true);
        view.trailingAnchor().constraintLessThanOrEqualToAnchor_constant(&stack.trailingAnchor(), -insets.right).setActive(true);
    } else {
        view.topAnchor().constraintGreaterThanOrEqualToAnchor_constant(&stack.topAnchor(), insets.top).setActive(true);
        view.bottomAnchor().constraintLessThanOrEqualToAnchor_constant(&stack.bottomAnchor(), -insets.bottom).setActive(true);
        // A row centers its views in its whole height, SwiftUI's padded
        // `HStack` between the insets.
        let below = (insets.top - insets.bottom) / 2.0 + symbol_sinks(view);
        if below != 0.0 && stack.alignment() == NSLayoutAttribute::CenterY {
            let middle = view.centerYAnchor().constraintEqualToAnchor_constant(&stack.centerYAnchor(), below);
            middle.setPriority(MIDDLE);
            middle.setActive(true);
        }
    }
    if fills_its_width(stack) {
        stack.setDistribution(NSStackViewDistribution::Fill);
        view.leadingAnchor().constraintEqualToAnchor_constant(&stack.leadingAnchor(), insets.left).setActive(true);
        view.trailingAnchor().constraintEqualToAnchor_constant(&stack.trailingAnchor(), -insets.right).setActive(true);
        if let Some(row) = view.downcast_ref::<NSStackView>() {
            if row.orientation() == NSUserInterfaceLayoutOrientation::Horizontal {
                row.setHuggingPriority_forOrientation(ROW_HUGGING, VERTICAL);
            }
        }
    }
}

// MARK: - Symbols

/// How far below a row's middle AppKit's own centering must put the symbol in
/// `view` for it to stand where SwiftUI has it, centered by its whole height:
/// AppKit centers a symbol by its alignment rectangle, which leaves out a
/// badge or an arrow's tip, so it stood up to a point higher.
fn symbol_sinks(view: &NSView) -> f64 {
    let image = match view.downcast_ref::<NSImageView>() {
        Some(v) => v.image(),
        None => view.downcast_ref::<NSButton>().and_then(|b| b.image()),
    };
    image.map_or(0.0, |i| {
        let r = i.alignmentRect();
        i.size().height / 2.0 - (r.origin.y + r.size.height / 2.0)
    })
}

// MARK: - Boxes

/// `content` in `b`, `h` from its sides and `v` from its top and bottom: the
/// box is as large as its content and the padding.
pub(super) fn padded(b: &NSBox, content: &NSView, h: f64, v: f64) {
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    b.addSubview(content);
    content.leadingAnchor().constraintEqualToAnchor_constant(&b.leadingAnchor(), h).setActive(true);
    content.trailingAnchor().constraintEqualToAnchor_constant(&b.trailingAnchor(), -h).setActive(true);
    content.topAnchor().constraintEqualToAnchor_constant(&b.topAnchor(), v).setActive(true);
    content.bottomAnchor().constraintEqualToAnchor_constant(&b.bottomAnchor(), -v).setActive(true);
}

/// A chip: `text` padded 4 by 1 on `fill`, corners of 3, never wider than
/// its text and never cut.
pub(super) fn chip(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, fill: &NSColor) -> Retained<NSBox> {
    let b = custom_box(mtm, Tint::Clear, None, 0.0, 3.0);
    b.setFillColor(fill);
    let l = label(mtm, text, font, color);
    for o in [HORIZONTAL, VERTICAL] {
        l.setContentHuggingPriority_forOrientation(751.0, o);
        l.setContentCompressionResistancePriority_forOrientation(751.0, o);
    }
    padded(&b, &l, 4.0, 1.0);
    b
}

/// `view` on a fill of `color`, padded `pad` (horizontal, vertical).
pub(super) fn filled(mtm: MainThreadMarker, view: &NSView, color: &NSColor, pad: (f64, f64)) -> Retained<NSBox> {
    let b = custom_box(mtm, Tint::Clear, None, 0.0, 0.0);
    b.setFillColor(color);
    if let Some(row) = view.downcast_ref::<NSStackView>() {
        row.setHuggingPriority_forOrientation(ROW_HUGGING, VERTICAL);
    }
    padded(&b, view, pad.0, pad.1);
    b
}

/// `Divider().opacity(opacity)`: one point high, as long as its column is
/// wide.
pub(super) fn rule(mtm: MainThreadMarker, opacity: f64) -> Retained<NSBox> {
    let d = custom_box(mtm, Tint::Clear, None, 0.0, 0.0);
    d.setFillColor(&NSColor::separatorColor().faded(opacity));
    d.heightAnchor().constraintEqualToConstant(1.0).setActive(true);
    d
}

// MARK: - Scrolling

define_class!(
    // A clip view whose content hangs from its top.
    #[unsafe(super(NSClipView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudTopClipView"]
    struct TopClipView;

    impl TopClipView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

/// SwiftUI's vertical `ScrollView`: `content` from its top, as wide as it,
/// with no inset for the title bar the panel's content runs under.
pub(super) fn scrolling(mtm: MainThreadMarker, content: &NSView) -> Retained<NSScrollView> {
    let scroll = NSScrollView::new(mtm);
    let clip: Retained<TopClipView> = unsafe { msg_send![TopClipView::alloc(mtm), initWithFrame: NSRect::ZERO] };
    clip.setDrawsBackground(false);
    scroll.setContentView(&clip);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.setDocumentView(Some(content));
    content.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
    content.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
    content.trailingAnchor().constraintEqualToAnchor(&clip.trailingAnchor()).setActive(true);
    // It takes the slack of its column.
    scroll.setContentHuggingPriority_forOrientation(1.0, VERTICAL);
    scroll
}

/// `scroll` at `y` points from the top, or as near as its content allows.
pub(super) fn scroll_to(scroll: &NSScrollView, y: f64) {
    let clip = scroll.contentView();
    let most = scroll.documentView().map_or(0.0, |d| d.frame().size.height) - clip.bounds().size.height;
    clip.scrollToPoint(NSPoint::new(0.0, y.min(most).max(0.0)));
    scroll.reflectScrolledClipView(&clip);
}

// MARK: - Pressing

/// How a plain button looks while the pointer holds it down.
pub(super) const PRESSED_OPACITY: f64 = 0.7;

/// The pointer went down on `view`: drawn at `opacity` while it is held
/// there, and whether it was let go on it.
pub(super) fn held(view: &NSView, opacity: f64) -> bool {
    let Some(window) = view.window() else { return false };
    let view = view.retain();
    let shown = view.alphaValue();
    let mut inside = true;
    view.setAlphaValue(shown * opacity);
    while let Some(e) = window.nextEventMatchingMask(NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp) {
        let p = view.convertPoint_fromView(e.locationInWindow(), None);
        inside = view.mouse_inRect(p, view.bounds());
        view.setAlphaValue(if inside { shown * opacity } else { shown });
        if e.r#type() == NSEventType::LeftMouseUp {
            break;
        }
    }
    view.setAlphaValue(shown);
    inside
}

// MARK: - Rows that move

/// One of a list's views, top to bottom, under a name it keeps from one
/// drawing to the next.
#[derive(Clone)]
pub(super) struct Placed {
    pub key: String,
    pub view: Retained<NSView>,
}

/// A view where it stood before a list was drawn again.
pub(super) struct Stood {
    key: String,
    pub(super) view: Retained<NSView>,
    top: f64,
    left: f64,
    size: NSSize,
}

/// Where each of the list's views stands now.
pub(super) fn standing(list: &NSStackView, placed: &[Placed]) -> Vec<Stood> {
    list.layoutSubtreeIfNeeded();
    placed
        .iter()
        .map(|p| {
            let f = p.view.frame();
            Stood { key: p.key.clone(), view: p.view.clone(), top: from_top(list, &p.view), left: f.origin.x, size: f.size }
        })
        .collect()
}

/// `withAnimation(.easeInOut(duration:))` once `list` is drawn again: each
/// row that stays slides from where it stood, each new one fades in, and
/// each one gone fades out where it stood.
pub(super) fn slide(mtm: MainThreadMarker, list: &NSStackView, before: Vec<Stood>, after: &[Placed], seconds: f64) {
    list.layoutSubtreeIfNeeded();
    for p in after {
        match before.iter().find(|b| b.key == p.key) {
            // A layer's y runs up the screen, or down it in a flipped view.
            Some(b) => {
                let down = b.top - from_top(list, &p.view);
                ease(&p.view, "transform.translation.y", if list.isFlipped() { down } else { -down }, 0.0, seconds);
            }
            None => ease(&p.view, "opacity", 0.0, 1.0, seconds),
        }
    }
    for b in before.into_iter().filter(|b| !after.iter().any(|a| a.key == b.key)) {
        let y = if list.isFlipped() { b.top } else { list.bounds().size.height - b.top - b.size.height };
        b.view.setTranslatesAutoresizingMaskIntoConstraints(true);
        b.view.setFrame(NSRect::new(NSPoint::new(b.left, y), b.size));
        list.addSubview_positioned_relativeTo(&b.view, NSWindowOrderingMode::Below, None);
        ease(&b.view, "opacity", 1.0, 0.0, seconds);
        b.view.setAlphaValue(0.0);
        let gone = Weak::from_retained(&b.view);
        crate::platform::main_thread::post_after_local(mtm, seconds, move || {
            if let Some(v) = gone.load() {
                v.removeFromSuperview();
            }
        });
    }
}

/// How far below the list's top `view` starts.
pub(super) fn from_top(list: &NSView, view: &NSView) -> f64 {
    let (l, f) = (list.bounds(), view.frame());
    if list.isFlipped() {
        f.origin.y
    } else {
        l.size.height - f.origin.y - f.size.height
    }
}

/// `view`'s layer eased from one value of `key` to another over `seconds`;
/// the view itself is where it ends.
fn ease(view: &NSView, key: &str, from: f64, to: f64, seconds: f64) {
    if from == to {
        return;
    }
    view.setWantsLayer(true);
    let Some(layer) = view.layer() else { return };
    let key = NSString::from_str(key);
    let a = CABasicAnimation::animationWithKeyPath(Some(&key));
    unsafe {
        a.setFromValue(Some(NSNumber::new_f64(from).as_ref()));
        a.setToValue(Some(NSNumber::new_f64(to).as_ref()));
        a.setDuration(seconds);
        a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(kCAMediaTimingFunctionEaseInEaseOut)));
    }
    layer.addAnimation_forKey(&a, Some(&key));
}

// MARK: - A view made again

/// Where a person is in a view: how far each scroll view is scrolled, which
/// text field is being typed in and what is selected in it. SwiftUI keeps
/// these when it draws a view again at a new size; here the view is replaced
/// and the place is put back in the new one, whose scroll views and fields
/// come in the same order.
#[derive(Default)]
pub(super) struct Place {
    scrolled: Vec<f64>,
    typing: Option<(usize, NSRange)>,
}

fn walk(view: &NSView, f: &mut impl FnMut(&NSView)) {
    f(view);
    for v in view.subviews().iter() {
        walk(&v, f);
    }
}

fn scrolls_and_fields(view: &NSView) -> (Vec<Retained<NSScrollView>>, Vec<Retained<NSTextField>>) {
    let (mut scrolls, mut fields) = (vec![], vec![]);
    walk(view, &mut |v| {
        if let Some(s) = v.downcast_ref::<NSScrollView>() {
            scrolls.push(s.retain());
        } else if let Some(t) = v.downcast_ref::<NSTextField>().filter(|t| t.isEditable()) {
            fields.push(t.retain());
        }
    });
    (scrolls, fields)
}

impl Place {
    pub(super) fn of(view: &NSView) -> Self {
        let (scrolls, fields) = scrolls_and_fields(view);
        Place {
            scrolled: scrolls.iter().map(|s| s.contentView().bounds().origin.y).collect(),
            typing: fields.iter().enumerate().find_map(|(i, f)| f.currentEditor().map(|e| (i, e.selectedRange()))),
        }
    }

    pub(super) fn restore(&self, view: &NSView) {
        view.layoutSubtreeIfNeeded();
        let (scrolls, fields) = scrolls_and_fields(view);
        if scrolls.len() == self.scrolled.len() {
            for (s, y) in scrolls.iter().zip(&self.scrolled) {
                scroll_to(s, *y);
            }
        }
        let Some((i, range)) = self.typing else { return };
        let (Some(field), Some(window)) = (fields.get(i), view.window()) else { return };
        if field.currentEditor().is_some() {
            return;
        }
        window.makeFirstResponder(Some(field));
        if let Some(editor) = field.currentEditor() {
            editor.setSelectedRange(range);
        }
    }
}

// MARK: - The pointer

define_class!(
    // What a tracked view's pointer area lies on: exactly over the view,
    // clipped to it, never hit.
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudHoverPad"]
    struct HoverPad;

    impl HoverPad {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }
    }
);

/// SwiftUI's `onHover` on `view`: `owner` gets `mouseEntered:` and
/// `mouseExited:` at the view's own edges, also while the panel is not key.
/// Answers the area and the view it lies on, whose visible rect is the part
/// of `view` that shows ([`pointer_on`]).
pub(super) fn hover_area(mtm: MainThreadMarker, view: &NSView, owner: &AnyObject) -> (Retained<NSTrackingArea>, Retained<NSView>) {
    let pad: Retained<HoverPad> = unsafe { msg_send![HoverPad::alloc(mtm), initWithFrame: NSRect::ZERO] };
    let pad: Retained<NSView> = Retained::into_super(pad);
    pad.setClipsToBounds(true);
    pad.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.addSubview(&pad);
    pad.leadingAnchor().constraintEqualToAnchor(&view.leadingAnchor()).setActive(true);
    pad.trailingAnchor().constraintEqualToAnchor(&view.trailingAnchor()).setActive(true);
    pad.topAnchor().constraintEqualToAnchor(&view.topAnchor()).setActive(true);
    pad.bottomAnchor().constraintEqualToAnchor(&view.bottomAnchor()).setActive(true);
    let options =
        NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(owner), None)
    };
    pad.addTrackingArea(&area);
    (area, pad)
}

/// Whether a point of the window is on the part of `pad` that shows
/// ([`crate::projects::model::under_pointer`]).
pub(super) fn pointer_on(pad: &NSView, in_window: NSPoint) -> bool {
    let p = pad.convertPoint_fromView(in_window, None);
    let r = pad.visibleRect();
    crate::projects::model::under_pointer((r.origin.x, r.origin.y), (r.size.width, r.size.height), (p.x, p.y), pad.isFlipped())
}
