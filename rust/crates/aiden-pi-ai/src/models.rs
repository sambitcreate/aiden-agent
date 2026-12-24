//! `models.js`: cost and thinking-level helpers, plus `utils/openrouter-cost.js`.

use aiden_json::Value;

use crate::types::{Model, ModelCost, THINKING_LEVELS, Usage, UsageCost};

/// `calculateCost(model, usage)`: fills `usage.cost` (dollars) and marks it computed locally.
pub fn calculate_cost(model: &Model, usage: &mut Usage) {
    calculate_cost_at(&model.cost, usage);
}

/// [`calculate_cost`] at `prices`, for models that are not chat [`Model`]s.
pub fn calculate_cost_at(prices: &ModelCost, usage: &mut Usage) {
    let input_tokens = usage.input + usage.cache_read + usage.cache_write;
    let (mut input, mut output, mut cache_read, mut cache_write) =
        (prices.input, prices.output, prices.cache_read, prices.cache_write);
    let mut matched = -1.0;
    for tier in prices.tiers.iter().flatten() {
        if input_tokens > tier.input_tokens_above && tier.input_tokens_above > matched {
            (input, output, cache_read, cache_write) = (tier.input, tier.output, tier.cache_read, tier.cache_write);
            matched = tier.input_tokens_above;
        }
    }
    let long_write = usage.cache_write_1h.unwrap_or(0.0);
    let short_write = usage.cache_write - long_write;
    // Image models price image tokens at `imageOutput` and the rest of output at `output`. Without
    // the provider's split all output counts as image tokens: that price never undercharges.
    let image_rate = prices.image_output;
    let image_tokens =
        if image_rate.is_some() { usage.output.min(usage.image_output.unwrap_or(usage.output)) } else { 0.0 };
    let cost = UsageCost {
        input: (input / 1_000_000.0) * usage.input,
        output: (output * (usage.output - image_tokens) + image_rate.unwrap_or(0.0) * image_tokens) / 1_000_000.0,
        cache_read: (cache_read / 1_000_000.0) * usage.cache_read,
        cache_write: (cache_write * short_write + input * 2.0 * long_write) / 1_000_000.0,
        total: 0.0,
        total_from_provider: Some(false),
    };
    let total = cost.input + cost.output + cost.cache_read + cost.cache_write;
    usage.cost = UsageCost { total, ..cost };
}

/// `isOpenRouterModel(model)`: by provider id, which survives base-URL overrides, or by host,
/// which covers regional endpoints.
pub fn is_openrouter_model(model: &Model) -> bool {
    model.provider == "openrouter" || model.base_url.contains("openrouter.ai")
}

/// `applyOpenRouterReportedCost(usage, reported)`: replaces the catalog total with OpenRouter's
/// billed cost when the response carries complete, valid accounting.
pub fn apply_openrouter_reported_cost(usage: &mut Usage, reported: &Value) {
    let valid = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0);
    let Some(cost) = valid(reported.get("cost")) else { return };
    let total = match reported.get("is_byok").and_then(Value::as_bool) {
        Some(false) => Some(cost),
        Some(true) => reported.get("cost_details").and_then(|details| {
            let upstream = match details.get("upstream_inference_cost") {
                Some(Value::Null) => {
                    valid(details.get("upstream_inference_prompt_cost"))?
                        + valid(details.get("upstream_inference_completions_cost"))?
                }
                reported => valid(reported)?,
            };
            Some(cost + upstream)
        }),
        None => None,
    };
    if let Some(total) = total {
        usage.cost.total = total;
        usage.cost.total_from_provider = Some(true);
    }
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

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn image_tokens_are_priced_at_the_image_rate() {
        let prices = ModelCost { input: 0.5, output: 3.0, image_output: Some(60.0), ..ModelCost::default() };
        let priced = |image_output| {
            let mut usage = Usage { output: 1_000_000.0, image_output, ..Usage::default() };
            calculate_cost_at(&prices, &mut usage);
            usage.cost.output
        };
        assert_eq!(priced(Some(500_000.0)), 31.5);
        assert_eq!(priced(None), 60.0);
        // A split larger than the output never bills more than the output.
        assert_eq!(priced(Some(2_000_000.0)), 60.0);
    }

    #[test]
    fn openrouters_bill_replaces_the_catalog_total_only_when_it_is_complete() {
        let billed = |reported: Value| {
            let mut usage = Usage { cost: UsageCost { total: 9.0, ..UsageCost::default() }, ..Usage::default() };
            apply_openrouter_reported_cost(&mut usage, &reported);
            (usage.cost.total, usage.cost.total_from_provider == Some(true))
        };
        assert_eq!(billed(json!({ "cost": 0.25, "is_byok": false })), (0.25, true));
        let upstream = json!({ "cost": 0.25, "is_byok": true, "cost_details": { "upstream_inference_cost": 0.5 } });
        assert_eq!(billed(upstream), (0.75, true));
        let split = json!({ "cost": 0.25, "is_byok": true, "cost_details": {
            "upstream_inference_cost": null,
            "upstream_inference_prompt_cost": 0.25,
            "upstream_inference_completions_cost": 0.5
        } });
        assert_eq!(billed(split), (1.0, true));
        for incomplete in [
            json!({ "cost": 0.25 }),
            json!({ "is_byok": false }),
            json!({ "cost": -1, "is_byok": false }),
            json!({ "cost": 0.25, "is_byok": true }),
            json!({ "cost": 0.25, "is_byok": true, "cost_details": {} }),
        ] {
            assert_eq!(billed(incomplete.clone()), (9.0, false), "{incomplete:?}");
        }
    }
}
