//! `side-call-prefix.ts`: side calls on the parent's cached prefix, and the one helper every
//! one-off call uses so it never writes a cache nobody reads.
//!
//! A side call (a helper fork, a compaction summary, btw, the same-model advisor) is sent as a
//! continuation of the chat's last foreground request: the same model, tools, system, message
//! prefix, `tool_choice` and reasoning, with the parent's reply and the side call's own
//! instruction appended. The provider then reads the prefix the parent already cached instead
//! of writing a new one.
//!
//! The ledger keeps only the latest request per chat, in memory: a copy of its message list
//! (tools are declarations already: a Rust transcript never carries implementations), the
//! replayable options and a hash of the model. It never keeps credentials or headers, never
//! logs content and never persists anything. A prefix that states memory facts is handed out
//! only while every one of them is still approved, so a fact the person removed or turned off is
//! never sent again through a side call. Its caller sends the continuation with the side call's
//! own credentials and signal, and never executes a tool call in the reply.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aiden_agent_core::{AgentError, AssistantEventStream, StreamFn, StreamRequest};
use aiden_core::Clock;
use aiden_pi_ai::prompt_cache_lifetimes::{PromptCacheModel, prompt_cache_ttl_ms};
use aiden_pi_ai::{
    AssistantMessage, AssistantMessageEvent, CacheRetention, Message, MessageContent, Model, SimpleStreamOptions,
    StopReason, ThinkingBudgets,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};

/// `oneOffCallOptions(options)`: options for a call that runs once. Its prompt is never sent
/// again, so a cache write would only cost more; every one-off call goes through here.
pub fn one_off_call_options(options: SimpleStreamOptions) -> SimpleStreamOptions {
    SimpleStreamOptions { cache_retention: Some(CacheRetention::None), ..options }
}

/// `SideCallReplayOptions`: request fields that shape the cached prefix and are safe to replay.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SideCallReplayOptions {
    /// `sessionId`.
    pub session_id: Option<String>,
    /// `reasoning`.
    pub reasoning: Option<String>,
    /// `thinkingBudgets`.
    pub thinking_budgets: Option<ThinkingBudgets>,
    /// `cacheRetention`.
    pub cache_retention: Option<CacheRetention>,
    /// `temperature`.
    pub temperature: Option<f64>,
    /// `transport`.
    pub transport: Option<String>,
    /// `toolChoice`.
    pub tool_choice: Option<String>,
}

/// `ApprovedMemoryFacts`: reads the memory fact lines the chat may still be told now, rendered
/// as the always-on block renders them. Empty when memory is off; an error confirms nothing.
pub type ApprovedMemoryFacts = Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<String>, String>> + Send + Sync>;

/// `SideCallPrefix`: the chat's last completed foreground request, read by a side call.
#[derive(Clone)]
pub struct SideCallPrefix {
    /// The conversation id the parent's runtime was resolved with (the chat id).
    pub conversation_id: String,
    /// Hash of the model's endpoint and configuration; see [`side_call_model_key`].
    pub model_key: String,
    /// `provider`.
    pub provider: String,
    /// `modelId`.
    pub model_id: String,
    /// The parent's normalized request context (system head and tool declarations included),
    /// with a copied message list.
    pub messages: Vec<Message>,
    /// The replayable options.
    pub options: SideCallReplayOptions,
    /// `requestStartedAt`.
    pub request_started_at: f64,
    /// When the provider's documented short-retention cache would lapse.
    pub expires_at: f64,
    /// The parent's reply to that request.
    pub response: AssistantMessage,
    /// Reads the facts the chat may be told now, when the request was recorded with it.
    pub approved_memory_facts: Option<ApprovedMemoryFacts>,
    /// Optional live workspace/permission revision bound when this parent request ran.
    pub workspace_revision: Option<String>,
}

impl std::fmt::Debug for SideCallPrefix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never logs content: only identity and timing.
        f.debug_struct("SideCallPrefix")
            .field("conversation_id", &self.conversation_id)
            .field("provider", &self.provider)
            .field("model_id", &self.model_id)
            .field("messages", &self.messages.len())
            .field("request_started_at", &self.request_started_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// `SideCallPrefixBeginMetadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SideCallPrefixBeginMetadata {
    /// `workspaceRevision`.
    pub workspace_revision: Option<String>,
}

/// The request options [`SideCallPrefixLedger::begin`] reads: pi-ai's `SimpleStreamOptions` plus
/// whether the request carried the callbacks and opaque authority a replay could not reproduce
/// (`onPayload`, `transformHeaders`, `env`, `deferred`) and whether its signal already aborted.
#[derive(Debug, Clone, Default)]
pub struct SideCallRequestOptions {
    /// The plain stream options.
    pub stream: SimpleStreamOptions,
    /// `transport`.
    pub transport: Option<String>,
    /// `onPayload` was set.
    pub on_payload: bool,
    /// `transformHeaders` was set.
    pub transform_headers: bool,
    /// `env` was set.
    pub env: bool,
    /// `deferred` was set.
    pub deferred: bool,
    /// `signal.aborted`.
    pub aborted: bool,
}

impl From<SimpleStreamOptions> for SideCallRequestOptions {
    fn from(stream: SimpleStreamOptions) -> Self {
        Self { stream, ..Self::default() }
    }
}

/// `sideCallModelKey(model)`: identifies the model a request went to, without keeping its
/// headers. Two runtimes with equal keys render the same request body for the same context.
pub fn side_call_model_key(model: &Model) -> String {
    let mut identity = aiden_json::to_value(model).unwrap_or(aiden_json::Value::Null);
    if let Some(object) = identity.as_object_mut() {
        object.remove("headers");
    }
    let mut hasher = Sha256::new();
    hasher.update(aiden_json::to_string(&identity).as_bytes());
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `MEMORY_LINE` (`^- \[memory:([^\]]*)\]`).
fn is_memory_line(line: &str) -> bool {
    line.strip_prefix("- [memory:").is_some_and(|rest| rest.contains(']'))
}

fn memory_lines(block: &str) -> impl Iterator<Item = &str> {
    block.split('\n').filter(|line| is_memory_line(line))
}

fn texts_of(content: &MessageContent) -> Vec<String> {
    match content {
        MessageContent::Text(text) => vec![text.clone()],
        MessageContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                aiden_pi_ai::Content::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect(),
    }
}

/// `memoryFactLinesIn(context)`: every memory fact line the request states, in system (its text
/// and sections) and in user messages, where a `<state_update>` names the facts added since the
/// head. Tool results are not scanned; a recall result is the tool's output.
pub fn memory_fact_lines_in(messages: &[Message]) -> Vec<String> {
    let mut texts = Vec::new();
    for message in messages {
        match message {
            Message::System(system) => {
                texts.extend(texts_of(&system.content));
                for section in system.sections.iter().flat_map(aiden_json::Object::values) {
                    if let Some(text) = section.as_str() {
                        texts.push(text.to_owned());
                    }
                }
            }
            Message::User(user) => texts.extend(texts_of(&user.content)),
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for text in &texts {
        for line in memory_lines(text) {
            if seen.insert(line.to_owned()) {
                out.push(line.to_owned());
            }
        }
    }
    out
}

/// `memoryFactsStillApproved(facts, approvedMemoryFacts)`: a request that states none needs no
/// reader; one that states any is refused without a reader, or when the reader fails.
pub async fn memory_facts_still_approved(facts: &[String], approved: Option<&ApprovedMemoryFacts>) -> bool {
    if facts.is_empty() {
        return true;
    }
    let Some(approved) = approved else { return false };
    match approved().await {
        Ok(lines) => {
            let approved: HashSet<String> = lines.into_iter().collect();
            facts.iter().all(|line| approved.contains(line))
        }
        // A store that cannot be read confirms nothing.
        Err(_) => false,
    }
}

/// `replayable(model, options)`: whether a request can be replayed faithfully without retaining
/// callbacks, headers or opaque authority. Matches the cache-warming rule.
pub(crate) fn replayable(model: &Model, options: Option<&SideCallRequestOptions>) -> bool {
    let Some(options) = options else { return true };
    !(options.stream.cache_retention == Some(CacheRetention::None)
        || !options.stream.headers.is_empty()
        || options.on_payload
        || options.transform_headers
        || options.stream.sampling_params.is_some()
        || options.stream.metadata.is_some()
        || options.env
        || options.deferred
        || model.sampling_params.is_some())
}

/// The TTL source a ledger reads (`promptCacheTtlMs` by default).
pub type SideCallTtl = Arc<dyn Fn(&Model, Option<CacheRetention>) -> f64 + Send + Sync>;

/// `createSideCallPrefixLedger` settings.
#[derive(Clone, Default)]
pub struct SideCallPrefixLedgerSettings {
    /// `maxChats` (default 8).
    pub max_chats: Option<usize>,
    /// `now` (default the system clock).
    pub now: Option<Arc<dyn Fn() -> f64 + Send + Sync>>,
    /// `ttlMs` (default [`prompt_cache_ttl_ms`]).
    pub ttl_ms: Option<SideCallTtl>,
}

/// `promptCacheTtlMs(model, retention)` over a full `Model`.
pub fn model_prompt_cache_ttl_ms(model: &Model, retention: Option<CacheRetention>) -> f64 {
    prompt_cache_ttl_ms(&PromptCacheModel::from(model), retention.unwrap_or(CacheRetention::Short))
}

struct PendingEntry {
    serial: u64,
    prefix: SideCallPrefix,
    /// Unset until the reply arrives.
    responded: bool,
    /// The memory fact lines the request states, in system or a user message.
    memory_facts: Vec<String>,
}

#[derive(Default)]
struct LedgerState {
    /// Insertion-ordered (oldest first), as a JS `Map` iterates.
    entries: VecDeque<(String, PendingEntry)>,
    next_serial: u64,
}

impl LedgerState {
    fn get(&self, key: &str) -> Option<&PendingEntry> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, e)| e)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut PendingEntry> {
        self.entries.iter_mut().find(|(k, _)| k == key).map(|(_, e)| e)
    }

    fn delete(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    fn serial_of(&self, key: &str) -> Option<u64> {
        self.get(key).map(|e| e.serial)
    }
}

/// The callback for a request's reply ([`SideCallPrefixLedger::begin`]).
pub type SideCallFinished = Box<dyn FnOnce(&AssistantMessage) + Send>;

/// `SideCallPrefixLedger` (`createSideCallPrefixLedger`).
#[derive(Clone)]
pub struct SideCallPrefixLedger {
    max_chats: usize,
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    ttl_ms: SideCallTtl,
    state: Arc<Mutex<LedgerState>>,
}

impl std::fmt::Debug for SideCallPrefixLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SideCallPrefixLedger").field("max_chats", &self.max_chats).finish_non_exhaustive()
    }
}

impl Default for SideCallPrefixLedger {
    fn default() -> Self {
        Self::new(SideCallPrefixLedgerSettings::default())
    }
}

fn system_now() -> f64 {
    aiden_core::SystemClock::new().now_ms() as f64
}

impl SideCallPrefixLedger {
    /// `createSideCallPrefixLedger(settings)`.
    pub fn new(settings: SideCallPrefixLedgerSettings) -> Self {
        Self {
            max_chats: settings.max_chats.unwrap_or(8),
            now: settings.now.unwrap_or_else(|| Arc::new(system_now)),
            ttl_ms: settings.ttl_ms.unwrap_or_else(|| Arc::new(model_prompt_cache_ttl_ms)),
            state: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LedgerState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sweep(&self, state: &mut LedgerState) {
        let at = (self.now)();
        state.entries.retain(|(_, entry)| at < entry.prefix.expires_at);
    }

    /// `begin(chatKey, model, context, options, approvedMemoryFacts, metadata)`: called when a
    /// foreground request is dispatched. Returns the callback for its reply. A request that
    /// cannot be replayed clears the chat's entry. Without `approved_memory_facts`, a request
    /// that states a memory fact is never handed out.
    pub fn begin(
        &self,
        chat_key: &str,
        model: &Model,
        messages: &[Message],
        options: Option<&SideCallRequestOptions>,
        approved_memory_facts: Option<ApprovedMemoryFacts>,
        metadata: Option<&SideCallPrefixBeginMetadata>,
    ) -> SideCallFinished {
        let mut state = self.lock();
        state.delete(chat_key);
        self.sweep(&mut state);
        // The parent's entry lives as long as the retention it was written with.
        let ttl = (self.ttl_ms)(model, options.and_then(|o| o.stream.cache_retention));
        // Without a documented lifetime there is no way to tell a warm prefix from a cold one,
        // and a cold continuation costs more than the isolated call it replaces.
        if !ttl.is_finite() || ttl <= 0.0 || options.is_some_and(|o| o.aborted) || !replayable(model, options) {
            return Box::new(|_| {});
        }
        let request_started_at = (self.now)();
        let stream = options.map(|o| &o.stream);
        state.next_serial += 1;
        let serial = state.next_serial;
        let entry = PendingEntry {
            serial,
            prefix: SideCallPrefix {
                conversation_id: chat_key.to_owned(),
                model_key: side_call_model_key(model),
                provider: model.provider.clone(),
                model_id: model.id.clone(),
                messages: messages.to_vec(),
                options: SideCallReplayOptions {
                    session_id: stream.and_then(|s| s.session_id.clone()),
                    reasoning: stream.and_then(|s| s.reasoning.clone()),
                    thinking_budgets: stream.and_then(|s| s.thinking_budgets.clone()),
                    cache_retention: stream.and_then(|s| s.cache_retention),
                    temperature: stream.and_then(|s| s.temperature),
                    transport: options.and_then(|o| o.transport.clone()),
                    tool_choice: stream.and_then(|s| s.tool_choice.clone()),
                },
                request_started_at,
                expires_at: request_started_at + ttl,
                response: AssistantMessage::pending(model, request_started_at),
                approved_memory_facts,
                workspace_revision: metadata.and_then(|m| m.workspace_revision.clone()).filter(|r| !r.is_empty()),
            },
            responded: false,
            memory_facts: memory_fact_lines_in(messages),
        };
        state.entries.push_back((chat_key.to_owned(), entry));
        while state.entries.len() > self.max_chats {
            state.entries.pop_front();
        }
        drop(state);
        let ledger = self.clone();
        let key = chat_key.to_owned();
        Box::new(move |message: &AssistantMessage| {
            let mut state = ledger.lock();
            if state.serial_of(&key) != Some(serial) {
                return;
            }
            if matches!(message.stop_reason, StopReason::Error | StopReason::Aborted) {
                state.delete(&key);
                return;
            }
            if let Some(entry) = state.get_mut(&key) {
                entry.prefix.response = message.clone();
                entry.responded = true;
            }
        })
    }

    /// `latest(chatKey)`: the chat's last completed request while its cache is still live and
    /// every memory fact it states is still approved.
    pub async fn latest(&self, chat_key: &str) -> Option<SideCallPrefix> {
        let (serial, prefix, facts) = {
            let mut state = self.lock();
            self.sweep(&mut state);
            let entry = state.get(chat_key)?;
            if !entry.responded {
                return None;
            }
            (entry.serial, entry.prefix.clone(), entry.memory_facts.clone())
        };
        if !memory_facts_still_approved(&facts, prefix.approved_memory_facts.as_ref()).await {
            // A removed fact never comes back, so neither can this request.
            let mut state = self.lock();
            if state.serial_of(chat_key) == Some(serial) {
                state.delete(chat_key);
            }
            return None;
        }
        // The chat may have moved on, or the cache lapsed, during the read.
        let state = self.lock();
        if state.serial_of(chat_key) != Some(serial) || (self.now)() >= prefix.expires_at {
            return None;
        }
        Some(prefix)
    }

    /// `forget(chatKey)`.
    pub fn forget(&self, chat_key: &str) {
        self.lock().delete(chat_key);
    }
}

/// `chatSideCallPrefixes`: one ledger per process, for the desktop's foreground chats.
pub fn chat_side_call_prefixes() -> &'static SideCallPrefixLedger {
    static LEDGER: LazyLock<SideCallPrefixLedger> = LazyLock::new(SideCallPrefixLedger::default);
    &LEDGER
}

/// `chatPromptPrefixCompacted(chatId)` (`chat-prompt-cache-state.ts`): a completed compaction
/// rewrote the chat's prefix on purpose, so no side call continues the pre-compaction request.
pub fn chat_prompt_prefix_compacted(chat_id: &str) {
    chat_side_call_prefixes().forget(chat_id);
    crate::cache_telemetry::chat_prompt_cache_telemetry().reset(chat_id);
}

/// `forgetChatPromptCacheState(chatId)`: the chat was deleted or its context profile dropped.
pub fn forget_chat_prompt_cache_state(chat_id: &str) {
    chat_side_call_prefixes().forget(chat_id);
    crate::cache_telemetry::chat_prompt_cache_telemetry().forget(chat_id);
}

/// `withSideCallPrefixLedger(streamFn, { ledger, chatKey, approvedMemoryFacts, workspaceRevision })`:
/// records each foreground request on the ledger as it is dispatched, and its reply when the
/// stream ends.
#[derive(Clone)]
pub struct SideCallPrefixStream {
    inner: Arc<dyn StreamFn>,
    ledger: SideCallPrefixLedger,
    chat_key: String,
    approved_memory_facts: Option<ApprovedMemoryFacts>,
    workspace_revision: Option<String>,
    /// The retention the wrapped transport asks the provider for (the request itself does not
    /// carry it in Rust's `StreamRequest`).
    cache_retention: Option<CacheRetention>,
}

impl SideCallPrefixStream {
    /// Wrap `inner`.
    pub fn new(inner: Arc<dyn StreamFn>, ledger: SideCallPrefixLedger, chat_key: impl Into<String>) -> Self {
        Self {
            inner,
            ledger,
            chat_key: chat_key.into(),
            approved_memory_facts: None,
            workspace_revision: None,
            cache_retention: None,
        }
    }

    /// `approvedMemoryFacts`.
    pub fn with_approved_memory_facts(mut self, approved: ApprovedMemoryFacts) -> Self {
        self.approved_memory_facts = Some(approved);
        self
    }

    /// `workspaceRevision`.
    pub fn with_workspace_revision(mut self, revision: Option<String>) -> Self {
        self.workspace_revision = revision.filter(|r| !r.is_empty());
        self
    }

    /// The retention the wrapped transport sends (e.g. `long` for a chat that keeps its cache
    /// for an hour); unset means the provider default ("short").
    pub fn with_cache_retention(mut self, retention: Option<CacheRetention>) -> Self {
        self.cache_retention = retention;
        self
    }
}

#[async_trait]
impl StreamFn for SideCallPrefixStream {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let options = SideCallRequestOptions {
            stream: SimpleStreamOptions {
                session_id: request.session_id.clone(),
                reasoning: request.reasoning.clone(),
                // The request's own retention, else the one the wrapped transport sends.
                cache_retention: request.cache_retention.or(self.cache_retention),
                tool_choice: request.tool_choice.clone(),
                ..SimpleStreamOptions::default()
            },
            aborted: request.signal.is_cancelled(),
            ..SideCallRequestOptions::default()
        };
        let metadata = self
            .workspace_revision
            .as_ref()
            .map(|revision| SideCallPrefixBeginMetadata { workspace_revision: Some(revision.clone()) });
        let finished = self.ledger.begin(
            &self.chat_key,
            &request.model,
            &request.messages,
            Some(&options),
            self.approved_memory_facts.clone(),
            metadata.as_ref(),
        );
        let stream = match self.inner.stream(request).await {
            Ok(stream) => stream,
            Err(error) => {
                self.ledger.forget(&self.chat_key);
                return Err(error);
            }
        };
        // TS `stream.result().then(finished).catch(() => ledger.forget(chatKey))`: a stream that
        // ends or is dropped without a reply forgets the chat's entry.
        let mut guard =
            ReplyGuard { ledger: self.ledger.clone(), chat_key: self.chat_key.clone(), finished: Some(finished) };
        let watched = stream.map(move |event| {
            match &event {
                AssistantMessageEvent::Done { message, .. } => guard.finish(message),
                AssistantMessageEvent::Error { error, .. } => guard.finish(error),
                _ => {}
            }
            event
        });
        Ok(Box::pin(watched))
    }
}

struct ReplyGuard {
    ledger: SideCallPrefixLedger,
    chat_key: String,
    finished: Option<SideCallFinished>,
}

impl ReplyGuard {
    fn finish(&mut self, message: &AssistantMessage) {
        if let Some(done) = self.finished.take() {
            done(message);
        }
    }
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        if self.finished.take().is_some() {
            self.ledger.forget(&self.chat_key);
        }
    }
}

/// `SideCallContinuationOptions`.
#[derive(Debug, Clone, Default)]
pub struct SideCallContinuationOptions {
    /// `apiKey`.
    pub api_key: Option<String>,
    /// `headers`.
    pub headers: Vec<(String, Option<String>)>,
    /// `maxTokens`.
    pub max_tokens: Option<f64>,
    /// `timeoutMs`.
    pub timeout_ms: Option<f64>,
    /// `maxRetries`.
    pub max_retries: Option<u32>,
    /// `maxRetryDelayMs`.
    pub max_retry_delay_ms: Option<f64>,
}

/// The options a continuation sends (pi-ai `SimpleStreamOptions` plus the replayed `transport`
/// and `disableContinuation`, which Rust's stream options do not carry).
#[derive(Debug, Clone, Default)]
pub struct SideCallContinuationRequestOptions {
    /// The stream options.
    pub stream: SimpleStreamOptions,
    /// `transport`.
    pub transport: Option<String>,
    /// `disableContinuation`: always true.
    pub disable_continuation: bool,
    /// `timeoutMs`.
    pub timeout_ms: Option<f64>,
    /// `maxRetries`.
    pub max_retries: Option<u32>,
    /// `maxRetryDelayMs`.
    pub max_retry_delay_ms: Option<f64>,
}

/// One continuation request: the parent's messages and reply with the appended messages, and
/// the parent's replayable options.
#[derive(Debug, Clone)]
pub struct SideCallContinuation {
    /// The request's messages.
    pub messages: Vec<Message>,
    /// The request's options.
    pub options: SideCallContinuationRequestOptions,
}

/// `sideCallContinuation(prefix, append, call)`: the request a side call sends. Side calls
/// always ask for the default ("short") retention, even after a parent that kept its cache for
/// an hour: the call reads the parent's entry, and only the few tokens it adds are written. It
/// does not replace the conversation's server-side continuation state.
pub fn side_call_continuation(
    prefix: &SideCallPrefix,
    append: &[Message],
    call: &SideCallContinuationOptions,
) -> SideCallContinuation {
    let replay = &prefix.options;
    let mut messages = prefix.messages.clone();
    messages.push(Message::Assistant(prefix.response.clone()));
    messages.extend(append.iter().cloned());
    SideCallContinuation {
        messages,
        options: SideCallContinuationRequestOptions {
            stream: SimpleStreamOptions {
                session_id: replay.session_id.clone(),
                thinking_budgets: replay.thinking_budgets.clone(),
                temperature: replay.temperature,
                tool_choice: replay.tool_choice.clone(),
                cache_retention: Some(CacheRetention::Short),
                reasoning: replay.reasoning.clone().filter(|r| !r.is_empty()),
                api_key: call.api_key.clone(),
                headers: call.headers.clone(),
                max_tokens: call.max_tokens,
                ..SimpleStreamOptions::default()
            },
            transport: replay.transport.clone(),
            disable_continuation: true,
            timeout_ms: call.timeout_ms,
            max_retries: call.max_retries,
            max_retry_delay_ms: call.max_retry_delay_ms,
        },
    }
}

/// `prefixContinuesContext(prefix, model, messages)`: whether a request sent as `prefix`'s
/// continuation covers everything the next request built from `tail` would send: the prefix
/// went to `model`, and the context still ends at the prefix's reply.
pub fn prefix_continues_context(prefix: &SideCallPrefix, model: &Model, tail: Option<&AssistantMessage>) -> bool {
    if prefix.model_key != side_call_model_key(model) {
        return false;
    }
    let reply = &prefix.response;
    tail.is_some_and(|tail| {
        tail.timestamp == reply.timestamp
            && tail.provider == reply.provider
            && tail.model == reply.model
            && tail.stop_reason == reply.stop_reason
    })
}
