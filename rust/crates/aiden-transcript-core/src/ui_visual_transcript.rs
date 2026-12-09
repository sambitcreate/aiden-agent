//! Placement and live state for native (`render_ui`) visuals in the transcript,
//! mirroring `renderer/lib/ui-visual-transcript.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use aiden_protocol::AgentStep;

use crate::presentation::PresentationRow;

/// Live drafts keyed by `tool_call_id`.
pub type UiDrafts = Arc<BTreeMap<String, ChatUiVisualV1>>;

/// Shared visual list for memoized row identity preservation.
pub type UiVisualList = Arc<Vec<ChatUiVisualV1>>;

/// Native visual slots partitioned by activity row key, trailing unplaced visuals, and active drafts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiVisualSlots {
    /// Presented visuals anchored after each activity row key.
    pub by_row_key: BTreeMap<String, Vec<ChatUiVisualV1>>,
    /// Presented visuals whose producing tool call is absent from the presentation rows.
    pub trailing: Vec<ChatUiVisualV1>,
    /// Active drafts anchored after each activity row key (omitted once presented).
    pub drafts_by_row_key: BTreeMap<String, Vec<ChatUiVisualV1>>,
}

/// Live artifact/visual stream event affecting native visuals and drafts (`ChatArtifactEventV1`).
#[derive(Debug, Clone, PartialEq)]
pub enum UiVisualEvent {
    /// Reset live state (e.g. turn ended or chat switched).
    Reset,
    /// A finalized native visual presented by `render_ui`.
    Ui {
        /// Presented visual.
        visual: ChatUiVisualV1,
    },
    /// A streaming draft visual for a `render_ui` tool call.
    UiDraft {
        /// Producing tool call id.
        tool_call_id: String,
        /// Draft visual.
        visual: ChatUiVisualV1,
    },
    /// Draft stream ended for a tool call.
    DraftEnd {
        /// Producing tool call id.
        tool_call_id: String,
    },
    /// Unrelated artifact operation (e.g. HTML artifact event).
    Other,
}

/// Minimal message projection needed by [`ui_visuals_by_message`].
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptMessageVisuals<'a> {
    /// Message id.
    pub id: &'a str,
    /// True if assistant role.
    pub is_assistant: bool,
    /// Saved native visuals on this message.
    pub ui_visuals: &'a [ChatUiVisualV1],
}

/// Partition presented native visuals and drafts into per-activity-row slots and trailing slots.
pub fn ui_visual_slots(
    rows: Option<&[PresentationRow]>,
    visuals: &[ChatUiVisualV1],
    drafts: &BTreeMap<String, ChatUiVisualV1>,
) -> UiVisualSlots {
    let mut row_key_by_call: HashMap<&str, &str> = HashMap::new();
    if let Some(rows) = rows {
        for row in rows {
            if let PresentationRow::Activity { key, steps, .. } = row {
                for step in steps {
                    if let AgentStep::Tool(tool) = step {
                        row_key_by_call.insert(tool.tool_call_id.as_str(), key.as_str());
                    }
                }
            }
        }
    }

    let presented_calls: HashSet<&str> = visuals.iter().filter_map(|v| v.tool_call_id.as_deref()).collect();

    let mut by_row_key: BTreeMap<String, Vec<ChatUiVisualV1>> = BTreeMap::new();
    let mut trailing: Vec<ChatUiVisualV1> = Vec::new();
    for visual in visuals {
        let row_key = visual.tool_call_id.as_deref().and_then(|id| row_key_by_call.get(id).copied());
        match row_key {
            Some(key) => by_row_key.entry(key.to_string()).or_default().push(visual.clone()),
            None => trailing.push(visual.clone()),
        }
    }

    let mut drafts_by_row_key: BTreeMap<String, Vec<ChatUiVisualV1>> = BTreeMap::new();
    for (tool_call_id, draft) in drafts {
        let Some(&row_key) = row_key_by_call.get(tool_call_id.as_str()) else {
            continue;
        };
        if presented_calls.contains(tool_call_id.as_str()) {
            continue;
        }
        drafts_by_row_key.entry(row_key.to_string()).or_default().push(draft.clone());
    }

    UiVisualSlots { by_row_key, trailing, drafts_by_row_key }
}

/// Reduce the presented live native visual list for an incoming event.
pub fn reduce_ui_visuals(visuals: &UiVisualList, event: &UiVisualEvent) -> UiVisualList {
    match event {
        UiVisualEvent::Reset => {
            if visuals.is_empty() {
                Arc::clone(visuals)
            } else {
                Arc::new(Vec::new())
            }
        }
        UiVisualEvent::Ui { visual } => {
            let mut next = (**visuals).clone();
            if let Some(existing) = next.iter_mut().find(|v| v.id == visual.id) {
                *existing = visual.clone();
            } else {
                next.push(visual.clone());
            }
            Arc::new(next)
        }
        UiVisualEvent::UiDraft { .. } | UiVisualEvent::DraftEnd { .. } | UiVisualEvent::Other => Arc::clone(visuals),
    }
}

/// Reduce the live native draft map for an incoming event, preserving `Arc` identity on no-ops.
pub fn reduce_ui_drafts(drafts: &UiDrafts, event: &UiVisualEvent) -> UiDrafts {
    match event {
        UiVisualEvent::Reset => {
            if drafts.is_empty() {
                Arc::clone(drafts)
            } else {
                Arc::new(BTreeMap::new())
            }
        }
        UiVisualEvent::UiDraft { tool_call_id, visual } => {
            let mut next = (**drafts).clone();
            next.insert(tool_call_id.clone(), visual.clone());
            Arc::new(next)
        }
        UiVisualEvent::Ui { visual } => {
            let Some(tool_call_id) = visual.tool_call_id.as_deref() else {
                return Arc::clone(drafts);
            };
            if !drafts.contains_key(tool_call_id) {
                return Arc::clone(drafts);
            }
            let mut next = (**drafts).clone();
            next.remove(tool_call_id);
            Arc::new(next)
        }
        UiVisualEvent::DraftEnd { tool_call_id } => {
            if !drafts.contains_key(tool_call_id) {
                return Arc::clone(drafts);
            }
            let mut next = (**drafts).clone();
            next.remove(tool_call_id);
            Arc::new(next)
        }
        UiVisualEvent::Other => Arc::clone(drafts),
    }
}

/// Saved visuals per message, minus any still shown live in the streaming row.
pub fn ui_visuals_by_message(
    messages: &[TranscriptMessageVisuals<'_>],
    live_ids: &HashSet<String>,
    streaming_row_visible: bool,
) -> BTreeMap<String, UiVisualList> {
    let mut result = BTreeMap::new();
    for message in messages {
        if !message.is_assistant || message.ui_visuals.is_empty() {
            continue;
        }
        let visible: Vec<ChatUiVisualV1> = if streaming_row_visible {
            message.ui_visuals.iter().filter(|v| !live_ids.contains(&v.id)).cloned().collect()
        } else {
            message.ui_visuals.to_vec()
        };
        if !visible.is_empty() {
            result.insert(message.id.to_string(), Arc::new(visible));
        }
    }
    result
}

/// Keep `Arc` list identity when nothing changed, so memoized settled rows skip re-rendering.
pub fn reuse_unchanged_ui_lists(
    previous: Option<&BTreeMap<String, UiVisualList>>,
    next: BTreeMap<String, UiVisualList>,
) -> BTreeMap<String, UiVisualList> {
    let mut result = BTreeMap::new();
    for (key, visuals) in next {
        let reused = previous.and_then(|p| p.get(&key)).filter(|prior| **prior == visuals).cloned().unwrap_or(visuals);
        result.insert(key, reused);
    }
    result
}
