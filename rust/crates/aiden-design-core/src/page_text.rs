//! One sanitizer for page-reported strings (`renderer/shared/design-canvas/page-text.ts`).

use std::sync::LazyLock;

use aiden_json::Value;
use aiden_shared::js::is_js_whitespace;
use regex::Regex;

use crate::unicode_prefix::slice_utf16_floor;

/// Longer raw strings are cut to this before cleaning, so a hostile megabyte costs a bounded amount.
const RAW_CHARS: usize = 8192;

static CC_OR_CF: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").ok());

/// Squash every JS whitespace run to a single ASCII space.
fn squash_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws = false;
    for ch in input.chars() {
        if is_js_whitespace(ch) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

/// Remove Unicode `Cc` (control) and `Cf` (format) characters.
fn strip_cc_cf(input: &str) -> String {
    if let Some(re) = CC_OR_CF.as_ref() {
        re.replace_all(input, "").into_owned()
    } else {
        input.chars().filter(|c| !c.is_control()).collect()
    }
}

/// Clean a string as one bounded line: every whitespace run squashed to one space, every other
/// control (`Cc`) and format (`Cf`) character removed, squashed again, trimmed, then clipped at a
/// surrogate boundary to `cap` UTF-16 code units and trimmed at the end again.
pub fn page_text_str(value: &str, cap: usize) -> String {
    let raw = slice_utf16_floor(value, RAW_CHARS);
    let step1 = squash_whitespace(raw);
    let step2 = strip_cc_cf(&step1);
    let step3 = squash_whitespace(&step2);
    let trimmed = step3.trim_matches(is_js_whitespace);
    let clipped = slice_utf16_floor(trimmed, cap);
    clipped.trim_end_matches(is_js_whitespace).to_owned()
}

/// `pageText(value, cap)` for an untyped JSON value: `None` for non-strings.
pub fn page_text(value: Option<&Value>, cap: usize) -> Option<String> {
    let s = value?.as_str()?;
    Some(page_text_str(s, cap))
}
