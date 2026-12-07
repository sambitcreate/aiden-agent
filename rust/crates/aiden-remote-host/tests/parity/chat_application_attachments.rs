//! port-of: main/services/chat-application-service.test.ts
//!
//! The chat application service case that runs against the real Remote attachment store
//! (`AidenRemoteAttachmentStore`), which lives in this crate. The other cases of the TS file are in
//! `aiden-chats/tests/parity/chat_application_service.rs`.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_chats::application::{
    AppResult, ChatApplicationDeps, ChatApplicationService, ChatApplicationStore, ChatAttachmentFence, ChatCheck,
    ChatCreateFailure, ChatCreateInput, ChatDeletionJournal, ChatGenerationControl, ChatMutationOptions, Release,
    StagedArtifactStore, WorkspaceMutationAdmission, WorkspaceMutationAdmit, WorkspaceOperationRegistry,
};
use aiden_json::{Object, Value, json};
use aiden_remote_host::attachments::AttachmentStore;

fn chat(id: &str) -> Object {
    json!({ "id": id, "title": "Chat", "workspaceId": "workspace-1", "createdAt": 1, "updatedAt": 1, "messages": [] })
        .as_object()
        .cloned()
        .unwrap()
}

struct Store;

impl ChatApplicationStore for Store {
    fn list(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(vec![chat("chat-1")])
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        Ok(Vec::new())
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        Ok(Some(chat(id)))
    }
    fn create(&self, _input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        Ok(chat("created"))
    }
    fn rename(&self, _id: &str, _title: &str, _check: ChatCheck<'_>) -> AppResult<Object> {
        Ok(chat("chat-1"))
    }
    fn set_chat_model_selection(
        &self,
        _id: &str,
        _provider_id: &str,
        _model: &str,
        _check: ChatCheck<'_>,
        _level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        Ok(chat("chat-1"))
    }
    fn move_empty_chat_to_workspace(&self, id: &str, _workspace_id: &str, _check: ChatCheck<'_>) -> AppResult<Object> {
        Ok(chat(id))
    }
    fn remove(&self, _id: &str, _check: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        Ok(())
    }
}

struct Generation;

impl ChatGenerationControl for Generation {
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

struct Artifacts {
    fail_delete: bool,
}

impl StagedArtifactStore for Artifacts {
    fn availability(&self) -> Result<(), String> {
        Ok(())
    }
    fn has_pending(&self, _chat_id: &str) -> AppResult<bool> {
        Ok(false)
    }
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        if self.fail_delete { Err("disk failed".to_owned()) } else { Ok(()) }
    }
}

/// `subagentRunStore` whose pending list is the tombstone it wrote.
#[derive(Default)]
struct Subagents {
    tombstoned: AtomicBool,
}

impl ChatDeletionJournal for Subagents {
    fn delete_chat(&self, _chat_id: &str) -> AppResult<()> {
        self.tombstoned.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn complete_chat_deletion(&self, _chat_id: &str) -> AppResult<()> {
        self.tombstoned.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        Ok(if self.tombstoned.load(Ordering::SeqCst) { vec!["chat-1".to_owned()] } else { Vec::new() })
    }
}

struct Open;

struct Admission;

impl WorkspaceMutationAdmission for Admission {
    fn aborted(&self) -> bool {
        false
    }
    fn release(&self) {}
}

impl WorkspaceMutationAdmit for Open {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Ok(Box::new(Admission))
    }
}

/// The real store behind the service's attachment fence.
struct Attachments(AttachmentStore);

impl ChatAttachmentFence for Attachments {
    fn begin_chat_deletion(&self, chat_id: &str) -> AppResult<Release> {
        let deletion = self.0.begin_chat_deletion(chat_id).map_err(|e| e.to_string())?;
        Ok(Box::new(move || deletion.finish()))
    }
    fn revoke_chat(&self, chat_id: &str) {
        self.0.revoke_chat(chat_id);
    }
}

struct Fixture {
    display_images: Artifacts,
    html: Artifacts,
    operations: Arc<WorkspaceOperationRegistry>,
    subagents: Subagents,
    attachments: Attachments,
}

impl ChatApplicationDeps for Fixture {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        &Store
    }
    fn get_workspace(&self, _id: &str) -> AppResult<Option<Object>> {
        Ok(None)
    }
    fn generation(&self) -> &dyn ChatGenerationControl {
        &Generation
    }
    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.display_images
    }
    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.html
    }
    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit {
        &Open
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
    fn attachments(&self) -> Option<&dyn ChatAttachmentFence> {
        Some(&self.attachments)
    }
}

/// ts: all chat deletion paths fence uploads and clear them only at durable roll-forward
#[test]
fn all_chat_deletion_paths_fence_uploads_and_clear_them_only_at_durable_roll_forward() {
    for failure in ["none", "preflight", "after-tombstone"] {
        let attachments = AttachmentStore::default();
        let input = json!({ "kind": "text", "name": "private.txt", "mimeType": "text/plain", "text": "private" });
        let record = attachments.upload("device-1", "chat-1", &input).unwrap();
        let record_ids = json!([record.get("id").and_then(Value::as_str).unwrap()]);
        let upload = attachments.begin_upload("device-1", "chat-1").unwrap();
        let app = ChatApplicationService::new(Arc::new(Fixture {
            display_images: Artifacts { fail_delete: failure == "after-tombstone" },
            html: Artifacts { fail_delete: false },
            operations: Arc::new(WorkspaceOperationRegistry::new()),
            subagents: Subagents::default(),
            attachments: Attachments(attachments.clone()),
        }));
        let fenced = attachments.clone();
        let assert_current = move |_: &Object| -> AppResult<()> {
            assert!(fenced.begin_upload("device-2", "chat-1").is_err());
            if failure == "preflight" {
                return Err("revision changed".to_owned());
            }
            Ok(())
        };
        let removal =
            app.remove("chat-1", &ChatMutationOptions { assert_current: Some(&assert_current), ..Default::default() });
        assert!(upload.assert_current().is_err());
        upload.release();
        if failure == "none" {
            removal.unwrap();
        } else {
            assert!(removal.is_err());
        }
        if failure == "preflight" {
            let consumed = attachments.consume("device-1", "chat-1", Some(&record_ids)).unwrap().unwrap();
            assert_eq!(consumed[0].get("text").and_then(Value::as_str), Some("private"));
        } else {
            assert!(attachments.consume("device-1", "chat-1", Some(&record_ids)).is_err());
        }
        if failure == "after-tombstone" {
            assert!(attachments.begin_upload("device-1", "chat-1").is_err());
        } else {
            attachments.begin_upload("device-1", "chat-1").unwrap().release();
        }
    }
}
