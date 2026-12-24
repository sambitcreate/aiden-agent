//! `GenerationService`: one per process. It admits turns (busy chats and usage or spending
//! limits through [`LimitsPort`]), builds a managed [`RuntimeHarness`] per turn over the chat's
//! journal and the compaction coordinator, gates tool calls through the approval policy and the
//! rule book, projects the run into [`GenerationEvent`]s for its owner, and settles the turn.
//! Commands arrive as [`AgentCommand`]s, through [`GenerationService::handle`] or the
//! [`CommandSender`] of [`GenerationService::start`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_agent_core::{
    AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, AgentTool, BeforeToolCallContext,
    BeforeToolCallResult, CancelSignal, ToolExecution, tool_declaration,
};
use aiden_agent_runtime::cut_off::MAX_CUT_OFF_CONTINUATIONS;
use aiden_agent_runtime::effects::{EffectOwner, EffectStore};
use aiden_agent_runtime::tool_loop_guard::end_run_after_ignored_tool_recovery;
use aiden_agent_runtime::{
    Accounting, AppendEach, BeforeQueuedUser, CompletionRequest, ContinueEvent, Durability, EffectBinding,
    HarnessExtras, HarnessOptions, HostFaultKind, ModelRuntimePort, OutcomeKind, QueueOptions,
    QueueReceipt as RuntimeQueueReceipt, QueueRejection, RetryEvent, RunCallbacks, RunExtras, RunInput, RunOptions,
    RuntimeHarness, SessionPort, TerminalOutcome,
};
use aiden_approvals::coordinator::{ApprovalOutcome as GateOutcome, tool_approval_block_reason};
use aiden_approvals::rules::{RuleMatch, ToolApprovalRuleBook, ToolApprovalRuleTarget};
use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreError};
use aiden_compaction::{
    AccountedSummaryRuntime, CompactionEvent, CompactionListener, CompactionSettings, Coordinator, CoordinatorOptions,
    ProviderRetry, SummaryAccounting, SummaryRequestMeta, SummaryRuntimePort,
};
use aiden_core::{Clock, IdSource, QuitFence};
use aiden_generation_core::contracts::{
    AgentCommand, AgentCommandError, ApprovalDecision, ApprovalOutcome, ApprovalPrompt, CancelOrigin, GenerationEnd,
    GenerationEvent, GenerationEventBody, GenerationOwner, LimitsPort, MemoryFactsPort, ResponseSpend, RunInputMode,
    SpendingPort, StartReceipt, StartTurnParams, StatusPhase, ToolPhase, UsageOwner, UsagePort,
};
use aiden_generation_core::messages::PiModelRef;
use aiden_generation_core::runtime_events::{PiRuntimeIdentity, PiRuntimeLane};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{JsString, Object, Value};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, MessageContent, Model, SystemMessage};
use aiden_protocol::GenerationCancellationOrigin;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

use crate::admission::run_input::PersonWroteHook;
use crate::admission::{
    ActiveGenerations, AppendUserMessageError, AppendUserMessageMeta, ChatRunInputAdmission, ChatRunInputAdmissionDeps,
    ChatRunInputAdmissionRequest, ChatRunInputAdmissionResult, ChatRunInputMode, OwedChatInput, OwedInputHold,
    QueueBlocked, QueueDispatchError, QueueReceipt, RunInputAdmissionError, RunInputGeneration, RunInputMessage,
    RunInputQueue, RunInputRejectionReason, RunInputScreening, RunInputStore,
};
use crate::generation::pi_turn::{PendingPiTurn, PiTurnSlot};
use crate::generation::turn_prep::{PiTurnContextPreparation, TurnPreparationOptions};
use crate::generation::{
    ContextPromptSectionId, ContextTool, GenerationContextOptions, GenerationContextTransform,
    assert_generation_context_capacity, create_generation_context_transform, generation_emergency_user_error,
    model_retains_system_updates,
};
use crate::owed_turns::{ChatOwedTurns, OwedTurnContext, OwedTurnHost, OwedTurnRun, RunSettlement};
use crate::parse::ThinkingLevel;
use crate::projection::{
    Accumulated, Deployment, TurnStart, reconcile_terminal_assistant_projection, should_expose_reasoning, utf16_len,
};
use crate::turn_compaction::TurnCompactionPreferences;
use crate::turn_prompt_cache::{
    CacheAccounting, ChatPromptCacheHost, NoPromptCacheHost, TurnPromptCache, TurnPromptCacheInput,
};
use crate::usage::{NoopUsageRecorder, ResponseUsage, UsageRecorder};

mod stop;

/// The visible text when a turn cannot be built.
pub const START_FAILED: &str = "The response could not start. Try again.";
/// Why a reply asked for while the app quits does not start.
pub const QUITTING: &str = "Aiden is quitting.";
/// The visible text when queued input is refused.
pub const INPUT_REFUSED: &str = "The response is not accepting input right now.";
/// `decideGenerationTerminal` `{ kind: "empty" }`: a completed run with no visible output.
pub const EMPTY_RESPONSE: &str = "The model returned an empty response. Try again.";

pub use crate::model_catalog::ModelCatalog;

/// The tools a chat's turn may call.
pub trait ToolCatalog: Send + Sync {
    /// Tools for one turn of `chat_id`.
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>>;

    /// Tools for the live turn described by `turn` (`createMemoryExtension` reads the turn id and
    /// whether a window attends it for `memoryProvenanceForGeneration`). Defaults to
    /// [`ToolCatalog::tools`].
    fn tools_for_turn(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> Vec<Arc<dyn AgentTool>> {
        let _ = turn;
        self.tools(chat_id)
    }

    /// Connected MCP servers' tools for the live turn (`aiden_mcp::turn::merge_mcp_server_discovery`
    /// already applied exposure and codemode deferral). A catalog that owns MCP connections
    /// overrides this; the default offers none, so a chat with no connectors keeps today's list.
    ///
    /// These are appended after [`ToolCatalog::tools_for_turn`], so a chat's built-in tools keep
    /// their order and bytes whatever connectors exist.
    fn mcp_tools(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> Vec<Arc<dyn AgentTool>> {
        let _ = (chat_id, turn);
        Vec::new()
    }

    /// [`ToolCatalog::mcp_tools`] with each tool's MCP metadata (namespace, label, alias,
    /// description, server instructions and identity) for the turn's `mcp_servers` section and
    /// the context meter. A catalog that owns MCP connections overrides this; the default wraps
    /// [`ToolCatalog::mcp_tools`] with no metadata.
    fn mcp_turn(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> crate::mcp::McpTurnTools {
        crate::mcp::McpTurnTools { tools: self.mcp_tools(chat_id, turn), metadata: Vec::new(), late: None }
    }

    /// `workspaceCodemodeEnabled(...)`: whether this turn runs in the workspace codemode lane (a
    /// workspace chat with its folder and access, not a Bot, no special mode), where the turn
    /// declares `codemode` and `tool_search` over its live callable tools and MCP servers are
    /// deferred behind them. The default keeps today's behaviour: codemode joins a turn only when
    /// its MCP tools were deferred.
    fn codemode_lane(&self, chat_id: &str, turn: &TurnToolContext<'_>) -> bool {
        let _ = (chat_id, turn);
        false
    }

    /// `windowOnlyToolNames`: which of `tools` (this turn's declarations) come from sources that
    /// need the chat's own window (the browser, Aiden's settings tools, simulators, the design
    /// canvas). A windowless turn (an unattended follow-up) declares them and refuses their calls.
    /// The default names none.
    fn window_only_tool_names(
        &self,
        chat_id: &str,
        tools: &[Arc<dyn AgentTool>],
    ) -> std::collections::BTreeSet<String> {
        let _ = (chat_id, tools);
        std::collections::BTreeSet::new()
    }

    /// `prepareContext`'s tool disclosure (`browserDiscovery.prepare(current)`): before each next
    /// step of `chat_id`'s turn, a catalog may add tools a gateway disclosed (and their guidance
    /// message). The default keeps the context unchanged.
    fn prepare_turn_context(
        &self,
        chat_id: &str,
        context: aiden_agent_core::AgentContext,
    ) -> aiden_agent_core::AgentContext {
        let _ = chat_id;
        context
    }

    /// The turn of `chat_id` now starting carries these start options (`StartTurnParams.extra`:
    /// `unattended`, `goalRound`, `workflowResumeGrant`, `excludeToolNames`, ...). Called once
    /// per turn before [`ToolCatalog::tools_for_turn`], so a catalog answers "who does this turn
    /// serve" from the turn's own options (TS `chatTurnAudience(options)`) rather than from the
    /// chat's history. The default ignores them.
    fn begin_turn(&self, chat_id: &str, turn: &crate::unattended_turn::UnattendedTurn) {
        let _ = (chat_id, turn);
    }
}

/// What a [`ToolCatalog`] knows about the turn it builds tools for.
#[derive(Debug, Clone, Copy)]
pub struct TurnToolContext<'a> {
    /// The durable turn id the start carried (`options.turnId`), if any.
    pub turn_id: Option<&'a str>,
    /// The generation's owner.
    pub owner: &'a GenerationOwner,
    /// `runtimeSupportsImages(model)` for the turn's model (`None` when unknown).
    pub supports_images: Option<bool>,
}

impl TurnToolContext<'_> {
    /// `owner.id !== 0`: a desktop window attends the turn (remote and headless owners do not).
    pub fn renderer_attended(&self) -> bool {
        self.owner.kind == aiden_generation_core::contracts::GenerationOwnerKind::Renderer
    }
}

/// An Assistant-mode turn, as its prompt states it.
pub struct AssistantModeTurn<'a> {
    /// `assistant`, `assistant-unattended` or `assistant-automation`.
    pub mode: &'a str,
    /// The turn's tools, connector tools included.
    pub tools: &'a [Arc<dyn AgentTool>],
}

/// The system prompt of a turn.
pub trait PromptSource: Send + Sync {
    /// The prompt of a turn in an Assistant mode (`authoritativeMode` in `llm-client.ts`), with the
    /// context meter's sections. `None` (the default) keeps the workspace chat prompt.
    fn assistant_mode_prompt(&self, _chat_id: &str, _turn: &AssistantModeTurn<'_>) -> Option<(String, Option<Object>)> {
        None
    }

    /// The assembled prompt for `chat_id`.
    fn system_prompt(&self, chat_id: &str, model: &Model) -> String;

    /// Optional head `SystemMessage.sections` (reserved strictly for
    /// [`crate::prompt::AgentsInstructionRefresher`] / [`crate::prompt::ChatMcpServersSection`]
    /// output; never [`crate::prompt::ChatPromptAssembly::prompt_sections`]).
    fn system_sections(&self, _chat_id: &str, _model: &Model) -> Option<Object> {
        None
    }

    /// `llm-client.ts` `workspaceRevision: subagentWorkspaceRevisionV2(workspace)`: the revision
    /// the chat's side-call prefix ledger records with each request, which a cached "full" fork
    /// must match. The default (no workspace record) records none, so no cached fork qualifies.
    fn side_call_workspace_revision(&self, _chat_id: &str) -> Option<String> {
        None
    }

    /// `llm-client.ts` `approvedChatMemoryFacts`: the memory fact lines the chat may still be told,
    /// read when asked (`[]` while memory is off for the chat). The chat's side-call prefix ledger
    /// hands out a request that states a fact only while the fact is still approved, and its
    /// cached-prefix compaction confirms them too. The default (`None`) confirms nothing, so a
    /// request that states a memory fact is never continued.
    fn approved_memory_facts(
        &self,
        _chat_id: &str,
    ) -> Option<aiden_agent_runtime::side_call_prefix::ApprovedMemoryFacts> {
        None
    }

    /// Context-meter breakdown ([`crate::prompt::ChatPromptAssembly::prompt_sections`]: `skills`,
    /// `memory`, `bot-instructions`). Feeds [`GenerationContextOptions::prompt_sections`] only,
    /// never the wire `SystemMessage.sections`.
    fn context_prompt_sections(&self, _chat_id: &str, _model: &Model) -> Option<Object> {
        None
    }

    /// Assembles the system prompt and optional context-meter `prompt_sections` with an optional
    /// [`MemoryFactsPort`] for wave-2 memory-backed prompt assembly (`plan_chat_turn_state`).
    fn assemble_prompt_with_memory(
        &self,
        chat_id: &str,
        model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
    ) -> (String, Option<Object>) {
        (self.system_prompt(chat_id, model), self.context_prompt_sections(chat_id, model))
    }

    /// Plans the turn's frozen chat head and assembles its prompt (`llm-client.ts`: `journaledChatState`
    /// of `branch`, `withApprovedMemoryFacts`, `planChatTurnState`, then assembly with the head's
    /// branch, permission, memory and canvas through `withHeadChatState`). The service journals the
    /// head with the prompt and sends the plan's `<state_update>` after it, so a change since the
    /// head never rewrites system. `None` (the default) keeps
    /// [`PromptSource::assemble_prompt_with_memory`] for a host or turn that states no chat head
    /// (assistant mode, Bots) or whose journal cannot answer [`SessionPort::branch_blocking`].
    fn plan_chat_turn_head(
        &self,
        _chat_id: &str,
        _model: &Model,
        _memory: Option<&dyn MemoryFactsPort>,
        _branch: &[aiden_agent_runtime::SessionEntry],
        _prompt: bool,
    ) -> Option<crate::prompt::PromptHeadPlan> {
        None
    }

    /// Optional per-turn `AGENTS.md` instruction refresher (`llm-client.ts:1708-1745, 5863, 6164`).
    /// Applied before the first model request and refreshed between tool steps in `prepare_next_turn`.
    fn agents_instruction_refresher(&self, _chat_id: &str) -> Option<crate::prompt::AgentsInstructionRefresher> {
        None
    }

    /// Runtime extensions admitted for this turn (e.g. `ask_user_question`, `todo`, `display_image`,
    /// `advisor` from `aiden-extensions`).
    fn turn_extensions(&self, _chat_id: &str) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        Vec::new()
    }

    /// [`PromptSource::turn_extensions`] with what the turn already holds: its own tools (the
    /// advisor's `executorTools` start from them) and its thinking level (the advisor's
    /// `executor.effort`). Defaults to [`PromptSource::turn_extensions`].
    fn turn_extensions_for(
        &self,
        chat_id: &str,
        turn: &TurnExtensionContext<'_>,
    ) -> Vec<Arc<dyn aiden_agent_runtime::RuntimeExtension>> {
        let _ = turn;
        self.turn_extensions(chat_id)
    }

    /// Optional turn-audience tool refusal policy (`aiden_extensions::chat_turn_tool_policy`).
    fn turn_tool_refusal(&self, _chat_id: &str) -> Option<TurnToolRefusalFn> {
        None
    }

    /// Optional streaming tool-call observer for live `render_ui` draft previews (`aiden-ui-draft.ts`).
    fn on_tool_call_stream(&self, _chat_id: &str, _event: ToolCallStreamEvent) {}
}

/// Streaming tool-call lifecycle event forwarded to [`PromptSource::on_tool_call_stream`].
#[derive(Debug, Clone)]
pub enum ToolCallStreamEvent {
    /// Partial or updated tool arguments during streaming.
    Delta { raw_tool_call_id: String, public_tool_call_id: Option<String>, tool_name: String, args: Value },
    /// Tool call arguments finished streaming.
    End { raw_tool_call_id: String },
    /// Tool call failed or was aborted before producing a final artifact.
    Cancel { raw_tool_call_id: String },
    /// Turn ended or aborted; retract any remaining drafts.
    Dispose,
}

/// What [`PromptSource::turn_extensions_for`] knows about the turn.
#[derive(Clone, Copy)]
pub struct TurnExtensionContext<'a> {
    /// The turn's own tools (chat tools, then MCP tools), before any extension's.
    pub tools: &'a [Arc<dyn AgentTool>],
    /// The turn's thinking level (`"off"` when none).
    pub thinking_level: &'a str,
}

/// Callback returning a refusal reason when a tool is unavailable for the turn's audience.
pub type TurnToolRefusalFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

// NOTE R-hooksgoals: the person's Aiden hooks on the shared turn path (desktop, Remote phone turns
// and `aiden-server` all start turns here), `llm-client.ts` `chatHooks`.
/// What the host is told when it builds one turn's chat hooks.
pub struct ChatHooksRequest<'a> {
    /// The chat.
    pub chat_id: &'a str,
    /// The turn's owner (a paired phone's turn is a remote audience: no hooks tool).
    pub owner: &'a GenerationOwner,
    /// The turn's provider (`isAcpHarnessProvider` starts no hooks).
    pub provider_id: &'a str,
    /// Start fields (`mode: "assistant"`, `usageSource`, Bot fields).
    pub extra: &'a Object,
    /// Where hook messages and Aiden's hook notices go: the person, never the model
    /// (`chat:status` `{ phase: "hook_messages" }`).
    pub on_messages: Arc<dyn Fn(Vec<String>) + Send + Sync>,
}

/// One turn's chat hooks (`createWorkspaceChatHooks`), when `runsWorkspaceChatHooks` says the
/// turn runs them.
pub struct TurnChatHooks {
    /// The hooks.
    pub hooks: aiden_hooks::WorkspaceChatHooks,
    /// The hook service the agent's `hooks` tool reads and proposes through; `None` offers no
    /// tool (`offersHooksTool` false: unattended, remote audience, or no service).
    pub tool_service: Option<aiden_hooks::HookService>,
}

/// Builds a turn's chat hooks; `None` when the turn runs none.
pub type ChatHooksFactory = Arc<dyn Fn(&ChatHooksRequest<'_>) -> Option<TurnChatHooks> + Send + Sync>;

/// The hook dispatcher of `service` as the chat hooks read it (`getHookDispatcher`).
pub struct ServiceDispatcher(pub aiden_hooks::HookService);

#[async_trait]
impl aiden_hooks::HookDispatcher for ServiceDispatcher {
    async fn dispatch(
        &self,
        event: aiden_hooks::HookEvent,
        payload: aiden_hooks::HookPayload,
        context: aiden_hooks::HookDispatchContext,
    ) -> Result<aiden_hooks::HookOutcome, String> {
        self.0.dispatcher().dispatch(event, payload, context).await
    }

    fn has_hooks(
        &self,
        event: aiden_hooks::HookEvent,
        scopes: &[aiden_hooks::HookScope],
        tool_name: Option<&str>,
    ) -> bool {
        self.0.dispatcher().has_hooks(event, scopes, tool_name)
    }
}

/// A chat's workspace folder, `None` for a folderless or No-workspace chat.
pub type ChatWorkspaceRootFn = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The shared [`ChatHooksFactory`] over the app's [`aiden_hooks::HookService`]
/// (`runsWorkspaceChatHooks` + `createWorkspaceChatHooks` + `offersHooksTool`): ordinary chats
/// run hooks; Bot chats, the attended Assistant, other usage sources and ACP harness providers
/// start none. A paired phone's turn and an owed (unattended) turn get no `hooks` tool, since only
/// the owner's card on this computer approves a hook. `workspace_root` answers the chat's folder
/// (`None` for a folderless or No-workspace chat).
pub fn workspace_chat_hooks_factory(
    service: aiden_hooks::HookService,
    home_dir: String,
    workspace_root: ChatWorkspaceRootFn,
) -> ChatHooksFactory {
    Arc::new(move |request: &ChatHooksRequest<'_>| {
        let surface = aiden_hooks::HooksToolSurface {
            usage_source: request.extra.get("usageSource").and_then(Value::as_str).map(str::to_owned),
            interaction_surface: request.extra.get("interactionSurface").and_then(Value::as_str).map(str::to_owned),
            bot: request.extra.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty()),
            assistant: request.extra.get("mode").and_then(Value::as_str) == Some("assistant"),
            harness_provider: aiden_goals::core::is_acp_harness_provider(request.provider_id),
            unattended: request.owner.kind == aiden_generation_core::contracts::GenerationOwnerKind::Headless
                || request.owner.id.starts_with("owed:"),
            remote_audience: request.owner.kind == aiden_generation_core::contracts::GenerationOwnerKind::Remote,
            excluded_tool_names: std::collections::HashSet::new(),
        };
        if !aiden_hooks::runs_workspace_chat_hooks(&surface) {
            return None;
        }
        let dispatcher: Arc<dyn aiden_hooks::HookDispatcher> = Arc::new(ServiceDispatcher(service.clone()));
        let on_messages = request.on_messages.clone();
        let hooks = aiden_hooks::WorkspaceChatHooks::new(
            aiden_hooks::WorkspaceChatHookTarget {
                chat_id: request.chat_id.to_owned(),
                workspace_root: workspace_root(request.chat_id),
            },
            &home_dir,
            Arc::new(move || dispatcher.clone()),
            aiden_hooks::WorkspaceChatHookOptions { on_messages: Some(Arc::new(move |lines| on_messages(lines))) },
        );
        let tool_service = aiden_hooks::offers_hooks_tool(&surface).then(|| service.clone());
        Some(TurnChatHooks { hooks, tool_service })
    })
}

/// Start fields carrying an owed turn's already-screened prompt (`options.screenedPrompt`).
pub fn screened_prompt_extra(message_id: &str, context: Option<&str>) -> Object {
    let mut screened = Object::new();
    screened.insert("messageId", Value::from(message_id));
    if let Some(context) = context {
        screened.insert("context", Value::from(context));
    }
    let mut extra = Object::new();
    extra.insert("screenedPrompt", Value::Object(screened));
    extra
}

fn screened_prompt_of(extra: &Object) -> Option<aiden_hooks::ScreenedPrompt> {
    let screened = extra.get("screenedPrompt")?.as_object()?;
    Some(aiden_hooks::ScreenedPrompt {
        message_id: screened.get("messageId")?.as_str()?.to_owned(),
        context: screened.get("context").and_then(Value::as_str).map(str::to_owned),
    })
}

/// `chat:status` `{ phase: "hook_messages", messages }` for `stream_id`.
fn hook_messages_event(owner: &GenerationOwner, stream_id: &str, messages: Vec<String>) -> GenerationEvent {
    let mut fields = Object::new();
    fields.insert("messages", Value::Array(messages.into_iter().map(Value::from).collect()));
    GenerationEvent {
        owner: owner.clone(),
        stream_id: stream_id.to_owned(),
        body: GenerationEventBody::Status { phase: StatusPhase::HookMessages, fields },
    }
}

/// The saved prompt's `hookBlocked` mark, through the chat store (`chatStore.setPromptHookBlock`).
struct ChatStorePromptHookBlocks(Arc<ChatStore>);

#[async_trait]
impl aiden_hooks::PromptHookBlockStore for ChatStorePromptHookBlocks {
    async fn set_prompt_hook_block(
        &self,
        chat_id: &str,
        message_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, String> {
        let bounded = reason.map(aiden_hooks::bounded_hook_blocked_reason);
        self.0.set_prompt_hook_block(chat_id, message_id, bounded.as_deref()).map_err(|err| err.to_string())
    }
}

/// A store that is never written (a host without a chat store).
struct NoPromptHookBlocks;

#[async_trait]
impl aiden_hooks::PromptHookBlockStore for NoPromptHookBlocks {
    async fn set_prompt_hook_block(&self, _: &str, _: &str, _: Option<&str>) -> Result<bool, String> {
        Ok(false)
    }
}

/// The run callbacks with the person's Stop hooks (`onStop: chatHooks.onStop(event)`).
struct StopHookCallbacks {
    inner: Arc<Projector>,
    hooks: aiden_hooks::WorkspaceChatHooks,
}

#[async_trait]
impl RunCallbacks for StopHookCallbacks {
    async fn on_retry(&self, event: RetryEvent) -> Result<(), AgentError> {
        self.inner.on_retry(event).await
    }
    async fn on_continue(&self, event: ContinueEvent) -> Result<(), AgentError> {
        self.inner.on_continue(event).await
    }
    async fn on_stop(&self, event: aiden_agent_runtime::StopEvent) -> Result<Option<String>, AgentError> {
        Ok(self.hooks.on_stop(&event, None).await)
    }
}

/// Opens a chat's journal.
pub trait SessionFactory: Send + Sync {
    /// The chat's journal.
    fn open(&self, chat_id: &str) -> Result<Arc<dyn SessionPort>, String>;
}

/// Where generation events go (the desktop window, Remote's SSE journal, `aiden serve`).
pub trait GenerationSink: Send + Sync {
    /// One event.
    fn emit(&self, event: GenerationEvent);
}

/// What one approval card asks.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalAsk {
    /// One-line summary.
    pub summary: String,
    /// `ToolApprovalDetails`.
    pub details: Option<Value>,
    /// Offered scopes; `None` is once only.
    pub scopes: Option<Vec<ToolApprovalScope>>,
    /// The exact-action rule a remembered grant records.
    pub rule_target: Option<ToolApprovalRuleTarget>,
}

/// The approval policy's verdict for one call.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalNeed {
    /// Run it.
    Allow,
    /// Ask the person.
    Ask(Box<ApprovalAsk>),
    /// Refuse without asking; the model hears `reason` (a rules-page Block in TS `llm-client.ts`).
    Refuse(String),
}

/// Decides which calls need the person (the gate's Ask and Never-ask modes).
pub trait ApprovalPolicy: Send + Sync {
    /// The verdict for `tool_name` with `args`.
    fn review(&self, chat_id: &str, tool_name: &str, args: &Object) -> ApprovalNeed;

    /// The verdict inside a live run, where Auto mode may ask the run's judge and outside content
    /// in the run makes some calls new destinations (`llm-client.ts`: `judgeAvailable`,
    /// `newDestination`, `readsJudge`). Runs off the async runtime and may block for up to the
    /// judge's timeout. Defaults to [`ApprovalPolicy::review`], which never judges: Auto without a
    /// judge asks.
    fn review_in_run(
        &self,
        chat_id: &str,
        tool_name: &str,
        _tool_call_id: &str,
        args: &Object,
        _run: &dyn crate::run_approval::RunApprovalPort,
    ) -> ApprovalNeed {
        self.review(chat_id, tool_name, args)
    }

    /// `settings.approvalModel`: the model the person named in Advanced to judge Auto's calls, as
    /// `(provider id, model id)`. `None` (the default) judges on the chat's own model.
    fn approval_model(&self) -> Option<(String, String)> {
        None
    }

    /// `commandReadingForCall(...)`: the plain-words reading of a shell call's approval card,
    /// with the workspace folder and the home directory as context. The default is no reading
    /// (`llm-client.ts` only builds one for `run_command`).
    fn command_reading(
        &self,
        _chat_id: &str,
        _tool_name: &str,
        _args: &Object,
    ) -> Option<aiden_shared::command_reading::CommandReading> {
        None
    }

    /// `workspaceAutoWouldJudge(...)`: on an Ask-mode card, whether switching this call to Auto
    /// would hand it to the judge (`judgeAvailable`, taint and connector facts come from the run).
    /// The default says no.
    fn auto_would_judge(
        &self,
        _chat_id: &str,
        _tool_name: &str,
        _args: &Object,
        _run: &dyn crate::run_approval::RunApprovalPort,
    ) -> bool {
        false
    }

    /// A tool's own access gate for `tool_name` in `chat_id`, run before the person's PreToolUse
    /// hooks and the gate above (`llm-client.ts`: `authorizeComputerUseAccess(...)` for
    /// `computer_use`). The default is none.
    fn tool_access_gate(&self, _chat_id: &str, _tool_name: &str) -> Option<Arc<dyn ToolAccessGate>> {
        None
    }

    /// `startedChatRunTrust(chatLinks.get(chatId))`: whether a lead whose run held outside
    /// content wrote in this started chat, read when its run starts and when the lead's message
    /// arrives mid-run. Default: no started chats (untainted, judge trusted).
    fn started_chat_run_trust(&self, _chat_id: &str) -> crate::child_chats::service::StartedChatRunTrust {
        crate::child_chats::service::StartedChatRunTrust { tainted: false, judge_trusted: true }
    }

    /// `leadRunTaint.tainted = () => runTaint?.tainted`: the live run of `chat_id` started; its
    /// `child_chats` starts and sends read whether it holds outside content now. Default: ignored.
    fn register_live_run_taint(&self, _chat_id: &str, _tainted: Arc<dyn Fn() -> bool + Send + Sync>) {}

    /// `childChats.interruptedStarts(chatId, starts)`: for the recovery boundary of a turn whose
    /// `child_chats` start calls Aiden quit in the middle of, the chats they had already made.
    /// Default: none known.
    fn interrupted_child_chat_starts(&self, _lead_chat_id: &str, _call_keys: &[String]) -> Option<String> {
        None
    }
}

/// The verdict of a [`ToolAccessGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolAccessVerdict {
    /// Go on to the hooks and the approval gate.
    Allowed,
    /// Block the call; the model hears this reason.
    Refused(String),
}

/// The stream's card port a [`ToolAccessGate`] raises its own card through
/// (`approvals.request(...)` and `takeDecisionPayload(...)?.scope` in `llm-client.ts`).
#[async_trait]
pub trait ToolAccessCards: Send + Sync {
    /// Raises `ask` for `tool_call_id` and waits for the person: the outcome and, for an allow,
    /// the scope they picked. `notification` is what Notification hooks hear.
    async fn request(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        notification: &str,
        ask: ApprovalAsk,
        signal: &CancelSignal,
    ) -> (ApprovalOutcome, Option<ToolApprovalScope>);

    /// Why the stream was cancelled, once it was (`active.get(streamId)?.cancellationOrigin`).
    fn cancellation_origin(&self) -> Option<GenerationCancellationOrigin>;
}

/// One call a [`ToolAccessGate`] decides.
pub struct ToolAccessCall<'a> {
    /// The chat.
    pub chat_id: &'a str,
    /// The generation stream.
    pub stream_id: &'a str,
    /// The model's tool call id.
    pub tool_call_id: &'a str,
    /// The tool.
    pub tool_name: &'a str,
    /// The stream's card port.
    pub cards: Arc<dyn ToolAccessCards>,
    /// The run's abort signal.
    pub signal: &'a CancelSignal,
}

/// A tool's own once-per-chat access gate (the Computer Use access gate).
#[async_trait]
pub trait ToolAccessGate: Send + Sync {
    /// Decides `call`; may raise and await its own card through `call.cards`.
    async fn authorize(&self, call: ToolAccessCall<'_>) -> ToolAccessVerdict;
}

/// The stream's [`ToolAccessCards`] over the service's pending approvals.
struct StreamAccessCards {
    service: Weak<Inner>,
    stream_id: String,
    owner: GenerationOwner,
    chat_hooks: Option<aiden_hooks::WorkspaceChatHooks>,
    /// An unattended turn's stream is detached: its cards settle at once as `detached`.
    unattended: bool,
}

#[async_trait]
impl ToolAccessCards for StreamAccessCards {
    async fn request(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        notification: &str,
        ask: ApprovalAsk,
        signal: &CancelSignal,
    ) -> (ApprovalOutcome, Option<ToolApprovalScope>) {
        let Some(inner) = self.service.upgrade() else {
            return (ApprovalOutcome::Unavailable, None);
        };
        if self.unattended {
            return (ApprovalOutcome::Detached, None);
        }
        let service = GenerationService(inner);
        if let Some(hooks) = &self.chat_hooks {
            hooks.notify(notification, "permission_prompt");
        }
        let approval_id = service.0.deps.ids.uuid();
        let (tx, rx) = oneshot::channel();
        let offered = ask.scopes.clone().unwrap_or_else(|| vec![ToolApprovalScope::Once]);
        lock(&service.0.approvals).insert(
            approval_id.clone(),
            PendingApproval { stream_id: self.stream_id.clone(), owner: self.owner.clone(), offered, reply: tx },
        );
        service.emit(
            &self.owner,
            &self.stream_id,
            GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: approval_id.clone(),
                tool_call_id: tool_call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                summary: JsString::from(ask.summary.as_str()),
                details: ask.details.clone(),
                preview: None,
                reading: None,
                scopes: ask.scopes.clone(),
                auto_would_judge: false,
            }),
        );
        let decision = tokio::select! {
            decision = rx => decision.ok(),
            () = signal.cancelled() => None,
        };
        lock(&service.0.approvals).remove(&approval_id);
        let (outcome, scope) = match decision {
            Some(ApprovalDecision::Allow { scope }) => (ApprovalOutcome::Allowed, Some(scope)),
            Some(ApprovalDecision::Deny) => (ApprovalOutcome::Denied, None),
            Some(ApprovalDecision::Detached) => (ApprovalOutcome::Detached, None),
            None => (ApprovalOutcome::Cancelled, None),
        };
        service.emit(&self.owner, &self.stream_id, GenerationEventBody::ApprovalWithdrawn { approval_id, outcome });
        (outcome, scope)
    }

    fn cancellation_origin(&self) -> Option<GenerationCancellationOrigin> {
        let inner = self.service.upgrade()?;
        let live = lock(&inner.live);
        let entry = live.get(&self.stream_id)?;
        *lock(&entry.cancellation)
    }
}

/// Everything the service runs on.
pub struct ServiceDeps {
    /// Model streams and summaries.
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// Models.
    pub models: Arc<dyn ModelCatalog>,
    /// Tools.
    pub tools: Arc<dyn ToolCatalog>,
    /// System prompts.
    pub prompts: Arc<dyn PromptSource>,
    /// Approval policy.
    pub approvals: Arc<dyn ApprovalPolicy>,
    /// Remembered grants.
    pub rules: Option<Arc<ToolApprovalRuleBook>>,
    /// Admission limits.
    pub limits: Arc<dyn LimitsPort>,
    /// Per-turn usage.
    pub usage: Option<Arc<dyn UsagePort>>,
    /// Per-response spend.
    pub spending: Option<Arc<dyn SpendingPort>>,
    /// Journals.
    pub sessions: Arc<dyn SessionFactory>,
    /// Events.
    pub sink: Arc<dyn GenerationSink>,
    /// Provider retries.
    pub provider_retry: ProviderRetry,
    /// Whether a local model's reasoning is shown (`showLocalModelReasoning`).
    pub show_local_model_reasoning: Option<bool>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
}

struct Live {
    stream_id: String,
    chat_id: String,
    owner: GenerationOwner,
    harness: RuntimeHarness,
    cancellation: Mutex<Option<GenerationCancellationOrigin>>,
    /// Whether a Stop before any answer gives the prompt back.
    take_back: stop::TakeBack,
    /// The turn's streams, warmer and background-summary gate (`stopCacheWarming`).
    cache: Arc<TurnPromptCache>,
    owed_turns: Option<Arc<ChatOwedTurns<OwedTurnContext, GenerationCancellationOrigin>>>,
    /// The turn's visible-turn lease and journal health (TS `piTurnLease`, `piJournalHealthy`).
    pi_turn: PiTurnSlot,
    /// The model the turn's journaled messages project against.
    model: PiModelRef,
    /// The turn's chat hooks (`inputHooks`), screening mid-flight input with `UserPromptSubmit`.
    chat_hooks: Option<aiden_hooks::WorkspaceChatHooks>,
    /// Mid-flight input's `UserPromptSubmit` context (`hookInputContexts`).
    input_contexts: aiden_hooks::RunInputContexts,
    /// The run's approval state (`runTaint`, `judgeTrusted`).
    run_approval: Arc<crate::run_approval::RunApproval>,
    /// Reads the started chat's link when the lead's message arrives (`leadChatInput`).
    approvals: Arc<dyn ApprovalPolicy>,
}

fn queue_blocked_from_rejection(rejection: QueueRejection) -> QueueBlocked {
    match rejection {
        QueueRejection::NotActive => QueueBlocked::NotActive,
        QueueRejection::Cancelled => QueueBlocked::Cancelled,
        QueueRejection::InvalidMessage => QueueBlocked::InvalidMessage,
        QueueRejection::Capacity => QueueBlocked::Capacity,
    }
}

fn map_runtime_receipt(receipt: RuntimeQueueReceipt) -> QueueReceipt {
    match receipt {
        RuntimeQueueReceipt::Accepted(kind) => QueueReceipt::accepted(match kind {
            aiden_agent_runtime::QueueKind::Steer => RunInputQueue::Steer,
            aiden_agent_runtime::QueueKind::FollowUp => RunInputQueue::FollowUp,
        }),
        RuntimeQueueReceipt::Rejected(rejection) => QueueReceipt::rejected(queue_blocked_from_rejection(rejection)),
    }
}

#[async_trait]
impl RunInputGeneration for Live {
    fn chat_id(&self) -> &str {
        &self.chat_id
    }

    fn owner_document_id(&self) -> &str {
        &self.owner.id
    }

    fn cancel_requested(&self) -> bool {
        lock(&self.cancellation).is_some()
    }

    fn queue_admission_blocked(&self) -> Option<QueueBlocked> {
        self.harness.queue_admission_blocked().map(queue_blocked_from_rejection)
    }

    fn queue_steer(
        &self,
        message: &AgentMessage,
        visible_chat_message_id: &str,
    ) -> Result<QueueReceipt, QueueDispatchError> {
        let receipt = self.harness.queue_steer_with_options(
            message.clone(),
            QueueOptions { visible_chat_message_id: Some(visible_chat_message_id.to_owned()) },
        );
        Ok(map_runtime_receipt(receipt))
    }

    fn queue_follow_up(
        &self,
        message: &AgentMessage,
        visible_chat_message_id: &str,
    ) -> Result<QueueReceipt, QueueDispatchError> {
        let receipt = self.harness.queue_follow_up_with_options(
            message.clone(),
            QueueOptions { visible_chat_message_id: Some(visible_chat_message_id.to_owned()) },
        );
        Ok(map_runtime_receipt(receipt))
    }

    fn hold_owed_turn(&self) -> Option<Box<dyn OwedInputHold>> {
        self.owed_turns.as_ref()?.hold(&self.stream_id).map(|hold| Box::new(hold) as Box<dyn OwedInputHold>)
    }

    /// `inputHooks.screen`: `UserPromptSubmit` for a steer or queued follow-up; a refusal is
    /// shown to the person as a hook message.
    async fn screen(&self, text: &str, message_id: &str) -> Option<RunInputScreening> {
        let hooks = self.chat_hooks.as_ref()?;
        let key = format!("UserPromptSubmit:{}:{}:{message_id}", self.chat_id, self.stream_id);
        match aiden_hooks::screen_run_input_with_hooks(hooks, text, key, None).await {
            Ok(Some(context)) => Some(RunInputScreening::context(context)),
            Ok(None) => Some(RunInputScreening::default()),
            Err(blocked) => {
                hooks_report(hooks, &blocked);
                Some(RunInputScreening::blocked(blocked))
            }
        }
    }

    fn attach_context(&self, timestamp: f64, text: &str, message_id: &str, context: &str) {
        self.input_contexts.attach(timestamp as i64, text, Some(message_id), context);
    }

    fn has_lead_chat_input(&self) -> bool {
        true
    }

    /// `leadChatInput`: the lead steered or queued a message here; if its run held outside
    /// content (`chatLinks.get(chatId)?.leadTainted`), so does this one from now on.
    async fn lead_chat_input(&self) -> Result<(), String> {
        if self.approvals.started_chat_run_trust(&self.chat_id).tainted {
            self.run_approval.lead_chat_input();
        }
        Ok(())
    }

    /// `outsideInput: () => runTaint?.markOutside()`.
    fn note_outside_input(&self) {
        self.run_approval.mark_outside();
    }
}

/// Shows one line to the person through the hooks' reporter.
fn hooks_report(hooks: &aiden_hooks::WorkspaceChatHooks, line: &str) {
    hooks.report_lines(vec![line.to_owned()]);
}

/// `createHooksTool({ requestApproval })`: a hook proposal's card on the owner's computer, once
/// only, answered by the person (never Full access or a remembered approval).
fn hooks_tool_approval(
    service: Weak<Inner>,
    owner: GenerationOwner,
    stream_id: String,
    hooks: aiden_hooks::WorkspaceChatHooks,
) -> aiden_hooks::HooksToolApprovalFn {
    Arc::new(move |tool_call_id: String, card: aiden_hooks::HooksToolApprovalCard, signal: CancelSignal| {
        let service = service.clone();
        let owner = owner.clone();
        let stream_id = stream_id.clone();
        let hooks = hooks.clone();
        Box::pin(async move {
            let Some(inner) = service.upgrade() else {
                return Ok(aiden_hooks::HooksToolApprovalOutcome::Unavailable);
            };
            let service = GenerationService(inner);
            hooks.notify("Aiden needs your permission to save a hook", "permission_prompt");
            let details = serde_json::to_value(&card.details).map_err(|err| err.to_string())?;
            let approval_id = service.0.deps.ids.uuid();
            let (tx, rx) = oneshot::channel();
            lock(&service.0.approvals).insert(
                approval_id.clone(),
                PendingApproval {
                    stream_id: stream_id.clone(),
                    owner: owner.clone(),
                    offered: vec![ToolApprovalScope::Once],
                    reply: tx,
                },
            );
            service.emit(
                &owner,
                &stream_id,
                GenerationEventBody::Approval(ApprovalPrompt {
                    approval_id: approval_id.clone(),
                    tool_call_id,
                    tool_name: aiden_hooks::HOOKS_TOOL_NAME.to_owned(),
                    summary: JsString::from(card.summary.as_str()),
                    details: Some(Value::from(details)),
                    preview: None,
                    reading: None,
                    scopes: None,
                    auto_would_judge: false,
                }),
            );
            let decision = tokio::select! {
                decision = rx => decision.ok(),
                () = signal.cancelled() => None,
            };
            lock(&service.0.approvals).remove(&approval_id);
            let (outcome, result) = match decision {
                Some(ApprovalDecision::Allow { .. }) => {
                    (ApprovalOutcome::Allowed, aiden_hooks::HooksToolApprovalOutcome::Allowed)
                }
                Some(ApprovalDecision::Deny) => {
                    (ApprovalOutcome::Denied, aiden_hooks::HooksToolApprovalOutcome::Denied)
                }
                Some(ApprovalDecision::Detached) => {
                    (ApprovalOutcome::Detached, aiden_hooks::HooksToolApprovalOutcome::Unavailable)
                }
                None => (ApprovalOutcome::Cancelled, aiden_hooks::HooksToolApprovalOutcome::Cancelled),
            };
            service.emit(&owner, &stream_id, GenerationEventBody::ApprovalWithdrawn { approval_id, outcome });
            Ok(result)
        })
    })
}

struct ServiceActiveGenerations(Weak<Inner>);

impl ActiveGenerations for ServiceActiveGenerations {
    fn get(&self, stream_id: &str) -> Option<Arc<dyn RunInputGeneration>> {
        let inner = self.0.upgrade()?;
        let live = lock(&inner.live).get(stream_id)?.clone();
        Some(live as Arc<dyn RunInputGeneration>)
    }
}

struct ChatStoreRunInputStore {
    store: Arc<ChatStore>,
    service: Weak<Inner>,
}

#[async_trait]
impl RunInputStore for ChatStoreRunInputStore {
    async fn append_user_message(
        &self,
        chat_id: &str,
        message: &RunInputMessage,
        meta: AppendUserMessageMeta<'_>,
    ) -> Result<(), AppendUserMessageError> {
        let mut obj = Object::new();
        obj.insert("id", Value::from(message.id.clone()));
        obj.insert("role", Value::from("user"));
        obj.insert("content", Value::from(message.content.clone()));
        if let Some(notice) = &message.notice {
            obj.insert("notice", notice.clone());
        }
        if let Some(crate::admission::ChatInputSource::Voice) = message.input_source {
            obj.insert("inputSource", Value::from("voice"));
        }
        if message.from_lead_chat {
            obj.insert("fromLeadChat", Value::from(true));
        }
        self.store
            .append_message(
                chat_id,
                &Value::Object(obj),
                AppendMeta { is_current: Some(meta.is_current), reject_feature_owned: false, ..AppendMeta::default() },
            )
            .map(|_| {
                if let Some(inner) = self.service.upgrade() {
                    inner.input_committed(chat_id);
                }
            })
            .map_err(|err| match err {
                ChatStoreError::ReconciliationRequired { .. } => AppendUserMessageError::ReconciliationRequired,
                other => AppendUserMessageError::Failed(other.to_string()),
            })
    }

    async fn read_chat_message_ids(&self, chat_id: &str) -> Result<Option<Vec<String>>, String> {
        let chat = self.store.get(chat_id).map_err(|e| e.to_string())?;
        Ok(chat.map(|obj| {
            obj.get("messages")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned)).collect())
                .unwrap_or_default()
        }))
    }
}

/// `durability.beforeQueuedUser` (llm-client.ts): queued guidance the harness reads without a
/// host-committed visible message is saved to the visible chat first, and its id returned.
struct ChatStoreQueuedUser {
    store: Arc<ChatStore>,
    chat_id: String,
    provider_id: String,
    model: String,
}

#[async_trait]
impl BeforeQueuedUser for ChatStoreQueuedUser {
    async fn project(&self, message: &AgentMessage, signal: &CancelSignal) -> Result<String, AgentError> {
        // TS accepts only string content; a Rust run input is text-only blocks.
        let text = match message {
            AgentMessage::User(user) => match &user.content {
                MessageContent::Text(text) => Some(text.clone()),
                MessageContent::Blocks(blocks) if blocks.iter().all(|b| matches!(b, aiden_pi_ai::Content::Text(_))) => {
                    Some(aiden_agent_core::message::user_text(user))
                }
                MessageContent::Blocks(_) => None,
            },
            _ => None,
        };
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Err(AgentError::new("Queued guidance must contain text."));
        };
        // ChatStore writes are not abortable; never start one after Stop.
        if signal.is_cancelled() {
            return Err(AgentError::new("The response stopped before guidance was saved."));
        }
        let mut obj = Object::new();
        obj.insert("role", Value::from("user"));
        obj.insert("content", Value::from(text));
        obj.insert("model", Value::from(self.model.clone()));
        let chat = self
            .store
            .append_message(
                &self.chat_id,
                &Value::Object(obj),
                AppendMeta {
                    provider_id: Some(self.provider_id.clone()),
                    model: Some(self.model.clone()),
                    ..AppendMeta::default()
                },
            )
            .map_err(|err| AgentError::new(err.to_string()))?;
        let visible = chat.get("messages").and_then(Value::as_array).and_then(|messages| messages.last());
        match visible {
            Some(visible) if visible.get("role").and_then(Value::as_str) == Some("user") => visible
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| AgentError::new("Queued guidance was not saved in the visible chat.")),
            _ => Err(AgentError::new("Queued guidance was not saved in the visible chat.")),
        }
    }
}

struct PendingApproval {
    stream_id: String,
    owner: GenerationOwner,
    offered: Vec<ToolApprovalScope>,
    reply: oneshot::Sender<ApprovalDecision>,
}

type ChatDeletingProbe = Arc<dyn Fn(&str) -> bool + Send + Sync>;
type ReasoningVisibilityProbe = Arc<dyn Fn() -> Option<bool> + Send + Sync>;
type CompactionPreferencesProbe = Arc<dyn Fn() -> TurnCompactionPreferences + Send + Sync>;

/// Optional turn continuation & context-transform hook (used by subagent `SubagentChatBatch`
/// so a parent turn steered while foreground helpers work resumes automatically with their report).
#[async_trait]
pub trait TurnContinuationHook: Send + Sync {
    async fn finish_turn(
        &self,
        chat_id: &str,
        turn: &aiden_agent_core::CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<aiden_agent_core::TurnAction>, AgentError>;

    fn transform_context(&self, chat_id: &str, messages: Vec<AgentMessage>) -> Vec<AgentMessage>;
}

/// Told about each turn once its stream is registered and before its first request, so a host can
/// watch the stream from its start (`initialization.loadMonitor`).
pub type TurnRegisteredHook = Arc<dyn Fn(&str, &GenerationOwner, &StartTurnParams) + Send + Sync>;

struct Inner {
    deps: ServiceDeps,
    usage_recorder: Mutex<Arc<dyn UsageRecorder>>,
    memory_facts: Mutex<Option<Arc<dyn MemoryFactsPort>>>,
    effect_store: Mutex<Option<Arc<EffectStore>>>,
    chat_store: Mutex<Option<Arc<ChatStore>>>,
    owed_turns: Mutex<Option<Arc<ChatOwedTurns<OwedTurnContext, GenerationCancellationOrigin>>>>,
    is_chat_deleting: Mutex<Option<ChatDeletingProbe>>,
    show_local_model_reasoning: Mutex<Option<ReasoningVisibilityProbe>>,
    compaction_preferences: Mutex<Option<CompactionPreferencesProbe>>,
    retry_wait_on_clock: std::sync::atomic::AtomicBool,
    on_person_wrote: Mutex<Option<PersonWroteHook>>,
    turn_registered: Mutex<Option<TurnRegisteredHook>>,
    quit: Mutex<QuitFence>,
    admission: Mutex<Option<Arc<ChatRunInputAdmission>>>,
    chat_hooks: Mutex<Option<ChatHooksFactory>>,
    turn_continuation: Mutex<Option<Arc<dyn TurnContinuationHook>>>,
    prompt_cache: Mutex<Arc<dyn ChatPromptCacheHost>>,
    /// Settled turns whose warmer waits for the host to save the reply.
    settling_caches: Mutex<HashMap<String, Arc<TurnPromptCache>>>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    /// Settled turns whose host has not yet committed or rolled back their visible-turn lease.
    pending_pi_turns: Mutex<HashMap<String, PendingPiTurn>>,
    approvals: Mutex<HashMap<String, PendingApproval>>,
    thinking: Mutex<HashMap<String, Option<String>>>,
}

/// `queuedGuidanceText`: what the person typed in queued messages, or `None` when there is nothing.
fn queued_guidance_text(messages: &[AgentMessage]) -> Option<Vec<JsString>> {
    let texts: Vec<JsString> = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::User(user) => match &user.content {
                MessageContent::Text(text) => (!text.trim().is_empty()).then(|| JsString::from(text.as_str())),
                MessageContent::Blocks(blocks) => {
                    let joined: String = blocks
                        .iter()
                        .filter_map(|block| match block {
                            aiden_pi_ai::Content::Text(text) => Some(text.text.as_str()),
                            _ => None,
                        })
                        .collect();
                    (!joined.trim().is_empty()).then(|| JsString::from(joined.as_str()))
                }
            },
            _ => None,
        })
        .collect();
    (!texts.is_empty()).then_some(texts)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The generation service. Cheap to clone.
#[derive(Clone)]
pub struct GenerationService(Arc<Inner>);

/// Sends commands to a started service.
#[derive(Clone)]
pub struct CommandSender(mpsc::UnboundedSender<AgentCommand>);

impl CommandSender {
    /// Queues `command`; `false` once the service stopped.
    pub fn send(&self, command: AgentCommand) -> bool {
        self.0.send(command).is_ok()
    }
}

impl GenerationService {
    /// A service over `deps`.
    pub fn new(deps: ServiceDeps) -> Self {
        Self(Arc::new(Inner {
            deps,
            usage_recorder: Mutex::new(Arc::new(NoopUsageRecorder)),
            memory_facts: Mutex::new(None),
            effect_store: Mutex::new(None),
            chat_store: Mutex::new(None),
            owed_turns: Mutex::new(None),
            is_chat_deleting: Mutex::new(None),
            show_local_model_reasoning: Mutex::new(None),
            compaction_preferences: Mutex::new(None),
            retry_wait_on_clock: std::sync::atomic::AtomicBool::new(false),
            on_person_wrote: Mutex::new(None),
            turn_registered: Mutex::new(None),
            quit: Mutex::default(),
            admission: Mutex::new(None),
            chat_hooks: Mutex::new(None),
            turn_continuation: Mutex::new(None),
            prompt_cache: Mutex::new(Arc::new(NoPromptCacheHost)),
            settling_caches: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            pending_pi_turns: Mutex::new(HashMap::new()),
            approvals: Mutex::new(HashMap::new()),
            thinking: Mutex::new(HashMap::new()),
        }))
    }

    /// Attaches a per-response [`UsageRecorder`] (replacing the default [`NoopUsageRecorder`]).
    /// Desktop and `aiden serve` plug `aiden-limits`' `UsageStore` into this port.
    pub fn with_usage_recorder(self, recorder: Arc<dyn UsageRecorder>) -> Self {
        *lock(&self.0.usage_recorder) = recorder;
        self
    }

    /// Replaces the per-response [`UsageRecorder`] at runtime.
    pub fn set_usage_recorder(&self, recorder: Arc<dyn UsageRecorder>) {
        *lock(&self.0.usage_recorder) = recorder;
    }

    /// Attaches the host's chat hooks ([`ChatHooksFactory`]): every turn the factory answers for
    /// runs the person's Aiden hooks (`SessionStart`, `UserPromptSubmit`, `PreToolUse`,
    /// `PostToolUse`, `Stop`, `Notification`) and may offer the agent's `hooks` tool.
    pub fn with_chat_hooks(self, factory: ChatHooksFactory) -> Self {
        *lock(&self.0.chat_hooks) = Some(factory);
        self
    }

    /// Attaches an optional [`TurnContinuationHook`] (e.g. subagent `SubagentChatBatch`).
    pub fn with_turn_continuation(self, hook: Arc<dyn TurnContinuationHook>) -> Self {
        *lock(&self.0.turn_continuation) = Some(hook);
        self
    }

    /// Attaches the host's prompt-cache settings and windows ([`ChatPromptCacheHost`]).
    pub fn with_prompt_cache(self, host: Arc<dyn ChatPromptCacheHost>) -> Self {
        *lock(&self.0.prompt_cache) = host;
        self
    }

    /// Attaches a [`MemoryFactsPort`] for wave-2 memory-backed prompt assembly.
    pub fn with_memory_facts(self, memory: Arc<dyn MemoryFactsPort>) -> Self {
        *lock(&self.0.memory_facts) = Some(memory);
        self
    }

    /// Replaces the [`MemoryFactsPort`] at runtime.
    pub fn set_memory_facts(&self, memory: Option<Arc<dyn MemoryFactsPort>>) {
        *lock(&self.0.memory_facts) = memory;
    }

    /// The configured [`ModelRuntimePort`].
    pub fn runtime_port(&self) -> Arc<dyn ModelRuntimePort> {
        self.0.deps.runtime.clone()
    }

    /// Where the summary requests of a compaction outside a turn are counted, as a turn's are.
    pub fn summary_accounting(&self, owner: UsageOwner, model: Model, local: bool) -> SummaryAccounting {
        let deps = &self.0.deps;
        summary_accounting(SummaryAccountingTarget {
            recorder: lock(&self.0.usage_recorder).clone(),
            spending: deps.spending.clone(),
            owner,
            model,
            local,
            clock: deps.clock.clone(),
            ids: deps.ids.clone(),
        })
    }

    /// Attaches a durable tool-effect store (`EffectStore`) for wave-2 crash-safe dispatch.
    pub fn with_effect_store(self, store: Arc<EffectStore>) -> Self {
        *lock(&self.0.effect_store) = Some(store);
        self
    }

    /// Attaches the chat transcript store and wires [`ChatRunInputAdmission`] around live runs.
    pub fn with_chat_store(self, store: Arc<ChatStore>) -> Self {
        *lock(&self.0.chat_store) = Some(store.clone());
        if lock(&self.0.admission).is_none() {
            let weak = Arc::downgrade(&self.0);
            let is_chat_deleting = {
                let weak = weak.clone();
                Arc::new(move |chat_id: &str| {
                    weak.upgrade()
                        .and_then(|inner| lock(&inner.is_chat_deleting).clone())
                        .is_some_and(|probe| probe(chat_id))
                })
            };
            let on_person_wrote: PersonWroteHook = {
                let weak = weak.clone();
                Arc::new(move |chat_id: &str| {
                    let Some(inner) = weak.upgrade() else { return Ok(()) };
                    let Some(hook) = lock(&inner.on_person_wrote).clone() else { return Ok(()) };
                    hook(chat_id)
                })
            };
            let clock = self.0.deps.clock.clone();
            let ids = self.0.deps.ids.clone();
            let admission = ChatRunInputAdmission::new(ChatRunInputAdmissionDeps {
                active: Arc::new(ServiceActiveGenerations(weak.clone())),
                is_chat_deleting,
                store: Arc::new(ChatStoreRunInputStore { store, service: weak }),
                on_person_wrote: Some(on_person_wrote),
                now: Arc::new(move || clock.now_ms() as f64),
                new_message_id: Arc::new(move || format!("message_{}", ids.uuid())),
            });
            *lock(&self.0.admission) = Some(Arc::new(admission));
        }
        self
    }

    /// Attaches an [`OwedTurnHost`] to start queued input that a settled run ended without reading.
    pub fn with_owed_turn_host(
        self,
        host: Arc<dyn OwedTurnHost<OwedTurnContext, GenerationCancellationOrigin>>,
    ) -> Self {
        *lock(&self.0.owed_turns) = Some(Arc::new(ChatOwedTurns::new(host)));
        self
    }

    /// Registers a probe identifying chats currently being deleted (blocks run-input admission).
    pub fn with_is_chat_deleting(self, probe: Arc<dyn Fn(&str) -> bool + Send + Sync>) -> Self {
        *lock(&self.0.is_chat_deleting) = Some(probe);
        self
    }

    /// Reads `showLocalModelReasoning` at each turn's start instead of the fixed
    /// [`ServiceDeps::show_local_model_reasoning`], as TS reads settings per turn.
    pub fn with_show_local_model_reasoning(self, probe: Arc<dyn Fn() -> Option<bool> + Send + Sync>) -> Self {
        *lock(&self.0.show_local_model_reasoning) = Some(probe);
        self
    }

    /// Reads the saved compaction engine and model budgets at each turn's start, as TS reads
    /// settings per turn. Without it automatic compaction uses the defaults.
    pub fn with_compaction_preferences(self, probe: Arc<dyn Fn() -> TurnCompactionPreferences + Send + Sync>) -> Self {
        *lock(&self.0.compaction_preferences) = Some(probe);
        self
    }

    /// Turns' retry delays wait on [`ServiceDeps::clock`], the clock their `retryAt` countdown
    /// reads ([`HarnessExtras::retry_wait_on_clock`]).
    pub fn with_retry_wait_on_clock(self) -> Self {
        self.0.retry_wait_on_clock.store(true, std::sync::atomic::Ordering::SeqCst);
        self
    }

    /// Registers a [`TurnRegisteredHook`].
    pub fn with_turn_registered(self, hook: TurnRegisteredHook) -> Self {
        *lock(&self.0.turn_registered) = Some(hook);
        self
    }

    /// Shares the app's [`QuitFence`]: no reply starts once it is committed.
    pub fn with_quit_fence(self, quit: QuitFence) -> Self {
        *lock(&self.0.quit) = quit;
        self
    }

    fn is_quitting(&self) -> bool {
        lock(&self.0.quit).is_committed()
    }

    /// Registers an `onPersonWrote` callback fired once run-input admission commits user text.
    pub fn with_on_person_wrote(self, hook: PersonWroteHook) -> Self {
        *lock(&self.0.on_person_wrote) = Some(hook);
        self
    }

    /// Attaches a custom [`ChatRunInputAdmission`] directly.
    pub fn with_run_input_admission(self, admission: Arc<ChatRunInputAdmission>) -> Self {
        *lock(&self.0.admission) = Some(admission);
        self
    }

    /// Shuts down pending owed turns on app quit.
    pub fn shut_down_owed_turns(&self) {
        if let Some(owed) = lock(&self.0.owed_turns).as_ref() {
            owed.shut_down();
        }
    }

    /// Marks every live foreground run as interrupted for a graceful app quit (`abortAll`).
    /// Shuts down owed turns before aborting live harnesses so no queued/owed turn starts during
    /// teardown, stops idle cache warmers, and closes pending approval waits. No reply starts
    /// afterwards.
    pub fn abort_all_for_shutdown(&self) {
        lock(&self.0.quit).commit();
        self.shut_down_owed_turns();
        let harnesses: Vec<_> = lock(&self.0.live).values().map(|entry| entry.harness.clone()).collect();
        for harness in harnesses {
            harness.abort_for_shutdown();
        }
        aiden_agent_runtime::cache_warming::stop_all_pi_cache_warmers();
        let pending: Vec<_> = lock(&self.0.approvals).drain().collect();
        drop(pending);
    }

    /// `shutdown()`: stop every live run, then wait up to `grace` for them to settle. Returns
    /// whether all of them did.
    pub async fn shutdown(&self, grace: std::time::Duration) -> bool {
        self.abort_all_for_shutdown();
        let settled = async {
            while !lock(&self.0.live).is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(grace, settled).await.is_ok()
    }

    /// Every live turn as `(stream_id, chat_id)`, whoever owns it.
    pub fn live_turns(&self) -> Vec<(String, String)> {
        lock(&self.0.live).values().map(|live| (live.stream_id.clone(), live.chat_id.clone())).collect()
    }

    /// Stops `stream_id` because its workspace's access, folder or record is changing
    /// (`cancelGeneration(id, "workspace-authority-change")`), whoever owns it.
    pub fn cancel_for_workspace_change(&self, stream_id: &str) {
        let owner = lock(&self.0.live).get(stream_id).map(|live| live.owner.clone());
        if let Some(owner) = owner {
            self.cancel(
                stream_id,
                &owner,
                CancelOrigin::Lifecycle(GenerationCancellationOrigin::WorkspaceAuthorityChange),
            );
        }
    }

    /// The live `stream_id` currently running for `chat_id`, if any.
    pub fn stream_id_for_chat(&self, chat_id: &str) -> Option<String> {
        lock(&self.0.live).values().find(|live| live.chat_id == chat_id).map(|live| live.stream_id.clone())
    }

    /// Admits a steer or follow-up input through [`ChatRunInputAdmission`] when configured.
    pub async fn admit_run_input(
        &self,
        request: ChatRunInputAdmissionRequest,
    ) -> Result<ChatRunInputAdmissionResult, RunInputAdmissionError> {
        let Some(admission) = lock(&self.0.admission).clone() else {
            return Ok(ChatRunInputAdmissionResult::refused(RunInputRejectionReason::RunNotActive, false, None));
        };
        admission.admit(request).await
    }

    /// Starts the command loop on the current tokio runtime.
    pub fn start(&self) -> CommandSender {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentCommand>();
        let service = self.clone();
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                service.handle(command);
            }
        });
        CommandSender(tx)
    }

    /// Whether `chat_id` has a live turn or an owed turn waiting on an in-flight input save.
    pub fn is_busy(&self, chat_id: &str) -> bool {
        lock(&self.0.live).values().any(|live| live.chat_id == chat_id)
            || lock(&self.0.owed_turns).as_ref().is_some_and(|owed| owed.is_holding(chat_id))
    }

    /// Handles one command. Turns run on the current tokio runtime.
    pub fn handle(&self, command: AgentCommand) {
        match command {
            AgentCommand::StartTurn { stream_id, owner, params, reply } => {
                reply(self.start_turn(stream_id, owner, *params))
            }
            AgentCommand::RunInput { stream_id, owner, mode, text, reply } => {
                if let Some(admission) = lock(&self.0.admission).clone() {
                    let live_owner = lock(&self.0.live).get(&stream_id).map(|entry| entry.owner.clone());
                    if let Some(expected_owner) = live_owner
                        && expected_owner != owner
                    {
                        reply(Err(AgentCommandError::NotOwner));
                        return;
                    }
                    let req = ChatRunInputAdmissionRequest {
                        mode: match mode {
                            RunInputMode::Steer => ChatRunInputMode::Steer,
                            RunInputMode::FollowUp => ChatRunInputMode::Queue,
                        },
                        owner_document_id: Some(owner.id),
                        ..ChatRunInputAdmissionRequest::new(stream_id, ChatRunInputMode::Steer, String::from(text))
                    };
                    tokio::spawn(async move {
                        let outcome = match admission.admit(req).await {
                            Ok(res) if res.admitted => Ok(()),
                            Ok(_) => Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned())),
                            Err(err) => Err(AgentCommandError::Failed(err.to_string())),
                        };
                        reply(outcome);
                    });
                } else {
                    reply(self.run_input(&stream_id, &owner, mode, text));
                }
            }
            AgentCommand::Cancel { stream_id, owner, origin } => self.cancel(&stream_id, &owner, origin),
            AgentCommand::Approve { approval_id, owner, decision, reply } => {
                reply(self.approve(&approval_id, &owner, decision))
            }
            AgentCommand::SetThinkingLevel { chat_id, level, reply, .. } => {
                lock(&self.0.thinking).insert(chat_id, level);
                reply(Ok(()));
            }
        }
    }

    /// The saved chat, not the request, decides the turn's workspace and whether it is the
    /// attended Assistant (`authoritativeChatWorkspaceId`, `authoritativeChatGenerationMode`).
    fn bind_to_saved_chat(&self, params: &mut StartTurnParams) -> Result<(), AgentCommandError> {
        use aiden_generation_core::workspace_authority::{
            authoritative_chat_generation_mode, authoritative_chat_workspace_id,
        };
        let store = lock(&self.0.chat_store).clone();
        let Some(chat) = store.and_then(|store| store.get_meta(&params.chat_id).ok().flatten()) else {
            return Ok(());
        };
        let refused = |message: &str| AgentCommandError::Failed(message.to_owned());
        let persisted = chat.get("workspaceId").and_then(Value::as_str);
        if let Some(requested) = params.extra.get("workspaceId").and_then(Value::as_str) {
            authoritative_chat_workspace_id(persisted, Some(requested)).map_err(refused)?;
        }
        let requested = params.extra.get("mode").and_then(Value::as_str);
        match authoritative_chat_generation_mode(persisted, requested).map_err(refused)?.map(str::to_owned) {
            Some(mode) => drop(params.extra.insert("mode", mode.into())),
            None => drop(params.extra.remove("mode")),
        }
        Ok(())
    }

    fn start_turn(
        &self,
        stream_id: String,
        owner: GenerationOwner,
        mut params: StartTurnParams,
    ) -> Result<StartReceipt, AgentCommandError> {
        let deps = &self.0.deps;
        if self.is_quitting() {
            return Err(AgentCommandError::Failed(QUITTING.to_owned()));
        }
        if self.is_busy(&params.chat_id) || lock(&self.0.live).contains_key(&stream_id) {
            return Err(AgentCommandError::Busy);
        }
        self.bind_to_saved_chat(&mut params)?;
        let usage_owner = UsageOwner::Chat(params.chat_id.clone());
        if let Some(notice) = deps.limits.check_admission(&usage_owner, &params.provider_id, &params.model) {
            return Err(AgentCommandError::Limited(notice));
        }
        let Some((model, deployment)) = deps.models.resolve(&params.provider_id, &params.model) else {
            return Err(AgentCommandError::Failed(START_FAILED.to_owned()));
        };
        // `syncChatMessagesToPiSession(promptJournal, priorVisibleMessages, …)`: the saved chat is
        // the authority, so the journal is re-healed from it before every prompt (the current
        // prompt is journaled by the harness append, with its own visible marker).
        let prior_visible = lock(&self.0.chat_store)
            .as_ref()
            .map(|store| {
                crate::generation::pi_turn::prior_visible_messages(
                    store.as_ref(),
                    &params.chat_id,
                    params.visible_message_id.as_deref(),
                )
            })
            .unwrap_or_default();
        let max_images = deps.models.max_images_override(&params.provider_id, &params.model);
        let media_limits = crate::generation::chat_media::admit_images(&params, &prior_visible, &model, max_images)?;
        let session =
            deps.sessions.open(&params.chat_id).map_err(|_| AgentCommandError::Failed(START_FAILED.to_owned()))?;
        let pi_model = crate::generation::pi_turn::model_ref(&model);
        let thinking_level = params
            .thinking_level
            .clone()
            .or_else(|| lock(&self.0.thinking).get(&params.chat_id).cloned().flatten())
            .unwrap_or_else(|| "off".to_owned());
        // Compaction events reach the timeline through this slot: its projector needs the harness.
        let compaction_projector: Arc<Mutex<Option<Weak<Projector>>>> = Arc::default();
        let usage_recorder = lock(&self.0.usage_recorder).clone();
        let compaction_probe = lock(&self.0.compaction_preferences).clone();
        let compaction = compaction_probe.map(|probe| probe()).unwrap_or_default();
        let harness_provider = aiden_goals::core::is_acp_harness_provider(&params.provider_id);
        let coordinator = Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: deps.runtime.clone(),
            model: model.clone(),
            thinking_level: Some(thinking_level.clone()),
            // An agent harness compacts its own session.
            settings: CompactionSettings { enabled: !harness_provider, ..compaction.settings(&model) },
            provider_retry: deps.provider_retry,
            clock: deps.clock.clone(),
            ids: deps.ids.clone(),
            on_event: Some(self.compaction_listener(&stream_id, &compaction_projector)),
        })
        .map_err(AgentCommandError::Failed)?
        .with_engine_checked(compaction.engine)
        .map_err(AgentCommandError::Failed)?
        .with_shared_media_limits(&params.chat_id)
        .with_local_compiler(aiden_compaction::vcc::local_compiler(
            aiden_design_core::credential_redaction::sanitize_credential_text,
        ))
        .with_summary_runtime(Arc::new(AccountedSummaryRuntime::new(
            Arc::new(RuntimeSummary(deps.runtime.clone())),
            summary_accounting(SummaryAccountingTarget {
                recorder: usage_recorder.clone(),
                spending: deps.spending.clone(),
                owner: usage_owner.clone(),
                model: model.clone(),
                local: deployment == Deployment::Local,
                clock: deps.clock.clone(),
                ids: deps.ids.clone(),
            }),
        )));
        // btw, the advisor and compaction continue the chat's last request (TS
        // `keepsSideCallPrefix`); agent harnesses and Bot chats keep no such request.
        let keeps_side_call_prefix =
            !harness_provider && !params.extra.get("botId").and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        let approved_chat_memory_facts =
            keeps_side_call_prefix.then(|| deps.prompts.approved_memory_facts(&params.chat_id)).flatten();
        let coordinator = match &approved_chat_memory_facts {
            Some(approved) => coordinator.with_approved_memory_facts(Arc::clone(approved)),
            None => coordinator,
        };
        // Filled once the turn's stream exists, before its first request.
        let turn_cache: Arc<Mutex<Option<Arc<TurnPromptCache>>>> = Arc::default();
        let coordinator = if keeps_side_call_prefix {
            let chat_key = params.chat_id.clone();
            coordinator
                .with_cached_prefix(Arc::new(move || {
                    let chat_key = chat_key.clone();
                    Box::pin(async move {
                        aiden_agent_runtime::side_call_prefix::chat_side_call_prefixes().latest(&chat_key).await
                    })
                }))
                .with_precompute(TurnPromptCache::precompute(&turn_cache, &params.chat_id))
        } else {
            coordinator
        };
        let turn_tools = TurnToolContext {
            turn_id: params.turn_id.as_deref(),
            owner: &owner,
            supports_images: Some(model.accepts_images()),
        };
        // `options.unattended` / `options.allowMcpTools` (an unattended follow-up's
        // `UNATTENDED_FOLLOW_UP_GENERATION`): see [`crate::unattended_turn`].
        let unattended_turn = crate::unattended_turn::UnattendedTurn::of(&params.extra);
        deps.tools.begin_turn(&params.chat_id, &unattended_turn);
        let mut tools = deps.tools.tools_for_turn(&params.chat_id, &turn_tools);
        // Summaries name `vcc_recall`, so every turn can look up what they left out of this chat.
        tools.push(Arc::new(aiden_compaction::vcc::RecallTool::new(
            session.clone(),
            aiden_design_core::credential_redaction::sanitize_credential_text,
        )));
        // `options.excludeToolNames`: every assembly step skips the excluded names.
        tools.retain(|tool| !unattended_turn.excludes(tool.name()));
        // MCP tools join the turn after the chat's own tools: a server that fails discovery simply
        // contributes nothing, and codemode/direct exposure was decided when they were built.
        // `allowMcpTools: false` connects none of the chat's servers.
        let mcp_turn = if unattended_turn.mcp_withheld {
            crate::mcp::McpTurnTools::default()
        } else {
            deps.tools.mcp_turn(&params.chat_id, &turn_tools)
        };
        tools.extend(mcp_turn.tools.iter().filter(|tool| !unattended_turn.excludes(tool.name())).cloned());
        let codemode_harness_slot: Arc<Mutex<Option<RuntimeHarness>>> = Arc::new(Mutex::new(None));
        let has_deferred_mcp = mcp_turn.tools.iter().any(|tool| {
            tool.codemode() == Some(true)
                && !tool.always_declared()
                && tool.discovery().is_some()
                && aiden_agent_runtime::codemode::is_pi_codemode_callable(tool.as_ref())
        });
        let codemode_lane = deps.tools.codemode_lane(&params.chat_id, &turn_tools);
        let deferred_mcp_tools = if codemode_lane || has_deferred_mcp {
            let inventory: Vec<Arc<dyn AgentTool>> = tools.clone();
            let cm_host = Arc::new(TurnCodemodeHost {
                tools: inventory,
                harness: Arc::clone(&codemode_harness_slot),
                late: mcp_turn.late.clone(),
            });
            let discovery = aiden_agent_runtime::tool_discovery::create_pi_tool_discovery(cm_host.clone());
            tools.push(discovery.tool_search());
            tools.push(aiden_agent_runtime::codemode::create_pi_codemode_tool(cm_host));
            let (declared, deferred) = aiden_agent_runtime::codemode::partition_pi_codemode_tools(&tools);
            tools = declared;
            deferred
        } else {
            Vec::new()
        };
        // `runsWorkspaceChatHooks(...) ? createWorkspaceChatHooks(...)`: hook messages reach the
        // person as notices, never the model.
        let turn_chat_hooks = lock(&self.0.chat_hooks).clone().and_then(|factory| {
            let sink = deps.sink.clone();
            let hook_owner = owner.clone();
            let hook_stream = stream_id.clone();
            factory(&ChatHooksRequest {
                chat_id: &params.chat_id,
                owner: &owner,
                provider_id: &params.provider_id,
                extra: &params.extra,
                on_messages: Arc::new(move |messages: Vec<String>| {
                    sink.emit(hook_messages_event(&hook_owner, &hook_stream, messages));
                }),
            })
        });
        let chat_hooks = turn_chat_hooks.as_ref().map(|turn| turn.hooks.clone());
        // `preCompactCompactionOptions(chatHooks, "auto")`: every compaction inside this turn asks
        // the chat's PreCompact hooks for summary instructions.
        let coordinator = match chat_hooks.clone() {
            Some(hooks) => {
                let present = hooks.clone();
                coordinator
                    .with_summary_instructions(pre_compact_instructions(hooks, "auto"))
                    // A chat with a PreCompact hook writes no background summary.
                    .with_summary_instructions_present(Arc::new(move || {
                        present.has(aiden_hooks::HookEvent::PreCompact, None)
                    }))
            }
            None => coordinator,
        };
        // The agent's `hooks` tool where chat hooks run on an attended turn. A proposal waits for
        // the owner's card, raised from inside the tool so Full access and remembered approvals
        // never answer it.
        if let Some(turn) = &turn_chat_hooks
            && let Some(hook_service) = turn.tool_service.clone()
            && !tools.iter().any(|tool| tool.name() == aiden_hooks::HOOKS_TOOL_NAME)
        {
            tools.push(Arc::new(aiden_hooks::HooksTool::new(aiden_hooks::HooksToolDeps {
                chat_id: params.chat_id.clone(),
                workspace_root: turn.hooks.target().workspace_root.clone(),
                service: Arc::new(move || Some(hook_service.clone())),
                request_approval: hooks_tool_approval(
                    Arc::downgrade(&self.0),
                    owner.clone(),
                    stream_id.clone(),
                    turn.hooks.clone(),
                ),
            })));
        }
        let now = deps.clock.now_ms() as f64;
        let memory_facts = lock(&self.0.memory_facts).clone();
        // The chat's branch, permission, memory and canvas are frozen at its head and journaled
        // with the prompt; a change since goes to the model as a `<state_update>` after the next
        // prompt (`chat-frozen-state.ts`). A turn whose journal cannot answer synchronously, or a
        // host that states no chat head, keeps the live-state prompt.
        let turn_branch = session.branch_blocking();
        let mode_prompt = params.extra.get("mode").and_then(Value::as_str).and_then(|mode| {
            deps.prompts.assistant_mode_prompt(&params.chat_id, &AssistantModeTurn { mode, tools: &tools })
        });
        let head_plan = turn_branch.as_ref().filter(|_| mode_prompt.is_none()).and_then(|branch| {
            deps.prompts.plan_chat_turn_head(&params.chat_id, &model, memory_facts.as_deref(), branch, true)
        });
        let (system_prompt_text, meter_sections) = match (&head_plan, mode_prompt) {
            (_, Some(prompt)) => prompt,
            (Some(plan), None) => (plan.system_prompt.clone(), plan.meter_sections.clone()),
            (None, None) => deps.prompts.assemble_prompt_with_memory(&params.chat_id, &model, memory_facts.as_deref()),
        };
        // The head this request states and the live state it read: removed facts leave earlier
        // updates, and an in-turn compaction's summary gets the update put back after it.
        let request_state = head_plan.as_ref().map(|plan| (plan.plan.head.clone(), plan.current.clone()));
        // The run reads the journal with the memory facts the person removed or turned off taken
        // out of earlier `<state_update>` blocks (`withoutForgottenFactsSession`); writes pass
        // through unchanged, so the journal keeps what was written.
        let run_session: Arc<dyn SessionPort> = match &request_state {
            Some((_, current)) => {
                Arc::new(crate::prompt::WithoutForgottenFactsSession::new(session.clone(), current.clone()))
            }
            None => session.clone(),
        };
        let mut turn_extensions = deps.prompts.turn_extensions_for(
            &params.chat_id,
            &TurnExtensionContext { tools: &tools, thinking_level: &thinking_level },
        );
        // The person's hooks: PostToolUse feedback on tool results, a `stopTurn` ending the run,
        // and mid-flight input's UserPromptSubmit context on that input's message only. A turn
        // with a prompt journals its own hook context right after it (`turnFollowingMessages`).
        let input_contexts = aiden_hooks::RunInputContexts::new();
        if let Some(hooks) = &chat_hooks {
            let lookup = input_contexts.clone();
            turn_extensions.push(hooks.extension(
                Arc::new(move || Some(now)),
                Arc::new(|| None),
                Some(Arc::new(move |timestamp: f64, text: &str| lookup.lookup(timestamp as i64, text))),
            ));
        }
        let mut all_turn_tools: Vec<Arc<dyn aiden_agent_core::AgentTool>> = tools.clone();
        for ext in &turn_extensions {
            for tool in ext.tools() {
                if !all_turn_tools.iter().any(|existing| existing.name() == tool.name()) {
                    all_turn_tools.push(tool);
                }
            }
        }
        // `assembleChatPrompt({ allowOnDemandTools })`: rarely used tools are declared only once the
        // model loads them. Design mode (its everyday canvas tools are here) and /visualize declare
        // the drawing tools from the start (`preloadedVisualToolNames`).
        let on_demand = crate::prompt::on_demand_turn::TurnOnDemandTools::of_turn(
            &all_turn_tools,
            aiden_extensions::chat_turn_tool_policy::preloaded_visual_tool_names(
                params.extra.get("visualize").and_then(Value::as_bool) == Some(true),
                all_turn_tools.iter().any(|tool| tool.name() == "canvas_read"),
                aiden_goals::core::is_acp_harness_provider(&params.provider_id),
            ),
        );
        let first_tools = on_demand.as_ref().map_or_else(|| all_turn_tools.clone(), |held| held.first_tools());
        let context_tools: Vec<ContextTool> = first_tools
            .iter()
            .map(|t| mcp_context_tool(ContextTool::from_agent_tool(t.as_ref()), &mcp_turn.metadata))
            .collect();
        let mut prompt_sections = indexmap::IndexMap::new();
        if let Some(sections) = &meter_sections {
            for (key, id) in [
                ("skills", ContextPromptSectionId::Skills),
                ("memory", ContextPromptSectionId::Memory),
                ("bot-instructions", ContextPromptSectionId::BotInstructions),
            ] {
                if let Some(text) = sections.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    prompt_sections.insert(id, text.to_owned());
                }
            }
        }
        let system_sections = deps.prompts.system_sections(&params.chat_id, &model).and_then(|raw| {
            let mut filtered = Object::new();
            for (key, value) in raw {
                if key == crate::prompt::MCP_SERVERS_SECTION || key.starts_with("agents-instructions-") {
                    filtered.insert(key, value);
                }
            }
            (!filtered.is_empty()).then_some(filtered)
        });
        let compaction_input_reserve_tokens = compaction.input_reserve_tokens(&model);
        let mut context_options = GenerationContextOptions {
            context_window: model.context_window,
            system_prompt: system_prompt_text.clone(),
            tools: context_tools,
            provider_id: Some(model.provider.clone()),
            model_id: Some(model.id.clone()),
            supports_images: Some(model.accepts_images()),
            retains_system_updates: model_retains_system_updates(&model),
            prompt_sections,
            compaction_reserve_tokens: compaction_input_reserve_tokens,
            media_limits: Some(media_limits),
            ..GenerationContextOptions::default()
        };
        // `prepareMessages: chatStateRequestMessages(head, current, goalReminder)`: every request of
        // the turn drops removed memory facts and, after a compaction inside the turn, states the
        // current state again.
        if let Some((head, current)) = &request_state {
            let (head, current, reminder_chat_id) = (head.clone(), current.clone(), params.chat_id.clone());
            context_options.prepare_messages = Some(Arc::new(move |messages: &[AgentMessage]| {
                let reminder = aiden_goals::goal_turn_hooks().reminder(&reminder_chat_id);
                crate::prompt::chat_state_request_messages(&head, &current, reminder.as_deref(), messages)
            }));
        }
        if model.context_window > 0.0
            && let Err(message) = assert_generation_context_capacity(&context_options)
        {
            return Err(AgentCommandError::Failed(message));
        }
        let context_transform = create_generation_context_transform(context_options, None);
        let measured_options = context_transform.options_handle();
        // `createPiTurnContextPreparation({ generationOptions, attended: params.mode === "assistant" })`:
        // publishes every between-steps context change into the options the transform measures,
        // and in the attended Aiden mode turns repeated tool failures into one text-only reply.
        let attended_assistant = params.extra.get("mode").and_then(Value::as_str) == Some("assistant");
        let tool_recovery_requested = Arc::new(AtomicBool::new(false));
        let turn_prep = PiTurnContextPreparation::new(TurnPreparationOptions {
            attended: attended_assistant,
            generation: context_transform.options_handle(),
            on_recovery: Some(Arc::new({
                let requested = Arc::clone(&tool_recovery_requested);
                move || requested.store(true, Ordering::SeqCst)
            })),
            context_tool: Some(Arc::new({
                let metadata = mcp_turn.metadata.clone();
                move |tool: &dyn AgentTool| mcp_context_tool(ContextTool::from_agent_tool(tool), &metadata)
            })),
        });
        // The head declares the chat's fixed tools; loaded tools are declared by the system
        // messages the journal kept, or appended before this prompt.
        let head_tools = on_demand.as_ref().map_or_else(|| all_turn_tools.clone(), |held| held.head_tools());
        let declared_tools: Vec<aiden_pi_ai::Tool> = head_tools.iter().map(|t| tool_declaration(t.as_ref())).collect();
        let system = AgentMessage::System(SystemMessage {
            content: MessageContent::Text(system_prompt_text),
            sections: system_sections,
            tools_added: (!declared_tools.is_empty()).then_some(declared_tools),
            tools_removed: None,
            timestamp: now,
        });
        let mut agents_refresher = deps.prompts.agents_instruction_refresher(&params.chat_id);
        let mut initial_messages = vec![system.clone()];
        if let Some(ref mut refresher) = agents_refresher {
            initial_messages = refresher.apply(initial_messages).map_err(AgentCommandError::Failed)?;
        }
        // `createChatMcpServersSection`: the connected services this turn may use, with their
        // descriptions and (bounded, untrusted) server guidance, as a section patch at the head.
        // The same tools render the same bytes, so an unchanged connector set keeps the prefix;
        // a removed server drops out of (or removes) the section at the next turn.
        // `createChatMcpServersSection({ journaled, connectorsWithheld })`: the section the chat's
        // last connected generation journaled; an unattended follow-up that connects none of the
        // chat's servers shows that one unchanged (the cached prefix holds) and a note after its
        // prompt says the servers cannot be reached. Every other turn journals what it rendered
        // when that differs (`mcpServersSection.record`).
        let journaled_mcp_section = turn_branch.as_deref().and_then(crate::prompt::journaled_mcp_servers_section);
        let mut mcp_section_record: Option<String> = None;
        let mut connectors_withheld_note = "";
        if unattended_turn.connectors_withheld() {
            if let Some(section) = journaled_mcp_section.clone().filter(|section| !section.is_empty()) {
                connectors_withheld_note = crate::prompt::CONNECTORS_WITHHELD_TURN_NOTE;
                let mut refresher = crate::prompt::McpServersSectionRefresher::new(
                    Box::new(move || section.clone()),
                    Box::new(move || now),
                );
                initial_messages = refresher.apply(initial_messages);
            }
        } else {
            let section = if mcp_turn.metadata.is_empty() {
                String::new()
            } else {
                let declared: std::collections::HashSet<String> =
                    first_tools.iter().map(|tool| tool.name().to_owned()).collect();
                // `latePending`: servers still discovering when the turn starts are named as maybe
                // still connecting; they join the section at the next turn, so this prefix holds.
                let connecting = mcp_turn.late.as_ref().is_some_and(|late| late.pending() > 0);
                crate::prompt::render_mcp_servers_section(
                    &mcp_discoverable_tools(&mcp_turn.metadata),
                    &crate::prompt::McpServersSectionOptions { declared, connecting },
                )
            };
            if section != journaled_mcp_section.as_deref().unwrap_or("") {
                mcp_section_record = Some(section.clone());
            }
            if !section.is_empty() {
                let mut refresher = crate::prompt::McpServersSectionRefresher::new(
                    Box::new(move || section.clone()),
                    Box::new(move || now),
                );
                initial_messages = refresher.apply(initial_messages);
            }
        }
        // The harness composes each runtime extension's prompt onto the base prompt it derives
        // from the transcript's system messages (`current_system_message` folds every section
        // patch into that text too). Keep the section patches (`AGENTS.md`, `mcp_servers`) out
        // of the messages the harness is built with and append them to the transcript right after
        // it exists; otherwise a patch is both pasted into the head's content and sent again as
        // its own section. The wire layout stays `[head, ...journalContext, ...sectionPatches]`.
        let section_patches: Vec<AgentMessage> = initial_messages.drain(1..).collect();
        let journal = run_session.clone();
        let hooks = Arc::new(ServiceHooks {
            service: Arc::downgrade(&self.0),
            stream_id: stream_id.clone(),
            chat_id: params.chat_id.clone(),
            owner: owner.clone(),
            context_window: model.context_window,
            context_transform: context_transform.clone(),
            agents_refresher: agents_refresher.map(|r| Arc::new(Mutex::new(r))),
            turn_prep,
            on_demand: on_demand.clone(),
            tool_recovery_requested,
            run_approval: build_run_approval(
                &self.0,
                &params.chat_id,
                &model,
                deployment,
                &usage_owner,
                &usage_recorder,
                &mcp_turn,
            ),
            chat_hooks: chat_hooks.clone(),
            unattended: unattended_turn.unattended,
            unattended_refusal: unattended_turn
                .refusal(deps.tools.window_only_tool_names(&params.chat_id, &all_turn_tools)),
        });
        let live_run_approval = hooks.run_approval.clone();
        let effect_store = lock(&self.0.effect_store).clone();
        let recovery_effects = effect_store.clone();
        let recovery_approvals = self.0.deps.approvals.clone();
        let owed_turns = lock(&self.0.owed_turns).clone();
        let before_queued_user = lock(&self.0.chat_store).clone().map(|store| {
            Arc::new(ChatStoreQueuedUser {
                store,
                chat_id: params.chat_id.clone(),
                provider_id: params.provider_id.clone(),
                model: params.model.clone(),
            }) as Arc<dyn BeforeQueuedUser>
        });
        let pi_turn = PiTurnSlot::new(params.visible_message_id.clone(), on_demand.clone());
        let extras = HarnessExtras {
            before_queued_user,
            input_visible_id: params.visible_message_id.clone(),
            on_journal_error: Some(pi_turn.journal_error_callback()),
            compaction_reserve_tokens: compaction_input_reserve_tokens,
            runtime_identity: Some(PiRuntimeIdentity {
                run_id: stream_id.clone(),
                session_id: params.chat_id.clone(),
                lane: PiRuntimeLane::Foreground,
                parent_run_id: None,
            }),
            deferred_tools: deferred_mcp_tools,
            // Servers that finished discovery after the turn started stay behind codemode /
            // tool_search too (`lateDeferredTools`), and a script can call a held-back tool.
            late_deferred_tools: all_turn_tools.iter().any(|tool| tool.name() == "codemode").then(|| {
                let late = mcp_turn.late.clone();
                let callable = on_demand.as_ref().map(|held| held.callable()).unwrap_or_default();
                Arc::new(move || {
                    let mut tools = late.as_ref().map(|late| late.tools()).unwrap_or_default();
                    tools.extend(callable.iter().cloned());
                    tools
                }) as aiden_agent_runtime::harness::LateDeferredToolsFn
            }),
            retry_wait_on_clock: self.0.retry_wait_on_clock.load(std::sync::atomic::Ordering::SeqCst),
            ..HarnessExtras::default()
        };
        let lease_hook = crate::generation::pi_turn::visible_turn_hook(journal.clone(), pi_turn.clone());
        let prompt_cache_host = lock(&self.0.prompt_cache).clone();
        let (cache, stream) = TurnPromptCache::begin(TurnPromptCacheInput {
            chat_id: &params.chat_id,
            owner: &owner,
            extra: &params.extra,
            model: &model,
            local: deployment == Deployment::Local,
            agent_harness: aiden_goals::core::is_acp_harness_provider(&params.provider_id),
            keeps_side_call_prefix,
            workspace_revision: deps.prompts.side_call_workspace_revision(&params.chat_id),
            approved_memory_facts: approved_chat_memory_facts.clone(),
            host: prompt_cache_host,
            runtime: deps.runtime.clone(),
            accounting: CacheAccounting {
                recorder: usage_recorder.clone(),
                spending: deps.spending.clone(),
                owner: usage_owner.clone(),
                clock: deps.clock.clone(),
                ids: deps.ids.clone(),
            },
        });
        *lock(&turn_cache) = Some(Arc::clone(&cache));
        let harness = RuntimeHarness::with_extras(
            HarnessOptions {
                model: model.clone(),
                thinking_level: thinking_level.clone(),
                tools,
                messages: initial_messages,
                stream,
                host: hooks,
                extensions: turn_extensions,
                spending_limit_reached: None,
                on_fault: None,
                durability: Some(Durability {
                    session: run_session,
                    compaction: Arc::new(coordinator),
                    append_messages: Arc::new(AppendEach),
                    effects: effect_store.map(|store| EffectBinding { store, chat_id: params.chat_id.clone() }),
                }),
                accounting: match (&deps.usage, &deps.spending) {
                    (Some(usage), Some(spending)) => Some(Accounting {
                        usage: usage.clone(),
                        spending: spending.clone(),
                        owner: usage_owner.clone(),
                    }),
                    _ => None,
                },
                tool_execution: ToolExecution::Parallel,
                clock: deps.clock.clone(),
                ids: deps.ids.clone(),
            },
            extras,
        );
        // Also refreshes the harness's context projection so the preflight pressure check
        // measures the prompt with the patches folded in (TS `getCurrentSystemPrompt(initialMessages)`).
        harness.append_system_section_patches(section_patches);
        if on_demand.is_some() {
            harness.set_declared_tools(first_tools);
        }
        *lock(&codemode_harness_slot) = Some(harness.clone());
        let accepts_images = model.accepts_images();
        let show_local =
            lock(&self.0.show_local_model_reasoning).clone().map_or(deps.show_local_model_reasoning, |probe| probe());
        let expose = should_expose_reasoning(deployment, show_local);
        let projector = Arc::new(Projector::new(
            self.0.deps.sink.clone(),
            owner.clone(),
            params.chat_id.clone(),
            stream_id.clone(),
            expose,
            deps.clock.clone(),
            model,
            deployment,
            usage_recorder,
            unattended_turn.usage_source.clone().unwrap_or_else(|| "chat".to_owned()),
            self.0.deps.prompts.clone(),
        ));
        *lock(&compaction_projector) = Some(Arc::downgrade(&projector));
        harness.agent().subscribe(projector.clone());
        let live_entry = Arc::new(Live {
            stream_id: stream_id.clone(),
            chat_id: params.chat_id.clone(),
            owner: owner.clone(),
            harness: harness.clone(),
            cancellation: Mutex::new(None),
            take_back: stop::TakeBack::default(),
            cache,
            owed_turns: owed_turns.clone(),
            pi_turn: pi_turn.clone(),
            model: pi_model.clone(),
            chat_hooks: chat_hooks.clone(),
            input_contexts: input_contexts.clone(),
            run_approval: live_run_approval,
            approvals: self.0.deps.approvals.clone(),
        });
        lock(&self.0.live).insert(stream_id.clone(), live_entry);
        // A quit that began while this reply was being set up may not have seen it to stop it.
        if self.is_quitting() {
            lock(&self.0.live).remove(&stream_id);
            return Err(AgentCommandError::Failed(QUITTING.to_owned()));
        }
        let turn_registered = lock(&self.0.turn_registered).clone();
        if let Some(hook) = turn_registered {
            hook(&stream_id, &owner, &params);
        }
        if let Some(owed) = &owed_turns {
            owed.open(
                &stream_id,
                OwedTurnRun {
                    chat_id: params.chat_id.clone(),
                    owner_document_id: owner.id.clone(),
                    context: OwedTurnContext {
                        provider_id: params.provider_id.clone(),
                        model: params.model.clone(),
                        thinking_level: ThinkingLevel::parse(&thinking_level),
                        ..OwedTurnContext::default()
                    },
                },
            );
        }
        // `runPromptIntakeHooks({ prompt: currentUser, ... })`: the saved prompt's id, its words, a
        // `hookBlocked` mark from an earlier refusal, and whether it is a notice (a goal round).
        let chat_store_for_intake = lock(&self.0.chat_store).clone();
        let saved_prompt: Option<Object> = params.visible_message_id.as_deref().and_then(|message_id| {
            let chat = chat_store_for_intake.as_ref()?.get(&params.chat_id).ok().flatten()?;
            chat.get("messages")?.as_array()?.iter().find_map(|message| {
                let message = message.as_object()?;
                (message.get("id").and_then(Value::as_str) == Some(message_id)).then(|| message.clone())
            })
        });
        let intake_prompt = aiden_hooks::PromptIntakeMessage {
            id: params.visible_message_id.clone(),
            content: String::from(params.content.clone()),
            hook_blocked: saved_prompt
                .as_ref()
                .and_then(|message| message.get("hookBlocked"))
                .and_then(|mark| serde_json::from_str(&aiden_json::to_string(mark)).ok()),
            is_notice: saved_prompt.as_ref().is_some_and(|message| message.get("notice").is_some()),
        };
        let intake_store: Arc<dyn aiden_hooks::PromptHookBlockStore> = match chat_store_for_intake {
            Some(store) => Arc::new(ChatStorePromptHookBlocks(store)),
            None => Arc::new(NoPromptHookBlocks),
        };
        let intake_target = chat_hooks.as_ref().map_or_else(
            || aiden_hooks::WorkspaceChatHookTarget { chat_id: params.chat_id.clone(), workspace_root: None },
            |hooks| hooks.target().clone(),
        );
        let intake_hooks = chat_hooks.clone();
        let screened_prompt = screened_prompt_of(&params.extra);
        let has_prior_messages = !prior_visible.is_empty();
        // `message.grabbedElements`: the browser elements the saved prompt carries.
        let grabbed_elements: Vec<Value> = saved_prompt
            .as_ref()
            .and_then(|message| message.get("grabbedElements"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let input = if params.attachments.is_empty() && grabbed_elements.is_empty() {
            AgentMessage::user_text(String::from(params.content), now)
        } else {
            // `userMessage(...)`: image attachments ride as image parts when the model reads
            // images; text files, unavailable images and grabbed browser elements fold into the
            // text part.
            let message = aiden_generation_core::messages::draft_user_pi_message(
                &params.content,
                Some(&params.attachments),
                accepts_images,
                (!grabbed_elements.is_empty()).then_some(grabbed_elements.as_slice()),
                now,
                &aiden_generation_core::messages::StandardGrabbedElements,
            );
            AgentMessage::from_json(&message)
                .unwrap_or_else(|| AgentMessage::user_text(String::from(params.content), now))
        };
        // `chatStatePlan.update` follows this turn's prompt, and a rebuilt head is journaled in the
        // prompt's own transaction (`chatHeadJournaling(...).withPrompt`), so a retried prompt the
        // journal already holds skips the head and its update together.
        let (following, preceding) = match &head_plan {
            Some(plan) => (plan.following_messages(now), plan.with_prompt_entries()),
            None => (Vec::new(), Vec::new()),
        };
        let service = self.clone();
        let receipt_stream = stream_id.clone();
        let chat_for_lease = params.chat_id.clone();
        let stop_hooks = chat_hooks.clone();
        let mcp_metadata = mcp_turn.metadata.clone();
        tokio::spawn(async move {
            // A settled turn whose host never committed (an event the window did not apply, a
            // host bug) must not leave an open envelope under this turn: TS quarantines, Rust
            // rolls the unclaimed suffix back before healing, so no later turn is ever rolled back.
            if let Some(stale) = service.take_pending_pi_turn(&chat_for_lease) {
                let store = lock(&service.0.chat_store).clone();
                crate::generation::pi_turn::rollback_quietly(stale, store).await;
            }
            // SessionStart, then UserPromptSubmit, before the model sees the turn. Their context is
            // journaled right after the prompt as a hidden host message, so later requests repeat
            // it, and is never saved as the person's words. A SessionStart `continue: false` or a
            // refused prompt ends the turn here with no model call.
            let mut intake_prompt = intake_prompt;
            let is_notice = intake_prompt.is_notice;
            let intake = aiden_hooks::run_prompt_intake_hooks(
                &intake_target,
                intake_hooks.as_ref(),
                has_prior_messages,
                Some(&mut intake_prompt),
                screened_prompt.as_ref(),
                intake_store.as_ref(),
                None,
                format!("UserPromptSubmit:{chat_for_lease}:{stream_id}"),
                None,
                &|_message: &str, _error: &str| {},
            )
            .await;
            let hook_turn_context = match intake {
                Ok(context) => context,
                Err(refusal) => {
                    service.settle_refused(&stream_id, &owner, &projector, refusal);
                    return;
                }
            };
            // A keep-going goal the person just set: its kickoff note follows their objective,
            // once. A notice (a round's continuation) never carries it.
            let goal_kickoff_note =
                if is_notice { None } else { aiden_goals::goal_turn_hooks().kickoff(&chat_for_lease) };
            let mut turn_following = Vec::new();
            if let Some(context) = &hook_turn_context {
                turn_following.push(aiden_hooks::hook_context_message(context, now));
            }
            turn_following.extend(following);
            if let Some(note) = crate::prompt::turn_note_message(
                &[goal_kickoff_note.as_deref().unwrap_or_default(), connectors_withheld_note],
                now,
            ) {
                turn_following.push(note);
            }
            let following = turn_following;
            // `syncChatMessagesToPiSession(promptJournal, priorVisibleMessages, model, …)`: heal
            // the journal from the saved chat before the turn's first durable write.
            let sync_failed = !prior_visible.is_empty()
                && crate::generation::pi_turn::sync_prompt_history(journal.as_ref(), &prior_visible, &pi_model)
                    .await
                    .is_err();
            // `ensurePiForkSummary(piSession, priorVisibleMessages, forkSummary, model)`: a forked
            // chat's summary of where its source went sits right after the last copied message.
            let store = lock(&service.0.chat_store).clone();
            let sync_failed = sync_failed
                || match store {
                    Some(store) => crate::generation::pi_turn::ensure_prompt_fork_summary(
                        journal.as_ref(),
                        &store,
                        &chat_for_lease,
                        &prior_visible,
                        &pi_model,
                    )
                    .await
                    .is_err(),
                    None => false,
                };
            // `listEffectsNeedingRecoveryByChat` + `recordPiEffectRecoveryBoundary`: visible history
            // precedes the boundary. A `child_chats` start Aiden quit in the middle of names the
            // chats it already made, so Resume finds them instead of starting more.
            if !sync_failed
                && let Some(store) = &recovery_effects
                && let Ok(effects) = store.effects_needing_recovery(&chat_for_lease)
                && !effects.is_empty()
            {
                let approvals = recovery_approvals.clone();
                let lead = chat_for_lease.clone();
                let describe = move |pending: &[aiden_agent_runtime::effects::Effect]| -> Option<String> {
                    let starts: Vec<String> = pending
                        .iter()
                        .filter(|effect| effect.tool_name == aiden_shared::child_chats::CHILD_CHATS_TOOL_NAME)
                        .map(|effect| effect.tool_call_id.clone())
                        .collect();
                    if starts.is_empty() {
                        return None;
                    }
                    approvals.interrupted_child_chat_starts(&lead, &starts)
                };
                if aiden_agent_runtime::record_effect_recovery_boundary(
                    journal.as_ref(),
                    &effects,
                    Some(&describe),
                    now,
                )
                .await
                .is_ok()
                {
                    let owners: Vec<_> = effects.iter().map(EffectOwner::from).collect();
                    drop(store.mark_recovery_recorded(&owners));
                }
            }
            let mut framed = None;
            if !sync_failed {
                // `llmClient.start`: `[head, ...journalContext, ...sectionPatches]`. Earlier turns
                // replay from the journal behind the fresh head; the turn's `AGENTS.md` and
                // `mcp_servers` patches stay at the tail so a mid-chat `AGENTS.md` edit changes
                // only the suffix of the cached prefix.
                if let Ok(context) = journal.build_context().await {
                    // Tools this chat already loaded, called or was given stay declared from the
                    // start, in the place an earlier run declared them.
                    if let Some(held) = &on_demand {
                        let tools = held.start(journal.as_ref(), &context.messages).await;
                        lock(&measured_options).tools = tools
                            .iter()
                            .map(|t| mcp_context_tool(ContextTool::from_agent_tool(t.as_ref()), &mcp_metadata))
                            .collect();
                        harness.set_declared_tools(tools);
                    }
                    framed = Some(crate::generation::pi_turn::replayed_messages(
                        harness.agent().state().messages,
                        context.messages,
                    ));
                }
            }
            if let Some(messages) = framed {
                harness.agent().set_messages(messages);
            }
            // `await mcpServersSection.record(mcpSectionJournal)`: the section this turn showed is
            // what a later unattended follow-up shows.
            if !sync_failed && let Some(section) = mcp_section_record {
                let mut data = Object::new();
                data.insert("text", Value::from(section.as_str()));
                drop(journal.append_custom_entry(crate::prompt::MCP_SERVERS_SECTION_ENTRY, Value::Object(data)).await);
            }
            // A Stop hook may keep the person's turn going, at most MAX_STOP_HOOK_CONTINUATIONS
            // times. The harness never asks after an abort, an error or the person's Stop.
            let options = match &stop_hooks {
                Some(hooks) => RunOptions {
                    callbacks: Arc::new(StopHookCallbacks { inner: projector.clone(), hooks: hooks.clone() }),
                    max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS,
                    max_stop_continuations: aiden_hooks::MAX_STOP_HOOK_CONTINUATIONS,
                },
                None => RunOptions {
                    callbacks: projector.clone(),
                    max_cut_off_continuations: MAX_CUT_OFF_CONTINUATIONS,
                    max_stop_continuations: 0,
                },
            };
            // This stream owns a fresh harness, so a busy or unconfigured refusal is an invariant
            // fault rather than a second run.
            let outcome = if sync_failed {
                // A journal that cannot be healed from the chat never reaches the model; the
                // turn fails closed as a session host fault (TS's initialization failure).
                TerminalOutcome {
                    kind: OutcomeKind::HostFailed(HostFaultKind::Session),
                    final_message: None,
                    final_message_was_abandoned: false,
                    attempts: 0,
                    provider_failure: None,
                }
            } else {
                harness
                    .run_managed_with_extras(
                        RunInput::AppendAndRun { message: input, following },
                        options,
                        RunExtras { before_durable_turn: Some(lease_hook), preceding_entries: preceding },
                    )
                    .await
                    .unwrap_or(TerminalOutcome {
                        kind: OutcomeKind::HostFailed(HostFaultKind::Invariant),
                        final_message: None,
                        final_message_was_abandoned: false,
                        attempts: 0,
                        provider_failure: None,
                    })
            };
            service.settle(&stream_id, &owner, &projector, &outcome, &context_transform);
        });
        Ok(StartReceipt { stream_id: receipt_stream })
    }

    /// `onCompactionEvent`: a compaction shows as a `compact_context` step on the run's timeline,
    /// finished `cancelled`, `completed` or `failed`.
    fn compaction_listener(
        &self,
        stream_id: &str,
        projector: &Arc<Mutex<Option<Weak<Projector>>>>,
    ) -> CompactionListener {
        let service = Arc::downgrade(&self.0);
        let projector = projector.clone();
        let stream_id = stream_id.to_owned();
        Arc::new(move |event: &CompactionEvent| {
            // A completed compaction makes the chat's next turn a SessionStart `compact` (only for
            // a chat whose hooks already started a session).
            if let CompactionEvent::End { compacted: true, aborted: false, .. } = event
                && let Some(chat_id) = service
                    .upgrade()
                    .and_then(|inner| lock(&inner.live).get(&stream_id).map(|live| live.chat_id.clone()))
            {
                aiden_hooks::mark_workspace_chat_compacted(&chat_id);
                // `chatPromptPrefixCompacted`: no side call continues the pre-compaction request and
                // no background summary written for it is applied.
                crate::turn_prompt_cache::chat_prompt_prefix_compacted(&chat_id);
            }
            let Some(projector) = lock(&projector).as_ref().and_then(Weak::upgrade) else { return };
            let stopped_by_user = || {
                service.upgrade().is_some_and(|inner| {
                    lock(&inner.live).get(&stream_id).and_then(|live| *lock(&live.cancellation))
                        == Some(GenerationCancellationOrigin::UserStop)
                })
            };
            projector.on_compaction(event, stopped_by_user);
        })
    }

    fn settle(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        projector: &Projector,
        outcome: &TerminalOutcome,
        context_transform: &GenerationContextTransform,
    ) {
        let live = lock(&self.0.live).remove(stream_id);
        // The host's sink saves the visible assistant while it handles the terminal event below;
        // the turn's visible-turn lease stays here until the host commits or rolls it back.
        if let Some(entry) = live.as_ref()
            && let Some(turn) = entry.pi_turn.take_pending(&entry.harness, entry.chat_id.clone(), entry.model.clone())
        {
            lock(&self.0.pending_pi_turns).insert(stream_id.to_owned(), turn);
        }
        let pending: Vec<String> = lock(&self.0.approvals)
            .iter()
            .filter(|(_, p)| p.stream_id == stream_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in pending {
            lock(&self.0.approvals).remove(&id);
        }
        let mut undelivered = live.as_ref().and_then(|entry| entry.harness.take_undelivered_queued().ok());
        let late_guidance = undelivered.as_mut().and_then(|u| u.late.take());
        let undelivered_guidance = undelivered.as_ref().and_then(|u| queued_guidance_text(&u.messages));
        let accumulated = projector.accumulated();
        let cancelled = outcome.kind == OutcomeKind::AppCancelled;
        let recorded_origin = live.as_ref().and_then(|l| *lock(&l.cancellation));
        let origin = cancelled.then(|| recorded_origin.unwrap_or(GenerationCancellationOrigin::UserStop));
        let origin_wire =
            origin.and_then(|o| aiden_json::to_value(&o).ok()).and_then(|v| v.as_str().map(str::to_owned));
        let status = match outcome.kind {
            OutcomeKind::Completed => "completed",
            OutcomeKind::AppCancelled => "cancelled",
            OutcomeKind::ProviderFailed(_) | OutcomeKind::HostFailed(_) => "failed",
        };
        let (timeline, snapshot, steps) = projector.finish_timeline(status, origin_wire.as_deref());
        let empty_output = live.as_ref().is_some_and(|entry| {
            let unread = undelivered_guidance.as_ref().map_or(0, Vec::len) + usize::from(late_guidance.is_some());
            let owed = undelivered.as_ref().map_or(0, |u| u.committed.len());
            let failed = outcome.provider_failure.is_some();
            entry.gives_prompt_back(&accumulated.full, &snapshot, failed, (status, origin), (unread, owed))
        });
        if empty_output && let Some(turn) = lock(&self.0.pending_pi_turns).get_mut(stream_id) {
            turn.offer_prompt_back();
        }
        let public_tool_call_ids = projector.public_tool_call_ids();
        let end = GenerationEnd {
            content: Some(JsString::from(accumulated.full.as_str())),
            reasoning: (!accumulated.reasoning.is_empty()).then(|| JsString::from(accumulated.reasoning.as_str())),
            timeline,
            cancelled,
            cancellation_origin: origin,
            empty_output,
            undelivered_guidance,
            provider_failure: outcome.provider_failure.as_ref().map(|f| f.to_value()),
            timeline_snapshot: Some(snapshot),
            public_tool_call_ids: Some(public_tool_call_ids),
            ..GenerationEnd::default()
        };
        let emergency_error = (outcome.kind == OutcomeKind::Completed)
            .then(|| generation_emergency_user_error(Some(&context_transform.take_last_emergency_projection())))
            .flatten();
        // `decideGenerationTerminal`: the closed copy, never the provider's raw error body (that
        // stays in diagnostics); a completed run with nothing visible is an empty response.
        let body = match outcome.kind {
            OutcomeKind::Completed if emergency_error.is_some() => {
                GenerationEventBody::Error { message: emergency_error.unwrap_or_default().to_owned(), end }
            }
            OutcomeKind::Completed if accumulated.full.trim().is_empty() && steps == 0 => {
                GenerationEventBody::Error { message: EMPTY_RESPONSE.to_owned(), end }
            }
            OutcomeKind::Completed | OutcomeKind::AppCancelled => GenerationEventBody::Done(end),
            OutcomeKind::ProviderFailed(reason) => GenerationEventBody::Error {
                message: aiden_generation_core::settlement::provider_failure_message(Some(reason.as_str())).to_owned(),
                end,
            },
            OutcomeKind::HostFailed(_) => GenerationEventBody::Error {
                message: aiden_generation_core::settlement::HOST_FAILURE_MESSAGE.to_owned(),
                end,
            },
        };
        if let Some(entry) = live.as_ref() {
            // A delivered reply's cache settles once the host saved it (`commit_visible_turn`).
            if outcome.kind == OutcomeKind::Completed && recorded_origin.is_none() && entry.cache.warms() {
                lock(&self.0.settling_caches).insert(stream_id.to_owned(), Arc::clone(&entry.cache));
            } else {
                entry.cache.stop();
            }
        }
        self.0.deps.sink.emit(GenerationEvent { owner: owner.clone(), stream_id: stream_id.to_owned(), body });
        // `returnLateGuidance`: steer is the window's; a paired device has no draft to restore into.
        if let Some((late, entry)) = late_guidance.zip(live.as_ref())
            && owner.kind != aiden_generation_core::contracts::GenerationOwnerKind::Remote
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let (sink, owner) = (Arc::clone(&self.0.deps.sink), owner.clone());
            let (stream_id, chat_id) = (stream_id.to_owned(), entry.chat_id.clone());
            runtime.spawn(async move {
                if let Some(guidance) = queued_guidance_text(&late.await) {
                    let body = GenerationEventBody::GuidanceReturned { chat_id, guidance };
                    sink.emit(GenerationEvent { owner, stream_id, body });
                }
            });
        }
        if let Some(owed) = lock(&self.0.owed_turns).clone() {
            // `hookInputContexts.forMessage(messageId)`: a saved input keeps the hook context it
            // was screened with into the owed turn.
            let contexts = live.as_ref().map(|entry| entry.input_contexts.clone());
            let committed = undelivered
                .map(|u| {
                    u.committed
                        .into_iter()
                        .map(|id| {
                            let hook_context = contexts.as_ref().and_then(|c| c.for_message(&id));
                            OwedChatInput { message_id: id, hook_context }
                        })
                        .collect()
                })
                .unwrap_or_default();
            owed.settle(stream_id, RunSettlement { committed, recorded_stop: cancelled || recorded_origin.is_some() });
        }
    }

    /// A turn the person's `SessionStart` or `UserPromptSubmit` hooks refused before any model
    /// call: the run ends with the hook's message as its error and nothing to save.
    fn settle_refused(&self, stream_id: &str, owner: &GenerationOwner, projector: &Projector, message: String) {
        if let Some(entry) = lock(&self.0.live).remove(stream_id) {
            entry.cache.stop();
            entry.harness.abort();
        }
        let (timeline, snapshot, _) = projector.finish_timeline("failed", None);
        let end = GenerationEnd {
            content: Some(JsString::from("")),
            timeline,
            timeline_snapshot: Some(snapshot),
            public_tool_call_ids: Some(projector.public_tool_call_ids()),
            ..GenerationEnd::default()
        };
        self.0.deps.sink.emit(GenerationEvent {
            owner: owner.clone(),
            stream_id: stream_id.to_owned(),
            body: GenerationEventBody::Error { message, end },
        });
        if let Some(owed) = lock(&self.0.owed_turns).clone() {
            owed.settle(stream_id, RunSettlement { committed: Vec::new(), recorded_stop: false });
        }
    }

    /// Takes the settled lease of any stream running `chat_id` (one chat has one foreground turn).
    fn take_pending_pi_turn(&self, chat_id: &str) -> Option<PendingPiTurn> {
        let mut pending = lock(&self.0.pending_pi_turns);
        let stream = pending.iter().find(|(_, turn)| turn.chat_id() == chat_id).map(|(stream, _)| stream.clone())?;
        pending.remove(&stream)
    }

    /// `turnLease.commit(persisted.messageId, { markerAlreadyPersisted })`: the host saved the
    /// turn's visible assistant. Closes the visible-turn envelope (recording the marker unless
    /// the host already did) or, after a journal batch failure, reconciles the saved assistant
    /// from the chat. Returns whether a lease was waiting for `stream_id`.
    pub fn commit_visible_turn(
        &self,
        stream_id: &str,
        visible_message_id: &str,
        marker_already_persisted: bool,
    ) -> bool {
        // `settleReplyCacheWarmer(...)`: the saved reply's open window may keep its cache warm.
        if let Some(cache) = lock(&self.0.settling_caches).remove(stream_id) {
            cache.settle_saved();
        }
        let Some(pending) = lock(&self.0.pending_pi_turns).remove(stream_id) else { return false };
        let chat_id = pending.chat_id().to_owned();
        let store = lock(&self.0.chat_store).clone();
        use crate::generation::pi_turn;
        let durable = pi_turn::commit_visible_turn(pending, visible_message_id, marker_already_persisted, store);
        if durable && let Some(effects) = lock(&self.0.effect_store).clone() {
            pi_turn::acknowledge_effects(&effects, &chat_id, stream_id);
        }
        durable
    }

    /// `turnLease.rollback()`: the turn left no visible assistant, or the chat save failed.
    /// `reconcile_evidence` keeps the tool evidence of a turn whose save failed (TS
    /// `reconcileDurableEvidenceAfterRollback`). Returns whether a lease was waiting.
    pub fn rollback_visible_turn(&self, stream_id: &str, reconcile_evidence: bool) -> bool {
        if let Some(cache) = lock(&self.0.settling_caches).remove(stream_id) {
            cache.stop();
        }
        let Some(pending) = lock(&self.0.pending_pi_turns).remove(stream_id) else { return false };
        let store = lock(&self.0.chat_store).clone();
        crate::generation::pi_turn::rollback_visible_turn(pending, reconcile_evidence, store)
    }

    fn run_input(
        &self,
        stream_id: &str,
        owner: &GenerationOwner,
        mode: RunInputMode,
        text: JsString,
    ) -> Result<(), AgentCommandError> {
        let entry = {
            let live = lock(&self.0.live);
            let Some(entry) = live.get(stream_id) else {
                return Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned()));
            };
            if &entry.owner != owner {
                return Err(AgentCommandError::NotOwner);
            }
            entry.clone()
        };
        let message = AgentMessage::user_text(String::from(text), self.0.deps.clock.now_ms() as f64);
        let receipt = match mode {
            RunInputMode::Steer => entry.harness.queue_steer(message),
            RunInputMode::FollowUp => entry.harness.queue_follow_up(message),
        };
        match receipt {
            RuntimeQueueReceipt::Accepted(_) => {
                entry.take_back.input_committed();
                Ok(())
            }
            RuntimeQueueReceipt::Rejected(_) => Err(AgentCommandError::Failed(INPUT_REFUSED.to_owned())),
        }
    }

    fn approve(&self, approval_id: &str, owner: &GenerationOwner, decision: ApprovalDecision) -> bool {
        let mut approvals = lock(&self.0.approvals);
        match approvals.get(approval_id) {
            Some(pending) if &pending.owner == owner => {}
            _ => return false,
        }
        let Some(pending) = approvals.remove(approval_id) else { return false };
        drop(approvals);
        // Only an offered scope is honored; anything else is once.
        let decision = match decision {
            ApprovalDecision::Allow { scope } if !pending.offered.contains(&scope) => {
                ApprovalDecision::Allow { scope: ToolApprovalScope::Once }
            }
            other => other,
        };
        pending.reply.send(decision).is_ok()
    }

    fn emit(&self, owner: &GenerationOwner, stream_id: &str, body: GenerationEventBody) {
        self.0.deps.sink.emit(GenerationEvent { owner: owner.clone(), stream_id: stream_id.to_owned(), body });
    }
}

/// The turn's host hooks: context projection, AGENTS.md between-steps refresh, and the approval
/// gate before each call.
struct ServiceHooks {
    service: Weak<Inner>,
    stream_id: String,
    chat_id: String,
    owner: GenerationOwner,
    context_window: f64,
    context_transform: GenerationContextTransform,
    agents_refresher: Option<Arc<Mutex<crate::prompt::AgentsInstructionRefresher>>>,
    /// `createPiTurnContextPreparation`: publication plus the attended tool-loop guard.
    turn_prep: PiTurnContextPreparation,
    /// The turn's held-back tools, declared as the model loads them.
    on_demand: Option<Arc<crate::prompt::on_demand_turn::TurnOnDemandTools>>,
    /// Set once the guard asked for its text-only recovery turn (`attendedToolRecoveryRequested`).
    tool_recovery_requested: Arc<AtomicBool>,
    /// The run's Auto judge, taint and request (`runApprovalJudge`, `runTaint`, `approvalRequestText`).
    run_approval: Arc<crate::run_approval::RunApproval>,
    /// The person's hooks: `PreToolUse` before each call, `Notification` when a card waits.
    chat_hooks: Option<aiden_hooks::WorkspaceChatHooks>,
    /// `options.unattended`: nobody attends this turn, so every approval settles at once as
    /// unavailable (`approvals.detachStream(streamId)`) and no card is shown or kept.
    unattended: bool,
    /// The unattended turn's refusal (`chatTurnToolRefusal` + `chatTurnArgsToolRefusal`).
    unattended_refusal: Option<aiden_extensions::chat_turn_tool_policy::TurnToolRefusal>,
}

impl ServiceHooks {
    /// `deps.approvals.review_in_run(…)` off the async runtime: Auto's judge call blocks for up to
    /// its timeout. Stopping the run aborts the judge, which then defers. A policy that panics
    /// fails closed to a plain card.
    async fn review_in_run(
        &self,
        approvals: Arc<dyn ApprovalPolicy>,
        call: &BeforeToolCallContext<'_>,
        signal: &CancelSignal,
        hook: Option<aiden_approvals::workspace_tool_approval::WorkspaceHook>,
    ) -> ApprovalNeed {
        let abort = aiden_approvals::coordinator::AbortSignal::new();
        if signal.is_cancelled() {
            abort.abort();
        }
        let port = self.run_approval.for_call(abort.clone()).with_hook(hook);
        let chat_id = self.chat_id.clone();
        let tool_name = call.tool_call.name.clone();
        let tool_call_id = call.tool_call.id.clone();
        let args = call.args.clone();
        let fail_closed = || {
            ApprovalNeed::Ask(Box::new(ApprovalAsk {
                summary: call.tool_call.name.clone(),
                details: None,
                scopes: None,
                rule_target: None,
            }))
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return approvals.review_in_run(&chat_id, &tool_name, &tool_call_id, &args, &port);
        }
        let mut review = tokio::task::spawn_blocking(move || {
            approvals.review_in_run(&chat_id, &tool_name, &tool_call_id, &args, &port)
        });
        let joined = tokio::select! {
            joined = &mut review => joined,
            () = signal.cancelled() => {
                abort.abort();
                review.await
            }
        };
        joined.unwrap_or_else(|_| fail_closed())
    }
}

#[async_trait]
impl AgentHooks for ServiceHooks {
    async fn prepare_next_turn(
        &self,
        turn: &aiden_agent_core::CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<aiden_agent_core::TurnUpdate>, AgentError> {
        let refresher = self.agents_refresher.clone();
        let catalog = self.service.upgrade().map(|inner| Arc::clone(&inner.deps.tools));
        let chat_id = self.chat_id.clone();
        let on_demand = self.on_demand.clone();
        let next = self.turn_prep.prepare(turn, Some(signal), &mut |context, _| {
            let refreshed = match &refresher {
                None => context.clone(),
                Some(refresher) => {
                    let mut guard = lock(refresher);
                    let before_len = context.messages.len();
                    let updated = guard.apply(context.messages.clone()).map_err(AgentError::new)?;
                    if updated.len() == before_len {
                        context.clone()
                    } else {
                        aiden_agent_core::AgentContext { messages: updated, tools: context.tools.clone() }
                    }
                }
            };
            let prepared = match &catalog {
                Some(catalog) => catalog.prepare_turn_context(&chat_id, refreshed),
                None => refreshed,
            };
            // `onDemandTools.prepare`: what the model loaded or called is declared from this step.
            Ok(match &on_demand {
                Some(held) => held.prepare(prepared),
                None => prepared,
            })
        })?;
        Ok(next.map(|context| aiden_agent_core::TurnUpdate {
            context: Some(context),
            ..aiden_agent_core::TurnUpdate::default()
        }))
    }

    /// `finishTurn: attendedAssistant ? endRunAfterIgnoredToolRecovery(() => attendedToolRecoveryRequested)`.
    async fn finish_turn(
        &self,
        turn: &aiden_agent_core::CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<aiden_agent_core::TurnAction>, AgentError> {
        if self.turn_prep.attended() {
            let requested = Arc::clone(&self.tool_recovery_requested);
            if let Some(action) = end_run_after_ignored_tool_recovery(move || requested.load(Ordering::SeqCst))(turn) {
                return Ok(Some(action));
            }
        }
        let hook = self.service.upgrade().and_then(|inner| lock(&inner.turn_continuation).clone());
        if let Some(hook) = hook {
            return hook.finish_turn(&self.chat_id, turn, signal).await;
        }
        Ok(None)
    }

    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        let mut out = if self.context_window > 0.0 { self.context_transform.transform(&messages) } else { messages };
        if let Some(hook) = self.service.upgrade().and_then(|inner| lock(&inner.turn_continuation).clone()) {
            out = hook.transform_context(&self.chat_id, out);
        }
        Ok(out)
    }

    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let Some(inner) = self.service.upgrade() else {
            return Err(AgentError::new("The generation service stopped."));
        };
        let service = GenerationService(inner);
        let deps = &service.0.deps;
        let unattended_reason = self
            .unattended_refusal
            .as_ref()
            .and_then(|refusal| refusal(&call.tool_call.name, &Value::Object(call.args.clone())));
        if let Some(reason) = unattended_reason.or_else(|| {
            deps.prompts.turn_tool_refusal(&self.chat_id).and_then(|refusal_fn| refusal_fn(&call.tool_call.name))
        }) {
            service.emit(
                &self.owner,
                &self.stream_id,
                GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
            );
            return Ok(Some(BeforeToolCallResult::block(reason)));
        }
        // `authorizeComputerUseAccess(context.toolCall.id, signal, runApproval?.mode)`: Computer
        // Use checks the chat's access (its own once-per-chat card) before the hooks run.
        if let Some(gate) = deps.approvals.tool_access_gate(&self.chat_id, &call.tool_call.name) {
            let cards: Arc<dyn ToolAccessCards> = Arc::new(StreamAccessCards {
                service: self.service.clone(),
                stream_id: self.stream_id.clone(),
                owner: self.owner.clone(),
                chat_hooks: self.chat_hooks.clone(),
                unattended: self.unattended,
            });
            let verdict = gate
                .authorize(ToolAccessCall {
                    chat_id: &self.chat_id,
                    stream_id: &self.stream_id,
                    tool_call_id: &call.tool_call.id,
                    tool_name: &call.tool_call.name,
                    cards,
                    signal,
                })
                .await;
            if let ToolAccessVerdict::Refused(reason) = verdict {
                // `blockComputerUse`: an aborted run records no blocked step.
                if !signal.is_cancelled() {
                    service.emit(
                        &self.owner,
                        &self.stream_id,
                        GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
                    );
                }
                return Ok(Some(BeforeToolCallResult::block(reason)));
            }
        }
        // `runPreToolUseHooks()`: the person's PreToolUse hooks block, ask or allow before the
        // approval gate. Computer Use and Form Fill check the chat's access first (v0.4).
        let mut hook_ask: Option<String> = None;
        let mut hook_verdict: Option<aiden_approvals::workspace_tool_approval::WorkspaceHook> = None;
        // A hook's `updatedInput` replaces the call's arguments (`workspace-chat-hooks.ts`
        // `Object.assign` in place): the gate below reads them and the tool runs them.
        let mut rewritten: Option<aiden_json::Object> = None;
        if let Some(hooks) = &self.chat_hooks {
            let original = serde_json::to_value(call.args).unwrap_or(serde_json::Value::Null);
            let mut args = original.clone();
            let result = hooks
                .pre_tool_use(&call.tool_call.id, &call.tool_call.name, &mut args, &call.context.tools, None)
                .await;
            if let aiden_hooks::PreToolUseHookResult::Block { reason } = result {
                service.emit(
                    &self.owner,
                    &self.stream_id,
                    GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
                );
                return Ok(Some(BeforeToolCallResult::block(reason)));
            }
            if args != original {
                match serde_json::from_value::<aiden_json::Object>(args) {
                    Ok(object) => rewritten = Some(object),
                    Err(_) => {
                        service.emit(
                            &self.owner,
                            &self.stream_id,
                            GenerationEventBody::Tool {
                                phase: ToolPhase::Blocked,
                                tool_name: call.tool_call.name.clone(),
                            },
                        );
                        return Ok(Some(BeforeToolCallResult::block(
                            "Blocked by a hook: it changed this tool's input into something that is not an object.",
                        )));
                    }
                }
            }
            match result {
                aiden_hooks::PreToolUseHookResult::Ask { reason } => {
                    hook_ask = Some(reason);
                    hook_verdict = Some(aiden_approvals::workspace_tool_approval::WorkspaceHook::Ask);
                }
                aiden_hooks::PreToolUseHookResult::Allow => {
                    hook_verdict = Some(aiden_approvals::workspace_tool_approval::WorkspaceHook::Allow);
                }
                _ => {}
            }
        }
        let call = match rewritten.as_ref() {
            Some(args) => BeforeToolCallContext { args, ..call },
            None => call,
        };
        let allowed = || rewritten.clone().map(BeforeToolCallResult::rewrite);
        self.run_approval.observe_context(&call.context.messages);
        let need = self.review_in_run(deps.approvals.clone(), &call, signal, hook_verdict).await;
        // A hook asked: this one action needs its own card, never a remembered approval.
        let need = match (need, &hook_ask) {
            (ApprovalNeed::Allow, Some(reason)) => ApprovalNeed::Ask(Box::new(ApprovalAsk {
                summary: format!("{}\n\n{reason}", call.tool_call.name),
                details: None,
                scopes: None,
                rule_target: None,
            })),
            (ApprovalNeed::Ask(mut ask), Some(reason)) => {
                ask.summary = format!("{}\n\n{reason}", ask.summary);
                ask.scopes = None;
                ask.rule_target = None;
                ApprovalNeed::Ask(ask)
            }
            (need, _) => need,
        };
        let ask = match need {
            ApprovalNeed::Allow => {
                // NOTE S-final2: `llm-client.ts` — the question card itself is the wait; hooks hear
                // about it.
                if call.tool_call.name == aiden_composer_core::ask_user_question::ASK_USER_QUESTION_TOOL_NAME
                    && let Some(hooks) = &self.chat_hooks
                {
                    hooks.notify("Aiden is asking you a question", "elicitation_dialog");
                }
                self.run_approval.observe_running(&call.tool_call.name, call.args);
                return Ok(allowed());
            }
            ApprovalNeed::Refuse(reason) => {
                service.emit(
                    &self.owner,
                    &self.stream_id,
                    GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
                );
                return Ok(Some(BeforeToolCallResult::block(reason)));
            }
            ApprovalNeed::Ask(ask) => ask,
        };
        if let (Some(rules), Some(target)) = (&deps.rules, &ask.rule_target)
            && rules.match_rule(&self.chat_id, target).ok().flatten().is_some()
        {
            self.run_approval.observe_running(&call.tool_call.name, call.args);
            return Ok(allowed());
        }
        // `approvals.detachStream(streamId)` for an unattended turn: the request settles at once
        // as `detached` with no card, so nothing waits for a person who is not there.
        if self.unattended {
            service.emit(
                &self.owner,
                &self.stream_id,
                GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
            );
            return Ok(Some(BeforeToolCallResult::block(tool_approval_block_reason(GateOutcome::Detached, false))));
        }
        // `notifyApprovalWaiting()`: Notification hooks hear that a card waits.
        if let Some(hooks) = &self.chat_hooks {
            hooks.notify(&format!("Aiden needs your permission to use {}", call.tool_call.name), "permission_prompt");
        }
        let approval_id = deps.ids.uuid();
        let (tx, rx) = oneshot::channel();
        let offered = ask.scopes.clone().unwrap_or_else(|| vec![ToolApprovalScope::Once]);
        lock(&service.0.approvals).insert(
            approval_id.clone(),
            PendingApproval { stream_id: self.stream_id.clone(), owner: self.owner.clone(), offered, reply: tx },
        );
        service.emit(
            &self.owner,
            &self.stream_id,
            GenerationEventBody::Approval(ApprovalPrompt {
                approval_id: approval_id.clone(),
                tool_call_id: call.tool_call.id.clone(),
                tool_name: call.tool_call.name.clone(),
                summary: JsString::from(ask.summary.as_str()),
                details: ask.details.clone(),
                preview: None,
                // `llm-client.ts` reads the command in plain words at request time, with the
                // chat's workspace folder and the home directory as context, and only when the
                // prompt carries no structured details (`approvalDetails ? undefined : ...`).
                reading: if ask.details.is_some() {
                    None
                } else {
                    deps.approvals
                        .command_reading(&self.chat_id, &call.tool_call.name, call.args)
                        .and_then(|reading| aiden_json::to_value(&reading).ok())
                },
                scopes: ask.scopes.clone(),
                // `workspaceAutoWouldJudge(...)`: the Ask card says when Auto would judge it.
                auto_would_judge: deps.approvals.auto_would_judge(
                    &self.chat_id,
                    &call.tool_call.name,
                    call.args,
                    &self.run_approval.for_call(aiden_approvals::coordinator::AbortSignal::new()),
                ),
            }),
        );
        let decision = tokio::select! {
            decision = rx => decision.ok(),
            () = signal.cancelled() => None,
        };
        lock(&service.0.approvals).remove(&approval_id);
        let outcome = match decision {
            Some(ApprovalDecision::Allow { scope }) => {
                let remembered = match scope {
                    ToolApprovalScope::Chat => Some(RuleMatch::Chat),
                    ToolApprovalScope::Workspace | ToolApprovalScope::Always => Some(RuleMatch::Always),
                    ToolApprovalScope::Once => None,
                };
                if let (Some(rules), Some(target), Some(scope)) = (&deps.rules, &ask.rule_target, remembered) {
                    // A grant that cannot be remembered still allows this call.
                    rules.grant(scope, &self.chat_id, target, None).ok();
                }
                ApprovalOutcome::Allowed
            }
            Some(ApprovalDecision::Deny) => ApprovalOutcome::Denied,
            Some(ApprovalDecision::Detached) => ApprovalOutcome::Detached,
            None => ApprovalOutcome::Cancelled,
        };
        service.emit(&self.owner, &self.stream_id, GenerationEventBody::ApprovalWithdrawn { approval_id, outcome });
        if outcome == ApprovalOutcome::Allowed {
            self.run_approval.observe_running(&call.tool_call.name, call.args);
            return Ok(allowed());
        }
        service.emit(
            &self.owner,
            &self.stream_id,
            GenerationEventBody::Tool { phase: ToolPhase::Blocked, tool_name: call.tool_call.name.clone() },
        );
        let reason = match outcome {
            ApprovalOutcome::Denied => tool_approval_block_reason(GateOutcome::Denied, false),
            ApprovalOutcome::Detached => tool_approval_block_reason(GateOutcome::Detached, false),
            _ => tool_approval_block_reason(GateOutcome::Cancelled, false),
        };
        Ok(Some(BeforeToolCallResult::block(reason)))
    }
}

#[derive(Default)]
struct ProjectorState {
    accumulated: Accumulated,
    turn_start: TurnStart,
    turn_has_text: bool,
    continues_cut_off: bool,
}

/// Projects agent events into generation events, with the text and reasoning reconcile.
struct Projector {
    sink: Arc<dyn GenerationSink>,
    owner: GenerationOwner,
    chat_id: String,
    stream_id: String,
    expose_reasoning: bool,
    clock: Arc<dyn Clock>,
    model: Model,
    deployment: Deployment,
    usage_recorder: Arc<dyn UsageRecorder>,
    /// `options.usageSource ?? "chat"`: what the replies' usage is recorded under.
    usage_source: String,
    state: Mutex<ProjectorState>,
    /// The run's v3 timeline (tool and thinking steps), saved with the reply.
    timeline: Mutex<GenerationTimelineProjector>,
    /// The open `compact_context` step (`activeCompactionStepId`).
    compaction_step: Mutex<Option<String>>,
    /// Tool calls already published from their streaming identity (`pendingToolCalls`).
    pending_tool_calls: Mutex<std::collections::HashSet<String>>,
    /// Prompt source receiving streaming tool-call notifications (e.g. `UiDraftSession`).
    prompts: Arc<dyn PromptSource>,
}

impl Projector {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sink: Arc<dyn GenerationSink>,
        owner: GenerationOwner,
        chat_id: String,
        stream_id: String,
        expose_reasoning: bool,
        clock: Arc<dyn Clock>,
        model: Model,
        deployment: Deployment,
        usage_recorder: Arc<dyn UsageRecorder>,
        usage_source: String,
        prompts: Arc<dyn PromptSource>,
    ) -> Self {
        let now = clock.clone();
        let emit_sink = sink.clone();
        let emit_owner = owner.clone();
        let emit_stream = stream_id.clone();
        let timeline = GenerationTimelineProjector::new(
            stream_id.clone(),
            Box::new(move |snapshot| {
                emit_sink.emit(GenerationEvent {
                    owner: emit_owner.clone(),
                    stream_id: emit_stream.clone(),
                    body: GenerationEventBody::Timeline { timeline: snapshot.clone() },
                });
            }),
            Box::new(move || now.now_ms() as f64),
        );
        Self {
            sink,
            owner,
            chat_id,
            stream_id,
            expose_reasoning,
            clock,
            model,
            deployment,
            usage_recorder,
            usage_source,
            state: Mutex::new(ProjectorState::default()),
            timeline: Mutex::new(timeline),
            compaction_step: Mutex::new(None),
            pending_tool_calls: Mutex::default(),
            prompts,
        }
    }

    fn chat_id(&self) -> Option<&str> {
        (!self.chat_id.is_empty()).then_some(self.chat_id.as_str())
    }

    /// `onCompactionEvent`'s timeline half. The coordinator's end event carries no result
    /// metrics, so the finished step shows no token detail.
    fn on_compaction(&self, event: &CompactionEvent, stopped_by_user: impl FnOnce() -> bool) {
        match event {
            CompactionEvent::Start { .. } => {
                let id = lock(&self.timeline).compaction_started();
                *lock(&self.compaction_step) = Some(id);
            }
            CompactionEvent::End { compacted, aborted, .. } => {
                let Some(id) = lock(&self.compaction_step).take() else { return };
                let status = if *aborted {
                    "cancelled"
                } else if *compacted {
                    "completed"
                } else {
                    "failed"
                };
                let stopped_by_user = *aborted && stopped_by_user();
                lock(&self.timeline).compaction_finished(&id, status, None, stopped_by_user);
            }
        }
    }

    /// `finish(status, cancellationOrigin)` on the run's timeline: the snapshot to save, or
    /// `None` when there is nothing to keep (no steps and a completed run, as `persistAssistant`
    /// skips it).
    fn finish_timeline(&self, status: &'static str, origin: Option<&str>) -> (Option<Value>, Value, usize) {
        if let Some(chat_id) = self.chat_id() {
            self.prompts.on_tool_call_stream(chat_id, ToolCallStreamEvent::Dispose);
        }
        let mut timeline = lock(&self.timeline);
        let snapshot = timeline.finish(status, origin);
        let steps = timeline.step_count();
        ((steps > 0 || status != "completed").then(|| snapshot.clone()), snapshot, steps)
    }

    /// `timeline.publicToolCallId` over the finished run, as a raw-id → public-id JSON object.
    fn public_tool_call_ids(&self) -> Value {
        let mut ids = Object::new();
        for (raw, public) in lock(&self.timeline).public_tool_call_ids() {
            ids.insert(raw, public.into());
        }
        Value::Object(ids)
    }

    fn emit(&self, body: GenerationEventBody) {
        self.sink.emit(GenerationEvent { owner: self.owner.clone(), stream_id: self.stream_id.clone(), body });
    }

    fn accumulated(&self) -> Accumulated {
        lock(&self.state).accumulated.clone()
    }
}

#[async_trait]
impl AgentListener for Projector {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        match event {
            AgentEvent::MessageStart { message: AgentMessage::Assistant(_) } => {
                lock(&self.timeline).begin_assistant_message();
                let mut state = lock(&self.state);
                state.turn_start = TurnStart {
                    full: utf16_len(&state.accumulated.full),
                    reasoning: utf16_len(&state.accumulated.reasoning),
                };
                state.turn_has_text = false;
            }
            AgentEvent::MessageUpdate { message, assistant_message_event } => match assistant_message_event {
                AssistantMessageEvent::TextDelta { delta, .. } => {
                    let streamed = {
                        let mut state = lock(&self.state);
                        let mut streamed = String::new();
                        if !state.turn_has_text && !state.continues_cut_off {
                            // A new turn's prose joins after a paragraph break, as the reconcile does.
                            streamed = crate::projection::assistant_turn_text_separator(&state.accumulated.full, delta);
                        }
                        if !delta.is_empty() {
                            state.turn_has_text = true;
                        }
                        streamed.push_str(delta);
                        state.accumulated.full.push_str(&streamed);
                        streamed
                    };
                    self.emit(GenerationEventBody::Delta { delta: JsString::from(streamed.as_str()), reset: false });
                }
                AssistantMessageEvent::ThinkingStart { .. } => lock(&self.timeline).thinking_started(),
                AssistantMessageEvent::ThinkingEnd { .. } => lock(&self.timeline).thinking_ended(),
                AssistantMessageEvent::ThinkingDelta { delta, .. } if self.expose_reasoning => {
                    let (start, end) = {
                        let mut state = lock(&self.state);
                        let start = utf16_len(&state.accumulated.reasoning) as f64;
                        state.accumulated.reasoning.push_str(delta);
                        let end = utf16_len(&state.accumulated.reasoning) as f64;
                        (start, end)
                    };
                    lock(&self.timeline).reasoning_delta(start, end);
                    self.emit(GenerationEventBody::ReasoningDelta { delta: JsString::from(delta.as_str()) });
                }
                AssistantMessageEvent::ToolcallStart { content_index, .. }
                | AssistantMessageEvent::ToolcallDelta { content_index, .. }
                | AssistantMessageEvent::ToolcallEnd { content_index, .. } => {
                    // Compatible providers may supply the call identity after the first chunk:
                    // publish it once while arguments are still arriving (`toolStarted(id, name, {})`).
                    let block = match assistant_message_event {
                        AssistantMessageEvent::ToolcallEnd { tool_call, .. } => Some(tool_call),
                        _ => match message {
                            AgentMessage::Assistant(assistant) => match assistant.content.get(*content_index) {
                                Some(aiden_pi_ai::Content::ToolCall(tc)) => Some(tc),
                                _ => None,
                            },
                            _ => None,
                        },
                    };
                    if let Some(tc) = block
                        && !tc.id.is_empty()
                        && !tc.name.is_empty()
                    {
                        if lock(&self.pending_tool_calls).insert(tc.id.clone()) {
                            let offset = utf16_len(&lock(&self.state).accumulated.full) as f64;
                            let mut timeline = lock(&self.timeline);
                            timeline.set_content_offset(offset);
                            timeline.tool_started(&tc.id, &tc.name, Some(&Value::Object(Object::new())));
                        }
                        if let Some(chat_id) = self.chat_id() {
                            let public_id = lock(&self.timeline).public_tool_call_id(&tc.id);
                            self.prompts.on_tool_call_stream(
                                chat_id,
                                ToolCallStreamEvent::Delta {
                                    raw_tool_call_id: tc.id.clone(),
                                    public_tool_call_id: public_id,
                                    tool_name: tc.name.clone(),
                                    args: Value::Object(tc.arguments.clone()),
                                },
                            );
                            if matches!(assistant_message_event, AssistantMessageEvent::ToolcallEnd { .. }) {
                                self.prompts.on_tool_call_stream(
                                    chat_id,
                                    ToolCallStreamEvent::End { raw_tool_call_id: tc.id.clone() },
                                );
                            }
                        }
                    }
                }
                _ => {}
            },
            AgentEvent::MessageEnd { message: AgentMessage::Assistant(message) } => {
                let usage = ResponseUsage::from_assistant(
                    message,
                    &self.model,
                    self.deployment == Deployment::Local,
                    &self.usage_source,
                    self.clock.now_ms() as f64,
                );
                self.usage_recorder.record(&usage);
                let projection = {
                    let mut state = lock(&self.state);
                    let projection = reconcile_terminal_assistant_projection(
                        &state.accumulated,
                        state.turn_start,
                        message,
                        self.expose_reasoning,
                        state.continues_cut_off,
                    );
                    state.continues_cut_off = false;
                    state.accumulated =
                        Accumulated { full: projection.full.clone(), reasoning: projection.reasoning.clone() };
                    projection
                };
                if projection.changed {
                    self.emit(GenerationEventBody::Delta {
                        delta: JsString::from(projection.full.as_str()),
                        reset: true,
                    });
                }
            }
            AgentEvent::ToolExecutionStart { tool_call_id, tool_name, args } => {
                let offset = utf16_len(&lock(&self.state).accumulated.full) as f64;
                {
                    let mut timeline = lock(&self.timeline);
                    timeline.set_content_offset(offset);
                    timeline.tool_started(tool_call_id, tool_name, Some(args));
                    timeline.tool_running(tool_call_id);
                }
                self.emit(GenerationEventBody::Tool { phase: ToolPhase::Call, tool_name: tool_name.clone() });
            }
            AgentEvent::ToolExecutionEnd { tool_call_id, tool_name, is_error, result, .. } => {
                if *is_error && let Some(chat_id) = self.chat_id() {
                    self.prompts.on_tool_call_stream(
                        chat_id,
                        ToolCallStreamEvent::Cancel { raw_tool_call_id: tool_call_id.clone() },
                    );
                }
                let status = if *is_error { "failed" } else { "completed" };
                // NOTE O-browser13: TS `timeline.toolFinished(id, status, status === "completed" ?
                // event.result?.details : ...)`: a completed step keeps its display recap (a
                // browser recording's card, a web_fetch extraction, a questionnaire).
                let details = if *is_error { None } else { result.details.as_ref() };
                lock(&self.timeline).tool_finished(tool_call_id, status, details, false);
                let phase = if *is_error { ToolPhase::Error } else { ToolPhase::Result };
                self.emit(GenerationEventBody::Tool { phase, tool_name: tool_name.clone() });
            }
            _ => {}
        }
        Ok(())
    }
}

#[async_trait]
impl RunCallbacks for Projector {
    async fn on_retry(&self, event: RetryEvent) -> Result<(), AgentError> {
        let mut retry = Object::new();
        retry.insert("attempt", Value::from(f64::from(event.attempt)));
        retry.insert("maxAttempts", Value::from(f64::from(event.max_attempts)));
        retry.insert("retryAt", Value::from(self.clock.now_ms() as f64 + event.delay_ms));
        let mut fields = Object::new();
        fields.insert("retry", Value::Object(retry));
        self.emit(GenerationEventBody::Status { phase: StatusPhase::Retrying, fields });
        Ok(())
    }

    async fn on_continue(&self, _event: ContinueEvent) -> Result<(), AgentError> {
        lock(&self.state).continues_cut_off = true;
        Ok(())
    }
}

/// The app's model runtime as the compaction summary transport (one standalone request per call,
/// carrying its own `sessionId` and `cacheRetention`).
pub(crate) struct RuntimeSummary(pub(crate) Arc<dyn ModelRuntimePort>);

#[async_trait]
impl SummaryRuntimePort for RuntimeSummary {
    async fn complete_summary(
        &self,
        request: CompletionRequest,
        meta: SummaryRequestMeta,
    ) -> Result<AssistantMessage, AgentError> {
        let retention = meta.cache_retention.map(aiden_compaction::CacheRetention::to_pi);
        self.0.complete_with_identity(request, meta.session_id, retention).await
    }

    async fn complete_continuation(
        &self,
        request: aiden_agent_runtime::ContinuationRequest,
    ) -> Result<AssistantMessage, AgentError> {
        self.0.complete_continuation(request).await
    }
}

/// The run's Auto approval state: the saved chat's request and taint, and a judge built on first
/// use on the approval model named in Advanced, else the chat's own model (`runApprovalJudge`).
/// A named model that can't be resolved, or no async runtime to run the request on, leaves the
/// judge without a model, so every judged call shows its card.
fn build_run_approval(
    inner: &Arc<Inner>,
    chat_id: &str,
    model: &Model,
    deployment: Deployment,
    owner: &UsageOwner,
    recorder: &Arc<dyn UsageRecorder>,
    mcp_turn: &crate::mcp::McpTurnTools,
) -> Arc<crate::run_approval::RunApproval> {
    let connectors = run_connector_tools(&mcp_turn.metadata);
    let late = mcp_turn.late.clone();
    let chat_messages: Vec<Value> = lock(&inner.chat_store)
        .as_ref()
        .and_then(|store| store.get(chat_id).ok().flatten())
        .and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let deps = &inner.deps;
    let approvals = deps.approvals.clone();
    let models = deps.models.clone();
    let runtime = deps.runtime.clone();
    let run_model = model.clone();
    let run_local = deployment == Deployment::Local;
    let accounting = (deps.spending.clone(), owner.clone(), recorder.clone(), deps.clock.clone(), deps.ids.clone());
    let handle = tokio::runtime::Handle::try_current().ok();
    let complete: crate::run_approval::JudgeCompleteFactory = Box::new(move || {
        let handle = handle.clone()?;
        let (model, local) = match approvals.approval_model() {
            Some((provider_id, model_id)) => {
                let (model, deployment) = models.resolve(&provider_id, &model_id)?;
                (model, deployment == Deployment::Local)
            }
            None => (run_model.clone(), run_local),
        };
        let (spending, owner, recorder, clock, ids) = accounting.clone();
        Some(Arc::new(crate::run_approval::RuntimeJudgeComplete {
            runtime: runtime.clone(),
            model,
            local,
            accounting: crate::run_approval::JudgeAccounting { recorder, spending, owner, clock, ids },
            handle,
        }) as Arc<dyn aiden_approvals::approval_judge::ApprovalJudgeComplete>)
    });
    let run = crate::run_approval::RunApproval::new(&chat_messages, complete)
        .with_connectors(connectors)
        .with_started_chat_trust(&chat_messages, deps.approvals.started_chat_run_trust(chat_id));
    // `isConnectorTool`: a server admitted after the turn started is a connection tool too.
    let run = match late {
        Some(late) => run.with_late_connectors(Arc::new(move || run_connector_tools(&late.metadata()))),
        None => run,
    };
    let run = Arc::new(run);
    // `leadRunTaint.tainted`: this chat's `child_chats` calls read the live run while it lasts.
    let live = Arc::downgrade(&run);
    deps.approvals.register_live_run_taint(chat_id, Arc::new(move || live.upgrade().is_some_and(|run| run.tainted())));
    run
}

/// The run's connection tools, by model-facing name (`mcpAgentToolIdentity` + `declaredReadOnlyHint`).
fn run_connector_tools(
    mcp_tools: &[aiden_mcp::identity::McpAgentTool],
) -> HashMap<String, crate::run_approval::RunConnectorTool> {
    mcp_tools
        .iter()
        .filter_map(|tool| {
            let identity = tool.identity.as_ref()?;
            Some((
                tool.name.clone(),
                crate::run_approval::RunConnectorTool {
                    server_id: identity.server_id.clone(),
                    remote_name: identity.tool_name.clone(),
                    read_only_hint: aiden_approvals::tool_classes::declared_read_only_hint(
                        tool.descriptor.as_ref().and_then(|descriptor| descriptor.annotations.as_ref()),
                    ),
                },
            ))
        })
        .collect()
}

/// Where a summary request's usage and spend go.
struct SummaryAccountingTarget {
    recorder: Arc<dyn UsageRecorder>,
    spending: Option<Arc<dyn SpendingPort>>,
    owner: UsageOwner,
    model: Model,
    local: bool,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
}

/// `createPiCompactionModels(runtime, (message) => { spendingMeter.count(message); usageStore.record(
/// assistantUsageRecord({ message, provider, model, source: "compaction" })) })`.
fn summary_accounting(target: SummaryAccountingTarget) -> SummaryAccounting {
    let target = Arc::new(target);
    Arc::new(move |message: AssistantMessage| {
        let target = target.clone();
        Box::pin(async move {
            let now = target.clock.now_ms() as f64;
            if let Some(spending) = &target.spending {
                let spend = ResponseSpend {
                    owner: target.owner.clone(),
                    provider_id: message.provider.clone(),
                    model: message.model.clone(),
                    cost_usd: message.usage.cost.total,
                    dispatch_id: target.ids.uuid(),
                    at: now,
                };
                // A failed spending write must not fail the summary (the turn's own responses
                // report theirs as harness faults); the usage record below still lands.
                if spending.record_response(&spend).is_err() {}
            }
            target.recorder.record(&ResponseUsage::from_assistant(
                &message,
                &target.model,
                target.local,
                "compaction",
                now,
            ));
        })
    })
}

/// The `mcp_servers` section's input: each MCP tool's discovery record (`markMcpAgentTool`).
fn mcp_discoverable_tools(metadata: &[aiden_mcp::identity::McpAgentTool]) -> Vec<crate::prompt::DiscoverableTool> {
    metadata
        .iter()
        .map(|tool| crate::prompt::DiscoverableTool {
            name: tool.name.clone(),
            discovery: tool.discovery.as_ref().map(|discovery| crate::prompt::ToolDiscoveryMetadata {
                namespace: discovery.namespace.clone(),
                label: discovery.label.clone(),
                alias: discovery.alias.clone(),
                description: discovery.description.clone(),
                instructions: discovery.instructions.clone(),
            }),
            is_mcp: tool.identity.is_some(),
        })
        .collect()
}

struct TurnCodemodeHost {
    tools: Vec<Arc<dyn AgentTool>>,
    harness: Arc<Mutex<Option<RuntimeHarness>>>,
    /// `lateMcpDiscovery`: servers still discovering when the turn started.
    late: Option<crate::mcp::McpLateTurnTools>,
}

impl TurnCodemodeHost {
    /// `candidate?.getCallableTools()`: once the turn's harness exists, its live callable tools
    /// (declared, deferred, and MCP tools admitted since the turn started); before that, the
    /// inventory the turn was built with.
    fn live_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        match lock(&self.harness).as_ref() {
            Some(harness) => harness.callable_tools(),
            None => self.tools.clone(),
        }
    }
}

impl aiden_agent_runtime::tool_discovery::PiToolDiscoveryHost for TurnCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.live_tools()
    }

    fn is_callable(&self, tool: &dyn AgentTool) -> bool {
        aiden_agent_runtime::codemode::is_pi_codemode_callable(tool)
    }

    /// `settled: (signal) => lateMcpDiscovery.settled(signal)`.
    fn settled(
        &self,
        signal: aiden_agent_core::CancelSignal,
    ) -> Option<aiden_agent_runtime::tool_discovery::DiscoverySettledFuture> {
        self.late.as_ref().map(|late| late.settled(signal))
    }
}

impl aiden_agent_runtime::codemode::PiCodemodeHost for TurnCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.live_tools()
    }

    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: Value,
        signal: aiden_agent_core::CancelSignal,
    ) -> aiden_agent_runtime::codemode::CodemodeExecuteFuture {
        let harness = lock(&self.harness).clone();
        Box::pin(async move {
            let Some(harness) = harness else {
                return aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: aiden_agent_core::AgentToolResult::text("The runtime turn is no longer active."),
                    is_error: true,
                };
            };
            match harness.execute_nested_tool_call(&parent_tool_call_id, &name, args, signal).await {
                Ok(outcome) => outcome,
                Err(err) => aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: aiden_agent_core::AgentToolResult::text(err),
                    is_error: true,
                },
            }
        })
    }

    /// `settled: (signal) => lateMcpDiscovery.settled(signal)`: a script's inventory lookups wait
    /// for servers still discovering.
    fn settled(
        &self,
        signal: aiden_agent_core::CancelSignal,
    ) -> Option<aiden_agent_runtime::tool_discovery::DiscoverySettledFuture> {
        self.late.as_ref().map(|late| late.settled(signal))
    }
}

/// A context-meter tool carrying its MCP discovery and identity, so connector tools and server
/// guidance are counted as `mcp-tools` rather than built-in tools.
fn mcp_context_tool(mut tool: ContextTool, metadata: &[aiden_mcp::identity::McpAgentTool]) -> ContextTool {
    let Some(mcp) = metadata.iter().find(|entry| entry.name == tool.name) else {
        return tool;
    };
    tool.codemode = mcp.codemode;
    tool.always_declared = mcp.always_declared;
    tool.discovery = mcp.discovery.as_ref().map(|discovery| crate::generation::ContextToolDiscovery {
        namespace: discovery.namespace.clone(),
        label: discovery.label.clone(),
        alias: discovery.alias.clone(),
        description: discovery.description.clone(),
        instructions: discovery.instructions.clone(),
    });
    tool.mcp_identity = mcp.identity.as_ref().map(|identity| (identity.server_id.clone(), identity.tool_name.clone()));
    tool
}

/// `preCompactCompactionOptions(hooks, trigger).summaryInstructions`: a chat's PreCompact hooks
/// as compaction summary instructions. The dispatch never fails the compaction.
pub fn pre_compact_instructions(
    hooks: aiden_hooks::WorkspaceChatHooks,
    trigger: &'static str,
) -> aiden_compaction::coordinator::SummaryInstructionsHook {
    Arc::new(move |reason, signal| {
        let hooks = hooks.clone();
        Box::pin(async move {
            let token = tokio_util::sync::CancellationToken::new();
            let child = token.clone();
            let watch = tokio::spawn(async move {
                signal.cancelled().await;
                child.cancel();
            });
            let reason = match reason {
                aiden_compaction::coordinator::CompactionReason::Threshold => "threshold",
                aiden_compaction::coordinator::CompactionReason::Overflow => "overflow",
                aiden_compaction::coordinator::CompactionReason::Manual => "manual",
            };
            let text = aiden_hooks::pre_compact_summary_instructions(&hooks, trigger, reason, Some(token)).await;
            watch.abort();
            Ok(text)
        })
    })
}

#[cfg(test)]
mod tests {
    use aiden_chats::store::{ChatStoreOptions, NewChat};

    use super::*;

    fn queued_user(dir: &std::path::Path) -> (Arc<ChatStore>, ChatStoreQueuedUser) {
        let chats_dir = dir.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        let store = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
        store.create(NewChat { id: Some("chat-q".to_owned()), ..NewChat::default() }).unwrap();
        let projector = ChatStoreQueuedUser {
            store: store.clone(),
            chat_id: "chat-q".to_owned(),
            provider_id: "faux".to_owned(),
            model: "faux-model".to_owned(),
        };
        (store, projector)
    }

    #[tokio::test]
    async fn queued_guidance_is_saved_to_the_visible_chat_and_its_id_returned() {
        let dir = tempfile::tempdir().unwrap();
        let (store, projector) = queued_user(dir.path());
        let id = projector
            .project(&AgentMessage::user_text("steer this way".to_owned(), 1.0), &CancelSignal::default())
            .await
            .unwrap();
        let chat = store.get("chat-q").unwrap().unwrap();
        let last = chat.get("messages").and_then(Value::as_array).and_then(|m| m.last()).unwrap().clone();
        assert_eq!(last.get("id").and_then(Value::as_str), Some(id.as_str()));
        assert_eq!(last.get("role").and_then(Value::as_str), Some("user"));
        assert_eq!(last.get("content").and_then(Value::as_str), Some("steer this way"));
        assert_eq!(chat.get("model").and_then(Value::as_str), Some("faux-model"));
    }

    #[tokio::test]
    async fn queued_guidance_without_text_or_after_stop_is_never_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (store, projector) = queued_user(dir.path());
        let blank = projector.project(&AgentMessage::user_text("  ".to_owned(), 1.0), &CancelSignal::default()).await;
        assert_eq!(blank.unwrap_err().0, "Queued guidance must contain text.");
        let stopped = CancelSignal::default();
        stopped.cancel();
        let late = projector.project(&AgentMessage::user_text("too late".to_owned(), 1.0), &stopped).await;
        assert_eq!(late.unwrap_err().0, "The response stopped before guidance was saved.");
        let chat = store.get("chat-q").unwrap().unwrap();
        assert!(chat.get("messages").and_then(Value::as_array).is_some_and(Vec::is_empty));
    }
}
