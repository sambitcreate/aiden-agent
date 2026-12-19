//! Keyboard and pointer list reordering (`renderer/lib/reorder-draft.ts`).

use std::collections::{HashMap, HashSet};

use rune::Key;

/// Active keyboard reorder draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReorderDraft {
    pub id: String,
    pub original: Vec<String>,
    pub order: Vec<String>,
}

/// Direction to move a held item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderStep {
    Previous,
    Next,
    First,
    Last,
}

/// Action resolved from a key press on a reorder handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderKeyAction {
    Pick,
    Drop,
    Cancel,
    Step(ReorderStep),
}

/// Announcement kind for [`reorder_message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderMessageType {
    Pick,
    Move,
    Drop,
    Cancel,
}

/// Picks `id` up from `order`; `None` when it is not present.
#[must_use]
pub fn pick_up(order: &[String], id: &str) -> Option<ReorderDraft> {
    if order.iter().any(|entry| entry == id) {
        Some(ReorderDraft { id: id.to_owned(), original: order.to_vec(), order: order.to_vec() })
    } else {
        None
    }
}

/// Moves the held item to `index`, clamped to the list's bounds.
#[must_use]
pub fn move_draft_to(draft: &ReorderDraft, index: usize) -> ReorderDraft {
    let rest: Vec<String> = draft.order.iter().filter(|entry| entry.as_str() != draft.id).cloned().collect();
    let at = index.min(rest.len());
    if draft.order.get(at).map(String::as_str) == Some(draft.id.as_str()) {
        return draft.clone();
    }
    let mut order = Vec::with_capacity(draft.order.len());
    order.extend_from_slice(&rest[..at]);
    order.push(draft.id.clone());
    order.extend_from_slice(&rest[at..]);
    ReorderDraft { id: draft.id.clone(), original: draft.original.clone(), order }
}

/// Steps the held item by `step`.
#[must_use]
pub fn step_draft(draft: &ReorderDraft, step: ReorderStep) -> ReorderDraft {
    let index = draft.order.iter().position(|entry| entry == &draft.id).unwrap_or(0);
    let last = draft.order.len().saturating_sub(1);
    let to = match step {
        ReorderStep::First => 0,
        ReorderStep::Last => last,
        ReorderStep::Previous => index.saturating_sub(1),
        ReorderStep::Next => (index + 1).min(last),
    };
    move_draft_to(draft, to)
}

/// Whether the draft's order differs from its original order.
#[must_use]
pub fn draft_changed(draft: &ReorderDraft) -> bool {
    draft.order != draft.original
}

/// 1-based position of the held item in the draft (or in its original order when `original` is true).
#[must_use]
pub fn draft_position(draft: &ReorderDraft, original: bool) -> usize {
    let slice = if original { &draft.original } else { &draft.order };
    slice.iter().position(|entry| entry == &draft.id).map_or(1, |idx| idx + 1)
}

/// Accessible announcement text for a reorder transition.
#[must_use]
pub fn reorder_message(kind: ReorderMessageType, label: &str, position: usize, total: usize) -> String {
    let at = format!("position {position} of {total}");
    match kind {
        ReorderMessageType::Pick => format!("Picked up {label}, {at}."),
        ReorderMessageType::Move => format!("{label}, {at}."),
        ReorderMessageType::Drop => format!("Dropped {label} at {at}."),
        ReorderMessageType::Cancel => format!("Moved {label} back to {at}."),
    }
}

/// Which way a reorderable list runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReorderAxis {
    /// Up and Down move the item.
    #[default]
    Vertical,
    /// Left and Right move the item, by the reading direction.
    Horizontal { rtl: bool },
}

/// Map a Rune key on a vertical reorder handle to a [`ReorderKeyAction`].
#[must_use]
pub fn reorder_key_action(key: &Key, mods: rune::Mods, held: bool) -> Option<ReorderKeyAction> {
    reorder_key_action_along(key, mods, held, ReorderAxis::Vertical)
}

/// [`reorder_key_action`] for a list that runs along `axis`.
#[must_use]
pub fn reorder_key_action_along(
    key: &Key,
    mods: rune::Mods,
    held: bool,
    axis: ReorderAxis,
) -> Option<ReorderKeyAction> {
    if mods.alt || mods.ctrl || mods.cmd {
        return None;
    }
    let is_space = matches!(key, Key::Text(s) if s == " ");
    let is_enter = matches!(key, Key::Enter);
    if !held {
        return (is_space || is_enter).then_some(ReorderKeyAction::Pick);
    }
    if is_space || is_enter {
        return Some(ReorderKeyAction::Drop);
    }
    let step = match (key, axis) {
        (Key::Escape, _) => return Some(ReorderKeyAction::Cancel),
        (Key::Home, _) => ReorderStep::First,
        (Key::End, _) => ReorderStep::Last,
        (Key::Up, ReorderAxis::Vertical)
        | (Key::Left, ReorderAxis::Horizontal { rtl: false })
        | (Key::Right, ReorderAxis::Horizontal { rtl: true }) => ReorderStep::Previous,
        (Key::Down, ReorderAxis::Vertical)
        | (Key::Right, ReorderAxis::Horizontal { rtl: false })
        | (Key::Left, ReorderAxis::Horizontal { rtl: true }) => ReorderStep::Next,
        _ => return None,
    };
    Some(ReorderKeyAction::Step(step))
}

/// Arranges `list` in the draft's order where its members sit; other entries keep their places.
#[must_use]
pub fn arrange_by_draft<T: Clone>(list: &[T], key_of: impl Fn(&T) -> &str, draft: Option<&ReorderDraft>) -> Vec<T> {
    let Some(draft) = draft else {
        return list.to_vec();
    };
    if !list.iter().any(|entry| key_of(entry) == draft.id) {
        return list.to_vec();
    }
    let members: HashSet<&str> = draft.order.iter().map(String::as_str).collect();
    let by_key: HashMap<&str, &T> = list.iter().map(|entry| (key_of(entry), entry)).collect();
    let mut queue = draft.order.iter().filter_map(|k| by_key.get(k.as_str()).copied());
    list.iter()
        .map(|entry| {
            if members.contains(key_of(entry)) {
                queue.next().cloned().unwrap_or_else(|| entry.clone())
            } else {
                entry.clone()
            }
        })
        .collect()
}

/// Pointer drag travel threshold before activating a drag (`DRAG_THRESHOLD_PX`).
pub const DRAG_THRESHOLD_PX: f32 = 3.0;
const EDGE_PX: f32 = 48.0;
const MAX_SCROLL_PX: f32 = 18.0;

/// Placement relative to a drop target row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerDropPlace {
    Before,
    After,
}

/// Computed drop landing target during pointer drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerDropTarget {
    pub id: String,
    pub place: PointerDropPlace,
}

/// Bounding vertical interval of one row in pointer coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct RowBounds {
    pub id: String,
    pub top: f32,
    pub bottom: f32,
}

/// Scroll velocity for a pointer near the top or bottom edge of a scroller.
#[must_use]
pub fn edge_scroll_velocity(at: f32, start: f32, end: f32) -> f32 {
    let band = EDGE_PX.min((end - start) / 3.0);
    if band <= 0.0 {
        return 0.0;
    }
    if at < start + band {
        return -MAX_SCROLL_PX * ((start + band - at) / band).min(1.0);
    }
    if at > end - band {
        return MAX_SCROLL_PX * ((at - (end - band)) / band).min(1.0);
    }
    0.0
}

/// Nearest row to `y` and which half `y` lies in; `None` when hovering `self_id`.
#[must_use]
pub fn pointer_drop_target(y: f32, rows: &[RowBounds], self_id: Option<&str>) -> Option<PointerDropTarget> {
    let mut best: Option<&RowBounds> = None;
    let mut distance = f32::INFINITY;
    for row in rows {
        let gap = if y < row.top {
            row.top - y
        } else if y > row.bottom {
            y - row.bottom
        } else {
            0.0
        };
        if gap < distance {
            best = Some(row);
            distance = gap;
        }
    }
    let best = best?;
    if self_id == Some(best.id.as_str()) {
        return None;
    }
    let place = if y < (best.top + best.bottom) / 2.0 { PointerDropPlace::Before } else { PointerDropPlace::After };
    Some(PointerDropTarget { id: best.id.clone(), place })
}

/// State of an in-flight pointer reorder drag.
#[derive(Debug, Clone, PartialEq)]
pub struct PointerDragState {
    pub id: String,
    pub start_y: f32,
    pub y: f32,
    pub active: bool,
    pub over: Option<PointerDropTarget>,
}

/// Tracks pointer drag lifecycle, including Escape cancellation and post-cancel click swallowing.
#[derive(Debug, Clone, Default)]
pub struct PointerReorderState {
    pub session: Option<PointerDragState>,
    /// Swallows the click immediately following a completed or Escape-cancelled drag.
    pub swallow_next_click: bool,
}

impl PointerReorderState {
    /// Start tracking a primary button press on `id` at `client_y`.
    pub fn pointer_down(&mut self, id: &str, client_y: f32) {
        if self.session.is_some() {
            return;
        }
        self.session =
            Some(PointerDragState { id: id.to_owned(), start_y: client_y, y: client_y, active: false, over: None });
    }

    /// Update pointer position against the current row bounds.
    pub fn pointer_move(&mut self, client_y: f32, rows: &[RowBounds]) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.y = client_y;
        if !session.active {
            if (client_y - session.start_y).abs() < DRAG_THRESHOLD_PX {
                return;
            }
            session.active = true;
        }
        session.over = pointer_drop_target(client_y, rows, Some(&session.id));
    }

    /// Complete the drag on pointer release, returning `(dragged_id, target)` if a drop commits.
    pub fn pointer_up(&mut self, client_y: f32, rows: &[RowBounds]) -> Option<(String, PointerDropTarget)> {
        let mut session = self.session.take()?;
        if !session.active {
            return None;
        }
        session.y = client_y;
        let over = pointer_drop_target(client_y, rows, Some(&session.id));
        self.swallow_next_click = true;
        over.map(|target| (session.id, target))
    }

    /// Cancel an active drag on Escape; keeps click-swallowing armed until the trailing click passes.
    pub fn cancel_escape(&mut self) -> bool {
        let Some(session) = self.session.take() else {
            return false;
        };
        if !session.active {
            return false;
        }
        self.swallow_next_click = true;
        true
    }

    /// Consume the click-swallow flag; returns `true` when the click must be ignored.
    pub fn take_swallow_click(&mut self) -> bool {
        let swallowed = self.swallow_next_click;
        self.swallow_next_click = false;
        swallowed
    }

    /// Active drag `(id, over)` when the drag threshold has been crossed.
    #[must_use]
    pub fn active_drag(&self) -> Option<(&str, Option<&PointerDropTarget>)> {
        let session = self.session.as_ref()?;
        session.active.then_some((session.id.as_str(), session.over.as_ref()))
    }
}
