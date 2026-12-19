//! port-of: main/services/chat-attach-workspace.test.ts
//!
//! The attach flow over the real chat store, scratch copy and Design canvas services. The journal
//! boundary is in `aiden-compaction` and the paired-device list in `aiden-remote-host`, under the
//! same module name.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_chat_orchestration::parse::parse_chat_first_message;
use aiden_chats::application::design::{
    DesignCanvasCarry, DesignCanvasCarryInput, DesignCanvasCarryOutcome, DesignChatCleanup,
};
use aiden_chats::application::scratch::{copy_scratch_files_to_workspace_with_rollback, inspect_scratch_folder_files};
use aiden_chats::application::{
    AppResult, AttachFileAction, AttachOptions, AttachTarget, ChatApplicationDeps, ChatApplicationOwner,
    ChatApplicationService, ChatApplicationStore, ChatCheck, ChatCreateFailure, ChatCreateInput, ChatDeletionJournal,
    ChatGenerationControl, NoWorkspaceReservation, Release, StagedArtifactStore, WorkspaceMutationAdmission,
    WorkspaceMutationAdmit, WorkspaceOperationDocumentOwner, WorkspaceOperationRegistry,
};
use aiden_chats::store::{FirstMessageChat, NewChat};
use aiden_chats::{ChatStore, ChatStoreOptions};
use aiden_design_canvas::canvas_store::{
    DesignCanvasCarryDeps, DesignCanvasCarryService, DesignCanvasFlushableModule, DesignCanvasFlushableViews,
    DesignCanvasLoader, DesignCanvasLoaderDeps, DesignCanvasStore, DesignCanvasViews, DesignCanvasViewsOptions,
    DesignChatCleanupDeps, FlushViewsOptions, UpdateOptions, create_design_canvas_carry, create_design_chat_cleanup,
};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind, DesignPage};
use aiden_json::{Object, Value, json};
use aiden_tools::coding::is_protected_agent_config_path;
use pretty_assertions::assert_eq;

const WAIT: Duration = Duration::from_secs(10);

fn obj(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

fn workspace(id: &str, name: &str, folder: &Path, no_workspace: bool) -> Object {
    let mut record = obj(json!({
        "id": id, "name": name, "folderPath": folder.to_string_lossy().into_owned(),
        "permission": "ask", "createdAt": 1, "updatedAt": 1,
    }));
    if no_workspace {
        record.insert("noWorkspace", true.into());
    }
    record
}

fn protected(relative: &str, _full: &Path) -> bool {
    is_protected_agent_config_path(relative)
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn text<'a>(record: &'a Object, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn push(&self, entry: impl Into<String>) {
        self.0.lock().unwrap().push(entry.into());
    }
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

struct Generation {
    busy: Arc<AtomicBool>,
}

impl ChatGenerationControl for Generation {
    fn is_chat_owned_by_inactive_renderer(&self, _chat_id: &str) -> bool {
        false
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        self.busy.load(Ordering::SeqCst)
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
        if self.busy.load(Ordering::SeqCst) { None } else { Some(Box::new(|| {})) }
    }
    fn begin_chat_deletion(&self, _chat_id: &str) -> Release {
        Box::new(|| {})
    }
    fn cancel_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
}

/// A staged artifact store that cannot be inspected.
struct Unavailable;

impl StagedArtifactStore for Unavailable {
    fn availability(&self) -> Result<(), String> {
        Err("test".to_owned())
    }
    fn has_pending(&self, _chat_id: &str) -> AppResult<bool> {
        Ok(false)
    }
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
}

struct NoRuns;

impl ChatDeletionJournal for NoRuns {
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn complete_chat_deletion(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }
}

struct Admitted;

impl WorkspaceMutationAdmission for Admitted {
    fn aborted(&self) -> bool {
        false
    }
    fn release(&self) {}
}

struct OpenGate;

impl WorkspaceMutationAdmit for OpenGate {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Ok(Box::new(Admitted))
    }
}

struct Owner;

impl WorkspaceOperationDocumentOwner for Owner {
    fn is_destroyed(&self) -> bool {
        false
    }
    fn on_invalidated(&self, _listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

impl ChatApplicationOwner for Owner {
    fn document_id(&self) -> &str {
        "doc-1"
    }
}

/// The real chat store, with a move that can be made to fail.
struct Store {
    inner: Arc<ChatStore>,
    fail_attach: Arc<AtomicBool>,
}

impl ChatApplicationStore for Store {
    fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        ChatApplicationStore::list(self.inner.as_ref(), workspace_id)
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        ChatApplicationStore::list_regular(self.inner.as_ref(), workspace_id)
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        ChatApplicationStore::get(self.inner.as_ref(), id)
    }
    fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        ChatApplicationStore::create(self.inner.as_ref(), input)
    }
    fn rename(&self, id: &str, title: &str, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        ChatApplicationStore::rename(self.inner.as_ref(), id, title, assert_current)
    }
    fn set_chat_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: ChatCheck<'_>,
        thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        let store = self.inner.as_ref();
        ChatApplicationStore::set_chat_model_selection(store, id, provider_id, model, assert_current, thinking_level)
    }
    fn move_empty_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> AppResult<Object> {
        ChatApplicationStore::move_empty_chat_to_workspace(self.inner.as_ref(), id, workspace_id, assert_current)
    }
    fn remove(&self, id: &str, assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        ChatApplicationStore::remove(self.inner.as_ref(), id, assert_current)
    }
    fn promote_ephemeral_chat(&self, id: &str, assert_current: ChatCheck<'_>) -> Option<AppResult<Object>> {
        ChatApplicationStore::promote_ephemeral_chat(self.inner.as_ref(), id, assert_current)
    }
    fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> Option<AppResult<Object>> {
        if self.fail_attach.load(Ordering::SeqCst) {
            return Some(Err("disk full".to_owned()));
        }
        ChatApplicationStore::attach_chat_to_workspace(self.inner.as_ref(), id, workspace_id, assert_current)
    }
}

type CarryFn = Box<dyn Fn(&DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> + Send + Sync>;

struct Carry(CarryFn);

impl DesignCanvasCarry for Carry {
    fn carry(&self, input: &DesignCanvasCarryInput<'_>) -> AppResult<DesignCanvasCarryOutcome> {
        (self.0)(input)
    }
}

type Hook<T> = Option<Box<dyn Fn() -> T + Send + Sync>>;
type OnRemoved = Box<dyn Fn(&str) + Send + Sync>;

/// `createChatApplicationService({...})`'s dependencies.
struct Deps {
    store: Store,
    workspaces: Arc<Mutex<HashMap<String, Object>>>,
    generation: Generation,
    operations: Arc<WorkspaceOperationRegistry>,
    carry: Option<Carry>,
    cleanup: Option<Box<dyn DesignChatCleanup>>,
    begin_design: Hook<Release>,
    reserve: Hook<NoWorkspaceReservation>,
    removed: Option<OnRemoved>,
    reset: Hook<()>,
    missing: HashSet<String>,
    boundaries: Arc<Mutex<Vec<Value>>>,
    calls: Log,
    errors: Log,
}

impl Deps {
    fn new(dir: &Path, workspaces: Vec<Object>) -> Self {
        // The app makes the chats folder before it opens the store.
        std::fs::create_dir_all(dir.join("chats")).unwrap();
        Self {
            store: Store {
                inner: Arc::new(ChatStore::new(dir.join("chats"), ChatStoreOptions::default())),
                fail_attach: Arc::default(),
            },
            workspaces: Arc::new(Mutex::new(
                workspaces.into_iter().map(|record| (text(&record, "id").unwrap().to_owned(), record)).collect(),
            )),
            generation: Generation { busy: Arc::default() },
            operations: Arc::new(WorkspaceOperationRegistry::new()),
            carry: None,
            cleanup: None,
            begin_design: None,
            reserve: None,
            removed: None,
            reset: None,
            missing: HashSet::new(),
            boundaries: Arc::default(),
            calls: Log::default(),
            errors: Log::default(),
        }
    }
    fn chats(&self) -> Arc<ChatStore> {
        Arc::clone(&self.store.inner)
    }
    fn service(self) -> ChatApplicationService<Self> {
        ChatApplicationService::new(Arc::new(self))
    }
}

impl ChatApplicationDeps for Deps {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        &self.store
    }
    fn get_workspace(&self, id: &str) -> AppResult<Option<Object>> {
        Ok(self.workspaces.lock().unwrap().get(id).cloned())
    }
    fn generation(&self) -> &dyn ChatGenerationControl {
        &self.generation
    }
    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore {
        &Unavailable
    }
    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore {
        &Unavailable
    }
    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit {
        &OpenGate
    }
    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.operations
    }
    fn subagent_runs(&self) -> &dyn ChatDeletionJournal {
        &NoRuns
    }
    fn delete_pi_runtime_effects(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn delete_pi_compaction_session(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }
    fn log_error(&self, _area: &str, message: &str, _error: &str) {
        self.errors.push(message);
    }
    fn is_protected_scratch_destination(&self, relative_posix: &str, full: &Path) -> bool {
        protected(relative_posix, full)
    }
    fn workspace_folder_missing(&self, workspace: &Object) -> AppResult<Option<String>> {
        let id = text(workspace, "id").unwrap();
        Ok(self.missing.contains(id).then(|| "This workspace's folder is missing.".to_owned()))
    }
    fn assert_managed_worktree_admission(&self, _workspace: &Object) -> AppResult<()> {
        Ok(())
    }
    fn record_workspace_attached(&self, chat_id: &str, boundary: &Value) -> AppResult<()> {
        let mut entry = boundary.as_object().cloned().unwrap();
        entry.insert("chatId", chat_id.into());
        self.boundaries.lock().unwrap().push(Value::Object(entry));
        Ok(())
    }
    fn delete_source_chat_memory(&self, chat_id: &str, scope: Option<&str>) -> AppResult<()> {
        let scope = scope.map_or("every scope".to_owned(), |id| format!("workspace/{id}"));
        self.calls.push(format!("memory:facts-and-index:{chat_id}@{scope}"));
        Ok(())
    }
    fn delete_source_chat_documents(&self, chat_id: &str) -> AppResult<()> {
        self.calls.push(format!("memory:index-only:{chat_id}"));
        Ok(())
    }
    fn release_chat_context(&self, chat_id: &str) {
        self.calls.push(format!("release-context:{chat_id}"));
    }
    fn invalidate_chat_workspace_context(&self, chat_id: &str) {
        self.calls.push(format!("invalidate:{chat_id}"));
    }
    fn reset_chat_workspace_session(&self, chat_id: &str) -> AppResult<()> {
        self.calls.push(format!("reset:{chat_id}"));
        if let Some(reset) = &self.reset {
            reset();
        }
        Ok(())
    }
    fn after_chat_removed(&self, workspace_id: &str) -> AppResult<()> {
        // The real release cancels and settles the old workspace: admissions must be gone by now.
        self.operations.cancel_and_settle(workspace_id, None, Some(Duration::from_millis(500)))?;
        if let Some(removed) = &self.removed {
            removed(workspace_id);
        }
        Ok(())
    }
    fn can_reserve_no_workspace(&self) -> bool {
        self.reserve.is_some()
    }
    fn reserve_no_workspace(&self) -> Option<AppResult<NoWorkspaceReservation>> {
        self.reserve.as_ref().map(|reserve| Ok(reserve()))
    }
    fn release_origin_chat_tasks(&self, _chat_id: &str) -> AppResult<()> {
        Err("a move is not a deletion".to_owned())
    }
    fn release_moved_chat_tasks(&self, chat_id: &str) -> AppResult<()> {
        self.calls.push(format!("unbind-tasks:{chat_id}"));
        Ok(())
    }
    fn design_canvas_cleanup(&self) -> Option<&dyn DesignChatCleanup> {
        self.cleanup.as_deref()
    }
    fn design_canvas_carry(&self) -> Option<&dyn DesignCanvasCarry> {
        self.carry.as_ref().map(|carry| carry as &dyn DesignCanvasCarry)
    }
    fn revoke_design_grant(&self, chat_id: &str) {
        self.calls.push(format!("revoke-design:{chat_id}"));
    }
    fn begin_design_operation(&self) -> Option<Release> {
        self.begin_design.as_ref().map(|begin| begin())
    }
}

fn create(chats: &ChatStore, id: &str, workspace_id: &str, ephemeral: bool) -> Object {
    chats
        .create(NewChat {
            id: Some(id.to_owned()),
            title: None,
            workspace_id: Some(workspace_id.to_owned()),
            bot_id: None,
            owner: None,
            started_by: None,
            ephemeral,
            provider_id: None,
            model: None,
            assert_current: None,
        })
        .unwrap()
}

fn first_message(chats: &ChatStore, id: &str, workspace_id: &str, ephemeral: bool, content: &str) -> Object {
    chats
        .create_with_first_message(FirstMessageChat {
            id: id.to_owned(),
            title: None,
            workspace_id: workspace_id.to_owned(),
            ephemeral,
            provider_id: None,
            model: None,
            thinking_level: None,
            turn_id: "turn-1".to_owned(),
            fingerprint: "fp-1".to_owned(),
            message: json!({ "id": "msg-1", "content": content }),
            assert_current: &|| Ok(()),
        })
        .unwrap()
}

fn to(id: &str) -> AttachTarget {
    AttachTarget::Workspace(id.to_owned())
}

fn with_files(action: AttachFileAction) -> AttachOptions<'static> {
    AttachOptions { file_action: Some(action), ..AttachOptions::default() }
}

fn lists(chats: &[Object], id: &str) -> bool {
    chats.iter().any(|chat| text(chat, "id") == Some(id))
}

/// ts: parseChatFirstMessage parses ephemeral flag and rejects ephemeral + worktree
#[test]
fn parse_chat_first_message_parses_the_ephemeral_flag_and_rejects_ephemeral_with_a_worktree() {
    let draft_id = "11111111-1111-4111-8111-111111111111";
    let mut request = json!({
        "draftId": draft_id, "workspaceId": "default", "turnId": "turn-1", "ephemeral": true,
        "message": { "role": "user", "content": "Quick question" },
    });
    assert!(parse_chat_first_message(Some(&request)).unwrap().ephemeral);
    request.as_object_mut().unwrap().insert(
        "worktree",
        json!({ "sourceWorkspaceId": "default", "baseRef": "main", "fromOrigin": false, "idempotencyKey": draft_id }),
    );
    assert!(parse_chat_first_message(Some(&request)).is_err());
    // The worktree alone is what the same request may ask for.
    request.as_object_mut().unwrap().remove("ephemeral");
    assert!(parse_chat_first_message(Some(&request)).unwrap().worktree.is_some());
}

/// ts: inspectScratchFolderFiles lists regular files and skips symlinks, .git, and .aiden
#[test]
fn inspecting_a_scratch_folder_lists_regular_files_and_skips_symlinks_git_and_aiden() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    write(&scratch.join("notes.md"), "hello");
    write(&scratch.join("sub/data.json"), "{\"ok\":true}");
    write(&scratch.join(".DS_Store"), "junk");
    write(&scratch.join(".git/config"), "ignored");
    write(&scratch.join(".aiden/hooks.json"), "ignored");
    std::os::unix::fs::symlink(scratch.join("notes.md"), scratch.join("link.md")).unwrap();

    let result = inspect_scratch_folder_files(&scratch, &protected).unwrap();
    assert!(result.has_files);
    assert!(!result.truncated);
    let names: Vec<&str> = result.entries.iter().map(|entry| entry.relative_path.as_str()).collect();
    assert_eq!(names, ["notes.md", "sub/data.json"]);
    assert_eq!(result.total_bytes, ("hello".len() + "{\"ok\":true}".len()) as u64);

    let missing = inspect_scratch_folder_files(&dir.path().join("does-not-exist"), &protected).unwrap();
    assert!(!missing.has_files);
    assert!(missing.entries.is_empty());
}

/// ts: copyScratchFilesToWorkspace copies cleanly and uses collision-free subfolder when files exist
#[test]
fn copying_scratch_files_uses_a_collision_free_subfolder_when_files_exist() {
    let dir = tempfile::tempdir().unwrap();
    let (scratch, project) = (dir.path().join("scratch"), dir.path().join("project"));
    std::fs::create_dir_all(&project).unwrap();
    write(&scratch.join("notes.md"), "draft notes");
    let copy = || copy_scratch_files_to_workspace_with_rollback(&scratch, &project, &protected).unwrap().copied_paths;

    assert_eq!(copy(), ["notes.md"]);
    assert_eq!(std::fs::read_to_string(project.join("notes.md")).unwrap(), "draft notes");

    // The project's notes.md is never overwritten; the copy falls back to aiden-scratch/.
    write(&scratch.join("notes.md"), "newer scratch notes");
    assert_eq!(copy(), ["aiden-scratch/notes.md"]);
    assert_eq!(std::fs::read_to_string(project.join("notes.md")).unwrap(), "draft notes");
    assert_eq!(std::fs::read_to_string(project.join("aiden-scratch/notes.md")).unwrap(), "newer scratch notes");
}

/// ts: a copy names each file's path in the scratch folder and where it landed, so frames can follow their files
#[test]
fn a_copy_names_each_files_path_in_the_scratch_folder_and_where_it_landed() {
    let dir = tempfile::tempdir().unwrap();
    let (scratch, project) = (dir.path().join("scratch"), dir.path().join("project"));
    write(&scratch.join("design/a.html"), "<p>a</p>");
    // The project already has a design/ folder, so the copy goes under aiden-scratch/.
    std::fs::create_dir_all(project.join("design")).unwrap();
    let copy = copy_scratch_files_to_workspace_with_rollback(&scratch, &project, &protected).unwrap();
    assert_eq!(copy.copied, [("design/a.html".to_owned(), "aiden-scratch/design/a.html".to_owned())]);
    assert_eq!(copy.copied_paths, ["aiden-scratch/design/a.html"]);
}

/// ts: copyScratchFilesToWorkspaceWithRollback removes created files and dirs on rollback
#[test]
fn rolling_back_a_scratch_copy_removes_the_created_files_and_folders() {
    let dir = tempfile::tempdir().unwrap();
    let (scratch, project) = (dir.path().join("scratch"), dir.path().join("project"));
    std::fs::create_dir_all(&project).unwrap();
    write(&scratch.join("nested/draft.txt"), "hello");
    let copy = copy_scratch_files_to_workspace_with_rollback(&scratch, &project, &protected).unwrap();
    assert_eq!(copy.copied_paths, ["nested/draft.txt"]);
    assert_eq!(std::fs::read_to_string(project.join("nested/draft.txt")).unwrap(), "hello");
    copy.rollback();
    assert!(!project.join("nested").exists());
}

/// ts: inspectScratchFolderFiles skips protected agent-config files identically to copy
#[test]
fn inspecting_a_scratch_folder_skips_protected_agent_config_files_identically_to_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (scratch, project) = (dir.path().join("scratch"), dir.path().join("project"));
    std::fs::create_dir_all(&project).unwrap();
    write(&scratch.join(".claude/settings.json"), "{}");
    write(&scratch.join(".codex/config.toml"), "");
    write(&scratch.join("visible.md"), "ok");
    let inspected = inspect_scratch_folder_files(&scratch, &protected).unwrap();
    let names: Vec<&str> = inspected.entries.iter().map(|entry| entry.relative_path.as_str()).collect();
    assert_eq!(names, ["visible.md"]);
    let copy = copy_scratch_files_to_workspace_with_rollback(&scratch, &project, &protected).unwrap();
    assert_eq!(copy.copied_paths, ["visible.md"]);
}

/// ts: ephemeral chat stays hidden from listRegular, promotes cleanly, and attaches in-place to a workspace
#[test]
fn an_ephemeral_chat_stays_hidden_promotes_cleanly_and_attaches_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("chat-folders/quick-owl");
    let project = dir.path().join("my-project");
    std::fs::create_dir_all(&project).unwrap();
    write(&scratch.join("plan.md"), "# Plan");

    let released = Log::default();
    let carried = Arc::new(Mutex::new(Vec::new()));
    let mut deps = Deps::new(
        dir.path(),
        vec![
            workspace("nows-1", "No workspace", &scratch, true),
            workspace("ws-project", "My Project", &project, false),
        ],
    );
    deps.removed = Some(Box::new({
        let released = released.clone();
        move |id| released.push(id)
    }));
    deps.carry = Some(Carry(Box::new({
        let (carried, released) = (Arc::clone(&carried), released.clone());
        move |input| {
            carried.lock().unwrap().push((
                input.chat_id.to_owned(),
                input.label.to_owned(),
                input.from_workspace_id.to_owned(),
                input.to_workspace_id.to_owned(),
                input.copied.to_vec(),
                // The hidden workspace (and its canvas) must still be there to read.
                released.all().contains(&input.from_workspace_id.to_owned()),
            ));
            Ok(DesignCanvasCarryOutcome::Carried)
        }
    })));
    let (chats, busy) = (deps.chats(), Arc::clone(&deps.generation.busy));
    let (boundaries, calls) = (Arc::clone(&deps.boundaries), deps.calls.clone());
    let service = deps.service();
    let chat_id = "22222222-2222-4222-8222-222222222222";
    let created = first_message(&chats, chat_id, "nows-1", true, "Draft a plan");
    assert_eq!(created.get("ephemeral"), Some(&Value::Bool(true)));
    let stored = || chats.get(chat_id).unwrap().unwrap();

    // In the raw list (so its journal is kept) but not among the regular chats.
    assert!(lists(&chats.list(None).unwrap(), chat_id));
    assert!(!lists(&chats.list_regular(None).unwrap(), chat_id));

    let owned = |file_action| AttachOptions { file_action, owner: Some(&Owner), ..AttachOptions::default() };
    busy.store(true, Ordering::SeqCst);
    let refused =
        service.attach_to_workspace(chat_id, &to("ws-project"), &owned(Some(AttachFileAction::Copy))).unwrap_err();
    assert!(refused.contains("Finish or stop the current response"), "{refused}");
    busy.store(false, Ordering::SeqCst);

    let inspected = service.inspect_attach_files(chat_id).unwrap();
    assert!(inspected.has_files);
    assert_eq!(inspected.entries.iter().map(|e| e.relative_path.as_str()).collect::<Vec<_>>(), ["plan.md"]);

    // Files without a choice: refused, and nothing moved or went to the Trash.
    let refused = service.attach_to_workspace(chat_id, &to("ws-project"), &owned(None)).unwrap_err();
    assert!(refused.contains("Choose whether to copy them"), "{refused}");
    assert_eq!(text(&stored(), "workspaceId"), Some("nows-1"));
    assert_eq!(stored().get("ephemeral"), Some(&Value::Bool(true)));
    assert_eq!(std::fs::read_to_string(scratch.join("plan.md")).unwrap(), "# Plan");
    assert!(released.all().is_empty());

    let attached =
        service.attach_to_workspace(chat_id, &to("ws-project"), &owned(Some(AttachFileAction::Copy))).unwrap();
    assert_eq!(text(&attached.chat, "workspaceId"), Some("ws-project"));
    assert_eq!(attached.chat.get("ephemeral"), None);
    assert_eq!(attached.old_workspace_id, "nows-1");
    assert_eq!(attached.copied_paths, ["plan.md"]);
    assert_eq!(std::fs::read_to_string(project.join("plan.md")).unwrap(), "# Plan");
    assert_ne!(attached.chat.get("summaryRevision"), created.get("summaryRevision"));

    // Regular now, with its caches and boundary updated; the spending-wiping context release
    // never runs on attach.
    assert!(lists(&chats.list_regular(Some("ws-project")).unwrap(), chat_id));
    let recorded = boundaries.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].get("chatId"), Some(&Value::from(chat_id)));
    assert_eq!(recorded[0].get("targetWorkspaceId"), Some(&Value::from("ws-project")));
    assert_eq!(recorded[0].get("copiedPaths"), Some(&json!(["plan.md"])));
    for once in ["revoke-design", "invalidate", "reset"] {
        let entry = format!("{once}:{chat_id}");
        assert_eq!(calls.all().iter().filter(|call| **call == entry).count(), 1, "{once}");
    }
    assert_eq!(calls.all().iter().filter(|call| call.starts_with("memory:")).count(), 1);
    assert!(!calls.all().iter().any(|call| call.starts_with("release-context:")));
    assert_eq!(released.all(), ["nows-1"]);
    // The canvas follows the copied files before the hidden workspace goes.
    assert_eq!(
        *carried.lock().unwrap(),
        [(
            chat_id.to_owned(),
            text(&attached.chat, "title").unwrap().to_owned(),
            "nows-1".to_owned(),
            "ws-project".to_owned(),
            vec![("plan.md".to_owned(), "plan.md".to_owned())],
            false,
        )]
    );
    assert_eq!(attached.canvas_carried, None);

    // A saved temporary chat survives the startup sweep; an orphan does not.
    let saved = "33333333-3333-4333-8333-333333333333";
    let orphan = "44444444-4444-4444-8444-444444444444";
    create(&chats, saved, "nows-1", true);
    create(&chats, orphan, "nows-1", true);
    let promoted = service.promote_ephemeral(saved, &Default::default()).unwrap();
    assert_eq!(promoted.get("ephemeral"), None);
    assert!(lists(&chats.list_regular(None).unwrap(), saved));
    assert_eq!(service.sweep_orphaned_ephemeral_chats().unwrap(), 1);
    assert!(chats.get(orphan).unwrap().is_none());
    assert!(chats.get(saved).unwrap().is_some());
    let contexts: Vec<String> = calls.all().into_iter().filter(|call| call.starts_with("release-context:")).collect();
    assert_eq!(contexts, [format!("release-context:{orphan}")]);
}

/// ts: legacy shared No-workspace folder refuses copying sibling chats' files and attaches cleanly without copying
#[test]
fn a_legacy_shared_folder_refuses_copying_sibling_files_and_attaches_without_copying() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = runtime.enter();
    let dir = tempfile::tempdir().unwrap();
    let (legacy, project) = (dir.path().join("legacy-nows"), dir.path().join("project"));
    std::fs::create_dir_all(&project).unwrap();
    write(&legacy.join("other-chat.txt"), "belongs to sibling");

    let canvases = Arc::new(DesignCanvasStore::for_root(dir.path().join("canvases")));
    let carried = Arc::new(AtomicUsize::new(0));
    let mut deps = Deps::new(
        dir.path(),
        vec![
            workspace("nows-legacy", "No workspace", &legacy, true),
            workspace("ws-project", "Project", &project, false),
        ],
    );
    deps.carry = Some(Carry(Box::new({
        let carried = Arc::clone(&carried);
        move |_| {
            carried.fetch_add(1, Ordering::SeqCst);
            Ok(DesignCanvasCarryOutcome::Carried)
        }
    })));
    deps.cleanup = Some(Box::new(create_design_chat_cleanup(DesignChatCleanupDeps {
        store: canvases.clone(),
        views: Arc::new(DesignCanvasViews::default()),
        broadcast: None,
        styles_watch: None,
    })));
    let chats = deps.chats();
    let service = deps.service();
    let chat_a = "55555555-5555-4555-8555-555555555555";
    let chat_b = "66666666-6666-4666-8666-666666666666";
    create(&chats, chat_a, "nows-legacy", false);
    create(&chats, chat_b, "nows-legacy", false);
    // The shared canvas: chat A's own empty page and its artifact, chat B on Page 1.
    runtime
        .block_on(canvases.update(
            "nows-legacy",
            |mut doc| {
                let page = DesignPage { id: "page-a".into(), name: "A".into(), named_for: Some(chat_a.into()) };
                doc.pages.push(page);
                doc.chat_pages.insert(chat_a.into(), "page-a".into());
                doc.chat_pages.insert(chat_b.into(), "page-1".into());
                let mut art = DesignFrame::new("art-a", DesignFrameKind::Artifact, "art", "page-1");
                art.media_id = Some("m".into());
                art.chat_id = Some(chat_a.into());
                (art.w, art.h) = (100.0, 100.0);
                art.created_by = DesignAuthor::Aiden;
                doc.frames.push(art);
                doc
            },
            UpdateOptions::default(),
        ))
        .unwrap();

    // A sibling's files are never offered.
    let inspected = service.inspect_attach_files(chat_a).unwrap();
    assert!(!inspected.has_files);
    assert!(inspected.entries.is_empty());
    let refused =
        service.attach_to_workspace(chat_a, &to("ws-project"), &with_files(AttachFileAction::Copy)).unwrap_err();
    assert!(refused.contains("shares a legacy No workspace folder"), "{refused}");

    // Without a file choice only chat A moves.
    let attached = service.attach_to_workspace(chat_a, &to("ws-project"), &AttachOptions::default()).unwrap();
    assert_eq!(text(&attached.chat, "workspaceId"), Some("ws-project"));
    assert!(attached.copied_paths.is_empty());
    assert!(!project.join("other-chat.txt").exists());
    assert_eq!(std::fs::read_to_string(legacy.join("other-chat.txt")).unwrap(), "belongs to sibling");
    // The shared canvas stays for the others, without chat A on it.
    assert_eq!(carried.load(Ordering::SeqCst), 0);
    let shared = runtime.block_on(canvases.get("nows-legacy")).unwrap();
    assert_eq!(shared.chat_pages.into_iter().collect::<Vec<_>>(), [(chat_b.to_owned(), "page-1".to_owned())]);
    let pages: Vec<&str> = shared.pages.iter().map(|page| page.id.as_str()).collect();
    assert_eq!(pages, ["page-1"], "chat A's empty page goes");
    assert!(shared.frames.is_empty());
}

/// ts: a canvas that cannot come along does not stop the attach, and the result says it stayed behind
#[test]
fn a_canvas_that_cannot_come_along_does_not_stop_the_attach() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut workspaces = vec![workspace("ws-project", "Project", &project, false)];
    for hidden in ["nows-large", "nows-broken", "nows-trash"] {
        let folder = dir.path().join(hidden);
        write(&folder.join(format!("{hidden}.md")), "draft");
        workspaces.push(workspace(hidden, "No workspace", &folder, true));
    }
    let carried_from = Arc::new(Mutex::new(Vec::new()));
    let mut deps = Deps::new(dir.path(), workspaces);
    deps.carry = Some(Carry(Box::new({
        let carried_from = Arc::clone(&carried_from);
        move |input| {
            carried_from.lock().unwrap().push((input.from_workspace_id.to_owned(), input.copied.to_vec()));
            match input.from_workspace_id {
                "nows-broken" => Err("disk full".to_owned()),
                "nows-trash" => Ok(DesignCanvasCarryOutcome::Carried),
                _ => Ok(DesignCanvasCarryOutcome::TooLarge),
            }
        }
    })));
    let (chats, logged) = (deps.chats(), deps.errors.clone());
    let service = deps.service();
    let large = "77777777-7777-4777-8777-777777777777";
    let broken = "88888888-8888-4888-8888-888888888888";
    let trashed = "99999999-9999-4999-8999-999999999999";
    create(&chats, large, "nows-large", false);
    create(&chats, broken, "nows-broken", false);
    let attach = |id, action| service.attach_to_workspace(id, &to("ws-project"), &with_files(action)).unwrap();

    let too_large = attach(large, AttachFileAction::Copy);
    assert_eq!(text(&too_large.chat, "workspaceId"), Some("ws-project"));
    assert_eq!(too_large.canvas_carried, Some(false));
    assert!(logged.all().is_empty());

    let failed = attach(broken, AttachFileAction::Copy);
    assert_eq!(text(&failed.chat, "workspaceId"), Some("ws-project"));
    assert_eq!(failed.copied_paths, ["nows-broken.md"], "the copied files stay");
    assert_eq!(failed.canvas_carried, Some(false));
    assert_eq!(logged.all().len(), 1);

    // Files left for the Trash still bring the canvas, with no copied files for frames to follow.
    create(&chats, trashed, "nows-trash", false);
    let via_trash = attach(trashed, AttachFileAction::Trash);
    assert_eq!(text(&via_trash.chat, "workspaceId"), Some("ws-project"));
    assert_eq!(carried_from.lock().unwrap().last(), Some(&("nows-trash".to_owned(), Vec::new())));
    assert_eq!(via_trash.canvas_carried, None);
}

/// ts: a project chat moves with its history to another workspace or a fresh No workspace, and its files stay
#[test]
fn a_project_chat_moves_with_its_history_and_its_files_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (old, other) = (dir.path().join("old-project"), dir.path().join("other-project"));
    std::fs::create_dir_all(&other).unwrap();
    write(&old.join("notes.md"), "stays here");

    let released = Log::default();
    let reserved: Arc<Mutex<HashSet<String>>> = Arc::default();
    let mut deps = Deps::new(
        dir.path(),
        vec![workspace("ws-old", "Old", &old, false), workspace("ws-other", "Other", &other, false)],
    );
    // The old folder may be gone: leaving a missing folder is the point.
    deps.missing.insert("ws-old".to_owned());
    deps.reserve = Some(Box::new({
        let (root, reserved) = (dir.path().to_path_buf(), Arc::clone(&reserved));
        let (workspaces, count) = (Arc::clone(&deps.workspaces), AtomicUsize::new(0));
        move || {
            let id = format!("nows-{}", count.fetch_add(1, Ordering::SeqCst) + 1);
            let folder = root.join("chat-folders").join(&id);
            std::fs::create_dir_all(&folder).unwrap();
            let record = workspace(&id, "No workspace", &folder, true);
            workspaces.lock().unwrap().insert(id.clone(), record.clone());
            reserved.lock().unwrap().insert(id.clone());
            let reserved = Arc::clone(&reserved);
            let release = Box::new(move || {
                reserved.lock().unwrap().remove(&id);
            });
            NoWorkspaceReservation { workspace: record, release }
        }
    }));
    deps.removed = Some(Box::new({
        let (released, reserved) = (released.clone(), Arc::clone(&reserved));
        // Cleanup must still hold the reservation, or another new chat could claim the folder.
        move |id| {
            let held = reserved.lock().unwrap().contains(id);
            released.push(if held { format!("{id} (still reserved)") } else { id.to_owned() });
        }
    }));
    let (chats, fail) = (deps.chats(), Arc::clone(&deps.store.fail_attach));
    let (boundaries, calls) = (Arc::clone(&deps.boundaries), deps.calls.clone());
    let service = deps.service();
    let chat_id = "77777777-7777-4777-8777-777777777777";
    first_message(&chats, chat_id, "ws-old", false, "Refactor the parser");
    let attach = |target: &AttachTarget| service.attach_to_workspace(chat_id, target, &AttachOptions::default());

    // Scratch-file choices belong to No workspace chats only.
    let refused =
        service.attach_to_workspace(chat_id, &to("ws-other"), &with_files(AttachFileAction::Copy)).unwrap_err();
    assert!(refused.contains("carry files"), "{refused}");

    // Project to project: the conversation moves, the files do not.
    let moved = attach(&to("ws-other")).unwrap();
    assert_eq!(text(&moved.chat, "workspaceId"), Some("ws-other"));
    let messages = moved.chat.get("messages").and_then(Value::as_array).unwrap();
    let contents: Vec<&str> = messages.iter().filter_map(|m| m.get("content").and_then(Value::as_str)).collect();
    assert_eq!(contents, ["Refactor the parser"]);
    assert!(moved.copied_paths.is_empty());
    assert_eq!(std::fs::read_to_string(old.join("notes.md")).unwrap(), "stays here");
    assert!(!other.join("notes.md").exists());
    // A project workspace is never released with a chat that leaves it.
    assert!(released.all().is_empty());

    // A failed move to No workspace lets go of the folder it made.
    fail.store(true, Ordering::SeqCst);
    assert!(attach(&AttachTarget::NoWorkspace).unwrap_err().contains("disk full"));
    fail.store(false, Ordering::SeqCst);
    assert_eq!(released.all(), ["nows-1 (still reserved)"]);
    assert!(!reserved.lock().unwrap().contains("nows-1"));
    assert_eq!(text(&chats.get(chat_id).unwrap().unwrap(), "workspaceId"), Some("ws-other"));

    // Project to a fresh No workspace folder of its own.
    let private = attach(&AttachTarget::NoWorkspace).unwrap();
    assert_eq!(text(&private.chat, "workspaceId"), Some("nows-2"));
    assert_eq!(released.all(), ["nows-1 (still reserved)"]);
    assert!(attach(&AttachTarget::NoWorkspace).unwrap_err().contains("already in No workspace"));

    let back = attach(&to("ws-other")).unwrap();
    assert_eq!(text(&back.chat, "workspaceId"), Some("ws-other"));
    assert_eq!(released.all(), ["nows-1 (still reserved)", "nows-2"]);

    // Each committed move told the model where it is now and unbound chat-posting tasks.
    let told: Vec<(String, String, bool)> = boundaries
        .lock()
        .unwrap()
        .iter()
        .map(|entry| {
            let read = |key: &str| entry.get(key).and_then(Value::as_str).unwrap().to_owned();
            assert_eq!(read("chatId"), chat_id);
            (read("targetWorkspaceId"), read("from"), entry.get("toPrivateFolder") == Some(&Value::Bool(true)))
        })
        .collect();
    let expected =
        [("ws-other", "workspace", false), ("nows-2", "workspace", true), ("ws-other", "private-folder", false)];
    assert_eq!(told, expected.map(|(id, from, private)| (id.to_owned(), from.to_owned(), private)));
    assert_eq!(calls.all().iter().filter(|call| **call == format!("unbind-tasks:{chat_id}")).count(), 3);
    // Facts the chat saved in its projects stay there; only its transcript index leaves.
    let memory: Vec<String> = calls.all().into_iter().filter(|call| call.starts_with("memory:")).collect();
    assert_eq!(
        memory,
        [
            format!("memory:index-only:{chat_id}"),
            format!("memory:index-only:{chat_id}"),
            format!("memory:facts-and-index:{chat_id}@workspace/default"),
        ]
    );
    // A missing target folder is refused.
    assert!(attach(&to("ws-old")).unwrap_err().contains("missing"));
}

struct CanvasModule {
    views: DesignCanvasViews,
    carry: DesignCanvasCarryService,
}

impl DesignCanvasFlushableModule for CanvasModule {
    fn design_canvas_views(&self) -> &dyn DesignCanvasFlushableViews {
        &self.views
    }
}

/// The design-canvas loader over `root`, and how often it loaded.
fn canvas_loader(root: &Path) -> (Arc<DesignCanvasLoader<CanvasModule>>, Arc<AtomicUsize>) {
    let loads = Arc::new(AtomicUsize::new(0));
    let (counter, root) = (Arc::clone(&loads), root.to_path_buf());
    let load_module = Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        let views_root = root.join("views");
        let views = DesignCanvasViews::new(DesignCanvasViewsOptions {
            root: Some(Arc::new(move || views_root.clone())),
            write_delay_ms: Some(60_000),
            ..Default::default()
        });
        let ids = AtomicUsize::new(0);
        let carry = create_design_canvas_carry(DesignCanvasCarryDeps {
            store: Arc::new(DesignCanvasStore::for_root(root.join("canvases"))),
            views: views.clone(),
            broadcast: None,
            new_id: Arc::new(move || format!("carried-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
            is_live: None,
        });
        let module = Arc::new(CanvasModule { views, carry });
        Box::pin(async move { Ok(module) }) as futures_box::Loaded<CanvasModule>
    });
    let deps = DesignCanvasLoaderDeps { load_module, peek_registered: None, on_flush_error: None };
    (Arc::new(DesignCanvasLoader::new(deps)), loads)
}

mod futures_box {
    pub type Loaded<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<std::sync::Arc<T>, String>> + Send>>;
}

fn tracked(loader: &Arc<DesignCanvasLoader<CanvasModule>>) -> Box<dyn Fn() -> Release + Send + Sync> {
    let loader = Arc::clone(loader);
    Box::new(move || {
        let operation = loader.track_blocking();
        Box::new(move || drop(operation))
    })
}

/// ts: shutdown waits for an admitted attach paused before canvas carry and persists its carried view
#[test]
fn shutdown_waits_for_an_admitted_attach_paused_before_the_canvas_carry_and_persists_its_view() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (project, scratch) = (dir.path().join("project"), dir.path().join("nows-attach"));
    std::fs::create_dir_all(&project).unwrap();
    write(&scratch.join("draft.md"), "hello");
    runtime
        .block_on(DesignCanvasStore::for_root(dir.path().join("canvases")).update(
            "nows-attach",
            |mut doc| {
                let mut note = DesignFrame::new("f1", DesignFrameKind::Note, "Draft note", &doc.pages[0].id);
                note.text = Some("Keep me".into());
                (note.w, note.h) = (240.0, 160.0);
                note.created_by = DesignAuthor::Person;
                doc.frames.push(note);
                doc
            },
            UpdateOptions::default(),
        ))
        .unwrap();

    let (loader, loads) = canvas_loader(dir.path());
    let (entered, reached) = mpsc::channel();
    let (resume, paused) = mpsc::channel::<()>();
    let paused = Mutex::new(paused);
    let mut deps = Deps::new(
        dir.path(),
        vec![
            workspace("ws-project", "Project", &project, false),
            workspace("nows-attach", "No workspace", &scratch, true),
        ],
    );
    deps.reset = Some(Box::new(move || {
        entered.send(()).unwrap();
        paused.lock().unwrap().recv_timeout(WAIT).unwrap();
    }));
    deps.begin_design = Some(tracked(&loader));
    deps.carry = Some(Carry(Box::new({
        let (loader, handle) = (Arc::clone(&loader), runtime.handle().clone());
        move |input| handle.block_on(loader.run(|module| async move { module.carry.carry_async(input).await }))
    })));
    let chats = deps.chats();
    let service = deps.service();
    let chat_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    create(&chats, chat_id, "nows-attach", false);

    let attach = std::thread::spawn(move || {
        service.attach_to_workspace(chat_id, &to("ws-project"), &with_files(AttachFileAction::Copy))
    });
    reached.recv_timeout(WAIT).unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 0, "the design canvas has not started loading yet");
    assert!(loader.begin_shutdown(), "shutdown must see the admitted attach");
    let (flushed, done) = mpsc::channel();
    runtime.spawn({
        let loader = Arc::clone(&loader);
        async move {
            let options = FlushViewsOptions { drain_budget_ms: Some(10_000) };
            flushed.send(loader.flush_for_shutdown(options).await).unwrap();
        }
    });
    assert!(done.recv_timeout(Duration::from_millis(100)).is_err(), "shutdown must wait for the attach");

    resume.send(()).unwrap();
    let attached = attach.join().unwrap().unwrap();
    assert_eq!(text(&attached.chat, "workspaceId"), Some("ws-project"));
    assert_eq!(attached.canvas_carried, None);
    assert_eq!(done.recv_timeout(WAIT).unwrap(), Ok(true));
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    let reloaded = DesignCanvasViews::for_root(dir.path().join("views"));
    let kept = runtime.block_on(reloaded.kept(chat_id, "ws-project")).unwrap().expect("the carried view is on disk");
    assert_eq!(kept.page_id, "carried-1");
    assert_eq!(kept.focus_id, 1);
}

/// ts: attachToWorkspace registers tracking synchronously so beginShutdown observes it in the same turn
#[test]
fn an_attach_is_tracked_before_its_first_step_so_shutdown_sees_it() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (project, scratch) = (dir.path().join("project"), dir.path().join("nows-sync"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let (loader, loads) = canvas_loader(dir.path());
    let mut deps = Deps::new(
        dir.path(),
        vec![
            workspace("ws-project", "Project", &project, false),
            workspace("nows-sync", "No workspace", &scratch, true),
        ],
    );
    // What the attach's own first step sees: the operation is already registered.
    let seen = Arc::new(Mutex::new(None));
    deps.begin_design = Some(tracked(&loader));
    deps.reset = Some(Box::new({
        let (loader, seen) = (Arc::clone(&loader), Arc::clone(&seen));
        move || *seen.lock().unwrap() = Some(loader.begin_shutdown())
    }));
    let chats = deps.chats();
    let service = deps.service();
    let chat_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    create(&chats, chat_id, "nows-sync", false);
    assert!(!loader.has_pending_or_loaded());
    service.attach_to_workspace(chat_id, &to("ws-project"), &with_files(AttachFileAction::Copy)).unwrap();
    assert_eq!(*seen.lock().unwrap(), Some(true));
    assert!(!loader.has_pending_or_loaded(), "the finished attach lets go");
    let options = FlushViewsOptions { drain_budget_ms: Some(1_000) };
    assert_eq!(runtime.block_on(loader.flush_for_shutdown(options)), Ok(false));
    assert_eq!(loads.load(Ordering::SeqCst), 0);
}
