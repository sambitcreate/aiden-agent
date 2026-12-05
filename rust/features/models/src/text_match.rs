//! Port of `renderer/lib/text-match.ts`: ranking and highlight ranges for filtered lists.
//!
//! Indexes are `char` positions in the original text (JS counts UTF-16 units; the two agree for
//! every character in the Basic Multilingual Plane, which is all a model or provider label
//! uses). [`byte_range`] turns one into the byte range Rune's `TextHighlight` takes.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// A matched part of a text, `start..end` in chars, like `slice`.
pub type MatchRange = Range<usize>;

/// `TextMatch`: higher ranks first; equal scores keep their input order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMatch {
    pub score: u32,
    /// What to highlight in the text; empty when only a keyword matched.
    pub ranges: Vec<MatchRange>,
}

/// `MatchSegment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSegment {
    pub text: String,
    pub matched: bool,
}

const PREFIX: u32 = 400;
const WORD_START: u32 = 300;
const CONTAINS: u32 = 200;
const INITIALS: u32 = 150;
const KEYWORD_WORD_START: u32 = 140;
const KEYWORD_CONTAINS: u32 = 120;
const ALL_WORDS: u32 = 110;
const LETTERS: u32 = 100;

#[allow(clippy::expect_used, reason = "a constant pattern")]
static MARKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{M}").expect("valid pattern"));

fn is_word_character(c: char) -> bool {
    c.is_alphabetic() || c.is_numeric()
}

fn lower_char(c: char) -> String {
    c.to_lowercase().collect()
}

/// `fold`: lowercases and strips accents, keeping one char per original char so indexes stay
/// the original's. A char whose fold would change length keeps its plain lowercase, or itself.
pub fn fold(text: &str) -> Vec<char> {
    if text.is_ascii() {
        return text.to_ascii_lowercase().chars().collect();
    }
    let nfd = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd();
    text.chars()
        .map(|c| {
            let mut one = [0u8; 4];
            let decomposed = nfd.normalize(c.encode_utf8(&mut one));
            let stripped = MARKS.replace_all(&decomposed, "").to_lowercase();
            let mut chars = stripped.chars();
            match (chars.next(), chars.next()) {
                (Some(s), None) => s,
                _ => {
                    let lower = lower_char(c);
                    let mut l = lower.chars();
                    match (l.next(), l.next()) {
                        (Some(s), None) => s,
                        _ => c,
                    }
                }
            }
        })
        .collect()
}

fn fold_query(query: &str) -> Vec<char> {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(query.trim()).into_owned();
    fold(&nfc)
}

fn index_of(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return (from <= haystack.len()).then_some(from);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn starts_word(original: &[char], haystack: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let Some(&previous) = haystack.get(index - 1) else { return true };
    if !is_word_character(previous) {
        return true;
    }
    let (Some(&before), Some(&at)) = (original.get(index - 1), original.get(index)) else { return false };
    // camelCase: a lowercase char followed by an uppercase one starts a word.
    before.to_uppercase().collect::<String>() != before.to_string()
        && at.to_lowercase().collect::<String>() != at.to_string()
}

fn initials(original: &[char], haystack: &[char], letters: &[char]) -> Option<Vec<MatchRange>> {
    let mut ranges: Vec<MatchRange> = Vec::new();
    let mut next = 0;
    let mut index = 0;
    while index < haystack.len() && next < letters.len() {
        if haystack[index] == letters[next] && starts_word(original, haystack, index) {
            match ranges.last_mut() {
                Some(last) if last.end == index => last.end = index + 1,
                _ => ranges.push(index..index + 1),
            }
            next += 1;
        }
        index += 1;
    }
    (next == letters.len()).then_some(ranges)
}

fn letter_ranges(haystack: &[char], letters: &[char]) -> Option<Vec<MatchRange>> {
    let mut ranges: Vec<MatchRange> = Vec::new();
    let mut position = 0;
    for &letter in letters {
        let found = index_of(haystack, &[letter], position)?;
        let end = found + 1;
        match ranges.last_mut() {
            Some(last) if last.end == found => last.end = end,
            _ => ranges.push(found..end),
        }
        position = end;
    }
    Some(ranges)
}

/// `matchText`: the whole query (start, word start, anywhere), else word initials, else letters
/// in order. `None` when it doesn't match; an empty query matches with no ranges.
#[allow(clippy::single_range_in_vec_init, reason = "one matched span, not the indexes in it")]
pub fn match_text(text: &str, query: &str) -> Option<TextMatch> {
    let needle = fold_query(query);
    if needle.is_empty() {
        return Some(TextMatch { score: 0, ranges: Vec::new() });
    }
    let original: Vec<char> = text.chars().collect();
    let haystack = fold(text);
    if let Some(first) = index_of(&haystack, &needle, 0) {
        if first == 0 {
            return Some(TextMatch { score: PREFIX, ranges: vec![0..needle.len()] });
        }
        let mut index = Some(first);
        while let Some(i) = index {
            if starts_word(&original, &haystack, i) {
                return Some(TextMatch { score: WORD_START, ranges: vec![i..i + needle.len()] });
            }
            index = index_of(&haystack, &needle, i + 1);
        }
        return Some(TextMatch { score: CONTAINS, ranges: vec![first..first + needle.len()] });
    }
    let letters: Vec<char> = needle.iter().copied().filter(|c| !c.is_whitespace()).collect();
    if letters.len() < 2 {
        return None;
    }
    if let Some(ranges) = initials(&original, &haystack, &letters) {
        return Some(TextMatch { score: INITIALS, ranges });
    }
    letter_ranges(&haystack, &letters).map(|ranges| TextMatch { score: LETTERS, ranges })
}

fn keyword_score(keyword: &str, needle: &[char]) -> u32 {
    let original: Vec<char> = keyword.chars().collect();
    let haystack = fold(keyword);
    let mut index = index_of(&haystack, needle, 0);
    if index.is_none() {
        return 0;
    }
    while let Some(i) = index {
        if starts_word(&original, &haystack, i) {
            return KEYWORD_WORD_START;
        }
        index = index_of(&haystack, needle, i + 1);
    }
    KEYWORD_CONTAINS
}

fn merge_ranges(mut ranges: Vec<MatchRange>) -> Vec<MatchRange> {
    ranges.sort_by_key(|r| r.start);
    let mut merged: Vec<MatchRange> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// `matchItem`: the title (highlighted), then keywords (never highlighted), then every typed
/// word somewhere in either.
pub fn match_item(title: &str, keywords: &[&str], query: &str) -> Option<TextMatch> {
    let title_match = match_text(title, query);
    if title_match.as_ref().is_some_and(|m| m.score >= INITIALS) {
        return title_match;
    }
    let needle = fold_query(query);
    let best = keywords.iter().map(|k| keyword_score(k, &needle)).max().unwrap_or(0);
    if best > 0 {
        return Some(TextMatch { score: best, ranges: Vec::new() });
    }
    let needle_text: String = needle.iter().collect();
    let words: Vec<Vec<char>> = needle_text.split_whitespace().map(|w| w.chars().collect()).collect();
    if words.len() > 1 {
        let folded_title = fold(title);
        let mut ranges = Vec::new();
        let all_found = words.iter().all(|word| {
            if let Some(index) = index_of(&folded_title, word, 0) {
                ranges.push(index..index + word.len());
                return true;
            }
            keywords.iter().any(|k| index_of(&fold(k), word, 0).is_some())
        });
        if all_found {
            return Some(TextMatch { score: ALL_WORDS, ranges: merge_ranges(ranges) });
        }
    }
    title_match
}

/// `rankMatches`: the matching items best first, ties in input order; an empty query keeps
/// every item in order with no highlight.
pub fn rank_matches<'a, T>(
    items: &'a [T],
    query: &str,
    fields: impl Fn(&T) -> (String, Vec<String>),
) -> Vec<(&'a T, Vec<MatchRange>)> {
    if query.trim().is_empty() {
        return items.iter().map(|item| (item, Vec::new())).collect();
    }
    let mut matched: Vec<(&T, Vec<MatchRange>, u32, usize)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let (title, keywords) = fields(item);
        let keywords: Vec<&str> = keywords.iter().map(String::as_str).collect();
        if let Some(m) = match_item(&title, &keywords, query) {
            matched.push((item, m.ranges, m.score, index));
        }
    }
    matched.sort_by(|a, b| b.2.cmp(&a.2).then(a.3.cmp(&b.3)));
    matched.into_iter().map(|(item, ranges, _, _)| (item, ranges)).collect()
}

/// `matchSegments`: the text split into matched and unmatched parts, in order.
pub fn match_segments(text: &str, ranges: &[MatchRange]) -> Vec<MatchSegment> {
    if ranges.is_empty() {
        return vec![MatchSegment { text: text.to_owned(), matched: false }];
    }
    let chars: Vec<char> = text.chars().collect();
    let slice = |r: Range<usize>| chars[r.start.min(chars.len())..r.end.min(chars.len())].iter().collect::<String>();
    let mut segments = Vec::new();
    let mut position = 0;
    for r in ranges {
        if r.start > position {
            segments.push(MatchSegment { text: slice(position..r.start), matched: false });
        }
        segments.push(MatchSegment { text: slice(r.clone()), matched: true });
        position = r.end;
    }
    if position < chars.len() {
        segments.push(MatchSegment { text: slice(position..chars.len()), matched: false });
    }
    segments
}

/// The matched parts of `text` (what `<mark>` holds in the React list).
pub fn marked_parts(text: &str, ranges: &[MatchRange]) -> Vec<String> {
    match_segments(text, ranges).into_iter().filter(|s| s.matched).map(|s| s.text).collect()
}

/// A char range of `text` as the byte range Rune's text highlight takes.
pub fn byte_range(text: &str, range: &MatchRange) -> Range<usize> {
    let at = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    at(range.start)..at(range.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::single_range_in_vec_init, reason = "one matched span, not the indexes in it")]
    fn ranks_prefix_word_start_initials_and_letters() {
        assert_eq!(match_text("Placed Two", "pla").map(|m| m.score), Some(PREFIX));
        assert_eq!(match_text("Placed Two", "two").map(|m| m.ranges), Some(vec![7..10]));
        assert_eq!(match_text("Placed Two", "pt").map(|m| (m.score, m.ranges)), Some((INITIALS, vec![0..1, 7..8])));
        assert_eq!(match_text("camelCase", "case").map(|m| m.score), Some(WORD_START));
        assert_eq!(match_text("Résumé", "resume").map(|m| m.score), Some(PREFIX));
        assert!(match_text("Placed Two", "z").is_none());
    }

    #[test]
    fn keywords_match_without_ranges() {
        let m = match_item("Placed Two", &["Acme Cloud", "acme"], "acme");
        assert_eq!(m, Some(TextMatch { score: KEYWORD_WORD_START, ranges: Vec::new() }));
    }
}
