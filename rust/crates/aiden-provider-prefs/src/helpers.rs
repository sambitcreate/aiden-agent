//! Small shared helpers the picker and composer use, ported here so later owners reuse them:
//! `renderer/shared/provider-deployment.ts` (loopback/local), `model-eligibility.ts`
//! (`isNonChatModel`), `model-catalog-provider.ts` (`modelIdLeaf`) and
//! `custom-model-options.ts` (`customModelThinkingLevels`).

use std::sync::LazyLock;

use aiden_json::Value;
use aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
use regex::Regex;

/// `isLoopbackProviderBaseUrl`: `localhost`, `::1` or `127.x.y.z` per the WHATWG URL parser.
pub fn is_loopback_provider_base_url(base_url: Option<&str>) -> bool {
    let Some(base_url) = base_url.filter(|u| !u.is_empty()) else { return false };
    let Ok(url) = url::Url::parse(base_url) else { return false };
    let Some(host) = url.host_str() else { return false };
    let lower = host.to_lowercase();
    let host = lower.strip_prefix('[').unwrap_or(&lower);
    let host = host.strip_suffix(']').unwrap_or(host);
    let host = host.strip_suffix('.').unwrap_or(host);
    host == "localhost" || host == "::1" || is_127_dotted(host)
}

fn is_127_dotted(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..].iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// `resolveProviderDeployment`: an explicit `deployment` wins, else the loopback check.
pub fn resolve_provider_deployment(deployment: Option<&str>, base_url: Option<&str>) -> &'static str {
    match deployment {
        Some("local") => "local",
        Some("hosted") => "hosted",
        _ if is_loopback_provider_base_url(base_url) => "local",
        _ => "hosted",
    }
}

/// `isLocalProviderDeployment`.
pub fn is_local_provider_deployment(deployment: Option<&str>, base_url: Option<&str>) -> bool {
    resolve_provider_deployment(deployment, base_url) == "local"
}

#[allow(clippy::expect_used, reason = "constant patterns")]
static EMBEDDING_MODEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s._/-])embedd?(?:ing|ings)?(?:$|[\s._/-])").expect("valid"));
#[allow(clippy::expect_used, reason = "constant patterns")]
static EMBEDDING_FAMILY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._/-])(?:e5|bge|gte|embedqa|embedcode|mpnet|mini[\s._-]?lm|instructor)(?:$|[\s._/-])")
        .expect("valid")
});
#[allow(clippy::expect_used, reason = "constant patterns")]
static RERANK_MODEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s._/-])rerank(?:er|ing)?(?:$|[\s._/-])").expect("valid"));

fn is_explicit_non_chat_type(value: Option<&str>) -> bool {
    matches!(value, Some("embedding" | "reranker" | "image" | "audio" | "video"))
}

/// `isNonChatModel`: closed text-generation eligibility shared by pickers and main admission.
pub fn is_non_chat_model(model: &str, metadata_type: Option<&str>, catalog_type: Option<&str>) -> bool {
    if is_explicit_non_chat_type(metadata_type) || is_explicit_non_chat_type(catalog_type) {
        return true;
    }
    if metadata_type == Some("llm") || catalog_type == Some("llm") {
        return false;
    }
    EMBEDDING_MODEL_RE.is_match(model) || EMBEDDING_FAMILY_RE.is_match(model) || RERANK_MODEL_RE.is_match(model)
}

/// `modelIdLeaf`: the text after the last `/`, lowercased.
pub fn model_id_leaf(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_lowercase()
}

/// `customModelThinkingLevels`: explicit server presets from a custom model's options.
pub fn custom_model_thinking_levels(options: Option<&Value>) -> Option<Vec<&'static str>> {
    let options = options?.as_object()?;
    if options.get("reasoning") != Some(&Value::Bool(true)) {
        return None;
    }
    let effort_control = options.get("effortControl")?;
    if !aiden_shared::js::truthy(Some(effort_control)) {
        return None;
    }
    if let Some(levels) = options.get("effortLevels") {
        let declared: Vec<&str> =
            levels.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let selected: Vec<&'static str> =
            GENERATION_THINKING_LEVELS.iter().copied().filter(|l| declared.contains(l)).collect();
        return (!selected.is_empty()).then_some(selected);
    }
    match effort_control.as_str() {
        Some("glm") => Some(vec!["off", "low", "high", "max"]),
        Some("openai") => Some(vec!["off", "low", "medium", "high"]),
        _ => None,
    }
}

/// Whether setting built-in `provider_id` up with a key asks more than one question: an account id
/// beside the key, or which of a computer's own credentials to use.
pub fn asks_more_than_a_key(provider_id: &str) -> bool {
    matches!(provider_id, "amazon-bedrock" | "google-vertex" | "cloudflare-workers-ai" | "cloudflare-ai-gateway")
}
