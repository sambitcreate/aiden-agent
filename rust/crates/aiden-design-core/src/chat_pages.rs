//! Each chat's own page on the shared workspace canvas (`chatPages`) and `namedFor`
//! (`renderer/shared/design-canvas/chat-pages.ts`).

use std::collections::{HashMap, HashSet};

use aiden_shared::js::is_js_whitespace;
use indexmap::IndexMap;

use crate::comments::comments_without_frames;
use crate::connectors::sync_connectors;
use crate::pages::{add_page, can_add_page, delete_page};
use crate::placement::refit_groups;
use crate::schema::{DesignCanvas, DesignCanvasLimits, DesignFrame, DesignFrameKind, DesignPage, is_design_chat_id};
use crate::unicode_prefix::slice_utf16_floor;

/// Error returned when `claim_page` cannot claim a page because `chatPages` is full of live chats.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("This canvas has too many chats with pages of their own.")]
pub struct ChatPagesFullError;

/// What the store remembers of a deleted page that had claims or a `namedFor`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeletedPage {
    /// Original `namedFor` chat id, if any.
    pub named_for: Option<String>,
    /// Each chat that was on the deleted page -> the page the delete moved it to.
    pub claims: IndexMap<String, String>,
}

const FALLBACK_NAME: &str = "Chat";

fn claim_of<'a>(doc: &'a DesignCanvas, chat_id: &str) -> Option<&'a str> {
    doc.chat_pages.get(chat_id).map(String::as_str)
}

/// The chats whose own page `page_id` is, skipping those `is_live` says are gone.
pub fn chats_on_page(doc: &DesignCanvas, page_id: &str, is_live: Option<&dyn Fn(&str) -> bool>) -> Vec<String> {
    doc.chat_pages
        .iter()
        .filter(|(chat_id, claimed)| claimed.as_str() == page_id && is_live.is_none_or(|f| f(chat_id)))
        .map(|(chat_id, _)| chat_id.clone())
        .collect()
}

fn collapse_ws(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws = false;
    for ch in input.chars() {
        if is_js_whitespace(ch) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

/// A page name for `base` that no other page has (case-insensitive).
pub fn unique_page_name(pages: &[DesignPage], base: &str, except_page_id: Option<&str>) -> String {
    let limit = DesignCanvasLimits::PAGE_NAME_CHARS;
    let collapsed = collapse_ws(base);
    let trimmed = collapsed.trim_matches(is_js_whitespace);
    let clipped = slice_utf16_floor(trimmed, limit).trim_matches(is_js_whitespace);
    let clean = if clipped.is_empty() { FALLBACK_NAME } else { clipped };

    let taken: HashSet<String> =
        pages.iter().filter(|p| except_page_id != Some(p.id.as_str())).map(|p| p.name.to_lowercase()).collect();
    if !taken.contains(&clean.to_lowercase()) {
        return clean.to_owned();
    }
    let mut number = 2usize;
    loop {
        let suffix = format!(" {number}");
        let prefix = slice_utf16_floor(clean, limit.saturating_sub(suffix.len())).trim_end_matches(is_js_whitespace);
        let name = format!("{prefix}{suffix}");
        if !taken.contains(&name.to_lowercase()) {
            return name;
        }
        number += 1;
    }
}

/// Makes `page_id` the chat's own page, evicting gone chats if full or returning `ChatPagesFullError`.
pub fn claim_page(
    doc: &DesignCanvas,
    chat_id: &str,
    page_id: &str,
    is_live: Option<&dyn Fn(&str) -> bool>,
) -> Result<DesignCanvas, ChatPagesFullError> {
    if !is_design_chat_id(chat_id) || claim_of(doc, chat_id) == Some(page_id) {
        return Ok(doc.clone());
    }
    let mut chat_pages = doc.chat_pages.clone();
    if claim_of(doc, chat_id).is_none() && chat_pages.len() >= DesignCanvasLimits::CHAT_PAGES {
        let live: IndexMap<String, String> =
            chat_pages.into_iter().filter(|(other, _)| is_live.is_none_or(|f| f(other))).collect();
        if live.len() >= DesignCanvasLimits::CHAT_PAGES {
            return Err(ChatPagesFullError);
        }
        chat_pages = live;
    }
    chat_pages.insert(chat_id.to_owned(), page_id.to_owned());
    let mut next = doc.clone();
    next.chat_pages = chat_pages;
    Ok(next)
}

/// A design turn's write claims the page it landed on for a chat with no claim yet.
pub fn with_lazy_claim(
    doc: &DesignCanvas,
    chat_id: &str,
    page_id: &str,
    is_live: Option<&dyn Fn(&str) -> bool>,
) -> DesignCanvas {
    if claim_of(doc, chat_id).is_some() || !doc.pages.iter().any(|p| p.id == page_id) {
        return doc.clone();
    }
    claim_page(doc, chat_id, page_id, is_live).unwrap_or_else(|_| doc.clone())
}

/// The page a write landed on: the page of the first frame in `after` that it added or changed,
/// while that page exists, else `fallback`.
pub fn landed_page_id(before: &DesignCanvas, after: &DesignCanvas, fallback: &str) -> String {
    let earlier: HashMap<&str, &DesignFrame> = before.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    let pages: HashSet<&str> = after.pages.iter().map(|p| p.id.as_str()).collect();
    for frame in &after.frames {
        if !pages.contains(frame.page_id.as_str()) {
            continue;
        }
        match earlier.get(frame.id.as_str()) {
            None => return frame.page_id.clone(),
            Some(old) if *old != frame => return frame.page_id.clone(),
            Some(_) => {}
        }
    }
    fallback.to_owned()
}

/// Whether a design turn's write should look for room to claim: no claim yet, and `chatPages` is full.
pub fn lazy_claim_needs_room(doc: &DesignCanvas, chat_id: &str) -> bool {
    claim_of(doc, chat_id).is_none() && doc.chat_pages.len() >= DesignCanvasLimits::CHAT_PAGES
}

/// Every chat the canvas names as a page's owner: claims and `namedFor` marks.
pub fn chats_on_canvas(doc: &DesignCanvas) -> Vec<String> {
    let mut seen = indexmap::IndexSet::new();
    for chat_id in doc.chat_pages.keys() {
        seen.insert(chat_id.clone());
    }
    for page in &doc.pages {
        if let Some(ref nf) = page.named_for {
            seen.insert(nf.clone());
        }
    }
    seen.into_iter().collect()
}

/// Drops the claims and `namedFor` marks of chats `is_live` says are gone.
pub fn without_gone_claims(doc: &DesignCanvas, is_live: &dyn Fn(&str) -> bool) -> DesignCanvas {
    let kept: IndexMap<String, String> =
        doc.chat_pages.iter().filter(|(cid, _)| is_live(cid)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut next = doc.clone();
    if kept.len() != doc.chat_pages.len() {
        next.chat_pages = kept;
    }
    if next.pages.iter().any(|p| p.named_for.as_deref().is_some_and(|cid| !is_live(cid))) {
        for page in &mut next.pages {
            if page.named_for.as_deref().is_some_and(|cid| !is_live(cid)) {
                page.named_for = None;
            }
        }
    }
    next
}

/// Adds a page made for the chat right after `after`, named after its title, marked `namedFor` and claimed.
pub fn add_chat_page(
    doc: &DesignCanvas,
    chat_id: &str,
    title: &str,
    id: &str,
    after: Option<&str>,
    is_live: Option<&dyn Fn(&str) -> bool>,
) -> Result<DesignCanvas, ChatPagesFullError> {
    if !can_add_page(doc) || doc.pages.iter().any(|p| p.id == id) {
        return Ok(doc.clone());
    }
    let name = unique_page_name(&doc.pages, title, None);
    let mut added = add_page(doc, id, Some(&name), after);
    for page in &mut added.pages {
        if page.id == id {
            page.named_for = Some(chat_id.to_owned());
        }
    }
    claim_page(&added, chat_id, id, is_live)
}

/// Renames the pages made for the chat to its title. Their own names are not counted as taken.
pub fn follow_chat_title(doc: &DesignCanvas, chat_id: &str, title: &str) -> DesignCanvas {
    let mut next = doc.clone();
    let matching_ids: Vec<String> =
        doc.pages.iter().filter(|p| p.named_for.as_deref() == Some(chat_id)).map(|p| p.id.clone()).collect();
    for pid in matching_ids {
        let name = unique_page_name(&next.pages, title, Some(&pid));
        if let Some(page) = next.pages.iter_mut().find(|p| p.id == pid)
            && page.name != name
        {
            page.name = name;
        }
    }
    next
}

/// A deleted chat leaves the canvas: its claim, `namedFor` marks, and artifact frames go.
pub fn forget_chat_on_canvas(doc: &DesignCanvas, chat_id: &str) -> DesignCanvas {
    let has_claim = claim_of(doc, chat_id).is_some();
    let marked = doc.pages.iter().any(|p| p.named_for.as_deref() == Some(chat_id));
    let removed: Vec<&DesignFrame> = doc
        .frames
        .iter()
        .filter(|f| f.kind == DesignFrameKind::Artifact && f.chat_id.as_deref() == Some(chat_id))
        .collect();
    if !has_claim && !marked && removed.is_empty() {
        return doc.clone();
    }
    let mut next = doc.clone();
    if has_claim {
        next.chat_pages.shift_remove(chat_id);
    }
    if marked {
        for page in &mut next.pages {
            if page.named_for.as_deref() == Some(chat_id) {
                page.named_for = None;
            }
        }
    }
    if !removed.is_empty() {
        let ids: HashSet<String> = removed.iter().map(|f| f.id.clone()).collect();
        let group_ids: Vec<Option<String>> = removed.iter().map(|f| f.group_id.clone()).collect();
        next.frames.retain(|f| !ids.contains(&f.id));
        next.comments = comments_without_frames(&next.comments, &ids);
        let synced = sync_connectors(&next);
        next = refit_groups(&synced, group_ids.iter().map(Option::as_deref));
    }
    next
}

/// A chat moving to another workspace leaves this canvas, deleting any empty unused page made for it.
pub fn forget_chat_move(doc: &DesignCanvas, chat_id: &str) -> DesignCanvas {
    let made: Vec<String> =
        doc.pages.iter().filter(|p| p.named_for.as_deref() == Some(chat_id)).map(|p| p.id.clone()).collect();
    let mut next = forget_chat_on_canvas(doc, chat_id);
    for page_id in made {
        let empty = !next.frames.iter().any(|f| f.page_id == page_id)
            && !next.comments.iter().any(|c| c.page_id == page_id)
            && chats_on_page(&next, &page_id, None).is_empty();
        if empty && next.pages.len() > 1 {
            next = delete_page(&next, &page_id);
        }
    }
    next
}

/// The pages `after` removed that had claims or a `namedFor` in `before`.
pub fn deleted_claims(before: &DesignCanvas, after: &DesignCanvas) -> IndexMap<String, DeletedPage> {
    let kept: HashSet<&str> = after.pages.iter().map(|p| p.id.as_str()).collect();
    let mut record = IndexMap::new();
    for page in &before.pages {
        if kept.contains(page.id.as_str()) {
            continue;
        }
        let mut claims = IndexMap::new();
        for chat_id in chats_on_page(before, &page.id, None) {
            if let Some(moved_to) = claim_of(after, &chat_id) {
                claims.insert(chat_id, moved_to.to_owned());
            }
        }
        if claims.is_empty() && page.named_for.is_none() {
            continue;
        }
        record.insert(page.id.clone(), DeletedPage { named_for: page.named_for.clone(), claims });
    }
    record
}

/// Result of `merge_saved_chat_pages`.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeSavedChatPagesResult {
    /// Merged document.
    pub doc: DesignCanvas,
    /// True if `doc` differs from `saved` in `pages` or `chatPages`.
    pub changed: bool,
    /// Pages removed by this save that had claims or `namedFor`.
    pub deleted_now: IndexMap<String, DeletedPage>,
    /// Claims / `namedFor` entries restored from `deleted`.
    pub restored: IndexMap<String, DeletedPage>,
}

/// Merges a person's saved document with the store's current claims and deleted-page record.
pub fn merge_saved_chat_pages(
    current: &DesignCanvas,
    saved: &DesignCanvas,
    deleted: &IndexMap<String, DeletedPage>,
    is_live: Option<&dyn Fn(&str) -> bool>,
) -> MergeSavedChatPagesResult {
    let current_pages: HashMap<&str, &DesignPage> = current.pages.iter().map(|p| (p.id.as_str(), p)).collect();
    let saved_ids: HashSet<&str> = saved.pages.iter().map(|p| p.id.as_str()).collect();
    let mut chat_pages = current.chat_pages.clone();
    let mut restored: IndexMap<String, DeletedPage> = IndexMap::new();

    let pages: Vec<DesignPage> = saved
        .pages
        .iter()
        .map(|page| {
            if let Some(stored) = current_pages.get(page.id.as_str()) {
                if page.named_for.is_some() && page.named_for == stored.named_for {
                    return page.clone();
                }
                return DesignPage { id: page.id.clone(), name: page.name.clone(), named_for: None };
            }
            let record = deleted.get(&page.id);
            if let Some(rec) = record {
                for (chat_id, moved_to) in &rec.claims {
                    if claim_of(current, chat_id) != Some(moved_to.as_str()) || is_live.is_some_and(|f| !f(chat_id)) {
                        continue;
                    }
                    chat_pages.insert(chat_id.clone(), page.id.clone());
                    restored.entry(page.id.clone()).or_default().claims.insert(chat_id.clone(), moved_to.clone());
                }
            }
            if let Some(ref named) = page.named_for
                && record.and_then(|r| r.named_for.as_deref()) == Some(named.as_str())
                && is_live.is_none_or(|f| f(named))
            {
                restored.entry(page.id.clone()).or_default().named_for = Some(named.clone());
                return page.clone();
            }
            DesignPage { id: page.id.clone(), name: page.name.clone(), named_for: None }
        })
        .collect();

    let first = pages[0].id.clone();
    let keys: Vec<String> = chat_pages.keys().cloned().collect();
    for chat_id in keys {
        if let Some(page_id) = chat_pages.get(&chat_id)
            && !saved_ids.contains(page_id.as_str())
        {
            let named = claim_of(saved, &chat_id);
            let target = match named {
                Some(n) if saved_ids.contains(n) && current_pages.contains_key(n) => n.to_owned(),
                _ => first.clone(),
            };
            chat_pages.insert(chat_id, target);
        }
    }

    let same_claims = chat_pages.len() == saved.chat_pages.len()
        && chat_pages.iter().all(|(cid, pid)| claim_of(saved, cid) == Some(pid.as_str()));
    let same_pages = pages == saved.pages;
    let changed = !(same_claims && same_pages);
    let doc = if !changed {
        saved.clone()
    } else {
        let mut next = saved.clone();
        next.pages = pages;
        next.chat_pages = chat_pages;
        next
    };
    let deleted_now = deleted_claims(current, &doc);
    MergeSavedChatPagesResult { doc, changed, deleted_now, restored }
}

/// `doc` with the claims and `namedFor` marks a save's answer says were stored.
pub fn apply_stored_claims(
    doc: &DesignCanvas,
    chat_pages: &IndexMap<String, String>,
    named_for: &IndexMap<String, String>,
) -> DesignCanvas {
    let ids: HashSet<&str> = doc.pages.iter().map(|p| p.id.as_str()).collect();
    let first = doc.pages[0].id.clone();
    let claims: IndexMap<String, String> = chat_pages
        .iter()
        .map(|(cid, pid)| (cid.clone(), if ids.contains(pid.as_str()) { pid.clone() } else { first.clone() }))
        .collect();
    let pages: Vec<DesignPage> = doc
        .pages
        .iter()
        .map(|page| {
            let named = named_for.get(&page.id).cloned();
            if named == page.named_for {
                page.clone()
            } else {
                DesignPage { id: page.id.clone(), name: page.name.clone(), named_for: named }
            }
        })
        .collect();
    let mut next = doc.clone();
    next.pages = pages;
    next.chat_pages = claims;
    next
}
