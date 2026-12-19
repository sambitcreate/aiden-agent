//! The layer order of a canvas page (`renderer/shared/design-canvas/layers.ts`).

use std::collections::{HashMap, HashSet};

use crate::schema::{DesignCanvas, DesignFrame, is_design_container};

/// Node in a page's layer tree, front-most first.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignLayer {
    /// Frame represented by this layer row.
    pub frame: DesignFrame,
    /// Child layers belonging to this group or artboard.
    pub children: Vec<DesignLayer>,
}

/// Where a dragged layer lands: in front of the target (`Above`) or behind it (`Below`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignLayerPlace {
    /// In front of the target (higher in the layer list).
    Above,
    /// Behind the target (lower in the layer list).
    Below,
}

/// Step direction for `step_layer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignLayerDirection {
    /// Bring one step forward.
    Forward,
    /// Send one step backward.
    Backward,
}

fn on_page<'a>(doc: &'a DesignCanvas, page_id: &str) -> Vec<&'a DesignFrame> {
    doc.frames.iter().filter(|f| f.page_id == page_id).collect()
}

fn draw_order<'a>(frames: &[&'a DesignFrame]) -> Vec<&'a DesignFrame> {
    let mut out = Vec::with_capacity(frames.len());
    out.extend(frames.iter().copied().filter(|f| is_design_container(f.kind)));
    out.extend(frames.iter().copied().filter(|f| !is_design_container(f.kind)));
    out
}

fn parent_of<'a>(frame: &DesignFrame, by_id: &HashMap<&str, &'a DesignFrame>) -> Option<&'a str> {
    let parent = frame.group_id.as_deref().and_then(|gid| by_id.get(gid).copied())?;
    (parent.id != frame.id && is_design_container(parent.kind)).then_some(parent.id.as_str())
}

fn build_children<'a>(
    front: &[&'a DesignFrame],
    by_id: &HashMap<&str, &'a DesignFrame>,
    parent: Option<&str>,
    seen: &HashSet<&str>,
) -> Vec<DesignLayer> {
    front
        .iter()
        .copied()
        .filter(|f| parent_of(f, by_id) == parent && !seen.contains(f.id.as_str()))
        .map(|f| {
            let mut next_seen = seen.clone();
            next_seen.insert(f.id.as_str());
            DesignLayer { frame: f.clone(), children: build_children(front, by_id, Some(f.id.as_str()), &next_seen) }
        })
        .collect()
}

/// The layer tree of one page, front-most first.
pub fn design_layers(doc: &DesignCanvas, page_id: &str) -> Vec<DesignLayer> {
    let frames = on_page(doc, page_id);
    let by_id: HashMap<&str, &DesignFrame> = frames.iter().copied().map(|f| (f.id.as_str(), f)).collect();
    let mut front = draw_order(&frames);
    front.reverse();
    build_children(&front, &by_id, None, &HashSet::new())
}

fn siblings<'a>(doc: &'a DesignCanvas, frame: &DesignFrame) -> Vec<&'a DesignFrame> {
    let frames = on_page(doc, &frame.page_id);
    let by_id: HashMap<&str, &DesignFrame> = frames.iter().copied().map(|f| (f.id.as_str(), f)).collect();
    let parent = parent_of(frame, &by_id);
    let container = is_design_container(frame.kind);
    draw_order(&frames)
        .into_iter()
        .filter(|entry| parent_of(entry, &by_id) == parent && is_design_container(entry.kind) == container)
        .collect()
}

/// Moves `id` just in front of `target_id` (`Above`) or just behind it (`Below`).
pub fn reorder_layer(doc: &DesignCanvas, id: &str, target_id: &str, place: DesignLayerPlace) -> DesignCanvas {
    if id == target_id {
        return doc.clone();
    }
    let Some(frame) = doc.frames.iter().find(|f| f.id == id) else {
        return doc.clone();
    };
    let Some(target) = doc.frames.iter().find(|f| f.id == target_id) else {
        return doc.clone();
    };
    if frame.page_id != target.page_id {
        return doc.clone();
    }
    if !siblings(doc, frame).iter().any(|s| s.id == target_id) {
        return doc.clone();
    }
    let mut rest: Vec<DesignFrame> = doc.frames.iter().filter(|f| f.id != id).cloned().collect();
    let Some(at) = rest.iter().position(|f| f.id == target_id) else {
        return doc.clone();
    };
    let insert_at = if place == DesignLayerPlace::Above { at + 1 } else { at };
    rest.insert(insert_at, frame.clone());
    if rest.iter().zip(doc.frames.iter()).all(|(a, b)| a.id == b.id) {
        return doc.clone();
    }
    let mut next = doc.clone();
    next.frames = rest;
    next
}

/// Brings `id` one step forward or sends it one step back.
pub fn step_layer(doc: &DesignCanvas, id: &str, direction: DesignLayerDirection) -> DesignCanvas {
    let Some(frame) = doc.frames.iter().find(|f| f.id == id) else {
        return doc.clone();
    };
    let order = siblings(doc, frame);
    let Some(index) = order.iter().position(|f| f.id == id) else {
        return doc.clone();
    };
    let neighbour = match direction {
        DesignLayerDirection::Forward => order.get(index + 1).copied(),
        DesignLayerDirection::Backward => index.checked_sub(1).and_then(|i| order.get(i).copied()),
    };
    match neighbour {
        Some(n) => reorder_layer(
            doc,
            id,
            &n.id,
            if direction == DesignLayerDirection::Forward { DesignLayerPlace::Above } else { DesignLayerPlace::Below },
        ),
        None => doc.clone(),
    }
}

/// Brings `id` in front of all its siblings.
pub fn bring_layer_to_front(doc: &DesignCanvas, id: &str) -> DesignCanvas {
    let Some(frame) = doc.frames.iter().find(|f| f.id == id) else {
        return doc.clone();
    };
    let order = siblings(doc, frame);
    match order.last() {
        Some(front) => reorder_layer(doc, id, &front.id, DesignLayerPlace::Above),
        None => doc.clone(),
    }
}

/// Sends `id` behind all its siblings.
pub fn send_layer_to_back(doc: &DesignCanvas, id: &str) -> DesignCanvas {
    let Some(frame) = doc.frames.iter().find(|f| f.id == id) else {
        return doc.clone();
    };
    let order = siblings(doc, frame);
    match order.first() {
        Some(back) => reorder_layer(doc, id, &back.id, DesignLayerPlace::Below),
        None => doc.clone(),
    }
}
