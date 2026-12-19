//! Copy selection or view as image (`renderer/design/copy-image.ts`, S194, S209).
//!
//! Computes the clipped on-screen rectangle for the selected nodes (or the whole canvas when
//! nothing is selected) and reference-counts the `data-design-capturing` chrome-hiding state
//! across concurrent copies.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

/// On-screen rectangle (`DOMRect` equivalent).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    /// Left X coordinate.
    pub x: f64,
    /// Top Y coordinate.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl ScreenRect {
    /// Constructs a new `ScreenRect`.
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    /// Left edge (`x`).
    pub fn left(self) -> f64 {
        self.x
    }

    /// Top edge (`y`).
    pub fn top(self) -> f64 {
        self.y
    }

    /// Right edge (`x + width`).
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    /// Bottom edge (`y + height`).
    pub fn bottom(self) -> f64 {
        self.y + self.height
    }
}

/// Clipped capture area computed by [`copy_image_rect`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CopyImageArea {
    /// On-screen capture rectangle.
    pub rect: ScreenRect,
    /// True when part of the selection fell outside the canvas bounds and was clipped.
    pub clipped: bool,
}

/// The selection's on-screen union clipped to the canvas, or the whole canvas when `selected` is
/// empty; `None` when the selection lies completely off screen (`copyImageRect`).
pub fn copy_image_rect(canvas: ScreenRect, selected: &[ScreenRect]) -> Option<CopyImageArea> {
    let Some(first) = selected.first() else {
        return Some(CopyImageArea { rect: canvas, clipped: false });
    };
    let mut left = first.left();
    let mut top = first.top();
    let mut right = first.right();
    let mut bottom = first.bottom();
    for box_rect in &selected[1..] {
        left = left.min(box_rect.left());
        top = top.min(box_rect.top());
        right = right.max(box_rect.right());
        bottom = bottom.max(box_rect.bottom());
    }
    let x0 = left.max(canvas.left());
    let y0 = top.max(canvas.top());
    let x1 = right.min(canvas.right());
    let y1 = bottom.min(canvas.bottom());
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let clipped = x0 != left || y0 != top || x1 != right || y1 != bottom;
    Some(CopyImageArea { rect: ScreenRect::new(x0, y0, x1 - x0, y1 - y0), clipped })
}

/// Outcome of [`copy_canvas_image`] (`"copied" | "clipped" | "off-screen" | "failed"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyImageOutcome {
    /// Copied completely without clipping.
    Copied,
    /// Copied the visible clipped portion of the selection.
    Clipped,
    /// Nothing of the selection was on screen.
    OffScreen,
    /// Host copy failed or returned an error.
    Failed,
}

/// Reply returned by the host `copyDesignImage` API.
#[derive(Debug, Clone, PartialEq)]
pub enum CopyDesignImageReply {
    /// Capture succeeded with the given image dimensions.
    Ok {
        /// Captured width.
        width: f64,
        /// Captured height.
        height: f64,
    },
    /// Capture refused or unavailable.
    Error(String),
}

/// A rendered node on the canvas board, matched directly by its raw `id` (never by CSS selector
/// interpolation, S209).
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasNodeBox {
    /// Raw `data-id` string.
    pub id: String,
    /// Node bounding box on screen.
    pub rect: ScreenRect,
}

/// Snapshot of the canvas region and its rendered node boxes.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasCaptureBoard {
    /// Bounding box of the `.studio-canvas` container.
    pub canvas_rect: ScreenRect,
    /// Rendered `.react-flow__node` elements on the canvas.
    pub nodes: Vec<CanvasNodeBox>,
}

/// Tracks active overlapping captures and whether `html[data-design-capturing]` is set.
#[derive(Debug, Default)]
pub struct CaptureChromeState {
    active: AtomicUsize,
}

impl CaptureChromeState {
    /// Creates an idle capture state.
    pub const fn new() -> Self {
        Self { active: AtomicUsize::new(0) }
    }

    /// True while at least one capture is in flight (`data-design-capturing` present).
    pub fn is_capturing(&self) -> bool {
        self.active.load(Ordering::SeqCst) > 0
    }

    /// Enters a capture, returning an RAII guard that decrements the counter even on early exit.
    pub fn enter(&self) -> CaptureChromeGuard<'_> {
        self.active.fetch_add(1, Ordering::SeqCst);
        CaptureChromeGuard { state: self }
    }
}

/// RAII guard keeping `data-design-capturing` active until dropped.
pub struct CaptureChromeGuard<'a> {
    state: &'a CaptureChromeState,
}

impl Drop for CaptureChromeGuard<'_> {
    fn drop(&mut self) {
        self.state.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Copies the canvas or selected nodes (`copyCanvasImage`).
///
/// Looks up nodes by exact string equality on `id` (never via a CSS selector, S209), sets
/// `data-design-capturing` via `chrome` before invoking `next_frame` and `copy_image`, and clears
/// it once the last overlapping copy finishes.
pub fn copy_canvas_image<FNext, FCopy>(
    board: &CanvasCaptureBoard,
    selected_ids: &[&str],
    chrome: &CaptureChromeState,
    mut next_frame: FNext,
    mut copy_image: FCopy,
) -> CopyImageOutcome
where
    FNext: FnMut(),
    FCopy: FnMut(ScreenRect) -> Result<CopyDesignImageReply, String>,
{
    let wanted: HashSet<&str> = selected_ids.iter().copied().collect();
    let matched: Vec<ScreenRect> =
        board.nodes.iter().filter(|node| wanted.contains(node.id.as_str())).map(|node| node.rect).collect();
    if !wanted.is_empty() && matched.is_empty() {
        return CopyImageOutcome::OffScreen;
    }
    let Some(area) = copy_image_rect(board.canvas_rect, &matched) else {
        return CopyImageOutcome::OffScreen;
    };
    let _guard = chrome.enter();
    next_frame();
    match copy_image(area.rect) {
        Ok(CopyDesignImageReply::Ok { .. }) => {
            if area.clipped {
                CopyImageOutcome::Clipped
            } else {
                CopyImageOutcome::Copied
            }
        }
        Ok(CopyDesignImageReply::Error(_)) | Err(_) => CopyImageOutcome::Failed,
    }
}
