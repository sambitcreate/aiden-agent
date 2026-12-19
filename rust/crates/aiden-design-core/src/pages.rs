//! Page edits on the design canvas (`renderer/shared/design-canvas/pages.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use aiden_shared::js::is_js_whitespace;
use indexmap::IndexMap;
use regex::Regex;

use crate::connectors::sync_connectors;
use crate::placement::clamp_coord;
use crate::schema::{
    DesignCanvas, DesignCanvasLimits, DesignComment, DesignCommentAnchor, DesignConnectorEnd, DesignFrame,
    DesignFrameKind, DesignPage, is_design_container,
};
use crate::unicode_prefix::slice_utf16_floor;

static SOURCE_STAMP_SPLIT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^(.*?)(?::([0-9]{1,7}))?$").ok());

fn clean_name(name: Option<&str>) -> String {
    let raw = name.unwrap_or("");
    let mut collapsed = String::with_capacity(raw.len());
    let mut in_ws = false;
    for ch in raw.chars() {
        if is_js_whitespace(ch) {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let trimmed = collapsed.trim_matches(is_js_whitespace);
    slice_utf16_floor(trimmed, DesignCanvasLimits::PAGE_NAME_CHARS).to_owned()
}

/// `"Page N"` for the lowest N >= `pages.len() + 1` no page is called yet (case-insensitive).
pub fn next_page_name(doc: &DesignCanvas) -> String {
    let taken: HashSet<String> = doc.pages.iter().map(|p| p.name.to_lowercase()).collect();
    let mut index = doc.pages.len() + 1;
    loop {
        let name = format!("Page {index}");
        if !taken.contains(&name.to_lowercase()) {
            return name;
        }
        index += 1;
    }
}

/// Whether another page can be added under `DesignCanvasLimits::PAGES`.
pub fn can_add_page(doc: &DesignCanvas) -> bool {
    doc.pages.len() < DesignCanvasLimits::PAGES
}

/// Adds an empty page right after `after` (at the end when left out or gone).
pub fn add_page(doc: &DesignCanvas, id: &str, name: Option<&str>, after: Option<&str>) -> DesignCanvas {
    if !can_add_page(doc) || doc.pages.iter().any(|p| p.id == id) {
        return doc.clone();
    }
    let cleaned = clean_name(name);
    let page_name = if cleaned.is_empty() { next_page_name(doc) } else { cleaned };
    let page = DesignPage { id: id.to_owned(), name: page_name, named_for: None };
    let at = match after.and_then(|a| doc.pages.iter().position(|p| p.id == a)) {
        Some(idx) => idx + 1,
        None => doc.pages.len(),
    };
    let mut next = doc.clone();
    next.pages.insert(at, page);
    next
}

/// Renames a page. An empty name is refused. Clears `named_for` once renamed.
pub fn rename_page(doc: &DesignCanvas, id: &str, name: &str) -> DesignCanvas {
    let clean = clean_name(Some(name));
    let Some(idx) = doc.pages.iter().position(|p| p.id == id) else {
        return doc.clone();
    };
    if clean.is_empty() || doc.pages[idx].name == clean {
        return doc.clone();
    }
    let mut next = doc.clone();
    next.pages[idx] = DesignPage { id: id.to_owned(), name: clean, named_for: None };
    next
}

/// Copies a page and everything on it right after it, named `"<name> copy"`.
pub fn duplicate_page(
    doc: &DesignCanvas,
    id: &str,
    page_id: &str,
    mut new_frame_id: impl FnMut() -> String,
) -> DesignCanvas {
    let Some(source_idx) = doc.pages.iter().position(|p| p.id == id) else {
        return doc.clone();
    };
    if !can_add_page(doc) || doc.pages.iter().any(|p| p.id == page_id) {
        return doc.clone();
    }
    let source_name = &doc.pages[source_idx].name;
    let frames: Vec<&DesignFrame> = doc.frames.iter().filter(|f| f.page_id == id).collect();
    if doc.frames.len() + frames.len() > DesignCanvasLimits::FRAMES {
        return doc.clone();
    }
    let mut ids: HashMap<String, String> = HashMap::with_capacity(frames.len());
    for frame in &frames {
        ids.insert(frame.id.clone(), new_frame_id());
    }
    let copies: Vec<DesignFrame> = frames
        .iter()
        .map(|frame| {
            let mut copy = (*frame).clone();
            copy.id = ids.get(&frame.id).cloned().unwrap_or_default();
            copy.page_id = page_id.to_owned();
            copy.group_id = frame.group_id.as_deref().and_then(|gid| ids.get(gid).cloned());
            copy.ready_for_dev = None;
            copy.ends = frame.ends.as_ref().map(|[a, b]| {
                let map_end = |end: &DesignConnectorEnd| -> DesignConnectorEnd {
                    if let Some(ref fid) = end.frame_id
                        && let Some(target) = ids.get(fid)
                    {
                        let mut c = end.clone();
                        c.frame_id = Some(target.clone());
                        return c;
                    }
                    DesignConnectorEnd { x: end.x, y: end.y, frame_id: None, side: None }
                };
                [map_end(a), map_end(b)]
            });
            copy
        })
        .collect();
    let page =
        DesignPage { id: page_id.to_owned(), name: clean_name(Some(&format!("{source_name} copy"))), named_for: None };
    let mut next = doc.clone();
    next.pages.insert(source_idx + 1, page);
    next.frames.extend(copies);
    next
}

/// Deletes a page with its frames and comments. Chats whose page it was move to the first page left.
pub fn delete_page(doc: &DesignCanvas, id: &str) -> DesignCanvas {
    if doc.pages.len() <= 1 || !doc.pages.iter().any(|p| p.id == id) {
        return doc.clone();
    }
    let pages: Vec<DesignPage> = doc.pages.iter().filter(|p| p.id != id).cloned().collect();
    let first = pages[0].id.clone();
    let chat_pages: IndexMap<String, String> = doc
        .chat_pages
        .iter()
        .map(|(chat_id, pid)| (chat_id.clone(), if pid == id { first.clone() } else { pid.clone() }))
        .collect();
    let frames = doc.frames.iter().filter(|f| f.page_id != id).cloned().collect();
    let comments = doc.comments.iter().filter(|c| c.page_id != id).cloned().collect();
    let mut next = doc.clone();
    next.pages = pages;
    next.chat_pages = chat_pages;
    next.frames = frames;
    next.comments = comments;
    next
}

/// Moves a page one place earlier (`-1`) or later (`1`) in the list.
pub fn move_page(doc: &DesignCanvas, id: &str, step: i32) -> DesignCanvas {
    let Some(at) = doc.pages.iter().position(|p| p.id == id) else {
        return doc.clone();
    };
    let to = at as isize + step as isize;
    if to < 0 || (to as usize) >= doc.pages.len() {
        return doc.clone();
    }
    let mut next = doc.clone();
    next.pages.swap(at, to as usize);
    next
}

/// Result of `move_frames_to_page`.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveFramesResult {
    /// Updated canvas document.
    pub doc: DesignCanvas,
    /// Styles frame ids kept on their original page because the target page already had one for their app root.
    pub kept: Vec<String>,
}

/// Moves frames to another page, keeping their boxes.
pub fn move_frames_to_page(doc: &DesignCanvas, ids: &[&str], page_id: &str) -> MoveFramesResult {
    if !doc.pages.iter().any(|p| p.id == page_id) {
        return MoveFramesResult { doc: doc.clone(), kept: Vec::new() };
    }
    let mut chosen: HashSet<String> = ids.iter().map(|&s| s.to_owned()).collect();
    for frame in &doc.frames {
        if is_design_container(frame.kind) && chosen.contains(&frame.id) {
            for member in &doc.frames {
                if member.group_id.as_deref() == Some(frame.id.as_str()) {
                    chosen.insert(member.id.clone());
                }
            }
        }
    }
    let mut taken: HashSet<String> = doc
        .frames
        .iter()
        .filter(|f| f.kind == DesignFrameKind::Styles && f.page_id == page_id)
        .filter_map(|f| f.app_root.clone())
        .collect();
    let mut kept: Vec<String> = Vec::new();
    for frame in &doc.frames {
        if frame.kind != DesignFrameKind::Styles || !chosen.contains(&frame.id) || frame.page_id == page_id {
            continue;
        }
        let Some(ref root) = frame.app_root else {
            continue;
        };
        if taken.contains(root) {
            chosen.remove(&frame.id);
            kept.push(frame.id.clone());
        } else {
            taken.insert(root.clone());
        }
    }
    let kept_ids: HashSet<&str> = kept.iter().map(String::as_str).collect();
    let mut changed = false;
    let frames: Vec<DesignFrame> = doc
        .frames
        .iter()
        .map(|frame| {
            if kept_ids.contains(frame.id.as_str()) && frame.group_id.as_deref().is_some_and(|gid| chosen.contains(gid))
            {
                changed = true;
                let mut f = frame.clone();
                f.group_id = None;
                return f;
            }
            if !chosen.contains(&frame.id) || frame.page_id == page_id {
                return frame.clone();
            }
            changed = true;
            let keeps_group = frame.group_id.as_deref().is_some_and(|gid| chosen.contains(gid));
            let mut f = frame.clone();
            f.page_id = page_id.to_owned();
            f.x = clamp_coord(frame.x);
            f.y = clamp_coord(frame.y);
            if !keeps_group {
                f.group_id = None;
            }
            f
        })
        .collect();
    if !changed {
        return MoveFramesResult { doc: doc.clone(), kept };
    }
    let comments: Vec<DesignComment> = doc
        .comments
        .iter()
        .map(|c| {
            if c.frame_id.as_deref().is_some_and(|fid| chosen.contains(fid)) && c.page_id != page_id {
                let mut updated = c.clone();
                updated.page_id = page_id.to_owned();
                updated
            } else {
                c.clone()
            }
        })
        .collect();
    let mut next = doc.clone();
    next.frames = frames;
    next.comments = comments;
    MoveFramesResult { doc: sync_connectors(&next), kept }
}

/// Result of `append_canvas_pages`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppendCanvasPagesResult {
    /// Target canvas with source pages appended.
    pub doc: DesignCanvas,
    /// Newly appended page ids in order.
    pub page_ids: Vec<String>,
}

/// Appends `source`'s non-empty pages to `target`, remapping file/image paths and colliding ids.
pub fn append_canvas_pages(
    target: &DesignCanvas,
    source: &DesignCanvas,
    label: &str,
    path_map: &HashMap<String, String>,
    mut new_id: impl FnMut() -> String,
) -> Option<AppendCanvasPagesResult> {
    let kept: Vec<DesignFrame> = source
        .frames
        .iter()
        .filter_map(|frame| {
            if !matches!(frame.kind, DesignFrameKind::File | DesignFrameKind::Image) {
                return Some(frame.clone());
            }
            let moved = frame.path.as_deref().and_then(|p| path_map.get(p))?;
            let mut f = frame.clone();
            f.path = Some(moved.clone());
            Some(f)
        })
        .collect();
    let pages: Vec<&DesignPage> = source.pages.iter().filter(|p| kept.iter().any(|f| f.page_id == p.id)).collect();
    if pages.is_empty() {
        return Some(AppendCanvasPagesResult { doc: target.clone(), page_ids: Vec::new() });
    }
    let kept_ids: HashSet<&str> = kept.iter().map(|f| f.id.as_str()).collect();
    let kept_page_ids: HashSet<&str> = pages.iter().map(|p| p.id.as_str()).collect();
    let comments: Vec<&DesignComment> = source
        .comments
        .iter()
        .filter(|c| {
            kept_page_ids.contains(c.page_id.as_str()) && c.frame_id.as_deref().is_none_or(|fid| kept_ids.contains(fid))
        })
        .collect();
    if target.pages.len() + pages.len() > DesignCanvasLimits::PAGES
        || target.frames.len() + kept.len() > DesignCanvasLimits::FRAMES
        || target.comments.len() + comments.len() > DesignCanvasLimits::COMMENTS
    {
        return None;
    }

    let mut claim = |id: &str, taken: &mut HashSet<String>| -> String {
        let mut next = id.to_owned();
        while taken.contains(&next) {
            next = new_id();
        }
        taken.insert(next.clone());
        next
    };

    let mut taken_pages: HashSet<String> = target.pages.iter().map(|p| p.id.clone()).collect();
    let mut page_id_map: HashMap<String, String> = HashMap::new();
    for page in &pages {
        page_id_map.insert(page.id.clone(), claim(&page.id, &mut taken_pages));
    }

    let mut taken_frames: HashSet<String> = target.frames.iter().map(|f| f.id.clone()).collect();
    let mut frame_id_map: HashMap<String, String> = HashMap::new();
    for frame in &kept {
        frame_id_map.insert(frame.id.clone(), claim(&frame.id, &mut taken_frames));
    }

    let copies: Vec<DesignFrame> = kept
        .iter()
        .map(|frame| {
            let mut copy = frame.clone();
            copy.id = frame_id_map.get(&frame.id).cloned().unwrap_or_default();
            copy.page_id = page_id_map.get(&frame.page_id).cloned().unwrap_or_default();
            copy.group_id = frame.group_id.as_deref().and_then(|gid| frame_id_map.get(gid).cloned());
            copy.ends = frame.ends.as_ref().map(|[a, b]| {
                let map_end = |end: &DesignConnectorEnd| -> DesignConnectorEnd {
                    if let Some(ref fid) = end.frame_id
                        && let Some(joined) = frame_id_map.get(fid)
                    {
                        let mut c = end.clone();
                        c.frame_id = Some(joined.clone());
                        return c;
                    }
                    DesignConnectorEnd { x: end.x, y: end.y, frame_id: None, side: None }
                };
                [map_end(a), map_end(b)]
            });
            copy
        })
        .collect();

    let mut taken_comments: HashSet<String> = target.comments.iter().map(|c| c.id.clone()).collect();
    let comment_copies: Vec<DesignComment> = comments
        .iter()
        .map(|comment| {
            let id = claim(&comment.id, &mut taken_comments);
            let mut copy = (*comment).clone();
            copy.id = id.clone();
            copy.page_id = page_id_map.get(&comment.page_id).cloned().unwrap_or_default();
            copy.frame_id = comment.frame_id.as_deref().and_then(|fid| frame_id_map.get(fid).cloned());
            copy.anchor = comment.anchor.as_ref().map(|a| moved_anchor(a, &id, path_map));
            copy
        })
        .collect();

    let added: Vec<DesignPage> = pages
        .iter()
        .map(|page| DesignPage {
            id: page_id_map.get(&page.id).cloned().unwrap_or_default(),
            name: clean_name(Some(&format!("{label} · {}", page.name))),
            named_for: None,
        })
        .collect();
    let new_page_ids: Vec<String> = added.iter().map(|p| p.id.clone()).collect();

    let mut next = target.clone();
    next.pages.extend(added);
    next.frames.extend(copies);
    next.comments.extend(comment_copies);
    Some(AppendCanvasPagesResult { doc: sync_connectors(&next), page_ids: new_page_ids })
}

fn moved_anchor(
    anchor: &DesignCommentAnchor,
    comment_id: &str,
    path_map: &HashMap<String, String>,
) -> DesignCommentAnchor {
    let mut moved = anchor.clone();
    moved.comment_id = comment_id.to_owned();
    let Some(source_path) = anchor.source_path.as_deref() else {
        return moved;
    };
    moved.source_path = SOURCE_STAMP_SPLIT_RE.as_ref().and_then(|re| re.captures(source_path)).and_then(|caps| {
        let file = caps.get(1)?.as_str();
        let to = path_map.get(file)?;
        match caps.get(2) {
            Some(line) => Some(format!("{to}:{}", line.as_str())),
            None => Some(to.clone()),
        }
    });
    moved
}
