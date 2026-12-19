//! Port of `main/services/generation-runtime.ts`: the pure policy shared by the Pi runtime —
//! thinking levels, keyless-provider auth, terminal assistant projection and bounded shutdown.
//!
//! Messages are [`Value`]s because the TS functions accept Pi messages structurally (a
//! `toolCall` without an id, a redacted thinking block, non-assistant roles from callers that
//! did not narrow the type).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::Clock;

use aiden_json::{Object, Value};
use aiden_provider_prefs::custom_model_options::custom_model_thinking_levels;
use aiden_provider_prefs::thinking::{ANTHROPIC, CODEX, GOOGLE, ThinkingModel, normalize_provider_thinking_level};
use aiden_shared::js::trim as js_trim;

use crate::catalog::{CatalogProvider, RuntimeModelLimits};

/// `PI_AUTH_COMPATIBILITY_TOKEN`: a fixed process-only, non-secret value Pi's constructors need
/// even when an endpoint does not authenticate.
pub const PI_AUTH_COMPATIBILITY_TOKEN: &str = "aiden-local-no-auth";

/// `ANTHROPIC_PROVIDER_ID`.
pub const ANTHROPIC_PROVIDER_ID: &str = "anthropic";
/// `GOOGLE_PROVIDER_ID`.
pub const GOOGLE_PROVIDER_ID: &str = "google";
/// `OPENAI_CODEX_PROVIDER_ID`.
pub const OPENAI_CODEX_PROVIDER_ID: &str = "openai-codex";

const PI_THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// `piThinkingLevelsForModel`: Pi's own level contract, absent the provider-specific views.
pub fn pi_thinking_levels_for_model(model: &ThinkingModel) -> Vec<&'static str> {
    if model.reasoning != Some(true) {
        return vec!["off"];
    }
    PI_THINKING_LEVELS
        .into_iter()
        .filter(|level| {
            let mapped = model.thinking_level_map.as_ref().and_then(|m| m.get(level));
            if matches!(mapped, Some(Value::Null)) {
                return false;
            }
            *level != "xhigh" && *level != "max" || mapped.is_some()
        })
        .filter(|level| aiden_shared::generation_thinking::is_generation_thinking_level(level))
        .collect()
}

/// `shouldExposeReasoning`: match Pi's provider-neutral display contract for readable thinking
/// blocks; local visibility is a presentation preference only.
pub fn should_expose_reasoning(provider: &CatalogProvider, show_local_model_reasoning: Option<bool>) -> bool {
    !aiden_provider_prefs::helpers::is_local_provider_deployment(
        provider.deployment.as_deref(),
        Some(&provider.base_url),
    ) || show_local_model_reasoning != Some(false)
}

/// `resolveGenerationThinkingLevel`: preserve provider-specific normalization while honoring every
/// Pi reasoning model.
pub fn resolve_generation_thinking_level(
    provider_id: &str,
    model: &ThinkingModel,
    requested: Option<&str>,
) -> &'static str {
    if provider_id == GOOGLE_PROVIDER_ID {
        let levels = GOOGLE.levels_for_model(model);
        return match requested {
            Some(level) if GOOGLE.is_level_str(level) && levels.contains(&level) => {
                levels.into_iter().find(|l| *l == level).unwrap_or("off")
            }
            _ => "off",
        };
    }
    if provider_id == OPENAI_CODEX_PROVIDER_ID {
        let levels = CODEX.levels_for_model(model);
        if levels.is_empty() {
            return "off";
        }
        return match requested {
            Some(level) if CODEX.is_level_str(level) && levels.contains(&level) => {
                levels.into_iter().find(|l| *l == level).unwrap_or("off")
            }
            _ => CODEX.normalize(&levels, None),
        };
    }
    if provider_id == ANTHROPIC_PROVIDER_ID {
        let levels = ANTHROPIC.levels_for_model(model);
        if levels.is_empty() {
            return "off";
        }
        return match requested {
            Some(level) if ANTHROPIC.is_level_str(level) && levels.contains(&level) => {
                levels.into_iter().find(|l| *l == level).unwrap_or("off")
            }
            _ => ANTHROPIC.normalize(&levels, None),
        };
    }
    let levels = pi_thinking_levels_for_model(model);
    if levels.is_empty() {
        return "off";
    }
    // Callers without an effort control intentionally omit a request.
    let Some(requested) = requested else { return "off" };
    normalize_provider_thinking_level(&levels, Some(requested))
}

/// `runtimeSupportsImages`: the connection-bound runtime model is the sole request-time authority.
pub fn runtime_supports_images(input: &[String]) -> bool {
    input.iter().any(|m| m == "image")
}

/// `resolveRuntimeBaseUrl`: the Anthropic SDK owns its `/v1/messages` route, so a stored `/v1`
/// suffix is removed only at generation time.
pub fn resolve_runtime_base_url(kind: &str, base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    // `/\/v1$/iu`: only ASCII `v`/`V` case-fold to `v`, so a byte comparison is exact (and never
    // slices inside a multi-byte character the way a lowercased copy's length could).
    let bytes = trimmed.as_bytes();
    if kind == "anthropic" && bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b"/v1") {
        return trimmed[..trimmed.len() - 3].to_owned();
    }
    trimmed.to_owned()
}

/// `resolveRuntimeApiKey`.
pub fn resolve_runtime_api_key(needs_key: bool, stored_api_key: Option<&str>) -> Option<String> {
    if !needs_key {
        return Some(PI_AUTH_COMPATIBILITY_TOKEN.to_owned());
    }
    let key = stored_api_key.map(js_trim).unwrap_or_default();
    (!key.is_empty()).then(|| key.to_owned())
}

/// `resolveRuntimeHeaders`: suppress SDK-generated authentication headers for an explicitly
/// keyless provider. `None` values are deletions on the wire.
pub fn resolve_runtime_headers(kind: &str, needs_key: bool) -> Option<Object> {
    if needs_key {
        return None;
    }
    let mut headers = Object::new();
    if kind == "anthropic" {
        headers.insert("Authorization", Value::Null);
        headers.insert("x-api-key", Value::Null);
    } else {
        headers.insert("Authorization", Value::Null);
    }
    Some(headers)
}

/// `generation` cost-affinity compat for a listed custom endpoint.
pub fn custom_endpoint_cache_affinity(base_url: &str) -> Option<Object> {
    let url = url::Url::parse(base_url).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_lowercase();
    let entry = if host == "api.fireworks.ai" {
        Some(("sendSessionAffinityHeaders", "openai-nosession"))
    } else if host.len() > ".openai.azure.com".len() && host.ends_with(".openai.azure.com") {
        Some(("promptCacheKeyMode", ""))
    } else {
        None
    };
    let (key, format) = entry?;
    let mut compat = Object::new();
    match key {
        "sendSessionAffinityHeaders" => {
            compat.insert("sendSessionAffinityHeaders", Value::Bool(true));
            compat.insert("sessionAffinityFormat", Value::from(format));
        }
        _ => {
            compat.insert("promptCacheKeyMode", Value::from("enabled"));
        }
    }
    Some(compat)
}

/// `buildModel`: the custom-connection Pi model record.
pub fn build_model(
    provider: &CatalogProvider,
    model_id: &str,
    limits: &RuntimeModelLimits,
) -> aiden_pi_ai::types::Model {
    use aiden_pi_ai::types::{Model, ModelCost};
    let options = provider
        .model_metadata
        .as_ref()
        .and_then(|m| m.get(model_id))
        .and_then(|metadata| metadata.overrides.as_ref())
        .and_then(|overrides| {
            aiden_provider_prefs::custom_model_options::parse_custom_model_options(Some(overrides)).ok().flatten()
        });
    let effort_levels = if provider.kind.as_deref() == Some("openai") && limits.reasoning {
        custom_model_thinking_levels(options.as_ref())
    } else {
        None
    };
    let custom_thinking_map = effort_levels.as_ref().map(|levels| {
        let mut map = Object::new();
        for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
            if level == "minimal" {
                map.insert(level, Value::Null);
            } else if level == "off" {
                map.insert(level, if levels.contains(&"off") { Value::from("none") } else { Value::Null });
            } else {
                map.insert(level, if levels.contains(&level) { Value::from(level) } else { Value::Null });
            }
        }
        map
    });
    let thinking_compat =
        if provider.kind.as_deref() == Some("anthropic") && limits.force_adaptive_thinking == Some(true) {
            let mut compat = Object::new();
            compat.insert("forceAdaptiveThinking", Value::Bool(true));
            Some(compat)
        } else if effort_levels.is_some() {
            let mut compat = Object::new();
            if options.as_ref().and_then(|o| o.effort_control.as_deref()) == Some("glm") {
                compat.insert("thinkingFormat", Value::from("chat-template"));
                compat.insert("supportsReasoningEffort", Value::Bool(false));
                let mut kwargs = Object::new();
                let mut enabled = Object::new();
                enabled.insert("$var", Value::from("thinking.enabled"));
                kwargs.insert("enable_thinking", Value::Object(enabled));
                let mut effort = Object::new();
                effort.insert("$var", Value::from("thinking.effort"));
                effort.insert("omitWhenOff", Value::Bool(true));
                kwargs.insert("reasoning_effort", Value::Object(effort));
                compat.insert("chatTemplateKwargs", Value::Object(kwargs));
            } else {
                compat.insert("thinkingFormat", Value::from("openai"));
                compat.insert("supportsReasoningEffort", Value::Bool(true));
            }
            Some(compat)
        } else {
            None
        };
    let base_url = resolve_runtime_base_url(provider.kind.as_deref().unwrap_or("openai"), &provider.base_url);
    let cache_affinity =
        if provider.kind.as_deref() == Some("openai") { custom_endpoint_cache_affinity(&base_url) } else { None };
    let compat = match (cache_affinity, thinking_compat) {
        (Some(affinity), Some(mut compat)) => {
            for (key, value) in affinity {
                compat.insert(key, value);
            }
            Some(compat)
        }
        (Some(affinity), None) => Some(affinity),
        (None, thinking) => thinking,
    };
    Model {
        id: model_id.to_owned(),
        name: model_id.to_owned(),
        api: if provider.kind.as_deref() == Some("anthropic") {
            "anthropic-messages".to_owned()
        } else {
            "openai-completions".to_owned()
        },
        provider: provider.id.clone(),
        base_url,
        reasoning: limits.reasoning,
        input: limits.input.iter().map(|s| (*s).to_owned()).collect(),
        cost: ModelCost::default(),
        context_window: limits.context_window,
        max_tokens: limits.max_tokens,
        thinking_level_map: custom_thinking_map
            .or_else(|| limits.thinking_level_map.as_ref().and_then(Value::as_object).cloned()),
        sampling_params_by_thinking_level: limits
            .sampling_params_by_thinking_level
            .as_ref()
            .and_then(Value::as_object)
            .cloned(),
        compat,
        ..Model::default()
    }
}

/// `withoutMessageThreads`: Aiden sends the whole transcript on every request.
pub fn without_message_threads(model: &mut aiden_pi_ai::types::Model) {
    if model.api != "anthropic-messages" {
        return;
    }
    let mut compat = model.compat.clone().unwrap_or_default();
    compat.insert("supportsMessageThreads", Value::Bool(false));
    model.compat = Some(compat);
}

/// `OPENCODE_SESSION_HEADER`.
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";
const OPENCODE_HOSTNAME: &str = "opencode.ai";

fn is_opencode_inference_target(provider: &str, base_url: &str) -> bool {
    if matches!(provider, "opencode" | "opencode-go" | "opencode-zen") {
        return true;
    }
    !base_url.is_empty()
        && url::Url::parse(base_url).ok().and_then(|u| u.host_str().map(str::to_owned)).as_deref()
            == Some(OPENCODE_HOSTNAME)
}

fn safe_session_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// `withOpenCodeSessionAttribution`: attach the chat id as the gateway's routing header.
pub fn with_opencode_session_attribution(model: &mut aiden_pi_ai::types::Model, conversation_id: Option<&str>) {
    let Some(conversation_id) = conversation_id.filter(|id| safe_session_id(id)) else { return };
    if !is_opencode_inference_target(&model.provider, &model.base_url) {
        return;
    }
    let mut headers = model.headers.clone().unwrap_or_default();
    // Header names are case-insensitive, so a caller's variant would otherwise be sent next to ours.
    headers.retain(|name, _| !name.eq_ignore_ascii_case(OPENCODE_SESSION_HEADER));
    headers.insert(OPENCODE_SESSION_HEADER, Value::from(conversation_id));
    model.headers = Some(headers);
}

/// One pending teardown operation (a TS `Promise<unknown>`): it counts once it has settled,
/// whether it fulfilled or rejected, exactly like `Promise.allSettled`.
pub trait Completion: Send + Sync {
    /// Whether the operation settled.
    fn is_complete(&self) -> bool;
}

/// A completion that never settles.
#[derive(Debug, Default)]
pub struct NeverCompletion;
impl Completion for NeverCompletion {
    fn is_complete(&self) -> bool {
        false
    }
}

/// An already-settled completion: `Promise.reject(error)` for a `close` hook that threw.
#[derive(Debug, Default)]
pub struct SettledCompletion;
impl Completion for SettledCompletion {
    fn is_complete(&self) -> bool {
        true
    }
}

/// The optional `close` hook: starts one slow teardown and reports its completion flag.
pub type CloseHook<'a> = Box<dyn FnMut() -> Option<Arc<dyn Completion>> + 'a>;

/// `GenerationCleanupEntry`.
pub struct GenerationCleanupEntry<'a> {
    /// Clears in-memory agent transcripts synchronously.
    pub reset: Box<dyn FnMut() + 'a>,
    /// Starts an optional slow teardown, returning its completion flag.
    pub close: Option<CloseHook<'a>>,
    /// A completion the caller already started.
    pub completion: Option<Arc<dyn Completion>>,
}

/// The delay Node's `setTimeout(fn, ms)` actually arms: anything outside `1..=2^31-1` (including
/// `NaN`, zero and negatives) becomes 1 ms.
fn node_timer_delay(ms: f64) -> Duration {
    const TIMEOUT_MAX: f64 = 2_147_483_647.0;
    let ms = if (1.0..=TIMEOUT_MAX).contains(&ms) { ms } else { 1.0 };
    Duration::from_secs_f64(ms / 1_000.0)
}

/// The thrown value of a panicking hook, as the `error` TS hands to its catch block.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "Generation cleanup reset failed.".to_owned())
}

/// `settleGenerationCleanup`: clear in-memory agent transcripts synchronously, then bound all
/// slower helper/process and provider-loop teardown behind one deadline. A `reset` that throws
/// (panics) is reported through `on_reset_error` and the remaining entries still reset; a `close`
/// that throws counts as an operation that already settled (a rejected promise).
pub fn settle_generation_cleanup(
    entries: &mut [GenerationCleanupEntry<'_>],
    grace_ms: f64,
    clock: &dyn Clock,
    sleep: &mut dyn FnMut(Duration),
    mut on_reset_error: impl FnMut(String),
) -> bool {
    for entry in entries.iter_mut() {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (entry.reset)())) {
            on_reset_error(panic_message(payload.as_ref()));
        }
    }
    let mut operations: Vec<Arc<dyn Completion>> = Vec::new();
    for entry in entries.iter_mut() {
        if let Some(close) = entry.close.as_mut() {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(close)) {
                Ok(Some(operation)) => operations.push(operation),
                // A hook with nothing left to tear down resolves immediately.
                Ok(None) => operations.push(Arc::new(SettledCompletion)),
                Err(_) => operations.push(Arc::new(SettledCompletion)),
            }
        }
        if let Some(completion) = entry.completion.take() {
            operations.push(completion);
        }
    }
    if operations.is_empty() {
        return true;
    }
    // `setTimeout(() => finish(false), Math.max(0, graceMs))`.
    let deadline = clock.monotonic() + node_timer_delay(grace_ms);
    loop {
        // `Promise.allSettled` resolves on the microtask queue, ahead of an expiring timer.
        if operations.iter().all(|operation| operation.is_complete()) {
            return true;
        }
        let now = clock.monotonic();
        if now >= deadline {
            return false;
        }
        sleep((deadline - now).min(Duration::from_millis(1)));
    }
}

/// `waitForGenerationStateClear`: an aborted generation can still be in setup when shutdown
/// starts, or hand off to active state during that abort. Wait for both to clear under the
/// caller's existing deadline (a [`Clock::monotonic`] instant) rather than treating the active
/// snapshot as the whole parent lifecycle.
pub fn wait_for_generation_state_clear(
    mut is_busy: impl FnMut() -> bool,
    completions: impl Fn() -> Vec<Option<Arc<dyn Completion>>>,
    deadline: Duration,
    clock: &dyn Clock,
    sleep: &mut dyn FnMut(Duration),
) -> bool {
    while is_busy() {
        let now = clock.monotonic();
        if now >= deadline {
            return false;
        }
        let remaining = deadline - now;
        let pending: Vec<Arc<dyn Completion>> = completions().into_iter().flatten().collect();
        // `Promise.race([pause, allSettled(pending)])`: the pause is at most 25 ms.
        let stop = now + remaining.min(Duration::from_millis(25));
        loop {
            if !pending.is_empty() && pending.iter().all(|completion| completion.is_complete()) {
                break;
            }
            let now = clock.monotonic();
            if now >= stop {
                break;
            }
            sleep((stop - now).min(Duration::from_millis(1)));
        }
    }
    true
}

/// The default `signal.reason` when an abort carried none.
pub const GENERATION_CANCELLED_MESSAGE: &str = "Generation was cancelled.";

/// An `AbortSignal`: `aborted` plus the `reason` the controller passed to `abort(reason)`.
#[derive(Debug, Default)]
pub struct AbortSignal {
    aborted: AtomicBool,
    reason: Mutex<Option<String>>,
}

impl AbortSignal {
    /// A fresh, unaborted signal.
    pub fn new() -> Self {
        Self::default()
    }

    /// `controller.abort(reason)`: the first abort wins, as in the DOM.
    pub fn abort(&self, reason: Option<String>) {
        let mut slot = self.reason.lock().unwrap_or_else(PoisonError::into_inner);
        if self.aborted.load(Ordering::SeqCst) {
            return;
        }
        *slot = reason;
        self.aborted.store(true, Ordering::SeqCst);
    }

    /// `signal.aborted`.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    /// `signal.reason`, when one was given.
    pub fn reason(&self) -> Option<String> {
        self.reason.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// `signal.reason ?? new Error("Generation was cancelled.")`, as a message.
    fn rejection(&self) -> String {
        self.reason().unwrap_or_else(|| GENERATION_CANCELLED_MESSAGE.to_owned())
    }
}

/// `waitForAbortableDelay`: wait without making Stop advisory during a bounded retry backoff.
/// The wait runs on `clock`/`sleep` in short slices so an abort rejects with the signal's reason
/// within one slice.
pub fn wait_for_abortable_delay(
    ms: f64,
    signal: Option<&AbortSignal>,
    clock: &dyn Clock,
    sleep: &mut dyn FnMut(Duration),
) -> Result<(), String> {
    if ms <= 0.0 {
        return Ok(());
    }
    if let Some(signal) = signal.filter(|signal| signal.is_aborted()) {
        return Err(signal.rejection());
    }
    // `setTimeout(resolve, ms)`, listening for `abort` until it fires.
    let deadline = clock.monotonic() + node_timer_delay(ms);
    loop {
        if let Some(signal) = signal.filter(|signal| signal.is_aborted()) {
            return Err(signal.rejection());
        }
        let now = clock.monotonic();
        if now >= deadline {
            return Ok(());
        }
        sleep((deadline - now).min(Duration::from_millis(5)));
    }
}

/// `AgentOptions` subset the runtime attaches to every Pi Agent turn.
#[allow(clippy::type_complexity, reason = "injected Pi stream signature keeps the TS dependency shape")]
pub struct AgentRuntimeOptions<'a> {
    /// `sessionId`.
    pub session_id: String,
    /// `getApiKey()`: the fixed runtime api key.
    pub api_key: Option<String>,
    /// `streamFn(model, context, options)`.
    pub stream_fn: Box<dyn Fn(&aiden_pi_ai::types::Model, &Value, Option<&Object>) + 'a>,
}

/// `AgentRuntimeTransport`.
#[allow(clippy::type_complexity, reason = "injected Pi stream signature keeps the TS dependency shape")]
pub struct AgentRuntimeTransport<'a> {
    /// `apiKey`.
    pub api_key: Option<String>,
    /// Runtime headers, merged last.
    pub headers: Option<Object>,
    /// `streamSimple`.
    pub stream_simple: Box<dyn Fn(&aiden_pi_ai::types::Model, &Value, &Object) + 'a>,
}

/// `buildAgentRuntimeOptions`: keep the chat identity and provider transport attached to every
/// Pi Agent turn. The Agent passes `sessionId` into `streamFn`'s options; the stream adds the
/// runtime api key when the turn has none and merges the runtime headers last, so a keyless
/// provider cannot inherit an `Authorization` header from Pi's default client setup.
pub fn build_agent_runtime_options<'a>(chat_id: &str, runtime: AgentRuntimeTransport<'a>) -> AgentRuntimeOptions<'a> {
    let AgentRuntimeTransport { api_key, headers, stream_simple } = runtime;
    AgentRuntimeOptions {
        session_id: chat_id.to_owned(),
        api_key: api_key.clone(),
        stream_fn: Box::new(move |model, context, options| {
            // `{ ...options }`
            let mut merged = options.cloned().unwrap_or_default();
            // `apiKey: options?.apiKey ?? runtime.apiKey`
            if matches!(merged.get("apiKey"), None | Some(Value::Null)) {
                match &api_key {
                    Some(key) => {
                        merged.insert("apiKey", Value::from(key.as_str()));
                    }
                    None => {
                        merged.remove("apiKey");
                    }
                }
            }
            // `headers: runtime.headers ? { ...options?.headers, ...runtime.headers } : options?.headers`
            if let Some(runtime_headers) = &headers {
                let mut combined = merged.get("headers").and_then(Value::as_object).cloned().unwrap_or_default();
                for (key, value) in runtime_headers {
                    combined.insert(key.clone(), value.clone());
                }
                merged.insert("headers", Value::Object(combined));
            }
            stream_simple(model, context, &merged);
        }),
    }
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn content(message: &Value) -> Option<&Vec<Value>> {
    message.get("content").and_then(Value::as_array)
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, units)`: the first `units` UTF-16 code units.
fn js_slice(text: &str, units: usize) -> String {
    let mut out = String::new();
    let mut taken = 0usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if taken + width > units {
            break;
        }
        out.push(ch);
        taken += width;
    }
    out
}

/// `terminalGenerationError`: extract a Pi protocol-level terminal error from an Agent message.
pub fn terminal_generation_error(message: &Value) -> Option<String> {
    if role(message) != Some("assistant") || message.get("stopReason").and_then(Value::as_str) != Some("error") {
        return None;
    }
    let trimmed = message.get("errorMessage").and_then(Value::as_str).map(js_trim).unwrap_or_default();
    Some(if trimmed.is_empty() { "The model couldn't complete this response.".to_owned() } else { trimmed.to_owned() })
}

/// `terminalGenerationLengthError`: a length stop is a usable partial response, never a success.
pub fn terminal_generation_length_error(message: &Value) -> Option<String> {
    (role(message) == Some("assistant") && message.get("stopReason").and_then(Value::as_str) == Some("length"))
        .then(|| "The model reached its output limit. The partial response was saved; ask it to continue.".to_owned())
}

/// `terminalGenerationWasAborted`.
pub fn terminal_generation_was_aborted(message: &Value) -> bool {
    role(message) == Some("assistant") && message.get("stopReason").and_then(Value::as_str) == Some("aborted")
}

/// `terminalGenerationInterruptionError`: only app-owned cancellation is a successful stop.
pub fn terminal_generation_interruption_error(was_aborted: bool, cancel_requested: bool) -> Option<String> {
    (was_aborted && !cancel_requested).then(|| "The response was interrupted before it finished. Try again.".to_owned())
}

/// `terminalAssistantText`: return final text when a provider completes without text deltas.
pub fn terminal_assistant_text(message: &Value) -> String {
    let Some(parts) = content(message).filter(|_| role(message) == Some("assistant")) else { return String::new() };
    parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect()
}

/// Canonical visible-text positions of Pi thinking and tool blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActivityAnchors {
    /// `thinkingOffsets`.
    pub thinking_offsets: Vec<usize>,
    /// `toolOffsets`, in `Map` insertion order (a repeated id keeps its slot, takes the later offset).
    pub tool_offsets: Vec<(String, usize)>,
}

impl ActivityAnchors {
    /// `toolOffsets.get(id)`.
    pub fn tool_offset(&self, id: &str) -> Option<usize> {
        self.tool_offsets.iter().find(|(name, _)| name == id).map(|(_, offset)| *offset)
    }
}

/// `terminalAssistantActivityAnchors`.
pub fn terminal_assistant_activity_anchors(message: &Value) -> Option<ActivityAnchors> {
    let parts = content(message).filter(|_| role(message) == Some("assistant"))?;
    let mut offset = 0usize;
    let mut previous_thinking = false;
    let mut anchors = ActivityAnchors::default();
    for part in parts {
        // `typeof part !== "object" || part === null`: skipped without touching `previousThinking`.
        if !matches!(part, Value::Object(_) | Value::Array(_)) {
            continue;
        }
        let kind = part.get("type").and_then(Value::as_str);
        match kind {
            Some("text") => offset += part.get("text").and_then(Value::as_str).map(js_len).unwrap_or_default(),
            Some("thinking") if !previous_thinking => anchors.thinking_offsets.push(offset),
            Some("toolCall") => {
                if let Some(id) = part.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    // `toolOffsets.set(id, offset)`.
                    match anchors.tool_offsets.iter_mut().find(|(known, _)| known == id) {
                        Some((_, existing)) => *existing = offset,
                        None => anchors.tool_offsets.push((id.to_owned(), offset)),
                    }
                }
            }
            _ => {}
        }
        previous_thinking = kind == Some("thinking");
    }
    Some(anchors)
}

/// `terminalAssistantTextFallback`.
pub fn terminal_assistant_text_fallback(message: &Value, received_text_delta: bool) -> String {
    if received_text_delta { String::new() } else { terminal_assistant_text(message) }
}

/// `assistantTurnTextSeparator`: providers do not guarantee boundary whitespace around tool
/// calls, but Aiden presents distinct assistant turns as one Markdown response.
pub fn assistant_turn_text_separator(previous: &str, next: &str) -> String {
    if js_trim(previous).is_empty() || js_trim(next).is_empty() {
        return String::new();
    }
    let trailing = previous.chars().rev().take_while(|c| *c == '\n').count();
    let leading = next.chars().take_while(|c| *c == '\n').count();
    "\n".repeat(2usize.saturating_sub(trailing + leading))
}

/// `terminalAssistantReasoning`: visible, non-redacted thinking blocks.
pub fn terminal_assistant_reasoning(message: &Value) -> String {
    let Some(parts) = content(message).filter(|_| role(message) == Some("assistant")) else { return String::new() };
    parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("thinking"))
        .filter(|part| part.get("redacted").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("thinking").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One offset range within [`terminal_assistant_reasoning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingSegment {
    /// Start offset.
    pub start: usize,
    /// End offset.
    pub end: usize,
}

/// `terminalAssistantThinkingSegments`: offsets grouped by uninterrupted Pi blocks.
pub fn terminal_assistant_thinking_segments(message: &Value) -> Option<Vec<ThinkingSegment>> {
    let parts = content(message).filter(|_| role(message) == Some("assistant"))?;
    let mut offset = 0usize;
    let mut visible_count = 0usize;
    let mut previous_thinking = false;
    let mut segments: Vec<ThinkingSegment> = Vec::new();
    for part in parts {
        let thinking = part.get("type").and_then(Value::as_str) == Some("thinking");
        if thinking && !previous_thinking {
            segments.push(ThinkingSegment { start: offset, end: offset });
        }
        let redacted = part.get("redacted").and_then(Value::as_bool) == Some(true);
        if thinking
            && !redacted
            && let Some(text) = part.get("thinking").and_then(Value::as_str)
        {
            if visible_count > 0 {
                offset += 2; // terminalAssistantReasoning joins visible blocks with two newlines.
            }
            let length = js_len(text);
            if length > 0 {
                let segment = segments.last_mut()?;
                if segment.start == segment.end {
                    segment.start = offset;
                }
                segment.end = offset + length;
            }
            offset += length;
            visible_count += 1;
        }
        previous_thinking = thinking;
    }
    Some(segments)
}

/// `terminalAssistantReasoningFallback`.
pub fn terminal_assistant_reasoning_fallback(message: &Value, received_reasoning_delta: bool) -> String {
    if received_reasoning_delta { String::new() } else { terminal_assistant_reasoning(message) }
}

/// `TerminalAssistantProjection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalAssistantProjection {
    /// `full`.
    pub full: String,
    /// `reasoning`.
    pub reasoning: String,
    /// `changed`.
    pub changed: bool,
}

/// `reconcileTerminalAssistantProjection`: replace only the current assistant turn with Pi's
/// terminal projection.
pub fn reconcile_terminal_assistant_projection(
    accumulated: &TerminalAssistantProjection,
    turn_start: (usize, usize),
    message: &Value,
    expose_reasoning: bool,
    continues_cut_off_reply: bool,
) -> TerminalAssistantProjection {
    if role(message) != Some("assistant") {
        return TerminalAssistantProjection { changed: false, ..accumulated.clone() };
    }
    let full_prefix = js_slice(&accumulated.full, turn_start.0);
    let terminal_text = terminal_assistant_text(message);
    let separator = if continues_cut_off_reply {
        String::new()
    } else {
        assistant_turn_text_separator(&full_prefix, &terminal_text)
    };
    let full = format!("{full_prefix}{separator}{terminal_text}");
    let terminal_reasoning = if expose_reasoning { terminal_assistant_reasoning(message) } else { String::new() };
    let reasoning_prefix = js_slice(&accumulated.reasoning, turn_start.1);
    let reasoning = if terminal_reasoning.is_empty() {
        reasoning_prefix
    } else if js_trim(&reasoning_prefix).is_empty() {
        format!("{reasoning_prefix}{terminal_reasoning}")
    } else {
        format!("{reasoning_prefix}\n\n{terminal_reasoning}")
    };
    let changed = full != accumulated.full || reasoning != accumulated.reasoning;
    TerminalAssistantProjection { full, reasoning, changed }
}
