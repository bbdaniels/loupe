//! The markdown views (ObsidianMarkdownView.swift, MarkdownBlocks.swift),
//! built in AppKit by hand. Every decision, number and string comes from
//! `crate::markdown`; this file only turns them into views.
//!
//! The views are built for one width and one scale, as the SwiftUI views
//! are laid out for one proposal: a caller rebuilds them when either
//! changes (SwiftUI reflows by itself; a visible difference only while a
//! window is being resized, deferred).
//!
//! Known visible differences, all deferred:
//! - Text selection: the labels are selectable NSTextFields, so a selection
//!   stays within one block, where SwiftUI's `.textSelection(.enabled)` is
//!   per `Text` too but draws its own highlight.
//! - Links: AppKit may draw a link run in its link color with an underline
//!   once the field is selected, where SwiftUI keeps the highlight
//!   (HighlightedMarkdownText) or the accent color (headings, tables).
//! - `.code` runs use the system monospaced font at the run's size; SwiftUI
//!   asks the custom font for a monospaced variant, which Fira Sans lacks,
//!   and falls back the same way only on some systems.
//! - `Color.secondary.opacity(x)` is the secondary label color with its
//!   alpha set to x, not multiplied by x.
//! - `Divider()` is an NSBox separator, a hair lighter than SwiftUI's.
//! - A line limit truncates the last visible line with an ellipsis, as
//!   SwiftUI does, but AppKit truncates at a word where SwiftUI may not.

use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSBackgroundColorAttributeName, NSBox, NSBoxType, NSButton, NSColor,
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

use super::kit::Faded;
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

/// A selectable wrapping label for `s`, `width` wide at most, of at most
/// `lines` lines when given.
pub(super) fn text_field(mtm: MainThreadMarker, s: &NSAttributedString, width: f64, lines: Option<usize>) -> Retained<NSTextField> {
    let field = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
    field.setAttributedStringValue(&super::kit::natural_lines(s));
    field.setSelectable(true);
    // Lets a click on a link run open it.
    field.setAllowsEditingTextAttributes(true);
    field.setPreferredMaxLayoutWidth(width.max(1.0));
    if let Some(n) = lines {
        field.setMaximumNumberOfLines(n as isize);
        if let Some(cell) = field.cell() {
            cell.setTruncatesLastVisibleLine(true);
        }
    }
    field
}

/// HighlightedMarkdownText: body text, highlighted links, 3 points of line
/// spacing. The one drawing for the markdown blocks and for slice V3's info
/// popover (`ui/header.rs`), which passes its own font and width.
pub(super) fn highlighted_text(mtm: MainThreadMarker, md: &str, font: &NSFont, color: &NSColor, width: f64) -> Retained<NSTextField> {
    let s = inline_markdown(md, font, color, LinkLook::Highlight);
    add_line_spacing(&s, layout::LINE_SPACING);
    text_field(mtm, &s, width, None)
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

/// `content` in `b`, the box sized to it and held at that size.
fn boxed(b: &NSBox, content: &NSView) {
    content.setFrameSize(content.fittingSize());
    b.setContentView(Some(content));
    b.sizeToFit();
    pin_size(b, b.frame().size);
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
pub fn heading_view(mtm: MainThreadMarker, text: &str, level: usize, scale: f64, width: f64) -> Retained<NSStackView> {
    let v = stack(mtm, true, layout::HEADING_SPACING);
    let s = inline_markdown(text, &ns_font(layout::heading_font(level, scale)), &NSColor::labelColor(), LinkLook::Accent);
    v.addArrangedSubview(&text_field(mtm, &s, width, None));
    if layout::heading_has_divider(level) {
        v.addArrangedSubview(&divider(mtm, layout::HEADING_DIVIDER_OPACITY, width));
    }
    v
}

/// BlockquoteView: a 3 point rounded bar, then the text italic and
/// secondary, 10 points in.
pub fn blockquote_view(mtm: MainThreadMarker, text: &str, scale: f64, width: f64) -> Retained<NSStackView> {
    let h = stack(mtm, false, layout::QUOTE_TEXT_INSET);
    h.setAlignment(NSLayoutAttribute::Top);
    let bar = custom_box(mtm, layout::QUOTE_BAR, None, 0.0, layout::QUOTE_BAR_RADIUS);
    bar.widthAnchor().constraintEqualToConstant(layout::QUOTE_BAR_WIDTH).setActive(true);
    let font = with_traits(&ns_font(layout::body_font(scale)), false, true);
    let field = highlighted_text(
        mtm,
        text,
        &font,
        &NSColor::secondaryLabelColor(),
        width - layout::QUOTE_BAR_WIDTH - layout::QUOTE_TEXT_INSET,
    );
    h.addArrangedSubview(&bar);
    h.addArrangedSubview(&field);
    bar.heightAnchor().constraintEqualToAnchor(&field.heightAnchor()).setActive(true);
    h
}

/// CodeBlockView: the code in the code font, unwrapped, 10 points of
/// padding, scrolling sideways with no scroller, on the window background
/// at 0.6 with a hairline border and corners of 6.
pub fn code_view(mtm: MainThreadMarker, code: &str, scale: f64, width: f64) -> Retained<NSBox> {
    let field = NSTextField::labelWithString(&NSString::from_str(code), mtm);
    field.setFont(Some(&ns_font(layout::code_font(scale))));
    field.setTextColor(Some(&NSColor::labelColor()));
    field.setSelectable(true);
    let pad = layout::CODE_PADDING;
    let doc = stack(mtm, false, 0.0);
    doc.setEdgeInsets(NSEdgeInsets { top: pad, left: pad, bottom: pad, right: pad });
    doc.addArrangedSubview(&field);
    let fit = doc.fittingSize();
    doc.setFrameSize(NSSize::new(fit.width.max(width), fit.height));

    let scroll = NSScrollView::new(mtm);
    scroll.setHasHorizontalScroller(false);
    scroll.setHasVerticalScroller(false);
    scroll.setDrawsBackground(false);
    scroll.setDocumentView(Some(&doc));
    scroll.setFrameSize(NSSize::new(width, fit.height));

    let b = custom_box(mtm, layout::CODE_BACKGROUND, Some(layout::CODE_BORDER), layout::BORDER_WIDTH, layout::CORNER_RADIUS);
    b.setContentView(Some(&scroll));
    b.setFrameSize(NSSize::new(width, fit.height));
    pin_size(&b, NSSize::new(width, fit.height));
    b
}

fn table_row(mtm: MainThreadMarker, cells: &[String], font: &NSFont, lines: usize, padding: (f64, f64), fill: Tint, width: f64) -> Retained<NSBox> {
    let row = stack(mtm, false, 0.0);
    row.setDistribution(NSStackViewDistribution::FillEqually);
    row.setAlignment(NSLayoutAttribute::Top);
    let cell_width = width / cells.len().max(1) as f64 - 2.0 * padding.0;
    for cell in cells {
        let s = inline_markdown(cell, font, &NSColor::labelColor(), LinkLook::Accent);
        let field = text_field(mtm, &s, cell_width, Some(lines));
        let pad = stack(mtm, false, 0.0);
        pad.setEdgeInsets(NSEdgeInsets { top: padding.1, left: padding.0, bottom: padding.1, right: padding.0 });
        pad.addArrangedSubview(&field);
        row.addArrangedSubview(&pad);
    }
    pin_width(&row, width);
    let b = custom_box(mtm, fill, None, 0.0, 0.0);
    boxed(&b, &row);
    b
}

/// MarkdownTableView: a semibold header row on secondary at 0.12, body rows
/// in the small font with every second row shaded, each cell an equal share
/// of the width, all in a hairline border with corners of 6.
pub fn table_view(mtm: MainThreadMarker, table: &ParsedTable, scale: f64, width: f64) -> Retained<NSBox> {
    let column = stack(mtm, true, 0.0);
    let header_font = ns_font(layout::body_semibold(scale));
    column.addArrangedSubview(&table_row(
        mtm,
        &table.headers,
        &header_font,
        layout::HEADER_LINE_LIMIT,
        layout::HEADER_PADDING,
        layout::HEADER_BACKGROUND,
        width,
    ));
    let cell_font = ns_font(layout::small_font(scale));
    for (i, row) in table.rows.iter().enumerate() {
        column.addArrangedSubview(&table_row(
            mtm,
            row,
            &cell_font,
            layout::CELL_LINE_LIMIT,
            layout::CELL_PADDING,
            layout::row_background(i),
            width,
        ));
    }
    let b = custom_box(mtm, Tint::Clear, Some(layout::TABLE_BORDER), layout::BORDER_WIDTH, layout::CORNER_RADIUS);
    boxed(&b, &column);
    b
}

/// What a checkbox's click needs: the note, its text when drawn, the item,
/// and the caller's `onContentChanged`.
pub struct CheckboxIvars {
    file_path: String,
    raw_content: String,
    item: ObsidianListItem,
    on_change: Rc<dyn Fn(String)>,
}

define_class!(
    // A checkbox's target: flips the box in the note on disk.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudCheckboxTarget"]
    #[ivars = CheckboxIvars]
    pub struct CheckboxTarget;

    impl CheckboxTarget {
        #[unsafe(method(toggle:))]
        fn toggle(&self, _sender: Option<&AnyObject>) {
            let i = self.ivars();
            if let Some(new_content) = list::toggle_checkbox(&FileNoteWriter, &i.file_path, &i.raw_content, &i.item) {
                (i.on_change)(new_content);
            }
        }
    }
);

impl CheckboxTarget {
    fn new(mtm: MainThreadMarker, ivars: CheckboxIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    // ObsidianListBlockView: a vertical stack that keeps its checkboxes'
    // targets alive (a button holds its target weakly).
    #[unsafe(super(NSStackView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudListBlockView"]
    #[ivars = RefCell<Vec<Retained<CheckboxTarget>>>]
    pub struct ListBlockView;
);

impl ListBlockView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(Vec::new()));
        unsafe { msg_send![super(this), initWithFrame: objc2_foundation::NSRect::ZERO] }
    }

    pub fn checkbox_count(&self) -> usize {
        self.ivars().borrow().len()
    }
}

/// ObsidianListBlockView: one row per item, indented 16 points a level; a
/// checkbox (a borderless symbol button, green when checked) or a marker
/// ("N." or "•", secondary) at least 14 wide and right aligned, 6 points
/// before the text; a checked item struck through in secondary.
pub fn list_view(
    mtm: MainThreadMarker,
    items: &[ObsidianListItem],
    file_path: &str,
    raw_content: &str,
    on_change: Rc<dyn Fn(String)>,
    scale: f64,
    width: f64,
) -> Retained<ListBlockView> {
    let v = ListBlockView::new(mtm);
    v.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    v.setAlignment(NSLayoutAttribute::Leading);
    v.setSpacing(layout::LIST_SPACING);
    let body = ns_font(layout::body_font(scale));
    for (index, item) in items.iter().enumerate() {
        let row = stack(mtm, false, layout::MARKER_SPACING);
        row.setAlignment(NSLayoutAttribute::FirstBaseline);
        let indent = layout::list_indent(item.level);
        row.setEdgeInsets(NSEdgeInsets { top: 0.0, left: indent, bottom: 0.0, right: 0.0 });
        let marker: Retained<NSView> = match item.check_state {
            Some(checked) => {
                let (symbol, color) = layout::checkbox_symbol(checked);
                let target = CheckboxTarget::new(
                    mtm,
                    CheckboxIvars {
                        file_path: file_path.into(),
                        raw_content: raw_content.into(),
                        item: item.clone(),
                        on_change: on_change.clone(),
                    },
                );
                let image = symbol_image(symbol, Some(body.pointSize())).unwrap_or_else(NSImage::new);
                let button = unsafe {
                    NSButton::buttonWithImage_target_action(&image, Some(&target), Some(sel!(toggle:)), mtm)
                };
                button.setBordered(false);
                button.setContentTintColor(Some(&tint(color)));
                v.ivars().borrow_mut().push(target);
                Retained::into_super(Retained::into_super(button))
            }
            None => {
                let field = NSTextField::labelWithString(&NSString::from_str(&list::marker_text(items, index)), mtm);
                field.setFont(Some(&body));
                field.setTextColor(Some(&NSColor::secondaryLabelColor()));
                field.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                Retained::into_super(Retained::into_super(field))
            }
        };
        marker.widthAnchor().constraintGreaterThanOrEqualToConstant(layout::MARKER_MIN_WIDTH).setActive(true);
        let text_width = width - indent - layout::MARKER_MIN_WIDTH - layout::MARKER_SPACING;
        let s = inline_markdown(&item.text, &body, &NSColor::labelColor(), LinkLook::Highlight);
        add_line_spacing(&s, layout::LINE_SPACING);
        if item.check_state == Some(true) {
            add_strikethrough(&s);
        }
        row.addArrangedSubview(&marker);
        row.addArrangedSubview(&text_field(mtm, &s, text_width, None));
        v.addArrangedSubview(&row);
    }
    v
}

/// ObsidianImageView: a remote image is not fetched (the photo symbol and
/// the alt text or URL); a local one is fit to the width with corners of 6;
/// one that does not load shows a badge and the alt or "Image not found".
pub fn image_view(mtm: MainThreadMarker, alt: &str, path: &str, width: f64) -> (Retained<NSView>, ImageLook) {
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
            iv.setWantsLayer(true);
            if let Some(layer) = iv.layer() {
                layer.setCornerRadius(layout::IMAGE_CORNER_RADIUS);
                layer.setMasksToBounds(true);
            }
            iv.setAccessibilityLabel(Some(&NSString::from_str(accessibility_label)));
            let height = if size.width > 0.0 { width * size.height / size.width } else { 0.0 };
            pin_size(&iv, NSSize::new(width, height));
            Retained::into_super(Retained::into_super(iv))
        }
        (ImageLook::Remote { symbol, text }, _) | (ImageLook::Missing { symbol, text }, _) => {
            let h = stack(mtm, false, 8.0);
            if let Some(image) = symbol_image(symbol, None) {
                let iv = NSImageView::imageViewWithImage(&image, mtm);
                iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                h.addArrangedSubview(&iv);
            }
            let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            field.setFont(Some(&NSFont::systemFontOfSize(layout::CAPTION_SYSTEM_SIZE)));
            field.setTextColor(Some(&NSColor::secondaryLabelColor()));
            h.addArrangedSubview(&field);
            Retained::into_super(h)
        }
        // `image_look` says Loaded only when an image loaded.
        (ImageLook::Loaded { .. }, None) => unreachable!("a loaded look has an image"),
    };
    (view, look)
}

/// One block's view, as ObsidianMarkdownView's `switch` builds it.
#[allow(clippy::too_many_arguments)]
fn block_view(
    mtm: MainThreadMarker,
    block: &ObsidianBlock,
    content: &str,
    file_path: &str,
    on_change: &Rc<dyn Fn(String)>,
    scale: f64,
    width: f64,
    load_math: bool,
) -> Retained<NSView> {
    let body = ns_font(layout::body_font(scale));
    match block {
        ObsidianBlock::Text(text) => Retained::into_super(Retained::into_super(highlighted_text(
            mtm,
            &inline::process_inline_for_obsidian(text),
            &body,
            &NSColor::labelColor(),
            width,
        ))),
        ObsidianBlock::Table(table) => Retained::into_super(table_view(mtm, table, scale, width)),
        ObsidianBlock::Code(code) => Retained::into_super(code_view(mtm, code, scale, width)),
        ObsidianBlock::List(items) => {
            Retained::into_super(Retained::into_super(list_view(mtm, items, file_path, content, on_change.clone(), scale, width)))
        }
        ObsidianBlock::Math(expr) => {
            Retained::into_super(Retained::into_super(super::katex::math_block(mtm, expr, scale, width, load_math)))
        }
        ObsidianBlock::Blockquote(text) => {
            Retained::into_super(blockquote_view(mtm, &inline::process_inline_for_obsidian(text), scale, width))
        }
        ObsidianBlock::HorizontalRule => Retained::into_super(divider(mtm, layout::RULE_OPACITY, width)),
        ObsidianBlock::Heading(text, level) => {
            Retained::into_super(heading_view(mtm, &inline::process_inline_for_obsidian(text), *level, scale, width))
        }
        ObsidianBlock::Image { alt, path } => image_view(mtm, alt, path, width).0,
    }
}

/// ObsidianMarkdownView: the note's blocks, 8 points apart. `on_change`
/// gets the note's new text after a checkbox is flipped. `load_math` false
/// builds the math views without loading KaTeX from its CDN (the selftest).
#[allow(clippy::too_many_arguments)]
pub fn obsidian_markdown_view(
    mtm: MainThreadMarker,
    content: &str,
    file_path: &str,
    env: &dyn ImageEnv,
    on_change: Rc<dyn Fn(String)>,
    scale: f64,
    width: f64,
    load_math: bool,
) -> (Retained<NSStackView>, Vec<ObsidianBlock>) {
    let v = stack(mtm, true, layout::BLOCK_SPACING);
    let parsed = blocks::parse_blocks(content, file_path, env);
    for block in &parsed {
        v.addArrangedSubview(&block_view(mtm, block, content, file_path, &on_change, scale, width, load_math));
    }
    (v, parsed)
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

    let h = heading_view(mtm, "Title with [[a link]]", 1, 1.0, width);
    let views = h.arrangedSubviews();
    lines.push(format!(
        "view markdown.heading: {} text={:?} divider={}",
        class_name(&h),
        field_text(&views.objectAtIndex(0)),
        views.count() == 2
    ));

    let q = blockquote_view(mtm, "a quoted *line*", 1.0, width);
    lines.push(format!(
        "view markdown.blockquote: {} text={:?} parts={}",
        class_name(&q),
        field_text(&q.arrangedSubviews().objectAtIndex(1)),
        q.arrangedSubviews().count()
    ));

    let c = code_view(mtm, "let x = 1;\nprint(x)", 1.0, width);
    lines.push(format!("view markdown.code: {} size={}x{}", class_name(&c), c.frame().size.width, c.frame().size.height));

    let table = ParsedTable {
        headers: vec!["Name".into(), "Value".into()],
        rows: vec![vec!["a".into(), "1".into()], vec!["b".into(), "2".into()]],
    };
    let t = table_view(mtm, &table, 1.0, width);
    lines.push(format!(
        "view markdown.table: {} headers={} rows={} height={}",
        class_name(&t),
        table.headers.len(),
        table.rows.len(),
        t.frame().size.height
    ));

    let items: Vec<ObsidianListItem> = ["1. one", "2. two", "  - [ ] open", "  - [x] done", "- plain"]
        .iter()
        .enumerate()
        .map(|(n, l)| list::parse_list_item(l, n))
        .collect();
    let l = list_view(mtm, &items, "/nonexistent/note.md", "", Rc::new(|_| {}), 1.0, width);
    let markers: Vec<String> = (0..items.len()).filter(|&i| items[i].check_state.is_none()).map(|i| list::marker_text(&items, i)).collect();
    lines.push(format!(
        "view markdown.list: {} rows={} checkboxes={} markers={:?}",
        class_name(&l),
        l.arrangedSubviews().count(),
        l.checkbox_count(),
        markers
    ));

    let dir = std::env::temp_dir().join(format!("loupe-hud-selftest-{}", std::process::id()));
    let png = dir.join("pixel.png");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&png, PIXEL_PNG);
    for (name, alt, path) in [
        ("remote", "", "https://example.com/p.png".to_string()),
        ("loaded", "a pixel", png.to_string_lossy().into_owned()),
        ("missing", "", dir.join("absent.png").to_string_lossy().into_owned()),
    ] {
        let (v, look) = image_view(mtm, alt, &path, width);
        lines.push(format!("view markdown.image.{name}: {} look={look:?}", class_name(&v)));
    }

    let rule = divider(mtm, layout::RULE_OPACITY, width);
    lines.push(format!("view markdown.rule: {} alpha={}", class_name(&rule), rule.alphaValue()));

    let note = format!(
        "# Note\n\nSome *text* and [[Other]] with $x^2$.\n\n> quoted\n\n```\ncode\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [ ] task\n\n$$\n\\frac{{a}}{{b}}\n$$\n\n***\n\n![[{}]]\n",
        png.to_string_lossy()
    );
    let (v, parsed) =
        obsidian_markdown_view(mtm, &note, &dir.join("note.md").to_string_lossy(), &NoVaults, Rc::new(|_| {}), 1.0, width, false);
    let kinds: Vec<&str> = parsed.iter().map(|b| b.kind()).collect();
    let classes: Vec<String> = v.arrangedSubviews().iter().map(|s| class_name(&s)).collect();
    lines.push(format!("view markdown.note: blocks={kinds:?} views={classes:?}"));
    let _ = std::fs::remove_dir_all(&dir);
    lines
}
