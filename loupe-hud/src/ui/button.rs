//! SwiftUI's buttons that are not AppKit's: a stack or a symbol that is a
//! plain button, drawn as what it holds and nothing more, dimmed while the
//! pointer holds it, clicked when let go on it, on the first click too, and
//! a button to VoiceOver. An `NSButton` with no border pads its title and
//! sits its symbol above the baseline, and a click recognizer over a
//! selectable text loses the click to it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSColor, NSCursor, NSEvent, NSFont, NSFontWeight, NSImage, NSImageView,
    NSLayoutAttribute, NSLayoutConstraintOrientation, NSResponder, NSStackView, NSStackViewDistribution, NSUserInterfaceLayoutOrientation,
    NSView,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSString};

use super::kit::{held, PRESSED_OPACITY};

type Press = Rc<dyn Fn()>;

/// VoiceOver's press, answered once its call has returned, since it may
/// replace the view.
fn press_later(mtm: MainThreadMarker, press: Option<Press>) -> bool {
    let Some(press) = press else { return false };
    crate::platform::main_thread::post_local(mtm, move || press());
    true
}

fn name(view: &NSView, label: &str) {
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(unsafe { NSAccessibilityButtonRole }));
    view.setAccessibilityLabel(Some(&NSString::from_str(label)));
}

#[derive(Default)]
pub(super) struct RowIvars {
    press: RefCell<Option<Press>>,
    hand: Cell<bool>,
}

define_class!(
    // A row that is one button.
    #[unsafe(super(NSStackView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudButtonRow"]
    #[ivars = RowIvars]
    pub(super) struct ButtonRow;

    impl ButtonRow {
        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            if self.ivars().hand.get() {
                self.addCursorRect_cursor(self.bounds(), &NSCursor::pointingHandCursor());
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            press_later(self.mtm(), self.ivars().press.borrow().clone())
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            hit.map(|_| Retained::into_super(Retained::into_super(self.retain())))
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _down: &NSEvent) {
            let press = self.ivars().press.borrow().clone();
            if let (true, Some(press)) = (held(self, PRESSED_OPACITY), press) {
                press();
            }
        }
    }
);

/// A row that is a button named `label`, its views `spacing` apart.
pub(super) fn button_row(mtm: MainThreadMarker, spacing: f64, label: &str, press: impl Fn() + 'static) -> Retained<NSStackView> {
    let this = ButtonRow::alloc(mtm).set_ivars(RowIvars { press: RefCell::new(Some(Rc::new(press))), hand: Cell::new(false) });
    let this: Retained<ButtonRow> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    name(&this, label);
    let s: Retained<NSStackView> = Retained::into_super(this);
    s.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    s.setAlignment(NSLayoutAttribute::CenterY);
    s.setSpacing(spacing);
    s.setDistribution(NSStackViewDistribution::Fill);
    s
}

/// A text that is a button.
pub(super) fn text_button(mtm: MainThreadMarker, text: &str, font: &NSFont, color: &NSColor, press: impl Fn() + 'static) -> Retained<NSStackView> {
    let row = button_row(mtm, 0.0, text, press);
    super::kit::add(&row, &super::kit::label(mtm, text, font, color));
    for o in [NSLayoutConstraintOrientation::Horizontal, NSLayoutConstraintOrientation::Vertical] {
        row.setHuggingPriority_forOrientation(751.0, o);
    }
    row
}

/// The pointing hand over `row`, a button of [`button_row`], as over a link.
pub(super) fn hand(row: &NSStackView) {
    if let Some(row) = row.downcast_ref::<ButtonRow>() {
        row.ivars().hand.set(true);
    }
}

pub(super) struct SymbolIvars {
    press: RefCell<Option<Press>>,
    /// From the symbol's top down to the baseline it stands on, and from the
    /// baseline to its bottom. AppKit asks before the view has a size.
    around: Cell<(f64, f64)>,
}

define_class!(
    // An SF Symbol on a text's baseline, and a button when it is pressed.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LoupeHudSymbol"]
    #[ivars = SymbolIvars]
    pub(super) struct Symbol;

    impl Symbol {
        #[unsafe(method(firstBaselineOffsetFromTop))]
        fn first_baseline(&self) -> f64 {
            self.ivars().around.get().0
        }

        #[unsafe(method(baselineOffsetFromBottom))]
        fn last_baseline(&self) -> f64 {
            self.ivars().around.get().1
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn perform_press(&self) -> bool {
            press_later(self.mtm(), self.ivars().press.borrow().clone())
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            self.ivars().press.borrow().is_some()
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            let hit: Option<Retained<NSView>> = unsafe { msg_send![super(self), hitTest: point] };
            match self.ivars().press.borrow().is_some() {
                true => hit.map(|_| Retained::into_super(self.retain())),
                false => hit,
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, down: &NSEvent) {
            let press = self.ivars().press.borrow().clone();
            match press {
                Some(press) => {
                    if held(self, PRESSED_OPACITY) {
                        press();
                    }
                }
                None => unsafe { msg_send![super(self), mouseDown: down] },
            }
        }
    }
);

/// `image` in `color`, a symbol of `size` and `weight`, standing on the
/// baseline of the text beside it: symbols are drawn centered on the height
/// of the system font's capitals.
pub(super) fn symbol_on_baseline(mtm: MainThreadMarker, image: &NSImage, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<Symbol> {
    let cap = NSFont::systemFontOfSize_weight(size, weight).capHeight();
    let shown = NSImageView::imageViewWithImage(image, mtm);
    shown.setContentTintColor(Some(color));
    let height = shown.fittingSize().height;
    let around = ((height + cap) / 2.0, (height - cap) / 2.0);
    let this = Symbol::alloc(mtm).set_ivars(SymbolIvars { press: RefCell::new(None), around: Cell::new(around) });
    let this: Retained<Symbol> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
    shown.setTranslatesAutoresizingMaskIntoConstraints(false);
    this.addSubview(&shown);
    this.heightAnchor().constraintEqualToConstant(height).setActive(true);
    shown.topAnchor().constraintEqualToAnchor(&this.topAnchor()).setActive(true);
    shown.bottomAnchor().constraintEqualToAnchor(&this.bottomAnchor()).setActive(true);
    // As wide as the symbol unless it is given a width.
    let hugs = this.widthAnchor().constraintEqualToAnchor(&shown.widthAnchor());
    hugs.setPriority(500.0);
    hugs.setActive(true);
    this
}

/// Where a symbol stands in the width it is given.
pub(super) enum Stands {
    Leading,
    Center,
    Trailing,
}

impl Symbol {
    /// The symbol `stands` in its width, which is `width` wide when given.
    pub(super) fn stand(&self, stands: Stands, width: Option<f64>) {
        let Some(shown) = self.subviews().iter().next() else { return };
        let (a, b) = (&shown, self);
        match stands {
            Stands::Leading => a.leadingAnchor().constraintEqualToAnchor(&b.leadingAnchor()),
            Stands::Center => a.centerXAnchor().constraintEqualToAnchor(&b.centerXAnchor()),
            Stands::Trailing => a.trailingAnchor().constraintEqualToAnchor(&b.trailingAnchor()),
        }
        .setActive(true);
        if let Some(w) = width {
            self.widthAnchor().constraintEqualToConstant(w).setActive(true);
        }
    }

    /// Makes the symbol a button named `label`.
    pub(super) fn on_press(&self, label: &str, press: impl Fn() + 'static) {
        *self.ivars().press.borrow_mut() = Some(Rc::new(press));
        name(self, label);
    }
}
