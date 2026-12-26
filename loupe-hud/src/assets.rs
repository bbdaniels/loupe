//! The images LoupeHUD.app takes from its asset catalog
//! (helpers/LoupeHUD/Resources/Assets.xcassets), carried in the binary:
//! this program is no app bundle, so `NSImage(named:)` finds none of them.
//! Each image is read from the catalog itself at build time, so there is
//! one copy of it, the Swift app's.
//!
//! Only the screen cover's gem (slice V6) is here so far; the status
//! item's gem images (slice V1, `ui/shell.rs`) still fall back to "◆" and
//! belong here when that difference is taken up.

/// `Image("LoupeGem")`: the catalog's LoupeGem.imageset, one universal PNG.
pub const LOUPE_GEM: &str = "LoupeGem";

const LOUPE_GEM_PNG: &[u8] =
    include_bytes!("../../helpers/LoupeHUD/Resources/Assets.xcassets/LoupeGem.imageset/gem.png");

/// The PNG data of the catalog image `name`, as `Image(name)` would load
/// it; None for an image not carried here.
pub fn png(name: &str) -> Option<&'static [u8]> {
    match name {
        LOUPE_GEM => Some(LOUPE_GEM_PNG),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

    #[test]
    fn the_gem_is_the_png_the_catalogs_imageset_names() {
        let catalog = concat!(env!("CARGO_MANIFEST_DIR"), "/../helpers/LoupeHUD/Resources/Assets.xcassets");
        let contents: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{catalog}/LoupeGem.imageset/Contents.json")).unwrap(),
        )
        .unwrap();
        let images = contents["images"].as_array().unwrap();
        assert_eq!(images.len(), 1, "one universal image, nothing per scale");
        assert_eq!(images[0]["filename"], "gem.png");
        let on_disk = std::fs::read(format!("{catalog}/LoupeGem.imageset/gem.png")).unwrap();
        let carried = png(LOUPE_GEM).unwrap();
        assert!(carried.starts_with(PNG_SIGNATURE));
        assert_eq!(carried, &on_disk[..]);
    }

    #[test]
    fn an_image_not_carried_has_no_data() {
        assert!(png("MenuBarGem").is_none());
    }
}
