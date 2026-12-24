//! `provider.save`, `provider.remove` and `provider.settings`.

use aiden_app_proposals::provider_edit_digest;
use aiden_config::provider_migration::is_custom_provider_id;
use aiden_feature_providers::{ProvidersReply, ProvidersRequest};
use aiden_json::{Object, Value};
use aiden_provider_prefs::types::Provider;
use aiden_shared::model_visibility::replace_hidden_models;

use super::{Approved, Committed, changed, done};
use crate::app::App;
use crate::app_proposals::window::Window;
use crate::providers::{answer_request_with_ui, load_custom_provider, save_provider, stored_provider};

fn provider_from(record: &Object) -> Result<Provider, String> {
    let mut record = record.clone();
    record.insert("hasKey", false.into());
    aiden_json::from_value(Value::Object(record)).map_err(|_| "Invalid provider proposal.".to_owned())
}

pub fn save(s: &mut App, change: &Approved) -> Committed {
    let mut provider = provider_from(change.object("provider").ok_or("Invalid provider proposal.")?)?;
    if let Some(expected) = change.text("editOfDigest") {
        let current = load_custom_provider(&s.services.stores, &provider.id)
            .filter(|current| provider_edit_digest(&stored_provider(current)) == expected)
            .ok_or_else(|| changed("Provider", &provider.label))?;
        provider.models = current.models;
        provider.model_metadata = current.model_metadata;
    }
    if crate::providers::services::is_builtin(&provider.id) {
        return Err(format!("{} is built into Aiden and cannot be edited here.", provider.label));
    }
    if !is_custom_provider_id(&provider.id) {
        return Err("Custom provider IDs must use Aiden's custom provider prefix.".to_owned());
    }
    let key = change
        .text("apiKeyField")
        .filter(|_| provider.needs_key)
        .and_then(|field| change.secrets.filled(field))
        .map(|key| key.trim().to_owned());
    let request = ProvidersRequest::Save { provider, api_key: key.clone() };
    let services = &s.services.provider_services;
    let saved = match answer_request_with_ui(services, &s.services.discovery, None, request) {
        ProvidersReply::Provider(saved) => saved?,
        _ => return Err("The provider could not be saved.".to_owned()),
    };
    s.reload_providers();
    s.sync();
    if change.payload.get("discoverModels") == Some(&Value::Bool(false)) {
        return done(format!("Saved custom provider \"{}\".", saved.label));
    }
    let message = format!("Saved \"{}\". Discovering available models in the background…", saved.label);
    discover_in_background(s, saved, key);
    done(message)
}

/// Fills in the provider's models without holding up the card; a failure leaves it as saved.
fn discover_in_background(s: &App, saved: Provider, key: Option<String>) {
    let (services, discovery) = (s.services.provider_services.clone(), std::sync::Arc::clone(&s.services.discovery));
    let window = Window::new(s.services.ui.clone());
    std::thread::spawn(move || {
        let request = ProvidersRequest::Discover { draft: saved.clone(), api_key: key };
        let ProvidersReply::Discovered(Ok(found)) = answer_request_with_ui(&services, &discovery, None, request) else {
            return;
        };
        if found.models.is_empty() {
            return;
        }
        window.post(move |s| {
            // Someone may have edited, moved or removed the provider while it was being asked.
            let Some(mut latest) = load_custom_provider(&s.services.stores, &saved.id)
                .filter(|latest| latest.base_url == saved.base_url && latest.kind == saved.kind)
            else {
                return;
            };
            latest.models = found.models;
            latest.model_metadata = Some(found.model_metadata);
            if save_provider(&s.services.stores, &latest).is_ok() {
                s.reload_providers();
                s.sync();
            }
        });
    });
}

pub fn remove(s: &mut App, change: &Approved) -> Committed {
    let id = change.need("providerId")?;
    if crate::providers::services::is_builtin(id) || !is_custom_provider_id(id) {
        return Err("Only custom providers can be removed.".to_owned());
    }
    let request = ProvidersRequest::Remove { provider_id: id.to_owned() };
    match answer_request_with_ui(&s.services.provider_services, &s.services.discovery, None, request) {
        ProvidersReply::Removed(result) => result?,
        _ => return Err("The provider could not be removed.".to_owned()),
    };
    s.reload_providers();
    s.sync();
    done(format!("Removed custom provider \"{id}\"."))
}

pub fn settings(s: &mut App, change: &Approved) -> Committed {
    let mut patch = Object::new();
    if let Some(pinned) = change.payload.get("pinnedModels") {
        patch.insert("pinnedModels", pinned.clone());
    }
    if let Some(title) = change.payload.get("chatTitleProviderId") {
        patch.insert("chatTitleProviderId", if title.is_null() { "automatic".into() } else { title.clone() });
    }
    // Unusable values are dropped here, as a settings save would drop them.
    let mut patch = aiden_settings_core::parse_settings_patch(Some(&Value::Object(patch)), s.env.platform)
        .map_err(|error| error.0)?
        .settings;
    if let Some(hidden) = change.object("hiddenModelsByProvider") {
        let current = s.services.stores.settings.load().map_err(|error| error.to_string())?;
        let current = current.get("settings").and_then(|settings| settings.get("hiddenModelsByProvider"));
        let next = replace_hidden_models(current, hidden).map_err(|error| error.to_string())?;
        patch.insert("hiddenModelsByProvider", Value::Object(next.unwrap_or_default()));
    }
    if patch.is_empty() {
        return Err("No valid model preferences were provided.".to_owned());
    }
    let patch = Value::Object(patch);
    s.services.config.set_settings(&patch).map_err(|error| error.to_string())?;
    s.reload_settings();
    s.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &patch);
    s.sync();
    done("Updated provider & model preferences live.")
}
