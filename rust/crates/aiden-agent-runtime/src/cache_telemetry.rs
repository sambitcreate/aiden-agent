//! `pi-cache-telemetry.ts`: prompt-cache miss attribution.
//!
//! Miss detection follows Pi's `detectCacheMiss()`: a request counts as a miss when it re-billed
//! more than the noise floor of the previous request's prompt tokens. Attribution compares a
//! fingerprint of each request's normalized transcript with the previous request in the same chat
//! and names the first section that differed, in the order a provider caches them: tools, then
//! each leading system section, then the message history. Only salted hashes, section names,
//! counts and timings are kept; never text.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::{AgentError, AssistantEventStream, StreamFn, StreamRequest};
use aiden_core::{Clock, IdSource};
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, AssistantMessageEvent, CacheRetention, Message, Model, SystemMessage, Usage};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::side_call_prefix::model_prompt_cache_ttl_ms;

/// Pi's prompt-cache TTL, used when the model has no documented lifetime.
pub const PROMPT_CACHE_TTL_MS: f64 = 5.0 * 60.0 * 1_000.0;
/// Pi's noise floor: misses at or below this are cache breakpoint granularity.
pub const PROMPT_CACHE_MISS_NOISE_FLOOR_TOKENS: f64 = 1_024.0;
const DEFAULT_MAX_CHATS: usize = 256;

/// `PromptCacheMissSource`: where a miss came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptCacheMissSource {
    /// The model changed.
    Model,
    /// The requested retention changed.
    Retention,
    /// The tool declarations changed.
    Tools,
    /// `system:<name>`: a leading system section (`base` is the base prompt text).
    System(String),
    /// A message in the history changed.
    Messages,
    /// The cache lifetime lapsed.
    Ttl,
    /// Every hashed section matched and the cache had not expired.
    Unknown,
}

impl std::fmt::Display for PromptCacheMissSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Model => f.write_str("model"),
            Self::Retention => f.write_str("retention"),
            Self::Tools => f.write_str("tools"),
            Self::System(name) => write!(f, "system:{name}"),
            Self::Messages => f.write_str("messages"),
            Self::Ttl => f.write_str("ttl"),
            Self::Unknown => f.write_str("unknown"),
        }
    }
}

impl Serialize for PromptCacheMissSource {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// `PromptCacheModelRef`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptCacheModelRef {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub id: String,
    /// Catalog cache-read dollars per million tokens.
    pub cache_read_per_million: Option<f64>,
}

impl From<&Model> for PromptCacheModelRef {
    fn from(model: &Model) -> Self {
        Self {
            provider: model.provider.clone(),
            id: model.id.clone(),
            cache_read_per_million: Some(model.cost.cache_read),
        }
    }
}

/// `PromptCacheResponse`: the part of an assistant response the miss rules read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptCacheResponse {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Epoch ms.
    pub timestamp: f64,
    /// Billed usage.
    pub usage: Usage,
}

impl From<&AssistantMessage> for PromptCacheResponse {
    fn from(message: &AssistantMessage) -> Self {
        Self {
            provider: message.provider.clone(),
            model: message.model.clone(),
            timestamp: message.timestamp,
            usage: message.usage.clone(),
        }
    }
}

impl PromptCacheResponse {
    fn prompt_tokens(&self) -> f64 {
        self.usage.input + self.usage.cache_read + self.usage.cache_write
    }

    fn model_key(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
}

#[derive(Debug, Clone)]
struct PreviousRequest {
    prompt_tokens: f64,
    model_key: String,
    timestamp: f64,
    reported_cache: bool,
}

struct Measurement {
    missed_tokens: f64,
    missed_cost: f64,
    idle_ms: f64,
    model_changed: bool,
}

/// Pi's `detectMiss`, one response against the previous request.
fn measure_miss(
    previous: Option<&PreviousRequest>,
    message: &PromptCacheResponse,
    catalog_cache_read: Option<f64>,
) -> Option<Measurement> {
    let previous = previous?;
    let usage = &message.usage;
    let prompt_tokens = message.prompt_tokens();
    if prompt_tokens <= 0.0 || (usage.cache_read + usage.cache_write == 0.0 && !previous.reported_cache) {
        return None;
    }
    let missed_tokens = previous.prompt_tokens.min(prompt_tokens) - usage.cache_read;
    if missed_tokens <= PROMPT_CACHE_MISS_NOISE_FLOOR_TOKENS {
        return None;
    }
    let paid_tokens = usage.input + usage.cache_write;
    let paid_per_token =
        if paid_tokens > 0.0 { (usage.cost.input + usage.cost.cache_write) / paid_tokens } else { 0.0 };
    let read_per_token = if usage.cache_read > 0.0 {
        usage.cost.cache_read / usage.cache_read
    } else {
        catalog_cache_read.unwrap_or(0.0) / 1_000_000.0
    };
    Some(Measurement {
        missed_tokens,
        missed_cost: missed_tokens * (paid_per_token - read_per_token).max(0.0),
        idle_ms: (message.timestamp - previous.timestamp).max(0.0),
        model_changed: message.model_key() != previous.model_key,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SectionHash {
    name: String,
    hash: String,
}

/// `PromptPrefixFingerprint`: section hashes of one request.
#[derive(Debug, Clone)]
struct Fingerprint {
    model: String,
    retention: &'static str,
    tools: String,
    /// Leading system sections in wire order.
    system: Vec<SectionHash>,
    /// One role and hash per message after the leading system message.
    messages: Vec<(&'static str, String)>,
}

struct Difference {
    source: PromptCacheMissSource,
    message: Option<(usize, &'static str)>,
    previous_hash: String,
    current_hash: String,
}

/// A per-process salt: a 12-hex prefix of an unsalted hash of a short, guessable section would
/// confirm its text to anyone who sees the log line.
static HASH_SALT: LazyLock<String> = LazyLock::new(|| aiden_core::RandomIds.uuid());

fn short_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(HASH_SALT.as_bytes());
    hasher.update(text.as_bytes());
    hasher.finalize().iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

fn json_hash<T: Serialize>(value: &T) -> String {
    short_hash(&aiden_json::to_value(value).map(|v| aiden_json::to_string(&v)).unwrap_or_default())
}

/// `promptSectionLabel(name)`: section names can carry a per-generation nonce; a label keeps only
/// the stable stem.
pub fn prompt_section_label(name: &str) -> String {
    const UUID_LEN: usize = 36;
    let stem = name
        .len()
        .checked_sub(UUID_LEN)
        .filter(|start| name.is_char_boundary(*start))
        .filter(|start| {
            name[*start..].bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            })
        })
        .map_or(name, |start| {
            let head = &name[..start];
            head.strip_suffix('-').unwrap_or(head)
        });
    if stem.is_empty() { "section".to_owned() } else { stem.to_owned() }
}

fn object(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut out = Object::new();
    for (key, value) in entries {
        out.insert(key, value);
    }
    Value::Object(out)
}

fn json<T: Serialize>(value: &T) -> Value {
    aiden_json::to_value(value).unwrap_or(Value::Null)
}

/// The fields of a message a provider serializes; usage, timestamps and details are left out.
fn message_shape(message: &Message) -> (&'static str, Value) {
    match message {
        Message::System(m) => (
            "system",
            object([
                ("content", json(&m.content)),
                ("sections", json(&m.sections)),
                ("toolsAdded", json(&m.tools_added)),
                ("toolsRemoved", json(&m.tools_removed)),
            ]),
        ),
        Message::User(m) => ("user", object([("role", Value::from("user")), ("content", json(&m.content))])),
        Message::Assistant(m) => {
            ("assistant", object([("role", Value::from("assistant")), ("content", json(&m.content))]))
        }
        Message::ToolResult(m) => (
            "toolResult",
            object([
                ("role", Value::from("toolResult")),
                ("toolCallId", Value::from(m.tool_call_id.as_str())),
                ("toolName", Value::from(m.tool_name.as_str())),
                ("isError", Value::from(m.is_error)),
                ("content", json(&m.content)),
            ]),
        ),
    }
}

fn system_sections(leading: &SystemMessage) -> Vec<SectionHash> {
    let mut out = vec![SectionHash { name: "base".to_owned(), hash: json_hash(&leading.content) }];
    if let Some(sections) = &leading.sections {
        out.extend(sections.iter().map(|(name, value)| SectionHash {
            name: prompt_section_label(name),
            hash: value.as_str().map_or_else(|| json_hash(value), short_hash),
        }));
    }
    out
}

fn retention_label(retention: Option<CacheRetention>) -> &'static str {
    match retention {
        None => "default",
        Some(CacheRetention::None) => "none",
        Some(CacheRetention::Short) => "short",
        Some(CacheRetention::Long) => "long",
    }
}

fn fingerprint(messages: &[Message], model: &PromptCacheModelRef, retention: Option<CacheRetention>) -> Fingerprint {
    let (leading, history) = match messages.split_first() {
        Some((Message::System(system), rest)) => (Some(system), rest),
        _ => (None, messages),
    };
    Fingerprint {
        model: format!("{}/{}", model.provider, model.id),
        retention: retention_label(retention),
        tools: json_hash(&leading.and_then(|l| l.tools_added.as_ref())),
        system: leading.map(system_sections).unwrap_or_default(),
        messages: history
            .iter()
            .map(|message| {
                let (role, shape) = message_shape(message);
                (role, short_hash(&aiden_json::to_string(&shape)))
            })
            .collect(),
    }
}

/// `diffPromptPrefix`: the first section, in cache order, where `current` stopped extending
/// `previous`.
fn diff(previous: &Fingerprint, current: &Fingerprint) -> Option<Difference> {
    let plain = |source, previous_hash: String, current_hash: String| {
        Some(Difference { source, message: None, previous_hash, current_hash })
    };
    if previous.model != current.model {
        return plain(PromptCacheMissSource::Model, short_hash(&previous.model), short_hash(&current.model));
    }
    if previous.retention != current.retention {
        return plain(PromptCacheMissSource::Retention, previous.retention.to_owned(), current.retention.to_owned());
    }
    if previous.tools != current.tools {
        return plain(PromptCacheMissSource::Tools, previous.tools.clone(), current.tools.clone());
    }
    for index in 0..previous.system.len().max(current.system.len()) {
        let (before, after) = (previous.system.get(index), current.system.get(index));
        if before == after {
            continue;
        }
        let name = after.or(before).map(|section| section.name.clone()).unwrap_or_default();
        let hash = |section: Option<&SectionHash>| section.map(|s| s.hash.clone()).unwrap_or_default();
        return plain(PromptCacheMissSource::System(name), hash(before), hash(after));
    }
    let offset = usize::from(!current.system.is_empty() || !previous.system.is_empty());
    // A request that ends earlier still reuses the shared prefix.
    for (index, (before, after)) in previous.messages.iter().zip(&current.messages).enumerate() {
        if before.1 != after.1 {
            return Some(Difference {
                source: PromptCacheMissSource::Messages,
                message: Some((index + offset, after.0)),
                previous_hash: before.1.clone(),
                current_hash: after.1.clone(),
            });
        }
    }
    None
}

/// `PromptCacheMissReport`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCacheMissReport {
    /// Prompt tokens billed again.
    pub missed_tokens: f64,
    /// Their extra cost in dollars.
    pub missed_cost: f64,
    /// Idle time since the previous request or warm.
    pub idle_ms: f64,
    /// The request went to another model.
    pub model_changed: bool,
    /// What the miss is attributed to.
    pub source: PromptCacheMissSource,
    /// Index into the full transcript, for `messages`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_index: Option<usize>,
    /// Role of that message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_role: Option<&'static str>,
    /// Salted hash before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_hash: Option<String>,
    /// Salted hash after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_hash: Option<String>,
    /// When the response that paid for the miss was observed.
    pub at: f64,
}

/// `formatPromptCacheMissLog(report)`: one log line of labels, hashes and counts. Never content.
pub fn format_prompt_cache_miss_log(report: &PromptCacheMissReport) -> String {
    let mut parts = vec![format!("source={}", report.source)];
    if let Some(index) = report.message_index {
        parts.push(format!("index={index}"));
        parts.push(format!("role={}", report.message_role.unwrap_or("?")));
    }
    if let Some(previous) = &report.previous_hash {
        let shown = |hash: &str| if hash.is_empty() { "-".to_owned() } else { hash.to_owned() };
        parts.push(format!("hash={}->{}", shown(previous), shown(report.current_hash.as_deref().unwrap_or_default())));
    }
    parts.push(format!("missed={}", report.missed_tokens));
    parts.push(format!("idleMs={}", report.idle_ms));
    if report.model_changed {
        parts.push("modelChanged".to_owned());
    }
    format!("Prompt cache miss: {}", parts.join(" "))
}

/// `PromptCacheRequest`.
#[derive(Debug, Clone, Default)]
pub struct PromptCacheRequest<'a> {
    /// The normalized transcript as sent.
    pub messages: &'a [Message],
    /// The model.
    pub model: PromptCacheModelRef,
    /// The requested retention.
    pub cache_retention: Option<CacheRetention>,
    /// The provider's documented cache lifetime; 0 or absent falls back to [`PROMPT_CACHE_TTL_MS`].
    pub cache_ttl_ms: Option<f64>,
}

#[derive(Default)]
struct ChatState {
    previous: Option<PreviousRequest>,
    fingerprint: Option<Fingerprint>,
    last_miss: Option<PromptCacheMissReport>,
}

struct TelemetryInner {
    now: Arc<dyn Fn() -> f64 + Send + Sync>,
    max_chats: usize,
    /// Least recently used first.
    chats: Mutex<VecDeque<(String, ChatState)>>,
}

/// `createPromptCacheTelemetry`: per-chat miss attribution. Cloning shares the state.
#[derive(Clone)]
pub struct PromptCacheTelemetry(Arc<TelemetryInner>);

/// `PromptCacheRequestObservation`.
pub struct PromptCacheObservation {
    telemetry: PromptCacheTelemetry,
    chat_key: String,
    fingerprint: Fingerprint,
    catalog_cache_read: Option<f64>,
    ttl_ms: f64,
}

/// What a request's response settled ([`PromptCacheObservation::complete`]).
#[derive(Debug, Clone, PartialEq)]
pub enum PromptCacheOutcome {
    /// The request paid for a miss.
    Miss(PromptCacheMissReport),
    /// The request read the cache after a miss, so the chat has no miss to show now.
    Cleared,
    /// Nothing changed.
    Quiet,
}

impl PromptCacheOutcome {
    /// The miss, if any.
    pub fn miss(self) -> Option<PromptCacheMissReport> {
        match self {
            Self::Miss(report) => Some(report),
            Self::Cleared | Self::Quiet => None,
        }
    }
}

impl PromptCacheTelemetry {
    /// Telemetry reading `now`, keeping at most `max_chats` recent chats (256 by default).
    pub fn new(now: Arc<dyn Fn() -> f64 + Send + Sync>, max_chats: Option<usize>) -> Self {
        Self(Arc::new(TelemetryInner {
            now,
            max_chats: max_chats.unwrap_or(DEFAULT_MAX_CHATS).max(1),
            chats: Mutex::default(),
        }))
    }

    fn chats(&self) -> MutexGuard<'_, VecDeque<(String, ChatState)>> {
        self.0.chats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `beginRequest(chatKey, request)`: record a request just before dispatch.
    pub fn begin_request(&self, chat_key: &str, request: &PromptCacheRequest<'_>) -> PromptCacheObservation {
        PromptCacheObservation {
            telemetry: self.clone(),
            chat_key: chat_key.to_owned(),
            fingerprint: fingerprint(request.messages, &request.model, request.cache_retention),
            catalog_cache_read: request.model.cache_read_per_million,
            ttl_ms: request.cache_ttl_ms.filter(|ttl| *ttl > 0.0).unwrap_or(PROMPT_CACHE_TTL_MS),
        }
    }

    /// The chat's state, moved to the most recent slot (`stateFor`).
    fn with_state<T>(&self, chat_key: &str, apply: impl FnOnce(&mut ChatState) -> T) -> T {
        let mut chats = self.chats();
        let mut state = match chats.iter().position(|(key, _)| key == chat_key).and_then(|index| chats.remove(index)) {
            Some((_, state)) => state,
            None => {
                if chats.len() >= self.0.max_chats {
                    chats.pop_front();
                }
                ChatState::default()
            }
        };
        let out = apply(&mut state);
        chats.push_back((chat_key.to_owned(), state));
        out
    }

    /// `observeWarm(chatKey, message)`: a cache-warming read restarts the cache lifetime. A warm no
    /// later than the latest recorded request is already accounted for.
    pub fn observe_warm(&self, chat_key: &str, message: &PromptCacheResponse) {
        let prompt_tokens = message.prompt_tokens();
        if prompt_tokens <= 0.0 {
            return;
        }
        self.with_state(chat_key, |state| {
            if state.previous.as_ref().is_some_and(|previous| message.timestamp <= previous.timestamp) {
                return;
            }
            state.previous = Some(PreviousRequest {
                prompt_tokens,
                model_key: message.model_key(),
                timestamp: message.timestamp,
                reported_cache: true,
            });
        });
    }

    /// `reset(chatKey)`: compaction legitimately rewrites the prefix; the next request starts fresh.
    pub fn reset(&self, chat_key: &str) {
        if let Some((_, state)) = self.chats().iter_mut().find(|(key, _)| key == chat_key) {
            *state = ChatState::default();
        }
    }

    /// `forget(chatKey)`.
    pub fn forget(&self, chat_key: &str) {
        self.chats().retain(|(key, _)| key != chat_key);
    }

    /// `lastMiss(chatKey)`: the latest miss, until a later request reads from the cache or the chat
    /// is reset.
    pub fn last_miss(&self, chat_key: &str) -> Option<PromptCacheMissReport> {
        self.chats().iter().find(|(key, _)| key == chat_key).and_then(|(_, state)| state.last_miss.clone())
    }
}

impl PromptCacheObservation {
    /// `complete(message)`: feed the request's response.
    pub fn complete(self, message: &PromptCacheResponse) -> PromptCacheOutcome {
        let at = (self.telemetry.0.now)();
        let Self { telemetry, chat_key, fingerprint, catalog_cache_read, ttl_ms } = self;
        telemetry.with_state(&chat_key, |state| {
            let measured = measure_miss(state.previous.as_ref(), message, catalog_cache_read);
            let outcome = if let Some(measured) = measured {
                let difference = state.fingerprint.as_ref().and_then(|previous| diff(previous, &fingerprint));
                let (source, located, previous_hash, current_hash) = match difference {
                    Some(d) => (d.source, d.message, Some(d.previous_hash), Some(d.current_hash)),
                    None if measured.idle_ms >= ttl_ms => (PromptCacheMissSource::Ttl, None, None, None),
                    None => (PromptCacheMissSource::Unknown, None, None, None),
                };
                let report = PromptCacheMissReport {
                    missed_tokens: measured.missed_tokens,
                    missed_cost: measured.missed_cost,
                    idle_ms: measured.idle_ms,
                    model_changed: measured.model_changed,
                    source,
                    message_index: located.map(|(index, _)| index),
                    message_role: located.map(|(_, role)| role),
                    previous_hash,
                    current_hash,
                    at,
                };
                state.last_miss = Some(report.clone());
                PromptCacheOutcome::Miss(report)
            } else if message.usage.cache_read > 0.0 && state.last_miss.take().is_some() {
                // The cache is serving this chat again, so the earlier miss is history.
                PromptCacheOutcome::Cleared
            } else {
                PromptCacheOutcome::Quiet
            };
            let prompt_tokens = message.prompt_tokens();
            if prompt_tokens > 0.0 {
                state.previous = Some(PreviousRequest {
                    prompt_tokens,
                    model_key: message.model_key(),
                    timestamp: message.timestamp,
                    reported_cache: state.previous.as_ref().is_some_and(|p| p.reported_cache)
                        || message.usage.cache_read + message.usage.cache_write > 0.0,
                });
                state.fingerprint = Some(fingerprint);
            }
            outcome
        })
    }
}

/// `chatPromptCacheTelemetry`: one per process, for the desktop's chats.
pub fn chat_prompt_cache_telemetry() -> &'static PromptCacheTelemetry {
    static TELEMETRY: LazyLock<PromptCacheTelemetry> = LazyLock::new(|| {
        PromptCacheTelemetry::new(
            {
                let clock = aiden_core::SystemClock::new();
                Arc::new(move || clock.now_ms() as f64)
            },
            None,
        )
    });
    &TELEMETRY
}

/// `promptCacheWarmsSinceLastResponse(entries)`: the session's `cache_warm` usage entries since its
/// latest response or compaction, oldest first, as [`PromptCacheTelemetry::observe_warm`] takes
/// them. Earlier warms were superseded by a later request.
pub fn prompt_cache_warms_since_last_response(entries: &[Value]) -> Vec<PromptCacheResponse> {
    let text = |entry: &Value, key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut warms = Vec::new();
    for entry in entries.iter().rev() {
        match text(entry, "type").as_deref() {
            Some("compaction" | "branch_summary") => break,
            Some("message")
                if entry.get("message").and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant") =>
            {
                break;
            }
            Some("usage") if text(entry, "kind").as_deref() == Some("cache_warm") => {
                let (Some(provider), Some(model), Some(usage), Some(timestamp)) = (
                    text(entry, "provider").filter(|p| !p.is_empty()),
                    text(entry, "model").filter(|m| !m.is_empty()),
                    entry.get("usage").and_then(session_usage),
                    text(entry, "timestamp").and_then(|t| aiden_shared::bots::routine_schedule::parse_utc_iso_ms(&t)),
                ) else {
                    continue;
                };
                warms.push(PromptCacheResponse { provider, model, timestamp: timestamp as f64, usage });
            }
            _ => {}
        }
    }
    warms.reverse();
    warms
}

fn session_usage(value: &Value) -> Option<Usage> {
    value.as_object()?;
    let number =
        |value: Option<&Value>, key: &str| value.and_then(|v| v.get(key)).and_then(Value::as_f64).unwrap_or(0.0);
    let mut usage = Usage {
        input: number(Some(value), "input"),
        cache_read: number(Some(value), "cacheRead"),
        cache_write: number(Some(value), "cacheWrite"),
        ..Usage::default()
    };
    let cost = value.get("cost");
    usage.cost.input = number(cost, "input");
    usage.cost.cache_read = number(cost, "cacheRead");
    usage.cost.cache_write = number(cost, "cacheWrite");
    Some(usage)
}

/// Hears a chat's miss, or that its last miss cleared.
pub type PromptCacheOutcomeListener = Arc<dyn Fn(&PromptCacheOutcome) + Send + Sync>;

/// `withPromptCacheTelemetry(streamFn, options)`: observes every request sent for one chat. The
/// loop calls the stream once per model response with the final transcript, so the fingerprint is
/// the request as sent.
pub struct PromptCacheTelemetryStream {
    inner: Arc<dyn StreamFn>,
    telemetry: PromptCacheTelemetry,
    chat_key: String,
    on_outcome: Option<PromptCacheOutcomeListener>,
}

impl PromptCacheTelemetryStream {
    /// Wrap `inner`; `on_outcome` hears a miss and a cleared miss (`onMiss`, `onMissCleared`).
    pub fn new(
        inner: Arc<dyn StreamFn>,
        telemetry: PromptCacheTelemetry,
        chat_key: impl Into<String>,
        on_outcome: Option<PromptCacheOutcomeListener>,
    ) -> Self {
        Self { inner, telemetry, chat_key: chat_key.into(), on_outcome }
    }
}

#[async_trait]
impl StreamFn for PromptCacheTelemetryStream {
    async fn stream(&self, request: StreamRequest) -> Result<AssistantEventStream, AgentError> {
        let mut pending = Some(self.telemetry.begin_request(
            &self.chat_key,
            &PromptCacheRequest {
                messages: &request.messages,
                model: PromptCacheModelRef::from(&request.model),
                cache_retention: request.cache_retention,
                cache_ttl_ms: Some(model_prompt_cache_ttl_ms(&request.model, request.cache_retention)),
            },
        ));
        let on_outcome = self.on_outcome.clone();
        let stream = self.inner.stream(request).await?;
        Ok(Box::pin(stream.map(move |event| {
            let finished = match &event {
                AssistantMessageEvent::Done { message, .. } => Some(message),
                AssistantMessageEvent::Error { error, .. } => Some(error),
                _ => None,
            };
            if let Some(message) = finished
                && let Some(observation) = pending.take()
            {
                let outcome = observation.complete(&PromptCacheResponse::from(message));
                if outcome != PromptCacheOutcome::Quiet
                    && let Some(listener) = &on_outcome
                {
                    listener(&outcome);
                }
            }
            event
        })))
    }
}
