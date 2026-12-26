//! A link to a live gate session, `loupe://session/<host>/<name>`
//! (`SessionLink`). Ported from helpers/LoupeHUD/Services/SessionLink.swift.
//! Registering the `loupe` scheme (Info.plist `CFBundleURLTypes`) and
//! receiving the click (`AppDelegate.application(_:open:)`) are the app
//! bundle's and AppKit's, not here.

use crate::procs::gate::SessionHost;
use crate::procs::swift_string_cmp;
use std::cmp::Ordering;
use unicode_segmentation::UnicodeSegmentation;

/// `IMacLauncher.maxName`.
pub const MAX_GATE_NAME: usize = 40;

/// `IMacLauncher.isGateName` (IMacLauncher.swift, slice S4, ported here for
/// the link and `GateLive`): 1 to 40 characters, not starting with "-",
/// each in "a"..."z", "0"..."9" or "-". Swift compares each Character
/// against the range as a string, so a letter followed by a combining mark
/// that has no precomposed form (for example "a" and U+20DD) sorts between
/// "a" and "z" and passes. Kept.
pub fn is_gate_name(s: &str) -> bool {
    let in_range = |g: &str, lo: &str, hi: &str| {
        swift_string_cmp(lo, g) != Ordering::Greater && swift_string_cmp(g, hi) != Ordering::Greater
    };
    let n = s.graphemes(true).count();
    (1..=MAX_GATE_NAME).contains(&n)
        && s.graphemes(true).next() != Some("-")
        && s.graphemes(true).all(|g| in_range(g, "a", "z") || in_range(g, "0", "9") || g == "-")
}

/// The machine a link names, as its raw text: "imac" or "mac".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkHost {
    IMac,
    Mac,
}

impl LinkHost {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::IMac => "imac",
            Self::Mac => "mac",
        }
    }
    fn from_raw(s: &str) -> Option<Self> {
        match s {
            "imac" => Some(Self::IMac),
            "mac" => Some(Self::Mac),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionLink {
    pub host: LinkHost,
    pub name: String,
}

impl SessionLink {
    pub const SCHEME: &'static str = "loupe";
    pub const KIND: &'static str = "session";

    /// The tmux session the gate runs it in.
    pub fn tmux_session(&self) -> String {
        format!("rc-{}", self.name)
    }

    pub fn session_host(&self) -> SessionHost {
        if self.host == LinkHost::IMac { SessionHost::IMac } else { SessionHost::Mac }
    }

    /// What the alert says when no line of `session_host` holds the session:
    /// (message, detail).
    pub fn not_found(&self, answered: bool) -> (String, String) {
        let machine = self.session_host().machine();
        let tmux = self.tmux_session();
        if !answered {
            let detail = if self.session_host() == SessionHost::IMac {
                format!("It is asleep, offline, or refused ssh, so {tmux} could not be found.")
            } else {
                format!("Its gate (~/bin/pi-gate) did not run or answer, so {tmux} could not be found.")
            };
            return (format!("The {machine} did not answer"), detail);
        }
        (
            format!("The session is not running on the {machine}"),
            format!("No live session {tmux}: it has ended, or the link names one that never ran."),
        )
    }

    /// The session `url` names; nil for anything else. Swift reads the link
    /// through `URLComponents`; this reads the same parts from the text:
    /// the scheme (compared lowercased), an authority after "//" that must
    /// be exactly the host "session" (no user, no port), a path with no "%",
    /// and no query or fragment, not even an empty one. A text Foundation
    /// would not take as a URL at all (a space, say) is refused here by the
    /// same checks, since none of those characters is allowed in the parts.
    /// A path with a character outside ASCII is refused too: Foundation
    /// percent-encodes it, so Swift's path holds a "%" (or the URL is nil),
    /// even where the name check alone would take it ("a" and U+20DD).
    pub fn parse(url: &str) -> Option<SessionLink> {
        let colon = url.find(':')?;
        let scheme = &url[..colon];
        let valid_scheme = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if !valid_scheme || scheme.to_lowercase() != Self::SCHEME {
            return None;
        }
        let rest = url[colon + 1..].strip_prefix("//")?; // no authority: the host is nil
        if rest.contains('?') || rest.contains('#') {
            return None; // a query or a fragment
        }
        let auth_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path) = rest.split_at(auth_end);
        if authority.contains('@') {
            return None; // a user (and maybe a password)
        }
        let host = match authority.split_once(':') {
            Some((h, port)) if port.is_empty() => h,
            Some(_) => return None,
            None => authority,
        };
        if host != Self::KIND || path.contains('%') || !path.is_ascii() {
            return None;
        }
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() != 3 || !parts[0].is_empty() {
            return None;
        }
        let host = LinkHost::from_raw(parts[1])?;
        is_gate_name(parts[2]).then(|| SessionLink { host, name: parts[2].to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Option<SessionLink> {
        SessionLink::parse(s)
    }

    #[test]
    fn an_imac_link_names_its_gate_session() {
        let link = parse("loupe://session/imac/triage-1116");
        assert_eq!(link, Some(SessionLink { host: LinkHost::IMac, name: "triage-1116".into() }));
        assert_eq!(link.unwrap().tmux_session(), "rc-triage-1116");
    }

    #[test]
    fn a_mac_link_names_its_gate_session() {
        assert_eq!(parse("loupe://session/mac/personal-1115-0812"),
                   Some(SessionLink { host: LinkHost::Mac, name: "personal-1115-0812".into() }));
    }

    #[test]
    fn the_longest_name_and_a_one_character_name_are_names() {
        let long = "a".repeat(40);
        assert_eq!(parse(&format!("loupe://session/imac/{long}")).map(|l| l.name), Some(long));
        assert_eq!(parse("loupe://session/imac/7").map(|l| l.name).as_deref(), Some("7"));
    }

    #[test]
    fn another_scheme_is_refused() {
        for s in ["https://session/imac/triage-1116", "loupez://session/imac/triage-1116", "file:///session/imac/triage-1116"] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn another_host_word_is_refused() {
        for s in ["loupe://sessions/imac/triage-1116", "loupe://imac/triage-1116", "loupe://session/pi/triage-1116",
                  "loupe://session/iMac/triage-1116", "loupe://session/macbook/triage-1116",
                  "loupe:session/imac/triage-1116", "loupe:///imac/triage-1116"] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn a_name_that_is_not_a_gate_name_is_refused() {
        let long = "a".repeat(41);
        for name in ["", "Triage-1116", "-triage", "triage_1116", "triage.1116", "rc-triage%2D1", "triage%201116",
                     "tri%C3%A9", long.as_str()] {
            assert_eq!(parse(&format!("loupe://session/imac/{name}")), None, "{name}");
        }
    }

    #[test]
    fn extra_path_parts_a_trailing_slash_and_extras_are_refused() {
        for s in ["loupe://session/imac/triage-1116/", "loupe://session/imac/triage-1116/more", "loupe://session/imac",
                  "loupe://session/imac/", "loupe://session/", "loupe://session", "loupe://session//imac/triage-1116",
                  "loupe://session/imac/triage-1116?x=1", "loupe://session/imac/triage-1116#top",
                  "loupe://ben@session/imac/triage-1116", "loupe://session:80/imac/triage-1116"] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn a_link_asks_its_own_machine_and_says_when_the_session_is_not_there() {
        let mac = parse("loupe://session/mac/land-1118").unwrap();
        let imac = parse("loupe://session/imac/land-1118").unwrap();
        assert_eq!(mac.session_host(), SessionHost::Mac);
        assert_eq!(imac.session_host(), SessionHost::IMac);
        assert_eq!(mac.not_found(true).0, "The session is not running on the MacBook");
        assert_eq!(imac.not_found(true).0, "The session is not running on the iMac");
        assert_eq!(mac.not_found(false).0, "The MacBook did not answer");
        assert_eq!(imac.not_found(false).0, "The iMac did not answer");
        assert!(mac.not_found(true).1.contains("rc-land-1118"));
        assert!(mac.not_found(false).1.contains("pi-gate"));
        assert!(imac.not_found(false).1.contains("ssh"));
    }

    // Beyond the Swift tests: the grapheme oddity of the gate name check.
    #[test]
    fn a_gate_name_admits_a_letter_with_a_mark_that_has_no_precomposed_form() {
        assert!(is_gate_name("a\u{20DD}b"));
        assert!(!is_gate_name("\u{e1}"));
    }

    #[test]
    fn a_link_whose_name_holds_a_character_outside_ascii_is_refused_as_foundation_encodes_it() {
        assert_eq!(parse("loupe://session/imac/a\u{20DD}b"), None);
        assert_eq!(parse("loupe://session/imac/tri\u{e9}"), None);
        assert_eq!(parse("loupe://session/\u{1D422}mac/triage"), None);
    }
}
