//! LaTeXConverter (MarkdownBlocks.swift): LaTeX to Unicode for inline math,
//! and the `$...$` scan that turns inline math into code spans.

use std::sync::OnceLock;

use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::sessions::{trim_spaces, trim_ws};

/// LaTeXConverter.symbols, entry for entry.
const SYMBOLS: &[(&str, &str)] = &[
    // Greek lowercase
    ("\\alpha", "α"), ("\\beta", "β"), ("\\gamma", "γ"), ("\\delta", "δ"),
    ("\\epsilon", "ε"), ("\\varepsilon", "ε"), ("\\zeta", "ζ"), ("\\eta", "η"),
    ("\\theta", "θ"), ("\\vartheta", "ϑ"), ("\\iota", "ι"), ("\\kappa", "κ"),
    ("\\lambda", "λ"), ("\\mu", "μ"), ("\\nu", "ν"), ("\\xi", "ξ"),
    ("\\pi", "π"), ("\\varpi", "ϖ"), ("\\rho", "ρ"), ("\\varrho", "ϱ"),
    ("\\sigma", "σ"), ("\\varsigma", "ς"), ("\\tau", "τ"), ("\\upsilon", "υ"),
    ("\\phi", "φ"), ("\\varphi", "φ"), ("\\chi", "χ"), ("\\psi", "ψ"), ("\\omega", "ω"),
    // Greek uppercase
    ("\\Gamma", "Γ"), ("\\Delta", "Δ"), ("\\Theta", "Θ"), ("\\Lambda", "Λ"),
    ("\\Xi", "Ξ"), ("\\Pi", "Π"), ("\\Sigma", "Σ"), ("\\Upsilon", "Υ"),
    ("\\Phi", "Φ"), ("\\Psi", "Ψ"), ("\\Omega", "Ω"),
    // Operators
    ("\\int", "∫"), ("\\iint", "∬"), ("\\iiint", "∭"), ("\\oint", "∮"),
    ("\\sum", "∑"), ("\\prod", "∏"), ("\\coprod", "∐"),
    ("\\partial", "∂"), ("\\nabla", "∇"), ("\\infty", "∞"),
    ("\\pm", "±"), ("\\mp", "∓"), ("\\times", "×"), ("\\div", "÷"), ("\\cdot", "·"),
    ("\\ast", "∗"), ("\\star", "⋆"), ("\\circ", "∘"), ("\\bullet", "•"),
    // Relations
    ("\\leq", "≤"), ("\\le", "≤"), ("\\geq", "≥"), ("\\ge", "≥"),
    ("\\neq", "≠"), ("\\ne", "≠"), ("\\approx", "≈"), ("\\equiv", "≡"),
    ("\\sim", "∼"), ("\\simeq", "≃"), ("\\cong", "≅"), ("\\propto", "∝"),
    ("\\ll", "≪"), ("\\gg", "≫"), ("\\prec", "≺"), ("\\succ", "≻"),
    // Set theory
    ("\\in", "∈"), ("\\notin", "∉"), ("\\ni", "∋"), ("\\subset", "⊂"),
    ("\\supset", "⊃"), ("\\subseteq", "⊆"), ("\\supseteq", "⊇"),
    ("\\cup", "∪"), ("\\cap", "∩"), ("\\emptyset", "∅"), ("\\varnothing", "∅"),
    // Logic
    ("\\forall", "∀"), ("\\exists", "∃"), ("\\nexists", "∄"),
    ("\\land", "∧"), ("\\lor", "∨"), ("\\lnot", "¬"), ("\\neg", "¬"),
    ("\\implies", "⟹"), ("\\iff", "⟺"), ("\\to", "→"), ("\\gets", "←"),
    ("\\Rightarrow", "⇒"), ("\\Leftarrow", "⇐"), ("\\Leftrightarrow", "⇔"),
    ("\\rightarrow", "→"), ("\\leftarrow", "←"), ("\\leftrightarrow", "↔"),
    ("\\mapsto", "↦"), ("\\longmapsto", "⟼"),
    // Misc
    ("\\ldots", "…"), ("\\cdots", "⋯"), ("\\vdots", "⋮"), ("\\ddots", "⋱"),
    ("\\aleph", "ℵ"), ("\\hbar", "ℏ"), ("\\ell", "ℓ"), ("\\wp", "℘"),
    ("\\Re", "ℜ"), ("\\Im", "ℑ"), ("\\angle", "∠"), ("\\triangle", "△"),
    ("\\perp", "⊥"), ("\\parallel", "∥"), ("\\mid", "∣"),
    ("\\langle", "⟨"), ("\\rangle", "⟩"),
    ("\\lceil", "⌈"), ("\\rceil", "⌉"), ("\\lfloor", "⌊"), ("\\rfloor", "⌋"),
    ("\\quad", " "), ("\\qquad", "  "), ("\\,", " "), ("\\;", " "), ("\\:", " "),
    ("\\left", ""), ("\\right", ""), ("\\big", ""), ("\\Big", ""), ("\\bigg", ""), ("\\Bigg", ""),
    ("\\mathrm", ""), ("\\mathbf", ""), ("\\mathit", ""), ("\\mathcal", ""), ("\\text", ""),
];

/// LaTeXConverter.superscripts.
const SUPERSCRIPTS: &[(&str, &str)] = &[
    ("0", "⁰"), ("1", "¹"), ("2", "²"), ("3", "³"), ("4", "⁴"),
    ("5", "⁵"), ("6", "⁶"), ("7", "⁷"), ("8", "⁸"), ("9", "⁹"),
    ("+", "⁺"), ("-", "⁻"), ("=", "⁼"), ("(", "⁽"), (")", "⁾"),
    ("n", "ⁿ"), ("i", "ⁱ"), ("a", "ᵃ"), ("b", "ᵇ"), ("c", "ᶜ"),
    ("d", "ᵈ"), ("e", "ᵉ"), ("k", "ᵏ"), ("m", "ᵐ"), ("p", "ᵖ"),
    ("t", "ᵗ"), ("x", "ˣ"),
];

/// LaTeXConverter.subscripts.
const SUBSCRIPTS: &[(&str, &str)] = &[
    ("0", "₀"), ("1", "₁"), ("2", "₂"), ("3", "₃"), ("4", "₄"),
    ("5", "₅"), ("6", "₆"), ("7", "₇"), ("8", "₈"), ("9", "₉"),
    ("+", "₊"), ("-", "₋"), ("=", "₌"), ("(", "₍"), (")", "₎"),
    ("a", "ₐ"), ("e", "ₑ"), ("i", "ᵢ"), ("j", "ⱼ"), ("k", "ₖ"),
    ("n", "ₙ"), ("o", "ₒ"), ("p", "ₚ"), ("r", "ᵣ"), ("s", "ₛ"),
    ("t", "ₜ"), ("u", "ᵤ"), ("x", "ₓ"),
];

/// alreadySuper and alreadySub: characters already in super or subscript
/// form count as mapped.
const ALREADY_SUPER: &str = "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁿⁱᵃᵇᶜᵈᵉᵏᵐᵖᵗˣ";
const ALREADY_SUB: &str = "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑᵢⱼₖₙₒₚᵣₛₜᵤₓ";

/// The number of symbol entries, for the tests.
pub(crate) fn symbol_count() -> usize {
    SYMBOLS.len()
}

struct Patterns {
    sqrt_group: Regex,
    sqrt_word: Regex,
    frac: Regex,
    overline: Regex,
    bar: Regex,
    hat: Regex,
    tilde: Regex,
    spaces: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        sqrt_group: Regex::new(r"\\sqrt\{([^}]*)\}").unwrap(),
        sqrt_word: Regex::new(r"\\sqrt\b").unwrap(),
        frac: Regex::new(r"\\frac\{([^}]*)\}\{([^}]*)\}").unwrap(),
        overline: Regex::new(r"\\overline\{([^}]*)\}").unwrap(),
        bar: Regex::new(r"\\bar\{([^}]*)\}").unwrap(),
        hat: Regex::new(r"\\hat\{([^}]*)\}").unwrap(),
        tilde: Regex::new(r"\\tilde\{([^}]*)\}").unwrap(),
        spaces: Regex::new(r" {2,}").unwrap(),
    })
}

/// The symbol commands longest first. Swift sorts by character count and
/// leaves the order of equal lengths to the dictionary's hashing, which is
/// seeded at random in each process. On real text that order changes
/// nothing, but it can on contrived text, because removing one command can
/// make another: in "\Bi\leftgg", removing "\left" leaves "\Bigg",
/// which is removed only if "\Bigg" comes after "\left". So Swift itself
/// gives either answer from run to run, and no fixed order matches it; here
/// ties go in table order, so runs repeat.
fn sorted_symbols() -> &'static [(&'static str, &'static str)] {
    static S: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    S.get_or_init(|| {
        let mut v = SYMBOLS.to_vec();
        v.sort_by_key(|(k, _)| std::cmp::Reverse(k.graphemes(true).count()));
        v
    })
}

/// `LaTeXConverter.convert`.
pub fn convert(latex: &str) -> String {
    let p = patterns();
    let mut s = trim_ws(latex).to_string();
    s = p.sqrt_group.replace_all(&s, "√(${1})").into_owned();
    s = p.sqrt_word.replace_all(&s, "√").into_owned();
    s = p.frac.replace_all(&s, "(${1})/(${2})").into_owned();
    s = p.overline.replace_all(&s, "${1}\u{0305}").into_owned();
    s = p.bar.replace_all(&s, "${1}\u{0305}").into_owned();
    s = p.hat.replace_all(&s, "${1}\u{0302}").into_owned();
    s = p.tilde.replace_all(&s, "${1}\u{0303}").into_owned();
    for (cmd, sym) in sorted_symbols() {
        s = s.replace(cmd, sym);
    }
    s = process_super_sub(&s, "^", SUPERSCRIPTS, ALREADY_SUPER);
    s = process_super_sub(&s, "_", SUBSCRIPTS, ALREADY_SUB);
    s = s.replace('{', "").replace('}', "");
    s = p.spaces.replace_all(&s, " ").into_owned();
    trim_spaces(&s).to_string()
}

fn lookup<'a>(map: &'a [(&str, &str)], c: &str) -> Option<&'a str> {
    map.iter().find(|(k, _)| *k == c).map(|(_, v)| *v)
}

/// `extractBraceGroup`: the brace-balanced group opened at `start`, and the
/// index after its close; None when it never closes.
fn extract_brace_group(chars: &[&str], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&"{") {
        return None;
    }
    let mut depth = 1;
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == "{" {
            depth += 1;
        } else if chars[i] == "}" {
            depth -= 1;
            if depth == 0 {
                return Some((chars[start + 1..i].concat(), i + 1));
            }
        }
        i += 1;
    }
    None
}

/// `processSuperSub`. A marker at the end is kept; a balanced group is
/// processed again inside, then mapped whole when every character maps (an
/// empty group maps to nothing, so "x^{}" is "x") or else written
/// `marker(group)`; an unclosed "{" leaves the marker and the brace as
/// text. A single character maps, or keeps its marker.
fn process_super_sub(input: &str, marker: &str, map: &[(&str, &str)], already: &str) -> String {
    let chars: Vec<&str> = input.graphemes(true).collect();
    let already: Vec<&str> = already.graphemes(true).collect();
    let mut result = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == marker {
            let next = i + 1;
            if next >= chars.len() {
                result.push_str(chars[i]);
                i = next;
                continue;
            }
            if chars[next] == "{" {
                if let Some((content, after_close)) = extract_brace_group(&chars, next) {
                    let processed = process_super_sub(&content, marker, map, &already.concat());
                    let full = processed.graphemes(true).all(|c| lookup(map, c).is_some() || already.contains(&c));
                    if full {
                        for c in processed.graphemes(true) {
                            result.push_str(lookup(map, c).unwrap_or(c));
                        }
                    } else {
                        result.push_str(&format!("{marker}({processed})"));
                    }
                    i = after_close;
                    continue;
                }
            } else {
                let ch = chars[next];
                match lookup(map, ch) {
                    Some(mapped) => result.push_str(mapped),
                    None => {
                        result.push_str(marker);
                        result.push_str(ch);
                    }
                }
                i = next + 1;
                continue;
            }
        }
        result.push_str(chars[i]);
        i += 1;
    }
    result
}

/// `LaTeXConverter.processInlineMath`: each `$...$` becomes a code span of
/// its conversion; "$$" is copied as it is; an unclosed "$" stays. A
/// Swift oddity kept: two prices on a line ("$5 and $10") read as math.
pub fn process_inline_math(text: &str) -> String {
    let chars: Vec<&str> = text.graphemes(true).collect();
    let mut out = String::new();
    let mut idx = 0;
    while idx < chars.len() {
        if chars[idx] == "$" {
            let next = idx + 1;
            if next < chars.len() && chars[next] == "$" {
                out.push_str("$$");
                idx = next + 1;
                continue;
            }
            if let Some(off) = chars[next.min(chars.len())..].iter().position(|c| *c == "$") {
                let close = next + off;
                let math = chars[next..close].concat();
                out.push('`');
                out.push_str(&convert(&math));
                out.push('`');
                idx = close + 1;
                continue;
            }
        }
        out.push_str(chars[idx]);
        idx += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_symbol_table_is_copied_whole() {
        assert_eq!(symbol_count(), 142);
        assert_eq!(SUPERSCRIPTS.len(), 27);
        assert_eq!(SUBSCRIPTS.len(), 28);
    }

    #[test]
    fn greek_and_operators_become_unicode() {
        assert_eq!(convert(r"\alpha + \beta \leq \infty"), "α + β ≤ ∞");
        assert_eq!(convert(r"\int_0^1 f"), "∫₀¹ f");
    }

    #[test]
    fn longer_commands_win_over_their_prefixes() {
        assert_eq!(convert(r"\infty \in \int \neg \nexists"), "∞ ∈ ∫ ¬ ∄");
        assert_eq!(convert(r"\left( x \right)"), "( x )");
    }

    #[test]
    fn equal_length_commands_apply_in_table_order() {
        // "\left" (table order before "\Bigg") goes first and leaves
        // "\Bigg", which then goes too; Swift's order varies by run.
        assert_eq!(convert("\\Bi\\leftgg"), "");
        let pos = |k: &str| sorted_symbols().iter().position(|(c, _)| *c == k).unwrap();
        assert!(pos("\\left") < pos("\\Bigg"));
    }

    #[test]
    fn roots_fractions_and_accents_are_rewritten() {
        assert_eq!(convert(r"\sqrt{2}"), "√(2)");
        assert_eq!(convert(r"\sqrt x"), "√ x");
        assert_eq!(convert(r"\frac{a}{b}"), "(a)/(b)");
        assert_eq!(convert(r"\bar{x}"), "x\u{0305}");
        assert_eq!(convert(r"\hat{y}"), "y\u{0302}");
        assert_eq!(convert(r"\tilde{z}"), "z\u{0303}");
    }

    #[test]
    fn superscripts_map_whole_groups_or_fall_back_to_parentheses() {
        assert_eq!(convert("x^2"), "x²");
        assert_eq!(convert("x^{n+1}"), "xⁿ⁺¹");
        assert_eq!(convert("x^{yz}"), "x^(yz)");
        assert_eq!(convert("x^q"), "x^q");
        assert_eq!(convert("x^{}"), "x");
        assert_eq!(convert("x^"), "x^");
    }

    #[test]
    fn nested_groups_are_processed_inside_out() {
        assert_eq!(convert("e^{x^{2}}"), "eˣ²");
    }

    #[test]
    fn an_unclosed_group_keeps_its_marker_and_loses_its_brace() {
        assert_eq!(convert("x^{2"), "x^2");
    }

    #[test]
    fn subscripts_map_after_superscripts() {
        assert_eq!(convert("a_{ij}"), "aᵢⱼ");
        assert_eq!(convert("a_{b}"), "a_(b)");
    }

    #[test]
    fn spacing_commands_collapse_and_trim() {
        assert_eq!(convert(r"  a \quad\quad b  "), "a b");
        assert_eq!(convert(r"\mathrm{d}x"), "dx");
    }

    #[test]
    fn inline_math_becomes_a_code_span() {
        assert_eq!(process_inline_math("Area $\\pi r^2$ here"), "Area `π r²` here");
    }

    #[test]
    fn display_math_markers_and_unclosed_dollars_stay() {
        assert_eq!(process_inline_math("a $$b$$ c"), "a $$b$$ c");
        assert_eq!(process_inline_math("costs $5"), "costs $5");
    }

    #[test]
    fn two_prices_read_as_math_as_in_swift() {
        assert_eq!(process_inline_math("$5 and $10"), "`5 and`10");
    }
}
