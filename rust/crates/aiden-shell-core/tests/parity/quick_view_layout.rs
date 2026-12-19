//! port-of: renderer/lib/quick-view-layout.test.ts

use std::collections::BTreeSet;

use aiden_shell_core::quick_view_layout::QuickViewSectionId::{self, Changes, Context, Environment, Subagents};
use aiden_shell_core::quick_view_layout::{
    QuickViewLayout, QuickViewVisibility, drag_target_index, quick_view_visible_sections,
};
use pretty_assertions::assert_eq;

fn layout(order: [QuickViewSectionId; 4]) -> QuickViewLayout {
    QuickViewLayout { order: order.to_vec(), expanded: BTreeSet::new() }
}

/// ts: missing or corrupt storage falls back to the default layout
#[test]
fn missing_or_corrupt_storage_falls_back_to_the_default_layout() {
    let default = layout([Environment, Changes, Context, Subagents]);
    for raw in [None, Some("{not json"), Some("\"a string\"")] {
        assert_eq!(QuickViewLayout::parse(raw), default);
    }
}

/// ts: unknown ids are dropped, duplicates collapse, and missing sections are appended
#[test]
fn unknown_ids_are_dropped_duplicates_collapse_and_missing_sections_are_appended() {
    let raw = r#"{"order":["changes","mcp","changes"],"expanded":{"changes":true,"mcp":true}}"#;
    let parsed = QuickViewLayout::parse(Some(raw));
    assert_eq!(parsed.order, [Changes, Environment, Context, Subagents]);
    assert_eq!(parsed.expanded, BTreeSet::from([Changes]));
}

/// ts: a saved layout round-trips
#[test]
fn a_saved_layout_round_trips() {
    let saved = QuickViewLayout {
        expanded: BTreeSet::from([Environment]),
        ..layout([Context, Environment, Changes, Subagents])
    };
    assert_eq!(QuickViewLayout::parse(Some(&saved.serialize())), saved);
}

const VISIBLE: [QuickViewSectionId; 3] = [Environment, Changes, Context];

/// ts: moving within visible sections keeps a hidden section's place
#[test]
fn moving_within_visible_sections_keeps_a_hidden_sections_place() {
    let next = layout([Environment, Changes, Subagents, Context]).move_section(Context, 0, &VISIBLE);
    assert_eq!(next.order, [Context, Environment, Changes, Subagents]);
}

/// ts: a hidden section at the front stays at the front when visible cards reorder
#[test]
fn a_hidden_section_at_the_front_stays_at_the_front_when_visible_cards_reorder() {
    let next = layout([Subagents, Environment, Changes, Context]).move_section(Context, 0, &VISIBLE);
    assert_eq!(next.order, [Subagents, Context, Environment, Changes]);
}

/// ts: a hidden section in the middle stays after the visible card it followed
#[test]
fn a_hidden_section_in_the_middle_stays_after_the_visible_card_it_followed() {
    let next = layout([Environment, Changes, Subagents, Context]).move_section(Environment, 2, &VISIBLE);
    assert_eq!(next.order, [Changes, Subagents, Context, Environment]);
}

/// ts: dropping a card at its own visible index leaves the order unchanged
#[test]
fn dropping_a_card_at_its_own_visible_index_leaves_the_order_unchanged() {
    let start = layout([Environment, Subagents, Changes, Context]);
    assert_eq!(start.move_section(Changes, 1, &VISIBLE).order, start.order);
}

/// ts: every section starts collapsed and opening one leaves the rest closed
#[test]
fn every_section_starts_collapsed_and_opening_one_leaves_the_rest_closed() {
    let mut layout = QuickViewLayout::default();
    assert_eq!(layout.expanded, BTreeSet::new());
    layout.toggle_expanded(Changes);
    assert_eq!(layout.expanded, BTreeSet::from([Changes]));
    layout.toggle_expanded(Changes);
    assert_eq!(layout.expanded, BTreeSet::new());
}

/// ts: a tall card dragged up passes a short card once its top edge crosses the short card's midpoint
#[test]
fn a_tall_card_dragged_up_passes_a_short_card_past_its_midpoint() {
    let rects = [(0.0, 80.0), (88.0, 160.0)];
    assert_eq!(drag_target_index(&rects, 1, -40.0), 1); // top at 48 > midpoint 40
    assert_eq!(drag_target_index(&rects, 1, -50.0), 0); // top at 38 < 40
}

/// ts: a card dragged down uses its bottom edge
#[test]
fn a_card_dragged_down_uses_its_bottom_edge() {
    let rects = [(0.0, 160.0), (168.0, 80.0), (256.0, 80.0)];
    assert_eq!(drag_target_index(&rects, 0, 40.0), 0); // bottom 200 < 208
    assert_eq!(drag_target_index(&rects, 0, 50.0), 1); // bottom 210 > 208
    assert_eq!(drag_target_index(&rects, 0, 500.0), 2);
}

const NOTHING_TO_SHOW: QuickViewVisibility = QuickViewVisibility {
    changes_visible: false,
    changes_held: false,
    changes_was_shown: false,
    has_context_pressure: false,
    subagents_enabled: true,
    subagent_run_count: 0,
};

fn visible_with(input: QuickViewVisibility) -> Vec<QuickViewSectionId> {
    quick_view_visible_sections(&[Subagents, Context, Changes, Environment], &input)
}

/// ts: Environment is the only card while nothing else has something to show
#[test]
fn environment_is_the_only_card_while_nothing_else_has_something_to_show() {
    assert_eq!(visible_with(NOTHING_TO_SHOW), [Environment]);
}

/// ts: visible cards keep the saved order
#[test]
fn visible_cards_keep_the_saved_order() {
    let all = QuickViewVisibility {
        changes_visible: true,
        has_context_pressure: true,
        subagent_run_count: 1,
        ..NOTHING_TO_SHOW
    };
    assert_eq!(visible_with(all), [Subagents, Context, Changes, Environment]);
}

/// ts: Context appears only once the chat has a context projection
#[test]
fn context_appears_only_once_the_chat_has_a_context_projection() {
    assert_eq!(
        visible_with(QuickViewVisibility { has_context_pressure: true, ..NOTHING_TO_SHOW }),
        [Context, Environment]
    );
}

/// ts: Subagents needs the feature enabled and at least one run in this chat
#[test]
fn subagents_needs_the_feature_enabled_and_at_least_one_run_in_this_chat() {
    let two = QuickViewVisibility { subagent_run_count: 2, ..NOTHING_TO_SHOW };
    assert_eq!(visible_with(two), [Subagents, Environment]);
    assert_eq!(visible_with(QuickViewVisibility { subagents_enabled: false, ..two }), [Environment]);
    assert_eq!(visible_with(NOTHING_TO_SHOW), [Environment]);
}

/// ts: Changes shows per its rule, and an open dialog or Git operation only keeps a card already shown
#[test]
fn an_open_dialog_or_git_operation_only_keeps_a_changes_card_already_shown() {
    let with = |changes_visible, changes_held, changes_was_shown| {
        visible_with(QuickViewVisibility { changes_visible, changes_held, changes_was_shown, ..NOTHING_TO_SHOW })
    };
    assert_eq!(with(true, false, false), [Changes, Environment]);
    // A commit that just cleaned the tree keeps the card that owns its dialog.
    assert_eq!(with(false, true, true), [Changes, Environment]);
    // Holding never brings in a card that was not on screen.
    assert_eq!(with(false, true, false), [Environment]);
    // Once the dialog closes and the operation ends, the lapsed rule removes it.
    assert_eq!(with(false, false, true), [Environment]);
}
