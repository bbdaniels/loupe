//! The terminal slice's [`Workspace`]: `NSWorkspace` and `NSAlert`
//! (WezTermService.swift's `activateApp`, the `NSWorkspace.shared.open`
//! calls of TerminalService.swift and AgentsService.swift, and their
//! warning alerts).

use block2::RcBlock;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSApplication, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSError, NSString, NSURL};

use super::logger::{Level, Logger};
use super::main_thread;
use crate::terminal::wezterm::{APP_PATH, CLI_PATH};
use crate::terminal::Workspace;

#[derive(Clone, Copy, Debug, Default)]
pub struct AppKitWorkspace;

/// What `open` is given: an absolute path is a file URL
/// (`URL(fileURLWithPath:)`, as TerminalService's paths are), anything else
/// a URL string (the Remote Control link). None when it does not parse.
fn url_for(url_or_path: &str) -> Option<objc2::rc::Retained<NSURL>> {
    let s = NSString::from_str(url_or_path);
    if url_or_path.starts_with('/') {
        Some(NSURL::fileURLWithPath(&s))
    } else {
        NSURL::URLWithString(&s)
    }
}

fn run_alert(title: &str, text: &str, activate: bool) {
    let (title, text) = (title.to_string(), text.to_string());
    main_thread::sync(move |mtm| {
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(&title));
        alert.setInformativeText(&NSString::from_str(&text));
        if activate {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
        alert.runModal();
    })
}

/// `showIMacFailure`'s alert: a warning with `buttons` in order, the app
/// activated first; true when the first button was chosen.
pub fn choice_alert(title: &str, text: &str, buttons: &[String]) -> bool {
    let (title, text, buttons) = (title.to_string(), text.to_string(), buttons.to_vec());
    main_thread::sync(move |mtm| {
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(&title));
        alert.setInformativeText(&NSString::from_str(&text));
        for b in &buttons {
            alert.addButtonWithTitle(&NSString::from_str(b));
        }
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        alert.runModal() == NSAlertFirstButtonReturn
    })
}

impl Workspace for AppKitWorkspace {
    /// `WezTerm.activateApp`: false unless Loupe's CLI is installed; else
    /// `openApplication(at:)` with `activates`, an error logged under the
    /// WezTerm category, and true whatever the open's outcome.
    fn activate_loupe(&self) -> bool {
        if !std::path::Path::new(CLI_PATH).exists() {
            return false;
        }
        let config = NSWorkspaceOpenConfiguration::configuration();
        config.setActivates(true);
        let url = NSURL::fileURLWithPath(&NSString::from_str(APP_PATH));
        let done = RcBlock::new(|_app: *mut NSRunningApplication, error: *mut NSError| {
            if let Some(error) = unsafe { error.as_ref() } {
                Logger::new("com.bbdaniels.loupe.hud", "WezTerm")
                    .log_public(Level::Error, &format!("WezTerm did not open: {}", error.localizedDescription()));
            }
        });
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&url, &config, Some(&done));
        true
    }

    fn open(&self, url_or_path: &str) -> bool {
        let Some(url) = url_for(url_or_path) else { return false };
        NSWorkspace::sharedWorkspace().openURL(&url);
        true
    }

    /// A warning alert, run modally on the main thread; the caller waits
    /// for it to be dismissed, as Swift's caller on the main actor does.
    fn alert(&self, title: &str, text: &str) {
        run_alert(title, text, false)
    }

    /// AgentsService's `linkAlert`: the app is brought forward first.
    fn link_alert(&self, title: &str, text: &str) {
        run_alert(title, text, true)
    }
}

/// The ask box's [`crate::askbox::watch::FrontApp`]: the frontmost app's
/// localized name and pid (`NSWorkspace.shared.frontmostApplication`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkspaceFrontApp;

impl crate::askbox::watch::FrontApp for WorkspaceFrontApp {
    fn front(&self) -> (Option<String>, Option<i32>) {
        front_app()
    }
}

/// `NSWorkspace.shared.frontmostApplication`: its localized name and pid.
/// Stateless, so both programs call it: the ask box here and the
/// Launcher's snap system (`super::launcher::SystemSnap`).
pub fn front_app() -> (Option<String>, Option<i32>) {
    match NSWorkspace::sharedWorkspace().frontmostApplication() {
        Some(app) => (app.localizedName().map(|n| n.to_string()), Some(app.processIdentifier())),
        None => (None, None),
    }
}
