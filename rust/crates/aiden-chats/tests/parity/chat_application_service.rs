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
    AppResult, AttachOptions, AttachTarget, ChatApplicationDeps, ChatApplicationOwner, ChatApplicationService,
    ChatApplicationStore, ChatAttachmentFence, ChatCheck, ChatCreateFailure, ChatCreateInput, ChatCreateOptions,
    ChatDeletionJournal, ChatFollowThrough, ChatGenerationControl, ChatInboxStateStore, ChatInboxStateStores,
    ChatMutationOptions, ChatReconciliation, CreateCheck, InspectAttachFilesResult, PublicChatCreate, Release,
    StagedArtifactStore, WorkspaceMutationAdmission, WorkspaceMutationAdmit, WorkspaceOperationDocumentOwner,
    WorkspaceOperationRegistry, forget_chat_inbox_state, reconcile_pending_chat_deletions,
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

type GetHook = Hook<&'static str, AppResult<Option<Object>>>;
type CreateHook = Hook<(String, Option<String>, CreateCheck), AppResult<Object>>;
type RenameHook = Box<dyn Fn(ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;
type RemoveGuard<'a> = &'a dyn Fn(Option<&Object>) -> AppResult<()>;
type RemoveHook = Box<dyn Fn(RemoveGuard<'_>) -> AppResult<()> + Send + Sync>;
type PromoteHook = Box<dyn Fn(&str, ChatCheck<'_>) -> AppResult<Object> + Send + Sync>;

/// The fixture's `chatStore`; every method defaults to the TS fixture's.
#[derive(Default)]
struct FakeStore {
    get: Option<GetHook>,
    create: Option<CreateHook>,
    rename: Option<RenameHook>,
    remove: Option<RemoveHook>,
    promote: Option<PromoteHook>,
    last_create_check: Mutex<Option<CreateCheck>>,
}

fn leak(id: &str) -> &'static str {
    Box::leak(id.to_owned().into_boxed_str())
}

impl ChatApplicationStore for FakeStore {
    fn list(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(vec![chat("chat-1")])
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
    forget_deleted_chat: Option<Hook<&'static str, ()>>,
    visual_snapshots: Option<Hook<&'static str, ()>>,
    follow_through: Option<FollowThrough>,
    release_chat_context: Option<Hook<&'static str, ()>>,
    attachments: Option<AttachmentFence>,
    after_chat_removed: Option<Hook<&'static str, AppResult<()>>>,
    analytics: Arc<Mutex<Vec<(String, Object)>>>,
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
            forget_deleted_chat: None,
            visual_snapshots: None,
            follow_through: None,
            release_chat_context: None,
            attachments: None,
            after_chat_removed: None,
            analytics: Arc::default(),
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
    fn log_error(&self, _area: &str, _message: &str, _error: &str) {}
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
