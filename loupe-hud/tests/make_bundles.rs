//! loupe-hud/bundle/make-bundles.sh, run on made-up binaries: the layout of
//! LoupeHUD.app and Loupe Launcher.app, their Info.plists (which must parse
//! and be the checked in files), the catalog's images as plain files, and
//! the exits for a missing or a foreign binary. Needs bash and python3, as
//! the script does. Nothing here signs or runs a bundle; that is the Mac's.

use loupe_hud::assets;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The first eight bytes of an arm64 Mach-O (magic cf fa ed fe, CPU type
/// 0x0100000c), then filler. Not a program: the script checks only these.
const FAKE_MACHO: &[u8] = b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01made-up binary for the bundle test";

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("loupe-make-bundles-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("bin")).unwrap();
    d
}

fn run(dir: &Path) -> std::process::Output {
    Command::new("bash")
        .arg(manifest().join("bundle/make-bundles.sh"))
        .arg(dir.join("bin"))
        .arg(dir.join("out"))
        .output()
        .expect("bash runs")
}

fn plist_of(app: &Path) -> plist::Value {
    plist::Value::from_file(app.join("Contents/Info.plist")).expect("the Info.plist parses")
}

/// The Swift helper's catalog and scripts, which the script copies. They
/// are in this repository beside loupe-hud, so their absence is a broken
/// checkout and fails the test rather than passing it unchecked.
fn require_helpers() {
    let catalog = manifest().join("../helpers/LoupeHUD/Resources/Assets.xcassets");
    assert!(catalog.is_dir(), "{} is missing: these tests need the Swift helper's files", catalog.display());
}

#[test]
fn both_bundles_have_the_swift_builds_layout() {
    require_helpers();
    let dir = scratch("both");
    std::fs::write(dir.join("bin/loupe-hud"), FAKE_MACHO).unwrap();
    std::fs::write(dir.join("bin/loupe-launcher"), FAKE_MACHO).unwrap();
    let out = run(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let hud = dir.join("out/LoupeHUD.app");
    assert_eq!(std::fs::read(hud.join("Contents/PkgInfo")).unwrap(), b"APPL????");
    assert_eq!(std::fs::read(hud.join("Contents/MacOS/LoupeHUD")).unwrap(), FAKE_MACHO);
    assert_eq!(plist_of(&hud), loupe_hud::shell::bundle::info_plist());
    let resources = hud.join("Contents/Resources");
    for asset in assets::ALL {
        for &scale in asset.scales {
            let f = resources.join(assets::resource_file_name(asset.name, scale));
            assert!(std::fs::read(&f).unwrap().starts_with(b"\x89PNG"), "{}", f.display());
        }
        // What the HUD's loader finds in this bundle: every scale.
        assert_eq!(assets::files_in(&resources, asset).len(), asset.scales.len());
    }
    let icns = std::fs::read(resources.join("AppIcon.icns")).unwrap();
    assert_eq!(&icns[..4], b"icns");
    assert_eq!(u32::from_be_bytes(icns[4..8].try_into().unwrap()) as usize, icns.len());
    for script in ["hud-slack-mcp.py", "ntfy-notify.sh", "permission-watcher.sh"] {
        assert!(resources.join(script).is_file(), "{script}");
    }
    let resolved = assets::resources_dir_for(&hud.join("Contents/MacOS/LoupeHUD"));
    assert_eq!(resolved.as_deref(), Some(resources.as_path()));

    let launcher = dir.join("out/Loupe Launcher.app");
    assert_eq!(std::fs::read(launcher.join("Contents/PkgInfo")).unwrap(), b"APPL????");
    assert_eq!(std::fs::read(launcher.join("Contents/MacOS/Loupe Launcher")).unwrap(), FAKE_MACHO);
    let info = plist_of(&launcher);
    assert_eq!(info, plist::Value::Dictionary(loupe_hud::launcher::app::info_plist()));
    assert!(!launcher.join("Contents/Resources").exists(), "the Swift Launcher has no resources");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_binary_skips_its_bundle_and_exits_3() {
    require_helpers();
    let dir = scratch("missing");
    std::fs::write(dir.join("bin/loupe-hud"), FAKE_MACHO).unwrap();
    let out = run(&dir);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Skipped Loupe Launcher.app"));
    assert!(dir.join("out/LoupeHUD.app/Contents/Info.plist").is_file());
    assert!(!dir.join("out/Loupe Launcher.app").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_binary_that_is_not_arm64_mach_o_stops_the_build() {
    require_helpers();
    let dir = scratch("foreign");
    std::fs::write(dir.join("bin/loupe-hud"), b"\x7fELF not a Mac program").unwrap();
    let out = run(&dir);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not an arm64 Mach-O binary"));
    assert!(!dir.join("out/LoupeHUD.app").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rerun_without_a_binary_removes_that_bundle_left_by_an_earlier_run() {
    require_helpers();
    let dir = scratch("stale");
    std::fs::write(dir.join("bin/loupe-hud"), FAKE_MACHO).unwrap();
    std::fs::write(dir.join("bin/loupe-launcher"), FAKE_MACHO).unwrap();
    assert!(run(&dir).status.success());
    assert!(dir.join("out/Loupe Launcher.app").is_dir());

    std::fs::remove_file(dir.join("bin/loupe-launcher")).unwrap();
    let out = run(&dir);
    assert_eq!(out.status.code(), Some(3));
    assert!(dir.join("out/LoupeHUD.app/Contents/MacOS/LoupeHUD").is_file());
    assert!(!dir.join("out/Loupe Launcher.app").exists(), "the earlier run's Launcher is gone");

    std::fs::write(dir.join("bin/loupe-launcher"), FAKE_MACHO).unwrap();
    std::fs::remove_file(dir.join("bin/loupe-hud")).unwrap();
    let out = run(&dir);
    assert_eq!(out.status.code(), Some(3));
    assert!(dir.join("out/Loupe Launcher.app/Contents/MacOS/Loupe Launcher").is_file());
    assert!(!dir.join("out/LoupeHUD.app").exists(), "the earlier run's HUD is gone");
    let _ = std::fs::remove_dir_all(&dir);
}
