//! One open workflow: its document, saving, run and panels (`workflow-editor.tsx`,
//! `use-workflow-controller.ts`, `use-image-run.ts`).

use std::collections::{BTreeMap, BTreeSet};

use aiden_create_images::ipc_types::{
    GalleryItem, GetRunRequest, GetWorkflowResponse, GraphIssue, ImportImageRequest, ImportImageResponse,
    PrepareRunRequest, PrepareRunResponse, SaveWorkflowRequest, SaveWorkflowResponse,
};
use aiden_create_images::port::{ImageModelOption, pick_default_image_model};
use aiden_create_images::ports::image_node_definition;
use aiden_create_images::run_types::{
    AttemptSnapshot, ImageRunConsentPlan, OutputRef, RunScope, RunSnapshot, RunState,
};
use aiden_create_images::schema::{
    ImageModelRef, ImageNodeType, WorkflowDocV1, WorkflowNode, WorkflowNodeData, WorkflowPosition,
};
use aiden_ui::components::overlay::DialogState;
use aiden_ui::layers::LayerStack;
use rune::TextEdit;

use super::canvas::Canvas;
use super::gallery::Gallery;
use super::viewer::ViewerSource;
use super::{ImagesUi, Outbox, Pending, SOMETHING_WENT_WRONG};
use crate::core::gallery::{OutputContext, viewer_items_for_outputs};
use crate::core::node_dimensions::{fit_node_to_media_aspect, image_input_node_for_asset};
use crate::core::run_view::{
    IssueNotice, RetryScopeKind, accept_snapshot, issue_notices, outputs_for_node, start_error_message,
};
use crate::core::session::{
    AUTOSAVE_DELAY_MS, Autosave, AutosaveRequest, AutosaveState, EditorOp, EditorSession, FlushOutcome,
};
use crate::host::{Ctx, HomeView, ImagesEffect, ImagesReply, ImagesRequest, ImagesRoute};

/// The one button that runs the workflow and stops it, so focus stays on it.
pub const RUN_KEY: &str = "images-run";
const STOP_FAILED: &str = "Aiden could not stop this run. Try Stop again.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EditorStatus {
    #[default]
    Loading,
    Ready,
    Error(String),
}

/// What the header says about saving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveState {
    Saved,
    Saving,
    Unsaved,
    Conflict,
    Deleted,
    Error,
}

impl SaveState {
    fn of(state: &AutosaveState) -> Self {
        if state.deleted {
            Self::Deleted
        } else if state.conflict {
            Self::Conflict
        } else if state.error.is_some() {
            Self::Error
        } else if state.saving {
            Self::Saving
        } else if state.dirty {
            Self::Unsaved
        } else {
            Self::Saved
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Saved => "Saved",
            Self::Saving => "Saving…",
            Self::Unsaved => "Unsaved changes",
            Self::Conflict => "Changed elsewhere",
            Self::Deleted => "Deleted",
            Self::Error => "Not saved",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SideTab {
    #[default]
    Run,
    History,
}

/// What an editor request was for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EditorReply {
    Loaded(u64),
    Models(u64),
    /// Outputs re-read after a run; only the newest read counts.
    Outputs(u64),
    /// Keep My Version's read of the newer revision.
    Newer(u64),
    Imported(u64, String),
    LastRun,
    RunUrls,
    Prepared,
    Started,
    Cancelled(String),
}

/// What waits for everything to be saved.
#[derive(Clone, Debug, PartialEq)]
enum Waiter {
    Run(RunScope),
    Leave,
    KeepMine,
}

#[derive(Debug, Default)]
pub struct Editor {
    pub(crate) epoch: u64,
    pub workflow_id: String,
    pub status: EditorStatus,
    pub(crate) session: Option<EditorSession>,
    /// This load; answers to an earlier one are dropped.
    load: u64,
    loaded: Option<Box<GetWorkflowResponse>>,
    listed: Option<Vec<ImageModelOption>>,
    pub models: Vec<ImageModelOption>,
    pub asset_urls: BTreeMap<String, String>,
    latest_outputs: BTreeMap<String, Vec<OutputRef>>,
    pub stale: BTreeSet<String>,
    /// The prompt fields, which keep their caret and follow the document.
    pub prompts: BTreeMap<String, TextEdit>,

    pub(crate) autosave: Option<Autosave>,
    /// Names the autosave its answers belong to.
    pub(crate) save_id: u64,
    /// The document as it was last loaded or handed to the autosave.
    scheduled: Option<WorkflowDocV1>,
    save: AutosaveState,
    /// Why the last save failed, until it is dismissed or a later save starts.
    save_error: Option<String>,
    /// Keep My Version is saving.
    pub resolving: bool,
    waiting: Vec<Waiter>,
    outputs_read: u64,

    pub snapshot: Option<RunSnapshot>,
    pub plan: Option<ImageRunConsentPlan>,
    issues: Vec<GraphIssue>,
    /// A run is being prepared or started.
    pub busy: bool,
    preparing: bool,
    settled_run: Option<String>,

    pub canvas: Canvas,
    pub side_tab: SideTab,
    pub gallery: Gallery,
    pub consent_dialog: DialogState,
    pub reload_dialog: DialogState,
    pub leave_dialog: DialogState,
}

pub(crate) fn save_request(workflow_id: &str, request: AutosaveRequest) -> ImagesRequest {
    ImagesRequest::Save(SaveWorkflowRequest {
        workflow_id: workflow_id.to_owned(),
        base_revision: request.base_revision,
        document: request.document,
    })
}

/// A save's answer, as the autosave takes it.
pub(crate) fn save_answer(answer: Result<ImagesReply, String>) -> Result<SaveWorkflowResponse, String> {
    match answer {
        Ok(ImagesReply::Saved(response)) => Ok(response),
        Ok(_) => Err(String::new()),
        Err(message) => Err(message),
    }
}

fn issue(code: &str, message: impl Into<String>) -> GraphIssue {
    GraphIssue::new(code, message)
}

/// The failure's own message, or `fallback` when it has none.
fn failure(message: String, fallback: &str) -> String {
    if message.is_empty() { fallback.to_owned() } else { message }
}

impl Editor {
    pub(crate) fn open(workflow_id: String, out: &mut Outbox) -> Self {
        let mut editor = Self { epoch: out.next(), workflow_id, ..Self::default() };
        editor.gallery = Gallery::open(Some(editor.workflow_id.clone()), out);
        let last_run = GetRunRequest::Workflow { workflow_id: editor.workflow_id.clone() };
        editor.send(out, EditorReply::LastRun, ImagesRequest::GetRun(last_run));
        editor.start_load(out);
        editor
    }

    fn send(&self, out: &mut Outbox, what: EditorReply, request: ImagesRequest) {
        out.send(Pending::Editor(self.epoch, what), request);
    }

    fn get(&self) -> ImagesRequest {
        ImagesRequest::Get { workflow_id: self.workflow_id.clone() }
    }

    fn start_load(&mut self, out: &mut Outbox) {
        self.status = EditorStatus::Loading;
        self.load = out.next();
        self.loaded = None;
        self.listed = None;
        self.send(out, EditorReply::Loaded(self.load), self.get());
        self.send(out, EditorReply::Models(self.load), ImagesRequest::ListModels);
    }

    fn finish_load(&mut self, out: &mut Outbox) {
        if self.loaded.is_none() || self.listed.is_none() {
            return;
        }
        let (Some(loaded), Some(models)) = (self.loaded.take(), self.listed.take()) else { return };
        let session = EditorSession::new(loaded.workflow);
        self.start_autosave(session.doc().revision, out);
        self.scheduled = Some(session.document_to_save());
        self.session = Some(session);
        self.models = models;
        self.asset_urls.extend(loaded.asset_urls);
        self.latest_outputs = loaded.latest_outputs;
        self.stale = loaded.stale_node_ids.into_iter().collect();
        self.prompts.clear();
        self.save = AutosaveState::default();
        self.save_error = None;
        self.status = EditorStatus::Ready;
    }

    fn start_autosave(&mut self, base_revision: u64, out: &mut Outbox) {
        self.save_id = out.next();
        self.autosave = Some(Autosave::new(AUTOSAVE_DELAY_MS, base_revision));
    }

    pub fn doc(&self) -> Option<&WorkflowDocV1> {
        self.session.as_ref().map(EditorSession::doc)
    }

    pub fn can_undo(&self) -> bool {
        self.session.as_ref().is_some_and(|session| !session.history.past.is_empty())
    }

    pub fn can_redo(&self) -> bool {
        self.session.as_ref().is_some_and(|session| !session.history.future.is_empty())
    }

    pub fn undo(&mut self) {
        if let Some(session) = &mut self.session {
            session.undo();
        }
    }

    pub fn redo(&mut self) {
        if let Some(session) = &mut self.session {
            session.redo();
        }
    }

    pub fn apply(&mut self, op: &EditorOp) {
        if let Some(session) = &mut self.session {
            session.apply(op);
        }
    }

    pub fn node(&self, node_id: &str) -> Option<&WorkflowNode> {
        self.doc()?.nodes.iter().find(|node| node.id == node_id)
    }

    pub fn node_model(&self, node_id: &str) -> Option<&ImageModelRef> {
        match &self.node(node_id)?.data {
            WorkflowNodeData::GenerateImage { model, .. } => model.as_ref(),
            _ => None,
        }
    }

    /// Every node's title, or its kind's.
    pub fn node_titles(&self) -> BTreeMap<String, String> {
        let nodes = self.doc().map(|doc| doc.nodes.as_slice()).unwrap_or_default();
        let title = |node: &WorkflowNode| match &node.title {
            Some(title) => title.clone(),
            None => image_node_definition(node.node_type()).title.to_owned(),
        };
        nodes.iter().map(|node| (node.id.clone(), title(node))).collect()
    }

    pub fn save_state(&self) -> SaveState {
        SaveState::of(&self.save)
    }

    /// Why the last save failed, while that is what the header says and it is not dismissed.
    pub fn shown_save_error(&self) -> Option<&str> {
        self.save_error.as_deref().filter(|_| self.save_state() == SaveState::Error)
    }

    /// The refused edit and the problems a run was stopped by.
    pub fn notices(&self) -> Vec<IssueNotice> {
        let message = self.session.as_ref().and_then(|session| session.message.clone());
        let mut notices: Vec<IssueNotice> =
            message.map(|text| IssueNotice { key: "message".to_owned(), text }).into_iter().collect();
        notices.extend(issue_notices(&self.issues, &self.node_titles()));
        notices
    }

    pub fn dismiss_notices(&mut self) {
        if let Some(session) = &mut self.session {
            session.dismiss();
        }
        self.save_error = None;
        self.issues.clear();
    }

    pub fn running(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| snapshot.run.state == RunState::Running)
    }

    pub fn attempt(&self, node_id: &str) -> Option<&AttemptSnapshot> {
        // Attempts are in order, so a node's last one is what it shows.
        self.snapshot.as_ref()?.attempts.iter().rev().find(|attempt| attempt.node_id == node_id)
    }

    pub fn outputs(&self, node_id: &str) -> &[OutputRef] {
        outputs_for_node(self.snapshot.as_ref(), &self.latest_outputs, node_id)
    }

    pub(crate) fn node_viewer_items(&self, node_id: &str) -> Vec<GalleryItem> {
        let run = self.snapshot.as_ref().map(|snapshot| &snapshot.run);
        viewer_items_for_outputs(
            self.outputs(node_id),
            &OutputContext {
                gallery: &self.gallery.items,
                workflow_id: &self.workflow_id,
                node_id,
                asset_urls: &self.asset_urls,
                attempts: self.snapshot.as_ref().map_or(&[], |snapshot| &snapshot.attempts),
                run_id: run.map(|run| run.run_id.as_str()),
                run_state: run.map(|run| run.state),
            },
        )
    }

    pub(crate) fn close_dialogs(&mut self, layers: &mut LayerStack) {
        self.consent_dialog.close(layers);
        self.reload_dialog.close(layers);
        self.leave_dialog.close(layers);
    }

    /// The run's newer state.
    pub(crate) fn accept(&mut self, next: RunSnapshot) {
        self.snapshot = Some(accept_snapshot(self.snapshot.take(), next));
    }

    /// Saves now, then goes on with `waiter`.
    fn flush_then(&mut self, waiter: Waiter) {
        if let Some(autosave) = &mut self.autosave {
            autosave.flush();
        }
        self.waiting.push(waiter);
    }

    pub fn prepare(&mut self, scope: RunScope) {
        // A second Retry or Run before the first one answers must not open a second consent.
        if self.preparing {
            return;
        }
        self.preparing = true;
        self.busy = true;
        self.issues.clear();
        self.flush_then(Waiter::Run(scope));
    }

    pub fn retry(&mut self, node_id: &str, kind: RetryScopeKind) {
        self.prepare(kind.scope(node_id));
    }

    fn prepared(&mut self) {
        self.preparing = false;
        self.busy = false;
    }

    /// Everything that waited for the save goes on.
    fn flushed(&mut self, outcome: Option<FlushOutcome>, out: &mut Outbox, cx: &mut Ctx<'_>) {
        for waiter in std::mem::take(&mut self.waiting) {
            let saved = outcome.filter(|outcome| outcome.ok);
            match waiter {
                Waiter::Run(scope) => match saved {
                    Some(outcome) => {
                        let request = PrepareRunRequest {
                            workflow_id: self.workflow_id.clone(),
                            revision: outcome.revision,
                            scope,
                        };
                        self.send(out, EditorReply::Prepared, ImagesRequest::Prepare(request));
                    }
                    None => {
                        self.issues =
                            vec![issue("unsaved", "Aiden could not save this workflow, so it cannot run yet.")];
                        self.prepared();
                    }
                },
                // No autosave means there is nothing to save.
                Waiter::Leave if saved.is_some() || self.autosave.is_none() => out.effect(ImagesEffect::LeaveAllowed),
                Waiter::Leave => self.leave_dialog.open(cx.layers, None),
                Waiter::KeepMine => self.resolving = false,
            }
        }
    }

    /// Stops saving, drops the unsaved edits and releases the close guard.
    pub(crate) fn discard(&mut self, out: &mut Outbox) {
        self.autosave = None;
        out.effect(ImagesEffect::Guard { dirty: false, saving: false, title: None });
    }

    /// The prompt fields follow the document: an undo, a bound or a reload changes them.
    fn sync_prompts(&mut self) {
        let Some(session) = &self.session else { return };
        let mut live = BTreeSet::new();
        for node in &session.doc().nodes {
            if let WorkflowNodeData::Prompt { text } = &node.data {
                live.insert(node.id.as_str());
                match self.prompts.get_mut(&node.id) {
                    Some(edit) if edit.text == *text => {}
                    Some(edit) => edit.replace_text(text.clone()),
                    None => {
                        self.prompts.insert(node.id.clone(), TextEdit::new(text.clone()));
                    }
                }
            }
        }
        self.prompts.retain(|id, _| live.contains(id.as_str()));
    }

    fn settle(&mut self, out: &mut Outbox, cx: &mut Ctx<'_>) {
        self.sync_prompts();
        self.schedule_save(cx.now);
        if let Some(autosave) = &mut self.autosave
            && let Some(request) = autosave.poll(cx.now)
        {
            out.send(Pending::Saved(self.save_id), save_request(&self.workflow_id, request));
        }
        self.watch_save(out);
        let outcome = self.autosave.as_mut().and_then(Autosave::take_flush_outcome);
        if !self.waiting.is_empty() && (outcome.is_some() || self.autosave.is_none()) {
            self.flushed(outcome, out, cx);
        }
        self.follow_run(out);
    }

    /// Every document or viewport change after the load is saved, including an undo back to the
    /// loaded state.
    fn schedule_save(&mut self, now: i64) {
        let Some(session) = &self.session else { return };
        // The whole document is compared only when the cheap parts match.
        if let Some(scheduled) = &self.scheduled {
            let doc = session.doc();
            let same = scheduled.viewport == session.viewport.or(doc.viewport)
                && scheduled.title == doc.title
                && scheduled.nodes == doc.nodes
                && scheduled.edges == doc.edges;
            if same {
                return;
            }
        }
        let document = session.document_to_save();
        self.scheduled = Some(document.clone());
        if let Some(autosave) = &mut self.autosave {
            autosave.schedule(document, now);
        }
    }

    /// Tells the header and the close guard what saving is doing.
    fn watch_save(&mut self, out: &mut Outbox) {
        let Some(state) = self.autosave.as_ref().map(Autosave::state) else { return };
        if *state == self.save {
            return;
        }
        // Each failure shows its reason again; repeats of the same state keep a dismissal.
        if state.error != self.save.error {
            self.save_error.clone_from(&state.error);
        }
        self.save = state.clone();
        out.effect(ImagesEffect::Guard {
            dirty: self.save.dirty,
            saving: self.save.saving,
            title: self.session.as_ref().map(|session| session.doc().title.clone()),
        });
    }

    /// A settled run changes what each node last produced and which nodes are out of date (a
    /// node-only retry leaves its descendants behind), so both are re-read once it ends.
    fn follow_run(&mut self, out: &mut Outbox) {
        let settled = self.snapshot.as_ref().map(|snapshot| &snapshot.run);
        let settled = settled.filter(|run| run.state != RunState::Running).map(|run| run.run_id.clone());
        if settled == self.settled_run {
            return;
        }
        self.settled_run = settled;
        if self.settled_run.is_some() {
            self.outputs_read = out.next();
            self.send(out, EditorReply::Outputs(self.outputs_read), self.get());
        }
    }

    /// Snapshots carry asset ids only; this asks for the URLs of new outputs.
    fn ask_for_urls(&self, out: &mut Outbox) {
        let Some(snapshot) = &self.snapshot else { return };
        let mut outputs = snapshot.attempts.iter().flat_map(|attempt| &attempt.output);
        if outputs.any(|image| !self.asset_urls.contains_key(&image.asset_id)) {
            let run_id = snapshot.run.run_id.clone();
            self.send(out, EditorReply::RunUrls, ImagesRequest::GetRun(GetRunRequest::Run { run_id }));
        }
    }

    fn answered(&mut self, what: EditorReply, answer: Result<ImagesReply, String>, out: &mut Outbox, cx: &mut Ctx<'_>) {
        let wrong = || SOMETHING_WENT_WRONG.to_owned();
        match what {
            EditorReply::Loaded(load) | EditorReply::Models(load) if load != self.load => {}
            EditorReply::Loaded(_) | EditorReply::Models(_) => {
                match answer {
                    Ok(ImagesReply::Workflow(loaded)) => self.loaded = Some(loaded),
                    Ok(ImagesReply::Models(models)) => self.listed = Some(models),
                    Ok(_) => self.status = EditorStatus::Error(wrong()),
                    Err(message) => self.status = EditorStatus::Error(failure(message, SOMETHING_WENT_WRONG)),
                }
                self.finish_load(out);
            }
            EditorReply::Outputs(read) => {
                // A failed read changes nothing: the run panel already shows the run's own result.
                if let Ok(ImagesReply::Workflow(loaded)) = answer
                    && read == self.outputs_read
                {
                    self.latest_outputs = loaded.latest_outputs;
                    self.stale = loaded.stale_node_ids.into_iter().collect();
                    self.asset_urls.extend(loaded.asset_urls);
                }
            }
            EditorReply::Newer(load) => {
                // The document is read only now: edits made during the round trip went to the
                // stopped autosave, and saving this newest one keeps them.
                let Some(session) = self.session.as_mut().filter(|_| load == self.load) else { return };
                match answer {
                    Ok(ImagesReply::Workflow(loaded)) => {
                        let document = session.document_to_save();
                        self.start_autosave(loaded.workflow.revision, out);
                        if let Some(autosave) = &mut self.autosave {
                            autosave.schedule(document, cx.now);
                        }
                        self.flush_then(Waiter::KeepMine);
                    }
                    other => {
                        session.message = Some(failure(other.err().unwrap_or_default(), SOMETHING_WENT_WRONG));
                        self.resolving = false;
                    }
                }
            }
            EditorReply::Imported(load, node_id) => {
                if load != self.load {
                    return;
                }
                match answer {
                    Ok(ImagesReply::Imported(ImportImageResponse::Cancelled)) => {}
                    Ok(ImagesReply::Imported(ImportImageResponse::Imported {
                        asset_id, width, height, url, ..
                    })) => {
                        self.asset_urls.insert(asset_id.clone(), url);
                        let current = self.node(&node_id).and_then(|node| node.dimensions);
                        let dimensions = fit_node_to_media_aspect(current, f64::from(width), f64::from(height));
                        self.apply(&EditorOp::SetImage { node_id, asset_id, dimensions });
                    }
                    other => {
                        if let Some(session) = &mut self.session {
                            session.message = Some(failure(other.err().unwrap_or_default(), SOMETHING_WENT_WRONG));
                        }
                    }
                }
            }
            EditorReply::LastRun => match answer {
                Ok(ImagesReply::Run(run)) => {
                    self.asset_urls.extend(run.asset_urls);
                    if let Some(snapshot) = run.snapshot {
                        self.accept(snapshot);
                    }
                }
                other => {
                    let message =
                        failure(other.err().unwrap_or_default(), "Aiden could not read this workflow's last run.");
                    self.issues = vec![issue("error", message)];
                }
            },
            EditorReply::RunUrls => {
                // Without an answer the images stay loading; the next snapshot asks again.
                if let Ok(ImagesReply::Run(run)) = answer {
                    self.asset_urls.extend(run.asset_urls);
                }
            }
            EditorReply::Prepared => {
                match answer {
                    Ok(ImagesReply::Prepared(PrepareRunResponse::Plan(plan))) => {
                        self.plan = Some(plan);
                        self.consent_dialog.open(cx.layers, Some(RUN_KEY));
                    }
                    Ok(ImagesReply::Prepared(PrepareRunResponse::Issues(issues))) => self.issues = issues,
                    other => {
                        let message = failure(other.err().unwrap_or_default(), "The run could not be prepared.");
                        self.issues = vec![issue("error", message)];
                    }
                }
                self.prepared();
            }
            EditorReply::Started => {
                match answer {
                    Ok(ImagesReply::Started(Ok(_))) => {}
                    Ok(ImagesReply::Started(Err(error))) => {
                        self.issues = vec![issue("error", start_error_message(error))];
                    }
                    other => {
                        let message = failure(other.err().unwrap_or_default(), "The run could not be started.");
                        self.issues = vec![issue("error", message)];
                    }
                }
                self.busy = false;
                self.consent_dialog.busy = false;
                self.close_consent(out, cx);
            }
            EditorReply::Cancelled(run_id) => match answer {
                Ok(ImagesReply::Cancelled(true)) => {}
                // A refusal for a run that has since ended is the race with its last request, not a
                // failure.
                Ok(_) => {
                    let current = self.snapshot.as_ref().map(|snapshot| snapshot.run.run_id.as_str());
                    if self.running() && current == Some(run_id.as_str()) {
                        self.issues = vec![issue("error", STOP_FAILED)];
                    }
                }
                Err(message) => self.issues = vec![issue("error", failure(message, STOP_FAILED))],
            },
        }
    }

    /// Dismissing sends nothing; the unused consent expires on its own. Focus goes to the run
    /// button, which a retry's own button may not outlive.
    fn close_consent(&mut self, out: &mut Outbox, cx: &mut Ctx<'_>) {
        self.plan = None;
        self.consent_dialog.close(cx.layers);
        out.focus(RUN_KEY, cx.by_keys || self.consent_dialog.rings_visible());
    }
}

impl ImagesUi {
    pub(super) fn editor_answered(&mut self, what: EditorReply, answer: Result<ImagesReply, String>, cx: &mut Ctx<'_>) {
        let Some(editor) = &mut self.editor else { return };
        let before = editor.snapshot.as_ref().map(|s| (s.run.run_id.clone(), s.version));
        editor.answered(what, answer, &mut self.out, cx);
        if editor.snapshot.as_ref().map(|s| (s.run.run_id.clone(), s.version)) != before {
            editor.ask_for_urls(&mut self.out);
        }
    }

    pub(super) fn run_snapshot(&mut self, snapshot: &RunSnapshot) {
        let Some(editor) = self.editor.as_mut().filter(|editor| editor.workflow_id == snapshot.run.workflow_id) else {
            return;
        };
        let before = editor.snapshot.as_ref().map(|s| (s.run.run_id.clone(), s.version));
        editor.accept(snapshot.clone());
        if editor.snapshot.as_ref().map(|s| (s.run.run_id.clone(), s.version)) != before {
            editor.ask_for_urls(&mut self.out);
        }
    }

    pub(super) fn settle_editor(&mut self, cx: &mut Ctx<'_>) {
        if let Some(editor) = &mut self.editor {
            editor.settle(&mut self.out, cx);
        }
    }

    /// Changes the open editor, if there is one.
    pub fn edit(&mut self, change: impl FnOnce(&mut Editor)) {
        if let Some(editor) = &mut self.editor {
            change(editor);
        }
    }

    pub fn add_node(&mut self, node_type: ImageNodeType) {
        self.edit(|editor| {
            let Some(count) = editor.doc().map(|doc| doc.nodes.len()) else { return };
            let offset = (count % 6) as f64 * 32.0;
            let data = match node_type {
                ImageNodeType::Prompt => WorkflowNodeData::Prompt { text: String::new() },
                ImageNodeType::ImageInput => WorkflowNodeData::ImageInput { asset_id: None, label: None },
                ImageNodeType::GenerateImage => {
                    WorkflowNodeData::GenerateImage { model: pick_default_image_model(&editor.models), count: 1 }
                }
                ImageNodeType::Output => WorkflowNodeData::Output { label: None },
            };
            let position = WorkflowPosition { x: 160.0 + offset, y: 120.0 + offset };
            let node = WorkflowNode::new(uuid::Uuid::new_v4().to_string(), position, data);
            editor.apply(&EditorOp::AddNode { node });
        });
    }

    /// A prompt field was typed in.
    pub fn prompt_edited(&mut self, node_id: &str) {
        self.edit(|editor| {
            let Some(text) = editor.prompts.get(node_id).map(|edit| edit.text.clone()) else { return };
            let shown = editor.node(node_id).map(|node| &node.data);
            if !matches!(shown, Some(WorkflowNodeData::Prompt { text: current }) if *current == text) {
                editor.apply(&EditorOp::SetPrompt { node_id: node_id.to_owned(), text });
            }
        });
    }

    pub(super) fn pick_model(&mut self, node_id: &str, index: &str, _cx: &mut Ctx<'_>) {
        self.edit(|editor| {
            let option = index.parse::<usize>().ok().and_then(|index| editor.models.get(index));
            if let Some(option) = option {
                let model = ImageModelRef { provider: option.provider.clone(), id: option.model.clone() };
                editor.apply(&EditorOp::SetModel { node_id: node_id.to_owned(), model });
            }
        });
    }

    pub fn import_image(&mut self, node_id: &str) {
        let Some(editor) = &self.editor else { return };
        let what = EditorReply::Imported(editor.load, node_id.to_owned());
        editor.send(&mut self.out, what, ImagesRequest::Import(ImportImageRequest::Dialog));
    }

    pub fn open_settings(&mut self) {
        self.out.effect(ImagesEffect::OpenSettings);
    }

    /// Run All, or Stop while a run is going.
    pub fn run_or_stop(&mut self) {
        if self.editor.as_ref().is_some_and(Editor::running) {
            self.stop();
        } else {
            self.edit(|editor| editor.prepare(RunScope::All));
        }
    }

    pub fn stop(&mut self) {
        let Some(editor) = self.editor.as_ref().filter(|editor| editor.running()) else { return };
        let Some(run_id) = editor.snapshot.as_ref().map(|snapshot| snapshot.run.run_id.clone()) else { return };
        editor.send(&mut self.out, EditorReply::Cancelled(run_id.clone()), ImagesRequest::Cancel { run_id });
    }

    /// The consent sheet's Generate. The only thing that sends a paid request.
    pub fn confirm_run(&mut self) {
        let Some(editor) = self.editor.as_mut().filter(|editor| !editor.busy) else { return };
        let Some(consent_id) = editor.plan.as_ref().map(|plan| plan.consent_id.clone()) else { return };
        editor.busy = true;
        editor.consent_dialog.busy = true;
        editor.send(&mut self.out, EditorReply::Started, ImagesRequest::Start { consent_id });
    }

    pub fn cancel_run(&mut self, cx: &mut Ctx<'_>) {
        if let Some(editor) = self.editor.as_mut().filter(|editor| !editor.busy) {
            editor.close_consent(&mut self.out, cx);
        }
    }

    /// Tries the failed save again with the newest edit.
    pub fn retry_save(&mut self) {
        self.edit(|editor| {
            if let Some(autosave) = &mut editor.autosave {
                autosave.flush();
            }
        });
    }

    /// After a conflict the person chose their version: it is saved over the newer revision.
    pub fn keep_mine(&mut self) {
        let Some(editor) = self.editor.as_mut().filter(|editor| !editor.resolving) else { return };
        editor.resolving = true;
        editor.send(&mut self.out, EditorReply::Newer(editor.load), editor.get());
    }

    pub fn ask_reload(&mut self, opener: &str, cx: &mut Ctx<'_>) {
        self.edit(|editor| editor.reload_dialog.open(cx.layers, Some(opener)));
    }

    pub fn cancel_reload(&mut self, cx: &mut Ctx<'_>) {
        self.edit(|editor| editor.reload_dialog.close(cx.layers));
    }

    /// Drops the unsaved edits and opens the saved version.
    pub fn discard_and_reload(&mut self, cx: &mut Ctx<'_>) {
        if let Some(editor) = &mut self.editor {
            editor.reload_dialog.close(cx.layers);
            editor.discard(&mut self.out);
            editor.start_load(&mut self.out);
        }
    }

    /// Back to the home; from a deleted workflow nothing is left to save to, so its edits go.
    pub fn back_to_images(&mut self) {
        if let Some(editor) = &mut self.editor
            && editor.save_state() == SaveState::Deleted
        {
            editor.discard(&mut self.out);
        }
        self.out.effect(ImagesEffect::Open { route: ImagesRoute::Home(HomeView::Workflows), replace: false });
    }

    /// Whether leaving the page must ask first with [`Self::request_leave`].
    pub fn guards_leaving(&self) -> bool {
        self.editor.as_ref().is_some_and(|editor| editor.autosave.is_some())
    }

    /// Before leaving: saves every edit, then answers [`ImagesEffect::LeaveAllowed`]. When they
    /// cannot be saved the person chooses, and staying answers [`ImagesEffect::LeaveCancelled`].
    pub fn request_leave(&mut self) {
        match &mut self.editor {
            Some(editor) if !editor.waiting.contains(&Waiter::Leave) => editor.flush_then(Waiter::Leave),
            Some(_) => {}
            None => self.out.effect(ImagesEffect::LeaveAllowed),
        }
    }

    pub fn cancel_leave(&mut self, cx: &mut Ctx<'_>) {
        self.edit(|editor| editor.leave_dialog.close(cx.layers));
        self.out.effect(ImagesEffect::LeaveCancelled);
    }

    pub fn discard_and_leave(&mut self, cx: &mut Ctx<'_>) {
        if let Some(editor) = &mut self.editor {
            editor.leave_dialog.close(cx.layers);
            editor.discard(&mut self.out);
        }
        self.out.effect(ImagesEffect::LeaveAllowed);
    }

    /// Quit and window close: saves an edit still inside the autosave's delay, so a quick quit
    /// after typing neither loses it nor stops on the unsaved prompt. Wait for
    /// [`Self::saving`] to end.
    pub fn flush_before_quit(&mut self) {
        self.retry_save();
    }

    /// Whether a save is still going.
    pub fn saving(&self) -> bool {
        let editor = self.editor.as_ref().and_then(|editor| editor.autosave.as_ref());
        editor.is_some_and(|autosave| autosave.state().saving) || !self.leaving.is_empty()
    }

    /// Opens the viewer on one of a node's images.
    pub fn view_output(&mut self, node_id: &str, index: usize, opener: &str, cx: &mut Ctx<'_>) {
        let image = self.editor.as_ref().and_then(|editor| editor.outputs(node_id).get(index));
        if let Some(asset_id) = image.map(|image| image.asset_id.clone()) {
            self.view_image(ViewerSource::Node(node_id.to_owned()), &asset_id, Some(opener), cx);
        }
    }

    pub fn view_history(&mut self, asset_id: &str, opener: &str, cx: &mut Ctx<'_>) {
        self.view_image(ViewerSource::History, asset_id, Some(opener), cx);
    }

    /// Adds an Image Input holding the viewed image at the middle of the visible canvas, as one
    /// undo step.
    pub fn use_as_input(&mut self, cx: &mut Ctx<'_>) {
        let Some((items, index)) = self.viewer_items() else { return };
        let item = &items[index];
        self.edit(|editor| {
            let Some(count) = editor.doc().map(|doc| doc.nodes.len()) else { return };
            if !item.thumb_url.is_empty() {
                editor.asset_urls.entry(item.asset_id.clone()).or_insert_with(|| item.thumb_url.clone());
            }
            let image = OutputRef {
                asset_id: item.asset_id.clone(),
                width: item.width,
                height: item.height,
                media_type: item.media_type,
            };
            let id = uuid::Uuid::new_v4().to_string();
            let node = image_input_node_for_asset(&image, id, editor.viewport(), editor.canvas.size, count);
            editor.apply(&EditorOp::AddNode { node });
        });
        self.viewer.close(cx.layers);
    }
}
