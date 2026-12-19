//! Port of `main/services/google-provider.ts`: the canonical native Google record, the legacy
//! `gemini` preset migration, and exact thinking selections.

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_pi_ai::EventStream;
use aiden_pi_ai::catalog::{pinned_model, pinned_models};
use aiden_pi_ai::types::{Context, Model};
use aiden_provider_prefs::thinking::{GOOGLE, ThinkingModel};
use aiden_provider_prefs::types::Provider;
pub use aiden_shared::google_provider::{
    GOOGLE_PROVIDER_ID, LEGACY_GEMINI_PROVIDER_ID, migrate_legacy_google_provider_id,
};

use crate::pi_metadata::google_provider_model_metadata;
use crate::runtime::{RuntimeStreamOptions, StreamSimple};
use crate::thinking_selection::{ThinkingSelection, parse_thinking_selection, thinking_model};

/// `GOOGLE_PROVIDER_LABEL`.
pub const GOOGLE_PROVIDER_LABEL: &str = "Google Gemini";
/// `GOOGLE_BASE_URL`.
pub const GOOGLE_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
/// `GOOGLE_DEFAULT_MODEL`.
pub const GOOGLE_DEFAULT_MODEL: &str = "gemini-2.5-flash";

/// `settings.lastProviderId` / `settings.lastModel`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastSelection {
    /// `lastProviderId`.
    pub provider_id: Option<String>,
    /// `lastModel`.
    pub model: Option<String>,
}

/// `googleProviderModelIds`.
pub fn google_provider_model_ids() -> Vec<String> {
    pinned_models(GOOGLE_PROVIDER_ID).into_iter().map(|model| model.id).collect()
}

/// `parseGoogleThinkingSelection(modelId, level)` over Pi's pinned models.
pub fn parse_google_thinking_selection(model_id: &Value, level: &Value) -> Result<ThinkingSelection, String> {
    parse_google_thinking_selection_with(model_id, level, &|id| {
        pinned_model(GOOGLE_PROVIDER_ID, id).map(|model| thinking_model(&model))
    })
}

/// `parseGoogleThinkingSelection(modelId, level, resolveModel)`.
pub fn parse_google_thinking_selection_with(
    model_id: &Value,
    level: &Value,
    resolve: &dyn Fn(&str) -> Option<ThinkingModel>,
) -> Result<ThinkingSelection, String> {
    parse_thinking_selection(&GOOGLE, model_id, level, resolve)
}

/// `canonicalGoogleProvider`: the native record. An existing native record keeps its discovered
/// subset of Pi's models (even an empty one) and a default inside it.
pub fn canonical_google_provider(existing: Option<&Provider>) -> Provider {
    let native = google_provider_model_ids();
    let models: Vec<String> = match existing {
        Some(provider) if provider.id == GOOGLE_PROVIDER_ID => {
            provider.models.iter().filter(|id| native.contains(id)).cloned().collect()
        }
        _ => native,
    };
    let default_model = existing
        .and_then(|provider| provider.default_model.clone())
        .filter(|id| models.contains(id))
        .or_else(|| models.iter().find(|id| *id == GOOGLE_DEFAULT_MODEL).cloned())
        .or_else(|| models.first().cloned());
    let model_metadata: BTreeMap<_, _> =
        google_provider_model_metadata().into_iter().filter(|(id, _)| models.contains(id)).collect();
    Provider {
        id: GOOGLE_PROVIDER_ID.to_owned(),
        kind: "openai".to_owned(),
        label: GOOGLE_PROVIDER_LABEL.to_owned(),
        base_url: GOOGLE_BASE_URL.to_owned(),
        models,
        model_metadata: Some(model_metadata),
        default_model,
        needs_key: true,
        deployment: Some("hosted".to_owned()),
        is_preset: Some(true),
        ..Provider::default()
    }
}

/// `migrateGoogleProviderConfig`: idempotently replace the legacy compatibility preset with Pi's
/// native provider, in place.
pub fn migrate_google_provider_config(providers: &mut Vec<Provider>, settings: &mut LastSelection) -> bool {
    let position = |id: &str| providers.iter().position(|provider| provider.id == id);
    let index = position(GOOGLE_PROVIDER_ID).or_else(|| position(LEGACY_GEMINI_PROVIDER_ID));
    let canonical = canonical_google_provider(index.and_then(|index| providers.get(index)));
    let mut next: Vec<Provider> = providers
        .iter()
        .filter(|provider| provider.id != GOOGLE_PROVIDER_ID && provider.id != LEGACY_GEMINI_PROVIDER_ID)
        .cloned()
        .collect();
    next.insert(index.unwrap_or(next.len()).min(next.len()), canonical);
    let providers_changed = next != *providers;
    *providers = next;

    let migrated = migrate_legacy_google_provider_id(settings.provider_id.as_deref()).map(str::to_owned);
    let settings_changed = migrated != settings.provider_id;
    settings.provider_id = migrated;
    settings_changed || providers_changed
}

/// `migrateGoogleProviderKeyMap`: move an encrypted legacy entry without ever decrypting it; a
/// native key is never overwritten.
pub fn migrate_google_provider_key_map(map: &mut Object) -> bool {
    let Some(legacy) =
        map.get(LEGACY_GEMINI_PROVIDER_ID).filter(|value| value.as_str().is_some_and(|text| !text.is_empty())).cloned()
    else {
        return false;
    };
    if map.get(GOOGLE_PROVIDER_ID).and_then(Value::as_str).is_none_or(str::is_empty) {
        map.insert(GOOGLE_PROVIDER_ID, legacy);
    }
    map.remove(LEGACY_GEMINI_PROVIDER_ID);
    true
}

/// `GoogleProviderService`: Pi's native Google provider, its models and its transport.
pub struct GoogleProviderService {
    stream: Arc<StreamSimple>,
}

impl GoogleProviderService {
    /// The service over a Pi transport ([`crate::runtime::pi_transport_stream`]), with the
    /// reviewed compatibility every native turn gets.
    pub fn new(transport: Arc<StreamSimple>) -> Self {
        Self { stream: crate::pi_provider_compatibility::with_aiden_pi_compatibility(GOOGLE_PROVIDER_ID, transport) }
    }

    /// `getModel`: a native Gemini model.
    pub fn get_model(&self, model_id: &str) -> Option<Model> {
        pinned_model(GOOGLE_PROVIDER_ID, model_id).filter(|model| model.api == "google-generative-ai")
    }

    /// `streamSimple`.
    pub fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &RuntimeStreamOptions,
    ) -> Result<EventStream, String> {
        (self.stream)(model, context, options)
    }
}

impl std::fmt::Debug for GoogleProviderService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleProviderService").finish_non_exhaustive()
    }
}
