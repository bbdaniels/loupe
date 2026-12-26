//! The Launcher's system sources: Finder's display names, the running
//! apps, the Spotlight query over the application folders and the
//! workspace's launch and quit notifications (LoupeLauncher/AppIndex.swift),
//! the snap system (LoupeLauncher/Snapper.swift) and the front app.
//!
//! Launcher code, meant for the Launcher's own binary: it uses only
//! launcher types and the stateless helpers ([`super::accessibility`],
//! [`super::logger`]), never another module's state, so the Launcher can
//! still crash alone. The HUD borrows [`front_app`], a stateless call.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSRunningApplication, NSScreen, NSWorkspace,
    NSWorkspaceDidLaunchApplicationNotification, NSWorkspaceDidTerminateApplicationNotification,
};
use objc2_foundation::{
    NSArray, NSFileManager, NSMetadataItem, NSMetadataItemPathKey, NSMetadataQuery,
    NSMetadataQueryDidFinishGatheringNotification, NSMetadataQueryDidUpdateNotification, NSNotification,
    NSNotificationCenter, NSNotificationName, NSObjectProtocol, NSPredicate, NSRect, NSString, NSURL,
};

use super::accessibility;
use super::logger::{Level, Logger};
use crate::launcher::app::BUNDLE_ID;
use crate::launcher::app_index::{observe_then_fire, DisplayNames, RunningApp};
use crate::launcher::snap_layout::{Rect, Screen};
use crate::launcher::snapper::{SnapSystem, MAGNET};
use crate::launcher::window_mover::Window;

/// `FileManager.default.displayName(atPath:)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FinderNames;

impl DisplayNames for FinderNames {
    fn display_name(&self, path: &str) -> String {
        NSFileManager::defaultManager().displayNameAtPath(&NSString::from_str(path)).to_string()
    }
}

/// `NSWorkspace.shared.runningApplications`.
pub fn running_apps() -> Vec<RunningApp> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .map(|app| RunningApp {
            regular: app.activationPolicy() == NSApplicationActivationPolicy::Regular,
            bundle_path: app.bundleURL().and_then(|u| u.path()).map(|p| p.to_string()),
            localized_name: app.localizedName().map(|n| n.to_string()),
        })
        .collect()
}

/// `NSWorkspace.shared.frontmostApplication`: its localized name and pid.
pub fn front_app() -> (Option<String>, Option<i32>) {
    match NSWorkspace::sharedWorkspace().frontmostApplication() {
        Some(app) => (app.localizedName().map(|n| n.to_string()), Some(app.processIdentifier())),
        None => (None, None),
    }
}

fn rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// `NSScreen.screens`, the primary first: each one's frame and visible
/// frame, in AppKit coordinates.
pub fn screens(mtm: MainThreadMarker) -> Vec<Screen> {
    NSScreen::screens(mtm).iter().map(|s| Screen { frame: rect(s.frame()), visible: rect(s.visibleFrame()) }).collect()
}

/// Some app with `bundle_id` is running.
pub fn is_running(bundle_id: &str) -> bool {
    !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle_id)).is_empty()
}

/// The snapper's system: Magnet, the grant, the front window, the screens.
pub struct SystemSnap {
    mtm: MainThreadMarker,
}

impl SystemSnap {
    pub fn new(mtm: MainThreadMarker) -> Self {
        Self { mtm }
    }
}

impl SnapSystem for SystemSnap {
    fn magnet_running(&self) -> bool {
        is_running(MAGNET)
    }
    fn accessibility_trusted(&self) -> bool {
        accessibility::is_trusted()
    }
    fn prompt_for_accessibility(&mut self) {
        accessibility::prompt_for_trust()
    }
    fn focused_window(&mut self) -> Option<Box<dyn Window>> {
        let pid = front_app().1?;
        accessibility::focused_window(pid).map(|w| Box::new(w) as Box<dyn Window>)
    }
    fn screens(&self) -> Vec<Screen> {
        screens(self.mtm)
    }
}

// MARK: - Notifications

type Token = Retained<ProtocolObject<dyn NSObjectProtocol>>;

/// Block observers on one center, removed when this goes.
struct Observers {
    center: Retained<NSNotificationCenter>,
    tokens: Vec<Token>,
}

impl Observers {
    fn new(center: Retained<NSNotificationCenter>) -> Self {
        Self { center, tokens: Vec::new() }
    }

    /// Delivered on the posting thread (no queue), as a selector observer is.
    fn add(&mut self, name: &NSNotificationName, object: Option<&AnyObject>, f: impl Fn() + 'static) {
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| f());
        let token = unsafe { self.center.addObserverForName_object_queue_usingBlock(Some(name), object, None, &block) };
        self.tokens.push(token);
    }
}

impl Drop for Observers {
    fn drop(&mut self) {
        for t in self.tokens.drain(..) {
            unsafe { self.center.removeObserver((*t).as_ref()) };
        }
    }
}

/// The workspace's launch and quit notifications (AppIndex and Snapper
/// both observe them): `on_change` runs once when the watch starts, as
/// both Swift callers do, and after each.
pub struct RunningWatch {
    _observers: Observers,
}

impl RunningWatch {
    pub fn start(on_change: impl Fn() + Clone + 'static) -> Self {
        let observers = observe_then_fire(
            |f| {
                let mut o = Observers::new(NSWorkspace::sharedWorkspace().notificationCenter());
                unsafe {
                    o.add(NSWorkspaceDidLaunchApplicationNotification, None, f.clone());
                    o.add(NSWorkspaceDidTerminateApplicationNotification, None, f);
                }
                o
            },
            on_change,
        );
        Self { _observers: observers }
    }
}

/// AppIndex's live Spotlight query: application bundles under `scopes`.
/// After the first gathering and after each update, the result paths are
/// read with updates disabled and handed to `on_gathered` (which Swift
/// sends to its index queue for `AppIndex.candidates`).
pub struct SpotlightApps {
    query: Retained<NSMetadataQuery>,
    _observers: Observers,
}

/// The query's predicate.
pub const PREDICATE: &str = "kMDItemContentType == 'com.apple.application-bundle'";

fn result_paths(query: &NSMetadataQuery) -> Vec<String> {
    query.disableUpdates();
    let mut paths = Vec::with_capacity(query.resultCount());
    for i in 0..query.resultCount() {
        let item = query.resultAtIndex(i);
        let Ok(item) = item.downcast::<NSMetadataItem>() else { continue };
        let path = item.valueForAttribute(unsafe { NSMetadataItemPathKey });
        if let Some(Ok(path)) = path.map(|p| p.downcast::<NSString>()) {
            paths.push(path.to_string());
        }
    }
    query.enableUpdates();
    paths
}

impl SpotlightApps {
    pub fn start(scopes: &[std::path::PathBuf], on_gathered: impl Fn(Vec<String>) + Clone + 'static) -> Self {
        let query = NSMetadataQuery::new();
        let predicate =
            unsafe { NSPredicate::predicateWithFormat_argumentArray(&NSString::from_str(PREDICATE), None) };
        query.setPredicate(Some(&predicate));
        let urls: Vec<Retained<NSURL>> =
            scopes.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))).collect();
        let urls = NSArray::from_retained_slice(&urls);
        // `searchScopes` is an untyped array (URLs or path strings).
        let urls: &NSArray = unsafe { &*(Retained::as_ptr(&urls) as *const NSArray) };
        unsafe { query.setSearchScopes(urls) };
        let mut o = Observers::new(NSNotificationCenter::defaultCenter());
        for name in unsafe { [NSMetadataQueryDidFinishGatheringNotification, NSMetadataQueryDidUpdateNotification] } {
            let q = query.clone();
            let f = on_gathered.clone();
            o.add(name, Some(&query), move || f(result_paths(&q)));
        }
        if !query.startQuery() {
            Logger::new(BUNDLE_ID, "Index").log_public(Level::Error, "the Spotlight query did not start");
        }
        Self { query, _observers: o }
    }
}

impl Drop for SpotlightApps {
    fn drop(&mut self) {
        self.query.stopQuery();
    }
}
