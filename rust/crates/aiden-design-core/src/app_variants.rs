//! Variant sets of live app frames (`renderer/shared/design-canvas/app-variants.ts`): placing a
//! new variant right of its set and joining an existing app frame into a set.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::app_frame::{AppViewport, app_frame_box};
use crate::connectors::{DesignBox, sync_connectors};
use crate::placement::{
    DESIGN_FRAME_GAP, PlaceFrameInput, PlaceFrameResult, clamp_coord, fit_group_to_members, grow_group_to_hold,
    place_frame, refit_groups,
};
use crate::schema::{
    DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignGuide, is_design_container,
};
use crate::unicode_prefix::slice_utf16_floor;

const VARIANT_GROUP_W: f64 = 640.0;
const VARIANT_GROUP_H: f64 = 400.0;

/// Optional look fields applied when placing an app variant.
#[derive(Debug, Clone, Default)]
pub struct AppVariantStyle {
    /// Optional layout guide overlay.
    pub guide: Option<DesignGuide>,
}

/// Input for [`place_app_variant`].
#[derive(Debug, Clone)]
pub struct AppVariantInput {
    /// New frame id.
    pub id: String,
    /// Group id to use if the original has no group yet.
    pub group_id: String,
    /// Frame title.
    pub title: String,
    /// App route.
    pub route: String,
    /// Viewport size in CSS px.
    pub viewport: AppViewport,
    /// Draw scale.
    pub scale: f64,
    /// Optional short variant label.
    pub label: Option<String>,
    /// Author (`aiden` or `person`).
    pub created_by: DesignAuthor,
    /// Optional look fields.
    pub style: AppVariantStyle,
}

/// Reason placing a variant was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppVariantRefusal {
    /// Original or frame is locked.
    Locked,
    /// Containing or vacated group is locked.
    LockedGroup,
    /// Page frame limit reached.
    PageFull,
    /// Canvas frame limit reached.
    CanvasFull,
}

/// Reason joining an existing frame into a variant set was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JoinAppVariantRefusal {
    /// Original or frame is locked.
    Locked,
    /// Containing or vacated group is locked.
    LockedGroup,
    /// Page frame limit reached.
    PageFull,
    /// Canvas frame limit reached.
    CanvasFull,
    /// Frame was not found or not an app frame on the same page.
    NotFound,
    /// Frame was placed by the person and is never moved.
    Person,
}

/// Result of [`place_app_variant`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedAppVariant {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Newly placed variant frame id.
    pub frame_id: String,
}

/// Result of [`join_app_variant`].
#[derive(Debug, Clone, PartialEq)]
pub struct JoinedAppVariant {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// True if the frame was moved into the set; false if already in it or joining original to itself.
    pub joined: bool,
}

/// The frame a variant set hangs off: the app frame `frame.variant_of` names on its page, or
/// `frame` itself.
pub fn variant_root_of<'a>(doc: &'a DesignCanvas, frame: &'a DesignFrame) -> &'a DesignFrame {
    let Some(ref root_id) = frame.variant_of else {
        return frame;
    };
    doc.frames
        .iter()
        .find(|entry| entry.id == *root_id && entry.kind == DesignFrameKind::App && entry.page_id == frame.page_id)
        .unwrap_or(frame)
}

/// Place a new variant of `original` right of its set, top-aligned, in `original`'s group or in a
/// newly created group around both.
pub fn place_app_variant(
    doc: &DesignCanvas,
    original: &DesignFrame,
    input: AppVariantInput,
) -> Result<PlacedAppVariant, AppVariantRefusal> {
    if original.locked == Some(true) {
        return Err(AppVariantRefusal::Locked);
    }
    let page_id = &original.page_id;
    let group = original.group_id.as_deref().and_then(|gid| {
        doc.frames.iter().find(|entry| entry.id == gid && is_design_container(entry.kind) && entry.page_id == *page_id)
    });
    if group.is_some_and(|g| g.locked == Some(true)) {
        return Err(AppVariantRefusal::LockedGroup);
    }
    let adding = if group.is_some() { 1 } else { 2 };
    let on_page = doc.frames.iter().filter(|entry| entry.page_id == *page_id).count();
    if on_page + adding > DesignCanvasLimits::FRAMES_PER_PAGE {
        return Err(AppVariantRefusal::PageFull);
    }
    if doc.frames.len() + adding > DesignCanvasLimits::FRAMES {
        return Err(AppVariantRefusal::CanvasFull);
    }

    let max_right = doc
        .frames
        .iter()
        .filter(|entry| {
            entry.page_id == *page_id
                && (entry.id == original.id || entry.variant_of.as_deref() == Some(original.id.as_str()))
        })
        .map(|entry| entry.x + entry.w)
        .fold(f64::NEG_INFINITY, f64::max);
    let at_x = max_right + DESIGN_FRAME_GAP;
    let at_y = original.y;

    let (box_w, box_h) = app_frame_box(input.viewport, input.scale);
    let mut frame = DesignFrame::new(&input.id, DesignFrameKind::App, &input.title, page_id);
    frame.x = at_x;
    frame.y = at_y;
    frame.w = box_w as f64;
    frame.h = box_h as f64;
    frame.created_by = input.created_by;
    frame.app_root = original.app_root.clone();
    frame.route = Some(input.route);
    frame.viewport = Some(input.viewport);
    frame.scale = Some(input.scale);
    frame.label = input.label.filter(|s| !s.is_empty());
    frame.variant_of = Some(original.id.clone());
    frame.group_id = group.map(|g| g.id.clone());
    if let Some(guide) = input.style.guide {
        frame.guide = Some(guide);
    }

    let placed_id = input.id.clone();
    let placed = place_frame(
        doc,
        PlaceFrameInput { frame, x: Some(at_x), y: Some(at_y) },
        DesignBox { x: at_x, y: at_y, w: 0.0, h: 0.0 },
        || placed_id.clone(),
    );
    let mut next = match placed {
        PlaceFrameResult::Placed { doc, .. } => doc,
        PlaceFrameResult::Limit => return Err(AppVariantRefusal::CanvasFull),
    };
    next = refit_groups(&next, [group.map(|g| g.id.as_str())]);
    if group.is_none() {
        let members: HashSet<&str> = [original.id.as_str(), input.id.as_str()].into_iter().collect();
        for entry in &mut next.frames {
            if members.contains(entry.id.as_str()) {
                entry.group_id = Some(input.group_id.clone());
            }
        }
        let group_title =
            slice_utf16_floor(original.route.as_deref().unwrap_or("/"), DesignCanvasLimits::TITLE_CHARS).to_owned();
        let mut new_group = DesignFrame::new(&input.group_id, DesignFrameKind::Group, group_title, page_id);
        new_group.x = original.x;
        new_group.y = original.y;
        new_group.w = VARIANT_GROUP_W;
        new_group.h = VARIANT_GROUP_H;
        new_group.created_by = input.created_by;
        next.frames.push(new_group);
        next = fit_group_to_members(&next, &input.group_id);
    }
    Ok(PlacedAppVariant { doc: next, frame_id: input.id })
}

/// Move an existing Aiden-placed app frame into `original`'s variant set.
pub fn join_app_variant(
    doc: &DesignCanvas,
    original: &DesignFrame,
    frame_id: &str,
    group_id: &str,
    created_by: DesignAuthor,
) -> Result<JoinedAppVariant, JoinAppVariantRefusal> {
    let Some(frame) = doc.frames.iter().find(|entry| entry.id == frame_id) else {
        return Err(JoinAppVariantRefusal::NotFound);
    };
    if frame.kind != DesignFrameKind::App || frame.page_id != original.page_id {
        return Err(JoinAppVariantRefusal::NotFound);
    }
    if frame.id == original.id || frame.variant_of.as_deref() == Some(original.id.as_str()) {
        return Ok(JoinedAppVariant { doc: doc.clone(), joined: false });
    }
    if frame.created_by == DesignAuthor::Person {
        return Err(JoinAppVariantRefusal::Person);
    }
    if original.locked == Some(true) || frame.locked == Some(true) {
        return Err(JoinAppVariantRefusal::Locked);
    }
    let page_id = &original.page_id;
    let group = original.group_id.as_deref().and_then(|gid| {
        doc.frames.iter().find(|entry| entry.id == gid && is_design_container(entry.kind) && entry.page_id == *page_id)
    });
    if group.is_some_and(|g| g.locked == Some(true)) {
        return Err(JoinAppVariantRefusal::LockedGroup);
    }
    let left = frame
        .group_id
        .as_deref()
        .filter(|gid| Some(*gid) != group.map(|g| g.id.as_str()))
        .and_then(|gid| doc.frames.iter().find(|entry| entry.id == gid));
    if left.is_some_and(|g| g.locked == Some(true)) {
        return Err(JoinAppVariantRefusal::LockedGroup);
    }
    let adding = if group.is_some() { 0 } else { 1 };
    let on_page = doc.frames.iter().filter(|entry| entry.page_id == *page_id).count();
    if on_page + adding > DesignCanvasLimits::FRAMES_PER_PAGE {
        return Err(JoinAppVariantRefusal::PageFull);
    }
    if doc.frames.len() + adding > DesignCanvasLimits::FRAMES {
        return Err(JoinAppVariantRefusal::CanvasFull);
    }

    let max_right = doc
        .frames
        .iter()
        .filter(|entry| {
            entry.id != frame.id
                && entry.page_id == *page_id
                && (entry.id == original.id || entry.variant_of.as_deref() == Some(original.id.as_str()))
        })
        .map(|entry| entry.x + entry.w)
        .fold(f64::NEG_INFINITY, f64::max);
    let x = clamp_coord(max_right + DESIGN_FRAME_GAP);
    let y = clamp_coord(original.y);
    let target_group_id = group.map(|g| g.id.clone()).unwrap_or_else(|| group_id.to_owned());

    let mut moved = frame.clone();
    moved.variant_of = Some(original.id.clone());
    moved.x = x;
    moved.y = y;
    moved.group_id = Some(target_group_id);

    let mut next = doc.clone();
    for entry in &mut next.frames {
        if entry.id == frame.id {
            *entry = moved.clone();
        } else if let Some(grp) = group
            && entry.id == grp.id
        {
            let grown = grow_group_to_hold(entry, &moved);
            if grp.kind == DesignFrameKind::Group || grown.h == entry.h {
                *entry = grown;
            } else {
                entry.h = grown.h;
            }
        }
    }

    if group.is_none() {
        for entry in &mut next.frames {
            if entry.id == original.id {
                entry.group_id = Some(group_id.to_owned());
            }
        }
        let group_title =
            slice_utf16_floor(original.route.as_deref().unwrap_or("/"), DesignCanvasLimits::TITLE_CHARS).to_owned();
        let mut new_group = DesignFrame::new(group_id, DesignFrameKind::Group, group_title, page_id);
        new_group.x = original.x;
        new_group.y = original.y;
        new_group.w = VARIANT_GROUP_W;
        new_group.h = VARIANT_GROUP_H;
        new_group.created_by = created_by;
        next.frames.push(new_group);
        next = fit_group_to_members(&next, group_id);
    }

    let synced = sync_connectors(&next);
    let final_doc = refit_groups(&synced, [group.map(|g| g.id.as_str()), left.map(|g| g.id.as_str())]);
    Ok(JoinedAppVariant { doc: final_doc, joined: true })
}
