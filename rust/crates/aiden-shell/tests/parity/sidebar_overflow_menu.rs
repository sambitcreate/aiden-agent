//! port-of: renderer/components/sidebar/sidebar-overflow-menu.test.ts

use aiden_shell::overflow::{OverflowAlign, OverflowPlacement, TriggerRect, overflow_menu_placement};

// A 260 pt sidebar in an 800 pt-tall window; row triggers are 28 pt tall and end 20 pt inside it.
const VIEWPORT: f32 = 800.0;
const SIDEBAR_RIGHT: f32 = 260.0;

fn trigger(top: f32) -> TriggerRect {
    TriggerRect { top, bottom: top + 28.0, right: 240.0 }
}

/// ts: a menu opened in the top half grows downward from the trigger, just past the sidebar's edge
#[test]
fn a_menu_opened_in_the_top_half_grows_downward() {
    assert_eq!(
        overflow_menu_placement(trigger(100.0), SIDEBAR_RIGHT, VIEWPORT),
        // From the trigger's top to 8 pt above the window's bottom.
        OverflowPlacement { side_offset: 28.0, align: OverflowAlign::Start, align_offset: 0.0, max_height: 692.0 }
    );
}

/// ts: a menu opened in the bottom half grows upward from the trigger's bottom
#[test]
fn a_menu_opened_in_the_bottom_half_grows_upward() {
    assert_eq!(
        overflow_menu_placement(trigger(600.0), SIDEBAR_RIGHT, VIEWPORT),
        OverflowPlacement { side_offset: 28.0, align: OverflowAlign::End, align_offset: 0.0, max_height: 620.0 }
    );
}

/// ts: a trigger scrolled partly above the window keeps the menu 8px inside it
#[test]
fn a_trigger_scrolled_above_keeps_the_menu_inside() {
    assert_eq!(
        overflow_menu_placement(trigger(-10.0), SIDEBAR_RIGHT, VIEWPORT),
        OverflowPlacement { side_offset: 28.0, align: OverflowAlign::Start, align_offset: 18.0, max_height: 784.0 }
    );
}

/// ts: a trigger scrolled partly below the window keeps the menu 8px inside it
#[test]
fn a_trigger_scrolled_below_keeps_the_menu_inside() {
    assert_eq!(
        overflow_menu_placement(trigger(790.0), SIDEBAR_RIGHT, VIEWPORT),
        OverflowPlacement { side_offset: 28.0, align: OverflowAlign::End, align_offset: 26.0, max_height: 784.0 }
    );
}

/// ts: a trigger at the sidebar's edge still leaves an 8px gap, and a tiny window keeps a usable height
#[test]
fn a_trigger_at_the_edge_keeps_a_gap_and_a_tiny_window_a_height() {
    let edge = TriggerRect { top: 100.0, bottom: 128.0, right: 260.0 };
    assert_eq!(overflow_menu_placement(edge, SIDEBAR_RIGHT, VIEWPORT).side_offset, 8.0);
    let top = TriggerRect { top: 0.0, bottom: 28.0, right: 240.0 };
    assert_eq!(overflow_menu_placement(top, SIDEBAR_RIGHT, 10.0).max_height, 1.0);
}
