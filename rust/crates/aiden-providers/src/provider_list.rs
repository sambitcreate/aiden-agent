//! Port of `main/services/provider-list-core.ts` and `pi-default-models.ts`: the provider list
//! the app shows, the virtual ChatGPT / Codex provider, and Pi's per-provider default model.

use std::collections::BTreeMap;

use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};

/// The Codex provider id.
pub const OPENAI_CODEX_PROVIDER_ID: &str = "openai-codex";
/// The Codex provider label.
pub const OPENAI_CODEX_PROVIDER_LABEL: &str = "ChatGPT / Codex";
/// The Codex base URL.
pub const OPENAI_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";
/// The renderer channel for Codex sign-in status.
pub const CODEX_PROVIDER_STATUS_CHANGED_CHANNEL: &str = "providers:auth:status-changed";

/// `PI_DEFAULT_MODEL_PER_PROVIDER` (Pi 1.6.0 `defaultModelPerProvider`). Never routes by price.
pub const PI_DEFAULT_MODEL_PER_PROVIDER: [(&str, &str); 42] = [
    ("amazon-bedrock", "us.anthropic.claude-opus-5-5"),
    ("ant-ling", "Ring-2.6-1T"),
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
    ("mistral", "devstral-medium-latest"),
    ("minimax", "MiniMax-M3"),
    ("minimax-cn", "MiniMax-M3"),
    ("moonshotai", "kimi-k2.7-code"),
    ("moonshotai-cn", "kimi-k2.7-code"),
    ("huggingface", "moonshotai/Kimi-K2.7-Code"),
    ("fireworks", "accounts/fireworks/models/kimi-k3"),
    ("together", "moonshotai/Kimi-K3"),
    ("baseten", "zai-org/GLM-5.3"),
    ("opencode", "kimi-k2.7-code"),
    ("opencode-go", "kimi-k3.1-pro"),
    ("kimi-coding", "kimi-for-coding"),
    ("meta", "muse-spark-1.3"),
    ("cloudflare-workers-ai", "@cf/moonshotai/kimi-k2.7-code"),
    ("cloudflare-ai-gateway", "workers-ai/@cf/moonshotai/kimi-k2.7-code"),
    ("qwen-token-plan", "qwen3.8-max"),
    ("qwen-token-plan-cn", "qwen3.8-max"),
    ("qwen-token-plan-individual", "qwen3.8-max"),
    ("qwen-token-plan-individual-cn", "qwen3.8-max"),
    ("xiaomi", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-cn", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-ams", "mimo-v2.6-pro"),
    ("xiaomi-token-plan-sgp", "mimo-v2.6-pro"),
];

/// `piDefaultModelFor`: Pi's default when the provider still serves it, else its first model.
pub fn pi_default_model_for(provider_id: &str, model_ids: &[String]) -> Option<String> {
    let pi_default = PI_DEFAULT_MODEL_PER_PROVIDER.iter().find(|(p, _)| *p == provider_id).map(|(_, m)| *m);
    match pi_default {
        Some(model) if model_ids.iter().any(|id| id == model) => Some(model.to_owned()),
        _ => model_ids.first().cloned(),
    }
}

/// `providerDisplayLabel`: stable product copy for unclear upstream names.
pub fn provider_display_label(provider_id: &str, upstream_label: &str) -> String {
    if provider_id == "opencode-go" { "OpenCode Go".into() } else { upstream_label.into() }
}

/// `CodexModelSummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexModelSummary {
    /// Id.
    pub id: String,
    /// Name.
    pub name: String,
    /// Pi API.
    pub api: String,
    /// Reasoning.
    pub reasoning: bool,
    /// Vision.
    pub vision: bool,
    /// Context window.
    pub context_window: f64,
    /// Output limit.
    pub max_tokens: f64,
    /// Thinking levels.
    pub thinking_levels: Vec<String>,
}

/// `CodexProviderSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexProviderSnapshot {
    /// Signed in.
    pub configured: bool,
    /// The sign-in needs attention.
    pub needs_attention: bool,
    /// Models ChatGPT serves.
    pub models: Vec<CodexModelSummary>,
}

/// `CodexProviderStatusChangedEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexProviderStatusChangedEvent {
    /// Always `openai-codex`.
    pub provider_id: &'static str,
    /// The sign-in needs attention.
    pub needs_attention: bool,
}

/// A status subscription's unsubscribe.
pub type Unsubscribe = Box<dyn FnOnce() + Send>;

/// `forwardCodexProviderStatusChanges`: each status signal becomes one renderer event.
pub fn forward_codex_provider_status_changes(
    on_status_change: impl FnOnce(Box<dyn Fn(bool) + Send + Sync>) -> Unsubscribe,
    broadcast: impl Fn(&str, CodexProviderStatusChangedEvent) + Send + Sync + 'static,
    on_authority_changed: impl Fn() + Send + Sync + 'static,
) -> Unsubscribe {
    on_status_change(Box::new(move |needs_attention| {
        on_authority_changed();
        broadcast(
            CODEX_PROVIDER_STATUS_CHANGED_CHANNEL,
            CodexProviderStatusChangedEvent { provider_id: OPENAI_CODEX_PROVIDER_ID, needs_attention },
        );
    }))
}

/// `assertMutableProviderId`: the OAuth-backed Codex id never takes the API-key path.
pub fn assert_mutable_provider_id(provider_id: &str) -> Result<(), String> {
    if provider_id == OPENAI_CODEX_PROVIDER_ID {
        return Err("ChatGPT / Codex is managed through its built-in sign-in settings.".into());
    }
    Ok(())
}

/// `mergeCodexProvider`: Codex joins the list only while OAuth says it is configured; a stored
/// record with the reserved id is hidden either way.
pub fn merge_codex_provider(providers: &[Provider], snapshot: Option<&CodexProviderSnapshot>) -> Vec<Provider> {
    let mut list: Vec<Provider> = providers.iter().filter(|p| p.id != OPENAI_CODEX_PROVIDER_ID).cloned().collect();
    let Some(snapshot) = snapshot.filter(|s| s.configured && !s.needs_attention) else { return list };
    let mut model_ids: Vec<String> = Vec::new();
    for model in &snapshot.models {
        if !model_ids.contains(&model.id) {
            model_ids.push(model.id.clone());
        }
    }
    let metadata: BTreeMap<String, ProviderModelMetadata> = snapshot
        .models
        .iter()
        .map(|m| {
            (
                m.id.clone(),
                ProviderModelMetadata {
                    name: Some(m.name.clone()),
                    model_type: Some("llm".into()),
                    vision: Some(m.vision),
                    tool_call: Some(true),
                    reasoning: Some(m.reasoning),
                    thinking_levels: Some(m.thinking_levels.clone()),
                    context_length: Some(m.context_window),
                    ..ProviderModelMetadata::new("provider")
                },
            )
        })
        .collect();
    list.push(Provider {
        id: OPENAI_CODEX_PROVIDER_ID.into(),
        kind: "openai".into(),
        label: OPENAI_CODEX_PROVIDER_LABEL.into(),
        base_url: OPENAI_CODEX_BASE_URL.into(),
        default_model: pi_default_model_for(OPENAI_CODEX_PROVIDER_ID, &model_ids),
        models: model_ids,
        model_metadata: Some(metadata),
        needs_key: true,
        is_preset: Some(true),
        is_builtin: Some(true),
        has_key: true,
        can_logout: Some(true),
        ..Provider::default()
    });
    list
}
