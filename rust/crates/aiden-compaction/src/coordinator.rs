//! `pi-compaction-core.ts`: the coordinator the managed run consults after each reply:
//! one compact-and-retry for a context overflow, bounded provider retries with growing waits,
//! threshold compaction, and manual `/compact`.

use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_pi_ai::{AssistantMessage, Model, StopReason};
use async_trait::async_trait;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::retry::{
    MODEL_CALL_RETRY_POLICY, MODEL_CALL_TIMEOUT_MAX_RETRIES, RetryPolicy, is_model_call_timeout, retry_delay_ms,
};
use aiden_agent_runtime::session::{EntryKind, SessionPort};
use aiden_agent_runtime::{CompactionAppend, CompactionCheck, CompactionFailure, CompactionPort, ModelRuntimePort};

use crate::classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error};
use crate::engine::{
    CompactionSettings, calculate_context_tokens, compact, estimate_context_tokens, prepare_compaction, should_compact,
};

/// Text when the one overflow recovery already ran.
pub const OVERFLOW_EXHAUSTED: &str = "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model.";
/// Text when no automatic retry was allowed.
pub const PROVIDER_FAILED: &str = "The provider request failed. Try again in a moment or switch models.";

/// Text when provider retries ran out.
pub fn provider_retries_exhausted(retries: u32) -> String {
    if retries == 1 {
        "The provider failed again after one automatic retry. Try again in a moment or switch models.".to_owned()
    } else {
        format!("The provider failed again after {retries} automatic retries. Try again in a moment or switch models.")
    }
}

/// Provider retry options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProviderRetry {
    /// Retries on.
    pub enabled: bool,
    /// Retries after the first attempt.
    pub max_retries: u32,
    /// First wait.
    pub base_delay_ms: f64,
}

impl Default for ProviderRetry {
    fn default() -> Self {
        Self {
            enabled: MODEL_CALL_RETRY_POLICY.enabled,
            max_retries: MODEL_CALL_RETRY_POLICY.max_retries,
            base_delay_ms: MODEL_CALL_RETRY_POLICY.base_delay_ms,
        }
    }
}

/// `PiCompactionCoordinatorOptions`.
#[derive(Clone)]
pub struct CoordinatorOptions {
    /// Journal.
    pub session: Arc<dyn SessionPort>,
    /// Summary model runtime.
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// Model the run uses (its window decides budgets).
    pub model: Model,
    /// Thinking level for summaries.
    pub thinking_level: Option<String>,
    /// Budgets.
    pub settings: CompactionSettings,
    /// Provider retries.
    pub provider_retry: ProviderRetry,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Ids.
    pub ids: Arc<dyn IdSource>,
    /// Progress events (the UI's "Compacting" state).
    pub on_event: Option<CompactionListener>,
}

/// `PiCompactionEvent`.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionEvent {
    /// A summary request is starting.
    Start {
        /// Why.
        reason: CompactionReason,
    },
    /// The compaction finished.
    End {
        /// Why.
        reason: CompactionReason,
        /// The summary's usage when a checkpoint was written.
        usage: Option<aiden_pi_ai::Usage>,
        /// A checkpoint was written.
        compacted: bool,
        /// The user-facing failure.
        error_message: Option<String>,
    },
}

/// `onEvent`.
pub type CompactionListener = Arc<dyn Fn(&CompactionEvent) + Send + Sync>;

/// Why a compaction ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompactionReason {
    /// `threshold`.
    Threshold,
    /// `overflow`.
    Overflow,
    /// `manual` (`/compact`).
    Manual,
}

#[derive(Debug, Default)]
struct State {
    overflow_recovered: bool,
    provider_retries: u32,
    timeout_retries: u32,
    provider_retry_failed_at: f64,
}

impl State {
    fn reset_provider_retries(&mut self) {
        self.provider_retries = 0;
        self.timeout_retries = 0;
        self.provider_retry_failed_at = 0.0;
    }
}

/// `withoutRetryableAssistantTail`: drops a trailing error or length-stopped reply.
fn without_retryable_assistant_tail(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    match messages.last() {
        Some(AgentMessage::Assistant(tail)) if matches!(tail.stop_reason, StopReason::Error | StopReason::Length) => {
            messages[..messages.len() - 1].to_vec()
        }
        _ => messages.to_vec(),
    }
}

/// The coordinator.
pub struct Coordinator {
    options: CoordinatorOptions,
    settings: CompactionSettings,
    state: Mutex<State>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The feasibility clamp: Pi's defaults stay when both budgets fit; otherwise the reserve is at
/// most a quarter of the window and the kept tail at most half of what remains.
pub fn feasible_settings(settings: CompactionSettings, context_window: f64) -> Result<CompactionSettings, String> {
    let mut out = settings;
    if out.reserve_tokens >= context_window || out.keep_recent_tokens > context_window - out.reserve_tokens {
        out.reserve_tokens = out.reserve_tokens.min((context_window / 4.0).floor());
        out.keep_recent_tokens = out.keep_recent_tokens.min(((context_window - out.reserve_tokens) / 2.0).floor());
    }
    if out.enabled && out.reserve_tokens < 2.0 {
        return Err(INSUFFICIENT_RESERVE.to_owned());
    }
    Ok(out)
}

/// The constructor's failure when the window cannot hold a summary.
pub const INSUFFICIENT_RESERVE: &str = "The selected model has insufficient output reserve for compaction.";

impl Coordinator {
    /// A coordinator; fails when the window cannot fit the budgets.
    pub fn new(options: CoordinatorOptions) -> Result<Self, String> {
        let settings = feasible_settings(options.settings, options.model.context_window)?;
        Ok(Self { options, settings, state: Mutex::new(State::default()) })
    }

    /// The clamped settings.
    pub fn settings(&self) -> CompactionSettings {
        self.settings
    }

    async fn context(&self) -> Result<Vec<AgentMessage>, AgentError> {
        self.options.session.build_context().await.map(|c| c.messages).map_err(|e| AgentError::new(e.0))
    }

    /// Removes a retryable tail reply from the branch (`withoutRetryableAssistantTail`).
    async fn drop_tail(&self, assistant: &AssistantMessage) -> Result<bool, AgentError> {
        let branch = self.options.session.branch().await.map_err(|e| AgentError::new(e.0))?;
        let Some(last) = branch.last() else { return Ok(false) };
        if let EntryKind::Message { message: AgentMessage::Assistant(tail) } = &last.kind
            && tail.timestamp == assistant.timestamp
            && matches!(tail.stop_reason, StopReason::Error | StopReason::Length | StopReason::Aborted)
        {
            self.options.session.move_to(last.parent_id.as_deref()).await.map_err(|e| AgentError::new(e.0))?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `run(reason)`: summarize and append a compaction entry. On failure the branch is left
    /// where it was.
    pub async fn run(&self, reason: CompactionReason, custom_instructions: Option<&str>) -> Result<bool, String> {
        let branch = self.options.session.branch().await.map_err(|e| e.0)?;
        let Some(preparation) = prepare_compaction(&branch, self.settings) else { return Ok(false) };
        self.emit(&CompactionEvent::Start { reason });
        let outcome = self.summarize_and_append(reason, custom_instructions, &preparation).await;
        self.emit(&CompactionEvent::End {
            reason,
            usage: outcome.as_ref().ok().cloned().flatten(),
            compacted: outcome.is_ok(),
            error_message: outcome.as_ref().err().cloned(),
        });
        outcome.map(|_| true)
    }

    fn emit(&self, event: &CompactionEvent) {
        if let Some(listener) = &self.options.on_event {
            listener(event);
        }
    }

    async fn summarize_and_append(
        &self,
        reason: CompactionReason,
        custom_instructions: Option<&str>,
        preparation: &crate::engine::Preparation,
    ) -> Result<Option<aiden_pi_ai::Usage>, String> {
        let now = self.options.clock.now_ms() as f64;
        let signal = CancelSignal::new();
        let mut attempt = 0;
        let result = loop {
            match compact(
                preparation,
                self.options.runtime.as_ref(),
                &self.options.model,
                custom_instructions,
                self.options.thinking_level.as_deref(),
                &signal,
                now,
            )
            .await
            {
                Ok(result) => break result,
                Err(error) if error.code == crate::engine::SUMMARY_TRANSIENT && attempt < 3 => {
                    attempt += 1;
                    let delay = 2_000u64 << (attempt - 1);
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                Err(error) => {
                    return Err(match reason {
                        CompactionReason::Overflow => format!("Context overflow recovery failed: {}", error.message),
                        _ => format!("Auto-compaction failed: {}", error.message),
                    });
                }
            }
        };
        let usage = result.usage.clone();
        let leaf = self.options.session.leaf_id().await.map_err(|e| e.0)?;
        let appended = self
            .options
            .session
            .append_compaction(CompactionAppend {
                id: self.options.ids.uuid(),
                summary: result.summary,
                retained_tail: result.retained_tail,
                tokens_before: result.tokens_before,
                details: Some(result.details),
                usage: result.usage,
            })
            .await;
        if let Err(error) = appended {
            self.options.session.move_to(leaf.as_deref()).await.ok();
            return Err(error.0);
        }
        Ok(usage)
    }

    /// Manual `/compact`.
    pub async fn compact_now(&self, custom_instructions: Option<&str>) -> Result<CompactionCheck, AgentError> {
        match self.run(CompactionReason::Manual, custom_instructions).await {
            Ok(compacted) => {
                Ok(CompactionCheck { compacted, messages: Some(self.context().await?), ..CompactionCheck::default() })
            }
            Err(message) => Ok(CompactionCheck {
                failure_code: Some(CompactionFailure::CompactionFailed),
                error_message: Some(message),
                ..CompactionCheck::default()
            }),
        }
    }

    async fn threshold(&self, tokens: f64) -> Result<CompactionCheck, AgentError> {
        let window = self.options.model.context_window;
        if window <= 0.0 || !should_compact(tokens, window, &self.settings) {
            return Ok(CompactionCheck::default());
        }
        match self.run(CompactionReason::Threshold, None).await {
            Ok(compacted) => Ok(CompactionCheck {
                compacted,
                messages: if compacted { Some(self.context().await?) } else { None },
                ..CompactionCheck::default()
            }),
            Err(message) => Ok(CompactionCheck {
                failure_code: Some(CompactionFailure::CompactionFailed),
                error_message: Some(message),
                ..CompactionCheck::default()
            }),
        }
    }
}

#[async_trait]
impl CompactionPort for Coordinator {
    fn begin_prompt(&self) {
        *lock(&self.state) = State::default();
    }

    async fn prepare_for_prompt(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        Ok(CompactionCheck::default())
    }

    async fn check(&self, assistant: &AssistantMessage, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        if !self.settings.enabled || assistant.stop_reason == StopReason::Aborted {
            return Ok(CompactionCheck::default());
        }
        let branch = self.options.session.branch().await.map_err(|e| AgentError::new(e.0))?;
        let same_model = assistant.provider == self.options.model.provider && assistant.model == self.options.model.id;
        if same_model
            && let Some(latest) = branch.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. }))
            && assistant.timestamp <= latest.timestamp
        {
            return Ok(CompactionCheck::default());
        }
        let window = self.options.model.context_window;
        {
            let mut state = lock(&self.state);
            if !matches!(assistant.stop_reason, StopReason::Error | StopReason::Length) {
                state.overflow_recovered = false;
            }
            if assistant.stop_reason != StopReason::Error {
                state.reset_provider_retries();
            }
        }
        if is_context_overflow(assistant, Some(window)) {
            if lock(&self.state).overflow_recovered {
                return Ok(CompactionCheck {
                    failure_code: Some(CompactionFailure::ContextOverflow),
                    error_message: Some(OVERFLOW_EXHAUSTED.to_owned()),
                    ..CompactionCheck::default()
                });
            }
            lock(&self.state).overflow_recovered = true;
            let abandoned = self.drop_tail(assistant).await?;
            return Ok(match self.run(CompactionReason::Overflow, None).await {
                Ok(_) => CompactionCheck {
                    compacted: true,
                    should_retry: true,
                    assistant_abandoned: abandoned,
                    messages: Some(self.context().await?),
                    ..CompactionCheck::default()
                },
                Err(message) => CompactionCheck {
                    failure_code: Some(CompactionFailure::ContextOverflow),
                    error_message: Some(message),
                    assistant_abandoned: abandoned,
                    messages: Some(self.context().await?),
                    ..CompactionCheck::default()
                },
            });
        }
        if is_retryable_assistant_error(assistant) && !is_usage_limit_error(assistant) {
            // The failed reply stays durable in the journal; only the live retry context drops it.
            let live = if live.is_empty() { self.context().await? } else { live.to_vec() };
            let messages = without_retryable_assistant_tail(&live);
            let retry = self.options.provider_retry;
            let max_retries = if retry.enabled { retry.max_retries } else { 0 };
            let timeout = is_model_call_timeout(assistant.error_message.as_deref());
            let mut state = lock(&self.state);
            // A run that answered since the last retry is a new run of failures. A cut-off reply
            // kept after a dropped stream is not an answer.
            if state.provider_retries > 0
                && messages.iter().any(|m| {
                    matches!(m, AgentMessage::Assistant(a)
                        if !matches!(a.stop_reason, StopReason::Error | StopReason::Aborted | StopReason::Length)
                            && a.timestamp > state.provider_retry_failed_at)
                })
            {
                state.reset_provider_retries();
            }
            if state.provider_retries >= max_retries
                || (timeout && state.timeout_retries >= MODEL_CALL_TIMEOUT_MAX_RETRIES)
            {
                let retries = state.provider_retries;
                state.reset_provider_retries();
                return Ok(CompactionCheck {
                    failure_code: Some(CompactionFailure::RetryExhausted),
                    error_message: Some(if retries == 0 {
                        PROVIDER_FAILED.to_owned()
                    } else {
                        provider_retries_exhausted(retries)
                    }),
                    messages: Some(messages),
                    ..CompactionCheck::default()
                });
            }
            state.provider_retries += 1;
            if timeout {
                state.timeout_retries += 1;
            }
            state.provider_retry_failed_at = assistant.timestamp;
            let n = state.provider_retries;
            let max_attempts = if timeout {
                max_retries.min(n + MODEL_CALL_TIMEOUT_MAX_RETRIES - state.timeout_retries)
            } else {
                max_retries
            } + 1;
            drop(state);
            return Ok(CompactionCheck {
                should_retry: true,
                retry_attempt: Some(n + 1),
                max_attempts: Some(max_attempts),
                retry_delay_ms: Some(retry_delay_ms(
                    &RetryPolicy { base_delay_ms: retry.base_delay_ms, ..MODEL_CALL_RETRY_POLICY },
                    n,
                )),
                messages: Some(messages),
                ..CompactionCheck::default()
            });
        }
        // The reply's own usage measures its context; a failed or usage-less reply is measured
        // from the journal.
        let direct = calculate_context_tokens(&assistant.usage);
        let tokens = if assistant.stop_reason == StopReason::Error || direct <= 0.0 {
            estimate_context_tokens(&self.context().await?).tokens
        } else {
            direct
        };
        self.threshold(tokens).await
    }

    async fn check_context_pressure(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        self.threshold(estimate_context_tokens(live).tokens).await
    }
}
