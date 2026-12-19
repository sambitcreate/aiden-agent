//! One workflow's editor state: graph edits with bounded history, and a debounced autosave with one
//! save in flight and optimistic revisions (`renderer/images/workflow-session-core.ts`).
//!
//! The autosave does no I/O of its own. The owner asks [`Autosave::poll`] for the save to send and
//! hands the answer to [`Autosave::complete`].

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::ipc_types::{SaveWorkflowFailure, SaveWorkflowResponse};
use aiden_create_images::schema::{
    IMAGE_WORKFLOW_LIMITS, ImageModelRef, WorkflowDocV1, WorkflowNode, WorkflowNodeData, WorkflowNodeDimensions,
    WorkflowPosition, WorkflowViewport,
};

use super::editor::{
    CanvasConnectionIntent, EditorHistory, bounded_canvas_position, bounded_prompt_text, bounded_viewport,
    decide_canvas_connection, decide_canvas_mutation_capacity,
};

/// One edit to the workflow document.
#[derive(Debug, Clone, PartialEq)]
pub enum EditorOp {
    AddNode { node: WorkflowNode },
    MoveNodes { positions: Vec<(String, WorkflowPosition)> },
    Remove { node_ids: Vec<String>, edge_ids: Vec<String> },
    Connect { edge_id: String, intent: CanvasConnectionIntent },
    SetPrompt { node_id: String, text: String },
    SetModel { node_id: String, model: ImageModelRef },
    SetImage { node_id: String, asset_id: String, dimensions: Option<WorkflowNodeDimensions> },
    SetTitle { title: String },
}

fn update_node(
    doc: &WorkflowDocV1,
    node_id: &str,
    update: impl FnOnce(&mut WorkflowNode) -> bool,
) -> Result<WorkflowDocV1, String> {
    let mut next = doc.clone();
    let updated = next.nodes.iter_mut().find(|node| node.id == node_id).is_some_and(update);
    if updated { Ok(next) } else { Err("That node is no longer available.".to_owned()) }
}

/// The document after one edit, or why the edit is refused.
pub fn apply_editor_op(doc: &WorkflowDocV1, op: &EditorOp) -> Result<WorkflowDocV1, String> {
    match op {
        EditorOp::AddNode { node } => {
            decide_canvas_mutation_capacity(doc.nodes.len(), doc.edges.len(), 1, 0)?;
            let mut next = doc.clone();
            let mut node = node.clone();
            node.position = bounded_canvas_position(node.position);
            next.nodes.push(node);
            Ok(next)
        }
        EditorOp::MoveNodes { positions } => {
            let moved: BTreeMap<&str, WorkflowPosition> =
                positions.iter().map(|(id, position)| (id.as_str(), bounded_canvas_position(*position))).collect();
            let mut next = doc.clone();
            for node in &mut next.nodes {
                if let Some(position) = moved.get(node.id.as_str()) {
                    node.position = *position;
                }
            }
            Ok(next)
        }
        EditorOp::Remove { node_ids, edge_ids } => {
            let nodes: BTreeSet<&str> = node_ids.iter().map(String::as_str).collect();
            let edges: BTreeSet<&str> = edge_ids.iter().map(String::as_str).collect();
            let mut next = doc.clone();
            next.nodes.retain(|node| !nodes.contains(node.id.as_str()));
            next.edges.retain(|edge| {
                !edges.contains(edge.id.as_str())
                    && !nodes.contains(edge.source.as_str())
                    && !nodes.contains(edge.target.as_str())
            });
            Ok(next)
        }
        EditorOp::Connect { edge_id, intent } => {
            let edge = decide_canvas_connection(doc, intent, edge_id)?;
            let mut next = doc.clone();
            next.edges.push(edge);
            Ok(next)
        }
        EditorOp::SetPrompt { node_id, text } => update_node(doc, node_id, |node| match &mut node.data {
            WorkflowNodeData::Prompt { text: current } => {
                *current = bounded_prompt_text(text);
                true
            }
            _ => false,
        }),
        EditorOp::SetModel { node_id, model } => update_node(doc, node_id, |node| match &mut node.data {
            WorkflowNodeData::GenerateImage { model: current, .. } => {
                *current = Some(model.clone());
                true
            }
            _ => false,
        }),
        EditorOp::SetImage { node_id, asset_id, dimensions } => update_node(doc, node_id, |node| {
            let WorkflowNodeData::ImageInput { asset_id: current, .. } = &mut node.data else { return false };
            *current = Some(asset_id.clone());
            if dimensions.is_some() {
                node.dimensions = *dimensions;
            }
            true
        }),
        EditorOp::SetTitle { title } => {
            let title = super::utf16_prefix(title, IMAGE_WORKFLOW_LIMITS.max_title_length);
            if title.trim().is_empty() {
                return Err("Give the workflow a name.".to_owned());
            }
            let mut next = doc.clone();
            next.title = title.to_owned();
            Ok(next)
        }
    }
}

/// The open document with its history, and what the editor shows about the last edit.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorSession {
    pub history: EditorHistory<WorkflowDocV1>,
    pub viewport: Option<WorkflowViewport>,
    pub message: Option<String>,
    /// The prompt being typed in: consecutive typing there is a single undo step.
    last_edit: Option<String>,
}

impl EditorSession {
    pub fn new(doc: WorkflowDocV1) -> Self {
        Self { viewport: doc.viewport, history: EditorHistory::new(doc), message: None, last_edit: None }
    }

    pub fn doc(&self) -> &WorkflowDocV1 {
        &self.history.present
    }

    /// Applies an edit. A refused one leaves the document alone and says why in `message`.
    /// Returns whether the document changed.
    pub fn apply(&mut self, op: &EditorOp) -> bool {
        match apply_editor_op(&self.history.present, op) {
            Err(message) => {
                self.message = Some(message);
                false
            }
            Ok(next) => {
                let edit = match op {
                    EditorOp::SetPrompt { node_id, .. } => Some(node_id.clone()),
                    _ => None,
                };
                if edit.is_some() && edit == self.last_edit {
                    self.history.present = next;
                } else {
                    self.history.commit(next);
                }
                self.message = None;
                self.last_edit = edit;
                true
            }
        }
    }

    pub fn undo(&mut self) {
        self.history.undo();
        self.message = None;
        self.last_edit = None;
    }

    pub fn redo(&mut self) {
        self.history.redo();
        self.message = None;
        self.last_edit = None;
    }

    pub fn set_viewport(&mut self, viewport: WorkflowViewport) {
        self.viewport = Some(bounded_viewport(viewport));
    }

    pub fn dismiss(&mut self) {
        self.message = None;
    }

    /// The document with the current pan and zoom, as it is saved.
    pub fn document_to_save(&self) -> WorkflowDocV1 {
        let mut doc = self.history.present.clone();
        if self.viewport.is_some() {
            doc.viewport = self.viewport;
        }
        doc
    }
}

/// How long after the last edit it is saved.
pub const AUTOSAVE_DELAY_MS: i64 = 800;

/// What the editor shows about saving.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutosaveState {
    pub dirty: bool,
    pub saving: bool,
    pub conflict: bool,
    /// The workflow no longer exists; nothing more can be saved to it.
    pub deleted: bool,
    pub error: Option<String>,
}

/// A save to send now.
#[derive(Debug, Clone, PartialEq)]
pub struct AutosaveRequest {
    pub document: WorkflowDocV1,
    pub base_revision: u64,
}

/// What a finished flush found: whether everything is saved, and the saved revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushOutcome {
    pub ok: bool,
    pub revision: u64,
}

/// Collapses quick edits into one save of the newest document, one save at a time.
#[derive(Debug, Clone)]
pub struct Autosave {
    delay_ms: i64,
    base: u64,
    pending: Option<WorkflowDocV1>,
    /// When the pending edit is saved, unless another edit comes first.
    due_at: Option<i64>,
    /// The debounce ended (perhaps while a save was in flight): save as soon as possible.
    wanted: bool,
    in_flight: Option<InFlight>,
    flushing: bool,
    /// A save this flush sent failed; it must not spin on a failing transport.
    flush_failed: bool,
    disposed: bool,
    state: AutosaveState,
}

#[derive(Debug, Clone)]
struct InFlight {
    document: WorkflowDocV1,
    from_flush: bool,
}

impl Autosave {
    pub fn new(delay_ms: i64, base_revision: u64) -> Self {
        Self {
            delay_ms,
            base: base_revision,
            pending: None,
            due_at: None,
            wanted: false,
            in_flight: None,
            flushing: false,
            flush_failed: false,
            disposed: false,
            state: AutosaveState::default(),
        }
    }

    pub fn state(&self) -> &AutosaveState {
        &self.state
    }

    /// When [`Self::poll`] next has something to do by the clock alone.
    pub fn due_at(&self) -> Option<i64> {
        self.due_at
    }

    fn stopped(&self) -> bool {
        self.state.conflict || self.state.deleted || self.disposed
    }

    /// Saves `document` once no newer edit has come for the delay.
    pub fn schedule(&mut self, document: WorkflowDocV1, now: i64) {
        if self.stopped() {
            return;
        }
        self.pending = Some(document);
        self.state.dirty = true;
        self.due_at = Some(now + self.delay_ms);
    }

    /// Saves the pending edit now; [`Self::take_flush_outcome`] says when that is done.
    pub fn flush(&mut self) {
        self.due_at = None;
        self.flushing = true;
        self.flush_failed = false;
    }

    /// The save to send now, if any. Answer it with [`Self::complete`].
    pub fn poll(&mut self, now: i64) -> Option<AutosaveRequest> {
        if self.due_at.is_some_and(|due| due <= now) {
            self.due_at = None;
            self.wanted = true;
        }
        if self.in_flight.is_some() {
            return None;
        }
        let flush = self.flushing && !self.flush_failed;
        if !self.wanted && !flush {
            return None;
        }
        self.wanted = false;
        if self.stopped() {
            return None;
        }
        let document = self.pending.take()?;
        // A retry starts clean; a failure publishes its reason again when it ends.
        self.state.saving = true;
        self.state.error = None;
        self.in_flight = Some(InFlight { document: document.clone(), from_flush: flush });
        Some(AutosaveRequest { document: WorkflowDocV1 { revision: self.base, ..document }, base_revision: self.base })
    }

    /// The answer to the save in flight; `Err` is a save that never got one.
    pub fn complete(&mut self, result: Result<SaveWorkflowResponse, String>) {
        let Some(sent) = self.in_flight.take() else { return };
        let failed = !matches!(result, Ok(SaveWorkflowResponse::Saved { .. }));
        match result {
            Ok(SaveWorkflowResponse::Saved { revision }) => self.base = revision,
            Ok(SaveWorkflowResponse::Refused { reason, issues }) => match reason {
                SaveWorkflowFailure::Invalid => {
                    let issue = issues.and_then(|issues| issues.into_iter().next());
                    self.state.error = Some(issue.unwrap_or_else(|| "This workflow could not be saved.".to_owned()));
                }
                SaveWorkflowFailure::NotFound => self.state.deleted = true,
                SaveWorkflowFailure::Conflict => self.state.conflict = true,
            },
            Err(message) => {
                self.state.error = Some(if message.is_empty() { "Saving failed.".to_owned() } else { message });
            }
        }
        if failed {
            // Keep the edit: closing now must still warn that it is unsaved.
            self.pending.get_or_insert(sent.document);
            self.flush_failed |= sent.from_flush;
        }
        self.state.saving = false;
        self.state.dirty = self.pending.is_some();
    }

    /// The result of [`Self::flush`], once nothing more is being saved for it.
    pub fn take_flush_outcome(&mut self) -> Option<FlushOutcome> {
        let more = self.pending.is_some() && !self.stopped() && !self.flush_failed;
        if !self.flushing || self.in_flight.is_some() || more {
            return None;
        }
        self.flushing = false;
        let state = &self.state;
        let ok = !state.conflict && !state.deleted && !state.dirty && state.error.is_none();
        Some(FlushOutcome { ok, revision: self.base })
    }

    /// Stops saving for good; an unsaved edit is dropped.
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.due_at = None;
    }
}
