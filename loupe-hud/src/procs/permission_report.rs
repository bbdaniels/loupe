//! The permission line each helper logs once at launch. Ported from
//! LoupeKit/Sources/LoupeKit/PermissionReport.swift.
//!
//! Only the line is here. The real report asks `AXIsProcessTrusted()`
//! (ApplicationServices) and writes the line with `os.Logger` (subsystem the
//! bundle id, category "Permissions", notice level, the value public), which
//! loupe-build.sh reads after an install. Both are macOS interface code and
//! are deferred to the app shell; [`PermissionCheck`] is where they plug in.

/// The answers the report reads.
pub trait PermissionCheck {
    /// `AXIsProcessTrusted()`: what macOS applies to this process now, not
    /// what System Settings lists.
    fn accessibility(&self) -> bool;
}

/// The log category the line goes under.
pub const CATEGORY: &str = "Permissions";

/// `permissions: Accessibility=yes` or `=no`.
pub fn line(check: &dyn PermissionCheck) -> String {
    format!("permissions: Accessibility={}", if check.accessibility() { "yes" } else { "no" })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(bool);
    impl PermissionCheck for Fixed {
        fn accessibility(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn the_line_says_yes_or_no_for_accessibility() {
        assert_eq!(line(&Fixed(true)), "permissions: Accessibility=yes");
        assert_eq!(line(&Fixed(false)), "permissions: Accessibility=no");
    }
}
