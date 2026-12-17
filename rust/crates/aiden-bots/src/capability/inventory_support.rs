//! Small supporting predicates and config shapes for capability inventory ports:
//! `renderer/shared/model-eligibility.ts`, `model-visibility.ts`, `acp-harness.ts`,
//! (needed subsets). MCP and Composio facts come from `aiden-mcp`, `aiden-composio` and
//! `aiden-subagents`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::capability::shared::sha256_hex;

/// `BotResolvedSkill`.
#[derive(Debug, Clone, Default)]
pub struct BotResolvedSkill {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Description.
    pub description: String,
    /// Private instructions.
    pub instructions: String,
    /// Availability.
    pub available: bool,
    /// Main-only incarnation partition.
    pub incarnation_partition: Option<String>,
}

/// `BotApprovedLocationInput`.
#[derive(Debug, Clone, Default)]
pub struct BotApprovedLocationInput {
    /// Source id.
    pub source_id: String,
    /// Label.
    pub label: String,
    /// Description.
    pub description: Option<String>,
    /// Availability.
    pub available: bool,
    /// Scope fingerprint.
    pub scope_fingerprint: String,
}

/// A JavaScript number holding an integer. Provider metadata is typed `f64` where it is loaded, so
/// `1000000` arrives here as `1000000.0`; a fractional value counts as absent.
fn js_integer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let number = Option::<f64>::deserialize(deserializer)?;
    Ok(number.filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0).map(|n| n as i64))
}

/// `ModelOverrides`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverrides {
    /// Vision override.
    pub vision: Option<bool>,
    /// Max images override.
    #[serde(default, deserialize_with = "js_integer")]
    pub max_images: Option<i64>,
}

/// `ModelMetadata`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModelMetadata {
    /// Source.
    pub source: Option<String>,
    /// Type (`llm`, `embedding`, ...).
    #[serde(rename = "type")]
    pub metadata_type: Option<String>,
    /// Name.
    pub name: Option<String>,
    /// Vision support.
    pub vision: Option<bool>,
    /// Reasoning.
    pub reasoning: Option<bool>,
    /// Context length.
    #[serde(rename = "contextLength", default, deserialize_with = "js_integer")]
    pub context_length: Option<i64>,
    /// Overrides.
    pub overrides: Option<ModelOverrides>,
}

/// Provider config (`Provider`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    /// Id.
    pub id: String,
    /// Kind.
    pub kind: String,
    /// Label.
    pub label: String,
    /// Base URL.
    pub base_url: String,
    /// Models.
    pub models: Vec<String>,
    /// Model metadata by id.
    #[serde(default)]
    pub model_metadata: HashMap<String, ModelMetadata>,
    /// Needs key.
    pub needs_key: Option<bool>,
    /// Has key.
    pub has_key: Option<bool>,
    /// Builtin.
    pub is_builtin: Option<bool>,
    /// Deployment.
    pub deployment: Option<String>,
}

/// `AppSettings` subset.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Exa enabled.
    pub exa_enabled: Option<bool>,
    /// Computer Use enabled.
    pub computer_use_enabled: Option<bool>,
    /// Scheduled tasks enabled.
    pub scheduled_tasks_enabled: Option<bool>,
    /// Skills enabled gate.
    pub skills_enabled: Option<bool>,
    /// Hidden models by provider.
    pub hidden_models_by_provider: Option<Value>,
}

static EMBEDDING_MODEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s._/-])embedd?(?:ing|ings)?(?:$|[\s._/-])").unwrap_or_else(|_| unreachable!())
});
static EMBEDDING_FAMILY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s._/-])(?:e5|bge|gte|embedqa|embedcode|mpnet|mini[\s._-]?lm|instructor)(?:$|[\s._/-])")
        .unwrap_or_else(|_| unreachable!())
});
static RERANK_MODEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s._/-])rerank(?:er|ing)?(?:$|[\s._/-])").unwrap_or_else(|_| unreachable!()));

fn is_explicit_non_chat_type(value: Option<&str>) -> bool {
    matches!(value, Some("embedding" | "reranker" | "image" | "audio" | "video"))
}

/// `isNonChatModel`.
pub fn is_non_chat_model(model: &str, metadata_type: Option<&str>) -> bool {
    if is_explicit_non_chat_type(metadata_type) {
        return true;
    }
    if metadata_type == Some("llm") {
        return false;
    }
    EMBEDDING_MODEL_RE.is_match(model) || EMBEDDING_FAMILY_RE.is_match(model) || RERANK_MODEL_RE.is_match(model)
}

/// `isModelHidden`.
pub fn is_model_hidden(hidden: Option<&Value>, provider_id: &str, model_id: &str) -> bool {
    let Some(rule) = hidden.and_then(|value| value.get(provider_id)) else {
        return false;
    };
    if let Some(items) = rule.as_array() {
        return items.iter().any(|item| item.as_str().is_some_and(|text| text == "*" || text == model_id));
    }
    if rule.get("policyHidden").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    let exception = rule
        .get("exceptions")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(model_id)));
    if rule.get("defaultVisibility").and_then(Value::as_str) == Some("hidden") { !exception } else { exception }
}

/// `isAcpHarnessProvider`.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    provider_id == "antigravity"
}

/// `digest(value)` = SHA-256 hex of JSON.stringify(value) (insertion order).
pub fn digest_json(value: &Value) -> String {
    sha256_hex(serde_json::to_string(value).unwrap_or_default().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::ModelMetadata;

    #[test]
    fn a_context_length_saved_as_a_float_is_read() {
        let read = |text: &str| serde_json::from_str::<ModelMetadata>(text).expect("metadata").context_length;
        assert_eq!(read(r#"{"contextLength":1000000.0}"#), Some(1_000_000));
        assert_eq!(read(r#"{"contextLength":8192}"#), Some(8_192));
        assert_eq!(read(r#"{"contextLength":0.5}"#), None);
        assert_eq!(read("{}"), None);
    }
}
