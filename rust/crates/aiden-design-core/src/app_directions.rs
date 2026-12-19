//! Directions of a live app page (`renderer/shared/design-canvas/app-directions.ts`): identifying
//! direction variants (`-v2`..`-v9`), enumerating a set's directions, and computing Adopt's canvas
//! changes.

use std::collections::HashSet;

use indexmap::IndexMap;

use crate::app_variants::variant_root_of;
pub use crate::chip_keys::page_path;
use crate::comments::comments_without_frames;
use crate::connectors::sync_connectors;
use crate::placement::{fit_group_to_members, refit_groups};
use crate::schema::{DesignCanvas, DesignFrame, DesignFrameKind};

/// Strip a trailing `-v2`..`-v9` suffix; returns `name` unchanged if stripping would leave it empty.
pub fn strip_variant(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() >= 3 && bytes[bytes.len() - 3] == b'-' && bytes[bytes.len() - 2] == b'v' {
        let d = bytes[bytes.len() - 1];
        if (b'2'..=b'9').contains(&d) {
            let stripped = &name[..bytes.len() - 3];
            if !stripped.is_empty() {
                return stripped;
            }
        }
    }
    name
}

/// The base path a page's variants are named from: last segment without `-v2`..`-v9`, and `/` as `"/index"`.
pub fn variant_base(page: &str) -> String {
    if page == "/" {
        return "/index".to_owned();
    }
    match page.rfind('/') {
        Some(slash) => format!("{}{}", &page[..=slash], strip_variant(&page[slash + 1..])),
        None => strip_variant(page).to_owned(),
    }
}

/// Whether a page path is an original's, not a direction copy's.
pub fn is_original_path(page: &str) -> bool {
    page == "/" || variant_base(page) == page
}

/// Direction `n`'s page path for an original's page path: `/pricing` -> `/pricing-v2`, `/` -> `/index-v2`.
pub fn direction_path_of(original_path: &str, n: u8) -> String {
    format!("{}-v{n}", variant_base(original_path))
}

fn direction_number(original_path: &str, page: &str) -> Option<u8> {
    if !is_original_path(original_path) {
        return None;
    }
    let prefix = format!("{}-v", variant_base(original_path));
    let digit = page.strip_prefix(&prefix)?;
    let bytes = digit.as_bytes();
    if bytes.len() == 1 && (b'2'..=b'9').contains(&bytes[0]) { Some(bytes[0] - b'0') } else { None }
}

fn root_of(frame: &DesignFrame) -> &str {
    frame.app_root.as_deref().unwrap_or(".")
}

fn path_of(frame: &DesignFrame) -> Option<String> {
    frame.route.as_deref().map(|r| page_path(r).0)
}

fn is_app_with_route(frame: &DesignFrame) -> bool {
    frame.kind == DesignFrameKind::App && frame.route.is_some()
}

/// Details of a direction frame (`DirectionOf`).
#[derive(Debug, Clone, PartialEq)]
pub struct DirectionOf<'a> {
    /// Original app frame.
    pub original: &'a DesignFrame,
    /// Direction app frame.
    pub direction: &'a DesignFrame,
    /// Direction number (`2..=9`) derived from the page path.
    pub n: u8,
    /// Base path of the original (e.g. `"/pricing"` or `"/index"`).
    pub base: String,
}

/// Return direction details if `frame_id` is a direction of an original app frame on the same page
/// and app root.
pub fn direction_of<'a>(doc: &'a DesignCanvas, frame_id: &str) -> Option<DirectionOf<'a>> {
    let direction = doc.frames.iter().find(|entry| entry.id == frame_id)?;
    if !is_app_with_route(direction) || direction.variant_of.is_none() {
        return None;
    }
    let original = variant_root_of(doc, direction);
    if std::ptr::eq(original, direction) || !is_app_with_route(original) || root_of(original) != root_of(direction) {
        return None;
    }
    let original_path = path_of(original)?;
    let direction_path = path_of(direction)?;
    let n = direction_number(&original_path, &direction_path)?;
    Some(DirectionOf { original, direction, n, base: variant_base(&original_path) })
}

/// Result of [`set_directions`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetDirections {
    /// Distinct direction page paths in `original`'s set, sorted by `n`.
    pub paths: Vec<String>,
    /// All app frame ids across all pages matching those direction paths and app root.
    pub frame_ids: Vec<String>,
    /// Other viewport frames of the original's own page path in the set.
    pub views: Vec<String>,
}

/// Enumerate the directions and views of `original`'s set.
pub fn set_directions(doc: &DesignCanvas, original: &DesignFrame) -> SetDirections {
    if !is_app_with_route(original) {
        return SetDirections::default();
    }
    let app_root = root_of(original);
    let Some(original_path) = path_of(original) else {
        return SetDirections::default();
    };
    let mut numbers: IndexMap<String, u8> = IndexMap::new();
    let mut views = Vec::new();
    for member in &doc.frames {
        if member.page_id != original.page_id
            || member.variant_of.as_deref() != Some(original.id.as_str())
            || member.id == original.id
            || !is_app_with_route(member)
            || root_of(member) != app_root
        {
            continue;
        }
        let Some(page) = path_of(member) else {
            continue;
        };
        if page == original_path {
            views.push(member.id.clone());
            continue;
        }
        if let Some(n) = direction_number(&original_path, &page) {
            numbers.insert(page, n);
        }
    }
    let mut paths: Vec<(String, u8)> = numbers.into_iter().collect();
    paths.sort_by_key(|(_, n)| *n);
    let sorted_paths: Vec<String> = paths.into_iter().map(|(p, _)| p).collect();
    let wanted: HashSet<&str> = sorted_paths.iter().map(String::as_str).collect();
    let frame_ids: Vec<String> = doc
        .frames
        .iter()
        .filter(|entry| {
            is_app_with_route(entry)
                && root_of(entry) == app_root
                && entry.id != original.id
                && path_of(entry).is_some_and(|p| wanted.contains(p.as_str()))
        })
        .map(|entry| entry.id.clone())
        .collect();
    SetDirections { paths: sorted_paths, frame_ids, views }
}

/// Input to [`adopt_locked_frames`] and [`adopt_canvas_change`].
#[derive(Debug, Clone, Copy)]
pub struct AdoptCanvasInput<'a> {
    /// Original app frame id.
    pub original_id: &'a str,
    /// App root path.
    pub app_root: &'a str,
    /// Direction page paths being removed by Adopt.
    pub direction_paths: &'a [&'a str],
}

fn direction_frames<'a>(doc: &'a DesignCanvas, input: AdoptCanvasInput<'_>) -> Vec<&'a DesignFrame> {
    let paths: HashSet<&str> = input.direction_paths.iter().copied().collect();
    doc.frames
        .iter()
        .filter(|entry| {
            entry.id != input.original_id
                && is_app_with_route(entry)
                && root_of(entry) == input.app_root
                && path_of(entry).is_some_and(|p| paths.contains(p.as_str()))
        })
        .collect()
}

fn groups_holding<'a>(doc: &'a DesignCanvas, frames: &[&DesignFrame]) -> Vec<&'a DesignFrame> {
    let ids: HashSet<&str> = frames.iter().filter_map(|f| f.group_id.as_deref()).collect();
    doc.frames.iter().filter(|entry| entry.kind == DesignFrameKind::Group && ids.contains(entry.id.as_str())).collect()
}

/// Frame/group ids that Adopt would modify or remove that are currently locked.
pub fn adopt_locked_frames(doc: &DesignCanvas, input: AdoptCanvasInput<'_>) -> Vec<String> {
    let removed = direction_frames(doc, input);
    let original = doc.frames.iter().find(|entry| entry.id == input.original_id);
    let mut locked = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |id: &str| {
        if seen.insert(id.to_owned()) {
            locked.push(id.to_owned());
        }
    };
    if let Some(orig) = original
        && orig.locked == Some(true)
    {
        push(&orig.id);
    }
    for entry in &removed {
        if entry.locked == Some(true) {
            push(&entry.id);
        }
    }
    for grp in groups_holding(doc, &removed) {
        if grp.locked == Some(true) {
            push(&grp.id);
        }
    }
    locked
}

/// Result of [`adopt_canvas_change`].
#[derive(Debug, Clone, PartialEq)]
pub struct AdoptCanvasResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Removed direction app frame ids.
    pub removed: Vec<String>,
    /// Dissolved group frame ids.
    pub groups: Vec<String>,
}

/// Remove direction frames, their comments, dissolve groups left with <= 1 member, fit the set's
/// group, refit other groups, and re-sync connectors.
pub fn adopt_canvas_change(doc: &DesignCanvas, input: AdoptCanvasInput<'_>) -> AdoptCanvasResult {
    let leaving = direction_frames(doc, input);
    if leaving.is_empty() {
        return AdoptCanvasResult { doc: doc.clone(), removed: Vec::new(), groups: Vec::new() };
    }
    let removed: Vec<String> = leaving.iter().map(|entry| entry.id.clone()).collect();
    let gone: HashSet<String> = removed.iter().cloned().collect();
    let original = doc.frames.iter().find(|entry| entry.id == input.original_id);
    let touched: Vec<&DesignFrame> =
        groups_holding(doc, &leaving).into_iter().filter(|entry| entry.locked != Some(true)).collect();

    let mut dissolved = Vec::new();
    let mut fitted = Vec::new();
    for group in touched {
        let left_count = doc
            .frames
            .iter()
            .filter(|entry| {
                entry.group_id.as_deref() == Some(group.id.as_str())
                    && entry.page_id == group.page_id
                    && !gone.contains(&entry.id)
            })
            .count();
        if left_count <= 1 {
            dissolved.push(group.id.clone());
        } else {
            fitted.push(group.id.clone());
        }
    }

    let mut deleted: HashSet<String> = gone;
    for gid in &dissolved {
        deleted.insert(gid.clone());
    }
    let ungrouped: HashSet<&str> = dissolved.iter().map(String::as_str).collect();

    let frames: Vec<DesignFrame> = doc
        .frames
        .iter()
        .filter(|entry| !deleted.contains(&entry.id))
        .cloned()
        .map(|mut entry| {
            if entry.group_id.as_deref().is_some_and(|gid| ungrouped.contains(gid)) {
                entry.group_id = None;
            }
            entry
        })
        .collect();

    let mut next_doc = doc.clone();
    next_doc.frames = frames;
    next_doc.comments = comments_without_frames(&doc.comments, &deleted);
    next_doc = sync_connectors(&next_doc);

    let set_group = original.and_then(|o| o.group_id.as_deref()).filter(|gid| fitted.iter().any(|f| f == gid));
    if let Some(sg) = set_group {
        next_doc = fit_group_to_members(&next_doc, sg);
    }
    let other_fitted: Vec<Option<&str>> =
        fitted.iter().filter(|id| Some(id.as_str()) != set_group).map(|id| Some(id.as_str())).collect();
    next_doc = refit_groups(&next_doc, other_fitted);

    AdoptCanvasResult { doc: next_doc, removed, groups: dissolved }
}
