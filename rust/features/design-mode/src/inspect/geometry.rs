//! Geometry helpers for Design Inspect and Kept Measures (`measure-geometry.ts`,
//! `comment-geometry.ts`, `kept-measures.tsx`).

use aiden_design_core::app_frame::{APP_DEFAULT_SCALE, DESIGN_FRAME_HEADER_PX};
use aiden_design_core::comments::{DesignCommentAnchorInput, DesignCommentPlace};
use aiden_design_core::component_frame::ComponentFrameLimits;
use aiden_design_core::inspect_values::DesignInspectedElement;
use aiden_design_core::measures::{DesignMeasure, DesignMeasureEnd};
use aiden_design_core::schema::{DesignFrame, DesignFrameKind};

pub use crate::canvas_core::comment_geometry::{DESIGN_DEFAULT_WIDTH, FrameScroll};
pub use crate::canvas_core::measure_geometry::{
    MeasureBox, MeasureSegment, PageGeometry, clip_segment, measure_segments,
};

/// Canonical axis-aligned box type alias (`MeasureBox`).
pub type BoxRect = MeasureBox;

/// JavaScript `Math.round` (`floor(x + 0.5)`).
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// JavaScript `Math.round` as `i64`.
pub fn js_round_i64(x: f64) -> i64 {
    js_round(x) as i64
}

/// End X coordinate of `segment` (`x` if vertical, `x + length` if horizontal).
#[must_use]
pub fn segment_x2(segment: MeasureSegment) -> f64 {
    if segment.vertical { segment.x } else { segment.x + segment.length }
}

/// End Y coordinate of `segment` (`y + length` if vertical, `y` if horizontal).
#[must_use]
pub fn segment_y2(segment: MeasureSegment) -> f64 {
    if segment.vertical { segment.y + segment.length } else { segment.y }
}

/// A label rendered for a kept measurement (`KeptLabel` in `kept-measures.tsx`).
#[derive(Debug, Clone, PartialEq)]
pub struct KeptLabel {
    /// Canvas X coordinate.
    pub x: f64,
    /// Canvas Y coordinate.
    pub y: f64,
    /// Label text (`"24 px"`, `"0 px"`, `"overlap"`, `"−16 px"`).
    pub text: String,
}

/// Lines and labels drawn for one kept measurement (`KeptMarks` in `kept-measures.tsx`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeptMarks {
    /// Clipped dimension line segments.
    pub lines: Vec<MeasureSegment>,
    /// Labels (the first is the interactive button).
    pub labels: Vec<KeptLabel>,
}

/// Distance formatted with a typographic minus sign (`\u{2212}`) for negative values.
pub fn signed_px(value: i64) -> String {
    if value < 0 { format!("\u{2212}{} px", -value) } else { format!("{value} px") }
}

/// A box cut to `region`, or `None` when none of it is inside (`clipBox`).
pub fn clip_box(box_: BoxRect, region: BoxRect) -> Option<BoxRect> {
    let left = box_.left.max(region.left);
    let top = box_.top.max(region.top);
    let right = box_.right.min(region.right);
    let bottom = box_.bottom.min(region.bottom);
    (right > left && bottom > top).then_some(BoxRect { left, top, right, bottom })
}

/// Canvas units per page CSS px (`pageScale` in `comment-geometry.ts`).
pub fn page_scale(frame: &DesignFrame) -> f64 {
    match frame.kind {
        DesignFrameKind::App => frame.scale.unwrap_or(APP_DEFAULT_SCALE),
        DesignFrameKind::Component => frame.scale.unwrap_or(ComponentFrameLimits::DEFAULT_SCALE),
        _ => frame.w / frame.design_width.map_or(DESIGN_DEFAULT_WIDTH, f64::from),
    }
}

/// Maps a point in a page's document CSS px (scroll included) into canvas units (`pagePlace`).
pub fn page_place(frame: &DesignFrame, point: [f64; 2], scroll: FrameScroll) -> (f64, f64) {
    let scale = page_scale(frame);
    (frame.x + (point[0] - scroll.x) * scale, frame.y + DESIGN_FRAME_HEADER_PX as f64 + (point[1] - scroll.y) * scale)
}

/// Maps an inspected element into a comment placement on its frame (`elementPlace`).
pub fn element_comment_place(
    frame: &DesignFrame,
    element: &DesignInspectedElement,
    source_path: Option<String>,
    scroll: FrameScroll,
) -> DesignCommentPlace {
    let point = [js_round(element.rect.x + element.rect.w / 2.0), js_round(element.rect.y)];
    let (at_x, at_y) = page_place(frame, point, scroll);
    DesignCommentPlace::OnFrame {
        frame_id: frame.id.clone(),
        x: (at_x - frame.x).clamp(0.0, frame.w),
        y: (at_y - frame.y).clamp(0.0, frame.h),
        anchor: Some(DesignCommentAnchorInput {
            selector: element.selector.clone(),
            text: element.text.clone(),
            tag: element.tag.clone(),
            source_path,
            rect: Some(element.rect),
            point: Some(point),
            html: None,
        }),
    }
}

/// A kept measurement end's page rect mapped into canvas coordinates (`canvasBox`).
fn canvas_box(frame: &DesignFrame, end: &DesignMeasureEnd, scroll: FrameScroll) -> BoxRect {
    let (left, top) = page_place(frame, [end.rect.x, end.rect.y], scroll);
    let (right, bottom) = page_place(frame, [end.rect.x + end.rect.w, end.rect.y + end.rect.h], scroll);
    BoxRect { left, top, right, bottom }
}

/// The frame's page area on the canvas, below its header (`bodyBox`).
pub fn body_box(frame: &DesignFrame) -> BoxRect {
    BoxRect {
        left: frame.x,
        top: frame.y + DESIGN_FRAME_HEADER_PX as f64,
        right: frame.x + frame.w,
        bottom: frame.y + frame.h,
    }
}

/// Computes lines and labels on the canvas for a kept measurement (`keptMarks` in `kept-measures.tsx`).
pub fn kept_marks(frame: &DesignFrame, measure: &DesignMeasure, scroll: FrameScroll) -> KeptMarks {
    let body = body_box(frame);
    let from = canvas_box(frame, &measure.from, scroll);
    let to = canvas_box(frame, &measure.to, scroll);
    let segments = measure_segments(from, to, &measure.gaps);
    if segments.iter().any(|segment| segment.length > 0.0) {
        let lines: Vec<MeasureSegment> = segments.into_iter().filter_map(|s| clip_segment(s, body)).collect();
        let labels = lines
            .iter()
            .map(|segment| KeptLabel {
                x: if segment.vertical { segment.x } else { segment.x + segment.length / 2.0 },
                y: if segment.vertical { segment.y + segment.length / 2.0 } else { segment.y },
                text: signed_px(segment.value),
            })
            .collect();
        return KeptMarks { lines, labels };
    }
    let left = from.left.max(to.left);
    let right = from.right.min(to.right);
    let top = from.top.max(to.top);
    let bottom = from.bottom.min(to.bottom);
    let meet = right >= left && bottom >= top;
    let x = if meet { (left + right) / 2.0 } else { (from.left + from.right) / 2.0 };
    let y = if meet { (top + bottom) / 2.0 } else { (from.top + from.bottom) / 2.0 };
    if !body.contains_point(x, y) {
        return KeptMarks::default();
    }
    let text = segments.first().map_or_else(|| "overlap".to_owned(), |s| signed_px(s.value));
    KeptMarks { lines: Vec::new(), labels: vec![KeptLabel { x, y, text }] }
}
