//! `pi-compaction-core.ts`: the coordinator the managed run consults after each reply,
//! before a prompt (`prepare_for_prompt` / `check_context_pressure`), and for manual `/compact`:
//! one compact-and-retry for a context overflow, bounded provider retries with growing waits,
//! threshold compaction, memory-fact exclusion, cancellation, and exact-leaf rollback.

use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_pi_ai::{AssistantMessage, Model, StopReason};
use async_trait::async_trait;
use futures_util::future::BoxFuture;

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::retry::{
    MODEL_CALL_RETRY_POLICY, MODEL_CALL_TIMEOUT_MAX_RETRIES, RetryPolicy, is_model_call_timeout, retry_delay_ms,
};
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionPort};
use aiden_agent_runtime::{CompactionAppend, CompactionCheck, CompactionFailure, CompactionPort, ModelRuntimePort};

use crate::classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error};
use crate::diagnostics::HostFailure;
use crate::engine::{
    CompactionSettings, Preparation, SUMMARY_ABORTED, SummaryRequestContext, SummaryRetryCallbacks, SummaryRetryPolicy,
    anchored_estimate_tokens, calculate_context_tokens, compact_with_budget_recovery, estimate_context_tokens,
    prepare_compaction, retained_system_tokens_after, should_compact, transcript_estimate_tokens,
};
use crate::facts::{memory_fact_lines_in_branch, without_memory_facts, without_stated_memory_facts};
use crate::summary_runtime::{ModelRuntimeSummary, SummaryRuntimePort};

/// Text when the one overflow recovery already ran.
pub const OVERFLOW_EXHAUSTED: &str = "Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model.";
/// Text when no automatic retry was allowed.
pub const PROVIDER_FAILED: &str = "The provider request failed. Try again in a moment or switch models.";
/// Closed journal failure message (`PiCompactionSessionError`).
pub const SESSION_OPERATION_FAILED: &str = "The Pi compaction journal operation failed.";
/// Closed memory-fact restatement error (`MemoryFactInSummaryError`).
pub const MEMORY_FACT_IN_SUMMARY: &str = "The compaction summary still stated a memory fact, so it was not stored.";
/// Closed host-policy fault message.
pub const HOST_POLICY_FAILED: &str = "The main-owned provider hook failed during compaction.";
/// Closed host-inference fault message.
pub const HOST_INFERENCE_FAILED: &str = "The isolated inference process failed during compaction.";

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

/// Optional async hook supplying extra PreCompact instructions once compaction starts.
pub type SummaryInstructionsHook =
    Arc<dyn Fn(CompactionReason, CancelSignal) -> BoxFuture<'static, Result<Option<String>, String>> + Send + Sync>;

/// Optional async hook supplying memory fact lines (`- [memory:...]`).
pub type MemoryFactsHook = Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<String>, String>> + Send + Sync>;

/// `cachedPrefix`: the chat's last foreground request (see side-call-prefix), when one is live.
pub type CachedPrefixHook =
    Arc<dyn Fn() -> BoxFuture<'static, Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix>> + Send + Sync>;

/// Optional hook consuming a host-level failure (`inference` | `policy`) from an isolated host.
pub type HostFailureConsumer = Arc<dyn Fn() -> Option<HostFailure> + Send + Sync>;

/// Pre-prompt projected context pressure from the lifecycle admission check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectedPressure {
    /// Projected token total.
    pub context_tokens: f64,
    /// Count of non-system compressible history messages.
    pub compressible_history_messages: usize,
    /// Authoritative reserve decision from the lifecycle check.
    pub should_compact: bool,
}

/// Options for [`Coordinator::check_with_options`].
#[derive(Debug, Clone, Copy)]
pub struct CheckOptions<'a> {
    /// Whether `StopReason::Aborted` messages should still be checked (true in `prepare_for_prompt`).
    pub include_aborted: bool,
    /// Whether transient provider retries are admitted (false in `prepare_for_prompt`).
    pub allow_provider_retry: bool,
    /// Current in-memory live messages (may omit durable failed attempts).
    pub live: &'a [AgentMessage],
}

impl<'a> Default for CheckOptions<'a> {
    fn default() -> Self {
        Self { include_aborted: false, allow_provider_retry: true, live: &[] }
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
        /// Whether the compaction was cancelled.
        aborted: bool,
        /// Whether the caller will retry the turn after compaction.
        will_retry: bool,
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
    active_signal: Option<CancelSignal>,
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

struct ActiveSignalGuard<'a>(&'a Mutex<State>);

impl Drop for ActiveSignalGuard<'_> {
    fn drop(&mut self) {
        lock(self.0).active_signal = None;
    }
}

#[derive(Clone, Default)]
struct CoordinatorHooks {
    parent_signal: Option<CancelSignal>,
    summary_runtime: Option<Arc<dyn SummaryRuntimePort>>,
    summary_retry: SummaryRetryPolicy,
    summary_retry_callbacks: SummaryRetryCallbacks,
    summary_instructions: Option<SummaryInstructionsHook>,
    approved_memory_facts: Option<MemoryFactsHook>,
    journal_memory_facts: Option<MemoryFactsHook>,
    consume_host_failure: Option<HostFailureConsumer>,
    cached_prefix: Option<CachedPrefixHook>,
}

/// The coordinator.
pub struct Coordinator {
    options: CoordinatorOptions,
    settings: CompactionSettings,
    state: Mutex<State>,
    hooks: CoordinatorHooks,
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

fn latest_compaction(branch: &[SessionEntry]) -> Option<&SessionEntry> {
    branch.iter().rev().find(|e| matches!(e.kind, EntryKind::Compaction { .. }))
}

fn format_compaction_error(reason: CompactionReason, message: &str) -> String {
    match reason {
        CompactionReason::Overflow => format!("Context overflow recovery failed: {message}"),
        _ => format!("Auto-compaction failed: {message}"),
    }
}

fn session_failed_check() -> CompactionCheck {
    CompactionCheck {
        failure_code: Some(CompactionFailure::SessionFailed),
        error_message: Some(SESSION_OPERATION_FAILED.to_owned()),
        ..CompactionCheck::default()
    }
}

impl Coordinator {
    /// A coordinator; fails when the window cannot fit the budgets.
    pub fn new(options: CoordinatorOptions) -> Result<Self, String> {
        let settings = feasible_settings(options.settings, options.model.context_window)?;
        Ok(Self { options, settings, state: Mutex::new(State::default()), hooks: CoordinatorHooks::default() })
    }

    /// Link an outer [`CancelSignal`] so cancelling it cancels active summary generation and
    /// backoff waits.
    pub fn with_signal(mut self, signal: CancelSignal) -> Self {
        self.hooks.parent_signal = Some(signal);
        self
    }

    /// Override the summary transport (e.g. with [`crate::summary_runtime::AccountedSummaryRuntime`]
    /// or a transport that inspects [`crate::summary_runtime::SummaryRequestMeta`]).
    pub fn with_summary_runtime(mut self, runtime: Arc<dyn SummaryRuntimePort>) -> Self {
        self.hooks.summary_runtime = Some(runtime);
        self
    }

    /// Set the retry policy for each standalone hidden summary request.
    pub fn with_summary_retry(mut self, retry: SummaryRetryPolicy) -> Self {
        self.hooks.summary_retry = retry;
        self
    }

    /// Set retry lifecycle callbacks for standalone hidden summary requests.
    pub fn with_summary_retry_callbacks(mut self, callbacks: SummaryRetryCallbacks) -> Self {
        self.hooks.summary_retry_callbacks = callbacks;
        self
    }

    /// Attach a `summaryInstructions` source consulted once compaction starts (after `Start`).
    /// Errors are ignored so failing instruction hooks never fail compaction.
    pub fn with_summary_instructions(mut self, hook: SummaryInstructionsHook) -> Self {
        self.hooks.summary_instructions = Some(hook);
        self
    }

    /// Attach an `approvedMemoryFacts` source whose lines must never appear in stored summaries.
    pub fn with_approved_memory_facts(mut self, hook: MemoryFactsHook) -> Self {
        self.hooks.approved_memory_facts = Some(hook);
        self
    }

    /// Attach a `journalMemoryFacts` source (for sessions whose reads project out removed facts).
    pub fn with_journal_memory_facts(mut self, hook: MemoryFactsHook) -> Self {
        self.hooks.journal_memory_facts = Some(hook);
        self
    }

    /// Attach a host-failure consumer that classifies isolated host inference or policy faults.
    pub fn with_host_failure_consumer(mut self, consumer: HostFailureConsumer) -> Self {
        self.hooks.consume_host_failure = Some(consumer);
        self
    }

    /// `cachedPrefix`: the chat's last foreground request. When the journal still ends at its
    /// reply, a threshold or manual summary is sent as its continuation, so the provider reads
    /// the prefix it already cached. Overflow never uses it.
    pub fn with_cached_prefix(mut self, hook: CachedPrefixHook) -> Self {
        self.hooks.cached_prefix = Some(hook);
        self
    }

    /// `usablePrefix()`: the chat's cached prefix when a summary can continue it: the same
    /// model, and the journal's context still ends at the prefix's reply, so the continuation
    /// covers everything the next request would send.
    async fn usable_prefix(&self) -> Option<aiden_agent_runtime::side_call_prefix::SideCallPrefix> {
        let hook = self.hooks.cached_prefix.as_ref()?;
        let prefix = hook().await?;
        if prefix.model_key != aiden_agent_runtime::side_call_prefix::side_call_model_key(&self.options.model) {
            return None;
        }
        let context = self.options.session.build_context().await.ok()?;
        let tail = match context.messages.last() {
            Some(AgentMessage::Assistant(tail)) => Some(tail),
            _ => None,
        };
        aiden_agent_runtime::side_call_prefix::prefix_continues_context(&prefix, &self.options.model, tail)
            .then_some(prefix)
    }

    /// `cachedSummary(prefix, preparation, signal, customInstructions)`.
    async fn cached_summary(
        &self,
        prefix: &aiden_agent_runtime::side_call_prefix::SideCallPrefix,
        preparation: &Preparation,
        signal: &CancelSignal,
        custom_instructions: Option<&str>,
        runtime: &dyn SummaryRuntimePort,
    ) -> Result<Option<crate::engine::CompactionResult>, crate::cached_prefix::CachedSummaryAborted> {
        let approved = self.hooks.approved_memory_facts.clone().or_else(|| prefix.approved_memory_facts.clone());
        let Some(result) =
            crate::cached_prefix::summary_on_cached_prefix(crate::cached_prefix::CachedPrefixSummaryRequest {
                prefix,
                model: &self.options.model,
                file_ops: &preparation.file_ops,
                reserve_tokens: self.settings.reserve_tokens,
                signal,
                custom_instructions,
                approved_memory_facts: approved.as_ref(),
                now: self.options.clock.now_ms() as f64,
                runtime,
            })
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(crate::engine::CompactionResult {
            summary: result.summary,
            tokens_before: preparation.tokens_before,
            usage: result.usage,
            retained_tail: preparation.retained_tail.clone(),
            details: aiden_json::json!({ "readFiles": result.read_files, "modifiedFiles": result.modified_files }),
        }))
    }

    /// Cancel an in-flight compaction run (if any).
    pub fn abort(&self) {
        if let Some(signal) = lock(&self.state).active_signal.clone() {
            signal.cancel();
        }
    }

    /// The clamped settings.
    pub fn settings(&self) -> CompactionSettings {
        self.settings
    }

    fn is_current_model(&self, assistant: &AssistantMessage) -> bool {
        assistant.provider == self.options.model.provider && assistant.model == self.options.model.id
    }

    fn emit(&self, event: &CompactionEvent) {
        if let Some(listener) = &self.options.on_event {
            listener(event);
        }
    }

    async fn collect_memory_facts(&self, branch: &[SessionEntry]) -> Vec<String> {
        let mut facts = memory_fact_lines_in_branch(branch);
        if let Some(hook) = &self.hooks.journal_memory_facts
            && let Ok(extra) = hook().await
        {
            facts.extend(extra);
        }
        if let Some(hook) = &self.hooks.approved_memory_facts
            && let Ok(extra) = hook().await
        {
            facts.extend(extra);
        }
        facts
    }

    async fn resolve_custom_instructions(
        &self,
        reason: CompactionReason,
        explicit: Option<&str>,
        signal: &CancelSignal,
    ) -> Option<String> {
        if let Some(explicit) = explicit {
            let trimmed = explicit.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        let hook = self.hooks.summary_instructions.as_ref()?;
        match hook(reason, signal.clone()).await {
            Ok(Some(text)) => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            Ok(None) | Err(_) => None,
        }
    }

    async fn restore_prior_leaf(&self, prior_leaf_id: Option<&str>, checkpoint_id: &str) -> Result<(), ()> {
        let current = self.options.session.leaf_id().await.map_err(|_| ())?;
        if current.as_deref() == prior_leaf_id {
            return Ok(());
        }
        if current.as_deref() != Some(checkpoint_id) {
            return Err(());
        }
        self.options.session.move_to(prior_leaf_id).await.map_err(|_| ())
    }

    /// `run(reason)`: summarize and append a compaction entry. On failure the branch is left
    /// where it was.
    pub async fn run(&self, reason: CompactionReason, custom_instructions: Option<&str>) -> Result<bool, String> {
        let check = self.run_internal(reason, false, custom_instructions, false).await.map_err(|e| e.0)?;
        if check.compacted {
            Ok(true)
        } else if check.failure_code.is_some() {
            Err(check.error_message.unwrap_or_else(|| "compaction failed".to_owned()))
        } else {
            Ok(false)
        }
    }

    async fn run_internal(
        &self,
        reason: CompactionReason,
        will_retry: bool,
        custom_instructions: Option<&str>,
        require_effective_input: bool,
    ) -> Result<CompactionCheck, AgentError> {
        let Ok(branch) = self.options.session.branch().await else {
            return Ok(session_failed_check());
        };
        let Some(preparation) = prepare_compaction(&branch, self.settings) else {
            return Ok(CompactionCheck::default());
        };
        if require_effective_input
            && !preparation.messages_to_summarize.iter().any(|m| !matches!(m, AgentMessage::System(_)))
            && !preparation.turn_prefix_messages.iter().any(|m| !matches!(m, AgentMessage::System(_)))
        {
            return Ok(CompactionCheck::default());
        }

        let signal = self.hooks.parent_signal.as_ref().map_or_else(CancelSignal::new, CancelSignal::child);
        lock(&self.state).active_signal = Some(signal.clone());
        let _guard = ActiveSignalGuard(&self.state);

        self.emit(&CompactionEvent::Start { reason });

        let facts = self.collect_memory_facts(&branch).await;
        let resolved_instructions = self.resolve_custom_instructions(reason, custom_instructions, &signal).await;
        let summary_preparation = Preparation {
            messages_to_summarize: without_memory_facts(&preparation.messages_to_summarize),
            turn_prefix_messages: without_memory_facts(&preparation.turn_prefix_messages),
            ..preparation
        };

        let now = self.options.clock.now_ms() as f64;
        let fallback_runtime = ModelRuntimeSummary(self.options.runtime.as_ref());
        let summary_runtime: &dyn SummaryRuntimePort = match &self.hooks.summary_runtime {
            Some(rt) => rt.as_ref(),
            None => &fallback_runtime,
        };
        // Overflow recovery keeps Pi's isolated request: the prefix it would continue is the one
        // that no longer fits.
        let prefix = if reason == CompactionReason::Overflow { None } else { self.usable_prefix().await };
        let cached = match &prefix {
            Some(prefix) => {
                match self
                    .cached_summary(
                        prefix,
                        &summary_preparation,
                        &signal,
                        resolved_instructions.as_deref(),
                        summary_runtime,
                    )
                    .await
                {
                    Ok(cached) => cached,
                    Err(crate::cached_prefix::CachedSummaryAborted) => {
                        self.emit(&CompactionEvent::End {
                            reason,
                            usage: None,
                            compacted: false,
                            aborted: true,
                            will_retry: false,
                            error_message: None,
                        });
                        return Ok(CompactionCheck::default());
                    }
                }
            }
            None => None,
        };
        let compact_result = if let Some(cached) = cached {
            Ok((cached, None))
        } else {
            compact_with_budget_recovery(
                &summary_preparation,
                SummaryRequestContext {
                    runtime: summary_runtime,
                    ids: self.options.ids.as_ref(),
                    retry: &self.hooks.summary_retry,
                    callbacks: &self.hooks.summary_retry_callbacks,
                    model: &self.options.model,
                    custom_instructions: resolved_instructions.as_deref(),
                    thinking_level: self.options.thinking_level.as_deref(),
                    signal: &signal,
                    now,
                },
            )
            .await
        };

        let mut result = match compact_result {
            Ok((res, _budget_recovered)) => res,
            Err(error) => {
                let host_failure = self.hooks.consume_host_failure.as_ref().and_then(|f| f());
                let aborted = signal.is_cancelled() || error.code == SUMMARY_ABORTED;
                if let Some(host) = host_failure {
                    let (failure_code, message) = match host {
                        HostFailure::Policy => (CompactionFailure::HostPolicy, HOST_POLICY_FAILED.to_owned()),
                        HostFailure::Inference => (CompactionFailure::HostInference, HOST_INFERENCE_FAILED.to_owned()),
                    };
                    self.emit(&CompactionEvent::End {
                        reason,
                        usage: None,
                        compacted: false,
                        aborted: false,
                        will_retry: false,
                        error_message: Some(format_compaction_error(reason, &message)),
                    });
                    return Ok(CompactionCheck {
                        failure_code: Some(failure_code),
                        error_message: Some(message),
                        ..CompactionCheck::default()
                    });
                }
                if aborted {
                    self.emit(&CompactionEvent::End {
                        reason,
                        usage: None,
                        compacted: false,
                        aborted: true,
                        will_retry: false,
                        error_message: None,
                    });
                    return Ok(CompactionCheck::default());
                }
                self.emit(&CompactionEvent::End {
                    reason,
                    usage: None,
                    compacted: false,
                    aborted: false,
                    will_retry: false,
                    error_message: Some(format_compaction_error(reason, &error.message)),
                });
                let failure_code = match reason {
                    CompactionReason::Overflow => CompactionFailure::ContextOverflow,
                    _ => CompactionFailure::CompactionFailed,
                };
                return Ok(CompactionCheck {
                    failure_code: Some(failure_code),
                    error_message: Some(error.message),
                    ..CompactionCheck::default()
                });
            }
        };

        let kept = without_stated_memory_facts(&result.summary, &facts);
        if kept.restated {
            let message = MEMORY_FACT_IN_SUMMARY.to_owned();
            self.emit(&CompactionEvent::End {
                reason,
                usage: None,
                compacted: false,
                aborted: false,
                will_retry: false,
                error_message: Some(format_compaction_error(reason, &message)),
            });
            return Ok(CompactionCheck {
                failure_code: Some(CompactionFailure::CompactionFailed),
                error_message: Some(message),
                ..CompactionCheck::default()
            });
        }
        result.summary = kept.text;

        if signal.is_cancelled() {
            self.emit(&CompactionEvent::End {
                reason,
                usage: None,
                compacted: false,
                aborted: true,
                will_retry: false,
                error_message: None,
            });
            return Ok(CompactionCheck::default());
        }

        let Ok(prior_leaf_id) = self.options.session.leaf_id().await else {
            self.emit(&CompactionEvent::End {
                reason,
                usage: None,
                compacted: false,
                aborted: signal.is_cancelled(),
                will_retry: false,
                error_message: Some(format_compaction_error(reason, SESSION_OPERATION_FAILED)),
            });
            return Ok(session_failed_check());
        };
        if prior_leaf_id.as_deref() != branch.last().map(|e| e.id.as_str()) {
            self.emit(&CompactionEvent::End {
                reason,
                usage: None,
                compacted: false,
                aborted: signal.is_cancelled(),
                will_retry: false,
                error_message: Some(format_compaction_error(reason, SESSION_OPERATION_FAILED)),
            });
            return Ok(session_failed_check());
        }

        let checkpoint_id = self.options.ids.uuid();
        let usage = result.usage.clone();
        let append_res = self
            .options
            .session
            .append_compaction(CompactionAppend {
                id: checkpoint_id.clone(),
                summary: result.summary,
                retained_tail: result.retained_tail,
                tokens_before: result.tokens_before,
                details: Some(result.details),
                usage: result.usage,
            })
            .await;

        let (actual_checkpoint_id, context) = match append_res {
            Ok(actual_id) => {
                let ctx = self.options.session.build_context().await;
                (actual_id, ctx)
            }
            Err(err) => (checkpoint_id, Err(err)),
        };

        let context = match context {
            Ok(context) => context,
            Err(_) => {
                // Rollback failure leaves the same closed session failure.
                let _rollback_ok =
                    self.restore_prior_leaf(prior_leaf_id.as_deref(), &actual_checkpoint_id).await.is_ok();
                let aborted = signal.is_cancelled();
                self.emit(&CompactionEvent::End {
                    reason,
                    usage: None,
                    compacted: false,
                    aborted,
                    will_retry: false,
                    error_message: (!aborted).then(|| format_compaction_error(reason, SESSION_OPERATION_FAILED)),
                });
                return Ok(session_failed_check());
            }
        };

        if signal.is_cancelled() {
            if self.restore_prior_leaf(prior_leaf_id.as_deref(), &actual_checkpoint_id).await.is_err() {
                self.emit(&CompactionEvent::End {
                    reason,
                    usage: None,
                    compacted: false,
                    aborted: true,
                    will_retry: false,
                    error_message: None,
                });
                return Ok(session_failed_check());
            }
            self.emit(&CompactionEvent::End {
                reason,
                usage: None,
                compacted: false,
                aborted: true,
                will_retry: false,
                error_message: None,
            });
            return Ok(CompactionCheck::default());
        }

        let messages = if will_retry { without_retryable_assistant_tail(&context.messages) } else { context.messages };
        self.emit(&CompactionEvent::End {
            reason,
            usage,
            compacted: true,
            aborted: false,
            will_retry,
            error_message: None,
        });
        Ok(CompactionCheck {
            compacted: true,
            should_retry: will_retry,
            messages: Some(messages),
            ..CompactionCheck::default()
        })
    }

    /// Manual `/compact`.
    pub async fn compact_now(&self, custom_instructions: Option<&str>) -> Result<CompactionCheck, AgentError> {
        self.run_internal(CompactionReason::Manual, false, custom_instructions, false).await
    }

    /// Emergency compaction (`compact({ localOnly })`): non-VCC LLM coordinators ignore
    /// `local_only = true` without invoking a summary model.
    pub async fn compact_emergency(&self, local_only: bool) -> Result<CompactionCheck, AgentError> {
        if local_only {
            return Ok(CompactionCheck::default());
        }
        self.compact_now(None).await
    }

    /// Projected preflight check matching `CompactionPort::check_projected_pressure`.
    pub async fn check_projected_pressure(
        &self,
        live: &[AgentMessage],
        context_tokens: Option<f64>,
        compressible_history_messages: Option<usize>,
        should_compact: Option<bool>,
    ) -> Result<CompactionCheck, AgentError> {
        if let (Some(context_tokens), Some(compressible_history_messages), Some(should_compact)) =
            (context_tokens, compressible_history_messages, should_compact)
        {
            return self
                .check_context_pressure_projected(Some(ProjectedPressure {
                    context_tokens,
                    compressible_history_messages,
                    should_compact,
                }))
                .await;
        }
        self.check_context_pressure(live).await
    }

    /// Automatic post-turn compaction and retry check (for desktop and server turn loops).
    pub async fn trigger_automatic(
        &self,
        assistant: &AssistantMessage,
        live: &[AgentMessage],
    ) -> Result<CompactionCheck, AgentError> {
        self.check_with_options(assistant, CheckOptions { live, ..CheckOptions::default() }).await
    }

    /// Preflight context-pressure check before dispatching a new prompt.
    pub async fn trigger_preflight(&self, projected: Option<ProjectedPressure>) -> Result<CompactionCheck, AgentError> {
        self.check_context_pressure_projected(projected).await
    }

    /// Check with explicit options (`prepareForPrompt`, tests, or custom `live` context).
    pub async fn check_with_options(
        &self,
        assistant: &AssistantMessage,
        options: CheckOptions<'_>,
    ) -> Result<CompactionCheck, AgentError> {
        if !self.settings.enabled || (!options.include_aborted && assistant.stop_reason == StopReason::Aborted) {
            return Ok(CompactionCheck::default());
        }
        let Ok(branch) = self.options.session.branch().await else {
            return Ok(session_failed_check());
        };
        let same_model = self.is_current_model(assistant);
        if same_model
            && let Some(latest) = latest_compaction(&branch)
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
        if same_model && is_context_overflow(assistant, Some(window)) {
            let will_retry = assistant.stop_reason != StopReason::Stop;
            if !will_retry {
                return self.run_internal(CompactionReason::Overflow, false, None, false).await;
            }
            if lock(&self.state).overflow_recovered {
                self.emit(&CompactionEvent::End {
                    reason: CompactionReason::Overflow,
                    usage: None,
                    compacted: false,
                    aborted: false,
                    will_retry: false,
                    error_message: Some(OVERFLOW_EXHAUSTED.to_owned()),
                });
                return Ok(CompactionCheck {
                    failure_code: Some(CompactionFailure::RetryExhausted),
                    error_message: Some(OVERFLOW_EXHAUSTED.to_owned()),
                    ..CompactionCheck::default()
                });
            }
            lock(&self.state).overflow_recovered = true;
            return self.run_internal(CompactionReason::Overflow, true, None, false).await;
        }
        if options.allow_provider_retry && is_retryable_assistant_error(assistant) && !is_usage_limit_error(assistant) {
            // The failed reply stays durable in the journal; only the live retry context drops it.
            let live = if options.live.is_empty() {
                let Ok(ctx) = self.options.session.build_context().await else {
                    return Ok(session_failed_check());
                };
                ctx.messages
            } else {
                options.live.to_vec()
            };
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
        // Provider counters describe the originating model's request. After a switch, measure the
        // retained content against the new model's budget.
        if !same_model {
            let Ok(ctx) = self.options.session.build_context().await else {
                return Ok(session_failed_check());
            };
            let tokens = transcript_estimate_tokens(&self.options.model, &ctx.messages);
            return if window > 0.0 && should_compact(tokens, window, &self.settings) {
                self.run_internal(CompactionReason::Threshold, false, None, false).await
            } else {
                Ok(CompactionCheck::default())
            };
        }
        // The reply's own usage measures its context; a failed or usage-less reply falls back to
        // the journal's latest current-model usage anchor or transcript estimate.
        let direct = calculate_context_tokens(&assistant.usage);
        let tokens = if assistant.stop_reason == StopReason::Error || direct <= 0.0 {
            let Ok(ctx) = self.options.session.build_context().await else {
                return Ok(session_failed_check());
            };
            let estimate = estimate_context_tokens(&ctx.messages);
            let Some(usage_idx) = estimate.last_usage_index else {
                return Ok(CompactionCheck::default());
            };
            let usage_msg = &ctx.messages[usage_idx];
            if let Some(a) = usage_msg.as_assistant()
                && self.is_current_model(a)
                && latest_compaction(&branch).is_some_and(|c| a.timestamp <= c.timestamp)
            {
                return Ok(CompactionCheck::default());
            }
            if usage_msg.as_assistant().is_some_and(|a| !self.is_current_model(a)) {
                transcript_estimate_tokens(&self.options.model, &ctx.messages)
            } else {
                anchored_estimate_tokens(&self.options.model, &ctx.messages, &estimate)
            }
        } else {
            direct
        };
        if window > 0.0 && should_compact(tokens, window, &self.settings) {
            self.run_internal(CompactionReason::Threshold, false, None, false).await
        } else {
            Ok(CompactionCheck::default())
        }
    }

    /// `checkContextPressure(projected?)`: check the reconstructed journal before provider I/O.
    pub async fn check_context_pressure_projected(
        &self,
        projected: Option<ProjectedPressure>,
    ) -> Result<CompactionCheck, AgentError> {
        if !self.settings.enabled {
            return Ok(CompactionCheck::default());
        }
        let (Ok(branch), Ok(context)) =
            (self.options.session.branch().await, self.options.session.build_context().await)
        else {
            return Ok(session_failed_check());
        };
        let window = self.options.model.context_window;
        if let Some(projected) = projected {
            if projected.compressible_history_messages == 0 || !projected.should_compact {
                return Ok(CompactionCheck { messages: Some(context.messages), ..CompactionCheck::default() });
            }
            return self.run_internal(CompactionReason::Threshold, false, None, true).await;
        }
        let compaction_entry = latest_compaction(&branch);
        let Some((prev_idx, previous_assistant)) =
            context.messages.iter().enumerate().rev().find_map(|(i, m)| m.as_assistant().map(|a| (i, a)))
        else {
            return Ok(CompactionCheck::default());
        };
        if !self.is_current_model(previous_assistant) {
            let tokens = transcript_estimate_tokens(&self.options.model, &context.messages);
            return if window > 0.0 && should_compact(tokens, window, &self.settings) {
                self.run_internal(CompactionReason::Threshold, false, None, false).await
            } else {
                Ok(CompactionCheck::default())
            };
        }
        if compaction_entry.is_some_and(|c| previous_assistant.timestamp <= c.timestamp) {
            return Ok(CompactionCheck::default());
        }
        let direct = calculate_context_tokens(&previous_assistant.usage);
        let mut context_tokens =
            direct + retained_system_tokens_after(&self.options.model, &context.messages, prev_idx);
        if previous_assistant.stop_reason == StopReason::Error || direct <= 0.0 {
            let estimate = estimate_context_tokens(&context.messages);
            let Some(usage_idx) = estimate.last_usage_index else {
                return Ok(CompactionCheck::default());
            };
            let usage_msg = &context.messages[usage_idx];
            if let Some(a) = usage_msg.as_assistant()
                && self.is_current_model(a)
                && compaction_entry.is_some_and(|c| a.timestamp <= c.timestamp)
            {
                return Ok(CompactionCheck::default());
            }
            context_tokens = if usage_msg.as_assistant().is_some_and(|a| !self.is_current_model(a)) {
                transcript_estimate_tokens(&self.options.model, &context.messages)
            } else {
                anchored_estimate_tokens(&self.options.model, &context.messages, &estimate)
            };
        }
        if window > 0.0 && should_compact(context_tokens, window, &self.settings) {
            self.run_internal(CompactionReason::Threshold, false, None, false).await
        } else {
            Ok(CompactionCheck::default())
        }
    }
}

#[async_trait]
impl CompactionPort for Coordinator {
    fn begin_prompt(&self) {
        let mut state = lock(&self.state);
        state.overflow_recovered = false;
        state.reset_provider_retries();
    }

    async fn prepare_for_prompt(&self, _live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        let Ok(context) = self.options.session.build_context().await else {
            return Ok(session_failed_check());
        };
        let Some(previous_assistant) = context.messages.iter().rev().find_map(|m| m.as_assistant()).cloned() else {
            return Ok(CompactionCheck { messages: Some(context.messages), ..CompactionCheck::default() });
        };
        let mut repaired = self
            .check_with_options(
                &previous_assistant,
                CheckOptions { include_aborted: true, allow_provider_retry: false, live: &[] },
            )
            .await?;
        repaired.should_retry = false;
        if repaired.messages.is_none() {
            repaired.messages = Some(context.messages);
        }
        Ok(repaired)
    }

    async fn check(&self, assistant: &AssistantMessage, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        self.check_with_options(assistant, CheckOptions { live, ..CheckOptions::default() }).await
    }

    async fn check_context_pressure(&self, live: &[AgentMessage]) -> Result<CompactionCheck, AgentError> {
        if let Ok(ctx) = self.options.session.build_context().await
            && !ctx.messages.is_empty()
        {
            return self.check_context_pressure_projected(None).await;
        }
        let window = self.options.model.context_window;
        if !self.settings.enabled || window <= 0.0 {
            return Ok(CompactionCheck::default());
        }
        let estimate = estimate_context_tokens(live);
        if estimate.last_usage_index.is_none() {
            return Ok(CompactionCheck::default());
        }
        if should_compact(estimate.tokens, window, &self.settings) {
            self.run_internal(CompactionReason::Threshold, false, None, false).await
        } else {
            Ok(CompactionCheck::default())
        }
    }

    fn abort(&self) {
        Coordinator::abort(self);
    }

    async fn compact_emergency(&self, local_only: bool) -> Result<CompactionCheck, AgentError> {
        Coordinator::compact_emergency(self, local_only).await
    }

    async fn check_projected_pressure(
        &self,
        live: &[AgentMessage],
        context_tokens: Option<f64>,
        compressible_history_messages: Option<usize>,
        should_compact: Option<bool>,
    ) -> Result<CompactionCheck, AgentError> {
        Coordinator::check_projected_pressure(self, live, context_tokens, compressible_history_messages, should_compact)
            .await
    }
}
