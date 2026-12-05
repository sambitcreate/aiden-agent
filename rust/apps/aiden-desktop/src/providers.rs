//! The app side of Settings → Providers: the provider list read from `~/.aiden/config.json`
//! and `provider-model-cache.json`, and the requests the page sends, each run on a worker thread
//! on an explicit user action only (AGENTS.md: discovery and catalogs are manual).

use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_feature_providers::{Discovery, ProvidersReply, ProvidersRequest};
use aiden_json::{Object, Value};
use aiden_provider_prefs::types::Provider;
use aiden_providers::discovery::{DiscoveryProvider, ModelDiscovery};

use crate::generation::{UiEvent, UiSender};

/// `RequestId`.
pub type ProvidersRequestId = aiden_feature_providers::RequestId;
/// What a request answers.
pub type ProviderReply = ProvidersReply;

fn str_field(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The configured providers (`config.json` `providers`) with their cached models.
pub fn load_providers(stores: &PortableConfigStores) -> Result<Vec<Provider>, String> {
    let portable = stores.portable.load().map_err(|e| e.to_string())?;
    let cache = stores.model_cache.load().unwrap_or(Value::Null);
    let by_provider = cache.get("byProvider").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in portable.get("providers").and_then(Value::as_array).into_iter().flatten() {
        let Some(o) = item.as_object() else { continue };
        let (Some(id), Some(kind)) = (str_field(o, "id"), str_field(o, "kind")) else { continue };
        let entry = by_provider.get(&id).and_then(Value::as_object);
        let models: Vec<String> = entry
            .and_then(|e| e.get("models"))
            .or_else(|| o.get("models"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str().map(str::to_owned))
            .collect();
        let model_metadata =
            entry.and_then(|e| e.get("modelMetadata")).and_then(|m| aiden_json::from_value(m.clone()).ok());
        let needs_key = o.get("needsKey").and_then(Value::as_bool).unwrap_or(true);
        out.push(Provider {
            label: str_field(o, "label").unwrap_or_else(|| id.clone()),
            base_url: str_field(o, "baseUrl").unwrap_or_default(),
            models,
            model_metadata,
            default_model: str_field(o, "defaultModel"),
            needs_key,
            deployment: str_field(o, "deployment"),
            has_key: !needs_key,
            id,
            kind,
            ..Provider::default()
        });
    }
    Ok(out)
}

/// The stored record of `provider` (TS `StoredProvider`, key order as TS writes it).
pub fn stored_provider(provider: &Provider) -> Value {
    let mut o = Object::new();
    o.insert("id", Value::from(provider.id.as_str()));
    o.insert("kind", Value::from(provider.kind.as_str()));
    o.insert("label", Value::from(provider.label.as_str()));
    o.insert("baseUrl", Value::from(provider.base_url.as_str()));
    if let Some(model) = &provider.default_model {
        o.insert("defaultModel", Value::from(model.as_str()));
    }
    o.insert("needsKey", Value::Bool(provider.needs_key));
    if let Some(deployment) = &provider.deployment {
        o.insert("deployment", Value::from(deployment.as_str()));
    }
    Value::Object(o)
}

/// Saves `provider` (replacing one with its id) and its discovered models.
pub fn save_provider(stores: &PortableConfigStores, provider: &Provider) -> Result<(), String> {
    let record = stored_provider(provider);
    stores
        .portable
        .mutate(|doc| {
            let o = doc.as_object_mut().ok_or_else(|| aiden_fs::StoreError::other("config.json is not an object"))?;
            if !matches!(o.get("providers"), Some(Value::Array(_))) {
                o.insert("providers", Value::Array(Vec::new()));
            }
            if let Some(items) = o.get_mut("providers").and_then(Value::as_array_mut) {
                items.retain(|p| p.get("id").and_then(Value::as_str) != Some(provider.id.as_str()));
                items.push(record.clone());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    if provider.models.is_empty() {
        return Ok(());
    }
    let mut entry = Object::new();
    entry.insert("models", Value::Array(provider.models.iter().map(|m| Value::from(m.as_str())).collect()));
    if let Some(meta) = &provider.model_metadata
        && let Ok(v) = aiden_json::to_value(meta)
    {
        entry.insert("modelMetadata", v);
    }
    stores
        .model_cache
        .mutate(|doc| {
            if !doc.is_object() {
                *doc = aiden_json::json!({ "byProvider": {} });
            }
            if let Some(o) = doc.as_object_mut() {
                if !matches!(o.get("byProvider"), Some(Value::Object(_))) {
                    o.insert("byProvider", Value::Object(Object::new()));
                }
                if let Some(by) = o.get_mut("byProvider").and_then(Value::as_object_mut) {
                    by.insert(provider.id.clone(), Value::Object(entry.clone()));
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Removes provider `id`.
pub fn remove_provider(stores: &PortableConfigStores, id: &str) -> Result<(), String> {
    stores
        .portable
        .mutate(|doc| {
            if let Some(items) = doc.as_object_mut().and_then(|o| o.get_mut("providers")).and_then(Value::as_array_mut)
            {
                items.retain(|p| p.get("id").and_then(Value::as_str) != Some(id));
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Save's answer when a key was typed: v0.1 has no secure key store on the desktop.
pub const API_KEYS_UNAVAILABLE: &str = "Saving API keys isn't available in this build yet.";

/// Runs one Providers request on a worker thread and answers through `ui`.
pub fn run_request(
    stores: Arc<PortableConfigStores>,
    discovery: Arc<ModelDiscovery>,
    ui: UiSender,
    id: ProvidersRequestId,
    request: ProvidersRequest,
) {
    std::thread::spawn(move || {
        let reply = match request {
            ProvidersRequest::Discover { draft, api_key } => {
                let target = DiscoveryProvider::new(&draft.id, &draft.kind, &draft.base_url);
                ProvidersReply::Discovered(
                    discovery
                        .discover_models(&target, api_key.as_deref())
                        .map(|found| Discovery {
                            recommended_model: found
                                .recommended_model
                                .clone()
                                .or_else(|| found.models.first().cloned()),
                            model_metadata: found.metadata_map(),
                            models: found.models,
                        })
                        .map_err(|e| e.message),
                )
            }
            // API keys are not stored in v0.1 (the secure store is not wired into the desktop yet,
            // master plan 8.3). A typed key is refused rather than dropped, so Save never reports
            // success for a provider whose chats would then go out without its key.
            ProvidersRequest::Save { provider, api_key } => {
                ProvidersReply::Provider(if api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
                    Err(API_KEYS_UNAVAILABLE.to_owned())
                } else {
                    save_provider(&stores, &provider).map(|()| Provider { has_key: !provider.needs_key, ..provider })
                })
            }
            ProvidersRequest::Remove { provider_id } => ProvidersReply::Removed(remove_provider(&stores, &provider_id)),
            ProvidersRequest::UpdateCatalogs => {
                ProvidersReply::Catalogs(Err("Model catalogs can't be updated in this build yet.".to_owned()))
            }
            ProvidersRequest::ValidateKey { .. }
            | ProvidersRequest::SetBuiltinKey { .. }
            | ProvidersRequest::StartBuiltinAuth { .. } => ProvidersReply::Provider(Err(
                "Signing in to this provider isn't available in this build yet.".to_owned(),
            )),
        };
        ui.send(UiEvent::Providers { id, reply: Box::new(reply) });
    });
}

/// `useProvidersModelInfo` (`providers:modelInfo`): each listed model's display facts. Local
/// providers answer from their own discovered metadata; v0.1 ships no models.dev catalog, so
/// hosted models fall back to the unmatched row (their id) until catalogs land (v0.2).
pub fn model_info(providers: &[Provider]) -> aiden_provider_prefs::model_picker_data::InfoByProvider {
    let catalog = aiden_providers::catalog::ModelCatalog::new();
    providers
        .iter()
        .map(|p| {
            let source = aiden_providers::catalog::CatalogProvider {
                id: p.id.clone(),
                kind: Some(p.kind.clone()),
                base_url: p.base_url.clone(),
                model_metadata: p.model_metadata.clone(),
                deployment: p.deployment.clone(),
            };
            let models = p
                .models
                .iter()
                .map(|m| (m.clone(), aiden_providers::catalog::resolve_model_info(&catalog, &source, m)))
                .collect();
            (p.id.clone(), models)
        })
        .collect()
}
