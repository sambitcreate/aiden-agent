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

use aiden_pi_ai::catalog::{is_reachable, reachable_models, without_transport};

/// `PI_DEFAULT_MODEL_PER_PROVIDER` (Pi 1.10.0 `defaultModelPerProvider`). Never routes by price.
/// One table, kept in aiden-pi-ai next to the pinned catalog it must agree with.
pub use aiden_pi_ai::catalog::{PI_DEFAULT_MODEL_PER_PROVIDER, pi_default_model_for};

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

/// `piModelMetadataFor` as the renderer's `ProviderModelMetadata`.
pub fn pi_provider_model_metadata(provider_id: &str, model: &aiden_pi_ai::types::Model) -> ProviderModelMetadata {
    let metadata = crate::pi_metadata::pi_model_metadata_for(provider_id, model);
    ProviderModelMetadata {
        source: metadata.source.to_owned(),
        name: Some(metadata.name),
        model_type: Some(metadata.model_type.to_owned()),
        vision: Some(metadata.vision),
        reasoning: Some(metadata.reasoning),
        thinking_levels: metadata.thinking_levels.map(|levels| levels.into_iter().map(str::to_owned).collect()),
        thinking_can_disable: metadata.thinking_can_disable,
        context_length: Some(metadata.context_length),
        tool_call: Some(true),
        ..ProviderModelMetadata::default()
    }
}

/// `builtinProviderRecord`: one Pi built-in as the renderer's `Provider`, with every model of the
/// pinned catalog that this app can send to. `has_key` is whether this machine already has a usable credential.
pub fn builtin_provider_record(provider: &aiden_pi_ai::catalog_generated::BuiltinProvider, has_key: bool) -> Provider {
    let id = provider.id;
    let models = reachable_models(id);
    let model_ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
    let metadata: BTreeMap<String, ProviderModelMetadata> =
        models.iter().map(|model| (model.id.clone(), pi_provider_model_metadata(id, model))).collect();
    // `listBuiltinProviders`' `authMethods`: Pi's `auth.apiKey.name` labels the API-key method
    // (the setup dialog's method button, e.g. "Gemini API key").
    let mut auth_methods = Vec::new();
    if let Some(name) = provider.api_key_name {
        auth_methods.push(aiden_json::json!({
            "type": "api_key",
            "label": name,
            "canLogin": provider.api_key_login,
        }));
    }
    if provider.oauth_login {
        auth_methods.push(aiden_json::json!({
            "type": "oauth",
            "label": crate::oauth::login_label(id).or(provider.oauth_name).unwrap_or("Sign in"),
            "canLogin": true,
        }));
    }
    Provider {
        id: id.to_owned(),
        // `kind` survives the renderer's legacy DTO; Pi owns the transport of built-in providers.
        kind: "openai".to_owned(),
        label: provider_display_label(id, provider.name),
        base_url: provider.base_url.to_owned(),
        default_model: pi_default_model_for(id, &model_ids),
        models: model_ids,
        model_metadata: (!metadata.is_empty()).then_some(metadata),
        needs_key: true,
        deployment: Some("hosted".to_owned()),
        is_builtin: Some(true),
        has_key,
        can_logout: has_key.then_some(true),
        auth_methods: Some(aiden_json::Value::Array(auth_methods)),
        ..Provider::default()
    }
}

/// A provider Aiden ships: one of Pi's pinned built-ins, or Aiden's own
/// (`registerAidenBuiltinProviders`).
pub fn registered_builtin_provider(
    provider_id: &str,
) -> Option<&'static aiden_pi_ai::catalog_generated::BuiltinProvider> {
    let own = &crate::concentrate_provider::CONCENTRATE_BUILTIN;
    aiden_pi_ai::catalog::provider(provider_id).or_else(|| (provider_id == own.id).then_some(own))
}

/// Every id [`registered_builtin_provider`] knows, Pi's first.
pub fn registered_builtin_provider_ids() -> Vec<&'static str> {
    let mut ids = aiden_pi_ai::catalog::builtin_provider_ids();
    ids.push(crate::concentrate_provider::CONCENTRATE_PROVIDER_ID);
    ids
}

/// Replace a built-in record's models with the ones its catalog currently serves
/// (`provider.getModels()`), as far as this app can send to them: a dynamic catalog ships no pinned
/// models.
pub fn with_registry_models(record: Provider, models: &[aiden_pi_ai::types::Model]) -> Provider {
    if models.is_empty() {
        return record;
    }
    let reachable: Vec<_> = models.iter().filter(|model| is_reachable(model)).cloned().collect();
    with_listed_models(record, &reachable)
}

/// The model fields of `builtinProviderRecord`: every one of `models`, with what its record says of
/// it. An agent harness lists its models with this: no HTTP transport serves them, so
/// [`with_registry_models`] would leave them out.
pub fn with_listed_models(mut record: Provider, models: &[aiden_pi_ai::types::Model]) -> Provider {
    record.models = models.iter().map(|model| model.id.clone()).collect();
    record.model_metadata =
        Some(models.iter().map(|model| (model.id.clone(), pi_provider_model_metadata(&record.id, model))).collect());
    record.default_model = pi_default_model_for(&record.id, &record.models);
    record
}

/// `providerRegistry.builtinProviders()` (minus Codex, whose subscription sign-in has its own UI,
/// and the providers this app can't send to) as renderer records. `has_key` answers whether that
/// provider's credential is available.
pub fn builtin_provider_records(has_key: &dyn Fn(&str) -> bool) -> Vec<Provider> {
    registered_builtin_provider_ids()
        .into_iter()
        .filter(|id| *id != OPENAI_CODEX_PROVIDER_ID && without_transport(id).is_none())
        .filter_map(registered_builtin_provider)
        .map(|provider| builtin_provider_record(provider, has_key(provider.id)))
        .collect()
}

/// The merged list `providers:list` answers: every built-in provider, then the configured custom
/// providers (a stored record with a built-in id never shadows the built-in one).
pub fn list_providers_with_builtins(custom: Vec<Provider>, has_key: &dyn Fn(&str) -> bool) -> Vec<Provider> {
    let builtin_ids: std::collections::BTreeSet<&str> = registered_builtin_provider_ids().into_iter().collect();
    let mut list = builtin_provider_records(has_key);
    list.extend(custom.into_iter().filter(|provider| !builtin_ids.contains(provider.id.as_str())));
    list
}
