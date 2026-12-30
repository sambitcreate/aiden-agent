//! The bundled pi-ai 1.10.0 catalog for the providers Aiden ships natively (`providers/data/*.json`,
//! copied verbatim into `data/providers/`). Nothing here fetches; models.dev and other catalogs
//! stay manual-only in the app.

use std::sync::LazyLock;

use aiden_json::Value;

use crate::catalog_generated::{BUILTIN_PROVIDERS, BuiltinProvider, builtin_provider, provider_data};
use crate::transport::can_reach;
use crate::types::Model;

fn flatten_chat(text: &str) -> Vec<Model> {
    let Ok(groups) = aiden_json::parse(text) else { return Vec::new() };
    let mut out: Vec<Model> = Vec::new();
    for models in groups.as_object().into_iter().flat_map(|g| g.values()) {
        for model in models.as_object().into_iter().flat_map(|m| m.values()) {
            if model.get("type").and_then(Value::as_str) != Some("chat") {
                continue;
            }
            if let Ok(parsed) = aiden_json::from_value::<Model>(model.clone()) {
                // `Object.fromEntries` keeps the last model per id at the first id's position.
                if let Some(existing) = out.iter_mut().find(|m| m.id == parsed.id) {
                    *existing = parsed;
                } else {
                    out.push(parsed);
                }
            }
        }
    }
    out
}

/// The chat models of a provider Aiden ships natively (Anthropic and OpenAI), in catalog order.
pub fn builtin_models(provider: &str) -> Vec<Model> {
    match provider {
        "anthropic" | "openai" => provider_data(provider).map(flatten_chat).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// `getModel(provider, id)` over the natively bundled catalog.
pub fn builtin_model(provider: &str, id: &str) -> Option<Model> {
    builtin_models(provider).into_iter().find(|m| m.id == id)
}

/// Every pinned pi-ai 1.10.0 provider's chat models (`getBuiltinModels(provider)`), including the
/// providers Aiden reaches through Pi rather than bundling itself.
pub fn pinned_models(provider: &str) -> Vec<Model> {
    provider_data(provider).map(flatten_chat).unwrap_or_default()
}

/// `getBuiltinModel(provider, id)` over the pinned catalog.
pub fn pinned_model(provider: &str, id: &str) -> Option<Model> {
    pinned_models(provider).into_iter().find(|m| m.id == id)
}

/// `getProviders()`: the bundled provider ids, in catalog order.
pub fn builtin_provider_ids() -> Vec<&'static str> {
    BUILTIN_PROVIDERS.iter().map(|provider| provider.id).collect()
}

/// `getProvider(id)`.
pub fn provider(id: &str) -> Option<&'static BuiltinProvider> {
    builtin_provider(id)
}

/// Whether this app can send to `model`, so that it may be offered.
pub fn is_reachable(model: &Model) -> bool {
    can_reach(&model.provider, &model.api, &model.base_url)
}

/// The [`pinned_models`] that this app can send to. Only these are offered; what is saved for the
/// others stays as it is.
pub fn reachable_models(provider: &str) -> Vec<Model> {
    let mut models = pinned_models(provider);
    models.retain(is_reachable);
    models
}

/// Pi's providers with no [`reachable_models`]. Nothing offers them.
static UNREACHABLE_PROVIDERS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    builtin_provider_ids().into_iter().filter(|id| !pinned_models(id).iter().any(is_reachable)).collect()
});

/// What a person reads who still has a provider chosen that this app can't send to; `None` for
/// every other provider.
pub fn without_transport(provider_id: &str) -> Option<String> {
    let provider = provider(provider_id).filter(|found| UNREACHABLE_PROVIDERS.contains(&found.id))?;
    Some(provider_not_supported(provider.name))
}

/// [`without_transport`] by the provider's name.
pub fn provider_not_supported(name: &str) -> String {
    format!("{name} doesn't work in this version of Aiden yet. Choose another provider.")
}

/// The same for one model of a provider whose other models work.
pub fn model_not_supported(name: &str, provider: &str) -> String {
    format!("{name} from {provider} doesn't work in this version of Aiden yet. Choose another model.")
}

/// `models.getAvailable(provider)`: a provider's pinned models once it has stored auth; none
/// without.
pub fn available_models(provider: &str, has_stored_auth: bool) -> Vec<Model> {
    if has_stored_auth { pinned_models(provider) } else { Vec::new() }
}

/// `PI_DEFAULT_MODEL_PER_PROVIDER`, copied from the pinned pi-coding-agent (Pi 1.10.0).
pub const PI_DEFAULT_MODEL_PER_PROVIDER: &[(&str, &str)] = &[
    ("amazon-bedrock", "us.anthropic.claude-opus-5-5"),
    ("ant-ling", "Ling-3.1-flash"),
    ("anthropic", "claude-opus-5-5"),
    ("openai", "gpt-6.2-sol"),
    ("azure", "gpt-6.2-sol"),
    ("openai-codex", "gpt-6.2-sol"),
    ("radius", "deepseek-v4.1-flash"),
    ("nvidia", "nvidia/nemotron-3.5-super-vl-120b-a12b"),
    ("deepseek", "deepseek-v4-pro"),
    ("google", "gemini-4-argon"),
    ("google-vertex", "gemini-4-argon"),
    ("google-ai-ultra", "gemini-4-hydrogen"),
    ("github-copilot", "gpt-6.1-sol"),
    ("openrouter", "moonshotai/kimi-k2.7-code"),
    ("vercel-ai-gateway", "zai/glm-5.3"),
    ("xai", "grok-4.7"),
    ("groq", "openai/gpt-oss-120b"),
    ("cerebras", "gpt-oss-120b"),
    ("zai", "glm-5.3"),
    ("zai-coding-cn", "glm-5.3"),
    ("mistral", "mistral-medium-latest"),
    ("minimax", "MiniMax-M3"),
    ("minimax-cn", "MiniMax-M3"),
    ("moonshotai", "kimi-k2.7-code"),
    ("moonshotai-cn", "kimi-k2.7-code"),
    ("huggingface", "moonshotai/Kimi-K2.7-Code"),
    ("fireworks", "accounts/fireworks/models/kimi-k3"),
    ("together", "moonshotai/Kimi-K3"),
    ("baseten", "zai-org/GLM-5.3"),
    ("opencode", "kimi-k3.1-pro"),
    ("opencode-go", "kimi-k3.1-pro"),
    ("kimi-coding", "kimi-for-coding"),
    ("meta", "muse-spark-1.3"),
    ("cloudflare-workers-ai", "@cf/zai-org/glm-5.3"),
    ("cloudflare-ai-gateway", "workers-ai/@cf/zai-org/glm-5.3"),
    ("qwen-token-plan", "qwen3.8-max"),
    ("qwen-token-plan-cn", "qwen3.8-max"),
    ("qwen-token-plan-individual", "qwen3.8-max"),
    ("qwen-token-plan-individual-cn", "qwen3.8-max"),
    ("xiaomi", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-cn", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-ams", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-sgp", "mimo-v2.6-pro"),
];

/// `piDefaultModelFor`: the pinned default when the provider still serves it, otherwise the first
/// model.
pub fn pi_default_model_for(provider: &str, model_ids: &[String]) -> Option<String> {
    let pinned = PI_DEFAULT_MODEL_PER_PROVIDER.iter().find(|(id, _)| *id == provider).map(|(_, model)| *model);
    match pinned {
        Some(default) if model_ids.iter().any(|id| id == default) => Some(default.to_owned()),
        _ => model_ids.first().cloned(),
    }
}
