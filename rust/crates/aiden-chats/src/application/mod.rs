//! `main/services/chat-application-service.ts`: the one chat service every surface (desktop
//! window, paired devices, `aiden serve`) creates, reads, renames, moves, promotes and deletes
//! chats through, so each surface keeps the same commit gates, deletion fences and roll-forward
//! boundary.
//!
//! The TS service takes its collaborators as a dependency object; here they are the
//! [`ChatApplicationDeps`] trait (optional TS dependencies are defaulted methods that keep the
//! TS behaviour of an absent dependency) and the [`ChatApplicationStore`] port, implemented for
//! [`ChatStore`]. Design-mode canvas cleanup, carry, grants, style watches, consent, entry
//! placement, and cross-window refused-edit barriers plug in through the traits in [`design`].
//! Idle prompt-cache warmers are a later feature (agent.md: "cache warming ... later"), so the
//! deleted chat's warmer release is the defaulted [`ChatApplicationDeps::release_chat_cache_warmer`].

pub mod chat_workspace_gate;
pub mod design;
pub mod operations;
pub mod scratch;

use std::path::Path;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_protocol::chat_message_contract::{AppendReconciliationFailureKind, append_reconciliation_failure_message};

use crate::contracts::chat_surface;
use crate::read_markers::ChatReadMarkerStore;
use crate::store::{ChatStore, ChatStoreError, DEFAULT_WORKSPACE_ID, NewChat};
use crate::title::assert_rename_allowed_from_chat;
use crate::triage::ChatTriageStore;

pub use design::{
    DESIGN_MODE_UNAVAILABLE_MESSAGE, DeletedChatCanvasRecovery, DesignCanvasCarry, DesignCanvasCarryInput,
    DesignCanvasCarryOutcome, DesignChatCleanup, DesignChatCleanupScope, DesignPagesOnEntry, DesignRefusedWorkspaces,
    DesignRefusedWorkspacesPort, InvalidSaveSettlement, REFUSED_DESIGN_MOVE_ERROR, SetDesignModeOptions,
    recover_deleted_chat_canvas,
};
pub use operations::{
    OwnedWorkspaceOperation, WorkspaceOperationAdmission, WorkspaceOperationDocumentOwner, WorkspaceOperationRegistry,
    admit_owned_workspace_operation,
};
pub use scratch::{
    AttachScratchFileEntry, InspectAttachFilesResult, ScratchCopyTransaction,
    copy_scratch_files_to_workspace_with_rollback, inspect_scratch_folder_files,
};

/// A refusal or failure, with the TS message.
pub type AppResult<T> = Result<T, String>;
/// A begin-call's release function (`() => void`).
pub type Release = Box<dyn FnOnce() + Send>;
/// `assertCurrent(chat)` against the chat as stored.
pub type ChatCheck<'a> = &'a dyn Fn(&Object) -> AppResult<()>;
/// `assertCurrent()` for a new chat; owned so a store can run it right before its final rename.
pub type CreateCheck = Arc<dyn Fn() -> AppResult<()> + Send + Sync>;

/// `ASSISTANT_WORKSPACE_ID`.
pub const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// `persistedChatWorkspaceId(workspaceId)`.
pub fn persisted_chat_workspace_id(chat: &Object) -> String {
    chat.get("workspaceId").and_then(Value::as_str).unwrap_or(DEFAULT_WORKSPACE_ID).to_owned()
}

fn flag(object: &Object, key: &str) -> bool {
    object.get(key).and_then(Value::as_bool) == Some(true)
}

fn text<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// `analyticsWorkspaceKind(workspace)` over a workspace record (`chat_created.workspace_kind`).
pub fn analytics_workspace_kind(workspace: Option<&Object>) -> &'static str {
    match workspace {
        None => "none",
        Some(w) if flag(w, "noWorkspace") => "none",
        Some(w) if flag(w, "managedWorktree") => "worktree",
        Some(w) if flag(w, "scratch") => "scratch",
        Some(_) => "folder",
    }
}

fn blocked() -> String {
    append_reconciliation_failure_message(AppendReconciliationFailureKind::Blocked).to_owned()
}

/// `ChatApplicationOwner`: the renderer document (or device session) a create belongs to.
pub trait ChatApplicationOwner: WorkspaceOperationDocumentOwner {
    /// `documentId`.
    fn document_id(&self) -> &str;
}

/// `ParsedPublicChatCreate`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicChatCreate {
    /// The workspace the chat is made in.
    pub workspace_id: String,
    /// Title; the default title when absent.
    pub title: Option<String>,
    /// Provider.
    pub provider_id: Option<String>,
    /// Model.
    pub model: Option<String>,
}

/// What `chatStore.create` receives.
pub struct ChatCreateInput<'a> {
    /// The parsed request.
    pub create: &'a PublicChatCreate,
    /// `startedBy` lineage.
    pub started_by: Option<&'a Value>,
    /// The commit fence.
    pub assert_current: CreateCheck,
}

/// Why `chatStore.create` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatCreateFailure {
    /// `ChatCreateReconciliationRequiredError`.
    ReconciliationRequired,
    /// Anything else, with its message.
    Failed(String),
}

/// The chat store calls the service makes (`Pick<typeof chatStore, ...>`).
pub trait ChatApplicationStore: Send + Sync {
    /// `list(workspaceId?)`.
    fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>>;
    /// `listRegular(workspaceId?)`.
    fn list_regular(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>>;
    /// `listSummaryMetadata()`; `None` when the index is unavailable.
    fn list_summary_metadata(&self) -> Option<AppResult<Vec<Object>>> {
        None
    }
    /// `getWithImageReferences(id)`: never reads stored image bytes.
    fn get(&self, id: &str) -> AppResult<Option<Object>>;
    /// `create(input)`.
    fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure>;
    /// `rename(id, title, assertCurrent)`.
    fn rename(&self, id: &str, title: &str, assert_current: ChatCheck<'_>) -> AppResult<Object>;
    /// `setChatModelSelection(id, providerId, model, assertCurrent, thinkingLevel)`.
    fn set_chat_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: ChatCheck<'_>,
        thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object>;
    /// `setDesignMode(id, enabled, assertCurrent)`.
    fn set_design_mode(&self, id: &str, enabled: bool, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        let _ = (id, enabled, assert_current);
        Err(DESIGN_MODE_UNAVAILABLE_MESSAGE.to_owned())
    }
    /// `moveEmptyChatToWorkspace(id, workspaceId, assertCurrent)`.
    fn move_empty_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> AppResult<Object>;
    /// `remove(id, assertCurrent)`: the fence sees `None` for a chat that is already gone.
    fn remove(&self, id: &str, assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()>;
    /// `promoteEphemeralChat(id, assertAllowed)`; `None` when unavailable.
    fn promote_ephemeral_chat(&self, id: &str, assert_current: ChatCheck<'_>) -> Option<AppResult<Object>> {
        let _ = (id, assert_current);
        None
    }
    /// `attachChatToWorkspace(id, workspaceId, assertCurrent)`; `None` when unavailable.
    fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> Option<AppResult<Object>> {
        let _ = (id, workspace_id, assert_current);
        None
    }
    /// `chatForRenderer(chat)`.
    fn renderer_chat(&self, chat: &Object) -> Object {
        crate::renderer::chat_for_renderer(chat)
    }
}

fn store_fence<'a>(check: ChatCheck<'a>) -> impl Fn(&Object) -> Result<(), ChatStoreError> + 'a {
    move |chat| check(chat).map_err(ChatStoreError::Refused)
}

impl ChatApplicationStore for ChatStore {
    fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        ChatStore::list(self, workspace_id).map_err(|e| e.to_string())
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        ChatStore::list_regular(self, workspace_id).map_err(|e| e.to_string())
    }
    fn list_summary_metadata(&self) -> Option<AppResult<Vec<Object>>> {
        Some(ChatStore::list_summary_metadata(self).map_err(|e| e.to_string()))
    }
    fn get(&self, id: &str) -> AppResult<Option<Object>> {
        self.get_with_image_references(id).map_err(|e| e.to_string())
    }
    fn create(&self, input: ChatCreateInput<'_>) -> Result<Object, ChatCreateFailure> {
        let check = Arc::clone(&input.assert_current);
        let fence = move || check().map_err(ChatStoreError::Refused);
        ChatStore::create(
            self,
            NewChat {
                id: None,
                title: input.create.title.clone(),
                workspace_id: Some(input.create.workspace_id.clone()),
                bot_id: None,
                owner: None,
                started_by: input.started_by.cloned(),
                ephemeral: false,
                provider_id: input.create.provider_id.clone(),
                model: input.create.model.clone(),
                assert_current: Some(&fence),
            },
        )
        .map_err(|error| match error {
            ChatStoreError::ReconciliationRequired { .. } => ChatCreateFailure::ReconciliationRequired,
            other => ChatCreateFailure::Failed(other.to_string()),
        })
    }
    fn rename(&self, id: &str, title: &str, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        let fence = store_fence(assert_current);
        ChatStore::rename(self, id, title, Some(&fence)).map_err(|e| e.to_string())
    }
    fn set_chat_model_selection(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
        assert_current: ChatCheck<'_>,
        thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        let fence = store_fence(assert_current);
        ChatStore::set_chat_model_selection(self, id, provider_id, model, Some(&fence), thinking_level)
            .map_err(|e| e.to_string())
    }
    fn set_design_mode(&self, id: &str, enabled: bool, assert_current: ChatCheck<'_>) -> AppResult<Object> {
        let fence = store_fence(assert_current);
        ChatStore::set_design_mode(self, id, enabled, &fence).map_err(|e| e.to_string())
    }
    fn move_empty_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> AppResult<Object> {
        let fence = store_fence(assert_current);
        self.move_empty_chat_to_workspace_if(id, workspace_id, &fence).map_err(|e| e.to_string())
    }
    fn remove(&self, id: &str, assert_current: &dyn Fn(Option<&Object>) -> AppResult<()>) -> AppResult<()> {
        let fence = |chat: Option<&Object>| assert_current(chat).map_err(ChatStoreError::Refused);
        self.remove_if(id, Some(&fence)).map_err(|e| e.to_string())
    }
    fn promote_ephemeral_chat(&self, id: &str, assert_current: ChatCheck<'_>) -> Option<AppResult<Object>> {
        let fence = store_fence(assert_current);
        Some(self.promote_ephemeral_if(id, &fence).map_err(|e| e.to_string()))
    }
    fn attach_chat_to_workspace(
        &self,
        id: &str,
        workspace_id: &str,
        assert_current: ChatCheck<'_>,
    ) -> Option<AppResult<Object>> {
        let fence = store_fence(assert_current);
        Some(ChatStore::attach_chat_to_workspace(self, id, workspace_id, &fence).map_err(|e| e.to_string()))
    }
    fn renderer_chat(&self, chat: &Object) -> Object {
        ChatStore::renderer_chat(self, chat)
    }
}

/// The generation-side calls (`Pick<typeof llmClient, ...>`).
pub trait ChatGenerationControl: Send + Sync {
    fn is_chat_owned_by_inactive_renderer(&self, chat_id: &str) -> bool;
    fn is_chat_busy(&self, chat_id: &str) -> bool;
    fn wait_for_chat_idle(&self, chat_id: &str) -> bool;
    fn requires_append_reconciliation(&self, document_id: &str) -> bool;
    fn mark_append_reconciliation_required(&self, document_id: &str);
    fn clear_append_reconciliation_required(&self, document_id: &str);
    fn begin_chat_workspace_change(&self, chat_id: &str) -> Option<Release>;
    fn begin_chat_deletion(&self, chat_id: &str) -> Release;
    fn cancel_chat(&self, chat_id: &str) -> AppResult<()>;
    /// Drains queued post-turn side effects for `chat_id` before moving, attaching, or deleting it (`#1165`).
    fn drain_post_turn_settlement(&self, _chat_id: &str) {}
}

/// A staged artifact store (`displayImageArtifactStore`, `generativeUiArtifactStore`).
pub trait StagedArtifactStore: Send + Sync {
    /// `availability()`: `Err(reason)` when the store cannot be inspected.
    fn availability(&self) -> Result<(), String>;
    /// `hasPending(chatId)`.
    fn has_pending(&self, chat_id: &str) -> AppResult<bool>;
    /// `deleteChat(chatId)`.
    fn delete_chat(&self, chat_id: &str) -> AppResult<()>;
}

/// `PendingChatDeletionStore` plus the tombstone write (`subagentRunStore`).
pub trait ChatDeletionJournal: Send + Sync {
    /// `deleteChat(chatId)`: installs the durable tombstone.
    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `completeChatDeletion(chatId)`.
    fn complete_chat_deletion(&self, chat_id: &str) -> AppResult<()>;
    /// `pendingChatDeletions()`.
    fn pending_chat_deletions(&self) -> AppResult<Vec<String>>;
}

/// `workspaceMutationGate.admit(workspaceId)`'s handle.
pub trait WorkspaceMutationAdmission: Send + Sync {
    /// `signal.aborted`.
    fn aborted(&self) -> bool;
    /// `release()`.
    fn release(&self);
}

/// `Pick<typeof workspaceMutationGate, "admit">`.
pub trait WorkspaceMutationAdmit: Send + Sync {
    /// `admit(workspaceId)`: refused while the workspace is changing.
    fn admit(&self, workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>>;
}

/// `followThrough`: a chat's background jobs and followed pull requests.
pub trait ChatFollowThrough: Send + Sync {
    /// `beginMove(chatId)`.
    fn begin_move(&self, chat_id: &str) -> AppResult<Option<Release>> {
        let _ = chat_id;
        Ok(None)
    }
    /// `deleteChat(chatId)`.
    fn delete_chat(&self, chat_id: &str) -> AppResult<()>;
    /// `restoreChat(chatId)`: the delete rolled back, the retained chat's answers count again.
    fn restore_chat(&self, chat_id: &str) {
        let _ = chat_id;
    }
}

/// `Pick<AidenRemoteAttachmentStore, "beginChatDeletion" | "revokeChat">`.
pub trait ChatAttachmentFence: Send + Sync {
    /// `beginChatDeletion(chatId)`: refuses uploads to the chat until the release runs.
    fn begin_chat_deletion(&self, chat_id: &str) -> AppResult<Release>;
    /// `revokeChat(chatId)`.
    fn revoke_chat(&self, chat_id: &str);
}

/// One Inbox store holding a chat's state (`{ remove(chatId) }`).
pub trait ChatInboxStateStore: Send + Sync {
    /// `remove(chatId)`.
    fn remove(&self, chat_id: &str) -> AppResult<()>;
}

impl StagedArtifactStore for crate::display_image_store::DisplayImageArtifactStore {
    fn availability(&self) -> Result<(), String> {
        match crate::display_image_store::DisplayImageArtifactStore::availability(self) {
            Ok(crate::display_image_store::DisplayImageAvailability::Available) => Ok(()),
            Ok(_) => Err("Visual artifact staging is unavailable.".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn has_pending(&self, chat_id: &str) -> AppResult<bool> {
        crate::display_image_store::DisplayImageArtifactStore::has_pending(self, chat_id)
            .map_err(|error| error.to_string())
    }

    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        crate::display_image_store::DisplayImageArtifactStore::delete_chat(self, chat_id)
            .map_err(|error| error.to_string())
    }
}

impl ChatInboxStateStore for ChatTriageStore {
    fn remove(&self, chat_id: &str) -> AppResult<()> {
        ChatTriageStore::remove(self, chat_id).map_err(|e| e.to_string())
    }
}

impl ChatInboxStateStore for ChatReadMarkerStore {
    fn remove(&self, chat_id: &str) -> AppResult<()> {
        ChatReadMarkerStore::remove(self, chat_id).map_err(|e| e.to_string())
    }
}

/// `ChatInboxStateStores`.
#[derive(Clone, Copy, Default)]
pub struct ChatInboxStateStores<'a> {
    /// Read markers.
    pub read_markers: Option<&'a dyn ChatInboxStateStore>,
    /// Triage.
    pub triage: Option<&'a dyn ChatInboxStateStore>,
}

/// `forgetChatInboxState(stores, chatId, logError)`: drops a deleted chat's read marker and
/// triage. Shared by the live delete and the startup roll-forward. Best effort: each store is
/// cleared on its own and a failure is logged, never returned.
pub fn forget_chat_inbox_state(stores: ChatInboxStateStores<'_>, chat_id: &str, log_error: &dyn Fn(&str, &str, &str)) {
    for store in [stores.read_markers, stores.triage].into_iter().flatten() {
        if let Err(error) = store.remove(chat_id) {
            log_error("chats", "Could not clear the deleted chat's Inbox state.", &error);
        }
    }
}

/// `reconcilePendingChatDeletions(store, removeChat)`: finish crash-interrupted cross-store
/// deletes before any surface can replay a chat whose private history is already gone.
pub fn reconcile_pending_chat_deletions(
    store: &dyn ChatDeletionJournal,
    mut remove_chat: impl FnMut(&str) -> AppResult<()>,
) -> AppResult<()> {
    for chat_id in store.pending_chat_deletions()? {
        remove_chat(&chat_id)?;
        store.complete_chat_deletion(&chat_id)?;
    }
    Ok(())
}

/// A hidden workspace held for a chat moving to No workspace (`reserveNoWorkspace`).
pub struct NoWorkspaceReservation {
    /// The fresh workspace record.
    pub workspace: Object,
    /// Lets other chats use it again.
    pub release: Release,
}

/// `ChatApplicationDependencies`. Required TS dependencies are required methods; optional ones
/// default to what the TS service does when the dependency is absent.
pub trait ChatApplicationDeps: Send + Sync {
    /// `chatStore`.
    fn chat_store(&self) -> &dyn ChatApplicationStore;
    /// `configStore.getWorkspace(id)`.
    fn get_workspace(&self, id: &str) -> AppResult<Option<Object>>;
    /// `llmClient`.
    fn generation(&self) -> &dyn ChatGenerationControl;
    /// `displayImageArtifactStore`.
    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore;
    /// `generativeUiArtifactStore`.
    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore;
    /// `workspaceMutationGate`.
    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit;
    /// `workspaceOperationRegistry`.
    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry>;
    /// `subagentRunStore`.
    fn subagent_runs(&self) -> &dyn ChatDeletionJournal;
    /// `piRuntimeEffectStore.deleteChat(chatId)`.
    fn delete_pi_runtime_effects(&self, chat_id: &str) -> AppResult<()>;
    /// `piCompactionSessionStore.deleteChat(chatId)`.
    fn delete_pi_compaction_session(&self, chat_id: &str) -> AppResult<()>;
    /// `logError(area, message, error)`.
    fn log_error(&self, area: &str, message: &str, error: &str);
    /// `assertAgentMayWriteConfigPath` as a predicate: a scratch file Attach never lists or copies.
    fn is_protected_scratch_destination(&self, relative_posix: &str, full: &Path) -> bool;
    /// `workspaceFolderMissing(workspace)`: `Some(WorkspaceFolderMissingError message)` when the
    /// workspace's folder is gone.
    fn workspace_folder_missing(&self, workspace: &Object) -> AppResult<Option<String>>;
    /// `assertManagedWorktreeAdmission(workspace)`.
    fn assert_managed_worktree_admission(&self, workspace: &Object) -> AppResult<()>;

    /// `piCompactionSessionStore.recordWorkspaceAttached(chatId, boundary)`.
    fn record_workspace_attached(&self, chat_id: &str, boundary: &Value) -> AppResult<()> {
        let _ = (chat_id, boundary);
        Ok(())
    }
    /// `toolOutputStore.deleteByChat(chatId)`.
    fn delete_tool_outputs(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `mcpApps.deleteChat(chatId)`: the connector apps the chat showed, and what they told the model.
    fn delete_mcp_apps(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `chatPullRequestStore.deleteChat(chatId)`.
    fn delete_chat_pull_requests(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `memoryStore.deleteSourceChat(chatId, scope?)`; `scope_workspace_id` names a
    /// `{ kind: "workspace", id }` scope.
    fn delete_source_chat_memory(&self, chat_id: &str, scope_workspace_id: Option<&str>) -> AppResult<()> {
        let _ = (chat_id, scope_workspace_id);
        Ok(())
    }
    /// `memoryStore.deleteSourceChatDocuments(chatId)`.
    fn delete_source_chat_documents(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `followThrough`.
    fn follow_through(&self) -> Option<&dyn ChatFollowThrough> {
        None
    }
    /// `attachments`.
    fn attachments(&self) -> Option<&dyn ChatAttachmentFence> {
        None
    }
    /// `visualSnapshots.cancelChat(chatId)`.
    fn cancel_visual_snapshots(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `releaseChatContext(chatId)`: per-chat caches, spending and interrupted waits.
    fn release_chat_context(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `invalidateChatWorkspaceContext(chatId)`.
    fn invalidate_chat_workspace_context(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `releaseChatCacheWarmer(chatId)`: the deleted chat's idle cache warmer stops.
    fn release_chat_cache_warmer(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `forgetDeletedChat(chatId)`: best-effort scratch cleanup; must not block the delete.
    fn forget_deleted_chat(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `resetChatWorkspaceSession(chatId)`.
    fn reset_chat_workspace_session(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `inboxState`.
    fn inbox_state(&self) -> ChatInboxStateStores<'_> {
        ChatInboxStateStores::default()
    }
    /// `afterChatRemoved(workspaceId)`: a No workspace chat's hidden folder may go with it.
    fn after_chat_removed(&self, workspace_id: &str) -> AppResult<()> {
        let _ = workspace_id;
        Ok(())
    }
    /// Whether `reserveNoWorkspace` exists.
    fn can_reserve_no_workspace(&self) -> bool {
        false
    }
    /// `reserveNoWorkspace()`; `None` when No workspace chats are unavailable.
    fn reserve_no_workspace(&self) -> Option<AppResult<NoWorkspaceReservation>> {
        None
    }
    /// `scheduledTasks.releaseOriginChat(chatId)`.
    fn release_origin_chat_tasks(&self, chat_id: &str) -> AppResult<()> {
        let _ = chat_id;
        Ok(())
    }
    /// `scheduledTasks.releaseMovedChat ?? releaseOriginChat`.
    fn release_moved_chat_tasks(&self, chat_id: &str) -> AppResult<()> {
        self.release_origin_chat_tasks(chat_id)
    }
    /// `reportAnalyticsEvent(event, props)`: registry events only.
    fn report_analytics(&self, event: &str, props: Object) {
        let _ = (event, props);
    }
    /// `designCanvasCleanup`: drops a deleted or moved chat's comments, view, claim and artifacts.
    fn design_canvas_cleanup(&self) -> Option<&dyn DesignChatCleanup> {
        None
    }
    /// `designCanvasCarry`: carries a No workspace chat's canvas into its target project workspace.
    fn design_canvas_carry(&self) -> Option<&dyn DesignCanvasCarry> {
        None
    }
    /// `designGrants.revokeChat(chatId)`: ends a chat's `aiden-design` grant.
    fn revoke_design_grant(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `designStylesWatch.clearChat(chatId)`: clears a chat's `DESIGN.md` watches.
    fn clear_design_styles_watch(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `designModeConsent.forgetDecline(chatId)`: forgets the person's "Not now" once they open
    /// design mode themselves.
    fn forget_design_mode_decline(&self, chat_id: &str) {
        let _ = chat_id;
    }
    /// `designRefusedWorkspaces`: authoritative cross-window tracker of workspaces with refused
    /// Design canvas edits and move-commit barriers.
    fn design_refused_workspaces(&self) -> Option<&dyn DesignRefusedWorkspacesPort> {
        None
    }
    /// `trackDesignOperation`: brackets chat mutations that may reach Design canvas cleanup,
    /// carry, or entry placement from admission through settlement.
    fn begin_design_operation(&self) -> Option<Release> {
        None
    }
    /// `designPagesOnEntry(chat, workspaceRoot)`: runs once design mode turns on to claim the
    /// chat's page and place earlier HTML pages.
    fn design_pages_on_entry(&self) -> Option<&dyn DesignPagesOnEntry> {
        None
    }
}

/// `ChatApplicationMutationOptions`.
#[derive(Clone, Copy, Default)]
pub struct ChatMutationOptions<'a> {
    /// `assertCurrent(chat)`.
    pub assert_current: Option<ChatCheck<'a>>,
    /// Renderer-initiated rename/delete refuses feature-owned chats.
    pub reject_feature_owned: bool,
    /// Told once the deletion's durable tombstone is installed: from here startup only rolls the
    /// deletion forward.
    pub on_deletion_roll_forward: Option<&'a dyn Fn()>,
}

/// `create`'s options.
#[derive(Clone, Default)]
pub struct ChatCreateOptions {
    /// `reportAnalytics: false` keeps `chat_created` unsent (an outside MCP app made the chat).
    pub skip_analytics: bool,
    /// `startedBy` lineage.
    pub started_by: Option<Value>,
}

/// `reconciliation` on a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReconciliation {
    /// The chat.
    pub chat_id: String,
    /// Its persisted workspace.
    pub workspace_id: String,
}

/// `get(chatId)`'s result.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRead {
    /// The renderer-safe chat.
    pub chat: Option<Object>,
    /// A staged image or HTML artifact still waits for recovery.
    pub image_artifact_recovery_pending: bool,
    /// A staged artifact store cannot be inspected.
    pub image_artifact_recovery_unavailable: bool,
    /// Set when an inactive renderer still owns the chat's generation.
    pub reconciliation: Option<ChatReconciliation>,
}

/// `AttachFileAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachFileAction {
    /// Leave the scratch files behind.
    Trash,
    /// Copy them into the workspace.
    Copy,
}

/// A workspace id or `NO_WORKSPACE_MOVE_TARGET`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachTarget {
    /// An existing workspace.
    Workspace(String),
    /// A fresh No workspace folder of the chat's own.
    NoWorkspace,
}

/// `attachToWorkspace`'s options.
#[derive(Clone, Copy, Default)]
pub struct AttachOptions<'a> {
    /// Fences and ownership refusal.
    pub mutation: ChatMutationOptions<'a>,
    /// What happens to scratch files.
    pub file_action: Option<AttachFileAction>,
    /// The requesting document.
    pub owner: Option<&'a dyn ChatApplicationOwner>,
}

/// `AttachToWorkspaceResult<Chat>`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttachToWorkspaceResult {
    /// The moved chat, renderer-safe.
    pub chat: Object,
    /// Workspace-relative paths of copied scratch files.
    pub copied_paths: Vec<String>,
    /// Where the chat was.
    pub old_workspace_id: String,
    /// `Some(false)` when carrying the private Design canvas exceeded limits or failed; `None`
    /// otherwise (matches TS `...(canvasCarried === false ? { canvasCarried } : {})`).
    pub canvas_carried: Option<bool>,
}

/// `ChatDeletionSettlement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatDeletionSettlement {
    Completed,
    RolledBack,
    RollForwardPending,
}

fn chat_deletion_settlement(admission_released: bool, chat_removed: bool) -> ChatDeletionSettlement {
    if !admission_released {
        ChatDeletionSettlement::RollForwardPending
    } else if chat_removed {
        ChatDeletionSettlement::Completed
    } else {
        ChatDeletionSettlement::RolledBack
    }
}

#[derive(Default)]
struct DeletionProgress {
    finish_attachment: Option<Release>,
    release_admission: bool,
    chat_removed: bool,
    roll_forward_published: bool,
}

struct ReleaseGuard(Option<Release>);

impl ReleaseGuard {
    fn new(release: Release) -> Self {
        Self(Some(release))
    }
}

impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

/// `createChatApplicationService(deps)`.
pub struct ChatApplicationService<D> {
    deps: Arc<D>,
}

impl<D> Clone for ChatApplicationService<D> {
    fn clone(&self) -> Self {
        Self { deps: Arc::clone(&self.deps) }
    }
}

impl<D: ChatApplicationDeps + 'static> ChatApplicationService<D> {
    /// `createChatApplicationService(deps)`.
    pub fn new(deps: Arc<D>) -> Self {
        Self { deps }
    }

    /// The dependencies.
    pub fn deps(&self) -> &Arc<D> {
        &self.deps
    }

    fn store(&self) -> &dyn ChatApplicationStore {
        self.deps.chat_store()
    }

    fn renderer(&self, chat: &Object) -> Object {
        self.store().renderer_chat(chat)
    }

    fn track_design_op(&self) -> Option<ReleaseGuard> {
        self.deps.begin_design_operation().map(ReleaseGuard::new)
    }

    fn mark_reconciliation_required(&self, owner: &dyn ChatApplicationOwner) -> String {
        let document = owner.document_id().to_owned();
        self.deps.generation().mark_append_reconciliation_required(&document);
        let deps = Arc::clone(&self.deps);
        // The listener lives as long as the document: its removal handle is intentionally kept.
        let remove = owner.on_invalidated(Box::new(move || {
            deps.generation().clear_append_reconciliation_required(&document);
        }));
        std::mem::forget(remove);
        blocked()
    }

    /// `list(workspaceId?)`.
    pub fn list(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        self.store().list(workspace_id)
    }

    /// `listRegular(workspaceId?)`.
    pub fn list_regular(&self, workspace_id: Option<&str>) -> AppResult<Vec<Object>> {
        self.store().list_regular(workspace_id)
    }

    /// `listSummaryMetadata()`.
    pub fn list_summary_metadata(&self) -> AppResult<Vec<Object>> {
        self.store()
            .list_summary_metadata()
            .unwrap_or_else(|| Err("The transcript-free chat summary index is unavailable.".to_owned()))
    }

    /// `get(chatId)`: the renderer-safe chat with its staged-artifact recovery gates. Stored image
    /// bytes are never read here; the window loads them itself.
    pub fn get(&self, chat_id: &str) -> AppResult<ChatRead> {
        let generation = self.deps.generation();
        let mut reconciliation_required = false;
        if generation.is_chat_owned_by_inactive_renderer(chat_id) {
            reconciliation_required = !generation.wait_for_chat_idle(chat_id);
        }
        let images = self.deps.display_image_artifacts();
        let html = self.deps.generative_ui_artifacts();
        let images_available = images.availability().is_ok();
        let html_available = html.availability().is_ok();
        let unavailable = !images_available || !html_available;
        let chat = self.store().get(chat_id)?;
        let staged_image = images_available && images.has_pending(chat_id)?;
        let staged_html = html_available && html.has_pending(chat_id)?;
        // TS `||=`: a timed-out wait already decided; no second owner check.
        reconciliation_required = reconciliation_required || generation.is_chat_owned_by_inactive_renderer(chat_id);
        let pending = if (staged_image || staged_html) && !generation.is_chat_busy(chat_id) {
            let still_image = staged_image && images.has_pending(chat_id)?;
            let still_html = !still_image && staged_html && html.has_pending(chat_id)?;
            (still_image || still_html) && !generation.is_chat_busy(chat_id)
        } else {
            false
        };
        let reconciliation = reconciliation_required.then(|| ChatReconciliation {
            chat_id: chat_id.to_owned(),
            workspace_id: chat.as_ref().map_or_else(|| DEFAULT_WORKSPACE_ID.to_owned(), persisted_chat_workspace_id),
        });
        Ok(ChatRead {
            chat: chat.as_ref().map(|chat| self.renderer(chat)),
            image_artifact_recovery_pending: pending,
            image_artifact_recovery_unavailable: unavailable,
            reconciliation,
        })
    }

    /// `waitUntilIdle(chatId)`.
    pub fn wait_until_idle(&self, chat_id: &str) -> bool {
        self.deps.generation().wait_for_chat_idle(chat_id)
    }

    /// `create(input, owner, options)`: refused for the reserved Assistant workspace, while the
    /// owner needs append reconciliation, or across a workspace mutation; the store re-checks the
    /// owner and both admissions right before it commits.
    pub fn create(
        &self,
        input: &PublicChatCreate,
        owner: Arc<dyn ChatApplicationOwner>,
        options: &ChatCreateOptions,
    ) -> AppResult<Object> {
        let generation = self.deps.generation();
        if generation.requires_append_reconciliation(owner.document_id()) {
            return Err(blocked());
        }
        if input.workspace_id == ASSISTANT_WORKSPACE_ID {
            return Err("Ordinary chat creation cannot create Aiden Assistant chats.".to_owned());
        }
        let mutation: Arc<dyn WorkspaceMutationAdmission> =
            Arc::from(self.deps.workspace_mutation_gate().admit(&input.workspace_id)?);
        let operation = Arc::new(admit_owned_workspace_operation(
            self.deps.workspace_operations(),
            owner.as_ref(),
            &input.workspace_id,
        ));
        let result = (|| {
            let workspace = self
                .deps
                .get_workspace(&input.workspace_id)?
                .ok_or_else(|| "The selected workspace is no longer available.".to_owned())?;
            let assert_current: CreateCheck = {
                let (owner, mutation, operation, deps) =
                    (Arc::clone(&owner), Arc::clone(&mutation), Arc::clone(&operation), Arc::clone(&self.deps));
                Arc::new(move || {
                    if owner.is_destroyed() {
                        return Err("The renderer document is no longer active.".to_owned());
                    }
                    if mutation.aborted() || operation.aborted() {
                        return Err("The workspace changed before the chat was created.".to_owned());
                    }
                    if deps.generation().requires_append_reconciliation(owner.document_id()) {
                        return Err(blocked());
                    }
                    Ok(())
                })
            };
            let created = self.store().create(ChatCreateInput {
                create: input,
                started_by: options.started_by.as_ref(),
                assert_current,
            });
            match created {
                Ok(chat) => {
                    let chat = self.renderer(&chat);
                    if !options.skip_analytics {
                        let mut props = Object::new();
                        props.insert("workspace_kind", analytics_workspace_kind(Some(&workspace)).into());
                        self.deps.report_analytics("chat_created", props);
                    }
                    Ok(chat)
                }
                Err(ChatCreateFailure::ReconciliationRequired) => {
                    Err(self.mark_reconciliation_required(owner.as_ref()))
                }
                Err(ChatCreateFailure::Failed(message)) => Err(message),
            }
        })();
        operation.release();
        mutation.release();
        result
    }

    /// `rename(chatId, title, options)`.
    pub fn rename(&self, chat_id: &str, title: &str, options: &ChatMutationOptions<'_>) -> AppResult<Object> {
        let check = |chat: &Object| {
            assert_rename_allowed_from_chat(chat, options.reject_feature_owned)?;
            options.assert_current.map_or(Ok(()), |assert| assert(chat))
        };
        self.store().rename(chat_id, title, &check)
    }

    /// `setModelSelection(chatId, providerId, model, options, thinkingLevel)`: this chat only, and
    /// refused while a reply runs.
    pub fn set_model_selection(
        &self,
        chat_id: &str,
        provider_id: &str,
        model: &str,
        options: &ChatMutationOptions<'_>,
        thinking_level: Option<Option<&str>>,
    ) -> AppResult<Object> {
        const BUSY: &str = "Finish or stop the current response before changing this chat's model.";
        let generation = self.deps.generation();
        if generation.is_chat_busy(chat_id) {
            return Err(BUSY.to_owned());
        }
        let check = |chat: &Object| {
            assert_rename_allowed_from_chat(chat, options.reject_feature_owned)?;
            if let Some(assert) = options.assert_current {
                assert(chat)?;
            }
            if generation.is_chat_busy(chat_id) {
                return Err(BUSY.to_owned());
            }
            Ok(())
        };
        let updated = self.store().set_chat_model_selection(chat_id, provider_id, model, &check, thinking_level)?;
        Ok(self.renderer(&updated))
    }

    /// `setDesignMode(chatId, enabled, options)`: turn design mode on or off for one chat. Needs a
    /// project chat (a workspace with a folder, or a No workspace chat in Aiden's own folder).
    /// Turning it off is always allowed and revokes the chat's design grant and style watches.
    pub fn set_design_mode(
        &self,
        chat_id: &str,
        enabled: bool,
        options: &SetDesignModeOptions<'_>,
    ) -> AppResult<Object> {
        let _design_op = self.track_design_op();
        let turned_on = std::cell::Cell::new(false);
        let workspace_root = std::cell::RefCell::new(None::<String>);
        let check = |chat: &Object| {
            assert_rename_allowed_from_chat(chat, options.mutation.reject_feature_owned)?;
            if let Some(assert) = options.mutation.assert_current {
                assert(chat)?;
            }
            if !enabled {
                return Ok(());
            }
            let workspace = self.deps.get_workspace(&persisted_chat_workspace_id(chat))?;
            let Some(workspace) =
                workspace.filter(|w| text(w, "folderPath").is_some_and(|p| !p.is_empty()) || flag(w, "noWorkspace"))
            else {
                return Err(DESIGN_MODE_UNAVAILABLE_MESSAGE.to_owned());
            };
            turned_on.set(!flag(chat, "designMode"));
            *workspace_root.borrow_mut() = text(&workspace, "folderPath").filter(|p| !p.is_empty()).map(str::to_owned);
            Ok(())
        };
        let updated = self.store().set_design_mode(chat_id, enabled, &check)?;
        if !enabled {
            self.deps.revoke_design_grant(chat_id);
            self.deps.clear_design_styles_watch(chat_id);
        } else {
            self.deps.forget_design_mode_decline(chat_id);
        }
        if turned_on.get()
            && let Some(root) = workspace_root.into_inner()
            && self.deps.design_pages_on_entry().is_some()
        {
            if options.await_entry {
                if let Some(entry) = self.deps.design_pages_on_entry()
                    && let Err(error) = entry.on_entry(&updated, &root)
                {
                    self.deps.log_error("design", "Could not give the chat its page on the design canvas.", &error);
                }
            } else {
                let deps = Arc::clone(&self.deps);
                let chat_for_entry = updated.clone();
                std::thread::spawn(move || {
                    if let Some(entry) = deps.design_pages_on_entry()
                        && let Err(error) = entry.on_entry(&chat_for_entry, &root)
                    {
                        deps.log_error("design", "Could not give the chat its page on the design canvas.", &error);
                    }
                });
            }
        }
        Ok(self.renderer(&updated))
    }

    /// `moveEmptyToWorkspace(chatId, workspaceId, options)`.
    pub fn move_empty_to_workspace(
        &self,
        chat_id: &str,
        workspace_id: &str,
        options: &ChatMutationOptions<'_>,
    ) -> AppResult<Object> {
        let _design_op = self.track_design_op();
        let finish_move = self
            .deps
            .generation()
            .begin_chat_workspace_change(chat_id)
            .ok_or_else(|| "Finish or stop the current response before changing workspaces.".to_owned())?;
        self.deps.generation().drain_post_turn_settlement(chat_id);
        let mut finish_follow_through: Option<Release> = None;
        let result = (|| {
            if let Some(follow_through) = self.deps.follow_through() {
                finish_follow_through = follow_through.begin_move(chat_id)?;
            }
            let current = self.store().get(chat_id)?.ok_or_else(|| format!("Chat {chat_id} not found"))?;
            if current.contains_key("botId") {
                return Err("Bot conversations stay in their Aiden-managed folder.".to_owned());
            }
            if self.deps.get_workspace(workspace_id)?.is_none() {
                return Err(format!("Workspace {workspace_id} not found."));
            }
            let check = |chat: &Object| {
                if chat.contains_key("botId") {
                    return Err("Bot conversations stay in their Aiden-managed folder.".to_owned());
                }
                options.assert_current.map_or(Ok(()), |assert| assert(chat))
            };
            let moved = self.store().move_empty_chat_to_workspace(chat_id, workspace_id, &check)?;
            // A grant names the old workspace root; the canvas asks again for the new one.
            self.deps.revoke_design_grant(chat_id);
            self.deps.clear_design_styles_watch(chat_id);
            // The chat's view, comments, claim and artifacts on the old workspace's canvas
            // are no one's now, and an empty page made for it goes.
            let old_workspace_id = persisted_chat_workspace_id(&current);
            if let Some(cleanup) = self.deps.design_canvas_cleanup()
                && let Err(error) = cleanup.forget_chat(chat_id, &old_workspace_id, DesignChatCleanupScope::Move)
            {
                self.deps.log_error("design", "Could not clear the chat's view of its old workspace's canvas.", &error);
            }
            Ok(self.renderer(&moved))
        })();
        if let Some(finish) = finish_follow_through {
            finish();
        }
        finish_move();
        result
    }

    /// `promoteEphemeral(chatId, options)`: a temporary floating chat becomes a durable No
    /// workspace chat; `floating_chat_promoted` counts only a chat that really was temporary.
    pub fn promote_ephemeral(&self, chat_id: &str, options: &ChatMutationOptions<'_>) -> AppResult<Object> {
        let was_ephemeral = std::cell::Cell::new(false);
        let check = |chat: &Object| {
            assert_rename_allowed_from_chat(chat, options.reject_feature_owned)?;
            was_ephemeral.set(flag(chat, "ephemeral"));
            options.assert_current.map_or(Ok(()), |assert| assert(chat))
        };
        let promoted = self
            .store()
            .promote_ephemeral_chat(chat_id, &check)
            .unwrap_or_else(|| Err("Promoting temporary chats is not available.".to_owned()))?;
        if was_ephemeral.get() {
            let mut props = Object::new();
            props.insert("target", "chats".into());
            self.deps.report_analytics("floating_chat_promoted", props);
        }
        Ok(self.renderer(&promoted))
    }

    fn only_regular_or_temporary(chat: &Object, message: &str) -> AppResult<()> {
        match chat_surface(chat) {
            "regular" | "ephemeral" => Ok(()),
            _ => Err(message.to_owned()),
        }
    }

    fn has_sibling_chats(&self, workspace_id: &str, chat_id: &str) -> AppResult<bool> {
        Ok(self.store().list(Some(workspace_id))?.iter().any(|meta| text(meta, "id") != Some(chat_id)))
    }

    fn inspect_scratch(&self, folder: &str) -> AppResult<InspectAttachFilesResult> {
        let protected = |relative: &str, full: &Path| self.deps.is_protected_scratch_destination(relative, full);
        inspect_scratch_folder_files(Path::new(folder), &protected).map_err(|e| e.to_string())
    }

    /// `inspectAttachFiles(chatId)`: the files in a No workspace or temporary chat's own scratch
    /// folder. A legacy folder shared with sibling chats offers nothing.
    pub fn inspect_attach_files(&self, chat_id: &str) -> AppResult<InspectAttachFilesResult> {
        let chat = self.store().get(chat_id)?.ok_or_else(|| format!("Chat {chat_id} not found"))?;
        Self::only_regular_or_temporary(&chat, "Only regular or temporary chats can attach to a workspace.")?;
        let old_workspace_id = persisted_chat_workspace_id(&chat);
        let old_workspace = self.deps.get_workspace(&old_workspace_id)?;
        let Some(old_workspace) = old_workspace.filter(|w| flag(w, "noWorkspace")) else {
            return Err("Only No workspace or temporary chats can attach to a project workspace.".to_owned());
        };
        let Some(folder) = text(&old_workspace, "folderPath") else {
            return Ok(InspectAttachFilesResult::default());
        };
        if self.has_sibling_chats(&old_workspace_id, chat_id)? {
            return Ok(InspectAttachFilesResult::default());
        }
        self.inspect_scratch(folder)
    }

    /// `attachToWorkspace(chatId, target, options)`: moves a chat with its history to another
    /// workspace or to a fresh No workspace folder. A No workspace or temporary chat attaching to
    /// a project carries over (or leaves) its scratch files; any other move leaves files in place.
    pub fn attach_to_workspace(
        &self,
        chat_id: &str,
        target: &AttachTarget,
        options: &AttachOptions<'_>,
    ) -> AppResult<AttachToWorkspaceResult> {
        let _design_op = self.track_design_op();
        let to_no_workspace = *target == AttachTarget::NoWorkspace;
        if *target == AttachTarget::Workspace(ASSISTANT_WORKSPACE_ID.to_owned()) {
            return Err("A chat cannot move to the Assistant workspace.".to_owned());
        }
        if to_no_workspace && !self.deps.can_reserve_no_workspace() {
            return Err("No workspace chats are unavailable.".to_owned());
        }
        let finish_move = self
            .deps
            .generation()
            .begin_chat_workspace_change(chat_id)
            .ok_or_else(|| "Finish or stop the current response before moving this chat.".to_owned())?;
        self.deps.generation().drain_post_turn_settlement(chat_id);
        let mut state = AttachState::default();
        let result = self.attach_steps(chat_id, target, options, &mut state);
        if result.is_err()
            && let Some(rollback) = state.rollback.take()
        {
            rollback.rollback();
        }
        state.release_admissions();
        if let Some(reservation) = state.created_no_workspace.take() {
            if !state.committed
                && let Err(error) = self.deps.after_chat_removed(&reservation.0)
            {
                self.deps.log_error("workspace", "Could not release an unused No workspace folder.", &error);
            }
            (reservation.1)();
        }
        if let Some(finish) = state.finish_follow_through.take() {
            finish();
        }
        finish_move();
        result
    }

    fn attach_steps(
        &self,
        chat_id: &str,
        target: &AttachTarget,
        options: &AttachOptions<'_>,
        state: &mut AttachState,
    ) -> AppResult<AttachToWorkspaceResult> {
        let to_no_workspace = *target == AttachTarget::NoWorkspace;
        if let Some(follow_through) = self.deps.follow_through() {
            state.finish_follow_through = follow_through.begin_move(chat_id)?;
        }
        let current = self.store().get(chat_id)?.ok_or_else(|| format!("Chat {chat_id} not found"))?;
        Self::only_regular_or_temporary(&current, "Only regular or temporary chats can move to another workspace.")?;
        let old_workspace_id = persisted_chat_workspace_id(&current);
        if let AttachTarget::Workspace(target_id) = target
            && *target_id == old_workspace_id
        {
            return Err("This chat is already in that workspace.".to_owned());
        }
        let old_workspace = self
            .deps
            .get_workspace(&old_workspace_id)?
            .ok_or_else(|| format!("Workspace {old_workspace_id} not found."))?;
        let source_is_private = flag(&old_workspace, "noWorkspace");
        if to_no_workspace && source_is_private {
            return Err("This chat is already in No workspace.".to_owned());
        }
        if !source_is_private && options.file_action.is_some() {
            return Err("Only a No workspace or temporary chat can carry files into a workspace.".to_owned());
        }
        let target_workspace = match target {
            AttachTarget::NoWorkspace => {
                let reservation = self
                    .deps
                    .reserve_no_workspace()
                    .unwrap_or_else(|| Err("No workspace chats are unavailable.".to_owned()))?;
                let workspace = reservation.workspace;
                state.created_no_workspace =
                    Some((text(&workspace, "id").unwrap_or_default().to_owned(), reservation.release));
                workspace
            }
            AttachTarget::Workspace(target_id) => {
                let workspace =
                    self.deps.get_workspace(target_id)?.ok_or_else(|| format!("Workspace {target_id} not found."))?;
                if flag(&workspace, "noWorkspace") {
                    return Err("Choose a project workspace, or No workspace, for this chat.".to_owned());
                }
                workspace
            }
        };
        let target_workspace_id = text(&target_workspace, "id").unwrap_or_default().to_owned();
        let target_folder = text(&target_workspace, "folderPath")
            .ok_or_else(|| "The target workspace does not have a folder on disk.".to_owned())?
            .to_owned();
        if !to_no_workspace {
            if let Some(missing) = self.deps.workspace_folder_missing(&target_workspace)? {
                return Err(missing);
            }
            self.deps.assert_managed_worktree_admission(&target_workspace)?;
        }

        // Admit both workspaces in deterministic id order so concurrent mutations cannot race.
        let mut ids = [old_workspace_id.clone(), target_workspace_id.clone()];
        ids.sort();
        for workspace_id in &ids {
            state.mutations.push(self.deps.workspace_mutation_gate().admit(workspace_id)?);
            if let Some(owner) = options.owner {
                state.operations.push(admit_owned_workspace_operation(
                    self.deps.workspace_operations(),
                    owner,
                    workspace_id,
                ));
            }
        }
        let assert_admitted = |state: &AttachState| -> AppResult<()> {
            if options.owner.is_some_and(|owner| owner.is_destroyed()) {
                return Err("The renderer document is no longer active.".to_owned());
            }
            if state.mutations.iter().any(|m| m.aborted()) || state.operations.iter().any(|o| o.aborted()) {
                return Err("A workspace changed while attaching this chat.".to_owned());
            }
            Ok(())
        };

        if self.deps.design_refused_workspaces().is_some_and(|refused| refused.has(&old_workspace_id)) {
            return Err(REFUSED_DESIGN_MOVE_ERROR.to_owned());
        }

        let shared_legacy_scratch = source_is_private && self.has_sibling_chats(&old_workspace_id, chat_id)?;
        assert_admitted(state)?;
        if shared_legacy_scratch && options.file_action == Some(AttachFileAction::Copy) {
            return Err("This chat shares a legacy No workspace folder with other chats, so its files cannot be copied automatically.".to_owned());
        }
        let carries_scratch = source_is_private && !to_no_workspace && !shared_legacy_scratch;
        let old_folder = text(&old_workspace, "folderPath").map(str::to_owned);
        if carries_scratch
            && options.file_action.is_none()
            && let Some(folder) = &old_folder
        {
            let live = self.inspect_scratch(folder)?;
            assert_admitted(state)?;
            if live.has_files {
                return Err("Files were found in this chat's temporary folder. Choose whether to copy them to the workspace or discard them before attaching.".to_owned());
            }
        }

        let mut copied_paths = Vec::new();
        let mut copied = Vec::new();
        if carries_scratch
            && options.file_action == Some(AttachFileAction::Copy)
            && let Some(folder) = &old_folder
        {
            let protected = |relative: &str, full: &Path| self.deps.is_protected_scratch_destination(relative, full);
            let tx =
                copy_scratch_files_to_workspace_with_rollback(Path::new(folder), Path::new(&target_folder), &protected)
                    .map_err(|e| e.to_string())?;
            copied_paths.clone_from(&tx.copied_paths);
            copied.clone_from(&tx.copied);
            state.rollback = Some(tx);
            assert_admitted(state)?;
        }

        let was_ephemeral = std::cell::Cell::new(false);
        let updated = {
            let move_commit_guard: std::cell::RefCell<Option<ReleaseGuard>> = std::cell::RefCell::new(None);
            let check = |chat: &Object| {
                assert_admitted(state)?;
                Self::only_regular_or_temporary(
                    chat,
                    "Only regular or temporary chats can move to another workspace.",
                )?;
                if persisted_chat_workspace_id(chat) != old_workspace_id {
                    return Err("This chat's workspace changed before it could move.".to_owned());
                }
                was_ephemeral.set(flag(chat, "ephemeral"));
                if let Some(assert) = options.mutation.assert_current {
                    assert(chat)?;
                }
                // Atomically verify no refusal exists and hold the move-commit barrier through the
                // durable chat-store write so a concurrent invalid save cannot mark
                // `old_workspace_id` while the workspace assignment is committing.
                if let Some(refused) = self.deps.design_refused_workspaces() {
                    let release = refused.begin_move_commit(&old_workspace_id)?;
                    *move_commit_guard.borrow_mut() = Some(ReleaseGuard::new(release));
                }
                Ok(())
            };
            self.store()
                .attach_chat_to_workspace(chat_id, &target_workspace_id, &check)
                .unwrap_or_else(|| Err("Moving chats between workspaces is not available.".to_owned()))
        }?;
        state.committed = true;
        state.rollback = None;
        if was_ephemeral.get() {
            let mut props = Object::new();
            props.insert("target", if to_no_workspace { "chats" } else { "workspace" }.into());
            self.deps.report_analytics("floating_chat_promoted", props);
        }

        let mut boundary = Object::new();
        boundary.insert("targetWorkspaceId", target_workspace_id.clone().into());
        boundary.insert("targetWorkspaceName", text(&target_workspace, "name").unwrap_or_default().into());
        boundary.insert("targetFolderPath", target_folder.clone().into());
        boundary
            .insert("copiedPaths", Value::Array(copied_paths.iter().map(|path| Value::from(path.clone())).collect()));
        boundary.insert("from", if source_is_private { "private-folder" } else { "workspace" }.into());
        if to_no_workspace {
            boundary.insert("toPrivateFolder", true.into());
        }
        if let Err(error) = self.deps.record_workspace_attached(chat_id, &Value::Object(boundary)) {
            self.deps.log_error("chats", "Could not record workspace-attached Pi boundary.", &error);
        }
        // Only workspace-scoped caches, grants, and style watches; never `releaseChatContext`
        // (spending, interrupted waits).
        self.deps.revoke_design_grant(chat_id);
        self.deps.clear_design_styles_watch(chat_id);
        self.deps.invalidate_chat_workspace_context(chat_id);
        if let Err(error) = self.deps.reset_chat_workspace_session(chat_id) {
            self.deps.log_error("chats", "Could not reset workspace session after attach.", &error);
        }
        let cleared = if source_is_private {
            self.deps.delete_source_chat_memory(chat_id, Some(DEFAULT_WORKSPACE_ID))
        } else {
            self.deps.delete_source_chat_documents(chat_id)
        };
        if let Err(error) = cleared {
            self.deps.log_error("memory", "Could not clear old workspace memory index after attach.", &error);
        }
        let mut canvas_carried: Option<bool> = None;
        if carries_scratch && let Some(carry) = self.deps.design_canvas_carry() {
            let label = text(&updated, "title").unwrap_or_default();
            match carry.carry(&DesignCanvasCarryInput {
                chat_id,
                label,
                from_workspace_id: &old_workspace_id,
                to_workspace_id: &target_workspace_id,
                copied: &copied,
            }) {
                Ok(DesignCanvasCarryOutcome::Carried | DesignCanvasCarryOutcome::Nothing) => {}
                Ok(DesignCanvasCarryOutcome::TooLarge) => canvas_carried = Some(false),
                Err(error) => {
                    self.deps.log_error("design", "Could not bring this chat's canvas along after attach.", &error);
                    canvas_carried = Some(false);
                }
            }
        } else if let Some(cleanup) = self.deps.design_canvas_cleanup()
            && let Err(error) = cleanup.forget_chat(chat_id, &old_workspace_id, DesignChatCleanupScope::Move)
        {
            self.deps.log_error("design", "Could not take the moved chat off its old canvas.", &error);
        }
        if let Err(error) = self.deps.release_moved_chat_tasks(chat_id) {
            self.deps.log_error("schedule", "Could not unbind scheduled tasks from a moved chat.", &error);
        }
        // Release the admissions before the old hidden workspace, which drains its operations.
        state.release_admissions();
        if source_is_private && let Err(error) = self.deps.after_chat_removed(&old_workspace_id) {
            self.deps.log_error("workspace", "Could not release old No workspace folder after attach.", &error);
        }
        Ok(AttachToWorkspaceResult { chat: self.renderer(&updated), copied_paths, old_workspace_id, canvas_carried })
    }

    /// `workspaceFolderChanged(workspace)`: each chat of a workspace whose missing folder was
    /// replaced drops folder-bound state and records where its files are now. Best effort.
    pub fn workspace_folder_changed(&self, workspace: &Object) -> AppResult<()> {
        let Some(folder) = text(workspace, "folderPath") else { return Ok(()) };
        let workspace_id = text(workspace, "id").unwrap_or_default();
        for meta in self.store().list(Some(workspace_id))? {
            let chat_id = text(&meta, "id").unwrap_or_default();
            self.deps.revoke_design_grant(chat_id);
            self.deps.clear_design_styles_watch(chat_id);
            self.deps.invalidate_chat_workspace_context(chat_id);
            if let Err(error) = self.deps.reset_chat_workspace_session(chat_id) {
                self.deps.log_error("chats", "Could not reset a chat's session after its folder changed.", &error);
            }
            let mut boundary = Object::new();
            boundary.insert("targetWorkspaceId", workspace_id.into());
            boundary.insert("targetWorkspaceName", text(workspace, "name").unwrap_or_default().into());
            boundary.insert("targetFolderPath", folder.into());
            boundary.insert("from", "folder-changed".into());
            if let Err(error) = self.deps.record_workspace_attached(chat_id, &Value::Object(boundary)) {
                self.deps.log_error("chats", "Could not record a chat's new workspace folder.", &error);
            }
        }
        Ok(())
    }

    /// `sweepOrphanedEphemeralChats()`: startup removes unpromoted temporary chats left behind.
    pub fn sweep_orphaned_ephemeral_chats(&self) -> AppResult<usize> {
        let mut swept = 0;
        for meta in self.store().list(None)? {
            if chat_surface(&meta) != "ephemeral" {
                continue;
            }
            let chat_id = text(&meta, "id").unwrap_or_default();
            match self.remove(chat_id, &ChatMutationOptions { reject_feature_owned: true, ..Default::default() }) {
                Ok(()) => swept += 1,
                Err(error) => {
                    self.deps.log_error(
                        "chats",
                        &format!("Could not sweep orphaned temporary chat {chat_id}."),
                        &error,
                    );
                }
            }
        }
        Ok(swept)
    }

    /// `remove(chatId, options)`: the cross-store delete. Generation and upload admission close
    /// first; the subagent tombstone is the roll-forward boundary; admission reopens only once
    /// no durable tombstone can remain (completed or rolled back). A deletion that may still roll
    /// forward keeps its fences closed for startup reconciliation.
    pub fn remove(&self, chat_id: &str, options: &ChatMutationOptions<'_>) -> AppResult<()> {
        let _design_op = self.track_design_op();
        if options.reject_feature_owned
            && let Some(target) = self.store().get(chat_id)?
        {
            // Refused before the deletion window opens, so a live run never sees it deleting.
            assert_rename_allowed_from_chat(&target, true)?;
        }
        let finish_deletion = self.deps.generation().begin_chat_deletion(chat_id);
        self.deps.generation().drain_post_turn_settlement(chat_id);
        let mut progress = DeletionProgress::default();
        let result = self.remove_steps(chat_id, options, &mut progress);

        let subagents = self.deps.subagent_runs();
        if !progress.release_admission {
            match subagents.pending_chat_deletions() {
                Ok(pending) => progress.release_admission = !pending.iter().any(|id| id == chat_id),
                Err(error) => {
                    self.deps.log_error("subagents", "Could not inspect pending chat deletion state.", &error)
                }
            }
        }
        let settlement = chat_deletion_settlement(progress.release_admission, progress.chat_removed);
        if settlement == ChatDeletionSettlement::RolledBack {
            if let Some(follow_through) = self.deps.follow_through() {
                follow_through.restore_chat(chat_id);
            }
        } else {
            self.deps.release_chat_context(chat_id);
        }
        if settlement == ChatDeletionSettlement::RollForwardPending {
            // The fences stay closed until startup rolls the deletion forward: never release them.
            std::mem::forget(progress.finish_attachment);
            std::mem::forget(finish_deletion);
        } else {
            if let Some(finish) = progress.finish_attachment {
                finish();
            }
            finish_deletion();
        }
        result
    }

    fn publish_roll_forward(&self, chat_id: &str, options: &ChatMutationOptions<'_>, progress: &mut DeletionProgress) {
        if progress.roll_forward_published {
            return;
        }
        progress.roll_forward_published = true;
        if let Some(attachments) = self.deps.attachments() {
            attachments.revoke_chat(chat_id);
        }
        if let Some(notify) = options.on_deletion_roll_forward {
            notify();
        }
    }

    fn remove_steps(
        &self,
        chat_id: &str,
        options: &ChatMutationOptions<'_>,
        progress: &mut DeletionProgress,
    ) -> AppResult<()> {
        let deps = &self.deps;
        if let Some(attachments) = deps.attachments() {
            progress.finish_attachment = Some(attachments.begin_chat_deletion(chat_id)?);
        }
        let current = self.store().get(chat_id)?.ok_or_else(|| format!("Chat {chat_id} not found"))?;
        assert_rename_allowed_from_chat(&current, options.reject_feature_owned)?;
        if let Some(assert) = options.assert_current {
            assert(&current)?;
        }
        deps.generation().cancel_chat(chat_id)?;
        deps.cancel_visual_snapshots(chat_id);
        if let Some(follow_through) = deps.follow_through()
            && let Err(error) = follow_through.delete_chat(chat_id)
        {
            deps.log_error("follow-through", "Could not stop the chat's background jobs.", &error);
        }
        let subagents = deps.subagent_runs();
        if let Err(error) = subagents.delete_chat(chat_id) {
            // The dispatcher can fail after one durable tombstone commits. An unreadable status
            // conservatively keeps roll-forward: startup may still see that tombstone.
            let pending = match subagents.pending_chat_deletions() {
                Ok(pending) => pending.iter().any(|id| id == chat_id),
                Err(pending_error) => {
                    deps.log_error(
                        "subagents",
                        "Could not inspect a failed chat deletion's durable state.",
                        &pending_error,
                    );
                    true
                }
            };
            if pending {
                self.publish_roll_forward(chat_id, options, progress);
            }
            deps.log_error("subagents", "Could not delete private subagent history.", &error);
            return Err("Aiden could not delete this chat's subagent history.".to_owned());
        }
        self.publish_roll_forward(chat_id, options, progress);
        deps.delete_tool_outputs(chat_id)?;
        let step = |result: AppResult<()>, area: &str, log: &str, message: &str| {
            result.map_err(|error| {
                deps.log_error(area, log, &error);
                message.to_owned()
            })
        };
        step(
            deps.display_image_artifacts().delete_chat(chat_id),
            "pi",
            "Could not delete staged image artifacts.",
            "Aiden could not delete this chat's staged image artifacts.",
        )?;
        step(
            deps.generative_ui_artifacts().delete_chat(chat_id),
            "pi",
            "Could not delete staged HTML artifacts.",
            "Aiden could not delete this chat's staged HTML artifacts.",
        )?;
        step(
            deps.delete_mcp_apps(chat_id),
            "mcp",
            "Could not delete the chat's MCP apps.",
            "Aiden could not delete this chat's MCP apps.",
        )?;
        step(
            deps.delete_pi_runtime_effects(chat_id),
            "pi",
            "Could not delete private Pi effect history.",
            "Aiden could not delete this chat's tool-effect history.",
        )?;
        step(
            deps.delete_pi_compaction_session(chat_id),
            "pi",
            "Could not delete the private compaction journal.",
            "Aiden could not delete this chat's compaction history.",
        )?;
        step(
            deps.delete_source_chat_memory(chat_id, None),
            "memory",
            "Could not delete facts sourced from this chat.",
            "Aiden could not delete this chat's sourced memory.",
        )?;
        step(
            deps.delete_chat_pull_requests(chat_id),
            "git",
            "Could not delete the chat's pull request links.",
            "Aiden could not delete this chat's pull request links.",
        )?;
        deps.revoke_design_grant(chat_id);
        deps.clear_design_styles_watch(chat_id);
        let workspace_id = persisted_chat_workspace_id(&current);
        if let Some(cleanup) = deps.design_canvas_cleanup() {
            step(
                cleanup.forget_chat(chat_id, &workspace_id, DesignChatCleanupScope::Comments),
                "design",
                "Could not remove the chat's comments from its design canvas.",
                "Aiden could not remove this chat's comments from its design canvas.",
            )?;
        }
        self.store().remove(chat_id, &|chat| {
            let chat = chat.ok_or_else(|| format!("Chat {chat_id} not found"))?;
            assert_rename_allowed_from_chat(chat, options.reject_feature_owned)?;
            options.assert_current.map_or(Ok(()), |assert| assert(chat))
        })?;
        progress.chat_removed = true;
        // Gone whichever surface deleted it, so its idle cache warmer stops now.
        deps.release_chat_cache_warmer(chat_id);
        // A canvas save or grant that passed its chat check before the remove committed may have
        // landed since the first cleanup; repeat it.
        deps.revoke_design_grant(chat_id);
        deps.clear_design_styles_watch(chat_id);
        // Its claim and artifact frames go only now, so a delete that failed keeps them.
        if let Some(cleanup) = deps.design_canvas_cleanup()
            && let Err(error) = cleanup.forget_chat(chat_id, &workspace_id, DesignChatCleanupScope::All)
        {
            deps.log_error(
                "design",
                "Could not remove the deleted chat's comments, page claim and artifacts from its design canvas.",
                &error,
            );
        }
        forget_chat_inbox_state(deps.inbox_state(), chat_id, &|area, message, error| {
            deps.log_error(area, message, error);
        });
        if let Err(error) = deps.release_origin_chat_tasks(chat_id) {
            deps.log_error("schedule", "Could not move the deleted chat's scheduled tasks to their own chats.", &error);
        }
        subagents.complete_chat_deletion(chat_id)?;
        progress.release_admission = true;
        if let Err(error) = deps.forget_deleted_chat(chat_id) {
            deps.log_error("chats", "Could not remove the deleted chat's agent scratch folder.", &error);
        }
        if let Err(error) = deps.after_chat_removed(&workspace_id) {
            deps.log_error("workspace", "Could not release the deleted chat's folder.", &error);
        }
        Ok(())
    }
}

#[derive(Default)]
struct AttachState {
    finish_follow_through: Option<Release>,
    mutations: Vec<Box<dyn WorkspaceMutationAdmission>>,
    operations: Vec<OwnedWorkspaceOperation>,
    admissions_released: bool,
    rollback: Option<ScratchCopyTransaction>,
    created_no_workspace: Option<(String, Release)>,
    committed: bool,
}

impl AttachState {
    fn release_admissions(&mut self) {
        if self.admissions_released {
            return;
        }
        self.admissions_released = true;
        for operation in self.operations.iter().rev() {
            operation.release();
        }
        for mutation in self.mutations.iter().rev() {
            mutation.release();
        }
    }
}
