//! Placement and live draft state for HTML (`render_artifact`) visuals in the transcript,
//! mirroring `renderer/lib/html-artifact-transcript.ts`.
//!
//! Maps keep insertion order (`IndexMap`) like the TS `Map`s they port, so drafts and
//! artifacts list in the order they arrived.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_protocol::AgentStep;
use indexmap::IndexMap;

use crate::presentation::PresentationRow;

/// `ChatHtmlArtifactV1`: a presented HTML visual (`version: 1`, `kind: "html"`,
/// `mimeType: "text/html"` are implied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatHtmlArtifactV1 {
    /// Artifact id.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Byte size of the HTML document.
    pub size: u64,
    /// Opaque app-owned media identity. Never a filesystem path.
    pub media_id: String,
}

/// `VisualDraft`: a live draft preview of a streaming `render_artifact` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualDraft {
    /// Live draft preview URL.
    pub src: String,
    /// Title, when the call has one yet.
    pub title: Option<String>,
    /// `layout: "wide"`.
    pub wide: bool,
}

/// `VisualDrafts`: live draft previews by producing `render_artifact` `toolCallId`. The
/// `Arc` carries the TS map's identity: an unchanged set is returned as the same `Arc`.
pub type VisualDrafts = Arc<IndexMap<String, VisualDraft>>;

/// The `ChatArtifactEventV1` operations the HTML draft set reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualDraftEvent {
    /// `reset`.
    Reset,
    /// `draft`: a `render_artifact` call is still streaming; `src` is its live preview.
    Draft {
        /// Producing tool call id.
        tool_call_id: String,
        /// Title, if any.
        title: Option<String>,
        /// Live draft preview URL.
        src: String,
        /// `layout`, as sent.
        layout: Option<String>,
    },
    /// `draft_end`.
    DraftEnd {
        /// Producing tool call id.
        tool_call_id: String,
    },
    /// `present` (the artifact itself does not touch the draft set).
    Present {
        /// The `render_artifact` call that produced it, for in-row placement.
        tool_call_id: Option<String>,
    },
    /// Native (`ui`, `ui_draft`) visuals keep their own draft state.
    Other,
}

/// `reduceVisualDrafts`: apply one live artifact event to the draft set; unchanged input is
/// returned as-is.
pub fn reduce_visual_drafts(drafts: &VisualDrafts, event: &VisualDraftEvent) -> VisualDrafts {
    match event {
        VisualDraftEvent::Reset => {
            if drafts.is_empty() {
                Arc::clone(drafts)
            } else {
                Arc::new(IndexMap::new())
            }
        }
        VisualDraftEvent::Draft { tool_call_id, title, src, layout } => {
            let mut next = (**drafts).clone();
            next.insert(
                tool_call_id.clone(),
                VisualDraft {
                    src: src.clone(),
                    title: title.clone().filter(|title| !title.is_empty()),
                    wide: layout.as_deref() == Some("wide"),
                },
            );
            Arc::new(next)
        }
        VisualDraftEvent::DraftEnd { tool_call_id } => without_draft(drafts, Some(tool_call_id)),
        VisualDraftEvent::Present { tool_call_id } => without_draft(drafts, tool_call_id.as_ref()),
        VisualDraftEvent::Other => Arc::clone(drafts),
    }
}

fn without_draft(drafts: &VisualDrafts, tool_call_id: Option<&String>) -> VisualDrafts {
    let Some(tool_call_id) = tool_call_id.filter(|id| !id.is_empty() && drafts.contains_key(*id)) else {
        return Arc::clone(drafts);
    };
    let mut next = (**drafts).clone();
    next.shift_remove(tool_call_id);
    Arc::new(next)
}

/// `PlacedVisualDraft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedVisualDraft {
    /// Producing tool call id.
    pub tool_call_id: String,
    /// Live draft preview URL.
    pub src: String,
    /// Title, if any.
    pub title: Option<String>,
    /// `layout: "wide"`.
    pub wide: bool,
}

/// `HtmlArtifactSlots`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlArtifactSlots {
    /// Artifacts placed after each activity row key.
    pub by_row_key: IndexMap<String, Vec<ChatHtmlArtifactV1>>,
    /// Artifacts with no placement, or whose call is absent from the rows.
    pub trailing: Vec<ChatHtmlArtifactV1>,
    /// Drafts for calls in this response that have no presented visual yet.
    pub drafts_by_row_key: IndexMap<String, Vec<PlacedVisualDraft>>,
}

fn same_artifacts(a: &[ChatHtmlArtifactV1], b: &[ChatHtmlArtifactV1]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.media_id == y.media_id && x.id == y.id)
}

/// `reuseUnchangedArtifactLists`: keep each anchor's list identity while its artifacts are
/// unchanged, so a plan recomputed on every streaming frame does not defeat a settled row's
/// memo for rows that own visuals.
pub fn reuse_unchanged_artifact_lists(
    previous: Option<&IndexMap<String, Arc<Vec<ChatHtmlArtifactV1>>>>,
    next: IndexMap<String, Arc<Vec<ChatHtmlArtifactV1>>>,
) -> IndexMap<String, Arc<Vec<ChatHtmlArtifactV1>>> {
    next.into_iter()
        .map(|(anchor, artifacts)| {
            let reused = previous
                .and_then(|previous| previous.get(&anchor))
                .filter(|prior| same_artifacts(prior, &artifacts))
                .map_or(artifacts, Arc::clone);
            (anchor, reused)
        })
        .collect()
}

/// `htmlArtifactSlots`: put each artifact right after the activity row holding its producing
/// tool call. `placements` maps `mediaId` to `toolCallId`.
pub fn html_artifact_slots(
    rows: Option<&[PresentationRow]>,
    artifacts: &[ChatHtmlArtifactV1],
    placements: &IndexMap<String, String>,
    drafts: &IndexMap<String, VisualDraft>,
) -> HtmlArtifactSlots {
    let mut row_key_by_call: IndexMap<&str, &str> = IndexMap::new();
    for row in rows.unwrap_or_default() {
        let PresentationRow::Activity { key, steps, .. } = row else { continue };
        for step in steps {
            if let AgentStep::Tool(tool) = step {
                row_key_by_call.insert(tool.tool_call_id.as_str(), key.as_str());
            }
        }
    }
    // A placement's empty `toolCallId` is falsy in TS, like a missing one.
    let placed_call = |artifact: &ChatHtmlArtifactV1| {
        placements.get(&artifact.media_id).map(String::as_str).filter(|id| !id.is_empty())
    };
    let row_key_for = |call: &str| row_key_by_call.get(call).copied().filter(|key| !key.is_empty());

    let presented_calls: HashSet<&str> = artifacts.iter().filter_map(placed_call).collect();
    let mut drafts_by_row_key: IndexMap<String, Vec<PlacedVisualDraft>> = IndexMap::new();
    for (tool_call_id, draft) in drafts {
        let Some(row_key) = row_key_for(tool_call_id) else { continue };
        if presented_calls.contains(tool_call_id.as_str()) {
            continue;
        }
        drafts_by_row_key.entry(row_key.to_owned()).or_default().push(PlacedVisualDraft {
            tool_call_id: tool_call_id.clone(),
            src: draft.src.clone(),
            title: draft.title.clone(),
            wide: draft.wide,
        });
    }

    let mut by_row_key: IndexMap<String, Vec<ChatHtmlArtifactV1>> = IndexMap::new();
    let mut trailing = Vec::new();
    for artifact in artifacts {
        match placed_call(artifact).and_then(row_key_for) {
            Some(row_key) => by_row_key.entry(row_key.to_owned()).or_default().push(artifact.clone()),
            None => trailing.push(artifact.clone()),
        }
    }
    HtmlArtifactSlots { by_row_key, trailing, drafts_by_row_key }
}

/// Minimal message projection for [`html_artifact_transcript_plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptMessageHtmlArtifacts<'a> {
    /// Message id.
    pub id: &'a str,
    /// True for an assistant message.
    pub is_assistant: bool,
    /// Saved HTML artifacts on this message.
    pub html_artifacts: &'a [ChatHtmlArtifactV1],
}

/// Where an [`HtmlArtifactTranscriptEntry`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlArtifactSource {
    /// Saved on a message.
    Persisted,
    /// Presented live in the streaming row.
    Live,
}

/// `HtmlArtifactTranscriptEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlArtifactTranscriptEntry {
    /// `html:<mediaId>`.
    pub key: String,
    /// `message:<id>` or `streaming`.
    pub anchor: String,
    /// The artifact.
    pub artifact: ChatHtmlArtifactV1,
    /// Saved or live.
    pub source: HtmlArtifactSource,
}

/// `htmlArtifactTranscriptPlan`: keep artifact keys in one transcript sibling list across
/// stream handoff.
pub fn html_artifact_transcript_plan(
    messages: &[TranscriptMessageHtmlArtifacts<'_>],
    live_artifacts: &[ChatHtmlArtifactV1],
    streaming_row_visible: bool,
) -> Vec<HtmlArtifactTranscriptEntry> {
    let live_media_ids: HashSet<&str> = live_artifacts.iter().map(|artifact| artifact.media_id.as_str()).collect();
    let mut entries = Vec::new();
    for message in messages.iter().filter(|message| message.is_assistant) {
        for artifact in message.html_artifacts {
            if streaming_row_visible && live_media_ids.contains(artifact.media_id.as_str()) {
                continue;
            }
            entries.push(HtmlArtifactTranscriptEntry {
                key: format!("html:{}", artifact.media_id),
                anchor: format!("message:{}", message.id),
                artifact: artifact.clone(),
                source: HtmlArtifactSource::Persisted,
            });
        }
    }
    if streaming_row_visible {
        entries.extend(live_artifacts.iter().map(|artifact| HtmlArtifactTranscriptEntry {
            key: format!("html:{}", artifact.media_id),
            anchor: "streaming".to_owned(),
            artifact: artifact.clone(),
            source: HtmlArtifactSource::Live,
        }));
    }
    entries
}
