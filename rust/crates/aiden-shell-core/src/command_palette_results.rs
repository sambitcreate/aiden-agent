//! Port of `renderer/lib/command-palette-results.ts`: ranking, highlight ranges, and stable
//! selection reconciliation for command palette rows.

use aiden_shared::text_match::{MatchRange, fold, rank_matches};

/// One palette row: its stable identity, the title it shows, and what else it answers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteResult {
    pub identity: String,
    pub title: String,
    pub keywords: Vec<String>,
    pub disabled: bool,
    /// Shown whatever was typed, and chosen only when no ordinary row matches.
    pub force_mount: bool,
}

impl PaletteResult {
    #[must_use]
    pub fn new(identity: impl Into<String>, title: impl Into<String>, keywords: Vec<String>) -> Self {
        Self { identity: identity.into(), title: title.into(), keywords, disabled: false, force_mount: false }
    }

    #[must_use]
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[must_use]
    pub const fn force_mount(mut self, force_mount: bool) -> Self {
        self.force_mount = force_mount;
        self
    }
}

/// A ranked palette item paired with its matched title ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedPaletteItem<T> {
    pub item: T,
    pub ranges: Vec<MatchRange>,
}

/// The rows that match `query`, best first with ties in input order, each with its title's matched
/// ranges. Force-mounted rows always stay first, unhighlighted.
#[must_use]
pub fn rank_palette_results<T: Clone>(
    items: &[T],
    query: &str,
    result_of: impl Fn(&T) -> &PaletteResult,
) -> Vec<RankedPaletteItem<T>> {
    let mut out = Vec::new();
    let mut ordinary = Vec::new();
    for item in items {
        if result_of(item).force_mount {
            out.push(RankedPaletteItem { item: item.clone(), ranges: Vec::new() });
        } else {
            ordinary.push(item);
        }
    }
    let ranked = rank_matches(&ordinary, query, |item| {
        let r = result_of(item);
        (r.title.clone(), r.keywords.clone())
    });
    for (item, ranges) in ranked {
        out.push(RankedPaletteItem { item: (*item).clone(), ranges });
    }
    out
}

/// The row to keep selected among the visible rows, in the order they render:
/// the current one while it is still there and enabled, else the first enabled
/// ordinary row, else the first enabled force-mounted one (a Retry).
#[must_use]
pub fn reconcile_palette_result(selected: &str, visible: &[PaletteResult]) -> String {
    let ordinary: Vec<&PaletteResult> = visible.iter().filter(|r| !r.disabled && !r.force_mount).collect();
    let candidates: Vec<&PaletteResult> =
        if !ordinary.is_empty() { ordinary } else { visible.iter().filter(|r| !r.disabled && r.force_mount).collect() };
    if candidates.iter().any(|r| r.identity == selected) {
        return selected.to_owned();
    }
    candidates.first().map(|r| r.identity.clone()).unwrap_or_default()
}

/// Chars of a message a [`palette_snippet`] shows.
const SNIPPET_CHARS: usize = 120;
/// Chars kept before the first match, so it reads in context.
const SNIPPET_LEAD: usize = 24;

/// The part of a message around what was typed, on one line, with the typed words' ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteSnippet {
    pub text: String,
    pub ranges: Vec<MatchRange>,
}

/// The snippet of `text` for `query`. `None` unless every typed word (2+ letters or digits)
/// starts a word of `text`: a hit found for an earlier query leaves as soon as it stops matching.
#[must_use]
pub fn palette_snippet(text: &str, query: &str) -> Option<PaletteSnippet> {
    let chars: Vec<char> = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
    let line: String = chars.iter().collect();
    let folded = fold(&line);
    let folded_query = fold(query);
    let words: Vec<&[char]> = folded_query.split(|c| !c.is_alphanumeric()).filter(|w| w.len() >= 2).collect();
    if words.is_empty() {
        return None;
    }
    let mut matches: Vec<MatchRange> = Vec::new();
    for word in words {
        let before = matches.len();
        matches.extend(
            (0..folded.len())
                .filter(|&i| (i == 0 || !folded[i - 1].is_alphanumeric()) && folded[i..].starts_with(word))
                .map(|i| i..i + word.len()),
        );
        if matches.len() == before {
            return None;
        }
    }
    matches.sort_by_key(|r| (r.start, r.end));
    let first = matches.first()?.start;

    // Start at a word near the first match, unless the whole line fits.
    let mut start = 0;
    if chars.len() > SNIPPET_CHARS && first > SNIPPET_LEAD {
        let from = (first - SNIPPET_LEAD).min(chars.len() - SNIPPET_CHARS);
        start = (from..first).find(|&i| i > 0 && chars[i - 1] == ' ').unwrap_or(from);
    }
    let end = (start + SNIPPET_CHARS).min(chars.len());
    let lead = usize::from(start > 0);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    let mut ranges: Vec<MatchRange> = Vec::new();
    for m in matches.into_iter().filter(|m| m.start >= start && m.end <= end) {
        let shown = m.start - start + lead..m.end - start + lead;
        match ranges.last_mut() {
            Some(last) if shown.start < last.end => last.end = last.end.max(shown.end),
            _ => ranges.push(shown),
        }
    }
    Some(PaletteSnippet { text: out, ranges })
}

#[cfg(test)]
mod tests {
    use aiden_shared::text_match::marked_parts;

    use super::palette_snippet;

    #[test]
    fn a_snippet_marks_every_typed_word_and_leaves_when_one_stops_matching() {
        let text = "Ship the Résumé parser,\n  then roll the parser back.";
        let shown = palette_snippet(text, "pars resume").expect("both words start a word");
        assert_eq!(shown.text, "Ship the Résumé parser, then roll the parser back.");
        assert_eq!(marked_parts(&shown.text, &shown.ranges), ["Résumé", "pars", "pars"]);
        assert_eq!(palette_snippet(text, "parser production"), None);
        assert_eq!(palette_snippet(text, "arser"), None, "the middle of a word is no match");
        assert_eq!(palette_snippet(text, "p"), None);
    }

    #[test]
    fn a_long_message_shows_the_part_around_its_first_match() {
        let text = format!("{}the rollback plan {}", "filler words ".repeat(30), "and more ".repeat(30));
        let shown = palette_snippet(&text, "rollback").expect("a match");
        assert!(shown.text.starts_with('…') && shown.text.ends_with('…'), "{}", shown.text);
        assert!(shown.text.chars().count() <= 122, "{}", shown.text.chars().count());
        assert_eq!(marked_parts(&shown.text, &shown.ranges), ["rollback"]);
        let at_the_end = format!("{}rollback", "filler words ".repeat(30));
        let shown = palette_snippet(&at_the_end, "rollback").expect("a match");
        assert_eq!(marked_parts(&shown.text, &shown.ranges), ["rollback"]);
        assert!(shown.text.ends_with("rollback"), "nothing is cut after the last word");
    }
}
