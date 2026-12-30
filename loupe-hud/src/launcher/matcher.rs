//! The launcher's matching (Ben, 2026-11-08: "nothing but app names") and
//! its frecency. Ported from LoupeLauncher/AppMatcher.swift.
//!
//! A query is matched against application names only, case, diacritics and
//! width ignored, and ranked by how well it matches, then by how often and
//! how lately Ben opened the app, then by the shorter name.
//!
//! Tiers, best first: the whole name; a prefix of the name; a prefix of a
//! later word ("code" in "Visual Studio Code"); the initials ("vsc"); a
//! substring; the letters in order with gaps ("sfr" in "Safari"). A tier is
//! worth a hundred points and recency at most 99, so recency orders apps
//! within a tier and never lifts one over a better match.
//!
//! Swift's `Character` is a grapheme cluster, so a folded name here is a list
//! of grapheme clusters (`unicode-segmentation`), and the character tests
//! (`isLetter`, `isNumber`, `isLowercase`, `isUppercase`) read the cluster's
//! first scalar, as Swift's do for every cluster a name holds in practice.
//! Swift's `isLowercase` and `isUppercase` also look at multi-scalar
//! clusters through `lowercased()` and `uppercased()`; a cluster whose first
//! scalar is a letter and that matters for a word start is a single scalar
//! in every app name, so that is not followed.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::HashMap;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// One application as matched: its name folded once, when the index is
/// built, so a keystroke only compares.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Candidate {
    pub name: String,
    pub path: String,
    pub folded: Vec<String>,
    /// Indices in `folded` where a word starts.
    pub word_starts: Vec<usize>,
    pub initials: Vec<String>,
}

fn first(ch: &str) -> char {
    ch.chars().next().unwrap_or('\0')
}

/// `Character.isLetter`, which is `_firstScalar.properties.isAlphabetic`:
/// the Alphabetic property, as `char::is_alphabetic` reads it.
fn is_letter(ch: &str) -> bool {
    first(ch).is_alphabetic()
}

/// `Character.isNumber`, which is `_firstScalar.properties.numericType !=
/// nil`: any Numeric_Type, so also the CJK ideographs with a numeric value
/// (一, 二, 万), which are Lo and which `char::is_numeric` (Nd, Nl and No)
/// leaves out.
fn is_number(ch: &str) -> bool {
    use icu_properties::props::NumericType;
    use icu_properties::CodePointMapData;
    CodePointMapData::<NumericType>::new().get(first(ch)) != NumericType::None
}

fn is_lowercase(ch: &str) -> bool {
    first(ch).is_lowercase()
}

fn is_uppercase(ch: &str) -> bool {
    first(ch).is_uppercase()
}

impl Candidate {
    pub fn new(name: &str, path: &str) -> Self {
        let mut folded: Vec<String> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        let mut previous: Option<&str> = None;
        for ch in name.graphemes(true) {
            let lower = fold(ch);
            let starts_word = match previous {
                Some(p) => {
                    let boundary = !(is_letter(p) || is_number(p));
                    let camel = is_lowercase(p) && is_uppercase(ch);
                    let digit_after_letter = is_letter(p) && is_number(ch);
                    (is_letter(ch) || is_number(ch)) && (boundary || camel || digit_after_letter)
                }
                None => is_letter(ch) || is_number(ch),
            };
            if starts_word && !lower.is_empty() {
                starts.push(folded.len());
            }
            folded.extend(lower);
            previous = Some(ch);
        }
        let initials = starts.iter().map(|&i| folded[i].clone()).collect();
        Self { name: name.to_string(), path: path.to_string(), folded, word_starts: starts, initials }
    }
}

/// `s.folding(options: [.caseInsensitive, .diacriticInsensitive,
/// .widthInsensitive], locale: nil).lowercased()`, as grapheme clusters.
///
/// Width: the Halfwidth and Fullwidth Forms block (U+FF00 to U+FFEF) and the
/// ideographic space take their compatibility forms, which for those
/// characters are exactly the width mappings. Diacritics: Foundation drops
/// the marks of Latin, Greek and Cyrillic letters only ([`takes_accents`]);
/// "ガ" is not "カ", and Arabic, Hebrew, Thai and Devanagari keep theirs.
/// Case: Foundation's case-insensitive folding is full Unicode case folding
/// with no context, so "ß" is "ss" and both "Σ" and the final "ς" are "σ"
/// wherever they stand; ICU4X's `fold_string` is that folding. (A plain
/// `to_lowercase` would keep "ß", and would give "ς" for a final "Σ" of the
/// whole query but "σ" for the same letter folded alone in
/// [`Candidate::new`], so a name typed exactly would not match.) It comes
/// after the marks, or a Greek iota subscript would stay as a letter. Then
/// Swift's `lowercased()`, which puts back the few letters whose folded form
/// is upper case (Cherokee); after the fold no "Σ" is left, so its
/// final-sigma rule never applies. Compared with Foundation's own answer for
/// every letter on a Mac (`foundation_tests`).
pub fn fold(s: &str) -> Vec<String> {
    let widened = s.chars().flat_map(|c| {
        if ('\u{FF00}'..='\u{FFEF}').contains(&c) || c == '\u{3000}' {
            std::iter::once(c).nfkc().collect::<Vec<_>>()
        } else {
            vec![c]
        }
    });
    let mut accents = false;
    let bare: String = widened
        .nfd()
        .filter(|&c| {
            if !is_combining_mark(c) {
                accents = takes_accents(c);
            }
            !(accents && is_nonspacing_mark(c))
        })
        .collect();
    let folded = icu_casemap::CaseMapper::new().fold_string(&bare);
    let lower: String = folded.nfc().collect::<String>().to_lowercase();
    lower.graphemes(true).map(str::to_string).collect()
}

/// The marks Foundation drops: the nonspacing ones, and the few others that
/// Unicode has extend a letter as those do (Grapheme_Extend).
fn is_nonspacing_mark(c: char) -> bool {
    use icu_properties::props::GraphemeExtend;
    use icu_properties::CodePointSetData;
    !c.is_ascii() && CodePointSetData::new::<GraphemeExtend>().contains(c)
}

/// Whether a decomposed letter loses its marks: the scripts before Armenian.
fn takes_accents(base: char) -> bool {
    base < '\u{0510}'
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    Subsequence = 3,
    Substring = 6,
    Initials = 7,
    WordPrefix = 8,
    Prefix = 9,
    Exact = 10,
}

/// How `query` (already folded, not empty) matches `c`, or None.
pub fn tier(query: &[String], c: &Candidate) -> Option<Tier> {
    let name = &c.folded;
    if query.is_empty() || query.len() > name.len() {
        return None;
    }
    if query == name.as_slice() {
        return Some(Tier::Exact);
    }
    if name.starts_with(query) {
        return Some(Tier::Prefix);
    }
    for &start in c.word_starts.iter().skip(1) {
        if name[start..].starts_with(query) {
            return Some(Tier::WordPrefix);
        }
    }
    if query.len() >= 2 && c.initials.starts_with(query) {
        return Some(Tier::Initials);
    }
    if contains(name, query) {
        return Some(Tier::Substring);
    }
    let mut i = 0;
    for ch in name {
        if *ch == query[i] {
            i += 1;
            if i == query.len() {
                return Some(Tier::Subsequence);
            }
        }
    }
    None
}

fn contains(hay: &[String], needle: &[String]) -> bool {
    needle.len() <= hay.len() && hay.windows(needle.len()).any(|w| w == needle)
}

/// `CharacterSet.whitespaces`: the space separators (Zs), the zero width
/// space and tab, not the line breaks (asked of Foundation, 2026-12-30).
fn is_swift_whitespace(c: char) -> bool {
    matches!(c, '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}')
}

/// The launcher shows at most this many rows (the Swift default `limit`).
pub const DEFAULT_LIMIT: usize = 8;

/// The best `limit` candidates for `query`, best first; none for a blank
/// query. `bonus` is the recency of a candidate, clamped to 0 to 99.
pub fn rank(query: &str, candidates: &[Candidate], limit: usize, bonus: impl Fn(&Candidate) -> i64) -> Vec<Candidate> {
    let q = fold(query.trim_matches(is_swift_whitespace));
    if q.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i64, &Candidate)> = Vec::with_capacity(32);
    for c in candidates {
        let Some(t) = tier(&q, c) else { continue };
        scored.push((t as i64 * 100 + bonus(c).clamp(0, 99), c));
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.folded.len().cmp(&b.1.folded.len()))
            .then_with(|| localized_standard_cmp(&a.1.name, &b.1.name))
    });
    scored.into_iter().take(limit).map(|(_, c)| c.clone()).collect()
}

/// `localizedStandardCompare`, Finder's order: Foundation compares with
/// `[.caseInsensitive, .numeric, .widthInsensitive, .forcedOrdering]` in the
/// current locale, through ICU. Here: ICU4X's root collator at secondary
/// strength with numeric ordering, and, as `.forcedOrdering` asks, a strict
/// order (tertiary, then the bytes) for names that compare equal. Swift's
/// `rank` only reaches this for names of equal score and folded length. The
/// root collation stands in for Ben's locale (en_US, which adds nothing to
/// it). Kept here rather than shared with the vault's collator because the
/// Launcher is its own binary, `loupe-launcher`, and keeps no other module's
/// state.
fn localized_standard_cmp(a: &str, b: &str) -> Ordering {
    use icu_collator::options::{CollatorOptions, Strength};
    use icu_collator::preferences::CollationNumericOrdering;
    use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
    use std::sync::OnceLock;
    fn make(strength: Strength) -> CollatorBorrowed<'static> {
        let mut prefs = CollatorPreferences::default();
        prefs.numeric_ordering = Some(CollationNumericOrdering::True);
        let mut options = CollatorOptions::default();
        options.strength = Some(strength);
        Collator::try_new(prefs, options).expect("the compiled root collation data is present")
    }
    static SECONDARY: OnceLock<CollatorBorrowed<'static>> = OnceLock::new();
    static TERTIARY: OnceLock<CollatorBorrowed<'static>> = OnceLock::new();
    SECONDARY
        .get_or_init(|| make(Strength::Secondary))
        .compare(a, b)
        .then_with(|| TERTIARY.get_or_init(|| make(Strength::Tertiary)).compare(a, b))
        // "7", "07" and "007" collate alike: the shorter first.
        .then_with(|| a.chars().count().cmp(&b.chars().count()))
        .then_with(|| a.cmp(b))
}

/// Seconds from 1970 to Foundation's reference date, 2001-01-01: a `Date`
/// is stored by `JSONEncoder` as seconds since the latter.
const REFERENCE_DATE_SINCE_1970: f64 = 978_307_200.0;

/// The store the frecency is kept in: UserDefaults' `data(forKey:)` and
/// `set(_:forKey:)`. The real one (NSUserDefaults.standardUserDefaults
/// through objc2) is `platform::defaults::UserDefaults` (macOS).
pub trait Defaults {
    fn data(&self, key: &str) -> Option<Vec<u8>>;
    fn set_data(&mut self, key: &str, data: Vec<u8>);
}

impl<T: Defaults + ?Sized> Defaults for Box<T> {
    fn data(&self, key: &str) -> Option<Vec<u8>> {
        (**self).data(key)
    }
    fn set_data(&mut self, key: &str, data: Vec<u8>) {
        (**self).set_data(key, data)
    }
}

/// One app's uses: how many, and the last, in seconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Use {
    pub count: i64,
    pub last: f64,
}

/// `Use` as `JSONEncoder` writes it: `last` in seconds since 2001.
#[derive(Serialize, Deserialize)]
struct StoredUse {
    count: i64,
    last: f64,
}

/// How often and how lately each app was opened from the launcher, kept in
/// UserDefaults by bundle path, as a 0 to 99 bonus for the ranking.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frecency {
    uses: HashMap<String, Use>,
}

impl Frecency {
    pub const DEFAULTS_KEY: &'static str = "LauncherUses";

    pub fn new(uses: HashMap<String, Use>) -> Self {
        Self { uses }
    }

    pub fn uses(&self) -> &HashMap<String, Use> {
        &self.uses
    }

    /// Reads `LauncherUses`, JSON `{path: {count, last}}`; anything missing
    /// or unreadable is no uses (Swift's `try?`).
    pub fn from_defaults(defaults: &dyn Defaults) -> Self {
        let uses = defaults
            .data(Self::DEFAULTS_KEY)
            .and_then(|d| serde_json::from_slice::<HashMap<String, StoredUse>>(&d).ok())
            .map(|m| {
                m.into_iter()
                    .map(|(k, u)| (k, Use { count: u.count, last: u.last + REFERENCE_DATE_SINCE_1970 }))
                    .collect()
            })
            .unwrap_or_default();
        Self { uses }
    }

    pub fn save_to(&self, defaults: &mut dyn Defaults) {
        let stored: HashMap<&str, StoredUse> = self
            .uses
            .iter()
            .map(|(k, u)| (k.as_str(), StoredUse { count: u.count, last: u.last - REFERENCE_DATE_SINCE_1970 }))
            .collect();
        if let Ok(data) = serde_json::to_vec(&stored) {
            defaults.set_data(Self::DEFAULTS_KEY, data);
        }
    }

    pub fn record(&mut self, path: &str, now: f64) {
        let u = self.uses.entry(path.to_string()).or_insert(Use { count: 0, last: now });
        u.count += 1;
        u.last = now;
    }

    /// log2(1 + count) × 15, so one use is 15 and 63 are 90, weighted by
    /// age: all of it within a day, 0.8 within a week, 0.5 within a month,
    /// else 0.25; at most 99. Rounded half away from zero, as Swift's
    /// `rounded()`.
    pub fn bonus(&self, path: &str, now: f64) -> i64 {
        let Some(u) = self.uses.get(path) else { return 0 };
        let age = now - u.last;
        let weight = if age < 86_400.0 {
            1.0
        } else if age < 7.0 * 86_400.0 {
            0.8
        } else if age < 30.0 * 86_400.0 {
            0.5
        } else {
            0.25
        };
        99.min(((1.0 + u.count as f64).log2() * 15.0 * weight).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str) -> Candidate {
        Candidate::new(name, &format!("/Applications/{name}.app"))
    }

    fn names(q: &str, list: &[Candidate], bonus: impl Fn(&Candidate) -> i64) -> Vec<String> {
        rank(q, list, DEFAULT_LIMIT, bonus).into_iter().map(|c| c.name).collect()
    }

    fn none(_: &Candidate) -> i64 {
        0
    }

    #[test]
    fn each_tier_is_found_against_visual_studio_code() {
        let vsc = c("Visual Studio Code");
        assert_eq!(tier(&fold("visual studio code"), &vsc), Some(Tier::Exact));
        assert_eq!(tier(&fold("vis"), &vsc), Some(Tier::Prefix));
        assert_eq!(tier(&fold("code"), &vsc), Some(Tier::WordPrefix));
        assert_eq!(tier(&fold("vsc"), &vsc), Some(Tier::Initials));
        assert_eq!(tier(&fold("udio"), &vsc), Some(Tier::Substring));
        assert_eq!(tier(&fold("vstc"), &vsc), Some(Tier::Subsequence));
        assert_eq!(tier(&fold("xyz"), &vsc), None);
    }

    #[test]
    fn case_and_accents_are_folded() {
        assert_eq!(tier(&fold("SAFARI"), &c("Safari")), Some(Tier::Exact));
        assert_eq!(tier(&fold("cafe"), &c("Café")), Some(Tier::Exact));
    }

    #[test]
    fn camel_case_and_digits_start_words() {
        assert_eq!(tier(&fold("hud"), &c("ClaudeHUD")), Some(Tier::WordPrefix));
        assert_eq!(tier(&fold("2"), &c("Civilization2")), Some(Tier::WordPrefix));
    }

    #[test]
    fn a_blank_query_matches_nothing() {
        assert!(names("", &[c("Safari")], none).is_empty());
        assert!(names("   ", &[c("Safari")], none).is_empty());
        assert!(names("\u{200B}\u{A0}\t", &[c("Safari")], none).is_empty());
        assert_eq!(names(" saf\u{200B}", &[c("Safari")], none), ["Safari"]);
    }

    #[test]
    fn better_tiers_rank_first() {
        let list = [c("Messages"), c("Mail"), c("Maps"), c("Photo Booth"), c("Music")];
        assert_eq!(names("ma", &list, none), ["Mail", "Maps", "Messages"]);
        assert_eq!(names("mail", &list, none).first().map(String::as_str), Some("Mail"));
    }

    #[test]
    fn a_shorter_name_breaks_a_tie() {
        assert_eq!(names("term", &[c("Terminal Pro"), c("Terminal")], none), ["Terminal", "Terminal Pro"]);
    }

    #[test]
    fn use_raises_an_app_within_its_tier() {
        let list = [c("Mail"), c("Maps")];
        assert_eq!(names("ma", &list, none), ["Mail", "Maps"]);
        assert_eq!(names("ma", &list, |c| if c.name == "Maps" { 40 } else { 0 }), ["Maps", "Mail"]);
    }

    #[test]
    fn use_never_lifts_a_worse_tier() {
        let list = [c("Safari"), c("Messages")];
        assert_eq!(names("sa", &list, |c| if c.name == "Messages" { 99 } else { 0 }), ["Safari", "Messages"]);
    }

    #[test]
    fn the_limit_holds() {
        let list: Vec<Candidate> = (1..=20).map(|n| c(&format!("App {n}"))).collect();
        assert_eq!(rank("app", &list, 8, none).len(), 8);
    }

    #[test]
    fn frecency_counts_and_ages() {
        let now = 1_000_000_000.0;
        let mut f = Frecency::default();
        assert_eq!(f.bonus("/A.app", now), 0);
        f.record("/A.app", now);
        let once = f.bonus("/A.app", now);
        f.record("/A.app", now);
        assert!(f.bonus("/A.app", now) > once);
        assert!(f.bonus("/A.app", now + 40.0 * 86_400.0) < f.bonus("/A.app", now));
        for _ in 0..5000 {
            f.record("/A.app", now);
        }
        assert!(f.bonus("/A.app", now) <= 99);
    }

    /// An in-memory UserDefaults suite, as the Swift test's
    /// `UserDefaults(suiteName: "AppMatcherTests")`.
    #[derive(Default)]
    struct Suite(HashMap<String, Vec<u8>>);
    impl Defaults for Suite {
        fn data(&self, key: &str) -> Option<Vec<u8>> {
            self.0.get(key).cloned()
        }
        fn set_data(&mut self, key: &str, data: Vec<u8>) {
            self.0.insert(key.to_string(), data);
        }
    }

    #[test]
    fn frecency_persists_through_the_defaults() {
        let mut d = Suite::default();
        let mut f = Frecency::default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        f.record("/A.app", now);
        f.save_to(&mut d);
        assert_eq!(Frecency::from_defaults(&d).bonus("/A.app", now), f.bonus("/A.app", now));
    }

    #[test]
    fn the_stored_dates_count_from_2001_as_json_encoder_writes_them() {
        let mut d = Suite::default();
        let mut f = Frecency::default();
        f.record("/A.app", REFERENCE_DATE_SINCE_1970 + 10.0);
        f.save_to(&mut d);
        let v: serde_json::Value = serde_json::from_slice(&d.0["LauncherUses"]).unwrap();
        assert_eq!(v, serde_json::json!({"/A.app": {"count": 1, "last": 10.0}}));
        // What the Swift helper wrote reads back, and junk reads as no uses.
        d.set_data("LauncherUses", br#"{"/B.app":{"count":3,"last":20}}"#.to_vec());
        let read = Frecency::from_defaults(&d);
        assert_eq!(read.uses()["/B.app"], Use { count: 3, last: REFERENCE_DATE_SINCE_1970 + 20.0 });
        d.set_data("LauncherUses", b"not json".to_vec());
        assert!(Frecency::from_defaults(&d).uses().is_empty());
    }

    #[test]
    fn the_bonus_follows_the_age_weights() {
        let now = 1_000_000_000.0;
        let mut f = Frecency::default();
        f.record("/A.app", now); // one use: log2(2) × 15 = 15
        assert_eq!(f.bonus("/A.app", now + 86_399.0), 15);
        assert_eq!(f.bonus("/A.app", now + 86_400.0), 12);
        assert_eq!(f.bonus("/A.app", now + 7.0 * 86_400.0), 8); // 7.5 rounds up
        assert_eq!(f.bonus("/A.app", now + 30.0 * 86_400.0), 4); // 3.75
    }

    #[test]
    fn a_greek_name_typed_exactly_matches_whatever_its_final_sigma() {
        let odos = c("ΟΔΟΣ");
        assert_eq!(odos.folded, ["ο", "δ", "ο", "σ"]);
        assert_eq!(tier(&fold("ΟΔΟΣ"), &odos), Some(Tier::Exact));
        assert_eq!(tier(&fold("οδος"), &odos), Some(Tier::Exact));
        assert_eq!(tier(&fold("οδοσ"), &odos), Some(Tier::Exact));
        assert_eq!(tier(&fold("Οδός"), &c("Οδός")), Some(Tier::Exact));
    }

    #[test]
    fn sharp_s_folds_to_ss_as_foundation_folds_it() {
        let strasse = c("Straße");
        assert_eq!(tier(&fold("strasse"), &strasse), Some(Tier::Exact));
        assert_eq!(tier(&fold("STRASSE"), &strasse), Some(Tier::Exact));
        assert_eq!(tier(&fold("straße"), &c("Strasse")), Some(Tier::Exact));
        assert_eq!(fold("ẞ"), ["s", "s"]);
    }

    #[test]
    fn a_numeral_ideograph_after_a_letter_starts_a_word() {
        let wechat2 = c("微信二");
        assert_eq!(wechat2.word_starts, [0, 2]);
        assert_eq!(tier(&fold("二"), &wechat2), Some(Tier::WordPrefix));
        assert!(is_number("一") && is_number("万") && is_number("7") && is_number("⅚"));
        assert!(!is_number("微") && !is_number("a"));
    }

    #[test]
    fn only_latin_greek_and_cyrillic_letters_lose_their_marks() {
        assert_eq!(fold("Öй"), ["o", "и"]);
        assert_eq!(fold("ᾳ"), ["α"]);
        // Foundation keeps the voicing of kana and the points of Hebrew.
        assert_eq!(fold("ガ"), ["ガ"]);
        assert_eq!(tier(&fold("か"), &c("がくしゅう")), None);
        assert_eq!(fold("ئ"), ["ئ"]);
        assert_eq!(fold("ｶﾞ"), ["ガ"]);
    }

    #[test]
    fn cherokee_stays_lower_case_after_the_fold() {
        // Case folding maps Cherokee small letters to capitals; Swift's
        // `lowercased()` after the folding brings them back.
        assert_eq!(fold("Ꭰ"), fold("ꭰ"));
        assert_eq!(fold("ꭰ"), ["ꭰ"]);
    }

    #[test]
    fn fullwidth_letters_fold_to_their_ascii_forms() {
        assert_eq!(fold("ＳＡＦＡＲＩ"), fold("safari"));
    }
}

/// The matcher against Foundation itself (macOS only): the folding and the
/// order Swift's launcher asks it for.
#[cfg(all(test, target_os = "macos"))]
mod foundation_tests {
    use super::*;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;

    /// `s.folding(options: [.caseInsensitive, .diacriticInsensitive,
    /// .widthInsensitive], locale: nil).lowercased()`.
    fn foundation_fold(s: &str) -> Vec<String> {
        let options: usize = 1 | 128 | 256;
        let s = NSString::from_str(s);
        let none: Option<&AnyObject> = None;
        let folded: Retained<NSString> = unsafe { msg_send![&s, stringByFoldingWithOptions: options, locale: none] };
        folded.to_string().to_lowercase().graphemes(true).map(|g| g.nfc().collect()).collect()
    }

    #[test]
    fn every_letter_folds_as_foundation_folds_it() {
        let mut wrong = Vec::new();
        for c in ('\u{20}'..='\u{1FFFF}').filter(|c| c.is_alphanumeric()) {
            // Not followed, as no app is named with them: the manuscript
            // variants of Cyrillic, which Foundation does not fold, and an
            // Indic vowel sign of two parts written after a Latin letter.
            let two_parts = is_combining_mark(c) && std::iter::once(c).nfd().count() > 1;
            if ('\u{1C80}'..='\u{1C88}').contains(&c) || two_parts {
                continue;
            }
            for s in [c.to_string(), format!("a{c}")] {
                let (ours, theirs) = (fold(&s), foundation_fold(&s));
                if ours != theirs {
                    wrong.push(format!("U+{:04X} {s:?}: {ours:?}, Foundation {theirs:?}", c as u32));
                }
            }
        }
        for w in &wrong { println!("{w}"); }
        assert!(wrong.is_empty(), "{} differ", wrong.len());
    }

    #[test]
    fn names_stand_in_finders_order() {
        let mut names = vec![
            "Mail", "mail", "Maps", "MAPS", "App 2", "App 10", "app 2", "App2", "App-2", "App_2", "Café", "Cafe", "cafe", "Cafè",
            "Öffnen", "Offnen", "zebra", "Ångström", "Angstrom", "1Password", "1password", "7", "07", "007", "Ｍａｉｌ", "微信", "企业微信",
            "Яндекс", "ウェブ", "うぇぶ", "ｳｪﾌﾞ", "العربية", "עברית", "R", "r", "Σ", "σ", "ß", "ss", "SS", "æ", "ae", "A+", "A-", "A.", "A B", "AB", "a b",
        ];
        if let Ok(dir) = std::fs::read_dir("/System/Applications") {
            for e in dir.flatten() {
                names.push(Box::leak(e.file_name().to_string_lossy().into_owned().into_boxed_str()));
            }
        }
        let mut wrong = Vec::new();
        for a in &names {
            for b in &names {
                let theirs: isize = unsafe { msg_send![&NSString::from_str(a), localizedStandardCompare: &*NSString::from_str(b)] };
                let ours = localized_standard_cmp(a, b) as isize;
                if ours != theirs {
                    wrong.push(format!("{a:?} {b:?}: {ours}, Foundation {theirs}"));
                }
            }
        }
        for w in &wrong { println!("{w}"); }
        assert!(wrong.is_empty(), "{} differ", wrong.len());
    }
}
