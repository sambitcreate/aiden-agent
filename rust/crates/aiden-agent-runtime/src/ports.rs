//! The ports the managed runtime is wired through: the model runtime (implemented by the
//! apps), the compaction coordinator (implemented by `aiden-compaction`) and built-in
//! extensions.

use std::sync::Arc;

use aiden_pi_ai::{AssistantMessage, Message, Model};
use async_trait::async_trait;

use aiden_agent_core::{
    AfterToolCallContext, AfterToolCallResult, AgentError, AgentMessage, BeforeToolCallContext, BeforeToolCallResult,
    CancelSignal, CompletedTurn, StreamFn, TurnAction,
};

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

/// A built-in runtime extension (the TS `PiRuntimeExtension` hooks the port keeps). Third-party
/// extensions are not loaded.
#[async_trait]
pub trait RuntimeExtension: Send + Sync {
    /// Stable id.
    fn id(&self) -> &str;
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
}
