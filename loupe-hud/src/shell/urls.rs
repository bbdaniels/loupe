//! `application(_:open:)`: what is opened with LoupeHUD. Links of the
//! `loupe` scheme name a live session (`AgentsService.open(sessionLink:)`);
//! everything else is a file for the editor panels (Loupe's inline edit
//! requests, `.loupeedit`).
//!
//! Deferred: the editor panels themselves (EditorPanelManager, slice V5).
//! Until then the shell logs each file it is handed and opens none.

/// `SessionLink.scheme`.
pub const SESSION_LINK_SCHEME: &str = "loupe";

/// `URL.scheme` for an absolute URL string: RFC 3986's
/// `ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )` before the first ":".
pub fn scheme(url: &str) -> Option<&str> {
    let (s, _) = url.split_once(':')?;
    let mut chars = s.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))).then_some(s)
}

/// The opened URLs split as Swift splits them: (files, links), each in the
/// order given. Files are opened first, then each link.
pub fn split(urls: &[String]) -> (Vec<String>, Vec<String>) {
    let is_link = |u: &String| scheme(u).is_some_and(|s| s.to_lowercase() == SESSION_LINK_SCHEME);
    let links = urls.iter().filter(|u| is_link(u)).cloned().collect();
    let files = urls.iter().filter(|u| !is_link(u)).cloned().collect();
    (files, links)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_links_go_to_the_sessions_and_the_rest_to_the_editor() {
        let urls: Vec<String> = [
            "file:///tmp/a.loupeedit",
            "loupe://session/mac/ask",
            "LOUPE://session/imac/b1",
            "https://claude.ai/code/x",
            "file:///tmp/b.loupeedit",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (files, links) = split(&urls);
        assert_eq!(files, ["file:///tmp/a.loupeedit", "https://claude.ai/code/x", "file:///tmp/b.loupeedit"]);
        assert_eq!(links, ["loupe://session/mac/ask", "LOUPE://session/imac/b1"]);
    }

    #[test]
    fn a_scheme_is_letters_digits_plus_minus_and_dots_after_a_letter() {
        assert_eq!(scheme("loupe://x"), Some("loupe"));
        assert_eq!(scheme("x-man.page+1:y"), Some("x-man.page+1"));
        assert_eq!(scheme("1loupe://x"), None);
        assert_eq!(scheme("/tmp/a:b"), None);
        assert_eq!(scheme("no scheme"), None);
    }
}
