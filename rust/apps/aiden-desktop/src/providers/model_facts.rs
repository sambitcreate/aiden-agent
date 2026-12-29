//! What the app knows of each listed model: the facts it shows, and the lengths a person set.

use aiden_config::PortableConfigStores;
use aiden_json::Value;
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::types::Provider;
use aiden_providers::portable_provider::compose_stored_provider;

use super::services::ProviderServices;

/// `useProvidersModelInfo` (`providers:modelInfo`): each listed model's display facts through the
/// offline reader (device cache over the bundled snapshot; no network).
pub fn model_info(services: &ProviderServices, providers: &[Provider]) -> InfoByProvider {
    let info = services.reader.info_by_provider(providers.iter().map(|p| (p.into(), p.models.as_slice())));
    providers.iter().zip(info).map(|(p, models)| (p.id.clone(), models.into_iter().collect())).collect()
}

/// `withResolvedWorkingLimits`' stored record: the context and output length a person set for a
/// built-in provider's model in `config.json`, which nothing may lower. Nothing else of a saved
/// record with a built-in provider's id counts.
pub(super) fn keep_own_lengths(stores: &PortableConfigStores, providers: &mut [Provider]) {
    let (Ok(portable), cache) = (stores.portable.load(), stores.model_cache.load().unwrap_or(Value::Null)) else {
        return;
    };
    for saved in portable.get("providers").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object)
    {
        let Some(id) = saved.get("id").and_then(Value::as_str) else { continue };
        let Some(provider) = providers.iter_mut().find(|p| p.id == id && p.is_builtin == Some(true)) else { continue };
        let entry = cache.get("byProvider").and_then(|all| all.get(id)).and_then(Value::as_object);
        let composed = compose_stored_provider(saved, entry);
        let models = composed.get("modelMetadata").and_then(Value::as_object);
        for (model, metadata) in models.into_iter().flatten() {
            let Some(mut own) = metadata.get("overrides").and_then(Value::as_object).cloned() else { continue };
            own.retain(|name, _| matches!(name, "contextLength" | "outputLimit"));
            let listed = provider.model_metadata.as_mut().and_then(|all| all.get_mut(model.as_str()));
            if let Some(listed) = listed.filter(|_| !own.is_empty()) {
                listed.overrides = Some(Value::Object(own));
            }
        }
    }
}
