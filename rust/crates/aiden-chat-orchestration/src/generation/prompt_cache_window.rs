//! How long the provider still holds a chat's prompt (`main/services/generation-context.ts`,
//! `promptCacheWindow`).

use aiden_agent_core::AgentMessage;
use aiden_pi_ai::CacheRetention;
use aiden_pi_ai::prompt_cache_lifetimes::{PromptCacheModel, prompt_cache_ttl_ms};

use super::context::PromptCacheWindow;

/// A cache-warming request that read or wrote the cache without a transcript entry.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptCacheRefresh {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Request start epoch ms.
    pub request_started_at: f64,
}

/// The retention the chat's latest request from this provider and model asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCacheRetentionRecord {
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Requested retention.
    pub retention: CacheRetention,
}

/// `promptCacheWindow(model, messages, refresh, retention)`.
pub fn prompt_cache_window(
    model: &PromptCacheModel,
    messages: &[AgentMessage],
    refresh: Option<&PromptCacheRefresh>,
    retention: Option<&PromptCacheRetentionRecord>,
) -> Option<PromptCacheWindow> {
    let kept = match retention {
        Some(r) if r.provider == model.provider && r.model == model.id => r.retention,
        _ => CacheRetention::Short,
    };
    let ttl_ms = prompt_cache_ttl_ms(model, kept);
    if ttl_ms == 0.0 {
        return None;
    }
    for message in messages.iter().rev() {
        let AgentMessage::Assistant(assistant) = message else { continue };
        if assistant.provider != model.provider || assistant.model != model.id {
            return None;
        }
        if assistant.usage.cache_read + assistant.usage.cache_write > 0.0 && assistant.timestamp.is_finite() {
            let refreshed = refresh.is_some_and(|r| {
                r.provider == model.provider && r.model == model.id && r.request_started_at > assistant.timestamp
            });
            let last_request_at = if refreshed {
                refresh.map_or(assistant.timestamp, |r| r.request_started_at)
            } else {
                assistant.timestamp
            };
            return Some(PromptCacheWindow { ttl_ms, last_request_at });
        }
    }
    None
}
