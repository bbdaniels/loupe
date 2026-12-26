//! The panel's font scale and the app fonts it scales. Ported from the
//! `fontScale` environment value, the `Font` extension and
//! `HUDContentView.onGeometryChange` in
//! helpers/LoupeHUD/Views/HUDPanel/HUDContentView.swift.

pub const BODY_FAMILY: &str = "Fira Sans";
pub const CODE_FAMILY: &str = "Fira Code";

/// The panel's smallest size (`.frame(minWidth: 380, minHeight: 420)`).
pub const MIN_WIDTH: f64 = 380.0;
pub const MIN_HEIGHT: f64 = 420.0;

/// The width at which the scale is 1.
pub const REFERENCE_WIDTH: f64 = 420.0;

/// `max(0.85, min(1.4, width / 420))`.
pub fn scale_for_width(width: f64) -> f64 {
    (width / REFERENCE_WIDTH).min(1.4).max(0.85)
}

/// The new scale when the width changes, or None when the change is not
/// more than 0.01 (sub-point jitter from a scroller would loop the layout).
pub fn updated_scale(current: f64, width: f64) -> Option<f64> {
    let new = scale_for_width(width);
    ((new - current).abs() > 0.01).then_some(new)
}

/// The app fonts: family, base size and whether semibold or medium.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AppFont {
    Body,
    BodyMedium,
    BodySemibold,
    Small,
    SmallMedium,
    Caption,
    Code,
    CodeLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

impl AppFont {
    pub fn family(self) -> &'static str {
        match self {
            Self::Code | Self::CodeLarge => CODE_FAMILY,
            _ => BODY_FAMILY,
        }
    }

    pub fn base_size(self) -> f64 {
        match self {
            Self::Body | Self::BodyMedium | Self::BodySemibold => 17.0,
            Self::Small | Self::SmallMedium => 14.0,
            Self::Caption => 12.5,
            Self::Code => 15.5,
            Self::CodeLarge => 16.5,
        }
    }

    pub fn weight(self) -> Weight {
        match self {
            Self::BodyMedium => Weight::Medium,
            // `smallMedium` is semibold in Swift despite its name.
            Self::BodySemibold | Self::SmallMedium => Weight::Semibold,
            _ => Weight::Regular,
        }
    }

    pub fn size(self, scale: f64) -> f64 {
        self.base_size() * scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_follows_the_width_between_its_bounds() {
        assert_eq!(scale_for_width(420.0), 1.0);
        assert_eq!(scale_for_width(200.0), 0.85);
        assert_eq!(scale_for_width(1000.0), 1.4);
        assert!((scale_for_width(504.0) - 1.2).abs() < 1e-9);
    }

    #[test]
    fn the_scale_changes_only_by_more_than_a_hundredth() {
        assert_eq!(updated_scale(1.0, 424.0), None);
        assert!(updated_scale(1.0, 430.0).is_some());
    }

    #[test]
    fn the_app_fonts_have_the_swift_sizes_and_small_medium_is_semibold() {
        assert_eq!(AppFont::Caption.size(2.0), 25.0);
        assert_eq!(AppFont::Code.family(), "Fira Code");
        assert_eq!(AppFont::SmallMedium.weight(), Weight::Semibold);
        assert_eq!(AppFont::Small.size(1.0), 14.0);
    }
}
