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

/// One Find-in-chat match inside a multi-segment surface (such as a native GenUI card).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentMatch {
    /// Zero-based index of the text segment containing this match.
    pub segment: usize,
    /// UTF-8 byte range inside that segment.
    pub range: Range<usize>,
}

/// Finds non-overlapping case-insensitive matches across an ordered sequence of text segments,
/// stopping once `limit` total matches have been collected.
#[must_use]
pub fn find_matches_in_segments<'a>(
    segments: impl IntoIterator<Item = &'a str>,
    query: &str,
    limit: usize,
) -> Vec<SegmentMatch> {
    if limit == 0 || query.trim().is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (segment, text) in segments.into_iter().enumerate() {
        let remaining = limit.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        for range in find_text_matches(text, query, remaining) {
            out.push(SegmentMatch { segment, range });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_matches_in_segments_respects_order_unicode_and_limit() {
        let segs = ["Revenue: $60", "Status: ΟΣ ready", "Revenue target: $120"];
        let hits = find_matches_in_segments(segs, "revenue", 10);
        assert_eq!(hits, vec![SegmentMatch { segment: 0, range: 0..7 }, SegmentMatch { segment: 2, range: 0..7 }]);

        // Greek final sigma folds cleanly across segments.
        let greek = find_matches_in_segments(segs, "ος", 10);
        assert_eq!(greek.len(), 1);
        assert_eq!(greek[0].segment, 1);

        // Cap across segments.
        let capped = find_matches_in_segments(segs, "revenue", 1);
        assert_eq!(capped, vec![SegmentMatch { segment: 0, range: 0..7 }]);

        // Blank query returns nothing.
        assert!(find_matches_in_segments(segs, "   ", 10).is_empty());
    }
}
