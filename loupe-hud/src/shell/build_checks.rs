//! The decisions of loupe-build.sh's helper steps (lines 107 to 229): how
//! each helper is signed, when a changed designated requirement stops the
//! build, and how the permission report each helper logs at launch is read.
//!
//! Deferred: the pipeline itself. It runs xcodebuild on the Swift helpers,
//! nests them in Loupe.app and installs it; this crate builds no bundle and
//! installs nothing yet, and loupe-build.sh lies outside it. When the Rust
//! helper replaces the Swift one, the script calls these rules through the
//! binary or keeps its own, which these mirror line for line.

/// `codesign` arguments that sign `app`: the hardened runtime, no timestamp,
/// LoupeHUD with its entitlements, Loupe Launcher with none.
pub fn sign_args(app: &str, identity: &str, entitlements: Option<&str>) -> Vec<String> {
    let mut a: Vec<String> = ["--force", "--options", "runtime", "--timestamp=none"].iter().map(|s| s.to_string()).collect();
    if let Some(e) = entitlements {
        a.push("--entitlements".into());
        a.push(e.into());
    }
    a.extend(["--sign".to_string(), identity.to_string(), app.to_string()]);
    a
}

/// `codesign -d -r- <app> 2>&1 | sed -n 's/^designated => //p'`: every line
/// that starts so, the prefix removed, joined as the shell's `$(...)` joins
/// them (trailing newlines dropped).
pub fn designated(codesign_output: &str) -> String {
    codesign_output
        .lines()
        .filter_map(|l| l.strip_prefix("designated => "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The requirement a helper must keep: the one given on the command line,
/// else (when building elsewhere than the installed app, which has the
/// helper) the installed copy's. `${2:-}`: an empty argument counts as none.
pub fn wanted(given: Option<&str>, building_the_installed_app: bool, installed: Option<&str>) -> Option<String> {
    match given {
        Some(g) if !g.is_empty() => Some(g.to_string()),
        _ if !building_the_installed_app => installed.map(str::to_string),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequirementCheck {
    /// Nothing to compare with, or the same requirement.
    Kept,
    /// Changed: its message, and whether the build stops (it goes on only
    /// with LOUPE_NEW_IDENTITY=1, the one build after a new certificate).
    Changed { message: String, stops: bool },
}

pub fn check_requirement(name: &str, want: Option<&str>, have: &str, new_identity: Option<&str>) -> RequirementCheck {
    match want {
        Some(w) if !w.is_empty() && w != have => RequirementCheck::Changed {
            message: format!("{name}'s designated requirement is not {w}: its grants would not carry over."),
            stops: new_identity != Some("1"),
        },
        _ => RequirementCheck::Kept,
    }
}

/// `grep -o 'permissions: .*' | tail -1`: from the first "permissions: " of
/// the last line that has it, to that line's end.
pub fn permission_line(log: &str) -> Option<&str> {
    log.lines().filter_map(|l| l.find("permissions: ").map(|i| &l[i..])).last()
}

/// The services a report line says are not applied (`Service=no`), in order.
pub fn missing(line: &str) -> Vec<&str> {
    line.strip_prefix("permissions: ")
        .unwrap_or(line)
        .split_whitespace()
        .filter_map(|w| w.strip_suffix("=no"))
        .collect()
}

pub fn missing_message(name: &str, service: &str, id: &str) -> String {
    format!(
        "{name} does not have {service}. If System Settings shows it on, the grant names an earlier signature: run tccutil reset {service} {id} and grant it again."
    )
}

pub fn not_reported_message(name: &str, since: &str) -> String {
    format!("{name} has not reported its permissions within 30 s of {since}, so they are not checked.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hud_is_signed_with_its_entitlements_and_the_launcher_without() {
        assert_eq!(
            sign_args("/tmp/x/LoupeHUD.app", "ID", Some("LoupeHUD.entitlements")),
            ["--force", "--options", "runtime", "--timestamp=none", "--entitlements", "LoupeHUD.entitlements", "--sign", "ID", "/tmp/x/LoupeHUD.app"]
        );
        assert_eq!(
            sign_args("/tmp/y/Loupe Launcher.app", "ID", None),
            ["--force", "--options", "runtime", "--timestamp=none", "--sign", "ID", "/tmp/y/Loupe Launcher.app"]
        );
    }

    #[test]
    fn the_designated_requirement_is_read_off_codesigns_output() {
        let out = "Executable=/A/LoupeHUD\ndesignated => identifier \"com.bbdaniels.loupe.hud\" and certificate leaf = H\"ab\"\n";
        assert_eq!(designated(out), "identifier \"com.bbdaniels.loupe.hud\" and certificate leaf = H\"ab\"");
        assert_eq!(designated("code object is not signed at all"), "");
    }

    #[test]
    fn a_changed_requirement_stops_the_build_unless_the_identity_is_new() {
        assert_eq!(wanted(Some("R1"), false, Some("R0")).as_deref(), Some("R1"));
        assert_eq!(wanted(Some(""), false, Some("R0")).as_deref(), Some("R0"));
        assert_eq!(wanted(None, true, Some("R0")), None);
        assert_eq!(check_requirement("LoupeHUD", Some("R0"), "R0", None), RequirementCheck::Kept);
        assert_eq!(check_requirement("LoupeHUD", None, "R0", None), RequirementCheck::Kept);
        assert_eq!(
            check_requirement("LoupeHUD", Some("R0"), "R1", None),
            RequirementCheck::Changed {
                message: "LoupeHUD's designated requirement is not R0: its grants would not carry over.".into(),
                stops: true
            }
        );
        assert!(matches!(check_requirement("Loupe Launcher", Some("R0"), "R1", Some("1")), RequirementCheck::Changed { stops: false, .. }));
        assert!(matches!(check_requirement("Loupe Launcher", Some("R0"), "R1", Some("yes")), RequirementCheck::Changed { stops: true, .. }));
    }

    #[test]
    fn the_last_permission_report_names_what_is_not_applied() {
        let log = "2026-12-26 10:00:00 LoupeHUD permissions: Accessibility=yes\n\
                   2026-12-26 10:01:00 LoupeHUD permissions: Accessibility=no ListenEvent=no Microphone=yes\n\
                   other line";
        let line = permission_line(log).unwrap();
        assert_eq!(line, "permissions: Accessibility=no ListenEvent=no Microphone=yes");
        assert_eq!(missing(line), ["Accessibility", "ListenEvent"]);
        assert_eq!(permission_line("nothing"), None);
        assert_eq!(
            missing_message("LoupeHUD", "Accessibility", "com.bbdaniels.loupe.hud"),
            "LoupeHUD does not have Accessibility. If System Settings shows it on, the grant names an earlier signature: run tccutil reset Accessibility com.bbdaniels.loupe.hud and grant it again."
        );
        assert_eq!(
            not_reported_message("Loupe Launcher", "2026-12-26 10:00:00"),
            "Loupe Launcher has not reported its permissions within 30 s of 2026-12-26 10:00:00, so they are not checked."
        );
    }
}
