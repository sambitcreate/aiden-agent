//! `prompt-cache-lifetimes.ts` `promptCacheTtlMs` and the `Model.promptCache` lifetimes it
//! reads: how long a provider keeps an unused prompt cache for a request, or 0 when no concrete
//! lifetime is documented. Moved here from `aiden-chat-orchestration` so the side-call prefix
//! ledger and compaction (below chat orchestration) read the same lifetimes.

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

use crate::{CacheRetention, Model};

/// `promptCache` short/long configuration on a model (`Model["promptCache"]`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptCacheConfig {
    /// Default ("short") TTL in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<f64>,
    /// Long TTL in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<f64>,
}

/// Model fields inspected by [`prompt_cache_ttl_ms`] and chat orchestration's `prompt_cache_window`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptCacheModel {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub id: String,
    /// API protocol.
    pub api: String,
    /// Optional model display name.
    pub name: Option<String>,
    /// Optional compat JSON object.
    pub compat: Option<Object>,
    /// Optional declared prompt cache lifetimes (seconds).
    pub prompt_cache: Option<PromptCacheConfig>,
}

impl From<&Model> for PromptCacheModel {
    fn from(model: &Model) -> Self {
        Self {
            provider: model.provider.clone(),
            id: model.id.clone(),
            api: model.api.clone(),
            name: (!model.name.is_empty()).then(|| model.name.clone()),
            compat: model.compat.clone(),
            prompt_cache: model.prompt_cache,
        }
    }
}

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;

fn refuses_long_retention(model: &PromptCacheModel) -> bool {
    model.api == "anthropic-messages"
        && model.compat.as_ref().and_then(|c| c.get("supportsLongCacheRetention")).and_then(Value::as_bool)
            == Some(false)
}

fn is_claude(model: &PromptCacheModel) -> bool {
    model.id.to_lowercase().contains("claude")
        || model.name.as_deref().unwrap_or_default().to_lowercase().contains("claude")
}

fn cache_control_format(model: &PromptCacheModel) -> Option<&str> {
    model.compat.as_ref()?.get("cacheControlFormat")?.as_str()
}

fn matches_bedrock_hour_claude(s: &str) -> bool {
    // /claude-(?:(?:opus|haiku)-(?:4-[5-9]|5)|sonnet-(?:4-[6-9]|5)|(?:fable|mythos)-5)(?:[-.:@]|$)/
    let mut search = 0usize;
    while let Some(rel) = s[search..].find("claude-") {
        let after = &s[search + rel + "claude-".len()..];
        let mut matched_len = None;
        for prefix in ["opus-", "haiku-"] {
            if let Some(r) = after.strip_prefix(prefix) {
                if let Some(d) = r.strip_prefix("4-").and_then(|x| x.as_bytes().first())
                    && (b'5'..=b'9').contains(d)
                {
                    matched_len = Some(prefix.len() + 3);
                } else if r.starts_with('5') {
                    matched_len = Some(prefix.len() + 1);
                }
            }
        }
        if let Some(r) = after.strip_prefix("sonnet-") {
            if let Some(d) = r.strip_prefix("4-").and_then(|x| x.as_bytes().first())
                && (b'6'..=b'9').contains(d)
            {
                matched_len = Some("sonnet-".len() + 3);
            } else if r.starts_with('5') {
                matched_len = Some("sonnet-".len() + 1);
            }
        }
        for prefix in ["fable-5", "mythos-5"] {
            if after.starts_with(prefix) {
                matched_len = Some(prefix.len());
            }
        }
        if let Some(len) = matched_len {
            let next = after.as_bytes().get(len).copied();
            if next.is_none() || matches!(next, Some(b'-' | b'.' | b':' | b'@')) {
                return true;
            }
        }
        search += rel + 1;
    }
    false
}

/// `supportsLongPromptCacheRetention(model)`: whether an hour-long cache is sent for this resolved
/// model when asked for "long".
pub fn supports_long_prompt_cache_retention(model: &PromptCacheModel) -> bool {
    if model.provider != "anthropic" && model.provider != "amazon-bedrock" {
        return false;
    }
    let id_lower = model.id.to_lowercase();
    let name_lower = model.name.as_deref().unwrap_or_default().to_lowercase();
    if model.provider == "anthropic" {
        return model.api == "anthropic-messages"
            && !refuses_long_retention(model)
            && (id_lower.contains("claude") || name_lower.contains("claude"));
    }
    model.api == "bedrock-converse-stream"
        && (matches_bedrock_hour_claude(&id_lower) || matches_bedrock_hour_claude(&name_lower))
}

fn bedrock_caches(model: &PromptCacheModel) -> bool {
    let id_lower = model.id.to_lowercase();
    let name_lower = model.name.as_deref().unwrap_or_default().to_lowercase();
    if id_lower.contains("amazon.nova") || name_lower.contains("amazon.nova") {
        return true;
    }
    if !id_lower.contains("claude") && !name_lower.contains("claude") {
        return false;
    }
    let has_needle = |s: &str| {
        s.contains("fable-5")
            || s.contains("opus-5")
            || s.contains("sonnet-5")
            || s.contains("haiku-5")
            || s.contains("-4-")
            || s.contains("claude-3-7-sonnet")
            || s.contains("claude-3-5-haiku")
    };
    has_needle(&id_lower) || has_needle(&name_lower)
}

fn is_thirty_minute_open_ai_model(model: &PromptCacheModel) -> bool {
    if model.compat.as_ref().and_then(|c| c.get("supportsExplicitPromptCacheMode")).and_then(Value::as_bool)
        == Some(true)
    {
        return true;
    }
    let lower = model.id.to_lowercase();
    let Some(rest) = lower.strip_prefix("gpt-") else {
        return false;
    };
    let major_end = rest.bytes().take_while(u8::is_ascii_digit).count();
    if major_end == 0 {
        return false;
    }
    let Ok(major) = rest[..major_end].parse::<u64>() else {
        return false;
    };
    let after_major = &rest[major_end..];
    let (minor, after_minor) = if let Some(dot_rest) = after_major.strip_prefix('.') {
        let minor_end = dot_rest.bytes().take_while(u8::is_ascii_digit).count();
        if minor_end == 0 {
            return false;
        }
        let Ok(m) = dot_rest[..minor_end].parse::<u64>() else {
            return false;
        };
        (m, &dot_rest[minor_end..])
    } else {
        (0, after_major)
    };
    if !after_minor.is_empty() && !after_minor.starts_with('-') {
        return false;
    }
    major > 5 || (major == 5 && minor >= 6)
}

fn starts_with_prefix_boundary(s: &str, prefix: &str) -> bool {
    let Some(rest) = s.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty() || rest.starts_with('.') || rest.starts_with('-')
}

/// `ChatTurnCacheScope`: what decides whether a chat turn may keep its cache for an hour.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatTurnCacheScope {
    /// The person's "Keep chat caches for an hour" setting.
    pub long_prompt_cache_retention: bool,
    /// The turn runs on an agent harness (ACP) rather than a Pi provider.
    pub agent_harness: bool,
    /// The turn speaks as a Bot.
    pub bot: bool,
    /// The request source the turn's usage is recorded under; `None` is a plain chat.
    pub usage_source: Option<String>,
    /// The chat mode the turn runs in.
    pub mode: Option<String>,
    /// A paired device started the turn (`ownerKind: "remote"`).
    pub remote_owner: bool,
}

/// `keepsLongPromptCache(turn)`: the hour is the person's choice for chats they attend on this
/// desktop. Bot runs, automations, subagents, agent harnesses and turns a paired device starts
/// keep the default lifetime; side calls and compaction name their own retention.
pub fn keeps_long_prompt_cache(turn: &ChatTurnCacheScope) -> bool {
    turn.long_prompt_cache_retention
        && !turn.agent_harness
        && !turn.bot
        && turn.usage_source.as_deref().is_none_or(|source| source == "chat")
        && turn.mode.as_deref() != Some("assistant-automation")
        && !turn.remote_owner
}

/// The retention a turn's main requests use on `model` (`chatTurnPromptCache(...).retention`):
/// "long" only for a turn that keeps the hour and a model the hour is sent for.
pub fn chat_turn_prompt_cache_retention(turn: &ChatTurnCacheScope, model: &PromptCacheModel) -> CacheRetention {
    if keeps_long_prompt_cache(turn) && supports_long_prompt_cache_retention(model) {
        CacheRetention::Long
    } else {
        CacheRetention::Short
    }
}

/// `promptCacheTtlMs(model, retention)` (`prompt-cache-lifetimes.ts`).
pub fn prompt_cache_ttl_ms(model: &PromptCacheModel, retention: CacheRetention) -> f64 {
    match retention {
        CacheRetention::None => 0.0,
        CacheRetention::Long => {
            if refuses_long_retention(model) {
                return prompt_cache_ttl_ms(model, CacheRetention::Short);
            }
            if let Some(declared) = model.prompt_cache.and_then(|pc| pc.long) {
                return if declared.is_finite() && declared > 0.0 { declared * 1000.0 } else { 0.0 };
            }
            if supports_long_prompt_cache_retention(model) { HOUR_MS } else { 0.0 }
        }
        CacheRetention::Short => {
            if let Some(declared) = model.prompt_cache.and_then(|pc| pc.short) {
                return if declared.is_finite() && declared > 0.0 { declared * 1000.0 } else { 0.0 };
            }
            let id = model.id.to_lowercase();
            if model.provider == "github-copilot" {
                if is_claude(model) {
                    return HOUR_MS;
                }
                if id.starts_with("gpt-")
                    || (id.starts_with('o') && id.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
                {
                    return 24.0 * HOUR_MS;
                }
                return 0.0;
            }
            if model.api == "bedrock-converse-stream" {
                return if bedrock_caches(model) { 5.0 * MINUTE_MS } else { 0.0 };
            }
            if is_claude(model)
                && (model.api == "anthropic-messages" || cache_control_format(model) == Some("anthropic"))
            {
                return 5.0 * MINUTE_MS;
            }
            if (model.provider == "minimax" || model.provider == "minimax-cn")
                && model.api == "anthropic-messages"
                && starts_with_prefix_boundary(&id, "minimax-m2")
            {
                return 5.0 * MINUTE_MS;
            }
            if (model.provider == "moonshotai" || model.provider == "moonshotai-cn")
                && starts_with_prefix_boundary(&id, "kimi-k3")
            {
                return 5.0 * MINUTE_MS;
            }
            if (model.provider == "openai" || model.provider == "azure") && is_thirty_minute_open_ai_model(model) {
                return 30.0 * MINUTE_MS;
            }
            0.0
        }
    }
}
