//! `models.js`: cost and thinking-level helpers.

use crate::types::{Model, THINKING_LEVELS, Usage, UsageCost};

/// `calculateCost(model, usage)`: fills `usage.cost` (dollars) and marks it computed locally.
pub fn calculate_cost(model: &Model, usage: &mut Usage) {
    let input_tokens = usage.input + usage.cache_read + usage.cache_write;
    let (mut input, mut output, mut cache_read, mut cache_write) =
        (model.cost.input, model.cost.output, model.cost.cache_read, model.cost.cache_write);
    let mut matched = -1.0;
    for tier in model.cost.tiers.iter().flatten() {
        if input_tokens > tier.input_tokens_above && tier.input_tokens_above > matched {
            (input, output, cache_read, cache_write) = (tier.input, tier.output, tier.cache_read, tier.cache_write);
            matched = tier.input_tokens_above;
        }
    }
    let long_write = usage.cache_write_1h.unwrap_or(0.0);
    let short_write = usage.cache_write - long_write;
    let cost = UsageCost {
        input: (input / 1_000_000.0) * usage.input,
        output: (output / 1_000_000.0) * usage.output,
        cache_read: (cache_read / 1_000_000.0) * usage.cache_read,
        cache_write: (cache_write * short_write + input * 2.0 * long_write) / 1_000_000.0,
        total: 0.0,
        total_from_provider: Some(false),
    };
    let total = cost.input + cost.output + cost.cache_read + cost.cache_write;
    usage.cost = UsageCost { total, ..cost };
}

/// `getSupportedThinkingLevels(model)`.
pub fn supported_thinking_levels(model: &Model) -> Vec<&'static str> {
    if !model.reasoning {
        return vec!["off"];
    }
    THINKING_LEVELS
        .into_iter()
        .filter(|level| match model.thinking_map(level) {
            Some(v) if v.is_null() => false,
            mapped => !(*level == "xhigh" || *level == "max") || mapped.is_some(),
        })
        .collect()
}

/// `clampThinkingLevel(model, level)`.
pub fn clamp_thinking_level(model: &Model, level: &str) -> &'static str {
    let available = supported_thinking_levels(model);
    let first = available.first().copied().unwrap_or("off");
    if let Some(found) = available.iter().find(|l| **l == level) {
        return found;
    }
    let Some(requested) = THINKING_LEVELS.iter().position(|l| *l == level) else {
        return first;
    };
    if let Some(up) = THINKING_LEVELS[requested..].iter().find(|l| available.contains(l)) {
        return up;
    }
    if let Some(down) = THINKING_LEVELS[..requested].iter().rev().find(|l| available.contains(l)) {
        return down;
    }
    first
}
