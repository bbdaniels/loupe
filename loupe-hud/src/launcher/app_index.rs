//! Every application the launcher can open, in memory. Ported from
//! LoupeLauncher/AppIndex.swift.
//!
//! The bundles Spotlight finds in the Applications folders (a live
//! `NSMetadataQuery`, so an app installed or removed shows at once), the
//! regular apps in CoreServices (Finder among them), and any regular app
//! that is running from elsewhere. Bundles nested inside another app are
//! left out. Running apps are tracked from NSWorkspace's notifications, so a
//! keystroke never asks for them.
//!
//! Here: the scopes, the filter and naming of Spotlight's paths, the merge
//! with the running apps, the index's state and its log line, all tested.
//! The bundle's Info.plist is read with the plist crate ([`InfoPlistFiles`],
//! real). The system sources are `platform::launcher` (macOS): the
//! NSMetadataQuery (`SpotlightApps`: predicate `kMDItemContentType ==
//! 'com.apple.application-bundle'` over [`scopes`], its DidFinishGathering
//! and DidUpdate notifications, read with updates disabled), NSWorkspace's
//! running applications and its didLaunch and didTerminate notifications
//! (`RunningWatch`), and `FileManager.displayName(atPath:)` (`FinderNames`,
//! Finder's localized name). The Launcher's shell (`super::appkit`) builds
//! on its own serial worker, [`QUEUE_LABEL`], and merges back on the main
//! thread with [`AppIndex::indexed_built`], logging [`indexed_line`].

use super::matcher::Candidate;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const CORE_SERVICES: &str = "/System/Library/CoreServices";

/// The os.Logger category.
pub const LOG_CATEGORY: &str = "Index";
/// Swift's build queue, `DispatchQueue(label:qos: .userInitiated)`: serial,
/// so gatherings are built in the order they came. The shell names its
/// worker thread this.
pub const QUEUE_LABEL: &str = "com.bbdaniels.loupe.launcher.index";

/// Logged at info after each merge of a gathering, with the count built
/// (before the running apps are added).
pub fn indexed_line(built: usize) -> String {
    format!("indexed {built} applications")
}

/// Where Spotlight looks: /Applications, /System/Applications,
/// ~/Applications and CoreServices.
pub fn scopes(home: &Path) -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        home.join("Applications"),
        PathBuf::from(CORE_SERVICES),
    ]
}

/// `URL(fileURLWithPath:).standardizedFileURL.path` for an absolute path:
/// "." and ".." segments resolved, repeated and trailing slashes dropped.
/// Symbolic links are not resolved, as `standardized` does not; but
/// `/private` goes where the path without it is there too, so an app run from
/// `/private/var/folders` is one with `/var/folders`. (Foundation does
/// resolve the links of a path with ".." in it, which no caller has. A relative
/// path would be taken against the working directory by Foundation; every
/// path here comes from Spotlight or NSWorkspace and is absolute.)
pub fn standardized(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let path = format!("/{}", parts.join("/"));
    for prefix in ["/private/var/automount", "/var/automount", "/private"] {
        if let Some(rest) = path.strip_prefix(prefix).filter(|r| r.starts_with('/') && Path::new(r).exists()) {
            return rest.to_string();
        }
    }
    path
}

/// `URL(fileURLWithPath:).deletingLastPathComponent().path`.
fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => trimmed[..i].to_string(),
    }
}

/// `URL(fileURLWithPath:).deletingPathExtension().lastPathComponent`.
fn stem(path: &str) -> String {
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    match last.rfind('.') {
        Some(i) if i > 0 => last[..i].to_string(),
        _ => last.to_string(),
    }
}

/// Not inside another bundle (a helper inside an app): its parent path holds
/// no ".app". Swift's test is a substring test, so a folder named
/// "my.apps" also counts as inside a bundle; kept.
pub fn is_top_level(path: &str) -> bool {
    !parent(path).contains(".app")
}

/// `Bundle(path:)?.infoDictionary`: None when the path is not a bundle.
pub trait BundleInfo {
    fn info_dictionary(&self, bundle: &str) -> Option<plist::Dictionary>;
}

/// The real [`BundleInfo`], read as CoreFoundation's CFBundle reads it.
/// `Bundle(path:)` is nil only when the path is not a directory. The bundle's
/// layout picks the folder its Info.plist is in: `Contents` (a modern
/// bundle), else `Resources` (old style), else `Support Files` (obsolete),
/// else the bundle's own folder (flat); in it the platform's
/// `Info-macos.plist` is read before `Info.plist`, XML or binary. A bundle
/// with no readable Info.plist still has an info dictionary, an empty one, so
/// Swift's guard lets it through as an app a person opens; it is kept here
/// too, not dropped.
pub struct InfoPlistFiles;

impl BundleInfo for InfoPlistFiles {
    fn info_dictionary(&self, bundle: &str) -> Option<plist::Dictionary> {
        let root = Path::new(bundle);
        if !root.is_dir() {
            return None;
        }
        let folder = ["Contents", "Resources", "Support Files"]
            .iter()
            .map(|d| root.join(d))
            .find(|d| d.is_dir())
            .unwrap_or_else(|| root.to_path_buf());
        let read = ["Info-macos.plist", "Info.plist"]
            .iter()
            .find_map(|name| plist::Value::from_file(folder.join(name)).ok()?.into_dictionary());
        Some(read.unwrap_or_default())
    }
}

/// `FileManager.displayName(atPath:)`, Finder's name for the item.
pub trait DisplayNames {
    fn display_name(&self, path: &str) -> String;
}

/// `info[key] as? Bool`: a Boolean, or a number that is exactly 0 or 1 (an
/// NSNumber bridges to Bool only then).
fn as_bool(v: Option<&plist::Value>) -> Option<bool> {
    match v? {
        plist::Value::Boolean(b) => Some(*b),
        plist::Value::Integer(i) => match i.as_signed() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
        plist::Value::Real(r) if *r == 0.0 || *r == 1.0 => Some(*r == 1.0),
        _ => None,
    }
}

/// An agent: `LSUIElement` true as a Bool, or else the String "1". Other
/// strings ("YES", "true") do not count, as in Swift.
fn is_ui_element(info: &plist::Dictionary) -> bool {
    let v = info.get("LSUIElement");
    as_bool(v).unwrap_or_else(|| v.and_then(plist::Value::as_string) == Some("1"))
}

fn is_background_only(info: &plist::Dictionary) -> bool {
    as_bool(info.get("LSBackgroundOnly")).unwrap_or(false)
}

/// Candidates for the bundle paths Spotlight found: top level only, and in
/// CoreServices only the direct children a person opens (not agents or
/// background-only programs), each once, named as Finder names it with
/// ".app" taken off.
pub fn candidates(paths: &[String], info: &dyn BundleInfo, names: &dyn DisplayNames) -> Vec<Candidate> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let core_prefix = format!("{CORE_SERVICES}/");
    for raw in paths {
        let path = standardized(raw);
        if !is_top_level(&path) || !seen.insert(path.clone()) {
            continue;
        }
        if path.starts_with(&core_prefix) {
            if parent(&path) != CORE_SERVICES {
                continue;
            }
            let Some(d) = info.info_dictionary(&path) else { continue };
            if is_ui_element(&d) || is_background_only(&d) {
                continue;
            }
        }
        let mut name = names.display_name(&path);
        if let Some(n) = name.strip_suffix(".app") {
            name = n.to_string();
        }
        out.push(Candidate::new(&name, &path));
    }
    out
}

/// A running application, as NSRunningApplication gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningApp {
    /// `activationPolicy == .regular`.
    pub regular: bool,
    /// `bundleURL`'s path, if it has one.
    pub bundle_path: Option<String>,
    pub localized_name: Option<String>,
}

/// The bundle paths of the running apps, standardized.
pub fn running_paths(apps: &[RunningApp]) -> HashSet<String> {
    apps.iter().filter_map(|a| a.bundle_path.as_deref().map(standardized)).collect()
}

/// The index plus the regular apps running from outside it, named by their
/// localized name, else the bundle's file name.
pub fn merge(indexed: &[Candidate], running: &[RunningApp]) -> Vec<Candidate> {
    let known: HashSet<&str> = indexed.iter().map(|c| c.path.as_str()).collect();
    let extra = running.iter().filter_map(|app| {
        let path = standardized(app.bundle_path.as_deref()?);
        if !app.regular || known.contains(path.as_str()) || !is_top_level(&path) {
            return None;
        }
        let name = app.localized_name.clone().unwrap_or_else(|| stem(&path));
        Some(Candidate::new(&name, &path))
    });
    indexed.iter().cloned().chain(extra).collect()
}

/// The index's state. The shell calls [`AppIndex::gathered`] with
/// Spotlight's paths and [`AppIndex::running_changed`] with NSWorkspace's
/// running apps; each answers true when the candidates changed (always, as
/// Swift calls `onChange` after every merge).
#[derive(Debug, Default)]
pub struct AppIndex {
    indexed: Vec<Candidate>,
    candidates: Vec<Candidate>,
    running: HashSet<String>,
}

impl AppIndex {
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    /// How many came from Spotlight, without the running apps added to them.
    pub fn indexed(&self) -> usize {
        self.indexed.len()
    }

    pub fn running(&self) -> &HashSet<String> {
        &self.running
    }

    /// Spotlight finished gathering or updated: the candidates are rebuilt
    /// and merged with the apps running now.
    pub fn gathered(&mut self, paths: &[String], info: &dyn BundleInfo, names: &dyn DisplayNames, running_now: &[RunningApp]) {
        self.indexed_built(candidates(paths, info, names), running_now);
    }

    /// The main thread's half of [`AppIndex::gathered`]: the candidates the
    /// worker built from Spotlight's paths, merged with the apps running now.
    pub fn indexed_built(&mut self, built: Vec<Candidate>, running_now: &[RunningApp]) {
        self.indexed = built;
        self.candidates = merge(&self.indexed, running_now);
    }

    /// An app launched or quit.
    pub fn running_changed(&mut self, running_now: &[RunningApp]) {
        self.running = running_paths(running_now);
        self.candidates = merge(&self.indexed, running_now);
    }
}

/// The order `AppIndex.start()` and `Snapper.init` keep: observe the
/// workspace's launches and quits first, then run `on_change` once at
/// once, so the state is right before the first notification and a launch
/// between the two is not missed. `observe` registers its argument and
/// returns what keeps the observers alive.
pub fn observe_then_fire<F: Fn() + Clone, W>(observe: impl FnOnce(F) -> W, on_change: F) -> W {
    let watch = observe(on_change.clone());
    on_change();
    watch
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_running_watch_observes_first_and_then_fires_once_at_once() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let log = Rc::new(RefCell::new(Vec::<&str>::new()));
        let on_change = {
            let log = log.clone();
            move || log.borrow_mut().push("fired")
        };
        let watch = super::observe_then_fire(
            |f| {
                log.borrow_mut().push("observing");
                f
            },
            on_change,
        );
        assert_eq!(*log.borrow(), ["observing", "fired"]);
        // What was registered is the same callback a notification runs.
        watch();
        assert_eq!(*log.borrow(), ["observing", "fired", "fired"]);
    }

    use super::*;
    use std::collections::HashMap;

    struct Infos(HashMap<String, plist::Dictionary>);
    impl BundleInfo for Infos {
        fn info_dictionary(&self, bundle: &str) -> Option<plist::Dictionary> {
            self.0.get(bundle).cloned()
        }
    }
    /// Finder's name: the file name, with a made-up localization for one.
    struct Names;
    impl DisplayNames for Names {
        fn display_name(&self, path: &str) -> String {
            if path.ends_with("/Safari.app") {
                return "Safari".into();
            }
            path.rsplit('/').next().unwrap().to_string()
        }
    }

    fn dict(pairs: &[(&str, plist::Value)]) -> plist::Dictionary {
        let mut d = plist::Dictionary::new();
        for (k, v) in pairs {
            d.insert(k.to_string(), v.clone());
        }
        d
    }

    #[test]
    fn paths_are_standardized_and_nested_bundles_left_out() {
        assert_eq!(standardized("/Applications/./Foo.app/"), "/Applications/Foo.app");
        assert_eq!(standardized("/Applications//X/../Foo.app"), "/Applications/Foo.app");
        assert_eq!(standardized("/private/tmp/"), "/tmp");
        assert_eq!(standardized("/private/none/Foo.app"), "/private/none/Foo.app", "nothing is at /none");
        assert!(is_top_level("/Applications/Foo.app"));
        assert!(!is_top_level("/Applications/Foo.app/Contents/Helpers/Bar.app"));
        assert_eq!(scopes(Path::new("/Users/x"))[2], PathBuf::from("/Users/x/Applications"));
    }

    #[test]
    fn core_services_keeps_only_direct_children_a_person_opens() {
        let cs = |n: &str| format!("{CORE_SERVICES}/{n}");
        let infos = Infos(HashMap::from([
            (cs("Finder.app"), dict(&[("CFBundleName", "Finder".into())])),
            (cs("Agent.app"), dict(&[("LSUIElement", true.into())])),
            (cs("StringAgent.app"), dict(&[("LSUIElement", "1".into())])),
            (cs("YesAgent.app"), dict(&[("LSUIElement", "YES".into())])),
            (cs("NumberAgent.app"), dict(&[("LSUIElement", plist::Value::Integer(1.into()))])),
            (cs("Daemon.app"), dict(&[("LSBackgroundOnly", true.into())])),
        ]));
        let paths: Vec<String> = [
            "/Applications/Safari.app",
            "/Applications/Safari.app/",
            "/Applications/Foo.app/Contents/Bar.app",
            &cs("Finder.app"),
            &cs("Agent.app"),
            &cs("StringAgent.app"),
            &cs("YesAgent.app"),
            &cs("NumberAgent.app"),
            &cs("Daemon.app"),
            &cs("Applications/Nested.app"),
            &cs("NoBundle.app"),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let got: Vec<(String, String)> =
            candidates(&paths, &infos, &Names).into_iter().map(|c| (c.name, c.path)).collect();
        assert_eq!(
            got,
            [
                ("Safari".to_string(), "/Applications/Safari.app".to_string()),
                ("Finder".to_string(), cs("Finder.app")),
                // "YES" is not one of the two spellings Swift reads.
                ("YesAgent".to_string(), cs("YesAgent.app")),
            ]
        );
    }

    #[test]
    fn running_regular_apps_outside_the_index_are_merged_in() {
        let mut index = AppIndex::default();
        let running = vec![
            RunningApp { regular: true, bundle_path: Some("/Applications/Safari.app".into()), localized_name: Some("Safari".into()) },
            RunningApp { regular: true, bundle_path: Some("/Users/x/Downloads/Tool.app/".into()), localized_name: None },
            RunningApp { regular: true, bundle_path: Some("/Opt/Named.app".into()), localized_name: Some("Named Thing".into()) },
            RunningApp { regular: false, bundle_path: Some("/Opt/Agent.app".into()), localized_name: Some("Agent".into()) },
            RunningApp { regular: true, bundle_path: Some("/Opt/Host.app/Contents/Helper.app".into()), localized_name: Some("Helper".into()) },
            RunningApp { regular: true, bundle_path: None, localized_name: Some("No bundle".into()) },
        ];
        index.gathered(&["/Applications/Safari.app".into()], &Infos(HashMap::new()), &Names, &running);
        let names: Vec<&str> = index.candidates().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Safari", "Tool", "Named Thing"]);
        index.running_changed(&running);
        assert!(index.running().contains("/Users/x/Downloads/Tool.app"));
        assert!(index.running().contains("/Opt/Agent.app"), "every running bundle counts as running");
        assert_eq!(index.running().len(), 5);
        index.running_changed(&running[..1]);
        assert_eq!(index.candidates().len(), 1);
    }

    #[test]
    fn the_real_bundle_info_reads_contents_info_plist() {
        let dir = std::env::temp_dir().join(format!("loupe-launcher-index-{}", std::process::id()));
        let app = dir.join("Thing.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        plist::Value::Dictionary(dict(&[("LSUIElement", true.into())]))
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        let d = InfoPlistFiles.info_dictionary(app.to_str().unwrap()).unwrap();
        assert!(is_ui_element(&d));
        assert!(InfoPlistFiles.info_dictionary(dir.join("None.app").to_str().unwrap()).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bundle_with_no_info_plist_has_an_empty_info_dictionary_and_is_listed() {
        let dir = std::env::temp_dir().join(format!("loupe-launcher-bare-{}", std::process::id()));
        let bare = dir.join("Bare.app");
        std::fs::create_dir_all(bare.join("Contents/MacOS")).unwrap();
        let flat = dir.join("Flat.app");
        std::fs::create_dir_all(&flat).unwrap();
        plist::Value::Dictionary(dict(&[("LSBackgroundOnly", true.into())])).to_file_xml(flat.join("Info.plist")).unwrap();
        let platform = dir.join("Platform.app");
        std::fs::create_dir_all(platform.join("Contents")).unwrap();
        plist::Value::Dictionary(dict(&[("LSUIElement", true.into())]))
            .to_file_xml(platform.join("Contents/Info-macos.plist"))
            .unwrap();
        plist::Value::Dictionary(dict(&[])).to_file_xml(platform.join("Contents/Info.plist")).unwrap();
        let file = dir.join("File.app");
        std::fs::write(&file, b"not a bundle").unwrap();

        assert_eq!(InfoPlistFiles.info_dictionary(bare.to_str().unwrap()), Some(plist::Dictionary::new()));
        assert!(is_background_only(&InfoPlistFiles.info_dictionary(flat.to_str().unwrap()).unwrap()));
        assert!(is_ui_element(&InfoPlistFiles.info_dictionary(platform.to_str().unwrap()).unwrap()));
        assert!(InfoPlistFiles.info_dictionary(file.to_str().unwrap()).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_index_line_counts_what_was_built() {
        assert_eq!(indexed_line(214), "indexed 214 applications");
        let mut idx = AppIndex::default();
        let running = [RunningApp { regular: true, bundle_path: Some("/opt/Tool.app".into()), localized_name: Some("Tool".into()) }];
        idx.indexed_built(vec![Candidate::new("Mail", "/Applications/Mail.app")], &running);
        let names: Vec<&str> = idx.candidates().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Mail", "Tool"], "the running app from elsewhere is merged after the built ones");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod foundation_tests {
    use super::standardized;
    use objc2_foundation::{NSString, NSURL};

    /// `URL(fileURLWithPath:).standardizedFileURL.path` itself.
    #[test]
    fn a_path_is_standardized_as_foundation_does() {
        for path in [
            "/Applications/Safari.app",
            "/Applications/./Safari.app/",
            "/private/tmp",
            "/private/var/tmp",
            "/private/var/folders/",
            "/private/etc/hosts",
            "/private/var/no such folder/A.app",
            "/private",
            "/private/",
            "/tmp",
            "/System/Volumes/Preboot/Cryptexes/App/System/Applications/Safari.app",
            "/System/Volumes/Data/Applications/Helium.app",
            "/",
        ] {
            let url = NSURL::fileURLWithPath(&NSString::from_str(path));
            let theirs = url.URLByStandardizingPath().and_then(|u| u.path()).map(|p| p.to_string());
            assert_eq!(Some(standardized(path)), theirs, "{path}");
        }
    }
}
