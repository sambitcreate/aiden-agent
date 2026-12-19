//! port-of: renderer/lib/environment-panel-layout.test.ts
//!
//! The design canvas cases of the same file are in `aiden-feature-design-mode`'s parity tests.

use aiden_shell_core::environment_layout::{
    BOT_PANEL_WIDTH_BOUNDS, ChatCardInset, DEFAULT_PANEL_WIDTH, ENVIRONMENT_PANEL_WIDTH_BOUNDS as WORKSPACE,
    EnvironmentPanelLayout, INLINE_MIN_CONTAINER_WIDTH, MAX_PANEL_WIDTH, MIN_CONVERSATION_WIDTH,
    MIN_DOCKED_CHAT_COLUMN_WIDTH, MIN_PANEL_WIDTH, PANEL_EDGE_GUTTER, QuickViewPlacement, SURFACE_GAP,
    clamp_environment_panel_width, resolve_chat_card_inset, resolve_environment_panel_layout,
    resolve_environment_panel_resize_bounds, resolve_quick_view_layout, stored_workbench_width,
};
use pretty_assertions::assert_eq;

const COMPACT_TABS_BREAKPOINT: f64 = 620.0;

fn workspace(preferred: f64, container: f64) -> EnvironmentPanelLayout {
    resolve_environment_panel_layout(preferred, container, WORKSPACE)
}

const fn inline(width: f64) -> EnvironmentPanelLayout {
    EnvironmentPanelLayout { width, inline: true }
}

const fn floating(width: f64) -> EnvironmentPanelLayout {
    EnvironmentPanelLayout { width, inline: false }
}

/// ts: inline requires the minimum panel beside the conversation floor
#[test]
fn inline_requires_the_minimum_panel_beside_the_conversation_floor() {
    assert_eq!(MIN_PANEL_WIDTH + MIN_CONVERSATION_WIDTH, 1040.0);
    assert_eq!(INLINE_MIN_CONTAINER_WIDTH, 1040.0);
}

/// ts: clamps panel width into the saved range and container gutter
#[test]
fn clamps_panel_width_into_the_saved_range_and_container_gutter() {
    let clamp = |value, container| clamp_environment_panel_width(value, container, WORKSPACE);
    assert_eq!(clamp(DEFAULT_PANEL_WIDTH, 2000.0), DEFAULT_PANEL_WIDTH);
    assert_eq!(clamp(100.0, 2000.0), MIN_PANEL_WIDTH);
    assert_eq!(clamp(900.0, 2000.0), MAX_PANEL_WIDTH);
    assert_eq!(clamp(DEFAULT_PANEL_WIDTH, 500.0), 456.0);
}

/// ts: resolves the exact narrow overlay matrix
#[test]
fn resolves_the_exact_narrow_overlay_matrix() {
    for (container, expected) in [(320.0, 276.0), (390.0, 346.0), (400.0, 356.0), (500.0, 456.0), (520.0, 476.0)] {
        assert_eq!(workspace(DEFAULT_PANEL_WIDTH, container), floating(expected));
        assert_eq!(expected, container - PANEL_EDGE_GUTTER);
        assert!(expected < COMPACT_TABS_BREAKPOINT);
    }
}

/// ts: keeps icon-only and Subagents compact breakpoints exact at their boundaries
#[test]
fn keeps_icon_only_and_subagents_compact_breakpoints_exact_at_their_boundaries() {
    // Both breakpoints are 620 px.
    let boundary = PANEL_EDGE_GUTTER + COMPACT_TABS_BREAKPOINT;
    assert_eq!(workspace(MAX_PANEL_WIDTH, boundary), floating(COMPACT_TABS_BREAKPOINT));
    assert!(workspace(MAX_PANEL_WIDTH, boundary - 1.0).width < COMPACT_TABS_BREAKPOINT);
}

/// ts: stays inline by shrinking a wide preferred width before overlaying
#[test]
fn stays_inline_by_shrinking_a_wide_preferred_width_before_overlaying() {
    assert_eq!(workspace(720.0, 1100.0), inline(540.0));
}

/// ts: uses the preferred width when side-by-side already fits
#[test]
fn uses_the_preferred_width_when_side_by_side_already_fits() {
    assert_eq!(workspace(DEFAULT_PANEL_WIDTH, 1200.0), inline(DEFAULT_PANEL_WIDTH));
}

/// ts: overlays only when even the minimum panel cannot leave a usable chat column
#[test]
fn overlays_only_when_even_the_minimum_panel_cannot_leave_a_usable_chat_column() {
    assert_eq!(workspace(DEFAULT_PANEL_WIDTH, 700.0), floating(DEFAULT_PANEL_WIDTH));
    assert_eq!(workspace(MIN_PANEL_WIDTH, INLINE_MIN_CONTAINER_WIDTH - 1.0), floating(MIN_PANEL_WIDTH));
    assert_eq!(workspace(DEFAULT_PANEL_WIDTH, 1039.0), floating(DEFAULT_PANEL_WIDTH));
    assert_eq!(workspace(MIN_PANEL_WIDTH, INLINE_MIN_CONTAINER_WIDTH), inline(MIN_PANEL_WIDTH));
}

/// ts: shrinks exactly to the minimum panel at the inline threshold
#[test]
fn shrinks_exactly_to_the_minimum_panel_at_the_inline_threshold() {
    assert_eq!(workspace(DEFAULT_PANEL_WIDTH, INLINE_MIN_CONTAINER_WIDTH), inline(MIN_PANEL_WIDTH));
}

/// ts: places Quick View beside Environment when the measured workbench fits both
#[test]
fn places_quick_view_beside_environment_when_the_measured_workbench_fits_both() {
    assert_eq!(
        resolve_quick_view_layout(1200.0, true, 560.0, true),
        QuickViewPlacement { width: 380.0, right: 572.0, alongside_tools: true }
    );
    assert_eq!(
        resolve_quick_view_layout(1040.0, true, 480.0, true),
        QuickViewPlacement { width: 380.0, right: 492.0, alongside_tools: true }
    );
}

/// ts: preserves detached Quick View geometry for automatic narrow stacking
#[test]
fn preserves_detached_quick_view_geometry_for_automatic_narrow_stacking() {
    assert_eq!(
        resolve_quick_view_layout(700.0, true, 560.0, false),
        QuickViewPlacement { width: 380.0, right: 12.0, alongside_tools: false }
    );
    assert_eq!(
        resolve_quick_view_layout(390.0, true, 346.0, false),
        QuickViewPlacement { width: 366.0, right: 12.0, alongside_tools: false }
    );
}

/// ts: reports only achievable keyboard resize bounds
#[test]
fn reports_only_achievable_keyboard_resize_bounds() {
    let bounds = |container, inline| resolve_environment_panel_resize_bounds(container, inline, WORKSPACE);
    assert_eq!(bounds(1040.0, true), (480.0, 480.0));
    assert_eq!(bounds(1200.0, true), (480.0, 640.0));
    assert_eq!(bounds(700.0, false), (480.0, 656.0));
}

const COLUMN: f64 = 832.0;
const GUTTER: f64 = 72.0;
/// Quick View's right offset plus its width.
const CARD: f64 = 12.0 + 380.0;

fn inset(chat_width: f64, max_column_width: f64) -> f64 {
    resolve_chat_card_inset(ChatCardInset {
        chat_width,
        max_column_width,
        card_inset: CARD,
        content_gutter: GUTTER,
        gap: SURFACE_GAP,
        min_column_width: MIN_DOCKED_CHAT_COLUMN_WIDTH,
    })
}

/// The `(left, width)` the column gets for an inset: centered in what is left, at most its maximum.
fn docked_column(chat_width: f64, inset: f64) -> (f64, f64) {
    (((chat_width - inset - COLUMN) / 2.0).max(0.0), COLUMN.min(chat_width - inset))
}

fn content_clears(chat_width: f64, inset: f64) -> bool {
    let (left, width) = docked_column(chat_width, inset);
    left + width - GUTTER + SURFACE_GAP <= chat_width - CARD
}

/// ts: Quick View leaves a wide chat centered
#[test]
fn quick_view_leaves_a_wide_chat_centered() {
    assert_eq!(inset(2200.0, COLUMN), 0.0);
}

/// ts: on a narrower window the chat moves left only as far as the card needs
#[test]
fn on_a_narrower_window_the_chat_moves_left_only_as_far_as_the_card_needs() {
    for chat_width in [1400.0, 1300.0, 1250.0] {
        let inset = inset(chat_width, COLUMN);
        assert!(inset > 0.0, "docks at {chat_width}");
        assert!(content_clears(chat_width, inset), "content clears the card at {chat_width}");
        assert!(!content_clears(chat_width, inset - 2.0), "no further than needed at {chat_width}");
        // Still full width: it moved, it did not narrow.
        assert_eq!(docked_column(chat_width, inset).1, COLUMN);
    }
}

/// ts: the chat narrows only after reaching the left edge, then the card floats again
#[test]
fn the_chat_narrows_only_after_reaching_the_left_edge_then_the_card_floats_again() {
    let narrowing = 1100.0;
    let docked = inset(narrowing, COLUMN);
    let (left, width) = docked_column(narrowing, docked);
    assert_eq!(left, 0.0);
    assert!((MIN_DOCKED_CHAT_COLUMN_WIDTH..COLUMN).contains(&width));
    assert!(content_clears(narrowing, docked));
    // Too narrow to dock without crushing the chat: nothing moves and Quick View floats over it.
    assert_eq!(inset(860.0, COLUMN), 0.0);
}

/// ts: a full-width chat keeps its content clear of the card
#[test]
fn a_full_width_chat_keeps_its_content_clear_of_the_card() {
    let inset = inset(1300.0, f64::INFINITY);
    assert_eq!(inset, CARD + SURFACE_GAP - GUTTER);
    assert_eq!(1300.0 - inset - GUTTER + SURFACE_GAP, 1300.0 - CARD);
}

/// ts: a saved workbench width is used only when it is a number inside the saved range
#[test]
fn a_saved_workbench_width_is_used_only_when_it_is_a_number_inside_the_saved_range() {
    for (stored, width) in [
        (None, 560.0),
        (Some("600"), 600.0),
        (Some("480"), 480.0),
        (Some("720"), 720.0),
        (Some("479"), 560.0),
        (Some("721"), 560.0),
        (Some(""), 560.0),
        (Some("wide"), 560.0),
        (Some("Infinity"), 560.0),
    ] {
        assert_eq!(stored_workbench_width(stored, WORKSPACE), width, "{stored:?}");
    }
}

/// ts: the Bot panel sits beside the chat on a 1280px window with the sidebar open, where the workspace panel floats
#[test]
fn the_bot_panel_sits_beside_the_chat_where_the_workspace_panel_floats() {
    // A 1280px window less the 272px sidebar.
    let chat_area = 1008.0;
    assert!(!workspace(DEFAULT_PANEL_WIDTH, chat_area).inline);
    let bot = |preferred| resolve_environment_panel_layout(preferred, chat_area, BOT_PANEL_WIDTH_BOUNDS);
    assert_eq!(bot(BOT_PANEL_WIDTH_BOUNDS.default), inline(BOT_PANEL_WIDTH_BOUNDS.default));
    assert!(chat_area - BOT_PANEL_WIDTH_BOUNDS.default >= MIN_CONVERSATION_WIDTH);
    // A wide saved width shrinks to leave that column rather than floating.
    assert_eq!(bot(MAX_PANEL_WIDTH), inline(chat_area - MIN_CONVERSATION_WIDTH));
}

/// ts: the Bot panel floats only where the workspace panel would float too
#[test]
fn the_bot_panel_floats_only_where_the_workspace_panel_would_float_too() {
    let bot =
        |container| resolve_environment_panel_layout(BOT_PANEL_WIDTH_BOUNDS.default, container, BOT_PANEL_WIDTH_BOUNDS);
    for container in (300..=1800).step_by(10).map(f64::from) {
        if bot(container).inline {
            assert!(container - bot(container).width >= MIN_CONVERSATION_WIDTH, "at {container}px");
        } else {
            assert!(!workspace(DEFAULT_PANEL_WIDTH, container).inline, "at {container}px");
        }
    }
    assert!(!bot(900.0).inline);
}

/// ts: a saved Bot panel width narrower than the workspace's range survives, and its resize stops at its own minimum
#[test]
fn a_saved_bot_panel_width_survives_and_its_resize_stops_at_its_own_minimum() {
    assert_eq!(stored_workbench_width(Some("420"), BOT_PANEL_WIDTH_BOUNDS), 420.0);
    assert_eq!(stored_workbench_width(Some("420"), WORKSPACE), DEFAULT_PANEL_WIDTH);
    assert_eq!(stored_workbench_width(None, BOT_PANEL_WIDTH_BOUNDS), BOT_PANEL_WIDTH_BOUNDS.default);
    assert_eq!(
        resolve_environment_panel_resize_bounds(1600.0, true, BOT_PANEL_WIDTH_BOUNDS),
        (BOT_PANEL_WIDTH_BOUNDS.min, MAX_PANEL_WIDTH)
    );
}
