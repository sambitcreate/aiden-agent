//! Undo/redo history and multi-writer diff merging for the design canvas
//! (`renderer/design/canvas-history-core.ts`).
//!
//! Each past/future entry carries a unique monotonic [`HistoryEntryId`] so callers such as
//! `useDesignCanvas`'s `step_entry` / `undo_if_top` (S353) can compare history entries by identity
//! the same way JavaScript compares `DesignCanvas` object references.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_core::schema::{DesignCanvas, DesignCanvasLimits, DesignComment, DesignFrame, DesignPage};

/// Default maximum number of undo steps retained (`CANVAS_HISTORY_LIMIT`).
pub const CANVAS_HISTORY_LIMIT: usize = 100;

static NEXT_HISTORY_ENTRY_ID: AtomicU64 = AtomicU64::new(1);

/// Identity token for a single entry on the undo/redo stack (models JS object reference identity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HistoryEntryId(pub u64);

impl HistoryEntryId {
    /// Allocates a fresh unique entry identity token.
    pub fn next() -> Self {
        Self(NEXT_HISTORY_ENTRY_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// One snapshot stored in [`CanvasHistory::past`] or [`CanvasHistory::future`].
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Unique identity of this entry (changes whenever a new snapshot object is created).
    pub id: HistoryEntryId,
    /// The canvas document snapshot.
    pub doc: DesignCanvas,
}

impl HistoryEntry {
    /// Wraps `doc` with a fresh identity token.
    #[must_use]
    pub fn new(doc: DesignCanvas) -> Self {
        Self { id: HistoryEntryId::next(), doc }
    }
}

impl Deref for HistoryEntry {
    type Target = DesignCanvas;

    fn deref(&self) -> &Self::Target {
        &self.doc
    }
}

impl AsRef<DesignCanvas> for HistoryEntry {
    fn as_ref(&self) -> &DesignCanvas {
        &self.doc
    }
}

/// A pure document edit closure (`(doc: DesignCanvas) => DesignCanvas`).
pub type CanvasMutation = Rc<dyn Fn(&DesignCanvas) -> DesignCanvas>;

/// Whole-document undo/redo stack (`CanvasHistory`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CanvasHistory {
    /// Past snapshots, newest last.
    pub past: Vec<HistoryEntry>,
    /// Future redo snapshots, next redo first.
    pub future: Vec<HistoryEntry>,
    /// Aiden reply id (or `person:<step>`) whose changes the newest undo step represents while still open.
    pub aiden_turn: Option<String>,
}

impl CanvasHistory {
    /// Identity of the newest entry on the undo stack, if any.
    #[must_use]
    pub fn top_id(&self) -> Option<HistoryEntryId> {
        self.past.last().map(|entry| entry.id)
    }

    /// True if `entry_id` is still held on the undo stack.
    #[must_use]
    pub fn contains_id(&self, entry_id: HistoryEntryId) -> bool {
        self.past.iter().any(|entry| entry.id == entry_id)
    }

    /// Looks up the entry id recorded for a named person step, returning `None` if that entry is
    /// no longer in [`Self::past`] (`stepEntry`, S353).
    #[must_use]
    pub fn step_entry(&self, person_steps: &BTreeMap<String, HistoryEntryId>, step: &str) -> Option<HistoryEntryId> {
        let id = person_steps.get(step).copied()?;
        self.contains_id(id).then_some(id)
    }

    /// Undoes one step only when `entry_id` is still the top entry on [`Self::past`] (`undoIfTop`, S353).
    #[must_use]
    pub fn undo_if_top(&self, entry_id: HistoryEntryId, current: DesignCanvas) -> Option<HistoryStep> {
        if self.top_id() != Some(entry_id) {
            return None;
        }
        undo(self, current)
    }
}

/// Output of [`undo`] and [`redo`].
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryStep {
    /// Updated history stack.
    pub history: CanvasHistory,
    /// Document to display.
    pub doc: DesignCanvas,
}

/// Input to [`take_in`].
pub struct TakeInChange<'a> {
    /// Document that was on screen before the incoming write.
    pub before: &'a DesignCanvas,
    /// Stored canvas this history was previously based on.
    pub from: &'a DesignCanvas,
    /// Newly stored canvas.
    pub to: &'a DesignCanvas,
    /// Optional Aiden reply identifier when this write came from Aiden's current reply.
    pub aiden_turn: Option<&'a str>,
}

/// Remembers `before` as the state an edit started from; clears redo (`record`).
pub fn record(history: &CanvasHistory, before: DesignCanvas, limit: usize) -> CanvasHistory {
    let mut past = history.past.clone();
    past.push(HistoryEntry::new(before));
    if past.len() > limit {
        let drop_count = past.len() - limit;
        past.drain(0..drop_count);
    }
    CanvasHistory { past, future: Vec::new(), aiden_turn: None }
}

/// Steps backward one recorded edit (`undo`).
pub fn undo(history: &CanvasHistory, current: DesignCanvas) -> Option<HistoryStep> {
    let last = history.past.last()?.clone();
    let mut past = history.past.clone();
    past.pop();
    let mut future = Vec::with_capacity(history.future.len() + 1);
    future.push(HistoryEntry::new(current));
    future.extend(history.future.iter().cloned());
    Some(HistoryStep { history: CanvasHistory { past, future, aiden_turn: None }, doc: last.doc })
}

/// Steps forward one undone edit (`redo`).
pub fn redo(history: &CanvasHistory, current: DesignCanvas) -> Option<HistoryStep> {
    let (first, rest) = history.future.split_first()?;
    let mut past = history.past.clone();
    past.push(HistoryEntry::new(current));
    Some(HistoryStep {
        history: CanvasHistory { past, future: rest.to_vec(), aiden_turn: None },
        doc: first.doc.clone(),
    })
}

/// Incorporates a canvas saved by another writer (`takeIn`).
///
/// Changes tagged with `aiden_turn` become one undo step per reply; untagged external changes are
/// carried into every retained past and future snapshot (allocating fresh [`HistoryEntryId`]s so
/// previously captured person-step identities no longer match) so undo never reverts them.
pub fn take_in(history: &CanvasHistory, change: TakeInChange<'_>, limit: usize) -> CanvasHistory {
    let Some(turn) = change.aiden_turn else {
        let carry = changes_between(change.from, change.to);
        return CanvasHistory {
            past: history.past.iter().map(|entry| HistoryEntry::new(carry(&entry.doc))).collect(),
            future: history.future.iter().map(|entry| HistoryEntry::new(carry(&entry.doc))).collect(),
            aiden_turn: history.aiden_turn.clone(),
        };
    };
    if !history.past.is_empty() && history.aiden_turn.as_deref() == Some(turn) {
        return CanvasHistory { past: history.past.clone(), future: Vec::new(), aiden_turn: Some(turn.to_owned()) };
    }
    let mut next = record(history, change.before.clone(), limit);
    next.aiden_turn = Some(turn.to_owned());
    next
}

/// Carries an unrecorded local edit into every kept step while the newest step belongs to an
/// Aiden reply (`carryUnrecorded`).
pub fn carry_unrecorded<F>(history: &CanvasHistory, mut edit: F) -> CanvasHistory
where
    F: FnMut(&DesignCanvas) -> DesignCanvas,
{
    if history.aiden_turn.is_none() {
        return history.clone();
    }
    CanvasHistory {
        past: history.past.iter().map(|entry| HistoryEntry::new(edit(&entry.doc))).collect(),
        future: history.future.iter().map(|entry| HistoryEntry::new(edit(&entry.doc))).collect(),
        aiden_turn: history.aiden_turn.clone(),
    }
}

/// Returns `to` with each frame and comment that is serialized-identical to `from` reused from
/// `from` (`keepUnchanged`).
pub fn keep_unchanged(from: &DesignCanvas, to: &DesignCanvas) -> DesignCanvas {
    let earlier_frames: HashMap<&str, &DesignFrame> = from.frames.iter().map(|f| (f.id.as_str(), f)).collect();
    let frames: Vec<DesignFrame> = to
        .frames
        .iter()
        .map(|item| {
            if let Some(same) = earlier_frames.get(item.id.as_str())
                && *same == item
            {
                (*same).clone()
            } else {
                item.clone()
            }
        })
        .collect();

    let earlier_comments: HashMap<&str, &DesignComment> = from.comments.iter().map(|c| (c.id.as_str(), c)).collect();
    let comments: Vec<DesignComment> = to
        .comments
        .iter()
        .map(|item| {
            if let Some(same) = earlier_comments.get(item.id.as_str())
                && *same == item
            {
                (*same).clone()
            } else {
                item.clone()
            }
        })
        .collect();

    let mut out = to.clone();
    out.frames = frames;
    out.comments = comments;
    out
}

/// Computes the item-by-item edit turning `from` into `to` as a reusable transformation
/// (`changesBetween`).
///
/// Applying the returned closure to `from` yields `to`; applying it to another canvas merges only
/// the frames, comments, pages, and chat-page claims that changed between `from` and `to`.
pub fn changes_between(from: &DesignCanvas, to: &DesignCanvas) -> CanvasMutation {
    let from_doc = from.clone();
    let to_doc = to.clone();
    Rc::new(move |doc: &DesignCanvas| {
        let pages = apply_page_changes(&from_doc.pages, &to_doc.pages, &doc.pages);
        let page_ids: HashSet<&str> = pages.iter().map(|p| p.id.as_str()).collect();
        let edited_frames = apply_item_changes(&from_doc.frames, &to_doc.frames, &doc.frames, |f| f.id.as_str());
        let frames: Vec<DesignFrame> = if edited_frames.iter().all(|f| page_ids.contains(f.page_id.as_str())) {
            edited_frames
        } else {
            edited_frames.into_iter().filter(|f| page_ids.contains(f.page_id.as_str())).collect()
        };

        let first_page_id = pages.first().map(|p| p.id.as_str()).unwrap_or("");
        let mut next = doc.clone();
        apply_claim_changes(&from_doc, &to_doc, &mut next, &page_ids, first_page_id);

        let frame_pages: HashMap<&str, &str> = frames.iter().map(|f| (f.id.as_str(), f.page_id.as_str())).collect();
        let edited_comments =
            apply_item_changes(&from_doc.comments, &to_doc.comments, &doc.comments, |c| c.id.as_str());
        let comments: Vec<DesignComment> = edited_comments
            .into_iter()
            .filter_map(|mut comment| {
                let Some(ref fid) = comment.frame_id else {
                    return page_ids.contains(comment.page_id.as_str()).then_some(comment);
                };
                let page_id = *frame_pages.get(fid.as_str())?;
                if page_id != comment.page_id {
                    comment.page_id = page_id.to_owned();
                }
                Some(comment)
            })
            .collect();

        next.frames = frames;
        next.pages = pages;
        next.comments = comments;
        next
    })
}

fn apply_page_changes(from: &[DesignPage], to: &[DesignPage], pages: &[DesignPage]) -> Vec<DesignPage> {
    let before: HashMap<&str, &DesignPage> = from.iter().map(|p| (p.id.as_str(), p)).collect();
    let after: HashMap<&str, &DesignPage> = to.iter().map(|p| (p.id.as_str(), p)).collect();

    let shared_from: Vec<&str> = from
        .iter()
        .filter(|p| before.contains_key(p.id.as_str()) && after.contains_key(p.id.as_str()))
        .map(|p| p.id.as_str())
        .collect();
    let shared_to: Vec<&str> = to
        .iter()
        .filter(|p| before.contains_key(p.id.as_str()) && after.contains_key(p.id.as_str()))
        .map(|p| p.id.as_str())
        .collect();
    let reordered = shared_from != shared_to;

    let mut next: Vec<DesignPage> = pages
        .iter()
        .filter_map(|page| {
            let Some(was) = before.get(page.id.as_str()) else {
                return Some(page.clone());
            };
            let now = after.get(page.id.as_str())?;
            let mut changed = page.clone();
            if was.name != now.name {
                changed.name = now.name.clone();
            }
            if was.named_for != now.named_for {
                changed.named_for = now.named_for.clone();
            }
            Some(changed)
        })
        .collect();

    if reordered {
        let order: HashMap<&str, usize> = to.iter().enumerate().map(|(i, p)| (p.id.as_str(), i)).collect();
        let mut ordered: Vec<DesignPage> = next
            .iter()
            .filter(|p| before.contains_key(p.id.as_str()) && order.contains_key(p.id.as_str()))
            .cloned()
            .collect();
        ordered.sort_by_key(|p| order.get(p.id.as_str()).copied().unwrap_or(usize::MAX));
        let mut at = 0usize;
        for slot in &mut next {
            if before.contains_key(slot.id.as_str())
                && order.contains_key(slot.id.as_str())
                && let Some(replacement) = ordered.get(at)
            {
                *slot = replacement.clone();
                at += 1;
            }
        }
    }

    for (index, page) in to.iter().enumerate() {
        if before.contains_key(page.id.as_str()) || next.iter().any(|entry| entry.id == page.id) {
            continue;
        }
        let mut place = 0usize;
        for earlier in (0..index).rev() {
            if let Some(prev_to) = to.get(earlier)
                && let Some(found) = next.iter().position(|entry| entry.id == prev_to.id)
            {
                place = found + 1;
                break;
            }
        }
        next.insert(place, page.clone());
    }

    let in_to: HashSet<&str> = to.iter().map(|p| p.id.as_str()).collect();
    let mut at = next.len();
    while at > 0 && next.len() > DesignCanvasLimits::PAGES {
        at -= 1;
        if let Some(candidate) = next.get(at)
            && !in_to.contains(candidate.id.as_str())
        {
            next.remove(at);
        }
    }

    if next.is_empty() { to.to_vec() } else { next }
}

fn apply_claim_changes(
    from: &DesignCanvas,
    to: &DesignCanvas,
    target: &mut DesignCanvas,
    page_ids: &HashSet<&str>,
    first: &str,
) {
    let mut keys: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for k in from.chat_pages.keys().chain(to.chat_pages.keys()) {
        if seen.insert(k.as_str()) {
            keys.push(k.as_str());
        }
    }
    let changed: Vec<&str> = keys.into_iter().filter(|k| from.chat_pages.get(*k) != to.chat_pages.get(*k)).collect();
    let stale = target.chat_pages.values().any(|pid| !page_ids.contains(pid.as_str()));
    if changed.is_empty() && !stale {
        return;
    }
    for chat_id in changed {
        match to.chat_pages.get(chat_id) {
            None => {
                let _ = target.chat_pages.shift_remove(chat_id);
            }
            Some(page_id) => {
                target.chat_pages.insert(chat_id.to_owned(), page_id.clone());
            }
        }
    }
    let stale_chats: Vec<String> = target
        .chat_pages
        .iter()
        .filter(|(_, pid)| !page_ids.contains(pid.as_str()))
        .map(|(cid, _)| cid.clone())
        .collect();
    for chat_id in stale_chats {
        target.chat_pages.insert(chat_id, first.to_owned());
    }
}

fn apply_item_changes<T: Clone + PartialEq>(from: &[T], to: &[T], items: &[T], id_of: impl Fn(&T) -> &str) -> Vec<T> {
    let before: HashMap<&str, &T> = from.iter().map(|item| (id_of(item), item)).collect();
    let after: HashMap<&str, &T> = to.iter().map(|item| (id_of(item), item)).collect();

    let mut next: Vec<T> = items
        .iter()
        .filter_map(|item| {
            let id = id_of(item);
            let Some(was) = before.get(id) else {
                return Some(item.clone());
            };
            let now = after.get(id)?;
            if *was == *now { Some(item.clone()) } else { Some((*now).clone()) }
        })
        .collect();

    let present: HashSet<String> = next.iter().map(|item| id_of(item).to_owned()).collect();
    for item in to {
        let id = id_of(item);
        if !before.contains_key(id) && !present.contains(id) {
            next.push(item.clone());
        }
    }
    next
}
