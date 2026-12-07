//! Port of `renderer/lib/search-fold.ts`: text folded for a "contains" search.
//!
//! Latin accents and case are ignored on both sides, so "cafe" finds "café". Only marks on Latin
//! letters are dropped: in Devanagari, Thai or Arabic a mark is part of the letter, and dropping
//! it would make unrelated words match. Long text (a last-message preview) is cut to a bounded
//! prefix first, so a search never folds a whole message per row.

use std::sync::LazyLock;

use regex::Regex;

const SEARCH_TEXT_LIMIT: usize = 240;

#[allow(clippy::expect_used, reason = "a constant pattern")]
static LATIN_DIACRITICS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\p{Script=Latin})\p{M}+").expect("valid pattern"));

/// Folds `text` for case- and Latin-accent-insensitive substring search.
#[must_use]
pub fn fold_for_search(text: &str) -> String {
    let prefix: String = text.chars().take(SEARCH_TEXT_LIMIT).collect();
    let nfd = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd();
    let decomposed = nfd.normalize(&prefix);
    LATIN_DIACRITICS.replace_all(&decomposed, "$1").to_lowercase()
}

/// Whether any of `values` contains `query`, ignoring Latin accents and case.
/// An empty query matches.
#[must_use]
pub fn matches_search(values: &[&str], query: &str) -> bool {
    let needle = fold_for_search(query.trim());
    if needle.is_empty() {
        return true;
    }
    values.iter().any(|value| fold_for_search(value).contains(&needle))
}
