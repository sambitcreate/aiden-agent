//! A frame's resize handles: what a drag on one of its sides or corners makes of its box.

use aiden_design_core::app_frame::AppResizeMode;
use aiden_design_core::connectors::DesignPoint;
use aiden_design_core::schema::{DesignFrame, DesignFrameKind, design_min_box};

/// Active pointer resize tracking for a frame handle on the spatial canvas.
#[derive(Debug, Clone)]
pub(super) struct FrameResizeDragSession {
    pub(super) frame_id: String,
    start_w: f64,
    start_h: f64,
    /// Where the frame stood, for a handle on its left or top, and the smallest size of its kind.
    start: DesignPoint,
    min: (f64, f64),
    /// The frame keeps its shape at a corner: a page of the app, or component cards.
    keeps_shape: bool,
    grip: ResizeGrip,
}

/// Which handle of a frame is dragged. One on the left or the top also moves the frame, so its other
/// side stays where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeGrip {
    pub mode: AppResizeMode,
    pub left: bool,
    pub top: bool,
}

impl FrameResizeDragSession {
    pub(super) fn new(frame: &DesignFrame, grip: ResizeGrip) -> Self {
        Self {
            frame_id: frame.id.clone(),
            start_w: frame.w,
            start_h: frame.h,
            start: DesignPoint { x: frame.x, y: frame.y },
            min: design_min_box(frame.kind),
            keeps_shape: matches!(frame.kind, DesignFrameKind::App | DesignFrameKind::Component),
            grip,
        }
    }

    /// The frame's new place, when the handle moves it, and its new size.
    pub(super) fn target(&self, dx: f32, dy: f32, zoom: f64) -> (Option<DesignPoint>, (f64, f64)) {
        let (w, h) = self.size(dx, dy, zoom);
        let ResizeGrip { left, top, .. } = self.grip;
        let at = (left || top).then_some(DesignPoint {
            x: self.start.x + if left { self.start_w - w } else { 0.0 },
            y: self.start.y + if top { self.start_h - h } else { 0.0 },
        });
        (at, (w, h))
    }

    fn size(&self, dx: f32, dy: f32, zoom: f64) -> (f64, f64) {
        let ResizeGrip { mode, left, top } = self.grip;
        // A handle on the left or the top grows the frame against its axis.
        let grown = |by: f32, back: bool| if back { -f64::from(by) / zoom } else { f64::from(by) / zoom };
        let (w, h) = (self.start_w + grown(dx, left), self.start_h + grown(dy, top));
        let (w, h) = (w.max(self.min.0), h.max(self.min.1));
        match mode {
            AppResizeMode::Left | AppResizeMode::Right => (w, self.start_h),
            AppResizeMode::Top | AppResizeMode::Bottom => (self.start_w, h),
            AppResizeMode::Corner if self.keeps_shape && (left || top) => (w, w * self.start_h / self.start_w.max(1.0)),
            AppResizeMode::Corner => (w, h),
        }
    }
}
