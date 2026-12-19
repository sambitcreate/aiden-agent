//! `createChatApplicationService(deps)` over the desktop's real stores: the one service the window
//! deletes, renames, toggles design mode, and promotes chats through
//! (`main/services/chat-application-service-main.ts`).
//!
//! Design mode, canvas cleanup, carry, refused workspaces, grants, style watches, and entry page
//! placement delegate to [`crate::design::DesktopDesignRuntime`]. The generation side is the
//! desktop's [`ChatDeletionGate`] (TS `llmClient.beginChatDeletion`) and the process-wide turn
//! admission for the append fence.

use std::path::Path;
use std::sync::Arc;

use aiden_chat_orchestration::ChatTurnAdmission;
use aiden_chats::application::design::{
    DesignCanvasCarry, DesignChatCleanup, DesignPagesOnEntry, DesignRefusedWorkspacesPort,
};
use aiden_chats::application::{
    AppResult, ChatApplicationDeps, ChatApplicationStore, ChatDeletionJournal, ChatFollowThrough,
    ChatGenerationControl, ChatInboxStateStores, NoWorkspaceReservation, Release, StagedArtifactStore,
    WorkspaceMutationAdmission, WorkspaceMutationAdmit, WorkspaceOperationRegistry,
};
use aiden_chats::{ChatReadMarkerStore, ChatStore, ChatTriageStore};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};

use crate::app::InterruptedWaits;

/// `llmClient`: the desktop's live generation service and the deletion gate it admits through.
pub struct DesktopGenerationControl {
    /// The live generation service (`None` before the background half starts).
    pub service: Option<aiden_chat_orchestration::GenerationService>,
    /// The process-wide turn admission (the append-reconciliation fence).
    pub admission: ChatTurnAdmission,
    /// `chatDeletionGate`.
    pub deleting: Arc<aiden_chats::deletion::ChatDeletionGate>,
}

impl DesktopGenerationControl {
    fn busy(&self, chat_id: &str) -> bool {
        self.deleting.is_deleting(chat_id) || self.service.as_ref().is_some_and(|service| service.is_busy(chat_id))
    }
}

impl ChatGenerationControl for DesktopGenerationControl {
    fn is_chat_owned_by_inactive_renderer(&self, _chat_id: &str) -> bool {
        false
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.busy(chat_id)
    }

    fn wait_for_chat_idle(&self, chat_id: &str) -> bool {
        !self.busy(chat_id)
    }

    fn requires_append_reconciliation(&self, document_id: &str) -> bool {
        self.admission.requires_append_reconciliation(document_id)
    }

    fn mark_append_reconciliation_required(&self, document_id: &str) {
        self.admission.mark_append_reconciliation_required(document_id);
    }

    fn clear_append_reconciliation_required(&self, document_id: &str) {
        self.admission.clear_append_reconciliation_required(document_id);
    }

    fn begin_chat_workspace_change(&self, chat_id: &str) -> Option<Release> {
        // A chat whose workspace may change is idle; a live one keeps this refused, as TS does.
        (!self.busy(chat_id)).then(|| Box::new(|| {}) as Release)
    }

    fn begin_chat_deletion(&self, chat_id: &str) -> Release {
        let release = self.deleting.begin_owned(chat_id).ok();
        Box::new(move || {
            if let Some(release) = release {
                release.release();
            }
        })
    }

    fn cancel_chat(&self, chat_id: &str) -> AppResult<()> {
        // The window refuses deleting a chat whose run is live before it reaches the service, and
        // a paired phone's run is the phone's stop (the same rule the fork path keeps).
        let _ = chat_id;
        Ok(())
    }
}

/// A staged artifact store the desktop does not run (generative UI is v0.3+): it is always
/// inspectable and holds nothing.
pub struct EmptyStagedArtifacts;

impl StagedArtifactStore for EmptyStagedArtifacts {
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

/// Private subagent history is v0.4: the delete's roll-forward boundary has no entries yet.
pub struct NoSubagentRuns;

impl ChatDeletionJournal for NoSubagentRuns {
    fn complete_chat_deletion(&self, _chat_id: &str) -> AppResult<()> {
        Ok(())
    }

    fn pending_chat_deletions(&self) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }
}

/// The workspace mutation gate: workspace-mutating chat operations (Attach) are not offered from
/// this service here; the desktop's own workspace flow owns them.
pub struct DesktopWorkspaceMutationGate;

impl WorkspaceMutationAdmit for DesktopWorkspaceMutationGate {
    fn admit(&self, _workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        Err("Workspace changes are not available from this view.".to_owned())
    }
}

/// What [`crate::app::App`] hands the chat application service: the real stores and the gate.
pub struct DesktopChatApplicationDeps {
    /// `chatStore`.
    pub store: Arc<ChatStore>,
    /// `configStore` (the workspace records Attach reads).
    pub stores: Arc<PortableConfigStores>,
    /// The generation side (`llmClient`).
    pub generation: DesktopGenerationControl,
    /// `displayImageArtifactStore`.
    pub display_images: Arc<aiden_chats::display_image_store::DisplayImageArtifactStore>,
    /// `piRuntimeEffectStore`.
    pub effects: Arc<aiden_agent_runtime::effects::EffectStore>,
    /// `piCompactionSessionStore`.
    pub sessions: Arc<crate::turns::generation::Sessions>,
    /// `memoryStore`.
    pub memory: Arc<aiden_memory::MemoryStore>,
    /// `toolOutputStore`.
    pub tool_outputs: Arc<aiden_tools::tool_output_store::ToolOutputStore>,
    /// `interruptedWaits`: a deleted chat's saved cards go with it.
    pub interrupted_waits: Arc<InterruptedWaits>,
    /// `chatReadMarkers`.
    pub read_markers: Arc<ChatReadMarkerStore>,
    /// `chatTriage`.
    pub triage: Arc<ChatTriageStore>,
    /// `workspaceOperationRegistry`.
    pub workspace_operations: Arc<WorkspaceOperationRegistry>,
    /// The staged generative-UI store (v0.3+): inspectable and empty.
    pub empty_artifacts: EmptyStagedArtifacts,
    /// Private subagent history (v0.4): durable chat-deletion roll-forward journal.
    pub subagent_runs: crate::subagents_core::DesktopSubagentDeletionJournal,
    /// `workspaceMutationGate` (Attach is the desktop's own workspace flow).
    pub workspace_gate: DesktopWorkspaceMutationGate,
    /// Live Design Mode & Studio runtime (cleanup, carry, refused workspaces, grants, entry).
    pub design: Arc<crate::design::DesktopDesignRuntime>,
}

impl DesktopChatApplicationDeps {
    /// The service over these stores.
    pub fn service(self: &Arc<Self>) -> aiden_chats::application::ChatApplicationService<Self> {
        aiden_chats::application::ChatApplicationService::new(Arc::clone(self))
    }
}

impl ChatApplicationDeps for DesktopChatApplicationDeps {
    fn chat_store(&self) -> &dyn ChatApplicationStore {
        self.store.as_ref()
    }

    fn get_workspace(&self, id: &str) -> AppResult<Option<Object>> {
        let document = self.stores.local.load().map_err(|error| error.to_string())?;
        Ok(document.get("workspaces").and_then(Value::as_array).and_then(|workspaces| {
            workspaces
                .iter()
                .find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id))
                .and_then(Value::as_object)
                .cloned()
        }))
    }

    fn generation(&self) -> &dyn ChatGenerationControl {
        &self.generation
    }

    fn display_image_artifacts(&self) -> &dyn StagedArtifactStore {
        self.display_images.as_ref()
    }

    fn generative_ui_artifacts(&self) -> &dyn StagedArtifactStore {
        &self.empty_artifacts
    }

    fn workspace_mutation_gate(&self) -> &dyn WorkspaceMutationAdmit {
        &self.workspace_gate
    }

    fn workspace_operations(&self) -> &Arc<WorkspaceOperationRegistry> {
        &self.workspace_operations
    }

    fn subagent_runs(&self) -> &dyn ChatDeletionJournal {
        &self.subagent_runs
    }

    fn delete_pi_runtime_effects(&self, chat_id: &str) -> AppResult<()> {
        self.effects.delete_chat(chat_id).map_err(|error| error.to_string())
    }

    fn delete_pi_compaction_session(&self, chat_id: &str) -> AppResult<()> {
        self.sessions.delete_chat(chat_id)
    }

    fn log_error(&self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message} ({error})");
    }

    fn is_protected_scratch_destination(&self, relative_posix: &str, _full: &Path) -> bool {
        // `.git` internals and the agent config never leave a No workspace folder (`assertAgentMayWriteConfigPath`).
        relative_posix == ".git" || relative_posix.starts_with(".git/") || relative_posix == ".aiden"
    }

    fn workspace_folder_missing(&self, workspace: &Object) -> AppResult<Option<String>> {
        let folder = workspace.get("folderPath").and_then(Value::as_str).filter(|folder| !folder.is_empty());
        Ok(folder
            .filter(|folder| !Path::new(folder).exists())
            .map(|_| "This workspace's folder is missing.".to_owned()))
    }

    fn assert_managed_worktree_admission(&self, workspace: &Object) -> AppResult<()> {
        crate::worktree_send::assert_workspace_admission(workspace)
    }

    fn delete_tool_outputs(&self, chat_id: &str) -> AppResult<()> {
        self.tool_outputs.delete_by_chat(chat_id).map_err(|error| error.to_string())
    }

    fn delete_source_chat_memory(&self, chat_id: &str, scope_workspace_id: Option<&str>) -> AppResult<()> {
        let scope = scope_workspace_id.map(aiden_memory::MemoryScope::workspace);
        self.memory.delete_source_chat(chat_id, scope.as_ref()).map(|_| ()).map_err(|error| error.to_string())
    }

    fn delete_source_chat_documents(&self, chat_id: &str) -> AppResult<()> {
        self.memory.delete_source_chat_documents(chat_id).map_err(|error| error.to_string())
    }

    fn follow_through(&self) -> Option<&dyn ChatFollowThrough> {
        None
    }

    fn release_chat_context(&self, chat_id: &str) {
        self.interrupted_waits.forget_chat(chat_id);
    }

    fn inbox_state(&self) -> ChatInboxStateStores<'_> {
        ChatInboxStateStores { read_markers: Some(self.read_markers.as_ref()), triage: Some(self.triage.as_ref()) }
    }

    fn can_reserve_no_workspace(&self) -> bool {
        false
    }

    fn reserve_no_workspace(&self) -> Option<AppResult<NoWorkspaceReservation>> {
        None
    }

    fn design_canvas_cleanup(&self) -> Option<&dyn DesignChatCleanup> {
        Some(self.design.chat_cleanup.as_ref())
    }

    fn design_canvas_carry(&self) -> Option<&dyn DesignCanvasCarry> {
        Some(self.design.carry.as_ref())
    }

    fn revoke_design_grant(&self, chat_id: &str) {
        self.design.revoke_design_grant(chat_id);
    }

    fn clear_design_styles_watch(&self, chat_id: &str) {
        self.design.clear_design_styles_watch(chat_id);
    }

    fn forget_design_mode_decline(&self, chat_id: &str) {
        self.design.forget_design_mode_decline(chat_id);
    }

    fn design_refused_workspaces(&self) -> Option<&dyn DesignRefusedWorkspacesPort> {
        Some(&self.design.refused_workspaces)
    }

    fn design_pages_on_entry(&self) -> Option<&dyn DesignPagesOnEntry> {
        Some(self.design.entry.as_ref())
    }
}
