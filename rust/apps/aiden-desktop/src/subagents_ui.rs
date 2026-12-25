//! Desktop Subagents UI, Environment Subagents Panel, Helper Chat (inline & expanded),
//! Floating Composer Pill host, and live `subagent` tool execution runtime
//! (`foreground`, `background`, `previousRunId`, and declarative `run_pipeline` lanes).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_chats::ChatStore;
use aiden_core::IdSource;
use aiden_feature_composer::{SubagentComposerPillHost, SubagentPillUiState, subagent_composer_pill};
use aiden_json::{Object, Value};
use aiden_mcp::assistant::McpWorkspace;
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, Content, Message, MessageContent, Tool, ToolResultMessage, UserMessage,
};
use aiden_subagent_tools::file_mutation::workspace_write::{
    SUBAGENT_EDIT_FILE_TOOL_NAME, SUBAGENT_WRITE_FILE_TOOL_NAME, SubagentWorkspaceWriteApprovalBrokerV2,
    WorkspacePermission, WorkspaceWriteBeforeToolCallContext, WorkspaceWriteExecuteInput,
};
use aiden_subagent_tools::mcp::mutation::{
    McpMutationBeforeToolCallContext, McpMutationExecuteInput, SubagentMcpMutationBrokerV2,
};
use aiden_subagent_tools::shell::broker::{
    SUBAGENT_RUN_COMMAND_TOOL_NAME, ShellBeforeToolCallContext, ShellExecuteInput, SubagentShellBrokerV2,
};
use aiden_subagent_tools::watchdog::core::SubagentWatchdogStatus as ToolWatchdogStatus;
use aiden_subagent_tools::watchdog::runner::SubagentWatchdogCallOutcome;
use aiden_subagent_tools::workflow::script_orchestrator::ParseWorkflowScriptRequestOptions;
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
use aiden_subagents::event_projector::LiveSubagentContextUsage;
use aiden_subagents::feature_flag::SUBAGENTS_FEATURE_FLAG;
use aiden_subagents::role_catalog::{SubagentRolePromptAuthority, subagent_role_system_prompt, subagent_task_prompt};
use aiden_subagents::run_store_v2::SubagentPrivateRunManifestV2;
use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentMessageReferenceItemV1, SubagentMessageReferenceV1,
    SubagentMilestoneKind, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV2, SubagentRunState,
    SubagentRunStateV2, SubagentWorkflowLaneStatus, SubagentWorkflowMetaV1,
};
use aiden_tools::seam::{ToolCall, ToolContent, ToolSpec};
use aiden_tools::subagent_coding::{SubagentCodingObserver, SubagentToolName, build_subagent_coding_tools};
use aiden_transcript_core::subagent_context_usage::{SubagentContextUsageStore, active_subagent_context_usage};
use aiden_transcript_core::subagent_helper_chat::{
    HelperApprovalDetails, HelperChatApproval, HelperChatEffect, HelperChatOpener, MainChatWaitingKind,
    SubagentHelperChatStore, resolve_collapse_focus,
};
use aiden_transcript_core::subagent_transcript::{
    SubagentTranscriptChange, SubagentTranscriptEntry, SubagentTranscriptUpdateV1, SubagentTranscriptV1,
};
use aiden_transcript_core::subagent_view::{
    SubagentPillController, SubagentPillModel, SubagentRunView, SubagentViewState, snapshot_fields,
};
use aiden_transcript_core::subagent_view_state::{
    SubagentReferenceMessage, SubagentSnapshotArg, SubagentSnapshotOwner, ValidatedSubagentSnapshot,
    build_subagent_run_views_from_references, merge_subagent_snapshot,
};
use async_trait::async_trait;
use rune::{El, TextEdit, Tx, col};

use aiden_feature_subagents::helper_chat::{
    self, HelperChatApprovalProps, HelperChatHandlers, HelperChatUi, HelperSurface, HelperWorktreeDiff,
    SubagentHelperChatHost, SubagentHelperChatProps,
};

use crate::app::{App, AppEvent, UiEvent, UiSender};
use crate::environment_ui::EnvironmentTab;
use crate::hosts::kit;
use crate::quit::LateSlot;
use crate::subagent_tools::DesktopSubagentTools;
use crate::turns::generation::PiRuntime;

// NOTE O-subcore3: the `subagent` task path is routed through SubagentSupervisor here.
#[path = "subagent_supervisor_bridge.rs"]
mod supervisor_bridge;
// NOTE O-subcore5: run_pipeline / run_workflow / resume_workflow run through WorkflowSupervisor.
#[path = "subagent_workflow_bridge.rs"]
mod workflow_bridge;
// NOTE Gate-sub-d: `subagents:manage` and foreground control bindings (SubagentControlMainV2).
#[path = "subagent_control_plane.rs"]
pub(crate) mod control_plane;

pub const ENVIRONMENT_SUBAGENTS_PANEL_KEY: &str = "environment-subagents-panel";
/// `aiden_feature_subagents::helper_chat::keys::article(HelperSurface::Expanded)`.
pub const EXPANDED_HELPER_CHAT_KEY: &str = "subagent-helper-chat-expanded";
/// `keys::heading(HelperSurface::Expanded)`.
pub const EXPANDED_HELPER_HEADING_KEY: &str = "subagent-helper-heading-expanded";
/// `keys::expand(HelperSurface::Panel)`: the side panel's Expand.
pub const HELPER_EXPAND_BTN_KEY: &str = "subagent-helper-expand-panel";

/// The side panel's Expand button as the opener that gets focus back on collapse. The button is
/// replaced by the "open in the main pane" placeholder while expanded, so it is not connected.
fn helper_expand_opener(run_id: &str) -> HelperChatOpener {
    HelperChatOpener { key: HELPER_EXPAND_BTN_KEY.to_owned(), expand_run_id: Some(run_id.to_owned()), connected: false }
}

/// Events sent from background subagent tasks onto the desktop UI thread.
#[derive(Debug)]
pub enum SubagentsEvent {
    Snapshot {
        chat_id: String,
        snapshot: SubagentRunSnapshot,
    },
    TranscriptUpdate {
        chat_id: String,
        update: SubagentTranscriptUpdateV1,
    },
    SavedTranscript {
        chat_id: String,
        transcript: SubagentTranscriptV1,
    },
    BackgroundCountChanged {
        chat_id: String,
    },
    /// `chat:subagent-context`: a presentation-only live context reading
    /// (`{ chatId, runId, usage: { tokens, window } }`), never persisted.
    ContextUsage {
        chat_id: String,
        payload: serde_json::Value,
    },
    /// A saved-conversation read the transcript reader asked for came back
    /// (`subagentsApi.get(chatId, runId).transcript`); `Err` when it was rejected.
    TranscriptRead {
        ticket: aiden_transcript_core::subagent_transcript_reader::SubagentTranscriptReadTicket,
        result: Result<Option<SubagentTranscriptV1>, ()>,
    },
    /// The panel Resume's handoff asks the UI thread about the chat's turns.
    PanelResume(crate::subagent_panel_resume::PanelResumeEvent),
    /// A saved-detail read came back (`subagentsApi.get`).
    DetailRead(Box<crate::subagent_detail_reads::SavedDetailAnswer>),
    /// A helper chat action (Steer, Detach, Run again, Discard, View diff) settled.
    HelperSettled(HelperSettled),
    /// The person clicked a background helper's notification.
    OpenRun {
        chat_id: String,
        run_id: String,
    },
}

/// A helper chat's async action came back, for the surface that asked.
#[derive(Debug)]
pub enum HelperSettled {
    /// `subagentsApi.stop(chatId, runId)` settled; a failure ends the owner's stop-pending state.
    Stop {
        owner_key: String,
        run_id: String,
        result: Result<(), String>,
    },
    Steer {
        surface: HelperSurface,
        run_id: String,
        result: Result<(), String>,
    },
    Action {
        surface: HelperSurface,
        run_id: String,
        result: Result<(), String>,
    },
    Diff {
        surface: HelperSurface,
        run_id: String,
        result: Result<HelperWorktreeDiff, String>,
    },
    /// `subagentsApi.answerEscalation(...)` settled: `Ok(false)` when the question was no longer
    /// waiting.
    Escalation {
        surface: HelperSurface,
        escalation_id: String,
        result: Result<bool, String>,
    },
}

/// UI state on [`App`] for the Environment Subagents panel, helper chat, and composer pill.
#[derive(Debug, Default)]
pub struct SubagentsUi {
    /// Active `(chat_id, workspace_id)` owner of the Environment Subagents panel.
    /// Released synchronously on chat transition before paint (`release_subagents`).
    pub owner: Option<(String, String)>,
    /// Live snapshots per chat id (newest revision per `run_id`).
    pub live_runs: BTreeMap<String, Vec<SubagentRunSnapshot>>,
    /// The same runs as validated, shared snapshots (`ensureValidatedSnapshot` once per update),
    /// so the roster, pill and cards build their views without validating again.
    pub validated_runs: BTreeMap<String, Vec<ValidatedSubagentSnapshot>>,
    /// Helper chat saved + live transcripts and expanded state for the active chat.
    pub helper_store: SubagentHelperChatStore,
    /// `SubagentLiveAnnouncer`: the Subagents UI's single polite live region.
    pub announcer: aiden_feature_subagents::announcer::SubagentLiveAnnouncer,
    /// Run ids per chat that streamed in this session (not restored from history).
    pub streamed_runs: BTreeMap<String, BTreeSet<String>>,
    /// Per-chat floating composer pill batch latch.
    pub pill_controller: SubagentPillController,
    /// Floating pill popover tray state.
    pub pill_ui: SubagentPillUiState,
    /// Selected run in `#environment-subagents-panel`.
    pub selected_run_id: Option<String>,
    /// A run to open once its chat is in front (`pendingSubagentDeepLinkRef`): chat and run id.
    pub pending_link: Option<(String, String)>,
    /// In narrow panels, whether the user drilled into a run detail (shows "Back to subagents").
    pub compact_detail: bool,
    /// Runs with a Stop request in flight.
    pub stop_pending: BTreeSet<String>,
    /// Last Stop error per run id.
    pub stop_errors: BTreeMap<String, String>,
    /// `subagentStopPending`: the owner-scoped state `stop_pending` / `stop_errors` mirror.
    pub stop_state: aiden_transcript_core::subagent_stop_pending::SubagentStopPendingState,
    /// Manual lane expand/collapse overrides keyed by `"{workflow_id}:{lane_id}"`.
    pub lane_expansion: BTreeMap<String, bool>,
    /// Roster tree expand/collapse overrides by run id (`SubagentRoster`'s `expansion`); a node
    /// without one is open while its branch is active (`subagentTreeIsExpanded`).
    pub tree_expansion: BTreeMap<String, bool>,
    /// Live child context readings per chat (`subagent-context-usage-store`).
    pub context_usage: SubagentContextUsageStore,
    /// Whether Quick View's Subagents card has its Done group unfolded.
    pub status_groups_completed_open: bool,
    /// The helper chat's local state per surface (`[side panel, expanded]`).
    pub helper_ui: [HelperChatUi; 3],
    /// Runs whose detail is scrolled up from its latest activity (`awayFromLatest`).
    pub detail_scroll: aiden_feature_subagents::detail::SubagentDetailScroll,
    /// The panel surface that last held focus (`focusedSurfaceRef`).
    pub panel_focus_surface: Option<aiden_feature_subagents::panel_state::SubagentPanelFocusSurface>,
    /// The approvals last handed to the helper store (`syncApprovals` sees the same list once).
    pub helper_approvals: Option<(Option<String>, Arc<Vec<HelperChatApproval>>)>,
    /// Whether "Done" group in status groups is expanded.
    pub completed_group_open: bool,
    /// Coalesced re-reads of helpers' saved conversations and their failures.
    pub transcript_reads: crate::subagent_transcript_reads::TranscriptReads,
    /// The detail's `CopyButton` requests (What it was asked, Result).
    pub copy_buttons: aiden_feature_subagents::copy::CopyButtons,
    /// Workflows whose panel Resume is in flight (`resumingWorkflowIds`).
    pub resuming_workflows: BTreeSet<String>,
    /// The selected saved run's detail read (`loadedSnapshots`, effects, loading, error).
    pub detail_reads: crate::subagent_detail_reads::SavedDetailReads,
    /// `subagentEscalationsState`: the panel owner's pending helper questions.
    pub escalations: Vec<aiden_subagents::escalation_v2::SubagentPendingEscalationView>,
}

impl SubagentsUi {
    pub fn new() -> Self {
        Self::default()
    }

    /// `JSON.stringify([chatId, workspaceId])`: the key Stop bookkeeping is scoped to.
    pub fn stop_owner_key(chat_id: &str, workspace_id: &str) -> String {
        serde_json::json!([chat_id, workspace_id]).to_string()
    }

    /// `commitSubagentStopPending`: stores the state and refreshes the per-run mirrors.
    pub fn commit_stop_state(&mut self, next: aiden_transcript_core::subagent_stop_pending::SubagentStopPendingState) {
        self.stop_pending = next.run_ids.iter().cloned().collect();
        self.stop_errors = next.errors.clone();
        self.stop_state = next;
    }

    /// `replaceSubagentStopPendingOwner(state, ownerKey)` on owner change.
    fn replace_stop_owner(&mut self) {
        let key = self.owner.as_ref().map(|(c, w)| Self::stop_owner_key(c, w));
        let next = aiden_transcript_core::subagent_stop_pending::replace_subagent_stop_pending_owner(
            &self.stop_state,
            key.as_deref(),
        );
        if next != self.stop_state {
            self.commit_stop_state(next);
        }
    }

    /// Synchronously releases the Environment subagent owner when leaving a chat (before paint).
    pub fn release_subagents(&mut self, departing_chat_id: &str, departing_workspace_id: &str) {
        if self.owner.as_ref().is_some_and(|(c, w)| c == departing_chat_id && w == departing_workspace_id) {
            self.owner = None;
            self.replace_stop_owner();
        }
        self.helper_store.collapse(false);
        self.pill_ui.open = false;
        self.selected_run_id = None;
        self.compact_detail = false;
    }

    /// Claims ownership for the newly open chat & workspace.
    pub fn claim_owner(&mut self, chat_id: &str, workspace_id: &str) {
        self.owner = Some((chat_id.to_owned(), workspace_id.to_owned()));
        self.replace_stop_owner();
        self.helper_store.reset(Some(chat_id));
    }

    /// Upserts a live snapshot for `chat_id` (`mergeSubagentSnapshot`): only a valid snapshot
    /// owned by this chat, and only a strictly newer revision of the same immutable run identity,
    /// replaces what the chat shows. Returns whether it was accepted.
    pub fn upsert_snapshot(&mut self, chat_id: &str, snap: SubagentRunSnapshot) -> bool {
        let run_id = snapshot_fields(&snap).run_id.to_owned();
        let owner = SubagentSnapshotOwner::new(chat_id, None);
        let validated = self.validated_runs.entry(chat_id.to_owned()).or_default();
        let index = validated.iter().position(|s| snapshot_fields(s).run_id == run_id);
        let current = index.map(|i| validated[i].clone());
        let Some(merged) = merge_subagent_snapshot(
            current.as_ref().map(SubagentSnapshotArg::Validated),
            SubagentSnapshotArg::Unchecked(&snap),
            Some(&owner),
        ) else {
            return false;
        };
        if current.as_ref().is_some_and(|c| c.same(&merged)) {
            return false;
        }
        let terminal = !snapshot_fields(&merged).state.is_active();
        match index {
            Some(i) => validated[i] = merged.clone(),
            None => validated.push(merged.clone()),
        }
        let list = self.live_runs.entry(chat_id.to_owned()).or_default();
        let plain = merged.snapshot().clone();
        match list.iter_mut().find(|s| snapshot_fields(s).run_id == run_id) {
            Some(existing) => *existing = plain,
            None => list.push(plain),
        }
        if terminal && let Some(owner_key) = self.stop_state.owner_key.clone() {
            // `clearSubagentStopPending(state, owner, terminalRunIds)`: authoritative terminal
            // settlement runs before any late Stop rejection, which then becomes a no-op.
            let next = aiden_transcript_core::subagent_stop_pending::clear_subagent_stop_pending(
                &self.stop_state,
                &owner_key,
                &BTreeSet::from([run_id.clone()]),
            );
            self.commit_stop_state(next);
        }
        true
    }

    /// Validated live snapshots for `chat_id`.
    pub fn validated_for_chat(&self, chat_id: &str) -> &[ValidatedSubagentSnapshot] {
        self.validated_runs.get(chat_id).map_or(&[], Vec::as_slice)
    }

    /// Returns whether `chat_id` currently has any active background subagent run.
    pub fn has_active_background_run(&self, chat_id: &str) -> bool {
        self.live_runs.get(chat_id).is_some_and(|runs| {
            runs.iter().any(|snap| {
                matches!(snap, SubagentRunSnapshot::V2(v2) if v2.execution == SubagentExecutionModeV2::Background && snapshot_fields(snap).state.is_active())
            })
        })
    }

    /// `(run id, chat id)` of every background run still working.
    pub fn active_background_runs(&self) -> Vec<(String, String)> {
        self.live_runs
            .iter()
            .flat_map(|(chat_id, runs)| runs.iter().map(move |snap| (chat_id, snap)))
            .filter(|(_, snap)| {
                matches!(snap, SubagentRunSnapshot::V2(v2) if v2.execution == SubagentExecutionModeV2::Background)
            })
            .map(|(chat_id, snap)| (chat_id, snapshot_fields(snap)))
            .filter(|(_, fields)| fields.state.is_active())
            .map(|(chat_id, fields)| (fields.run_id.to_string(), chat_id.clone()))
            .collect()
    }

    /// Returns live snapshots for `chat_id` (empty slice if none).
    pub fn live_for_chat(&self, chat_id: &str) -> &[SubagentRunSnapshot] {
        self.live_runs.get(chat_id).map_or(&[], Vec::as_slice)
    }

    /// Returns background snapshots for `chat_id` (both active and settled, so post-turn cards
    /// update from "Working in the background" to "Ran N scouts." when stopped or completed).
    pub fn background_for_chat(&self, chat_id: &str) -> Vec<SubagentRunSnapshot> {
        self.live_runs
            .get(chat_id)
            .map(|runs| {
                runs.iter()
                    .filter(|s| matches!(s, SubagentRunSnapshot::V2(v2) if v2.execution == SubagentExecutionModeV2::Background))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct DeferredBatchReport {
    tool_call_id: String,
    handle: Option<tokio::task::JoinHandle<String>>,
    result: Option<String>,
    delivered: bool,
}

#[derive(Default)]
struct ChatBatchCoordinator {
    steer_notify: tokio::sync::Notify,
    steer_pending: AtomicBool,
    deferred: tokio::sync::Mutex<Vec<DeferredBatchReport>>,
}

/// `backgroundSubagentMain.shutdown(2_000)` (main/index.ts:897).
const BACKGROUND_RUN_GRACE_MS: u64 = 2_000;
/// `SHUTDOWN_BUDGET_MS.backgroundSubagents`.
pub(crate) const BACKGROUND_RUN_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

/// Shared service owned by `Services` driving live `subagent` tool execution, cancellation,
/// `previousRunId` conversation memory, `SubagentChatBatch` parent-steer handoff, and persisted
/// `extra["subagents"]` references.
pub struct DesktopSubagentRuntime {
    ui: UiSender,
    chats: Arc<ChatStore>,
    ids: Arc<dyn IdSource>,
    subagent_tools: Arc<DesktopSubagentTools>,
    pi_runtime: LateSlot<PiRuntime>,
    turn_contexts: Mutex<HashMap<String, (String, String, String)>>,
    /// Each chat's current turn start options (TS `chatTurnAudience(options)`), recorded by the
    /// tool catalog when the generation starts: the one source of "is this turn unattended".
    turn_audiences: Arc<crate::turn_audience::TurnAudiences>,
    /// TS llm-client `subagentMcpInventory`: the remote MCP scopes the chat's current turn
    /// discovered for helpers; the declaration offers them and launches resolve against them.
    mcp_inventories: Mutex<HashMap<String, Vec<aiden_subagents::authority_v2::SubagentMcpScopeV2>>>,
    cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    histories: Mutex<HashMap<String, Vec<Message>>>,
    snapshots: Mutex<HashMap<String, Vec<SubagentRunSnapshot>>>,
    manifests: Mutex<HashMap<String, SubagentPrivateRunManifestV2>>,
    /// TS foreground persistence `verifyingMilestoneRuns` / `acceptanceStatuses` /
    /// `watchdogStatuses`: the acceptance gate's progress per run.
    acceptance_progress:
        Mutex<HashMap<String, aiden_subagents::foreground_persistence::SubagentAcceptanceProgressUpdate>>,
    transcripts: Mutex<HashMap<String, SubagentTranscriptV1>>,
    batches: Mutex<HashMap<String, Arc<ChatBatchCoordinator>>>,
    /// Workflow stage runs' terminal snapshots, held until the lanes executor settles the stage
    /// (TS `onStageSettled`: `updateWorkflowProgress` lands before `complete`/`finishRun`, so the
    /// one terminal snapshot already carries the stage's settled workflow meta). Run id -> chat.
    settling_stage_terminals: Mutex<HashMap<String, (String, SubagentRunSnapshotV2)>>,
    /// `workflowResumeHandoffs`: explicit resumes handed to a chat turn (the panel's Resume).
    workflow_resume_handoffs: OnceLock<Arc<aiden_subagent_tools::workflow::resume_service::WorkflowResumeHandoffs>>,
    /// NOTE O-subui7: every child session this runtime created, so quitting can abort their model
    /// streams. A child's stream reader blocks on the stream; left open, it would hold the
    /// background runtime's shutdown forever.
    live_children: Mutex<Vec<std::sync::Weak<dyn aiden_subagents::child_runtime::SubagentChildSession>>>,
    /// TS `subagentRuntimeRegistry`: the app-wide live child registry (shared with
    /// `DesktopSubagentCore::runtime_registry`).
    runtime_registry: OnceLock<Arc<aiden_subagents::child_runtime::SubagentRuntimeRegistry>>,
    /// The durable run store's writer, which saves a new run's row before its child launches.
    run_writer: OnceLock<Arc<crate::subagents_core::DesktopSubagentCore>>,
    /// TS `subagentEscalationRegistryMain`: the app-wide pending helper questions (shared with
    /// `DesktopSubagentCore::escalations`).
    escalations: OnceLock<Arc<aiden_subagents::escalation_v2::SubagentEscalationRegistryV2>>,
    /// TS `subagentNotificationsMain`: background helper OS notifications (Gate-sub-b).
    pub notifications: Arc<crate::subagent_notifications::DesktopSubagentNotifications>,
    /// TS llm-client `subagentModelPolicy` / `subagentChildModelResolver` per chat (Gate-sub-c).
    pub model_policies: Arc<crate::subagent_model_policy::DesktopSubagentModelPolicies>,
}

impl DesktopSubagentRuntime {
    pub fn new(
        ui: UiSender,
        chats: Arc<ChatStore>,
        ids: Arc<dyn IdSource>,
        subagent_tools: Arc<DesktopSubagentTools>,
    ) -> Self {
        let notifications_chats = Arc::clone(&chats);
        let notifications_ui = ui.clone();
        Self {
            ui,
            chats,
            ids,
            subagent_tools,
            pi_runtime: LateSlot::default(),
            turn_contexts: Mutex::new(HashMap::new()),
            mcp_inventories: Mutex::new(HashMap::new()),
            turn_audiences: Arc::default(),
            cancels: Mutex::new(HashMap::new()),
            histories: Mutex::new(HashMap::new()),
            snapshots: Mutex::new(HashMap::new()),
            manifests: Mutex::new(HashMap::new()),
            acceptance_progress: Mutex::new(HashMap::new()),
            transcripts: Mutex::new(HashMap::new()),
            batches: Mutex::new(HashMap::new()),
            settling_stage_terminals: Mutex::new(HashMap::new()),
            workflow_resume_handoffs: OnceLock::new(),
            live_children: Mutex::new(Vec::new()),
            runtime_registry: OnceLock::new(),
            run_writer: OnceLock::new(),
            escalations: OnceLock::new(),
            model_policies: Arc::default(),
            notifications: Arc::new(
                crate::subagent_notifications::DesktopSubagentNotifications::new(notifications_chats)
                    .with_opener(notifications_ui),
            ),
        }
    }

    /// Shares the app-wide child registry, pending helper questions (TS module singletons) and
    /// durable run writer with this runtime.
    #[must_use]
    pub fn with_core(self, core: &Arc<crate::subagents_core::DesktopSubagentCore>) -> Self {
        drop(self.runtime_registry.set(Arc::clone(&core.runtime_registry)));
        drop(self.escalations.set(Arc::clone(&core.escalations)));
        drop(self.run_writer.set(Arc::clone(core)));
        self
    }

    /// The app's durable run writer, once installed.
    pub(crate) fn run_writer(&self) -> Option<&Arc<crate::subagents_core::DesktopSubagentCore>> {
        self.run_writer.get()
    }

    /// The app-wide pending helper questions.
    pub fn escalation_registry(&self) -> Arc<aiden_subagents::escalation_v2::SubagentEscalationRegistryV2> {
        Arc::clone(
            self.escalations.get_or_init(|| {
                Arc::new(aiden_subagents::escalation_v2::SubagentEscalationRegistryV2::new(None, None))
            }),
        )
    }

    /// TS llm-client `subagentEscalationsEligible`: an attended ordinary workspace chat (no Bot,
    /// no owner, not ephemeral, not unattended or a goal round, no assistant mode) on the V2
    /// run store.
    pub fn escalations_eligible(&self, chat_id: &str) -> bool {
        let audience = self.turn_audience(chat_id);
        let meta = self.chats.get_meta(chat_id).ok().flatten();
        let ephemeral = meta.as_ref().and_then(|m| m.get("ephemeral")).and_then(Value::as_bool) == Some(true);
        let owned = meta.as_ref().and_then(|m| m.get("owner")).is_some_and(|owner| !owner.is_null());
        !audience.bot
            && !audience.unattended
            && !audience.goal_round
            && !audience.assistant
            && !ephemeral
            && !owned
            && self.subagent_tools.run_store_v2.is_some()
    }

    /// TS `subagents:escalations`: the chat's pending helper questions (none for a Bot,
    /// ephemeral or owned chat, or a workspace without access).
    pub fn pending_escalations(
        &self,
        chat_id: &str,
    ) -> Vec<aiden_subagents::escalation_v2::SubagentPendingEscalationView> {
        let meta = self.chats.get_meta(chat_id).ok().flatten();
        let Some(meta) = meta else { return Vec::new() };
        let bot = meta.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let ephemeral = meta.get("ephemeral").and_then(Value::as_bool) == Some(true);
        let owned = meta.get("owner").is_some_and(|owner| !owner.is_null());
        if bot || ephemeral || owned {
            return Vec::new();
        }
        let workspace_id = meta
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID)
            .to_owned();
        if self.workspace_permission(&workspace_id).as_deref() == Some("none") {
            return Vec::new();
        }
        self.escalation_registry().list_pending_for_scope(chat_id, &workspace_id)
    }

    /// TS `subagents:answerEscalation` → `answerByHuman`: `Ok(true)` when the helper got the
    /// reply, `Ok(false)` when the question is no longer waiting.
    pub fn answer_escalation(
        &self,
        chat_id: &str,
        run_id: &str,
        escalation_id: &str,
        reply: &str,
    ) -> Result<bool, String> {
        let meta =
            self.chats.get_meta(chat_id).ok().flatten().ok_or_else(|| "Subagent chat is unavailable.".to_owned())?;
        let bot = meta.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let ephemeral = meta.get("ephemeral").and_then(Value::as_bool) == Some(true);
        let owned = meta.get("owner").is_some_and(|owner| !owner.is_null());
        if bot || ephemeral || owned {
            return Err("Subagent chat is unavailable.".to_owned());
        }
        let workspace_id = meta
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or(aiden_chats::DEFAULT_WORKSPACE_ID)
            .to_owned();
        match self.workspace_permission(&workspace_id).as_deref() {
            None | Some("none") => return Err("Workspace access is unavailable.".to_owned()),
            Some(_) => {}
        }
        if aiden_subagents::escalation_v2::parse_subagent_escalation_reply(reply).is_none() {
            return Err("Reply must be 1..8,000 non-empty characters.".to_owned());
        }
        Ok(self.escalation_registry().answer_human(chat_id, &workspace_id, run_id, escalation_id, reply).is_ok())
    }

    /// The workspace's permission (`None` when the workspace has no folder record).
    fn workspace_permission(&self, workspace_id: &str) -> Option<String> {
        self.subagent_tools.resolve_workspace_record(workspace_id, None).map(|ws| ws.permission.as_str().to_owned())
    }

    /// The app-wide live child registry.
    pub fn runtime_registry(&self) -> Arc<aiden_subagents::child_runtime::SubagentRuntimeRegistry> {
        Arc::clone(
            self.runtime_registry
                .get_or_init(|| Arc::new(aiden_subagents::child_runtime::SubagentRuntimeRegistry::new(None))),
        )
    }

    /// TS llm-client run `finally` / `cancel`: `subagentRuntimeRegistry.abortGeneration(streamId)`.
    /// A run that ended (or was stopped) owns no more foreground child work; a helper that was
    /// detached to the background is in the background lane and keeps running.
    pub fn generation_settled(&self, generation_id: &str) {
        self.runtime_registry().abort_generation_now(generation_id);
    }

    /// TS `chatHasLiveHelpers` / `hasLiveChatChildren`: a foreground helper is still acting for
    /// this chat (detached background helpers and cancelled, draining children do not count).
    pub fn chat_has_live_helpers(&self, chat_id: &str) -> bool {
        self.runtime_registry().has_live_chat_children_now(chat_id)
    }

    /// Remembers a live child session for [`Self::abort_background_children_for_shutdown`].
    pub(crate) fn track_child_session(&self, session: &Arc<dyn aiden_subagents::child_runtime::SubagentChildSession>) {
        let mut live = self.live_children.lock().unwrap_or_else(PoisonError::into_inner);
        live.retain(|child| child.strong_count() > 0);
        live.push(Arc::downgrade(session));
    }

    fn batch_for_chat(&self, chat_id: &str) -> Arc<ChatBatchCoordinator> {
        self.batches.lock().unwrap_or_else(PoisonError::into_inner).entry(chat_id.to_owned()).or_default().clone()
    }

    /// Wakes a foreground `subagent` batch in `chat_id` when the user steers the parent turn.
    pub fn notify_parent_steer(&self, chat_id: &str) {
        let batch = self.batch_for_chat(chat_id);
        batch.steer_pending.store(true, Ordering::SeqCst);
        batch.steer_notify.notify_waiters();
    }

    pub fn set_pi_runtime(&self, runtime: PiRuntime) {
        self.pi_runtime.set(runtime);
    }

    /// Lets go of the attached [`PiRuntime`] and of what the turns took from it (`crate::quit`).
    pub fn detach(&self) {
        self.pi_runtime.clear();
        self.model_policies.clear();
        supervisor_bridge::release_supervisors(self);
    }

    /// TS `cancelChat` -> `backgroundSubagentMain.chatDeleted(chatId)`: stops the chat's
    /// background helpers and tombstones its retained helper worktrees (removed from disk).
    pub fn chat_deleted(self: &Arc<Self>, chat_id: &str, handle: &tokio::runtime::Handle) {
        // TS `cancelChat` -> `subagentRuntimeRegistry.abortChat(chatId)`: every live child of the
        // chat, foreground or background.
        self.runtime_registry().abort_chat_now(chat_id);
        let host = supervisor_bridge::background_host::existing_host(self);
        let manager = self.subagent_tools.worktree_manager();
        let chat_id = chat_id.to_owned();
        handle.spawn(async move {
            match host {
                Some(host) => host.chat_deleted(&chat_id).await,
                None => {
                    if let Some(manager) = manager {
                        drop(manager.tombstone_chat_worktrees(&chat_id).await);
                    }
                }
            }
        });
    }

    /// TS `cancelWorkspaceAndSettle` -> `backgroundSubagentMain.workspaceRevoked(workspaceId)`, before
    /// the workspace's replies and children stop. Waits until the runs have ended.
    ///
    /// # Errors
    /// When a run could not be ended; the workspace must stay as it is then.
    pub fn workspace_revoked(&self, workspace_id: &str, handle: Option<tokio::runtime::Handle>) -> Result<(), String> {
        let Some(host) = supervisor_bridge::background_host::existing_host(self) else { return Ok(()) };
        crate::workspace_host::run_to_end(handle, async move { host.workspace_revoked(workspace_id).await })?
    }

    /// Quit, before [`Self::abort_background_children_for_shutdown`]: `backgroundSubagentMain.
    /// shutdown(2_000)` saves every live background run as interrupted. A run whose child is
    /// aborted first would be saved as failed.
    pub fn interrupt_background_runs(&self, handle: &tokio::runtime::Handle) {
        let Some(host) = supervisor_bridge::background_host::existing_host(self) else { return };
        let runs = host.coordinator();
        let (done, settled) = std::sync::mpsc::channel();
        handle.spawn(async move {
            let clean = runs.shutdown_bounded(BACKGROUND_RUN_GRACE_MS).await;
            done.send(clean).unwrap_or_default();
        });
        if settled.recv_timeout(BACKGROUND_RUN_BUDGET) != Ok(true) {
            eprintln!("aiden: background subagents did not settle before Aiden quit");
        }
    }

    /// Quit: aborts live background subagent children so no child stream outlives the app, and
    /// cancels every live child session (foreground ones too) so their stream readers return
    /// before the background runtime shuts down.
    pub fn abort_background_children_for_shutdown(&self) {
        // TS quit: `subagentRuntimeRegistry.abortAll()` / `shutdown()`.
        self.runtime_registry().shutdown_now();
        if let Some(host) = supervisor_bridge::background_host::existing_host(self) {
            host.abort_children_for_shutdown();
        }
        let live: Vec<_> = std::mem::take(&mut *self.live_children.lock().unwrap_or_else(PoisonError::into_inner));
        for child in live.iter().filter_map(std::sync::Weak::upgrade) {
            child.cancel();
        }
    }

    /// TS `installBackgroundSubagentMainControls`: creates this runtime's background host and binds
    /// it (background delegate + foreground retry preparation) onto the V2 control plane.
    pub fn install_background_controls(
        self: &Arc<Self>,
        control: Arc<aiden_subagents::control_v2::SubagentControlMainV2>,
        handle: &tokio::runtime::Handle,
    ) {
        control_plane::install(self, Arc::clone(&control), handle);
        let host = supervisor_bridge::background_host::host_for(self);
        handle.spawn(async move { host.install_controls(&control).await });
    }

    /// `workflowResumeHandoffs`, made once over the V2 workflow store.
    pub fn workflow_resume_handoffs(
        &self,
        make: impl FnOnce(
            Arc<dyn aiden_subagent_tools::workflow::resume_service::WorkflowResumeStorePort>,
        ) -> aiden_subagent_tools::workflow::resume_service::WorkflowResumeHandoffs,
    ) -> Arc<aiden_subagent_tools::workflow::resume_service::WorkflowResumeHandoffs> {
        Arc::clone(
            self.workflow_resume_handoffs
                .get_or_init(|| Arc::new(make(Arc::clone(&self.subagent_tools.workflow_resume_store)))),
        )
    }

    /// `acknowledgeWorkflowResumeClaim(workflowId)`: a chat turn's `resume_workflow` took the
    /// workflow's claim, so its handoff counts as resumed.
    pub fn workflow_resume_claimed(&self, workflow_id: &str) {
        if let Some(handoffs) = self.workflow_resume_handoffs.get().cloned() {
            let workflow_id = workflow_id.to_owned();
            tokio::spawn(async move { handoffs.claimed(&workflow_id).await });
        }
    }

    pub fn register_turn(&self, chat_id: &str, generation_id: &str, provider_id: &str, model_id: &str) {
        self.turn_contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(chat_id.to_owned(), (generation_id.to_owned(), provider_id.to_owned(), model_id.to_owned()));
    }

    /// The per-chat turn start options this runtime and the tool catalog share.
    pub fn turn_audiences(&self) -> Arc<crate::turn_audience::TurnAudiences> {
        Arc::clone(&self.turn_audiences)
    }

    /// The audience of `chat_id`'s current turn, from its start options.
    pub fn turn_audience(&self, chat_id: &str) -> SubagentTurnAudience {
        SubagentTurnAudience::of(&self.turn_audiences, &self.chats, chat_id)
    }

    /// The child MCP inventory the chat's current turn discovered (TS `subagentMcpInventory`).
    pub fn subagent_mcp_inventory(&self, chat_id: &str) -> Vec<aiden_subagents::authority_v2::SubagentMcpScopeV2> {
        self.mcp_inventories.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned().unwrap_or_default()
    }

    /// TS `resolveSubagentAgentProfileContext !== undefined` for the chat's current turn.
    pub fn agent_profile_lookup_allowed(&self, chat_id: &str) -> bool {
        subagent_profile_lookup_allowed(&self.turn_audience(chat_id))
    }

    /// TS llm-client `subagentDelegationEnabled`: `allowSubagents && childDelegationRollout &&
    /// v2 && workspace.permission !== "none" && permission !== "none" && !botContext`.
    pub(crate) fn subagent_delegation_enabled(
        &self,
        chat_id: &str,
        workspace_id: &str,
        workspace_root: Option<&std::path::Path>,
    ) -> bool {
        let tools = &self.subagent_tools;
        tools.run_store_v2.is_some()
            && aiden_subagents::feature_flag::subagent_child_delegation_enabled(tools.env_map())
            && tools
                .resolve_workspace_record(workspace_id, workspace_root)
                .is_some_and(|ws| ws.permission != WorkspacePermission::Read)
            && !self.turn_audience(chat_id).bot
    }

    fn turn_context(&self, chat_id: &str) -> (String, String, String) {
        if let Some(ctx) = self.turn_contexts.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned() {
            return ctx;
        }
        let meta = self.chats.get_meta(chat_id).ok().flatten();
        let provider =
            meta.as_ref().and_then(|m| m.get("providerId").and_then(Value::as_str)).unwrap_or("openai").to_owned();
        let model = meta.as_ref().and_then(|m| m.get("model").and_then(Value::as_str)).unwrap_or("gpt-4o").to_owned();
        (format!("gen-{}", self.ids.uuid()), provider, model)
    }

    fn next_child_id(&self) -> String {
        format!("child-{}", self.ids.uuid())
    }

    /// Cancels an active foreground or background run by `run_id`.
    pub fn stop_run(&self, chat_id: &str, run_id: &str) -> Result<(), String> {
        let flag = self.cancels.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned();
        if let Some(cancel) = flag {
            cancel.store(true, Ordering::SeqCst);
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            // Background runtime runs stop through the coordinator (lifecycle CAS + child abort);
            // supervised runs (the `subagent` task path) stop through their SubagentSupervisor.
            let run_id = run_id.to_owned();
            let background = supervisor_bridge::background_host::existing_host(self);
            handle.spawn(async move {
                if let Some(host) = background
                    && host.has_run(&run_id).await
                    && host.stop_run(&run_id).await
                {
                    return;
                }
                supervisor_bridge::stop_supervised_run(&run_id).await;
            });
        }
        // Immediately mark snapshot stopped if still active so UI & sidebar settle without waiting on a stuck stream.
        let mut updated: Option<SubagentRunSnapshot> = None;
        {
            let mut map = self.snapshots.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(list) = map.get_mut(chat_id)
                && let Some(snap) = list.iter_mut().find(|s| snapshot_fields(s).run_id == run_id)
                && snapshot_fields(snap).state.is_active()
            {
                if let SubagentRunSnapshot::V2(v2) = snap {
                    v2.state = SubagentRunStateV2::Stopped;
                    v2.activity = None;
                    v2.revision += 1;
                    let now = self.subagent_tools.now_ms();
                    v2.updated_at = now;
                    v2.finished_at = Some(now);
                }
                updated = Some(snap.clone());
            }
        }
        if let Some(snap) = updated {
            self.emit_snapshot(chat_id, snap);
            self.ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::BackgroundCountChanged {
                chat_id: chat_id.to_owned(),
            })));
        }
        Ok(())
    }

    /// `subagentsApi.stop(chatId, runId)` (`subagents:manage` with `{ version: 2, action: "stop" }`):
    /// stops the run and answers with the main-process result, which crosses back through
    /// `parseSubagentManagementResultV2` before the UI takes it. A run the chat does not hold is
    /// "Aiden could not manage this subagent."; a result that does not parse, or answers another
    /// action, is "Aiden returned an invalid subagent control response.".
    pub fn manage_stop(&self, chat_id: &str, run_id: &str) -> Result<Option<Value>, String> {
        let find = |runtime: &Self| {
            runtime.snapshots_for_chat(chat_id).into_iter().find(|s| snapshot_fields(s).run_id == run_id)
        };
        let Some(before) = find(self) else {
            return Err("Aiden could not manage this subagent.".to_owned());
        };
        let was_active = snapshot_fields(&before).state.is_active();
        self.stop_run(chat_id, run_id)?;
        let Some(SubagentRunSnapshot::V2(after)) = find(self) else {
            // A legacy V1 run (no minted V2 authority) has no V2 control result to return.
            return Ok(None);
        };
        let response = serde_json::json!({
            "version": 2,
            "action": "stop",
            "snapshot": serde_json::to_value(&*after).map_err(|e| e.to_string())?,
            "changed": was_active,
        });
        let parsed = aiden_subagents::management_v2::parse_subagent_management_result_v2(&response)
            .filter(|result| result.get("action").and_then(serde_json::Value::as_str) == Some("stop"))
            .ok_or_else(|| "Aiden returned an invalid subagent control response.".to_owned())?;
        let text = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
        aiden_json::parse(&text).map(Some).map_err(|e| e.to_string())
    }

    /// `subagentsApi.retry(chatId, runId)` / `subagentsApi.detach(chatId, runId)`
    /// (`subagents:manage` with `{ version: 2, action: "retry" | "detach" }`): the run must be a
    /// V2 run of this chat; the main-process `{ sourceSnapshot, snapshot }` result crosses back
    /// through `parseSubagentManagementResultV2`, and both snapshots reach the chat (React
    /// `applyManagedSnapshot`).
    pub async fn manage_rerun(self: &Arc<Self>, chat_id: &str, run_id: &str, action: &str) -> Result<Value, String> {
        let Some(SubagentRunSnapshot::V2(run)) =
            self.snapshots_for_chat(chat_id).into_iter().find(|s| snapshot_fields(s).run_id == run_id)
        else {
            return Err(if action == "detach" {
                "This subagent cannot be detached to the background.".to_owned()
            } else {
                "This subagent cannot be run again.".to_owned()
            });
        };
        if control_plane::control_for(self).is_some() {
            let request = serde_json::json!({ "version": 2, "action": action, "runId": run_id });
            return control_plane::manage(self, chat_id, request).await.and_then(|parsed| {
                let text = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
                aiden_json::parse(&text).map_err(|e| e.to_string())
            });
        }
        let host = supervisor_bridge::background_host::host_for(self);
        let (source, snapshot) = match action {
            "detach" => host.control_detach(chat_id, &run.workspace_id, run_id).await?,
            _ => host.control_retry(chat_id, &run.workspace_id, run_id).await?,
        };
        let response = serde_json::json!({
            "version": 2,
            "action": action,
            "sourceSnapshot": serde_json::to_value(&source).map_err(|e| e.to_string())?,
            "snapshot": serde_json::to_value(&snapshot).map_err(|e| e.to_string())?,
        });
        let parsed = aiden_subagents::management_v2::parse_subagent_management_result_v2(&response)
            .filter(|result| result.get("action").and_then(serde_json::Value::as_str) == Some(action))
            .ok_or_else(|| {
                if action == "detach" {
                    "Aiden returned an invalid Detach result.".to_owned()
                } else {
                    "Aiden returned an invalid Retry result.".to_owned()
                }
            })?;
        self.emit_snapshot(chat_id, SubagentRunSnapshot::V2(Box::new(snapshot)));
        let text = serde_json::to_string(&parsed).map_err(|e| e.to_string())?;
        aiden_json::parse(&text).map_err(|e| e.to_string())
    }

    /// `subagents:manage` `{ action: "steer" }` from the helper chat's Steer bar: a live
    /// foreground child takes the guidance through its supervisor, a background run through the
    /// background coordinator (which publishes its next snapshot).
    pub async fn manage_steer(self: &Arc<Self>, chat_id: &str, run_id: &str, instruction: &str) -> Result<(), String> {
        let instruction = instruction.trim();
        if instruction.is_empty() {
            return Err("Write what this subagent should do next.".to_owned());
        }
        if control_plane::control_for(self).is_some() {
            let request =
                serde_json::json!({ "version": 2, "action": "steer", "runId": run_id, "instruction": instruction });
            return control_plane::manage(self, chat_id, request).await.map(drop);
        }
        if supervisor_bridge::steer_foreground_run(self, chat_id, run_id, instruction) {
            return Ok(());
        }
        let Some(SubagentRunSnapshot::V2(run)) =
            self.snapshots_for_chat(chat_id).into_iter().find(|s| snapshot_fields(s).run_id == run_id)
        else {
            return Err("This subagent can't take guidance right now.".to_owned());
        };
        let host = supervisor_bridge::background_host::host_for(self);
        let next = host.control_steer(chat_id, &run.workspace_id, run_id, instruction).await?;
        self.emit_snapshot(chat_id, SubagentRunSnapshot::V2(Box::new(next)));
        Ok(())
    }

    pub(crate) fn chat_supervisors(&self, chat_id: &str) -> Vec<Arc<aiden_subagents::supervisor::SubagentSupervisor>> {
        supervisor_bridge::chat_supervisors(self, chat_id)
    }
    /// TS `preparedRun.recordAcceptanceProgress(update)`: accumulates the gate's `verifying`
    /// milestone and acceptance / watchdog status on the run's manifest (never its policy digest).
    pub fn record_acceptance_progress(
        &self,
        run_id: &str,
        update: aiden_subagents::foreground_persistence::SubagentAcceptanceProgressUpdate,
    ) {
        {
            let mut progress = self.acceptance_progress.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = progress.entry(run_id.to_owned()).or_default();
            if update.milestone.is_some() {
                entry.milestone = update.milestone;
            }
            if update.acceptance_status.is_some() {
                entry.acceptance_status = update.acceptance_status;
            }
            if update.watchdog_status.is_some() {
                entry.watchdog_status = update.watchdog_status;
            }
        }
        if let Some(status) = update.acceptance_status
            && let Some(manifest) = self.manifests.lock().unwrap_or_else(PoisonError::into_inner).get_mut(run_id)
            && manifest.acceptance_policy_digest.is_some()
        {
            manifest.acceptance_status = Some(status);
        }
    }

    /// The acceptance progress `record_acceptance_progress` accumulated for `run_id`.
    pub fn acceptance_progress(
        &self,
        run_id: &str,
    ) -> Option<aiden_subagents::foreground_persistence::SubagentAcceptanceProgressUpdate> {
        self.acceptance_progress.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).copied()
    }

    /// Records the immutable V2 private run manifest minted for `run_id`.
    pub fn register_manifest(&self, manifest: SubagentPrivateRunManifestV2) {
        self.manifests.lock().unwrap_or_else(PoisonError::into_inner).insert(manifest.run_id.clone(), manifest);
    }

    /// Returns the immutable V2 private run manifest minted for `run_id`, if any.
    pub fn manifest_for_run(&self, run_id: &str) -> Option<SubagentPrivateRunManifestV2> {
        self.manifests.lock().unwrap_or_else(PoisonError::into_inner).get(run_id).cloned()
    }

    /// Returns all snapshots recorded for `chat_id` (used to build `SubagentMessageReferenceV1`).
    pub fn snapshots_for_chat(&self, chat_id: &str) -> Vec<SubagentRunSnapshot> {
        self.snapshots.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned().unwrap_or_default()
    }

    /// Builds a `SubagentMessageReferenceV1` JSON value for snapshots in `chat_id` matching `generation_id`.
    pub fn message_reference_for_generation(&self, chat_id: &str, generation_id: &str) -> Option<Value> {
        let snaps: Vec<SubagentRunSnapshot> = self
            .snapshots_for_chat(chat_id)
            .into_iter()
            .filter(|s| snapshot_fields(s).generation_id == generation_id)
            .collect();
        if snaps.is_empty() {
            return None;
        }
        let mut run_ids = Vec::new();
        let mut items = Vec::new();
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut timed_out = 0usize;
        let mut interrupted = 0usize;
        for snap in &snaps {
            let f = snapshot_fields(snap);
            run_ids.push(f.run_id.to_owned());
            let v1_state = match f.state {
                SubagentViewState::Completed | SubagentViewState::Finished => {
                    completed += 1;
                    SubagentRunState::Completed
                }
                SubagentViewState::Failed => {
                    failed += 1;
                    SubagentRunState::Failed
                }
                SubagentViewState::TimedOut => {
                    timed_out += 1;
                    SubagentRunState::TimedOut
                }
                SubagentViewState::Stopped | SubagentViewState::Interrupted => {
                    interrupted += 1;
                    SubagentRunState::Interrupted
                }
                _ => SubagentRunState::Running,
            };
            items.push(SubagentMessageReferenceItemV1 {
                run_id: f.run_id.to_owned(),
                label: f.label.to_owned(),
                role: f.role,
                state: v1_state,
            });
        }
        let reference = SubagentMessageReferenceV1 {
            version: 1,
            generation_id: generation_id.to_owned(),
            total: run_ids.len(),
            run_ids,
            items: Some(items),
            completed,
            failed,
            timed_out,
            interrupted,
        };
        serde_json::to_string(&reference).ok().and_then(|s| aiden_json::parse(&s).ok())
    }

    /// TS `helperHistory` + `listHelpers`: finished helpers belonging to `chat_id` and
    /// `workspace_id`, referenced by a persisted assistant message or tracked in the active
    /// `generation_id`, newest first, capped at 64.
    async fn list_chat_helpers(
        &self,
        chat_id: &str,
        workspace_id: &str,
        generation_id: &str,
    ) -> Result<Vec<aiden_subagents::subagent_tool::SubagentHelperInventoryItem>, String> {
        let Some(saved) = self.chats.get(chat_id).ok().flatten() else {
            return Err("This helper conversation is no longer available in this workspace.".to_owned());
        };
        let saved_workspace =
            aiden_subagents::control_ipc::persisted_chat_workspace_id(saved.get("workspaceId").and_then(Value::as_str));
        if saved_workspace != workspace_id {
            return Err("This helper conversation is no longer available in this workspace.".to_owned());
        }
        let saved_id = saved.get("id").and_then(Value::as_str).unwrap_or(chat_id);
        let messages = saved.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);

        let mut runs = match self.subagent_tools.run_store_v2.as_ref() {
            Some(store) => {
                store.initialize().await.map_err(|e| e.to_string())?;
                store.list_by_chat(chat_id).await.map_err(|e| e.to_string())?
            }
            None => Vec::new(),
        };
        let live_snapshots = self.snapshots_for_chat(chat_id);
        let tracked: std::collections::HashSet<String> =
            live_snapshots.iter().map(|s| snapshot_fields(s).run_id.to_owned()).collect();
        // Current-turn finished runs emitted to the live projector may still be flushing to the
        // V2 run store; include them if not yet present in `runs`.
        for snap in live_snapshots {
            if let SubagentRunSnapshot::V2(v2) = snap
                && v2.generation_id == generation_id
                && !runs.iter().any(|existing| existing.run_id == v2.run_id)
            {
                runs.push(*v2);
            }
        }

        let mut eligible: Vec<SubagentRunSnapshotV2> = runs
            .into_iter()
            .filter(|run| {
                run.chat_id == saved_id
                    && run.workspace_id == workspace_id
                    && run.finished_at.is_some()
                    && (aiden_generation_core::workspace_authority::persisted_chat_references_subagent_run(
                        messages,
                        &run.run_id,
                        &run.generation_id,
                    ) || (run.generation_id == generation_id && tracked.contains(&run.run_id)))
            })
            .collect();
        eligible.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        eligible.truncate(64);
        Ok(eligible
            .into_iter()
            .map(|run| aiden_subagents::subagent_tool::SubagentHelperInventoryItem {
                run_id: run.run_id,
                label: run.label,
                role: run.role.as_str().to_owned(),
            })
            .collect())
    }

    /// Attaches a persisted `extra["subagents"]` reference to the latest assistant message in `chat_id`.
    pub fn attach_reference_to_latest_assistant(&self, chat_id: &str, generation_id: &str) {
        let Some(ref_val) = self.message_reference_for_generation(chat_id, generation_id) else {
            return;
        };
        drop(self.chats.attach_latest_assistant_subagents(chat_id, &ref_val));
    }

    fn emit_snapshot(&self, chat_id: &str, snap: SubagentRunSnapshot) {
        {
            let mut map = self.snapshots.lock().unwrap_or_else(PoisonError::into_inner);
            let list = map.entry(chat_id.to_owned()).or_default();
            let rid = snapshot_fields(&snap).run_id.to_owned();
            if let Some(existing) = list.iter_mut().find(|s| snapshot_fields(s).run_id == rid) {
                // TS `stoppedFenced`: once a run is terminal (an owner stop settles it before the
                // child unwinds), the projector's late snapshots never reach the chat or the run
                // store; only a newer terminal revision (worktree, notice) does.
                if aiden_transcript_core::subagent_view_state::is_subagent_run_snapshot_terminal(existing)
                    && (!aiden_transcript_core::subagent_view_state::is_subagent_run_snapshot_terminal(&snap)
                        || snapshot_fields(&snap).revision <= snapshot_fields(existing).revision)
                {
                    return;
                }
                if snapshot_fields(&snap).revision >= snapshot_fields(existing).revision {
                    *existing = snap.clone();
                }
            } else {
                list.push(snap.clone());
            }
        }
        control_plane::forward_snapshot(self, &snap);
        let manifest = self.manifest_for_run(snapshot_fields(&snap).run_id);
        self.publish_saved(SubagentsEvent::Snapshot { chat_id: chat_id.to_owned(), snapshot: snap }, manifest);
    }

    fn emit_transcript(&self, chat_id: &str, transcript: SubagentTranscriptV1) {
        self.transcripts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(transcript.run_id.clone(), transcript.clone());
        self.publish_saved(SubagentsEvent::SavedTranscript { chat_id: chat_id.to_owned(), transcript }, None);
    }

    /// Queues the write an event stands for, then tells the window. Not the other way round: a
    /// quitting app stops handling window events before its helpers have reported their end.
    fn publish_saved(&self, event: SubagentsEvent, manifest: Option<SubagentPrivateRunManifestV2>) {
        if let Some(writer) = self.run_writer() {
            writer.on_subagents_event(&event, manifest);
        }
        self.ui.send(UiEvent::App(AppEvent::Subagents(event)));
    }

    /// The projector's `publish_context_usage` sink for a chat's runs (`onContextUsage` in
    /// `llm-client.ts`): sends `chat:subagent-context` to the UI thread, bypassing persistence.
    pub fn context_usage_publisher(&self, chat_id: &str) -> Arc<dyn Fn(LiveSubagentContextUsage) + Send + Sync> {
        let ui = self.ui.clone();
        let chat_id = chat_id.to_owned();
        Arc::new(move |usage: LiveSubagentContextUsage| {
            let payload = serde_json::json!({
                "chatId": chat_id,
                "runId": usage.run_id,
                "usage": { "tokens": usage.context_tokens, "window": usage.context_window },
            });
            ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::ContextUsage {
                chat_id: chat_id.clone(),
                payload,
            })));
        })
    }

    fn emit_transcript_update(&self, chat_id: &str, update: SubagentTranscriptUpdateV1) {
        self.ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::TranscriptUpdate {
            chat_id: chat_id.to_owned(),
            update,
        })));
    }

    /// Creates the `subagent` `AgentTool` bound to a turn's chat, workspace id, and workspace folder root.
    pub fn build_tool(
        self: &Arc<Self>,
        chat_id: String,
        workspace_id: String,
        workspace_root: Option<PathBuf>,
    ) -> Arc<dyn AgentTool> {
        self.build_tool_for_turn(chat_id, workspace_id, workspace_root, false)
    }

    /// [`Self::build_tool`] for a turn whose owner is (`remote_owner`) or is not a paired device
    /// (TS `initialOwner.kind !== "remote"` gates the `list` helper history).
    pub fn build_tool_for_turn(
        self: &Arc<Self>,
        chat_id: String,
        workspace_id: String,
        workspace_root: Option<PathBuf>,
        remote_owner: bool,
    ) -> Arc<dyn AgentTool> {
        let (generation_id, provider_id, model_id) = self.turn_context(&chat_id);
        let workspace_id =
            if workspace_id.trim().is_empty() { aiden_chats::DEFAULT_WORKSPACE_ID.to_owned() } else { workspace_id };
        // TS llm-client `subagentWriteEnabled` / `subagentShellEnabled` (V2 store, rollout flag, a
        // workspace folder that is not chat-only) and `subagentCustomAgentsAvailable` /
        // `subagentAcceptanceGatesAvailable` (V2 store + flag): the declaration only offers the
        // implementer role, `agent` and `acceptance` when a launch could honour them.
        let tools = &self.subagent_tools;
        let env = tools.env_map();
        let v2 = tools.run_store_v2.is_some();
        let writable_workspace = tools
            .resolve_workspace_record(&workspace_id, workspace_root.as_deref())
            .is_some_and(|ws| ws.folder_path.is_some() && ws.permission != WorkspacePermission::Read);
        let write_enabled =
            v2 && writable_workspace && aiden_subagents::feature_flag::subagent_child_write_enabled(env);
        let shell_enabled =
            v2 && writable_workspace && aiden_subagents::feature_flag::subagent_child_shell_enabled(env);
        let custom_agents_declared = v2
            && tools.custom_agent_resolver().is_some()
            && aiden_subagents::feature_flag::subagent_custom_agents_enabled(env);
        let acceptance_gates_declared = v2 && aiden_subagents::feature_flag::subagent_acceptance_gates_enabled(env);
        // TS `discoveredSubagentMcpInventory` (V2 store + child-MCP rollout, never for an
        // unattended turn; Bot chats keep none: Bots are a later milestone) without the servers
        // this workspace switched off, projected into the declaration
        // (`projectRequestableSubagentMcpInventoryV2` / `...MutationInventoryV2`).
        let audience = self.turn_audience(&chat_id);
        let turn = self.turn_audiences.of(&chat_id);
        let mcp_inventory = if audience.unattended || audience.bot {
            Vec::new()
        } else {
            let record = tools.workspace_object(&workspace_id);
            tools.discover_subagent_mcp_inventory(McpWorkspace::of_record(Some(&workspace_id), record.as_ref()))
        };
        let mcp_mutations_rollout = aiden_subagents::feature_flag::subagent_child_mcp_mutations_enabled(env);
        let requestable_mcp =
            aiden_subagents::request_capabilities_v2::project_requestable_subagent_mcp_inventory_v2(&mcp_inventory);
        let requestable_mcp_mutations = if mcp_mutations_rollout {
            aiden_subagents::request_capabilities_v2::project_requestable_subagent_mcp_mutation_inventory_v2(
                &mcp_inventory,
            )
        } else {
            Vec::new()
        };
        self.mcp_inventories.lock().unwrap_or_else(PoisonError::into_inner).insert(chat_id.clone(), mcp_inventory);
        // TS `subagentModelPolicy` (Bot and Assistant turns keep the parent model) and
        // `subagentModelToolOptions`: the declaration offers `model`/`effort` only when a child
        // could run on something other than the parent model.
        let model_binding = match self.pi_runtime.get() {
            Some(pi) => self.model_policies.bind(
                &pi,
                tools.config_stores(),
                &chat_id,
                &provider_id,
                &model_id,
                !audience.bot && !audience.assistant,
            ),
            None => {
                self.model_policies.set(&chat_id, None);
                None
            }
        };
        let model_options = model_binding
            .as_ref()
            .and_then(|binding| aiden_subagents::model_selection::subagent_model_tool_options(&binding.policy));
        // TS llm-client's per-turn declaration flags: the `AIDEN_SUBAGENT_*=0` rollback switches
        // and the turn's own audience decide what the declaration offers.
        let meta = self.chats.get_meta(&chat_id).ok().flatten();
        let owned = meta.as_ref().and_then(|m| m.get("owner")).is_some_and(|owner| !owner.is_null());
        let ephemeral = meta.as_ref().and_then(|m| m.get("ephemeral")).and_then(Value::as_bool) == Some(true);
        let chat_usage = matches!(turn.usage_source.as_deref(), None | Some("chat"));
        let background_declared = !audience.bot
            && !owned
            && !ephemeral
            && !audience.unattended
            && !audience.goal_round
            && v2
            && aiden_subagents::feature_flag::subagent_background_enabled(env);
        let structured_output_declared =
            !audience.bot && v2 && aiden_subagents::feature_flag::subagent_structured_output_enabled(env);
        // `subagentPipelinesAvailable`: a resume turn declares pipelines and resume so it can call
        // `resume_workflow`; its turn rules still refuse every new launch.
        let pipelines_declared = !audience.bot
            && !audience.assistant
            && (!turn.unattended || turn.workflow_resume_grant.is_some())
            && chat_usage
            && v2
            && aiden_subagents::feature_flag::subagent_pipelines_enabled(env);
        let workflow_scripts_declared =
            pipelines_declared && aiden_subagents::feature_flag::subagent_workflow_scripts_enabled(env);
        let workflow_resume_declared =
            pipelines_declared && aiden_subagents::feature_flag::subagent_workflow_resume_enabled(env);
        // `helperHistory`: a window-attended (not remote, not windowless) workspace chat turn.
        let list_helpers = !audience.bot && !audience.assistant && !remote_owner && !turn.windowless() && v2;
        let decl = create_subagent_tool(
            Arc::new(|_| Box::pin(async { Err("Direct executor unused by DesktopSubagentTool.".to_owned()) })),
            requestable_mcp,
            write_enabled,
            requestable_mcp_mutations,
            shell_enabled,
            self.subagent_delegation_enabled(&chat_id, &workspace_id, workspace_root.as_deref()),
            model_options,
            SubagentToolDeclarationOptions {
                list_helpers,
                background_declared,
                structured_output_declared,
                acceptance_gates_declared,
                // TS `worktreeDeclared`: a lead can ask for a helper's own worktree.
                worktree_declared: !audience.bot && tools.worktree_enabled(),
                custom_agents_declared,
                pipelines_declared,
                workflow_scripts_declared,
                workflow_resume_declared,
                mcp_mutations_declared: Some(mcp_mutations_rollout),
                ..SubagentToolDeclarationOptions::default()
            },
        );
        // `listCustomAgents: () => subagentAgentsService.listApprovedForWorkspace(folderPath)`,
        // read live on each `list` (supervisor `listCustomAgents`: off for a Bot or when the
        // rollout is off); `undefined` when custom agents are not declared.
        let decl = match tools.custom_agent_resolver().filter(|_| custom_agents_declared) {
            Some(service) => {
                let root = workspace_root.clone();
                let bot = audience.bot;
                decl.with_custom_agent_lister(Arc::new(move || {
                    let listed = if bot { Vec::new() } else { service.list_approved_for_workspace(root.as_deref()) };
                    let listed: Vec<aiden_subagents::subagent_tool::ApprovedCustomAgentInventoryItem> = listed
                        .into_iter()
                        .map(|agent| aiden_subagents::subagent_tool::ApprovedCustomAgentInventoryItem {
                            name: agent.name,
                            base_role: agent.base_role.as_str().to_owned(),
                            description: agent.description,
                            source: agent.source.as_str().to_owned(),
                        })
                        .collect();
                    let listed: std::pin::Pin<
                        Box<
                            dyn std::future::Future<
                                    Output = Vec<aiden_subagents::subagent_tool::ApprovedCustomAgentInventoryItem>,
                                > + Send,
                        >,
                    > = Box::pin(async move { listed });
                    listed
                }))
            }
            None => decl,
        };
        let decl = if list_helpers {
            let runtime = Arc::clone(self);
            let helper_chat_id = chat_id.clone();
            let helper_workspace_id = workspace_id.clone();
            let helper_generation_id = generation_id.clone();
            decl.with_helper_lister(Arc::new(move || {
                let runtime = Arc::clone(&runtime);
                let chat_id = helper_chat_id.clone();
                let workspace_id = helper_workspace_id.clone();
                let generation_id = helper_generation_id.clone();
                Box::pin(async move { runtime.list_chat_helpers(&chat_id, &workspace_id, &generation_id).await })
            }))
        } else {
            decl
        };
        let parameters = serde_json::to_string(&decl.parameters)
            .ok()
            .and_then(|s| aiden_json::parse(&s).ok())
            .unwrap_or_else(|| aiden_json::json!({ "type": "object" }));
        Arc::new(DesktopSubagentTool {
            runtime: Arc::clone(self),
            chat_id,
            workspace_id,
            workspace_root,
            generation_id,
            provider_id,
            model_id,
            description: decl.description.clone(),
            parameters,
            declaration: decl,
        })
    }
}

struct DesktopSubagentTool {
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
    workspace_id: String,
    workspace_root: Option<PathBuf>,
    generation_id: String,
    provider_id: String,
    model_id: String,
    description: String,
    parameters: Value,
    /// The built declaration: `list` answers from its live inventories
    /// (`subagentToolInventory`).
    declaration: aiden_subagents::subagent_tool::SubagentToolDeclaration,
}

fn parse_role(raw: Option<&str>) -> SubagentRole {
    match raw.unwrap_or("scout").trim().to_lowercase().as_str() {
        "planner" => SubagentRole::Planner,
        "reviewer" => SubagentRole::Reviewer,
        "implementer" => SubagentRole::Implementer,
        _ => SubagentRole::Scout,
    }
}

fn child_submit_result_tool(output_schema: &Value) -> Tool {
    Tool {
        name: "submit_result".to_owned(),
        description: "Submit structured JSON output for this stage.".to_owned(),
        parameters: aiden_json::json!({
            "type": "object",
            "properties": { "result": output_schema },
            "required": ["result"]
        }),
        constrained_sampling: None,
    }
}

struct ChildRunOutcome {
    label: String,
    role: SubagentRole,
    state: SubagentRunStateV2,
    text: String,
    submitted_result: Option<Value>,
    lsp: aiden_subagents::child_runtime::SubagentLspBlockers,
}

/// The code check of a workflow helper that may have it, within the stage's deadline.
struct StageCodeCheck {
    pass: Arc<dyn aiden_subagents::child_runtime::SubagentLspPrepass>,
    deadline: tokio::time::Instant,
    signal: tokio_util::sync::CancellationToken,
}

#[allow(clippy::too_many_arguments)]
async fn run_one_child(
    runtime: Arc<DesktopSubagentRuntime>,
    chat_id: String,
    workspace_id: String,
    workspace_root: Option<PathBuf>,
    generation_id: String,
    group_id: String,
    provider_id: String,
    model_id: String,
    run_id: String,
    role: SubagentRole,
    label: String,
    task: String,
    execution: SubagentExecutionModeV2,
    previous_run_id: Option<String>,
    output_schema: Option<Value>,
    workflow: Option<SubagentWorkflowMetaV1>,
    custom_agent: Option<aiden_subagents::role_catalog::SubagentCustomAgentPrompt>,
    grant: Option<crate::subagent_tools::child_grant::ChildGrant>,
    code_check: Option<StageCodeCheck>,
) -> ChildRunOutcome {
    let started_at = runtime.subagent_tools.now_ms();
    let cancel = Arc::new(AtomicBool::new(false));
    runtime.cancels.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.clone(), Arc::clone(&cancel));

    let child_id = runtime.next_child_id();
    let mut snap = SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.clone(),
        group_id,
        generation_id,
        child_id,
        chat_id: chat_id.clone(),
        workspace_id,
        revision: 1,
        role,
        label: label.clone(),
        task_preview: task.chars().take(240).collect(),
        state: SubagentRunStateV2::Running,
        activity: Some("Working".to_owned()),
        started_at,
        updated_at: started_at,
        finished_at: None,
        model_id: model_id.clone(),
        provider_id: Some(provider_id.clone()),
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 0,
        tokens: 0,
        usage: None,
        warnings: Vec::new(),
        milestones: Some(vec![SubagentMilestoneKind::Reading]),
        latest_text: None,
        terminal_markdown: None,
        error: None,
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        execution,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        retry_of_run_id: None,
        worktree_summary: None,
        agent_name: custom_agent.as_ref().map(|agent| agent.name.clone()),
        acceptance_status: None,
        watchdog_status: None,
        workflow: workflow.clone(),
        can_resume_workflow: None,
    };

    let manifest = build_v2_native_manifest(
        &snap,
        workspace_root.is_some(),
        role == SubagentRole::Implementer && workspace_root.is_some(),
        role == SubagentRole::Implementer,
    );
    runtime.register_manifest(manifest);

    let mut transcript = SubagentTranscriptV1 {
        version: 1,
        run_id: run_id.clone(),
        revision: 1,
        trimmed: false,
        entries: vec![
            SubagentTranscriptEntry::Task { text: task.clone(), previous_run_id: previous_run_id.clone() },
            SubagentTranscriptEntry::Message {
                text: String::new(),
                steps: Vec::new(),
                started_at: started_at as f64,
                finished_at: None,
            },
        ],
    };

    runtime.emit_snapshot(&chat_id, SubagentRunSnapshot::V2(Box::new(snap.clone())));
    runtime.emit_transcript(&chat_id, transcript.clone());
    if execution == SubagentExecutionModeV2::Background {
        runtime.ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::BackgroundCountChanged {
            chat_id: chat_id.clone(),
        })));
    }

    // Build messages (replaying previousRunId history when continuing an earlier helper).
    let mut messages: Vec<Message> = if let Some(ref prev_id) = previous_run_id {
        runtime.histories.lock().unwrap_or_else(PoisonError::into_inner).get(prev_id).cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    messages.push(Message::User(UserMessage {
        content: MessageContent::Text(subagent_task_prompt(&task)),
        timestamp: started_at as f64,
    }));

    // Build real workspace-pinned read-only coding tools (`aiden_tools::subagent_coding`).
    let coding_specs: Vec<ToolSpec> = workspace_root
        .as_deref()
        .and_then(|root| {
            build_subagent_coding_tools(
                root,
                &[
                    SubagentToolName::ReadFile,
                    SubagentToolName::ListDir,
                    SubagentToolName::Glob,
                    SubagentToolName::Grep,
                ],
                SubagentCodingObserver::default(),
            )
            .ok()
        })
        .unwrap_or_default();
    let mut tools: Vec<Tool> = coding_specs
        .iter()
        .map(|spec| Tool {
            name: spec.name.clone(),
            description: spec.description.clone(),
            parameters: spec.parameters.clone(),
            constrained_sampling: None,
        })
        .collect();
    let run_cancel_token = tokio_util::sync::CancellationToken::new();
    let workspace_record =
        runtime.subagent_tools.resolve_workspace_record(&snap.workspace_id, workspace_root.as_deref());
    // TS: the child runs under the grant its preparation minted (foreground persistence
    // `prepareRun`), never one of its own; no grant means read-only tools only.
    let grant = grant.filter(|_| workspace_record.is_some());
    let child_authority = grant.as_ref().map(|grant| grant.authority().clone());
    let write_broker: Option<SubagentWorkspaceWriteApprovalBrokerV2> =
        if child_authority.as_ref().is_some_and(|auth| auth.capabilities.workspace_write) {
            if let (Some(grant), Some(ws)) = (grant.as_ref(), workspace_record.clone()) {
                let approval = runtime.subagent_tools.write_approval_callback(snap.generation_id.clone());
                runtime
                    .subagent_tools
                    .create_workspace_write_broker(
                        grant,
                        snap.child_id.clone(),
                        label.clone(),
                        ws,
                        approval,
                        Some(run_cancel_token.clone()),
                    )
                    .ok()
            } else {
                None
            }
        } else {
            None
        };
    let shell_broker: Option<SubagentShellBrokerV2> =
        if child_authority.as_ref().is_some_and(|auth| auth.capabilities.shell) {
            if let (Some(grant), Some(ws)) = (grant.as_ref(), workspace_record.clone()) {
                let approval = runtime.subagent_tools.shell_approval_callback(snap.generation_id.clone());
                runtime
                    .subagent_tools
                    .create_shell_broker(
                        grant,
                        snap.child_id.clone(),
                        label.clone(),
                        ws,
                        approval,
                        Some(run_cancel_token.clone()),
                    )
                    .ok()
            } else {
                None
            }
        } else {
            None
        };
    let web_proxy_tool = grant.as_ref().and_then(|grant| runtime.subagent_tools.create_web_proxy_tool(grant));
    let mcp_read_tools = match grant.as_ref() {
        Some(grant) => {
            let scopes = grant.authority().capabilities.mcp.clone();
            let tools = &runtime.subagent_tools;
            tools.build_child_mcp_read_tools(grant, scopes, run_cancel_token.clone()).await.unwrap_or_default()
        }
        None => Vec::new(),
    };
    let mcp_mutation_broker: Option<SubagentMcpMutationBrokerV2> = grant.as_ref().and_then(|grant| {
        let approval = runtime.subagent_tools.mcp_mutation_approval_callback(snap.generation_id.clone());
        runtime
            .subagent_tools
            .create_mcp_mutation_broker(
                grant,
                snap.child_id.clone(),
                label.clone(),
                Vec::new(),
                approval,
                Some(run_cancel_token.clone()),
            )
            .ok()
    });
    if role == SubagentRole::Implementer && workspace_root.is_some() {
        let (write_descs, _) = runtime.subagent_tools.create_workspace_write_tools(true);
        for desc in write_descs {
            tools.push(Tool {
                name: desc.name.to_owned(),
                description: desc.description.to_owned(),
                parameters: desc.parameters,
                constrained_sampling: None,
            });
        }
        let shell_desc = runtime.subagent_tools.create_shell_tool(true);
        tools.push(Tool {
            name: shell_desc.name.to_owned(),
            description: shell_desc.description.to_owned(),
            parameters: shell_desc.parameters,
            constrained_sampling: None,
        });
    }
    if let Some(ref web) = web_proxy_tool {
        tools.push(Tool {
            name: web.name.clone(),
            description: web.description.clone(),
            parameters: web.parameters.clone(),
            constrained_sampling: None,
        });
    }
    for mcp_tool in &mcp_read_tools {
        tools.push(Tool {
            name: mcp_tool.name.clone(),
            description: mcp_tool.description.clone(),
            parameters: Value::Object(mcp_tool.parameters.clone()),
            constrained_sampling: None,
        });
    }
    let mut changed_files: Vec<String> = Vec::new();
    if let Some(ref schema) = output_schema {
        tools.push(child_submit_result_tool(schema));
    }

    let system_prompt = subagent_role_system_prompt(
        role,
        &SubagentRolePromptAuthority {
            workspace_read: !coding_specs.is_empty(),
            structured_output_required: output_schema.is_some(),
            custom_agent,
            ..SubagentRolePromptAuthority::default()
        },
    );

    let mut accumulated = String::new();
    let mut submitted_result: Option<Value> = None;
    let mut final_state = SubagentRunStateV2::Completed;
    let mut final_error: Option<String> = None;

    // Up to 2 turns if the child invokes `submit_result` tool and then writes final text.
    for _turn in 0..2 {
        if cancel.load(Ordering::SeqCst) {
            final_state = SubagentRunStateV2::Stopped;
            break;
        }
        let Some(pi_runtime) = runtime.pi_runtime.get() else {
            final_state = SubagentRunStateV2::Failed;
            final_error = Some("Model runtime is not ready.".to_owned());
            break;
        };
        let stream_res = crate::subagent_inference::stream_helper_call(
            &pi_runtime,
            &provider_id,
            &model_id,
            None,
            system_prompt.clone(),
            messages.clone(),
            tools.clone(),
        );
        let (mut stream, abort) = match stream_res {
            Ok(pair) => pair,
            Err(err) => {
                final_state = SubagentRunStateV2::Failed;
                final_error = Some(err);
                break;
            }
        };

        let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel::<AssistantMessageEvent>();
        let cancel_bg = Arc::clone(&cancel);
        let abort_bg = abort.clone();
        let reader_handle = tokio::task::spawn_blocking(move || {
            let poll = std::time::Duration::from_millis(25);
            loop {
                if cancel_bg.load(Ordering::SeqCst) {
                    abort_bg.abort();
                    break;
                }
                let ev = match stream.next_event_timeout(poll) {
                    Ok(Some(ev)) => ev,
                    Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                };
                if ev_tx.send(ev).is_err() {
                    abort_bg.abort();
                    break;
                }
            }
        });

        let mut tool_calls: Vec<(String, String, Value)> = Vec::new();
        let mut assistant_msg: Option<AssistantMessage> = None;

        while let Some(ev) = ev_rx.recv().await {
            if cancel.load(Ordering::SeqCst) {
                abort.abort();
                final_state = SubagentRunStateV2::Stopped;
                break;
            }
            match ev {
                AssistantMessageEvent::TextDelta { delta, .. } => {
                    accumulated.push_str(&delta);
                    let now = runtime.subagent_tools.now_ms();
                    snap.revision += 1;
                    snap.updated_at = now;
                    snap.latest_text = Some(accumulated.clone());
                    runtime.emit_snapshot(&chat_id, SubagentRunSnapshot::V2(Box::new(snap.clone())));

                    let base_rev = transcript.revision;
                    transcript.revision += 1;
                    let msg_entry = SubagentTranscriptEntry::Message {
                        text: accumulated.clone(),
                        steps: Vec::new(),
                        started_at: started_at as f64,
                        finished_at: None,
                    };
                    if let Some(slot) = transcript.entries.get_mut(1) {
                        *slot = msg_entry.clone();
                    }
                    runtime.emit_transcript_update(
                        &chat_id,
                        SubagentTranscriptUpdateV1 {
                            version: 1,
                            run_id: run_id.clone(),
                            base_revision: base_rev,
                            revision: transcript.revision,
                            trimmed: false,
                            entry_count: transcript.entries.len(),
                            changes: vec![SubagentTranscriptChange { index: 1, entry: msg_entry }],
                        },
                    );
                }
                AssistantMessageEvent::Done { message, .. } => {
                    // TS strict response-model verification (supervisor workflow path passes
                    // `responseModelVerification` to `runSubagentChild`): a mismatched turn fails the
                    // child before any of its tool calls run.
                    if let Some(policy) = crate::subagent_model_policy::live_response_model_verification(
                        &runtime.subagent_tools,
                        &provider_id,
                        &model_id,
                    ) && let aiden_subagents::model_selection::SubagentResponseModelVerification::Failed {
                        message: reason,
                        ..
                    } = aiden_subagents::model_selection::verify_subagent_response_model(
                        &policy.expected_provider_id,
                        &policy.expected_model_id,
                        Some(message.model.as_str()),
                        policy.aliases.as_ref(),
                    ) {
                        abort.abort();
                        final_state = SubagentRunStateV2::Failed;
                        final_error = Some(reason);
                        break;
                    }
                    for block in &message.content {
                        if let Content::ToolCall(tc) = block {
                            tool_calls.push((tc.id.clone(), tc.name.clone(), Value::Object(tc.arguments.clone())));
                        } else if let Content::Text(t) = block
                            && accumulated.is_empty()
                            && !t.text.is_empty()
                        {
                            accumulated.push_str(&t.text);
                        }
                    }
                    assistant_msg = Some(message);
                }
                AssistantMessageEvent::Error { error, .. } => {
                    if cancel.load(Ordering::SeqCst) {
                        final_state = SubagentRunStateV2::Stopped;
                    } else {
                        final_state = SubagentRunStateV2::Failed;
                        final_error = error.error_message.or_else(|| Some("Subagent request failed.".to_owned()));
                    }
                }
                _ => {}
            }
        }
        drop(reader_handle.await);

        if final_state != SubagentRunStateV2::Completed || tool_calls.is_empty() {
            if let Some(msg) = assistant_msg {
                messages.push(Message::Assistant(msg));
            }
            break;
        }

        if let Some(msg) = assistant_msg {
            messages.push(Message::Assistant(msg));
        }
        snap.tools += tool_calls.len() as u32;
        for (call_id, name, args) in tool_calls {
            let (reply, is_error) = if name == "submit_result" {
                let res = args.get("result").cloned().unwrap_or(args.clone());
                submitted_result = Some(res);
                ("Result recorded.".to_owned(), false)
            } else if matches!(name.as_str(), SUBAGENT_WRITE_FILE_TOOL_NAME | SUBAGENT_EDIT_FILE_TOOL_NAME)
                && let Some(ref broker) = write_broker
            {
                if let Some(blocked) = broker
                    .before_tool_call(
                        WorkspaceWriteBeforeToolCallContext {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            args: args.clone(),
                        },
                        Some(&run_cancel_token),
                    )
                    .await
                {
                    (blocked.reason, true)
                } else {
                    let path = args.get("path").and_then(Value::as_str);
                    let kept = match (&code_check, path) {
                        (Some(check), Some(path)) => check.pass.snapshot_before_edit(path).await,
                        _ => false,
                    };
                    match broker
                        .execute(WorkspaceWriteExecuteInput {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            arguments: args.clone(),
                            signal: Some(run_cancel_token.clone()),
                        })
                        .await
                    {
                        Ok(res) => {
                            if let Some(path) = path
                                && !changed_files.iter().any(|p| p == path)
                            {
                                changed_files.push(path.to_owned());
                            }
                            (res.text, false)
                        }
                        Err(err) => {
                            if let (true, Some(check), Some(path)) = (kept, &code_check, path) {
                                check.pass.forget_snapshot(path);
                            }
                            (err, true)
                        }
                    }
                }
            } else if name == SUBAGENT_RUN_COMMAND_TOOL_NAME
                && let Some(ref broker) = shell_broker
            {
                if let Some(blocked) = broker
                    .before_tool_call(
                        ShellBeforeToolCallContext {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            arguments: args.clone(),
                        },
                        Some(&run_cancel_token),
                    )
                    .await
                {
                    (blocked.reason, true)
                } else {
                    match broker
                        .execute(ShellExecuteInput {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            arguments: args.clone(),
                            signal: Some(run_cancel_token.clone()),
                        })
                        .await
                    {
                        Ok(res) => (res.text, res.is_error),
                        Err(err) => (err, true),
                    }
                }
            } else if let Some(ref web) = web_proxy_tool
                && name == web.name
            {
                match web.execute(&args, Some(&run_cancel_token)).await {
                    Ok(text) => (text, false),
                    Err(err) => (err, true),
                }
            } else if let Some(mcp_tool) = mcp_read_tools.iter().find(|t| t.name == name) {
                match mcp_tool.execute(&args, Some(&run_cancel_token)).await {
                    Ok(text) => (text, false),
                    Err(err) => (err.message, true),
                }
            } else if let Some(ref broker) = mcp_mutation_broker
                && name.starts_with("mcp_")
            {
                if let Some(blocked) = broker
                    .before_tool_call(
                        McpMutationBeforeToolCallContext {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            args: args.clone(),
                        },
                        Some(&run_cancel_token),
                    )
                    .await
                {
                    (blocked.reason, true)
                } else {
                    match broker
                        .execute(McpMutationExecuteInput {
                            tool_call_id: call_id.clone(),
                            tool_name: name.clone(),
                            arguments: args.clone(),
                            signal: Some(run_cancel_token.clone()),
                        })
                        .await
                    {
                        Ok(res) => (res, false),
                        Err(err) => (err, true),
                    }
                }
            } else if let Some(spec) = coding_specs.iter().find(|s| s.name == name).cloned() {
                let call = ToolCall::new(call_id.clone(), args);
                match tokio::task::spawn_blocking(move || (spec.execute)(&call, None)).await {
                    Ok(Ok(res)) => {
                        let body = res.content.into_iter().map(|ToolContent::Text(t)| t).collect::<Vec<_>>().join("\n");
                        (body, false)
                    }
                    Ok(Err(err)) => (err.message, true),
                    Err(_) => ("Tool execution failed.".to_owned(), true),
                }
            } else {
                (format!("Tool `{name}` is not available to this subagent."), true)
            };
            messages.push(Message::ToolResult(ToolResultMessage {
                tool_call_id: call_id,
                tool_name: name,
                content: vec![Content::text(reply)],
                details: None,
                is_error,
                timestamp: runtime.subagent_tools.now_ms() as f64,
            }));
        }
    }

    run_cancel_token.cancel();
    if let Some(broker) = write_broker {
        broker.shutdown().await;
    }
    if let Some(broker) = shell_broker {
        broker.shutdown().await;
    }
    if let Some(broker) = mcp_mutation_broker {
        broker.shutdown().await;
    }

    runtime.cancels.lock().unwrap_or_else(PoisonError::into_inner).remove(&run_id);
    let mut lsp = aiden_subagents::child_runtime::SubagentLspBlockers::default();
    if final_state == SubagentRunStateV2::Completed {
        if let Some(check) = code_check.filter(|_| !changed_files.is_empty()) {
            let left = check.deadline.saturating_duration_since(tokio::time::Instant::now());
            if !left.is_zero() {
                lsp = check.pass.check(changed_files.clone(), check.signal.clone(), left).await.unwrap_or_default();
            }
            if check.signal.is_cancelled() {
                final_state = SubagentRunStateV2::Stopped;
            }
        }
        if role == SubagentRole::Implementer
            && let Some(ref root) = workspace_root
        {
            let wd_ctrl = runtime.subagent_tools.create_watchdog_controller(
                root.clone(),
                true,
                Arc::new(|_, _, _, _, _, _, _| {
                    Box::pin(async {
                        SubagentWatchdogCallOutcome::Unavailable {
                            reason: "Watchdog model invocation requires a configured watchdog model.".to_owned(),
                        }
                    })
                }),
            );
            if wd_ctrl.enabled {
                let eval = runtime
                    .subagent_tools
                    .evaluate_child_watchdog_boundary(
                        &wd_ctrl,
                        changed_files.clone(),
                        lsp.lines.clone(),
                        accumulated.clone(),
                        None,
                    )
                    .await;
                snap.watchdog_status = eval.watchdog_status.map(|s| match s {
                    ToolWatchdogStatus::Passed => aiden_subagents::wire::SubagentWatchdogStatus::Passed,
                    ToolWatchdogStatus::Concern => aiden_subagents::wire::SubagentWatchdogStatus::Concern,
                    ToolWatchdogStatus::Blocked => aiden_subagents::wire::SubagentWatchdogStatus::Blocked,
                    ToolWatchdogStatus::Unavailable => aiden_subagents::wire::SubagentWatchdogStatus::Unavailable,
                });
            }
        }
        runtime.histories.lock().unwrap_or_else(PoisonError::into_inner).insert(run_id.clone(), messages);
    }

    let finished_at = runtime.subagent_tools.now_ms();
    snap.revision += 1;
    snap.state = final_state;
    snap.activity = None;
    snap.updated_at = finished_at;
    snap.finished_at = Some(finished_at);
    if !accumulated.is_empty() {
        snap.terminal_markdown = Some(accumulated.clone());
        snap.latest_text = Some(accumulated.clone());
    }
    snap.error = final_error;
    if let Some(ref mut wf) = snap.workflow
        && wf.lane_status == SubagentWorkflowLaneStatus::Running
    {
        wf.lane_status = match final_state {
            SubagentRunStateV2::Completed => SubagentWorkflowLaneStatus::Completed,
            SubagentRunStateV2::Failed | SubagentRunStateV2::TimedOut => SubagentWorkflowLaneStatus::Failed,
            _ => SubagentWorkflowLaneStatus::Skipped,
        };
    }

    transcript.revision += 1;
    if let Some(slot) = transcript.entries.get_mut(1) {
        *slot = SubagentTranscriptEntry::Message {
            text: accumulated.clone(),
            steps: Vec::new(),
            started_at: started_at as f64,
            finished_at: Some(finished_at as f64),
        };
    }

    if snap.workflow.is_some() {
        runtime
            .settling_stage_terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(snap.run_id.clone(), (chat_id.clone(), snap));
    } else {
        runtime.emit_snapshot(&chat_id, SubagentRunSnapshot::V2(Box::new(snap)));
    }
    runtime.emit_transcript(&chat_id, transcript);
    if execution == SubagentExecutionModeV2::Background {
        runtime.ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::BackgroundCountChanged {
            chat_id: chat_id.clone(),
        })));
    }

    ChildRunOutcome { label, role, state: final_state, text: accumulated, submitted_result, lsp }
}

#[async_trait]
impl AgentTool for DesktopSubagentTool {
    fn name(&self) -> &str {
        "subagent"
    }

    fn label(&self) -> &str {
        "Subagent"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let params = Value::Object(arguments);
        let action = params.get("action").and_then(Value::as_str);
        if action == Some("list") {
            // `subagentToolInventory(mcp, mcpMutations, modelOptions, customAgents)`: the live
            // inventories the description no longer carries; nothing launches.
            let wire = serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(&params))
                .unwrap_or_else(|_| serde_json::json!({ "action": "list" }));
            let listed = self.declaration.execute(tool_call_id, wire).await.map_err(ToolFailure)?;
            return Ok(AgentToolResult { content: vec![Content::text(listed)], ..AgentToolResult::default() });
        }

        if action == Some("list_workflows") {
            return Ok(self.list_workflows_result());
        }
        if action == Some("validate_workflow") {
            return self.validate_workflow_result(params.get("workflow").cloned().unwrap_or(Value::Null));
        }
        if matches!(action, Some("run_pipeline" | "run_workflow" | "resume_workflow")) {
            return self.execute_workflow_action(action.unwrap_or_default(), &params, &signal).await;
        }

        // Task batches (`tasks`, foreground or background) run through the generation's
        // `SubagentSupervisor`: TS request parsing, launch/tree budgets, per-run V2 authority,
        // role system prompt, turn/output limits and authority-assembled child tools.
        let is_background = params.get("execution").and_then(Value::as_str) == Some("background")
            || (params.get("execution").is_none()
                && !params
                    .get("tasks")
                    .and_then(Value::as_array)
                    .is_some_and(|t| !t.is_empty() && t.iter().all(|t| t.get("previousRunId").is_some())));
        let rt = Arc::clone(&self.runtime);
        let chat_id = self.chat_id.clone();
        let workspace_id = self.workspace_id.clone();
        let workspace_root = self.workspace_root.clone();
        let generation_id = self.generation_id.clone();
        let parent_signal = tokio_util::sync::CancellationToken::new();
        let settled = tokio_util::sync::CancellationToken::new();
        if !is_background {
            // Stopping the parent reply stops its foreground helpers (TS parent abort signal).
            let token = parent_signal.clone();
            let settled = settled.clone();
            let signal = signal.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = signal.cancelled() => token.cancel(),
                    () = settled.cancelled() => {}
                }
            });
        }
        let batch_handle = tokio::spawn(async move {
            let result = supervisor_bridge::execute_supervised(
                &rt,
                &chat_id,
                &workspace_id,
                workspace_root,
                &generation_id,
                &params,
                Some(parent_signal),
            )
            .await;
            settled.cancel();
            result
        });
        if is_background {
            let text = batch_handle
                .await
                .unwrap_or_else(|_| Err("The helper batch ended before it could start.".to_owned()))
                .map_err(ToolFailure)?;
            return Ok(AgentToolResult { content: vec![Content::text(text)], ..AgentToolResult::default() });
        }
        // Foreground errors reach the model as the tool's text, like a settled batch report.
        let batch_handle = tokio::spawn(async move {
            batch_handle
                .await
                .unwrap_or_else(|_| Err("The helper batch ended before it could return its findings.".to_owned()))
                .unwrap_or_else(|err| err)
        });

        // Foreground execution: if the person steers the parent
        // while helpers are still working, yield early with the deferred report parked for
        // `TurnContinuationHook::finish_turn` + `transform_context` (`SubagentChatBatch`).
        let batch_coord = self.runtime.batch_for_chat(&self.chat_id);
        let notified = batch_coord.steer_notify.notified();
        tokio::pin!(notified);
        let mut batch_handle = batch_handle;
        let output_text = if batch_coord.steer_pending.swap(false, Ordering::SeqCst) {
            batch_coord.deferred.lock().await.push(DeferredBatchReport {
                tool_call_id: tool_call_id.to_owned(),
                handle: Some(batch_handle),
                result: None,
                delivered: false,
            });
            "The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer.".to_owned()
        } else {
            tokio::select! {
                res = &mut batch_handle => {
                    res.unwrap_or_else(|_| "The helper batch ended before it could return its findings.".to_owned())
                }
                () = &mut notified => {
                    batch_coord.steer_pending.store(false, Ordering::SeqCst);
                    batch_coord.deferred.lock().await.push(DeferredBatchReport {
                        tool_call_id: tool_call_id.to_owned(),
                        handle: Some(batch_handle),
                        result: None,
                        delivered: false,
                    });
                    "The helpers are still working. Respond to the new chat message. Their findings will arrive automatically for one combined answer.".to_owned()
                }
            }
        };

        Ok(AgentToolResult { content: vec![Content::text(output_text)], ..AgentToolResult::default() })
    }
}

#[async_trait]
impl aiden_chat_orchestration::service::TurnContinuationHook for DesktopSubagentRuntime {
    async fn finish_turn(
        &self,
        chat_id: &str,
        turn: &aiden_agent_core::CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<aiden_agent_core::TurnAction>, aiden_agent_core::AgentError> {
        if !turn.tool_results.is_empty()
            || matches!(turn.message.stop_reason, aiden_pi_ai::StopReason::Error | aiden_pi_ai::StopReason::Aborted)
        {
            return Ok(None);
        }
        let batch = self.batch_for_chat(chat_id);
        let pending_handle = {
            let mut list = batch.deferred.lock().await;
            let Some(item) = list.iter_mut().find(|r| !r.delivered && r.result.is_none() && r.handle.is_some()) else {
                let has_ready = list.iter().any(|r| !r.delivered && r.result.is_some());
                return Ok(has_ready.then_some(aiden_agent_core::TurnAction::Continue));
            };
            (item.tool_call_id.clone(), item.handle.take())
        };
        let (call_id, Some(handle)) = pending_handle else {
            return Ok(None);
        };
        let settled = tokio::select! {
            res = handle => res.unwrap_or_else(|_| "The helper batch ended before it could return its findings.".to_owned()),
            () = signal.cancelled() => return Ok(None),
        };
        {
            let mut list = batch.deferred.lock().await;
            if let Some(item) = list.iter_mut().find(|r| r.tool_call_id == call_id) {
                item.result = Some(settled);
            }
        }
        Ok(Some(aiden_agent_core::TurnAction::Continue))
    }

    fn transform_context(
        &self,
        chat_id: &str,
        mut messages: Vec<aiden_agent_core::AgentMessage>,
    ) -> Vec<aiden_agent_core::AgentMessage> {
        let batch = self.batch_for_chat(chat_id);
        let Ok(mut list) = batch.deferred.try_lock() else {
            return messages;
        };
        if !list.iter().any(|r| !r.delivered && r.result.is_some()) {
            return messages;
        }
        for msg in &mut messages {
            if let aiden_agent_core::AgentMessage::ToolResult(tr) = msg
                && tr.tool_name == "subagent"
                && let Some(report) =
                    list.iter_mut().find(|r| !r.delivered && r.tool_call_id == tr.tool_call_id && r.result.is_some())
                && let Some(text) = report.result.clone()
            {
                tr.content = vec![Content::text(text)];
                report.delivered = true;
            }
        }
        messages
    }
}

impl DesktopSubagentTool {
    /// `run_pipeline` / `run_workflow` / `resume_workflow` through the turn's
    /// `WorkflowSupervisor` (TS `supervisor.runPipeline` / `runWorkflow` / `resumeWorkflow`).
    async fn execute_workflow_action(
        &self,
        action: &str,
        params: &Value,
        signal: &CancelSignal,
    ) -> Result<AgentToolResult, ToolFailure> {
        let parent_signal = tokio_util::sync::CancellationToken::new();
        let settled = tokio_util::sync::CancellationToken::new();
        {
            // Stopping the parent reply stops its workflow (TS parent abort signal).
            let token = parent_signal.clone();
            let settled = settled.clone();
            let signal = signal.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = signal.cancelled() => token.cancel(),
                    () = settled.cancelled() => {}
                }
            });
        }
        let scope = workflow_bridge::WorkflowScope {
            chat_id: self.chat_id.clone(),
            workspace_id: self.workspace_id.clone(),
            workspace_root: self.workspace_root.clone(),
            generation_id: self.generation_id.clone(),
            provider_id: self.provider_id.clone(),
            model_id: self.model_id.clone(),
        };
        let result = match action {
            "run_pipeline" => {
                let pipeline = params.get("pipeline").cloned().unwrap_or(Value::Null);
                workflow_bridge::run_pipeline(&self.runtime, scope, &pipeline, Some(parent_signal)).await
            }
            "run_workflow" => {
                let workflow = params.get("workflow").cloned().unwrap_or(Value::Null);
                workflow_bridge::run_workflow(&self.runtime, scope, &workflow, Some(parent_signal)).await
            }
            _ => workflow_bridge::resume_workflow(&self.runtime, scope, params, Some(parent_signal)).await,
        };
        settled.cancel();
        let text = result.map_err(ToolFailure)?;
        Ok(AgentToolResult { content: vec![Content::text(text)], ..AgentToolResult::default() })
    }

    fn list_workflows_result(&self) -> AgentToolResult {
        let entries = self.runtime.subagent_tools.list_workflow_resources(self.workspace_root.as_deref());
        let items: Vec<Value> = entries
            .into_iter()
            .map(|e| {
                aiden_json::json!({
                    "name": e.name,
                    "source": e.source,
                    "description": e.description,
                    "digest": e.digest,
                    "hostAllowed": e.host_allowed,
                })
            })
            .collect();
        AgentToolResult {
            content: vec![Content::text(aiden_json::to_string(&aiden_json::json!({
                "status": "listed",
                "workflows": items,
            })))],
            ..AgentToolResult::default()
        }
    }

    fn validate_workflow_result(&self, workflow_val: Value) -> Result<AgentToolResult, ToolFailure> {
        let res = self
            .runtime
            .subagent_tools
            .validate_workflow(
                &workflow_val,
                &ParseWorkflowScriptRequestOptions::default(),
                self.workspace_root.as_ref(),
                Some(self.workspace_root.is_some()),
            )
            .map_err(ToolFailure)?;
        let out = aiden_json::json!({
            "valid": res.valid,
            "source": res.source,
            "resourceName": res.resource_name,
            "digest": res.digest,
            "usesChildCall": res.uses_child_call,
            "usesHostCall": res.uses_host_call,
            "hostAllowed": res.host_allowed,
            "errorCode": res.error_code,
            "error": res.error,
        });
        Ok(AgentToolResult { content: vec![Content::text(aiden_json::to_string(&out))], ..AgentToolResult::default() })
    }
}

fn build_v2_native_manifest(
    snap: &SubagentRunSnapshotV2,
    workspace_read: bool,
    workspace_write: bool,
    shell: bool,
) -> SubagentPrivateRunManifestV2 {
    let authority = SubagentAuthorityV2 {
        version: 2,
        grant_id: format!("grant-{}", snap.run_id),
        tree_root_id: snap.group_id.clone(),
        run_id: snap.run_id.clone(),
        parent_run_id: snap.parent_run_id.clone(),
        depth: snap.depth,
        authority_revision: snap.authority_revision,
        generation_id: snap.generation_id.clone(),
        chat_id: snap.chat_id.clone(),
        workspace_id: snap.workspace_id.clone(),
        workspace_revision: "1".to_owned(),
        owner_document_id: snap.chat_id.clone(),
        provider_fingerprint: snap.provider_id.clone().unwrap_or_else(|| "unknown".to_owned()),
        model_fingerprint: snap.model_id.clone(),
        context_revision: "1".to_owned(),
        execution: snap.execution,
        context: snap.context,
        thinking_level: snap.thinking_level.clone().unwrap_or_else(|| "off".to_owned()),
        capabilities: SubagentCapabilitySetV2 { workspace_read, workspace_write, shell, ..Default::default() },
        budgets: SubagentBudgetV2 {
            deadline_ms: 120_000,
            max_turns: 8,
            max_tool_calls: 32,
            max_output_chars: 32_000,
            max_tokens: 200_000,
            max_launches: 16,
            max_depth: 1,
            max_active: 4,
            max_queued: 8,
            max_network_operations: 8,
        },
        expires_at: snap.started_at + 300_000,
    };
    SubagentPrivateRunManifestV2::v2_native(
        snap.run_id.clone(),
        snap.generation_id.clone(),
        snap.child_id.clone(),
        snap.chat_id.clone(),
        snap.workspace_id.clone(),
        snap.task_preview.clone(),
        authority,
    )
}

fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

// ── App methods for Subagents ──

impl App {
    /// Whether the Subagents capability is on (`AIDEN_SUBAGENTS_ENABLED != "0"`).
    pub fn subagents_enabled(&self) -> bool {
        self.env.env_snapshot.get(SUBAGENTS_FEATURE_FLAG) != Some("0")
    }

    /// Handles a background `SubagentsEvent` on the UI thread.
    pub fn handle_subagents_event(&mut self, event: SubagentsEvent) {
        match event {
            SubagentsEvent::Snapshot { chat_id, snapshot } => {
                // NOTE O-subui7: runs that streamed in this session (`displayedLiveSubagents`),
                // as opposed to runs restored from history, are what the live announcer reads.
                let run_id = snapshot_fields(&snapshot).run_id.to_owned();
                if self.subagents_ui.upsert_snapshot(&chat_id, snapshot) {
                    self.subagents_ui.streamed_runs.entry(chat_id.clone()).or_default().insert(run_id);
                }
                self.sync_subagents_transcript_snapshot();
                self.sync_subagents_pill_for_open_chat();
                self.sync_sidebar_working_for_chat(&chat_id);
            }
            SubagentsEvent::TranscriptUpdate { chat_id, update } => {
                if self.open_chat_id() == Some(chat_id.as_str()) {
                    // `useGenerationStream`: a helper's live conversation rides its generation's
                    // stream (`projection.subagentTranscripts`), which the helper chat reads
                    // (`syncLive`). A background helper whose generation ended folds alone.
                    match crate::turns::fold_subagent_transcript_into_stream(
                        &mut self.turns,
                        &chat_id,
                        &update,
                        self.env.clock.as_ref(),
                    ) {
                        Some(live) => self.subagents_ui.helper_store.sync_live(&chat_id, Arc::new(live)),
                        None => self.subagents_ui.helper_store.apply_live_update(&chat_id, update),
                    }
                }
            }
            SubagentsEvent::SavedTranscript { chat_id, transcript } => {
                if self.open_chat_id() == Some(chat_id.as_str()) {
                    self.subagents_ui.helper_store.remember_saved(&chat_id, transcript);
                }
            }
            SubagentsEvent::ContextUsage { payload, .. } => {
                self.subagents_ui.context_usage.apply(&payload);
            }
            SubagentsEvent::TranscriptRead { ticket, result } => {
                crate::subagent_transcript_reads::answer(self, ticket, result);
                crate::subagent_transcript_reads::tick(self);
            }
            SubagentsEvent::BackgroundCountChanged { chat_id } => {
                self.reload_chats();
                self.sync_sidebar_working_for_chat(&chat_id);
            }
            SubagentsEvent::OpenRun { chat_id, run_id } => self.open_subagent_for_chat(&chat_id, &run_id),
            SubagentsEvent::PanelResume(event) => crate::subagent_panel_resume::handle(self, event),
            SubagentsEvent::DetailRead(answer) => crate::subagent_detail_reads::answer(self, *answer),
            SubagentsEvent::HelperSettled(settled) => match settled {
                HelperSettled::Stop { owner_key, run_id, result } => {
                    if let Err(err) = result {
                        let failure = aiden_transcript_core::subagent_stop_pending::fail_subagent_stop_pending(
                            &self.subagents_ui.stop_state,
                            &owner_key,
                            &run_id,
                            &err,
                        );
                        if failure.accepted {
                            self.subagents_ui.commit_stop_state(failure.state);
                        }
                    }
                }
                HelperSettled::Steer { surface, run_id, result } => {
                    self.helper_chat_ui_mut(surface).steer_settled(&run_id, result);
                }
                HelperSettled::Action { surface, run_id, result } => {
                    self.helper_chat_ui_mut(surface).action_settled(&run_id, result);
                }
                HelperSettled::Diff { surface, run_id, result } => {
                    self.helper_chat_ui_mut(surface).diff_settled(&run_id, result);
                }
                HelperSettled::Escalation { surface, escalation_id, result } => {
                    // `answerSubagentEscalation`: an answered or no-longer-waiting question leaves
                    // the list; a question that stopped waiting says so on its card.
                    let result = match result {
                        Ok(true) => Ok(()),
                        Ok(false) => Err("This helper question is no longer waiting for a reply.".to_owned()),
                        Err(error) => Err(error),
                    };
                    if result.as_ref().map_or_else(
                        |error| error == "This helper question is no longer waiting for a reply.",
                        |()| true,
                    ) {
                        self.subagents_ui.escalations.retain(|e| e.escalation_id != escalation_id);
                    }
                    self.helper_chat_ui_mut(surface).escalation_settled(&escalation_id, result);
                }
            },
        }
    }

    /// Keeps the sidebar row's `Working` indicator synchronized with live turns and
    /// active background subagents for `chat_id`.
    fn sync_sidebar_working_for_chat(&mut self, chat_id: &str) {
        let working = self.turns.live.contains_key(chat_id) || self.subagents_ui.has_active_background_run(chat_id);
        if let Some(chat) = self.sidebar.chats.iter_mut().find(|c| c.id == chat_id) {
            if working {
                chat.state = aiden_shared::chat_row_state::ChatRowState::Working;
            } else if chat.state == aiden_shared::chat_row_state::ChatRowState::Working {
                chat.state = aiden_shared::chat_row_state::ChatRowState::Idle;
            }
        }
    }

    /// Synchronizes Environment Subagents panel ownership with the currently open chat,
    /// releasing any departing chat synchronously before paint.
    pub fn sync_subagents_owner(&mut self) {
        let next_chat_id = self.open_chat_id().map(str::to_owned);
        if let Some((prev_chat, prev_ws)) = self.subagents_ui.owner.clone()
            && next_chat_id.as_deref() != Some(prev_chat.as_str())
        {
            self.subagents_ui.release_subagents(&prev_chat, &prev_ws);
        }
        if let Some(chat_id) = next_chat_id
            && self.subagents_ui.owner.as_ref().map(|(c, _)| c.as_str()) != Some(chat_id.as_str())
        {
            let next_ws_id = self
                .services
                .chats
                .get_meta(&chat_id)
                .ok()
                .flatten()
                .and_then(|m| m.get("workspaceId").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| aiden_chats::DEFAULT_WORKSPACE_ID.to_owned());
            self.subagents_ui.claim_owner(&chat_id, &next_ws_id);
            self.follow_subagent_link(&chat_id);
        }
    }

    /// Opens `run_id` in its own chat (`openSubagentForChat`): a notification can name a run in a
    /// chat that is not in front, and a run whose saved state is not read yet.
    pub fn open_subagent_for_chat(&mut self, chat_id: &str, run_id: &str) {
        if !self.subagents_enabled() {
            return;
        }
        self.subagents_ui.pending_link = Some((chat_id.to_owned(), run_id.to_owned()));
        if self.open_chat_id() == Some(chat_id) {
            self.follow_subagent_link(chat_id);
        } else {
            self.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.to_owned() });
        }
    }

    /// `chat_id` came to the front: its pending run opens, and one for another chat is dropped.
    fn follow_subagent_link(&mut self, chat_id: &str) {
        if let Some((chat, run_id)) = self.subagents_ui.pending_link.take()
            && chat == chat_id
        {
            self.present_subagents_panel(Some(&run_id), None);
        }
    }

    /// Syncs `TranscriptSnapshot` subagent fields from `self.subagents_ui`.
    pub fn sync_subagents_transcript_snapshot(&mut self) {
        let enabled = self.subagents_enabled();
        let (next_live, next_bg) = if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            let live_gen = self.turns.live.get(&chat_id).and_then(|l| l.stream_id.clone());
            let all_live = self.subagents_ui.live_for_chat(&chat_id);
            let live = if let Some(ref gen_id) = live_gen {
                all_live.iter().filter(|s| snapshot_fields(s).generation_id == gen_id).cloned().collect()
            } else {
                Vec::new()
            };
            let bg = self.subagents_ui.background_for_chat(&chat_id);
            (live, bg)
        } else {
            (Vec::new(), Vec::new())
        };
        if self.transcript.subagents_enabled != enabled
            || self.transcript.live_subagents != next_live
            || self.transcript.background_subagents != next_bg
        {
            self.transcript.subagents_enabled = enabled;
            self.transcript.live_subagents = next_live;
            self.transcript.background_subagents = next_bg;
            self.bump_transcript_find_rev();
        }
    }

    /// Returns deduplicated `SubagentRunView`s for the currently open chat.
    pub fn open_chat_subagent_views(&self) -> Vec<SubagentRunView> {
        let Some(chat_id) = self.open_chat_id() else {
            return Vec::new();
        };
        // `visibleSubagentReferences`: stored references stay on disk but are invisible while disabled.
        let references: Vec<SubagentReferenceMessage> =
            aiden_transcript_core::subagent_stop_pending::visible_subagent_references(
                &self.transcript.messages,
                self.subagents_enabled(),
            );
        build_subagent_run_views_from_references(
            chat_id,
            &references,
            self.subagents_ui.validated_for_chat(chat_id).iter().map(SubagentSnapshotArg::Validated),
            None,
        )
    }

    /// Syncs the composer pill controller with the open chat's subagent views.
    pub fn sync_subagents_pill_for_open_chat(&mut self) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        let views = self.open_chat_subagent_views();
        let enabled = self.subagents_enabled();
        self.quick_view.subagents_enabled = enabled;
        self.quick_view.subagent_run_count = views.len();
        let model = self.subagents_ui.pill_controller.sync(&chat_id, Some(&views), enabled);
        // `chat-pane.tsx`: the tray closes once there is no batch to present.
        if model.is_none() {
            self.subagents_ui.pill_ui.open = false;
        }
        // A finished batch's summary is for someone who scrolled away; once its card is back on
        // screen it has been seen (`subagentBatchSettled && subagentCardOnScreen && !trayOpen`).
        if let Some(m) = model
            && m.active_count == 0
            && m.attention.is_none()
            && self.subagent_card_on_screen(&m)
            && !self.subagents_ui.pill_ui.open
        {
            let ids: Vec<String> = m.runs.iter().map(|r| r.run_id.clone()).collect();
            self.subagents_ui.pill_controller.dismiss(&chat_id, &ids);
        }
    }

    /// Whether any transcript card of the pill's batch is on screen (`useSubagentGroupOnScreen`
    /// over the batch's generation ids), as the card's `on_visible` reports it.
    pub fn subagent_card_on_screen(&self, model: &aiden_transcript_core::subagent_view::SubagentPillModel) -> bool {
        self.transcript_ui.is_any_subagent_group_on_screen(model.runs.iter().map(|r| r.generation_id.as_str()))
    }

    /// Opens `#environment-subagents-panel` and focuses `run_id` (if given).
    pub fn open_subagents_panel(&mut self, run_id: Option<&str>, opener: Option<String>, tx: &mut Tx) {
        if self.subagents_enabled() {
            self.present_subagents_panel(run_id, opener);
            tx.focus(ENVIRONMENT_SUBAGENTS_PANEL_KEY, false);
        }
    }

    fn present_subagents_panel(&mut self, run_id: Option<&str>, opener: Option<String>) {
        if let Some(id) = run_id {
            self.subagents_ui.selected_run_id = Some(id.to_owned());
            self.subagents_ui.compact_detail = true;
            if let Some(saved) =
                self.services.subagents.transcripts.lock().unwrap_or_else(PoisonError::into_inner).get(id).cloned()
                && let Some(chat_id) = self.open_chat_id().map(str::to_owned)
            {
                self.subagents_ui.helper_store.remember_saved(&chat_id, saved);
            }
        } else {
            self.subagents_ui.compact_detail = false;
        }
        self.environment_ui.tools_open = true;
        self.environment_ui.select_tab(EnvironmentTab::Subagents);
        self.environment_ui.front_surface = crate::environment_ui::FrontSurface::Tools;
        if opener.is_some() {
            self.environment_ui.tools_opener = opener;
        }
        self.shell.docked_right_panel = self.environment_ui.is_docked(self.environment_container_width());
    }

    /// Inserts `"Follow up with <label> (<run_id>): "` into the open chat's composer and focuses it.
    pub fn follow_up_with_subagent(&mut self, run_id: &str, label: &str, tx: &mut Tx) {
        let prefix = format!("Follow up with {label} ({run_id}): ");
        let current = self.composer.edit.text.clone();
        if !current.contains(&prefix) {
            let next = if current.trim().is_empty() { prefix } else { format!("{prefix}{current}") };
            self.composer.edit = TextEdit::new(&next);
        }
        self.subagents_ui.helper_store.collapse(false);
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, tx.focus_visible());
    }

    /// Runs the focus moves and composer staging the helper-chat store queued
    /// (`requestAnimationFrame` focus in the React store maps to a focus after this rebuild).
    pub fn apply_helper_chat_effects(&mut self, tx: &mut Tx) {
        for effect in self.subagents_ui.helper_store.take_effects() {
            match effect {
                HelperChatEffect::FocusNow(key) => tx.focus(key, tx.focus_visible()),
                HelperChatEffect::FocusExpandOrComposerNextFrame { run_id } => {
                    // The side panel shows one helper's detail at a time: its Expand button is the
                    // only `[data-subagent-helper-expand]` on screen.
                    let panel: Vec<(String, String)> = self
                        .subagents_ui
                        .selected_run_id
                        .iter()
                        .filter(|_| self.environment_ui.active_tab == EnvironmentTab::Subagents)
                        .map(|rid| (HELPER_EXPAND_BTN_KEY.to_owned(), rid.clone()))
                        .collect();
                    if let Some(key) = resolve_collapse_focus(
                        run_id.as_deref(),
                        &panel,
                        Some(aiden_feature_composer::COMPOSER_INPUT_KEY),
                    ) {
                        tx.focus(key.to_owned(), tx.focus_visible());
                    }
                }
                HelperChatEffect::FocusMainWaitingNextFrame(kind) | HelperChatEffect::FocusMainWaitingNow(kind) => {
                    self.focus_main_waiting(kind, tx);
                }
                HelperChatEffect::Decide { .. } => {}
                HelperChatEffect::StageComposer { chat_id, text } => {
                    // `stageComposerText(chatId, text, { once: true })`.
                    if self.open_chat_id() == Some(chat_id.as_str()) {
                        let next = aiden_composer_core::draft_store::merge_staged_composer_text(
                            &self.composer.edit.text,
                            &text,
                            true,
                        );
                        if next != self.composer.edit.text {
                            self.composer.edit = TextEdit::new(&next);
                        }
                        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, tx.focus_visible());
                    }
                }
            }
        }
    }

    /// `focusMainChatWaiting(kind)`: the main chat's approval card, else its question, else the
    /// message box.
    fn focus_main_waiting(&self, kind: MainChatWaitingKind, tx: &mut Tx) {
        match kind {
            MainChatWaitingKind::Approval if self.approvals.pending.is_some() => {
                tx.focus(aiden_feature_approvals::CARD_KEY, tx.focus_visible());
                tx.scroll_into_view(aiden_feature_approvals::CARD_KEY);
            }
            _ => tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, tx.focus_visible()),
        }
    }

    /// Toggles the floating subagent tray via `Cmd+Shift+S` / `Ctrl+Shift+S`.
    pub fn toggle_subagents_tray(&mut self, tx: &mut Tx) {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return;
        };
        let views = self.open_chat_subagent_views();
        let Some(model) = self.subagents_ui.pill_controller.sync(&chat_id, Some(&views), self.subagents_enabled())
        else {
            return;
        };
        aiden_feature_composer::toggle_tray_from_shortcut(
            self,
            &model,
            Some(aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned()),
            tx,
        );
    }
}

// ── SubagentComposerPillHost for App ──

impl SubagentComposerPillHost for App {
    fn pill_model(&self) -> Option<SubagentPillModel> {
        if !self.subagents_enabled() {
            return None;
        }
        let chat_id = self.open_chat_id()?;
        let views = self.open_chat_subagent_views();
        let mut ctrl = self.subagents_ui.pill_controller.clone();
        ctrl.sync(chat_id, Some(&views), true)
    }

    fn pill_ui(&self) -> &SubagentPillUiState {
        &self.subagents_ui.pill_ui
    }

    fn pill_ui_mut(&mut self) -> &mut SubagentPillUiState {
        &mut self.subagents_ui.pill_ui
    }

    fn pill_now_ms(&self) -> i64 {
        self.now()
    }

    fn pill_stop_pending_run_ids(&self) -> BTreeSet<String> {
        self.subagents_ui.stop_pending.clone()
    }

    fn pill_stop_errors(&self) -> BTreeMap<String, String> {
        self.subagents_ui.stop_errors.clone()
    }

    fn pill_parent_idle(&self) -> bool {
        let Some(chat_id) = self.open_chat_id() else {
            return true;
        };
        !self.turns.live.contains_key(chat_id)
    }

    fn pill_return_focus_key(&self) -> Option<String> {
        Some(aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned())
    }

    /// `useShortcutBinding("subagents.toggleTray")`: the configured binding, none when unbound.
    fn pill_shortcut(&self) -> Option<String> {
        self.bindings().get(aiden_keymap::CommandId::SubagentsToggleTray).map(str::to_owned)
    }

    fn pill_is_macos(&self) -> bool {
        self.env.platform == aiden_core::Platform::MacOs
    }

    fn pill_open_run(&mut self, run_id: &str, return_to_key: &str, tx: &mut Tx) {
        self.open_subagents_panel(Some(run_id), Some(return_to_key.to_owned()), tx);
    }

    fn pill_open_panel(&mut self, return_to_key: &str, tx: &mut Tx) {
        self.open_subagents_panel(None, Some(return_to_key.to_owned()), tx);
    }

    fn pill_stop_run(&mut self, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let f = snapshot_fields(&run);
        let run_id = f.run_id.to_owned();
        let chat_id = f.chat_id.to_owned();
        let workspace_id = self
            .subagents_ui
            .owner
            .as_ref()
            .filter(|(owner_chat, _)| *owner_chat == chat_id)
            .map(|(_, ws)| ws.clone())
            .unwrap_or_else(|| f.workspace_id.to_owned());
        let owner_key = SubagentsUi::stop_owner_key(&chat_id, &workspace_id);
        // `beginSubagentStopPending`: owner-scoped and duplicate-safe.
        let begun = aiden_transcript_core::subagent_stop_pending::begin_subagent_stop_pending(
            &self.subagents_ui.stop_state,
            &owner_key,
            &run_id,
        );
        if !begun.accepted {
            return;
        }
        self.subagents_ui.commit_stop_state(begun.state);
        // A V2 run stops through `subagents:manage` (`SubagentControlMainV2.executeForDocument`).
        if control_plane::is_v2_run(&self.services.subagents, &chat_id, &run_id)
            && control_plane::control_for(&self.services.subagents).is_some()
        {
            let runtime = Arc::clone(&self.services.subagents);
            spawn_helper_task(self, async move {
                let request = serde_json::json!({ "version": 2, "action": "stop", "runId": run_id });
                let result = control_plane::manage(&runtime, &chat_id, request).await.map(drop);
                HelperSettled::Stop { owner_key, run_id, result }
            });
            return;
        }
        if let Err(err) = self.services.subagents.manage_stop(&chat_id, &run_id) {
            let failure = aiden_transcript_core::subagent_stop_pending::fail_subagent_stop_pending(
                &self.subagents_ui.stop_state,
                &owner_key,
                &run_id,
                &err,
            );
            if failure.accepted {
                self.subagents_ui.commit_stop_state(failure.state);
            }
        }
    }

    fn pill_show_in_chat(&mut self, run_ids: Vec<String>, tx: &mut Tx) -> bool {
        // `showSubagentsInChat`: reveal the first run the transcript holds (expanding a collapsed
        // group, scrolling and focusing its row); the card's `on_visible` then hides the pill.
        run_ids.iter().any(|run_id| aiden_feature_transcript::subagent_chips::reveal_subagent_run(self, run_id, tx))
    }

    fn pill_dismiss(&mut self, run_ids: Vec<String>, _tx: &mut Tx) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            self.subagents_ui.pill_controller.dismiss(&chat_id, &run_ids);
        }
    }
}

/// Renders the floating `SubagentComposerPill` above the composer when the card has scrolled
/// off-screen or the tray was toggled open via shortcut.
pub fn subagent_composer_pill_slot(s: &App) -> Option<El> {
    if !s.subagents_enabled() {
        return None;
    }
    // One indicator at a time: while the batch's transcript card is on screen the pill steps
    // aside, unless its tray is open (`subagentPillShown`).
    if !s.subagents_ui.pill_ui.open {
        let chat_id = s.open_chat_id()?;
        let views = s.open_chat_subagent_views();
        let model = s.subagents_ui.pill_controller.clone().sync(chat_id, Some(&views), true)?;
        if s.subagent_card_on_screen(&model) {
            return None;
        }
    }
    let (p, t, _) = kit(s);
    subagent_composer_pill(s, &p, &t)
}

// ── Environment Subagents Panel & Helper Chat Views ──

/// Standby mount of `#environment-subagents-panel` when another Environment tab is active
/// (satisfies `workspace-panel.spec.ts`: panel mounts whenever `AIDEN_SUBAGENTS_ENABLED != "0"`).
pub fn subagents_panel_standby() -> El {
    aiden_feature_subagents::standby()
}

/// Visible `#environment-subagents-panel` tabpanel inside the Environment surface
/// (`aiden_feature_subagents::view`); the selected run's detail is the desktop's.
pub fn subagents_panel(s: &App) -> El {
    let (p, t, _) = kit(s);
    let views = crate::subagent_detail_reads::panel_subagent_views(s);
    let markdown = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
    let chat_id = s.subagents_ui.owner.as_ref().map(|(chat, _)| chat.as_str());
    let probe = panel_props(s, &views, Some(&markdown));
    let selected = probe.effective_selected_run_id().and_then(|id| views.iter().find(|view| view.run_id == id));
    let transcript_refresh_failed =
        selected.is_some_and(|view| s.subagents_ui.transcript_reads.failed(chat_id, &view.run_id));
    let effect_activity = selected.map_or(&[][..], |view| crate::subagent_detail_reads::effects_for(s, view));
    // `helperChat`: the helper's own conversation when one is saved or streaming (or its
    // placeholder while it fills the main chat); otherwise the panel draws `SubagentDetail`.
    let transcript_for = |run_id: &str| s.subagents_ui.helper_store.merged_transcript(run_id);
    let approval_for = |run: &SubagentRunSnapshot| helper_approval_props(s, run, None);
    let has_active_helpers = |run_id: &str| helper_has_active_helpers(&views, run_id);
    let helper_chat = aiden_feature_subagents::panel::PanelHelperChat {
        transcript_for: &transcript_for,
        approval_for: Some(&approval_for),
        expanded_run_id: s.subagents_ui.helper_store.expanded_run_id(),
        // The transcript reader (`subagent_transcript_reads`) re-reads saved conversations.
        streaming_here: None,
        has_active_helpers: Some(&has_active_helpers),
        // `subagentEscalationsState.items` (`subagentsApi.escalations(chatId)`).
        pending_escalations: &s.subagents_ui.escalations,
        handlers: HelperChatHandlers::ALL,
    };
    aiden_feature_subagents::view::<App>(
        s,
        aiden_feature_subagents::SubagentsPanelProps {
            helper_chat: Some(helper_chat),
            transcript_refresh_failed,
            effect_activity,
            ..probe
        },
        &p,
        &t,
    )
}

/// `subagentHelperHasActiveHelpers(run.runId, views)`.
fn helper_has_active_helpers(views: &[SubagentRunView], run_id: &str) -> bool {
    let peers: Vec<(bool, Option<&SubagentRunSnapshot>)> =
        views.iter().map(|view| (view.terminal, view.snapshot.as_ref())).collect();
    aiden_transcript_core::subagent_helper_chat::subagent_helper_has_active_helpers(run_id, &peers)
}

/// `approvalFor(run)`: this helper's first pending approval. The side panel shows it as a row
/// pointing at the main chat's card; the expanded chat (`card`) answers it in place.
fn helper_approval_props(s: &App, run: &SubagentRunSnapshot, card: Option<El>) -> Option<HelperChatApprovalProps> {
    use aiden_transcript_core::subagent_helper_chat::{SubagentHelperPeer, subagent_helper_approvals_for};
    let state = s.subagents_ui.helper_store.state();
    let views = s.open_chat_subagent_views();
    let peers: Vec<SubagentHelperPeer> =
        views.iter().filter_map(|view| view.snapshot.as_ref().map(SubagentHelperPeer::from_snapshot)).collect();
    let own = subagent_helper_approvals_for(&SubagentHelperPeer::from_snapshot(run), &state.approvals, &peers);
    let first = own.first()?;
    let ahead = state.approvals.iter().position(|a| a.approval_id == first.approval_id).unwrap_or(0);
    let summary = s
        .approvals
        .pending
        .as_ref()
        .filter(|pending| pending.approval_id == first.approval_id)
        .map(|pending| pending.summary.clone())
        .unwrap_or_default();
    Some(HelperChatApprovalProps { summary, ahead, card })
}

/// The panel's props before the host's detail (helper chat, transcript refresh, effects).
fn panel_props<'a>(
    s: &'a App,
    views: &'a [SubagentRunView],
    markdown: Option<&'a aiden_markdown::MarkdownTheme>,
) -> aiden_feature_subagents::SubagentsPanelProps<'a> {
    let context_usage = s.subagents_ui.context_usage.for_chat(s.open_chat_id());
    let chat_id = s.subagents_ui.owner.as_ref().map(|(chat, _)| chat.as_str());
    aiden_feature_subagents::SubagentsPanelProps {
        runs: views,
        selected_run_id: s.subagents_ui.selected_run_id.as_deref(),
        compact_detail: s.subagents_ui.compact_detail,
        tree_expansion: &s.subagents_ui.tree_expansion,
        lane_expansion: &s.subagents_ui.lane_expansion,
        stop_pending: &s.subagents_ui.stop_pending,
        context_usage,
        now_ms: s.now() as f64,
        reduced_motion: s.applied.reduce_motion,
        detail: None,
        // `onResumeWorkflow` is passed while the panel has a chat (`environment-panel.tsx`).
        can_resume: chat_id.is_some(),
        resuming_workflow_ids: &s.subagents_ui.resuming_workflows,
        // `compact={width < 620}`.
        compact: s.docked_environment_panel_width() < 620.0,
        selected_run_snapshot: None,
        handoff_snapshots: &[],
        detail_loading: s.subagents_ui.detail_reads.loading,
        detail_error: s.subagents_ui.detail_reads.error.as_deref(),
        effect_activity: &[],
        stop_errors: &s.subagents_ui.stop_errors,
        can_stop: true,
        can_retry_detail: true,
        transcript_refresh_failed: false,
        can_retry_transcript: true,
        markdown,
        helper_chat: None,
    }
}

/// `<SubagentLiveAnnouncer ownerKey runs={subagents.liveSnapshots} detailRequest />` plus the
/// panel's `onDetailAnnouncement` effect, once per frame. Returns whether the sentence changed.
pub fn announcer_frame(s: &mut App, tx: &mut Tx) -> bool {
    if !s.subagents_enabled() {
        return false;
    }
    helper_chat_frame(s, tx);
    let owner = s.subagents_ui.owner.clone();
    let owner_key = aiden_feature_subagents::panel_state::subagent_panel_owner_key(
        owner.as_ref().map(|(chat, _)| chat.as_str()),
        owner.as_ref().map(|(_, ws)| ws.as_str()),
    );
    // `runs={subagents.liveSnapshots}`: the chat pane's streamed runs, not ones restored from
    // history when the chat reopened.
    let runs: Vec<SubagentRunSnapshot> = owner
        .as_ref()
        .map(|(chat, _)| {
            let streamed = s.subagents_ui.streamed_runs.get(chat);
            s.subagents_ui
                .validated_for_chat(chat)
                .iter()
                .filter(|v| streamed.is_some_and(|ids| ids.contains(snapshot_fields(v.snapshot()).run_id)))
                .map(|v| v.snapshot().clone())
                .collect()
        })
        .unwrap_or_default();
    // The panel's effect runs only while it is `active` (the Environment shows its tab).
    let active = s.environment_ui.tools_open && s.environment_ui.active_tab == EnvironmentTab::Subagents;
    let detail_state = active.then(|| {
        let views = crate::subagent_detail_reads::panel_subagent_views(s);
        panel_props(s, &views, None).detail_announcement_state(&owner_key)
    });
    let now = s.now() as f64;
    let detail_state = detail_state.flatten();
    let (changed, next_due) = s.subagents_ui.announcer.frame(now, &owner_key, &runs, Some((active, detail_state)));
    if let Some(due) = next_due {
        tx.wake_after(std::time::Duration::from_millis((due - now).clamp(1.0, 60_000.0) as u64));
    }
    changed
}

/// The helper chats' per-frame effects: `syncApprovals` / `syncMainWaiting` from the open
/// chat's approval card and question, and each mounted chat's scroll follow.
fn helper_chat_frame(s: &mut App, tx: &mut Tx) {
    if let Some(chat_id) = s.open_chat_id().map(str::to_owned) {
        let pending_id = s.approvals.pending.as_ref().map(|pending| pending.approval_id.clone());
        let fresh = s.subagents_ui.helper_approvals.as_ref().is_none_or(|(id, _)| *id != pending_id);
        if fresh {
            let approvals: Vec<HelperChatApproval> = s
                .approvals
                .pending
                .iter()
                .map(|pending| HelperChatApproval {
                    approval_id: pending.approval_id.clone(),
                    details: HelperApprovalDetails::from_json(
                        pending
                            .details
                            .as_ref()
                            .and_then(|details| serde_json::from_str(&aiden_json::to_string(details)).ok())
                            .as_ref(),
                    ),
                })
                .collect();
            s.subagents_ui.helper_approvals = Some((pending_id, Arc::new(approvals)));
        }
        let approvals = s.subagents_ui.helper_approvals.as_ref().map(|(_, list)| Arc::clone(list)).unwrap_or_default();
        let deciding = s
            .approvals
            .pending
            .as_ref()
            .filter(|_| s.approvals.reply.is_deciding())
            .map(|pending| pending.approval_id.clone());
        s.subagents_ui.helper_store.sync_approvals(&chat_id, approvals, deciding, true);
        let question_pending = s.turns.pending_questions.contains_key(&chat_id);
        s.subagents_ui.helper_store.sync_main_waiting(&chat_id, question_pending, true);
        s.apply_helper_chat_effects(tx);
    }
    // `SubagentHelperChat`'s growth effect: open at the latest and follow it until the person
    // scrolls away.
    for surface in [HelperSurface::Panel, HelperSurface::Expanded] {
        let Some(run_id) = s.helper_chat_ui(surface).run_id.clone() else { continue };
        let revision = s
            .subagents_ui
            .helper_store
            .merged_transcript(&run_id)
            .transcript
            .map_or(0, |tr| tr.revision.max(tr.entries.len() as u64));
        if let Some(command) = s.helper_chat_ui_mut(surface).scroll.frame(&run_id, revision, true) {
            let key = helper_chat::keys::scroll(surface);
            match command {
                helper_chat::ScrollCommand::Bottom => tx.scroll_to_bottom(key),
                helper_chat::ScrollCommand::Top => tx.scroll_to_y(key, 0.0),
            }
        }
    }
}

impl aiden_feature_subagents::SubagentsPanelHost for App {
    fn subagents_select_run(&mut self, run_id: &str) {
        self.subagents_ui.selected_run_id = Some(run_id.to_owned());
        self.subagents_ui.compact_detail = true;
    }

    fn subagents_back_to_list(&mut self) {
        self.subagents_ui.compact_detail = false;
    }

    fn subagents_tree_expansion(&self) -> &BTreeMap<String, bool> {
        &self.subagents_ui.tree_expansion
    }

    fn subagents_set_tree_expansion(&mut self, expansion: BTreeMap<String, bool>) {
        self.subagents_ui.tree_expansion = expansion;
    }

    fn subagents_toggle_lane(&mut self, lane_key: &str, expanded: bool) {
        self.subagents_ui.lane_expansion.insert(lane_key.to_owned(), !expanded);
    }

    fn subagents_resume_workflow(&mut self, workflow_id: &str) {
        crate::subagent_panel_resume::resume_workflow_from_panel(self, workflow_id);
    }

    fn subagents_focus_surface(&self) -> Option<aiden_feature_subagents::panel_state::SubagentPanelFocusSurface> {
        self.subagents_ui.panel_focus_surface
    }

    fn subagents_set_focus_surface(
        &mut self,
        surface: Option<aiden_feature_subagents::panel_state::SubagentPanelFocusSurface>,
    ) {
        self.subagents_ui.panel_focus_surface = surface;
    }
}

/// The panel Resume's `prepareWorkflowResumeV2({ mode: "explicit_resume" })` through the
/// workflow bridge (the chat's live authority, as its tool path resolves it).
pub async fn prepare_panel_resume(
    runtime: &Arc<DesktopSubagentRuntime>,
    chat_id: &str,
    workspace_id: &str,
    workspace_root: Option<PathBuf>,
    workflow_id: &str,
) -> Result<aiden_subagent_tools::workflow::resume_service::PreparedWorkflowResumeV2, String> {
    workflow_bridge::prepare_panel_resume(runtime, chat_id, workspace_id, workspace_root, workflow_id).await
}

impl aiden_feature_subagents::copy::CopyButtonHost for App {
    fn copy_buttons(&self) -> &aiden_feature_subagents::copy::CopyButtons {
        &self.subagents_ui.copy_buttons
    }

    fn copy_buttons_mut(&mut self) -> &mut aiden_feature_subagents::copy::CopyButtons {
        &mut self.subagents_ui.copy_buttons
    }

    fn copy_now_ms(&self) -> i64 {
        self.now()
    }
}

impl aiden_feature_subagents::detail::SubagentDetailHost for App {
    /// `onStopRun`: the same stop-pending state the pill and Quick View present.
    fn subagent_detail_stop(&mut self, run: SubagentRunSnapshot, tx: &mut Tx) {
        SubagentComposerPillHost::pill_stop_run(self, run, tx);
    }

    /// `helperChat.onRetryTranscript`: read the helper's saved conversation again.
    /// `onRetryRefresh`: a saved detail's failed refresh reads the detail again
    /// (`onRetryDetail`); otherwise the helper's conversation (`onRetryTranscript`).
    fn subagent_detail_retry_refresh(&mut self, run_id: &str, _tx: &mut Tx) {
        let saved_detail_failed = self.subagents_ui.detail_reads.error.is_some()
            && crate::subagent_detail_reads::panel_subagent_views(self)
                .iter()
                .any(|view| view.run_id == run_id && view.reference_message_id.is_some() && view.snapshot.is_some());
        if saved_detail_failed {
            crate::subagent_detail_reads::retry(self);
        } else {
            crate::subagent_transcript_reads::retry(self, run_id);
        }
    }

    /// `SubagentDetailPending`'s Retry (`onRetryDetail`).
    fn subagent_detail_retry_pending(&mut self, _run_id: &str, _tx: &mut Tx) {
        crate::subagent_detail_reads::retry(self);
    }

    fn subagent_detail_scroll(&self) -> Option<&aiden_feature_subagents::detail::SubagentDetailScroll> {
        Some(&self.subagents_ui.detail_scroll)
    }

    fn subagent_detail_scroll_mut(&mut self) -> Option<&mut aiden_feature_subagents::detail::SubagentDetailScroll> {
        Some(&mut self.subagents_ui.detail_scroll)
    }
}

/// `ExpandedHelperChatView`: the expanded helper chat filling the main chat pane (the main
/// transcript and composer are hidden).
pub fn expanded_helper_chat(s: &App) -> Option<El> {
    s.subagents_ui.helper_store.expanded_run_id()?;
    let views = s.open_chat_subagent_views();
    let model = helper_chat::expanded_helper_chat_model(s.subagents_ui.helper_store.state(), &views)?;
    let (p, t, _) = kit(s);
    let markdown = aiden_markdown::MarkdownTheme::new(&s.applied, s.applied.reduce_motion);
    let f = snapshot_fields(&model.run);
    // The first own approval is answered in place with the main chat's card.
    let card = model
        .own_approvals
        .first()
        .filter(|first| s.approvals.pending.as_ref().is_some_and(|pending| pending.approval_id == first.approval_id))
        .map(|_| aiden_feature_approvals::approval_keys::<App>(aiden_feature_approvals::view_with(s, &p, &t)));
    let approval = model.own_approvals.first().and_then(|_| helper_approval_props(s, &model.run, card));
    let context_usage = s.subagents_ui.context_usage.for_chat(Some(f.chat_id));
    let context_usage = active_subagent_context_usage(&[(f.run_id, f.state)], &context_usage).get(f.run_id).copied();
    let chat = helper_chat::subagent_helper_chat::<App>(
        s,
        SubagentHelperChatProps {
            surface: HelperSurface::Expanded,
            run: &model.run,
            transcript: &model.transcript,
            presentation: None,
            approval,
            stop_pending: s.subagents_ui.stop_pending.contains(f.run_id),
            stop_error: s.subagents_ui.stop_errors.get(f.run_id).map(String::as_str),
            pending_escalation: s.subagents_ui.escalations.iter().find(|e| e.run_id == f.run_id),
            expanded: true,
            waiting_on_main: model.waiting_on_main,
            has_active_helpers: model.has_active_helpers,
            refresh_error: s
                .subagents_ui
                .transcript_reads
                .failed(Some(f.chat_id), f.run_id)
                .then_some(aiden_transcript_core::subagent_helper_chat::SUBAGENT_TRANSCRIPT_REFRESH_ERROR),
            context_usage,
            now_ms: s.now(),
            reduced_motion: s.applied.reduce_motion,
            handlers: HelperChatHandlers { expand: false, close: false, ..HelperChatHandlers::ALL },
            markdown: Some(&markdown),
            column_max_width: s.appearance.chat_width.max_width_px(),
        },
        &p,
        &t,
    );
    Some(
        // Below the chat's top bar: the pane takes the rest of the column, never more.
        col().key("subagent-expanded-main-pane").w_full().grow(1.0).min_h(0.0).child(chat),
    )
}

/// Runs a helper chat action off the UI thread and posts its outcome back.
fn spawn_helper_task(s: &App, task: impl std::future::Future<Output = HelperSettled> + Send + 'static) {
    let ui = s.services.ui.clone();
    let run = async move {
        let settled = task.await;
        ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::HelperSettled(settled))));
    };
    if let Some(background) = s.services.background.as_ref() {
        background.runtime.spawn(run);
    } else {
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                rt.block_on(run);
            }
        });
    }
}

impl SubagentHelperChatHost for App {
    fn helper_chat_ui(&self, surface: HelperSurface) -> &HelperChatUi {
        &self.subagents_ui.helper_ui[helper_ui_index(surface)]
    }

    fn helper_chat_ui_mut(&mut self, surface: HelperSurface) -> &mut HelperChatUi {
        &mut self.subagents_ui.helper_ui[helper_ui_index(surface)]
    }

    /// The main chat question card's Inspect (`environmentPanel.openSubagent(runId)`).
    fn helper_open_from_escalation(&mut self, run_id: &str, tx: &mut Tx) {
        self.open_subagents_panel(Some(run_id), None, tx);
    }

    /// `onStopRun`: the same stop-pending state the pill and Quick View present.
    fn helper_stop(&mut self, run: SubagentRunSnapshot, tx: &mut Tx) {
        SubagentComposerPillHost::pill_stop_run(self, run, tx);
    }

    /// `onSteer` → `subagentsApi.steer(chatId, runId, instruction)`.
    fn helper_steer(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, instruction: String, _tx: &mut Tx) {
        let f = snapshot_fields(&run);
        let (chat_id, run_id) = (f.chat_id.to_owned(), f.run_id.to_owned());
        let runtime = Arc::clone(&self.services.subagents);
        spawn_helper_task(self, async move {
            let result = runtime.manage_steer(&chat_id, &run_id, &instruction).await;
            HelperSettled::Steer { surface, run_id, result }
        });
    }

    /// `onAnswerEscalation` → `subagentsApi.answerEscalation({ chatId, runId, escalationId, reply })`.
    fn helper_answer_escalation(
        &mut self,
        surface: HelperSurface,
        escalation: aiden_subagents::escalation_v2::SubagentPendingEscalationView,
        reply: String,
        _tx: &mut Tx,
    ) {
        let owner = self.subagents_ui.owner.clone();
        let escalation_id = escalation.escalation_id.clone();
        // `escalation.chatId !== chatId || escalation.workspaceId !== workspaceId`.
        if owner.as_ref().is_none_or(|(chat_id, workspace_id)| {
            *chat_id != escalation.chat_id || *workspace_id != escalation.workspace_id
        }) {
            self.helper_chat_ui_mut(surface)
                .escalation_settled(&escalation_id, Err("This helper question is no longer available.".to_owned()));
            return;
        }
        let runtime = Arc::clone(&self.services.subagents);
        spawn_helper_task(self, async move {
            let result =
                runtime.answer_escalation(&escalation.chat_id, &escalation.run_id, &escalation.escalation_id, &reply);
            HelperSettled::Escalation { surface, escalation_id, result }
        });
    }

    /// `onDetach` → `subagentsApi.detach(chatId, runId)`.
    fn helper_detach(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.helper_rerun(surface, &run, "detach");
    }

    /// `onRetry` → `subagentsApi.retry(chatId, runId)`.
    fn helper_retry(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.helper_rerun(surface, &run, "retry");
    }

    /// `onDiscardWorktree` → `subagentsApi.discardWorktree(...)` after the confirmation.
    fn helper_discard_worktree(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let f = snapshot_fields(&run);
        let (chat_id, run_id, workspace_id) = (f.chat_id.to_owned(), f.run_id.to_owned(), f.workspace_id.to_owned());
        let manager = self.services.subagents.subagent_tools.worktree_manager();
        let host = supervisor_bridge::background_host::existing_host(&self.services.subagents);
        spawn_helper_task(self, async move {
            // A background run discards through its runtime (TS `manageForChat`), which scopes
            // the worktree to the run or its explicit detach owner.
            if let Some(host) = host
                && let Some(result) = host.discard_worktree(&chat_id, &workspace_id, &run_id).await
            {
                return HelperSettled::Action { surface, run_id, result };
            }
            let result = match manager {
                Some(manager) => manager.discard_worktree(&run_id, &chat_id, &workspace_id, true).await.map(drop),
                None => Err("Aiden couldn't discard this worktree.".to_owned()),
            };
            HelperSettled::Action { surface, run_id, result }
        });
    }

    /// `onReadWorktreeDiff` → `subagentsApi.readWorktreeDiff(...)`.
    fn helper_read_worktree_diff(&mut self, surface: HelperSurface, run: SubagentRunSnapshot, _tx: &mut Tx) {
        let f = snapshot_fields(&run);
        let (chat_id, run_id, workspace_id) = (f.chat_id.to_owned(), f.run_id.to_owned(), f.workspace_id.to_owned());
        let manager = self.services.subagents.subagent_tools.worktree_manager();
        let host = supervisor_bridge::background_host::existing_host(&self.services.subagents);
        spawn_helper_task(self, async move {
            // TS `subagents:worktreeDiff` → `backgroundSubagentMain.readWorktreeDiff`.
            if let Some(host) = host
                && let Some(result) = host.read_worktree_diff(&chat_id, &workspace_id, &run_id).await
            {
                let result =
                    result.map(|d| HelperWorktreeDiff { summary: d.summary, diff: d.diff, truncated: d.truncated });
                return HelperSettled::Diff { surface, run_id, result };
            }
            let result = match manager {
                Some(manager) => manager
                    .read_worktree_diff(&run_id, &chat_id, &workspace_id)
                    .await
                    .map(|d| HelperWorktreeDiff { summary: d.summary, diff: d.diff, truncated: d.truncated }),
                None => Err("Aiden couldn't read this worktree's changes.".to_owned()),
            };
            HelperSettled::Diff { surface, run_id, result }
        });
    }

    /// `onAskRetry` / Follow up: stage the request in the message box once.
    fn helper_ask_retry(&mut self, text: &str, tx: &mut Tx) {
        if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
            self.subagents_ui.helper_store.ask_main_chat_to_retry(&chat_id, text);
            self.apply_helper_chat_effects(tx);
        }
    }

    /// `onExpand`: the chat fills the main pane; focus moves to its heading.
    fn helper_expand(&mut self, run_id: &str, tx: &mut Tx) {
        self.subagents_ui.helper_store.expand(run_id, Some(helper_expand_opener(run_id)));
        tx.focus(EXPANDED_HELPER_HEADING_KEY, tx.focus_visible());
    }

    /// Back to main chat / Esc: focus returns to what opened it.
    fn helper_back(&mut self, tx: &mut Tx) {
        self.subagents_ui.helper_store.collapse(true);
        self.apply_helper_chat_effects(tx);
    }

    /// `onClose`: the side panel's Close closes the Environment panel.
    fn helper_close(&mut self, tx: &mut Tx) {
        self.close_environment_panel(tx);
    }

    /// The main-chat-waiting bar's action.
    fn helper_return_to_main(&mut self, kind: MainChatWaitingKind, tx: &mut Tx) {
        self.subagents_ui.helper_store.return_to_main_waiting(kind);
        self.apply_helper_chat_effects(tx);
    }

    /// "Go to approval" / "Go to main chat": the main chat's approval card.
    fn helper_focus_main_approval(&mut self, tx: &mut Tx) {
        self.focus_main_waiting(MainChatWaitingKind::Approval, tx);
    }

    /// `onRetryRefresh`.
    fn helper_retry_refresh(&mut self, run_id: &str, tx: &mut Tx) {
        aiden_feature_subagents::detail::SubagentDetailHost::subagent_detail_retry_refresh(self, run_id, tx);
    }
}

impl App {
    fn helper_rerun(&mut self, surface: HelperSurface, run: &SubagentRunSnapshot, action: &'static str) {
        let f = snapshot_fields(run);
        let (chat_id, run_id) = (f.chat_id.to_owned(), f.run_id.to_owned());
        let runtime = Arc::clone(&self.services.subagents);
        spawn_helper_task(self, async move {
            let result = runtime.manage_rerun(&chat_id, &run_id, action).await.map(drop);
            HelperSettled::Action { surface, run_id, result }
        });
    }
}

/// Quick View's Subagents card (`SubagentStatusGroups` in `environment-panel.tsx`).
impl aiden_feature_transcript::subagent_status_groups::SubagentStatusGroupsHost for App {
    fn status_groups_completed_open(&self) -> bool {
        self.subagents_ui.status_groups_completed_open
    }

    fn set_status_groups_completed_open(&mut self, open: bool) {
        self.subagents_ui.status_groups_completed_open = open;
    }

    /// `panel.openSubagent`: the run's detail in the Subagents tab, focus returning to the row.
    fn status_groups_open(&mut self, run_id: &str, trigger_key: &str, tx: &mut Tx) {
        self.open_subagents_panel(Some(run_id), Some(trigger_key.to_owned()), tx);
    }

    /// `panel.stopSubagent`: the same stop-pending state the pill and the panel present.
    fn status_groups_stop(&mut self, run: SubagentRunSnapshot, tx: &mut Tx) {
        SubagentComposerPillHost::pill_stop_run(self, run, tx);
    }
}

/// The turn facts TS llm-client gates `resolveSubagentAgentProfileContext` on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubagentTurnAudience {
    /// `botContext || chat.botId`.
    pub bot: bool,
    /// `options.unattended === true`: a woken follow-up or a workflow resume turn.
    pub unattended: bool,
    /// `assistantMode`: the desktop has no assistant-mode turns.
    pub assistant: bool,
    /// `options.goalRound === true`: a keep-going round.
    pub goal_round: bool,
}

impl SubagentTurnAudience {
    /// The chat's current turn audience: `bot` from the chat's saved meta, the rest from the
    /// turn's own start options (`turns`), never inferred from the chat's history.
    pub fn of(turns: &crate::turn_audience::TurnAudiences, chats: &ChatStore, chat_id: &str) -> Self {
        let has_bot = |chat: Option<aiden_json::Object>| {
            chat.as_ref().and_then(|c| c.get("botId")).and_then(Value::as_str).is_some_and(|id| !id.is_empty())
        };
        let bot = has_bot(chats.get_meta(chat_id).ok().flatten()) || has_bot(chats.get(chat_id).ok().flatten());
        let turn = turns.of(chat_id);
        // A scheduled task's run (`scheduledRun`, `usageSource: "scheduled"`) resolves no helper
        // profile either; its policy is registered for the run's duration.
        let scheduled = turn.scheduled_run || crate::schedule_runtime::turn_policy(chat_id).is_some();
        Self {
            bot: bot || turn.bot,
            unattended: turn.unattended || scheduled,
            assistant: turn.assistant,
            goal_round: turn.goal_round,
        }
    }
}

/// TS `!botContext && !chat.botId && options.unattended !== true && !assistantMode` (the V2-store
/// half is checked where the context is resolved).
pub fn subagent_profile_lookup_allowed(audience: &SubagentTurnAudience) -> bool {
    !audience.bot && !audience.unattended && !audience.assistant
}

/// `subagentsApi.escalations(chatId)` + `chat:subagent-escalations`: keeps the panel owner's
/// pending helper questions current (a question opening or ending also publishes the run's
/// snapshot, which wakes the app). Returns whether the list changed.
pub fn escalations_tick(s: &mut App) -> bool {
    let next = match s.subagents_ui.owner.as_ref() {
        // Most frames have no question anywhere; skip the chat and workspace reads then.
        Some((chat_id, _)) if s.services.subagents.escalation_registry().pending_count() > 0 => {
            s.services.subagents.pending_escalations(chat_id)
        }
        Some(_) => Vec::new(),
        None => Vec::new(),
    };
    if next == s.subagents_ui.escalations {
        return false;
    }
    s.subagents_ui.escalations = next;
    true
}

/// Each helper chat surface's local state slot.
fn helper_ui_index(surface: HelperSurface) -> usize {
    match surface {
        HelperSurface::Panel => 0,
        HelperSurface::Expanded => 1,
        HelperSurface::MainChat => 2,
    }
}

/// chat-pane `chatSubagentEscalations`: the open chat's helper questions above the message box
/// (none while an `ask_user_question` waits there).
pub fn main_chat_escalation_cards(s: &App) -> Option<El> {
    if s.composer_snap.question.is_some() {
        return None;
    }
    let chat_id = s.open_chat_id()?;
    let pending: Vec<_> = s.subagents_ui.escalations.iter().filter(|e| e.chat_id == chat_id).collect();
    if pending.is_empty() {
        return None;
    }
    let (p, t, _) = kit(s);
    let mut cards = col().key("main-chat-subagent-escalations").w_full().pb(8.0).gap(8.0);
    for escalation in pending {
        cards = cards.child(aiden_feature_subagents::helper_chat::subagent_escalation_card::<App>(
            s,
            HelperSurface::MainChat,
            escalation,
            true,
            &p,
            &t,
        ));
    }
    Some(cards)
}

#[cfg(test)]
mod profile_lookup_audience_tests;

#[cfg(test)]
mod helper_list_tests {
    use std::sync::Arc;

    use aiden_agent_core::{AgentTool, CancelSignal, ToolUpdates};
    use aiden_chats::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{EnvSnapshot, RandomIds, SystemClock};
    use aiden_subagents::run_store_v2::SubagentPrivateRunManifestV2;
    use aiden_subagents::wire::{
        SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV2,
        SubagentRunStateV2,
    };

    use super::DesktopSubagentRuntime;
    use crate::app::{UiSender, WakeSlot};
    use crate::subagent_tools::DesktopSubagentTools;
    use crate::subagents_core::DesktopSubagentCore;
    use crate::turns::acp::DesktopAcpApprovals;

    #[allow(clippy::too_many_arguments)]
    fn make_v2_snapshot(
        run_id: &str,
        chat_id: &str,
        workspace_id: &str,
        generation_id: &str,
        role: SubagentRole,
        label: &str,
        started_at: i64,
        finished_at: Option<i64>,
    ) -> SubagentRunSnapshotV2 {
        SubagentRunSnapshotV2 {
            version: 2,
            run_id: run_id.to_owned(),
            group_id: format!("grp-{run_id}"),
            generation_id: generation_id.to_owned(),
            child_id: format!("child-{run_id}"),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            revision: 1,
            role,
            label: label.to_owned(),
            task_preview: "Inspect".to_owned(),
            state: if finished_at.is_some() { SubagentRunStateV2::Completed } else { SubagentRunStateV2::Running },
            activity: None,
            started_at,
            updated_at: finished_at.unwrap_or(started_at),
            finished_at,
            model_id: "test-model".to_owned(),
            provider_id: Some("test-provider".to_owned()),
            thinking_level: None,
            model_selection: None,
            turns: 1,
            tools: 0,
            tokens: 0,
            usage: None,
            warnings: Vec::new(),
            milestones: None,
            latest_text: None,
            terminal_markdown: finished_at.map(|_| "Done.".to_owned()),
            error: None,
            projection_notices: None,
            depth: 1,
            parent_run_id: None,
            execution: SubagentExecutionModeV2::Foreground,
            context: SubagentContextModeV2::Fresh,
            authority_revision: 0,
            retry_of_run_id: None,
            worktree_summary: None,
            workflow: None,
            acceptance_status: None,
            watchdog_status: None,
            agent_name: None,
            can_resume_workflow: None,
        }
    }

    async fn list_payload(tool: &dyn AgentTool) -> Result<serde_json::Value, String> {
        let mut args = aiden_json::Object::new();
        args.insert("action", aiden_json::Value::from("list"));
        let res = tool.execute("call-list", args, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
        let text = res
            .content
            .iter()
            .find_map(|c| match c {
                aiden_pi_ai::Content::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .unwrap_or_default();
        serde_json::from_str(text).map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn desktop_subagent_tool_list_returns_chats_finished_helpers_and_filters_non_eligible_runs() {
        let dir = tempfile::tempdir().unwrap();
        let user_data = dir.path().join("userData");
        let config_dir = dir.path().join("config");
        let ws_dir = dir.path().join("workspace");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&ws_dir).unwrap();

        let (ui, _ui_rx) = UiSender::channel(WakeSlot::default());
        let roots =
            ConfigRoots { portable: config_dir.clone(), user_data: user_data.clone(), home: dir.path().to_path_buf() };
        let stores = Arc::new(PortableConfigStores::new(roots, StoreHooks::default()));
        let chats = Arc::new(ChatStore::new(&user_data, ChatStoreOptions::default()));
        let clock: Arc<dyn aiden_core::Clock> = Arc::new(SystemClock::new());
        let ids: Arc<dyn aiden_core::IdSource> = Arc::new(RandomIds);
        let env = EnvSnapshot::empty();

        let core = DesktopSubagentCore::open(&user_data, &env, Arc::clone(&clock));
        let dispatcher = core.run_store.as_ref().expect("v2 dispatcher");
        dispatcher.initialize().await.unwrap();
        let v2_store = dispatcher.v2_store().expect("v2 store").clone();

        let subagent_tools = Arc::new(DesktopSubagentTools::open(
            &user_data,
            &env,
            Arc::clone(&stores),
            Arc::clone(&clock),
            ui.clone(),
            Arc::clone(&ids),
            Arc::new(DesktopAcpApprovals::default()),
            Some(Arc::clone(&v2_store)),
        ));
        let runtime = Arc::new(DesktopSubagentRuntime::new(ui, Arc::clone(&chats), ids, subagent_tools));

        chats
            .create(NewChat {
                id: Some("chat-main".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        chats
            .append_message(
                "chat-main",
                &aiden_json::json!({
                    "id": "m-assistant-1",
                    "role": "assistant",
                    "content": "Delegated earlier.",
                    "createdAt": 1_500.0
                }),
                AppendMeta::default(),
            )
            .unwrap();
        assert!(
            chats
                .attach_latest_assistant_subagents(
                    "chat-main",
                    &aiden_json::json!({
                        "version": 1,
                        "generationId": "gen-prev",
                        "runIds": ["run-older", "run-newer", "run-unfinished", "run-wrong-ws"]
                    }),
                )
                .unwrap()
        );
        chats
            .create(NewChat {
                id: Some("chat-other".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                ..NewChat::default()
            })
            .unwrap();
        chats
            .create(NewChat {
                id: Some("chat-bot".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                bot_id: Some("bot-1".to_owned()),
                ..NewChat::default()
            })
            .unwrap();

        for snap in [
            make_v2_snapshot(
                "run-older",
                "chat-main",
                "ws-1",
                "gen-prev",
                SubagentRole::Scout,
                "Old scout",
                1_000,
                Some(1_200),
            ),
            make_v2_snapshot(
                "run-newer",
                "chat-main",
                "ws-1",
                "gen-prev",
                SubagentRole::Planner,
                "New planner",
                2_000,
                Some(2_200),
            ),
            make_v2_snapshot(
                "run-unfinished",
                "chat-main",
                "ws-1",
                "gen-prev",
                SubagentRole::Scout,
                "Still running",
                2_100,
                None,
            ),
            make_v2_snapshot(
                "run-wrong-ws",
                "chat-main",
                "ws-other",
                "gen-prev",
                SubagentRole::Scout,
                "Wrong workspace",
                2_300,
                Some(2_400),
            ),
            make_v2_snapshot(
                "run-orphan",
                "chat-main",
                "ws-1",
                "gen-orphan",
                SubagentRole::Scout,
                "Unreferenced",
                2_400,
                Some(2_500),
            ),
            make_v2_snapshot(
                "run-other-chat",
                "chat-other",
                "ws-1",
                "gen-prev",
                SubagentRole::Scout,
                "Other chat",
                2_500,
                Some(2_600),
            ),
        ] {
            let manifest = SubagentPrivateRunManifestV2::v1_import_for(&snap);
            v2_store.upsert(snap, manifest).await.unwrap();
        }
        // Set active turn context for `chat-main` to `gen-current`.
        runtime
            .turn_contexts
            .lock()
            .unwrap()
            .insert("chat-main".to_owned(), ("gen-current".to_owned(), "p".to_owned(), "m".to_owned()));
        // Current-generation finished helper tracked in live projector.
        runtime.emit_snapshot(
            "chat-main",
            SubagentRunSnapshot::V2(Box::new(make_v2_snapshot(
                "run-current",
                "chat-main",
                "ws-1",
                "gen-current",
                SubagentRole::Reviewer,
                "Current reviewer",
                3_000,
                Some(3_100),
            ))),
        );

        let tool = runtime.build_tool("chat-main".to_owned(), "ws-1".to_owned(), Some(ws_dir.clone()));
        let listed = list_payload(tool.as_ref()).await.expect("list succeeds");
        assert_eq!(listed["status"], serde_json::json!("listed"));
        assert_eq!(
            listed["helpers"],
            serde_json::json!([
                { "runId": "run-current", "label": "Current reviewer", "role": "reviewer" },
                { "runId": "run-newer", "label": "New planner", "role": "planner" },
                { "runId": "run-older", "label": "Old scout", "role": "scout" }
            ])
        );

        // Bot chat has list_helpers = false -> "helpers" key must be omitted.
        let bot_tool = runtime.build_tool("chat-bot".to_owned(), "ws-1".to_owned(), Some(ws_dir.clone()));
        let bot_listed = list_payload(bot_tool.as_ref()).await.expect("bot list succeeds");
        assert!(bot_listed.get("helpers").is_none(), "bot tool must omit helpers: {bot_listed}");

        // Workspace mismatch must fail closed with TS error message.
        let wrong_ws_tool = runtime.build_tool("chat-main".to_owned(), "ws-other".to_owned(), Some(ws_dir));
        let err = list_payload(wrong_ws_tool.as_ref()).await.expect_err("workspace mismatch must fail");
        assert_eq!(err, "This helper conversation is no longer available in this workspace.");
    }
}
