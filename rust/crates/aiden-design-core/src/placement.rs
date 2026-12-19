//! Where a new frame goes on the design canvas (`renderer/shared/design-canvas/placement.ts`).

use std::collections::{HashMap, HashSet};

use crate::connectors::{DesignBox, DesignPoint, sync_connectors};
use crate::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignConnectorEnd, DesignFrame, DesignFrameKind, design_min_box,
    design_min_size, is_design_container,
};
use crate::unicode_prefix::js_round;
use crate::view::view_page_id;

/// Space between a group's frames when one is placed after the last.
pub const DESIGN_FRAME_GAP: f64 = 64.0;
const GROUP_INSET_X: f64 = 32.0;
const GROUP_INSET_Y: f64 = 48.0;

/// Space a group keeps around its members when it grows or is fitted to them.
pub struct GroupPadding;

impl GroupPadding {
    /// Left padding.
    pub const LEFT: f64 = 32.0;
    /// Top padding.
    pub const TOP: f64 = 48.0;
    /// Right padding.
    pub const RIGHT: f64 = 32.0;
    /// Bottom padding.
    pub const BOTTOM: f64 = 32.0;
}

/// Axis selector for `clamp_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeAxis {
    /// Width axis.
    W,
    /// Height axis.
    H,
}

/// Clamp a width or height to the bounds allowed for `kind`.
pub fn clamp_size(value: f64, kind: Option<DesignFrameKind>, axis: Option<SizeAxis>) -> f64 {
    let min = match kind {
        Some(k) => match axis {
            Some(SizeAxis::W) => design_min_box(k).0,
            Some(SizeAxis::H) => design_min_box(k).1,
            None => design_min_size(k),
        },
        None => DesignCanvasLimits::MIN_SIZE,
    };
    js_round(value).clamp(min, DesignCanvasLimits::MAX_SIZE)
}

/// Clamp a coordinate to `[-MAX_COORD, MAX_COORD]`.
pub fn clamp_coord(value: f64) -> f64 {
    js_round(value).clamp(-DesignCanvasLimits::MAX_COORD, DesignCanvasLimits::MAX_COORD)
}

/// Input frame for `place_frame`: `id` is generated; `x` and `y` may be omitted for automatic placement.
#[derive(Debug, Clone)]
pub struct PlaceFrameInput {
    /// Frame template (`id`, `x`, `y` are overwritten/computed as needed).
    pub frame: DesignFrame,
    /// Explicit X coordinate, if provided.
    pub x: Option<f64>,
    /// Explicit Y coordinate, if provided.
    pub y: Option<f64>,
}

/// Result of `place_frame`.
#[expect(clippy::large_enum_variant, reason = "transient return enum unpacked immediately by caller")]
#[derive(Debug, Clone, PartialEq)]
pub enum PlaceFrameResult {
    /// Frame was placed.
    Placed {
        /// Updated canvas document.
        doc: DesignCanvas,
        /// Newly assigned frame id.
        id: String,
    },
    /// Frame limit or per-page limit reached.
    Limit,
}

fn overlaps_box(a: DesignBox, b: DesignBox) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// Adds a frame with automatic or explicit positioning.
pub fn place_frame(
    doc: &DesignCanvas,
    input: PlaceFrameInput,
    view: DesignBox,
    mut new_id: impl FnMut() -> String,
) -> PlaceFrameResult {
    let w = clamp_size(input.frame.w, Some(input.frame.kind), Some(SizeAxis::W));
    let h = clamp_size(input.frame.h, Some(input.frame.kind), Some(SizeAxis::H));
    let page_id = view_page_id(&doc.pages, Some(&input.frame.page_id)).to_owned();
    let on_page: Vec<&DesignFrame> = doc.frames.iter().filter(|f| f.page_id == page_id).collect();
    if doc.frames.len() >= DesignCanvasLimits::FRAMES || on_page.len() >= DesignCanvasLimits::FRAMES_PER_PAGE {
        return PlaceFrameResult::Limit;
    }

    let group: Option<&DesignFrame> = match input.frame.group_id.as_deref() {
        Some(gid) if !is_design_container(input.frame.kind) => {
            on_page.iter().copied().find(|f| f.id == gid && is_design_container(f.kind))
        }
        _ => None,
    };

    let position: DesignPoint = if let (Some(x), Some(y)) = (input.x, input.y) {
        DesignPoint { x, y }
    } else if let Some(grp) = group {
        let members: Vec<&DesignFrame> =
            on_page.iter().copied().filter(|f| f.group_id.as_deref() == Some(grp.id.as_str())).collect();
        let mut pos = match members.last() {
            Some(last) => DesignPoint { x: last.x + last.w + DESIGN_FRAME_GAP, y: last.y },
            None => DesignPoint { x: grp.x + GROUP_INSET_X, y: grp.y + GROUP_INSET_Y },
        };
        if !members.is_empty() && grp.kind == DesignFrameKind::Frame && pos.x + w > grp.x + grp.w - GroupPadding::RIGHT
        {
            let max_bottom = members.iter().map(|m| m.y + m.h).fold(f64::NEG_INFINITY, f64::max);
            pos = DesignPoint { x: grp.x + GROUP_INSET_X, y: max_bottom + DESIGN_FRAME_GAP };
        }
        pos
    } else {
        let ungrouped: Vec<&DesignFrame> = on_page.iter().copied().filter(|f| f.group_id.is_none()).collect();
        let in_view: Vec<&DesignFrame> = ungrouped
            .iter()
            .copied()
            .filter(|f| overlaps_box(DesignBox { x: f.x, y: f.y, w: f.w, h: f.h }, view))
            .collect();
        let mut pos = match in_view.last() {
            Some(last) => DesignPoint { x: last.x + last.w + DESIGN_FRAME_GAP, y: last.y },
            None => DesignPoint { x: view.x + (view.w - w) / 2.0, y: view.y + (view.h - h) / 2.0 },
        };
        while let Some(blocker) = ungrouped.iter().copied().find(|f| {
            overlaps_box(DesignBox { x: f.x, y: f.y, w: f.w, h: f.h }, DesignBox { x: pos.x, y: pos.y, w, h })
        }) {
            pos = DesignPoint { x: blocker.x + blocker.w + DESIGN_FRAME_GAP, y: pos.y };
        }
        pos
    };

    let id = new_id();
    let mut placed = input.frame;
    placed.id = id.clone();
    placed.page_id = page_id;
    placed.group_id = group.map(|g| g.id.clone());
    placed.x = clamp_coord(position.x);
    placed.y = clamp_coord(position.y);
    placed.w = w;
    placed.h = h;

    let mut frames = doc.frames.clone();
    frames.push(placed.clone());
    if let Some(grp) = group
        && grp.locked != Some(true)
    {
        for entry in &mut frames {
            if entry.id == grp.id {
                if grp.kind == DesignFrameKind::Group {
                    *entry = grow_group_to_hold(entry, &placed);
                } else {
                    let grown = grow_group_to_hold(entry, &placed);
                    if grown.h != entry.h {
                        entry.h = grown.h;
                    }
                }
            }
        }
    }
    let mut next = doc.clone();
    next.frames = frames;
    PlaceFrameResult::Placed { id, doc: sync_connectors(&next) }
}

/// A group grown right and down, if needed, to hold `member` with `GroupPadding` to spare.
pub fn grow_group_to_hold(group: &DesignFrame, member: &DesignFrame) -> DesignFrame {
    let right = member.x + member.w + GroupPadding::RIGHT;
    let bottom = member.y + member.h + GroupPadding::BOTTOM;
    let w = if right > group.x + group.w { clamp_size(right - group.x, Some(group.kind), None) } else { group.w };
    let h = if bottom > group.y + group.h { clamp_size(bottom - group.y, Some(group.kind), None) } else { group.h };
    if w == group.w && h == group.h {
        return group.clone();
    }
    let mut next = group.clone();
    next.w = w;
    next.h = h;
    next
}

/// Fits each unlocked group named in `ids` to its members again.
pub fn refit_groups<'a>(doc: &DesignCanvas, ids: impl IntoIterator<Item = Option<&'a str>>) -> DesignCanvas {
    let mut seen = HashSet::new();
    let mut next = doc.clone();
    for maybe_id in ids {
        let Some(id) = maybe_id else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let Some(group) = next.frames.iter().find(|f| f.id == id).cloned() else {
            continue;
        };
        if group.kind != DesignFrameKind::Group || group.locked == Some(true) {
            continue;
        }
        let fitted = fit_group_to_members(&next, id);
        if group.created_by == DesignAuthor::Aiden || fitted == next {
            next = fitted;
            continue;
        }
        let Some(fit) = fitted.frames.iter().find(|f| f.id == id) else {
            continue;
        };
        let x = group.x.min(fit.x);
        let y = group.y.min(fit.y);
        let w = clamp_size((group.x + group.w).max(fit.x + fit.w) - x, Some(group.kind), None);
        let h = clamp_size((group.y + group.h).max(fit.y + fit.h) - y, Some(group.kind), None);
        if x == group.x && y == group.y && w == group.w && h == group.h {
            continue;
        }
        let mut updated = next.clone();
        for entry in &mut updated.frames {
            if entry.id == id {
                entry.x = x;
                entry.y = y;
                entry.w = w;
                entry.h = h;
            }
        }
        next = sync_connectors(&updated);
    }
    next
}

/// Fits a group or artboard snugly around its members, `GroupPadding` in from each edge.
pub fn fit_group_to_members(doc: &DesignCanvas, group_id: &str) -> DesignCanvas {
    let Some(group) = doc.frames.iter().find(|f| f.id == group_id && is_design_container(f.kind)) else {
        return doc.clone();
    };
    let members: Vec<&DesignFrame> =
        doc.frames.iter().filter(|f| f.group_id.as_deref() == Some(group_id) && f.page_id == group.page_id).collect();
    if members.is_empty() {
        return doc.clone();
    }
    let left = members.iter().map(|m| m.x).fold(f64::INFINITY, f64::min) - GroupPadding::LEFT;
    let top = members.iter().map(|m| m.y).fold(f64::INFINITY, f64::min) - GroupPadding::TOP;
    let right = members.iter().map(|m| m.x + m.w).fold(f64::NEG_INFINITY, f64::max) + GroupPadding::RIGHT;
    let bottom = members.iter().map(|m| m.y + m.h).fold(f64::NEG_INFINITY, f64::max) + GroupPadding::BOTTOM;
    let x = clamp_coord(left);
    let y = clamp_coord(top);
    let w = clamp_size(right - left, Some(group.kind), None);
    let h = clamp_size(bottom - top, Some(group.kind), None);
    if x == group.x && y == group.y && w == group.w && h == group.h {
        return doc.clone();
    }
    let mut updated = doc.clone();
    for entry in &mut updated.frames {
        if entry.id == group_id {
            entry.x = x;
            entry.y = y;
            entry.w = w;
            entry.h = h;
        }
    }
    sync_connectors(&updated)
}

/// Which side of a frame another goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignBeside {
    /// Right of anchor.
    Right,
    /// Left of anchor.
    Left,
    /// Below anchor.
    Below,
    /// Above anchor.
    Above,
}

/// Where a box of `(w, h)` goes beside `anchor`: 64 px off the chosen side, avoiding `others`.
pub fn beside_box(anchor: DesignBox, w: f64, h: f64, side: DesignBeside, others: &[DesignBox]) -> DesignPoint {
    let step = |from: DesignBox| -> DesignPoint {
        match side {
            DesignBeside::Right => DesignPoint { x: from.x + from.w + DESIGN_FRAME_GAP, y: anchor.y },
            DesignBeside::Left => DesignPoint { x: from.x - DESIGN_FRAME_GAP - w, y: anchor.y },
            DesignBeside::Below => DesignPoint { x: anchor.x, y: from.y + from.h + DESIGN_FRAME_GAP },
            DesignBeside::Above => DesignPoint { x: anchor.x, y: from.y - DESIGN_FRAME_GAP - h },
        }
    };
    let mut at = step(anchor);
    for _ in 0..=others.len() {
        let Some(blocker) =
            others.iter().copied().find(|entry| overlaps_box(*entry, DesignBox { x: at.x, y: at.y, w, h }))
        else {
            break;
        };
        at = step(blocker);
    }
    DesignPoint { x: clamp_coord(at.x), y: clamp_coord(at.y) }
}

/// Options for `copy_frames`.
#[derive(Debug, Clone, Copy)]
pub struct CopyFramesOptions {
    /// Horizontal offset.
    pub dx: f64,
    /// Vertical offset.
    pub dy: f64,
    /// Author of the copied frames.
    pub created_by: DesignAuthor,
    /// Whether copied containers keep their `locked` flag.
    pub keep_group_lock: bool,
}

/// Result of `copy_frames`.
#[derive(Debug, Clone, PartialEq)]
pub struct CopyFramesResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Map from source frame id to copied frame id.
    pub copies: HashMap<String, String>,
    /// Styles frame ids that were not copied because one already exists on the page.
    pub existing: Vec<String>,
}

/// Copies frames moved by `(dx, dy)`. Returns `None` when the copies would pass the frame limits.
pub fn copy_frames(
    doc: &DesignCanvas,
    ids: &[&str],
    mut new_id: impl FnMut() -> String,
    options: CopyFramesOptions,
) -> Option<CopyFramesResult> {
    let chosen: HashSet<&str> = ids.iter().copied().collect();
    let group_ids: HashSet<&str> = doc
        .frames
        .iter()
        .filter(|f| chosen.contains(f.id.as_str()) && is_design_container(f.kind))
        .map(|f| f.id.as_str())
        .collect();
    let reached: Vec<&DesignFrame> = doc
        .frames
        .iter()
        .filter(|f| chosen.contains(f.id.as_str()) || f.group_id.as_deref().is_some_and(|gid| group_ids.contains(gid)))
        .collect();
    let existing: Vec<String> =
        reached.iter().filter(|f| f.kind == DesignFrameKind::Styles).map(|f| f.id.clone()).collect();
    let sources: Vec<&DesignFrame> = reached.into_iter().filter(|f| f.kind != DesignFrameKind::Styles).collect();
    if sources.is_empty() {
        return Some(CopyFramesResult { doc: doc.clone(), copies: HashMap::new(), existing });
    }
    if doc.frames.len() + sources.len() > DesignCanvasLimits::FRAMES {
        return None;
    }
    let page_id = &sources[0].page_id;
    let on_page = doc.frames.iter().filter(|f| &f.page_id == page_id).count();
    if on_page + sources.len() > DesignCanvasLimits::FRAMES_PER_PAGE {
        return None;
    }

    let mut ordered: Vec<&DesignFrame> = Vec::with_capacity(sources.len());
    ordered.extend(sources.iter().copied().filter(|f| is_design_container(f.kind)));
    ordered.extend(sources.iter().copied().filter(|f| !is_design_container(f.kind)));

    let mut copies: HashMap<String, String> = HashMap::new();
    for frame in &ordered {
        copies.insert(frame.id.clone(), new_id());
    }
    let locked_groups: HashSet<&str> = doc
        .frames
        .iter()
        .filter(|f| f.locked == Some(true) && is_design_container(f.kind))
        .map(|f| f.id.as_str())
        .collect();

    let mut added: Vec<DesignFrame> = Vec::with_capacity(ordered.len());
    for frame in ordered {
        let group_id = frame.group_id.as_deref().and_then(|gid| {
            if let Some(copy_gid) = copies.get(gid) {
                Some(copy_gid.clone())
            } else if locked_groups.contains(gid) {
                None
            } else {
                Some(gid.to_owned())
            }
        });
        let ends = frame.ends.as_ref().map(|[a, b]| {
            let map_end = |end: &DesignConnectorEnd| -> DesignConnectorEnd {
                if let Some(ref fid) = end.frame_id
                    && let Some(target) = copies.get(fid)
                {
                    let mut c = end.clone();
                    c.frame_id = Some(target.clone());
                    return c;
                }
                DesignConnectorEnd {
                    x: clamp_coord(end.x + options.dx),
                    y: clamp_coord(end.y + options.dy),
                    frame_id: None,
                    side: None,
                }
            };
            [map_end(a), map_end(b)]
        });
        let mut copy = frame.clone();
        copy.id = copies.get(&frame.id).cloned().unwrap_or_default();
        copy.x = clamp_coord(frame.x + options.dx);
        copy.y = clamp_coord(frame.y + options.dy);
        copy.group_id = group_id;
        copy.ends = ends;
        copy.measures = None;
        copy.ready_for_dev = None;
        copy.locked =
            (frame.locked == Some(true) && options.keep_group_lock && is_design_container(frame.kind)).then_some(true);
        copy.created_by = options.created_by;
        added.push(copy);
    }

    let mut next = doc.clone();
    next.frames.extend(added);
    Some(CopyFramesResult { doc: sync_connectors(&next), copies, existing })
}
