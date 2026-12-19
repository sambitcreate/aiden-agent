//! Measurement dimension-line geometry (`renderer/design/measure-geometry.ts`).
//!
//! Pure and unit-free: Inspect passes screen boxes, the kept layer passes canvas boxes, and the
//! segment labels carry the page's CSS px gap values from `aiden_design_core::inspect_values::DesignGaps`.

use aiden_design_core::inspect_values::DesignGaps;
use aiden_design_core::schema::DesignRect;

use crate::canvas_core::comment_geometry::FrameScroll;

/// Axis-aligned rectangle defined by its four edges (`Box`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureBox {
    /// Left edge.
    pub left: f64,
    /// Top edge.
    pub top: f64,
    /// Right edge.
    pub right: f64,
    /// Bottom edge.
    pub bottom: f64,
}

impl MeasureBox {
    /// Constructs a box from top-left `(x, y)` and `(width, height)`.
    #[must_use]
    pub fn from_xywh(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { left: x, top: y, right: x + width, bottom: y + height }
    }

    /// Horizontal span (`right - left`).
    #[must_use]
    pub fn width(self) -> f64 {
        self.right - self.left
    }

    /// Vertical span (`bottom - top`).
    #[must_use]
    pub fn height(self) -> f64 {
        self.bottom - self.top
    }

    /// True when `(x, y)` lies on or inside this box.
    #[must_use]
    pub fn contains_point(self, x: f64, y: f64) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// Screen-to-page coordinate projection for a live frame's iframe page area (`frame-geometry.ts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageGeometry {
    /// Screen bounding box of the page body (below the frame header).
    pub body_rect: MeasureBox,
    /// Page viewport CSS width (maps to `body_rect.width()`).
    pub page_width: f64,
    /// Optional page viewport CSS height (maps to `body_rect.height()`).
    pub page_height: Option<f64>,
}

impl PageGeometry {
    /// Creates geometry from the iframe's bounding box and layout page width.
    #[must_use]
    pub fn new(body_rect: MeasureBox, page_width: f64) -> Option<Self> {
        if body_rect.width() <= 0.0 || body_rect.height() <= 0.0 || page_width <= 0.0 || !page_width.is_finite() {
            return None;
        }
        Some(Self { body_rect, page_width, page_height: None })
    }

    /// Creates geometry with both layout page width and height.
    #[must_use]
    pub fn with_page_height(body_rect: MeasureBox, page_width: f64, page_height: f64) -> Option<Self> {
        if page_height <= 0.0 || !page_height.is_finite() {
            return None;
        }
        let mut geom = Self::new(body_rect, page_width)?;
        geom.page_height = Some(page_height);
        Some(geom)
    }

    /// CSS px per screen px (`page_width / body_rect.width()`).
    #[must_use]
    pub fn factor(self) -> f64 {
        self.page_width / self.body_rect.width()
    }

    /// Maps a screen point `(client_x, client_y)` to page viewport CSS px, or `None` outside the body.
    #[must_use]
    pub fn page_point(self, client_x: f64, client_y: f64) -> Option<[f64; 2]> {
        if self.body_rect.width() <= 0.0
            || self.body_rect.height() <= 0.0
            || !self.body_rect.contains_point(client_x, client_y)
        {
            return None;
        }
        let factor = self.factor();
        Some([(client_x - self.body_rect.left) * factor, (client_y - self.body_rect.top) * factor])
    }

    /// Maps a page document rect (scroll included) into screen coordinates.
    #[must_use]
    pub fn screen_rect(self, page: &DesignRect, scroll: FrameScroll) -> Option<MeasureBox> {
        if self.page_width <= 0.0 || self.page_height.is_some_and(|h| h <= 0.0) {
            return None;
        }
        let scale = self.body_rect.width() / self.page_width;
        let left = self.body_rect.left + (page.x - scroll.x) * scale;
        let top = self.body_rect.top + (page.y - scroll.y) * scale;
        let width = page.w * scale;
        let height = page.h * scale;
        Some(MeasureBox { left, top, right: left + width, bottom: top + height })
    }
}

/// One horizontal or vertical dimension line segment (`MeasureSegment`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasureSegment {
    /// Start X coordinate.
    pub x: f64,
    /// Start Y coordinate.
    pub y: f64,
    /// Length along the segment axis.
    pub length: f64,
    /// True for a vertical segment, false for horizontal.
    pub vertical: bool,
    /// Numeric gap value displayed on the segment label (page px).
    pub value: i64,
}

fn across(from: f64, to: f64) -> (f64, f64) {
    (from.min(to), (to - from).abs())
}

fn band(start_a: f64, end_a: f64, start_b: f64, end_b: f64, fallback: f64) -> f64 {
    let start = start_a.max(start_b);
    let end = end_a.min(end_b);
    if end > start { (start + end) / 2.0 } else { fallback }
}

/// Computes dimension-line segments between `selected` and `target` (`measureSegments`).
pub fn measure_segments(selected: MeasureBox, target: MeasureBox, gaps: &DesignGaps) -> Vec<MeasureSegment> {
    let mid_x = (selected.left + selected.right) / 2.0;
    let mid_y = (selected.top + selected.bottom) / 2.0;
    match *gaps {
        DesignGaps::Inside { top, right, bottom, left } => {
            let (top_start, top_len) = across(target.top, selected.top);
            let (bot_start, bot_len) = across(selected.bottom, target.bottom);
            let (left_start, left_len) = across(target.left, selected.left);
            let (right_start, right_len) = across(selected.right, target.right);
            vec![
                MeasureSegment { x: mid_x, y: top_start, length: top_len, vertical: true, value: top },
                MeasureSegment { x: mid_x, y: bot_start, length: bot_len, vertical: true, value: bottom },
                MeasureSegment { x: left_start, y: mid_y, length: left_len, vertical: false, value: left },
                MeasureSegment { x: right_start, y: mid_y, length: right_len, vertical: false, value: right },
            ]
        }
        DesignGaps::Apart { horizontal, vertical } => {
            let mut segments = Vec::new();
            if let Some(h_val) = horizontal {
                let (start, length) = if target.left >= selected.right {
                    across(selected.right, target.left)
                } else {
                    across(target.right, selected.left)
                };
                segments.push(MeasureSegment {
                    x: start,
                    y: band(selected.top, selected.bottom, target.top, target.bottom, mid_y),
                    length,
                    vertical: false,
                    value: h_val,
                });
            }
            if let Some(v_val) = vertical {
                let (start, length) = if target.top >= selected.bottom {
                    across(selected.bottom, target.top)
                } else {
                    across(target.bottom, selected.top)
                };
                segments.push(MeasureSegment {
                    x: band(selected.left, selected.right, target.left, target.right, mid_x),
                    y: start,
                    length,
                    vertical: true,
                    value: v_val,
                });
            }
            segments
        }
    }
}

/// Clips `segment` to `region`, returning `None` when none of it lies inside (`clipSegment`).
pub fn clip_segment(segment: MeasureSegment, region: MeasureBox) -> Option<MeasureSegment> {
    if segment.vertical {
        if segment.x < region.left || segment.x > region.right {
            return None;
        }
        let start = segment.y.max(region.top);
        let end = (segment.y + segment.length).min(region.bottom);
        return (end > start).then_some(MeasureSegment { y: start, length: end - start, ..segment });
    }
    if segment.y < region.top || segment.y > region.bottom {
        return None;
    }
    let start = segment.x.max(region.left);
    let end = (segment.x + segment.length).min(region.right);
    (end > start).then_some(MeasureSegment { x: start, length: end - start, ..segment })
}
