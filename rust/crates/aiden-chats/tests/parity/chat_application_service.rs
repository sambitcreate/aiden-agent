//! port-of: main/services/chat-application-service.test.ts
//!
//! The service is driven through fakes exactly as the TS fixture overrides its dependencies; the
//! real chat store, triage and read-marker stores are used where the TS test uses them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chats::application::{
    AppResult, AttachFileAction, AttachOptions, AttachTarget, AttachToWorkspaceResult, ChatApplicationDeps,
    ChatApplicationOwner, ChatApplicationService, ChatApplicationStore, ChatAttachmentFence, ChatCheck,
    ChatCreateFailure, ChatCreateInput, ChatCreateOptions, ChatDeletionJournal, ChatFollowThrough,
    ChatGenerationControl, ChatInboxStateStore, ChatInboxStateStores, ChatMutationOptions, ChatReconciliation,
    CreateCheck, DeletedChatCanvasRecovery, DesignCanvasCarry, DesignCanvasCarryInput, DesignCanvasCarryOutcome,
    DesignChatCleanup, DesignChatCleanupScope, DesignPagesOnEntry, DesignRefusedWorkspaces,
    DesignRefusedWorkspacesPort, InspectAttachFilesResult, InvalidSaveSettlement, PublicChatCreate,
    REFUSED_DESIGN_MOVE_ERROR, Release, SetDesignModeOptions, StagedArtifactStore, WorkspaceMutationAdmission,
    WorkspaceMutationAdmit, WorkspaceOperationDocumentOwner, WorkspaceOperationRegistry, forget_chat_inbox_state,
    reconcile_pending_chat_deletions, recover_deleted_chat_canvas,
};
use aiden_chats::store::FirstMessageChat;
use aiden_chats::triage::TriagePatch;
use aiden_chats::{ChatImageStore, ChatReadMarkerStore, ChatStore, ChatStoreOptions, ChatTriageStore};
use aiden_core::{Clock, FakeClock};
use aiden_json::{Object, Value, json};

use crate::support::Scratch;

type Log = Arc<Mutex<Vec<String>>>;
type Hook<A, R> = Box<dyn Fn(A) -> R + Send + Sync>;

fn log() -> Log {
    Arc::default()
}

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

fn obj(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

fn chat_in(id: &str, workspace_id: &str) -> Object {
    obj(
        json!({ "id": id, "title": "Chat", "workspaceId": workspace_id, "createdAt": 1, "updatedAt": 1, "messages": [] }),
    )
}

fn chat(id: &str) -> Object {
    chat_in(id, "workspace-1")
}

/// `owner()`.
#[derive(Default)]
struct Owner {
    destroyed: AtomicBool,
    listeners: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
}

impl Owner {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn invalidate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners {
            listener();
        }
    }
}

impl WorkspaceOperationDocumentOwner for Owner {
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        self.listeners.lock().unwrap().push(Arc::from(listener));
        Box::new(|| {})
    }
}

impl ChatApplicationOwner for Owner {
    fn document_id(&self) -> &str {
        "renderer:document-1"
    }
}

type ListHook = Hook<Option<&'static str>, AppResult<Vec<Object>>>;
type GetHook = Hook<&'static str, AppResult<Option<Object>>>;
type CreateHook = Hook<(String, Option<String>, CreateCheck), AppResult<Object>>;
type RenameHook = Box<dyn Fn(ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type SetDesignModeHook = Box<dyn Fn(&str, bool, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type RemoveGuard<'a> = &'a dyn Fn(Option<&Object>) -> AppResult<()>;
type RemoveHook = Box<dyn Fn(RemoveGuard<'_>) -> AppResult<()> + Send + Sync>;
type PromoteHook = Box<dyn Fn(&str, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type AttachHook = Box<dyn Fn(&str, &str, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type LogErrorHook = Box<dyn Fn(&str, &str, &str) + Send + Sync>;

/// The fixture's `chatStore`; every method defaults to the TS fixture's.
#[derive(Default)]
struct FakeStore {
    list: Option<ListHook>,
    get: Option<GetHook>,
    create: Option<CreateHook>,
    rename: Option<RenameHook>,
    set_design_mode: Option<SetDesignModeHook>,
    remove: Option<RemoveHook>,
    promote: Option<PromoteHook>,
    attach: Option<AttachHook>,
    last_create_check: Mutex<Option<CreateCheck>>,
}

fn leak(id: &str) -> &'static str {
    Box::leak(id.to_owned().into_boxed_str())
}

impl ChatApplicationStore for FakeStore {
    fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        match &self.list {
            Some(list) => list(workspace_id.map(leak)),
            None => Ok(vec![chat("chat-1")]),
        }
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        match &self.get {
            Some(get) => get(leak(id)),
            None => Ok(Some(chat(id))),
        }
    }
    fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        *self.last_create_check.lock().unwrap() = Some(Arc::clone(&input.assert_current));
        let workspace_id = input.create.workspace_id.clone();
        match &self.create {
            Some(create) => create((workspace_id, input.create.title.clone(), input.assert_current)),
            None => (input.assert_current)().map(|()| chat_in("created", &workspace_id)),
        }
        .map_err(ChatCreateFailure::Failed)
    }
    fn rename(&self, _id: &str, _title: &str, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        match &self.rename {
            Some(rename) => rename(assert_current),
            None => Ok(chat("chat-1")),
        }
    }
    fn set_chat_model_selection(
        &self,
        _id: &str,
        _provider_id: &str,
        _model: &str,
        _assert_current: ChatCheck<'_>,
        _thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        Ok(chat("chat-1"))
    }
    fn set_design_mode(&self, id: &str, enabled: bool, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        match &self.set_design_mode {
            Some(set_design_mode) => set_design_mode(id, enabled, assert_current),
            None => Ok(chat("chat-1")),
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
    fn remove(&self, _id: &str, assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        match &self.remove {
            Some(remove) => remove(assert_current),
            None => Ok(()),
        }
    }
    fn promote_ephemeral_chat(&self, id: &str, assert_current: ChatCheck<'_>) -> Option<AppResult<Object>> {
        self.promote.as_ref().map(|promote| promote(id, assert_current))
    }
    fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> Option<AppResult<Object>> {
        self.attach.as_ref().map(|attach| attach(id, workspace_id, assert_current))
    }
}

/// The fixture's `llmClient`.
struct FakeGeneration {
    inactive: Hook<(), bool>,
    wait_idle: bool,
    finish_deletion_calls: Arc<AtomicUsize>,
    on_begin_deletion: Option<Hook<&'static str, ()>>,
    on_cancel: Option<Hook<&'static str, ()>>,
}

impl ChatGenerationControl for FakeGeneration {
    fn is_chat_owned_by_inactive_renderer(&self, _chat_id: &str) -> bool {
        (self.inactive)(())
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn wait_for_chat_idle(&self, _chat_id: &str) -> bool {
        self.wait_idle
    }
    fn requires_append_reconciliation(&self, _document_id: &str) -> bool {
        false
    }
    fn mark_append_reconciliation_required(&self, _document_id: &str) {}
    fn clear_append_reconciliation_required(&self, _document_id: &str) {}
    fn begin_chat_workspace_change(&self, _chat_id: &str) -> Option<Release> {
        Some(Box::new(|| {}))
    }
    fn begin_chat_deletion(&self, chat_id: &str) -> Release {
        if let Some(hook) = &self.on_begin_deletion {
            hook(leak(chat_id));
        }
        let calls = Arc::clone(&self.finish_deletion_calls);
        Box::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
        })
    }
    fn cancel_chat(&self, chat_id: &str) -> AppResult<()> {
        if let Some(hook) = &self.on_cancel {
            hook(leak(chat_id));
        }
        Ok(())
    }
}

/// A staged artifact store fake.
struct FakeArtifacts {
    unavailable: Option<String>,
    has_pending: Hook<(), AppResult<bool>>,
    delete: Hook<(), AppResult<()>>,
}

impl Default for FakeArtifacts {
    fn default() -> Self {
        Self { unavailable: None, has_pending: Box::new(|()| Ok(false)), delete: Box::new(|()| Ok(())) }
    }
}

impl StagedArtifactStore for FakeArtifacts {
    fn availability(&self) -> Result<(), String> {
        self.unavailable.clone().map_or(Ok(()), Err)
    }
    fn has_pending(&self, _chat_id: &str) -> AppResult<bool> {
        (self.has_pending)(())
    }
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        (self.delete)(())
    }
}

/// `subagentRunStore`.
struct FakeSubagents {
    delete: Hook<(), AppResult<()>>,
    complete: Hook<(), AppResult<()>>,
    pending: Hook<(), AppResult<Vec<String>>>,
}

impl Default for FakeSubagents {
    fn default() -> Self {
        Self { delete: Box::new(|()| Ok(())), complete: Box::new(|()| Ok(())), pending: Box::new(|()| Ok(Vec::new())) }
    }
}

impl ChatDeletionJournal for FakeSubagents {
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        (self.delete)(())
    }
    fn complete_chat_deletion(&self, _chat_id: &str) -> AppResult<()> {
        (self.complete)(())
    }
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        (self.pending)(())
    }
}

/// `WorkspaceMutationGate` (`main/services/workspace-mutation-gate.ts`): `begin` refuses new
/// admissions and aborts held ones until it ends.
#[derive(Default)]
struct MutationGate {
    changing: Mutex<HashSet<String>>,
    held: Mutex<HashMap<String, Vec<Arc<AtomicBool>>>>,
}

struct GateAdmission(Arc<AtomicBool>);

impl WorkspaceMutationAdmission for GateAdmission {
    fn aborted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn release(&self) {}
}

impl MutationGate {
    fn begin(self: &Arc<Self>, workspace_id: &str) -> impl FnOnce() + use<> {
        self.changing.lock().unwrap().insert(workspace_id.to_owned());
        for aborted in self.held.lock().unwrap().get(workspace_id).into_iter().flatten() {
            aborted.store(true, Ordering::SeqCst);
        }
        let gate = Arc::clone(self);
        let workspace_id = workspace_id.to_owned();
        move || {
            gate.changing.lock().unwrap().remove(&workspace_id);
        }
    }
}

struct GateRef(Arc<MutationGate>);

impl WorkspaceMutationAdmit for GateRef {
    fn admit(&self, workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        if self.0.changing.lock().unwrap().contains(workspace_id) {
            return Err("The workspace is changing. Try again in a moment.".to_owned());
        }
        let aborted = Arc::new(AtomicBool::new(false));
        self.0.held.lock().unwrap().entry(workspace_id.to_owned()).or_default().push(Arc::clone(&aborted));
        Ok(Box::new(GateAdmission(aborted)))
    }
}

/// The TS fixture's `workspaceMutationGate.admit`: never aborted.
struct OpenGate;

impl WorkspaceMutationAdmit for OpenGate {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Ok(Box::new(GateAdmission(Arc::new(AtomicBool::new(false)))))
    }
}

struct FollowThrough {
    log: Log,
}

impl ChatFollowThrough for FollowThrough {
    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        push(&self.log, format!("suppress:{chat_id}"));
        Ok(())
    }
    fn restore_chat(&self, chat_id: &str) {
        push(&self.log, format!("restore:{chat_id}"));
    }
}

/// `attachments: { beginChatDeletion, revokeChat }`.
struct AttachmentFence {
    opened: Arc<AtomicUsize>,
}

impl ChatAttachmentFence for AttachmentFence {
    fn begin_chat_deletion(&self, _chat_id: &str) -> AppResult<Release> {
        let opened = Arc::clone(&self.opened);
        Ok(Box::new(move || {
            opened.fetch_add(1, Ordering::SeqCst);
        }))
    }
    fn revoke_chat(&self, _chat_id: &str) {}
}

/// Deletes the chat's connector apps.
type McpAppsHook = Box<dyn Fn(&str) -> AppResult<()> + Send + Sync>;

/// `fixture(overrides)`.
struct Fixture {
    store: Box<dyn ChatApplicationStore>,
    workspaces: Hook<&'static str, Option<Object>>,
    generation: FakeGeneration,
    display_images: FakeArtifacts,
    html: FakeArtifacts,
    gate: Box<dyn WorkspaceMutationAdmit>,
    operations: Arc<WorkspaceOperationRegistry>,
    subagents: FakeSubagents,
    effects: Hook<(), AppResult<()>>,
    compaction: Hook<(), AppResult<()>>,
    tool_outputs: Option<Hook<(), AppResult<()>>>,
    mcp_apps: Option<McpAppsHook>,
    forget_deleted_chat: Option<Hook<&'static str, ()>>,
    visual_snapshots: Option<Hook<&'static str, ()>>,
    follow_through: Option<FollowThrough>,
    release_chat_context: Option<Hook<&'static str, ()>>,
    release_chat_cache_warmer: Option<Hook<&'static str, ()>>,
    attachments: Option<AttachmentFence>,
    after_chat_removed: Option<Hook<&'static str, AppResult<()>>>,
    analytics: Arc<Mutex<Vec<(String, Object)>>>,
    log_error: Option<LogErrorHook>,
    design_canvas_cleanup: Option<Box<dyn DesignChatCleanup>>,
    design_canvas_carry: Option<Box<dyn DesignCanvasCarry>>,
    revoke_design_grant: Option<Hook<&'static str, ()>>,
    clear_design_styles_watch: Option<Hook<&'static str, ()>>,
    forget_design_mode_decline: Option<Hook<&'static str, ()>>,
    design_refused_workspaces: Option<DesignRefusedWorkspaces>,
    design_pages_on_entry: Option<Box<dyn DesignPagesOnEntry>>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            store: Box::new(FakeStore::default()),
            workspaces: Box::new(|id| {
                (id == "workspace-1").then(|| {
                    obj(json!({ "id": "workspace-1", "name": "Workspace", "permission": "ask", "createdAt": 1, "updatedAt": 1 }))
                })
            }),
            generation: FakeGeneration {
                inactive: Box::new(|()| false),
                wait_idle: true,
                finish_deletion_calls: Arc::default(),
                on_begin_deletion: None,
                on_cancel: None,
            },
            display_images: FakeArtifacts::default(),
            html: FakeArtifacts::default(),
            gate: Box::new(OpenGate),
            operations: Arc::new(WorkspaceOperationRegistry::new()),
            subagents: FakeSubagents::default(),
            effects: Box::new(|()| Ok(())),
            compaction: Box::new(|()| Ok(())),
            tool_outputs: None,
            mcp_apps: None,
            forget_deleted_chat: None,
            visual_snapshots: None,
            follow_through: None,
            release_chat_context: None,
            release_chat_cache_warmer: None,
            attachments: None,
            after_chat_removed: None,
            analytics: Arc::default(),
            log_error: None,
            design_canvas_cleanup: None,
            design_canvas_carry: None,
            revoke_design_grant: None,
            clear_design_styles_watch: None,
            forget_design_mode_decline: None,
            design_refused_workspaces: None,
            design_pages_on_entry: None,
        }
    }

    fn finish_deletion_calls(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.generation.finish_deletion_calls)
    }

    fn service(self) -> ChatApplicationService<Self> {
        ChatApplicationService::new(Arc::new(self))
    }
}

impl ChatApplicationDeps for Fixture {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        self.store.as_ref()
    }
    fn get_workspace(&self, id: &str) -> AppResult<Option<Object>> {
        Ok((self.workspaces)(leak(id)))
    }
    fn generation(&self) -> &dyn ChatGenerationControl {
        &self.generation
    }
    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.display_images
    }
    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.html
    }
    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit {
        self.gate.as_ref()
    }
    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.operations
    }
    fn subagent_runs(&self) -> &dyn ChatDeletionJournal {
        &self.subagents
    }
    fn delete_pi_runtime_effects(&self, _chat_id: &str) -> AppResult<()> {
        (self.effects)(())
    }
    fn delete_pi_compaction_session(&self, _chat_id: &str) -> AppResult<()> {
        (self.compaction)(())
    }
    fn log_error(&self, area: &str, message: &str, error: &str) {
        if let Some(hook) = &self.log_error {
            hook(area, message, error);
        }
    }
    fn is_protected_scratch_destination(&self, _relative_posix: &str, _full: &Path) -> bool {
        false
    }
    fn workspace_folder_missing(&self, workspace: &Object) -> AppResult<Option<String>> {
        let missing = workspace.get("folderPath").and_then(Value::as_str).is_some_and(|f| !Path::new(f).is_dir());
        Ok(missing.then(|| "The workspace folder is missing.".to_owned()))
    }
    fn assert_managed_worktree_admission(&self, _workspace: &Object) -> AppResult<()> {
        Ok(())
    }
    fn delete_tool_outputs(&self, _chat_id: &str) -> AppResult<()> {
        self.tool_outputs.as_ref().map_or(Ok(()), |hook| hook(()))
    }
    fn delete_mcp_apps(&self, chat_id: &str) -> AppResult<()> {
        self.mcp_apps.as_ref().map_or(Ok(()), |hook| hook(chat_id))
    }
    fn follow_through(&self) -> Option<&dyn ChatFollowThrough> {
        self.follow_through.as_ref().map(|f| f as &dyn ChatFollowThrough)
    }
    fn attachments(&self) -> Option<&dyn ChatAttachmentFence> {
        self.attachments.as_ref().map(|a| a as &dyn ChatAttachmentFence)
    }
    fn cancel_visual_snapshots(&self, chat_id: &str) {
        if let Some(hook) = &self.visual_snapshots {
            hook(leak(chat_id));
        }
    }
    fn release_chat_context(&self, chat_id: &str) {
        if let Some(hook) = &self.release_chat_context {
            hook(leak(chat_id));
        }
    }
    fn release_chat_cache_warmer(&self, chat_id: &str) {
        if let Some(hook) = &self.release_chat_cache_warmer {
            hook(leak(chat_id));
        }
    }
    fn forget_deleted_chat(&self, chat_id: &str) -> AppResult<()> {
        if let Some(hook) = &self.forget_deleted_chat {
            hook(leak(chat_id));
        }
        Ok(())
    }
    fn after_chat_removed(&self, workspace_id: &str) -> AppResult<()> {
        self.after_chat_removed.as_ref().map_or(Ok(()), |hook| hook(leak(workspace_id)))
    }
    fn report_analytics(&self, event: &str, props: Object) {
        self.analytics.lock().unwrap().push((event.to_owned(), props));
    }
    fn design_canvas_cleanup(&self) -> Option<&dyn DesignChatCleanup> {
        self.design_canvas_cleanup.as_deref()
    }
    fn design_canvas_carry(&self) -> Option<&dyn DesignCanvasCarry> {
        self.design_canvas_carry.as_deref()
    }
    fn revoke_design_grant(&self, chat_id: &str) {
        if let Some(hook) = &self.revoke_design_grant {
            hook(leak(chat_id));
        }
    }
    fn clear_design_styles_watch(&self, chat_id: &str) {
        if let Some(hook) = &self.clear_design_styles_watch {
            hook(leak(chat_id));
        }
    }
    fn forget_design_mode_decline(&self, chat_id: &str) {
        if let Some(hook) = &self.forget_design_mode_decline {
            hook(leak(chat_id));
        }
    }
    fn design_refused_workspaces(&self) -> Option<&dyn DesignRefusedWorkspacesPort> {
        self.design_refused_workspaces.as_ref().map(|r| r as &dyn DesignRefusedWorkspacesPort)
    }
    fn design_pages_on_entry(&self) -> Option<&dyn DesignPagesOnEntry> {
        self.design_pages_on_entry.as_deref()
    }
}

fn create_input(workspace_id: &str, title: &str) -> PublicChatCreate {
    PublicChatCreate { workspace_id: workspace_id.to_owned(), title: Some(title.to_owned()), ..Default::default() }
}

fn no_options() -> ChatMutationOptions<'static> {
    ChatMutationOptions::default()
}

fn assert_err_contains<T: std::fmt::Debug>(result: AppResult<T>, needle: &str) {
    let error = result.expect_err("expected a refusal");
    assert!(error.contains(needle), "{error:?} does not contain {needle:?}");
}

fn failing_remove(message: &'static str) -> FakeStore {
    FakeStore { remove: Some(Box::new(move |_| Err(message.to_owned()))), ..Default::default() }
}

/// ts: deleting a chat from any surface stops its idle cache warmer, and a failed delete leaves it running
#[test]
fn deleting_a_chat_stops_its_idle_cache_warmer_and_a_failed_delete_leaves_it_running() {
    let running = Arc::new(Mutex::new(HashSet::from(["chat-1", "chat-2"])));
    let stops = || -> Option<Hook<&'static str, ()>> {
        let running = Arc::clone(&running);
        Some(Box::new(move |chat_id| {
            running.lock().unwrap().remove(chat_id);
        }))
    };
    let mut failing = Fixture::new();
    failing.release_chat_cache_warmer = stops();
    failing.store = Box::new(failing_remove("disk failed"));
    assert_err_contains(failing.service().remove("chat-1", &no_options()), "disk failed");
    assert!(running.lock().unwrap().contains("chat-1"), "the chat still exists, so its warmer keeps running");

    let mut deleting = Fixture::new();
    deleting.release_chat_cache_warmer = stops();
    deleting.service().remove("chat-1", &no_options()).unwrap();
    assert_eq!(*running.lock().unwrap(), HashSet::from(["chat-2"]), "another chat's warmer is untouched");
}

/// ts: shared chat creation preserves workspace and renderer-owner commit gates
#[test]
fn shared_chat_creation_preserves_workspace_and_renderer_owner_commit_gates() {
    let store = Arc::new(FakeStore::default());
    struct Shared(Arc<FakeStore>);
    impl ChatApplicationStore for Shared {
        fn list(&self, w: Option<&str>) -> AppResult<Vec<Object>> {
            self.0.list(w)
        }
        fn list_regular(&self, w: Option<&str>) -> AppResult<Vec<Object>> {
            self.0.list_regular(w)
        }
        fn get(&self, id: &str) -> AppResult<Option<Object>> {
            self.0.get(id)
        }
        fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
            self.0.create(input)
        }
        fn rename(&self, id: &str, title: &str, check: ChatCheck<'_>) -> AppResult<Object> {
            self.0.rename(id, title, check)
        }
        fn set_chat_model_selection(
            &self,
            id: &str,
            provider: &str,
            model: &str,
            check: ChatCheck<'_>,
            level: Option<Option<&str>>,
        ) -> AppResult<Object> {
            self.0.set_chat_model_selection(id, provider, model, check, level)
        }
        fn move_empty_chat_to_workspace(&self, id: &str, ws: &str, check: ChatCheck<'_>) -> AppResult<Object> {
            self.0.move_empty_chat_to_workspace(id, ws, check)
        }
        fn remove(&self, id: &str, check: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
            self.0.remove(id, check)
        }
    }
    let mut fixture = Fixture::new();
    fixture.store = Box::new(Shared(Arc::clone(&store)));
    let application = fixture.service();
    let request_owner = Owner::new();
    let created =
        application.create(&create_input("workspace-1", "Chat"), request_owner.clone(), &ChatCreateOptions::default());
    assert_eq!(created.unwrap().get("id").and_then(Value::as_str), Some("created"));
    request_owner.invalidate();
    let assert_create_current = store.last_create_check.lock().unwrap().clone().unwrap();
    assert_err_contains(assert_create_current(), "renderer document is no longer active");

    assert_err_contains(
        application.create(&create_input("missing", "Chat"), Owner::new(), &ChatCreateOptions::default()),
        "selected workspace is no longer available",
    );
}

/// ts: public chat creation cannot mint a chat in the reserved Assistant workspace
#[test]
fn public_chat_creation_cannot_mint_a_chat_in_the_reserved_assistant_workspace() {
    let creates = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&creates);
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        create: Some(Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(chat_in("created", "assistant"))
        })),
        ..Default::default()
    });
    let application = fixture.service();
    assert_err_contains(
        application.create(&create_input("assistant", "Chat"), Owner::new(), &ChatCreateOptions::default()),
        "cannot create Aiden Assistant chats",
    );
    assert_eq!(creates.load(Ordering::SeqCst), 0);
}

/// ts: public chat creation in flight across a workspace mutation is refused and drained first
#[test]
fn public_chat_creation_in_flight_across_a_workspace_mutation_is_refused_and_drained_first() {
    let mutation_gate = Arc::new(MutationGate::default());
    let operations = Arc::new(WorkspaceOperationRegistry::new());
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (resume_tx, resume_rx) = mpsc::channel::<()>();
    let resume_rx = Mutex::new(resume_rx);
    let entered_tx = Mutex::new(entered_tx);
    let committed: Log = log();
    let committed_sink = Arc::clone(&committed);
    let first = AtomicBool::new(true);
    let mut fixture = Fixture::new();
    fixture.gate = Box::new(GateRef(Arc::clone(&mutation_gate)));
    fixture.operations = Arc::clone(&operations);
    fixture.store = Box::new(FakeStore {
        create: Some(Box::new(move |(workspace_id, title, assert_current)| {
            if first.swap(false, Ordering::SeqCst) {
                entered_tx.lock().unwrap().send(()).unwrap();
                resume_rx.lock().unwrap().recv().unwrap();
            }
            assert_current()?;
            push(&committed_sink, title.unwrap_or_default());
            Ok(chat_in("created", &workspace_id))
        })),
        ..Default::default()
    });
    let application = fixture.service();

    let in_flight = {
        let application = application.clone();
        std::thread::spawn(move || {
            application.create(&create_input("workspace-1", "Before"), Owner::new(), &ChatCreateOptions::default())
        })
    };
    entered_rx.recv().unwrap();
    let finish_mutation = mutation_gate.begin("workspace-1");
    let drained = Arc::new(AtomicBool::new(false));
    let (drained_tx, drained_rx) = mpsc::channel::<()>();
    let draining = {
        let (operations, drained) = (Arc::clone(&operations), Arc::clone(&drained));
        std::thread::spawn(move || {
            let settled = operations.cancel_and_settle("workspace-1", None, None);
            drained.store(true, Ordering::SeqCst);
            drained_tx.send(()).ok();
            settled
        })
    };
    assert!(drained_rx.recv_timeout(Duration::from_millis(20)).is_err());
    assert!(!drained.load(Ordering::SeqCst), "the mutation waits for the in-flight create to settle");

    resume_tx.send(()).unwrap();
    assert_err_contains(in_flight.join().unwrap(), "workspace changed before the chat was created");
    draining.join().unwrap().unwrap();
    assert!(drained.load(Ordering::SeqCst));
    assert_err_contains(
        application.create(&create_input("workspace-1", "During"), Owner::new(), &ChatCreateOptions::default()),
        "workspace is changing",
    );

    finish_mutation();
    let after =
        application.create(&create_input("workspace-1", "After"), Owner::new(), &ChatCreateOptions::default()).unwrap();
    assert_eq!(after.get("id").and_then(Value::as_str), Some("created"));
    assert_eq!(entries(&committed), ["After"]);
}

/// ts: shared chat reads retain inactive-renderer reconciliation semantics
#[test]
fn shared_chat_reads_retain_inactive_renderer_reconciliation_semantics() {
    let checks = AtomicUsize::new(0);
    let mut fixture = Fixture::new();
    fixture.generation.inactive = Box::new(move |()| checks.fetch_add(1, Ordering::SeqCst) < 2);
    fixture.generation.wait_idle = false;
    let application = fixture.service();
    assert_eq!(
        application.get("chat-1").unwrap().reconciliation,
        Some(ChatReconciliation { chat_id: "chat-1".to_owned(), workspace_id: "workspace-1".to_owned() })
    );
}

/// ts: shared chat reads expose stable staged-image recovery gates
#[test]
fn shared_chat_reads_expose_stable_staged_image_recovery_gates() {
    let pending_checks = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&pending_checks);
    let mut pending = Fixture::new();
    pending.display_images.has_pending = Box::new(move |()| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    });
    let pending_read = pending.service().get("chat-1").unwrap();
    assert!(pending_read.image_artifact_recovery_pending);
    assert!(!pending_read.image_artifact_recovery_unavailable);
    assert_eq!(pending_checks.load(Ordering::SeqCst), 2);

    let mut unavailable = Fixture::new();
    unavailable.display_images.unavailable = Some("store unavailable".to_owned());
    unavailable.display_images.has_pending = Box::new(|()| panic!("must not inspect an unavailable store"));
    let unavailable_read = unavailable.service().get("chat-1").unwrap();
    assert!(!unavailable_read.image_artifact_recovery_pending);
    assert!(unavailable_read.image_artifact_recovery_unavailable);
}

/// ts: shared chat deletion removes staged artifacts after the durable tombstone
#[test]
fn shared_chat_deletion_removes_staged_artifacts_after_the_durable_tombstone() {
    let events = log();
    let e = |name: &'static str| {
        let events = Arc::clone(&events);
        Box::new(move |()| {
            push(&events, name);
            Ok(())
        })
    };
    let mut fixture = Fixture::new();
    fixture.tool_outputs = Some(e("spills"));
    // Agent scratch state is removed only after the chat is durably gone.
    let scratch = Arc::clone(&events);
    fixture.forget_deleted_chat = Some(Box::new(move |chat_id| push(&scratch, format!("scratch:{chat_id}"))));
    // Queued snapshots of the chat's visuals stop before anything is removed.
    let snapshots = Arc::clone(&events);
    fixture.visual_snapshots = Some(Box::new(move |chat_id| push(&snapshots, format!("snapshots:{chat_id}"))));
    fixture.subagents.delete = e("tombstone");
    fixture.subagents.complete = e("complete");
    fixture.display_images.delete = e("artifacts");
    fixture.html.delete = e("html-artifacts");
    // MCP Apps the chat showed, and the context they gave the model, go with it.
    let apps = Arc::clone(&events);
    fixture.mcp_apps = Some(Box::new(move |chat_id| {
        push(&apps, format!("mcp-apps:{chat_id}"));
        Ok(())
    }));
    fixture.effects = e("effects");
    fixture.compaction = e("compaction");
    let removed = Arc::clone(&events);
    fixture.store = Box::new(FakeStore {
        remove: Some(Box::new(move |_| {
            push(&removed, "chat");
            Ok(())
        })),
        ..Default::default()
    });
    fixture.service().remove("chat-1", &no_options()).unwrap();
    assert_eq!(
        entries(&events),
        [
            "snapshots:chat-1",
            "tombstone",
            "spills",
            "artifacts",
            "html-artifacts",
            "mcp-apps:chat-1",
            "effects",
            "compaction",
            "chat",
            "complete",
            "scratch:chat-1"
        ]
    );
}

/// ts: shared chat deletion keeps admission closed while a durable delete is pending
#[test]
fn shared_chat_deletion_keeps_admission_closed_while_a_durable_delete_is_pending() {
    let events = log();
    let e = |name: &'static str| {
        let events = Arc::clone(&events);
        Box::new(move |()| {
            push(&events, name);
            Ok(())
        })
    };
    let mut fixture = Fixture::new();
    fixture.store = Box::new(failing_remove("disk failed"));
    fixture.subagents.delete = e("private-delete");
    fixture.subagents.complete = e("complete");
    fixture.subagents.pending = Box::new(|()| Ok(vec!["chat-1".to_owned()]));
    fixture.effects = e("effects-delete");
    fixture.compaction = e("compaction-delete");
    let scratch = Arc::clone(&events);
    fixture.forget_deleted_chat = Some(Box::new(move |_| push(&scratch, "scratch")));
    let finish = fixture.finish_deletion_calls();

    assert_err_contains(fixture.service().remove("chat-1", &no_options()), "disk failed");
    assert_eq!(entries(&events), ["private-delete", "effects-delete", "compaction-delete"]);
    assert_eq!(finish.load(Ordering::SeqCst), 0);
}

/// ts: a chat deletion keeps its fences closed until the deletion is durably complete
#[test]
fn a_chat_deletion_keeps_its_fences_closed_until_the_deletion_is_durably_complete() {
    let attachment_fence_opened = Arc::new(AtomicUsize::new(0));
    let closed_during_completion: Arc<Mutex<Vec<[usize; 2]>>> = Arc::default();
    let mut fixture = Fixture::new();
    fixture.attachments = Some(AttachmentFence { opened: Arc::clone(&attachment_fence_opened) });
    let finish = fixture.finish_deletion_calls();
    let (seen, finish_at, opened_at) =
        (Arc::clone(&closed_during_completion), Arc::clone(&finish), Arc::clone(&attachment_fence_opened));
    fixture.subagents.complete = Box::new(move |()| {
        seen.lock().unwrap().push([finish_at.load(Ordering::SeqCst), opened_at.load(Ordering::SeqCst)]);
        Ok(())
    });

    fixture.service().remove("chat-1", &no_options()).unwrap();

    assert_eq!(*closed_during_completion.lock().unwrap(), [[0, 0]]);
    assert_eq!(finish.load(Ordering::SeqCst), 1);
    assert_eq!(attachment_fence_opened.load(Ordering::SeqCst), 1);
}

/// ts: a chat deletion whose tombstone status cannot be read stays fenced for startup
#[test]
fn a_chat_deletion_whose_tombstone_status_cannot_be_read_stays_fenced_for_startup() {
    let restored = log();
    let events = log();
    let mut fixture = Fixture::new();
    fixture.subagents.delete = Box::new(|()| Err("V2 tombstone failed".to_owned()));
    fixture.subagents.pending = Box::new(|()| Err("status unreadable".to_owned()));
    fixture.follow_through = Some(FollowThrough { log: Arc::clone(&restored) });
    let finish = fixture.finish_deletion_calls();
    let sink = Arc::clone(&events);
    let roll_forward = move || push(&sink, "roll-forward");

    assert_err_contains(
        fixture.service().remove(
            "chat-1",
            &ChatMutationOptions { on_deletion_roll_forward: Some(&roll_forward), ..Default::default() },
        ),
        "subagent history",
    );
    assert_eq!(entries(&events), ["roll-forward"]);
    assert!(!entries(&restored).iter().any(|e| e.starts_with("restore:")));
    assert_eq!(finish.load(Ordering::SeqCst), 0);
}

/// ts: shared chat deletion publishes its roll-forward boundary before later cleanup can fail
#[test]
fn shared_chat_deletion_publishes_its_roll_forward_boundary_before_later_cleanup_can_fail() {
    let events = log();
    let mut fixture = Fixture::new();
    let (a, b, c) = (Arc::clone(&events), Arc::clone(&events), Arc::clone(&events));
    fixture.subagents.delete = Box::new(move |()| {
        push(&a, "tombstone");
        Ok(())
    });
    fixture.subagents.complete = Box::new(move |()| {
        push(&b, "complete");
        Ok(())
    });
    fixture.subagents.pending = Box::new(|()| Ok(vec!["chat-1".to_owned()]));
    fixture.effects = Box::new(move |()| {
        push(&c, "effects");
        Err("effects disk failed".to_owned())
    });
    let finish = fixture.finish_deletion_calls();
    let sink = Arc::clone(&events);
    let roll_forward = move || push(&sink, "roll-forward");

    assert_err_contains(
        fixture.service().remove(
            "chat-1",
            &ChatMutationOptions { on_deletion_roll_forward: Some(&roll_forward), ..Default::default() },
        ),
        "tool-effect history",
    );
    assert_eq!(entries(&events), ["tombstone", "roll-forward", "effects"]);
    assert_eq!(finish.load(Ordering::SeqCst), 0);
}

/// ts: a partial subagent tombstone failure still publishes the roll-forward boundary
#[test]
fn a_partial_subagent_tombstone_failure_still_publishes_the_roll_forward_boundary() {
    let events = log();
    let mut fixture = Fixture::new();
    let a = Arc::clone(&events);
    fixture.subagents.delete = Box::new(move |()| {
        push(&a, "v1-tombstone");
        Err("V2 tombstone failed".to_owned())
    });
    fixture.subagents.pending = Box::new(|()| Ok(vec!["chat-1".to_owned()]));
    let finish = fixture.finish_deletion_calls();
    let sink = Arc::clone(&events);
    let roll_forward = move || push(&sink, "roll-forward");

    assert_err_contains(
        fixture.service().remove(
            "chat-1",
            &ChatMutationOptions { on_deletion_roll_forward: Some(&roll_forward), ..Default::default() },
        ),
        "subagent history",
    );
    assert_eq!(entries(&events), ["v1-tombstone", "roll-forward"]);
    assert_eq!(finish.load(Ordering::SeqCst), 0);
}

/// ts: a chat deletion that fails before its durable tombstone hands the chat back to follow-through
#[test]
fn a_chat_deletion_that_fails_before_its_durable_tombstone_hands_the_chat_back_to_follow_through() {
    let events = log();
    let with_follow_through = |fixture: &mut Fixture| {
        fixture.follow_through = Some(FollowThrough { log: Arc::clone(&events) });
        let sink = Arc::clone(&events);
        fixture.release_chat_context = Some(Box::new(move |chat_id| push(&sink, format!("release:{chat_id}"))));
    };

    let mut failed = Fixture::new();
    with_follow_through(&mut failed);
    failed.subagents.delete = Box::new(|()| Err("disk failed".to_owned()));
    let failed_finish = failed.finish_deletion_calls();
    assert_err_contains(failed.service().remove("chat-1", &no_options()), "subagent history");
    assert_eq!(entries(&events), ["suppress:chat-1", "restore:chat-1"], "the retained chat keeps its context");
    assert_eq!(failed_finish.load(Ordering::SeqCst), 1, "admission reopens for the retained chat");

    events.lock().unwrap().clear();
    let mut pending = Fixture::new();
    with_follow_through(&mut pending);
    pending.subagents.delete = Box::new(|()| Err("V2 tombstone failed".to_owned()));
    pending.subagents.pending = Box::new(|()| Ok(vec!["chat-1".to_owned()]));
    assert_err_contains(pending.service().remove("chat-1", &no_options()), "subagent history");
    assert_eq!(
        entries(&events),
        ["suppress:chat-1", "release:chat-1"],
        "a pending durable delete keeps the chat's runs ignored and drops its context"
    );

    events.lock().unwrap().clear();
    let mut completed = Fixture::new();
    with_follow_through(&mut completed);
    completed.service().remove("chat-1", &no_options()).unwrap();
    assert_eq!(
        entries(&events),
        ["suppress:chat-1", "release:chat-1"],
        "a completed delete keeps the chat's runs ignored"
    );
}

/// ts: chat deletion checks a remote revision before cancellation or private-history changes
#[test]
fn chat_deletion_checks_a_remote_revision_before_cancellation_or_private_history_changes() {
    let effects = log();
    let mut fixture = Fixture::new();
    let cancel = Arc::clone(&effects);
    fixture.generation.on_cancel = Some(Box::new(move |_| push(&cancel, "cancel")));
    let subagents = Arc::clone(&effects);
    fixture.subagents.delete = Box::new(move |()| {
        push(&subagents, "subagents");
        Ok(())
    });
    let stale = |_: &Object| -> AppResult<()> { Err("stale revision".to_owned()) };
    assert_err_contains(
        fixture.service().remove("chat-1", &ChatMutationOptions { assert_current: Some(&stale), ..Default::default() }),
        "stale revision",
    );
    assert!(entries(&effects).is_empty());
}

/// ts: renderer rename and delete refuse feature-owned chats when asked to
#[test]
fn renderer_rename_and_delete_refuse_feature_owned_chats_when_asked_to() {
    let mut design_chat = chat("design-chat");
    design_chat.insert("owner", json!({ "kind": "design-project", "projectId": "project-1" }));
    let events = log();
    let mut fixture = Fixture::new();
    let (for_get, for_rename, for_remove) = (design_chat.clone(), design_chat.clone(), design_chat.clone());
    let (renamed, removed) = (Arc::clone(&events), Arc::clone(&events));
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |_| Ok(Some(for_get.clone())))),
        rename: Some(Box::new(move |assert_current| {
            assert_current(&for_rename)?;
            push(&renamed, "renamed");
            Ok(for_rename.clone())
        })),
        remove: Some(Box::new(move |assert_current| {
            assert_current(Some(&for_remove))?;
            push(&removed, "removed");
            Ok(())
        })),
        ..Default::default()
    });
    let deleting = Arc::clone(&events);
    fixture.generation.on_begin_deletion = Some(Box::new(move |id| push(&deleting, format!("deleting:{id}"))));
    let cancelled = Arc::clone(&events);
    fixture.generation.on_cancel = Some(Box::new(move |id| push(&cancelled, format!("cancelled:{id}"))));
    let application = fixture.service();
    let reject = ChatMutationOptions { reject_feature_owned: true, ..Default::default() };

    assert_err_contains(application.rename("design-chat", "Renamed", &reject), "belongs to another Aiden feature");
    assert_err_contains(application.remove("design-chat", &reject), "belongs to another Aiden feature");
    // A refused delete never marks the chat as deleting, cancels the owning run or reaches the store.
    assert!(entries(&events).is_empty());

    // Without the option the shared service keeps its existing behavior.
    application.rename("design-chat", "Renamed", &no_options()).unwrap();
    assert_eq!(entries(&events), ["renamed"]);
}

/// ts: a committed deletion offers the chat's workspace for release, and a failed release keeps the deletion
#[test]
fn a_committed_deletion_offers_the_chats_workspace_for_release_and_a_failed_release_keeps_the_deletion() {
    let released = log();
    let mut fixture = Fixture::new();
    let sink = Arc::clone(&released);
    fixture.after_chat_removed = Some(Box::new(move |workspace_id| {
        push(&sink, workspace_id);
        Err("trash unavailable".to_owned())
    }));
    let finish = fixture.finish_deletion_calls();
    fixture.service().remove("chat-1", &no_options()).unwrap();
    assert_eq!(entries(&released), ["workspace-1"]);
    assert_eq!(finish.load(Ordering::SeqCst), 1);

    let mut uncommitted = Fixture::new();
    let late = Arc::clone(&released);
    uncommitted.after_chat_removed = Some(Box::new(move |workspace_id| {
        push(&late, format!("late:{workspace_id}"));
        Ok(())
    }));
    uncommitted.store = Box::new(failing_remove("disk failed"));
    assert_err_contains(uncommitted.service().remove("chat-1", &no_options()), "disk failed");
    assert_eq!(entries(&released), ["workspace-1"], "nothing is released for a deletion that did not commit");
}

struct FailingInboxStore;

impl ChatInboxStateStore for FailingInboxStore {
    fn remove(&self, _chat_id: &str) -> AppResult<()> {
        Err("disk full".to_owned())
    }
}

struct PendingDeletions {
    completed: Log,
}

impl ChatDeletionJournal for PendingDeletions {
    fn complete_chat_deletion(&self, chat_id: &str) -> AppResult<()> {
        push(&self.completed, chat_id);
        Ok(())
    }
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        Ok(vec!["chat-gone".to_owned()])
    }
}

fn triage_keys(triage: &ChatTriageStore) -> Vec<String> {
    triage.snapshot().unwrap().chats.into_iter().map(|(id, _)| id).collect()
}

/// ts: a delete rolled forward at startup clears the chat's Inbox state, even when one store fails
#[test]
fn a_delete_rolled_forward_at_startup_clears_the_chats_inbox_state_even_when_one_store_fails() {
    let root = Scratch::new("aiden-chat-app-inbox-");
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(1_000));
    let triage = ChatTriageStore::new(root.path(), Some(Arc::clone(&clock)), None);
    let read_markers = ChatReadMarkerStore::new(root.path(), Some(clock), None);
    triage
        .set(
            "chat-gone",
            &TriagePatch { pinned: Some(true), snooze_until: Some(Some(60_000.0)), ..Default::default() },
            None,
        )
        .unwrap();
    triage.set("chat-kept", &TriagePatch { pinned: Some(true), ..Default::default() }, None).unwrap();
    read_markers.mark_read("chat-gone", 900.0, None).unwrap();

    let completed = log();
    let no_log = |_: &str, _: &str, _: &str| {};
    reconcile_pending_chat_deletions(&PendingDeletions { completed: Arc::clone(&completed) }, |chat_id| {
        forget_chat_inbox_state(
            ChatInboxStateStores { read_markers: Some(&read_markers), triage: Some(&triage) },
            chat_id,
            &no_log,
        );
        Ok(())
    })
    .unwrap();

    assert_eq!(entries(&completed), ["chat-gone"]);
    assert_eq!(triage_keys(&triage), ["chat-kept"]);
    assert!(!read_markers.snapshot().unwrap().read_through.iter().any(|(id, _)| id == "chat-gone"));

    // A read-marker store that cannot write still lets the triage go, and the roll-forward still
    // completes: the failure is logged, never thrown.
    triage.set("chat-gone-2", &TriagePatch { done: Some(true), ..Default::default() }, None).unwrap();
    let logged = log();
    let sink = Arc::clone(&logged);
    let log_error = move |_: &str, message: &str, _: &str| push(&sink, message);
    forget_chat_inbox_state(
        ChatInboxStateStores { read_markers: Some(&FailingInboxStore), triage: Some(&triage) },
        "chat-gone-2",
        &log_error,
    );
    assert_eq!(triage_keys(&triage), ["chat-kept"]);
    assert_eq!(entries(&logged).len(), 1);
    triage.dispose();
}

/// ts: a created chat counts once with its workspace kind, and a refused create counts nothing
#[test]
fn a_created_chat_counts_once_with_its_workspace_kind_and_a_refused_create_counts_nothing() {
    let fixture = Fixture::new();
    let sent = Arc::clone(&fixture.analytics);
    let application = fixture.service();
    application.create(&create_input("workspace-1", "Chat"), Owner::new(), &ChatCreateOptions::default()).unwrap();
    assert_eq!(*sent.lock().unwrap(), [("chat_created".to_owned(), obj(json!({ "workspace_kind": "folder" })))]);

    // A chat an outside MCP app made is created, but not counted.
    let uncounted = application
        .create(
            &create_input("workspace-1", "Chat"),
            Owner::new(),
            &ChatCreateOptions { skip_analytics: true, ..Default::default() },
        )
        .unwrap();
    assert!(uncounted.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty()));
    assert_eq!(sent.lock().unwrap().len(), 1);

    let stale = Owner::new();
    stale.invalidate();
    assert!(application.create(&create_input("workspace-1", "Chat"), stale, &ChatCreateOptions::default()).is_err());
    assert_eq!(sent.lock().unwrap().len(), 1);
}

/// ts: promoteEphemeral reports floating_chat_promoted only when the chat was actually ephemeral
#[test]
fn promote_ephemeral_reports_floating_chat_promoted_only_when_the_chat_was_actually_ephemeral() {
    let ephemeral_flag = Arc::new(AtomicBool::new(true));
    let mut fixture = Fixture::new();
    let flag = Arc::clone(&ephemeral_flag);
    fixture.store = Box::new(FakeStore {
        promote: Some(Box::new(move |chat_id, assert_allowed| {
            let mut current = obj(json!({
                "id": chat_id, "workspaceId": "nows-1", "title": "Temp", "providerId": "anthropic",
                "model": "claude-sonnet-4-5", "messages": [], "createdAt": 1, "updatedAt": 1
            }));
            if flag.load(Ordering::SeqCst) {
                current.insert("ephemeral", true.into());
            }
            assert_allowed(&current)?;
            flag.store(false, Ordering::SeqCst);
            current.remove("ephemeral");
            Ok(current)
        })),
        ..Default::default()
    });
    let sent = Arc::clone(&fixture.analytics);
    let application = fixture.service();

    application.promote_ephemeral("chat-ephem-1", &no_options()).unwrap();
    assert_eq!(*sent.lock().unwrap(), [("floating_chat_promoted".to_owned(), obj(json!({ "target": "chats" })))]);

    // A duplicate call on an already-promoted (non-ephemeral) chat must not double-count.
    application.promote_ephemeral("chat-ephem-1", &no_options()).unwrap();
    assert_eq!(sent.lock().unwrap().len(), 1);
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn first_attachment(chat: &Object) -> Object {
    let message = chat.get("messages").and_then(Value::as_array).unwrap()[0].as_object().unwrap();
    message.get("attachments").and_then(Value::as_array).unwrap()[0].as_object().cloned().unwrap()
}

/// ts: application metadata, model selection and workspace lifecycle methods read zero stored image files
#[test]
fn application_metadata_model_selection_and_workspace_lifecycle_methods_read_zero_stored_image_files() {
    use base64::Engine;
    let root = Scratch::new("aiden-chat-app-images-");
    let chats_dir = root.join("chats");
    let scratch_dir = root.join("scratch-source");
    let workspace_dir = root.join("workspace-target");
    for dir in [&chats_dir, &scratch_dir, &workspace_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let image_reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&image_reads);
    let images = Arc::new(ChatImageStore::new(&chats_dir, None, None).with_read_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    let chat_store = ChatStore::new(&chats_dir, ChatStoreOptions { images: Some(images), ..Default::default() });

    let png_len = base64::engine::general_purpose::STANDARD.decode(PNG).unwrap().len();
    let empty_chat = chat_store
        .create(aiden_chats::NewChat {
            id: None,
            title: Some("Empty".to_owned()),
            workspace_id: Some("nows-source".to_owned()),
            bot_id: None,
            owner: None,
            started_by: None,
            ephemeral: false,
            provider_id: None,
            model: None,
            assert_current: None,
        })
        .unwrap();
    let no_fence = || Ok(());
    let image_chat = chat_store
        .create_with_first_message(FirstMessageChat {
            id: "image-chat-app-1".to_owned(),
            title: Some("Draft with screenshot".to_owned()),
            workspace_id: "nows-source".to_owned(),
            ephemeral: false,
            provider_id: None,
            model: None,
            thinking_level: None,
            turn_id: "turn-app-1".to_owned(),
            fingerprint: "fp-app-1".to_owned(),
            message: json!({
                "id": "msg-app-1",
                "content": "Move this project chat into the workspace",
                "attachments": [{
                    "id": "shot-1", "name": "shot-1.png", "mimeType": "image/png", "kind": "image",
                    "size": png_len, "data": PNG
                }]
            }),
            assert_current: &no_fence,
        })
        .unwrap();

    let target_workspace = obj(json!({
        "id": "workspace-target", "name": "Target", "folderPath": workspace_dir.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let no_workspace_source = obj(json!({
        "id": "nows-source", "name": "No workspace", "folderPath": scratch_dir.to_string_lossy(),
        "noWorkspace": true, "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));

    let mut fixture = Fixture::new();
    fixture.store = Box::new(chat_store);
    fixture.workspaces = Box::new(move |id| match id {
        "workspace-target" => Some(target_workspace.clone()),
        "nows-source" => Some(no_workspace_source.clone()),
        _ => None,
    });
    fixture.gate = Box::new(GateRef(Arc::new(MutationGate::default())));
    let application = fixture.service();

    let empty_id = empty_chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let image_id = image_chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    application.move_empty_to_workspace(&empty_id, "workspace-target", &no_options()).unwrap();
    let loaded = application.get(&image_id).unwrap().chat.unwrap();
    assert!(first_attachment(&loaded).get("url").and_then(Value::as_str).is_some_and(|url| !url.is_empty()));
    assert_eq!(first_attachment(&loaded).get("data"), None);

    let model_updated = application
        .set_model_selection(&image_id, "anthropic", "claude-sonnet-4-5", &no_options(), Some(Some("high")))
        .unwrap();
    assert!(first_attachment(&model_updated).get("url").and_then(Value::as_str).is_some_and(|url| !url.is_empty()));
    assert_eq!(first_attachment(&model_updated).get("data"), None);

    let inspection = application.inspect_attach_files(&image_id).unwrap();
    assert_eq!(
        inspection,
        InspectAttachFilesResult { has_files: false, total_bytes: 0, truncated: false, entries: Vec::new() }
    );

    let attached = application
        .attach_to_workspace(
            &image_id,
            &AttachTarget::Workspace("workspace-target".to_owned()),
            &AttachOptions::default(),
        )
        .unwrap();
    assert_eq!(attached.chat.get("workspaceId").and_then(Value::as_str), Some("workspace-target"));
    assert_eq!(first_attachment(&attached.chat).get("data"), None);

    application.remove(&image_id, &no_options()).unwrap();
    assert_eq!(
        image_reads.load(Ordering::SeqCst),
        0,
        "no application metadata or workspace lifecycle call reads stored image bytes"
    );
}

// ---------------------------------------------------------------------------
// Design-mode hooks, canvas cleanup/recovery, grants, consent & refused-edits
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestCanvasPage {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    named_for: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestCanvasFrame {
    id: String,
    page_id: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestCanvasComment {
    id: String,
    chat_id: String,
    page_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestCanvasDoc {
    revision: u64,
    pages: Vec<TestCanvasPage>,
    chat_pages: HashMap<String, String>,
    frames: Vec<TestCanvasFrame>,
    comments: Vec<TestCanvasComment>,
}

impl Default for TestCanvasDoc {
    fn default() -> Self {
        Self {
            revision: 0,
            pages: vec![TestCanvasPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None }],
            chat_pages: HashMap::new(),
            frames: Vec::new(),
            comments: Vec::new(),
        }
    }
}

/// File-backed design canvas store used by the chat-application parity tests (writes `<ws>.json`
/// only when a document actually changes; never creates a file for a workspace without a canvas).
struct TestCanvasStore {
    root: std::path::PathBuf,
    lock: Mutex<()>,
}

impl TestCanvasStore {
    fn new(root: impl Into<std::path::PathBuf>) -> Arc<Self> {
        Arc::new(Self { root: root.into(), lock: Mutex::new(()) })
    }

    fn path_for(&self, workspace_id: &str) -> std::path::PathBuf {
        self.root.join(format!("{workspace_id}.json"))
    }

    fn read_unlocked(&self, workspace_id: &str) -> TestCanvasDoc {
        let path = self.path_for(workspace_id);
        match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => TestCanvasDoc::default(),
            Err(err) => panic!("failed reading canvas {}: {err}", path.display()),
        }
    }

    fn write_unlocked(&self, workspace_id: &str, doc: &TestCanvasDoc) {
        std::fs::create_dir_all(&self.root).unwrap();
        let raw = serde_json::to_string(doc).unwrap();
        std::fs::write(self.path_for(workspace_id), raw).unwrap();
    }

    fn get(&self, workspace_id: &str) -> TestCanvasDoc {
        let _guard = self.lock.lock().unwrap();
        self.read_unlocked(workspace_id)
    }

    fn save(&self, workspace_id: &str, mut doc: TestCanvasDoc, expected_revision: u64) -> TestCanvasDoc {
        let _guard = self.lock.lock().unwrap();
        let current = self.read_unlocked(workspace_id);
        assert_eq!(current.revision, expected_revision, "unexpected canvas revision");
        doc.revision = current.revision + 1;
        self.write_unlocked(workspace_id, &doc);
        doc
    }

    fn update(&self, workspace_id: &str, mutate: impl FnOnce(TestCanvasDoc) -> TestCanvasDoc) -> TestCanvasDoc {
        let _guard = self.lock.lock().unwrap();
        let current = self.read_unlocked(workspace_id);
        let mut next = mutate(current.clone());
        if next == current {
            return current;
        }
        next.revision = current.revision + 1;
        self.write_unlocked(workspace_id, &next);
        next
    }

    fn workspace_ids(&self) -> Vec<String> {
        let _guard = self.lock.lock().unwrap();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.strip_suffix(".json").map(str::to_owned)
            })
            .collect();
        ids.sort();
        ids
    }
}

#[derive(Default)]
struct TestCanvasViews {
    views: Mutex<HashMap<(String, String), String>>,
}

impl TestCanvasViews {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn report(&self, chat_id: &str, workspace_id: &str, page_id: &str) {
        self.views.lock().unwrap().insert((chat_id.to_owned(), workspace_id.to_owned()), page_id.to_owned());
    }

    fn get(&self, chat_id: &str, workspace_id: &str) -> Option<String> {
        self.views.lock().unwrap().get(&(chat_id.to_owned(), workspace_id.to_owned())).cloned()
    }

    fn forget(&self, chat_id: &str, workspace_id: &str) {
        self.views.lock().unwrap().remove(&(chat_id.to_owned(), workspace_id.to_owned()));
    }
}

/// Faithful port of `createDesignChatCleanup` (`main/services/design-canvas/cleanup.ts`) over
/// `TestCanvasStore` + `TestCanvasViews`.
struct TestDesignChatCleanup {
    store: Arc<TestCanvasStore>,
    views: Arc<TestCanvasViews>,
}

impl TestDesignChatCleanup {
    fn new(store: Arc<TestCanvasStore>, views: Arc<TestCanvasViews>) -> Self {
        Self { store, views }
    }
}

impl DesignChatCleanup for TestDesignChatCleanup {
    fn forget_chat(&self, chat_id: &str, workspace_id: &str, scope: DesignChatCleanupScope) -> AppResult<()> {
        self.store.update(workspace_id, |mut doc| {
            let made_pages: Vec<String> = doc
                .pages
                .iter()
                .filter(|page| page.named_for.as_deref() == Some(chat_id))
                .map(|page| page.id.clone())
                .collect();
            doc.comments.retain(|comment| comment.chat_id != chat_id);
            if matches!(scope, DesignChatCleanupScope::All | DesignChatCleanupScope::Move) {
                doc.chat_pages.remove(chat_id);
                for page in &mut doc.pages {
                    if page.named_for.as_deref() == Some(chat_id) {
                        page.named_for = None;
                    }
                }
                doc.frames.retain(|frame| !(frame.kind == "artifact" && frame.chat_id.as_deref() == Some(chat_id)));
            }
            if scope == DesignChatCleanupScope::Move {
                for page_id in made_pages {
                    let has_frames = doc.frames.iter().any(|frame| frame.page_id == page_id);
                    let has_comments = doc.comments.iter().any(|comment| comment.page_id == page_id);
                    let has_claims = doc.chat_pages.values().any(|claimed| claimed == &page_id);
                    if !has_frames && !has_comments && !has_claims && doc.pages.len() > 1 {
                        doc.pages.retain(|page| page.id != page_id);
                    }
                }
            }
            doc
        });
        self.views.forget(chat_id, workspace_id);
        Ok(())
    }
}

type CleanupHook = Box<dyn Fn(&str, &str, DesignChatCleanupScope) -> AppResult<()> + Send + Sync>;
type CarryHook = Box<dyn Fn(&DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> + Send + Sync>;
type EntryHook = Box<dyn Fn(&Object, &str) -> AppResult<()> + Send + Sync>;

struct FnDesignCleanup(CleanupHook);

impl DesignChatCleanup for FnDesignCleanup {
    fn forget_chat(&self, chat_id: &str, workspace_id: &str, scope: DesignChatCleanupScope) -> AppResult<()> {
        (self.0)(chat_id, workspace_id, scope)
    }
}

struct FnDesignCarry(CarryHook);

impl DesignCanvasCarry for FnDesignCarry {
    fn carry(&self, input: &DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> {
        (self.0)(input)
    }
}

struct FnDesignPagesOnEntry(EntryHook);

impl DesignPagesOnEntry for FnDesignPagesOnEntry {
    fn on_entry(&self, chat: &Object, workspace_root: &str) -> AppResult<()> {
        (self.0)(chat, workspace_root)
    }
}

/// Faithful in-memory grant registry matching `DesignGrantRegistry`.
#[derive(Default)]
struct TestGrantRegistry {
    next_id: AtomicUsize,
    by_grant: Mutex<HashMap<String, (String, String)>>,
    by_chat: Mutex<HashMap<String, String>>,
}

impl TestGrantRegistry {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn issue(&self, chat_id: &str, workspace_root: &str) -> String {
        let mut by_grant = self.by_grant.lock().unwrap();
        let mut by_chat = self.by_chat.lock().unwrap();
        if let Some(existing) = by_chat.get(chat_id) {
            if by_grant.get(existing).is_some_and(|(_, root)| root == workspace_root) {
                return existing.clone();
            }
            by_grant.remove(existing);
        }
        let token = format!("grant-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        by_grant.insert(token.clone(), (chat_id.to_owned(), workspace_root.to_owned()));
        by_chat.insert(chat_id.to_owned(), token.clone());
        token
    }

    fn resolve(&self, token: &str) -> Option<(String, String)> {
        self.by_grant.lock().unwrap().get(token).cloned()
    }

    fn revoke_chat(&self, chat_id: &str) {
        let mut by_grant = self.by_grant.lock().unwrap();
        let mut by_chat = self.by_chat.lock().unwrap();
        if let Some(grant) = by_chat.remove(chat_id) {
            by_grant.remove(&grant);
        }
    }
}

/// Faithful consent-decline tracker matching `DesignModeConsent`.
#[derive(Default)]
struct TestDesignModeConsent {
    next_id: AtomicUsize,
    declined: Mutex<HashSet<String>>,
    cards: Mutex<Vec<String>>,
}

impl TestDesignModeConsent {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn request(&self, chat_id: &str, aborted: bool) -> &'static str {
        if self.declined.lock().unwrap().contains(chat_id) {
            return "declined";
        }
        let request_id = format!("req-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        self.cards.lock().unwrap().push(request_id);
        if aborted { "unavailable" } else { "pending" }
    }

    fn answer_decline(&self, chat_id: &str) -> &'static str {
        self.declined.lock().unwrap().insert(chat_id.to_owned());
        "declined"
    }

    fn forget_decline(&self, chat_id: &str) {
        self.declined.lock().unwrap().remove(chat_id);
    }

    fn card_count(&self) -> usize {
        self.cards.lock().unwrap().len()
    }
}

fn shared_canvas_with_comments() -> TestCanvasDoc {
    TestCanvasDoc {
        comments: ["chat-1", "chat-2"]
            .into_iter()
            .map(|chat_id| TestCanvasComment {
                id: format!("from-{chat_id}"),
                chat_id: chat_id.to_owned(),
                page_id: "page-1".to_owned(),
            })
            .collect(),
        ..Default::default()
    }
}

fn seed_chat_on_canvas(store: &TestCanvasStore) {
    store.update("workspace-1", |mut doc| {
        doc.pages = vec![
            TestCanvasPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            TestCanvasPage { id: "page-2".to_owned(), name: "Chat".to_owned(), named_for: Some("chat-1".to_owned()) },
        ];
        doc.chat_pages =
            HashMap::from([("chat-1".to_owned(), "page-2".to_owned()), ("chat-2".to_owned(), "page-1".to_owned())]);
        doc.frames = vec![
            TestCanvasFrame {
                id: "art-1".to_owned(),
                page_id: "page-2".to_owned(),
                kind: "artifact".to_owned(),
                chat_id: Some("chat-1".to_owned()),
            },
            TestCanvasFrame {
                id: "art-2".to_owned(),
                page_id: "page-1".to_owned(),
                kind: "artifact".to_owned(),
                chat_id: Some("chat-2".to_owned()),
            },
            TestCanvasFrame {
                id: "note-1".to_owned(),
                page_id: "page-2".to_owned(),
                kind: "note".to_owned(),
                chat_id: Some("chat-1".to_owned()),
            },
        ];
        doc
    });
}

fn assert_chat_one_forgotten(after: &TestCanvasDoc) {
    assert_eq!(after.chat_pages, HashMap::from([("chat-2".to_owned(), "page-1".to_owned())]));
    assert_eq!(
        after.pages,
        vec![
            TestCanvasPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            TestCanvasPage { id: "page-2".to_owned(), name: "Chat".to_owned(), named_for: None },
        ],
        "the page stays, no longer following the chat"
    );
    let frame_ids: Vec<&str> = after.frames.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(frame_ids, ["art-2", "note-1"]);
}

fn folder_workspace() -> Object {
    obj(json!({
        "id": "workspace-1",
        "name": "Workspace",
        "folderPath": "/work/site",
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 1
    }))
}

fn toggling_design_store() -> FakeStore {
    let design_mode = Arc::new(AtomicBool::new(false));
    FakeStore {
        set_design_mode: Some(Box::new(move |id, enabled, assert_current| {
            let mut current = chat_in(id, "workspace-1");
            if design_mode.load(Ordering::SeqCst) {
                current.insert("designMode", true.into());
            }
            assert_current(&current)?;
            design_mode.store(enabled, Ordering::SeqCst);
            if enabled {
                current.insert("designMode", true.into());
            } else {
                current.remove("designMode");
            }
            Ok(current)
        })),
        ..Default::default()
    }
}

/// ts: deleting a chat keeps its workspace's canvas, dropping only the chat's comments and view; a cleanup that fails keeps the chat
#[test]
fn deleting_a_chat_keeps_its_workspaces_canvas_dropping_only_the_chats_comments_and_view_a_cleanup_that_fails_keeps_the_chat()
 {
    let root = Scratch::new("aiden-chat-delete-canvas-");
    let store = TestCanvasStore::new(root.join("canvases"));
    let views = TestCanvasViews::new();
    store.save("workspace-1", shared_canvas_with_comments(), 0);
    views.report("chat-1", "workspace-1", "page-1");
    views.report("chat-2", "workspace-1", "page-1");

    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup = Some(Box::new(TestDesignChatCleanup::new(Arc::clone(&store), Arc::clone(&views))));
    fixture.service().remove("chat-1", &no_options()).unwrap();

    let after = store.get("workspace-1");
    let comment_ids: Vec<&str> = after.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, ["from-chat-2"], "the other chat's comment stays");
    assert_eq!(views.get("chat-1", "workspace-1"), None);
    assert!(views.get("chat-2", "workspace-1").is_some());

    let removed = Arc::new(AtomicBool::new(false));
    let removed_flag = Arc::clone(&removed);
    let mut failing = Fixture::new();
    failing.design_canvas_cleanup = Some(Box::new(FnDesignCleanup(Box::new(|_, _, _| Err("disk failed".to_owned())))));
    failing.store = Box::new(FakeStore {
        remove: Some(Box::new(move |_| {
            removed_flag.store(true, Ordering::SeqCst);
            Ok(())
        })),
        ..Default::default()
    });
    assert_err_contains(failing.service().remove("chat-2", &no_options()), "design canvas");
    assert!(!removed.load(Ordering::SeqCst));
}

/// ts: a chat's design grant ends when design mode turns off, the chat moves or the chat is deleted
#[test]
fn a_chats_design_grant_ends_when_design_mode_turns_off_the_chat_moves_or_the_chat_is_deleted() {
    let grants = TestGrantRegistry::new();
    let grants_hook = Arc::clone(&grants);
    let mut fixture = Fixture::new();
    fixture.revoke_design_grant = Some(Box::new(move |chat_id| grants_hook.revoke_chat(chat_id)));
    let service = fixture.service();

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

/// ts: turning design mode off clears the chat's style watches
#[test]
fn turning_design_mode_off_clears_the_chats_style_watches() {
    let cleared = log();
    let sink = Arc::clone(&cleared);
    let mut fixture = Fixture::new();
    fixture.clear_design_styles_watch = Some(Box::new(move |chat_id| push(&sink, chat_id)));
    let service = fixture.service();

    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    assert!(entries(&cleared).is_empty(), "turning it on keeps them");
    service.set_design_mode("chat-1", false, &SetDesignModeOptions::default()).unwrap();
    assert_eq!(entries(&cleared), ["chat-1"]);
}

/// ts: deleting a chat and moving it to another workspace clear its style watches, and no other chat's
#[test]
fn deleting_a_chat_and_moving_it_to_another_workspace_clear_its_style_watches_and_no_other_chats() {
    let cleared = log();
    let sink = Arc::clone(&cleared);
    let mut fixture = Fixture::new();
    fixture.clear_design_styles_watch = Some(Box::new(move |chat_id| push(&sink, chat_id)));
    let service = fixture.service();

    service.move_empty_to_workspace("chat-2", "workspace-1", &no_options()).unwrap();
    let moved_unique: HashSet<String> = entries(&cleared).into_iter().collect();
    assert_eq!(moved_unique, HashSet::from(["chat-2".to_owned()]));

    cleared.lock().unwrap().clear();
    service.remove("chat-3", &no_options()).unwrap();
    let removed_unique: HashSet<String> = entries(&cleared).into_iter().collect();
    assert_eq!(removed_unique, HashSet::from(["chat-3".to_owned()]));
}

/// ts: moving an empty chat clears its view and comments on the old workspace's canvas, and a failure there does not stop the move
#[test]
fn moving_an_empty_chat_clears_its_view_and_comments_on_the_old_workspaces_canvas_and_a_failure_there_does_not_stop_the_move()
 {
    let forgotten: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let sink = Arc::clone(&forgotten);
    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup = Some(Box::new(FnDesignCleanup(Box::new(move |chat_id, workspace_id, _| {
        sink.lock().unwrap().push((chat_id.to_owned(), workspace_id.to_owned()));
        Ok(())
    }))));
    fixture.service().move_empty_to_workspace("chat-2", "workspace-1", &no_options()).unwrap();
    assert_eq!(*forgotten.lock().unwrap(), [("chat-2".to_owned(), "workspace-1".to_owned())]);

    let mut failing = Fixture::new();
    failing.design_canvas_cleanup = Some(Box::new(FnDesignCleanup(Box::new(|_, _, _| Err("disk failed".to_owned())))));
    let moved = failing.service().move_empty_to_workspace("chat-2", "workspace-1", &no_options()).unwrap();
    assert_eq!(moved.get("id").and_then(Value::as_str), Some("chat-2"));
}

/// ts: after a Not now, Aiden may ask about design mode again only once the person has opened it themselves
#[test]
fn after_a_not_now_aiden_may_ask_about_design_mode_again_only_once_the_person_has_opened_it_themselves() {
    let consent = TestDesignModeConsent::new();
    let consent_hook = Arc::clone(&consent);
    let mut fixture = Fixture::new();
    fixture.forget_design_mode_decline = Some(Box::new(move |chat_id| consent_hook.forget_decline(chat_id)));
    let service = fixture.service();

    assert_eq!(consent.request("chat-1", false), "pending");
    assert_eq!(consent.answer_decline("chat-1"), "declined");
    service.set_design_mode("chat-1", false, &SetDesignModeOptions::default()).unwrap();
    assert_eq!(consent.request("chat-1", false), "declined", "turning it off is not opening it");

    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    let again = consent.request("chat-1", true);
    assert_eq!(consent.card_count(), 2, "a new card once the person opened design mode");
    assert_eq!(again, "unavailable");
}

/// ts: turning design mode on hands the chat and its folder to the canvas once, and a failure there never fails the switch
#[test]
fn turning_design_mode_on_hands_the_chat_and_its_folder_to_the_canvas_once_and_a_failure_there_never_fails_the_switch()
{
    let recorded: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let (entry_tx, entry_rx) = mpsc::channel::<()>();
    let entry_tx = Mutex::new(entry_tx);
    let sink = Arc::clone(&recorded);
    let mut fixture = Fixture::new();
    fixture.workspaces = Box::new(|id| (id == "workspace-1").then(folder_workspace));
    fixture.store = Box::new(toggling_design_store());
    fixture.design_pages_on_entry = Some(Box::new(FnDesignPagesOnEntry(Box::new(move |entered, workspace_root| {
        let chat_id = entered.get("id").and_then(Value::as_str).unwrap().to_owned();
        sink.lock().unwrap().push((chat_id, workspace_root.to_owned()));
        entry_tx.lock().unwrap().send(()).ok();
        Ok(())
    }))));
    let service = fixture.service();
    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    service.set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    service.set_design_mode("chat-1", false, &SetDesignModeOptions::default()).unwrap();
    entry_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(entry_rx.recv_timeout(Duration::from_millis(30)).is_err(), "entry must run only once");
    assert_eq!(*recorded.lock().unwrap(), [("chat-1".to_owned(), "/work/site".to_owned())]);

    let logged = log();
    let logged_sink = Arc::clone(&logged);
    let (logged_tx, logged_rx) = mpsc::channel::<()>();
    let logged_tx = Mutex::new(logged_tx);
    let mut failing = Fixture::new();
    failing.workspaces = Box::new(|id| (id == "workspace-1").then(folder_workspace));
    failing.store = Box::new(toggling_design_store());
    failing.design_pages_on_entry =
        Some(Box::new(FnDesignPagesOnEntry(Box::new(|_, _| Err("disk failed".to_owned())))));
    failing.log_error = Some(Box::new(move |_, message, _| {
        push(&logged_sink, message);
        logged_tx.lock().unwrap().send(()).ok();
    }));
    let turned_on = failing.service().set_design_mode("chat-1", true, &SetDesignModeOptions::default()).unwrap();
    assert_eq!(turned_on.get("designMode"), Some(&Value::Bool(true)));
    logged_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(entries(&logged).len(), 1);
}

/// ts: entering design mode from Aiden's card answers only once entry has claimed the chat's page, and a failed entry is logged
#[test]
fn entering_design_mode_from_aidens_card_answers_only_once_entry_has_claimed_the_chats_page_and_a_failed_entry_is_logged()
 {
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let entered_tx = Mutex::new(entered_tx);
    let release_rx = Mutex::new(release_rx);
    let logged = log();
    let finished = log();
    let fail_entry = Arc::new(AtomicBool::new(false));

    let logged_sink = Arc::clone(&logged);
    let finished_sink = Arc::clone(&finished);
    let fail_flag = Arc::clone(&fail_entry);
    let mut fixture = Fixture::new();
    fixture.workspaces = Box::new(|id| (id == "workspace-1").then(folder_workspace));
    fixture.store = Box::new(FakeStore {
        set_design_mode: Some(Box::new(|id, enabled, assert_current| {
            let mut current = chat_in(id, "workspace-1");
            assert_current(&current)?;
            if enabled {
                current.insert("designMode", true.into());
            }
            Ok(current)
        })),
        ..Default::default()
    });
    fixture.design_pages_on_entry = Some(Box::new(FnDesignPagesOnEntry(Box::new(move |entered, _| {
        if fail_flag.load(Ordering::SeqCst) {
            return Err("disk failed".to_owned());
        }
        let id = entered.get("id").and_then(Value::as_str).unwrap().to_owned();
        if id == "chat-1" {
            entered_tx.lock().unwrap().send(()).ok();
            release_rx.lock().unwrap().recv().unwrap();
        }
        push(&finished_sink, id);
        Ok(())
    }))));
    fixture.log_error = Some(Box::new(move |_, message, _| push(&logged_sink, message)));
    let service = fixture.service();

    let (done_tx, done_rx) = mpsc::channel::<AppResult<Object>>();
    let worker = {
        let service = service.clone();
        std::thread::spawn(move || {
            let res = service.set_design_mode(
                "chat-1",
                true,
                &SetDesignModeOptions { await_entry: true, ..Default::default() },
            );
            done_tx.send(res).ok();
        })
    };
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(30)).is_err(), "the answer waits for entry");
    release_tx.send(()).unwrap();
    let switched = done_rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    worker.join().unwrap();
    assert_eq!(switched.get("designMode"), Some(&Value::Bool(true)));
    assert_eq!(entries(&finished), ["chat-1"], "entry had finished when the switch answered");

    // A failed entry is logged; the switch still answers.
    fail_entry.store(true, Ordering::SeqCst);
    let failed = service
        .set_design_mode("chat-3", true, &SetDesignModeOptions { await_entry: true, ..Default::default() })
        .unwrap();
    assert_eq!(failed.get("designMode"), Some(&Value::Bool(true)));
    assert_eq!(entries(&logged).len(), 1);
}

/// ts: a canvas save or grant that lands while the chat is being deleted does not bring back its comments or outlive it
#[test]
fn a_canvas_save_or_grant_that_lands_while_the_chat_is_being_deleted_does_not_bring_back_its_comments_or_outlive_it() {
    let root = Scratch::new("aiden-chat-delete-race-");
    let store = TestCanvasStore::new(root.path());
    let grants = TestGrantRegistry::new();
    let late_grant: Arc<Mutex<String>> = Arc::default();

    let store_in_remove = Arc::clone(&store);
    let grants_in_remove = Arc::clone(&grants);
    let late_grant_sink = Arc::clone(&late_grant);
    let grants_revoke = Arc::clone(&grants);
    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup =
        Some(Box::new(TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new())));
    fixture.revoke_design_grant = Some(Box::new(move |chat_id| grants_revoke.revoke_chat(chat_id)));
    fixture.store = Box::new(FakeStore {
        // The chat still exists until remove commits, so in-flight IPC passes its checks.
        remove: Some(Box::new(move |_| {
            let current = store_in_remove.get("workspace-1");
            store_in_remove.save("workspace-1", shared_canvas_with_comments(), current.revision);
            *late_grant_sink.lock().unwrap() = grants_in_remove.issue("chat-1", "/work/site");
            Ok(())
        })),
        ..Default::default()
    });
    fixture.service().remove("chat-1", &no_options()).unwrap();

    let after = store.get("workspace-1");
    let comment_ids: Vec<&str> = after.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(comment_ids, ["from-chat-2"]);
    assert_eq!(grants.resolve(&late_grant.lock().unwrap()), None);
}

/// ts: deleting a chat whose workspace has no canvas writes no canvas file
#[test]
fn deleting_a_chat_whose_workspace_has_no_canvas_writes_no_canvas_file() {
    let root = Scratch::new("aiden-chat-delete-nocanvas-");
    let store = TestCanvasStore::new(root.path());
    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup = Some(Box::new(TestDesignChatCleanup::new(store, TestCanvasViews::new())));
    fixture.service().remove("chat-1", &no_options()).unwrap();
    let json_files: Vec<String> = std::fs::read_dir(root.path())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    assert!(json_files.is_empty());
}

/// ts: deleting a chat drops its claim, its named-for mark and its artifact frames, and keeps the page, its notes and other chats' frames and claims
#[test]
fn deleting_a_chat_drops_its_claim_its_named_for_mark_and_its_artifact_frames_and_keeps_the_page_its_notes_and_other_chats_frames_and_claims()
 {
    let root = Scratch::new("aiden-chat-delete-claim-");
    let store = TestCanvasStore::new(root.path());
    seed_chat_on_canvas(&store);
    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup =
        Some(Box::new(TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new())));
    fixture.service().remove("chat-1", &no_options()).unwrap();
    assert_chat_one_forgotten(&store.get("workspace-1"));
}

/// ts: a delete that fails after the first cleanup keeps the chat's claim and artifact frames
#[test]
fn a_delete_that_fails_after_the_first_cleanup_keeps_the_chats_claim_and_artifact_frames() {
    let root = Scratch::new("aiden-chat-delete-failed-");
    let store = TestCanvasStore::new(root.path());
    seed_chat_on_canvas(&store);
    let mut failing = Fixture::new();
    failing.design_canvas_cleanup =
        Some(Box::new(TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new())));
    failing.store = Box::new(failing_remove("disk failed"));
    assert_err_contains(failing.service().remove("chat-1", &no_options()), "disk failed");

    let after = store.get("workspace-1");
    assert_eq!(after.chat_pages.get("chat-1").map(String::as_str), Some("page-2"));
    assert_eq!(after.pages[1].named_for.as_deref(), Some("chat-1"));
    assert!(after.frames.iter().any(|entry| entry.id == "art-1"));
}

struct TestRecovery {
    present: AtomicBool,
    store: Arc<TestCanvasStore>,
    cleanup: TestDesignChatCleanup,
    at_remove: Mutex<Option<TestCanvasDoc>>,
    removed: AtomicBool,
}

impl DeletedChatCanvasRecovery for TestRecovery {
    fn get_meta(&self, _chat_id: &str) -> AppResult<Option<Object>> {
        if self.present.load(Ordering::SeqCst) {
            Ok(Some(obj(json!({ "workspaceId": "workspace-1" }))))
        } else {
            Ok(None)
        }
    }

    fn remove(&self, _chat_id: &str) -> AppResult<()> {
        *self.at_remove.lock().unwrap() = Some(self.store.get("workspace-1"));
        self.present.store(false, Ordering::SeqCst);
        self.removed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn cleanup(&self) -> &dyn DesignChatCleanup {
        &self.cleanup
    }

    fn workspace_ids(&self) -> AppResult<Vec<String>> {
        Ok(self.store.workspace_ids())
    }

    fn on_error(&self, error: &str) {
        panic!("unexpected recovery error: {error}");
    }
}

/// ts: a chat delete recovered at startup prunes the claim and artifact frames after the remove
#[test]
fn a_chat_delete_recovered_at_startup_prunes_the_claim_and_artifact_frames_after_the_remove() {
    let root = Scratch::new("aiden-chat-delete-recovered-");
    let store = TestCanvasStore::new(root.path());
    seed_chat_on_canvas(&store);
    let recovery = TestRecovery {
        present: AtomicBool::new(true),
        cleanup: TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new()),
        store: Arc::clone(&store),
        at_remove: Mutex::new(None),
        removed: AtomicBool::new(false),
    };
    recover_deleted_chat_canvas(&recovery, "chat-1").unwrap();
    let at_remove = recovery.at_remove.lock().unwrap().clone().unwrap();
    assert_eq!(
        at_remove.chat_pages.get("chat-1").map(String::as_str),
        Some("page-2"),
        "only comments go before the remove commits"
    );
    assert_chat_one_forgotten(&store.get("workspace-1"));
}

/// ts: a chat delete cut short after the remove committed is pruned at startup from every canvas that holds it
#[test]
fn a_chat_delete_cut_short_after_the_remove_committed_is_pruned_at_startup_from_every_canvas_that_holds_it() {
    let root = Scratch::new("aiden-chat-delete-recovered-late-");
    let store = TestCanvasStore::new(root.path());
    seed_chat_on_canvas(&store);
    let untouched = store.update("workspace-2", |mut doc| {
        doc.chat_pages.insert("chat-2".to_owned(), "page-1".to_owned());
        doc
    });
    // The remove committed before the crash, so the chat's metadata and workspace are gone.
    let recovery = TestRecovery {
        present: AtomicBool::new(false),
        cleanup: TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new()),
        store: Arc::clone(&store),
        at_remove: Mutex::new(None),
        removed: AtomicBool::new(false),
    };
    recover_deleted_chat_canvas(&recovery, "chat-1").unwrap();
    assert!(recovery.removed.load(Ordering::SeqCst));
    assert_chat_one_forgotten(&store.get("workspace-1"));
    assert_eq!(store.get("workspace-2").revision, untouched.revision, "a canvas without the chat is not written");
}

/// ts: moving an empty chat drops its claim and deletes the empty page made for it; a page with frames stays, no longer following
#[test]
fn moving_an_empty_chat_drops_its_claim_and_deletes_the_empty_page_made_for_it_a_page_with_frames_stays_no_longer_following()
 {
    let root = Scratch::new("aiden-chat-move-claim-");
    let store = TestCanvasStore::new(root.path());
    store.update("workspace-1", |mut doc| {
        doc.pages = vec![
            TestCanvasPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            TestCanvasPage { id: "empty".to_owned(), name: "Chat".to_owned(), named_for: Some("chat-2".to_owned()) },
            TestCanvasPage { id: "worked".to_owned(), name: "Chat 2".to_owned(), named_for: Some("chat-2".to_owned()) },
        ];
        doc.chat_pages =
            HashMap::from([("chat-2".to_owned(), "empty".to_owned()), ("chat-3".to_owned(), "page-1".to_owned())]);
        doc.frames = vec![TestCanvasFrame {
            id: "kept".to_owned(),
            page_id: "worked".to_owned(),
            kind: "note".to_owned(),
            chat_id: None,
        }];
        doc
    });
    let mut fixture = Fixture::new();
    fixture.design_canvas_cleanup =
        Some(Box::new(TestDesignChatCleanup::new(Arc::clone(&store), TestCanvasViews::new())));
    fixture.workspaces =
        Box::new(|id| Some(obj(json!({ "id": id, "name": id, "permission": "ask", "createdAt": 1, "updatedAt": 1 }))));
    fixture.service().move_empty_to_workspace("chat-2", "workspace-2", &no_options()).unwrap();

    let after = store.get("workspace-1");
    assert_eq!(after.chat_pages, HashMap::from([("chat-3".to_owned(), "page-1".to_owned())]));
    assert_eq!(
        after.pages,
        vec![
            TestCanvasPage { id: "page-1".to_owned(), name: "Page 1".to_owned(), named_for: None },
            TestCanvasPage { id: "worked".to_owned(), name: "Chat 2".to_owned(), named_for: None },
        ]
    );
    let frame_ids: Vec<&str> = after.frames.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(frame_ids, ["kept"]);
}

/// ts: workspaceFolderChanged revokes design grants and clears styles watches for every chat in the workspace
#[test]
fn workspace_folder_changed_revokes_design_grants_and_clears_styles_watches_for_every_chat_in_the_workspace() {
    let revoked = log();
    let cleared_styles = log();
    let revoked_sink = Arc::clone(&revoked);
    let cleared_sink = Arc::clone(&cleared_styles);
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        list: Some(Box::new(|workspace_id| {
            if workspace_id == Some("workspace-1") {
                Ok(vec![
                    obj(
                        json!({ "id": "chat-a", "workspaceId": "workspace-1", "title": "A", "createdAt": 1, "updatedAt": 1 }),
                    ),
                    obj(
                        json!({ "id": "chat-b", "workspaceId": "workspace-1", "title": "B", "createdAt": 1, "updatedAt": 1 }),
                    ),
                ])
            } else {
                Ok(Vec::new())
            }
        })),
        ..Default::default()
    });
    fixture.revoke_design_grant = Some(Box::new(move |chat_id| push(&revoked_sink, chat_id)));
    fixture.clear_design_styles_watch = Some(Box::new(move |chat_id| push(&cleared_sink, chat_id)));

    fixture
        .service()
        .workspace_folder_changed(&obj(json!({
            "id": "workspace-1",
            "name": "Project",
            "folderPath": "/tmp/new-folder",
            "permission": "ask",
            "createdAt": 1,
            "updatedAt": 2
        })))
        .unwrap();
    assert_eq!(entries(&revoked), ["chat-a", "chat-b"]);
    assert_eq!(entries(&cleared_styles), ["chat-a", "chat-b"]);
}

/// ts: moving a chat between two project workspaces forgets the old canvas claim without carrying the shared canvas
#[test]
fn moving_a_chat_between_two_project_workspaces_forgets_the_old_canvas_claim_without_carrying_the_shared_canvas() {
    let root = Scratch::new("aiden-chat-move-ws-");
    let dir_a = root.join("a");
    let dir_b = root.join("b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let forgotten: Arc<Mutex<Vec<(String, String, DesignChatCleanupScope)>>> = Arc::default();
    let carried = Arc::new(AtomicUsize::new(0));
    let ws_a = obj(json!({
        "id": "workspace-a", "name": "A", "folderPath": dir_a.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let ws_b = obj(json!({
        "id": "workspace-b", "name": "B", "folderPath": dir_b.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let move_chat = obj(json!({
        "id": "chat-move-ws",
        "workspaceId": "workspace-a",
        "title": "Move me",
        "providerId": "anthropic",
        "model": "claude-sonnet-4-5",
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1,
        "updatedAt": 1
    }));

    let chat_for_get = move_chat.clone();
    let chat_for_attach = move_chat.clone();
    let carried_counter = Arc::clone(&carried);
    let forgotten_sink = Arc::clone(&forgotten);
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |id| Ok((id == "chat-move-ws").then(|| chat_for_get.clone())))),
        list: Some(Box::new(|_| Ok(Vec::new()))),
        attach: Some(Box::new(move |_, target_ws, assert_allowed| {
            assert_allowed(&chat_for_attach)?;
            let mut next = chat_for_attach.clone();
            next.insert("workspaceId", target_ws.into());
            Ok(next)
        })),
        ..Default::default()
    });
    fixture.workspaces = Box::new(move |id| match id {
        "workspace-a" => Some(ws_a.clone()),
        "workspace-b" => Some(ws_b.clone()),
        _ => None,
    });
    fixture.design_canvas_carry = Some(Box::new(FnDesignCarry(Box::new(move |_| {
        carried_counter.fetch_add(1, Ordering::SeqCst);
        Ok(DesignCanvasCarryOutcome::Carried)
    }))));
    fixture.design_canvas_cleanup = Some(Box::new(FnDesignCleanup(Box::new(move |chat_id, ws_id, scope| {
        forgotten_sink.lock().unwrap().push((chat_id.to_owned(), ws_id.to_owned(), scope));
        Ok(())
    }))));

    fixture
        .service()
        .attach_to_workspace(
            "chat-move-ws",
            &AttachTarget::Workspace("workspace-b".to_owned()),
            &AttachOptions::default(),
        )
        .unwrap();
    assert_eq!(carried.load(Ordering::SeqCst), 0);
    assert_eq!(
        *forgotten.lock().unwrap(),
        [("chat-move-ws".to_owned(), "workspace-a".to_owned(), DesignChatCleanupScope::Move)]
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TestSaveResult {
    Saved { revision: u64 },
    Invalid,
    Moved { workspace_id: String },
}

/// Minimal `designCanvas:save` / `designCanvas:clearRefused` harness exercising the real
/// [`DesignRefusedWorkspaces`] cross-window tracker and commit barrier.
fn invoke_design_save(
    refused: &DesignRefusedWorkspaces,
    sender: &str,
    sender_is_destroyed: impl Fn() -> bool,
    expected_workspace_id: &str,
    valid: bool,
    before_result: impl FnOnce(),
    mut current_workspace_id: impl FnMut() -> AppResult<Option<String>>,
) -> AppResult<TestSaveResult> {
    let captured_epoch = refused.sender_epoch(sender);
    let Some(workspace_id) = current_workspace_id()? else {
        return Ok(TestSaveResult::Invalid);
    };
    if expected_workspace_id != workspace_id {
        refused.clear(sender, expected_workspace_id);
        return Ok(TestSaveResult::Moved { workspace_id });
    }
    before_result();
    if valid {
        refused.clear(sender, &workspace_id);
        return Ok(TestSaveResult::Saved { revision: 1 });
    }
    match refused.settle_invalid_save(
        sender,
        &workspace_id,
        captured_epoch,
        sender_is_destroyed,
        current_workspace_id,
    )? {
        InvalidSaveSettlement::Invalid => Ok(TestSaveResult::Invalid),
        InvalidSaveSettlement::Moved { workspace_id } => Ok(TestSaveResult::Moved { workspace_id }),
    }
}

/// ts: cross-window authority: Quick Chat cannot attach a No-workspace chat while the main window holds refused Design edits
#[test]
fn cross_window_authority_quick_chat_cannot_attach_a_no_workspace_chat_while_the_main_window_holds_refused_design_edits()
 {
    let root = Scratch::new("aiden-chat-refused-xwin-");
    let dir_no_ws = root.join("nows");
    let dir_project = root.join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();

    let ws_no_ws = obj(json!({
        "id": "nows-1", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(json!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let live_chat = Arc::new(Mutex::new(obj(json!({
        "id": "chat-nows", "workspaceId": "nows-1", "title": "Quick draft",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }))));

    let refused = DesignRefusedWorkspaces::new();
    let carried = Arc::new(AtomicUsize::new(0));
    let removed_old_workspace = Arc::new(AtomicUsize::new(0));

    let chat_get = Arc::clone(&live_chat);
    let chat_list = Arc::clone(&live_chat);
    let chat_attach = Arc::clone(&live_chat);
    let carried_counter = Arc::clone(&carried);
    let removed_counter = Arc::clone(&removed_old_workspace);

    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |id| Ok((id == "chat-nows").then(|| chat_get.lock().unwrap().clone())))),
        list: Some(Box::new(move |_| {
            let chat = chat_list.lock().unwrap();
            Ok(vec![obj(json!({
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
    fixture.workspaces = Box::new(move |id| match id {
        "nows-1" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    fixture.design_canvas_carry = Some(Box::new(FnDesignCarry(Box::new(move |_| {
        carried_counter.fetch_add(1, Ordering::SeqCst);
        Ok(DesignCanvasCarryOutcome::Carried)
    }))));
    fixture.design_refused_workspaces = Some(refused.clone());
    fixture.after_chat_removed = Some(Box::new(move |_| {
        removed_counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let service = fixture.service();

    let current_ws = || Ok(live_chat.lock().unwrap().get("workspaceId").and_then(Value::as_str).map(str::to_owned));

    // Main window triggers save_refused on the No-workspace canvas.
    let res = invoke_design_save(&refused, "main-window", || false, "nows-1", false, || {}, current_ws).unwrap();
    assert_eq!(res, TestSaveResult::Invalid);
    assert!(refused.has("nows-1"));

    // Quick Chat (separate window) attempts to attach the No-workspace chat to a project: main rejects it.
    assert_err_contains(
        service.attach_to_workspace(
            "chat-nows",
            &AttachTarget::Workspace("ws-project".to_owned()),
            &AttachOptions::default(),
        ),
        "Resolve or discard the unsaved Design canvas error",
    );
    assert_eq!(live_chat.lock().unwrap().get("workspaceId").and_then(Value::as_str), Some("nows-1"));
    assert_eq!(carried.load(Ordering::SeqCst), 0);
    assert_eq!(
        removed_old_workspace.load(Ordering::SeqCst),
        0,
        "hidden No workspace is not torn down while refused edits exist"
    );

    // Quick Chat cannot clear the main window's refusal lock.
    refused.clear("quick-chat-window", "nows-1");
    assert!(refused.has("nows-1"));
    assert_err_contains(
        service.attach_to_workspace(
            "chat-nows",
            &AttachTarget::Workspace("ws-project".to_owned()),
            &AttachOptions::default(),
        ),
        "Resolve or discard the unsaved Design canvas error",
    );

    // Main window reload/reset automatically releases its refusal lock.
    refused.reset_sender("main-window");
    assert!(!refused.has("nows-1"));

    // Refuse again, then verify a succeeding save clears it; refuse a third time, then clear explicitly.
    invoke_design_save(&refused, "main-window", || false, "nows-1", false, || {}, current_ws).unwrap();
    assert!(refused.has("nows-1"));
    let valid_save = invoke_design_save(&refused, "main-window", || false, "nows-1", true, || {}, current_ws).unwrap();
    assert!(matches!(valid_save, TestSaveResult::Saved { .. }));
    assert!(!refused.has("nows-1"));

    invoke_design_save(&refused, "main-window", || false, "nows-1", false, || {}, current_ws).unwrap();
    assert!(refused.has("nows-1"));
    refused.clear("main-window", "nows-1");
    assert!(!refused.has("nows-1"));

    // Once the main window cleared its refusal, Quick Chat's attach succeeds cleanly.
    let attached = service
        .attach_to_workspace("chat-nows", &AttachTarget::Workspace("ws-project".to_owned()), &AttachOptions::default())
        .unwrap();
    assert_eq!(attached.chat.get("workspaceId").and_then(Value::as_str), Some("ws-project"));
    assert_eq!(carried.load(Ordering::SeqCst), 1);
    assert_eq!(removed_old_workspace.load(Ordering::SeqCst), 1);
}

/// ts: deferred invalid save interleaving with attach commit barrier returns moved without leaving a stale refusal
#[test]
fn deferred_invalid_save_interleaving_with_attach_commit_barrier_returns_moved_without_leaving_a_stale_refusal() {
    let root = Scratch::new("aiden-chat-refused-race-");
    let dir_no_ws = root.join("nows");
    let dir_project = root.join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();

    let ws_no_ws = obj(json!({
        "id": "nows-race", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(json!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let live_chat = Arc::new(Mutex::new(obj(json!({
        "id": "chat-race", "workspaceId": "nows-race", "title": "Race chat",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }))));

    let refused = DesignRefusedWorkspaces::new();
    let (save_entered_tx, save_entered_rx) = mpsc::channel::<()>();
    let (release_save_tx, release_save_rx) = mpsc::channel::<()>();
    let (post_check_tx, post_check_rx) = mpsc::channel::<()>();
    let (release_write_tx, release_write_rx) = mpsc::channel::<()>();
    let post_check_tx = Mutex::new(post_check_tx);
    let release_write_rx = Mutex::new(release_write_rx);

    let chat_get = Arc::clone(&live_chat);
    let chat_list = Arc::clone(&live_chat);
    let chat_attach = Arc::clone(&live_chat);
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |id| Ok((id == "chat-race").then(|| chat_get.lock().unwrap().clone())))),
        list: Some(Box::new(move |_| {
            let chat = chat_list.lock().unwrap();
            Ok(vec![obj(json!({
                "id": chat.get("id"), "workspaceId": chat.get("workspaceId"),
                "title": chat.get("title"), "createdAt": 1, "updatedAt": 1
            }))])
        })),
        attach: Some(Box::new(move |_, target_ws, assert_allowed| {
            let snapshot = chat_attach.lock().unwrap().clone();
            assert_allowed(&snapshot)?;
            // Pause right after the final check returned and BEFORE the durable workspace write commits.
            post_check_tx.lock().unwrap().send(()).ok();
            release_write_rx.lock().unwrap().recv().unwrap();
            let mut chat = chat_attach.lock().unwrap();
            chat.insert("workspaceId", target_ws.into());
            Ok(chat.clone())
        })),
        ..Default::default()
    });
    fixture.workspaces = Box::new(move |id| match id {
        "nows-race" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    fixture.design_refused_workspaces = Some(refused.clone());
    let service = fixture.service();

    let (save_done_tx, save_done_rx) = mpsc::channel::<TestSaveResult>();
    let save_thread = {
        let refused = refused.clone();
        let live_chat = Arc::clone(&live_chat);
        std::thread::spawn(move || {
            let result = invoke_design_save(
                &refused,
                "main",
                || false,
                "nows-race",
                false,
                || {
                    save_entered_tx.send(()).unwrap();
                    release_save_rx.recv().unwrap();
                },
                || Ok(live_chat.lock().unwrap().get("workspaceId").and_then(Value::as_str).map(str::to_owned)),
            )
            .unwrap();
            save_done_tx.send(result.clone()).ok();
            result
        })
    };
    save_entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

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

    // Release the invalid save while attach is paused between assertAllowed and the durable write.
    release_save_tx.send(()).unwrap();
    assert!(
        save_done_rx.recv_timeout(Duration::from_millis(20)).is_err(),
        "invalid save waits on the commit barrier instead of settling mid-commit"
    );
    assert!(!refused.has("nows-race"), "invalid save waits on the commit barrier instead of marking mid-commit");

    // Allow the durable write to commit: attach succeeds, save resolves `moved`, and no stale refusal remains.
    release_write_tx.send(()).unwrap();
    let attached = attach_thread.join().unwrap();
    let save_result = save_thread.join().unwrap();
    assert_eq!(attached.chat.get("workspaceId").and_then(Value::as_str), Some("ws-project"));
    assert_eq!(save_result, TestSaveResult::Moved { workspace_id: "ws-project".to_owned() });
    assert!(!refused.has("nows-race"));
}

/// ts: deferred invalid save whose sender resets or is destroyed in flight never marks a stale workspace refusal
#[test]
fn deferred_invalid_save_whose_sender_resets_or_is_destroyed_in_flight_never_marks_a_stale_workspace_refusal() {
    let refused = DesignRefusedWorkspaces::new();

    // Case 1: Sender reloads/resets while `store.save` is awaiting.
    let (started1_tx, started1_rx) = mpsc::channel::<()>();
    let (release1_tx, release1_rx) = mpsc::channel::<()>();
    let save1 = {
        let refused = refused.clone();
        std::thread::spawn(move || {
            invoke_design_save(
                &refused,
                "reloaded",
                || false,
                "nows-dead",
                false,
                || {
                    started1_tx.send(()).unwrap();
                    release1_rx.recv().unwrap();
                },
                || Ok(Some("nows-dead".to_owned())),
            )
            .unwrap()
        })
    };
    started1_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    // Reset fires BEFORE `store.save` resolves invalid.
    refused.reset_sender("reloaded");
    release1_tx.send(()).unwrap();
    assert_eq!(save1.join().unwrap(), TestSaveResult::Invalid);
    assert!(!refused.has("nows-dead"), "reset during await prevents marking refusal");

    // Case 2: Sender is destroyed while `store.save` is awaiting (even without an extra reset event).
    let destroyed = Arc::new(AtomicBool::new(false));
    let (started2_tx, started2_rx) = mpsc::channel::<()>();
    let (release2_tx, release2_rx) = mpsc::channel::<()>();
    let save2 = {
        let refused = refused.clone();
        let destroyed = Arc::clone(&destroyed);
        std::thread::spawn(move || {
            invoke_design_save(
                &refused,
                "dying",
                move || destroyed.load(Ordering::SeqCst),
                "nows-dead",
                false,
                || {
                    started2_tx.send(()).unwrap();
                    release2_rx.recv().unwrap();
                },
                || Ok(Some("nows-dead".to_owned())),
            )
            .unwrap()
        })
    };
    started2_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    destroyed.store(true, Ordering::SeqCst);
    release2_tx.send(()).unwrap();
    assert_eq!(save2.join().unwrap(), TestSaveResult::Invalid);
    assert!(!refused.has("nows-dead"), "destroyed sender never leaves a stale refusal lock");
}

#[test]
fn attach_releases_move_commit_barrier_when_store_write_fails() {
    let root = Scratch::new("aiden-chat-barrier-fail-");
    let dir_no_ws = root.join("nows");
    let dir_project = root.join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();

    let ws_no_ws = obj(json!({
        "id": "nows-fail", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(json!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let chat = obj(json!({
        "id": "chat-fail", "workspaceId": "nows-fail", "title": "Fail write",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }));

    let refused = DesignRefusedWorkspaces::new();
    let refused_in_attach = refused.clone();
    let chat_get = chat.clone();
    let chat_attach = chat.clone();
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |id| Ok((id == "chat-fail").then(|| chat_get.clone())))),
        list: Some(Box::new(|_| Ok(Vec::new()))),
        attach: Some(Box::new(move |_, _, assert_allowed| {
            assert_allowed(&chat_attach)?;
            assert!(
                refused_in_attach.is_move_committing("nows-fail"),
                "barrier must be active during durable store write"
            );
            Err("disk full".to_owned())
        })),
        ..Default::default()
    });
    fixture.workspaces = Box::new(move |id| match id {
        "nows-fail" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    fixture.design_refused_workspaces = Some(refused.clone());

    assert_err_contains(
        fixture.service().attach_to_workspace(
            "chat-fail",
            &AttachTarget::Workspace("ws-project".to_owned()),
            &AttachOptions::default(),
        ),
        "disk full",
    );
    assert!(!refused.is_move_committing("nows-fail"), "barrier must be released when store write fails");
    let release = refused.begin_move_commit("nows-fail").expect("subsequent barrier succeeds");
    release();
}

#[test]
fn attach_rolls_back_copied_files_when_refusal_arrives_before_move_commit() {
    let root = Scratch::new("aiden-chat-refusal-rollback-");
    let dir_no_ws = root.join("nows");
    let dir_project = root.join("project");
    std::fs::create_dir_all(&dir_no_ws).unwrap();
    std::fs::create_dir_all(&dir_project).unwrap();
    std::fs::write(dir_no_ws.join("draft.txt"), "hello").unwrap();

    let ws_no_ws = obj(json!({
        "id": "nows-copy", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
        "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
    }));
    let ws_project = obj(json!({
        "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1
    }));
    let chat = obj(json!({
        "id": "chat-copy", "workspaceId": "nows-copy", "title": "Copy race",
        "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
        "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
        "createdAt": 1, "updatedAt": 1
    }));

    let refused = DesignRefusedWorkspaces::new();
    let chat_get = chat.clone();
    let chat_attach = chat.clone();
    let mut fixture = Fixture::new();
    fixture.store = Box::new(FakeStore {
        get: Some(Box::new(move |id| Ok((id == "chat-copy").then(|| chat_get.clone())))),
        list: Some(Box::new(|_| Ok(Vec::new()))),
        attach: Some(Box::new(move |_, target_ws, assert_allowed| {
            assert_allowed(&chat_attach)?;
            let mut next = chat_attach.clone();
            next.insert("workspaceId", target_ws.into());
            Ok(next)
        })),
        ..Default::default()
    });
    fixture.workspaces = Box::new(move |id| match id {
        "nows-copy" => Some(ws_no_ws.clone()),
        "ws-project" => Some(ws_project.clone()),
        _ => None,
    });
    fixture.design_refused_workspaces = Some(refused.clone());

    let copied_dest = dir_project.join("draft.txt");
    let refused_hook = refused.clone();
    let copied_dest_hook = copied_dest.clone();
    let inject_refusal = move |_chat: &Object| -> AppResult<()> {
        assert!(copied_dest_hook.exists(), "scratch file should be copied before final check");
        refused_hook.mark("main-window", "nows-copy");
        Ok(())
    };
    let err = fixture.service().attach_to_workspace(
        "chat-copy",
        &AttachTarget::Workspace("ws-project".to_owned()),
        &AttachOptions {
            file_action: Some(AttachFileAction::Copy),
            mutation: ChatMutationOptions { assert_current: Some(&inject_refusal), ..Default::default() },
            owner: None,
        },
    );
    assert_err_contains(err, REFUSED_DESIGN_MOVE_ERROR);
    assert!(!copied_dest.exists(), "copied scratch file must be rolled back when move commit is refused");
    assert!(dir_no_ws.join("draft.txt").exists(), "original scratch file must stay intact");
    assert!(!refused.is_move_committing("nows-copy"));
}

#[test]
fn attach_reports_canvas_carried_false_when_carry_is_too_large_or_fails() {
    let run_case = |outcome: AppResult<DesignCanvasCarryOutcome>| -> (AttachToWorkspaceResult, Vec<String>) {
        let root = Scratch::new("aiden-chat-carry-outcome-");
        let dir_no_ws = root.join("nows");
        let dir_project = root.join("project");
        std::fs::create_dir_all(&dir_no_ws).unwrap();
        std::fs::create_dir_all(&dir_project).unwrap();

        let ws_no_ws = obj(json!({
            "id": "nows-carry", "name": "No workspace", "folderPath": dir_no_ws.to_string_lossy(),
            "permission": "ask", "noWorkspace": true, "createdAt": 1, "updatedAt": 1
        }));
        let ws_project = obj(json!({
            "id": "ws-project", "name": "Project", "folderPath": dir_project.to_string_lossy(),
            "permission": "ask", "createdAt": 1, "updatedAt": 1
        }));
        let chat = obj(json!({
            "id": "chat-carry", "workspaceId": "nows-carry", "title": "Carry test",
            "providerId": "anthropic", "model": "claude-sonnet-4-5", "designMode": true,
            "messages": [{ "id": "m1", "role": "user", "content": "hi", "createdAt": 1 }],
            "createdAt": 1, "updatedAt": 1
        }));

        let chat_get = chat.clone();
        let chat_attach = chat.clone();
        let mut fixture = Fixture::new();
        let errors = log();
        let errors_sink = Arc::clone(&errors);
        fixture.log_error = Some(Box::new(move |area, message, error| {
            push(&errors_sink, format!("{area}: {message} ({error})"));
        }));
        fixture.store = Box::new(FakeStore {
            get: Some(Box::new(move |id| Ok((id == "chat-carry").then(|| chat_get.clone())))),
            list: Some(Box::new(|_| Ok(Vec::new()))),
            attach: Some(Box::new(move |_, target_ws, assert_allowed| {
                assert_allowed(&chat_attach)?;
                let mut next = chat_attach.clone();
                next.insert("workspaceId", target_ws.into());
                Ok(next)
            })),
            ..Default::default()
        });
        fixture.workspaces = Box::new(move |id| match id {
            "nows-carry" => Some(ws_no_ws.clone()),
            "ws-project" => Some(ws_project.clone()),
            _ => None,
        });
        fixture.design_canvas_carry = Some(Box::new(FnDesignCarry(Box::new(move |_| outcome.clone()))));
        let res = fixture
            .service()
            .attach_to_workspace(
                "chat-carry",
                &AttachTarget::Workspace("ws-project".to_owned()),
                &AttachOptions::default(),
            )
            .unwrap();
        (res, entries(&errors))
    };

    let (too_large, too_large_errors) = run_case(Ok(DesignCanvasCarryOutcome::TooLarge));
    assert_eq!(too_large.canvas_carried, Some(false));
    assert!(too_large_errors.is_empty());

    let (failed, failed_errors) = run_case(Err("canvas disk error".to_owned()));
    assert_eq!(failed.canvas_carried, Some(false));
    assert!(failed_errors.iter().any(|e| e.contains("canvas disk error")));

    let (carried, _) = run_case(Ok(DesignCanvasCarryOutcome::Carried));
    assert_eq!(carried.canvas_carried, None);
    let (nothing, _) = run_case(Ok(DesignCanvasCarryOutcome::Nothing));
    assert_eq!(nothing.canvas_carried, None);
}

#[test]
fn design_refused_workspaces_unregisters_sender_and_allows_reentrant_destroyed_callback() {
    let refused = DesignRefusedWorkspaces::new();
    refused.reset_sender("win-1");
    assert_eq!(refused.sender_epoch("win-1"), 1);
    refused.mark("win-1", "ws-1");
    assert!(refused.has("ws-1"));

    // Calling back into `refused` from `sender_is_destroyed` must not deadlock.
    let epoch = refused.sender_epoch("win-2");
    let refused_cb = refused.clone();
    let settlement = refused
        .settle_invalid_save(
            "win-2",
            "ws-2",
            epoch,
            move || {
                let _ = refused_cb.has("ws-2");
                let _ = refused_cb.sender_epoch("win-2");
                false
            },
            || Ok(Some("ws-2".to_owned())),
        )
        .unwrap();
    assert_eq!(settlement, InvalidSaveSettlement::Invalid);
    assert!(refused.has("ws-2"));

    // Unregistering a closed window drops both its refusals and its epoch entry.
    refused.unregister_sender("win-1");
    assert!(!refused.has("ws-1"));
    assert_eq!(refused.sender_epoch("win-1"), 0);
    assert!(refused.has("ws-2"), "other windows remain untouched");
}
