//! Charts drawn from text: a chart is an unbroken run of codepoints, one per
//! data point, each carrying the point's value. Loupe Charts, the built-in font
//! for those codepoints, holds a program that scales the run to its own least
//! and greatest value and draws one bar per terminal cell. The encoding is
//! shared with `deps/harfbuzz/tests/font-program/make-loupe-charts.py`.

/// The codepoint of the value 0. The range sits in Supplementary Private Use
/// Area A, clear of the Material Design icons of Nerd Fonts (which end at
/// U+F1AF0) and of the emoji font's private codepoints (from U+FE4E5).
pub const FIRST: u32 = 0xF4000;

/// The greatest value a point can carry; its codepoint is U+FBFFF.
pub const MAX_VALUE: u32 = 0x7FFF;

/// Encode the values as a chart, one codepoint per value. A value outside
/// `0..=MAX_VALUE` is clamped to the nearer end.
pub fn encode(values: &[i64]) -> String {
    values
        .iter()
        .map(|&v| {
            let v = v.clamp(0, i64::from(MAX_VALUE)) as u32;
            char::from_u32(FIRST + v).expect("the range holds no surrogates")
        })
        .collect()
}

/// The value a codepoint carries, or None if it is not a chart point.
pub fn decode(c: char) -> Option<u32> {
    let v = (c as u32).checked_sub(FIRST)?;
    (v <= MAX_VALUE).then_some(v)
}

#[cfg(test)]
mod test {
    use super::*;

    fn round_trip(values: &[i64]) -> Vec<u32> {
        encode(values).chars().map(|c| decode(c).unwrap()).collect()
    }

    #[test]
    fn values_round_trip() {
        assert_eq!(encode(&[3, 5]), "\u{f4003}\u{f4005}");
        let all: Vec<i64> = (0..=i64::from(MAX_VALUE)).collect();
        let back: Vec<i64> = round_trip(&all).into_iter().map(i64::from).collect();
        assert_eq!(back, all);
    }

    #[test]
    fn values_outside_the_range_are_clamped() {
        assert_eq!(
            round_trip(&[-1, i64::MIN, 32767, 32768, i64::MAX]),
            [0, 0, 32767, 32767, 32767]
        );
    }

    #[test]
    fn no_values_no_text() {
        assert_eq!(encode(&[]), "");
    }

    #[test]
    fn other_codepoints_carry_no_value() {
        for c in ['5', '\u{f3fff}', '\u{fc000}'] {
            assert_eq!(decode(c), None);
        }
    }
}
