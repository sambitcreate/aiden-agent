//! Find in chat (`renderer/lib/chat-find.ts`): case-insensitive Unicode text matching and
//! match-count formatting for `⌘F` over a conversation.

use std::ops::Range;

/// Stop counting here; the bar then says `"1,000+"` (`CHAT_FIND_MATCH_LIMIT`).
pub const CHAT_FIND_MATCH_LIMIT: usize = 1000;

struct FoldedText {
    text: String,
    /// For each UTF-8 byte of `text`, the UTF-8 byte start and end of its source character.
    /// `None` when `original` is pure ASCII (1:1 byte offsets).
    starts: Option<Vec<usize>>,
    ends: Option<Vec<usize>>,
}

/// Folds `original` one Unicode scalar value at a time, mapping final sigma (`ς`) to `σ` so
/// context-sensitive casing (`ΟΣ` vs `ος`) always matches, and tracking byte offsets back to
/// `original` when lowercasing changes length (e.g. `İ` -> `i\u{0307}`).
fn fold_case(original: &str) -> FoldedText {
    if original.is_ascii() {
        return FoldedText { text: original.to_ascii_lowercase(), starts: None, ends: None };
    }
    let mut text = String::with_capacity(original.len());
    let mut starts = Vec::with_capacity(original.len());
    let mut ends = Vec::with_capacity(original.len());
    for (at, ch) in original.char_indices() {
        let next = at + ch.len_utf8();
        for lower in ch.to_lowercase() {
            let folded = if lower == 'ς' { 'σ' } else { lower };
            let mut buf = [0u8; 4];
            let s = folded.encode_utf8(&mut buf);
            text.push_str(s);
            for _ in 0..s.len() {
                starts.push(at);
                ends.push(next);
            }
        }
    }
    FoldedText { text, starts: Some(starts), ends: Some(ends) }
}

/// Finds non-overlapping case-insensitive matches of `query` inside a single text run `haystack`,
/// returning UTF-8 byte ranges in `haystack`, capped at `limit` matches.
///
/// Whitespace-only queries return no matches (`!needle.trim()`).
#[must_use]
pub fn find_text_matches(haystack: &str, query: &str, limit: usize) -> Vec<Range<usize>> {
    if limit == 0 {
        return Vec::new();
    }
    let needle = fold_case(query).text;
    if needle.trim().is_empty() {
        return Vec::new();
    }
    let folded = fold_case(haystack);
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = folded.text[cursor..].find(&needle) {
        let at = cursor + rel;
        let last = at + needle.len() - 1;
        let start = folded.starts.as_ref().map_or(at, |s| s[at]);
        let end = folded.ends.as_ref().map_or(last + 1, |e| e[last]);
        ranges.push(start..end);
        if ranges.len() >= limit {
            break;
        }
        cursor = at + needle.len();
    }
    ranges
}

/// Formats `n` with ASCII thousands separators (`toLocaleString`).
fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `"3 of 12"`, `"1 of 1,000+"` past the limit, or `"No matches"` (`chatFindStatus`).
#[must_use]
pub fn chat_find_status(count: usize, current: usize, limit: usize) -> String {
    if count == 0 {
        return "No matches".to_owned();
    }
    let total = if count >= limit { format!("{}+", group_thousands(limit)) } else { group_thousands(count) };
    format!("{} of {total}", group_thousands(current + 1))
}
