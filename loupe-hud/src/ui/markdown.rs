//! The markdown views (ObsidianMarkdownView.swift, MarkdownBlocks.swift),
//! built in AppKit by hand. Every decision, number and string comes from
//! `crate::markdown`; this file only turns them into views.
//!
//! The views are as wide as the column they stand in, and wrap again as it
//! changes ([`FlowText`]), as SwiftUI's do: nothing is built again when a
//! window or the panel is resized, so a selection and the scroll stay.
//!
//! Known visible differences:
//! - Text selection: a selection stays within one block, as SwiftUI's
//!   `.textSelection(.enabled)` does per `Text`, but draws AppKit's highlight.
//! - `.code` runs use the system monospaced font at the run's size; SwiftUI
//!   asks the custom font for a monospaced variant, which Fira Sans lacks,
//!   and falls back the same way only on some systems.
//! - A line limit truncates the last visible line with an ellipsis, as
//!   SwiftUI does, but AppKit truncates at a word where SwiftUI may not.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{define_class, msg_send, AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSActionCell, NSBackgroundColorAttributeName, NSBox, NSBoxType, NSCell, NSColor, NSCursor, NSCursorAttributeName, NSEvent,
    NSEventPhase, NSLayoutConstraintOrientation, NSScrollElasticity, NSText, NSTextFieldCell, NSTextView,
    NSFont, NSFontAttributeName, NSFontDescriptor, NSFontDescriptorSymbolicTraits, NSFontFamilyAttribute,
    NSFontTraitsAttribute, NSFontWeight, NSFontWeightBold, NSFontWeightMedium, NSFontWeightRegular,
    NSFontWeightSemibold, NSFontWeightTrait, NSForegroundColorAttributeName, NSImage, NSImageScaling,
    NSImageSymbolConfiguration, NSImageView, NSLayoutAttribute, NSLinkAttributeName, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScrollView, NSStackView, NSStackViewDistribution,
    NSStrikethroughColorAttributeName, NSStrikethroughStyleAttributeName, NSTextField, NSTitlePosition,
    NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_foundation::{
    NSAttributedString, NSAttributedStringKey, NSAttributedStringMarkdownInterpretedSyntax,
    NSAttributedStringMarkdownParsingOptions, NSDictionary, NSEdgeInsets, NSInlinePresentationIntentAttributeName,
    NSMutableAttributedString, NSNumber, NSObject, NSRange, NSSize, NSString,
};

use super::button::{symbol_on_baseline, Stands};
use super::kit::{add, filled, padded, rule, Faded};
use crate::markdown::blocks::{self, ImageEnv, ObsidianBlock};
use crate::markdown::inline::{self, LinkLook, RunStyle};
use crate::markdown::layout::{self, FontSpec, ImageLook, Tint, Weight};
use crate::markdown::list::{self, FileNoteWriter, ObsidianListItem};
use crate::markdown::table::ParsedTable;

// MARK: - Fonts and colors

pub(super) fn weight_value(w: Weight) -> NSFontWeight {
    unsafe {
        match w {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
            Weight::Bold => NSFontWeightBold,
        }
    }
}

/// `.custom(family, size:).weight(w)`. SwiftUI draws a custom font at the
/// nearest whole point of its size, and the system font at the size itself
/// (measured in pictures of the Swift panel, 2026-12-27: Fira Code of 11.67
/// points is 7.2 wide, Fira Sans of 16.33 is as wide as at 16).
pub(super) fn family_font(family: &str, size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    exact_family_font(family, size.round(), weight)
}

/// `NSFont` of the family at the weight and at `size` itself, as DancingText
/// makes its own, else the system font at that weight.
pub(super) fn exact_family_font(family: &str, size: f64, weight: NSFontWeight) -> Retained<NSFont> {
    let weight_number = NSNumber::new_f64(weight);
    let traits = NSDictionary::from_slices(&[unsafe { NSFontWeightTrait }], &[&*weight_number]);
    let family_name = NSString::from_str(family);
    let values: [&AnyObject; 2] = [family_name.as_ref(), traits.as_ref()];
    let attrs = NSDictionary::from_slices(&unsafe { [NSFontFamilyAttribute, NSFontTraitsAttribute] }, &values);
    let descriptor = unsafe { NSFontDescriptor::fontDescriptorWithFontAttributes(Some(&attrs)) };
    NSFont::fontWithDescriptor_size(&descriptor, size).unwrap_or_else(|| NSFont::systemFontOfSize_weight(size, weight))
}

pub(super) fn ns_font(spec: FontSpec) -> Retained<NSFont> {
    family_font(spec.family, spec.size, weight_value(spec.weight))
}

/// The font with bold or italic added to its own traits.
fn with_traits(font: &NSFont, bold: bool, italic: bool) -> Retained<NSFont> {
    if !bold && !italic {
        return font.retain();
    }
    let d = font.fontDescriptor();
    let mut traits = d.symbolicTraits();
    if bold {
        traits |= NSFontDescriptorSymbolicTraits::TraitBold;
    }
    if italic {
        traits |= NSFontDescriptorSymbolicTraits::TraitItalic;
    }
    // AppKit returns nil here for a family with no such face (seen on the
    // MacBook, 2026-12-26), though the header says nonnull; the generated
    // binding panics on that, so the message is sent by hand.
    let d: Option<Retained<objc2_app_kit::NSFontDescriptor>> = unsafe { msg_send![&*d, fontDescriptorWithSymbolicTraits: traits] };
    match d {
        Some(d) => NSFont::fontWithDescriptor_size(&d, font.pointSize()).unwrap_or_else(|| font.retain()),
        None => font.retain(),
    }
}

pub(super) fn tint(t: Tint) -> Retained<NSColor> {
    match t {
        Tint::Primary => NSColor::labelColor(),
        Tint::Secondary(a) if a == 1.0 => NSColor::secondaryLabelColor(),
        Tint::Secondary(a) => NSColor::secondaryLabelColor().faded(a),
        Tint::WindowBackground(a) => NSColor::windowBackgroundColor().faded(a),
        Tint::Green => NSColor::systemGreenColor(),
        Tint::Yellow(a) => NSColor::systemYellowColor().faded(a),
        Tint::Clear => NSColor::clearColor(),
    }
}

// MARK: - Inline runs

fn run_piece(
    text: &NSString,
    base: &NSFont,
    color: &NSColor,
    style: RunStyle,
    link: Option<&AnyObject>,
) -> Retained<NSAttributedString> {
    let font = if style.monospaced {
        let f = NSFont::monospacedSystemFontOfSize_weight(base.pointSize(), unsafe { NSFontWeightRegular });
        with_traits(&f, style.bold, style.italic)
    } else {
        with_traits(base, style.bold, style.italic)
    };
    let mut keys: Vec<&NSAttributedStringKey> = unsafe { vec![NSFontAttributeName, NSForegroundColorAttributeName] };
    let mut values: Vec<Retained<AnyObject>> = vec![Retained::into_super(Retained::into_super(font))];
    let fg = match style.link {
        Some(LinkLook::Highlight) => NSColor::labelColor(),
        Some(LinkLook::Accent) => NSColor::controlAccentColor(),
        None => color.retain(),
    };
    values.push(Retained::into_super(Retained::into_super(fg)));
    if style.link == Some(LinkLook::Highlight) {
        keys.push(unsafe { NSBackgroundColorAttributeName });
        values.push(Retained::into_super(Retained::into_super(tint(layout::LINK_HIGHLIGHT))));
    }
    if style.strikethrough {
        keys.push(unsafe { NSStrikethroughStyleAttributeName });
        values.push(Retained::into_super(Retained::into_super(NSNumber::new_isize(1))).into());
    }
    if let Some(l) = link {
        keys.push(unsafe { NSLinkAttributeName });
        values.push(l.retain());
    }
    let refs: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
    let attrs = NSDictionary::from_slices(&keys, &refs);
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), text, Some(&attrs)) }
}

/// Inline markdown as SwiftUI's `Text` draws it: Foundation's parser, inline
/// only with whitespace kept, each run in the font, weight and slant of its
/// presentation intent, links in `look`. Text that does not parse is drawn
/// as it is, as `Text` falls back to the plain string.
pub fn inline_markdown(md: &str, font: &NSFont, color: &NSColor, look: LinkLook) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::new();
    let source = NSString::from_str(md);
    let options = NSAttributedStringMarkdownParsingOptions::new();
    options.setInterpretedSyntax(NSAttributedStringMarkdownInterpretedSyntax::InlineOnlyPreservingWhitespace);
    let parsed = NSAttributedString::initWithMarkdownString_options_baseURL_error(
        NSAttributedString::alloc(),
        &source,
        Some(&options),
        None,
    );
    let Ok(parsed) = parsed else {
        out.appendAttributedString(&run_piece(&source, font, color, RunStyle::default(), None));
        return out;
    };
    let length = parsed.length();
    let mut at = 0;
    while at < length {
        let mut range = NSRange::new(at, 1);
        let attrs = unsafe { parsed.attributesAtIndex_effectiveRange(at, &mut range) };
        let bits = attrs
            .objectForKey(unsafe { NSInlinePresentationIntentAttributeName })
            .and_then(|o| o.downcast::<NSNumber>().ok())
            .map_or(0, |n| n.unsignedIntegerValue() as u64);
        let link = attrs.objectForKey(unsafe { NSLinkAttributeName });
        let style = inline::run_style(bits, link.is_some(), look);
        let text = parsed.attributedSubstringFromRange(range).string();
        out.appendAttributedString(&run_piece(&text, font, color, style, link.as_deref()));
        at = range.location + range.length.max(1);
    }
    out
}

/// HighlightedMarkdownText's line spacing over the whole string.
pub(super) fn add_line_spacing(s: &NSMutableAttributedString, spacing: f64) {
    let style = NSMutableParagraphStyle::new();
    style.setLineSpacing(spacing);
    unsafe { s.addAttribute_value_range(NSParagraphStyleAttributeName, &style, NSRange::new(0, s.length())) };
}

/// `.strikethrough(true, color: .secondary)` over the whole string.
fn add_strikethrough(s: &NSMutableAttributedString) {
    let all = NSRange::new(0, s.length());
    unsafe {
        s.addAttribute_value_range(NSStrikethroughStyleAttributeName, &NSNumber::new_isize(1), all);
        s.addAttribute_value_range(NSStrikethroughColorAttributeName, &NSColor::secondaryLabelColor(), all);
    }
}

define_class!(
    // The cell of a text with links: once the text is clicked, its links
    // keep the colors they are drawn in, where AppKit turns them blue and
    // underlines them.
    #[unsafe(super(NSTextFieldCell, NSActionCell, NSCell, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudFlowTextCell"]
    struct FlowTextCell;

    impl FlowTextCell {
        #[unsafe(method_id(setUpFieldEditorAttributes:))]
        fn set_up_field_editor(&self, editor: &NSText) -> Retained<NSText> {
            let editor: Retained<NSText> = unsafe { msg_send![super(self), setUpFieldEditorAttributes: editor] };
            if let Some(view) = editor.downcast_ref::<NSTextView>() {
                let hand = NSCursor::pointingHandCursor();
                let look = NSDictionary::from_slices(&[unsafe { NSCursorAttributeName }], &[AsRef::<AnyObject>::as_ref(&*hand)]);
                unsafe { view.setLinkTextAttributes(Some(&look)) };
            }
            editor
        }
    }
);

/// A text made again for the width it is given.
type Refit = Box<dyn Fn(f64) -> Retained<NSAttributedString>>;

#[derive(Default)]
pub(super) struct FlowIvars {
    /// Whether the text wraps at the width it is laid out at, its container
    /// setting that width; else at the width it was made for.
    follows: Cell<bool>,
    refit: RefCell<Option<Refit>>,
}

define_class!(
    // A selectable text wrapping at the width it is laid out at, as a
    // SwiftUI `Text` does. AppKit's wraps at `preferredMaxLayoutWidth`.
    #[unsafe(super(NSTextField, objc2_app_kit::NSControl, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudFlowText"]
    #[ivars = FlowIvars]
    pub(super) struct FlowText;

    impl FlowText {
        #[unsafe(method(cellClass))]
        fn cell_class() -> Option<&'static AnyClass> {
            Some(FlowTextCell::class())
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            if self.ivars().follows.get() {
                self.wrap_at(self.alignmentRectForFrame(self.frame()).size.width);
            }
        }
    }
);

impl FlowText {
    /// `width` wide at most until it is laid out.
    fn new(mtm: MainThreadMarker, width: f64) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(FlowIvars::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: objc2_foundation::NSRect::ZERO] };
        this.setEditable(false);
        this.setBezeled(false);
        this.setBordered(false);
        this.setDrawsBackground(false);
        this.setSelectable(true);
        // Keeps the runs' looks once selected, and lets a click on a link
        // run open it.
        this.setAllowsEditingTextAttributes(true);
        this.setUsesSingleLineMode(false);
        this.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
        if let Some(cell) = this.cell() {
            cell.setScrollable(false);
            cell.setWraps(true);
        }
        this.setPreferredMaxLayoutWidth(width.max(1.0));
        this
    }

    fn wrap_at(&self, width: f64) {
        if width < 1.0 || (width - self.preferredMaxLayoutWidth()).abs() < 0.01 {
            return;
        }
        if let Some(refit) = self.ivars().refit.borrow().as_ref() {
            self.setAttributedStringValue(&refit(width));
        }
        self.setPreferredMaxLayoutWidth(width);
        self.invalidateIntrinsicContentSize();
    }
}

/// The width a flowing text is first measured at, before its container has
/// one.
const FIRST_WIDTH: f64 = 400.0;

/// The height of a line of a selectable text in SwiftUI: its ascender and
/// its descender, each rounded (28 points for a first heading of 24, whose
/// sum is 28.8; measured 2026-12-27).
fn line_height(font: &NSFont) -> Option<f64> {
    super::kit::line_height(font).map(|_| font.ascender().round() + (-font.descender()).round())
}

/// A selectable text for `s` that wraps at the width its container gives it,
/// of at most `lines` lines when given.
pub(super) fn text_field(mtm: MainThreadMarker, s: &NSAttributedString, lines: Option<usize>) -> Retained<NSTextField> {
    let field = FlowText::new(mtm, FIRST_WIDTH);
    field.setAttributedStringValue(&super::kit::lines_held(s, line_height));
    if let Some(n) = lines {
        field.setMaximumNumberOfLines(n as isize);
        if let Some(cell) = field.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
    }
    follow(&field);
    Retained::into_super(field)
}

fn follow(field: &FlowText) {
    field.ivars().follows.set(true);
    // It takes what its row leaves, and never widens the row.
    field.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    field.setContentCompressionResistancePriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
}

/// [`text_field`] of one font and color.
pub(super) fn plain_text(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor) -> Retained<NSTextField> {
    text_field(mtm, &super::kit::text_piece(text, color, font, None), None)
}

/// A text made again by `refit` for each width it is laid out at, not
/// selectable.
pub(super) fn refitted_text(mtm: MainThreadMarker, refit: impl Fn(f64) -> Retained<NSAttributedString> + 'static) -> Retained<NSTextField> {
    let field = FlowText::new(mtm, FIRST_WIDTH);
    field.setSelectable(false);
    field.setAttributedStringValue(&refit(FIRST_WIDTH));
    *field.ivars().refit.borrow_mut() = Some(Box::new(refit));
    follow(&field);
    Retained::into_super(field)
}

/// HighlightedMarkdownText: body text, highlighted links, 3 points of line
/// spacing.
fn highlighted(md: &str, font: &NSFont, color: &NSColor) -> Retained<NSMutableAttributedString> {
    let s = inline_markdown(md, font, color, LinkLook::Highlight);
    add_line_spacing(&s, layout::LINE_SPACING);
    s
}

// MARK: - Containers

pub(super) fn stack(mtm: MainThreadMarker, vertical: bool, spacing: f64) -> Retained<NSStackView> {
    let s = NSStackView::new(mtm);
    s.setOrientation(if vertical {
        NSUserInterfaceLayoutOrientation::Vertical
    } else {
        NSUserInterfaceLayoutOrientation::Horizontal
    });
    s.setAlignment(if vertical { NSLayoutAttribute::Leading } else { NSLayoutAttribute::CenterY });
    s.setSpacing(spacing);
    s
}

pub(super) fn pin_width(view: &NSView, width: f64) {
    view.widthAnchor().constraintEqualToConstant(width).setActive(true);
}

pub(super) fn pin_size(view: &NSView, size: NSSize) {
    view.widthAnchor().constraintEqualToConstant(size.width).setActive(true);
    view.heightAnchor().constraintEqualToConstant(size.height).setActive(true);
}

/// A custom box: `fill`, a `border` line `border_width` wide, corners of
/// `radius`, no title, no margins.
pub(super) fn custom_box(mtm: MainThreadMarker, fill: Tint, border: Option<Tint>, border_width: f64, radius: f64) -> Retained<NSBox> {
    let b = NSBox::new(mtm);
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setFillColor(&tint(fill));
    match border {
        Some(t) => {
            b.setBorderColor(&tint(t));
            b.setBorderWidth(border_width);
        }
        None => b.setBorderWidth(0.0),
    }
    b.setCornerRadius(radius);
    b.setContentViewMargins(NSSize::new(0.0, 0.0));
    b
}

/// A column whose views are as wide as it.
pub(super) fn wide_column(mtm: MainThreadMarker, spacing: f64) -> Retained<NSStackView> {
    let s = stack(mtm, true, spacing);
    s.setAlignment(NSLayoutAttribute::Width);
    s
}

/// `.clipShape(RoundedRectangle(cornerRadius:))`.
fn clip_corners(view: &NSView, radius: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
}

/// `Divider()`, at `opacity`, `width` long.
pub(super) fn divider(mtm: MainThreadMarker, opacity: f64, width: f64) -> Retained<NSBox> {
    let d = super::kit::rule(mtm, opacity);
    pin_width(&d, width);
    d
}

pub(super) fn symbol_image(name: &str, point_size: Option<f64>) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    Some(match point_size {
        Some(size) => {
            let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe { NSFontWeightRegular });
            image.imageWithSymbolConfiguration(&config).unwrap_or(image)
        }
        None => image,
    })
}

// MARK: - Blocks

/// HeadingView: the heading in Fira Sans at its level's size and weight,
/// links in the accent color, and a divider at 0.3 under levels 1 and 2.
pub fn heading_view(mtm: MainThreadMarker, text: &str, level: usize, scale: f64) -> Retained<NSStackView> {
    let v = wide_column(mtm, layout::HEADING_SPACING);
    let s = inline_markdown(text, &ns_font(layout::heading_font(level, scale)), &NSColor::labelColor(), LinkLook::Accent);
    add(&v, &text_field(mtm, &s, None));
    if layout::heading_has_divider(level) {
        add(&v, &rule(mtm, layout::HEADING_DIVIDER_OPACITY));
    }
    v
}

/// BlockquoteView: a 3 point rounded bar, then the text italic and
/// secondary, 10 points in.
pub fn blockquote_view(mtm: MainThreadMarker, text: &str, scale: f64) -> Retained<NSStackView> {
    let h = stack(mtm, false, layout::QUOTE_TEXT_INSET);
    h.setDistribution(NSStackViewDistribution::Fill);
    let bar = custom_box(mtm, layout::QUOTE_BAR, None, 0.0, layout::QUOTE_BAR_RADIUS);
    pin_width(&bar, layout::QUOTE_BAR_WIDTH);
    let font = with_traits(&ns_font(layout::body_font(scale)), false, true);
    let field = text_field(mtm, &highlighted(text, &font, &NSColor::secondaryLabelColor()), None);
    add(&h, &bar);
    add(&h, &field);
    bar.heightAnchor().constraintEqualToAnchor(&field.heightAnchor()).setActive(true);
    h
}

#[derive(Default)]
struct SidewaysIvars {
    /// Whether the gesture under way scrolls down the page rather than
    /// along the code, None before it has moved.
    down: Cell<Option<bool>>,
}

define_class!(
    // `ScrollView(.horizontal, showsIndicators: false)`: a scroll that runs
    // up or down is the page's, where a plain scroll view would swallow it.
    #[unsafe(super(NSScrollView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudSidewaysScrollView"]
    #[ivars = SidewaysIvars]
    struct SidewaysScroll;

    impl SidewaysScroll {
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            // A gesture keeps the way it set out in; a wheel's click has no
            // phase and is judged by itself.
            let down = &self.ivars().down;
            let wheel = event.phase().is_empty() && event.momentumPhase().is_empty();
            if wheel || event.phase().intersects(NSEventPhase::Began | NSEventPhase::MayBegin) {
                down.set(None);
            }
            let (x, y) = (event.scrollingDeltaX().abs(), event.scrollingDeltaY().abs());
            if down.get().is_none() && (x, y) != (0.0, 0.0) {
                down.set(Some(y >= x));
            }
            match (down.get().unwrap_or(true), unsafe { self.nextResponder() }) {
                (true, Some(next)) => next.scrollWheel(event),
                _ => unsafe { msg_send![super(self), scrollWheel: event] },
            }
        }
    }
);

impl SidewaysScroll {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SidewaysIvars::default());
        unsafe { msg_send![super(this), initWithFrame: objc2_foundation::NSRect::ZERO] }
    }
}

/// CodeBlockView: the code in the code font, unwrapped, 10 points of
/// padding, scrolling sideways with no scroller, on the window background
/// at 0.6 with a hairline border and corners of 6.
pub fn code_view(mtm: MainThreadMarker, code: &str, scale: f64) -> Retained<NSBox> {
    let field = NSTextField::labelWithString(&NSString::from_str(code), mtm);
    field.setFont(Some(&ns_font(layout::code_font(scale))));
    field.setTextColor(Some(&NSColor::labelColor()));
    field.setSelectable(true);
    let pad = layout::CODE_PADDING;
    let doc = stack(mtm, false, 0.0);
    doc.setEdgeInsets(NSEdgeInsets { top: pad, left: pad, bottom: pad, right: pad });
    add(&doc, &field);
    doc.setHuggingPriority_forOrientation(751.0, NSLayoutConstraintOrientation::Vertical);
    doc.setTranslatesAutoresizingMaskIntoConstraints(false);

    let scroll = SidewaysScroll::new(mtm);
    scroll.setHasHorizontalScroller(false);
    scroll.setHasVerticalScroller(false);
    scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
    scroll.setDrawsBackground(false);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setDocumentView(Some(&doc));
    let clip = scroll.contentView();
    doc.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
    doc.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
    doc.widthAnchor().constraintGreaterThanOrEqualToAnchor(&clip.widthAnchor()).setActive(true);
    scroll.heightAnchor().constraintEqualToAnchor(&doc.heightAnchor()).setActive(true);

    let b = custom_box(mtm, layout::CODE_BACKGROUND, Some(layout::CODE_BORDER), layout::BORDER_WIDTH, layout::CORNER_RADIUS);
    padded(&b, &scroll, 0.0, 0.0);
    clip_corners(&b, layout::CORNER_RADIUS);
    b
}

fn table_row(mtm: MainThreadMarker, cells: &[String], font: &NSFont, lines: usize, padding: (f64, f64), fill: Tint) -> Retained<NSBox> {
    let row = stack(mtm, false, 0.0);
    row.setDistribution(NSStackViewDistribution::FillEqually);
    for cell in cells {
        let s = inline_markdown(cell, font, &NSColor::labelColor(), LinkLook::Accent);
        let field = text_field(mtm, &s, Some(lines));
        let pad = wide_column(mtm, 0.0);
        pad.setEdgeInsets(NSEdgeInsets { top: padding.1, left: padding.0, bottom: padding.1, right: padding.0 });
        pad.setHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
        pad.setHuggingPriority_forOrientation(751.0, NSLayoutConstraintOrientation::Vertical);
        add(&pad, &field);
        add(&row, &pad);
    }
    filled(mtm, &row, &tint(fill), (0.0, 0.0))
}

/// MarkdownTableView: a semibold header row on secondary at 0.12, body rows
/// in the small font with every second row shaded, each cell an equal share
/// of the width, all in a hairline border with corners of 6.
pub fn table_view(mtm: MainThreadMarker, table: &ParsedTable, scale: f64) -> Retained<NSBox> {
    let column = wide_column(mtm, 0.0);
    let header_font = ns_font(layout::body_semibold(scale));
    let header = table_row(mtm, &table.headers, &header_font, layout::HEADER_LINE_LIMIT, layout::HEADER_PADDING, layout::HEADER_BACKGROUND);
    add(&column, &header);
    let cell_font = ns_font(layout::small_font(scale));
    for (i, row) in table.rows.iter().enumerate() {
        add(&column, &table_row(mtm, row, &cell_font, layout::CELL_LINE_LIMIT, layout::CELL_PADDING, layout::row_background(i)));
    }
    let b = custom_box(mtm, Tint::Clear, Some(layout::TABLE_BORDER), layout::BORDER_WIDTH, layout::CORNER_RADIUS);
    padded(&b, &column, 0.0, 0.0);
    clip_corners(&b, layout::CORNER_RADIUS);
    b
}

/// What the checkboxes of a note write through: the note, its text now, and
/// the caller's `onContentChanged`.
pub struct Checkboxes {
    file_path: String,
    content: RefCell<String>,
    on_change: Rc<dyn Fn(String)>,
}

impl Checkboxes {
    /// `item`'s box flipped in the note on disk.
    fn toggle(&self, item: &ObsidianListItem) {
        let new = list::toggle_checkbox(&FileNoteWriter, &self.file_path, &self.content.borrow(), item);
        if let Some(new) = new {
            *self.content.borrow_mut() = new.clone();
            (self.on_change)(new);
        }
    }
}

/// ObsidianListBlockView: one row per item, indented 16 points a level; a
/// checkbox (a symbol that is a button, green when checked) or a marker
/// ("N." or "•", secondary) at least 14 wide and right aligned, 6 points
/// before the text; a checked item struck through in secondary.
pub fn list_view(mtm: MainThreadMarker, items: &[ObsidianListItem], note: &Rc<Checkboxes>, scale: f64) -> Retained<NSStackView> {
    let v = wide_column(mtm, layout::LIST_SPACING);
    let body = ns_font(layout::body_font(scale));
    for (index, item) in items.iter().enumerate() {
        let row = stack(mtm, false, layout::MARKER_SPACING);
        row.setAlignment(NSLayoutAttribute::FirstBaseline);
        row.setDistribution(NSStackViewDistribution::Fill);
        row.setEdgeInsets(NSEdgeInsets { top: 0.0, left: layout::list_indent(item.level), bottom: 0.0, right: 0.0 });
        let marker: Retained<NSView> = match item.check_state {
            Some(checked) => {
                let (symbol, color) = layout::checkbox_symbol(checked);
                let image = symbol_image(symbol, Some(body.pointSize())).unwrap_or_else(NSImage::new);
                let button = symbol_on_baseline(mtm, &image, body.pointSize(), unsafe { NSFontWeightRegular }, &tint(color));
                let (note, item) = (note.clone(), item.clone());
                button.stand(Stands::Trailing, None);
                button.on_press(symbol, move || note.toggle(&item));
                Retained::into_super(button)
            }
            None => {
                let field = NSTextField::labelWithString(&NSString::from_str(&list::marker_text(items, index)), mtm);
                field.setFont(Some(&body));
                field.setTextColor(Some(&NSColor::secondaryLabelColor()));
                field.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                Retained::into_super(Retained::into_super(field))
            }
        };
        marker.setContentHuggingPriority_forOrientation(751.0, NSLayoutConstraintOrientation::Horizontal);
        marker.widthAnchor().constraintGreaterThanOrEqualToConstant(layout::MARKER_MIN_WIDTH).setActive(true);
        let s = highlighted(&item.text, &body, &NSColor::labelColor());
        if item.check_state == Some(true) {
            add_strikethrough(&s);
        }
        add(&row, &marker);
        add(&row, &text_field(mtm, &s, None));
        add(&v, &row);
    }
    v
}

/// ObsidianImageView: a remote image is not fetched (the photo symbol and
/// the alt text or URL); a local one is fit to the width with corners of 6;
/// one that does not load shows a badge and the alt or "Image not found".
pub fn image_view(mtm: MainThreadMarker, alt: &str, path: &str) -> (Retained<NSView>, ImageLook) {
    let loaded = if path.contains("://") {
        None
    } else {
        NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
    };
    let look = layout::image_look(alt, path, loaded.is_some());
    let view: Retained<NSView> = match (&look, loaded) {
        (ImageLook::Loaded { accessibility_label }, Some(image)) => {
            let size = image.size();
            let iv = NSImageView::imageViewWithImage(&image, mtm);
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            clip_corners(&iv, layout::IMAGE_CORNER_RADIUS);
            iv.setAccessibilityLabel(Some(&NSString::from_str(accessibility_label)));
            // As wide as the column, at its own shape.
            for o in [NSLayoutConstraintOrientation::Horizontal, NSLayoutConstraintOrientation::Vertical] {
                iv.setContentHuggingPriority_forOrientation(1.0, o);
                iv.setContentCompressionResistancePriority_forOrientation(1.0, o);
            }
            let shape = if size.width > 0.0 { size.height / size.width } else { 0.0 };
            iv.heightAnchor().constraintEqualToAnchor_multiplier(&iv.widthAnchor(), shape).setActive(true);
            Retained::into_super(Retained::into_super(iv))
        }
        (ImageLook::Remote { symbol, text }, _) | (ImageLook::Missing { symbol, text }, _) => {
            let h = stack(mtm, false, 8.0);
            if let Some(image) = symbol_image(symbol, None) {
                let iv = NSImageView::imageViewWithImage(&image, mtm);
                iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                iv.setContentHuggingPriority_forOrientation(751.0, NSLayoutConstraintOrientation::Horizontal);
                add(&h, &iv);
            }
            h.setDistribution(NSStackViewDistribution::Fill);
            let field = plain_text(mtm, text, &NSFont::systemFontOfSize(layout::CAPTION_SYSTEM_SIZE), &NSColor::secondaryLabelColor());
            field.setSelectable(false);
            add(&h, &field);
            Retained::into_super(h)
        }
        // `image_look` says Loaded only when an image loaded.
        (ImageLook::Loaded { .. }, None) => unreachable!("a loaded look has an image"),
    };
    (view, look)
}

/// One block's view, as ObsidianMarkdownView's `switch` builds it.
fn block_view(mtm: MainThreadMarker, block: &ObsidianBlock, note: &Rc<Checkboxes>, scale: f64, load_math: bool) -> Retained<NSView> {
    let body = ns_font(layout::body_font(scale));
    match block {
        ObsidianBlock::Text(text) => {
            let s = highlighted(&inline::process_inline_for_obsidian(text), &body, &NSColor::labelColor());
            Retained::into_super(Retained::into_super(text_field(mtm, &s, None)))
        }
        ObsidianBlock::Table(table) => Retained::into_super(table_view(mtm, table, scale)),
        ObsidianBlock::Code(code) => Retained::into_super(code_view(mtm, code, scale)),
        ObsidianBlock::List(items) => Retained::into_super(list_view(mtm, items, note, scale)),
        ObsidianBlock::Math(expr) => {
            Retained::into_super(Retained::into_super(super::katex::math_block(mtm, expr, scale, load_math)))
        }
        ObsidianBlock::Blockquote(text) => {
            Retained::into_super(blockquote_view(mtm, &inline::process_inline_for_obsidian(text), scale))
        }
        ObsidianBlock::HorizontalRule => Retained::into_super(rule(mtm, layout::RULE_OPACITY)),
        ObsidianBlock::Heading(text, level) => {
            Retained::into_super(heading_view(mtm, &inline::process_inline_for_obsidian(text), *level, scale))
        }
        ObsidianBlock::Image { alt, path } => image_view(mtm, alt, path).0,
    }
}

/// ObsidianMarkdownView: the note's blocks, 8 points apart, as wide as the
/// view they stand in.
pub struct MarkdownView {
    pub view: Retained<NSStackView>,
    /// Each block and the column of one that holds its view, so that the view
    /// can be replaced where it stands.
    blocks: RefCell<Vec<(ObsidianBlock, Retained<NSStackView>)>>,
    note: Rc<Checkboxes>,
    scale: f64,
    load_math: bool,
}

impl MarkdownView {
    /// `on_change` gets the note's new text after a checkbox is flipped.
    /// `load_math` false builds the math views without loading KaTeX from its
    /// CDN (the selftest).
    pub fn new(
        mtm: MainThreadMarker,
        content: &str,
        file_path: &str,
        env: &dyn ImageEnv,
        on_change: Rc<dyn Fn(String)>,
        scale: f64,
        load_math: bool,
    ) -> Self {
        let this = MarkdownView {
            view: wide_column(mtm, layout::BLOCK_SPACING),
            blocks: RefCell::new(vec![]),
            note: Rc::new(Checkboxes { file_path: file_path.into(), content: RefCell::new(String::new()), on_change }),
            scale,
            load_math,
        };
        this.update(mtm, content, env);
        this
    }

    /// The note's text now: only the blocks that differ are drawn again, so
    /// the rest keep their place, their selection and their loaded math, as
    /// SwiftUI's do.
    pub fn update(&self, mtm: MainThreadMarker, content: &str, env: &dyn ImageEnv) {
        *self.note.content.borrow_mut() = content.to_string();
        let new = blocks::parse_blocks(content, &self.note.file_path, env);
        let mut old = self.blocks.borrow_mut();
        let shared = new.len().min(old.len());
        for (_, holder) in old.drain(shared..) {
            self.view.removeArrangedSubview(&holder);
            holder.removeFromSuperview();
        }
        for (i, block) in new.into_iter().enumerate() {
            let holder = match old.get(i) {
                Some((same, _)) if *same == block => continue,
                Some((_, holder)) => holder.clone(),
                None => {
                    let holder = wide_column(mtm, 0.0);
                    add(&self.view, &holder);
                    holder
                }
            };
            super::header::clear(&holder);
            add(&holder, &block_view(mtm, &block, &self.note, self.scale, self.load_math));
            if i < old.len() {
                old[i].0 = block;
            } else {
                old.push((block, holder));
            }
        }
    }
}

// MARK: - Selftest

fn class_name(o: &AnyObject) -> String {
    o.class().name().to_string_lossy().into_owned()
}

fn field_text(view: &NSView) -> String {
    view.downcast_ref::<NSTextField>().map(|f| f.stringValue().to_string()).unwrap_or_default()
}

/// A one pixel PNG, for the loaded image view.
const PIXEL_PNG: [u8; 67] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00,
    0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// An image environment with no saved vaults, for the selftest's note.
struct NoVaults;

impl ImageEnv for NoVaults {
    fn file_exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }
    fn saved_vault_paths(&self) -> Vec<String> {
        Vec::new()
    }
}

/// One line per markdown view, each built and never put on screen.
pub fn selftest_lines(mtm: MainThreadMarker) -> Vec<String> {
    let mut lines = Vec::new();
    let width = 380.0;

    let s = inline_markdown(
        "**bold** *it* `code` ~~gone~~ [link](https://example.com)",
        &ns_font(layout::body_font(1.0)),
        &NSColor::labelColor(),
        LinkLook::Highlight,
    );
    let mut runs = 0;
    let mut at = 0;
    while at < s.length() {
        let mut r = NSRange::new(at, 1);
        let _ = unsafe { s.attributesAtIndex_effectiveRange(at, &mut r) };
        runs += 1;
        at = r.location + r.length.max(1);
    }
    lines.push(format!("view markdown.inline: text={:?} runs={runs}", s.string().to_string()));

    let h = heading_view(mtm, "Title with [[a link]]", 1, 1.0);
    let views = h.arrangedSubviews();
    lines.push(format!(
        "view markdown.heading: {} text={:?} divider={}",
        class_name(&h),
        field_text(&views.objectAtIndex(0)),
        views.count() == 2
    ));

    let q = blockquote_view(mtm, "a quoted *line*", 1.0);
    lines.push(format!(
        "view markdown.blockquote: {} text={:?} parts={}",
        class_name(&q),
        field_text(&q.arrangedSubviews().objectAtIndex(1)),
        q.arrangedSubviews().count()
    ));

    let laid_out = |v: &NSView| {
        pin_width(v, width);
        v.layoutSubtreeIfNeeded();
        v.fittingSize()
    };
    let c = code_view(mtm, "let x = 1;\nprint(x)", 1.0);
    let size = laid_out(&c);
    lines.push(format!("view markdown.code: {} size={}x{}", class_name(&c), size.width, size.height));

    let table = ParsedTable {
        headers: vec!["Name".into(), "Value".into()],
        rows: vec![vec!["a".into(), "1".into()], vec!["b".into(), "2".into()]],
    };
    let t = table_view(mtm, &table, 1.0);
    lines.push(format!(
        "view markdown.table: {} headers={} rows={} height={}",
        class_name(&t),
        table.headers.len(),
        table.rows.len(),
        laid_out(&t).height
    ));

    let items: Vec<ObsidianListItem> = ["1. one", "2. two", "  - [ ] open", "  - [x] done", "- plain"]
        .iter()
        .enumerate()
        .map(|(n, l)| list::parse_list_item(l, n))
        .collect();
    let note = Rc::new(Checkboxes { file_path: "/nonexistent/note.md".into(), content: RefCell::new(String::new()), on_change: Rc::new(|_| {}) });
    let l = list_view(mtm, &items, &note, 1.0);
    let markers: Vec<String> = (0..items.len()).filter(|&i| items[i].check_state.is_none()).map(|i| list::marker_text(&items, i)).collect();
    lines.push(format!(
        "view markdown.list: {} rows={} checkboxes={} markers={:?}",
        class_name(&l),
        l.arrangedSubviews().count(),
        items.len() - markers.len(),
        markers
    ));

    // A long text wraps again at each width its column is given.
    let long = plain_text(mtm, &"some words to wrap ".repeat(20), &ns_font(layout::body_font(1.0)), &NSColor::labelColor());
    let column = wide_column(mtm, 0.0);
    add(&column, &long);
    let w = column.widthAnchor().constraintEqualToConstant(width);
    w.setActive(true);
    let heights: Vec<f64> = [width, 2.0 * width, width]
        .iter()
        .map(|&at| {
            w.setConstant(at);
            for _ in 0..3 {
                column.layoutSubtreeIfNeeded();
            }
            column.fittingSize().height
        })
        .collect();
    lines.push(format!("view markdown.reflow: heights={heights:?} text_width={}", long.frame().size.width));

    let dir = std::env::temp_dir().join(format!("loupe-hud-selftest-{}", std::process::id()));
    let png = dir.join("pixel.png");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&png, PIXEL_PNG);
    for (name, alt, path) in [
        ("remote", "", "https://example.com/p.png".to_string()),
        ("loaded", "a pixel", png.to_string_lossy().into_owned()),
        ("missing", "", dir.join("absent.png").to_string_lossy().into_owned()),
    ] {
        let (v, look) = image_view(mtm, alt, &path);
        lines.push(format!("view markdown.image.{name}: {} look={look:?}", class_name(&v)));
    }

    let rule = divider(mtm, layout::RULE_OPACITY, width);
    lines.push(format!("view markdown.rule: {} alpha={}", class_name(&rule), rule.alphaValue()));

    let note = format!(
        "# Note\n\nSome *text* and [[Other]] with $x^2$.\n\n> quoted\n\n```\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [ ] task\n\n$$\n\\frac{{a}}{{b}}\n$$\n\n***\n\n![[{}]]\n",
        png.to_string_lossy()
    );
    let path = dir.join("note.md").to_string_lossy().into_owned();
    let m = MarkdownView::new(mtm, &note, &path, &NoVaults, Rc::new(|_| {}), 1.0, false);
    let shown = || -> Vec<Retained<NSView>> { m.view.arrangedSubviews().iter().map(|h| h.downcast::<NSStackView>().expect("a holder").arrangedSubviews().objectAtIndex(0)).collect() };
    let before = shown();
    let kinds: Vec<&str> = m.blocks.borrow().iter().map(|(b, _)| b.kind()).collect();
    let classes: Vec<String> = before.iter().map(|s| class_name(s)).collect();
    lines.push(format!("view markdown.note: blocks={kinds:?} views={classes:?}"));
    m.update(mtm, &note.replace("- [ ] task", "- [x] task"), &NoVaults);
    let after = shown();
    let redrawn: Vec<&str> = kinds.iter().zip(before.iter().zip(&after)).filter(|(_, (a, b))| !std::ptr::eq(&***a, &***b)).map(|(k, _)| *k).collect();
    lines.push(format!("view markdown.checkbox: redrawn={redrawn:?}"));
    let _ = std::fs::remove_dir_all(&dir);
    lines
}
