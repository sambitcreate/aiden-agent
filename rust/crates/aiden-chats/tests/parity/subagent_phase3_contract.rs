//! port-of: main/services/subagents/subagent-phase3-contract.test.ts
//!
//! The TS file is a phase-3 contract over Electron main sources: 22 of its 23 cases only grep
//! `main/*.ts` (IPC registration order, `ipcMain.handle` bodies, packaged-asset lists) and are
//! excluded as `electron-source-grep`. The one behavioural case drives
//! `createChatApplicationService(...).get` with a fake `llmClient`; it is ported here against the
//! real `ChatApplicationService::get`. Its trailing `chats:get` / `llm-client.ts` source greps
//! have no Rust counterpart (the desktop has no IPC layer and no renderer documents).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::application::{
    AppResult, ChatApplicationDeps, ChatApplicationService, ChatApplicationStore, ChatCheck, ChatCreateFailure,
    ChatCreateInput, ChatDeletionJournal, ChatGenerationControl, ChatReconciliation, Release, StagedArtifactStore,
    WorkspaceMutationAdmission, WorkspaceMutationAdmit, WorkspaceOperationRegistry,
};
use aiden_json::{Object, json};

type Events = Arc<Mutex<Vec<String>>>;

fn push(events: &Events, entry: String) {
    events.lock().unwrap().push(entry);
}

fn chat(id: &str) -> Object {
    json!({ "id": id, "title": "Chat", "workspaceId": "workspace-1", "createdAt": 1, "updatedAt": 1, "messages": [] })
        .as_object()
        .cloned()
        .unwrap()
}

/// `chatStore`: reads log `read-refs:<id>` (TS `getWithImageReferences`); nothing else is used.
struct Store {
    events: Events,
}

impl ChatApplicationStore for Store {
    fn list(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        push(&self.events, format!("read-refs:{id}"));
        Ok(Some(chat(id)))
    }
    fn create(&self, _input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        Err(ChatCreateFailure::Failed("unused".to_owned()))
    }
    fn rename(&self, _id: &str, _title: &str, _assert_current: ChatCheck<'_>) -> AppResult<Object> {
        Err("unused".to_owned())
    }
    fn set_chat_model_selection(
        &self,
        _id: &str,
        _provider_id: &str,
        _model: &str,
        _assert_current: ChatCheck<'_>,
        _thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        Err("unused".to_owned())
    }
    fn move_empty_chat_to_workspace(
        &self,
        _id: &str,
        _workspace_id: &str,
        _assert_current: ChatCheck<'_>,
    ) -> AppResult<Object> {
        Err("unused".to_owned())
    }
    fn remove(&self, _id: &str, _assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        Ok(())
    }
}

/// `llmClient`: `isChatOwnedByInactiveRenderer` answers from `inactive_checks` in order.
struct Generation {
    events: Events,
    inactive_checks: Vec<bool>,
    check_index: AtomicUsize,
    wait_result: bool,
}

impl ChatGenerationControl for Generation {
    fn is_chat_owned_by_inactive_renderer(&self, chat_id: &str) -> bool {
        let index = self.check_index.fetch_add(1, Ordering::SeqCst);
        let owned = self.inactive_checks.get(index).copied().unwrap_or(false);
        push(&self.events, format!("inactive-check:{chat_id}:{owned}"));
        owned
    }
    fn is_chat_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn wait_for_chat_idle(&self, chat_id: &str) -> bool {
        push(&self.events, format!("idle-wait:{chat_id}:{}", self.wait_result));
        self.wait_result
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

/// `displayImageArtifactStore` / `generativeUiArtifactStore`: available, nothing pending.
struct Artifacts;

impl StagedArtifactStore for Artifacts {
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

struct OpenAdmission(AtomicBool);

impl WorkspaceMutationAdmission for OpenAdmission {
    fn aborted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn release(&self) {}
}

/// `workspaceMutationGate.admit`: never aborted.
struct OpenGate;

impl WorkspaceMutationAdmit for OpenGate {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Ok(Box::new(OpenAdmission(AtomicBool::new(false))))
    }
}

/// `subagentRunStore`: no pending deletions.
struct SubagentRuns;

impl ChatDeletionJournal for SubagentRuns {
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

struct Deps {
    store: Store,
    generation: Generation,
    artifacts: Artifacts,
    gate: OpenGate,
    operations: Arc<WorkspaceOperationRegistry>,
    subagents: SubagentRuns,
}

impl ChatApplicationDeps for Deps {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        &self.store
    }
    fn get_workspace(&self, _id: &str) -> AppResult<Option<Object>> {
        Ok(None)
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
        &self.operations
    }
    fn subagent_runs(&self) -> &dyn ChatDeletionJournal {
        &self.subagents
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
}

/// `runReadScenario({ inactiveChecks, waitResult })`.
fn run_read_scenario(inactive_checks: &[bool], wait_result: bool) -> (Vec<String>, Option<ChatReconciliation>) {
    let events: Events = Arc::default();
    let service = ChatApplicationService::new(Arc::new(Deps {
        store: Store { events: Arc::clone(&events) },
        generation: Generation {
            events: Arc::clone(&events),
            inactive_checks: inactive_checks.to_vec(),
            check_index: AtomicUsize::new(0),
            wait_result,
        },
        artifacts: Artifacts,
        gate: OpenGate,
        operations: Arc::new(WorkspaceOperationRegistry::new()),
        subagents: SubagentRuns,
    }));
    let response = service.get("chat-1").unwrap();
    let events = events.lock().unwrap().clone();
    (events, response.reconciliation)
}

fn reconciliation() -> Option<ChatReconciliation> {
    Some(ChatReconciliation { chat_id: "chat-1".to_owned(), workspace_id: "workspace-1".to_owned() })
}

/// ts: replacement chat reads mark bounded wait timeouts for retained renderer reconciliation
#[test]
fn replacement_chat_reads_mark_bounded_wait_timeouts_for_retained_renderer_reconciliation() {
    // Bounded wait timeout before reading still marks reconciliation without needing a second owner check.
    let (events, response) = run_read_scenario(&[true, false], false);
    assert_eq!(events, ["inactive-check:chat-1:true", "idle-wait:chat-1:false", "read-refs:chat-1"]);
    assert_eq!(response, reconciliation());

    // Settling within the bounded wait before reading clears reconciliation when no inactive owner remains.
    let (events, response) = run_read_scenario(&[true, false], true);
    assert_eq!(
        events,
        ["inactive-check:chat-1:true", "idle-wait:chat-1:true", "read-refs:chat-1", "inactive-check:chat-1:false"]
    );
    assert_eq!(response, None);

    // Inactive-renderer ownership observed after the read still requires reconciliation.
    let (events, response) = run_read_scenario(&[false, true], true);
    assert_eq!(events, ["inactive-check:chat-1:false", "read-refs:chat-1", "inactive-check:chat-1:true"]);
    assert_eq!(response, reconciliation());
}
