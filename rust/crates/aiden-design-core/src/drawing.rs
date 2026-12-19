//! What the drawing tools make (`renderer/shared/design-canvas/drawing.ts`).

use std::collections::HashSet;

use crate::connectors::{DesignBox, DesignPoint};
use crate::schema::{DesignCanvas, DesignCanvasLimits, DesignFrame, is_design_container};
use crate::unicode_prefix::js_round;

/// The box a drag from `a` to `b` draws; `square` keeps it as wide as it is tall.
pub fn box_from_drag(a: DesignPoint, b: DesignPoint, square: bool) -> DesignBox {
    let mut w = (b.x - a.x).abs();
    let mut h = (b.y - a.y).abs();
    if square {
        let side = w.max(h);
        w = side;
        h = side;
    }
    DesignBox {
        x: js_round(if b.x >= a.x { a.x } else { a.x - w }),
        y: js_round(if b.y >= a.y { a.y } else { a.y - h }),
        w: js_round(w),
        h: js_round(h),
    }
}

/// An end of a line drawn with Shift held: snapped to the nearest 45° from `a`.
pub fn snap_angle(a: DesignPoint, b: DesignPoint) -> DesignPoint {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = dx.hypot(dy);
    if length == 0.0 {
        return b;
    }
    let step = std::f64::consts::FRAC_PI_4;
    let angle = js_round(dy.atan2(dx) / step) * step;
    DesignPoint { x: a.x + angle.cos() * length, y: a.y + angle.sin() * length }
}

fn distance_to_segment(p: DesignPoint, a: DesignPoint, b: DesignPoint) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        return (p.x - a.x).hypot(p.y - a.y);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    (p.x - (a.x + t * dx)).hypot(p.y - (a.y + t * dy))
}

fn simplify_once(points: &[DesignPoint], tolerance: f64) -> Vec<DesignPoint> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack: Vec<(usize, usize)> = vec![(0, points.len() - 1)];
    while let Some((first, last)) = stack.pop() {
        let mut farthest: Option<usize> = None;
        let mut distance = tolerance;
        for index in (first + 1)..last {
            let d = distance_to_segment(points[index], points[first], points[last]);
            if d > distance {
                distance = d;
                farthest = Some(index);
            }
        }
        if let Some(mid) = farthest {
            keep[mid] = true;
            stack.push((first, mid));
            stack.push((mid, last));
        }
    }
    points.iter().enumerate().filter(|&(i, _)| keep[i]).map(|(_, p)| *p).collect()
}

/// A pencil line with jitter taken out: points within `tolerance` canvas units are dropped,
/// growing tolerance until at most `STROKE_POINTS` remain.
pub fn simplify_stroke(points: &[DesignPoint], tolerance: f64) -> Vec<DesignPoint> {
    let mut distinct: Vec<DesignPoint> = Vec::with_capacity(points.len());
    for (index, &pt) in points.iter().enumerate() {
        if index == 0 || pt.x != points[index - 1].x || pt.y != points[index - 1].y {
            distinct.push(pt);
        }
    }
    let mut kept = simplify_once(&distinct, tolerance);
    let mut wider = tolerance * 2.0;
    while kept.len() > DesignCanvasLimits::STROKE_POINTS {
        kept = simplify_once(&distinct, wider);
        wider *= 2.0;
    }
    kept
}

fn round4(value: f64) -> f64 {
    js_round(value * 10_000.0) / 10_000.0
}

/// Stroke geometry extracted from canvas points.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasStrokeGeometry {
    /// Box X.
    pub x: f64,
    /// Box Y.
    pub y: f64,
    /// Box width.
    pub w: f64,
    /// Box height.
    pub h: f64,
    /// Normalized points in `[0, 1]`.
    pub points: Vec<[f64; 2]>,
    /// Optional normalized bezier handles.
    pub handles: Option<Vec<[f64; 2]>>,
}

/// A stroke's box and its points as fractions of that box.
pub fn stroke_from_canvas(
    points: &[DesignPoint],
    stroke_width: f64,
    handles: Option<&[DesignPoint]>,
) -> Option<CanvasStrokeGeometry> {
    if points.len() < 2 {
        return None;
    }
    let mut reach = points.to_vec();
    if let Some(hs) = handles {
        for (pt, handle) in points.iter().zip(hs.iter()) {
            reach.push(DesignPoint { x: pt.x + handle.x, y: pt.y + handle.y });
            reach.push(DesignPoint { x: pt.x - handle.x, y: pt.y - handle.y });
        }
    }
    let pad = stroke_width / 2.0 + 2.0;
    let min_x = reach.iter().map(|p| p.x).fold(f64::INFINITY, f64::min) - pad;
    let min_y = reach.iter().map(|p| p.y).fold(f64::INFINITY, f64::min) - pad;
    let max_x = reach.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max) + pad;
    let max_y = reach.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max) + pad;
    let x = min_x.floor();
    let y = min_y.floor();
    let w = (max_x.ceil() - x).max(1.0);
    let h = (max_y.ceil() - y).max(1.0);
    if w > DesignCanvasLimits::MAX_SIZE || h > DesignCanvasLimits::MAX_SIZE {
        return None;
    }
    let norm_points: Vec<[f64; 2]> = points.iter().map(|p| [round4((p.x - x) / w), round4((p.y - y) / h)]).collect();
    let norm_handles = handles.map(|hs| hs.iter().map(|handle| [round4(handle.x / w), round4(handle.y / h)]).collect());
    Some(CanvasStrokeGeometry { x, y, w, h, points: norm_points, handles: norm_handles })
}

/// Stroke points and optional handles projected back to canvas coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeCanvasPoints {
    /// Points in canvas coordinates.
    pub points: Vec<DesignPoint>,
    /// Optional handles in canvas offsets.
    pub handles: Option<Vec<DesignPoint>>,
}

/// A stroke's points back in canvas units, within its current box.
pub fn stroke_on_canvas(frame: &DesignFrame) -> StrokeCanvasPoints {
    let points = frame
        .points
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|&[px, py]| DesignPoint { x: frame.x + px * frame.w, y: frame.y + py * frame.h })
        .collect();
    let handles = frame
        .handles
        .as_ref()
        .map(|hs| hs.iter().map(|&[hx, hy]| DesignPoint { x: hx * frame.w, y: hy * frame.h }).collect());
    StrokeCanvasPoints { points, handles }
}

fn fmt_coord(value: f64) -> String {
    let rounded = js_round(value * 100.0) / 100.0;
    aiden_json::js_number_to_string(if rounded == 0.0 { 0.0 } else { rounded })
}

/// The SVG path of a stroke, in the frame's own units `(0, 0)` at its top left.
pub fn stroke_path(w: f64, h: f64, points: &[[f64; 2]], handles: Option<&[[f64; 2]]>, closed: bool) -> String {
    let pts: Vec<(f64, f64)> = points.iter().map(|&[px, py]| (px * w, py * h)).collect();
    if pts.len() < 2 {
        return String::new();
    }
    if let Some(raw_handles) = handles {
        let hs: Vec<(f64, f64)> = raw_handles.iter().map(|&[hx, hy]| (hx * w, hy * h)).collect();
        let segment = |from: usize, to: usize| -> String {
            let (ax, ay) = pts[from];
            let (bx, by) = pts[to];
            let (hax, hay) = hs.get(from).copied().unwrap_or((0.0, 0.0));
            let (hbx, hby) = hs.get(to).copied().unwrap_or((0.0, 0.0));
            format!(
                " C{},{} {},{} {},{}",
                fmt_coord(ax + hax),
                fmt_coord(ay + hay),
                fmt_coord(bx - hbx),
                fmt_coord(by - hby),
                fmt_coord(bx),
                fmt_coord(by)
            )
        };
        let mut d = format!("M{},{}", fmt_coord(pts[0].0), fmt_coord(pts[0].1));
        for index in 1..pts.len() {
            d.push_str(&segment(index - 1, index));
        }
        if closed {
            d.push_str(&segment(pts.len() - 1, 0));
            d.push_str(" Z");
        }
        return d;
    }
    let mut d = format!("M{},{}", fmt_coord(pts[0].0), fmt_coord(pts[0].1));
    for index in 1..(pts.len() - 1) {
        let (x, y) = pts[index];
        let (nx, ny) = pts[index + 1];
        d.push_str(&format!(
            " Q{},{} {},{}",
            fmt_coord(x),
            fmt_coord(y),
            fmt_coord((x + nx) / 2.0),
            fmt_coord((y + ny) / 2.0)
        ));
    }
    let (lx, ly) = pts[pts.len() - 1];
    d.push_str(&format!(" L{},{}", fmt_coord(lx), fmt_coord(ly)));
    d
}

/// The group or artboard on `page_id` that holds `box_rect`: the topmost one its centre is inside.
pub fn container_at<'a>(
    doc: &'a DesignCanvas,
    page_id: &str,
    box_rect: DesignBox,
    current_group_id: Option<&str>,
) -> Option<&'a DesignFrame> {
    let x = box_rect.x + box_rect.w / 2.0;
    let y = box_rect.y + box_rect.h / 2.0;
    let containers: Vec<&DesignFrame> = doc
        .frames
        .iter()
        .filter(|f| {
            f.page_id == page_id
                && is_design_container(f.kind)
                && (f.locked != Some(true) || current_group_id == Some(f.id.as_str()))
        })
        .collect();
    containers
        .into_iter()
        .rev()
        .find(|frame| x >= frame.x && x <= frame.x + frame.w && y >= frame.y && y <= frame.y + frame.h)
}

/// After a drag: each moved item joins the group or artboard it was dropped in, or leaves the one
/// it was dragged out of.
pub fn regroup_frames<'a>(doc: &DesignCanvas, ids: impl IntoIterator<Item = &'a str>) -> DesignCanvas {
    let moved: HashSet<&str> = ids.into_iter().collect();
    let mut changed = false;
    let frames: Vec<DesignFrame> = doc
        .frames
        .iter()
        .map(|frame| {
            if !moved.contains(frame.id.as_str()) || is_design_container(frame.kind) {
                return frame.clone();
            }
            if frame.group_id.as_deref().is_some_and(|gid| moved.contains(gid)) {
                return frame.clone();
            }
            let container = container_at(
                doc,
                &frame.page_id,
                DesignBox { x: frame.x, y: frame.y, w: frame.w, h: frame.h },
                frame.group_id.as_deref(),
            )
            .map(|c| c.id.clone());
            if container == frame.group_id {
                return frame.clone();
            }
            changed = true;
            let mut next = frame.clone();
            next.group_id = container;
            next
        })
        .collect();
    if changed {
        let mut out = doc.clone();
        out.frames = frames;
        out
    } else {
        doc.clone()
    }
}
