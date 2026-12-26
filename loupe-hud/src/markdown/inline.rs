//! Inline markdown (ObsidianMarkdownView.swift and HighlightedMarkdownText
//! in HUDContentView.swift): wikilinks, inline math, and how each inline
//! run Foundation's markdown parser marks is drawn.

use unicode_segmentation::UnicodeSegmentation;

use crate::vault::access::percent_encode_query;

/// `processInlineForObsidian`: wikilinks to markdown links, then inline
/// math to code spans. Strikethrough needs nothing: the markdown parser
/// reads "~~" itself.
pub fn process_inline_for_obsidian(text: &str) -> String {
    super::latex::process_inline_math(&process_wikilinks(text))
}

/// `inner.split(separator: "|", maxSplits: 1)`, which omits empty pieces:
/// "|x" is ["x"], "a||b" is ["a", "|b"], "a|" is ["a"].
fn split_first_bar(inner: &str) -> Vec<String> {
    let chars: Vec<&str> = inner.graphemes(true).collect();
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == "|" {
            let piece = chars[start..i].concat();
            let appended = !piece.is_empty();
            if appended {
                parts.push(piece);
            }
            i += 1;
            start = i;
            if appended && parts.len() == 1 {
                break;
            }
            continue;
        }
        i += 1;
    }
    if start != chars.len() {
        parts.push(chars[start..].concat());
    }
    parts
}

/// `processWikilinks`: `[[note]]` and `[[note|display]]` become
/// `[display](obsidian://open?file=note)`, the note name encoded with
/// `.urlQueryAllowed` and the display text left as written. An unclosed
/// "[[" stays text.
///
/// Swift traps on `[[]]` and `[[|]]` (the split is empty and it reads its
/// first piece); here those give an empty name, so the link is
/// `[](obsidian://open?file=)`.
pub fn process_wikilinks(text: &str) -> String {
    let chars: Vec<&str> = text.graphemes(true).collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == "[" && i + 1 < chars.len() && chars[i + 1] == "[" {
            let content_start = i + 2;
            // `range(of: "]]")` compares Characters, so a "]" that a
            // combining mark joins is not a "]" and closes nothing.
            let close = (content_start..chars.len().saturating_sub(1)).find(|&j| chars[j] == "]" && chars[j + 1] == "]");
            if let Some(close) = close {
                let inner = chars[content_start..close].concat();
                let parts = split_first_bar(&inner);
                let note = parts.first().cloned().unwrap_or_default();
                let display = parts.get(1).cloned().unwrap_or_else(|| note.clone());
                out.push_str(&format!("[{display}](obsidian://open?file={})", percent_encode_query(&note)));
                i = close + 2;
                continue;
            }
        }
        out.push_str(chars[i]);
        i += 1;
    }
    out
}

/// `NSInlinePresentationIntent`'s bits, as the markdown parser sets them.
pub mod intent {
    pub const EMPHASIZED: u64 = 1 << 0;
    pub const STRONGLY_EMPHASIZED: u64 = 1 << 1;
    pub const CODE: u64 = 1 << 2;
    pub const STRIKETHROUGH: u64 = 1 << 5;
    pub const SOFT_BREAK: u64 = 1 << 6;
    pub const LINE_BREAK: u64 = 1 << 7;
    pub const INLINE_HTML: u64 = 1 << 8;
    pub const BLOCK_HTML: u64 = 1 << 9;
}

/// How SwiftUI's `Text` draws a link run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkLook {
    /// HighlightedMarkdownText: a yellow background at 0.35 and the label
    /// color for the text (`.tint(.primary)`).
    Highlight,
    /// `Text(LocalizedStringKey(...))` (headings, table cells): the accent
    /// color, no background.
    Accent,
}

/// What one inline run looks like: the traits SwiftUI's `Text` gives each
/// presentation intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    /// `.code`: SwiftUI's `Text` sets it in the monospaced font.
    pub monospaced: bool,
    pub strikethrough: bool,
    /// A link run, with the look of the view it is in.
    pub link: Option<LinkLook>,
}

/// The run style for a presentation intent and link, in a view whose links
/// look like `look`.
pub fn run_style(intent_bits: u64, has_link: bool, look: LinkLook) -> RunStyle {
    RunStyle {
        bold: intent_bits & intent::STRONGLY_EMPHASIZED != 0,
        italic: intent_bits & intent::EMPHASIZED != 0,
        monospaced: intent_bits & intent::CODE != 0,
        strikethrough: intent_bits & intent::STRIKETHROUGH != 0,
        link: has_link.then_some(look),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wikilink_becomes_an_obsidian_link() {
        assert_eq!(process_wikilinks("see [[My Note]]"), "see [My Note](obsidian://open?file=My%20Note)");
    }

    #[test]
    fn a_wikilink_with_display_text_shows_it() {
        assert_eq!(process_wikilinks("[[a/b|the b]]"), "[the b](obsidian://open?file=a/b)");
    }

    #[test]
    fn the_display_text_splits_on_the_first_bar_only() {
        assert_eq!(process_wikilinks("[[a||b]]"), "[|b](obsidian://open?file=a)");
        assert_eq!(process_wikilinks("[[|x]]"), "[x](obsidian://open?file=x)");
        assert_eq!(process_wikilinks("[[a|]]"), "[a](obsidian://open?file=a)");
    }

    #[test]
    fn an_empty_wikilink_gives_an_empty_link_where_swift_traps() {
        assert_eq!(process_wikilinks("[[]]"), "[](obsidian://open?file=)");
    }

    #[test]
    fn a_bracket_joined_by_a_combining_mark_does_not_close_a_wikilink() {
        // "]" then "]" plus U+0301 is two Characters, the second not "]".
        assert_eq!(process_wikilinks("[[a]]\u{301} b"), "[[a]]\u{301} b");
        assert_eq!(
            process_wikilinks("[[a]]\u{301}b]] c"),
            "[a]]\u{301}b](obsidian://open?file=a%5D%5D%CC%81b) c"
        );
    }

    #[test]
    fn an_unclosed_wikilink_stays_text() {
        assert_eq!(process_wikilinks("a [[b c"), "a [[b c");
    }

    #[test]
    fn text_after_a_wikilink_continues() {
        assert_eq!(
            process_wikilinks("[[é]] and [[x]]!"),
            "[é](obsidian://open?file=%C3%A9) and [x](obsidian://open?file=x)!"
        );
    }

    #[test]
    fn inline_processing_runs_wikilinks_then_math() {
        assert_eq!(process_inline_for_obsidian("[[n]] $x^2$"), "[n](obsidian://open?file=n) `x²`");
    }

    #[test]
    fn presentation_intents_map_to_traits() {
        let s = run_style(intent::EMPHASIZED | intent::STRONGLY_EMPHASIZED, false, LinkLook::Highlight);
        assert!(s.bold && s.italic && !s.monospaced && !s.strikethrough && s.link.is_none());
        let c = run_style(intent::CODE | intent::STRIKETHROUGH, true, LinkLook::Accent);
        assert!(c.monospaced && c.strikethrough);
        assert_eq!(c.link, Some(LinkLook::Accent));
    }
}
