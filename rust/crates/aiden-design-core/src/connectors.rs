//! Where arrows and lines go on the design canvas (`renderer/shared/design-canvas/connectors.ts`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::schema::{
    DesignCanvas, DesignConnectorEnd, DesignFrame, DesignFrameKind, DesignSide, is_design_container, is_design_line,
};
use crate::unicode_prefix::js_round;

/// 2D point in canvas units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignPoint {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
    pub y: f64,
}

/// Axis-aligned rectangle in canvas units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesignBox {
    /// Top-left X coordinate.
    pub x: f64,
    /// Top-left Y coordinate.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

/// Room around a connector's two ends, for its arrowheads and for a pointer to grab it.
pub const DESIGN_CONNECTOR_PAD: f64 = 12.0;

const MAX_CONNECTOR_COORD: f64 = 1_000_000.0;

/// A frame an arrow can start or end on: anything but another arrow or a drawn line.
pub fn can_attach_to(frame: &DesignFrame) -> bool {
    !is_design_line(frame.kind)
}

fn center(box_rect: DesignBox) -> DesignPoint {
    DesignPoint { x: box_rect.x + box_rect.w / 2.0, y: box_rect.y + box_rect.h / 2.0 }
}

fn frame_box(frame: &DesignFrame) -> DesignBox {
    DesignBox { x: frame.x, y: frame.y, w: frame.w, h: frame.h }
}

/// The side of `box_rect` that faces `toward`, measured against the box's own proportions.
pub fn facing_side(box_rect: DesignBox, toward: DesignPoint) -> DesignSide {
    let middle = center(box_rect);
    let dx = (toward.x - middle.x) / box_rect.w.max(1.0);
    let dy = (toward.y - middle.y) / box_rect.h.max(1.0);
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 { DesignSide::Right } else { DesignSide::Left }
    } else if dy >= 0.0 {
        DesignSide::Bottom
    } else {
        DesignSide::Top
    }
}

/// Midpoint of the requested side of `box_rect`.
pub fn side_point(box_rect: DesignBox, side: DesignSide) -> DesignPoint {
    match side {
        DesignSide::Top => DesignPoint { x: box_rect.x + box_rect.w / 2.0, y: box_rect.y },
        DesignSide::Bottom => DesignPoint { x: box_rect.x + box_rect.w / 2.0, y: box_rect.y + box_rect.h },
        DesignSide::Left => DesignPoint { x: box_rect.x, y: box_rect.y + box_rect.h / 2.0 },
        DesignSide::Right => DesignPoint { x: box_rect.x + box_rect.w, y: box_rect.y + box_rect.h / 2.0 },
    }
}

fn target_of<'a>(
    frames: &HashMap<&str, &'a DesignFrame>,
    connector: &DesignFrame,
    end: &DesignConnectorEnd,
) -> Option<&'a DesignFrame> {
    let target_id = end.frame_id.as_deref()?;
    if target_id == connector.id {
        return None;
    }
    let frame = *frames.get(target_id)?;
    (frame.page_id == connector.page_id && can_attach_to(frame)).then_some(frame)
}

/// Computed ends and bounding box of a connector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConnectorGeometry {
    /// Start and end canvas points.
    pub ends: [DesignPoint; 2],
    /// Bounding box with arrowhead padding.
    pub box_rect: DesignBox,
}

/// Both ends of a connector, where they are now, and the box that holds them.
pub fn connector_geometry(frames: &HashMap<&str, &DesignFrame>, connector: &DesignFrame) -> ConnectorGeometry {
    let default_ends = [
        DesignConnectorEnd { x: connector.x, y: connector.y, frame_id: None, side: None },
        DesignConnectorEnd { x: connector.x + connector.w, y: connector.y + connector.h, frame_id: None, side: None },
    ];
    let [from, to] = connector.ends.as_ref().unwrap_or(&default_ends);
    let from_frame = target_of(frames, connector, from);
    let to_frame = target_of(frames, connector, to);
    let aim = |other: &DesignConnectorEnd, frame: Option<&DesignFrame>| -> DesignPoint {
        match frame {
            Some(f) => center(frame_box(f)),
            None => DesignPoint { x: other.x, y: other.y },
        }
    };
    let place = |end: &DesignConnectorEnd, frame: Option<&DesignFrame>, other: DesignPoint| -> DesignPoint {
        match frame {
            Some(f) => {
                let fb = frame_box(f);
                side_point(fb, end.side.unwrap_or_else(|| facing_side(fb, other)))
            }
            None => DesignPoint { x: end.x, y: end.y },
        }
    };
    let a = place(from, from_frame, aim(to, to_frame));
    let b = place(to, to_frame, aim(from, from_frame));
    ConnectorGeometry { ends: [a, b], box_rect: connector_box(a, b) }
}

/// The box around two ends, with room for arrowheads.
pub fn connector_box(a: DesignPoint, b: DesignPoint) -> DesignBox {
    let x = js_round(a.x.min(b.x) - DESIGN_CONNECTOR_PAD);
    let y = js_round(a.y.min(b.y) - DESIGN_CONNECTOR_PAD);
    let w = (js_round(a.x.max(b.x) + DESIGN_CONNECTOR_PAD) - x).max(1.0);
    let h = (js_round(a.y.max(b.y) + DESIGN_CONNECTOR_PAD) - y).max(1.0);
    DesignBox { x, y, w, h }
}

/// Brings every connector up to date with the frames it is on.
pub fn sync_connectors(doc: &DesignCanvas) -> DesignCanvas {
    if !doc.frames.iter().any(|f| f.kind == DesignFrameKind::Connector) {
        return doc.clone();
    }
    let frames_map: HashMap<&str, &DesignFrame> = doc.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut changed = false;
    let next_frames: Vec<DesignFrame> = doc
        .frames
        .iter()
        .map(|frame| {
            if frame.kind != DesignFrameKind::Connector {
                return frame.clone();
            }
            let Some(ref ends_arr) = frame.ends else {
                return frame.clone();
            };
            let geom = connector_geometry(&frames_map, frame);
            let mut synced_ends = ends_arr.clone();
            let mut ends_changed = false;
            for (idx, end) in ends_arr.iter().enumerate() {
                let point = geom.ends[idx];
                let kept = target_of(&frames_map, frame, end).is_some();
                let x = js_round(point.x);
                let y = js_round(point.y);
                let new_end = if kept {
                    if end.x == x && end.y == y {
                        continue;
                    }
                    DesignConnectorEnd { x, y, frame_id: end.frame_id.clone(), side: end.side }
                } else {
                    if end.frame_id.is_none() && end.x == x && end.y == y {
                        continue;
                    }
                    DesignConnectorEnd { x, y, frame_id: None, side: None }
                };
                synced_ends[idx] = new_end;
                ends_changed = true;
            }
            let same_box = geom.box_rect.x == frame.x
                && geom.box_rect.y == frame.y
                && geom.box_rect.w == frame.w
                && geom.box_rect.h == frame.h;
            if !ends_changed && same_box {
                return frame.clone();
            }
            changed = true;
            let mut updated = frame.clone();
            updated.x = geom.box_rect.x;
            updated.y = geom.box_rect.y;
            updated.w = geom.box_rect.w;
            updated.h = geom.box_rect.h;
            updated.ends = Some(synced_ends);
            updated
        })
        .collect();
    if changed {
        let mut out = doc.clone();
        out.frames = next_frames;
        out
    } else {
        doc.clone()
    }
}

fn clamp_end_coord(value: f64) -> f64 {
    js_round(value).clamp(-MAX_CONNECTOR_COORD, MAX_CONNECTOR_COORD)
}

/// A connector dragged by `(dx, dy)`: its free ends move, and ends on frames stay on them.
pub fn translate_connector(frame: &DesignFrame, dx: f64, dy: f64) -> DesignFrame {
    let Some(ref ends) = frame.ends else {
        return frame.clone();
    };
    if dx == 0.0 && dy == 0.0 {
        return frame.clone();
    }
    let moved = [
        if ends[0].frame_id.is_some() {
            ends[0].clone()
        } else {
            DesignConnectorEnd {
                x: clamp_end_coord(ends[0].x + dx),
                y: clamp_end_coord(ends[0].y + dy),
                frame_id: None,
                side: None,
            }
        },
        if ends[1].frame_id.is_some() {
            ends[1].clone()
        } else {
            DesignConnectorEnd {
                x: clamp_end_coord(ends[1].x + dx),
                y: clamp_end_coord(ends[1].y + dy),
                frame_id: None,
                side: None,
            }
        },
    ];
    let mut next = frame.clone();
    next.ends = Some(moved);
    next
}

/// The frame on `page_id` under `point` that an end dropped there attaches to:
/// the topmost one as the canvas draws them (artboards and groups below everything else),
/// never one of `exclude`.
pub fn attach_target_at<'a>(
    doc: &'a DesignCanvas,
    page_id: &str,
    point: DesignPoint,
    exclude: &HashSet<String>,
) -> Option<&'a DesignFrame> {
    let on_page: Vec<&DesignFrame> =
        doc.frames.iter().filter(|f| f.page_id == page_id && can_attach_to(f) && !exclude.contains(&f.id)).collect();
    let mut draw_order: Vec<&DesignFrame> = Vec::with_capacity(on_page.len());
    draw_order.extend(on_page.iter().copied().filter(|f| is_design_container(f.kind)));
    draw_order.extend(on_page.iter().copied().filter(|f| !is_design_container(f.kind)));
    draw_order.into_iter().rev().find(|frame| {
        point.x >= frame.x && point.x <= frame.x + frame.w && point.y >= frame.y && point.y <= frame.y + frame.h
    })
}
