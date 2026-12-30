//! `createChatApplicationService(deps)` over the desktop's real stores: the one service the window
//! deletes, renames, toggles design mode, and promotes chats through
//! (`main/services/chat-application-service-main.ts`).
//!
//! Design mode, canvas cleanup, carry, refused workspaces, grants, style watches, and entry page
//! placement delegate to [`crate::design::DesktopDesignRuntime`]. The generation side is the
//! desktop's [`ChatDeletionGate`] (TS `llmClient.beginChatDeletion`) and the process-wide turn
//! admission for the append fence.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::ChatTurnAdmission;
use aiden_chats::application::design::{
    DesignCanvasCarry, DesignChatCleanup, DesignPagesOnEntry, DesignRefusedWorkspacesPort,
};
use aiden_chats::application::{
    AppResult, ChatApplicationDeps, ChatApplicationStore, ChatDeletionJournal, ChatFollowThrough,
    ChatGenerationControl, ChatInboxStateStores, ChatMutationOptions, NoWorkspaceReservation, Release,
    StagedArtifactStore, WorkspaceMutationAdmission, WorkspaceMutationAdmit, WorkspaceOperationRegistry,
};
use aiden_chats::{ChatReadMarkerStore, ChatStore, ChatTriageStore};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};
use aiden_protocol::GenerationCancellationOrigin;

use crate::app::InterruptedWaits;
use crate::turns::post_turn::HeldChatDeletion;

/// `CHAT_CANCEL_SETTLEMENT_GRACE_MS`: how long a deleted chat's replies may take to stop.
const REPLY_GRACE: Duration = Duration::from_secs(5);
/// How often a chat's replies are looked at while they stop.
const REPLY_POLL: Duration = Duration::from_millis(25);

impl crate::app::App {
    /// The chat application service over this window's stores (`createChatApplicationService`).
    pub fn chat_application(&self) -> aiden_chats::application::ChatApplicationService<DesktopChatApplicationDeps> {
        let deps = Arc::new(DesktopChatApplicationDeps {
            store: Arc::clone(&self.services.chats),
            home: self.paths.home.clone(),
            stores: Arc::clone(&self.services.stores),
            generation: DesktopGenerationControl {
                service: self.services.background.as_ref().map(|background| background.service.clone()),
                admission: self.services.admission.clone(),
                deleting: Arc::clone(&self.services.deleting_chats),
                held_deletions: Mutex::default(),
                moves: self.workspace_changes.chat_moves.clone(),
                post_turn_settlement: Arc::clone(&self.services.post_turn_settlement),
                helpers: Arc::clone(&self.services.subagents),
                subagents_core: Arc::clone(&self.services.subagents_core),
            },
            display_images: Arc::clone(&self.services.display_image_artifacts),
            effects: Arc::clone(&self.services.effects),
            sessions: Arc::clone(&self.services.sessions),
            memory: Arc::clone(&self.services.memory),
            tool_outputs: Arc::clone(&self.services.tool_outputs),
            interrupted_waits: Arc::clone(&self.services.interrupted_waits),
            read_markers: Arc::clone(&self.read_marks.store),
            triage: Arc::clone(&self.inbox.triage_store),
            workspace_operations: Arc::clone(&self.workspace_changes.operations),
            workspaces: Arc::clone(&self.workspace_changes.service),
            generative_ui: Arc::clone(self.services.extensions.generative_ui_artifacts()),
            subagent_runs: crate::subagents_core::DesktopSubagentDeletionJournal::new(Arc::clone(
                &self.services.subagents_core,
            )),
            workspace_gate: DesktopWorkspaceMutationGate(Arc::clone(&self.workspace_changes.mutations)),
            hooks: self.hooks.clone(),
            git: Arc::clone(&self.services.git),
            mcp_apps: self.services.extensions.mcp_apps(),
            acp_scratch: Arc::clone(&self.services.provider_services.acp_scratch),
            hook_runtime: self.services.background.as_ref().map(|background| background.runtime.handle().clone()),
            ambient_profiles: Arc::clone(&self.ambient_profiles),
            design: Arc::clone(&self.services.design),
        });
        deps.service()
    }
}

/// `llmClient`: the desktop's live generation service and the deletion gate it admits through.
pub struct DesktopGenerationControl {
    /// The live generation service (`None` before the background half starts).
    pub service: Option<aiden_chat_orchestration::GenerationService>,
    /// The process-wide turn admission (the append-reconciliation fence).
    pub admission: ChatTurnAdmission,
    /// `chatDeletionGate`.
    pub deleting: Arc<aiden_chats::deletion::ChatDeletionGate>,
    /// The chats this service is about to delete, already closed by the caller.
    held_deletions: Mutex<HashMap<String, HeldChatDeletion>>,
    /// `chatWorkspaceMutationGate`: a chat changing workspaces starts no reply.
    pub moves: aiden_chats::application::chat_workspace_gate::ChatWorkspaceMutationGate,
    /// `postTurnSettlementQueue`: drained before chat moves, attaches, and deletes (`#1165`).
    pub post_turn_settlement: Arc<aiden_chat_orchestration::PostTurnSettlementQueue>,
    /// `subagentRuntimeRegistry` and `backgroundSubagentMain`: a deleted chat's helpers stop first.
    pub helpers: Arc<crate::subagents_ui::DesktopSubagentRuntime>,
    pub subagents_core: Arc<crate::subagents_core::DesktopSubagentCore>,
}

impl DesktopGenerationControl {
    fn busy(&self, chat_id: &str) -> bool {
        self.deleting.is_deleting(chat_id) || self.service.as_ref().is_some_and(|service| service.is_busy(chat_id))
    }

    fn held_deletions(&self) -> MutexGuard<'_, HashMap<String, HeldChatDeletion>> {
        self.held_deletions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the chat's live replies (`cancelChatGenerations`), if any, and says whether they ended.
    /// Only a paired phone's delete gets here with one: the window refuses such a chat, so it never
    /// waits for this.
    async fn stop_replies(&self, chat_id: &str) -> Option<bool> {
        let service = self.service.as_ref()?;
        service.stream_id_for_chat(chat_id)?;
        for (stream_id, _) in service.live_turns().iter().filter(|(_, live_chat)| live_chat == chat_id) {
            service.cancel_as_host(stream_id, GenerationCancellationOrigin::ChatDeletion);
        }
        let ended = async {
            while service.stream_id_for_chat(chat_id).is_some() {
                tokio::time::sleep(REPLY_POLL).await;
            }
        };
        Some(tokio::time::timeout(REPLY_GRACE, ended).await.is_ok())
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
        let moving = self.moves.try_begin(chat_id, self.busy(chat_id))?;
        Some(Box::new(move || drop(moving)))
    }

    fn begin_chat_deletion(&self, chat_id: &str) -> Release {
        let held = self.held_deletions().remove(chat_id);
        let release = match held {
            Some(held) => held.into_release(),
            None => self.deleting.begin_owned(chat_id).ok(),
        };
        Box::new(move || {
            if let Some(release) = release {
                release.release();
            }
        })
    }

    fn cancel_chat(&self, chat_id: &str) -> AppResult<()> {
        // Helpers in the background may still work or wait for an answer.
        let (replies, helpers) = self.subagents_core.block_on(async {
            let replies = self.stop_replies(chat_id).await;
            (replies, self.helpers.stop_chat_helpers(chat_id).await)
        })?;
        if replies == Some(false) || !helpers {
            return Err("Aiden could not stop this chat before deletion.".to_owned());
        }
        if replies.is_some() {
            // What the stopped reply left to do still finds its chat.
            self.drain_post_turn_settlement(chat_id);
        }
        Ok(())
    }

    fn drain_post_turn_settlement(&self, chat_id: &str) {
        crate::turns::post_turn::drain_blocking(&self.post_turn_settlement, chat_id);
    }
}

/// `workspaceMutationGate`: a chat attaches to a workspace only while that workspace isn't changing.
pub struct DesktopWorkspaceMutationGate(pub Arc<aiden_skills::workspace_gate::WorkspaceMutationGate>);

struct HeldAdmission(aiden_skills::workspace_gate::WorkspaceAdmission);

impl WorkspaceMutationAdmission for HeldAdmission {
    fn aborted(&self) -> bool {
        self.0.aborted()
    }
    fn release(&self) {
        self.0.release();
    }
}

impl WorkspaceMutationAdmit for DesktopWorkspaceMutationGate {
    fn admit(&self, workspace_id: &str) -> AppResult<Box<dyn WorkspaceMutationAdmission>> {
        match self.0.admit(workspace_id) {
            Ok(admission) => Ok(Box::new(HeldAdmission(admission))),
            Err(refusal) => Err(refusal.to_string()),
        }
    }
}

/// `ambientProfiles`: each recent chat's cached ambient options.
pub type AmbientProfiles =
    Arc<std::sync::Mutex<aiden_chats::recent_cache::RecentChatCache<crate::hosts::transcript::AmbientContextProfile>>>;

/// What [`crate::app::App`] hands the chat application service: the real stores and the gate.
pub struct DesktopChatApplicationDeps {
    /// `chatStore`.
    pub store: Arc<ChatStore>,
    /// The home folder, shown as `~` in what a person reads.
    pub home: std::path::PathBuf,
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
    /// `workspaceApplicationService`: hidden folders for chats moving to No workspace.
    pub workspaces: Arc<aiden_remote_host::workspace_service::WorkspaceService>,
    /// `generativeUiArtifactStore`.
    pub generative_ui: Arc<aiden_chats::generative_ui_store::GenerativeUiArtifactStore>,
    /// Private subagent history (v0.4): durable chat-deletion roll-forward journal.
    pub subagent_runs: crate::subagents_core::DesktopSubagentDeletionJournal,
    /// `workspaceMutationGate` (Attach is the desktop's own workspace flow).
    pub workspace_gate: DesktopWorkspaceMutationGate,
    /// The hook service and the runtime its SessionEnd runs on, once the app started.
    pub hooks: aiden_hooks::HookService,
    /// The app's one Git service.
    pub git: Arc<aiden_git::GitService>,
    /// The connector apps chats show.
    pub mcp_apps: Option<Arc<crate::mcp_apps::ConnectorApps>>,
    /// See `hooks`.
    pub hook_runtime: Option<tokio::runtime::Handle>,
    /// `acpScratch`: the folders agents got for a chat without one.
    pub acp_scratch: Arc<aiden_acp::scratch_directory::AcpScratchDirectories>,
    /// `contextPressure`'s cached ambient profiles.
    pub ambient_profiles: AmbientProfiles,
    /// Live Design Mode & Studio runtime (cleanup, carry, refused workspaces, grants, entry).
    pub design: Arc<crate::design::DesktopDesignRuntime>,
}

impl DesktopChatApplicationDeps {
    /// `scheduledTasks`: the profile's scheduler lets go of a chat that was deleted or moved.
    fn release_chat_tasks(&self, chat_id: &str, moved: bool) -> AppResult<()> {
        let Some(scheduler) = crate::schedule_runtime::scheduler_for(&self.stores) else { return Ok(()) };
        crate::schedule_runtime::block_on(&scheduler.handle, async {
            let store = &scheduler.store;
            let released =
                if moved { store.release_moved_chat(chat_id).await } else { store.release_origin_chat(chat_id).await }?;
            if !released.is_empty() {
                scheduler.ui.send(crate::app::UiEvent::App(crate::app::AppEvent::Scheduled(
                    crate::schedule_runtime::ScheduleUiEvent::Changed,
                )));
            }
            Ok(())
        })
    }

    /// Deletes a chat; `held` is the caller's own closing of it to new turns.
    pub(crate) fn remove_chat(
        self: &Arc<Self>,
        chat_id: &str,
        held: Option<HeldChatDeletion>,
        options: &ChatMutationOptions<'_>,
    ) -> AppResult<()> {
        if let Some(held) = held {
            self.generation.held_deletions().insert(chat_id.to_owned(), held);
        }
        let removed = self.service().remove(chat_id, options);
        // Refused before the deletion began: the chat opens again.
        let unused = self.generation.held_deletions().remove(chat_id);
        drop(unused);
        removed
    }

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
        self.generative_ui.as_ref()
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

    fn record_workspace_attached(&self, chat_id: &str, boundary: &Value) -> AppResult<()> {
        self.sessions.record_workspace_attached(chat_id, boundary).map(drop)
    }

    fn invalidate_chat_workspace_context(&self, chat_id: &str) {
        aiden_chat_orchestration::turn_prompt_cache::forget_chat_prompt_cache(chat_id);
        self.ambient_profiles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).delete(chat_id);
        self.design.recent_written.forget(chat_id);
    }

    fn reset_chat_workspace_session(&self, chat_id: &str) -> AppResult<()> {
        // `endChatWorkspaceSession(chatId, "reattached chat")`.
        if let Some(runtime) = &self.hook_runtime {
            crate::chat_hooks::end_workspace_session(&self.hooks, &self.home, runtime, chat_id, "reattached chat");
        }
        self.acp_scratch.forget(chat_id);
        Ok(())
    }

    fn delete_chat_turn_checkpoints(&self, chat_id: &str, workspace_id: &str) {
        // Without a runtime no turn ever ran.
        let Some(runtime) = &self.hook_runtime else { return };
        if let Ok(Some(workspace)) = self.get_workspace(workspace_id) {
            crate::turns::checkpoints::forget_chat(&self.git, runtime, chat_id, &workspace);
        }
    }

    fn forget_deleted_chat(&self, chat_id: &str) -> AppResult<()> {
        self.acp_scratch.forget(chat_id);
        Ok(())
    }

    fn release_origin_chat_tasks(&self, chat_id: &str) -> AppResult<()> {
        self.release_chat_tasks(chat_id, false)
    }

    fn release_moved_chat_tasks(&self, chat_id: &str) -> AppResult<()> {
        self.release_chat_tasks(chat_id, true)
    }

    fn begin_design_operation(&self) -> Option<Release> {
        let operation = self.design.loader.track_blocking();
        Some(Box::new(move || drop(operation)))
    }

    fn log_error(&self, area: &str, message: &str, error: &str) {
        eprintln!("aiden: {area}: {message} ({})", aiden_shared::redaction::redact_diagnostic_text(error));
    }

    fn is_protected_scratch_destination(&self, relative_posix: &str, _full: &Path) -> bool {
        // `.git` internals and agent config never leave a No workspace folder (`assertAgentMayWriteConfigPath`).
        aiden_remote_host::workspace_files::has_workspace_git_segment(relative_posix)
            || relative_posix == ".aiden"
            || aiden_tools::coding::is_protected_agent_config_path(relative_posix)
    }

    fn workspace_folder_missing(&self, workspace: &Object) -> AppResult<Option<String>> {
        let record = Value::Object(workspace.clone());
        Ok(crate::workspace_folder::missing_folder_refusal(&record, &self.home))
    }

    fn assert_managed_worktree_admission(&self, workspace: &Object) -> AppResult<()> {
        crate::worktree_send::assert_workspace_admission(workspace)
    }

    fn delete_tool_outputs(&self, chat_id: &str) -> AppResult<()> {
        self.tool_outputs.delete_by_chat(chat_id).map_err(|error| error.to_string())
    }

    fn delete_mcp_apps(&self, chat_id: &str) -> AppResult<()> {
        self.mcp_apps.as_ref().map_or(Ok(()), |apps| apps.delete_chat(chat_id))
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
        aiden_chat_orchestration::turn_prompt_cache::forget_chat_prompt_cache(chat_id);
    }

    fn release_chat_cache_warmer(&self, chat_id: &str) {
        aiden_agent_runtime::cache_warming::release_chat_cache_warmer(chat_id, None);
    }

    fn inbox_state(&self) -> ChatInboxStateStores<'_> {
        ChatInboxStateStores { read_markers: Some(self.read_markers.as_ref()), triage: Some(self.triage.as_ref()) }
    }

    fn can_reserve_no_workspace(&self) -> bool {
        true
    }

    fn reserve_no_workspace(&self) -> Option<AppResult<NoWorkspaceReservation>> {
        Some(
            self.workspaces
                .reserve_new_no_workspace()
                .map(|(workspace, held)| NoWorkspaceReservation { workspace, release: Box::new(move || drop(held)) }),
        )
    }

    fn after_chat_removed(&self, workspace_id: &str) -> AppResult<()> {
        self.workspaces.release_no_workspace_after_chat(workspace_id)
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
