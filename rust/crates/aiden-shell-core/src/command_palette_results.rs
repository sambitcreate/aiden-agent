//! Port of `renderer/lib/command-palette-results.ts`: ranking, highlight ranges, and stable
//! selection reconciliation for command palette rows.

use aiden_shared::text_match::{MatchRange, rank_matches};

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
