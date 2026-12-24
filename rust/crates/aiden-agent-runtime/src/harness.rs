//! `PiAgentRuntimeHarness` (`pi-agent-runtime-harness.ts`): the managed run around the Pi
//! agent. It gates the run, journals input and assistant tool plans before effects, retries
//! provider failures with growing waits, continues cut-off replies, honours Stop and quit,
//! bounds queued input, records effect evidence and closes every run with one terminal outcome.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use aiden_core::{Clock, IdSource};
use aiden_generation_core::context::{GenerationEmergencyProjection, NextContextUsageProjection};
use aiden_generation_core::contracts::{ResponseSpend, SpendingPort, TurnUsageRecord, UsageOwner, UsagePort};
use aiden_generation_core::managed_run::{
    PiManagedRunEvent, PiManagedRunState, QueueBlock, StopState, pi_managed_queue_block, transition_pi_managed_run,
};
use aiden_generation_core::runtime_events::{
    PiRuntimeAgentEvent, PiRuntimeEventChannel, PiRuntimeEventObserver, PiRuntimeEventPayload, PiRuntimeEventState,
    PiRuntimeIdentity, PiRuntimeLane, RetryReason as RuntimeRetryReason, RunEnd as RuntimeRunEnd,
    RunInput as RuntimeRunInput, RunOutcome as RuntimeRunOutcome, Spawn as RuntimeEventSpawn,
};
use aiden_json::Value;
use aiden_pi_ai::transcript::{current_system_message, system_message_text};
use aiden_pi_ai::{AssistantMessage, Content, Message, Model, StopReason};
use aiden_shared::provider_failure::ProviderFailureDiagnosticFields;
use async_trait::async_trait;
use futures_util::future::join_all;
use tokio::sync::watch;

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, Agent, AgentContext, AgentError, AgentEvent, AgentHooks, AgentListener,
    AgentMessage, AgentOptions, AgentState, AgentTool, AgentToolResult, AgentToolResultMessage, AssistantEventStream,
    BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn, QueueMode, RequestSnapshot, StreamFn,
    StreamRequest, ToolDiscoveryMetadata, ToolExecution, ToolFailure, ToolUpdates, TurnAction, TurnUpdate,
    convert_to_llm, validate::validate_tool_arguments,
};
use aiden_pi_ai::ToolCall;
use aiden_tools::seam::ReplayPolicy;

use crate::codemode::{CodemodeToolOutcome, capture_mcp_script_result};

use crate::cut_off::{CutOffReason, cut_off_continuation_message, kept_cut_off_reply};
use crate::effects::{
    EffectOwner, EffectState, EffectStore, Lane, OperationState, PrepareEffect, Replay, StartOperation, terminal_digest,
};
use crate::harness_context::{
    GenerationContextOptions, GenerationContextTransform, pi_runtime_private_failure, project_next_context_usage,
};
use crate::harness_contributions::{
    RuntimeContributionSnapshot, RuntimeResourceSnapshot, apply_provider_request_patch, compose_entry_projectors,
    new_durable_section_messages, public_provider_response_headers, resolve_extension_contribution_snapshot,
    snapshot_extension,
};
use crate::ports::{
    CompactionFailure, CompactionPort, ProviderHookStream, ProviderPayloadCallback, ProviderPayloadContext,
    ProviderRequestContext, ProviderRequestOptions, ProviderResponseCallback, ProviderResponseContext,
    ProviderResponseSnapshot, RuntimeExtension,
};
use crate::retry::PI_RUNTIME_MAX_ATTEMPTS;
use crate::session::{ProjectedSession, SessionPort};
use crate::side_by_side::SideBySideTools;

/// `MAX_ACCEPTED_QUEUE_MESSAGES`.
pub const MAX_ACCEPTED_QUEUE_MESSAGES: usize = 32;
/// Blocked-call text when host preparation throws.
pub const HOST_PREPARE_FAILED: &str = "The host could not safely prepare this tool call.";
/// Blocked-call text when effect preparation cannot persist.
pub const EFFECT_PREPARE_FAILED: &str = "The tool effect could not be prepared durably.";
/// Result text when terminal effect evidence cannot persist.
pub const EFFECT_FINISH_FAILED: &str = "The tool effect completed, but its durable outcome could not be recorded.";
/// The fault message of a throwing turn extension.
pub const EXTENSION_TURN_FAULT: &str = "A Pi runtime turn extension failed.";
/// Thrown when a run, reset or queue drain overlaps an active run.
pub const HARNESS_BUSY: &str = "Pi runtime harness is busy.";
/// Thrown when a durable runtime is driven through `prompt`.
pub const DURABLE_NEEDS_RUN_MANAGED: &str = "Durable Pi runtimes must use runManaged().";

/// `PiRuntimeFailureReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureReason {
    /// `request-failed`.
    RequestFailed,
    /// `context-overflow`.
    ContextOverflow,
    /// `compaction-failed`.
    CompactionFailed,
    /// `output-limit`.
    OutputLimit,
    /// `interrupted`.
    Interrupted,
}

impl FailureReason {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestFailed => "request-failed",
            Self::ContextOverflow => "context-overflow",
            Self::CompactionFailed => "compaction-failed",
            Self::OutputLimit => "output-limit",
            Self::Interrupted => "interrupted",
        }
    }
}

/// `PiRuntimeHostFaultKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostFaultKind {
    /// `session`.
    Session,
    /// `compaction`.
    Compaction,
    /// `inference`.
    Inference,
    /// `lifecycle`.
    Lifecycle,
    /// `policy`.
    Policy,
    /// `invariant`.
    Invariant,
}

/// The terminal outcome's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutcomeKind {
    /// `completed`.
    Completed,
    /// `app_cancelled`.
    AppCancelled,
    /// `provider_failed`.
    ProviderFailed(FailureReason),
    /// `host_failed`.
    HostFailed(HostFaultKind),
}

/// `PiRuntimeTerminalOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalOutcome {
    /// Kind.
    pub kind: OutcomeKind,
    /// The last assistant message (closed failure text for failures).
    pub final_message: Option<AssistantMessage>,
    /// Recovery removed the final message from the branch.
    pub final_message_was_abandoned: bool,
    /// Attempts made.
    pub attempts: u32,
    /// `providerFailureFromTerminalOutcome`, classified from the provider's own error before the
    /// final message is closed (`pi-agent-runtime-harness.ts`): only for `provider_failed`.
    pub provider_failure: Option<aiden_shared::provider_failure::ProviderFailureV1>,
}

/// Where a fault came from (`PiHarnessFault.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultSource {
    /// `extension_context`.
    ExtensionContext,
    /// `extension_finish_turn`.
    ExtensionFinishTurn,
    /// `extension_tool_call`.
    ExtensionToolCall,
    /// `extension_after_tool`.
    ExtensionAfterTool,
    /// `extension_before_provider`.
    ExtensionBeforeProvider,
    /// `extension_provider_payload`.
    ExtensionProviderPayload,
    /// `extension_after_provider`.
    ExtensionAfterProvider,
    /// `extension_runtime_observer`.
    ExtensionRuntimeObserver,
    /// `host_tool_call`.
    HostToolCall,
    /// `host_context`.
    HostContext,
    /// `host_provider_hook`.
    HostProviderHook,
    /// `host_prepare_turn`.
    HostPrepareTurn,
    /// `inference`.
    Inference,
    /// `session`.
    Session,
    /// `compaction`.
    Compaction,
    /// `lifecycle_subscriber`.
    LifecycleSubscriber,
    /// `extension_observer`: a passive extension observer failed.
    ExtensionObserver,
}

impl FaultSource {
    /// The wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExtensionContext => "extension_context",
            Self::ExtensionFinishTurn => "extension_finish_turn",
            Self::ExtensionToolCall => "extension_tool_call",
            Self::ExtensionAfterTool => "extension_after_tool",
            Self::ExtensionBeforeProvider => "extension_before_provider",
            Self::ExtensionProviderPayload => "extension_provider_payload",
            Self::ExtensionAfterProvider => "extension_after_provider",
            Self::ExtensionRuntimeObserver => "extension_runtime_observer",
            Self::HostToolCall => "host_tool_call",
            Self::HostContext => "host_context",
            Self::HostProviderHook => "host_provider_hook",
            Self::HostPrepareTurn => "host_prepare_turn",
            Self::Inference => "inference",
            Self::Session => "session",
            Self::Compaction => "compaction",
            Self::LifecycleSubscriber => "lifecycle_subscriber",
            Self::ExtensionObserver => "extension_observer",
        }
    }

    /// True when this fault comes from a passive observer and must not fail a prompt/run.
    pub fn is_passive(self) -> bool {
        matches!(self, Self::ExtensionObserver | Self::ExtensionAfterProvider | Self::ExtensionRuntimeObserver)
    }
}

/// `PiHarnessFault`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessFault {
    /// Source.
    pub source: FaultSource,
    /// The extension, when one failed.
    pub extension_id: Option<String>,
    /// Private error text (never shown to the person).
    pub message: String,
}

/// A queue receipt (`PiRuntimeQueueReceipt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueReceipt {
    /// Accepted onto a queue.
    Accepted(QueueKind),
    /// Rejected.
    Rejected(QueueRejection),
}

/// Which queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueKind {
    /// `steer`.
    Steer,
    /// `follow-up`.
    FollowUp,
}

/// Why queued input was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueRejection {
    /// `not-active`.
    NotActive,
    /// `cancelled`.
    Cancelled,
    /// `invalid-message`.
    InvalidMessage,
    /// `capacity`.
    Capacity,
}

/// `runManaged` input.
#[allow(clippy::large_enum_variant, reason = "built once per run")]
#[derive(Debug, Clone)]
pub enum RunInput {
    /// `continue-durable-tail`.
    ContinueDurableTail,
    /// `append-and-run`.
    AppendAndRun {
        /// The visible input.
        message: AgentMessage,
        /// Host messages journaled after it.
        following: Vec<AgentMessage>,
    },
}

/// `PiRuntimeRetryEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryEvent {
    /// The attempt about to start.
    pub attempt: u32,
    /// Attempt limit.
    pub max_attempts: u32,
    /// The request was made smaller (a compaction or fewer images), not only sent again.
    pub overflow: bool,
    /// The wait.
    pub delay_ms: f64,
    /// A dropped stream's text is kept.
    pub keeps_partial: bool,
}

/// `PiRuntimeContinueEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinueEvent {
    /// 1-based.
    pub continuation: u32,
    /// Cap.
    pub max_continuations: u32,
    /// Why.
    pub reason: CutOffReason,
}

/// `PiRuntimeStopEvent`.
#[derive(Debug, Clone)]
pub struct StopEvent {
    /// The finished reply.
    pub final_message: AssistantMessage,
    /// Stop continuations so far.
    pub continuations: u32,
    /// Cap.
    pub max_continuations: u32,
}

/// Host callbacks of one managed run (`PiRuntimeRunOptions`).
#[async_trait]
pub trait RunCallbacks: Send + Sync {
    /// `onRetry`.
    async fn on_retry(&self, _event: RetryEvent) -> Result<(), AgentError> {
        Ok(())
    }
    /// `onContinue`.
    async fn on_continue(&self, _event: ContinueEvent) -> Result<(), AgentError> {
        Ok(())
    }
    /// `onStop`: `Some(text)` keeps the run going with `text` as a host message.
    async fn on_stop(&self, _event: StopEvent) -> Result<Option<String>, AgentError> {
        Ok(None)
    }
}

/// No callbacks.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCallbacks;

#[async_trait]
impl RunCallbacks for NoCallbacks {}

/// `runManaged` options.
#[derive(Clone)]
pub struct RunOptions {
    /// Callbacks.
    pub callbacks: Arc<dyn RunCallbacks>,
    /// `maxCutOffContinuations` (0 keeps the run's old behaviour).
    pub max_cut_off_continuations: u32,
    /// `maxStopContinuations` (0 never asks `on_stop`).
    pub max_stop_continuations: u32,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { callbacks: Arc::new(NoCallbacks), max_cut_off_continuations: 0, max_stop_continuations: 0 }
    }
}

/// `appendMessages` adapter: how messages reach the journal.
#[async_trait]
pub trait AppendMessages: Send + Sync {
    /// Journal `messages` in order.
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError>;

    /// Journal `messages` and optionally record `aiden.chat-message.v1` for `visible_chat_message_id`.
    async fn append_with_visible_id(
        &self,
        session: &dyn SessionPort,
        messages: &[AgentMessage],
        visible_chat_message_id: Option<&str>,
    ) -> Result<(), AgentError> {
        self.append(session, messages).await?;
        if let Some(id) = visible_chat_message_id {
            session
                .append_custom_entry("aiden.chat-message.v1", aiden_json::json!({ "chatMessageId": id }))
                .await
                .map_err(|e| AgentError::new(e.0))?;
        }
        Ok(())
    }

    /// Journal `preceding_entries` (custom entries the prompt's append carries, such as the chat
    /// head's state), then `messages`, then the visible-chat marker (`syncChatMessagesToPiSession`
    /// `precedingEntries`). Implementations that write one transaction include the entries in it,
    /// so a prompt the journal already holds skips them with it.
    async fn append_with_entries(
        &self,
        session: &dyn SessionPort,
        preceding_entries: &[(String, aiden_json::Value)],
        messages: &[AgentMessage],
        visible_chat_message_id: Option<&str>,
    ) -> Result<(), AgentError> {
        for (custom_type, data) in preceding_entries {
            session.append_custom_entry(custom_type, data.clone()).await.map_err(|e| AgentError::new(e.0))?;
        }
        self.append_with_visible_id(session, messages, visible_chat_message_id).await
    }
}

/// `appendPiMessages`: one transaction holding every entry of the batch (and its visible-chat
/// marker), so a torn write rolls the whole batch back together.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppendEach;

#[async_trait]
impl AppendMessages for AppendEach {
    async fn append(&self, session: &dyn SessionPort, messages: &[AgentMessage]) -> Result<(), AgentError> {
        self.append_with_visible_id(session, messages, None).await
    }

    async fn append_with_visible_id(
        &self,
        session: &dyn SessionPort,
        messages: &[AgentMessage],
        visible_chat_message_id: Option<&str>,
    ) -> Result<(), AgentError> {
        self.append_with_entries(session, &[], messages, visible_chat_message_id).await
    }

    async fn append_with_entries(
        &self,
        session: &dyn SessionPort,
        preceding_entries: &[(String, aiden_json::Value)],
        messages: &[AgentMessage],
        visible_chat_message_id: Option<&str>,
    ) -> Result<(), AgentError> {
        let transaction_id = aiden_core::RandomIds.uuid();
        crate::session::append_transaction(session, &transaction_id, async {
            for (custom_type, data) in preceding_entries {
                session.append_custom_entry(custom_type, data.clone()).await?;
            }
            for message in messages {
                session.append_message(message).await?;
            }
            if let Some(id) = visible_chat_message_id {
                session
                    .append_custom_entry("aiden.chat-message.v1", aiden_json::json!({ "chatMessageId": id }))
                    .await?;
            }
            Ok(())
        })
        .await
        .map_err(|e| AgentError::new(e.0))
    }
}

/// Effect evidence for one chat.
#[derive(Clone)]
pub struct EffectBinding {
    /// The store.
    pub store: Arc<EffectStore>,
    /// The chat.
    pub chat_id: String,
}

/// `PiRuntimeSessionBinding`.
#[derive(Clone)]
pub struct Durability {
    /// Journal.
    pub session: Arc<dyn SessionPort>,
    /// Compaction coordinator.
    pub compaction: Arc<dyn CompactionPort>,
    /// Journal adapter.
    pub append_messages: Arc<dyn AppendMessages>,
    /// Effect evidence.
    pub effects: Option<EffectBinding>,
}

/// Usage and spend recording (D18).
#[derive(Clone)]
pub struct Accounting {
    /// Per-turn usage.
    pub usage: Arc<dyn UsagePort>,
    /// Per-response spend.
    pub spending: Arc<dyn SpendingPort>,
    /// Whose.
    pub owner: UsageOwner,
}

/// `onFault`.
pub type FaultReporter = Arc<dyn Fn(&HarnessFault) + Send + Sync>;

/// `PiAgentRuntimeHarnessOptions`.
pub struct HarnessOptions {
    /// Model.
    pub model: Model,
    /// Thinking level.
    pub thinking_level: String,
    /// Tools.
    pub tools: Vec<Arc<dyn AgentTool>>,
    /// Initial messages (system prefix and prior context).
    pub messages: Vec<AgentMessage>,
    /// Model stream.
    pub stream: Arc<dyn StreamFn>,
    /// Host hooks (finishTurn, beforeToolCall, afterToolCall, prepareNextTurnWithContext,
    /// transformContext). `convert_to_llm` defaults to the legacy harness conversion.
    pub host: Arc<dyn AgentHooks>,
    /// Built-in extensions.
    pub extensions: Vec<Arc<dyn RuntimeExtension>>,
    /// Ends the turn once a spending limit is reached.
    pub spending_limit_reached: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Fault reports.
    pub on_fault: Option<FaultReporter>,
    /// Durability for managed runs.
    pub durability: Option<Durability>,
    /// Usage and spend.
    pub accounting: Option<Accounting>,
    /// Batch scheduling.
    pub tool_execution: ToolExecution,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
}

/// Options when admitting queued input (`PiRuntimeQueueOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueOptions {
    /// Visible chat message id already committed by the host before admission.
    pub visible_chat_message_id: Option<String>,
}

/// Result of `take_undelivered_queued()`.
pub struct UndeliveredQueuedMessages {
    /// Accepted input that never became visible chat.
    pub messages: Vec<AgentMessage>,
    /// Host-committed message ids (in queue order) that the run ended before reading.
    pub committed: Vec<String>,
    /// Late settlement of queued projections interrupted by cancellation.
    pub late: Option<Pin<Box<dyn Future<Output = Vec<AgentMessage>> + Send>>>,
}

/// Foreground projection for queued user guidance (`beforeQueuedUser`).
#[async_trait]
pub trait BeforeQueuedUser: Send + Sync {
    /// Persist queued user message into visible chat and return its committed id.
    async fn project(&self, message: &AgentMessage, signal: &CancelSignal) -> Result<String, AgentError>;
}

/// Host transaction opening before durable input (`beforeDurableTurn`).
#[async_trait]
pub trait BeforeDurableTurn: Send + Sync {
    /// Prepare the host's visible-turn transaction after prior-tail repair.
    async fn prepare(&self, signal: &CancelSignal) -> Result<(), AgentError>;
}

/// `onJournalError(message, is_cancellation)`.
pub type JournalErrorCallback = Arc<dyn Fn(&str, bool) + Send + Sync>;

/// `onContextProjection(projection, options)`.
pub type ContextProjectionObserver = Arc<dyn Fn(&NextContextUsageProjection, &GenerationContextOptions) + Send + Sync>;

/// Receipt event emitted whenever steering or follow-up input is admitted or rejected (for UI
/// feedback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteeringReceiptEvent {
    /// The queue receipt.
    pub receipt: QueueReceipt,
    /// Optional committed chat message id when host already persisted the message.
    pub committed_message_id: Option<String>,
}

/// Why a compaction check or run was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompactionTriggerKind {
    /// `preflight` before provider I/O.
    Preflight,
    /// `between_turns` before the next provider step.
    BetweenTurns,
    /// `overflow` recovery after a context-overflow response.
    Overflow,
    /// `terminal` threshold check after a completed response.
    Terminal,
    /// `emergency` durable checkpoint after history removal in context projection.
    Emergency,
}

/// Compaction trigger event the UI can show alongside progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionTriggerEvent {
    /// Which trigger ran.
    pub kind: CompactionTriggerKind,
    /// Whether a compaction checkpoint was written.
    pub compacted: bool,
    /// User-facing failure text if compaction failed.
    pub error_message: Option<String>,
}

/// Listener for steering/queue receipts.
pub type SteeringReceiptObserver = Arc<dyn Fn(&SteeringReceiptEvent) + Send + Sync>;
/// Listener for compaction triggers.
pub type CompactionTriggerObserver = Arc<dyn Fn(&CompactionTriggerEvent) + Send + Sync>;
/// Listener for redacted provider failure diagnostic fields.
pub type DiagnosticObserver = Arc<dyn Fn(&ProviderFailureDiagnosticFields) + Send + Sync>;
/// Dynamic supplier of late-arriving deferred tools (`lateDeferredTools`).
pub type LateDeferredToolsFn = Arc<dyn Fn() -> Vec<Arc<dyn AgentTool>> + Send + Sync>;

/// Per-call UTF-8 byte budget for retaining nested tool call arguments (`MAX_NESTED_CALL_ARGS_BYTES`).
pub const MAX_NESTED_CALL_ARGS_BYTES: usize = 8_192;
/// Per-parent UTF-8 byte budget for retaining nested tool call arguments (`MAX_PARENT_NESTED_ARGS_BYTES`).
pub const MAX_PARENT_NESTED_ARGS_BYTES: usize = 32_768;

/// One nested tool call recorded under a parent codemode execution.
#[derive(Debug, Clone, PartialEq)]
pub struct NestedCallRecord {
    pub tool_call_id: String,
    pub tool_name: String,
    pub status: String,
    pub arguments: Option<Value>,
    pub arguments_bytes: Option<usize>,
}

/// Summary of all nested tool calls executed under one parent tool call (`ToolResultMessage.nestedCalls`).
#[derive(Debug, Clone, PartialEq)]
pub struct NestedCallsSummary {
    pub calls: Vec<NestedCallRecord>,
    pub complete: bool,
}

impl NestedCallsSummary {
    pub fn to_value(&self) -> Value {
        let calls: Vec<Value> = self
            .calls
            .iter()
            .map(|c| {
                let mut o = aiden_json::Object::new();
                o.insert("toolCallId", Value::from(c.tool_call_id.as_str()));
                o.insert("toolName", Value::from(c.tool_name.as_str()));
                o.insert("status", Value::from(c.status.as_str()));
                if let Some(args) = &c.arguments {
                    o.insert("arguments", args.clone());
                }
                if let Some(bytes) = c.arguments_bytes {
                    o.insert("argumentsBytes", Value::from(bytes as f64));
                }
                Value::Object(o)
            })
            .collect();
        aiden_json::json!({
            "calls": calls,
            "complete": self.complete,
        })
    }

    pub fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let complete = obj.get("complete")?.as_bool()?;
        let raw_calls = obj.get("calls")?.as_array()?;
        let mut calls = Vec::with_capacity(raw_calls.len());
        for entry in raw_calls {
            let co = entry.as_object()?;
            calls.push(NestedCallRecord {
                tool_call_id: co.get("toolCallId")?.as_str()?.to_owned(),
                tool_name: co.get("toolName")?.as_str()?.to_owned(),
                status: co.get("status")?.as_str()?.to_owned(),
                arguments: co.get("arguments").cloned(),
                arguments_bytes: co.get("argumentsBytes").and_then(Value::as_f64).map(|n| n as usize),
            });
        }
        Some(Self { calls, complete })
    }
}

/// Reads the recorded [`NestedCallsSummary`] from a parent [`AgentToolResultMessage`], if present.
pub fn nested_calls_from_result(msg: &AgentToolResultMessage) -> Option<NestedCallsSummary> {
    msg.details
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|d| d.get("nestedCalls"))
        .and_then(NestedCallsSummary::from_value)
}

/// Frozen snapshot of a deferred tool's public metadata so later mutations to the caller's tool
/// object never leak into discovery or schema validation.
struct FrozenDeferredTool {
    inner: Arc<dyn AgentTool>,
    name: String,
    label: String,
    description: String,
    parameters: Value,
    output_schema: Option<Value>,
    codemode: Option<bool>,
    always_declared: bool,
    discovery: Option<ToolDiscoveryMetadata>,
    mcp_identity: Option<(String, String)>,
    replay: Option<ReplayPolicy>,
}

impl FrozenDeferredTool {
    fn freeze(tool: Arc<dyn AgentTool>) -> Arc<dyn AgentTool> {
        let name = tool.name().to_owned();
        let label = tool.label().to_owned();
        let description = tool.description().to_owned();
        let parameters = tool.parameters().clone();
        let output_schema = tool.output_schema().cloned();
        let codemode = tool.codemode();
        let always_declared = tool.always_declared();
        let discovery = tool.discovery();
        let mcp_identity = tool.mcp_identity();
        let replay = tool.replay();
        Arc::new(Self {
            inner: tool,
            name,
            label,
            description,
            parameters,
            output_schema,
            codemode,
            always_declared,
            discovery,
            mcp_identity,
            replay,
        })
    }
}

#[async_trait]
impl AgentTool for FrozenDeferredTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &Value {
        &self.parameters
    }
    fn output_schema(&self) -> Option<&Value> {
        self.output_schema.as_ref()
    }
    fn codemode(&self) -> Option<bool> {
        self.codemode
    }
    fn always_declared(&self) -> bool {
        self.always_declared
    }
    fn discovery(&self) -> Option<ToolDiscoveryMetadata> {
        self.discovery.clone()
    }
    fn mcp_identity(&self) -> Option<(String, String)> {
        self.mcp_identity.clone()
    }
    fn replay(&self) -> Option<ReplayPolicy> {
        self.replay
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: aiden_json::Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.inner.execute(tool_call_id, arguments, signal, updates).await
    }
}

struct ParentNestedState {
    next_seq: usize,
    retained_bytes: usize,
    complete: bool,
    terminated: bool,
    host_failed: bool,
    calls: Vec<NestedCallRecord>,
    assistant_message: AssistantMessage,
    context_messages: Vec<AgentMessage>,
}

struct ActiveParent {
    gate: tokio::sync::Mutex<()>,
    state: Mutex<ParentNestedState>,
}

/// Optional extensions and callbacks for [`RuntimeHarness::with_extras`].
#[derive(Clone, Default)]
pub struct HarnessExtras {
    /// Foreground projection for queued user input (`beforeQueuedUser`).
    pub before_queued_user: Option<Arc<dyn BeforeQueuedUser>>,
    /// The visible chat message the run's input was already saved as (`llm-client.ts`
    /// `appendInput`: the journaled user message and its `aiden.chat-message.v1` marker are one
    /// append). `None` journals the input without a marker.
    pub input_visible_id: Option<String>,
    /// Parent cancellation signal (`durability.signal`).
    pub parent_signal: Option<CancelSignal>,
    /// Initial seed messages written once per managed session (`durability.initialMessages`).
    pub initial_messages: Vec<AgentMessage>,
    /// System section keys that `prepareNextTurn` persists to the journal (`durableSections`).
    pub durable_sections: Vec<String>,
    /// Journal error/cancellation callback (`onJournalError`).
    pub on_journal_error: Option<JournalErrorCallback>,
    /// Context transform (`GenerationContextTransform`) for emergency projection tracking.
    pub context_transform: Option<GenerationContextTransform>,
    /// Explicit per-model reserve override for context projection (`durability.compactionReserveTokens`).
    pub compaction_reserve_tokens: Option<f64>,
    /// Context projection options (`contextProjectionOptions`).
    pub context_projection_options: Option<GenerationContextOptions>,
    /// Advisory context projection meter callback (`onContextProjection`).
    pub on_context_projection: Option<ContextProjectionObserver>,
    /// Steering/queue receipt observer for UI status.
    pub on_steering_receipt: Option<SteeringReceiptObserver>,
    /// Compaction trigger observer (automatic + preflight) for UI status.
    pub on_compaction_trigger: Option<CompactionTriggerObserver>,
    /// Redacted provider diagnostic observer (invoked before outcome redaction).
    pub on_provider_diagnostic: Option<DiagnosticObserver>,
    /// Canonical runtime event identity (`PiRuntimeIdentity`).
    pub runtime_identity: Option<PiRuntimeIdentity>,
    /// Pre-resolved contribution snapshot (`contributions`). When set, its tools and system
    /// prompt win over initial tools/prompt.
    pub contributions: Option<RuntimeContributionSnapshot>,
    /// Base host resources (`resources`) merged with extension resources.
    pub resources: RuntimeResourceSnapshot,
    /// Optional hook-aware provider stream (`streamFn` receiving curated options, `onPayload`,
    /// and `onResponse`). When absent, falls back to `options.stream`.
    pub provider_stream: Option<Arc<dyn ProviderHookStream>>,
    /// Base curated provider request options (headers, metadata, maxRetries, etc.).
    pub provider_request_options: ProviderRequestOptions,
    /// Host `onPayload` callback run after extension `beforeProviderPayload` hooks.
    pub on_payload: Option<ProviderPayloadCallback>,
    /// Host `onResponse` callback run before extension `afterProviderResponse` observers.
    pub on_response: Option<ProviderResponseCallback>,
    /// Deferred tools held outside provider requests (`deferredTools`).
    pub deferred_tools: Vec<Arc<dyn AgentTool>>,
    /// Dynamic late-arriving deferred tools (`lateDeferredTools`).
    pub late_deferred_tools: Option<LateDeferredToolsFn>,
    /// Named prompt sections for static context breakdown (`contextPromptSections`).
    pub context_prompt_sections: BTreeMap<String, String>,
    /// The retry delay waits on the harness [`Clock`] (the clock its `retryAt` countdown reads)
    /// instead of tokio's timer. TS waits and counts down on the same wall clock; an app with
    /// an injected clock sets this so the try starts when its countdown reaches zero.
    pub retry_wait_on_clock: bool,
}

/// Extra per-run options for [`RuntimeHarness::run_managed_with_extras`].
#[derive(Clone, Default)]
pub struct RunExtras {
    /// Opens the host's visible-turn transaction after prior-tail repair.
    pub before_durable_turn: Option<Arc<dyn BeforeDurableTurn>>,
    /// Custom entries journaled ahead of the run's prompt in its transaction (the frozen chat
    /// head's `aiden.chat-head-state.v1` state), so a prompt the journal already holds skips the
    /// head with it (`chatHeadJournaling(...).withPrompt`).
    pub preceding_entries: Vec<(String, aiden_json::Value)>,
}

const EXPLICIT_HOST_FAULT_PREFIX: &str = "\x00aiden-host-fault:";

/// Marks an [`AgentError`] from a host hook as an explicit host fault (`PiAgentRuntimeHostError`)
/// so it stays closed even when concurrent with Stop.
pub fn explicit_host_fault_error(kind: HostFaultKind, message: impl AsRef<str>) -> AgentError {
    let tag = match kind {
        HostFaultKind::Session => "session",
        HostFaultKind::Compaction => "compaction",
        HostFaultKind::Inference => "inference",
        HostFaultKind::Lifecycle => "lifecycle",
        HostFaultKind::Policy => "policy",
        HostFaultKind::Invariant => "invariant",
    };
    AgentError::new(format!("{EXPLICIT_HOST_FAULT_PREFIX}{tag}:{}", message.as_ref()))
}

fn parse_explicit_host_fault(error: &AgentError) -> Option<(HostFaultKind, &str)> {
    let rest = error.0.strip_prefix(EXPLICIT_HOST_FAULT_PREFIX)?;
    let (tag, msg) = rest.split_once(':')?;
    let kind = match tag {
        "session" => HostFaultKind::Session,
        "compaction" => HostFaultKind::Compaction,
        "inference" => HostFaultKind::Inference,
        "lifecycle" => HostFaultKind::Lifecycle,
        "policy" => HostFaultKind::Policy,
        "invariant" => HostFaultKind::Invariant,
        _ => return None,
    };
    Some((kind, msg))
}

#[derive(Debug, Clone)]
struct Queued {
    fingerprint: String,
    message: AgentMessage,
    kind: QueueKind,
    visible_chat_message_id: Option<String>,
}

type LateProjectionRx = watch::Receiver<Option<Result<String, AgentError>>>;

#[derive(Default)]
struct RunScratch {
    pending_durable: Vec<AgentMessage>,
    captured_turn_messages: Vec<AgentMessage>,
    turn_had_tool_execution: bool,
    last_assistant: Option<AssistantMessage>,
    run_assistants: Vec<AssistantMessage>,
    host_fault: Option<HostFaultKind>,
    policy_fault: bool,
    stopped_at_spending_limit: bool,
    pending_emergency_checkpoint: bool,
    turn_index: u32,
    next_effect_ordinal: u32,
    run_id: String,
    operation_id: Option<String>,
    effects: BTreeMap<String, (EffectOwner, Replay, bool)>,
}

struct Inner {
    agent: Agent,
    host: Arc<dyn AgentHooks>,
    extensions: Vec<Arc<dyn RuntimeExtension>>,
    spending_limit_reached: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    on_fault: Option<FaultReporter>,
    durability: Option<Durability>,
    accounting: Option<Accounting>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    extras: HarnessExtras,
    run_state: Mutex<PiManagedRunState>,
    app_cancel_requested: Mutex<bool>,
    managed_signal: Mutex<Option<CancelSignal>>,
    queue: Mutex<Vec<Queued>>,
    scratch: Mutex<RunScratch>,
    faults: Mutex<Vec<HarnessFault>>,
    disposed: Mutex<bool>,
    last_outcome: Mutex<Option<TerminalOutcome>>,
    last_host_fault: Mutex<Option<HostFaultKind>>,
    last_emergency_projection: Mutex<GenerationEmergencyProjection>,
    critical_fault: Mutex<Option<String>>,
    policy_fault_msg: Mutex<Option<String>>,
    session_seeded: Mutex<bool>,
    context_projection_options: Mutex<Option<GenerationContextOptions>>,
    runtime_events: Mutex<Option<PiRuntimeEventChannel>>,
    detached_durability: Mutex<Vec<watch::Receiver<bool>>>,
    uncertain_projections: Mutex<Vec<(String, LateProjectionRx)>>,
    cancelled_projection_settlements: Mutex<Vec<LateProjectionRx>>,
    settled: Mutex<Option<watch::Receiver<bool>>>,
    /// `running || managedRunning`: one run at a time.
    busy: AtomicBool,
    side_by_side: SideBySideTools,
    resources: RuntimeResourceSnapshot,
    contribution_revision: u64,
    passive_observer_abort: CancelSignal,
    provider_observer_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    frozen_deferred_tools: Vec<Arc<dyn AgentTool>>,
    active_parents: Mutex<BTreeMap<String, Arc<ActiveParent>>>,
    subscribers: Mutex<Vec<(u64, Arc<dyn AgentListener>)>>,
}

/// Why a durable flush did not land.
enum FlushError {
    /// Stop won the race against the journal write (`PiManagedCancellationError`).
    Cancelled,
    /// The journal refused the write.
    Failed(AgentError),
}

/// Clears the busy flag however the run ends.
struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// `waitForManagedPromise`: races `operation` against the run's Stop. `None` means Stop won
/// (or had already happened); the operation is dropped, never awaited past the Stop.
async fn managed<T>(signal: &CancelSignal, operation: impl Future<Output = T>) -> Option<T> {
    if signal.is_cancelled() {
        return None;
    }
    tokio::select! {
        value = operation => Some(value),
        () = signal.cancelled() => None,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn fingerprint(message: &AgentMessage) -> String {
    aiden_json::to_string(&message.to_json())
}

/// `closedFailureMessage`: the assistant with its raw error replaced by closed text.
fn closed_failure_message(message: &AssistantMessage, text: &str) -> AssistantMessage {
    AssistantMessage { error_message: Some(text.to_owned()), ..message.clone() }
}

/// The managed harness. Cheap to clone.
#[derive(Clone)]
pub struct RuntimeHarness(Arc<Inner>);

/// Wrapper for `harness.subscribe(...)` that turns subscriber errors into critical lifecycle faults.
struct SubscriberGuard {
    harness: Weak<Inner>,
    inner: Arc<dyn AgentListener>,
}

#[async_trait]
impl AgentListener for SubscriberGuard {
    async fn on_event(&self, event: &AgentEvent, signal: &CancelSignal) -> Result<(), AgentError> {
        if let Err(error) = self.inner.on_event(event, signal).await
            && let Some(inner) = self.harness.upgrade()
        {
            let h = RuntimeHarness(inner);
            let mut critical = lock(&h.0.critical_fault);
            if critical.is_none() {
                *critical = Some(error.0.clone());
            }
            drop(critical);
            if lock(&h.0.run_state).running {
                lock(&h.0.scratch).host_fault.get_or_insert(HostFaultKind::Lifecycle);
            }
            h.report_fault(HarnessFault {
                source: FaultSource::LifecycleSubscriber,
                extension_id: None,
                message: error.0,
            });
            h.0.agent.abort();
        }
        Ok(())
    }
}

/// At most this many passive observations run at once; later events are dropped for that
/// observer set (`passiveAgentObservers.size >= 128`).
const MAX_PASSIVE_OBSERVATIONS: usize = 128;

/// One extension's `onEvent`: never part of Pi's serial lifecycle. Each event is snapshotted
/// (the observer cannot reach the objects the next model turn is built from), the observation is
/// spawned so it cannot delay settlement, and a failure is an `extension_observer` fault.
struct PassiveObserver {
    harness: Weak<Inner>,
    extension: Arc<dyn RuntimeExtension>,
    in_flight: Arc<AtomicUsize>,
    signal: CancelSignal,
}

#[async_trait]
impl AgentListener for PassiveObserver {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if self.in_flight.load(Ordering::SeqCst) >= MAX_PASSIVE_OBSERVATIONS {
            return Ok(());
        }
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let snapshot = event.clone();
        let extension = self.extension.clone();
        let harness = self.harness.clone();
        let in_flight = self.in_flight.clone();
        let signal = self.signal.clone();
        let mut observation: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            if let Err(error) = extension.on_event(snapshot, signal).await
                && let Some(inner) = harness.upgrade()
            {
                RuntimeHarness(inner).report_fault(HarnessFault {
                    source: FaultSource::ExtensionObserver,
                    extension_id: Some(extension.id().to_owned()),
                    message: error.0,
                });
            }
            in_flight.fetch_sub(1, Ordering::SeqCst);
        });
        // Like Pi's `Promise.resolve().then(observer)`: the observer's synchronous part runs now;
        // whatever is still pending continues on its own task and never holds up the run.
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if observation.as_mut().poll(&mut context).is_pending() {
            tokio::spawn(observation);
        }
        Ok(())
    }
}

struct TokioRuntimeEventSpawner;

impl RuntimeEventSpawn for TokioRuntimeEventSpawner {
    fn spawn(&self, task: std::pin::Pin<Box<dyn Future<Output = ()> + Send>>) {
        tokio::spawn(task);
    }
}

/// Waits until `clock` has advanced by `delay`, polling it in short timer slices (at most 25 ms,
/// never past the remaining delay) so an injected clock paces the wait.
async fn sleep_on_clock(clock: &dyn Clock, delay: std::time::Duration) {
    let deadline = clock.monotonic() + delay;
    loop {
        let now = clock.monotonic();
        if now >= deadline {
            return;
        }
        let slice = (deadline - now).min(std::time::Duration::from_millis(25));
        tokio::time::sleep(slice).await;
    }
}

fn new_runtime_event_channel(identity: &PiRuntimeIdentity, clock: &Arc<dyn Clock>) -> PiRuntimeEventChannel {
    let clock = clock.clone();
    PiRuntimeEventChannel::new(
        identity,
        Arc::new(|_| {}),
        Box::new(move || clock.now_ms() as f64),
        Arc::new(TokioRuntimeEventSpawner),
    )
}

struct ProviderHookStreamAdapter {
    harness: Weak<Inner>,
    fallback_stream: Arc<dyn StreamFn>,
    provider_stream: Option<Arc<dyn ProviderHookStream>>,
    base_options: ProviderRequestOptions,
    host_on_payload: Option<ProviderPayloadCallback>,
    host_on_response: Option<ProviderResponseCallback>,
}

#[async_trait]
impl StreamFn for ProviderHookStreamAdapter {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let Some(inner) = self.harness.upgrade() else {
            return self.fallback_stream.stream(request).await;
        };
        let harness = RuntimeHarness(inner);
        let mut stream_options = self.base_options.clone();
        for extension in &harness.0.extensions {
            if !extension.has_before_provider_request() {
                continue;
            }
            let curated = ProviderRequestContext {
                model: request.model.clone(),
                session_id: request.session_id.clone(),
                options: stream_options.clone(),
            };
            match extension.before_provider_request(curated, &request.signal).await {
                Ok(Some(patch)) => match apply_provider_request_patch(&stream_options, &patch) {
                    Ok(next) => stream_options = next,
                    Err(error) => {
                        *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                        lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                        lock(&harness.0.scratch).policy_fault = true;
                        harness.report_fault(HarnessFault {
                            source: FaultSource::ExtensionBeforeProvider,
                            extension_id: Some(extension.id().to_owned()),
                            message: error.0,
                        });
                        return Err(AgentError::new("An active Pi runtime extension policy failed."));
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&harness.0.scratch).policy_fault = true;
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionBeforeProvider,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    return Err(AgentError::new("An active Pi runtime extension policy failed."));
                }
            }
        }

        let has_payload_ext = harness.0.extensions.iter().any(|ext| ext.has_before_provider_payload());
        let on_payload: Option<ProviderPayloadCallback> = if has_payload_ext {
            let weak = self.harness.clone();
            let host_on_payload = self.host_on_payload.clone();
            let signal = request.signal.clone();
            Some(Arc::new(move |payload: Value, payload_model: Model| {
                let weak = weak.clone();
                let host_on_payload = host_on_payload.clone();
                let signal = signal.clone();
                Box::pin(async move {
                    let mut current = payload;
                    if let Some(inner) = weak.upgrade() {
                        let harness = RuntimeHarness(inner);
                        for extension in &harness.0.extensions {
                            if !extension.has_before_provider_payload() {
                                continue;
                            }
                            let ctx = ProviderPayloadContext { model: payload_model.clone(), payload: current.clone() };
                            match extension.before_provider_payload(ctx, &signal).await {
                                Ok(Some(replacement)) => current = replacement,
                                Ok(None) => {}
                                Err(error) => {
                                    *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                                    lock(&harness.0.scratch).policy_fault = true;
                                    harness.report_fault(HarnessFault {
                                        source: FaultSource::ExtensionProviderPayload,
                                        extension_id: Some(extension.id().to_owned()),
                                        message: error.0,
                                    });
                                    return Err(AgentError::new("An active Pi runtime extension policy failed."));
                                }
                            }
                        }
                    }
                    if let Some(host) = host_on_payload
                        && let Some(host_replacement) = host(current.clone(), payload_model).await?
                    {
                        return Ok(Some(host_replacement));
                    }
                    Ok(Some(current))
                })
            }))
        } else {
            self.host_on_payload.clone()
        };

        let has_response_ext = harness.0.extensions.iter().any(|ext| ext.has_after_provider_response());
        let on_response: Option<ProviderResponseCallback> = if has_response_ext {
            let weak = self.harness.clone();
            let host_on_response = self.host_on_response.clone();
            Some(Arc::new(move |response: ProviderResponseSnapshot, response_model: Model| {
                let weak = weak.clone();
                let host_on_response = host_on_response.clone();
                Box::pin(async move {
                    if let Some(host) = host_on_response {
                        host(response.clone(), response_model.clone()).await?;
                    }
                    if let Some(inner) = weak.upgrade() {
                        let harness = RuntimeHarness(inner);
                        let sanitized = ProviderResponseSnapshot {
                            status: response.status,
                            headers: public_provider_response_headers(&response.headers),
                        };
                        let abort_signal = harness.0.passive_observer_abort.clone();
                        let extensions = harness.0.extensions.clone();
                        let weak_inner = Arc::downgrade(&harness.0);
                        let handle = tokio::spawn(async move {
                            if abort_signal.is_cancelled() {
                                return;
                            }
                            for extension in &extensions {
                                if !extension.has_after_provider_response() {
                                    continue;
                                }
                                let ctx = ProviderResponseContext {
                                    model: response_model.clone(),
                                    response: sanitized.clone(),
                                };
                                if let Err(error) = extension.after_provider_response(ctx, abort_signal.clone()).await
                                    && let Some(inner) = weak_inner.upgrade()
                                {
                                    RuntimeHarness(inner).report_fault(HarnessFault {
                                        source: FaultSource::ExtensionAfterProvider,
                                        extension_id: Some(extension.id().to_owned()),
                                        message: error.0,
                                    });
                                }
                            }
                        });
                        lock(&harness.0.provider_observer_tasks).push(handle);
                    }
                    Ok(())
                })
            }))
        } else {
            self.host_on_response.clone()
        };

        if let Some(provider_stream) = &self.provider_stream {
            provider_stream.stream_with_hooks(request, stream_options, on_payload, on_response).await
        } else {
            let resp_model = request.model.clone();
            let stream = self.fallback_stream.stream(request).await?;
            if let Some(on_response) = on_response {
                on_response(ProviderResponseSnapshot { status: 200, headers: BTreeMap::new() }, resp_model).await.ok();
            }
            Ok(stream)
        }
    }
}

fn replace_or_insert_system_prompt(messages: &mut Vec<AgentMessage>, prompt: &str) {
    if prompt.is_empty() {
        return;
    }
    if let Some(AgentMessage::System(sys)) = messages.iter_mut().find(|m| matches!(m, AgentMessage::System(_))) {
        sys.content = aiden_pi_ai::MessageContent::Text(prompt.to_owned());
    } else {
        messages.insert(
            0,
            AgentMessage::System(aiden_pi_ai::SystemMessage {
                content: aiden_pi_ai::MessageContent::Text(prompt.to_owned()),
                sections: None,
                tools_added: None,
                tools_removed: None,
                timestamp: 0.0,
            }),
        );
    }
}

impl RuntimeHarness {
    /// `new PiAgentRuntimeHarness(options)`.
    pub fn new(options: HarnessOptions) -> Self {
        Self::with_extras(options, HarnessExtras::default())
    }

    /// `new PiAgentRuntimeHarness(options)` with optional extras (queue projection, parent
    /// signal, durable sections, context transform/meter, steering/compaction observers).
    #[allow(clippy::expect_used, reason = "infallible convenience wrapper over try_with_extras")]
    pub fn with_extras(options: HarnessOptions, extras: HarnessExtras) -> Self {
        Self::try_with_extras(options, extras).expect("invalid PiAgentRuntimeHarness extensions or contributions")
    }

    /// Fallible constructor validating extension identities, duplicate tools/resources, and
    /// reserved `aiden.*` custom entry projectors.
    pub fn try_with_extras(mut options: HarnessOptions, extras: HarnessExtras) -> Result<Self, AgentError> {
        let base_sys_prompt = {
            let sys: Vec<Message> = options
                .messages
                .iter()
                .filter_map(|m| match m {
                    AgentMessage::System(s) => Some(Message::System(s.clone())),
                    _ => None,
                })
                .collect();
            current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default()
        };

        let (extensions, tools, resources, contribution_revision) = if let Some(snapshot) = &extras.contributions {
            let exts = if !snapshot.extensions.is_empty() {
                snapshot.extensions.clone()
            } else {
                options.extensions.into_iter().map(snapshot_extension).collect()
            };
            replace_or_insert_system_prompt(&mut options.messages, &snapshot.system_prompt);
            (exts, snapshot.tools.clone(), snapshot.resources.clone(), snapshot.revision)
        } else {
            let exts: Vec<Arc<dyn RuntimeExtension>> = options.extensions.into_iter().map(snapshot_extension).collect();
            let has_resources = !extras.resources.skills.is_empty() || !extras.resources.prompt_templates.is_empty();
            if !exts.is_empty() || has_resources {
                let snapshot = resolve_extension_contribution_snapshot(
                    &base_sys_prompt,
                    &options.tools,
                    &extras.resources,
                    &exts,
                    0,
                )?;
                replace_or_insert_system_prompt(&mut options.messages, &snapshot.system_prompt);
                (snapshot.extensions, snapshot.tools, snapshot.resources, snapshot.revision)
            } else {
                (exts, options.tools, extras.resources.clone(), 0)
            }
        };

        let entry_projectors = compose_entry_projectors(&extensions)?;
        let durability = options.durability.map(|mut d| {
            if !entry_projectors.is_empty() {
                d.session = Arc::new(ProjectedSession::new(d.session).with_context_projectors(entry_projectors));
            }
            d
        });

        let initial_sys_prompt = {
            let sys: Vec<Message> = options
                .messages
                .iter()
                .filter_map(|m| match m {
                    AgentMessage::System(s) => Some(Message::System(s.clone())),
                    _ => None,
                })
                .collect();
            current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default()
        };
        let frozen_deferred_tools: Vec<Arc<dyn AgentTool>> =
            extras.deferred_tools.iter().cloned().map(FrozenDeferredTool::freeze).collect();
        let mut initial_projection_opts = extras.context_projection_options.clone().or_else(|| {
            if options.model.context_window > 0.0 {
                Some(GenerationContextOptions::for_model(&options.model, initial_sys_prompt, tools.clone()))
            } else {
                None
            }
        });
        if let Some(opts) = initial_projection_opts.as_mut() {
            if opts.media_limits.is_none() {
                opts.media_limits = durability.as_ref().and_then(|d| d.compaction.media_limits());
            }
            if opts.compaction_reserve_tokens.is_none() {
                opts.compaction_reserve_tokens = extras.compaction_reserve_tokens;
            }
            if opts.deferred_tools.is_empty() && !frozen_deferred_tools.is_empty() {
                opts.deferred_tools = frozen_deferred_tools.clone();
            }
            if opts.context_prompt_sections.is_empty() && !extras.context_prompt_sections.is_empty() {
                opts.context_prompt_sections = extras.context_prompt_sections.clone();
            }
        }
        let mut runtime_events =
            extras.runtime_identity.as_ref().map(|id| new_runtime_event_channel(id, &options.clock));
        let runtime_observers: Vec<Arc<dyn RuntimeExtension>> =
            extensions.iter().filter(|ext| ext.observes_runtime_events()).cloned().collect();
        if !runtime_observers.is_empty() && runtime_events.is_none() {
            let identity = PiRuntimeIdentity {
                run_id: "pi-runtime".to_owned(),
                session_id: durability
                    .as_ref()
                    .map(|d| d.session.session_id())
                    .unwrap_or_else(|| "pi-runtime".to_owned()),
                lane: PiRuntimeLane::Foreground,
                parent_run_id: None,
            };
            runtime_events = Some(new_runtime_event_channel(&identity, &options.clock));
        }
        let session_id = extras
            .runtime_identity
            .as_ref()
            .map(|id| id.session_id.clone())
            .or_else(|| durability.as_ref().map(|d| d.session.session_id()));
        let has_provider_hooks = extras.provider_stream.is_some()
            || extras.on_payload.is_some()
            || extras.on_response.is_some()
            || extensions.iter().any(|ext| {
                ext.has_before_provider_request()
                    || ext.has_before_provider_payload()
                    || ext.has_after_provider_response()
            });
        let passive_observer_abort = CancelSignal::new();

        let inner = Arc::new_cyclic(|weak: &Weak<Inner>| {
            let hooks = Arc::new(HarnessHooks(weak.clone()));
            let stream: Arc<dyn StreamFn> = if has_provider_hooks {
                Arc::new(ProviderHookStreamAdapter {
                    harness: weak.clone(),
                    fallback_stream: options.stream,
                    provider_stream: extras.provider_stream.clone(),
                    base_options: extras.provider_request_options.clone(),
                    host_on_payload: extras.on_payload.clone(),
                    host_on_response: extras.on_response.clone(),
                })
            } else {
                options.stream
            };
            let agent = Agent::new(AgentOptions {
                model: options.model,
                thinking_level: options.thinking_level,
                tools,
                messages: options.messages,
                hooks,
                stream,
                clock: options.clock.clone(),
                tool_execution: options.tool_execution,
                steering_mode: QueueMode::OneAtATime,
                follow_up_mode: QueueMode::OneAtATime,
                session_id,
            });
            agent.subscribe(Arc::new(HarnessListener(weak.clone())));
            let passive_in_flight = Arc::new(AtomicUsize::new(0));
            for extension in extensions.iter().filter(|extension| extension.observes_events()) {
                agent.subscribe(Arc::new(PassiveObserver {
                    harness: weak.clone(),
                    extension: extension.clone(),
                    in_flight: passive_in_flight.clone(),
                    signal: passive_observer_abort.clone(),
                }));
            }
            if let Some(channel) = runtime_events.as_mut() {
                for ext in &runtime_observers {
                    let ext = ext.clone();
                    let weak_inner = weak.clone();
                    let abort_sig = passive_observer_abort.clone();
                    channel.observe(Arc::new(move |event, _signal| {
                        let ext = ext.clone();
                        let weak_inner = weak_inner.clone();
                        let abort_sig = abort_sig.clone();
                        Box::pin(async move {
                            if let Err(error) = ext.on_runtime_event(event, abort_sig).await
                                && let Some(inner) = weak_inner.upgrade()
                            {
                                RuntimeHarness(inner).report_fault(HarnessFault {
                                    source: FaultSource::ExtensionRuntimeObserver,
                                    extension_id: Some(ext.id().to_owned()),
                                    message: error.0,
                                });
                            }
                            Ok(())
                        })
                    }));
                }
            }
            Inner {
                agent,
                host: options.host,
                extensions,
                spending_limit_reached: options.spending_limit_reached,
                on_fault: options.on_fault,
                durability,
                accounting: options.accounting,
                clock: options.clock,
                ids: options.ids,
                extras,
                run_state: Mutex::new(PiManagedRunState::default()),
                app_cancel_requested: Mutex::new(false),
                managed_signal: Mutex::new(None),
                queue: Mutex::new(Vec::new()),
                scratch: Mutex::new(RunScratch::default()),
                faults: Mutex::new(Vec::new()),
                disposed: Mutex::new(false),
                last_outcome: Mutex::new(None),
                last_host_fault: Mutex::new(None),
                last_emergency_projection: Mutex::new(GenerationEmergencyProjection::None),
                critical_fault: Mutex::new(None),
                policy_fault_msg: Mutex::new(None),
                session_seeded: Mutex::new(false),
                context_projection_options: Mutex::new(initial_projection_opts),
                runtime_events: Mutex::new(runtime_events),
                detached_durability: Mutex::new(Vec::new()),
                uncertain_projections: Mutex::new(Vec::new()),
                cancelled_projection_settlements: Mutex::new(Vec::new()),
                settled: Mutex::new(None),
                busy: AtomicBool::new(false),
                side_by_side: SideBySideTools::default(),
                resources,
                contribution_revision,
                passive_observer_abort,
                provider_observer_tasks: Mutex::new(Vec::new()),
                frozen_deferred_tools,
                active_parents: Mutex::new(BTreeMap::new()),
                subscribers: Mutex::new(Vec::new()),
            }
        });
        Ok(Self(inner))
    }

    /// `getResources()`: snapshotted skills and prompt templates.
    pub fn resources(&self) -> RuntimeResourceSnapshot {
        self.0.resources.clone()
    }

    /// `getContributionRevision()`: revision of the resolved contribution snapshot.
    pub fn contribution_revision(&self) -> u64 {
        self.0.contribution_revision
    }

    /// Subscribes an external listener through the harness's critical-fault boundary.
    pub fn subscribe(&self, listener: Arc<dyn AgentListener>) -> u64 {
        let guarded = Arc::new(SubscriberGuard { harness: Arc::downgrade(&self.0), inner: listener });
        let id = self.0.agent.subscribe(guarded.clone());
        lock(&self.0.subscribers).push((id, guarded));
        id
    }

    /// Unsubscribes a listener registered via [`Self::subscribe`].
    pub fn unsubscribe(&self, id: u64) {
        self.0.agent.unsubscribe(id);
        lock(&self.0.subscribers).retain(|(entry_id, _)| *entry_id != id);
    }

    async fn emit_to_subscribers(&self, event: &AgentEvent, signal: &CancelSignal) {
        let listeners: Vec<Arc<dyn AgentListener>> =
            lock(&self.0.subscribers).iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in listeners {
            drop(listener.on_event(event, signal).await);
        }
    }

    /// `getCallableTools()`: active declared tools plus frozen deferred tools plus any late-arriving
    /// deferred tools, deduplicated by tool name (first occurrence wins).
    pub fn callable_tools(&self) -> Vec<Arc<dyn AgentTool>> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tool in self.0.agent.state().tools {
            if seen.insert(tool.name().to_owned()) {
                out.push(tool);
            }
        }
        for tool in &self.0.frozen_deferred_tools {
            if seen.insert(tool.name().to_owned()) {
                out.push(Arc::clone(tool));
            }
        }
        if let Some(late_fn) = &self.0.extras.late_deferred_tools {
            for tool in late_fn() {
                if seen.insert(tool.name().to_owned()) {
                    out.push(tool);
                }
            }
        }
        out
    }

    /// Snapshot of the current context projection options (including tools/system updated at turn boundaries).
    pub fn context_projection_options(&self) -> Option<GenerationContextOptions> {
        lock(&self.0.context_projection_options).clone()
    }

    /// Appends a turn's system section patches (`AGENTS.md`, `mcp_servers`) after the head whose
    /// prompt the harness composed with the runtime extensions. A host keeps the patches out of
    /// the messages it builds the harness with, so the composed head never folds them into its
    /// own text, and appends them here.
    ///
    /// The context projection then measures the prompt with every patch folded in, as TS does
    /// (`systemPrompt: getCurrentSystemPrompt(initialState.messages)`, whose messages already
    /// carry the patches); otherwise a non-retaining model's preflight pressure check would not
    /// count the patches until the next turn boundary.
    pub fn append_system_section_patches(&self, patches: Vec<AgentMessage>) {
        if patches.is_empty() {
            return;
        }
        let mut messages = self.live_messages();
        messages.extend(patches);
        if let Some(opts) = lock(&self.0.context_projection_options).as_mut() {
            let sys: Vec<Message> = messages
                .iter()
                .filter_map(|m| match m {
                    AgentMessage::System(s) => Some(Message::System(s.clone())),
                    _ => None,
                })
                .collect();
            opts.system_prompt = current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default();
        }
        self.0.agent.set_messages(messages);
    }

    /// Replaces the tools the next run declares and can call. Held-back tools join them as the
    /// model loads them, so the preflight measures only what a request carries.
    pub fn set_declared_tools(&self, tools: Vec<Arc<dyn AgentTool>>) {
        if let Some(opts) = lock(&self.0.context_projection_options).as_mut() {
            opts.tools.clone_from(&tools);
        }
        self.0.agent.set_tools(tools);
    }

    /// `executeNestedToolCall(parentToolCallId, name, args, signal)`: runs a tool called from a
    /// codemode script through the same validation, approval, effect-durability, redaction, and
    /// termination-fence pipeline as top-level tool calls, serialized per parent.
    pub async fn execute_nested_tool_call(
        &self,
        parent_tool_call_id: &str,
        name: &str,
        args: Value,
        signal: CancelSignal,
    ) -> Result<CodemodeToolOutcome, String> {
        let parent = lock(&self.0.active_parents)
            .get(parent_tool_call_id)
            .cloned()
            .ok_or_else(|| format!("No active parent tool execution for {parent_tool_call_id}."))?;

        let _guard = parent.gate.lock().await;

        let (nested_id, assistant_message, context_messages) = {
            let mut st = lock(&parent.state);
            if st.terminated || st.host_failed {
                return Err("Nested tool execution fenced after termination or host failure.".to_owned());
            }
            if signal.is_cancelled() || self.cancelled() {
                return Err("The operation was aborted.".to_owned());
            }
            st.next_seq += 1;
            (
                format!("{parent_tool_call_id}/{}", st.next_seq),
                st.assistant_message.clone(),
                st.context_messages.clone(),
            )
        };

        let raw_obj = args.as_object().cloned().unwrap_or_default();
        self.emit_to_subscribers(
            &AgentEvent::ToolExecutionStart {
                tool_call_id: nested_id.clone(),
                tool_name: name.to_owned(),
                args: Value::Object(raw_obj.clone()),
            },
            &signal,
        )
        .await;

        let record_nested = |result: &AgentToolResult, is_error: bool, recorded_args: Value| {
            let bytes = aiden_json::to_string(&recorded_args).len();
            let mut st = lock(&parent.state);
            let (kept_args, args_bytes) =
                if bytes <= MAX_NESTED_CALL_ARGS_BYTES && st.retained_bytes + bytes <= MAX_PARENT_NESTED_ARGS_BYTES {
                    st.retained_bytes += bytes;
                    (Some(recorded_args), None)
                } else {
                    st.complete = false;
                    (None, Some(bytes))
                };
            if result.terminate == Some(true) {
                st.terminated = true;
            }
            st.calls.push(NestedCallRecord {
                tool_call_id: nested_id.clone(),
                tool_name: name.to_owned(),
                status: if is_error { "error".to_owned() } else { "ok".to_owned() },
                arguments: kept_args,
                arguments_bytes: args_bytes,
            });
        };

        macro_rules! finish_nested {
            ($result:expr, $is_error:expr, $recorded_args:expr) => {{
                let res: AgentToolResult = $result;
                let err: bool = $is_error;
                record_nested(&res, err, $recorded_args);
                self.emit_to_subscribers(
                    &AgentEvent::ToolExecutionEnd {
                        tool_call_id: nested_id.clone(),
                        tool_name: name.to_owned(),
                        result: res.clone(),
                        is_error: err,
                        duration_ms: Some(0.0),
                    },
                    &signal,
                )
                .await;
                CodemodeToolOutcome { result: res, is_error: err }
            }};
        }

        let callable = self.callable_tools();
        let Some(tool) = callable.iter().find(|t| t.name() == name).cloned() else {
            return Ok(finish_nested!(
                AgentToolResult::text(format!("Tool \"{name}\" is not available.")),
                true,
                Value::Object(raw_obj)
            ));
        };

        let validated_obj = match validate_tool_arguments(name, tool.parameters(), &raw_obj, None) {
            Ok(obj) => obj,
            Err(err) => {
                return Ok(finish_nested!(AgentToolResult::text(err), true, Value::Object(raw_obj)));
            }
        };

        let mut call_obj = validated_obj;
        let tool_call = ToolCall {
            id: nested_id.clone(),
            name: name.to_owned(),
            arguments: call_obj.clone(),
            thought_signature: None,
            namespace: None,
            arguments_error: None,
        };
        let agent_ctx = AgentContext { messages: context_messages, tools: callable };

        // 1. before_tool_call (host + extensions + prepare_effect)
        let mut rewritten: Option<aiden_json::Object> = None;
        {
            let before_ctx = BeforeToolCallContext {
                assistant_message: &assistant_message,
                tool_call: &tool_call,
                args: &call_obj,
                context: &agent_ctx,
            };
            match self.0.host.before_tool_call(before_ctx, &signal).await {
                Ok(Some(res)) if res.block => {
                    let reason = res.reason.unwrap_or_else(|| "Blocked by host policy.".to_owned());
                    let mut tr = AgentToolResult::text(reason);
                    if res.terminate {
                        tr.terminate = Some(true);
                    }
                    return Ok(finish_nested!(tr, true, Value::Object(call_obj)));
                }
                Ok(Some(res)) => rewritten = res.args,
                Ok(None) => {}
                Err(error) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::HostToolCall,
                        extension_id: None,
                        message: error.0,
                    });
                    lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&self.0.scratch).policy_fault = true;
                    lock(&parent.state).host_failed = true;
                    self.0.agent.abort();
                    return Ok(finish_nested!(
                        AgentToolResult { terminate: Some(true), ..AgentToolResult::text(HOST_PREPARE_FAILED) },
                        true,
                        Value::Object(call_obj)
                    ));
                }
            }
        }
        if let Some(next_args) = rewritten.take() {
            call_obj = next_args;
        }
        for extension in &self.0.extensions {
            let before_ctx = BeforeToolCallContext {
                assistant_message: &assistant_message,
                tool_call: &tool_call,
                args: &call_obj,
                context: &agent_ctx,
            };
            match extension.before_tool_call(before_ctx).await {
                Ok(Some(res)) if res.block => {
                    let reason = res.reason.unwrap_or_else(|| "Blocked by extension.".to_owned());
                    let mut tr = AgentToolResult::text(reason);
                    if res.terminate {
                        tr.terminate = Some(true);
                    }
                    return Ok(finish_nested!(tr, true, Value::Object(call_obj)));
                }
                Ok(Some(res)) => {
                    if let Some(next_args) = res.args {
                        call_obj = next_args;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::ExtensionToolCall,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&parent.state).host_failed = true;
                    self.0.agent.abort();
                    return Ok(finish_nested!(
                        AgentToolResult { terminate: Some(true), ..AgentToolResult::text(HOST_PREPARE_FAILED) },
                        true,
                        Value::Object(call_obj)
                    ));
                }
            }
        }

        let before_ctx = BeforeToolCallContext {
            assistant_message: &assistant_message,
            tool_call: &tool_call,
            args: &call_obj,
            context: &agent_ctx,
        };
        if let Err(err) = self.prepare_effect(&before_ctx, &signal).await {
            if !self.cancelled() {
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: err });
            }
            lock(&parent.state).host_failed = true;
            self.0.agent.abort();
            return Ok(finish_nested!(
                AgentToolResult { terminate: Some(true), ..AgentToolResult::text(EFFECT_PREPARE_FAILED) },
                true,
                Value::Object(call_obj)
            ));
        }

        // 2. Execute tool inside MCP script-result capture scope
        let (exec_outcome, captured_script) = capture_mcp_script_result(async {
            match tool.execute(&nested_id, call_obj.clone(), signal.clone(), ToolUpdates::new()).await {
                Ok(res) => CodemodeToolOutcome { is_error: res.is_error == Some(true), result: res },
                Err(ToolFailure(msg)) => CodemodeToolOutcome { result: AgentToolResult::text(msg), is_error: true },
            }
        })
        .await;

        let mut result = exec_outcome.result;
        let mut is_error = exec_outcome.is_error;

        // 3. finish_effect (terminal durability)
        let after_ctx = AfterToolCallContext {
            assistant_message: &assistant_message,
            tool_call: &tool_call,
            args: &call_obj,
            result: &result,
            is_error,
            context: &agent_ctx,
        };
        if let Err(err) = self.finish_effect(&after_ctx) {
            lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: err });
            lock(&parent.state).host_failed = true;
            self.0.agent.abort();
            let fail_res = AgentToolResult {
                content: vec![Content::text(EFFECT_FINISH_FAILED)],
                details: Some(aiden_json::json!({})),
                structured_content: None,
                is_error: Some(true),
                usage: None,
                terminate: Some(true),
            };
            let _ = finish_nested!(fail_res, true, Value::Object(call_obj));
            return Err(EFFECT_FINISH_FAILED.to_owned());
        }

        // 4. after_tool_call (host + extensions): redacting content clears stale structuredContent
        let mut hook_modified = false;
        let mut patch = match self.0.host.after_tool_call(after_ctx, &signal).await {
            Ok(p) => p,
            Err(error) => {
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                lock(&parent.state).host_failed = true;
                self.0.agent.abort();
                return Ok(finish_nested!(
                    AgentToolResult {
                        terminate: Some(true),
                        ..AgentToolResult::text(format!("After-tool hook failed: {}", error.0))
                    },
                    true,
                    Value::Object(call_obj)
                ));
            }
        };
        for extension in &self.0.extensions {
            let ext_ctx = AfterToolCallContext {
                assistant_message: &assistant_message,
                tool_call: &tool_call,
                args: &call_obj,
                result: &result,
                is_error,
                context: &agent_ctx,
            };
            match extension.after_tool_call(ext_ctx).await {
                Ok(Some(next)) => patch = Some(next),
                Ok(None) => {}
                Err(error) => {
                    lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&parent.state).host_failed = true;
                    self.0.agent.abort();
                    return Ok(finish_nested!(
                        AgentToolResult { terminate: Some(true), ..AgentToolResult::text(error.0) },
                        true,
                        Value::Object(call_obj)
                    ));
                }
            }
        }
        if let Some(p) = patch {
            let replaced_content = p.content.is_some();
            if let Some(c) = p.content {
                result.content = c;
                hook_modified = true;
            }
            if let Some(d) = p.details {
                result.details = Some(d);
            }
            if let Some(sc) = p.structured_content {
                result.structured_content = Some(sc);
                hook_modified = true;
            } else if replaced_content {
                // Content was redacted/rewritten without supplying replacement structuredContent:
                // drop stale structured data before the script receives it.
                result.structured_content = None;
                hook_modified = true;
            }
            if let Some(u) = p.usage {
                result.usage = Some(u);
            }
            if let Some(t) = p.terminate {
                result.terminate = Some(t);
            }
            if let Some(err) = p.is_error {
                is_error = err;
                result.is_error = Some(err);
                hook_modified = true;
            }
        }

        // If an unredacted MCP script result was captured, hand the full script result to codemode
        // while keeping the bounded result for event/transcript observation.
        let mut outcome = finish_nested!(result, is_error, Value::Object(call_obj));
        if !hook_modified && let Some(script) = captured_script {
            let content: Vec<Content> = script
                .content
                .into_iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    match obj.get("type").and_then(Value::as_str)? {
                        "text" => Some(Content::text(obj.get("text").and_then(Value::as_str).unwrap_or(""))),
                        "image" => Some(Content::Image(aiden_pi_ai::ImageContent {
                            mime_type: obj.get("mimeType").and_then(Value::as_str).unwrap_or("").to_owned(),
                            data: obj.get("data").and_then(Value::as_str).unwrap_or("").to_owned(),
                        })),
                        _ => None,
                    }
                })
                .collect();
            outcome.result.content = content;
            outcome.result.structured_content = script.structured_content;
            outcome.is_error = script.is_error;
        }
        Ok(outcome)
    }

    /// Observes canonical runtime events (`observeRuntime`).
    pub fn observe_runtime(&self, observer: PiRuntimeEventObserver) -> Result<(), AgentError> {
        let mut channel = lock(&self.0.runtime_events);
        let ch = channel.get_or_insert_with(|| {
            let identity = self.0.extras.runtime_identity.clone().unwrap_or(PiRuntimeIdentity {
                run_id: "pi-runtime".to_owned(),
                session_id: "pi-runtime".to_owned(),
                lane: PiRuntimeLane::Foreground,
                parent_run_id: None,
            });
            new_runtime_event_channel(&identity, &self.0.clock)
        });
        ch.observe(observer);
        Ok(())
    }

    /// Snapshot of canonical runtime event state.
    pub fn runtime_event_state(&self) -> Option<PiRuntimeEventState> {
        lock(&self.0.runtime_events).as_ref().map(PiRuntimeEventChannel::snapshot)
    }

    /// Waits for active canonical runtime event observers and provider response observers to settle.
    pub async fn settle_runtime_observers(&self) {
        let fut = lock(&self.0.runtime_events).as_ref().map(PiRuntimeEventChannel::settle_observers);
        if let Some(fut) = fut {
            fut.await;
        }
        let handles: Vec<tokio::task::JoinHandle<()>> = std::mem::take(&mut *lock(&self.0.provider_observer_tasks));
        for handle in handles {
            handle.await.ok();
        }
    }

    fn emit_runtime_event(&self, payload: PiRuntimeEventPayload) {
        if let Some(channel) = lock(&self.0.runtime_events).as_mut() {
            channel.emit(payload).ok();
        }
    }

    /// The last emergency context projection recorded during a managed run.
    pub fn last_emergency_projection(&self) -> GenerationEmergencyProjection {
        lock(&self.0.last_emergency_projection).clone()
    }

    /// The last host fault kind if a `prompt` or `run_managed` failed at a host boundary.
    pub fn last_host_fault(&self) -> Option<HostFaultKind> {
        *lock(&self.0.last_host_fault)
    }

    /// The agent's state.
    pub fn state(&self) -> AgentState {
        self.0.agent.state()
    }

    /// The agent.
    pub fn agent(&self) -> &Agent {
        &self.0.agent
    }

    /// Faults reported so far.
    pub fn faults(&self) -> Vec<HarnessFault> {
        lock(&self.0.faults).clone()
    }

    /// The run gate.
    pub fn run_state(&self) -> PiManagedRunState {
        *lock(&self.0.run_state)
    }

    fn advance(&self, event: PiManagedRunEvent) {
        let mut state = lock(&self.0.run_state);
        *state = transition_pi_managed_run(*state, event);
    }

    fn now(&self) -> f64 {
        self.0.clock.now_ms() as f64
    }

    fn report_fault(&self, fault: HarnessFault) {
        if let Some(on_fault) = &self.0.on_fault {
            on_fault(&fault);
        }
        lock(&self.0.faults).push(fault);
    }

    fn emit_steering_receipt(&self, receipt: QueueReceipt, committed_message_id: Option<String>) {
        if let Some(observer) = &self.0.extras.on_steering_receipt {
            observer(&SteeringReceiptEvent { receipt, committed_message_id });
        }
    }

    fn emit_compaction_trigger(&self, kind: CompactionTriggerKind, compacted: bool, error_message: Option<String>) {
        if let Some(observer) = &self.0.extras.on_compaction_trigger {
            observer(&CompactionTriggerEvent { kind, compacted, error_message });
        }
    }

    fn emit_context_projection(&self, projection: &NextContextUsageProjection) {
        let Some(observer) = &self.0.extras.on_context_projection else { return };
        let Some(opts) = lock(&self.0.context_projection_options).clone() else { return };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observer(projection, &opts))).ok();
    }

    fn track_detached_durability(&self, rx: watch::Receiver<bool>) {
        let mut list = lock(&self.0.detached_durability);
        list.retain(|r| !*r.borrow());
        if !*rx.borrow() {
            list.push(rx);
        }
    }

    /// Returns a future awaiting any in-flight detached durability writes or cancelled queued
    /// projections, or `None` when nothing is pending.
    pub fn pending_durability_settlement(&self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let detached: Vec<watch::Receiver<bool>> = {
            let mut list = lock(&self.0.detached_durability);
            list.retain(|r| !*r.borrow());
            list.clone()
        };
        let cancelled: Vec<LateProjectionRx> = lock(&self.0.cancelled_projection_settlements).clone();
        if detached.is_empty() && cancelled.is_empty() {
            return None;
        }
        Some(Box::pin(async move {
            let futs_a = detached.into_iter().map(|mut rx| async move {
                rx.wait_for(|done| *done).await.ok();
            });
            let futs_b = cancelled.into_iter().map(|mut rx| async move {
                rx.wait_for(|val| val.is_some()).await.ok();
            });
            join_all(futs_a).await;
            join_all(futs_b).await;
        }))
    }

    /// Claims the one-run slot, or reports the harness busy.
    fn claim(&self) -> Result<BusyGuard<'_>, AgentError> {
        self.0
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| BusyGuard(&self.0.busy))
            .map_err(|_| AgentError::new(HARNESS_BUSY))
    }

    fn ensure_idle(&self) -> Result<(), AgentError> {
        if self.0.busy.load(Ordering::SeqCst) { Err(AgentError::new(HARNESS_BUSY)) } else { Ok(()) }
    }

    fn cancelled(&self) -> bool {
        *lock(&self.0.app_cancel_requested)
            || lock(&self.0.managed_signal).as_ref().is_some_and(CancelSignal::is_cancelled)
    }

    /// `prompt(text)`: an unmanaged run. Fails when a policy or host fault closed it.
    pub async fn prompt(&self, text: &str) -> Result<(), AgentError> {
        if self.0.durability.is_some() {
            return Err(AgentError::new(DURABLE_NEEDS_RUN_MANAGED));
        }
        let busy = self.claim()?;
        let settlement = self.begin_settlement();
        *lock(&self.0.critical_fault) = None;
        *lock(&self.0.policy_fault_msg) = None;
        *lock(&self.0.last_host_fault) = None;
        let before = lock(&self.0.faults).len();
        lock(&self.0.scratch).host_fault = None;
        let ran = self.0.agent.prompt_text(text).await;
        self.0.agent.wait_for_idle().await;
        let critical = lock(&self.0.critical_fault).take();
        let policy = lock(&self.0.policy_fault_msg).take();
        drop(busy);
        self.end_settlement(settlement);
        ran?;
        if critical.is_some() {
            *lock(&self.0.last_host_fault) = Some(HostFaultKind::Lifecycle);
            return Err(AgentError::new("A critical Pi harness lifecycle subscriber failed."));
        }
        if policy.is_some() {
            *lock(&self.0.last_host_fault) = Some(HostFaultKind::Policy);
            return Err(AgentError::new("An active Pi runtime extension policy failed."));
        }
        let faults = lock(&self.0.faults);
        // Passive observer faults are reported only; they never fail the turn.
        match faults.get(before..).and_then(|f| f.iter().find(|fault| !fault.source.is_passive())) {
            Some(fault) => {
                *lock(&self.0.last_host_fault) = Some(HostFaultKind::Policy);
                Err(AgentError::new(fault.message.clone()))
            }
            None => Ok(()),
        }
    }

    /// `operationSettlement`: what `cancel_and_settle` waits on while a run is active.
    fn begin_settlement(&self) -> (watch::Sender<bool>, watch::Receiver<bool>) {
        let (done_tx, done_rx) = watch::channel(false);
        *lock(&self.0.settled) = Some(done_rx.clone());
        (done_tx, done_rx)
    }

    /// Settles the run and clears its handle, so a later Stop with no run reports no outcome.
    fn end_settlement(&self, (done_tx, done_rx): (watch::Sender<bool>, watch::Receiver<bool>)) {
        done_tx.send(true).ok();
        let mut settled = lock(&self.0.settled);
        if settled.as_ref().is_some_and(|current| current.same_channel(&done_rx)) {
            *settled = None;
        }
    }

    /// `abort()`: the person's Stop.
    pub fn abort(&self) {
        self.advance(PiManagedRunEvent::StopRequested);
        *lock(&self.0.app_cancel_requested) = true;
        if let Some(signal) = lock(&self.0.managed_signal).as_ref() {
            signal.cancel();
        }
        if let Some(durability) = &self.0.durability {
            durability.compaction.abort();
        }
        self.0.agent.abort();
    }

    /// `abortForShutdown()`: quitting; the run is recorded as interrupted.
    pub fn abort_for_shutdown(&self) {
        self.advance(PiManagedRunEvent::ShutdownRequested);
        self.abort();
    }

    /// `cancelAndSettle()`: Stop, then wait for the run to close. Returns its outcome.
    pub async fn cancel_and_settle(&self) -> Option<TerminalOutcome> {
        let had_run = lock(&self.0.settled).is_some();
        self.abort();
        let receiver = lock(&self.0.settled).clone();
        if let Some(mut receiver) = receiver {
            receiver.wait_for(|done| *done).await.ok();
        }
        self.0.agent.wait_for_idle().await;
        if had_run { lock(&self.0.last_outcome).clone() } else { None }
    }

    /// `reset()`. Fails while a run is active.
    pub fn reset(&self) -> Result<(), AgentError> {
        self.ensure_idle()?;
        self.advance(PiManagedRunEvent::Reset);
        *lock(&self.0.app_cancel_requested) = false;
        *lock(&self.0.last_outcome) = None;
        *lock(&self.0.last_host_fault) = None;
        *lock(&self.0.last_emergency_projection) = GenerationEmergencyProjection::None;
        lock(&self.0.queue).clear();
        lock(&self.0.uncertain_projections).clear();
        lock(&self.0.cancelled_projection_settlements).clear();
        self.0.agent.reset()
    }

    /// `dispose()`.
    pub fn dispose(&self) {
        *lock(&self.0.disposed) = true;
        self.0.passive_observer_abort.cancel();
        self.abort();
    }

    fn rejected(&self, message: &AgentMessage) -> Option<QueueRejection> {
        if let Some(block) = pi_managed_queue_block(&lock(&self.0.run_state), *lock(&self.0.disposed)) {
            return Some(match block {
                QueueBlock::NotActive => QueueRejection::NotActive,
                QueueBlock::Cancelled => QueueRejection::Cancelled,
            });
        }
        if self.0.extras.parent_signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Some(QueueRejection::Cancelled);
        }
        if !matches!(message, AgentMessage::User(_)) {
            return Some(QueueRejection::InvalidMessage);
        }
        if lock(&self.0.queue).len() >= MAX_ACCEPTED_QUEUE_MESSAGES {
            return Some(QueueRejection::Capacity);
        }
        None
    }

    /// `queueAdmissionBlocked()`: the receipt a queue call would refuse with, without
    /// consuming capacity.
    pub fn queue_admission_blocked(&self) -> Option<QueueRejection> {
        if let Some(block) = pi_managed_queue_block(&lock(&self.0.run_state), *lock(&self.0.disposed)) {
            return Some(match block {
                QueueBlock::NotActive => QueueRejection::NotActive,
                QueueBlock::Cancelled => QueueRejection::Cancelled,
            });
        }
        if self.0.extras.parent_signal.as_ref().is_some_and(CancelSignal::is_cancelled) {
            return Some(QueueRejection::Cancelled);
        }
        (lock(&self.0.queue).len() >= MAX_ACCEPTED_QUEUE_MESSAGES).then_some(QueueRejection::Capacity)
    }

    fn accept(&self, message: AgentMessage, kind: QueueKind, options: QueueOptions) -> QueueReceipt {
        if let Some(reason) = self.rejected(&message) {
            let receipt = QueueReceipt::Rejected(reason);
            self.emit_steering_receipt(receipt, options.visible_chat_message_id);
            return receipt;
        }
        let committed_id = options.visible_chat_message_id.clone();
        lock(&self.0.queue).push(Queued {
            fingerprint: fingerprint(&message),
            message: message.clone(),
            kind,
            visible_chat_message_id: options.visible_chat_message_id,
        });
        match kind {
            QueueKind::Steer => self.0.agent.steer(message),
            QueueKind::FollowUp => self.0.agent.follow_up(message),
        }
        let receipt = QueueReceipt::Accepted(kind);
        self.emit_steering_receipt(receipt, committed_id);
        receipt
    }

    /// `queueSteer(message)`.
    pub fn queue_steer(&self, message: AgentMessage) -> QueueReceipt {
        self.accept(message, QueueKind::Steer, QueueOptions::default())
    }

    /// `queueSteer(message, options)`.
    pub fn queue_steer_with_options(&self, message: AgentMessage, options: QueueOptions) -> QueueReceipt {
        self.accept(message, QueueKind::Steer, options)
    }

    /// `queueFollowUp(message)`.
    pub fn queue_follow_up(&self, message: AgentMessage) -> QueueReceipt {
        self.accept(message, QueueKind::FollowUp, QueueOptions::default())
    }

    /// `queueFollowUp(message, options)`.
    pub fn queue_follow_up_with_options(&self, message: AgentMessage, options: QueueOptions) -> QueueReceipt {
        self.accept(message, QueueKind::FollowUp, options)
    }

    /// `takeUndeliveredQueuedMessages()`: accepted input that never reached the model. Fails
    /// while a run is active.
    pub fn take_undelivered_queued_messages(&self) -> Result<Vec<AgentMessage>, AgentError> {
        Ok(self.take_undelivered_queued()?.messages)
    }

    /// `takeUndeliveredQueuedMessages()` returning `messages`, `committed` ids, and `late`
    /// settlement for projections interrupted by cancellation.
    pub fn take_undelivered_queued(&self) -> Result<UndeliveredQueuedMessages, AgentError> {
        self.ensure_idle()?;
        let mut queue = lock(&self.0.queue);
        let committed: Vec<String> = queue.iter().filter_map(|q| q.visible_chat_message_id.clone()).collect();
        let mut accepted: Vec<Queued> = queue.drain(..).filter(|q| q.visible_chat_message_id.is_none()).collect();
        drop(queue);
        self.0.agent.clear_all_queues();

        let uncertain: Vec<(String, LateProjectionRx)> = lock(&self.0.uncertain_projections).drain(..).collect();
        let mut pending: Vec<(AgentMessage, LateProjectionRx)> = Vec::new();
        for (fp, rx) in uncertain {
            if let Some(pos) = accepted.iter().position(|q| q.fingerprint == fp) {
                let item = accepted.remove(pos);
                pending.push((item.message, rx));
            }
        }
        let messages: Vec<AgentMessage> = accepted.into_iter().map(|q| q.message).collect();
        let late = if pending.is_empty() {
            None
        } else {
            Some(Box::pin(async move {
                let mut failed = Vec::new();
                for (message, mut rx) in pending {
                    let outcome = rx.wait_for(|v| v.is_some()).await.ok().and_then(|v| v.clone());
                    let saved = matches!(outcome, Some(Ok(ref id)) if !id.is_empty());
                    if !saved {
                        failed.push(message);
                    }
                }
                failed
            }) as Pin<Box<dyn Future<Output = Vec<AgentMessage>> + Send>>)
        };
        Ok(UndeliveredQueuedMessages { messages, committed, late })
    }

    /// `hasUndeliveredSteer()`.
    pub fn has_undelivered_steer(&self) -> bool {
        lock(&self.0.queue).iter().any(|q| q.kind == QueueKind::Steer)
    }

    /// Whether any accepted steer or follow-up input is still waiting to be emitted.
    pub fn has_undelivered_queued(&self) -> bool {
        !lock(&self.0.queue).is_empty()
    }

    /// `reconcileDurableEvidenceAfterRollback()`: rebuilds effect evidence after the visible-turn
    /// lease rolls back a failed generated-message transaction.
    pub async fn reconcile_durable_evidence_after_rollback(&self) -> Result<bool, AgentError> {
        self.ensure_idle()?;
        let Some(durability) = &self.0.durability else { return Ok(false) };
        let (had_tools, captured) = {
            let scratch = lock(&self.0.scratch);
            (
                scratch.turn_had_tool_execution,
                scratch
                    .captured_turn_messages
                    .iter()
                    .filter(|m| !matches!(m, AgentMessage::User(_)))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        if !had_tools || captured.is_empty() {
            return Ok(false);
        }
        let mut batch = captured;
        batch.push(AgentMessage::user_text(
            "A prior tool effect crossed the execution boundary before its turn could be finalized. Treat the preceding tool evidence as authoritative and do not repeat that effect unless the user explicitly asks.",
            self.now(),
        ));
        durability.append_messages.append(durability.session.as_ref(), &batch).await?;
        Ok(true)
    }

    fn report_journal_error(&self, message: &str, is_cancellation: bool) {
        if let Some(cb) = &self.0.extras.on_journal_error {
            cb(message, is_cancellation);
        }
    }

    /// `flushDurableMessages`: journals pending messages, racing the write against Stop in a
    /// managed run. A failed or cancelled batch stays pending ahead of newer messages.
    async fn flush_durable(&self) -> Result<(), FlushError> {
        self.flush_durable_with_visible_id(None).await
    }

    async fn flush_durable_with_visible_id(&self, visible_chat_message_id: Option<&str>) -> Result<(), FlushError> {
        let Some(durability) = &self.0.durability else {
            lock(&self.0.scratch).pending_durable.clear();
            return Ok(());
        };
        let pending = std::mem::take(&mut lock(&self.0.scratch).pending_durable);
        if pending.is_empty() {
            return Ok(());
        }
        let signal = lock(&self.0.managed_signal).clone();
        let (done_tx, mut done_rx) = watch::channel(false);
        let (res_tx, res_rx) = tokio::sync::oneshot::channel();
        let append_messages = durability.append_messages.clone();
        let session = durability.session.clone();
        let batch_for_task = pending.clone();
        let vis = visible_chat_message_id.map(ToOwned::to_owned);
        tokio::spawn(async move {
            let res = append_messages.append_with_visible_id(session.as_ref(), &batch_for_task, vis.as_deref()).await;
            res_tx.send(res).ok();
            done_tx.send(true).ok();
        });
        let appended = match &signal {
            Some(signal) => {
                if signal.is_cancelled() {
                    None
                } else {
                    tokio::select! {
                        res = res_rx => res.ok(),
                        () = signal.cancelled() => None,
                    }
                }
            }
            None => res_rx.await.ok(),
        };
        let restore = |batch: Vec<AgentMessage>| {
            let mut scratch = lock(&self.0.scratch);
            let newer = std::mem::take(&mut scratch.pending_durable);
            scratch.pending_durable = batch;
            scratch.pending_durable.extend(newer);
        };
        match appended {
            Some(Ok(())) => {
                done_rx.changed().await.ok();
                Ok(())
            }
            None => {
                self.track_detached_durability(done_rx);
                restore(pending);
                self.report_journal_error("The app cancelled the managed Pi runtime operation.", true);
                self.0.agent.abort();
                Err(FlushError::Cancelled)
            }
            Some(Err(error)) => {
                restore(pending);
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                self.report_journal_error(&error.0, false);
                self.report_fault(HarnessFault {
                    source: FaultSource::Session,
                    extension_id: None,
                    message: error.0.clone(),
                });
                self.0.agent.abort();
                Err(FlushError::Failed(error))
            }
        }
    }

    /// The outcome of a flush that did not land: Stop wins as a cancellation, anything else
    /// is a session fault.
    async fn finish_flush_failure(
        &self,
        error: FlushError,
        final_message: Option<AssistantMessage>,
        attempts: u32,
    ) -> TerminalOutcome {
        match error {
            FlushError::Cancelled => self.finish(OutcomeKind::AppCancelled, final_message, false, attempts).await,
            FlushError::Failed(_) => {
                self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), final_message, false, attempts).await
            }
        }
    }

    fn live_messages(&self) -> Vec<AgentMessage> {
        self.0.agent.state().messages
    }

    /// `installCompactedMessages(messages)`: seeds the agent from a replayed context (the
    /// journal's branch, a compacted branch). The live state's replayed system message
    /// (`getCurrentSystemMessage`: the head's prompt and tools with every section patch the host
    /// applied, `AGENTS.md` and `mcp_servers` included) leads, then the context's non-system
    /// messages.
    fn install_messages(&self, messages: Vec<AgentMessage>) {
        let state = self.0.agent.state();
        let systems: Vec<Message> = state
            .messages
            .iter()
            .filter_map(|m| match m {
                AgentMessage::System(s) => Some(Message::System(s.clone())),
                _ => None,
            })
            .collect();
        let mut next: Vec<AgentMessage> =
            current_system_message(&systems).map(AgentMessage::System).into_iter().collect();
        next.extend(messages.into_iter().filter(|m| !matches!(m, AgentMessage::System(_))));
        self.0.agent.set_messages(next);
    }

    async fn finish(
        &self,
        kind: OutcomeKind,
        final_message: Option<AssistantMessage>,
        abandoned: bool,
        attempts: u32,
    ) -> TerminalOutcome {
        let shutdown = lock(&self.0.run_state).shutdown_interrupted;
        self.advance(PiManagedRunEvent::ShutdownRecorded);
        let mut kind = kind;
        if let Err(error) = self.finish_effect_operation(match kind {
            OutcomeKind::Completed => OperationState::Completed,
            OutcomeKind::AppCancelled if shutdown => OperationState::Interrupted,
            OutcomeKind::AppCancelled => OperationState::AppCancelled,
            OutcomeKind::ProviderFailed(_) => OperationState::ProviderFailed,
            OutcomeKind::HostFailed(_) => OperationState::HostFailed,
        }) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
            kind = OutcomeKind::HostFailed(HostFaultKind::Session);
        }
        let provider_failure = match kind {
            OutcomeKind::ProviderFailed(reason) => {
                use aiden_shared::provider_failure as pf;
                let pf_outcome = pf::ProviderFailedTerminalOutcome {
                    reason: match reason {
                        FailureReason::RequestFailed => pf::ProviderFailureReason::RequestFailed,
                        FailureReason::ContextOverflow => pf::ProviderFailureReason::ContextOverflow,
                        FailureReason::CompactionFailed => pf::ProviderFailureReason::CompactionFailed,
                        FailureReason::OutputLimit => pf::ProviderFailureReason::OutputLimit,
                        FailureReason::Interrupted => pf::ProviderFailureReason::Interrupted,
                    },
                    attempts: f64::from(attempts),
                    final_message: final_message.as_ref().map(|m| pf::FinalMessage {
                        stop_reason: Some(m.stop_reason.as_str().to_owned()),
                        error_message: m.error_message.clone(),
                    }),
                };
                if let Some(observer) = &self.0.extras.on_provider_diagnostic {
                    let fields = pf::provider_failure_diagnostic_fields(&pf_outcome);
                    observer(&fields);
                }
                Some(pf::provider_failure_from_terminal_outcome(&pf_outcome))
            }
            _ => None,
        };
        let final_message = match (kind, final_message) {
            (OutcomeKind::Completed, message) => message,
            (_, None) => None,
            (OutcomeKind::AppCancelled, Some(m)) => {
                Some(closed_failure_message(&m, "The app cancelled the model operation."))
            }
            (OutcomeKind::HostFailed(_), Some(m)) => {
                Some(closed_failure_message(&m, "The local agent runtime failed."))
            }
            (OutcomeKind::ProviderFailed(_), Some(m)) => {
                Some(closed_failure_message(&m, "The provider did not complete the model operation."))
            }
        };
        if let OutcomeKind::HostFailed(fault) = kind {
            *lock(&self.0.last_host_fault) = Some(fault);
        }
        self.record_turn_usage();
        let outcome =
            TerminalOutcome { kind, final_message, final_message_was_abandoned: abandoned, attempts, provider_failure };
        *lock(&self.0.last_outcome) = Some(outcome.clone());
        let (run_outcome, reason_str) = match outcome.kind {
            OutcomeKind::Completed => (RuntimeRunOutcome::Completed, None),
            OutcomeKind::AppCancelled => (RuntimeRunOutcome::AppCancelled, None),
            OutcomeKind::ProviderFailed(r) => (RuntimeRunOutcome::ProviderFailed, Some(r.as_str().to_owned())),
            OutcomeKind::HostFailed(f) => {
                let s = match f {
                    HostFaultKind::Session => "session",
                    HostFaultKind::Compaction => "compaction",
                    HostFaultKind::Inference => "inference",
                    HostFaultKind::Lifecycle => "lifecycle",
                    HostFaultKind::Policy => "policy",
                    HostFaultKind::Invariant => "invariant",
                };
                (RuntimeRunOutcome::HostFailed, Some(s.to_owned()))
            }
        };
        self.emit_runtime_event(PiRuntimeEventPayload::RunEnd(RuntimeRunEnd {
            outcome: run_outcome,
            attempts: outcome.attempts,
            reason: reason_str,
        }));
        outcome
    }

    fn record_turn_usage(&self) {
        let Some(accounting) = &self.0.accounting else { return };
        let assistants = std::mem::take(&mut lock(&self.0.scratch).run_assistants);
        let Some(last) = assistants.last() else { return };
        let mut record = TurnUsageRecord {
            owner: accounting.owner.clone(),
            provider_id: last.provider.clone(),
            model: last.model.clone(),
            input_tokens: 0.0,
            output_tokens: 0.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            finished_at: self.now(),
        };
        for a in &assistants {
            record.input_tokens += a.usage.input;
            record.output_tokens += a.usage.output;
            record.cache_read_tokens += a.usage.cache_read;
            record.cache_write_tokens += a.usage.cache_write;
        }
        if let Err(error) = accounting.usage.record_turn(&record) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
        }
    }

    fn start_effect_operation(&self, run_id: &str) -> Result<(), String> {
        let (Some(durability), Some(binding)) =
            (&self.0.durability, self.0.durability.as_ref().and_then(|d| d.effects.as_ref()))
        else {
            return Ok(());
        };
        let operation_id = self.0.ids.uuid();
        binding
            .store
            .start_operation(&StartOperation {
                operation_id: operation_id.clone(),
                run_id: run_id.to_owned(),
                session_id: durability.session.session_id(),
                chat_id: binding.chat_id.clone(),
                lane: Lane::of(self.0.extras.runtime_identity.as_ref()),
                contribution_revision: 0,
            })
            .map_err(|e| e.to_string())?;
        lock(&self.0.scratch).operation_id = Some(operation_id);
        Ok(())
    }

    fn finish_effect_operation(&self, state: OperationState) -> Result<(), String> {
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some(operation_id) = lock(&self.0.scratch).operation_id.take() else { return Ok(()) };
        let pending = std::mem::take(&mut lock(&self.0.scratch).effects);
        let mut failure: Option<String> = None;
        for (_, (owner, replay, dispatch_started)) in pending {
            let res = if !dispatch_started {
                binding.store.cancel_before_dispatch(&owner).map(drop)
            } else {
                let (term_state, label) = match replay {
                    Replay::Safe => (EffectState::Interrupted, "interrupted"),
                    Replay::Never => (EffectState::Unknown, "unknown"),
                };
                binding.store.finish_effect(&owner, term_state, &terminal_digest(label)).map(drop)
            };
            if let Err(err) = res
                && failure.is_none()
            {
                failure = Some(err.to_string());
            }
        }
        let op_state = if failure.is_some() { OperationState::HostFailed } else { state };
        if let Err(err) = binding.store.finish_operation_closing(&operation_id, op_state)
            && failure.is_none()
        {
            failure = Some(err.to_string());
        }
        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// `runManaged(input, options)`. Fails without touching the active run when another run
    /// is in progress, and when the harness has no durability.
    pub async fn run_managed(&self, input: RunInput, options: RunOptions) -> Result<TerminalOutcome, AgentError> {
        self.run_managed_with_extras(input, options, RunExtras::default()).await
    }

    /// `runManaged(input, options)` with extra per-run host callbacks.
    pub async fn run_managed_with_extras(
        &self,
        input: RunInput,
        options: RunOptions,
        extras: RunExtras,
    ) -> Result<TerminalOutcome, AgentError> {
        if self.0.durability.is_none() {
            return Err(AgentError::new("Pi runtime durability is not configured."));
        }
        let busy = self.claim()?;
        let settlement = self.begin_settlement();
        let outcome = self.run_managed_inner(input, &options, &extras).await;
        if lock(&self.0.scratch).operation_id.is_some()
            && let Err(error) = self.finish_effect_operation(OperationState::HostFailed)
        {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
        }
        *lock(&self.0.managed_signal) = None;
        self.advance(PiManagedRunEvent::RunSettled);
        drop(busy);
        self.end_settlement(settlement);
        Ok(outcome)
    }

    async fn run_managed_inner(&self, input: RunInput, options: &RunOptions, extras: &RunExtras) -> TerminalOutcome {
        self.advance(PiManagedRunEvent::RunStarted);
        let signal = CancelSignal::new();
        *lock(&self.0.managed_signal) = Some(signal.clone());
        let stop_before_run = lock(&self.0.run_state).stop == StopState::Requested;
        *lock(&self.0.app_cancel_requested) = stop_before_run;
        if stop_before_run {
            signal.cancel();
        }
        let parent_bridge = self.0.extras.parent_signal.as_ref().map(|parent| {
            let parent = parent.clone();
            let weak = Arc::downgrade(&self.0);
            let sig = signal.clone();
            if parent.is_cancelled() {
                self.advance(PiManagedRunEvent::ParentAborted);
                sig.cancel();
                self.0.agent.abort();
            }
            tokio::spawn(async move {
                parent.cancelled().await;
                if let Some(inner) = weak.upgrade() {
                    let h = RuntimeHarness(inner);
                    h.advance(PiManagedRunEvent::ParentAborted);
                    sig.cancel();
                    h.0.agent.abort();
                }
            })
        });
        let run_id = self.0.extras.runtime_identity.as_ref().map_or_else(|| self.0.ids.uuid(), |r| r.run_id.clone());
        *lock(&self.0.scratch) = RunScratch { run_id: run_id.clone(), ..RunScratch::default() };
        *lock(&self.0.critical_fault) = None;
        *lock(&self.0.policy_fault_msg) = None;
        *lock(&self.0.last_host_fault) = None;
        *lock(&self.0.last_emergency_projection) = GenerationEmergencyProjection::None;
        lock(&self.0.uncertain_projections).clear();
        lock(&self.0.cancelled_projection_settlements).clear();
        self.emit_runtime_event(PiRuntimeEventPayload::RunStart {
            input: match &input {
                RunInput::ContinueDurableTail => RuntimeRunInput::ContinueDurableTail,
                RunInput::AppendAndRun { .. } => RuntimeRunInput::AppendAndRun,
            },
        });
        let outcome = self.run_managed_body(input, options, extras, &signal, &run_id).await;
        if let Some(bridge) = parent_bridge {
            bridge.abort();
        }
        outcome
    }

    async fn run_managed_body(
        &self,
        input: RunInput,
        options: &RunOptions,
        extras: &RunExtras,
        signal: &CancelSignal,
        run_id: &str,
    ) -> TerminalOutcome {
        let mut attempts = 0u32;
        let mut failed_in_row = 0u32;
        let mut continuations = 0u32;
        let mut stop_continuations = 0u32;
        let max_continuations = options.max_cut_off_continuations;
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        let Some(durability) = self.0.durability.clone() else {
            return self.finish(OutcomeKind::HostFailed(HostFaultKind::Invariant), None, false, attempts).await;
        };
        if let Err(error) = self.start_effect_operation(run_id) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error });
            return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
        }
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        let already_seeded = *lock(&self.0.session_seeded);
        if !self.0.extras.initial_messages.is_empty() && !already_seeded {
            let seed = self.0.extras.initial_messages.clone();
            let (done_tx, done_rx) = watch::channel(false);
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let append = durability.append_messages.clone();
            let session = durability.session.clone();
            tokio::spawn(async move {
                let res = append.append(session.as_ref(), &seed).await;
                res_tx.send(res).ok();
                done_tx.send(true).ok();
            });
            let seeded = if signal.is_cancelled() {
                None
            } else {
                tokio::select! {
                    res = res_rx => res.ok(),
                    () = signal.cancelled() => None,
                }
            };
            match seeded {
                None => {
                    self.track_detached_durability(done_rx);
                    return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
                }
                Some(Ok(())) => *lock(&self.0.session_seeded) = true,
                Some(Err(error)) => {
                    self.report_journal_error(&error.0, false);
                    self.report_fault(HarnessFault {
                        source: FaultSource::Session,
                        extension_id: None,
                        message: error.0,
                    });
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
                }
            }
        }
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        // Seed the agent with the journal's context. Every host wait below races Stop.
        match managed(signal, durability.session.build_context()).await {
            None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
            Some(Ok(context)) => self.install_messages(context.messages),
            Some(Err(error)) => {
                self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
            }
        }
        let live = self.live_messages();
        match managed(signal, durability.compaction.prepare_for_prompt(&live)).await {
            None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
            Some(Ok(check)) => {
                if check.messages.is_some() {
                    if self.0.extensions.iter().any(|e| !e.entry_projectors().is_empty()) {
                        match managed(signal, durability.session.build_context()).await {
                            None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
                            Some(Ok(context)) => self.install_messages(context.messages),
                            Some(Err(error)) => {
                                self.report_fault(HarnessFault {
                                    source: FaultSource::Session,
                                    extension_id: None,
                                    message: error.0,
                                });
                                return self
                                    .finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts)
                                    .await;
                            }
                        }
                    } else if let Some(messages) = check.messages.clone() {
                        self.install_messages(messages);
                    }
                }
                match check.failure_code {
                    Some(CompactionFailure::SessionFailed | CompactionFailure::UnsafeRollback) => {
                        let kind = if lock(&self.0.scratch).policy_fault {
                            HostFaultKind::Policy
                        } else {
                            HostFaultKind::Session
                        };
                        return self.finish(OutcomeKind::HostFailed(kind), None, false, attempts).await;
                    }
                    Some(CompactionFailure::HostInference) => {
                        return self
                            .finish(OutcomeKind::HostFailed(HostFaultKind::Inference), None, false, attempts)
                            .await;
                    }
                    Some(CompactionFailure::HostPolicy) => {
                        return self
                            .finish(OutcomeKind::HostFailed(HostFaultKind::Policy), None, false, attempts)
                            .await;
                    }
                    Some(_) if check.error_message.is_some() => {
                        return self
                            .finish(OutcomeKind::ProviderFailed(FailureReason::CompactionFailed), None, false, attempts)
                            .await;
                    }
                    _ => {}
                }
            }
            Some(Err(error)) => {
                self.report_fault(HarnessFault {
                    source: FaultSource::Compaction,
                    extension_id: None,
                    message: error.0,
                });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Compaction), None, false, attempts).await;
            }
        }
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        if let Some(before_turn) = &extras.before_durable_turn {
            let (done_tx, done_rx) = watch::channel(false);
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let before_turn = before_turn.clone();
            let sig = signal.clone();
            tokio::spawn(async move {
                let res = before_turn.prepare(&sig).await;
                res_tx.send(res).ok();
                done_tx.send(true).ok();
            });
            let res = if signal.is_cancelled() {
                None
            } else {
                tokio::select! {
                    r = res_rx => r.ok(),
                    () = signal.cancelled() => None,
                }
            };
            match res {
                None => {
                    self.track_detached_durability(done_rx);
                    return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
                }
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::Session,
                        extension_id: None,
                        message: error.0,
                    });
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
                }
            }
        }
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        if let RunInput::AppendAndRun { message, following } = input {
            let mut journal = vec![message];
            journal.extend(following);
            let (done_tx, done_rx) = watch::channel(false);
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let append = durability.append_messages.clone();
            let session = durability.session.clone();
            let batch = journal.clone();
            let visible_id = self.0.extras.input_visible_id.clone();
            let preceding = extras.preceding_entries.clone();
            tokio::spawn(async move {
                let res = append.append_with_entries(session.as_ref(), &preceding, &batch, visible_id.as_deref()).await;
                res_tx.send(res).ok();
                done_tx.send(true).ok();
            });
            let appended = if signal.is_cancelled() {
                None
            } else {
                tokio::select! {
                    res = res_rx => res.ok(),
                    () = signal.cancelled() => None,
                }
            };
            match appended {
                None => {
                    self.track_detached_durability(done_rx);
                    self.report_journal_error("The app cancelled the managed Pi runtime operation.", true);
                    return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
                }
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    self.report_journal_error(&error.0, false);
                    self.report_fault(HarnessFault {
                        source: FaultSource::Session,
                        extension_id: None,
                        message: error.0,
                    });
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
                }
            }
            let mut messages = self.live_messages();
            messages.extend(journal);
            self.0.agent.set_messages(messages);
        }
        durability.compaction.begin_prompt();
        if self.cancelled() {
            return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
        }
        let proj_opts_opt = lock(&self.0.context_projection_options).clone();
        if let Some(proj_opts) = proj_opts_opt {
            let live = self.live_messages();
            let projection = project_next_context_usage(&live, &proj_opts);
            self.emit_context_projection(&projection);
            let (done_tx, done_rx) = watch::channel(false);
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let compaction = durability.compaction.clone();
            let live_clone = live.clone();
            let ctx_tokens = projection.context_tokens;
            let comp_hist = projection.compressible_history_messages;
            let should_c = projection.should_compact;
            tokio::spawn(async move {
                let res = compaction
                    .check_projected_pressure(&live_clone, Some(ctx_tokens), Some(comp_hist), Some(should_c))
                    .await;
                res_tx.send(res).ok();
                done_tx.send(true).ok();
            });
            let preflight = if signal.is_cancelled() {
                None
            } else {
                tokio::select! {
                    r = res_rx => r.ok(),
                    () = signal.cancelled() => None,
                }
            };
            match preflight {
                None => {
                    self.track_detached_durability(done_rx);
                    return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await;
                }
                Some(Ok(check)) => {
                    self.emit_compaction_trigger(
                        CompactionTriggerKind::Preflight,
                        check.compacted,
                        check.error_message.clone(),
                    );
                    match check.failure_code {
                        Some(CompactionFailure::HostInference) => {
                            return self
                                .finish(OutcomeKind::HostFailed(HostFaultKind::Inference), None, false, attempts)
                                .await;
                        }
                        Some(CompactionFailure::HostPolicy) => {
                            return self
                                .finish(OutcomeKind::HostFailed(HostFaultKind::Policy), None, false, attempts)
                                .await;
                        }
                        Some(CompactionFailure::SessionFailed) => {
                            return self
                                .finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts)
                                .await;
                        }
                        _ if check.error_message.is_some() => {
                            return self
                                .finish(
                                    OutcomeKind::ProviderFailed(FailureReason::CompactionFailed),
                                    None,
                                    false,
                                    attempts,
                                )
                                .await;
                        }
                        _ => {}
                    }
                    if let Some(messages) = check.messages {
                        if self.0.extensions.iter().any(|e| !e.entry_projectors().is_empty()) {
                            match managed(signal, durability.session.build_context()).await {
                                None => return self.finish(OutcomeKind::AppCancelled, None, false, attempts).await,
                                Some(Ok(context)) => self.install_messages(context.messages),
                                Some(Err(error)) => {
                                    self.report_fault(HarnessFault {
                                        source: FaultSource::Session,
                                        extension_id: None,
                                        message: error.0,
                                    });
                                    return self
                                        .finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts)
                                        .await;
                                }
                            }
                        } else {
                            self.install_messages(messages);
                        }
                        let refreshed = project_next_context_usage(&self.live_messages(), &proj_opts);
                        self.emit_context_projection(&refreshed);
                    }
                }
                Some(Err(error)) => {
                    self.emit_compaction_trigger(CompactionTriggerKind::Preflight, false, Some(error.0.clone()));
                    self.report_fault(HarnessFault {
                        source: FaultSource::Compaction,
                        extension_id: None,
                        message: error.0,
                    });
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Compaction), None, false, attempts)
                        .await;
                }
            }
        }
        loop {
            attempts += 1;
            if self.cancelled() {
                let last = lock(&self.0.scratch).last_assistant.clone();
                return self.finish(OutcomeKind::AppCancelled, last, false, attempts - 1).await;
            }
            lock(&self.0.scratch).last_assistant = None;
            lock(&self.0.scratch).stopped_at_spending_limit = false;
            let attempt_res = self.0.agent.continue_run().await;
            let critical = lock(&self.0.critical_fault).take();
            let policy_msg = lock(&self.0.policy_fault_msg).take();
            if critical.is_some() {
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Lifecycle);
            } else if policy_msg.is_some() {
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
            }
            let host_fault = lock(&self.0.scratch).host_fault;
            if let Some(fault) = host_fault {
                let last = lock(&self.0.scratch).last_assistant.clone();
                if let Err(FlushError::Failed(_)) = self.flush_durable().await {
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), last, false, attempts).await;
                }
                return self.finish(OutcomeKind::HostFailed(fault), last, false, attempts).await;
            }
            if let Err(error) = attempt_res {
                if let Err(FlushError::Failed(_)) = self.flush_durable().await {
                    return self.finish(OutcomeKind::HostFailed(HostFaultKind::Session), None, false, attempts).await;
                }
                if let Some((kind, _)) = parse_explicit_host_fault(&error) {
                    return self.finish(OutcomeKind::HostFailed(kind), None, false, attempts).await;
                }
                if self.cancelled() {
                    let last = lock(&self.0.scratch).last_assistant.clone();
                    return self.finish(OutcomeKind::AppCancelled, last, false, attempts).await;
                }
                self.report_fault(HarnessFault {
                    source: FaultSource::LifecycleSubscriber,
                    extension_id: None,
                    message: error.0,
                });
                return self.finish(OutcomeKind::HostFailed(HostFaultKind::Lifecycle), None, false, attempts).await;
            }
            if let Err(error) = self.flush_durable().await {
                let last = lock(&self.0.scratch).last_assistant.clone();
                let last = if matches!(error, FlushError::Cancelled) { last } else { None };
                return self.finish_flush_failure(error, last, attempts).await;
            }
            let last_assistant = lock(&self.0.scratch).last_assistant.clone();
            let Some(assistant) = last_assistant else {
                let kind = if self.cancelled() {
                    OutcomeKind::AppCancelled
                } else {
                    OutcomeKind::HostFailed(HostFaultKind::Invariant)
                };
                return self.finish(kind, None, false, attempts).await;
            };
            failed_in_row = if assistant.stop_reason == StopReason::Error { failed_in_row + 1 } else { 0 };
            let at_spending_limit = lock(&self.0.scratch).stopped_at_spending_limit
                || self.0.spending_limit_reached.as_ref().is_some_and(|hit| hit());
            if at_spending_limit {
                lock(&self.0.scratch).stopped_at_spending_limit = true;
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await;
                }
                let kind = match assistant.stop_reason {
                    StopReason::Error => OutcomeKind::ProviderFailed(FailureReason::RequestFailed),
                    StopReason::Aborted => OutcomeKind::ProviderFailed(FailureReason::Interrupted),
                    StopReason::Length if kept_cut_off_reply(&assistant, CutOffReason::OutputLimit).is_none() => {
                        OutcomeKind::ProviderFailed(FailureReason::OutputLimit)
                    }
                    _ => OutcomeKind::Completed,
                };
                if kind == OutcomeKind::Completed
                    && let Some(stopped) =
                        self.recover_emergency_checkpoint(signal, &durability, &assistant, false, attempts).await
                {
                    return stopped;
                }
                return self.finish(kind, Some(assistant), false, attempts).await;
            }
            let live = self.live_messages();
            let check = match managed(signal, durability.compaction.check(&assistant, &live)).await {
                None => return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await,
                Some(Ok(check)) => check,
                Some(Err(error)) => {
                    self.report_fault(HarnessFault {
                        source: FaultSource::Compaction,
                        extension_id: None,
                        message: error.0,
                    });
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Compaction), None, false, attempts)
                        .await;
                }
            };
            if check.compacted {
                let trig = if matches!(assistant.stop_reason, StopReason::Error) {
                    CompactionTriggerKind::Overflow
                } else {
                    CompactionTriggerKind::Terminal
                };
                self.emit_compaction_trigger(trig, true, check.error_message.clone());
            }
            if let Some(messages) = check.messages.clone() {
                self.install_messages(messages);
            }
            let abandoned = check.assistant_abandoned;
            match check.failure_code {
                Some(CompactionFailure::HostInference) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Inference), Some(assistant), abandoned, attempts)
                        .await;
                }
                Some(CompactionFailure::HostPolicy) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Policy), Some(assistant), abandoned, attempts)
                        .await;
                }
                _ => {}
            }
            if check.should_retry {
                let keeps = !check.compacted && !check.media_recovery && continuations < max_continuations;
                let kept = keeps.then(|| kept_cut_off_reply(&assistant, CutOffReason::Dropped)).flatten();
                let retry = RetryEvent::for_check(&check, failed_in_row, kept.is_some());
                if retry.attempt > PI_RUNTIME_MAX_ATTEMPTS {
                    if !self.cancelled()
                        && !matches!(
                            check.failure_code,
                            Some(CompactionFailure::SessionFailed | CompactionFailure::UnsafeRollback)
                        )
                        && self.requeue_after_terminal().await
                    {
                        attempts = 0;
                        continue;
                    }
                    let reason = if check.failure_code == Some(CompactionFailure::ContextOverflow) {
                        FailureReason::ContextOverflow
                    } else {
                        FailureReason::RequestFailed
                    };
                    return self
                        .finish(OutcomeKind::ProviderFailed(reason), Some(assistant), abandoned, attempts)
                        .await;
                }
                if let Some(kept) = kept.clone()
                    && let Some(stopped) =
                        self.append_cut_off(vec![AgentMessage::Assistant(kept)], &assistant, attempts).await
                {
                    return stopped;
                }
                self.emit_runtime_event(PiRuntimeEventPayload::Retry {
                    attempt: retry.attempt,
                    max_attempts: retry.max_attempts,
                    reason: if retry.overflow { RuntimeRetryReason::Overflow } else { RuntimeRetryReason::Provider },
                    delay_ms: retry.delay_ms,
                });
                match managed(signal, options.callbacks.on_retry(retry)).await {
                    None => return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await,
                    Some(Ok(())) => {}
                    Some(Err(error)) => {
                        self.report_fault(HarnessFault {
                            source: FaultSource::LifecycleSubscriber,
                            extension_id: None,
                            message: error.0,
                        });
                        return self
                            .finish(
                                OutcomeKind::HostFailed(HostFaultKind::Lifecycle),
                                Some(assistant),
                                abandoned,
                                attempts,
                            )
                            .await;
                    }
                }
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
                }
                if retry.delay_ms > 0.0 {
                    let delay = std::time::Duration::from_millis(retry.delay_ms as u64);
                    if self.0.extras.retry_wait_on_clock {
                        tokio::select! {
                            () = sleep_on_clock(self.0.clock.as_ref(), delay) => {}
                            () = signal.cancelled() => {}
                        }
                    } else {
                        tokio::select! {
                            () = tokio::time::sleep(delay) => {}
                            () = signal.cancelled() => {}
                        }
                    }
                }
                if self.cancelled() {
                    return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
                }
                if kept.is_some() {
                    continuations += 1;
                    if let Some(stopped) = self
                        .continue_cut_off(
                            signal,
                            continuations,
                            max_continuations,
                            CutOffReason::Dropped,
                            &assistant,
                            attempts,
                            options,
                        )
                        .await
                    {
                        return stopped;
                    }
                }
                attempts = retry.attempt - 1;
                continue;
            }
            if self.cancelled() {
                return self.finish(OutcomeKind::AppCancelled, Some(assistant), abandoned, attempts).await;
            }
            match check.failure_code {
                Some(CompactionFailure::SessionFailed) => {
                    let policy = lock(&self.0.scratch).policy_fault;
                    let kind = if policy { HostFaultKind::Policy } else { HostFaultKind::Session };
                    return self.finish(OutcomeKind::HostFailed(kind), Some(assistant), abandoned, attempts).await;
                }
                Some(CompactionFailure::UnsafeRollback) => {
                    return self
                        .finish(OutcomeKind::HostFailed(HostFaultKind::Session), Some(assistant), abandoned, attempts)
                        .await;
                }
                _ => {}
            }
            if !matches!(assistant.stop_reason, StopReason::Stop | StopReason::ToolUse)
                && self.requeue_after_terminal().await
            {
                attempts = 0;
                continue;
            }
            match assistant.stop_reason {
                StopReason::Error => {
                    let reason = match check.failure_code {
                        Some(CompactionFailure::ContextOverflow) => FailureReason::ContextOverflow,
                        Some(CompactionFailure::CompactionFailed) => FailureReason::CompactionFailed,
                        _ => FailureReason::RequestFailed,
                    };
                    return self
                        .finish(OutcomeKind::ProviderFailed(reason), Some(assistant), abandoned, attempts)
                        .await;
                }
                StopReason::Aborted => {
                    return self
                        .finish(
                            OutcomeKind::ProviderFailed(FailureReason::Interrupted),
                            Some(assistant),
                            abandoned,
                            attempts,
                        )
                        .await;
                }
                StopReason::Length => {
                    if continuations < max_continuations
                        && kept_cut_off_reply(&assistant, CutOffReason::OutputLimit).is_some()
                    {
                        continuations += 1;
                        if let Some(stopped) = self
                            .continue_cut_off(
                                signal,
                                continuations,
                                max_continuations,
                                CutOffReason::OutputLimit,
                                &assistant,
                                attempts,
                                options,
                            )
                            .await
                        {
                            return stopped;
                        }
                        continue;
                    }
                    return self
                        .finish(
                            OutcomeKind::ProviderFailed(FailureReason::OutputLimit),
                            Some(assistant),
                            abandoned,
                            attempts,
                        )
                        .await;
                }
                StopReason::Stop if stop_continuations < options.max_stop_continuations && !self.cancelled() => {
                    if let Some(stopped) = self
                        .recover_emergency_checkpoint(signal, &durability, &assistant, check.compacted, attempts)
                        .await
                    {
                        return stopped;
                    }
                    let event = StopEvent {
                        final_message: assistant.clone(),
                        continuations: stop_continuations,
                        max_continuations: options.max_stop_continuations,
                    };
                    let Some(decision) = managed(signal, options.callbacks.on_stop(event)).await else {
                        return self.finish(OutcomeKind::AppCancelled, Some(assistant), false, attempts).await;
                    };
                    if let Ok(Some(text)) = decision
                        && !self.cancelled()
                        && !text.trim().is_empty()
                    {
                        stop_continuations += 1;
                        let message = AgentMessage::user_text(text.trim(), self.now());
                        if let Some(stopped) = self.append_cut_off(vec![message], &assistant, attempts).await {
                            return stopped;
                        }
                        continue;
                    }
                }
                _ => {}
            }
            if let Some(stopped) =
                self.recover_emergency_checkpoint(signal, &durability, &assistant, check.compacted, attempts).await
            {
                return stopped;
            }
            return self.finish(OutcomeKind::Completed, Some(assistant), false, attempts).await;
        }
    }

    async fn recover_emergency_checkpoint(
        &self,
        signal: &CancelSignal,
        durability: &Durability,
        assistant: &AssistantMessage,
        already_compacted: bool,
        attempts: u32,
    ) -> Option<TerminalOutcome> {
        let pending = lock(&self.0.scratch).pending_emergency_checkpoint;
        if !pending || already_compacted {
            return None;
        }
        let local_only = lock(&self.0.scratch).stopped_at_spending_limit;
        let (done_tx, done_rx) = watch::channel(false);
        let (res_tx, res_rx) = tokio::sync::oneshot::channel();
        let compaction = durability.compaction.clone();
        tokio::spawn(async move {
            let res = compaction.compact_emergency(local_only).await;
            res_tx.send(res).ok();
            done_tx.send(true).ok();
        });
        let recovery = if signal.is_cancelled() {
            None
        } else {
            tokio::select! {
                r = res_rx => r.ok(),
                () = signal.cancelled() => None,
            }
        };
        match recovery {
            None => {
                self.track_detached_durability(done_rx);
                Some(self.finish(OutcomeKind::AppCancelled, Some(assistant.clone()), false, attempts).await)
            }
            Some(Ok(check)) if check.error_message.is_none() && check.compacted => {
                self.emit_compaction_trigger(CompactionTriggerKind::Emergency, true, None);
                if let Some(messages) = check.messages {
                    self.install_messages(messages);
                }
                lock(&self.0.scratch).pending_emergency_checkpoint = false;
                None
            }
            Some(Ok(check)) => {
                self.emit_compaction_trigger(CompactionTriggerKind::Emergency, false, check.error_message.clone());
                Some(
                    self.finish(
                        OutcomeKind::HostFailed(HostFaultKind::Compaction),
                        Some(assistant.clone()),
                        false,
                        attempts,
                    )
                    .await,
                )
            }
            Some(Err(err)) => {
                self.emit_compaction_trigger(CompactionTriggerKind::Emergency, false, Some(err.0));
                Some(
                    self.finish(
                        OutcomeKind::HostFailed(HostFaultKind::Compaction),
                        Some(assistant.clone()),
                        false,
                        attempts,
                    )
                    .await,
                )
            }
        }
    }

    async fn append_cut_off(
        &self,
        messages: Vec<AgentMessage>,
        final_message: &AssistantMessage,
        attempts: u32,
    ) -> Option<TerminalOutcome> {
        let mut live = self.live_messages();
        live.extend(messages.iter().cloned());
        self.0.agent.set_messages(live);
        lock(&self.0.scratch).pending_durable.extend(messages.clone());
        lock(&self.0.scratch).captured_turn_messages.extend(messages);
        if self.flush_durable().await.is_err() {
            let kind = if self.cancelled() {
                OutcomeKind::AppCancelled
            } else {
                OutcomeKind::HostFailed(lock(&self.0.scratch).host_fault.unwrap_or(HostFaultKind::Session))
            };
            return Some(self.finish(kind, Some(final_message.clone()), false, attempts).await);
        }
        None
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors continueCutOffReply's closure captures")]
    async fn continue_cut_off(
        &self,
        signal: &CancelSignal,
        continuation: u32,
        max_continuations: u32,
        reason: CutOffReason,
        final_message: &AssistantMessage,
        attempts: u32,
        options: &RunOptions,
    ) -> Option<TerminalOutcome> {
        let event = ContinueEvent { continuation, max_continuations, reason };
        match managed(signal, options.callbacks.on_continue(event)).await {
            None => {
                return Some(
                    self.finish(OutcomeKind::AppCancelled, Some(final_message.clone()), false, attempts).await,
                );
            }
            Some(Ok(())) => {}
            Some(Err(error)) => {
                self.report_fault(HarnessFault {
                    source: FaultSource::LifecycleSubscriber,
                    extension_id: None,
                    message: error.0,
                });
                return Some(
                    self.finish(
                        OutcomeKind::HostFailed(HostFaultKind::Lifecycle),
                        Some(final_message.clone()),
                        false,
                        attempts,
                    )
                    .await,
                );
            }
        }
        if self.cancelled() {
            return Some(self.finish(OutcomeKind::AppCancelled, Some(final_message.clone()), false, attempts).await);
        }
        self.append_cut_off(vec![cut_off_continuation_message(self.now())], final_message, attempts).await
    }

    /// `requeueAcceptedMessagesAfterTerminal`: accepted input survives a terminal provider
    /// error and runs next.
    async fn requeue_after_terminal(&self) -> bool {
        let queued: Vec<AgentMessage> = lock(&self.0.queue).iter().map(|q| q.message.clone()).collect();
        if queued.is_empty() || !self.0.agent.has_queued_messages() || self.cancelled() {
            return false;
        }
        self.0.agent.clear_all_queues();
        for message in queued {
            self.0.agent.steer(message);
        }
        lock(&self.0.scratch).last_assistant = None;
        true
    }

    async fn project_queued_user(
        &self,
        projector: &Arc<dyn BeforeQueuedUser>,
        message: &AgentMessage,
    ) -> Result<String, FlushError> {
        let signal = lock(&self.0.managed_signal).clone().unwrap_or_default();
        let (tx, rx) = watch::channel(None);
        let projector = projector.clone();
        let msg = message.clone();
        let sig = signal.clone();
        tokio::spawn(async move {
            let res = projector.project(&msg, &sig).await;
            tx.send(Some(res)).ok();
        });
        let settled = if signal.is_cancelled() {
            None
        } else {
            let mut rx_wait = rx.clone();
            tokio::select! {
                res = rx_wait.wait_for(|v| v.is_some()) => res.ok().and_then(|v| v.clone()),
                () = signal.cancelled() => None,
            }
        };
        let Some(result) = settled else {
            let fp = fingerprint(message);
            lock(&self.0.uncertain_projections).push((fp, rx.clone()));
            lock(&self.0.cancelled_projection_settlements).push(rx);
            self.0.agent.abort();
            return Err(FlushError::Cancelled);
        };
        match result {
            Ok(id) if !id.is_empty() => Ok(id),
            Ok(_) => {
                let err = AgentError::new("Queued user input was not saved in the visible chat.");
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                self.report_journal_error(&err.0, false);
                self.report_fault(HarnessFault {
                    source: FaultSource::Session,
                    extension_id: None,
                    message: err.0.clone(),
                });
                self.0.agent.abort();
                Err(FlushError::Failed(err))
            }
            Err(error) => {
                lock(&self.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                self.report_journal_error(&error.0, false);
                self.report_fault(HarnessFault {
                    source: FaultSource::Session,
                    extension_id: None,
                    message: error.0.clone(),
                });
                self.0.agent.abort();
                Err(FlushError::Failed(error))
            }
        }
    }

    async fn on_event(&self, event: &AgentEvent) -> Result<(), AgentError> {
        let mut durable_flag = false;
        let mut private_failure = false;
        match event {
            AgentEvent::AgentStart => self.advance(PiManagedRunEvent::AgentStarted),
            AgentEvent::TurnStart => lock(&self.0.scratch).turn_index += 1,
            AgentEvent::ToolExecutionStart { .. } => {
                lock(&self.0.scratch).turn_had_tool_execution = true;
            }
            AgentEvent::AgentEnd { .. } => self.advance(PiManagedRunEvent::QueueClosed),
            AgentEvent::MessageEnd { message } => {
                if let AgentMessage::Assistant(assistant) = message {
                    if let Some(pf) = pi_runtime_private_failure(assistant) {
                        private_failure = true;
                        let (fault_kind, fault_source, msg) = match pf {
                            aiden_generation_core::private_failure::PiRuntimePrivateFailure::Policy => (
                                HostFaultKind::Policy,
                                FaultSource::HostProviderHook,
                                "The main-owned provider hook failed.",
                            ),
                            _ => (
                                HostFaultKind::Inference,
                                FaultSource::Inference,
                                "The isolated inference process failed.",
                            ),
                        };
                        lock(&self.0.scratch).host_fault.get_or_insert(fault_kind);
                        lock(&self.0.scratch).last_assistant = Some(assistant.clone());
                        self.report_fault(HarnessFault {
                            source: fault_source,
                            extension_id: None,
                            message: msg.to_owned(),
                        });
                        self.0.agent.abort();
                    } else if lock(&self.0.scratch).host_fault.is_some() {
                        // Do not overwrite host-fault state or journal synthetic run-failure replies.
                    } else {
                        if !matches!(assistant.stop_reason, StopReason::Stop | StopReason::ToolUse) {
                            self.advance(PiManagedRunEvent::QueueClosed);
                        }
                        let mut scratch = lock(&self.0.scratch);
                        scratch.last_assistant = Some(assistant.clone());
                        scratch.run_assistants.push(assistant.clone());
                        drop(scratch);
                        self.record_response_spend(assistant);
                    }
                }
                let suppress_for_fault =
                    lock(&self.0.scratch).host_fault.is_some() && matches!(message, AgentMessage::Assistant(_));
                if !private_failure
                    && !suppress_for_fault
                    && self.0.durability.is_some()
                    && !matches!(message, AgentMessage::System(_))
                {
                    durable_flag = true;
                    let mut visible_id: Option<String> = None;
                    if let AgentMessage::User(_) = message {
                        let print = fingerprint(message);
                        let committed_id = {
                            let queue = lock(&self.0.queue);
                            queue
                                .iter()
                                .find(|q| q.fingerprint == print)
                                .and_then(|q| q.visible_chat_message_id.clone())
                        };
                        visible_id = if let Some(id) = committed_id {
                            Some(id)
                        } else if let Some(projector) = &self.0.extras.before_queued_user {
                            match self.project_queued_user(projector, message).await {
                                Ok(id) => Some(id),
                                Err(FlushError::Cancelled) => {
                                    return Err(AgentError::new("The app cancelled the managed Pi runtime operation."));
                                }
                                Err(FlushError::Failed(err)) => return Err(err),
                            }
                        } else {
                            None
                        };
                        let mut queue = lock(&self.0.queue);
                        if let Some(pos) = queue.iter().position(|q| q.fingerprint == print) {
                            queue.remove(pos);
                        }
                    }
                    {
                        let mut scratch = lock(&self.0.scratch);
                        scratch.pending_durable.push(message.clone());
                        scratch.captured_turn_messages.push(message.clone());
                    }
                    if let Err(err) = self.flush_durable_with_visible_id(visible_id.as_deref()).await {
                        return Err(match err {
                            FlushError::Cancelled => {
                                AgentError::new("The app cancelled the managed Pi runtime operation.")
                            }
                            FlushError::Failed(e) => e,
                        });
                    }
                }
            }
            _ => {}
        }
        if let Some(projected) = project_agent_event(event) {
            self.emit_runtime_event(PiRuntimeEventPayload::AgentEvent {
                event: projected,
                durable: self.0.durability.is_some() && durable_flag && !private_failure,
            });
        }
        Ok(())
    }

    fn record_response_spend(&self, assistant: &AssistantMessage) {
        let Some(accounting) = &self.0.accounting else { return };
        let spend = ResponseSpend {
            owner: accounting.owner.clone(),
            provider_id: assistant.provider.clone(),
            model: assistant.model.clone(),
            cost_usd: assistant.usage.cost.total,
            dispatch_id: self.0.ids.uuid(),
            at: self.now(),
        };
        if let Err(error) = accounting.spending.record_response(&spend) {
            self.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: error.0 });
        }
    }

    async fn prepare_effect(&self, call: &BeforeToolCallContext<'_>, signal: &CancelSignal) -> Result<(), String> {
        self.flush_durable().await.map_err(|e| match e {
            FlushError::Cancelled => "The app cancelled the model operation.".to_owned(),
            FlushError::Failed(error) => error.0,
        })?;
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some(durability) = &self.0.durability else { return Ok(()) };
        let (operation_id, run_id, ordinal) = {
            let mut scratch = lock(&self.0.scratch);
            let ord = scratch.next_effect_ordinal;
            scratch.next_effect_ordinal += 1;
            (scratch.operation_id.clone(), scratch.run_id.clone(), ord)
        };
        let Some(operation_id) = operation_id else { return Ok(()) };
        let replay = match call.context.tool(&call.tool_call.name).and_then(|t| t.replay()) {
            Some(aiden_tools::seam::ReplayPolicy::Safe) => Replay::Safe,
            _ => Replay::Never,
        };
        let effect_id = self.0.ids.uuid();
        let operation = StartOperation {
            operation_id: operation_id.clone(),
            run_id: run_id.clone(),
            session_id: durability.session.session_id(),
            chat_id: binding.chat_id.clone(),
            lane: Lane::of(self.0.extras.runtime_identity.as_ref()),
            contribution_revision: 0,
        };
        binding
            .store
            .prepare_effect(&PrepareEffect {
                operation,
                effect_id: effect_id.clone(),
                turn_id: format!("turn-{ordinal}"),
                tool_call_id: call.tool_call.id.clone(),
                tool_name: call.tool_call.name.clone(),
                replay,
                arguments: Value::Object(call.args.clone()),
            })
            .map_err(|e| e.to_string())?;
        let owner = EffectOwner { effect_id, operation_id, run_id, chat_id: binding.chat_id.clone() };
        if signal.is_cancelled() || self.cancelled() {
            binding.store.cancel_before_dispatch(&owner).ok();
            return Err("The tool operation was cancelled.".to_owned());
        }
        binding.store.mark_dispatch_started(&owner).map_err(|e| e.to_string())?;
        lock(&self.0.scratch).effects.insert(call.tool_call.id.clone(), (owner, replay, true));
        Ok(())
    }

    fn finish_effect(&self, call: &AfterToolCallContext<'_>) -> Result<(), String> {
        let Some(binding) = self.0.durability.as_ref().and_then(|d| d.effects.as_ref()) else { return Ok(()) };
        let Some((owner, _replay, _started)) = lock(&self.0.scratch).effects.remove(&call.tool_call.id) else {
            return Ok(());
        };
        let (state, label) = if call.is_error {
            (EffectState::RemoteError, "remote_error")
        } else {
            (EffectState::Completed, "completed")
        };
        let result =
            binding.store.finish_effect(&owner, state, &terminal_digest(label)).map(drop).map_err(|e| e.to_string());
        if call.tool_call.name == "run_command" {
            let session_id = self.0.durability.as_ref().map(|d| d.session.session_id()).unwrap_or_default();
            let scope = crate::verification::verification_run_scope(&owner.run_id, &session_id);
            let evidence_text: String = call
                .result
                .content
                .iter()
                .filter_map(|part| match part {
                    aiden_pi_ai::Content::Text(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let snapshot = crate::verification::verification_snapshot(evidence_text.as_bytes());
            drop(binding.store.verification().record(
                &binding.chat_id,
                &scope,
                crate::verification::HostVerificationInput {
                    check_id: crate::verification::verification_identity("check", &owner.effect_id),
                    run_id: crate::verification::verification_identity("run", &owner.run_id),
                    turn_id: crate::verification::verification_identity("turn", &owner.operation_id),
                    artifact_id: crate::verification::verification_identity("artifact", &owner.effect_id),
                    kind: crate::verification::VerificationKind::ToolExecution,
                    snapshot,
                    result: if call.is_error {
                        crate::verification::VerificationResult::Failed
                    } else {
                        crate::verification::VerificationResult::Passed
                    },
                    evidence: Some(evidence_text),
                    cancelled: false,
                },
            ));
        }
        result
    }
}

fn project_agent_event(event: &AgentEvent) -> Option<PiRuntimeAgentEvent> {
    match event {
        AgentEvent::AgentStart => Some(PiRuntimeAgentEvent::AgentStart),
        AgentEvent::AgentEnd { .. } => Some(PiRuntimeAgentEvent::AgentEnd),
        AgentEvent::TurnStart => Some(PiRuntimeAgentEvent::TurnStart),
        AgentEvent::TurnEnd { message, tool_results } => Some(PiRuntimeAgentEvent::TurnEnd {
            message_role: message.role().to_owned(),
            tool_result_count: tool_results.len(),
        }),
        AgentEvent::MessageStart { message } => Some(PiRuntimeAgentEvent::MessageStart {
            message_role: message.role().to_owned(),
            stop_reason: message.as_assistant().map(|a| a.stop_reason.as_str().to_owned()),
        }),
        AgentEvent::MessageUpdate { assistant_message_event, .. } => {
            use aiden_pi_ai::AssistantMessageEvent as Ame;
            let (content_index, delta, reason) = match assistant_message_event {
                Ame::TextStart { content_index }
                | Ame::ThinkingStart { content_index }
                | Ame::ToolcallStart { content_index, .. }
                | Ame::TextEnd { content_index, .. }
                | Ame::ThinkingEnd { content_index, .. }
                | Ame::ThinkingDelta { content_index, .. }
                | Ame::ToolcallDelta { content_index, .. }
                | Ame::ToolcallEnd { content_index, .. } => (Some(*content_index as f64), None, None),
                Ame::TextDelta { content_index, delta } => (Some(*content_index as f64), Some(delta.clone()), None),
                Ame::Done { reason, .. } | Ame::Error { reason, .. } => (None, None, Some(reason.as_str().to_owned())),
                Ame::Start => (None, None, None),
            };
            Some(PiRuntimeAgentEvent::MessageUpdate {
                update: assistant_message_event.kind().to_owned(),
                content_index,
                delta,
                reason,
            })
        }
        AgentEvent::MessageEnd { message } => Some(PiRuntimeAgentEvent::MessageEnd {
            message_role: message.role().to_owned(),
            stop_reason: message.as_assistant().map(|a| a.stop_reason.as_str().to_owned()),
        }),
        AgentEvent::ToolExecutionStart { tool_call_id, tool_name, .. } => {
            Some(PiRuntimeAgentEvent::ToolExecutionStart {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
            })
        }
        AgentEvent::ToolExecutionUpdate { tool_call_id, tool_name, .. } => {
            Some(PiRuntimeAgentEvent::ToolExecutionUpdate {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
            })
        }
        AgentEvent::ToolExecutionEnd { tool_call_id, tool_name, is_error, .. } => {
            Some(PiRuntimeAgentEvent::ToolExecutionEnd {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                is_error: *is_error,
            })
        }
    }
}

struct HarnessListener(Weak<Inner>);

#[async_trait]
impl AgentListener for HarnessListener {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if let Some(inner) = self.0.upgrade() {
            RuntimeHarness(inner).on_event(event).await?;
        }
        Ok(())
    }
}

struct HarnessHooks(Weak<Inner>);

impl HarnessHooks {
    fn harness(&self) -> Result<RuntimeHarness, AgentError> {
        self.0.upgrade().map(RuntimeHarness).ok_or_else(|| AgentError::new("The Pi runtime harness was dropped."))
    }
}

#[async_trait]
impl AgentHooks for HarnessHooks {
    async fn convert_to_llm(&self, messages: &[AgentMessage]) -> Result<Vec<Message>, AgentError> {
        Ok(convert_to_llm(messages))
    }

    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        let harness = self.harness()?;
        let leading_system = messages.first().filter(|m| matches!(m, AgentMessage::System(_))).cloned();
        let preserve_system = |mut next: Vec<AgentMessage>| {
            if let Some(sys) = &leading_system
                && !matches!(next.first(), Some(AgentMessage::System(_)))
            {
                next.insert(0, sys.clone());
            }
            next
        };
        let mut current = messages;
        for extension in &harness.0.extensions {
            if !extension.has_transform_context() {
                continue;
            }
            match extension.transform_context(current.clone(), signal).await {
                Ok(next) => current = next,
                Err(error) => {
                    *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&harness.0.scratch).policy_fault = true;
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionContext,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    return Err(AgentError::new("A Pi runtime context extension failed."));
                }
            }
        }
        let transformed = match harness.0.host.transform_context(current, signal).await {
            Ok(msgs) => preserve_system(msgs),
            Err(error) => {
                *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                lock(&harness.0.scratch).policy_fault = true;
                harness.report_fault(HarnessFault {
                    source: FaultSource::HostContext,
                    extension_id: None,
                    message: error.0,
                });
                return Err(AgentError::new("The host context policy failed."));
            }
        };
        if let Some(transform) = &harness.0.extras.context_transform {
            let result = transform.transform(&transformed);
            let emergency = transform.take_last_emergency_projection();
            if !emergency.is_none() {
                *lock(&harness.0.last_emergency_projection) = emergency.clone();
                if emergency.requires_durable_checkpoint() {
                    lock(&harness.0.scratch).pending_emergency_checkpoint = true;
                }
            }
            return Ok(preserve_system(result));
        }
        Ok(transformed)
    }

    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let harness = self.harness()?;
        // pi hands every hook the same `args` object, so a rewrite (a PreToolUse hook's
        // `updatedInput`) is what the later hooks, the effect journal and the tool see.
        let mut rewritten: Option<aiden_json::Object> = None;
        match harness.0.host.before_tool_call(call, signal).await {
            Ok(Some(result)) if result.block => return Ok(Some(result)),
            Ok(Some(result)) => rewritten = result.args,
            Ok(None) => {}
            Err(error) => {
                harness.report_fault(HarnessFault {
                    source: FaultSource::HostToolCall,
                    extension_id: None,
                    message: error.0,
                });
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                lock(&harness.0.scratch).policy_fault = true;
                harness.0.agent.abort();
                return Ok(Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(HOST_PREPARE_FAILED.to_owned()),
                    terminate: true,
                    args: None,
                }));
            }
        }
        for extension in &harness.0.extensions {
            let call = match rewritten.as_ref() {
                Some(args) => BeforeToolCallContext { args, ..call },
                None => call,
            };
            match extension.before_tool_call(call).await {
                Ok(Some(result)) if result.block => return Ok(Some(result)),
                Ok(Some(result)) => {
                    if let Some(args) = result.args {
                        rewritten = Some(args);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionToolCall,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    harness.0.agent.abort();
                    return Ok(Some(BeforeToolCallResult {
                        block: true,
                        reason: Some(HOST_PREPARE_FAILED.to_owned()),
                        terminate: true,
                        args: None,
                    }));
                }
            }
        }
        let call = match rewritten.as_ref() {
            Some(args) => BeforeToolCallContext { args, ..call },
            None => call,
        };
        if let Err(err) = harness.prepare_effect(&call, signal).await {
            // A Stop that won the journal race is a cancellation, not a session fault.
            if !harness.cancelled() {
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
                harness.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: err });
            }
            harness.0.agent.abort();
            return Ok(Some(BeforeToolCallResult {
                block: true,
                reason: Some(EFFECT_PREPARE_FAILED.to_owned()),
                terminate: true,
                args: None,
            }));
        }
        lock(&harness.0.active_parents).insert(
            call.tool_call.id.clone(),
            Arc::new(ActiveParent {
                gate: tokio::sync::Mutex::new(()),
                state: Mutex::new(ParentNestedState {
                    next_seq: 0,
                    retained_bytes: 0,
                    complete: true,
                    terminated: false,
                    host_failed: false,
                    calls: Vec::new(),
                    assistant_message: call.assistant_message.clone(),
                    context_messages: call.context.messages.clone(),
                }),
            }),
        );
        Ok(rewritten.map(BeforeToolCallResult::rewrite))
    }

    async fn after_tool_call(
        &self,
        call: AfterToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        let harness = self.harness()?;
        let parent_nested = lock(&harness.0.active_parents).remove(&call.tool_call.id);
        let nested_summary = parent_nested.and_then(|parent| {
            let st = lock(&parent.state);
            if st.calls.is_empty() && !st.host_failed && !st.terminated {
                None
            } else {
                Some((
                    NestedCallsSummary { calls: st.calls.clone(), complete: st.complete },
                    st.terminated,
                    st.host_failed,
                ))
            }
        });
        if let Some((_, _, true)) = &nested_summary {
            lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
            harness.0.agent.abort();
            return Ok(Some(AfterToolCallResult {
                content: Some(vec![Content::text(EFFECT_FINISH_FAILED)]),
                details: Some(aiden_json::json!({})),
                is_error: Some(true),
                terminate: Some(true),
                ..AfterToolCallResult::default()
            }));
        }
        if let Err(err) = harness.finish_effect(&call) {
            lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Session);
            harness.report_fault(HarnessFault { source: FaultSource::Session, extension_id: None, message: err });
            harness.0.agent.abort();
            return Ok(Some(AfterToolCallResult {
                content: Some(vec![Content::text(EFFECT_FINISH_FAILED)]),
                details: Some(aiden_json::json!({})),
                is_error: Some(true),
                terminate: Some(true),
                ..AfterToolCallResult::default()
            }));
        }
        let mut patch = harness.0.host.after_tool_call(call, signal).await?;
        for extension in &harness.0.extensions {
            match extension.after_tool_call(call).await {
                Ok(Some(next)) => patch = Some(next),
                Ok(None) => {}
                Err(error) => {
                    *lock(&harness.0.policy_fault_msg) = Some(error.0.clone());
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&harness.0.scratch).policy_fault = true;
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionAfterTool,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    harness.0.agent.abort();
                    return Ok(Some(AfterToolCallResult {
                        content: Some(vec![Content::text("The host could not safely finalize this tool result.")]),
                        details: Some(aiden_json::json!({})),
                        is_error: Some(true),
                        terminate: Some(true),
                        ..AfterToolCallResult::default()
                    }));
                }
            }
        }
        if let Some((summary, terminated, _)) = nested_summary {
            let mut next_patch = patch.unwrap_or_default();
            let mut details_obj = next_patch
                .details
                .as_ref()
                .or(call.result.details.as_ref())
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if !summary.calls.is_empty() {
                details_obj.insert("nestedCalls", summary.to_value());
            }
            next_patch.details = Some(Value::Object(details_obj));
            if terminated {
                next_patch.terminate = Some(true);
            }
            patch = Some(next_patch);
        }
        Ok(patch)
    }

    async fn finish_turn(&self, turn: &CompletedTurn, signal: &CancelSignal) -> Result<Option<TurnAction>, AgentError> {
        let harness = self.harness()?;
        let host = harness.0.host.finish_turn(turn, signal).await?;
        if matches!(turn.message.stop_reason, StopReason::Error | StopReason::Aborted) {
            return Ok(host);
        }
        let mut end = false;
        for extension in &harness.0.extensions {
            match extension.finish_turn(turn).await {
                Ok(Some(TurnAction::End)) => end = true,
                Ok(_) => {}
                Err(error) => {
                    harness.report_fault(HarnessFault {
                        source: FaultSource::ExtensionFinishTurn,
                        extension_id: Some(extension.id().to_owned()),
                        message: error.0,
                    });
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                    lock(&harness.0.scratch).policy_fault = true;
                    harness.0.agent.abort();
                    return Err(AgentError::new(EXTENSION_TURN_FAULT));
                }
            }
        }
        if harness.0.spending_limit_reached.as_ref().is_some_and(|reached| reached()) {
            lock(&harness.0.scratch).stopped_at_spending_limit = true;
            return Ok(Some(TurnAction::End));
        }
        Ok(if end { Some(TurnAction::End) } else { host })
    }

    async fn prepare_request(
        &self,
        request: &RequestSnapshot,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let harness = self.harness()?;
        let mut update = harness.0.host.prepare_request(request, signal).await?.unwrap_or_default();
        let mut context = update.context.take().unwrap_or_else(|| request.context.clone());
        context.tools = harness.0.side_by_side.apply(&context.tools);
        update.context = Some(context);
        Ok(Some(update))
    }

    async fn prepare_next_turn(
        &self,
        turn: &CompletedTurn,
        signal: &CancelSignal,
    ) -> Result<Option<TurnUpdate>, AgentError> {
        let harness = self.harness()?;
        if let Some(fault) = lock(&harness.0.scratch).host_fault {
            harness.0.agent.abort();
            return Err(AgentError::new(format!("host fault: {fault:?}")));
        }
        if lock(&harness.0.scratch).policy_fault {
            harness.0.agent.abort();
            return Err(AgentError::new("The active Pi runtime policy failed before the next model turn."));
        }
        let mut update = match harness.0.host.prepare_next_turn(turn, signal).await {
            Ok(update) => update,
            Err(error) => {
                if let Some((explicit_kind, msg)) = parse_explicit_host_fault(&error) {
                    lock(&harness.0.scratch).host_fault.get_or_insert(explicit_kind);
                    harness.report_fault(HarnessFault {
                        source: FaultSource::HostPrepareTurn,
                        extension_id: None,
                        message: msg.to_owned(),
                    });
                    harness.0.agent.abort();
                    return Err(explicit_host_fault_error(
                        explicit_kind,
                        "The host could not safely prepare the next model turn.",
                    ));
                }
                if harness.cancelled() {
                    harness.0.agent.abort();
                    return Err(AgentError::new("The app cancelled the managed Pi runtime operation."));
                }
                lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                harness.report_fault(HarnessFault {
                    source: FaultSource::HostPrepareTurn,
                    extension_id: None,
                    message: error.0,
                });
                harness.0.agent.abort();
                return Err(AgentError::new("The host could not safely prepare the next model turn."));
            }
        };
        if let Some(next_ctx) = update.as_ref().and_then(|u| u.context.as_ref()) {
            harness.0.agent.set_messages(next_ctx.messages.clone());
            harness.0.agent.set_tools(next_ctx.tools.clone());
            if let Some(opts) = lock(&harness.0.context_projection_options).as_mut() {
                let sys: Vec<Message> = next_ctx
                    .messages
                    .iter()
                    .filter_map(|m| match m {
                        AgentMessage::System(s) => Some(Message::System(s.clone())),
                        _ => None,
                    })
                    .collect();
                opts.system_prompt = current_system_message(&sys).as_ref().map(system_message_text).unwrap_or_default();
                opts.tools = next_ctx.tools.clone();
            }
            if !harness.0.extras.durable_sections.is_empty() {
                let added = new_durable_section_messages(
                    &turn.context.messages,
                    &next_ctx.messages,
                    &harness.0.extras.durable_sections,
                );
                if !added.is_empty() {
                    let mut scratch = lock(&harness.0.scratch);
                    scratch.pending_durable.extend(added.clone());
                    scratch.captured_turn_messages.extend(added);
                }
            }
        }
        match harness.flush_durable().await {
            Ok(()) => {}
            Err(FlushError::Cancelled) => return Err(AgentError::new("The app cancelled the model operation.")),
            Err(FlushError::Failed(error)) => return Err(error),
        }
        let proj_opts_opt = lock(&harness.0.context_projection_options).clone();
        if let Some(durability) = &harness.0.durability
            && let Some(proj_opts) = proj_opts_opt
        {
            let mut projected_messages = update
                .as_ref()
                .and_then(|u| u.context.as_ref())
                .map_or_else(|| turn.context.messages.clone(), |c| c.messages.clone());
            let queued_msgs: Vec<AgentMessage> = lock(&harness.0.queue).iter().map(|q| q.message.clone()).collect();
            projected_messages.extend(queued_msgs);
            let projection = project_next_context_usage(&projected_messages, &proj_opts);
            harness.emit_context_projection(&projection);
            let managed_sig = lock(&harness.0.managed_signal).clone();
            let (done_tx, done_rx) = watch::channel(false);
            let (res_tx, res_rx) = tokio::sync::oneshot::channel();
            let compaction = durability.compaction.clone();
            let live_clone = projected_messages.clone();
            let ctx_tokens = projection.context_tokens;
            let comp_hist = projection.compressible_history_messages;
            let should_c = projection.should_compact;
            tokio::spawn(async move {
                let res = compaction
                    .check_projected_pressure(&live_clone, Some(ctx_tokens), Some(comp_hist), Some(should_c))
                    .await;
                res_tx.send(res).ok();
                done_tx.send(true).ok();
            });
            let checked = match &managed_sig {
                Some(sig) if sig.is_cancelled() => None,
                Some(sig) => tokio::select! {
                    r = res_rx => r.ok(),
                    () = sig.cancelled() => None,
                },
                None => res_rx.await.ok(),
            };
            match checked {
                None => {
                    harness.track_detached_durability(done_rx);
                    harness.0.agent.abort();
                    return Err(AgentError::new("The app cancelled the managed Pi runtime operation."));
                }
                Some(Ok(check)) => {
                    harness.emit_compaction_trigger(
                        CompactionTriggerKind::BetweenTurns,
                        check.compacted,
                        check.error_message.clone(),
                    );
                    if harness.cancelled() {
                        harness.0.agent.abort();
                        return Ok(update);
                    }
                    match check.failure_code {
                        Some(CompactionFailure::SessionFailed) => {
                            let policy = lock(&harness.0.scratch).policy_fault;
                            lock(&harness.0.scratch).host_fault.get_or_insert(if policy {
                                HostFaultKind::Policy
                            } else {
                                HostFaultKind::Session
                            });
                            harness.0.agent.abort();
                            return Ok(update);
                        }
                        Some(CompactionFailure::HostInference) => {
                            lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Inference);
                            harness.0.agent.abort();
                            return Ok(update);
                        }
                        Some(CompactionFailure::HostPolicy) => {
                            lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Policy);
                            harness.0.agent.abort();
                            return Ok(update);
                        }
                        _ => {}
                    }
                    if check.compacted
                        && let Some(messages) = check.messages
                    {
                        let base_msgs = update
                            .as_ref()
                            .and_then(|u| u.context.as_ref())
                            .map_or_else(|| turn.context.messages.clone(), |c| c.messages.clone());
                        let leading: Vec<AgentMessage> =
                            base_msgs.iter().take_while(|m| matches!(m, AgentMessage::System(_))).cloned().collect();
                        let next_msgs = if leading.is_empty() {
                            messages
                        } else {
                            let mut out = leading;
                            out.extend(messages.into_iter().skip_while(|m| matches!(m, AgentMessage::System(_))));
                            out
                        };
                        harness.0.agent.set_messages(next_msgs.clone());
                        lock(&harness.0.scratch).pending_emergency_checkpoint = false;
                        let refreshed = project_next_context_usage(&next_msgs, &proj_opts);
                        harness.emit_context_projection(&refreshed);
                        let tools = update
                            .as_ref()
                            .and_then(|u| u.context.as_ref())
                            .map_or_else(|| turn.context.tools.clone(), |c| c.tools.clone());
                        let next_ctx = AgentContext { messages: next_msgs, tools };
                        let mut next_update = update.take().unwrap_or_default();
                        next_update.context = Some(next_ctx);
                        update = Some(next_update);
                    }
                }
                Some(Err(error)) => {
                    harness.emit_compaction_trigger(CompactionTriggerKind::BetweenTurns, false, Some(error.0.clone()));
                    lock(&harness.0.scratch).host_fault.get_or_insert(HostFaultKind::Compaction);
                    harness.report_fault(HarnessFault {
                        source: FaultSource::Compaction,
                        extension_id: None,
                        message: error.0,
                    });
                    harness.0.agent.abort();
                    return Err(AgentError::new("The durable Pi turn could not be prepared."));
                }
            }
        }
        Ok(update)
    }
}
