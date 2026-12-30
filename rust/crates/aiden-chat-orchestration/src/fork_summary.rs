//! Fork summaries (`main/services/fork-summary-service.ts`, `fork-summary-service-main.ts`, and
//! the summary half of `chat-fork-error.ts`).
//!
//! A fork made with "summarize what happened after this point" starts with a `pending` summary
//! (`forkedFrom.summary`, written by `ChatStore::copy_visible_history_with`). This service
//! summarizes the source chat after the fork point on the source's own provider and model, and
//! settles the fork's summary `ready` or `failed`. Only one attempt runs per fork; a cancelled or
//! failed attempt leaves the fork `failed`, so its held sends wait for Retry or Continue without
//! summary.
//!
//! ## Host API
//!
//! - Build one [`ForkSummaryService`] per process with [`ForkSummaryService::new`] over a
//!   [`ForkSummaryDeps`] (the store-backed [`StoreForkSummaryDeps`] is what the desktop and
//!   `aiden serve` use) and a tokio [`Handle`]. Every method is callable from any thread; only
//!   [`ForkSummaryService::run`]'s returned [`ForkSummaryDone`] is a future.
//! - [`ForkSummaryService::run`] starts the attempt in the background (idempotent per chat).
//! - [`ForkSummaryService::cancel`], [`ForkSummaryService::retry`], [`ForkSummaryService::skip`]
//!   are the card's Cancel, Retry and Continue without summary.
//! - [`initialize_fork_summaries`] runs once at startup: a pending summary from before this
//!   process started was interrupted and becomes `failed`.
//! - [`ForkSummaryDeps::published`] fires after every state change (`chats:fork-summary-changed`
//!   with `{ chatId, forkedFrom }` in TS).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::{ModelRuntimePort, SessionEntry, session::EntryKind};
use aiden_chats::store::{ChatStore, ForkSummaryUpdate};
use aiden_compaction::branch_summary::{
    BranchSummaryOptions, BranchSummaryRequest, branch_summary_text, generate_branch_summary,
};
use aiden_compaction::session_store::PiCompactionSessionStore;
use aiden_compaction::{AccountedSummaryRuntime, SummaryRuntimePort};
use aiden_core::{Clock, IdSource};
use aiden_generation_core::messages::{PiModelRef, StandardGrabbedElements, chat_message_to_pi_message};
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, Model};
use aiden_protocol::ChatMessage;
use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use tokio::runtime::Handle;

use crate::projection::Deployment;
use crate::service::ModelCatalog;
use crate::usage::{ResponseUsage, UsageRecorder};

/// `MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS` (`renderer/shared/chat-copy-contract.ts`): also bounds
/// a failure's text.
pub const MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS: usize = 1_000;
/// `MAX_FORK_SUMMARY_TEXT_CHARS`.
pub const MAX_FORK_SUMMARY_TEXT_CHARS: usize = 32_000;
/// `MAX_FORK_SUMMARY_FILES`.
pub const MAX_FORK_SUMMARY_FILES: usize = 200;
/// `MAX_FORK_SUMMARY_PATH_CHARS`.
const MAX_FORK_SUMMARY_PATH_CHARS: usize = 1_024;

/// `FORK_SUMMARY_FAILURES`: failure text Aiden writes itself.
#[derive(Debug, Clone, Copy)]
pub struct ForkSummaryFailures {
    /// `generic`.
    pub generic: &'static str,
    /// `cancelled`.
    pub cancelled: &'static str,
    /// `interrupted`.
    pub interrupted: &'static str,
    /// `sourceGone`.
    pub source_gone: &'static str,
    /// `noModel`.
    pub no_model: &'static str,
    /// `cutGone`.
    pub cut_gone: &'static str,
    /// `nothingAfter`.
    pub nothing_after: &'static str,
    /// `modelUnavailable`.
    pub model_unavailable: &'static str,
    /// `empty`.
    pub empty: &'static str,
}

/// `FORK_SUMMARY_FAILURES`.
pub const FORK_SUMMARY_FAILURES: ForkSummaryFailures = ForkSummaryFailures {
    generic: "The summary could not be generated.",
    cancelled: "Summary cancelled.",
    interrupted: "Summarizing stopped before it finished.",
    source_gone: "The original chat is no longer available.",
    no_model: "The original chat has no model to summarize with.",
    cut_gone: "The fork point is no longer in the original chat.",
    nothing_after: "Nothing happened after this point to summarize.",
    model_unavailable: "The original chat's model is unavailable.",
    empty: "The model returned an empty summary.",
};

impl ForkSummaryFailures {
    /// Every failure text, in TS declaration order.
    pub fn all(&self) -> [&'static str; 9] {
        [
            self.generic,
            self.cancelled,
            self.interrupted,
            self.source_gone,
            self.no_model,
            self.cut_gone,
            self.nothing_after,
            self.model_unavailable,
            self.empty,
        ]
    }
}

/// `FORK_SUMMARY_AIDEN_ERRORS.has(error)`: the failures a paired device may see. Anything else
/// on a failed summary came from a provider and stays on this Mac.
pub fn is_fork_summary_aiden_error(error: &str) -> bool {
    FORK_SUMMARY_FAILURES.all().contains(&error)
}

/// `ForkSummaryStateError`: a summary action found the summary in another state (finished,
/// retried or cancelled elsewhere). The message is safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ForkSummaryStateError(pub String);

/// Why a summary action failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForkSummaryActionError {
    /// [`ForkSummaryStateError`].
    #[error(transparent)]
    State(#[from] ForkSummaryStateError),
    /// The store could not be read or written.
    #[error("{0}")]
    Store(String),
}

/// The source's model and the transport its summary request goes through.
#[derive(Clone)]
pub struct ForkSummaryRuntime {
    /// The resolved model.
    pub model: Model,
    /// The summary transport (`createPiCompactionModels(runtime, …)` without accounting; the
    /// service adds [`ForkSummaryDeps::record_usage`]).
    pub transport: Arc<dyn SummaryRuntimePort>,
    /// The provider runs on this machine or network (usage records it).
    pub local: bool,
}

/// `ForkSummaryServiceDeps`.
#[async_trait]
pub trait ForkSummaryDeps: Send + Sync + 'static {
    /// `getChat(chatId)`.
    fn get_chat(&self, chat_id: &str) -> Option<Object>;
    /// `updateForkSummary(chatId, next)`: `Ok(None)` when refused or the chat has no lineage.
    fn update_fork_summary(
        &self,
        chat_id: &str,
        next: &dyn Fn(Option<&Value>, &Object) -> ForkSummaryUpdate,
    ) -> Result<Option<Object>, String>;
    /// Source journal entries after a copied message, when the journal can prove that boundary.
    async fn journal_entries_after(&self, chat_id: &str, message_id: &str)
    -> Result<Option<Vec<SessionEntry>>, String>;
    /// `skillsEnabled()`.
    fn skills_enabled(&self) -> bool;
    /// `resolveRuntime(providerId, model, signal, conversationId)`.
    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model: &str,
        conversation_id: &str,
    ) -> Result<ForkSummaryRuntime, String>;
    /// `recordUsage(message, runtime)`: one record per finished summary request.
    fn record_usage(&self, _message: &AssistantMessage, _runtime: &ForkSummaryRuntime) {}
    /// Tell every surface about a summary state change.
    fn published(&self, _chat: &Object) {}
    /// A summary could not be settled at all (its fork stays pending until restart), or the
    /// startup recovery failed: `line` is the whole log line (`logger.warn("chat", …)`).
    fn report_failure(&self, _line: &str) {}
}

/// Resolves when an attempt settled (awaitable any number of times, or dropped).
pub type ForkSummaryDone = Shared<BoxFuture<'static, ()>>;

/// What [`ForkSummaryService::new`] runs on.
pub struct ForkSummaryOptions {
    /// The host's dependencies.
    pub deps: Arc<dyn ForkSummaryDeps>,
    /// Where attempts run.
    pub runtime: Handle,
    /// Summary request timestamps.
    pub clock: Arc<dyn Clock>,
    /// Summary request identities.
    pub ids: Arc<dyn IdSource>,
}

struct Running {
    signal: CancelSignal,
    done: ForkSummaryDone,
    token: u64,
}

struct Inner {
    deps: Arc<dyn ForkSummaryDeps>,
    runtime: Handle,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    running: Mutex<HashMap<String, Running>>,
    tokens: AtomicU64,
}

/// `ForkSummaryService`.
#[derive(Clone)]
pub struct ForkSummaryService(Arc<Inner>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why `summarize` gave up: a failure whose message is safe and useful to show on the card, or
/// anything else (the generic failure).
enum Gave {
    Failure(String),
    Other,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max - 1) + "…"` when longer than `max` UTF-16 units.
fn bounded_text(text: &str, max: usize) -> String {
    if utf16_len(text) <= max {
        return text.to_owned();
    }
    let units: Vec<u16> = text.encode_utf16().take(max - 1).collect();
    format!("{}…", String::from_utf16_lossy(&units))
}

/// `boundedFailure(message)`.
fn bounded_failure(message: &str) -> String {
    let text = aiden_shared::js::trim(message);
    let text = if text.is_empty() { FORK_SUMMARY_FAILURES.generic } else { text };
    bounded_text(text, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS)
}

/// `boundedPaths(paths)`.
fn bounded_paths(paths: &[String]) -> Vec<Value> {
    paths
        .iter()
        .filter(|path| !path.is_empty() && utf16_len(path) <= MAX_FORK_SUMMARY_PATH_CHARS)
        .take(MAX_FORK_SUMMARY_FILES)
        .map(|path| Value::from(path.as_str()))
        .collect()
}

/// What `sourceMessagesAfterCut` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceCut {
    /// The last source message the fork copied.
    pub last_copied_id: Option<String>,
    /// The source messages after the cut.
    pub after: Vec<Value>,
}

/// `sourceMessagesAfterCut(source, lineage)`: the source messages after the fork point and the
/// last copied source message. `after` keeps the chosen reply, so what follows starts after it;
/// `before` dropped the chosen prompt, so what follows starts with it.
pub fn source_messages_after_cut(source: &Object, message_id: &str, position: &str) -> Option<SourceCut> {
    let messages = source.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let index = messages.iter().position(|message| message.get("id").and_then(Value::as_str) == Some(message_id))?;
    let start = if position == "after" { index + 1 } else { index };
    let last_copied_id = start
        .checked_sub(1)
        .and_then(|i| messages.get(i))
        .and_then(|message| message.get("id").and_then(Value::as_str))
        .map(str::to_owned);
    Some(SourceCut { last_copied_id, after: messages[start..].to_vec() })
}

/// `visibleEntries(visible, runtime)`: the visible transcript as journal entries.
fn visible_entries(visible: &[Value], model: &Model) -> Vec<SessionEntry> {
    let model = PiModelRef { id: model.id.clone(), api: model.api.clone(), provider: model.provider.clone() };
    let messages: Vec<ChatMessage> = visible
        .iter()
        .filter_map(|message| aiden_json::from_value_ref::<ChatMessage>(message).ok())
        .filter(|message| message.hook_blocked.is_none())
        .collect();
    let mut entries = Vec::with_capacity(messages.len());
    let mut parent: Option<String> = None;
    for message in &messages {
        let value = chat_message_to_pi_message(message, &model, false, false, None, &StandardGrabbedElements);
        let Ok(pi) = aiden_json::from_value::<AgentMessage>(value) else { continue };
        let id = format!("fork-summary-visible-{}", message.id);
        entries.push(SessionEntry {
            id: id.clone(),
            parent_id: parent.replace(id),
            timestamp: message.created_at,
            kind: EntryKind::Message { message: pi },
        });
    }
    entries
}

fn summary_state(summary: Option<&Value>) -> Option<&str> {
    summary.and_then(|summary| summary.get("state")).and_then(Value::as_str)
}

fn summary_instructions(summary: &Value) -> Option<&str> {
    summary.get("instructions").and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// `{ state, afterMessageId, instructions? }`.
fn base_summary(state: &str, summary: &Value) -> Object {
    let mut next = Object::new();
    next.insert("state", state.into());
    if let Some(after) = summary.get("afterMessageId") {
        next.insert("afterMessageId", after.clone());
    }
    if let Some(instructions) = summary_instructions(summary) {
        next.insert("instructions", instructions.into());
    }
    next
}

/// `{ ...summary, state: "failed", error }`.
fn failed_summary(summary: &Value, error: &str) -> Value {
    let mut next = summary.as_object().cloned().unwrap_or_default();
    next.insert("state", "failed".into());
    next.insert("error", error.into());
    Value::Object(next)
}

impl ForkSummaryService {
    /// A service over `options.deps`, running attempts on `options.runtime`.
    pub fn new(options: ForkSummaryOptions) -> Self {
        Self(Arc::new(Inner {
            deps: options.deps,
            runtime: options.runtime,
            clock: options.clock,
            ids: options.ids,
            running: Mutex::new(HashMap::new()),
            tokens: AtomicU64::new(0),
        }))
    }

    /// The host's dependencies.
    pub fn deps(&self) -> &Arc<dyn ForkSummaryDeps> {
        &self.0.deps
    }

    /// `isRunning(chatId)`.
    pub fn is_running(&self, chat_id: &str) -> bool {
        lock(&self.0.running).contains_key(chat_id)
    }

    /// `run(chatId)`: summarize a fork whose summary is pending, in the background. The returned
    /// future resolves once the attempt settles; a second call while one runs joins it.
    pub fn run(&self, chat_id: &str) -> ForkSummaryDone {
        let mut running = lock(&self.0.running);
        if let Some(existing) = running.get(chat_id) {
            return existing.done.clone();
        }
        let signal = CancelSignal::new();
        let token = self.0.tokens.fetch_add(1, Ordering::SeqCst);
        let (settled, wait) = tokio::sync::oneshot::channel::<()>();
        let done: ForkSummaryDone = async move {
            // A dropped sender (a panicked attempt) settles the waiters too.
            wait.await.ok();
        }
        .boxed()
        .shared();
        running.insert(chat_id.to_owned(), Running { signal: signal.clone(), done: done.clone(), token });
        drop(running);
        let inner = self.0.clone();
        let chat_id = chat_id.to_owned();
        self.0.runtime.spawn(async move {
            // Leaves the running map even if the attempt panics.
            let _release = Release { inner: inner.clone(), chat_id: chat_id.clone(), token, settled: Some(settled) };
            if let Err(error) = inner.attempt(&chat_id, &signal).await {
                inner.deps.report_failure(&format!("A fork summary could not be settled. {error}"));
            }
        });
        done
    }

    /// `cancel(chatId)`: stop a running attempt; the fork's summary becomes `failed`. `false`
    /// when none was running.
    pub fn cancel(&self, chat_id: &str) -> bool {
        let running = lock(&self.0.running);
        let Some(operation) = running.get(chat_id) else { return false };
        operation.signal.cancel();
        true
    }

    /// `retry(chatId)`: try a failed summary again with the same focus instructions.
    pub fn retry(&self, chat_id: &str) -> Result<Object, ForkSummaryActionError> {
        let chat = self
            .0
            .deps
            .update_fork_summary(chat_id, &|summary, _| match summary {
                Some(summary) if summary_state(Some(summary)) == Some("failed") => {
                    ForkSummaryUpdate::Set(Value::Object(base_summary("pending", summary)))
                }
                _ => ForkSummaryUpdate::Refuse,
            })
            .map_err(ForkSummaryActionError::Store)?
            .ok_or_else(|| ForkSummaryStateError("This fork has no failed summary to retry.".to_owned()))?;
        self.0.deps.published(&chat);
        drop(self.run(chat_id));
        Ok(chat)
    }

    /// `skip(chatId)`: continue without summary; the fork becomes a plain fork and may send.
    pub fn skip(&self, chat_id: &str) -> Result<Object, ForkSummaryActionError> {
        if self.is_running(chat_id) {
            return Err(ForkSummaryStateError("Cancel the summary before continuing without it.".to_owned()).into());
        }
        let chat = self
            .0
            .deps
            .update_fork_summary(chat_id, &|summary, _| match summary {
                Some(summary) if summary_state(Some(summary)) != Some("ready") => ForkSummaryUpdate::Clear,
                _ => ForkSummaryUpdate::Refuse,
            })
            .map_err(ForkSummaryActionError::Store)?
            .ok_or_else(|| ForkSummaryStateError("This fork has no unfinished summary.".to_owned()))?;
        self.0.deps.published(&chat);
        Ok(chat)
    }

    /// `settleInterrupted(chatId)`: a pending summary with no running attempt was interrupted
    /// (Aiden quit mid-summary). Mark it failed so the fork offers Retry instead of waiting.
    pub fn settle_interrupted(&self, chat_id: &str) -> Result<(), String> {
        if self.is_running(chat_id) {
            return Ok(());
        }
        let chat = self.0.deps.update_fork_summary(chat_id, &|summary, _| match summary {
            Some(summary) if summary_state(Some(summary)) == Some("pending") && !self.is_running(chat_id) => {
                ForkSummaryUpdate::Set(failed_summary(summary, FORK_SUMMARY_FAILURES.interrupted))
            }
            _ => ForkSummaryUpdate::Refuse,
        })?;
        if let Some(chat) = chat {
            self.0.deps.published(&chat);
        }
        Ok(())
    }
}

/// Removes a finished attempt from the running map (if it is still the current one) and wakes
/// its waiters.
struct Release {
    inner: Arc<Inner>,
    chat_id: String,
    token: u64,
    settled: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for Release {
    fn drop(&mut self) {
        {
            let mut running = lock(&self.inner.running);
            if running.get(&self.chat_id).is_some_and(|current| current.token == self.token) {
                running.remove(&self.chat_id);
            }
        }
        if let Some(settled) = self.settled.take() {
            // Nobody waiting is fine.
            settled.send(()).ok();
        }
    }
}

impl Inner {
    async fn attempt(&self, chat_id: &str, signal: &CancelSignal) -> Result<(), String> {
        let outcome: Box<dyn Fn(&Value) -> Value + Send + Sync> = match self.summarize(chat_id, signal).await {
            Ok(None) => return Ok(()),
            Ok(Some((text, read, modified))) => Box::new(move |summary| {
                let mut next = base_summary("ready", summary);
                next.insert("text", text.clone().into());
                next.insert("files", aiden_json::json!({ "read": read.clone(), "modified": modified.clone() }));
                Value::Object(next)
            }),
            Err(cause) => {
                let error = if signal.is_cancelled() {
                    FORK_SUMMARY_FAILURES.cancelled.to_owned()
                } else {
                    match cause {
                        Gave::Failure(message) => bounded_failure(&message),
                        Gave::Other => FORK_SUMMARY_FAILURES.generic.to_owned(),
                    }
                };
                Box::new(move |summary| failed_summary(summary, &error))
            }
        };
        let chat = self.deps.update_fork_summary(chat_id, &|summary, _| match summary {
            Some(summary) if summary_state(Some(summary)) == Some("pending") => {
                ForkSummaryUpdate::Set(outcome(summary))
            }
            _ => ForkSummaryUpdate::Refuse,
        })?;
        if let Some(chat) = chat {
            self.deps.published(&chat);
        }
        Ok(())
    }

    /// The summary text and its bounded file lists, or `None` when the fork has no pending summary.
    async fn summarize(
        &self,
        chat_id: &str,
        signal: &CancelSignal,
    ) -> Result<Option<(String, Vec<Value>, Vec<Value>)>, Gave> {
        let failure = |text: &str| Gave::Failure(text.to_owned());
        let Some(fork) = self.deps.get_chat(chat_id) else { return Ok(None) };
        let Some(lineage) = fork.get("forkedFrom").and_then(Value::as_object) else { return Ok(None) };
        let Some(summary) = lineage.get("summary").filter(|summary| summary_state(Some(summary)) == Some("pending"))
        else {
            return Ok(None);
        };
        let instructions = summary_instructions(summary).map(str::to_owned);
        let source_id = lineage.get("chatId").and_then(Value::as_str).unwrap_or_default();
        let source = self.deps.get_chat(source_id).ok_or_else(|| failure(FORK_SUMMARY_FAILURES.source_gone))?;
        let non_empty =
            |key: &str| source.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
        let (Some(provider_id), Some(model_id)) = (non_empty("providerId"), non_empty("model")) else {
            return Err(failure(FORK_SUMMARY_FAILURES.no_model));
        };
        let message_id = lineage.get("messageId").and_then(Value::as_str).unwrap_or_default();
        let position = lineage.get("position").and_then(Value::as_str).unwrap_or_default();
        let cut = source_messages_after_cut(&source, message_id, position)
            .ok_or_else(|| failure(FORK_SUMMARY_FAILURES.cut_gone))?;
        if cut.after.is_empty() {
            return Err(failure(FORK_SUMMARY_FAILURES.nothing_after));
        }
        let source_chat_id = source.get("id").and_then(Value::as_str).unwrap_or(source_id).to_owned();
        let runtime = self
            .deps
            .resolve_runtime(&provider_id, &model_id, &source_chat_id)
            .await
            .map_err(|_| failure(FORK_SUMMARY_FAILURES.model_unavailable))?;
        if signal.is_cancelled() {
            return Err(Gave::Other);
        }
        // The journal adds tool calls and results the transcript does not show. With skills off
        // its older entries may hold skill content, so use the visible transcript instead, as
        // inference does.
        let journal = match &cut.last_copied_id {
            Some(last) if self.deps.skills_enabled() => {
                self.deps.journal_entries_after(&source_chat_id, last).await.ok().flatten()
            }
            _ => None,
        };
        let entries = match journal {
            Some(journal) if journal.iter().any(|entry| matches!(entry.kind, EntryKind::Message { .. })) => journal,
            _ => visible_entries(&cut.after, &runtime.model),
        };
        let deps = self.deps.clone();
        let accounted_runtime = runtime.clone();
        let transport = AccountedSummaryRuntime::new(
            runtime.transport.clone(),
            Arc::new(move |message: AssistantMessage| {
                deps.record_usage(&message, &accounted_runtime);
                Box::pin(async {})
            }),
        );
        let result = generate_branch_summary(
            &entries,
            &runtime.model,
            BranchSummaryOptions { custom_instructions: instructions.as_deref(), ..BranchSummaryOptions::default() },
            BranchSummaryRequest {
                runtime: &transport,
                ids: self.ids.as_ref(),
                signal,
                now: self.clock.now_ms() as f64,
            },
        )
        .await;
        if signal.is_cancelled() {
            return Err(Gave::Other);
        }
        let result = result.map_err(|error| Gave::Failure(error.message))?;
        let text = branch_summary_text(&result.summary);
        if text.is_empty() {
            return Err(failure(FORK_SUMMARY_FAILURES.empty));
        }
        Ok(Some((
            bounded_text(&text, MAX_FORK_SUMMARY_TEXT_CHARS),
            bounded_paths(&result.read_files),
            bounded_paths(&result.modified_files),
        )))
    }
}

/// `initializeForkSummaries()`: summaries cannot outlive the process, so a fork made before this
/// one started whose summary is still pending was interrupted. Runs in the background on the
/// service's runtime; a failure is reported through [`ForkSummaryDeps::report_failure`].
pub fn initialize_fork_summaries(store: Arc<ChatStore>, service: &ForkSummaryService, process_started_at_ms: f64) {
    let service = service.clone();
    let runtime = service.0.runtime.clone();
    runtime.spawn_blocking(move || {
        if let Err(error) = settle_interrupted_fork_summaries(&store, &service, process_started_at_ms) {
            service.0.deps.report_failure(&format!("Interrupted fork summary recovery failed during startup. {error}"));
        }
    });
}

/// The synchronous body of [`initialize_fork_summaries`]: settles each chat whose indexed
/// lineage holds a pending summary from before `process_started_at_ms`.
pub fn settle_interrupted_fork_summaries(
    store: &ChatStore,
    service: &ForkSummaryService,
    process_started_at_ms: f64,
) -> Result<(), String> {
    for meta in store.list(None).map_err(|error| error.to_string())? {
        let Some(lineage) = meta.get("forkedFrom") else { continue };
        let pending = summary_state(lineage.get("summary")) == Some("pending");
        let at = lineage.get("at").and_then(Value::as_f64).unwrap_or(f64::INFINITY);
        if pending
            && at < process_started_at_ms
            && let Some(id) = meta.get("id").and_then(Value::as_str)
        {
            service.settle_interrupted(id)?;
        }
    }
    Ok(())
}

/// The store-backed [`ForkSummaryDeps`] the desktop and `aiden serve` share
/// (`fork-summary-service-main.ts`).
pub struct StoreForkSummaryDeps {
    /// `chatStore`.
    pub chats: Arc<ChatStore>,
    /// `piCompactionSessionStore` (`None`: hosts with in-memory journals summarize the visible
    /// transcript).
    pub journals: Option<Arc<PiCompactionSessionStore>>,
    /// `resolveModelRuntime`: the configured model.
    pub models: Arc<dyn ModelCatalog>,
    /// The model transport the chat's turns use.
    pub runtime: Arc<dyn ModelRuntimePort>,
    /// `usageStore.record(assistantUsageRecord({ …, source: "compaction" }))`.
    pub usage: Arc<dyn UsageRecorder>,
    /// `configStore.getSettings().skillsEnabled !== false`.
    pub skills_enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `ipcMain.broadcast("chats:fork-summary-changed", { chatId, forkedFrom })`.
    pub published: Arc<dyn Fn(&Object) + Send + Sync>,
    /// `logger.warn("chat", …)`.
    pub report_failure: Arc<dyn Fn(&str) + Send + Sync>,
    /// Usage timestamps.
    pub clock: Arc<dyn Clock>,
}

struct RuntimeTransport(Arc<dyn ModelRuntimePort>);

#[async_trait]
impl SummaryRuntimePort for RuntimeTransport {
    async fn complete_summary(
        &self,
        request: aiden_agent_runtime::CompletionRequest,
        meta: aiden_compaction::SummaryRequestMeta,
    ) -> Result<AssistantMessage, aiden_agent_core::AgentError> {
        let retention = meta.cache_retention.map(aiden_compaction::CacheRetention::to_pi);
        self.0.complete_with_identity(request, meta.session_id, retention).await
    }
}

#[async_trait]
impl ForkSummaryDeps for StoreForkSummaryDeps {
    fn get_chat(&self, chat_id: &str) -> Option<Object> {
        self.chats.get_with_all_files(chat_id).ok().flatten()
    }

    fn update_fork_summary(
        &self,
        chat_id: &str,
        next: &dyn Fn(Option<&Value>, &Object) -> ForkSummaryUpdate,
    ) -> Result<Option<Object>, String> {
        self.chats.update_fork_summary(chat_id, next).map_err(|error| error.to_string())
    }

    async fn journal_entries_after(
        &self,
        chat_id: &str,
        message_id: &str,
    ) -> Result<Option<Vec<SessionEntry>>, String> {
        match &self.journals {
            Some(journals) => {
                aiden_compaction::fork_summary_journal::journal_entries_after(journals, chat_id, message_id).await
            }
            None => Ok(None),
        }
    }

    fn skills_enabled(&self) -> bool {
        (self.skills_enabled)()
    }

    async fn resolve_runtime(
        &self,
        provider_id: &str,
        model: &str,
        _conversation_id: &str,
    ) -> Result<ForkSummaryRuntime, String> {
        let (model, deployment) =
            self.models.resolve(provider_id, model).ok_or_else(|| "The model is not configured.".to_owned())?;
        Ok(ForkSummaryRuntime {
            model,
            transport: Arc::new(RuntimeTransport(self.runtime.clone())),
            local: deployment == Deployment::Local,
        })
    }

    fn record_usage(&self, message: &AssistantMessage, runtime: &ForkSummaryRuntime) {
        let now = self.clock.now_ms() as f64;
        self.usage.record(&ResponseUsage::from_assistant(message, &runtime.model, runtime.local, "compaction", now));
    }

    fn published(&self, chat: &Object) {
        (self.published)(chat);
    }

    fn report_failure(&self, error: &str) {
        (self.report_failure)(error);
    }
}

/// `ChatForkSummaryChanged`: `{ chatId, forkedFrom? }`, the payload of
/// `chats:fork-summary-changed`.
pub fn fork_summary_changed(chat: &Object) -> Value {
    let mut update = Object::new();
    update.insert("chatId", chat.get("id").cloned().unwrap_or(Value::Null));
    if let Some(lineage) = chat.get("forkedFrom") {
        update.insert("forkedFrom", lineage.clone());
    }
    Value::Object(update)
}
