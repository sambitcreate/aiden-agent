//! port-of: renderer/lib/environment-panel-layout.test.ts
//!
//! The design canvas cases; the workspace, Bot and Quick View ones are in `aiden-shell-core`.

use aiden_feature_design_mode::panels::layout::{
    DESIGN_CANVAS_MIN_WIDTH, DESIGN_CHAT_MAX_WIDTH, DESIGN_CHAT_MIN_WIDTH, DESIGN_SPLIT_MIN_WIDTH, DesignCanvasLayout,
    DesignEntryAction, DesignLayoutMode, design_chat_max_width, resolve_design_canvas_layout,
    resolve_design_entry_action,
};

const fn split(chat_width: f32, canvas_width: f32) -> DesignCanvasLayout {
    DesignCanvasLayout { mode: DesignLayoutMode::Split, chat_width, canvas_width }
}

const fn stacked(width: f32) -> DesignCanvasLayout {
    DesignCanvasLayout { mode: DesignLayoutMode::Stacked, chat_width: width, canvas_width: width }
}

/// ts: design mode gives the chat its preferred width and the canvas the rest
#[test]
fn design_mode_gives_the_chat_its_preferred_width_and_the_canvas_the_rest() {
    assert_eq!(resolve_design_canvas_layout(None, 1400.0), split(420.0, 980.0));
    assert_eq!(resolve_design_canvas_layout(Some(300.0), 1400.0).chat_width, 360.0);
    assert_eq!(resolve_design_canvas_layout(Some(900.0), 1400.0), split(560.0, 840.0));
    assert_eq!(resolve_design_canvas_layout(Some(f32::NAN), 1400.0).chat_width, 420.0);
    assert_eq!(resolve_design_canvas_layout(Some(f32::INFINITY), 1400.0).chat_width, 420.0);
}

/// ts: the design chat gives way to the 320 px canvas minimum before the two stack
#[test]
fn the_design_chat_gives_way_to_the_canvas_minimum_before_the_two_stack() {
    assert_eq!(resolve_design_canvas_layout(Some(560.0), 740.0), split(420.0, 320.0));
    assert_eq!(resolve_design_canvas_layout(Some(420.0), 680.0), split(360.0, 320.0));
}

/// ts: below 680 px of content the chat and canvas stack, each at the full width
#[test]
fn below_680_px_the_chat_and_canvas_stack_each_at_the_full_width() {
    assert_eq!(resolve_design_canvas_layout(Some(420.0), 679.0), stacked(679.0));
    assert_eq!(resolve_design_canvas_layout(Some(420.0), 300.0), stacked(300.0));
    assert_eq!(resolve_design_canvas_layout(Some(420.0), f32::NAN).mode, DesignLayoutMode::Stacked);
}

/// ts: a split design layout always fills the container and respects both minimums
#[test]
fn a_split_design_layout_always_fills_the_container_and_respects_both_minimums() {
    let mut container = DESIGN_SPLIT_MIN_WIDTH;
    while container <= 2400.0 {
        for preferred in [360.0, 420.0, 560.0] {
            let at = format!("{preferred}@{container}");
            let layout = resolve_design_canvas_layout(Some(preferred), container);
            assert_eq!(layout.mode, DesignLayoutMode::Split, "{at}");
            assert_eq!(layout.chat_width + layout.canvas_width, container, "{at}");
            assert!((DESIGN_CHAT_MIN_WIDTH..=DESIGN_CHAT_MAX_WIDTH).contains(&layout.chat_width), "{at}");
            assert!(layout.canvas_width >= DESIGN_CANVAS_MIN_WIDTH, "{at}");
            assert!(layout.chat_width <= preferred, "{at}");
            assert!(layout.chat_width <= design_chat_max_width(container), "{at}");
        }
        container += 37.0;
    }
}

/// ts: a person's entry collapses the sidebar only when that makes room, and widens only when it can work
#[test]
fn an_entry_collapses_the_sidebar_only_when_that_makes_room_and_widens_only_when_it_can_work() {
    for (container, sidebar, can_widen, action) in [
        // Already fits: nothing changes, even with the sidebar open.
        (728.0, 272.0, true, DesignEntryAction::None),
        (680.0, 272.0, true, DesignEntryAction::None),
        // 900 px window, sidebar open: 628 px stacks, 900 without the sidebar splits.
        (628.0, 272.0, true, DesignEntryAction::CollapseSidebar),
        // 640 px window: collapsing is not enough, so widen when the display allows it.
        (368.0, 272.0, true, DesignEntryAction::WidenWindow),
        (640.0, 0.0, true, DesignEntryAction::WidenWindow),
        // Widening cannot work (full screen, maximized, small display): stay stacked.
        (640.0, 0.0, false, DesignEntryAction::None),
    ] {
        assert_eq!(resolve_design_entry_action(container, sidebar, can_widen), action, "{container}+{sidebar}");
    }
}
