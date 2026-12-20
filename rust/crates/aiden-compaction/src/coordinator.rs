//! `pi-compaction-core.ts`: the coordinator the managed run consults after each reply,
//! before a prompt (`prepare_for_prompt` / `check_context_pressure`), and for manual `/compact`:
//! one compact-and-retry for a context overflow, bounded provider retries with growing waits,
//! threshold compaction, memory-fact exclusion, cancellation, and exact-leaf rollback.

use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, IdSource};
use aiden_generation_core::compaction::CompactionEngine;
use aiden_pi_ai::{AssistantMessage, Model, StopReason};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};

use aiden_agent_core::{AgentError, AgentMessage, CancelSignal};
use aiden_agent_runtime::retry::{
    MODEL_CALL_RETRY_POLICY, MODEL_CALL_TIMEOUT_MAX_RETRIES, RetryPolicy, is_model_call_timeout, retry_delay_ms,
};
use aiden_agent_runtime::session::{EntryKind, SessionEntry, SessionPort};
use aiden_agent_runtime::side_call_prefix::{SideCallPrefix, prefix_continues_context, side_call_model_key};
use aiden_agent_runtime::{CompactionAppend, CompactionCheck, CompactionFailure, CompactionPort, ModelRuntimePort};

use crate::cached_prefix::{CachedPrefixSummaryRequest, CachedSummaryAborted, summary_on_cached_prefix};
use crate::classify::{is_context_overflow, is_retryable_assistant_error, is_usage_limit_error};
use crate::diagnostics::HostFailure;
use crate::engine::{
    CompactionError, CompactionResult, CompactionSettings, Preparation, SUMMARY_ABORTED, SUMMARY_LOCAL_COMPILER,
    SummaryRequestContext, SummaryRetryCallbacks, SummaryRetryPolicy, anchored_estimate_tokens,
    calculate_context_tokens, compact_with_budget_recovery, compaction_message, compaction_summary_message,
    estimate_context_tokens, estimate_tokens, prepare_compaction, retained_system_tokens_after,
    retained_tail_system_tokens, should_compact, transcript_estimate_tokens,
};
use crate::facts::{
    memory_fact_lines_in_branch, without_memory_facts, without_memory_facts_branch, without_stated_memory_facts,
};
use crate::precompute::{PrecomputeOptions, PrecomputeSnapshot};
use crate::summary_runtime::{SummaryRuntimePort, owned_summary_runtime};
use crate::vcc::{LocalCompileInput, LocalCompiler, VccFailureCode};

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
    /// False at a turn boundary: a summary started there would cover a branch the new turn moves
    /// past.
    pub starts_background_summary: bool,
}

impl<'a> Default for CheckOptions<'a> {
    fn default() -> Self {
        Self { include_aborted: false, allow_provider_retry: true, live: &[], starts_background_summary: true }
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
    has_summary_instructions: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    approved_memory_facts: Option<MemoryFactsHook>,
    journal_memory_facts: Option<MemoryFactsHook>,
    consume_host_failure: Option<HostFailureConsumer>,
    cached_prefix: Option<CachedPrefixHook>,
    engine: CompactionEngine,
    local_compiler: Option<LocalCompiler>,
    precompute: Option<PrecomputeOptions>,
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

fn clamp_settings_for_engine(
    settings: CompactionSettings,
    context_window: f64,
    engine: CompactionEngine,
) -> CompactionSettings {
    let mut out = settings;
    if engine == CompactionEngine::Vcc
        || out.reserve_tokens >= context_window
        || out.keep_recent_tokens > context_window - out.reserve_tokens
    {
        out.reserve_tokens = out.reserve_tokens.min((context_window / 4.0).floor());
        out.keep_recent_tokens = out.keep_recent_tokens.min(((context_window - out.reserve_tokens) / 2.0).floor());
    }
    out
}

/// The feasibility clamp for `engine` (`pi-compaction-core.ts`): Pi's defaults stay on the LLM
/// engine when both budgets fit; otherwise (and always for [`CompactionEngine::Vcc`]) the reserve
/// is at most a quarter of the window and the kept tail at most half of what remains.
pub fn feasible_settings_for_engine(
    settings: CompactionSettings,
    context_window: f64,
    engine: CompactionEngine,
) -> Result<CompactionSettings, String> {
    let out = clamp_settings_for_engine(settings, context_window, engine);
    if out.enabled && out.reserve_tokens < 2.0 {
        return Err(INSUFFICIENT_RESERVE.to_owned());
    }
    Ok(out)
}

/// The feasibility clamp: Pi's defaults stay when both budgets fit; otherwise the reserve is at
/// most a quarter of the window and the kept tail at most half of what remains.
pub fn feasible_settings(settings: CompactionSettings, context_window: f64) -> Result<CompactionSettings, String> {
    feasible_settings_for_engine(settings, context_window, CompactionEngine::Llm)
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

/// Hash of what a summary depends on, as JSON.
fn hash_of<T: serde::Serialize + ?Sized>(value: &T) -> String {
    let json = aiden_json::to_value(value).map(|value| aiden_json::to_string(&value)).unwrap_or_default();
    Sha256::digest(json.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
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

    /// `hasSummaryInstructions`: whether the instructions hook would say anything now. A chat
    /// whose hook speaks at compaction time writes no background summary; without this answer an
    /// attached hook counts as one that speaks.
    #[must_use]
    pub fn with_summary_instructions_present(mut self, present: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        self.hooks.has_summary_instructions = Some(present);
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

    /// `precompute`: background summaries for an attended chat whose turn ends close to its
    /// trigger. A coordinator with summary instructions writes none: those speak when compaction
    /// is due.
    pub fn with_precompute(mut self, options: PrecomputeOptions) -> Self {
        self.hooks.precompute = Some(options);
        self
    }

    /// `engine`: how this coordinator writes a checkpoint. `Vcc` needs a compiler from
    /// [`with_local_compiler`](Self::with_local_compiler) and never asks a model. Also applies the
    /// TS `engine === "vcc"` budget clamp (`pi-compaction-core.ts`) to the coordinator's settings.
    pub fn with_engine(mut self, engine: CompactionEngine) -> Self {
        self.hooks.engine = engine;
        self.settings = clamp_settings_for_engine(self.options.settings, self.options.model.context_window, engine);
        self
    }

    /// Like [`with_engine`](Self::with_engine), returning [`INSUFFICIENT_RESERVE`] when clamping
    /// for `engine` leaves an enabled coordinator with fewer than 2 reserve tokens.
    pub fn with_engine_checked(mut self, engine: CompactionEngine) -> Result<Self, String> {
        self.settings = feasible_settings_for_engine(self.options.settings, self.options.model.context_window, engine)?;
        self.hooks.engine = engine;
        Ok(self)
    }

    /// The effective budgets after the feasibility and engine clamp.
    pub fn effective_settings(&self) -> CompactionSettings {
        self.settings
    }

    /// `compileVcc`: the local compiler (see [`crate::vcc::local_compiler`]). With the `Llm`
    /// engine it shrinks a summary request that does not fit the model's window.
    pub fn with_local_compiler(mut self, compiler: LocalCompiler) -> Self {
        self.hooks.local_compiler = Some(compiler);
        self
    }

    /// `compileLocal()`: the checkpoint the local compiler writes. The compiler matches the tail
    /// against the branch, so both lose the same memory lines; the stored tail keeps its own.
    async fn compile_local(
        &self,
        branch: &[SessionEntry],
        summary_preparation: &Preparation,
        signal: &CancelSignal,
    ) -> Result<CompactionResult, CompactionError> {
        let input = LocalCompileInput {
            branch: without_memory_facts_branch(branch),
            preparation: Preparation {
                retained_tail: without_memory_facts(&summary_preparation.retained_tail),
                ..summary_preparation.clone()
            },
            context_window: self.options.model.context_window,
        };
        let compiled = match &self.hooks.local_compiler {
            Some(compiler) => compiler(input, signal.clone()).await,
            None => Err(VccFailureCode::WorkerFailed),
        };
        match compiled {
            Ok(local) => Ok(CompactionResult { retained_tail: summary_preparation.retained_tail.clone(), ..local }),
            Err(code) => Err(CompactionError {
                code: if code == VccFailureCode::Cancelled { SUMMARY_ABORTED } else { SUMMARY_LOCAL_COMPILER },
                message: code.message().to_owned(),
            }),
        }
    }

    /// `usablePrefix()`: the chat's cached prefix when a summary can continue it: the same
    /// model, and the journal's context still ends at the prefix's reply, so the continuation
    /// covers everything the next request would send.
    async fn usable_prefix(&self) -> Option<SideCallPrefix> {
        self.hooks.cached_prefix.as_ref()?;
        let context = self.options.session.build_context().await.ok()?;
        self.usable_prefix_for(&context.messages).await
    }

    /// [`usable_prefix`](Self::usable_prefix) for a context already read.
    async fn usable_prefix_for(&self, messages: &[AgentMessage]) -> Option<SideCallPrefix> {
        let prefix = self.hooks.cached_prefix.as_ref()?().await?;
        if prefix.model_key != side_call_model_key(&self.options.model) {
            return None;
        }
        let tail = match messages.last() {
            Some(AgentMessage::Assistant(tail)) => Some(tail),
            _ => None,
        };
        prefix_continues_context(&prefix, &self.options.model, tail).then_some(prefix)
    }

    fn summary_runtime(&self) -> Arc<dyn SummaryRuntimePort> {
        self.hooks.summary_runtime.clone().unwrap_or_else(|| owned_summary_runtime(Arc::clone(&self.options.runtime)))
    }

    /// `cachedSummary(prefix, preparation, signal, customInstructions)`. It borrows nothing, so a
    /// background summary outlives the turn that started it.
    fn cached_summary(
        &self,
        prefix: SideCallPrefix,
        preparation: &Preparation,
        signal: CancelSignal,
        custom_instructions: Option<String>,
    ) -> BoxFuture<'static, Result<Option<CompactionResult>, CachedSummaryAborted>> {
        let approved = self.hooks.approved_memory_facts.clone().or_else(|| prefix.approved_memory_facts.clone());
        let runtime = self.summary_runtime();
        let model = self.options.model.clone();
        let file_ops = preparation.file_ops.clone();
        let (tokens_before, retained_tail) = (preparation.tokens_before, preparation.retained_tail.clone());
        let reserve_tokens = self.settings.reserve_tokens;
        let now = self.options.clock.now_ms() as f64;
        Box::pin(async move {
            let summary = summary_on_cached_prefix(CachedPrefixSummaryRequest {
                prefix: &prefix,
                model: &model,
                file_ops: &file_ops,
                reserve_tokens,
                signal: &signal,
                custom_instructions: custom_instructions.as_deref(),
                approved_memory_facts: approved.as_ref(),
                now,
                runtime: runtime.as_ref(),
            })
            .await?;
            Ok(summary.map(|result| CompactionResult {
                summary: result.summary,
                tokens_before,
                usage: result.usage,
                retained_tail,
                details: aiden_json::json!({ "readFiles": result.read_files, "modifiedFiles": result.modified_files }),
            }))
        })
    }

    /// Hash of the approved memory fact lines; `None` when the store cannot be read.
    async fn memory_key(&self) -> Option<String> {
        let mut lines = match &self.hooks.approved_memory_facts {
            Some(hook) => hook().await.ok()?,
            None => Vec::new(),
        };
        lines.sort();
        Some(hash_of(&lines))
    }

    /// `appendedSince(snapshot, branch, messages)`: whether the chat has only been appended to
    /// since `snapshot`.
    async fn appended_since(
        &self,
        snapshot: &PrecomputeSnapshot,
        branch: &[SessionEntry],
        messages: &[AgentMessage],
    ) -> bool {
        let covered = snapshot.branch_ids.len();
        snapshot.model_key == side_call_model_key(&self.options.model)
            && branch.len() >= covered
            && branch.iter().zip(&snapshot.branch_ids).all(|(entry, id)| entry.id == *id)
            && latest_compaction(&branch[covered..]).is_none()
            && messages.len() >= snapshot.context_length
            && hash_of(&messages[..snapshot.context_length]) == snapshot.context_key
            && self.memory_key().await.as_ref() == Some(&snapshot.memory_key)
    }

    /// `precomputes()`: the options of a chat that may write or use a background summary at all.
    fn precompute(&self) -> Option<&PrecomputeOptions> {
        let hooks = &self.hooks;
        let instructed = hooks.summary_instructions.is_some()
            && hooks.has_summary_instructions.as_ref().is_none_or(|present| present());
        let applies = self.settings.enabled && !instructed && hooks.engine != CompactionEngine::Vcc;
        hooks.precompute.as_ref().filter(|_| applies)
    }

    /// The trigger, and the share of it past which a background summary starts.
    fn precompute_thresholds(&self, options: &PrecomputeOptions) -> (f64, f64) {
        let trigger = self.options.model.context_window - self.settings.reserve_tokens;
        (trigger, trigger * options.fraction)
    }

    /// `startPrecompute(contextTokens)`: after a turn ends close to the trigger, starts its
    /// summary in the background. A chat whose summary is still usable keeps it. `None` when
    /// nothing starts; the next boundary then compacts as before.
    async fn start_precompute(&self, context_tokens: f64) -> Option<()> {
        let options = self.precompute()?;
        if context_tokens < self.precompute_thresholds(options).1 || !(options.allowed)().await {
            return None;
        }
        let branch = self.options.session.branch().await.ok()?;
        let preparation = prepare_compaction(&branch, self.settings)?;
        let mut summarized = preparation.messages_to_summarize.iter().chain(&preparation.turn_prefix_messages);
        if summarized.all(|message| matches!(message, AgentMessage::System(_))) {
            return None;
        }
        let messages = self.options.session.build_context().await.ok()?.messages;
        if let Some(existing) = options.registry.current(&options.chat_key)
            && self.appended_since(&existing, &branch, &messages).await
        {
            return None;
        }
        let prefix = self.usable_prefix_for(&messages).await?;
        let memory_key = self.memory_key().await?;
        if !(options.allowed)().await {
            return None;
        }
        let snapshot = PrecomputeSnapshot {
            branch_ids: branch.into_iter().map(|entry| entry.id).collect(),
            context_key: hash_of(&messages[..]),
            context_length: messages.len(),
            model_key: prefix.model_key.clone(),
            memory_key,
            overhead_tokens: self.request_overhead_tokens(&prefix),
        };
        options.registry.start(&options.chat_key, snapshot, |signal| {
            let summary = self.cached_summary(prefix, &preparation, signal, None);
            Box::pin(async move { summary.await.ok().flatten() })
        });
        Some(())
    }

    /// `discardStalePrecompute()`: at a turn boundary, drops a background summary the chat moved
    /// away from. A follow-up only appends, so it keeps the summary.
    async fn discard_stale_precompute(&self) {
        let Some(options) = &self.hooks.precompute else { return };
        let Some(snapshot) = options.registry.current(&options.chat_key) else { return };
        let usable = match (self.precompute(), self.options.session.branch().await) {
            (Some(_), Ok(branch)) => match self.options.session.build_context().await {
                Ok(context) => self.appended_since(&snapshot, &branch, &context.messages).await,
                Err(_) => false,
            },
            _ => false,
        };
        if !usable && options.registry.current(&options.chat_key).as_ref() == Some(&snapshot) {
            options.registry.discard(&options.chat_key);
        }
    }

    /// `requestOverheadTokens(prefix)`: the prefix request's tokens besides its messages, as the
    /// provider's count less the estimate of the messages.
    fn request_overhead_tokens(&self, prefix: &SideCallPrefix) -> f64 {
        let mut messages: Vec<AgentMessage> = prefix.messages.iter().cloned().map(AgentMessage::from).collect();
        messages.push(AgentMessage::Assistant(prefix.response.clone()));
        (calculate_context_tokens(&prefix.response.usage) - self.message_tokens(&messages)).max(0.0)
    }

    fn message_tokens(&self, messages: &[AgentMessage]) -> f64 {
        messages.iter().map(estimate_tokens).sum::<f64>() + retained_tail_system_tokens(&self.options.model, messages)
    }

    /// `takePrecomputed(branch, preparation)`: when compaction is due, the chat's finished
    /// background summary if the chat has only been appended to since, with everything after it in
    /// its kept tail. It is used only when that tail stays within twice the keep budget and the
    /// compacted request lands below the share that starts a background summary, so the chat does
    /// not compact again straight away. Anything else is dropped without a word.
    async fn take_precomputed(
        &self,
        branch: &[SessionEntry],
        tokens_before: f64,
        facts: &[String],
    ) -> Option<CompactionResult> {
        let hooked = self.hooks.precompute.as_ref()?;
        let taken = hooked.registry.take(&hooked.chat_key);
        let options = self.precompute()?;
        let (snapshot, mut result) = taken?;
        let messages = self.options.session.build_context().await.ok()?.messages;
        if !self.appended_since(&snapshot, branch, &messages).await {
            return None;
        }
        result.retained_tail.extend(branch[snapshot.branch_ids.len()..].iter().filter_map(compaction_message));
        result.tokens_before = tokens_before;
        let (trigger, start) = self.precompute_thresholds(options);
        let keep = self.settings.keep_recent_tokens;
        let tail_tokens = self.message_tokens(&result.retained_tail);
        if tail_tokens > keep + keep.min((trigger - start).max(0.0)) {
            return None;
        }
        let summary_tokens = estimate_tokens(&compaction_summary_message(&result.summary, tokens_before, 0.0));
        if snapshot.overhead_tokens + summary_tokens + tail_tokens >= start {
            return None;
        }
        let kept = without_stated_memory_facts(&result.summary, facts);
        (!kept.restated && !kept.text.trim().is_empty()).then(|| CompactionResult { summary: kept.text, ..result })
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
        let local = self.hooks.engine == CompactionEngine::Vcc;
        // A summary request leaves system messages out, so a system-only history has nothing to
        // send; the local compiler still replaces it.
        let effective = |m: &AgentMessage| local || !matches!(m, AgentMessage::System(_));
        if require_effective_input
            && !preparation.messages_to_summarize.iter().any(effective)
            && !preparation.turn_prefix_messages.iter().any(effective)
        {
            return Ok(CompactionCheck::default());
        }

        let signal = self.hooks.parent_signal.as_ref().map_or_else(CancelSignal::new, CancelSignal::child);
        lock(&self.state).active_signal = Some(signal.clone());
        let _guard = ActiveSignalGuard(&self.state);

        self.emit(&CompactionEvent::Start { reason });

        let facts = self.collect_memory_facts(&branch).await;
        // A background summary that no longer fits, or states a fact, is dropped without a word, and
        // this compaction runs as usual.
        let precomputed = match reason {
            CompactionReason::Threshold => self.take_precomputed(&branch, preparation.tokens_before, &facts).await,
            _ => None,
        };
        let resolved_instructions = match &precomputed {
            Some(_) => None,
            None => self.resolve_custom_instructions(reason, custom_instructions, &signal).await,
        };
        let summary_preparation = Preparation {
            messages_to_summarize: without_memory_facts(&preparation.messages_to_summarize),
            turn_prefix_messages: without_memory_facts(&preparation.turn_prefix_messages),
            ..preparation
        };

        let now = self.options.clock.now_ms() as f64;
        let summary_runtime = self.summary_runtime();
        // Overflow recovery keeps Pi's isolated request: the prefix it would continue is the one
        // that no longer fits.
        let prefix = if precomputed.is_some() || local || reason == CompactionReason::Overflow {
            None
        } else {
            self.usable_prefix().await
        };
        let cached = match prefix {
            Some(prefix) => {
                match self
                    .cached_summary(prefix, &summary_preparation, signal.clone(), resolved_instructions.clone())
                    .await
                {
                    Ok(cached) => cached,
                    Err(CachedSummaryAborted) => {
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
        let compact_result = if let Some(cached) = precomputed.or(cached) {
            Ok((cached, None))
        } else if local {
            self.compile_local(&branch, &summary_preparation, &signal).await.map(|result| (result, None))
        } else {
            compact_with_budget_recovery(
                &summary_preparation,
                SummaryRequestContext {
                    runtime: summary_runtime.as_ref(),
                    ids: self.options.ids.as_ref(),
                    retry: &self.hooks.summary_retry,
                    callbacks: &self.hooks.summary_retry_callbacks,
                    model: &self.options.model,
                    custom_instructions: resolved_instructions.as_deref(),
                    thinking_level: self.options.thinking_level.as_deref(),
                    signal: &signal,
                    now,
                    local_compiler: self.hooks.local_compiler.as_ref(),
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
        if let aiden_json::Value::Object(details) = &mut result.details {
            details.insert("engine", self.hooks.engine.as_str().into());
            details.insert("version", 1.into());
        }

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

        // A background summary covers messages this checkpoint replaced.
        if let Some(precompute) = &self.hooks.precompute {
            precompute.registry.discard(&precompute.chat_key);
        }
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

    /// Emergency compaction (`compact({ localOnly })`): with `local_only`, only the local engine
    /// compacts; a coordinator that would ask a model does nothing.
    pub async fn compact_emergency(&self, local_only: bool) -> Result<CompactionCheck, AgentError> {
        if local_only && self.hooks.engine != CompactionEngine::Vcc {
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
            return self.run_internal(CompactionReason::Threshold, false, None, false).await;
        }
        if options.starts_background_summary && assistant.stop_reason == StopReason::Stop {
            self.start_precompute(tokens).await;
        }
        Ok(CompactionCheck::default())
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
        self.discard_stale_precompute().await;
        let Ok(context) = self.options.session.build_context().await else {
            return Ok(session_failed_check());
        };
        let Some(previous_assistant) = context.messages.iter().rev().find_map(|m| m.as_assistant()).cloned() else {
            return Ok(CompactionCheck { messages: Some(context.messages), ..CompactionCheck::default() });
        };
        let mut repaired = self
            .check_with_options(
                &previous_assistant,
                CheckOptions {
                    include_aborted: true,
                    allow_provider_retry: false,
                    live: &[],
                    starts_background_summary: false,
                },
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::DEFAULT_COMPACTION_SETTINGS;
    use aiden_agent_testkit::{FauxModel, memory_session, model_with_window, reply, text_reply};

    #[test]
    fn vcc_engine_clamps_default_budgets_even_when_llm_defaults_fit() {
        let llm = feasible_settings_for_engine(DEFAULT_COMPACTION_SETTINGS, 40_960.0, CompactionEngine::Llm)
            .expect("llm fits");
        assert_eq!(llm.reserve_tokens, 16_384.0);
        assert_eq!(llm.keep_recent_tokens, 20_000.0);

        let vcc = feasible_settings_for_engine(DEFAULT_COMPACTION_SETTINGS, 40_960.0, CompactionEngine::Vcc)
            .expect("vcc clamps");
        assert_eq!(vcc.reserve_tokens, 10_240.0);
        assert_eq!(vcc.keep_recent_tokens, 15_360.0);

        // On a 6-token window, explicit reserve=2/keep=2 fits on LLM, but VCC clamps reserve to
        // floor(6 / 4) = 1 < 2 and fails with INSUFFICIENT_RESERVE.
        let tiny = CompactionSettings { enabled: true, reserve_tokens: 2.0, keep_recent_tokens: 2.0 };
        assert!(feasible_settings_for_engine(tiny, 6.0, CompactionEngine::Llm).is_ok());
        assert_eq!(feasible_settings_for_engine(tiny, 6.0, CompactionEngine::Vcc).unwrap_err(), INSUFFICIENT_RESERVE);
    }

    #[tokio::test]
    async fn vcc_coordinator_clamps_effective_threshold_on_40960_window() {
        // On a 40 960-token window with default settings:
        // - LLM keeps reserve=16 384 / keepRecent=20 000 -> threshold = 24 576 (25 000 triggers).
        // - VCC clamps to reserve=10 240 / keepRecent=15 360 -> threshold = 30 720 (25 000 does
        //   NOT trigger; 31 000 DOES trigger locally and writes a "vcc" checkpoint).
        let build = |engine: CompactionEngine| async move {
            let model = FauxModel::with_model(model_with_window(40_960.0), Vec::new());
            model.set_summaries(vec![reply("## Goal\nllm-summary\n\n## Next Steps\n1. Continue.", StopReason::Stop)]);
            let session = memory_session("chat-vcc-clamp");
            // Seed >25 000 tokens of distinct history so both LLM (keep 20 000) and VCC (keep 15 360)
            // have compressible turns before the kept tail.
            for turn in 0..30 {
                let at = 1_000.0 + f64::from(turn) * 10.0;
                let ask = format!(
                    "Task {turn}: inspect module_{turn}.rs and verify invariant_{turn}. {}",
                    format!("Section {turn} records unique row_{turn}_a and checksum_{turn}. ").repeat(40)
                );
                session.append_message(&AgentMessage::user_text(ask, at)).await.unwrap();
                let mut ans = text_reply(&format!(
                    "Completed module_{turn}.rs check {turn}. {}",
                    format!("Confirmed invariant_{turn} with value_{turn}. ").repeat(40)
                ));
                ans.timestamp = at + 1.0;
                session.append_message(&AgentMessage::Assistant(ans)).await.unwrap();
            }
            let coordinator = Coordinator::new(CoordinatorOptions {
                session: session.clone(),
                runtime: Arc::new(model.clone()),
                model: model.model(),
                thinking_level: Some("off".to_owned()),
                settings: DEFAULT_COMPACTION_SETTINGS,
                provider_retry: ProviderRetry::default(),
                clock: aiden_agent_testkit::clock(),
                ids: aiden_agent_testkit::ids(),
                on_event: None,
            })
            .expect("coordinator")
            .with_engine_checked(engine)
            .expect("engine checked")
            .with_local_compiler(crate::vcc::local_compiler(|text| text.to_owned()));
            (coordinator, session, model)
        };

        let mut at_25k = text_reply("Under VCC threshold, over LLM threshold.");
        at_25k.usage.input = 25_000.0;
        at_25k.usage.total_tokens = 25_000.0;
        at_25k.timestamp = 5_000.0;

        let (llm, _llm_session, llm_model) = build(CompactionEngine::Llm).await;
        assert_eq!(llm.effective_settings().reserve_tokens, 16_384.0);
        assert_eq!(llm.effective_settings().keep_recent_tokens, 20_000.0);
        let llm_check = llm.trigger_automatic(&at_25k, &[]).await.expect("llm check");
        assert!(llm_check.compacted, "25 000 > 24 576 triggers LLM compaction");
        assert!(!llm_model.completions().is_empty(), "LLM asked the model for a summary");

        let (vcc, vcc_session, vcc_model) = build(CompactionEngine::Vcc).await;
        assert_eq!(vcc.effective_settings().reserve_tokens, 10_240.0);
        assert_eq!(vcc.effective_settings().keep_recent_tokens, 15_360.0);
        let vcc_under = vcc.trigger_automatic(&at_25k, &[]).await.expect("vcc under check");
        assert!(!vcc_under.compacted, "25 000 <= 30 720 stays under clamped VCC threshold");
        assert!(vcc_model.completions().is_empty());

        let mut at_31k = text_reply("Over VCC threshold.");
        at_31k.usage.input = 31_000.0;
        at_31k.usage.total_tokens = 31_000.0;
        at_31k.timestamp = 6_000.0;
        let vcc_over = vcc.trigger_automatic(&at_31k, &[]).await.expect("vcc over check");
        assert!(vcc_over.compacted, "31 000 > 30 720 triggers VCC compaction: {:?}", vcc_over.error_message);
        assert!(vcc_model.completions().is_empty(), "VCC never asks the model for a summary");
        let branch = vcc_session.branch().await.expect("branch");
        let engines: Vec<&str> = branch
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::Compaction { details, .. } => details.as_ref()?.get("engine")?.as_str(),
                _ => None,
            })
            .collect();
        assert_eq!(engines, vec!["vcc"]);
    }
}
