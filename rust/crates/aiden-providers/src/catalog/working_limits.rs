//! How much of a model's context a chat uses. Long requests cost more per token on many models and
//! answer worse on some, so a chat with a hosted Claude or GPT model stops before that size.

use aiden_json::Value;
use aiden_pi_ai::types::Model;
use aiden_provider_prefs::helpers::{is_local_provider_deployment, model_id_leaf};

use super::{
    CatalogProvider, ModelCatalog, RuntimeModelLimits, RuntimeModelMetadata, catalog_provider_slug,
    find_raw_for_provider, limit_of, override_value, positive_integer, resolve_provider_runtime_limits,
};

/// The most context a Claude chat uses.
pub const CLAUDE_WORKING_CONTEXT_CAP: f64 = 384_000.0;
/// The most context a chat with OpenAI's own GPT-6.1 (or later) Sol and Terra uses.
pub const OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP: f64 = 500_000.0;
/// The most context a chat with the Astra and Codex models uses.
pub const OPENAI_DEFAULT_WORKING_CONTEXT_CAP: f64 = 272_000.0;

/// `parseGptVersion`: `/^gpt-(\d+)(?:\.(\d+))?(?:-|$)/`.
fn gpt_version(leaf: &str) -> Option<(f64, f64)> {
    let version = leaf.strip_prefix("gpt-")?.split('-').next()?;
    let number = |digits: &str| {
        let plain = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
        plain.then(|| digits.parse::<f64>().ok()).flatten()
    };
    match version.split_once('.') {
        Some((major, minor)) => Some((number(major)?, number(minor)?)),
        None => Some((number(version)?, 0.0)),
    }
}

/// `smallestCostTierIncrease`: the smallest context size from which any price is above the base one.
fn smallest_cost_tier_increase(cost: Option<&Value>) -> Option<f64> {
    let cost = cost?;
    let price = |from: &Value, name: &str| from.get(name).and_then(Value::as_f64).filter(|p| p.is_finite());
    let dearer = |entry: &Value| {
        ["input", "output", "cache_read", "cache_write"].into_iter().any(|name| {
            let base = price(cost, name).filter(|base| *base >= 0.0);
            base.zip(price(entry, name)).is_some_and(|(base, tier)| tier > base)
        })
    };
    let sizes = cost.get("tiers")?.as_array()?.iter().filter_map(|entry| {
        let tier = entry.get("tier")?;
        let context = tier.get("type").and_then(Value::as_str) == Some("context");
        let size = positive_integer(tier.get("size").and_then(Value::as_f64))?;
        (context && dearer(entry)).then_some(size)
    });
    sizes.reduce(f64::min)
}

/// `providerWorkingContextCap`.
fn provider_working_context_cap(provider_id: &str, model_id: &str, bundled: Option<&Value>) -> Option<f64> {
    let leaf = model_id_leaf(model_id);
    let family = bundled
        .and_then(|row| row.get("family"))
        .and_then(Value::as_str)
        .map(|family| aiden_shared::js::trim(family).to_lowercase())
        .unwrap_or_default();
    if leaf.starts_with("claude-") || leaf.contains(".claude-") || family.starts_with("claude") {
        return Some(CLAUDE_WORKING_CONTEXT_CAP);
    }
    if !leaf.starts_with("gpt-") && !family.starts_with("gpt") {
        return None;
    }
    let is_6_1_or_later =
        gpt_version(&leaf).is_some_and(|(major, minor)| major > 6.0 || (major == 6.0 && minor >= 1.0));
    let named = |names: &[&str]| {
        leaf.split('-').any(|part| names.contains(&part))
            || family.strip_prefix("gpt-").is_some_and(|name| names.contains(&name))
    };
    let direct = matches!(provider_id, "openai" | "openai-codex");
    if direct && is_6_1_or_later && named(&["sol", "terra"]) {
        return Some(OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP);
    }
    let codex = named(&["codex"]) || provider_id == "openai-codex";
    if named(&["astra"]) || (codex && !is_6_1_or_later) {
        return Some(OPENAI_DEFAULT_WORKING_CONTEXT_CAP);
    }
    smallest_cost_tier_increase(bundled.and_then(|row| row.get("cost")))
}

/// Lowers a known hosted model's context to what a chat should use of it, unless the person set a
/// context length for the model. Says whether it did.
pub(super) fn cap(
    limits: &mut RuntimeModelLimits,
    catalog: &ModelCatalog,
    provider: &CatalogProvider,
    model_id: &str,
) -> bool {
    let local = is_local_provider_deployment(provider.deployment.as_deref(), Some(&provider.base_url));
    let own_length = provider.metadata(model_id).and_then(|metadata| override_value(metadata, "contextLength"));
    if catalog_provider_slug(&provider.id).is_none()
        || local
        || positive_integer(own_length.and_then(Value::as_f64)).is_some()
    {
        return false;
    }
    let bundled = find_raw_for_provider(catalog, &provider.id, model_id);
    let bundled = bundled.as_deref();
    let input = positive_integer(limit_of(bundled, "input"));
    let working = provider_working_context_cap(&provider.id, model_id, bundled);
    let Some(most) = [input, working].into_iter().flatten().reduce(f64::min) else { return false };
    let capped = most < limits.context_window;
    if capped {
        limits.context_window = most;
    }
    capped
}

/// `withResolvedWorkingLimits`: a built-in provider's model with the limits a chat uses. It also
/// says that the model reads PDF files, which only the models.dev list knows. `provider` carries
/// what the person set for the model.
#[must_use]
pub fn with_working_limits(catalog: &ModelCatalog, provider: &CatalogProvider, mut model: Model) -> Model {
    if catalog_provider_slug(&provider.id).is_none() {
        // Nothing more is known about this provider's models than what their own record says.
        let own = |name| {
            let metadata = provider.metadata(&model.id)?;
            positive_integer(override_value(metadata, name).and_then(Value::as_f64))
        };
        let (context, output) = (own("contextLength"), own("outputLimit"));
        model.context_window = context.unwrap_or(model.context_window);
        if context.is_some() || output.is_some() {
            model.max_tokens = output.unwrap_or(model.max_tokens).min(model.context_window);
        }
        return model;
    }
    let exact = RuntimeModelMetadata {
        context_window: Some(model.context_window),
        max_tokens: Some(model.max_tokens),
        reasoning: Some(model.reasoning),
        input: Some(model.input.clone()),
        ..RuntimeModelMetadata::default()
    };
    let limits = resolve_provider_runtime_limits(catalog, provider, &model.id, Some(&exact));
    model.context_window = limits.context_window;
    model.max_tokens = limits.max_tokens;
    if limits.input.contains(&"pdf") && !model.input.iter().any(|kind| kind == "pdf") {
        model.input.push("pdf".to_owned());
    }
    model
}
