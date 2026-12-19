//! Window widening logic for entering design mode (`main/windows/design-window-core.ts`).

/// Target width (in logical pixels) when widening a narrow window for design mode.
pub const DESIGN_WIDEN_TARGET: i32 = 1280;

/// Window or display work-area rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rectangle {
    /// Left coordinate (may be negative on secondary displays).
    pub x: i32,
    /// Top coordinate.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

/// The parts of a desktop window that widening needs.
pub trait DesignWindow {
    /// Whether the window has been destroyed.
    fn is_destroyed(&self) -> bool;
    /// Whether the window is in full-screen mode.
    fn is_full_screen(&self) -> bool;
    /// Whether the window is maximized.
    fn is_maximized(&self) -> bool;
    /// Current outer bounds.
    fn get_bounds(&self) -> Rectangle;
    /// Resize and/or reposition the window.
    fn set_bounds(&mut self, bounds: Rectangle, animate: bool);
}

/// Options for [`widen_window_for_design`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WidenOptions {
    /// The person asked the system to reduce motion, so the resize is instant.
    pub reduce_motion: bool,
}

/// Outcome of [`widen_window_for_design`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidenResult {
    /// Whether the window was widened (or already met the criteria and resized).
    pub widened: bool,
}

/// Bounds for a window widened for design mode: as close to `target` as the display's work area
/// allows, sliding left only as far as it must to keep the right edge on screen. `None` when the
/// work area is narrower than the target, so widening could not make room anyway.
pub fn widened_bounds(current: Rectangle, work_area: Rectangle, target: i32) -> Option<Rectangle> {
    if work_area.width < target {
        return None;
    }
    let width = current.width.max(target);
    let max_x = work_area.x + work_area.width - width;
    let x = current.x.min(max_x).max(work_area.x);
    Some(Rectangle { x, y: current.y, width, height: current.height })
}

/// Whether asking to widen could make room for design mode: the window can be resized (not full
/// screen or maximized), is narrower than the target width, and its display's work area is at
/// least that wide.
pub fn can_widen_for_design(
    window: Option<&dyn DesignWindow>,
    work_area_for: impl Fn(Rectangle) -> Rectangle,
    target: i32,
) -> bool {
    let Some(window) = window else {
        return false;
    };
    if window.is_destroyed() || window.is_full_screen() || window.is_maximized() {
        return false;
    }
    let current = window.get_bounds();
    current.width < target && work_area_for(current).width >= target
}

/// Widen a window for design mode. A window that [`can_widen_for_design`] rules out keeps its
/// size and reports `widened: false`.
pub fn widen_window_for_design(
    window: Option<&mut dyn DesignWindow>,
    work_area_for: impl Fn(Rectangle) -> Rectangle,
    options: WidenOptions,
) -> WidenResult {
    let Some(window) = window else {
        return WidenResult { widened: false };
    };
    if !can_widen_for_design(Some(&*window), &work_area_for, DESIGN_WIDEN_TARGET) {
        return WidenResult { widened: false };
    }
    let current = window.get_bounds();
    let Some(next) = widened_bounds(current, work_area_for(current), DESIGN_WIDEN_TARGET) else {
        return WidenResult { widened: false };
    };
    if next.width != current.width || next.x != current.x {
        window.set_bounds(next, !options.reduce_motion);
    }
    WidenResult { widened: true }
}
