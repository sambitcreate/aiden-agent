//! Where a sidebar overflow menu opens (TS `renderer/components/sidebar/sidebar-overflow-menu.tsx`):
//! to the right of the sidebar, growing away from the nearer window edge, kept 8 pt inside the
//! window and scrolling when it would not fit.

use rune::{Align, El, Side};

/// The window margin the menu keeps.
pub const VIEWPORT_PADDING: f32 = 8.0;

/// The trigger's box, in window points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerRect {
    pub top: f32,
    pub bottom: f32,
    pub right: f32,
}

impl TriggerRect {
    /// From a Rune layout rect `[x, y, w, h]`.
    pub fn from_layout(rect: [f32; 4]) -> Self {
        Self { top: rect[1], bottom: rect[1] + rect[3], right: rect[0] + rect[2] }
    }
}

/// Which edge of the trigger the menu grows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowAlign {
    /// Downward from the trigger's top.
    Start,
    /// Upward from the trigger's bottom.
    End,
}

/// TS `OverflowMenuPlacement`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverflowPlacement {
    /// From the trigger's right edge to just past the sidebar's right edge.
    pub side_offset: f32,
    pub align: OverflowAlign,
    /// How far the menu's anchored edge moves back inside the window.
    pub align_offset: f32,
    pub max_height: f32,
}

/// TS `overflowMenuPlacement`.
pub fn overflow_menu_placement(trigger: TriggerRect, sidebar_right: f32, viewport_height: f32) -> OverflowPlacement {
    let align = if trigger.bottom > viewport_height / 2.0 { OverflowAlign::End } else { OverflowAlign::Start };
    let align_offset = match align {
        OverflowAlign::End => (trigger.bottom - (viewport_height - VIEWPORT_PADDING)).max(0.0),
        OverflowAlign::Start => (VIEWPORT_PADDING - trigger.top).max(0.0),
    };
    let content_edge = match align {
        OverflowAlign::End => trigger.bottom - align_offset,
        OverflowAlign::Start => trigger.top + align_offset,
    };
    let room = match align {
        OverflowAlign::End => content_edge - VIEWPORT_PADDING,
        OverflowAlign::Start => viewport_height - content_edge - VIEWPORT_PADDING,
    };
    OverflowPlacement {
        side_offset: ((sidebar_right - trigger.right).ceil() + 8.0).max(8.0),
        align,
        align_offset,
        max_height: room.floor().max(1.0),
    }
}

/// Places a menu built anchored to `trigger_key` per `placement`: beside the trigger on the right,
/// its top (or bottom) on the trigger's, at most `max_height` tall. Rune keeps it 8 pt inside the
/// window, which is what `align_offset` does on the web.
pub fn place_overflow_menu(menu: El, trigger_key: &str, placement: OverflowPlacement) -> El {
    let align = match placement.align {
        OverflowAlign::Start => Align::Start,
        OverflowAlign::End => Align::End,
    };
    menu.anchored(trigger_key.to_owned(), Side::Right, align, placement.side_offset).max_h(placement.max_height)
}
