//! LoupeHUD's bundle: loupe-hud/bundle/hud/Info.plist and
//! loupe-hud/bundle/hud/LoupeHUD.entitlements, the files
//! loupe-hud/bundle/make-bundles.sh puts in LoupeHUD.app and the signing
//! step signs it with (slice B1). They are the Swift helper's
//! Resources/Info.plist and Resources/LoupeHUD.entitlements, with
//! project.yml's bundle id in place of `$(PRODUCT_BUNDLE_IDENTIFIER)` and
//! the CFBundleIconFile key actool adds to the Swift build's Info.plist
//! (ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon), so a bundle of this
//! binary declares what the Swift one does: an agent app (LSUIElement: no
//! Dock icon, no Cmd-Tab entry, no Quit item), the `.loupeedit` document
//! type, the `loupe` link scheme, the privacy prompts and the entitlements
//! it is signed with. One copy of each: the functions here parse the
//! checked in files.
//!
//! Kept as the Swift file has it: no CFBundleExecutable, so macOS takes the
//! executable named after the bundle (Contents/MacOS/LoupeHUD). Left out:
//! CFBundleIconName, which actool adds too but which names the icon inside
//! the compiled catalog, Assets.car, that a bundle made on Linux lacks; and
//! the build machine keys Xcode adds (DTXcode, DTSDKName, BuildMachineOSBuild
//! and the like), which describe a build and not the app.
//!
//! Swift's empty `Settings` scene has no counterpart: an AppKit app made by
//! hand has no scene, and the accessory activation policy the shell sets
//! matches LSUIElement while the binary runs outside a bundle.
//!
//! Nothing here signs a bundle; signing is done on the MacBook (the
//! script's header, and `build_checks` for loupe-build.sh's rules).

use plist::Value;

pub const BUNDLE_IDENTIFIER: &str = "com.bbdaniels.loupe.hud";
pub const EDIT_REQUEST_TYPE: &str = "com.bbdaniels.loupe.edit-request";
pub const EDIT_REQUEST_EXTENSION: &str = "loupeedit";
pub const SESSION_LINK_URL_NAME: &str = "com.bbdaniels.loupe.session-link";
/// The executable's name in Contents/MacOS: the bundle's, as no
/// CFBundleExecutable names another.
pub const EXECUTABLE_NAME: &str = "LoupeHUD";
/// `CFBundleIconFile`: Contents/Resources/AppIcon.icns.
pub const ICON_FILE: &str = "AppIcon";

const INFO_PLIST: &[u8] = include_bytes!("../../bundle/hud/Info.plist");
const ENTITLEMENTS: &[u8] = include_bytes!("../../bundle/hud/LoupeHUD.entitlements");

/// The Info.plist LoupeHUD.app ships.
pub fn info_plist() -> Value {
    Value::from_reader_xml(INFO_PLIST).expect("bundle/hud/Info.plist is a property list")
}

/// Signed with the hardened runtime and these.
pub fn entitlements() -> Value {
    Value::from_reader_xml(ENTITLEMENTS).expect("bundle/hud/LoupeHUD.entitlements is a property list")
}

/// As XML, the form Xcode writes.
pub fn to_xml(v: &Value) -> String {
    let mut out = Vec::new();
    v.to_writer_xml(&mut out).expect("a property list of plain values writes");
    String::from_utf8(out).expect("XML is UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The Swift helper's file, which is in this repository beside
    /// loupe-hud: its absence is a broken checkout, so it fails the test.
    fn helpers_path(rel: &str) -> PathBuf {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../helpers").join(rel);
        assert!(p.is_file(), "{} is missing: this test compares against the Swift helper's file", p.display());
        p
    }

    fn helpers_file(name: &str) -> Value {
        Value::from_file(helpers_path(&format!("LoupeHUD/Resources/{name}"))).expect("the Swift file is a property list")
    }

    fn strings(v: &[&str]) -> Value {
        Value::Array(v.iter().map(|x| Value::String(x.to_string())).collect())
    }

    #[test]
    fn the_info_plist_declares_an_agent_app_with_the_edit_type_and_the_link_scheme() {
        let v = info_plist();
        let d = v.as_dictionary().unwrap();
        assert_eq!(d.get("LSUIElement"), Some(&Value::Boolean(true)));
        assert_eq!(d.get("CFBundleIdentifier").and_then(Value::as_string), Some("com.bbdaniels.loupe.hud"));
        assert_eq!(d.get("CFBundleName").and_then(Value::as_string), Some("LoupeHUD"));
        assert_eq!(d.get("CFBundleShortVersionString").and_then(Value::as_string), Some("0.1.0"));
        assert_eq!(d.get("CFBundleVersion").and_then(Value::as_string), Some("1"));
        assert_eq!(d.get("LSMinimumSystemVersion").and_then(Value::as_string), Some("14.0"));
        assert_eq!(d.get("CFBundleIconFile").and_then(Value::as_string), Some(ICON_FILE));
        assert_eq!(d.get("CFBundleExecutable"), None, "the bundle's name is the executable's");
        let url = d.get("CFBundleURLTypes").unwrap().as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(url.get("CFBundleURLSchemes"), Some(&strings(&[super::super::urls::SESSION_LINK_SCHEME])));
        assert_eq!(url.get("CFBundleURLName").and_then(Value::as_string), Some(SESSION_LINK_URL_NAME));
        let doc = d.get("CFBundleDocumentTypes").unwrap().as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(doc.get("LSHandlerRank").and_then(Value::as_string), Some("Alternate"));
        assert_eq!(doc.get("CFBundleTypeRole").and_then(Value::as_string), Some("Viewer"));
        assert_eq!(doc.get("LSItemContentTypes"), Some(&strings(&[EDIT_REQUEST_TYPE])));
        let ut = d.get("UTExportedTypeDeclarations").unwrap().as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(ut.get("UTTypeConformsTo"), Some(&strings(&["public.json"])));
        let tags = ut.get("UTTypeTagSpecification").unwrap().as_dictionary().unwrap();
        assert_eq!(tags.get("public.filename-extension"), Some(&strings(&[EDIT_REQUEST_EXTENSION])));
        assert!(to_xml(&v).contains("<key>UTExportedTypeDeclarations</key>"));
    }

    #[test]
    fn the_info_plist_carries_every_usage_description_word_for_word() {
        let v = info_plist();
        let d = v.as_dictionary().unwrap();
        let text = |k: &str| d.get(k).and_then(Value::as_string).map(str::to_string);
        assert_eq!(text("NSContactsUsageDescription").as_deref(), Some("LoupeHUD looks up attendee names and organizations for meeting briefings."));
        assert_eq!(text("NSCalendarsFullAccessUsageDescription").as_deref(), Some("LoupeHUD displays today's calendar events and prepares meeting briefings."));
        assert_eq!(
            text("NSRemindersFullAccessUsageDescription").as_deref(),
            Some("LoupeHUD shows your reminders in the What's Next panel and lets you complete them.")
        );
        assert_eq!(
            text("NSAccessibilityUsageDescription").as_deref(),
            Some("LoupeHUD blocks stray input while the screen cover is up and hears its global shortcuts.")
        );
        assert_eq!(text("NSUserNotificationUsageDescription").as_deref(), Some("LoupeHUD shows desktop notifications when Claude needs your attention."));
    }

    /// The Swift bundle's own files (read only): every key and value the
    /// same, the bundle id filled in as project.yml sets it, and only
    /// actool's CFBundleIconFile added; the entitlements a byte copy.
    #[test]
    fn the_bundle_matches_the_swift_helpers_files() {
        let Value::Dictionary(mut swift) = helpers_file("Info.plist") else { panic!("the Swift Info.plist is a dictionary") };
        assert_eq!(swift.get("CFBundleIdentifier").and_then(Value::as_string), Some("$(PRODUCT_BUNDLE_IDENTIFIER)"));
        swift.insert("CFBundleIdentifier".into(), Value::String(BUNDLE_IDENTIFIER.into()));
        assert_eq!(swift.get("CFBundleIconFile"), None, "actool adds it at build time");
        swift.insert("CFBundleIconFile".into(), Value::String(ICON_FILE.into()));
        assert_eq!(Value::Dictionary(swift), info_plist());
        let swift_entitlements = std::fs::read(helpers_path("LoupeHUD/Resources/LoupeHUD.entitlements")).unwrap();
        assert!(swift_entitlements == ENTITLEMENTS, "bundle/hud/LoupeHUD.entitlements is a byte copy of the Swift file");
        assert_eq!(helpers_file("LoupeHUD.entitlements"), entitlements());
    }

    /// project.yml's settings the Info.plist stands for: the bundle id, the
    /// product name (the executable) and the deployment target.
    #[test]
    fn the_bundle_id_product_name_and_deployment_target_are_project_ymls() {
        let yml = std::fs::read_to_string(helpers_path("project.yml")).unwrap();
        let hud = &yml[yml.find("  LoupeHUD:").unwrap()..yml.find("  LoupeLauncher:").unwrap()];
        assert!(hud.contains(&format!("PRODUCT_BUNDLE_IDENTIFIER: {BUNDLE_IDENTIFIER}\n")));
        assert!(hud.contains(&format!("PRODUCT_NAME: {EXECUTABLE_NAME}\n")));
        assert!(hud.contains("MACOSX_DEPLOYMENT_TARGET: \"14.0\"\n"));
        assert!(hud.contains("CODE_SIGN_ENTITLEMENTS: LoupeHUD/Resources/LoupeHUD.entitlements\n"));
    }

    #[test]
    fn the_entitlements_turn_the_sandbox_off_and_allow_network_calendars_and_contacts() {
        let v = entitlements();
        let d = v.as_dictionary().unwrap();
        assert_eq!(d.get("com.apple.security.app-sandbox"), Some(&Value::Boolean(false)));
        assert_eq!(d.len(), 4);
        assert!(d.iter().filter(|(k, _)| k.as_str() != "com.apple.security.app-sandbox").all(|(_, v)| *v == Value::Boolean(true)));
    }
}
