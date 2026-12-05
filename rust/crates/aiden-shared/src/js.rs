//! JavaScript primitives the ported modules lean on.

use aiden_json::{JsString, Value};

/// `Number.isSafeInteger(n)`.
pub fn is_safe_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

/// `Number.isSafeInteger(value)` for an untyped value.
pub fn safe_integer(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n))
}

/// The characters `String.prototype.trim` strips: ECMAScript WhiteSpace and LineTerminator.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// `s.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// `s.length`: UTF-16 code units.
pub fn length(s: &JsString) -> usize {
    s.utf16_len()
}

/// `s.slice(0, n)` in UTF-16 units (may split a surrogate pair, as JavaScript does).
pub fn slice_to(s: &JsString, n: usize) -> JsString {
    let units = s.to_utf16();
    if units.len() <= n { s.clone() } else { JsString::from_utf16(&units[..n]) }
}

/// `n.toLocaleString("en-US")` for an integer: digits grouped by commas.
pub fn locale_integer(n: f64) -> String {
    let digits = aiden_json::js_number_to_string(n.abs());
    let mut out = String::new();
    if n < 0.0 {
        out.push('-');
    }
    let len = digits.len();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `typeof value === "object" && value !== null && !Array.isArray(value)`, as the record.
pub fn as_record(value: Option<&Value>) -> Option<&aiden_json::Object> {
    value.and_then(Value::as_object)
}

static ROOT_COLLATOR: std::sync::LazyLock<Option<icu_collator::CollatorBorrowed<'static>>> =
    std::sync::LazyLock::new(|| {
        icu_collator::CollatorBorrowed::try_new(Default::default(), icu_collator::options::CollatorOptions::default())
            .ok()
    });

/// `a.localeCompare(b)` with no locale argument: ICU root collation at tertiary strength, which
/// is what Node's default (`en-US`) locale uses. Falls back to code-point order if the compiled
/// collation data cannot load (it is baked in, so it always does).
pub fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    match ROOT_COLLATOR.as_ref() {
        Some(collator) => collator.compare(a, b),
        None => a.cmp(b),
    }
}

/// JavaScript truthiness of a JSON value (`undefined` is `None`).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => *n != 0.0 && !n.is_nan(),
        Some(Value::String(s)) => !s.as_str().is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_groups_thousands() {
        assert_eq!(locale_integer(0.0), "0");
        assert_eq!(locale_integer(999.0), "999");
        assert_eq!(locale_integer(1_000.0), "1,000");
        assert_eq!(locale_integer(1_234_567.0), "1,234,567");
    }

    #[test]
    fn trim_matches_javascript() {
        assert_eq!(trim("\u{feff}\u{a0} x \n"), "x");
        assert!(is_safe_integer(9_007_199_254_740_991.0));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
        assert!(!is_safe_integer(1.5));
    }

    #[test]
    fn locale_compare_sorts_like_node() {
        // Node 22: [...].sort((a, b) => a.localeCompare(b)).
        let mut ids = [
            "B",
            "b",
            "a",
            "10",
            "9",
            "gpt-4o",
            "gpt-4.1",
            "GPT-5",
            "gpt_5",
            "é",
            "e",
            "f",
            "claude-opus-4",
            "claude-3.5",
        ];
        ids.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(
            ids,
            [
                "10",
                "9",
                "a",
                "b",
                "B",
                "claude-3.5",
                "claude-opus-4",
                "e",
                "é",
                "f",
                "gpt_5",
                "gpt-4.1",
                "gpt-4o",
                "GPT-5"
            ]
        );
    }
}
