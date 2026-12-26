//! The images LoupeHUD takes from its asset catalog
//! (helpers/LoupeHUD/Resources/Assets.xcassets), read from the bundle's
//! Contents/Resources (slice B1).
//!
//! The Swift app reads them with `NSImage(named:)` and `Image(_:)` from the
//! compiled catalog, Assets.car. Linux has no asset catalog compiler, so
//! loupe-hud/bundle/make-bundles.sh copies each image out of the catalog as
//! a plain PNG file, named by [`resource_file_name`]: `<asset>.png` at 1x
//! and `<asset>@2x.png`, `<asset>@3x.png` at the other scales, the names
//! `-[NSBundle imageForResource:]` also knows. The app icon goes into
//! AppIcon.icns, which only Finder and the Dock read, so it is not listed
//! here.
//!
//! The decisions are plain and tested here: which files an asset has, where
//! a binary's bundle keeps them, and the 1x file's data. The AppKit images
//! are made from these files in `ui` (macOS). Outside a bundle (a binary
//! run from the cargo target folder) the files are absent, and each view
//! keeps the glyph it showed before: "◆" for the status item and the screen
//! cover's gem, the "briefcase" symbol for the Projects tab.

use std::path::{Path, PathBuf};

/// One image of the catalog: its name, the scales its imageset has, and
/// whether the catalog renders it as a template
/// (`template-rendering-intent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: &'static str,
    pub scales: &'static [u32],
    pub template: bool,
}

/// `Image("LoupeGem")`, the screen cover's gem: one universal PNG with no
/// scale, which the catalog takes as 1x (768 pixels, so 768 points).
pub const LOUPE_GEM: Asset = Asset { name: "LoupeGem", scales: &[1], template: false };
/// `Image("LoupeLogo")`, the Projects tab's icon.
pub const LOUPE_LOGO: Asset = Asset { name: "LoupeLogo", scales: &[1, 2, 3], template: false };
/// `NSImage(named: "MenuBarIcon")`, the status item's gem. The catalog marks
/// it a template, and LoupeHUDApp.swift sets `isTemplate = true` again.
pub const MENU_BAR_ICON: Asset = Asset { name: "MenuBarIcon", scales: &[1, 2, 3], template: true };
/// `NSImage(named: "MenuBarIconListening")`, the blue gem while fn
/// dictation listens.
pub const MENU_BAR_ICON_LISTENING: Asset = Asset { name: "MenuBarIconListening", scales: &[1, 2, 3], template: false };

/// Every image the Swift code names, in the catalog's order.
pub const ALL: [Asset; 4] = [LOUPE_GEM, LOUPE_LOGO, MENU_BAR_ICON, MENU_BAR_ICON_LISTENING];

/// The asset called `name`, if the catalog has it.
pub fn asset(name: &str) -> Option<Asset> {
    ALL.into_iter().find(|a| a.name == name)
}

/// The file in Contents/Resources that holds `name` at `scale`.
pub fn resource_file_name(name: &str, scale: u32) -> String {
    if scale == 1 {
        format!("{name}.png")
    } else {
        format!("{name}@{scale}x.png")
    }
}

/// The Resources folder of the bundle whose executable is `exe`
/// (`<x>.app/Contents/MacOS/<exe>` to `<x>.app/Contents/Resources`); None
/// for a binary that is not in a bundle's Contents/MacOS.
pub fn resources_dir_for(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let in_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && contents.parent()?.extension()? == "app";
    in_bundle.then(|| contents.join("Resources"))
}

/// The running binary's Resources folder, when it runs in a bundle.
pub fn main_resources_dir() -> Option<PathBuf> {
    resources_dir_for(&std::env::current_exe().ok()?)
}

/// The files `asset` has in `resources`, with their scales, lowest first:
/// only those there. Empty when the bundle lacks the asset or there is
/// no bundle.
pub fn files_in(resources: &Path, asset: Asset) -> Vec<(PathBuf, u32)> {
    asset
        .scales
        .iter()
        .map(|&s| (resources.join(resource_file_name(asset.name, s)), s))
        .filter(|(p, _)| p.is_file())
        .collect()
}

/// [`files_in`] the running binary's bundle.
pub fn files(asset: Asset) -> Vec<(PathBuf, u32)> {
    main_resources_dir().map(|r| files_in(&r, asset)).unwrap_or_default()
}

/// The 1x PNG data of `asset` in `resources`, as `Image(name)` decodes it;
/// None when the file is absent or unreadable.
pub fn png_in(resources: &Path, asset: Asset) -> Option<Vec<u8>> {
    std::fs::read(resources.join(resource_file_name(asset.name, 1))).ok()
}

/// [`png_in`] the running binary's bundle.
pub fn png(asset: Asset) -> Option<Vec<u8>> {
    png_in(&main_resources_dir()?, asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn catalog() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../helpers/LoupeHUD/Resources/Assets.xcassets")
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("loupe-hud-assets-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The Swift helper's catalog (read only; it is in this repository, so
    /// its absence fails the test): every imageset is one of [`ALL`], with
    /// the same scales and template intent, and every image a PNG.
    #[test]
    fn every_imageset_in_the_catalog_is_an_asset_with_its_scales_and_template_intent() {
        let entries = std::fs::read_dir(catalog())
            .unwrap_or_else(|e| panic!("{}: {e}; this test compares against the Swift helper's catalog", catalog().display()));
        let mut seen = vec![];
        for e in entries {
            let path = e.unwrap().path();
            if path.extension().and_then(|x| x.to_str()) != Some("imageset") {
                continue;
            }
            let name = path.file_stem().unwrap().to_str().unwrap().to_string();
            let contents: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path.join("Contents.json")).unwrap()).unwrap();
            let a = asset(&name).unwrap_or_else(|| panic!("{name} is not an asset here"));
            let scales: Vec<u32> = contents["images"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    let file = std::fs::read(path.join(i["filename"].as_str().unwrap())).unwrap();
                    assert!(file.starts_with(PNG_SIGNATURE), "{name}: every image is a PNG");
                    i["scale"].as_str().unwrap_or("1x").trim_end_matches('x').parse().unwrap()
                })
                .collect();
            assert_eq!(scales, a.scales, "{name}'s scales");
            let template = contents["properties"]["template-rendering-intent"] == "template";
            assert_eq!(template, a.template, "{name}'s template intent");
            seen.push(name);
        }
        seen.sort();
        let mut all: Vec<_> = ALL.iter().map(|a| a.name.to_string()).collect();
        all.sort();
        assert_eq!(seen, all, "every asset is in the catalog");
    }

    #[test]
    fn the_1x_file_has_the_bare_name_and_the_others_their_scale() {
        assert_eq!(resource_file_name("LoupeGem", 1), "LoupeGem.png");
        assert_eq!(resource_file_name("MenuBarIcon", 2), "MenuBarIcon@2x.png");
        assert_eq!(resource_file_name("LoupeLogo", 3), "LoupeLogo@3x.png");
    }

    #[test]
    fn a_bundles_executable_finds_its_resources_and_a_loose_binary_none() {
        assert_eq!(
            resources_dir_for(Path::new("/Applications/Loupe.app/Contents/Helpers/LoupeHUD.app/Contents/MacOS/LoupeHUD")),
            Some(PathBuf::from("/Applications/Loupe.app/Contents/Helpers/LoupeHUD.app/Contents/Resources"))
        );
        assert_eq!(resources_dir_for(Path::new("/data/loupe-target/debug/loupe-hud")), None);
        assert_eq!(resources_dir_for(Path::new("/x/Contents/MacOS/loupe-hud")), None, "Contents of no .app");
        assert_eq!(resources_dir_for(Path::new("loupe-hud")), None);
    }

    #[test]
    fn only_the_files_the_bundle_has_are_listed_lowest_scale_first() {
        let r = scratch("files");
        std::fs::write(r.join("MenuBarIcon@2x.png"), b"two").unwrap();
        std::fs::write(r.join("MenuBarIcon.png"), b"one").unwrap();
        let f = files_in(&r, MENU_BAR_ICON);
        assert_eq!(f, vec![(r.join("MenuBarIcon.png"), 1), (r.join("MenuBarIcon@2x.png"), 2)]);
        assert!(files_in(&r, LOUPE_LOGO).is_empty());
        assert_eq!(png_in(&r, MENU_BAR_ICON).as_deref(), Some(&b"one"[..]));
        assert_eq!(png_in(&r, LOUPE_GEM), None, "absent: the view keeps its glyph");
        std::fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn the_test_binary_is_in_no_bundle_so_no_image_is_found() {
        assert_eq!(main_resources_dir(), None);
        assert_eq!(png(LOUPE_GEM), None);
        assert!(files(MENU_BAR_ICON).is_empty());
    }

    #[test]
    fn an_image_not_in_the_catalog_is_no_asset() {
        assert_eq!(asset("MenuBarGem"), None);
        assert_eq!(asset("LoupeGem"), Some(LOUPE_GEM));
    }
}
