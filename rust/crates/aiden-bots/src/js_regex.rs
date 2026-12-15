//! JavaScript regular expressions for text that leaves a trust boundary.
//!
//! Redaction and threat patterns are copied from the TypeScript, but Rust reads them differently: `\b`,
//! `\w` and `\d` are Unicode-aware there and ASCII in JavaScript. Unchanged, `密码password=…` has no word
//! boundary before `password`, and the secret passes.

use regex::{Regex, RegexBuilder};

/// JavaScript's `\s`, as class members.
const SPACE: &str = r"\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `pattern` as JavaScript reads it with the `u` flag (`iu` when `ignore_case`).
#[allow(clippy::expect_used, reason = "every caller passes a constant pattern, so a bad one fails its first test")]
pub(crate) fn js_regex(pattern: &str, ignore_case: bool) -> Regex {
    let mut source = String::with_capacity(pattern.len() * 2);
    let mut in_class = false;
    let mut characters = pattern.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                let escaped = characters.next().unwrap_or('\\');
                let (members, wrap) = match escaped {
                    'b' => (r"(?-u:\b)", false),
                    's' => (SPACE, !in_class),
                    'w' => ("A-Za-z0-9_", !in_class),
                    'd' => ("0-9", !in_class),
                    _ => {
                        source.extend(['\\', escaped]);
                        continue;
                    }
                };
                if wrap {
                    source.push('[');
                }
                source.push_str(members);
                if wrap {
                    source.push(']');
                }
            }
            '[' if !in_class => {
                in_class = true;
                source.push('[');
            }
            // Literal in a JavaScript class, the start of a nested one in Rust.
            '[' => source.push_str(r"\["),
            ']' if in_class => {
                in_class = false;
                source.push(']');
            }
            _ => source.push(character),
        }
    }
    RegexBuilder::new(&source).case_insensitive(ignore_case).build().expect("constant regex")
}

#[cfg(test)]
mod tests {
    use super::js_regex;

    /// Rust-only: word boundaries, spaces and digits are JavaScript's
    #[test]
    fn escapes_mean_what_javascript_means() {
        assert!(js_regex(r"\bpassword\s*=", true).is_match("密码PASSWORD\u{feff}="));
        assert!(!js_regex(r"\bpassword", false).is_match("my_password"));
        assert!(!js_regex(r"\d", false).is_match("٣"));
        assert!(!js_regex(r"\s", false).is_match("\u{85}"));
        assert!(js_regex(r"^[^\s[]+$", false).is_match("a]b"));
    }
}
