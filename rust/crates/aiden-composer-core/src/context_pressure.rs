//! `renderer/shared/context-pressure.ts`: the renderer-safe projection of the next provider
//! request's context pressure. The renderer never re-estimates context.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use aiden_json::{Object, Value};
use aiden_shared::js::is_safe_integer;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// Where the projection's numbers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextPressureSource {
    /// Anchored on provider-reported usage.
    #[serde(rename = "provider-anchored")]
    ProviderAnchored,
    /// Estimated only.
    #[serde(rename = "estimated")]
    Estimated,
}

/// `CONTEXT_CATEGORY_IDS`.
pub const CONTEXT_CATEGORY_IDS: [&str; 8] = [
    "system-prompt",
    "builtin-tools",
    "mcp-tools",
    "skills",
    "memory",
    "project-instructions",
    "mcp-instructions",
    "bot-instructions",
];

/// `ContextBreakdownCategory`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextBreakdownCategory {
    /// One of [`CONTEXT_CATEGORY_IDS`].
    pub id: String,
    /// Positive token count.
    pub tokens: f64,
}

/// `DeferredContextServer`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredContextServer {
    /// MCP server name.
    pub name: String,
    /// Tools held back.
    pub count: f64,
    /// Their tokens.
    pub tokens: f64,
}

/// `DeferredContextCategory` (always `mcp-tools`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeferredContextCategory {
    /// `"mcp-tools"`.
    pub id: String,
    /// Total tokens.
    pub tokens: f64,
    /// Total tools.
    pub count: f64,
    /// Per server.
    pub servers: Vec<DeferredContextServer>,
}

/// `ContextBreakdownV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    /// Static categories summing exactly to `staticTokens`.
    pub categories: Vec<ContextBreakdownCategory>,
    /// Tools held back behind tool search.
    pub deferred: Vec<DeferredContextCategory>,
}

/// `PromptCacheWindowV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptCacheWindow {
    /// Unused-cache lifetime in ms.
    pub ttl_ms: f64,
    /// Last request that read or wrote the cache.
    pub last_request_at: f64,
}

/// `PromptCacheMissV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptCacheMiss {
    /// The first request section that differed.
    pub source: String,
    /// When the response that paid for the miss arrived.
    pub at: f64,
}

/// `ChatContextPressureV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatContextPressure {
    /// Projected total tokens for the next request.
    pub context_tokens: f64,
    /// The model's context window.
    pub context_window: f64,
    /// Usable input budget after reserves.
    pub input_budget_tokens: f64,
    /// Tokens reserved for output and safety.
    pub reserved_tokens: f64,
    /// Percent of the window.
    pub percent_of_window: f64,
    /// Percent of the usable input.
    pub percent_of_usable_input: f64,
    /// Compaction triggers before the next request.
    pub should_compact: bool,
    /// Whether the projected history already includes a compaction summary. A paired computer never
    /// says so: the remote contract does not know the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacted: Option<bool>,
    /// Message tokens.
    pub message_tokens: f64,
    /// System prompt and tool schema tokens.
    pub static_tokens: f64,
    /// Provider usage at the anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_usage_tokens: Option<f64>,
    /// Tokens added after the anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_after_usage_anchor_tokens: Option<f64>,
    /// History messages compaction could remove.
    pub compressible_history_messages: f64,
    /// Anchored or estimated.
    pub source: ContextPressureSource,
    /// When main computed it.
    pub computed_at: f64,
    /// Static token breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown: Option<ContextBreakdown>,
    /// The provider's prompt cache window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<PromptCacheWindow>,
    /// The last prompt-cache miss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cache_miss: Option<PromptCacheMiss>,
}

fn safe_non_negative(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn positive_integer(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (is_safe_integer(n) && n > 0.0).then_some(n)
}

fn non_negative_integer(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (is_safe_integer(n) && n >= 0.0).then_some(n)
}

/// JavaScript truthy-object check (`!value || typeof value !== "object"`); arrays count.
fn js_object(value: Option<&Value>) -> Option<&Object> {
    value?.as_object()
}

fn parse_deferred_category(value: &Value) -> Option<DeferredContextCategory> {
    let candidate = value.as_object()?;
    if candidate.get("id")?.as_str()? != "mcp-tools" {
        return None;
    }
    let tokens = non_negative_integer(candidate.get("tokens"))?;
    let count = positive_integer(candidate.get("count"))?;
    let raw_servers = candidate.get("servers")?.as_array()?;
    if raw_servers.is_empty() {
        return None;
    }
    let mut servers = Vec::with_capacity(raw_servers.len());
    let (mut total_count, mut total_tokens) = (0.0, 0.0);
    for entry in raw_servers {
        let server = entry.as_object()?;
        let name = server.get("name")?.as_str()?;
        if aiden_shared::js::trim(name).is_empty() {
            return None;
        }
        let server_count = positive_integer(server.get("count"))?;
        let server_tokens = non_negative_integer(server.get("tokens"))?;
        servers.push(DeferredContextServer { name: name.to_owned(), count: server_count, tokens: server_tokens });
        total_count += server_count;
        total_tokens += server_tokens;
    }
    if total_count != count || total_tokens != tokens {
        return None;
    }
    Some(DeferredContextCategory { id: "mcp-tools".into(), tokens, count, servers })
}

/// All-or-nothing: a malformed entry, a repeated category or a sum other than `static_tokens`
/// drops the whole breakdown.
fn parse_context_breakdown(value: &Value, static_tokens: f64) -> Option<ContextBreakdown> {
    let candidate = value.as_object()?;
    let raw_categories = candidate.get("categories")?.as_array()?;
    let raw_deferred = candidate.get("deferred")?.as_array()?;
    let mut categories = Vec::with_capacity(raw_categories.len());
    let mut seen = BTreeSet::new();
    let mut sum = 0.0;
    for entry in raw_categories {
        let category = entry.as_object()?;
        let id = category.get("id")?.as_str()?;
        if !CONTEXT_CATEGORY_IDS.contains(&id) || !seen.insert(id.to_owned()) {
            return None;
        }
        let tokens = positive_integer(category.get("tokens"))?;
        categories.push(ContextBreakdownCategory { id: id.to_owned(), tokens });
        sum += tokens;
    }
    if sum != static_tokens {
        return None;
    }
    let mut deferred: Vec<DeferredContextCategory> = Vec::new();
    for entry in raw_deferred {
        let parsed = parse_deferred_category(entry)?;
        if deferred.iter().any(|existing| existing.id == parsed.id) {
            return None;
        }
        deferred.push(parsed);
    }
    Some(ContextBreakdown { categories, deferred })
}

static PROMPT_CACHE_MISS_SOURCE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:tools|messages|model|retention|ttl|unknown|system:[a-z0-9._-]{1,64})$").ok());

fn parse_prompt_cache_miss(value: Option<&Value>) -> Option<PromptCacheMiss> {
    let candidate = js_object(value)?;
    let source = candidate.get("source")?.as_str()?;
    let pattern = PROMPT_CACHE_MISS_SOURCE.as_ref()?;
    if !pattern.is_match(source) {
        return None;
    }
    let at = safe_non_negative(candidate.get("at"))?;
    Some(PromptCacheMiss { source: source.to_owned(), at })
}

fn parse_prompt_cache_window(value: Option<&Value>) -> Option<PromptCacheWindow> {
    let candidate = js_object(value)?;
    let ttl_ms = safe_non_negative(candidate.get("ttlMs"))?;
    if ttl_ms == 0.0 {
        return None;
    }
    let last_request_at = safe_non_negative(candidate.get("lastRequestAt"))?;
    Some(PromptCacheWindow { ttl_ms, last_request_at })
}

fn optional_non_negative(candidate: &Object, key: &str) -> Result<Option<f64>, ()> {
    match candidate.get(key) {
        None => Ok(None),
        Some(value) => safe_non_negative(Some(value)).map(Some).ok_or(()),
    }
}

/// `parseChatContextPressure`.
pub fn parse_chat_context_pressure(value: &Value) -> Option<ChatContextPressure> {
    let candidate = value.as_object()?;
    let context_window = safe_non_negative(candidate.get("contextWindow"))?;
    if context_window < 1.0 {
        return None;
    }
    let compressible = safe_non_negative(candidate.get("compressibleHistoryMessages"))?;
    if !is_safe_integer(compressible) {
        return None;
    }
    let source = match candidate.get("source")?.as_str()? {
        "provider-anchored" => ContextPressureSource::ProviderAnchored,
        "estimated" => ContextPressureSource::Estimated,
        _ => return None,
    };
    let static_tokens = safe_non_negative(candidate.get("staticTokens"))?;
    let breakdown = candidate.get("breakdown").and_then(|breakdown| parse_context_breakdown(breakdown, static_tokens));
    Some(ChatContextPressure {
        context_tokens: safe_non_negative(candidate.get("contextTokens"))?,
        context_window,
        input_budget_tokens: safe_non_negative(candidate.get("inputBudgetTokens"))?,
        reserved_tokens: safe_non_negative(candidate.get("reservedTokens"))?,
        percent_of_window: safe_non_negative(candidate.get("percentOfWindow"))?,
        percent_of_usable_input: safe_non_negative(candidate.get("percentOfUsableInput"))?,
        should_compact: candidate.get("shouldCompact")?.as_bool()?,
        compacted: match candidate.get("compacted") {
            None => None,
            Some(value) => Some(value.as_bool()?),
        },
        message_tokens: safe_non_negative(candidate.get("messageTokens"))?,
        static_tokens,
        provider_usage_tokens: optional_non_negative(candidate, "providerUsageTokens").ok()?,
        added_after_usage_anchor_tokens: optional_non_negative(candidate, "addedAfterUsageAnchorTokens").ok()?,
        compressible_history_messages: compressible,
        source,
        computed_at: safe_non_negative(candidate.get("computedAt"))?,
        breakdown,
        prompt_cache: parse_prompt_cache_window(candidate.get("promptCache")),
        last_cache_miss: parse_prompt_cache_miss(candidate.get("lastCacheMiss")),
    })
}

/// Short wording for a miss source in the context panel.
pub fn describe_prompt_cache_miss_source(source: &str) -> &'static str {
    match source {
        "tools" => "tools changed",
        _ if source.starts_with("system:") => "system prompt changed",
        "messages" => "earlier messages changed",
        "model" => "model switched",
        "ttl" => "cache expired",
        "retention" => "cache setting changed",
        _ => "cause unknown",
    }
}

/// `ChatContextPressureNotification` (`chat:context-pressure`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChatContextPressureNotification {
    /// The stream, for an in-turn push.
    pub stream_id: Option<String>,
    /// The chat.
    pub chat_id: String,
    /// The reading; `None` clears the meter.
    pub pressure: Option<ChatContextPressure>,
}

/// `parseChatContextPressureNotification`.
pub fn parse_chat_context_pressure_notification(value: &Value) -> Option<ChatContextPressureNotification> {
    let candidate = value.as_object()?;
    let chat_id = candidate.get("chatId")?.as_str()?;
    if chat_id.is_empty() {
        return None;
    }
    let stream_id = match candidate.get("streamId") {
        None => None,
        Some(value) => {
            let id = value.as_str()?;
            if id.is_empty() {
                return None;
            }
            Some(id.to_owned())
        }
    };
    let pressure = match candidate.get("pressure") {
        Some(Value::Null) => None,
        other => Some(parse_chat_context_pressure(other?)?),
    };
    Some(ChatContextPressureNotification { stream_id, chat_id: chat_id.to_owned(), pressure })
}

/// Compact token magnitude for the composer meter (callers prefix `~`).
pub fn format_context_token_count(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "0".into();
    }
    let rounded = aiden_json::js_round(value);
    let scaled = |amount: f64, unit: &str| {
        let fixed = aiden_json::js_to_fixed(amount, 1);
        let trimmed = fixed.strip_suffix(".0").unwrap_or(&fixed);
        format!("{trimmed}{unit}")
    };
    if rounded >= 999_950.0 {
        return scaled(rounded / 1_000_000.0, "M");
    }
    if rounded >= 1_000.0 {
        return scaled(rounded / 1_000.0, "K");
    }
    aiden_json::js_number_to_string(rounded)
}

/// Whole-number percentage of usable input, for labels and screen readers.
pub fn context_pressure_percent(percent_of_usable_input: f64) -> f64 {
    aiden_json::js_round(percent_of_usable_input).max(0.0)
}
