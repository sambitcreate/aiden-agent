//! Settings → Providers page, connection chooser, key, local, built-in and remove dialogs, the
//! custom endpoint editor and the manual model-catalog refresh; `ProvidersHost`.
//!
//! Tier 2 Rune feature crate (docs/plans/rust-rune-port/providers.md §2, §3.7; master plan D10,
//! D27). The page view is registered by `aiden-feature-settings`; the chooser view is reused by
//! onboarding. Hidden: “Connect Tailscale server”, every provider the host's capability filter
//! leaves out, and Apple Foundation Models away from macOS (never stubbed).

#![forbid(unsafe_code)]

pub mod builtin_setup;
pub mod codex;
pub mod dialogs;
pub mod fake;
pub mod foundation_models;
pub mod gemini_access;
pub mod harness_runtime;
pub mod host;
pub mod model_options;
pub mod model_visibility;
pub mod page;

use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use std::collections::BTreeMap;

pub use host::{
    BuiltinAuthPrompt, BuiltinAuthQuestion, BuiltinAuthUiEvent, CatalogStatus, CatalogUpdate, ChooserMethod, Discovery,
    FoundationModelsConnectionStatus, FoundationModelsState, ProvidersHost, ProvidersLoad, ProvidersReply,
    ProvidersRequest, ProvidersUi, RequestId, Runtime,
};
pub use page::{connection_chooser, providers_overlays, providers_page};

/// The palette, type scale and motion one view renders with.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub p: aiden_ui::Pal,
    pub t: aiden_ui::Type,
    pub m: aiden_ui::Motion,
}

impl Look {
    /// The fallback look for a scheme (tests and goldens).
    pub fn fallback(dark: bool) -> Self {
        let scheme = if dark { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light };
        Self { p: aiden_ui::Pal::fallback(scheme), t: aiden_ui::Type::at(14.0, 12.0), m: aiden_ui::Motion::new(true) }
    }
}

/// `availableChatModel`: the provider's first visible chat model, when it can chat.
pub fn available_chat_model<'a>(
    provider: &'a Provider,
    hidden: Option<&aiden_json::Value>,
    gemini_scope: Option<&str>,
) -> Option<&'a str> {
    if provider.needs_key && !provider.has_key {
        return None;
    }
    if !aiden_shared::gemini_usage_scope::can_use_gemini_chat_model(gemini_scope, &provider.id, false) {
        return None;
    }
    aiden_shared::model_visibility::first_visible_model_for_provider(
        hidden,
        &provider.id,
        &provider.models,
        &[provider.default_model.as_deref()],
    )
}

/// `mergeDiscoveredModelMetadata`: discovered metadata keeps the user's overrides and manual
/// marks from before.
pub fn merge_discovered_model_metadata(
    discovered: BTreeMap<String, ProviderModelMetadata>,
    previous: &BTreeMap<String, ProviderModelMetadata>,
) -> BTreeMap<String, ProviderModelMetadata> {
    discovered
        .into_iter()
        .map(|(id, mut metadata)| {
            if let Some(prev) = previous.get(&id) {
                if prev.overrides.is_some() {
                    metadata.overrides = prev.overrides.clone();
                }
                if prev.manually_added == Some(true) {
                    metadata.manually_added = Some(true);
                }
            }
            (id, metadata)
        })
        .collect()
}

/// `discoveredDefaultModel`: keep a usable default, else the recommendation, else the first.
pub fn discovered_default_model(draft: &Provider, discovery: &Discovery) -> Option<String> {
    if let Some(d) = draft.default_model.as_ref().filter(|d| discovery.models.contains(d)) {
        return Some(d.clone());
    }
    if let Some(r) = discovery.recommended_model.as_ref().filter(|r| discovery.models.contains(r)) {
        return Some(r.clone());
    }
    discovery.models.first().cloned()
}

/// `localProviderDraft`: the saved runtime connection, or a fresh loopback one.
pub fn local_provider_draft(runtime: Runtime, providers: &[Provider]) -> Provider {
    let id = runtime.provider_id();
    if let Some(existing) = providers.iter().find(|p| p.id == id && p.is_builtin != Some(true)) {
        return existing.clone();
    }
    let (label, base_url) = match runtime {
        Runtime::LmStudio => ("LM Studio (local)", "http://127.0.0.1:1234/v1"),
        Runtime::Ollama => ("Ollama (local)", "http://127.0.0.1:11434/v1"),
    };
    Provider {
        id: id.to_owned(),
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        needs_key: false,
        deployment: Some("local".to_owned()),
        ..Provider::default()
    }
}

/// The local dialog's save after a discovery: discovered models plus manual ones, merged
/// metadata and the default model; `Err` with the dialog's message when nothing can chat.
pub fn local_save_draft(draft: &Provider, discovery: &Discovery) -> Result<Provider, String> {
    let model = discovered_default_model(draft, discovery).ok_or_else(|| {
        "Server reached, but no chat models were found. Load a model in your server, then try again.".to_owned()
    })?;
    let previous = draft.model_metadata.clone().unwrap_or_default();
    let manual: Vec<String> = draft
        .models
        .iter()
        .filter(|id| previous.get(*id).is_some_and(|m| m.manually_added == Some(true)))
        .cloned()
        .collect();
    let mut models: Vec<String> = Vec::new();
    for id in discovery.models.iter().chain(&manual) {
        if !models.contains(id) {
            models.push(id.clone());
        }
    }
    let mut discovered: BTreeMap<String, ProviderModelMetadata> =
        manual.iter().filter_map(|id| previous.get(id).map(|m| (id.clone(), m.clone()))).collect();
    discovered.extend(discovery.model_metadata.clone());
    let mut saved = draft.clone();
    saved.models = models;
    saved.model_metadata = Some(merge_discovered_model_metadata(discovered, &previous));
    saved.default_model = Some(model);
    Ok(saved)
}

/// Routes the app's reply to the flow that asked.
pub fn deliver<H: ProvidersHost>(host: &mut H, id: RequestId, reply: ProvidersReply, tx: &mut rune::Tx) {
    dialogs::deliver(host, id, reply, tx);
}
