//! The ports the managed runtime is wired through: the model runtime (implemented by the
//! apps), the compaction coordinator (implemented by `aiden-compaction`) and built-in
//! extensions.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_json::Value;
use aiden_pi_ai::{AssistantMessage, Message, Model};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, AgentError, AgentEvent, AgentMessage, AgentTool, AssistantEventStream,
    BeforeToolCallContext, BeforeToolCallResult, CancelSignal, CompletedTurn, StreamFn, StreamRequest, TurnAction,
};

use crate::harness_contributions::RuntimeResourceSnapshot;
use crate::session::ContextEntryProjectors;

/// One non-streaming request (compaction summaries).
#[derive(Debug, Clone)]
pub struct CompletionRequest {
    /// Model.
    pub model: Model,
    /// System prompt.
    pub system_prompt: String,
    /// Messages.
    pub messages: Vec<Message>,
    /// Output cap.
    pub max_tokens: f64,
    /// Sampling temperature (`SimpleStreamOptions.temperature`); `None` sends the provider's
    /// default. The approval judge asks for 0 so its verdict is repeatable.
    pub temperature: Option<f64>,
    /// Thinking level, `None` for off.
    pub reasoning: Option<String>,
    /// Cancellation.
    pub signal: CancelSignal,
}

/// The model runtime the apps provide (providers, auth, transports).
#[async_trait]
pub trait ModelRuntimePort: Send + Sync {
    /// The stream the agent loop uses.
    fn stream_fn(&self) -> Arc<dyn StreamFn>;
    /// One complete response (`completeSimple`).
    async fn complete(&self, request: CompletionRequest) -> Result<AssistantMessage, AgentError>;

    /// `completeSimple(model, context, { sessionId, cacheRetention })`: a compaction summary's own
    /// request identity and cache retention. Defaults to [`ModelRuntimePort::complete`], which
    /// ignores both.
    async fn complete_with_identity(
        &self,
        request: CompletionRequest,
        _session_id: Option<String>,
        _cache_retention: Option<aiden_pi_ai::CacheRetention>,
    ) -> Result<AssistantMessage, AgentError> {
        self.complete(request).await
    }

    /// `completeSimple(model, continuation.context, continuation.options)` for a side call sent
    /// as the continuation of a recorded request ([`crate::side_call_prefix`]): `messages` is the
    /// whole normalized request (system head and tool declarations included), sent as is. The
    /// default streams it through [`ModelRuntimePort::stream_fn`] and returns the final reply (a
    /// provider error is the error reply, as `completeSimple` resolves it); a runtime that honours
    /// the options' cache retention and output cap overrides it.
    async fn complete_continuation(&self, request: ContinuationRequest) -> Result<AssistantMessage, AgentError> {
        complete_continuation_via_stream(self.stream_fn().as_ref(), request).await
    }
}

/// One continuation request ([`ModelRuntimePort::complete_continuation`]).
#[derive(Debug, Clone)]
pub struct ContinuationRequest {
    /// Model.
    pub model: Model,
    /// The whole request: the recorded prefix, its reply and the appended messages.
    pub messages: Vec<Message>,
    /// The replayed options (`cacheRetention: "short"`, `disableContinuation: true`).
    pub options: crate::side_call_prefix::SideCallContinuationRequestOptions,
    /// Cancellation.
    pub signal: CancelSignal,
}

/// The default [`ModelRuntimePort::complete_continuation`]: one streamed request, folded to its
/// final reply.
pub async fn complete_continuation_via_stream(
    stream: &dyn StreamFn,
    request: ContinuationRequest,
) -> Result<AssistantMessage, AgentError> {
    use futures_util::StreamExt as _;
    let mut events = stream
        .stream(StreamRequest {
            model: request.model,
            messages: request.messages,
            reasoning: request.options.stream.reasoning,
            api_key: request.options.stream.api_key,
            session_id: request.options.stream.session_id,
            cache_retention: request.options.stream.cache_retention,
            disable_continuation: request.options.disable_continuation,
            tool_choice: request.options.stream.tool_choice,
            signal: request.signal,
        })
        .await?;
    while let Some(event) = events.next().await {
        match event {
            aiden_pi_ai::AssistantMessageEvent::Done { message, .. } => return Ok(message),
            aiden_pi_ai::AssistantMessageEvent::Error { error, .. } => return Ok(error),
            _ => {}
        }
    }
    Err(AgentError::new("The model returned no response."))
}

/// `PiCompactionCheckResult.failureCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompactionFailure {
    /// `context-overflow`.
    ContextOverflow,
    /// `retry-exhausted`.
    RetryExhausted,
    /// `compaction-failed`.
    CompactionFailed,
    /// `host-inference`.
    HostInference,
    /// `host-policy`.
    HostPolicy,
    /// `session-failed`.
    SessionFailed,
    /// `unsafe-rollback`.
    UnsafeRollback,
}

/// `PiCompactionCheckResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompactionCheck {
    /// A summary was appended.
    pub compacted: bool,
    /// Retry the request.
    pub should_retry: bool,
    /// The retry sends fewer inline images, after the provider refused them.
    pub media_recovery: bool,
    /// The attempt the retry starts.
    pub retry_attempt: Option<u32>,
    /// Attempt limit.
    pub max_attempts: Option<u32>,
    /// Wait before the retry.
    pub retry_delay_ms: Option<f64>,
    /// Replacement live context.
    pub messages: Option<Vec<AgentMessage>>,
    /// Why recovery failed.
    pub failure_code: Option<CompactionFailure>,
    /// The final assistant was removed from the branch.
    pub assistant_abandoned: bool,
    /// The user-facing failure text.
    pub error_message: Option<String>,
}

/// The compaction coordinator as the harness sees it.
#[async_trait]
pub trait CompactionPort: Send + Sync {
    /// `beginPrompt()`: a new prompt resets overflow and retry state.
    fn begin_prompt(&self);
    /// `mediaLimits`: the limits this coordinator tightens after a media rejection, for the
    /// projection of the requests it recovers.
    fn media_limits(&self) -> Option<crate::media::MediaLimitsResolver> {
        None
    }
    /// `prepareForPrompt(live)`: repair before a new prompt.
    async fn prepare_for_prompt(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError>;
    /// `check(assistant, { liveMessages })`.
    async fn check(&self, assistant: &AssistantMessage, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError>;
    /// `checkContextPressure(projected)`.
    async fn check_context_pressure(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError>;
    /// `abort()`: cancel any in-flight summary request. Best effort; never waits.
    fn abort(&self) {}
    /// `compactEmergency(localOnly)`: force the deterministic local projection. The default
    /// coordinator (none wired) reports "nothing to compact".
    async fn compact_emergency(&self, _local_only: bool) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }
    /// `checkProjectedPressure(live, contextTokens, compressibleHistoryMessages, shouldCompact)`:
    /// preflight pressure with an optional provider usage or projection estimate.
    async fn check_projected_pressure(
        &self,
        live: &[AgentMessage],
        _context_tokens: Option<f64>,
        _compressible_history_messages: Option<usize>,
        _should_compact: Option<bool>,
    ) -> Result<CompactionCheck, AgentError> {
        self.check_context_pressure(live).await
    }
}

/// Curated provider request options visible to `beforeProviderRequest` hooks. Never includes
/// `apiKey` or cancellation `signal`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRequestOptions {
    /// Transport override (`sse`, `websocket`, `websocket-cached`, `auto`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// Cache retention override (`none`, `short`, `long`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_retention: Option<String>,
    /// Request timeout in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<f64>,
    /// Max retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<f64>,
    /// Max retry delay in ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retry_delay_ms: Option<f64>,
    /// Public request headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    /// Arbitrary request metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, Value>>,
}

/// Curated context passed to `RuntimeExtension::before_provider_request`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRequestContext {
    /// Immutable model projection.
    pub model: Model,
    /// Session id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Curated options.
    pub options: ProviderRequestOptions,
}

/// Patch returned by `RuntimeExtension::before_provider_request`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderRequestPatch {
    /// Transport override.
    pub transport: Option<String>,
    /// Cache retention override.
    pub cache_retention: Option<String>,
    /// Timeout override.
    pub timeout_ms: Option<f64>,
    /// Max retries override.
    pub max_retries: Option<f64>,
    /// Max retry delay override.
    pub max_retry_delay_ms: Option<f64>,
    /// Header patch: `Some(None)` clears headers; `Some(Some(map))` sets/removes (`None` deletes).
    pub headers: Option<Option<BTreeMap<String, Option<String>>>>,
    /// Metadata patch: `Some(None)` clears metadata; `Some(Some(map))` sets/removes (`None` deletes).
    pub metadata: Option<Option<BTreeMap<String, Option<Value>>>>,
}

/// Context passed to `RuntimeExtension::before_provider_payload`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderPayloadContext {
    /// Immutable model projection.
    pub model: Model,
    /// Snapshot of the payload before this hook.
    pub payload: Value,
}

/// Sanitized provider HTTP response snapshot (`status` + public allowlisted headers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResponseSnapshot {
    /// HTTP status code.
    pub status: u16,
    /// Allowlisted public headers.
    pub headers: BTreeMap<String, String>,
}

/// Context passed to `RuntimeExtension::after_provider_response`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderResponseContext {
    /// Immutable model projection.
    pub model: Model,
    /// Sanitized response.
    pub response: ProviderResponseSnapshot,
}

/// Async payload hook callback (`onPayload(payload, model) -> Option<Value>`).
pub type ProviderPayloadCallback =
    Arc<dyn Fn(Value, Model) -> Pin<Box<dyn Future<Output = Result<Option<Value>, AgentError>> + Send>> + Send + Sync>;

/// Async response hook callback (`onResponse(response, model)`).
pub type ProviderResponseCallback = Arc<
    dyn Fn(ProviderResponseSnapshot, Model) -> Pin<Box<dyn Future<Output = Result<(), AgentError>> + Send>>
        + Send
        + Sync,
>;

/// A provider stream that receives curated [`ProviderRequestOptions`] and composed payload/response
/// callbacks (`streamFn` with Pi's `SimpleStreamOptions`).
#[async_trait]
pub trait ProviderHookStream: Send + Sync {
    /// Start one response with the patched options and composed payload/response hooks.
    async fn stream_with_hooks(
        &self,
        request: StreamRequest,
        options: ProviderRequestOptions,
        on_payload: Option<ProviderPayloadCallback>,
        on_response: Option<ProviderResponseCallback>,
    ) -> Result<AssistantEventStream, AgentError>;
}

/// A built-in runtime extension (the TS `PiAgentRuntimeExtension` hooks). Third-party
/// extensions are not loaded.
#[async_trait]
pub trait RuntimeExtension: Send + Sync {
    /// Stable id (`^[a-z][a-z0-9._-]{0,63}$`).
    fn id(&self) -> &str;
    /// Static cache-stable system prompt contribution snapshotted when the harness is created.
    fn system_prompt(&self) -> Option<String> {
        None
    }
    /// Volatile per-turn prompt data appended after every cache-stable prompt/resource block.
    fn volatile_system_prompt(&self) -> Option<String> {
        None
    }
    /// What this extension says about the turn's own prompt, journaled right after it with the
    /// other turn notes so the cached prefix never changes. Read once, only for a turn with a prompt.
    async fn turn_note(&self) -> Option<String> {
        None
    }
    /// Pi-native tools contributed to this runtime.
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        Vec::new()
    }
    /// Pi-compatible skills and prompt templates snapshotted with the runtime.
    fn resources(&self) -> RuntimeResourceSnapshot {
        RuntimeResourceSnapshot::default()
    }
    /// Custom durable entry projectors keyed by `customType` (never `aiden.*`).
    fn entry_projectors(&self) -> ContextEntryProjectors {
        ContextEntryProjectors::new()
    }
    /// True when [`Self::transform_context`] is active.
    fn has_transform_context(&self) -> bool {
        false
    }
    /// `transformContext`: active context hook run before the host's context transform.
    async fn transform_context(
        &self,
        messages: Vec<AgentMessage>,
        _signal: &CancelSignal,
    ) -> Result<Vec<AgentMessage>, AgentError> {
        Ok(messages)
    }
    /// `finishTurn`: only an `End` vote counts. Never called after an error or abort.
    async fn finish_turn(&self, _turn: &CompletedTurn) -> Result<Option<TurnAction>, AgentError> {
        Ok(None)
    }
    /// `beforeToolCall`, after the host's.
    async fn before_tool_call(
        &self,
        _call: BeforeToolCallContext<'_>,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        Ok(None)
    }
    /// `afterToolCall`, after the host's.
    async fn after_tool_call(
        &self,
        _call: AfterToolCallContext<'_>,
    ) -> Result<Option<AfterToolCallResult>, AgentError> {
        Ok(None)
    }
    /// True when [`Self::before_provider_request`] is active.
    fn has_before_provider_request(&self) -> bool {
        false
    }
    /// `beforeProviderRequest`: active provider request hook.
    async fn before_provider_request(
        &self,
        _context: ProviderRequestContext,
        _signal: &CancelSignal,
    ) -> Result<Option<ProviderRequestPatch>, AgentError> {
        Ok(None)
    }
    /// True when [`Self::before_provider_payload`] is active.
    fn has_before_provider_payload(&self) -> bool {
        false
    }
    /// `beforeProviderPayload`: active provider payload hook.
    async fn before_provider_payload(
        &self,
        _context: ProviderPayloadContext,
        _signal: &CancelSignal,
    ) -> Result<Option<Value>, AgentError> {
        Ok(None)
    }
    /// True when [`Self::after_provider_response`] is active.
    fn has_after_provider_response(&self) -> bool {
        false
    }
    /// `afterProviderResponse`: passive provider response observer.
    async fn after_provider_response(
        &self,
        _context: ProviderResponseContext,
        _signal: CancelSignal,
    ) -> Result<(), AgentError> {
        Ok(())
    }
    /// True when [`Self::on_runtime_event`] observes canonical runtime events.
    fn observes_runtime_events(&self) -> bool {
        false
    }
    /// `onRuntimeEvent`: ordered best-effort canonical runtime event observer.
    async fn on_runtime_event(
        &self,
        _event: aiden_generation_core::runtime_events::PiRuntimeEventEnvelope,
        _signal: CancelSignal,
    ) -> Result<(), AgentError> {
        Ok(())
    }
    /// True when [`Self::on_event`] observes events (`extension.onEvent !== undefined`); the
    /// harness subscribes only those extensions.
    fn observes_events(&self) -> bool {
        false
    }
    /// `onEvent`: a passive observer. It receives its own snapshot of each event, runs outside
    /// Pi's serial lifecycle (it can neither mutate the turn nor delay settlement), and an error
    /// is reported as an `extension_observer` fault without breaking the run.
    async fn on_event(&self, _event: AgentEvent, _signal: CancelSignal) -> Result<(), AgentError> {
        Ok(())
    }
}
