//! LoupeKit and the process model (slice S1 of the parity checklist,
//! /data/loupe-hud-probe/parity.md): which Claude Code processes are running
//! and what each one is, the words the menu shows for them, closing an
//! orphan, the pi-gate runner and its `procs` poll, the parent watch and the
//! permission line.
//!
//! Ported from, in helpers/:
//! - LoupeHUD/Services/ClaudeProcessClassifier.swift: [`classifier`],
//!   [`snapshot`], [`menu_text`]
//! - LoupeHUD/Services/ClaudeProcessMonitor.swift: [`monitor`]
//! - LoupeHUD/Services/HostProcs.swift: [`gate`], [`host_procs`]
//! - LoupeKit/Sources/LoupeKit/ParentWatch.swift: [`parent_watch`]
//! - LoupeKit/Sources/LoupeKit/PermissionReport.swift: [`permission_report`]
//!
//! Decisions are plain functions over plain types; every effect (ps, lsof,
//! files, signals, the gate, the clock) goes through a small trait whose
//! real implementation uses std::process, std::fs and libc, so the same code
//! runs on Linux and macOS. Dates are seconds since 1970 as `f64`, and
//! durations seconds as `f64`, as Swift's `Date` and `TimeInterval` are.

pub mod classifier;
pub mod gate;
pub mod host_procs;
pub mod menu_text;
pub mod monitor;
pub mod parent_watch;
pub mod permission_report;
pub mod snapshot;

use serde_json::Value;
use std::cmp::Ordering;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// A JSON value read the way Foundation's `JSONSerialization` result answers
/// `as? Int`: an integer, or a float with an exact integer value, that fits
/// in 64 bits.
///
/// Not reproduced: NSNumber also bridges a JSON `true`/`false` to `Int` (1
/// or 0), and a number to `Bool`. Neither shape occurs in the files and
/// answers read here, and copying it would read `"pid": true` as pid 1.
pub(crate) fn json_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(f) = n.as_f64() {
                (f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64).then(|| f as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `as? Double`: any JSON number.
pub(crate) fn json_f64(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// An NSNumber (a CFBoolean is one) read as Swift's `as? Bool` reads it:
/// only a value of exactly 1 or 0 bridges, to true or false. `value` is
/// the number's `doubleValue`.
pub(crate) fn number_as_bool(value: f64) -> Option<bool> {
    if value == 1.0 {
        Some(true)
    } else if value == 0.0 {
        Some(false)
    } else {
        None
    }
}

/// `as? String`.
pub(crate) fn json_str(v: &Value) -> Option<&str> {
    v.as_str()
}

/// Swift's `String` `<` and `==`: canonically equivalent strings are equal,
/// and the order is that of the Unicode scalars of the NFC forms. A name
/// spelled with a combining accent (as a macOS file name can be) sorts
/// where its precomposed form does.
pub(crate) fn swift_string_cmp(a: &str, b: &str) -> Ordering {
    a.nfc().cmp(b.nfc())
}

/// The home folder, as `NSHomeDirectory()` and
/// `FileManager.homeDirectoryForCurrentUser` give it for a helper that is not
/// sandboxed: `$HOME`.
pub(crate) fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// The current time, seconds since 1970 (`Date()`).
pub(crate) fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `URL(fileURLWithPath: path).lastPathComponent`: trailing slashes are
/// ignored, and "/" is its own last component. An empty path is resolved
/// against the current directory, as Foundation resolves it (an app
/// launched from the Finder runs in "/", so it reads "/"); which is why
/// several Swift callers guard `cwd.isEmpty ? "" : ...` themselves.
pub(crate) fn last_path_component(path: &str) -> String {
    if path.is_empty() {
        return std::env::current_dir()
            .ok()
            .and_then(|d| d.to_str().filter(|d| !d.is_empty()).map(last_path_component))
            .unwrap_or_default();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_string()
}

/// Swift's `String.contains(_:)` for a string: it compares Characters, whole
/// grapheme clusters equal when canonically equivalent. So "\u{e9}" typed
/// precomposed matches "e" and U+0301 in the text, and a bare "e" does not
/// match inside "e" plus a combining accent. An empty needle matches.
pub(crate) fn swift_contains(hay: &str, needle: &str) -> bool {
    fn characters(s: &str) -> Vec<String> {
        s.graphemes(true).map(|g| g.nfc().collect()).collect()
    }
    let needle = characters(needle);
    needle.is_empty() || characters(hay).windows(needle.len()).any(|w| w == needle.as_slice())
}

/// Swift's `Character.isHexDigit`: 0-9, a-f and A-F, and also their
/// fullwidth compatibility forms (U+FF10 to U+FF19, U+FF21 to U+FF26,
/// U+FF41 to U+FF46). The fullwidth forms are a Swift oddity, kept.
pub(crate) fn is_hex_digit(c: char) -> bool {
    c.is_ascii_hexdigit()
        || ('\u{FF10}'..='\u{FF19}').contains(&c)
        || ('\u{FF21}'..='\u{FF26}').contains(&c)
        || ('\u{FF41}'..='\u{FF46}').contains(&c)
}

/// The bytes `JSONDecoder` parses, as UTF-8: swift-foundation's
/// `JSONDecoder.withUTF8Representation`. The encoding is found from a BOM,
/// or else from where the zero bytes fall among the first four (RFC 4627,
/// section 3, with its two-byte extension); a BOM is dropped. UTF-16 and
/// UTF-32 are converted with `String(bytes:encoding:)`, which drops an odd
/// byte or bytes left over at the end and fails on a lone surrogate or a
/// value that is not a Unicode scalar; a failure is `None`, a file that
/// does not decode.
///
/// Kept from Swift: `FE FF 00 00` is taken for a UTF-32 little-endian BOM,
/// and so the real one, `FF FE 00 00`, reads as a UTF-16 little-endian BOM
/// followed by a NUL, which no JSON text accepts.
///
/// This is `JSONDecoder`'s reading. `JSONSerialization` (the gate's
/// answers) is Darwin's closed Objective-C code and is not covered.
pub(crate) fn json_decoder_input(data: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    use std::borrow::Cow;
    enum Wide {
        U16 { big: bool },
        U32 { big: bool },
    }
    let b = |n: usize| data.get(n).copied();
    let (wide, bom) = match (b(0), b(1), b(2), b(3)) {
        (Some(0), Some(0), Some(0xFE), Some(0xFF)) => (Some(Wide::U32 { big: true }), 4),
        (Some(0xFE), Some(0xFF), Some(0), Some(0)) => (Some(Wide::U32 { big: false }), 4),
        (Some(0xFE), Some(0xFF), _, _) => (Some(Wide::U16 { big: true }), 2),
        (Some(0xFF), Some(0xFE), _, _) => (Some(Wide::U16 { big: false }), 2),
        (Some(0xEF), Some(0xBB), Some(0xBF), _) => (None, 3),
        (Some(0), Some(0), Some(0), Some(n)) if n != 0 => (Some(Wide::U32 { big: true }), 0),
        (Some(0), Some(a), Some(0), Some(c)) if a != 0 && c != 0 => (Some(Wide::U16 { big: true }), 0),
        (Some(n), Some(0), Some(0), Some(0)) if n != 0 => (Some(Wide::U32 { big: false }), 0),
        (Some(a), Some(0), Some(c), Some(0)) if a != 0 && c != 0 => (Some(Wide::U16 { big: false }), 0),
        (Some(0), Some(n), None, None) if n != 0 => (Some(Wide::U16 { big: true }), 0),
        (Some(n), Some(0), None, None) if n != 0 => (Some(Wide::U16 { big: false }), 0),
        _ => (None, 0),
    };
    let rest = &data[bom..];
    let text: String = match wide {
        None => return Some(Cow::Borrowed(rest)),
        Some(Wide::U16 { big }) => {
            let units = rest.chunks_exact(2).map(|p| {
                let p = [p[0], p[1]];
                if big { u16::from_be_bytes(p) } else { u16::from_le_bytes(p) }
            });
            char::decode_utf16(units).collect::<Result<String, _>>().ok()?
        }
        Some(Wide::U32 { big }) => rest
            .chunks_exact(4)
            .map(|p| {
                let p = [p[0], p[1], p[2], p[3]];
                char::from_u32(if big { u32::from_be_bytes(p) } else { u32::from_le_bytes(p) })
            })
            .collect::<Option<String>>()?,
    };
    Some(Cow::Owned(text.into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_a_bool_only_when_it_is_exactly_one_or_zero() {
        assert_eq!(number_as_bool(1.0), Some(true));
        assert_eq!(number_as_bool(0.0), Some(false));
        assert_eq!(number_as_bool(-0.0), Some(false));
        for v in [2.0, -1.0, 0.5, f64::NAN, f64::INFINITY] {
            assert_eq!(number_as_bool(v), None, "{v}");
        }
    }

    fn utf16(s: &str, big: bool) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() }).collect()
    }

    fn utf32(s: &str, big: bool) -> Vec<u8> {
        s.chars().flat_map(|c| if big { (c as u32).to_be_bytes() } else { (c as u32).to_le_bytes() }).collect()
    }

    #[test]
    fn json_decoder_input_reads_utf8_as_it_is_and_drops_its_bom() {
        let text = r#"{"a":"café"}"#;
        assert_eq!(json_decoder_input(text.as_bytes()).as_deref(), Some(text.as_bytes()));
        let with_bom = [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
        assert_eq!(json_decoder_input(&with_bom).as_deref(), Some(text.as_bytes()));
        assert_eq!(json_decoder_input(b"").as_deref(), Some(&b""[..]));
    }

    #[test]
    fn json_decoder_input_finds_utf16_and_utf32_with_or_without_a_bom() {
        let text = "{\"a\":\"Caf\u{e9} \u{1F600}\"}";
        for big in [true, false] {
            assert_eq!(json_decoder_input(&utf16(text, big)).as_deref(), Some(text.as_bytes()), "utf-16 {big}");
            assert_eq!(json_decoder_input(&utf32(text, big)).as_deref(), Some(text.as_bytes()), "utf-32 {big}");
            assert_eq!(json_decoder_input(&utf16(&format!("\u{feff}{text}"), big)).as_deref(), Some(text.as_bytes()));
        }
        assert_eq!(json_decoder_input(&utf32(&format!("\u{feff}{text}"), true)).as_deref(), Some(text.as_bytes()));
        // A fragment of one digit is two bytes of UTF-16.
        assert_eq!(json_decoder_input(&[0, b'7']).as_deref(), Some(&b"7"[..]));
        assert_eq!(json_decoder_input(&[b'7', 0]).as_deref(), Some(&b"7"[..]));
    }

    #[test]
    fn json_decoder_input_keeps_swifts_odd_cases() {
        let text = "{\"a\":1}";
        // An odd byte left over at the end is dropped.
        let odd = [utf16(text, true), vec![0x41]].concat();
        assert_eq!(json_decoder_input(&odd).as_deref(), Some(text.as_bytes()));
        // A lone surrogate, or a value past U+10FFFF, does not convert.
        assert_eq!(json_decoder_input(&[0, b'"', 0, b'a', 0xD8, 0x00, 0, b'"']), None);
        assert_eq!(json_decoder_input(&[0, 0, 0, b'"', 0, 0x11, 0, 0]), None);
        // FE FF 00 00 is taken for a UTF-32 little-endian BOM.
        let little = [&[0xFE, 0xFF, 0, 0][..], &utf32(text, false)].concat();
        assert_eq!(json_decoder_input(&little).as_deref(), Some(text.as_bytes()));
        // The real UTF-32 little-endian BOM reads as UTF-16 and leaves a NUL.
        let real = [&[0xFF, 0xFE, 0, 0][..], &utf32(text, false)].concat();
        assert!(json_decoder_input(&real).unwrap().starts_with(b"\0"));
    }

    #[test]
    fn an_integral_float_reads_as_an_int_and_a_fraction_does_not() {
        assert_eq!(json_int(&serde_json::json!(15674)), Some(15674));
        assert_eq!(json_int(&serde_json::json!(15674.0)), Some(15674));
        assert_eq!(json_int(&serde_json::json!(1.5)), None);
        assert_eq!(json_int(&serde_json::json!("12")), None);
    }

    #[test]
    fn strings_compare_as_swift_does_by_their_canonical_forms() {
        // "e" with a combining acute accent is "é" (U+00E9), which comes after "f".
        assert_eq!(swift_string_cmp("e\u{301}", "\u{e9}"), Ordering::Equal);
        assert_eq!(swift_string_cmp("e\u{301}", "f"), Ordering::Greater);
        assert_eq!(swift_string_cmp("alpha", "beta"), Ordering::Less);
    }

    #[test]
    fn the_last_path_component_ignores_a_trailing_slash() {
        assert_eq!(last_path_component("/Users/u/Projects/usopen-bot"), "usopen-bot");
        assert_eq!(last_path_component("/Users/u/Projects/x/"), "x");
        assert_eq!(last_path_component("/"), "/");
        assert_eq!(last_path_component("//"), "/");
    }

    #[test]
    fn an_empty_path_names_the_current_directory_as_foundation_resolves_it() {
        let cwd = std::env::current_dir().unwrap();
        let expected = cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
        assert!(!expected.is_empty());
        assert_eq!(last_path_component(""), expected);
    }

    #[test]
    fn contains_matches_whole_characters_up_to_canonical_equivalence() {
        assert!(swift_contains("cafe\u{301} notes", "caf\u{e9}"));
        assert!(swift_contains("caf\u{e9}", "e\u{301}"));
        assert!(!swift_contains("cafe\u{301}", "cafe"));
        assert!(!swift_contains("caf\u{e9}", "e"));
        assert!(swift_contains("anything", ""));
        assert!(!swift_contains("", "a"));
    }

    #[test]
    fn fullwidth_hex_digits_count_as_hex_digits_as_in_swift() {
        assert!(is_hex_digit('f') && is_hex_digit('F') && is_hex_digit('\u{FF21}'));
        assert!(!is_hex_digit('g'));
    }
}
