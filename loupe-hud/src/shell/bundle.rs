//! LoupeHUD's bundle: Resources/Info.plist (with project.yml's bundle id in
//! place of `$(PRODUCT_BUNDLE_IDENTIFIER)`) and Resources/LoupeHUD.entitlements,
//! as property lists, so a bundle of this binary declares what the Swift one
//! does: an agent app (LSUIElement: no Dock icon, no Cmd-Tab entry, no Quit
//! item), the `.loupeedit` document type, the `loupe` link scheme, the
//! privacy prompts and the entitlements it is signed with.
//!
//! Swift's empty `Settings` scene has no counterpart: an AppKit app made by
//! hand has no scene, and the accessory activation policy the shell sets
//! matches LSUIElement while the binary runs outside a bundle.
//!
//! Nothing here writes a bundle or signs one; this crate is not installed
//! (the build pipeline is deferred, see `build_checks`).

use plist::{Dictionary, Value};

pub const BUNDLE_IDENTIFIER: &str = "com.bbdaniels.loupe.hud";
pub const EDIT_REQUEST_TYPE: &str = "com.bbdaniels.loupe.edit-request";
pub const EDIT_REQUEST_EXTENSION: &str = "loupeedit";
pub const SESSION_LINK_URL_NAME: &str = "com.bbdaniels.loupe.session-link";

fn dict(pairs: Vec<(&str, Value)>) -> Value {
    let mut d = Dictionary::new();
    for (k, v) in pairs {
        d.insert(k.to_string(), v);
    }
    Value::Dictionary(d)
}

fn s(v: &str) -> Value {
    Value::String(v.to_string())
}

fn strings(v: &[&str]) -> Value {
    Value::Array(v.iter().map(|x| s(x)).collect())
}

pub fn info_plist() -> Value {
    dict(vec![
        ("CFBundleIdentifier", s(BUNDLE_IDENTIFIER)),
        ("CFBundleName", s("LoupeHUD")),
        ("CFBundleDisplayName", s("LoupeHUD")),
        ("CFBundlePackageType", s("APPL")),
        ("CFBundleShortVersionString", s("0.1.0")),
        ("CFBundleVersion", s("1")),
        ("LSMinimumSystemVersion", s("14.0")),
        (
            "CFBundleDocumentTypes",
            Value::Array(vec![dict(vec![
                ("CFBundleTypeName", s("Loupe Edit Request")),
                ("CFBundleTypeRole", s("Viewer")),
                ("LSHandlerRank", s("Alternate")),
                ("LSItemContentTypes", strings(&[EDIT_REQUEST_TYPE])),
            ])]),
        ),
        (
            "CFBundleURLTypes",
            Value::Array(vec![dict(vec![
                ("CFBundleURLName", s(SESSION_LINK_URL_NAME)),
                ("CFBundleTypeRole", s("Viewer")),
                ("CFBundleURLSchemes", strings(&[super::urls::SESSION_LINK_SCHEME])),
            ])]),
        ),
        (
            "UTExportedTypeDeclarations",
            Value::Array(vec![dict(vec![
                ("UTTypeIdentifier", s(EDIT_REQUEST_TYPE)),
                ("UTTypeDescription", s("Loupe Edit Request")),
                ("UTTypeConformsTo", strings(&["public.json"])),
                ("UTTypeTagSpecification", dict(vec![("public.filename-extension", strings(&[EDIT_REQUEST_EXTENSION]))])),
            ])]),
        ),
        ("LSUIElement", Value::Boolean(true)),
        ("NSHighResolutionCapable", Value::Boolean(true)),
        ("NSContactsUsageDescription", s("LoupeHUD looks up attendee names and organizations for meeting briefings.")),
        ("NSCalendarsFullAccessUsageDescription", s("LoupeHUD displays today's calendar events and prepares meeting briefings.")),
        (
            "NSRemindersFullAccessUsageDescription",
            s("LoupeHUD shows your reminders in the What's Next panel and lets you complete them."),
        ),
        (
            "NSAccessibilityUsageDescription",
            s("LoupeHUD blocks stray input while the screen cover is up and hears its global shortcuts."),
        ),
        ("NSUserNotificationUsageDescription", s("LoupeHUD shows desktop notifications when Claude needs your attention.")),
    ])
}

/// Signed with the hardened runtime and these.
pub fn entitlements() -> Value {
    dict(vec![
        ("com.apple.security.app-sandbox", Value::Boolean(false)),
        ("com.apple.security.network.client", Value::Boolean(true)),
        ("com.apple.security.personal-information.calendars", Value::Boolean(true)),
        ("com.apple.security.personal-information.addressbook", Value::Boolean(true)),
    ])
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

    fn helpers_file(name: &str) -> Option<Value> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../helpers/LoupeHUD/Resources").join(name);
        Value::from_file(p).ok()
    }

    #[test]
    fn the_info_plist_declares_an_agent_app_with_the_edit_type_and_the_link_scheme() {
        let v = info_plist();
        let d = v.as_dictionary().unwrap();
        assert_eq!(d.get("LSUIElement"), Some(&Value::Boolean(true)));
        assert_eq!(d.get("CFBundleIdentifier").and_then(Value::as_string), Some("com.bbdaniels.loupe.hud"));
        let url = &d.get("CFBundleURLTypes").unwrap().as_array().unwrap()[0];
        assert_eq!(url.as_dictionary().unwrap().get("CFBundleURLSchemes"), Some(&strings(&["loupe"])));
        let doc = &d.get("CFBundleDocumentTypes").unwrap().as_array().unwrap()[0];
        assert_eq!(doc.as_dictionary().unwrap().get("LSHandlerRank").and_then(Value::as_string), Some("Alternate"));
        assert!(to_xml(&v).contains("<key>UTExportedTypeDeclarations</key>"));
    }

    /// The Swift bundle's own files, where the checkout has them (read only):
    /// every key and value the same, the bundle id filled in as project.yml
    /// sets it.
    #[test]
    fn the_bundle_matches_the_swift_helpers_files() {
        let Some(Value::Dictionary(mut swift)) = helpers_file("Info.plist") else { return };
        assert_eq!(swift.get("CFBundleIdentifier").and_then(Value::as_string), Some("$(PRODUCT_BUNDLE_IDENTIFIER)"));
        swift.insert("CFBundleIdentifier".into(), s(BUNDLE_IDENTIFIER));
        assert_eq!(Value::Dictionary(swift), info_plist());
        if let Some(e) = helpers_file("LoupeHUD.entitlements") {
            assert_eq!(e, entitlements());
        }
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
