//! LoupeHUD's global shortcuts: Cmd+Shift+Space toggles the panel, and
//! Ctrl+Opt+Cmd+B shows or hides the other menu bar items (Ben, 2026-11-08).
//! Ported from LoupeHUD/Services/HotkeyService.swift.
//!
//! The matching and the bindings are here and tested. The two NSEvent
//! keyDown monitors that feed them are AppKit: a global one, which sees keys
//! while another app is in front and needs Accessibility, and a local one,
//! which sees keys while the HUD is in front and swallows a matched key. They
//! sit behind [`KeyMonitors`]; the real implementation
//! (`NSEvent.addGlobalMonitorForEvents` and `addLocalMonitorForEvents`
//! through objc2-app-kit, with `removeMonitor`) is deferred to the app shell
//! (slice V1, "Global hotkeys hookup").
//!
//! The log lines are in Swift's category, Hotkey.

/// `NSEvent.ModifierFlags`, by its raw value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierFlags(pub u64);

impl ModifierFlags {
    pub const CAPS_LOCK: Self = Self(1 << 16);
    pub const SHIFT: Self = Self(1 << 17);
    pub const CONTROL: Self = Self(1 << 18);
    pub const OPTION: Self = Self(1 << 19);
    pub const COMMAND: Self = Self(1 << 20);
    pub const NUMERIC_PAD: Self = Self(1 << 21);
    pub const HELP: Self = Self(1 << 22);
    pub const FUNCTION: Self = Self(1 << 23);
    /// `.deviceIndependentFlagsMask`.
    pub const DEVICE_INDEPENDENT: Self = Self(0xffff_0000);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
    /// `contains`: every flag of `other` is set here.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// A key press as the monitors see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key_code: u16,
    pub modifier_flags: ModifierFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key_code: u16,
    pub modifiers: ModifierFlags,
    pub name: &'static str,
}

impl Shortcut {
    /// Cmd+Shift+Space (key code 49 is Space): the panel.
    pub const PANEL: Self = Self {
        key_code: 49,
        modifiers: ModifierFlags::COMMAND.union(ModifierFlags::SHIFT),
        name: "Cmd+Shift+Space",
    };
    /// Ctrl+Opt+Cmd+B (key code 11 is B): the hidden menu bar items. No
    /// system or common app shortcut uses it.
    pub const MENU_BAR_ITEMS: Self = Self {
        key_code: 11,
        modifiers: ModifierFlags::CONTROL.union(ModifierFlags::OPTION).union(ModifierFlags::COMMAND),
        name: "Ctrl+Opt+Cmd+B",
    };
    /// As the menu shows it.
    pub const MENU_BAR_ITEMS_SYMBOLS: &'static str = "⌃⌥⌘B";

    /// The required modifiers are held; others, such as Caps Lock or a
    /// fourth modifier, are ignored (so Cmd+Shift+Opt+Space also toggles the
    /// panel, as in Swift).
    pub fn matches(&self, event: &KeyEvent) -> bool {
        let flags = event.modifier_flags.intersection(ModifierFlags::DEVICE_INDEPENDENT);
        event.key_code == self.key_code && flags.contains(self.modifiers)
    }
}

/// The two keyDown monitors. `install` adds both; `remove` removes both and
/// may be called when none is installed.
pub trait KeyMonitors {
    fn install(&mut self);
    fn remove(&mut self);
}

/// The registered shortcuts. `A` is what a match runs; Swift runs it
/// asynchronously on the main queue, after the event, so the caller of
/// [`HotkeyService::fire`] is the one to dispatch it.
pub struct HotkeyService<A: Clone> {
    is_registered: bool,
    bindings: Vec<(Shortcut, A)>,
    monitors: Box<dyn KeyMonitors>,
}

impl<A: Clone> HotkeyService<A> {
    pub fn new(monitors: Box<dyn KeyMonitors>) -> Self {
        Self { is_registered: false, bindings: Vec::new(), monitors }
    }

    pub fn is_registered(&self) -> bool {
        self.is_registered
    }

    /// The panel's hotkey (`register(onToggle:)`).
    pub fn register_panel(&mut self, on_toggle: A) {
        self.register(Shortcut::PANEL, on_toggle);
    }

    /// Adds a shortcut. The monitors are installed by the first registration
    /// only; later ones join the bindings they already read.
    pub fn register(&mut self, shortcut: Shortcut, action: A) {
        self.bindings.push((shortcut, action));
        if !self.is_registered {
            self.monitors.install();
            self.is_registered = true;
        }
        crate::log::info("Hotkey", &format!("Global hotkey registered: {}", shortcut.name));
    }

    /// The action of the first binding that matches, if any. The global
    /// monitor runs it and lets the event go on (a global monitor cannot
    /// swallow); the local monitor runs it and swallows the event, and lets
    /// an unmatched one pass.
    pub fn fire(&self, event: &KeyEvent) -> Option<A> {
        self.bindings.iter().find(|(s, _)| s.matches(event)).map(|(_, a)| a.clone())
    }

    /// Removes the monitors and forgets every binding.
    pub fn unregister(&mut self) {
        self.monitors.remove();
        self.bindings.clear();
        self.is_registered = false;
        crate::log::info("Hotkey", "Global hotkeys unregistered");
    }
}

impl<A: Clone> Drop for HotkeyService<A> {
    /// Swift's deinit removes the monitors too.
    fn drop(&mut self) {
        self.monitors.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Count {
        installed: u32,
        removed: u32,
    }
    struct Monitors(Rc<RefCell<Count>>);
    impl KeyMonitors for Monitors {
        fn install(&mut self) {
            self.0.borrow_mut().installed += 1;
        }
        fn remove(&mut self) {
            self.0.borrow_mut().removed += 1;
        }
    }

    fn key(code: u16, flags: ModifierFlags) -> KeyEvent {
        KeyEvent { key_code: code, modifier_flags: flags }
    }

    #[test]
    fn a_shortcut_needs_its_key_and_all_its_modifiers_and_ignores_others() {
        let cmd_shift = ModifierFlags::COMMAND.union(ModifierFlags::SHIFT);
        assert!(Shortcut::PANEL.matches(&key(49, cmd_shift)));
        assert!(Shortcut::PANEL.matches(&key(49, cmd_shift.union(ModifierFlags::CAPS_LOCK))));
        assert!(Shortcut::PANEL.matches(&key(49, cmd_shift.union(ModifierFlags::OPTION))));
        // The low bits (device-dependent flags) are masked off.
        assert!(Shortcut::PANEL.matches(&key(49, cmd_shift.union(ModifierFlags(0x0108)))));
        assert!(!Shortcut::PANEL.matches(&key(49, ModifierFlags::COMMAND)));
        assert!(!Shortcut::PANEL.matches(&key(11, cmd_shift)));
        let hyper = ModifierFlags::CONTROL.union(ModifierFlags::OPTION).union(ModifierFlags::COMMAND);
        assert!(Shortcut::MENU_BAR_ITEMS.matches(&key(11, hyper)));
        assert!(!Shortcut::MENU_BAR_ITEMS.matches(&key(11, ModifierFlags::CONTROL.union(ModifierFlags::COMMAND))));
    }

    #[test]
    fn the_first_matching_binding_wins_and_an_unmatched_key_fires_nothing() {
        let count = Rc::new(RefCell::new(Count::default()));
        let mut s = HotkeyService::new(Box::new(Monitors(count.clone())));
        s.register_panel("panel");
        s.register(Shortcut::MENU_BAR_ITEMS, "menu bar");
        s.register(Shortcut::PANEL, "second panel");
        assert_eq!(count.borrow().installed, 1, "the monitors are installed once");
        assert!(s.is_registered());
        let cmd_shift = ModifierFlags::COMMAND.union(ModifierFlags::SHIFT);
        assert_eq!(s.fire(&key(49, cmd_shift)), Some("panel"));
        let hyper = ModifierFlags::CONTROL.union(ModifierFlags::OPTION).union(ModifierFlags::COMMAND);
        assert_eq!(s.fire(&key(11, hyper)), Some("menu bar"));
        assert_eq!(s.fire(&key(0, cmd_shift)), None);
    }

    #[test]
    fn unregistering_removes_the_monitors_and_forgets_the_bindings() {
        let count = Rc::new(RefCell::new(Count::default()));
        let mut s = HotkeyService::new(Box::new(Monitors(count.clone())));
        s.register_panel(1);
        s.unregister();
        assert!(!s.is_registered());
        assert_eq!(s.fire(&key(49, ModifierFlags::COMMAND.union(ModifierFlags::SHIFT))), None);
        s.register_panel(2);
        assert_eq!(count.borrow().installed, 2, "a registration after unregister installs again");
        drop(s);
        assert_eq!(count.borrow().removed, 2, "unregister, then the drop");
    }

    #[test]
    fn the_menu_shows_the_menu_bar_shortcut_as_symbols() {
        assert_eq!(Shortcut::MENU_BAR_ITEMS_SYMBOLS, "⌃⌥⌘B");
        assert_eq!(Shortcut::MENU_BAR_ITEMS.name, "Ctrl+Opt+Cmd+B");
    }
}
