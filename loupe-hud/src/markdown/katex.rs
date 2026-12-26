//! Display math (MathBlockView and KaTeXView, MarkdownBlocks.swift): the
//! KaTeX page, its size messages and when it reloads. The web view itself
//! is `ui/katex.rs`.

/// The script message handler's name, `sizeChange`.
pub const HANDLER_NAME: &str = "sizeChange";
/// MathBlockView's `contentHeight` before the page reports one.
pub const INITIAL_HEIGHT: f64 = 44.0;
/// The web view's first frame, 400 by 1.
pub const WEB_VIEW_SIZE: (f64, f64) = (400.0, 1.0);
/// The math's size before the font scale.
pub const FONT_SIZE: f64 = 18.0;
/// The background, `windowBackgroundColor` at this opacity.
pub const BACKGROUND_OPACITY: f64 = 0.4;
/// The border, `.secondary` at this opacity and width, radius 6.
pub const BORDER_OPACITY: f64 = 0.15;
pub const BORDER_WIDTH: f64 = 0.5;
pub const CORNER_RADIUS: f64 = 6.0;
/// The fallback measure run when the page finishes loading.
pub const MEASURE_SCRIPT: &str = "document.body.scrollHeight";

/// SwiftUI's color scheme, as the page's text color reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Light,
    Dark,
}

/// The expression escaped for a single-quoted JavaScript string: "\" then
/// "'" then newlines. A "</script>" in the expression still ends the
/// script (a Swift oddity, kept).
pub fn escape(expression: &str) -> String {
    expression.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n")
}

/// The text color: "#e0e0e0" in dark mode, "#1a1a1a" in light.
pub fn text_color(scheme: Scheme) -> &'static str {
    match scheme {
        Scheme::Dark => "#e0e0e0",
        Scheme::Light => "#1a1a1a",
    }
}

/// `\(fontSize)` of a CGFloat: Swift's shortest round-trip text, which
/// always has a decimal point ("18.0"), as Rust's `{:?}` writes it.
pub fn swift_float(v: f64) -> String {
    format!("{v:?}")
}

/// The page `loadKaTeX` loads, character for character. KaTeX 0.16.11
/// comes from jsDelivr, so the math draws only when the network answers.
pub fn html(expression: &str, font_size: f64, scheme: Scheme) -> String {
    let escaped = escape(expression);
    let color = text_color(scheme);
    let size = swift_float(font_size);
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/katex@0.16.11/dist/katex.min.css">
<script src="https://cdn.jsdelivr.net/npm/katex@0.16.11/dist/katex.min.js"></script>
<style>
    body {{
        margin: 0; padding: 8px 10px;
        background: transparent;
        color: {color};
        display: inline-block;
    }}
    .katex {{ font-size: {size}px; }}
</style>
</head>
<body>
<div id="math"></div>
<script>
    try {{
        katex.render('{escaped}', document.getElementById('math'), {{
            displayMode: true,
            throwOnError: false,
            output: 'html'
        }});
    }} catch(e) {{
        document.getElementById('math').textContent = '{escaped}';
    }}
    function reportSize() {{
        var h = document.body.scrollHeight;
        if (h > 0) {{
            window.webkit.messageHandlers.sizeChange.postMessage(String(h));
        }}
    }}
    reportSize();
    new ResizeObserver(reportSize).observe(document.body);
    // Also report after fonts load
    document.fonts.ready.then(reportSize);
</script>
</body>
</html>"#
    )
}

/// The height a size message carries: `Double(str)` when above zero.
/// Swift's `Double` also reads hexadecimal floats ("0x1p3"), which the page
/// never sends; Rust's parse does not.
pub fn parse_size_message(body: &str) -> Option<f64> {
    body.parse::<f64>().ok().filter(|h| *h > 0.0)
}

/// The fallback measure's height, when above zero.
pub fn measured_height(value: Option<f64>) -> Option<f64> {
    value.filter(|h| *h > 0.0)
}

/// The coordinator's last load: it starts at "", 0 and dark, so the first
/// update after the view is made loads the page a second time (unless the
/// expression is empty, the size 0 and the scheme dark), as in Swift.
#[derive(Debug, Clone, PartialEq)]
pub struct LastLoad {
    pub expression: String,
    pub font_size: f64,
    pub scheme: Scheme,
}

impl Default for LastLoad {
    fn default() -> Self {
        LastLoad { expression: String::new(), font_size: 0.0, scheme: Scheme::Dark }
    }
}

impl LastLoad {
    /// `updateNSView`: true, and the values recorded, when any differ.
    pub fn update(&mut self, expression: &str, font_size: f64, scheme: Scheme) -> bool {
        if self.expression != expression || self.font_size != font_size || self.scheme != scheme {
            self.expression = expression.to_string();
            self.font_size = font_size;
            self.scheme = scheme;
            return true;
        }
        false
    }

    /// `updateNSView` when only the color scheme moved (the system switched
    /// between light and dark): the page to load again, in the new text
    /// color, or None when the scheme is the one last loaded.
    pub fn reload_for_scheme(&mut self, scheme: Scheme) -> Option<String> {
        let (expression, font_size) = (self.expression.clone(), self.font_size);
        self.update(&expression, font_size, scheme).then(|| html(&expression, font_size, scheme))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_covers_backslashes_quotes_and_newlines() {
        assert_eq!(escape("\\frac{a}{b}\n'x'"), "\\\\frac{a}{b}\\n\\'x\\'");
    }

    #[test]
    fn the_page_carries_the_expression_size_and_color() {
        let h = html("a'b", 18.0, Scheme::Light);
        assert!(h.contains(".katex { font-size: 18.0px; }"));
        assert!(h.contains("color: #1a1a1a;"));
        assert_eq!(h.matches("'a\\'b'").count(), 2);
        assert!(h.starts_with("<!DOCTYPE html>\n<html>"));
        assert!(h.ends_with("</body>\n</html>"));
        assert!(h.contains("katex@0.16.11/dist/katex.min.js"));
    }

    #[test]
    fn scaled_sizes_print_as_swift_does() {
        assert_eq!(swift_float(18.0 * 1.5), "27.0");
        assert_eq!(swift_float(19.8), "19.8");
    }

    #[test]
    fn size_messages_need_a_positive_number() {
        assert_eq!(parse_size_message("62"), Some(62.0));
        assert_eq!(parse_size_message("0"), None);
        assert_eq!(parse_size_message("tall"), None);
        assert_eq!(measured_height(Some(-1.0)), None);
    }

    #[test]
    fn the_first_update_reloads_and_a_repeat_does_not() {
        let mut last = LastLoad::default();
        assert!(last.update("x", 18.0, Scheme::Dark));
        assert!(!last.update("x", 18.0, Scheme::Dark));
        assert!(last.update("x", 18.0, Scheme::Light));
        assert!(!LastLoad::default().update("", 0.0, Scheme::Dark));
    }

    #[test]
    fn a_switch_to_dark_mode_reloads_the_math_in_light_text() {
        let mut last = LastLoad::default();
        last.update("\\frac{a}{b}", 27.0, Scheme::Light);
        let page = last.reload_for_scheme(Scheme::Dark).expect("the scheme moved, so the page reloads");
        assert!(page.contains("color: #e0e0e0;"));
        assert!(page.contains(".katex { font-size: 27.0px; }"));
        assert!(page.contains("'\\\\frac{a}{b}'"));
        assert_eq!(last.reload_for_scheme(Scheme::Dark), None);
        let back = last.reload_for_scheme(Scheme::Light).expect("and back to light reloads again");
        assert!(back.contains("color: #1a1a1a;"));
    }
}
