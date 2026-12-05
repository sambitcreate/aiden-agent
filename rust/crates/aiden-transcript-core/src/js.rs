//! JavaScript string semantics the ported modules depend on: `\s`, `trim()` and UTF-16 slicing.

use aiden_core::Utf16Index;

pub use aiden_shared::js::{is_js_whitespace, trim};

/// `text.slice(start, end)` with UTF-16 offsets, clamped to the text and rounded down to char
/// boundaries (JavaScript would split a surrogate pair; Rust never splits a char).
pub fn utf16_slice<'a>(text: &'a str, index: &Utf16Index, start: usize, end: usize) -> &'a str {
    let from = index.floor_byte(start);
    let to = index.floor_byte(end).max(from);
    &text[from..to]
}

/// `/\s/u.test(c)`.
pub fn is_space(c: char) -> bool {
    is_js_whitespace(c)
}

/// `s.trimStart()`.
pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

/// `s.trimEnd()`.
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_whitespace)
}

/// `s.replace(/\s+/gu, " ")`.
pub fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for c in s.chars() {
        if is_js_whitespace(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// The UTF-16 length of `s` (`s.length`).
pub fn len16(s: &str) -> usize {
    aiden_core::utf16_len(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_by_utf16_offsets() {
        let text = "a😀b";
        let index = Utf16Index::new(text);
        assert_eq!(utf16_slice(text, &index, 0, 1), "a");
        assert_eq!(utf16_slice(text, &index, 1, 3), "😀");
        assert_eq!(utf16_slice(text, &index, 3, 99), "b");
        assert_eq!(collapse_whitespace(" a \n\t b "), " a b ");
    }
}
