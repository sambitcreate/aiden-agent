//! Token usage projection for ACP turns (`main/services/acp/usage.ts`).

use aiden_json::Value;
use aiden_pi_ai::{Usage, UsageCost};

use crate::protocol::PromptResponse;

pub fn empty_usage() -> Usage {
    Usage {
        input: 0.0,
        output: 0.0,
        cache_read: 0.0,
        cache_write: 0.0,
        cache_write_1h: None,
        reasoning: None,
        image_output: None,
        total_tokens: 0.0,
        cost: UsageCost {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            total: 0.0,
            total_from_provider: None,
        },
    }
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0).map(|n| n as u64)
}

/// `usageFromPrompt`.
pub fn usage_from_prompt(response: &PromptResponse) -> Usage {
    let mut usage = empty_usage();
    let standard = response.usage.as_ref();
    let tokens = response.meta.as_ref().and_then(|m| m.get("quota")).and_then(|q| q.get("token_count"));

    let cache_read = standard.and_then(|s| s.cached_read_tokens).unwrap_or(0);
    let cache_write = standard.and_then(|s| s.cached_write_tokens).unwrap_or(0);
    let raw_input =
        json_u64(tokens.and_then(|t| t.get("input_tokens"))).or_else(|| standard.map(|s| s.input_tokens)).unwrap_or(0);
    let input = raw_input.saturating_sub(cache_read);
    let output = json_u64(tokens.and_then(|t| t.get("output_tokens")))
        .or_else(|| standard.map(|s| s.output_tokens))
        .unwrap_or(0);
    let reasoning = standard.and_then(|s| s.thought_tokens);

    usage.cache_read = cache_read as f64;
    usage.cache_write = cache_write as f64;
    usage.input = input as f64;
    usage.output = output as f64;
    usage.reasoning = reasoning.map(|r| r as f64);
    usage.total_tokens = (input + output + cache_read + cache_write) as f64;
    usage
}
