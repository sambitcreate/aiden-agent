//! Comment pin and mark placement geometry on the design canvas
//! (`renderer/design/comment-geometry.ts`).

use std::collections::HashMap;

use aiden_design_core::app_frame::{APP_DEFAULT_SCALE, DESIGN_FRAME_HEADER_PX};
use aiden_design_core::comments::{DesignCommentAnchorInput, DesignCommentPlace, DesignPageElement};
use aiden_design_core::component_frame::ComponentFrameLimits;
use aiden_design_core::schema::{DesignCanvas, DesignComment, DesignCommentMark, DesignFrame, DesignFrameKind};

use crate::canvas_core::canvas_viewport::js_round;

/// Default design width in CSS px for page (`file`) frames (`DESIGN_DEFAULT_WIDTH`).
pub const DESIGN_DEFAULT_WIDTH: f64 = 1280.0;

/// Scroll offset of a live page inside its frame (`FrameScroll`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameScroll {
    /// Horizontal scroll offset in CSS px.
    pub x: f64,
    /// Vertical scroll offset in CSS px.
    pub y: f64,
}

/// Canvas point (`{ x, y }`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasPoint {
    /// X coordinate in canvas units.
    pub x: f64,
    /// Y coordinate in canvas units.
    pub y: f64,
}

/// Computed canvas position and visibility of a comment pin (`PinPlace`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinPlace {
    /// X coordinate in canvas units.
    pub x: f64,
    /// Y coordinate in canvas units.
    pub y: f64,
    /// True when the pin's anchored element is scrolled outside its frame.
    pub hidden: bool,
}

/// One freehand stroke in canvas coordinates (`[number, number][]`).
pub type CanvasStroke = Vec<[f64; 2]>;

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

/// Canvas units per page CSS px: a page frame fits its design width; an app or component frame
/// draws at its scale.
fn page_scale(frame: &DesignFrame) -> f64 {
    match frame.kind {
        DesignFrameKind::App => frame.scale.unwrap_or(APP_DEFAULT_SCALE),
        DesignFrameKind::Component => frame.scale.unwrap_or(ComponentFrameLimits::DEFAULT_SCALE),
        _ => frame.w / frame.design_width.map_or(DESIGN_DEFAULT_WIDTH, f64::from),
    }
}

/// Maps a point of a page's document (CSS px, scroll included) onto the canvas (`pagePlace`).
pub fn page_place(frame: &DesignFrame, point: [f64; 2], scroll: FrameScroll) -> CanvasPoint {
    let scale = page_scale(frame);
    CanvasPoint {
        x: frame.x + (point[0] - scroll.x) * scale,
        y: frame.y + DESIGN_FRAME_HEADER_PX as f64 + (point[1] - scroll.y) * scale,
    }
}

/// Computes a comment placement on a page element (`elementPlace`): at the element's top centre,
/// relative to the frame's top left, clamped onto the frame.
pub fn element_place(frame: &DesignFrame, element: &DesignPageElement, scroll: FrameScroll) -> DesignCommentPlace {
    let point = [js_round(element.rect.x + element.rect.w / 2.0), js_round(element.rect.y)];
    let at = page_place(frame, point, scroll);
    DesignCommentPlace::OnFrame {
        frame_id: frame.id.clone(),
        x: clamp(at.x - frame.x, 0.0, frame.w),
        y: clamp(at.y - frame.y, 0.0, frame.h),
        anchor: Some(DesignCommentAnchorInput {
            selector: element.selector.clone(),
            text: element.text.clone(),
            tag: element.tag.clone(),
            source_path: element.source_path.clone().filter(|s| !s.is_empty()),
            rect: Some(element.rect),
            point: Some(point),
            html: element.html.clone().filter(|s| !s.is_empty()),
        }),
    }
}

/// Computes a comment pin's canvas coordinates and scroll visibility (`pinPlace`).
pub fn pin_place(doc: &DesignCanvas, comment: &DesignComment, scroll: &HashMap<String, FrameScroll>) -> PinPlace {
    let frame = comment.frame_id.as_deref().and_then(|fid| doc.frames.iter().find(|f| f.id == fid));
    let Some(frame) = frame else {
        return PinPlace { x: comment.x, y: comment.y, hidden: false };
    };
    if matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::App | DesignFrameKind::Component)
        && let Some(point) = comment.anchor.as_ref().and_then(|a| a.point)
    {
        let frame_scroll = scroll.get(&frame.id).copied().unwrap_or_default();
        let pos = page_place(frame, point, frame_scroll);
        let hidden = pos.x < frame.x
            || pos.x > frame.x + frame.w
            || pos.y < frame.y + DESIGN_FRAME_HEADER_PX as f64
            || pos.y > frame.y + frame.h;
        return PinPlace { x: pos.x, y: pos.y, hidden };
    }
    PinPlace { x: frame.x + clamp(comment.x, 0.0, frame.w), y: frame.y + clamp(comment.y, 0.0, frame.h), hidden: false }
}

/// Assigns each comment its 1-based number on its page, oldest first (`commentNumbers`).
pub fn comment_numbers(doc: &DesignCanvas) -> HashMap<String, usize> {
    let mut ordered: Vec<&DesignComment> = doc.comments.iter().collect();
    ordered.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let mut numbers = HashMap::with_capacity(ordered.len());
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for comment in ordered {
        let count = counts.entry(comment.page_id.as_str()).or_insert(0);
        *count += 1;
        numbers.insert(comment.id.clone(), *count);
    }
    numbers
}

/// Converts canvas strokes to stored comment marks (`marksFromCanvas`): fractions of the frame's
/// box when attached to a positive-sized frame, or raw canvas units otherwise.
pub fn marks_from_canvas(frame: Option<&DesignFrame>, strokes: &[CanvasStroke]) -> Option<Vec<DesignCommentMark>> {
    let kept: Vec<&CanvasStroke> = strokes.iter().filter(|s| s.len() > 1).collect();
    if kept.is_empty() {
        return None;
    }
    let Some(frame) = frame.filter(|f| f.w > 0.0 && f.h > 0.0) else {
        return Some(kept.into_iter().map(|pts| DesignCommentMark { points: pts.clone() }).collect());
    };
    Some(
        kept.into_iter()
            .map(|pts| DesignCommentMark {
                points: pts.iter().map(|[x, y]| [(x - frame.x) / frame.w, (y - frame.y) / frame.h]).collect(),
            })
            .collect(),
    )
}

/// Converts stored comment marks back to canvas strokes (`marksOnCanvas`), following `frame`.
pub fn marks_on_canvas(frame: Option<&DesignFrame>, marks: Option<&[DesignCommentMark]>) -> Vec<CanvasStroke> {
    let Some(marks) = marks else {
        return Vec::new();
    };
    let Some(frame) = frame else {
        return marks.iter().map(|m| m.points.clone()).collect();
    };
    marks
        .iter()
        .map(|m| m.points.iter().map(|[x, y]| [frame.x + x * frame.w, frame.y + y * frame.h]).collect())
        .collect()
}
