//! The Subagents panel's saved-detail read (`environment-panel.tsx`'s detail effect →
//! `subagentsApi.get(chatId, runId)` → `subagents:get` → `readSubagentHistoryDetailForOwner`).
//!
//! When the selected run belongs to a saved reply, the panel reads that run's stored snapshot,
//! its durable effect activity and its saved conversation off the UI thread. The stored snapshot
//! joins the panel's `loadedSnapshots` (it carries what only the store projects, such as
//! `canResumeWorkflow`), the effects feed the detail's "External effects", and a failure shows the
//! detail's "Details unavailable" with Retry (`subagentDetailRequestVersion`).

use std::sync::Arc;

use aiden_subagents::control_ipc::RendererDocumentOwner;
use aiden_subagents::history_read::{
    BoxHistoryFut, HistoryChatMessage, HistoryChatMessageSubagents, HistoryChatRecord, SnapshotWithEffects,
    SubagentHistoryReadDeps, read_subagent_history_detail_for_owner,
};
use aiden_subagents::run_store_v2::SubagentRunStoreDispatcher;
use aiden_subagents::transcript_store::SubagentTranscriptStore;
use aiden_subagents::wire::{SubagentEffectActivityV1, SubagentHistoryDetailWithTranscriptV1, SubagentRunSnapshot};
use aiden_transcript_core::subagent_view::{SubagentRunView, snapshot_fields};
use aiden_transcript_core::subagent_view_state::{
    SubagentDetailRequest, SubagentSnapshotArg, SubagentSnapshotOwner, ValidatedSubagentSnapshot,
    build_subagent_run_views_from_references, capture_subagent_detail_request, merge_subagent_history_snapshot,
    merge_subagent_snapshots, resolve_subagent_detail_result, resolve_subagent_selection,
};

use crate::app::{App, AppEvent, UiEvent};
use crate::subagents_ui::SubagentsEvent;

/// `"Aiden could not refresh this saved subagent."` (a read that came back unusable).
pub const SUBAGENT_DETAIL_REFRESH_ERROR: &str = "Aiden could not refresh this saved subagent.";

/// `subagentEffectDetail`: the effects read with one revision of one run.
#[derive(Debug, Clone)]
pub struct SubagentEffectDetail {
    pub owner: (String, String),
    pub run_id: String,
    pub generation_id: String,
    pub revision: u64,
    pub effects: Vec<SubagentEffectActivityV1>,
}

/// What the detail effect last ran for (its dependency list).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadKey {
    owner: Option<(String, String)>,
    run_id: Option<String>,
    generation_id: Option<String>,
    reference_message_id: Option<String>,
    version: u64,
}

/// The panel's saved-detail state (`subagentDetailLoading`, `subagentDetailError`,
/// `subagentDetailRequestVersion`, `loadedSnapshots`, `subagentEffectDetail`).
#[derive(Debug, Default)]
pub struct SavedDetailReads {
    key: Option<ReadKey>,
    request: Option<SubagentDetailRequest>,
    pub loading: bool,
    pub error: Option<String>,
    pub version: u64,
    loaded_owner: Option<(String, String)>,
    pub loaded: Vec<ValidatedSubagentSnapshot>,
    pub effects: Option<SubagentEffectDetail>,
}

impl SavedDetailReads {
    /// The read in flight or last started for the selected saved run (`capturedRequest`).
    pub fn current_request(&self) -> Option<&SubagentDetailRequest> {
        self.request.as_ref()
    }
}

/// A read's answer, back on the UI thread.
#[derive(Debug)]
pub struct SavedDetailAnswer {
    /// The request this answers (`capturedRequest`).
    pub request: SubagentDetailRequest,
    /// The snapshot the request started from (`requestBaselineSnapshot`).
    pub baseline: Option<ValidatedSubagentSnapshot>,
    /// What `subagentsApi.get` resolved (`None`: no saved detail) or rejected with.
    pub result: Result<Option<SubagentHistoryDetailWithTranscriptV1>, String>,
}

fn owner_of(s: &App) -> Option<(String, String)> {
    s.subagents_ui.owner.clone()
}

fn snapshot_owner(owner: &(String, String)) -> SubagentSnapshotOwner {
    SubagentSnapshotOwner { chat_id: owner.0.clone(), workspace_id: Some(owner.1.clone()) }
}

/// The panel's views: references over `[...loadedSnapshots, ...liveSnapshots]`
/// (`buildSubagentRunViews(chatId, references, [...], workspaceId)`).
pub fn panel_subagent_views(s: &App) -> Vec<SubagentRunView> {
    let Some(chat_id) = s.open_chat_id() else { return Vec::new() };
    let loaded = match &s.subagents_ui.detail_reads.loaded_owner {
        Some((chat, _)) if chat == chat_id => s.subagents_ui.detail_reads.loaded.as_slice(),
        _ => &[],
    };
    if loaded.is_empty() {
        return s.open_chat_subagent_views();
    }
    let references = aiden_transcript_core::subagent_stop_pending::visible_subagent_references(
        &s.transcript.messages,
        s.subagents_enabled(),
    );
    build_subagent_run_views_from_references(
        chat_id,
        &references,
        loaded
            .iter()
            .map(SubagentSnapshotArg::Validated)
            .chain(s.subagents_ui.validated_for_chat(chat_id).iter().map(SubagentSnapshotArg::Validated)),
        None,
    )
}

/// The effects to show beside `view` (`subagentEffectDetail.revision === snapshot.revision`).
pub fn effects_for<'a>(s: &'a App, view: &SubagentRunView) -> &'a [SubagentEffectActivityV1] {
    let reads = &s.subagents_ui.detail_reads;
    let Some(detail) = reads.effects.as_ref() else { return &[] };
    let revision = view.snapshot.as_ref().map(|snap| snapshot_fields(snap).revision);
    if Some(&detail.owner) == s.subagents_ui.owner.as_ref()
        && detail.run_id == view.run_id
        && detail.generation_id == view.generation_id
        && Some(detail.revision) == revision
    {
        &detail.effects
    } else {
        &[]
    }
}

/// The detail effect: runs once per change of the selected saved run (or Retry).
pub fn tick(s: &mut App) -> bool {
    if !s.subagents_enabled() {
        return false;
    }
    let owner = owner_of(s);
    let mut changed = false;
    if s.subagents_ui.detail_reads.loaded_owner != owner {
        let reads = &mut s.subagents_ui.detail_reads;
        reads.loaded_owner = owner.clone();
        reads.loaded.clear();
        reads.effects = None;
        changed = true;
    }
    let views = panel_subagent_views(s);
    let selected_id = resolve_subagent_selection(s.subagents_ui.selected_run_id.as_deref(), &views);
    let selected = selected_id.as_deref().and_then(|id| views.iter().find(|v| v.run_id == id));
    let key = ReadKey {
        owner: owner.clone(),
        run_id: selected.map(|v| v.run_id.clone()),
        generation_id: selected.map(|v| v.generation_id.clone()).filter(|g| !g.is_empty()),
        reference_message_id: selected.and_then(|v| v.reference_message_id.clone()),
        version: s.subagents_ui.detail_reads.version,
    };
    if s.subagents_ui.detail_reads.key.as_ref() == Some(&key) {
        return changed;
    }
    s.subagents_ui.detail_reads.key = Some(key.clone());
    s.subagents_ui.detail_reads.request = None;
    let (Some(owner), Some(run_id), Some(generation_id), Some(_reference)) =
        (key.owner, key.run_id, key.generation_id, key.reference_message_id)
    else {
        let reads = &mut s.subagents_ui.detail_reads;
        reads.loading = false;
        reads.error = None;
        return true;
    };
    let request = capture_subagent_detail_request(&owner.0, &run_id, &generation_id, None, Some(&owner.1));
    let baseline = merge_subagent_snapshots(
        std::iter::empty(),
        s.subagents_ui
            .detail_reads
            .loaded
            .iter()
            .chain(s.subagents_ui.validated_for_chat(&owner.0))
            .map(SubagentSnapshotArg::Validated),
        &snapshot_owner(&owner),
    )
    .into_iter()
    .find(|snap| {
        let f = snapshot_fields(snap.snapshot());
        f.run_id == run_id && f.generation_id == generation_id
    });
    let reads = &mut s.subagents_ui.detail_reads;
    reads.request = Some(request.clone());
    reads.loading = true;
    reads.error = None;
    start_read(s, request, baseline);
    true
}

/// `retrySubagentDetail`: `setSubagentDetailRequestVersion(version + 1)`.
pub fn retry(s: &mut App) {
    s.subagents_ui.detail_reads.version += 1;
    tick(s);
}

/// The read's `.then` / `.catch` / `.finally`.
pub fn answer(s: &mut App, answer: SavedDetailAnswer) {
    let SavedDetailAnswer { request, baseline, result } = answer;
    let owner = owner_of(s);
    let owns = owner
        .as_ref()
        .is_some_and(|(chat, ws)| *chat == request.chat_id && request.workspace_id.as_deref() == Some(ws.as_str()));
    let current = s.subagents_ui.detail_reads.request.as_ref().is_some_and(|c| c.same(&request));
    if current && owns {
        // `.finally`: the request still owns the panel.
        s.subagents_ui.detail_reads.loading = false;
    }
    let detail = match result {
        Ok(detail) => detail,
        Err(error) => {
            if current && owns {
                s.subagents_ui.detail_reads.error = Some(error);
            }
            return;
        }
    };
    let views = panel_subagent_views(s);
    let selected = resolve_subagent_selection(s.subagents_ui.selected_run_id.as_deref(), &views);
    let current_chat = owner.as_ref().map(|(chat, _)| chat.clone()).unwrap_or_default();
    let safe = resolve_subagent_detail_result(
        &request,
        s.subagents_ui.detail_reads.request.as_ref(),
        &current_chat,
        selected.as_deref(),
        detail.as_ref().map(|d| SubagentSnapshotArg::Unchecked(&d.snapshot)),
        baseline.as_ref().map(SubagentSnapshotArg::Validated),
    );
    if !(current && owns && selected.as_deref() == Some(request.run_id.as_str())) {
        return;
    }
    let Some(owner) = owner else { return };
    let Some(safe) = safe else {
        s.subagents_ui.detail_reads.error = Some(SUBAGENT_DETAIL_REFRESH_ERROR.to_owned());
        return;
    };
    let merged = merge_subagent_history_snapshot(
        &s.subagents_ui.detail_reads.loaded,
        &[],
        s.subagents_ui.validated_for_chat(&owner.0),
        SubagentSnapshotArg::Validated(&safe),
        &snapshot_owner(&owner),
    );
    if !merged.accepted {
        s.subagents_ui.detail_reads.error = Some(SUBAGENT_DETAIL_REFRESH_ERROR.to_owned());
        return;
    }
    s.subagents_ui.detail_reads.loaded = merged.loaded_snapshots;
    let fields = snapshot_fields(safe.snapshot());
    let (run_id, generation_id, revision) =
        (fields.run_id.to_owned(), fields.generation_id.to_owned(), fields.revision);
    let terminal = panel_subagent_views(s).iter().find(|v| v.run_id == run_id).is_some_and(|v| v.terminal);
    if let Some(transcript) = detail.as_ref().and_then(|d| d.transcript.as_ref())
        && let Some(saved) = crate::subagents_core::ui_transcript(transcript)
    {
        let is_final = aiden_transcript_core::subagent_helper_chat::subagent_transcript_is_final(&saved);
        s.subagents_ui.helper_store.remember_saved(&owner.0, saved);
        // A finished helper's copy saved before it ended does not count as read.
        if !terminal || is_final {
            crate::subagent_transcript_reads::note_loaded(s, &owner.0, &run_id, revision);
        }
    }
    s.subagents_ui.detail_reads.effects = Some(SubagentEffectDetail {
        owner,
        run_id,
        generation_id,
        revision,
        effects: detail.map(|d| d.effects).unwrap_or_default(),
    });
}

/// The app's one renderer document: it lives as long as the window.
struct WindowDocument;

impl RendererDocumentOwner for WindowDocument {
    fn document_id(&self) -> &str {
        "main-window"
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

/// `subagents:get`'s stores.
struct DesktopHistoryDeps {
    chats: Arc<aiden_chats::ChatStore>,
    run_store: Option<Arc<SubagentRunStoreDispatcher>>,
    transcripts: Arc<SubagentTranscriptStore>,
}

impl SubagentHistoryReadDeps for DesktopHistoryDeps {
    fn get_chat<'a>(&'a self, chat_id: &'a str) -> BoxHistoryFut<'a, Option<HistoryChatRecord>> {
        Box::pin(async move {
            let Some(chat) = self.chats.get(chat_id).map_err(|e| e.to_string())? else { return Ok(None) };
            let text = |v: Option<&aiden_json::Value>| v.and_then(aiden_json::Value::as_str).map(str::to_owned);
            let messages = chat
                .get("messages")
                .and_then(aiden_json::Value::as_array)
                .map(|messages| {
                    messages
                        .iter()
                        .map(|m| HistoryChatMessage {
                            role: text(m.get("role")).unwrap_or_default(),
                            subagents: m.get("subagents").and_then(|r| {
                                Some(HistoryChatMessageSubagents {
                                    generation_id: text(r.get("generationId"))?,
                                    run_ids: r
                                        .get("runIds")?
                                        .as_array()?
                                        .iter()
                                        .filter_map(|id| id.as_str().map(str::to_owned))
                                        .collect(),
                                })
                            }),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(Some(HistoryChatRecord {
                id: text(chat.get("id")).unwrap_or_else(|| chat_id.to_owned()),
                workspace_id: text(chat.get("workspaceId")),
                messages,
            }))
        })
    }

    fn get_snapshot<'a>(&'a self, run_id: &'a str) -> BoxHistoryFut<'a, Option<SubagentRunSnapshot>> {
        Box::pin(async move {
            let Some(store) = self.run_store.as_ref() else { return Ok(None) };
            store.get(run_id).await.map_err(|e| e.0)
        })
    }

    fn get_snapshot_with_effects<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> Option<BoxHistoryFut<'a, Option<SnapshotWithEffects>>> {
        let store = self.run_store.as_ref()?;
        Some(Box::pin(async move { store.get_with_effect_activity(run_id, chat_id).await.map_err(|e| e.0) }))
    }

    fn get_transcript<'a>(
        &'a self,
        run_id: &'a str,
        chat_id: &'a str,
    ) -> BoxHistoryFut<'a, Option<aiden_subagents::wire::SubagentTranscriptV1>> {
        Box::pin(async move { self.transcripts.read(chat_id, run_id).await })
    }
}

fn start_read(s: &App, request: SubagentDetailRequest, baseline: Option<ValidatedSubagentSnapshot>) {
    let deps = DesktopHistoryDeps {
        chats: Arc::clone(&s.services.chats),
        run_store: s.services.subagents_core.run_store.clone(),
        transcripts: Arc::clone(&s.services.subagents_core.transcript_store),
    };
    let ui = s.services.ui.clone();
    let read = async move {
        let result =
            read_subagent_history_detail_for_owner(&WindowDocument, &request.chat_id, &request.run_id, &deps).await;
        let answer = SavedDetailAnswer { request, baseline, result };
        ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::DetailRead(Box::new(answer)))));
    };
    if let Some(background) = s.services.background.as_ref() {
        background.runtime.spawn(read);
    } else {
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                rt.block_on(read);
            }
        });
    }
}
