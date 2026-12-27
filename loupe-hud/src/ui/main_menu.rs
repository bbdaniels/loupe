//! The main menu SwiftUI gives LoupeHUD's `App`: never seen, since the
//! program is an accessory, but it is where macOS looks a Command key up.
//! Without it no text field copies, pastes, undoes or selects all from the
//! keyboard, and Command-W closes neither the panel nor a note window, which
//! has no close button.
//!
//! Left out: Settings (Command-comma), which in the Swift app opens an empty
//! window.

use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

/// An item: its title, action, key and tag. A capital key takes Shift, as
/// in AppKit; an item goes to the first responder.
struct Item {
    title: &'static str,
    action: Sel,
    key: &'static str,
    option: bool,
    tag: isize,
}

fn item(title: &'static str, action: Sel, key: &'static str) -> Option<Item> {
    Some(Item { title, action, key, option: false, tag: 0 })
}

/// A Find item, its tag an `NSFindPanelAction`.
fn find(title: &'static str, key: &'static str, tag: isize) -> Option<Item> {
    Some(Item { title, action: sel!(performFindPanelAction:), key, option: false, tag })
}

/// The menus, None being a separator.
fn menus() -> Vec<(&'static str, Vec<Option<Item>>)> {
    vec![
        (
            "LoupeHUD",
            vec![
                item("About LoupeHUD", sel!(orderFrontStandardAboutPanel:), ""),
                None,
                item("Hide LoupeHUD", sel!(hide:), "h"),
                Some(Item { title: "Hide Others", action: sel!(hideOtherApplications:), key: "h", option: true, tag: 0 }),
                item("Show All", sel!(unhideAllApplications:), ""),
                None,
                item("Quit LoupeHUD", sel!(terminate:), "q"),
            ],
        ),
        ("File", vec![item("Close", sel!(performClose:), "w")]),
        (
            "Edit",
            vec![
                item("Undo", sel!(undo:), "z"),
                item("Redo", sel!(redo:), "Z"),
                None,
                item("Cut", sel!(cut:), "x"),
                item("Copy", sel!(copy:), "c"),
                item("Paste", sel!(paste:), "v"),
                item("Delete", sel!(delete:), ""),
                item("Select All", sel!(selectAll:), "a"),
                None,
                find("Find…", "f", 1),
                find("Find Next", "g", 2),
                find("Find Previous", "G", 3),
                find("Use Selection for Find", "e", 7),
            ],
        ),
        (
            "Window",
            vec![
                item("Minimize", sel!(performMiniaturize:), "m"),
                item("Zoom", sel!(performZoom:), ""),
                None,
                item("Bring All to Front", sel!(arrangeInFront:), ""),
            ],
        ),
    ]
}

fn titled(mtm: MainThreadMarker, title: &str) -> Retained<NSMenu> {
    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title))
}

/// The whole menu, not yet the app's.
pub(super) fn build(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let main = titled(mtm, "");
    for (title, items) in menus() {
        let menu = titled(mtm, title);
        for i in items {
            let Some(i) = i else {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            };
            let made = unsafe {
                menu.addItemWithTitle_action_keyEquivalent(&NSString::from_str(i.title), Some(i.action), &NSString::from_str(i.key))
            };
            if i.option {
                made.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
            }
            made.setTag(i.tag);
        }
        let holder = NSMenuItem::new(mtm);
        holder.setTitle(&NSString::from_str(title));
        holder.setSubmenu(Some(&menu));
        main.addItem(&holder);
    }
    main
}

pub(super) fn install(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&build(mtm)));
}

/// Each Command key and what it does, for `--selftest`.
pub(super) fn selftest_line(mtm: MainThreadMarker) -> String {
    let mut keys = vec![];
    for holder in build(mtm).itemArray().iter() {
        let Some(menu) = holder.submenu() else { continue };
        for i in menu.itemArray().iter() {
            let key = i.keyEquivalent().to_string();
            if let (false, Some(a)) = (key.is_empty(), i.action()) {
                keys.push(format!("{key}={}", a.name().to_string_lossy()));
            }
        }
    }
    format!("main menu: {}", keys.join(" "))
}
