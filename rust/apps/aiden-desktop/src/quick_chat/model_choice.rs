//! The model Quick Chat starts on (`floating-chat-app.tsx:160-183`).

use aiden_json::Value;
use aiden_provider_prefs::model_selection::{ModelSelection, resolve_visible_model_selection};
use aiden_provider_prefs::types::Provider;

use super::state::{QuickChatHost, QuickChatProvider, QuickChatSelection, QuickChatSettingsData};

/// The saved new-chat model, or a visible one of the same provider when that one is gone or hidden. A
/// provider that doesn't work keeps the choice, which then can't send: main moves it to another provider
/// here (ELECTRON-DEFECTS.md). Only without a choice Aiden picks a provider itself.
fn initial_model(saved: &ModelSelection, providers: &[Provider], hidden: Option<&Value>) -> Option<ModelSelection> {
    if saved.provider_id.is_empty() || saved.model.is_empty() {
        return resolve_visible_model_selection(saved, Some(providers), hidden);
    }
    let own: Vec<Provider> = providers.iter().filter(|p| p.id == saved.provider_id).cloned().collect();
    resolve_visible_model_selection(saved, Some(&own), hidden).or_else(|| Some(saved.clone()))
}

pub(super) fn start_on_saved_model<H: QuickChatHost>(
    host: &mut H,
    settings: &QuickChatSettingsData,
    providers: &[QuickChatProvider],
) {
    let saved = ModelSelection::new(
        settings.last_provider_id.as_deref().unwrap_or_default(),
        settings.last_model.as_deref().unwrap_or_default(),
    );
    let models = host.qc_models();
    let unread: Vec<Provider>;
    // Until the shared model data is there, the host's own list stands in for it.
    let listed = if models.providers.is_empty() {
        let provider = |p: &QuickChatProvider| Provider {
            id: p.id.clone(),
            models: p.models.clone(),
            needs_key: p.needs_key,
            has_key: p.has_key,
            ..Provider::default()
        };
        unread = providers.iter().map(provider).collect();
        &unread
    } else {
        &models.providers
    };
    let Some(picked) = initial_model(&saved, listed, models.hidden.as_ref()) else { return };
    let same = picked.provider_id == saved.provider_id && picked.model == saved.model;
    host.qc_state_mut().selected_model = QuickChatSelection {
        provider_id: picked.provider_id,
        model: picked.model,
        thinking_level: settings.last_thinking_level.clone().filter(|_| same),
    };
}

/// Whether the provider list has the chosen model. An empty list is one that was not read yet.
pub(super) fn chosen_model_works<H: QuickChatHost>(host: &H) -> bool {
    let chosen = &host.qc_state().selected_model;
    let providers = host.qc_providers();
    let works = |provider: &QuickChatProvider| {
        provider.id == chosen.provider_id && provider.is_usable() && provider.models.contains(&chosen.model)
    };
    let named = !chosen.provider_id.is_empty() && !chosen.model.is_empty();
    named && (providers.is_empty() || providers.iter().any(works))
}
