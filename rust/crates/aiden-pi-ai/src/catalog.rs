//! The bundled pi-ai 1.8.0 catalog for the providers Aiden ships natively (`providers/data/*.json`,
//! copied verbatim into `data/providers/`). Nothing here fetches; models.dev and other catalogs
//! stay manual-only in the app.

use aiden_json::Value;

use crate::catalog_generated::{BUILTIN_PROVIDERS, BuiltinProvider, builtin_provider, provider_data};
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

/// Every pinned pi-ai 1.8.0 provider's chat models (`getBuiltinModels(provider)`), including the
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

/// Providers of Pi's catalog that this app cannot talk to: no protocol of [`crate::transport`] is
/// theirs. Nothing offers them; what is saved for them stays as it is.
pub const PROVIDERS_WITHOUT_TRANSPORT: &[&str] = &["google-vertex"];

/// `getProviders()` without the [`PROVIDERS_WITHOUT_TRANSPORT`].
pub fn usable_provider_ids() -> impl Iterator<Item = &'static str> {
    builtin_provider_ids().into_iter().filter(|id| !PROVIDERS_WITHOUT_TRANSPORT.contains(id))
}

/// What a person reads who still has one of the [`PROVIDERS_WITHOUT_TRANSPORT`] chosen; `None` for
/// every other provider.
pub fn without_transport(provider_id: &str) -> Option<String> {
    let provider = provider(provider_id).filter(|found| PROVIDERS_WITHOUT_TRANSPORT.contains(&found.id))?;
    Some(format!("{} doesn't work in this version of Aiden yet. Choose another provider.", provider.name))
}

/// `models.getAvailable(provider)`: a provider's pinned models once it has stored auth; none
/// without.
pub fn available_models(provider: &str, has_stored_auth: bool) -> Vec<Model> {
    if has_stored_auth { pinned_models(provider) } else { Vec::new() }
}

/// `PI_DEFAULT_MODEL_PER_PROVIDER`, copied from the pinned pi-coding-agent (Pi 1.8.0).
pub const PI_DEFAULT_MODEL_PER_PROVIDER: &[(&str, &str)] = &[
    ("amazon-bedrock", "us.anthropic.claude-opus-5-5"),
    ("ant-ling", "Ling-3.1-flash"),
    ("anthropic", "claude-opus-5-5"),
    ("openai", "gpt-6.2-sol"),
    ("azure", "gpt-6.2-sol"),
    ("openai-codex", "gpt-6.2-sol"),
    ("radius", "balanced"),
    ("nvidia", "nvidia/nemotron-3.5-super-vl-120b-a12b"),
    ("deepseek", "deepseek-v4-pro"),
    ("google", "gemini-4-argon"),
    ("google-vertex", "gemini-4-argon"),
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
