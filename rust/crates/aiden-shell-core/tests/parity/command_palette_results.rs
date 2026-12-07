//! port-of: renderer/lib/command-palette-results.test.ts

use aiden_shell_core::command_palette_results::{PaletteResult, rank_palette_results, reconcile_palette_result};

#[derive(Clone)]
struct Row {
    result: PaletteResult,
}

fn row(identity: &str, title: &str, keywords: &[&str]) -> Row {
    Row { result: PaletteResult::new(identity, title, keywords.iter().map(|s| (*s).to_owned()).collect()) }
}

/// ts: rows rank by match and keep their highlight; forced rows stay unhighlighted
#[test]
#[allow(clippy::single_range_in_vec_init, reason = "one matched span, not the indexes in it")]
fn rows_rank_by_match_and_keep_their_highlight_forced_rows_stay_unhighlighted() {
    let retry = Row { result: PaletteResult::new("retry", "Models could not be loaded", Vec::new()).force_mount(true) };
    let items =
        vec![row("a", "Open folder…", &[]), retry, row("b", "Folder settings", &[]), row("c", "Clone", &["folder"])];
    let shown = rank_palette_results(&items, "folder", |r| &r.result);
    let ids: Vec<&str> = shown.iter().map(|entry| entry.item.result.identity.as_str()).collect();
    assert_eq!(ids, vec!["retry", "b", "a", "c"]);
    let ranges: Vec<Vec<std::ops::Range<usize>>> = shown.into_iter().map(|entry| entry.ranges).collect();
    assert_eq!(ranges, vec![vec![], vec![0..6], vec![5..11], vec![]]);
}

/// ts: selection survives a rename and reordering through the stable identity
#[test]
fn selection_survives_a_rename_and_reordering_through_the_stable_identity() {
    let first = PaletteResult::new("chat:first", "Repeated title", Vec::new());
    let renamed = PaletteResult::new("chat:second", "Repeated title renamed", Vec::new());
    assert_eq!(reconcile_palette_result("chat:second", &[first, renamed]), "chat:second");
}

/// ts: a selection that disappears falls back to the first visible row
#[test]
fn a_selection_that_disappears_falls_back_to_the_first_visible_row() {
    let remaining = PaletteResult::new("chat:first", "apple", Vec::new());
    let other = PaletteResult::new("chat:third", "apple pie", Vec::new());
    assert_eq!(reconcile_palette_result("chat:second", &[remaining, other]), "chat:first");
    assert_eq!(reconcile_palette_result("chat:second", &[]), "");
}

/// ts: disabled rows are never selected and retries only when nothing else is enabled
#[test]
fn disabled_rows_are_never_selected_and_retries_only_when_nothing_else_is_enabled() {
    let disabled = PaletteResult::new("refresh", "Refresh providers", Vec::new()).disabled(true);
    let provider = PaletteResult::new("provider:one", "Local provider", Vec::new());
    let retry = PaletteResult::new("retry", "Retry loading providers", Vec::new()).force_mount(true);
    let loading = PaletteResult::new("loading", "Loading providers", Vec::new()).disabled(true).force_mount(true);
    assert_eq!(reconcile_palette_result("refresh", &[disabled.clone(), provider.clone()]), "provider:one");
    assert_eq!(reconcile_palette_result("retry", &[retry.clone(), disabled.clone(), provider]), "provider:one");
    assert_eq!(reconcile_palette_result("provider:one", &[retry, loading.clone(), disabled.clone()]), "retry");
    assert_eq!(reconcile_palette_result("retry", &[loading, disabled]), "");
}
