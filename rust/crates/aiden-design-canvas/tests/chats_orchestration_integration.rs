//! End-to-end integration tests wiring real `aiden-design-canvas` production types into
//! `aiden-chats` (`ChatApplicationService`) and `aiden-chat-orchestration` (`on_demand_tools`),
//! closing Wave I1/I2 Gate items **C1** (13 `aiden-chats` design-canvas cases) and **B7**
//! (`aiden-chat-orchestration` `on_demand_tools` over real design tools).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_chat_orchestration::prompt::on_demand::{
    AdmittedTool, CANVAS_CATALOG_LINES, DESIGN_CANVAS_EVERYDAY_TOOL_NAMES, DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES,
    LOAD_TOOLS_TOOL_NAME, ON_DEMAND_TOOL_NAMES, create_on_demand_tools, declare_on_demand_summary,
    default_on_demand_tool_names, on_demand_declared_names,
};
use aiden_chats::application::{
    AppResult, AttachOptions, AttachTarget, ChatApplicationDeps, ChatApplicationService, ChatApplicationStore,
    ChatCheck, ChatCreateFailure, ChatCreateInput, ChatDeletionJournal, ChatGenerationControl, ChatMutationOptions,
    DesignCanvasCarry, DesignChatCleanup, DesignPagesOnEntry, DesignRefusedWorkspaces, DesignRefusedWorkspacesPort,
    Release, SetDesignModeOptions, StagedArtifactStore, WorkspaceMutationAdmission, WorkspaceMutationAdmit,
    WorkspaceOperationRegistry, recover_deleted_chat_canvas,
};
use aiden_design_canvas::app_server_b::app_tool::DESIGN_APP_TOOL_NAME;
use aiden_design_canvas::canvas_store::carry::{DesignCanvasCarryDeps, create_design_canvas_carry};
use aiden_design_canvas::canvas_store::cleanup::{
    CleanupStoreBackend, DesignChatCleanupDeps, DesignDeletedChatCanvasRecovery, create_design_chat_cleanup,
};
use aiden_design_canvas::canvas_store::entry::{DesignEntryDeps, EntryTitleFollower, create_design_entry};
use aiden_design_canvas::canvas_store::grants::DesignGrantRegistry;
use aiden_design_canvas::canvas_store::lazy_main::FlushViewsOptions;
use aiden_design_canvas::canvas_store::liveness::{ChatIndexLister, LiveChatMeta, create_design_live_chats};
use aiden_design_canvas::canvas_store::store::{
    BoxFuture, ChatCanvasesStoreBackend, DesignCanvasStore, DesignCanvasStoreOptions, DesignChatCanvases,
    DesignChatCanvasesOptions, SaveOptions, UpdateOptions,
};
use aiden_design_canvas::canvas_store::views::{DesignCanvasViews, DesignCanvasViewsOptions};
use aiden_design_canvas::canvas_store::written_pages::{PendingEntries, RecentWrittenPages};
use aiden_design_canvas::canvas_tools::design_mode_tool::{
    ChatGenerationOwner, ConsentAbortSignal, ConsentResult, DESIGN_MODE_TOOL_NAME, DesignModeConsent, UnsubscribeFn,
    design_mode_tool_definition,
};
use aiden_design_canvas::canvas_tools::handlers::{
    DesignCanvasChat, DesignCanvasEvent, DesignCanvasHandlerDeps, DesignCanvasIpcRegistry, FileWatcherDeps,
    register_design_canvas_handlers,
};
use aiden_design_canvas::canvas_tools::tools::{CanvasTool, DesignCanvasToolDeps, create_design_canvas_tools};
use aiden_design_canvas::design_md::reader::{DesignMdReader, DesignMdReaderDeps};
use aiden_design_canvas::design_md::tool::{DesignSystemToolDeps, create_design_system_tool};
use aiden_design_core::schema::{
    DesignAnchorState, DesignCanvas, DesignComment, DesignCommentState, DesignFrame, DesignFrameKind, DesignPage,
    DesignViewport, empty_design_canvas,
};
use aiden_design_core::view::{DESIGN_FRESH_VIEWPORT, DesignChatView};
use aiden_json::{Object, Value as JValue, json as jjson};
use aiden_tools::seam::{ReplayPolicy, ToolResult, ToolSpec};
use serde_json::{Value as SValue, json as sjson};
use tempfile::TempDir;

// ── Shared helpers for Gate C1 (`ChatApplicationService` + real `aiden-design-canvas`) ──

fn obj(value: JValue) -> Object {
    value.as_object().cloned().unwrap()
}

fn chat_in(id: &str, workspace_id: &str) -> Object {
    obj(jjson!({
        "id": id,
        "title": "Chat",
        "workspaceId": workspace_id,
        "createdAt": 1,
        "updatedAt": 1,
        "messages": []
    }))
}

fn no_options() -> ChatMutationOptions<'static> {
    ChatMutationOptions::default()
}

fn assert_err_contains<T: std::fmt::Debug>(res: AppResult<T>, needle: &str) {
    let err = res.expect_err("expected error");
    assert!(err.contains(needle), "expected error containing {needle:?}, got {err:?}");
}

fn make_comment(id: &str, page_id: &str, chat_id: &str) -> DesignComment {
    DesignComment {
        id: id.to_owned(),
        page_id: page_id.to_owned(),
        frame_id: None,
        x: 10.0,
        y: 20.0,
        anchor: None,
        marks: None,
        note: format!("comment from {chat_id}"),
        state: DesignCommentState::Open,
        anchor_state: DesignAnchorState::Anchored,
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        queued: None,
        sent_at: None,
        resolved_at: None,
        reply: None,
        chat_id: Some(chat_id.to_owned()),
    }
}

fn shared_canvas_with_comments() -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.comments =
        vec![make_comment("from-chat-1", "page-1", "chat-1"), make_comment("from-chat-2", "page-1", "chat-2")];
    doc
}

async fn seed_chat_on_canvas(store: &DesignCanvasStore) {
    store
        .update(
            "workspace-1",
            |mut doc| {
                doc.pages = vec![
                    DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
                    DesignPage {
                        id: "page-2".to_owned(),
                        name: "Chat".to_owned(),
                        named_for: Some("chat-1".to_owned()),
                    },
                ];
                doc.chat_pages.clear();
                doc.chat_pages.insert("chat-1".to_owned(), "page-2".to_owned());
                doc.chat_pages.insert("chat-2".to_owned(), "page-1".to_owned());

                let mut art1 = DesignFrame::new("art-1", DesignFrameKind::Artifact, "Artifact 1", "page-2");
                art1.chat_id = Some("chat-1".to_owned());
                art1.media_id = Some("media-1".to_owned());

                let mut art2 = DesignFrame::new("art-2", DesignFrameKind::Artifact, "Artifact 2", "page-1");
                art2.chat_id = Some("chat-2".to_owned());
                art2.media_id = Some("media-2".to_owned());

                let mut note1 = DesignFrame::new("note-1", DesignFrameKind::Note, "Note 1", "page-2");
                note1.chat_id = Some("chat-1".to_owned());
                note1.text = Some("keep this note".to_owned());

                doc.frames = vec![art1, art2, note1];
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();
}

fn assert_chat_one_forgotten(after: &DesignCanvas) {
    assert_eq!(after.chat_pages.len(), 1);
    assert_eq!(after.chat_pages.get("chat-2").map(String::as_str), Some("page-1"));
    assert_eq!(
        after.pages,
        vec![
            DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            DesignPage { id: "page-2".to_owned(), name: "Chat".to_owned(), named_for: None },
        ],
        "the page stays, no longer following the chat"
    );
    let frame_ids: Vec<&str> = after.frames.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(frame_ids, ["art-2", "note-1"]);
}

fn sample_view(page_id: &str) -> DesignChatView {
    DesignChatView { page_id: page_id.to_owned(), viewport: DESIGN_FRESH_VIEWPORT, size: None }
}

// ── Minimal ChatApplicationService host wiring (only chat/workspace store; ALL design canvas types are REAL!) ──

type ListFn = Box<dyn Fn(Option<&str>) -> AppResult<Vec<Object>> + Send + Sync>;
type GetFn = Box<dyn Fn(&str) -> AppResult<Option<Object>> + Send + Sync>;
type SetDesignModeFn = Box<dyn Fn(&str, bool, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type RemoveFn = Box<dyn Fn(&str, &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> + Send + Sync>;
type AttachFn = Box<dyn Fn(&str, &str, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;

#[derive(Default)]
struct IntegrationChatStore {
    list: Option<ListFn>,
    get: Option<GetFn>,
    set_design_mode: Option<SetDesignModeFn>,
    remove: Option<RemoveFn>,
    attach: Option<AttachFn>,
}

impl ChatApplicationStore for IntegrationChatStore {
    fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        match &self.list {
            Some(f) => f(workspace_id),
            None => Ok(vec![chat_in("chat-1", "workspace-1")]),
        }
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        match &self.get {
            Some(f) => f(id),
            None => Ok(Some(chat_in(id, "workspace-1"))),
        }
    }
    fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        (input.assert_current)()
            .map(|()| chat_in("created", &input.create.workspace_id))
            .map_err(ChatCreateFailure::Failed)
    }
    fn rename(&self, id: &str, _title: &str, _assert_current: ChatCheck<'_>) -> AppResult<Object> {
        Ok(chat_in(id, "workspace-1"))
    }
    fn set_chat_model_selection(
        &self,
        id: &str,
        _provider_id: &str,
        _model: &str,
        _assert_current: ChatCheck<'_>,
        _thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        Ok(chat_in(id, "workspace-1"))
    }
    fn set_design_mode(&self, id: &str, enabled: bool, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        match &self.set_design_mode {
            Some(f) => f(id, enabled, assert_current),
            None => {
                let mut current = chat_in(id, "workspace-1");
                assert_current(&current)?;
                if enabled {
                    current.insert("designMode", true.into());
                }
                Ok(current)
            }
        }
    }
    fn move_empty_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        _assert_current: ChatCheck<'_>,
    ) -> AppResult<Object> {
        Ok(chat_in(id, workspace_id))
    }
    fn remove(&self, id: &str, assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        match &self.remove {
            Some(f) => f(id, assert_current),
            None => Ok(()),
        }
    }
    fn promote_ephemeral_chat(&self, _id: &str, _assert_current: ChatCheck<'_>) -> Option<AppResult<Object>> {
        None
    }
    fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> Option<AppResult<Object>> {
        self.attach.as_ref().map(|f| f(id, workspace_id, assert_current))
    }
}

struct IdleGeneration;

impl ChatGenerationControl for IdleGeneration {
    fn is_chat_owned_by_inactive_renderer(&self, _chat_id: &str) -> bool {
        false
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn wait_for_chat_idle(&self, _chat_id: &str) -> bool {
        true
    }
    fn requires_append_reconciliation(&self, _document_id: &str) -> bool {
        false
    }
    fn mark_append_reconciliation_required(&self, _document_id: &str) {}
    fn clear_append_reconciliation_required(&self, _document_id: &str) {}
    fn begin_chat_workspace_change(&self, _chat_id: &str) -> Option<Release> {
        Some(Box::new(|| {}))
    }
    fn begin_chat_deletion(&self, _chat_id: &str) -> Release {
        Box::new(|| {})
    }
    fn cancel_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
}

struct NoopStagedArtifacts;

impl StagedArtifactStore for NoopStagedArtifacts {
    fn availability(&self) -> Result<(), String> {
        Ok(())
    }
    fn has_pending(&self, _chat_id: &str) -> AppResult<bool> {
        Ok(false)
    }
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
}

struct OpenAdmission;

impl WorkspaceMutationAdmission for OpenAdmission {
    fn aborted(&self) -> bool {
        false
    }
    fn release(&self) {}
}

struct AlwaysAdmitGate;

impl WorkspaceMutationAdmit for AlwaysAdmitGate {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Ok(Box::new(OpenAdmission))
    }
}

struct NoopDeletionJournal;

impl ChatDeletionJournal for NoopDeletionJournal {
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }
    fn complete_chat_deletion(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
}

type WorkspaceLookupFn = Box<dyn Fn(&str) -> Option<Object> + Send + Sync>;
type StrNotifyFn = Box<dyn Fn(&str) + Send + Sync>;
type AfterChatRemovedFn = Box<dyn Fn(&str) -> AppResult<()> + Send + Sync>;
type ResetCallback = Box<dyn Fn() + Send + Sync>;

struct IntegrationDeps {
    store: Box<dyn ChatApplicationStore>,
    workspaces: WorkspaceLookupFn,
    generation: IdleGeneration,
    artifacts: NoopStagedArtifacts,
    gate: AlwaysAdmitGate,
    ops: Arc<WorkspaceOperationRegistry>,
    journal: NoopDeletionJournal,
    design_canvas_cleanup: Option<Box<dyn DesignChatCleanup>>,
    design_canvas_carry: Option<Box<dyn DesignCanvasCarry>>,
    design_pages_on_entry: Option<Box<dyn DesignPagesOnEntry>>,
    design_refused_workspaces: Option<DesignRefusedWorkspaces>,
    revoke_design_grant: Option<StrNotifyFn>,
    forget_design_mode_decline: Option<StrNotifyFn>,
    after_chat_removed: Option<AfterChatRemovedFn>,
}

impl IntegrationDeps {
    fn new() -> Self {
        Self {
            store: Box::new(IntegrationChatStore::default()),
            workspaces: Box::new(|id| {
                (id == "workspace-1").then(|| {
                    obj(jjson!({
                        "id": "workspace-1",
                        "name": "Workspace",
                        "folderPath": "/work/site",
                        "permission": "ask",
                        "createdAt": 1,
                        "updatedAt": 1
                    }))
                })
            }),
            generation: IdleGeneration,
            artifacts: NoopStagedArtifacts,
            gate: AlwaysAdmitGate,
            ops: Arc::new(WorkspaceOperationRegistry::new()),
            journal: NoopDeletionJournal,
            design_canvas_cleanup: None,
            design_canvas_carry: None,
            design_pages_on_entry: None,
            design_refused_workspaces: None,
            revoke_design_grant: None,
            forget_design_mode_decline: None,
            after_chat_removed: None,
        }
    }

    fn service(self) -> ChatApplicationService<IntegrationDeps> {
        ChatApplicationService::new(Arc::new(self))
    }
}

impl ChatApplicationDeps for IntegrationDeps {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        self.store.as_ref()
    }
    fn get_workspace(&self, id: &str) -> AppResult<Option<Object>> {
        Ok((self.workspaces)(id))
    }
    fn generation(&self) -> &dyn ChatGenerationControl {
        &self.generation
    }
    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.artifacts
    }
    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.artifacts
    }
    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit {
        &self.gate
    }
    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.ops
    }
    fn subagent_runs(&self) -> &dyn ChatDeletionJournal {
        &self.journal
    }
    fn delete_pi_runtime_effects(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn delete_pi_compaction_session(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn log_error(&self, _area: &str, _message: &str, _error: &str) {}
    fn is_protected_scratch_destination(&self, _relative_posix: &str, _full: &Path) -> bool {
        false
    }
    fn workspace_folder_missing(&self, _workspace: &Object) -> AppResult<Option<String>> {
        Ok(None)
    }
    fn assert_managed_worktree_admission(&self, _workspace: &Object) -> AppResult<()> {
        Ok(())
    }
    fn after_chat_removed(&self, workspace_id: &str) -> AppResult<()> {
        match &self.after_chat_removed {
            Some(f) => f(workspace_id),
            None => Ok(()),
        }
    }
    fn design_canvas_cleanup(&self) -> Option<&dyn DesignChatCleanup> {
        self.design_canvas_cleanup.as_deref()
    }
    fn design_canvas_carry(&self) -> Option<&dyn DesignCanvasCarry> {
        self.design_canvas_carry.as_deref()
    }
    fn design_pages_on_entry(&self) -> Option<&dyn DesignPagesOnEntry> {
        self.design_pages_on_entry.as_deref()
    }
    fn design_refused_workspaces(&self) -> Option<&dyn DesignRefusedWorkspacesPort> {
        self.design_refused_workspaces.as_ref().map(|r| r as &dyn DesignRefusedWorkspacesPort)
    }
    fn revoke_design_grant(&self, chat_id: &str) {
        if let Some(f) = &self.revoke_design_grant {
            f(chat_id);
        }
    }
    fn forget_design_mode_decline(&self, chat_id: &str) {
        if let Some(f) = &self.forget_design_mode_decline {
            f(chat_id);
        }
    }
}

struct LocalConsentWindow {
    id: u64,
    doc_id: String,
    cards: Mutex<Vec<SValue>>,
}

impl LocalConsentWindow {
    fn new(id: u64) -> Arc<Self> {
        Arc::new(Self { id, doc_id: format!("doc-{id}"), cards: Mutex::new(Vec::new()) })
    }

    fn last_request_id(&self) -> Option<String> {
        self.cards.lock().unwrap().last().and_then(|v| v.get("requestId")).and_then(SValue::as_str).map(str::to_owned)
    }

    fn card_count(&self) -> usize {
        self.cards.lock().unwrap().len()
    }
}

impl ChatGenerationOwner for LocalConsentWindow {
    fn id(&self) -> u64 {
        self.id
    }
    fn document_id(&self) -> &str {
        &self.doc_id
    }
    fn is_destroyed(&self) -> bool {
        false
    }
    fn send(&self, channel: &str, payload: JValue) -> Result<(), String> {
        if channel == "designCanvas:consent" {
            let v: SValue = serde_json::to_value(payload).unwrap();
            self.cards.lock().unwrap().push(v);
        }
        Ok(())
    }
    fn on_invalidated(&self, _listener: Box<dyn FnOnce() + Send>) -> UnsubscribeFn {
        Box::new(|| {})
    }
}

struct NoopFileWatcher;

impl FileWatcherDeps for NoopFileWatcher {
    fn set(&self, _chat_id: &str, _root: &Path, _paths: Vec<String>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn clear(&self, _chat_id: &str) {}
    fn own_write(&self, _chat_id: &str, _rel_path: &str, _next: &str) -> Box<dyn FnOnce(bool) + Send> {
        Box::new(|_| {})
    }
}

struct SenderResetRegistry {
    callbacks: Mutex<HashMap<String, Vec<ResetCallback>>>,
}

impl SenderResetRegistry {
    fn new() -> Arc<Self> {
        Arc::new(Self { callbacks: Mutex::new(HashMap::new()) })
    }

    fn register(&self, event: &DesignCanvasEvent, cb: Box<dyn Fn() + Send + Sync>) {
        let key = event.sender_id.clone().unwrap_or_else(|| "__default__".to_owned());
        self.callbacks.lock().unwrap().entry(key).or_default().push(cb);
    }

    fn fire(&self, sender_id: &str) {
        let cbs = self.callbacks.lock().unwrap().remove(sender_id).unwrap_or_default();
        for cb in cbs {
            cb();
        }
    }
}

fn build_real_design_handlers(
    chat_canvases: Arc<DesignChatCanvases>,
    views: DesignCanvasViews,
    refused: DesignRefusedWorkspaces,
    resets: Arc<SenderResetRegistry>,
    get_chat: Arc<dyn Fn(String) -> BoxFuture<'static, Option<DesignCanvasChat>> + Send + Sync>,
    workspace_root_path: PathBuf,
) -> DesignCanvasIpcRegistry {
    let ipc = DesignCanvasIpcRegistry::new();
    let resets_cb = Arc::clone(&resets);
    let ws_root = workspace_root_path;
    register_design_canvas_handlers(
        &ipc,
        DesignCanvasHandlerDeps {
            enabled: Arc::new(|| true),
            store: chat_canvases,
            broadcast: Arc::new(|_| {}),
            get_chat,
            grants: Arc::new(DesignGrantRegistry::new()),
            views,
            when_sender_resets: Some(Arc::new(move |event, _key, cb| {
                resets_cb.register(event, cb);
            })),
            refused_workspaces: Some(refused),
            styles_watch: None,
            sender_window_shown: None,
            send_focus: None,
            workspace_root: Arc::new(move |_| {
                let p = ws_root.clone();
                Box::pin(async move { Some(p) })
            }),
            window_for: Arc::new(|_| None),
            write_clipboard_image: None,
            watcher: Arc::new(NoopFileWatcher),
            pick_file: Arc::new(|_, _| Box::pin(async { None })),
            save_file: Arc::new(|_, _| Box::pin(async { None })),
            render_frame: Arc::new(|_| Box::pin(async { Err("unused".to_owned()) })),
            artifact_preview: Arc::new(|_, _, _| Box::pin(async { None })),
            export_artifact_source: Arc::new(|_, _, _| Box::pin(async { Ok(false) })),
            artifact_html: Arc::new(|_, _| Box::pin(async { None })),
            artifact_title: Arc::new(|_, _| Box::pin(async { None })),
            new_id: None,
            design_md: None,
            app_frames: None,
            workspace_access: None,
            track_background_work: None,
            page_fs: None,
        },
    );
    ipc
}

// ── Gate C1: 13 real-type cases + design-mode entry/view integration ──

/// C1-1 (real types): deleting a chat keeps its workspace's canvas, dropping only the chat's
/// comments and view; a cleanup that fails keeps the chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_01_deleting_chat_keeps_workspace_canvas_dropping_only_chat_comments_and_view_and_failure_keeps_chat() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")).with_runtime(handle.clone()));
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new({
            let p = dir.path().join("views");
            move || p.clone()
        })),
        ..Default::default()
    });

    let res = store.save("workspace-1", &shared_canvas_with_comments(), 0, SaveOptions::default()).await.unwrap();
    assert!(matches!(res, aiden_design_canvas::canvas_store::store::DesignCanvasSaveResult::Ok { .. }));
    views.report("chat-1", "workspace-1", sample_view("page-1"), 0, true, None).await.unwrap();
    views.report("chat-2", "workspace-1", sample_view("page-1"), 0, true, None).await.unwrap();

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn aiden_design_canvas::canvas_store::cleanup::CleanupStoreBackend>,
        views: Arc::new(views.clone()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle.clone());

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.service().remove("chat-1", &no_options()).unwrap();

    let after = store.get("workspace-1").await.unwrap();
    let comment_ids: Vec<&str> = after.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, ["from-chat-2"], "the other chat's comment stays");
    assert!(views.kept("chat-1", "workspace-1").await.unwrap().is_none(), "deleted chat's view is dropped");
    assert!(views.kept("chat-2", "workspace-1").await.unwrap().is_some(), "other chat's view stays");

    // A cleanup failure (write error from real DesignCanvasStore) keeps the chat.
    let failing_store = Arc::new(
        DesignCanvasStore::new(DesignCanvasStoreOptions {
            root: Arc::new({
                let p = dir.path().join("canvases");
                move || p.clone()
            }),
            write_json: Some(Arc::new(|_, _| Box::pin(async { Err("disk failed".to_owned()) }))),
            write_marker_json: None,
            max_document_bytes: None,
        })
        .with_runtime(handle.clone()),
    );
    let removed = Arc::new(AtomicBool::new(false));
    let removed_flag = Arc::clone(&removed);
    let failing_cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: failing_store,
        views: Arc::new(views.clone()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);
    let mut failing_deps = IntegrationDeps::new();
    failing_deps.design_canvas_cleanup = Some(Box::new(failing_cleanup));
    failing_deps.store = Box::new(IntegrationChatStore {
        remove: Some(Box::new(move |_, _| {
            removed_flag.store(true, Ordering::SeqCst);
            Ok(())
        })),
        ..Default::default()
    });
    assert_err_contains(failing_deps.service().remove("chat-2", &no_options()), "design canvas");
    assert!(!removed.load(Ordering::SeqCst), "failed cleanup must keep the chat");
}

/// C1-2 (real `DesignGrantRegistry`): a chat's design grant ends when design mode turns off,
/// the chat moves, or the chat is deleted.
#[test]
fn c1_02_chat_design_grant_ends_on_design_mode_off_move_or_delete() {
    let grants = Arc::new(DesignGrantRegistry::new());
    let grants_hook = Arc::clone(&grants);
    let mut deps = IntegrationDeps::new();
    deps.revoke_design_grant = Some(Box::new(move |chat_id| grants_hook.revoke_chat(chat_id)));
    let service = deps.service();

    let kept = grants.issue("chat-1", "/work/chat-1");
    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    assert!(grants.resolve(&kept).is_some(), "turning design mode on keeps the grant");
    service.set_design_mode("chat-1", false, &SetDesignModeOptions::default()).unwrap();
    assert_eq!(grants.resolve(&kept), None);

    let moving = grants.issue("chat-2", "/work/chat-2");
    let bystander = grants.issue("chat-3", "/work/chat-3");
    service.move_empty_to_workspace("chat-2", "workspace-1", &no_options()).unwrap();
    assert_eq!(grants.resolve(&moving), None);
    assert!(grants.resolve(&bystander).is_some());

    service.remove("chat-3", &no_options()).unwrap();
    assert_eq!(grants.resolve(&bystander), None);
}

/// C1-3 (real `DesignModeConsent`): after a "Not now", Aiden may ask about design mode again
/// only once the person has opened it themselves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_03_after_not_now_consent_may_ask_again_only_after_person_opens_design_mode() {
    let consent = Arc::new(DesignModeConsent::new(5_000));
    let consent_hook = Arc::clone(&consent);
    let mut deps = IntegrationDeps::new();
    deps.forget_design_mode_decline = Some(Box::new(move |chat_id| consent_hook.forget_decline(chat_id)));
    let service = deps.service();

    let window = LocalConsentWindow::new(1);
    let req1 = consent.request("chat-1", "Compare options side by side.", Some(window.clone()), None);
    let req_id1 = window.last_request_id().expect("consent card sent to owner window");
    let answered = consent.answer(&req_id1, "decline", window.as_ref(), |_| async { Ok(()) }).await.unwrap();
    assert!(answered);
    assert_eq!(req1.await, ConsentResult::Declined);

    // Turning design mode off does NOT clear the decline.
    service.set_design_mode("chat-1", false, &SetDesignModeOptions::default()).unwrap();
    let blocked = consent.request("chat-1", "Try again.", Some(window.clone()), None).await;
    assert_eq!(blocked, ConsentResult::Declined, "turning it off is not opening it");
    assert_eq!(window.card_count(), 1);

    // Turning design mode on clears the decline so Aiden may ask again later.
    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    let abort = ConsentAbortSignal::new();
    let req2 = consent.request("chat-1", "Open again.", Some(window.clone()), Some(&abort));
    assert_eq!(window.card_count(), 2, "a new card once the person opened design mode");
    abort.abort();
    assert_eq!(req2.await, ConsentResult::Unavailable);
}

/// C1-4 (real `DesignCanvasStore` + `DesignChatCleanupService` + `DesignGrantRegistry`):
/// a canvas save or grant that lands while the chat is being deleted does not bring back its
/// comments or outlive it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_04_canvas_save_or_grant_landing_during_chat_delete_does_not_bring_back_comments_or_outlive_it() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    let views = DesignCanvasViews::default();
    let grants = Arc::new(DesignGrantRegistry::new());
    let late_grant: Arc<Mutex<String>> = Arc::default();

    let store_in_remove = Arc::clone(&store);
    let grants_in_remove = Arc::clone(&grants);
    let late_grant_sink = Arc::clone(&late_grant);
    let grants_revoke = Arc::clone(&grants);
    let handle_in_remove = handle.clone();

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(views),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.revoke_design_grant = Some(Box::new(move |chat_id| grants_revoke.revoke_chat(chat_id)));
    deps.store = Box::new(IntegrationChatStore {
        remove: Some(Box::new(move |_, _| {
            tokio::task::block_in_place(|| {
                handle_in_remove.block_on(async {
                    let current = store_in_remove.get("workspace-1").await.unwrap();
                    store_in_remove
                        .save("workspace-1", &shared_canvas_with_comments(), current.revision, SaveOptions::default())
                        .await
                        .unwrap();
                });
            });
            *late_grant_sink.lock().unwrap() = grants_in_remove.issue("chat-1", "/work/site");
            Ok(())
        })),
        ..Default::default()
    });
    deps.service().remove("chat-1", &no_options()).unwrap();

    let after = store.get("workspace-1").await.unwrap();
    let comment_ids: Vec<&str> = after.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, ["from-chat-2"]);
    assert_eq!(grants.resolve(&late_grant.lock().unwrap()), None);
}

/// C1-5 (real `DesignCanvasStore` + `DesignChatCleanupService`): deleting a chat whose workspace
/// has no canvas writes no canvas file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_05_deleting_chat_whose_workspace_has_no_canvas_writes_no_canvas_file() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.service().remove("chat-1", &no_options()).unwrap();

    let json_files: Vec<String> = std::fs::read_dir(dir.path())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    assert!(json_files.is_empty(), "expected no canvas json files, found {json_files:?}");
}

/// C1-6 (real `DesignCanvasStore` + `DesignChatCleanupService`): deleting a chat drops its claim,
/// its named-for mark, and its artifact frames, keeping the page, notes, and other chats' items.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_06_deleting_chat_drops_claim_named_for_and_artifact_frames_keeping_page_notes_and_others() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    seed_chat_on_canvas(&store).await;

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.service().remove("chat-1", &no_options()).unwrap();

    assert_chat_one_forgotten(&store.get("workspace-1").await.unwrap());
}

/// C1-7 (real `DesignCanvasStore` + `DesignChatCleanupService`): a delete that fails after the
/// first (`Comments`) cleanup keeps the chat's claim and artifact frames.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_07_delete_failing_after_first_cleanup_keeps_claim_and_artifact_frames() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    seed_chat_on_canvas(&store).await;

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.store = Box::new(IntegrationChatStore {
        remove: Some(Box::new(|_, _| Err("disk failed".to_owned()))),
        ..Default::default()
    });
    assert_err_contains(deps.service().remove("chat-1", &no_options()), "disk failed");

    let after = store.get("workspace-1").await.unwrap();
    assert_eq!(after.chat_pages.get("chat-1").map(String::as_str), Some("page-2"));
    assert_eq!(after.pages[1].named_for.as_deref(), Some("chat-1"));
    assert!(after.frames.iter().any(|entry| entry.id == "art-1"));
}

/// C1-8 (real `DesignCanvasStore` + `DesignDeletedChatCanvasRecovery` + `recover_deleted_chat_canvas`):
/// a chat delete recovered at startup prunes the claim and artifact frames after the remove.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_08_chat_delete_recovered_at_startup_prunes_claim_and_artifact_frames_after_remove() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    seed_chat_on_canvas(&store).await;

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle.clone());

    let at_remove: Arc<Mutex<Option<DesignCanvas>>> = Arc::default();
    let at_remove_sink = Arc::clone(&at_remove);
    let store_snap = Arc::clone(&store);
    let handle_snap = handle.clone();

    let recovery = DesignDeletedChatCanvasRecovery::new(
        Arc::clone(&store),
        cleanup,
        |_| Ok(Some(obj(jjson!({ "workspaceId": "workspace-1" })))),
        move |_| {
            let doc = tokio::task::block_in_place(|| handle_snap.block_on(store_snap.get("workspace-1"))).unwrap();
            *at_remove_sink.lock().unwrap() = Some(doc);
            Ok(())
        },
        |err| panic!("unexpected recovery error: {err}"),
    )
    .with_runtime(handle);

    recover_deleted_chat_canvas(&recovery, "chat-1").unwrap();
    let snap = at_remove.lock().unwrap().clone().unwrap();
    assert_eq!(
        snap.chat_pages.get("chat-1").map(String::as_str),
        Some("page-2"),
        "only comments go before the remove commits"
    );
    assert_chat_one_forgotten(&store.get("workspace-1").await.unwrap());
}

/// C1-9 (real `DesignCanvasStore` + `DesignDeletedChatCanvasRecovery`): a chat delete cut short
/// after the remove committed is pruned at startup from every canvas that holds it, without
/// touching unrelated canvases.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_09_chat_delete_cut_short_after_remove_pruned_at_startup_from_every_canvas() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    seed_chat_on_canvas(&store).await;
    let untouched = store
        .update(
            "workspace-2",
            |mut doc| {
                doc.chat_pages.insert("chat-2".to_owned(), "page-1".to_owned());
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle.clone());

    let removed = Arc::new(AtomicBool::new(false));
    let removed_flag = Arc::clone(&removed);
    let recovery = DesignDeletedChatCanvasRecovery::new(
        Arc::clone(&store),
        cleanup,
        |_| Ok(None),
        move |_| {
            removed_flag.store(true, Ordering::SeqCst);
            Ok(())
        },
        |err| panic!("unexpected recovery error: {err}"),
    )
    .with_runtime(handle);

    recover_deleted_chat_canvas(&recovery, "chat-1").unwrap();
    assert!(removed.load(Ordering::SeqCst));
    assert_chat_one_forgotten(&store.get("workspace-1").await.unwrap());
    assert_eq!(
        store.get("workspace-2").await.unwrap().revision,
        untouched.revision,
        "a canvas without the chat is not written"
    );
}

/// C1-10 (real `DesignCanvasStore` + `DesignChatCleanupService`): moving an empty chat drops its
/// claim and deletes the empty page made for it (`DesignChatCleanupScope::Move`); a page with
/// frames stays, no longer following.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_10_moving_empty_chat_drops_claim_and_deletes_empty_made_page_keeping_page_with_frames() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path()).with_runtime(handle.clone()));
    store
        .update(
            "workspace-1",
            |mut doc| {
                doc.pages = vec![
                    DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
                    DesignPage {
                        id: "empty".to_owned(),
                        name: "Chat".to_owned(),
                        named_for: Some("chat-2".to_owned()),
                    },
                    DesignPage {
                        id: "worked".to_owned(),
                        name: "Chat 2".to_owned(),
                        named_for: Some("chat-2".to_owned()),
                    },
                ];
                doc.chat_pages.clear();
                doc.chat_pages.insert("chat-2".to_owned(), "empty".to_owned());
                doc.chat_pages.insert("chat-3".to_owned(), "page-1".to_owned());
                let mut note = DesignFrame::new("kept", DesignFrameKind::Note, "Kept", "worked");
                note.text = Some("keep".to_owned());
                doc.frames = vec![note];
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let cleanup = create_design_chat_cleanup(DesignChatCleanupDeps {
        store: Arc::clone(&store) as Arc<dyn CleanupStoreBackend>,
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })
    .with_runtime(handle);

    let mut deps = IntegrationDeps::new();
    deps.design_canvas_cleanup = Some(Box::new(cleanup));
    deps.workspaces =
        Box::new(|id| Some(obj(jjson!({ "id": id, "name": id, "permission": "ask", "createdAt": 1, "updatedAt": 1 }))));
    deps.service().move_empty_to_workspace("chat-2", "workspace-2", &no_options()).unwrap();

    let after = store.get("workspace-1").await.unwrap();
    assert_eq!(after.chat_pages.len(), 1);
    assert_eq!(after.chat_pages.get("chat-3").map(String::as_str), Some("page-1"));
    assert_eq!(
        after.pages,
        vec![
            DesignPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            DesignPage { id: "worked".to_owned(), name: "Chat 2".to_owned(), named_for: None },
        ]
    );
    let frame_ids: Vec<&str> = after.frames.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(frame_ids, ["kept"]);
}

/// C1-11 (real `register_design_canvas_handlers` `designCanvas:save`/`clearRefused` + real
/// `DesignCanvasStore` + `DesignChatCanvases` + `DesignCanvasViews` + `DesignCanvasCarryService` +
/// `DesignRefusedWorkspaces` + `ChatApplicationService`):
/// cross-window authority blocks Quick Chat attach while main window holds refused Design edits;
/// reset, valid save, and `clearRefused` release it and carry the real canvas into `ws-project`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_11_cross_window_authority_refused_edits_block_attach_until_reset_valid_save_or_clear_then_carries_canvas() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let dir_no_ws = dir.path().join("nows");
    let dir_project = dir.path().join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();

    let canvas_store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")).with_runtime(handle.clone()));
    let views = DesignCanvasViews::default();
    let refused = DesignRefusedWorkspaces::new();
    let resets = SenderResetRegistry::new();

    // Seed a real frame on `nows-1` so carry actually copies pages into `ws-project`.
    canvas_store
        .update(
            "nows-1",
            |mut doc| {
                let mut note = DesignFrame::new("draft-note", DesignFrameKind::Note, "Draft", "page-1");
                note.text = Some("carry me".to_owned());
                doc.frames = vec![note];
                doc
            },
            UpdateOptions::default(),
        )
        .await
        .unwrap();

    let ws_no_ws = obj(jjson!({
        "id": "nows-1", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(jjson!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let live_chat = Arc::new(Mutex::new(obj(jjson!({
        "id": "chat-nows", "workspaceId": "nows-1", "title": "Quick draft",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }))));

    let live_chat_for_canvases = Arc::clone(&live_chat);
    let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvas_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |chat_id| {
            let live = Arc::clone(&live_chat_for_canvases);
            Box::pin(async move {
                let c = live.lock().unwrap();
                (c.get("id").and_then(JValue::as_str) == Some(chat_id.as_str()))
                    .then(|| c.get("workspaceId").and_then(JValue::as_str).map(str::to_owned))
                    .flatten()
            })
        }),
        workspace_exists: None,
        chat_is_live: None,
    }));

    let live_chat_for_ipc = Arc::clone(&live_chat);
    let ipc = build_real_design_handlers(
        Arc::clone(&chat_canvases),
        views.clone(),
        refused.clone(),
        Arc::clone(&resets),
        Arc::new(move |chat_id| {
            let live = Arc::clone(&live_chat_for_ipc);
            Box::pin(async move {
                let c = live.lock().unwrap();
                if c.get("id").and_then(JValue::as_str) != Some(chat_id.as_str()) {
                    return None;
                }
                Some(DesignCanvasChat {
                    id: chat_id,
                    workspace_id: c.get("workspaceId").and_then(JValue::as_str).map(str::to_owned),
                    design_mode: c.get("designMode").and_then(JValue::as_bool).unwrap_or(false),
                    bot_id: None,
                    owner: None,
                })
            })
        }),
        dir_no_ws.clone(),
    );

    let next_id = Arc::new(AtomicUsize::new(1));
    let carry = create_design_canvas_carry(DesignCanvasCarryDeps {
        store: Arc::clone(&canvas_store),
        views: views.clone(),
        broadcast: None,
        new_id: Arc::new(move || format!("carried-{}", next_id.fetch_add(1, Ordering::SeqCst))),
        is_live: None,
    })
    .with_runtime(handle);

    let removed_old_workspace = Arc::new(AtomicUsize::new(0));
    let removed_counter = Arc::clone(&removed_old_workspace);
    let chat_get = Arc::clone(&live_chat);
    let chat_list = Arc::clone(&live_chat);
    let chat_attach = Arc::clone(&live_chat);
    let mut deps = IntegrationDeps::new();
    deps.store = Box::new(IntegrationChatStore {
        get: Some(Box::new(move |id| Ok((id == "chat-nows").then(|| chat_get.lock().unwrap().clone())))),
        list: Some(Box::new(move |_| {
            let chat = chat_list.lock().unwrap();
            Ok(vec![obj(jjson!({
                "id": chat.get("id"), "workspaceId": chat.get("workspaceId"),
                "title": chat.get("title"), "createdAt": 1, "updatedAt": 1
            }))])
        })),
        attach: Some(Box::new(move |_, target_ws, assert_allowed| {
            let snapshot = chat_attach.lock().unwrap().clone();
            assert_allowed(&snapshot)?;
            let mut chat = chat_attach.lock().unwrap();
            chat.insert("workspaceId", target_ws.into());
            Ok(chat.clone())
        })),
        ..Default::default()
    });
    deps.workspaces = Box::new(move |id| match id {
        "nows-1" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    deps.design_canvas_carry = Some(Box::new(carry));
    deps.design_refused_workspaces = Some(refused.clone());
    deps.after_chat_removed = Some(Box::new(move |_| {
        removed_counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let service = deps.service();

    let main_event = DesignCanvasEvent::from_sender("main-window");
    let quick_event = DesignCanvasEvent::from_sender("quick-chat-window");
    let invalid_doc = sjson!({ "version": 3, "pages": [] });
    let save_opts = sjson!({ "workspaceId": "nows-1" });

    // 1. Main window triggers invalid save on real `designCanvas:save`.
    let res = ipc
        .invoke(
            "designCanvas:save",
            main_event.clone(),
            vec![sjson!("chat-nows"), invalid_doc.clone(), sjson!(1), save_opts.clone()],
        )
        .await
        .unwrap();
    assert_eq!(res["ok"], sjson!(false));
    assert_eq!(res["reason"], sjson!("invalid"));
    assert!(refused.has("nows-1"));

    // 2. Quick Chat cannot attach while main holds refused edits.
    assert_err_contains(
        service.attach_to_workspace(
            "chat-nows",
            &AttachTarget::Workspace("ws-project".to_owned()),
            &AttachOptions::default(),
        ),
        "Resolve or discard the unsaved Design canvas error",
    );
    assert_eq!(removed_old_workspace.load(Ordering::SeqCst), 0);

    // 3. Quick Chat cannot clear main window's refusal via `designCanvas:clearRefused`.
    ipc.invoke("designCanvas:clearRefused", quick_event, vec![sjson!("nows-1")]).await.unwrap();
    assert!(refused.has("nows-1"));

    // 4. Main window reset clears refusal.
    resets.fire("main-window");
    assert!(!refused.has("nows-1"));

    // 5. Refuse again, then a real valid `designCanvas:save` clears refusal.
    ipc.invoke(
        "designCanvas:save",
        main_event.clone(),
        vec![sjson!("chat-nows"), invalid_doc.clone(), sjson!(1), save_opts.clone()],
    )
    .await
    .unwrap();
    assert!(refused.has("nows-1"));
    let current_doc = canvas_store.get("nows-1").await.unwrap();
    let valid_val = serde_json::to_value(&current_doc).unwrap();
    let valid_res = ipc
        .invoke(
            "designCanvas:save",
            main_event.clone(),
            vec![sjson!("chat-nows"), valid_val, sjson!(current_doc.revision), save_opts.clone()],
        )
        .await
        .unwrap();
    assert_eq!(valid_res["ok"], sjson!(true));
    assert!(!refused.has("nows-1"));

    // 6. Refuse a third time, then main window clears via `designCanvas:clearRefused`.
    let rev_now = canvas_store.get("nows-1").await.unwrap().revision;
    ipc.invoke(
        "designCanvas:save",
        main_event.clone(),
        vec![sjson!("chat-nows"), invalid_doc, sjson!(rev_now), save_opts],
    )
    .await
    .unwrap();
    assert!(refused.has("nows-1"));
    ipc.invoke("designCanvas:clearRefused", main_event, vec![sjson!("nows-1")]).await.unwrap();
    assert!(!refused.has("nows-1"));

    // 7. Attach now succeeds and real `DesignCanvasCarryService` carries the note into `ws-project`.
    let attached = service
        .attach_to_workspace("chat-nows", &AttachTarget::Workspace("ws-project".to_owned()), &AttachOptions::default())
        .unwrap();
    assert_eq!(attached.chat.get("workspaceId").and_then(JValue::as_str), Some("ws-project"));
    assert_eq!(attached.canvas_carried, None, "carry succeeded without TooLarge/error");
    assert_eq!(removed_old_workspace.load(Ordering::SeqCst), 1);
    let carried_doc = canvas_store.get("ws-project").await.unwrap();
    assert!(
        carried_doc.frames.iter().any(|f| f.text.as_deref() == Some("carry me")),
        "real carry must copy the No-workspace frame into the target workspace"
    );
}

/// C1-12 (real `register_design_canvas_handlers` `designCanvas:save` + `DesignRefusedWorkspaces` +
/// `ChatApplicationService`): deferred invalid save interleaving with the attach commit barrier
/// returns `{ ok: false, reason: "moved", workspaceId }` without leaving a stale refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_12_deferred_invalid_save_interleaving_with_attach_commit_barrier_returns_moved_without_stale_refusal() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let dir_no_ws = dir.path().join("nows");
    let dir_project = dir.path().join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();

    let canvas_store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")).with_runtime(handle));
    let refused = DesignRefusedWorkspaces::new();
    let resets = SenderResetRegistry::new();

    let ws_no_ws = obj(jjson!({
        "id": "nows-race", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(jjson!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let live_chat = Arc::new(Mutex::new(obj(jjson!({
        "id": "chat-race", "workspaceId": "nows-race", "title": "Race chat",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }))));

    let save_entered = Arc::new(tokio::sync::Notify::new());
    let release_save = Arc::new(tokio::sync::Notify::new());
    let first_get_chat = Arc::new(AtomicBool::new(true));

    let live_for_canvases = Arc::clone(&live_chat);
    let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvas_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(move |chat_id| {
            let live = Arc::clone(&live_for_canvases);
            Box::pin(async move {
                let c = live.lock().unwrap();
                (c.get("id").and_then(JValue::as_str) == Some(chat_id.as_str()))
                    .then(|| c.get("workspaceId").and_then(JValue::as_str).map(str::to_owned))
                    .flatten()
            })
        }),
        workspace_exists: None,
        chat_is_live: None,
    }));

    let live_for_ipc = Arc::clone(&live_chat);
    let save_entered_cb = Arc::clone(&save_entered);
    let release_save_cb = Arc::clone(&release_save);
    let first_flag = Arc::clone(&first_get_chat);
    let ipc = build_real_design_handlers(
        chat_canvases,
        DesignCanvasViews::default(),
        refused.clone(),
        resets,
        Arc::new(move |chat_id| {
            let live = Arc::clone(&live_for_ipc);
            let entered = Arc::clone(&save_entered_cb);
            let release = Arc::clone(&release_save_cb);
            let first = Arc::clone(&first_flag);
            Box::pin(async move {
                if first.swap(false, Ordering::SeqCst) {
                    let initial = {
                        let c = live.lock().unwrap();
                        DesignCanvasChat {
                            id: chat_id,
                            workspace_id: c.get("workspaceId").and_then(JValue::as_str).map(str::to_owned),
                            design_mode: true,
                            bot_id: None,
                            owner: None,
                        }
                    };
                    entered.notify_one();
                    release.notified().await;
                    return Some(initial);
                }
                let c = live.lock().unwrap();
                Some(DesignCanvasChat {
                    id: chat_id,
                    workspace_id: c.get("workspaceId").and_then(JValue::as_str).map(str::to_owned),
                    design_mode: true,
                    bot_id: None,
                    owner: None,
                })
            })
        }),
        dir_no_ws,
    );

    let (post_check_tx, post_check_rx) = mpsc::channel::<()>();
    let (release_write_tx, release_write_rx) = mpsc::channel::<()>();
    let post_check_tx = Mutex::new(post_check_tx);
    let release_write_rx = Mutex::new(release_write_rx);

    let chat_get = Arc::clone(&live_chat);
    let chat_list = Arc::clone(&live_chat);
    let chat_attach = Arc::clone(&live_chat);
    let mut deps = IntegrationDeps::new();
    deps.store = Box::new(IntegrationChatStore {
        get: Some(Box::new(move |id| Ok((id == "chat-race").then(|| chat_get.lock().unwrap().clone())))),
        list: Some(Box::new(move |_| {
            let chat = chat_list.lock().unwrap();
            Ok(vec![obj(jjson!({
                "id": chat.get("id"), "workspaceId": chat.get("workspaceId"),
                "title": chat.get("title"), "createdAt": 1, "updatedAt": 1
            }))])
        })),
        attach: Some(Box::new(move |_, target_ws, assert_allowed| {
            let snapshot = chat_attach.lock().unwrap().clone();
            assert_allowed(&snapshot)?;
            post_check_tx.lock().unwrap().send(()).ok();
            release_write_rx.lock().unwrap().recv().unwrap();
            let mut chat = chat_attach.lock().unwrap();
            chat.insert("workspaceId", target_ws.into());
            Ok(chat.clone())
        })),
        ..Default::default()
    });
    deps.workspaces = Box::new(move |id| match id {
        "nows-race" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    deps.design_refused_workspaces = Some(refused.clone());
    let service = deps.service();

    let ipc_task = ipc.clone();
    let save_task = tokio::spawn(async move {
        ipc_task
            .invoke(
                "designCanvas:save",
                DesignCanvasEvent::from_sender("main"),
                vec![
                    sjson!("chat-race"),
                    sjson!({ "version": 3, "pages": [] }),
                    sjson!(0),
                    sjson!({ "workspaceId": "nows-race" }),
                ],
            )
            .await
            .unwrap()
    });
    save_entered.notified().await;

    let attach_thread = {
        let service = service.clone();
        std::thread::spawn(move || {
            service
                .attach_to_workspace(
                    "chat-race",
                    &AttachTarget::Workspace("ws-project".to_owned()),
                    &AttachOptions::default(),
                )
                .unwrap()
        })
    };
    post_check_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(refused.is_move_committing("nows-race"));

    // Release invalid save while attach holds the commit barrier: it must wait instead of marking.
    release_save.notify_one();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!save_task.is_finished(), "invalid save must wait on the commit barrier");
    assert!(!refused.has("nows-race"), "invalid save must not mark refusal mid-commit");

    // Let attach commit: save resolves `moved` and leaves no stale refusal.
    release_write_tx.send(()).unwrap();
    let attached = attach_thread.join().unwrap();
    let save_res = save_task.await.unwrap();
    assert_eq!(attached.chat.get("workspaceId").and_then(JValue::as_str), Some("ws-project"));
    assert_eq!(save_res, sjson!({ "ok": false, "reason": "moved", "workspaceId": "ws-project" }));
    assert!(!refused.has("nows-race"));
}

/// C1-13 (real `register_design_canvas_handlers` `designCanvas:save` + `DesignRefusedWorkspaces`):
/// deferred invalid save whose sender resets or is destroyed in flight never marks a stale refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_13_deferred_invalid_save_whose_sender_resets_or_is_destroyed_never_marks_stale_refusal() {
    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let canvas_store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")).with_runtime(handle));
    let refused = DesignRefusedWorkspaces::new();
    let resets = SenderResetRegistry::new();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let pause_next = Arc::new(AtomicBool::new(true));

    let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&canvas_store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("nows-dead".to_owned()) })),
        workspace_exists: None,
        chat_is_live: None,
    }));

    let entered_cb = Arc::clone(&entered);
    let release_cb = Arc::clone(&release);
    let pause_cb = Arc::clone(&pause_next);
    let ipc = build_real_design_handlers(
        chat_canvases,
        DesignCanvasViews::default(),
        refused.clone(),
        Arc::clone(&resets),
        Arc::new(move |chat_id| {
            let e = Arc::clone(&entered_cb);
            let r = Arc::clone(&release_cb);
            let p = Arc::clone(&pause_cb);
            Box::pin(async move {
                if p.swap(false, Ordering::SeqCst) {
                    e.notify_one();
                    r.notified().await;
                }
                Some(DesignCanvasChat {
                    id: chat_id,
                    workspace_id: Some("nows-dead".to_owned()),
                    design_mode: true,
                    bot_id: None,
                    owner: None,
                })
            })
        }),
        dir.path().to_path_buf(),
    );

    // Case 1: Sender reloads/resets while `designCanvas:save` is in flight.
    let ipc1 = ipc.clone();
    let save1 = tokio::spawn(async move {
        ipc1.invoke(
            "designCanvas:save",
            DesignCanvasEvent::from_sender("reloaded"),
            vec![
                sjson!("chat-dead"),
                sjson!({ "version": 3, "pages": [] }),
                sjson!(0),
                sjson!({ "workspaceId": "nows-dead" }),
            ],
        )
        .await
        .unwrap()
    });
    entered.notified().await;
    resets.fire("reloaded");
    release.notify_one();
    let res1 = save1.await.unwrap();
    assert_eq!(res1["reason"], sjson!("invalid"));
    assert!(!refused.has("nows-dead"), "reset during in-flight save prevents marking refusal");

    // Case 2: Sender is destroyed while `designCanvas:save` is in flight.
    pause_next.store(true, Ordering::SeqCst);
    let dying_event = DesignCanvasEvent::from_sender("dying");
    let dying_flag = Arc::clone(&dying_event.destroyed);
    let ipc2 = ipc.clone();
    let save2 = tokio::spawn(async move {
        ipc2.invoke(
            "designCanvas:save",
            dying_event,
            vec![
                sjson!("chat-dead"),
                sjson!({ "version": 3, "pages": [] }),
                sjson!(0),
                sjson!({ "workspaceId": "nows-dead" }),
            ],
        )
        .await
        .unwrap()
    });
    entered.notified().await;
    dying_flag.store(true, Ordering::SeqCst);
    release.notify_one();
    let res2 = save2.await.unwrap();
    assert_eq!(res2["reason"], sjson!("invalid"));
    assert!(!refused.has("nows-dead"), "destroyed sender never leaves a stale refusal lock");
}

/// C1-14 (real `DesignEntryService` + `DesignChatCanvases` + `DesignCanvasViews` +
/// `ChatApplicationService`): entering design mode claims the chat's page on disk, keeps and
/// restores its view across reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn c1_14_entering_design_mode_claims_page_and_keeps_restores_design_views() {
    struct NoopTitleFollower;
    impl EntryTitleFollower for NoopTitleFollower {
        fn follow<'a>(&'a self, _chat_id: &'a str) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
    }

    struct StaticLiveChats;
    impl ChatIndexLister for StaticLiveChats {
        fn list(&self, _workspace_id: Option<&str>) -> BoxFuture<'static, Result<Vec<LiveChatMeta>, String>> {
            Box::pin(async move { Ok(vec![LiveChatMeta { id: "chat-entry".to_owned() }]) })
        }
    }

    let handle = tokio::runtime::Handle::current();
    let dir = TempDir::new().unwrap();
    let ws_root = dir.path().join("site");
    std::fs::create_dir_all(&ws_root).unwrap();
    let views_root = dir.path().join("views");

    let store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")).with_runtime(handle.clone()));
    let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store: Arc::clone(&store) as Arc<dyn ChatCanvasesStoreBackend>,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("workspace-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: None,
    }));
    let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new({
            let p = views_root.clone();
            move || p.clone()
        })),
        write_delay_ms: Some(0),
        ..Default::default()
    });

    let entry_service = create_design_entry(DesignEntryDeps {
        store: Arc::clone(&chat_canvases),
        views: views.clone(),
        recent: RecentWrittenPages::default(),
        pending: PendingEntries::default(),
        title_follow: Arc::new(NoopTitleFollower),
        is_live: create_design_live_chats(Arc::new(StaticLiveChats)),
        design_mode_on: Arc::new(|_| Box::pin(async { true })),
        broadcast: Arc::new(|_| {}),
        focus: Arc::new(|_| {}),
        new_id: Arc::new(|| "entry-id-1".to_owned()),
        live: None,
    })
    .with_runtime(handle);

    let ws_root_str = ws_root.to_string_lossy().into_owned();
    let mut deps = IntegrationDeps::new();
    deps.workspaces = Box::new(move |id| {
        (id == "workspace-1").then(|| {
            obj(jjson!({
                "id": "workspace-1",
                "name": "Site",
                "folderPath": ws_root_str,
                "permission": "ask",
                "createdAt": 1,
                "updatedAt": 1
            }))
        })
    });
    deps.design_pages_on_entry = Some(Box::new(entry_service));
    let service = deps.service();

    let entered = service
        .set_design_mode("chat-entry", true, &SetDesignModeOptions { await_entry: true, ..Default::default() })
        .unwrap();
    assert_eq!(entered.get("designMode"), Some(&JValue::Bool(true)));

    let doc = store.get("workspace-1").await.unwrap();
    let claimed_page = doc.chat_pages.get("chat-entry").expect("entry must claim a page for chat-entry").clone();

    // Persist and restore the chat's kept view from disk through a fresh `DesignCanvasViews`.
    let custom_view = DesignChatView {
        page_id: claimed_page.clone(),
        viewport: DesignViewport { x: 42.0, y: -18.0, zoom: 1.25 },
        size: None,
    };
    views.report("chat-entry", "workspace-1", custom_view.clone(), 3, true, None).await.unwrap();
    views.flush(FlushViewsOptions::default()).await.unwrap();

    let restored_views = DesignCanvasViews::new(DesignCanvasViewsOptions {
        root: Some(Arc::new(move || views_root.clone())),
        ..Default::default()
    });
    let kept = restored_views.kept("chat-entry", "workspace-1").await.unwrap().expect("kept view restored from disk");
    assert_eq!(kept.page_id, claimed_page);
    assert_eq!(kept.viewport, DesignViewport { x: 42.0, y: -18.0, zoom: 1.25 });
}

// ── Gate B7: `aiden-chat-orchestration` `on_demand_tools` over REAL `aiden-design-canvas` tools ──

fn admitted_from_canvas_tool(tool: &CanvasTool) -> AdmittedTool {
    let replay = if tool.replay == "safe" { ReplayPolicy::Safe } else { ReplayPolicy::Never };
    let spec = ToolSpec {
        name: tool.name.to_owned(),
        label: tool.label.to_owned(),
        description: tool.description.clone(),
        parameters: JValue::from(tool.parameters.clone()),
        output_schema: None,
        execution_mode: None,
        mcp: None,
        codemode: false,
        replay: Some(replay),
        execute: Arc::new(|_, _| Ok(ToolResult::text("ok"))),
    };
    let mut admitted = AdmittedTool::from_spec(spec);
    if let Some(summary) = tool.catalog_line {
        admitted = declare_on_demand_summary(admitted, summary).unwrap();
    }
    admitted
}

fn plain_admitted(name: &str, description: &str) -> AdmittedTool {
    let mut spec = ToolSpec::new(name, Arc::new(|_, _| Ok(ToolResult::text("ok"))));
    spec.description = description.to_owned();
    AdmittedTool::from_spec(spec)
}

fn tool_names(tools: &[AdmittedTool]) -> Vec<String> {
    tools.iter().map(|t| t.name().to_owned()).collect()
}

/// B7-1: real `design_mode_tool_definition()` matches `ON_DEMAND_TOOL_NAMES` and registers a
/// complete, non-truncated on-demand catalog summary in `aiden-chat-orchestration`.
#[test]
fn b7_01_real_design_mode_tool_definition_matches_on_demand_registry_and_catalog_summary() {
    let def = design_mode_tool_definition();
    assert_eq!(def.name, DESIGN_MODE_TOOL_NAME);
    assert!(ON_DEMAND_TOOL_NAMES.contains(&def.name), "design_mode must be in ON_DEMAND_TOOL_NAMES");

    let spec = ToolSpec {
        name: def.name.to_owned(),
        label: def.label.to_owned(),
        description: def.description.to_owned(),
        parameters: def.parameters.clone(),
        output_schema: None,
        execution_mode: None,
        mcp: None,
        codemode: false,
        replay: Some(ReplayPolicy::Never),
        execute: Arc::new(|_, _| Ok(ToolResult::text("ok"))),
    };
    let design_mode = declare_on_demand_summary(AdmittedTool::from_spec(spec), def.on_demand_summary).unwrap();
    let tools = vec![plain_admitted("read_file", "Read a file."), design_mode];
    let loading = create_on_demand_tools(&tools, &default_on_demand_tool_names()).unwrap();

    // `design_mode` is held back at turn start until loaded.
    let first = tool_names(&loading.initial_tools(&[], &[], &[]));
    assert!(first.iter().any(|n| n == "read_file"));
    assert!(first.iter().any(|n| n == LOAD_TOOLS_TOOL_NAME));
    assert!(!first.iter().any(|n| n == "design_mode"));

    // Its catalog line in `load_tools` is complete (no ellipsis truncation) and tells the model when to load it.
    let line = loading
        .loader
        .tool
        .description()
        .lines()
        .find(|l| l.starts_with("- design_mode:"))
        .expect("design_mode line in load_tools catalog");
    assert!(line.contains("use when"), "{line}");
    assert!(line.contains("app screens") && line.contains("several directions"), "{line}");
    assert!(!line.ends_with('…'), "catalog line must not be truncated: {line}");

    // Once preloaded / declared, `design_mode` appears in initial tools.
    let after = tool_names(&loading.initial_tools(&[], &[], &["design_mode".to_owned()]));
    assert!(after.iter().any(|n| n == "design_mode"));
}

/// B7-2: real `create_design_canvas_tools(...)` (NO stubs or duplicate constants) wired into
/// `aiden_chat_orchestration::prompt::on_demand`: everyday canvas tools (including `design_inspect`)
/// are disclosed upfront while `canvas_page` and `canvas_duplicate` are held back with their real
/// catalog lines matching `ON_DEMAND_TOOL_NAMES` / `CANVAS_CATALOG_LINES`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b7_02_real_create_design_canvas_tools_disclose_everyday_upfront_and_hold_back_page_and_duplicate() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")));
    let chat_canvases = Arc::new(DesignChatCanvases::new(DesignChatCanvasesOptions {
        store,
        workspace_id_of: Arc::new(|_| Box::pin(async { Some("ws-1".to_owned()) })),
        workspace_exists: None,
        chat_is_live: None,
    }));

    let real_canvas_tools = create_design_canvas_tools(DesignCanvasToolDeps {
        chat_id: "chat-b7".to_owned(),
        workspace_root: dir.path().to_path_buf(),
        store: chat_canvases,
        broadcast: Arc::new(|_| {}),
        pages: None,
        still_available: None,
        is_live: None,
        pending_entry: None,
        new_id: None,
        focus: None,
        snapshot: None,
        sees_images: true,
        inspect: None,
        now_iso: None,
        view_state: None,
        design_md_line: None,
        design_live: true,
        apps: None,
        boards: None,
        discover_components: None,
        blocked_for: None,
        frame_errors: None,
        on_app_frame_added: None,
        inspect_app: Some(Arc::new(|_| Box::pin(async { unreachable!("not invoked during disclosure test") }))),
    });

    // Confirm zero drift between real `create_design_canvas_tools` and `aiden-chat-orchestration` constants.
    let produced_names: HashSet<&str> = real_canvas_tools.iter().map(|t| t.name).collect();
    let expected_names: HashSet<&str> =
        DESIGN_CANVAS_EVERYDAY_TOOL_NAMES.iter().chain(DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES.iter()).copied().collect();
    assert_eq!(produced_names, expected_names, "real canvas tools must match orchestration tool name tables");

    for &(tool_name, expected_line) in CANVAS_CATALOG_LINES {
        let real = real_canvas_tools.iter().find(|t| t.name == tool_name).expect("on-demand tool present");
        assert_eq!(real.catalog_line, Some(expected_line), "catalog_line drift for {tool_name}");
    }

    // Feed REAL `CanvasTool`s (using their own `catalog_line`, NOT `apply_design_canvas_on_demand_summaries`) into `create_on_demand_tools`.
    let mut all_tools = vec![plain_admitted("read_file", "Read a file.")];
    all_tools.extend(real_canvas_tools.iter().map(admitted_from_canvas_tool));
    let loading = create_on_demand_tools(&all_tools, &default_on_demand_tool_names()).unwrap();

    let first = tool_names(&loading.initial_tools(&[], &[], &[]));
    for everyday in DESIGN_CANVAS_EVERYDAY_TOOL_NAMES {
        assert!(first.iter().any(|n| n == everyday), "{everyday} must be declared upfront in design mode");
    }
    for held in DESIGN_CANVAS_ON_DEMAND_TOOL_NAMES {
        assert!(!first.iter().any(|n| n == held), "{held} must be held back until load_tools");
    }

    let catalog_lines: Vec<&str> = loading
        .loader
        .tool
        .description()
        .lines()
        .filter(|l| l.starts_with("- canvas_page:") || l.starts_with("- canvas_duplicate:"))
        .collect();
    assert_eq!(catalog_lines.len(), 2);
    for line in catalog_lines {
        assert!(!line.ends_with('…'), "real catalog line must not be truncated: {line}");
    }

    // Loading `canvas_duplicate` discloses it without disclosing `canvas_page`.
    let after = loading.initial_tools(&[], &["canvas_duplicate".to_owned()], &[]);
    let declared = on_demand_declared_names(&after, &loading.on_demand);
    assert_eq!(declared, vec!["canvas_duplicate".to_owned()]);
}

/// B7-3: real `design_system` (`create_design_system_tool`) and `design_app` (`DESIGN_APP_TOOL_NAME`)
/// are everyday tools when design mode is active, AND executing the real `design_system` tool on a
/// temp workspace with a valid `DESIGN.md` returns real `"status":"ok"` (NOT the `"unavailable"` stub).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b7_03_real_design_system_and_design_app_tools_are_everyday_and_design_system_executes_ok_on_real_design_md() {
    let dir = TempDir::new().unwrap();
    let ws = dir.path().to_path_buf();
    let sample_design_md = r##"---
version: alpha
name: Acme Web
colors:
  primary: "#2563eb"
  surface: "#ffffff"
typography:
  body:
    fontFamily: Inter
    fontSize: 16px
---

## Overview

Clean web design system.

## Colors

Brand primary and surface tokens.
"##;
    std::fs::write(ws.join("DESIGN.md"), sample_design_md).unwrap();

    let reader = Arc::new(DesignMdReader::new(DesignMdReaderDeps::default()));
    let design_system = create_design_system_tool(DesignSystemToolDeps {
        workspace_root: ws.clone(),
        reader,
        app_roots: None,
        config: None,
        still_available: None,
        draft_for: None,
        live_tokens: None,
        on_draft: None,
    });

    // Neither `design_system` nor `design_app` is held back behind `load_tools` during an active design chat.
    assert!(!ON_DEMAND_TOOL_NAMES.contains(&design_system.name));
    assert!(!ON_DEMAND_TOOL_NAMES.contains(&DESIGN_APP_TOOL_NAME));

    let def = design_mode_tool_definition();
    let mut dm_spec = ToolSpec::new(def.name, Arc::new(|_, _| Ok(ToolResult::text("ok"))));
    dm_spec.description = def.description.to_owned();
    let tools = vec![
        plain_admitted(design_system.name, design_system.description),
        plain_admitted(DESIGN_APP_TOOL_NAME, "Start, inspect, or attach the workspace web app."),
        declare_on_demand_summary(AdmittedTool::from_spec(dm_spec), def.on_demand_summary).unwrap(),
    ];
    let loading = create_on_demand_tools(&tools, &default_on_demand_tool_names()).unwrap();
    let initial = tool_names(&loading.initial_tools(&[], &[], &[]));
    assert!(initial.iter().any(|n| n == "design_system"), "design_system is everyday in design mode");
    assert!(initial.iter().any(|n| n == DESIGN_APP_TOOL_NAME), "design_app is everyday in design mode");
    assert!(!initial.iter().any(|n| n == "design_mode"), "design_mode stays on-demand");

    // Execute the REAL `design_system` tool (`read` + `lint`) against the temp workspace's `DESIGN.md`.
    let read_res =
        design_system.execute("call-read", &sjson!({ "action": "read", "appRoot": "." }), None).await.unwrap();
    let read_head_line = read_res.text().lines().next().unwrap_or("");
    let read_head: SValue = serde_json::from_str(read_head_line).expect("first line is JSON head");
    assert_eq!(read_head["status"], sjson!("ok"), "expected real ok status, got: {}", read_res.text());
    assert_eq!(read_head["path"], sjson!("DESIGN.md"));
    assert!(
        read_res.text().contains("#2563eb"),
        "parsed token value must appear in fenced output: {}",
        read_res.text()
    );

    let lint_res =
        design_system.execute("call-lint", &sjson!({ "action": "lint", "appRoot": "." }), None).await.unwrap();
    let lint_head_line = lint_res.text().lines().next().unwrap_or("");
    let lint_head: SValue = serde_json::from_str(lint_head_line).expect("first line is JSON head");
    assert_eq!(lint_head["status"], sjson!("ok"), "expected real lint ok status, got: {}", lint_res.text());
}
