//! port-of: renderer/components/fork-summary-card.test.tsx

use aiden_feature_transcript::fork_summary::{
    ForkSummary, ForkSummaryAction, ForkSummaryCardOptions, ForkSummaryFiles, ForkSummaryState, view,
};
use aiden_markdown::MarkdownTheme;
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance, apply};

struct CardState {
    summary: ForkSummary,
    options: ForkSummaryCardOptions,
    actions: Vec<ForkSummaryAction>,
}

fn theme() -> MarkdownTheme {
    let applied = apply(&AppearanceConfig::default(), SystemAppearance::default());
    MarkdownTheme::new(&applied, false)
}

fn mount(summary: ForkSummary, options: ForkSummaryCardOptions) -> Harness<CardState> {
    let state = CardState { summary, options, actions: Vec::new() };
    let mut h = Harness::mount(
        state,
        |s, _cx| {
            let th = theme();
            view(&s.summary, s.options, &th, |st: &mut CardState, action, _| {
                if action == ForkSummaryAction::ToggleOpen {
                    st.options.open = !st.options.open;
                }
                st.actions.push(action);
            })
        },
        (640.0, 480.0),
        true,
    );
    h.update(|_, _| {});
    h
}

fn buttons(h: &Harness<CardState>) -> Vec<(String, bool)> {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["role"] == "button")
        .map(|n| {
            let label = n["name"].as_str().unwrap_or_default().to_owned();
            let disabled = n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "disabled"));
            (label, disabled)
        })
        .collect()
}

/// The texts of the `listitem`s inside the list named `label` (`<ul aria-label=...>`).
fn list_items(h: &Harness<CardState>, label: &str) -> Vec<String> {
    let Some(list) = h.elements().into_iter().find(|e| e.role == "list" && e.label.as_deref() == Some(label)) else {
        return Vec::new();
    };
    h.elements()
        .into_iter()
        .filter(|e| e.role == "listitem" && e.path.starts_with(&list.path) && e.path != list.path)
        .filter_map(|e| e.text)
        .collect()
}

fn all_text(h: &Harness<CardState>) -> String {
    h.elements().into_iter().filter_map(|e| e.text.clone().or(e.label.clone())).collect::<Vec<_>>().join("\n")
}

/// ts: a pending summary announces progress and offers only Cancel
#[test]
fn a_pending_summary_announces_progress_and_offers_only_cancel() {
    let h = mount(
        ForkSummary {
            state: ForkSummaryState::Pending,
            after_message_id: "a1".to_owned(),
            instructions: Some("the parser bug".to_owned()),
            text: None,
            files: None,
            error: None,
        },
        ForkSummaryCardOptions::default(),
    );
    let region = h.by_role("region", "What happened after this point").expect("pending card region");
    assert_eq!(region.info.key.as_deref(), Some("fork-summary-a1"));
    // TS also asserts `aria-busy="true"`: the view sets `El::busy(true)` on this region, but
    // Rune's accessibility dump (`a11y/dump.rs`) does not list the busy state, so no harness seam
    // can read it back yet.
    let status = h.elements().into_iter().find(|e| e.role == "status").expect("status");
    assert_eq!(status.text.as_deref(), Some("Summarizing the original chat\u{2026}"));
    assert!(h.a11y().to_string().contains("\"live-polite\""), "pending status announces politely");
    assert!(all_text(&h).contains("Focus: the parser bug"));
    assert_eq!(buttons(&h), vec![("Cancel".to_owned(), false)]);
}

/// ts: a failed summary explains the error and offers Retry or Continue without summary
#[test]
fn a_failed_summary_explains_the_error_and_offers_retry_or_continue_without_summary() {
    let h = mount(
        ForkSummary {
            state: ForkSummaryState::Failed,
            after_message_id: "a1".to_owned(),
            instructions: None,
            text: None,
            files: None,
            error: Some("Summary cancelled.".to_owned()),
        },
        ForkSummaryCardOptions::default(),
    );
    let alert = h.elements().into_iter().find(|e| e.role == "alert").expect("alert");
    assert!(alert.text.as_deref().unwrap_or_default().starts_with("Summary cancelled."));
    assert_eq!(buttons(&h), vec![("Retry".to_owned(), false), ("Continue without summary".to_owned(), false)]);
}

/// ts: summary actions wait while one is in flight
#[test]
fn summary_actions_wait_while_one_is_in_flight() {
    for state in [ForkSummaryState::Pending, ForkSummaryState::Failed] {
        let h = mount(
            ForkSummary {
                state,
                after_message_id: "a1".to_owned(),
                instructions: None,
                text: None,
                files: None,
                error: None,
            },
            ForkSummaryCardOptions { busy: true, ..Default::default() },
        );
        let btns = buttons(&h);
        assert!(!btns.is_empty());
        assert!(btns.iter().all(|(_, disabled)| *disabled), "all buttons disabled while busy: {btns:?}");
    }
}

/// ts: a ready summary stays collapsed until opened, then shows its text and files
#[test]
fn a_ready_summary_stays_collapsed_until_opened_then_shows_its_text_and_files() {
    let summary = ForkSummary {
        state: ForkSummaryState::Ready,
        after_message_id: "a1".to_owned(),
        instructions: None,
        text: Some("Fixed **the parser**.".to_owned()),
        files: Some(ForkSummaryFiles { read: vec!["src/a.ts".to_owned()], modified: vec!["src/b.ts".to_owned()] }),
        error: None,
    };
    let collapsed = mount(summary.clone(), ForkSummaryCardOptions { open: false, ..Default::default() });
    let toggle = collapsed.by_role("button", "What happened after this point").expect("toggle button");
    assert_eq!(toggle.info.expanded, Some(false));
    let collapsed_text = all_text(&collapsed);
    assert!(!collapsed_text.contains("the parser"));
    assert!(!collapsed_text.contains("src/a.ts"));

    let open = mount(summary, ForkSummaryCardOptions { open: true, ..Default::default() });
    let toggle_open = open.by_role("button", "What happened after this point").expect("toggle button");
    assert_eq!(toggle_open.info.expanded, Some(true));
    let open_text = all_text(&open);
    // `<strong>the parser</strong>`: the body is rendered markdown, so the emphasis markers are
    // consumed and the bold run is its own span.
    assert!(open_text.contains("the parser"), "markdown body rendered: {open_text}");
    assert!(!open_text.contains("**"), "markdown emphasis is rendered, not shown raw: {open_text}");
    assert_eq!(list_items(&open, "Read files"), vec!["src/a.ts".to_owned()]);
    assert_eq!(list_items(&open, "Modified files"), vec!["src/b.ts".to_owned()]);
}

/// ts: a ready summary without files lists none
#[test]
fn a_ready_summary_without_files_lists_none() {
    let open = mount(
        ForkSummary {
            state: ForkSummaryState::Ready,
            after_message_id: "a1".to_owned(),
            instructions: None,
            text: Some("Nothing changed.".to_owned()),
            files: None,
            error: None,
        },
        ForkSummaryCardOptions { open: true, ..Default::default() },
    );
    assert!(open.by_role("list", "Read files").is_none());
    assert!(open.by_role("list", "Modified files").is_none());
}
