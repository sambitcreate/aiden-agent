//! JavaScript string semantics the approval code depends on: `trim`, UTF-16 lengths and slices,
//! and the control-character test.

/// The characters `String.prototype.trim` removes (WhiteSpace and LineTerminator).
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `text.trim()`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max)` in UTF-16 code units. A cut through a surrogate pair drops the pair
/// (JavaScript would keep a lone high surrogate, which UTF-8 cannot hold).
pub fn slice_utf16(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

/// `hasControlCharacter(value, allowWhitespace)`: C0 controls and DEL, optionally allowing tab,
/// line feed and carriage return.
pub fn has_control_character(text: &str, allow_whitespace: bool) -> bool {
    text.chars().any(|c| {
        let code = c as u32;
        (code < 0x20 || code == 0x7f) && !(allow_whitespace && matches!(code, 0x09 | 0x0a | 0x0d))
    })
}
