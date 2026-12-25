//! The app side of Settings → Providers: the provider list read from `~/.aiden/config.json`
//! and `provider-model-cache.json`, the model selection, and the requests the page sends, each
//! run on a worker thread on an explicit user action only (AGENTS.md: discovery and catalogs are
//! manual).

pub mod account_auth;
pub mod account_sign_in;
pub mod analytics;
pub mod artwork;
pub mod codex;
pub mod codex_sign_in;
pub mod onboarding;
pub mod services;
pub mod sign_in;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_feature_models::ModelSelection;
use aiden_feature_providers::{CatalogStatus, Discovery, ProvidersReply, ProvidersRequest};
use aiden_json::{Object, Value};
use aiden_provider_prefs::custom_model_options::merge_discovered_model_metadata;
use aiden_provider_prefs::model_picker_data::InfoByProvider;
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_providers::anthropic_provider::parse_anthropic_thinking_selection_with;
use aiden_providers::discovery::{DiscoveryProvider, ModelDiscovery};
use aiden_providers::google_provider::parse_google_thinking_selection_with;
use aiden_providers::model_info::ModelCatalogReader;
use aiden_providers::onboarding::validate_onboarding_provider_credential;
use aiden_providers::portable_provider::{compose_stored_provider, split_stored_provider};
use aiden_providers::provider_list::{
    builtin_provider_records, registered_builtin_provider, registered_builtin_provider_ids, with_registry_models,
};
use aiden_providers::provider_payload::parse_provider_payload;
use aiden_providers::thinking_selection::thinking_model;
use aiden_secrets::provider_credential_rotation::normalize_provider_credential_input;
use aiden_secrets::provider_key_policy::can_use_stored_provider_key;
use aiden_secrets::provider_keys::ProviderConnection;

use crate::app::{App, LaunchEnv, UiEvent, UiSender};
use crate::providers::services::{ProviderServices, provider_connection};

/// `RequestId`.
pub type ProvidersRequestId = aiden_feature_providers::RequestId;
/// What a request answers.
pub type ProviderReply = ProvidersReply;

/// What background provider work hands the UI thread.
#[derive(Debug)]
pub enum Event {
    /// A Providers request finished.
    Request { id: ProvidersRequestId, reply: Box<ProviderReply> },
    /// A pi.dev catalog pass finished (launch, hourly or setup): reread the list and model facts.
    CatalogRefreshed,
    /// An ACP harness runtime state changed asynchronously (`providers:harness:changed`).
    HarnessChanged(Box<aiden_acp::shared::AcpHarnessStatus>),
    /// Live sign-in progress / authorization URL / manual callback prompt (`providers:auth:event`).
    BuiltinAuth(aiden_feature_providers::BuiltinAuthUiEvent),
    /// The ChatGPT / Codex sign-in.
    Codex(codex::CodexUiEvent),
    /// Another built-in provider's sign-in.
    Account(account_sign_in::AccountUiEvent),
}

/// `launch_snapshot`: the environment the app captured at launch, as the provider services need
/// it (`AuthContext::from_env`, the Linux keyring selection).
pub fn launch_snapshot(env: &LaunchEnv) -> aiden_core::EnvSnapshot {
    env.env_snapshot.clone()
}

/// The provider list, model selection and in-flight Providers requests.
#[derive(Default)]
pub struct ProvidersState {
    /// The built-in and configured providers, in list order (built-ins first).
    pub list: Vec<Provider>,
    /// The list has been read from the profile.
    pub loaded: bool,
    /// The last provider-list read failed (`useProviders().isError`); cleared by the next good read.
    pub load_error: Option<String>,
    /// The chat model in force (`lastProviderId`/`lastModel` in settings).
    pub selection: ModelSelection,
    /// Each listed model's display facts (`providers:modelInfo`).
    pub models_info: Option<InfoByProvider>,
    /// `useModelCatalogStatus`: the models.dev device cache (offline read at load and after a
    /// manual update; never polled per frame).
    pub catalog_status: CatalogStatus,
    /// The Providers requests whose worker has not answered yet.
    pub requests: HashMap<u64, ProvidersRequest>,
    next_request: u64,
    /// A `--scene`'s in-memory chat models (never written to the profile), listed again after
    /// every reload so a launch catalog pass does not drop the model the scene selected.
    pub scene_models: Option<(Provider, Vec<String>)>,
    /// The ChatGPT sign-in in this window.
    pub codex: codex_sign_in::CodexSignIn,
    /// The other providers' sign-ins in this window.
    pub accounts: account_sign_in::AccountSignIns,
}

impl ProvidersState {
    /// A new Providers request id.
    pub fn next_request_id(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }
}

fn str_field(o: &Object, key: &str) -> Option<String> {
    o.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The configured custom providers (`config.json` `providers`) with their cached models, then
/// every built-in provider Pi owns (minus Codex), with `has_key` from `key_store`.
pub fn load_providers(
    stores: &PortableConfigStores,
    key_store: &dyn Fn(&Provider) -> bool,
) -> Result<Vec<Provider>, String> {
    load_providers_with(stores, key_store, &|_| false)
}

fn load_custom_providers(
    stores: &PortableConfigStores,
    key_store: &dyn Fn(&Provider) -> bool,
) -> Result<Vec<Provider>, String> {
    let portable = stores.portable.load().map_err(|e| e.to_string())?;
    let cache = stores.model_cache.load().unwrap_or(Value::Null);
    let by_provider = cache.get("byProvider").and_then(Value::as_object).cloned().unwrap_or_default();
    let builtin_ids: std::collections::BTreeSet<String> =
        registered_builtin_provider_ids().into_iter().map(str::to_owned).collect();
    let aliases = portable.get("providerIdAliases").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in portable.get("providers").and_then(Value::as_array).into_iter().flatten() {
        let Some(o) = item.as_object() else { continue };
        let (Some(id), Some(kind)) = (str_field(o, "id"), str_field(o, "kind")) else { continue };
        // A stored record with a built-in id never shadows the built-in provider (TS filters).
        if builtin_ids.contains(&id) {
            continue;
        }
        let entry = by_provider.get(&id).and_then(Value::as_object);
        let composed = compose_stored_provider(o, entry);
        let cached_models: Vec<String> = composed
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str().map(str::to_owned))
            .collect();
        let models = if !cached_models.is_empty() || entry.is_some() {
            cached_models
        } else {
            o.get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(str::to_owned))
                .collect()
        };
        let model_metadata = composed.get("modelMetadata").and_then(|m| aiden_json::from_value(m.clone()).ok());
        let needs_key = o.get("needsKey").and_then(Value::as_bool).unwrap_or(true);
        let mut provider = Provider {
            label: str_field(o, "label").unwrap_or_else(|| id.clone()),
            artwork: o.get("artwork").and_then(artwork::normalize_provider_artwork),
            base_url: str_field(o, "baseUrl").unwrap_or_default(),
            models,
            model_metadata,
            default_model: str_field(o, "defaultModel"),
            needs_key,
            deployment: str_field(o, "deployment"),
            llama_cpp_classifier_enabled: o.get("llamaCppClassifierEnabled").and_then(Value::as_bool),
            has_key: !needs_key,
            legacy_ids: Some(
                aliases
                    .iter()
                    .filter(|(legacy, _)| {
                        aiden_config::guards::resolve_provider_alias(&aliases, legacy).as_deref() == Some(&id)
                    })
                    .map(|(legacy, _)| legacy.to_string())
                    .collect(),
            ),
            id,
            kind,
            ..Provider::default()
        };
        if provider.needs_key {
            provider.has_key = key_store(&provider);
        }
        out.push(provider);
    }
    Ok(out)
}

pub(crate) fn load_custom_provider(stores: &PortableConfigStores, provider_id: &str) -> Option<Provider> {
    load_custom_providers(stores, &|_| false)
        .ok()
        .and_then(|list| list.into_iter().find(|provider| provider.id == provider_id))
}

/// [`load_providers`] with `canLogout` (Pi's store holds a credential for that built-in).
pub fn load_providers_with(
    stores: &PortableConfigStores,
    key_store: &dyn Fn(&Provider) -> bool,
    can_logout: &dyn Fn(&str) -> bool,
) -> Result<Vec<Provider>, String> {
    let custom = load_custom_providers(stores, key_store)?;
    let mut builtins = builtin_provider_records(&|_| false);
    for provider in &mut builtins {
        provider.has_key = key_store(provider);
        provider.can_logout = Some(can_logout(&provider.id));
    }
    if antigravity_enabled(
        aiden_core::EnvSnapshot::capture(["AIDEN_DISABLE_ANTIGRAVITY"]).get("AIDEN_DISABLE_ANTIGRAVITY"),
    ) && !builtins.iter().any(|p| p.id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID)
    {
        let mut ag = Provider {
            id: aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned(),
            kind: aiden_acp::antigravity::ANTIGRAVITY_API.to_owned(),
            label: aiden_acp::antigravity::ANTIGRAVITY_LABEL.to_owned(),
            models: aiden_acp::antigravity::fallback_antigravity_models().into_iter().map(|m| m.id).collect(),
            default_model: aiden_acp::antigravity::fallback_antigravity_models().into_iter().next().map(|m| m.id),
            needs_key: true,
            is_builtin: Some(true),
            auth_methods: Some(aiden_json::json!([
                { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
            ])),
            ..Provider::default()
        };
        ag.has_key = key_store(&ag);
        ag.can_logout = Some(can_logout(&ag.id));
        builtins.push(ag);
    }
    builtins.extend(custom);
    Ok(builtins)
}

/// The stored record of `provider` (TS `StoredProvider`, key order as TS writes it).
pub fn stored_provider(provider: &Provider) -> Value {
    let mut o = Object::new();
    o.insert("id", Value::from(provider.id.as_str()));
    o.insert("kind", Value::from(provider.kind.as_str()));
    o.insert("label", Value::from(provider.label.as_str()));
    if let Some(artwork) = &provider.artwork {
        o.insert("artwork", artwork.clone());
    }
    o.insert("baseUrl", Value::from(provider.base_url.as_str()));
    if let Some(model) = &provider.default_model {
        o.insert("defaultModel", Value::from(model.as_str()));
    }
    o.insert("needsKey", Value::Bool(provider.needs_key));
    if let Some(deployment) = &provider.deployment {
        o.insert("deployment", Value::from(deployment.as_str()));
    }
    if provider.llama_cpp_classifier_enabled == Some(true)
        && provider.kind == "openai"
        && provider.deployment.as_deref() == Some("local")
    {
        o.insert("llamaCppClassifierEnabled", Value::Bool(true));
    }
    // `providerFromPayload`: a saved connection is a preset only when the payload says so, and
    // built-in status comes exclusively from Pi's registry, never from a saved record.
    o.insert("isPreset", Value::Bool(provider.is_preset == Some(true)));
    o.insert("isBuiltin", Value::Bool(false));
    Value::Object(o)
}

/// Saves `provider` (replacing one with its id) and its discovered models, splitting portable
/// `customModelOptions` into `config.json` and discovery metadata into `provider-model-cache.json`.
pub fn save_provider(stores: &PortableConfigStores, provider: &Provider) -> Result<(), String> {
    let normalized = parse_provider_payload(provider.clone(), artwork::persistable_provider_artwork)?;
    let Value::Object(mut full) = stored_provider(&normalized) else {
        unreachable!("stored_provider always returns an object");
    };
    if !normalized.models.is_empty() {
        full.insert("models", Value::Array(normalized.models.iter().map(|m| Value::from(m.as_str())).collect()));
    }
    if let Some(meta) = &normalized.model_metadata
        && let Ok(v) = aiden_json::to_value(meta)
    {
        full.insert("modelMetadata", v);
    }
    let split = split_stored_provider(&full);
    let intent = Value::Object(split.intent);
    stores
        .portable
        .mutate(|doc| {
            let o = doc.as_object_mut().ok_or_else(|| aiden_fs::StoreError::other("config.json is not an object"))?;
            if !matches!(o.get("providers"), Some(Value::Array(_))) {
                o.insert("providers", Value::Array(Vec::new()));
            }
            if let Some(items) = o.get_mut("providers").and_then(Value::as_array_mut) {
                items.retain(|p| p.get("id").and_then(Value::as_str) != Some(normalized.id.as_str()));
                items.push(intent.clone());
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    if split.cache.is_empty() {
        return Ok(());
    }
    let cache_entry = Value::Object(split.cache);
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
                    by.insert(normalized.id.clone(), cache_entry.clone());
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Removes provider `id` from `config.json` and drops its discovery cache entry so recreating the
/// id never revives stale models (`config-store-core.ts::removeProvider`).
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
        .map_err(|e| e.to_string())?;
    if let Err(error) = stores.model_cache.mutate(|doc| {
        if let Some(by) = doc.as_object_mut().and_then(|o| o.get_mut("byProvider")).and_then(Value::as_object_mut) {
            by.remove(id);
        }
        Ok(())
    }) {
        eprintln!("Failed to clear model cache for removed provider {id}: {error}");
    }
    Ok(())
}

/// The built-in providers cannot be edited through the custom-provider paths.
pub const BUILTIN_READ_ONLY: &str = "is built into Aiden and has no editable endpoint configuration.";
/// `providers:remove` refused a built-in id.
pub const REMOVE_BUILTIN: &str = "Providers built into Aiden cannot be removed.";

/// Tests only: make the next `providers:remove` fail before it touches the profile, the way the
/// Playwright fixture wraps the IPC handler. The retry then exercises the production path.
static FAIL_NEXT_REMOVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests only: arm [`FAIL_NEXT_REMOVE`].
pub fn fail_next_provider_remove_for_test() {
    FAIL_NEXT_REMOVE.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Runs one Providers request on a worker thread and answers through `ui`.
pub fn run_request(
    services: Arc<ProviderServices>,
    config: Arc<aiden_settings_service::ConfigStore>,
    discovery: Arc<ModelDiscovery>,
    ui: UiSender,
    id: ProvidersRequestId,
    request: ProvidersRequest,
) {
    std::thread::spawn(move || {
        let reply = match request {
            ProvidersRequest::SetVisibility { provider_id, change } => {
                ProvidersReply::Visibility(set_visibility(&config, &provider_id, &change))
            }
            request => answer_request_with_ui(&services, &discovery, Some(&ui), request),
        };
        ui.send(UiEvent::Providers(Event::Request { id, reply: Box::new(reply) }));
    });
}

/// `settings:setModelVisibility`, `settings:hideAllProviderModels` and
/// `settings:showAllProviderModels`.
fn set_visibility(
    config: &aiden_settings_service::ConfigStore,
    provider_id: &str,
    change: &aiden_feature_providers::model_visibility::VisibilityChange,
) -> Result<(), String> {
    use aiden_feature_providers::model_visibility::VisibilityChange;
    match change {
        VisibilityChange::Model { id, hidden } => config.set_model_visibility(provider_id, id, *hidden),
        VisibilityChange::HideAll { models } => config.hide_all_provider_models(provider_id, models),
        VisibilityChange::ShowAll => config.show_all_provider_models(provider_id),
    }
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// The remembered provider (`lastProviderId`) as the provider-id migration reads it.
struct RememberedProvider<'a>(&'a crate::app::App);

impl aiden_provider_prefs::google_provider_migration::SelectedProviderStorage for RememberedProvider<'_> {
    fn selected_provider(&self) -> Result<Option<String>, String> {
        Ok(self.0.settings.as_ref().and_then(|settings| settings.last_provider_id.clone()))
    }
    fn set_selected_provider(&mut self, provider_id: &str) -> Result<(), String> {
        let patch = aiden_json::json!({ "lastProviderId": provider_id });
        self.0.services.settings.set(&patch).map(|_| ()).map_err(|error| error.to_string())
    }
}

/// `connectionKey` (`main/handlers/providers.ts`): keyless drafts never pull a stored secret or
/// stray typed key; keyed drafts use the typed override or the saved key for the exact connection.
fn connection_key_for_discovery(
    services: &ProviderServices,
    draft: &Provider,
    saved: Option<&Provider>,
    api_key: Option<&str>,
) -> Option<String> {
    if !draft.needs_key {
        return None;
    }
    if let Some(typed) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Some(typed.to_owned());
    }
    let draft_connection = provider_connection(draft);
    if can_use_stored_provider_key(saved.map(provider_connection).as_ref(), &draft_connection) {
        return services.key_store.load(&draft_connection).map(|key| key.to_string());
    }
    None
}

const CODEX_UNAVAILABLE: &str = "ChatGPT sign-in is unavailable.";

/// The worker body: every request runs only on an explicit user action.
#[cfg(test)]
pub(crate) fn answer_request(
    services: &ProviderServices,
    discovery: &ModelDiscovery,
    request: ProvidersRequest,
) -> ProvidersReply {
    answer_request_with_ui(services, discovery, None, request)
}

pub(crate) fn answer_request_with_ui(
    services: &ProviderServices,
    discovery: &ModelDiscovery,
    ui: Option<&UiSender>,
    request: ProvidersRequest,
) -> ProvidersReply {
    match request {
        ProvidersRequest::Discover { draft, api_key } => {
            let saved = load_custom_provider(&services.stores, &draft.id);
            let key = connection_key_for_discovery(services, &draft, saved.as_ref(), api_key.as_deref());
            let previous_metadata: BTreeMap<String, ProviderModelMetadata> = draft
                .model_metadata
                .clone()
                .or_else(|| saved.and_then(|existing| existing.model_metadata))
                .unwrap_or_default();
            let target = DiscoveryProvider::new(&draft.id, &draft.kind, &draft.base_url);
            ProvidersReply::Discovered(
                discovery
                    .discover_models(&target, key.as_deref())
                    .map(|found| Discovery {
                        recommended_model: found.recommended_model.clone().or_else(|| found.models.first().cloned()),
                        model_metadata: merge_discovered_model_metadata(found.metadata_map(), &previous_metadata),
                        models: found.models,
                    })
                    .map_err(|e| e.message),
            )
        }
        // `saveProviderWithCredentialRotation` / `removeProviderWithCredentialCleanup` both run
        // inside `mutatePortableConfigAndSync`: the snapshot baseline is taken first, so an
        // unrelated external edit is reconciled as its own transition, and the app's own write
        // becomes the new baseline instead of later reading as an external change.
        ProvidersRequest::Save { provider, api_key } => ProvidersReply::Provider(
            services
                .credential_snapshot
                .mutate_and_sync(|| {
                    save_with_key(services, provider, api_key.as_deref())
                        .map_err(crate::credential_snapshot::SnapshotMutErr)
                })
                .map_err(|error| error.0),
        ),
        ProvidersRequest::Remove { provider_id } => ProvidersReply::Removed(
            services
                .credential_snapshot
                .mutate_and_sync(|| {
                    remove_with_key(services, &provider_id).map_err(crate::credential_snapshot::SnapshotMutErr)
                })
                .map_err(|error| error.0),
        ),
        ProvidersRequest::UpdateCatalogs => ProvidersReply::Catalogs(update_catalogs(services)),
        // Settings writes go through `run_request`, which holds the settings store.
        ProvidersRequest::SetVisibility { .. } => {
            ProvidersReply::Visibility(Err("Model visibility could not be saved.".to_owned()))
        }
        // `App::request` answers this from the shared connection.
        ProvidersRequest::FoundationModelsStatus { .. } => {
            ProvidersReply::FoundationModels(Err("Couldn't refresh Apple Foundation Models.".to_owned()))
        }
        ProvidersRequest::CodexStatus => ProvidersReply::CodexStatus(match &services.codex {
            Some(codex) => codex.status(),
            None => Err(CODEX_UNAVAILABLE.to_owned()),
        }),
        ProvidersRequest::CodexLogout => ProvidersReply::CodexLogout(match &services.codex {
            Some(codex) => codex.logout(),
            None => Err(CODEX_UNAVAILABLE.to_owned()),
        }),
        ProvidersRequest::NormalizeArtwork { name, bytes } => {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            let input = aiden_json::json!({ "name": name, "dataBase64": data });
            ProvidersReply::Artwork(artwork::normalize_provider_artwork_input(&input).map_err(str::to_owned))
        }
        ProvidersRequest::ValidateKey { provider_id, key } => {
            match validate_and_store_key(services, discovery, &provider_id, &key) {
                Ok((provider, catalog_warning)) => ProvidersReply::KeyStored { provider, catalog_warning },
                Err(error) => ProvidersReply::Provider(Err(error)),
            }
        }
        ProvidersRequest::SetBuiltinKey { provider_id, key } => {
            ProvidersReply::Provider(set_builtin_key(services, &provider_id, &key))
        }
        ProvidersRequest::StartBuiltinAuth { provider_id, .. } => {
            if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                ProvidersReply::Provider(run_antigravity_sign_in(services, ui))
            } else {
                // `App::request` runs every other sign-in through `account_sign_in`.
                ProvidersReply::Provider(Err("This Pi provider is no longer available.".to_owned()))
            }
        }
        ProvidersRequest::RespondBuiltinAuth { provider_id, value } => {
            if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
                && let Some(session) =
                    services.antigravity_auth.lock().unwrap_or_else(|e| e.into_inner()).as_ref().cloned()
                && let Some(tx) = session.manual_code_tx.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                // The sign-in may already have finished; a closed channel has nobody to answer.
                drop(tx.send(value));
            }
            ProvidersReply::AuthAcknowledged
        }
        ProvidersRequest::CancelBuiltinAuth { provider_id } => {
            if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
                && let Some(session) = services.antigravity_auth.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                session.cancel.cancel();
            }
            ProvidersReply::AuthAcknowledged
        }
        ProvidersRequest::HarnessStatus { provider_id } => {
            if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                // `status()` loads install state first, so an installed runtime reads as installed after a restart.
                match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => ProvidersReply::HarnessStatus(Ok(rt.block_on(services.antigravity.status()))),
                    Err(err) => ProvidersReply::HarnessStatus(Err(err.to_string())),
                }
            } else {
                ProvidersReply::HarnessStatus(Err(format!("Unknown agent runtime: {provider_id}")))
            }
        }
        ProvidersRequest::HarnessInstall { provider_id } => {
            if provider_id != aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                return ProvidersReply::HarnessStatus(Err(format!("Unknown agent runtime: {provider_id}")));
            }
            if services.antigravity.has_status_override() {
                services.antigravity.wait_override_install();
                return ProvidersReply::HarnessStatus(Ok(services.antigravity.current_status()));
            }
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            match rt {
                Ok(rt) => match rt.block_on(services.antigravity.install()) {
                    Ok(()) => ProvidersReply::HarnessStatus(Ok(services.antigravity.current_status())),
                    Err(err) => ProvidersReply::HarnessStatus(Err(err.message)),
                },
                Err(err) => ProvidersReply::HarnessStatus(Err(err.to_string())),
            }
        }
        ProvidersRequest::HarnessCancelInstall { provider_id } => {
            if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                services.antigravity.cancel_install();
            }
            ProvidersReply::HarnessCancelled
        }
        ProvidersRequest::HarnessRemove { provider_id } => {
            if provider_id != aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                return ProvidersReply::HarnessStatus(Err(format!("Unknown agent runtime: {provider_id}")));
            }
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            match rt {
                Ok(rt) => match rt.block_on(services.antigravity.remove_runtime()) {
                    Ok(()) => ProvidersReply::HarnessStatus(Ok(services.antigravity.current_status())),
                    Err(err) => ProvidersReply::HarnessStatus(Err(err.message)),
                },
                Err(err) => ProvidersReply::HarnessStatus(Err(err.to_string())),
            }
        }
    }
}

/// `antigravityEnabled`: listed on macOS and Linux unless `AIDEN_DISABLE_ANTIGRAVITY` is `1`/`true`.
/// Being listed costs nothing: no download, process or network request happens until the person
/// installs and signs in from Settings.
pub(crate) fn antigravity_enabled(disable_flag: Option<&str>) -> bool {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return false;
    }
    let value = disable_flag.map(|value| value.trim().to_ascii_lowercase());
    !matches!(value.as_deref(), Some("1" | "true"))
}

struct DesktopAntigravityAuthInteraction {
    ui: Option<UiSender>,
    session: Arc<services::AntigravityAuthSession>,
}

#[async_trait::async_trait]
impl aiden_acp::antigravity_auth::AntigravityAuthInteraction for DesktopAntigravityAuthInteraction {
    fn signal(&self) -> tokio_util::sync::CancellationToken {
        self.session.cancel.clone()
    }

    fn notify(&self, event: aiden_acp::antigravity_auth::AntigravityAuthEvent) {
        let Some(ui) = &self.ui else { return };
        let pid = aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned();
        let ui_event = match event {
            aiden_acp::antigravity_auth::AntigravityAuthEvent::Progress { message } => {
                aiden_feature_providers::BuiltinAuthUiEvent::Progress { provider_id: pid, message }
            }
            aiden_acp::antigravity_auth::AntigravityAuthEvent::AuthUrl { url, instructions } => {
                aiden_feature_providers::BuiltinAuthUiEvent::AuthUrl { provider_id: pid, url, instructions }
            }
            aiden_acp::antigravity_auth::AntigravityAuthEvent::Info { message } => {
                aiden_feature_providers::BuiltinAuthUiEvent::Info { provider_id: pid, message }
            }
        };
        ui.send(UiEvent::Providers(Event::BuiltinAuth(ui_event)));
    }

    async fn prompt(
        &self,
        prompt: aiden_acp::antigravity_auth::AntigravityAuthPrompt,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<String, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.session.manual_code_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        if let Some(ui) = &self.ui {
            ui.send(UiEvent::Providers(Event::BuiltinAuth(aiden_feature_providers::BuiltinAuthUiEvent::Prompt {
                provider_id: aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned(),
                prompt: aiden_feature_providers::BuiltinAuthPrompt {
                    question: aiden_feature_providers::BuiltinAuthQuestion::ManualCode,
                    message: prompt.message,
                    placeholder: Some(prompt.placeholder),
                },
            })));
        }
        tokio::select! {
            res = rx => res.map_err(|_| "Sign-in prompt closed.".to_owned()),
            () = cancel.cancelled() => Err("Sign-in was cancelled.".to_owned()),
        }
    }
}

/// Interactive Google sign-in for Antigravity (`AntigravityService::sign_in`): launches the
/// installed runtime, captures `authorization_url_from_stderr` (never auto-opening a browser),
/// waits for the loopback redirect or manual pasted callback, and verifies the token at the TS path.
/// `externalHttpsUrl` (`provider-auth-flow-core.ts`): an https URL with a host, no credentials,
/// at most 8,192 characters; anything else is refused.
fn external_https_url(value: &str) -> Option<String> {
    if value.is_empty() || value.chars().count() > 8_192 {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let ok = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|h| !h.is_empty());
    ok.then(|| url.to_string())
}

fn run_antigravity_sign_in(services: &ProviderServices, ui: Option<&UiSender>) -> Result<Provider, String> {
    let session = Arc::new(services::AntigravityAuthSession {
        cancel: tokio_util::sync::CancellationToken::new(),
        manual_code_tx: std::sync::Mutex::new(None),
    });
    if let Some(prev) =
        services.antigravity_auth.lock().unwrap_or_else(|e| e.into_inner()).replace(Arc::clone(&session))
    {
        prev.cancel.cancel();
    }
    let interaction: Arc<dyn aiden_acp::antigravity_auth::AntigravityAuthInteraction> =
        Arc::new(DesktopAntigravityAuthInteraction { ui: ui.cloned(), session: Arc::clone(&session) });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let sign_in_result = rt.block_on(services.antigravity.sign_in(interaction));
    // Clear active session handle if it is still ours.
    {
        let mut slot = services.antigravity_auth.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &session)) {
            *slot = None;
        }
    }
    sign_in_result.map_err(|err| err.message)?;
    // `commitCredential`: Pi's store gets only the marker credential (a fresh grant, as every
    // explicit sign-in), then this provider's catalog refreshes through Pi's registry, where
    // `AcpCatalogProvider` runs the one discovery the sign-in made due and persists it.
    let marker = aiden_acp::provider::acp_marker_credential(&services.antigravity_provider.complete_sign_in());
    let marker = match marker {
        aiden_json::Value::Object(object) => {
            aiden_secrets::pi_store::pi_credential_with_fresh_grant(&object, services.ids.as_ref())
        }
        _ => return Err("The Google Antigravity sign-in marker is malformed.".to_owned()),
    };
    services
        .pi_credentials
        .modify(aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID, Box::new(move |_| Ok(Some(marker))), None)
        .map_err(|error| error.to_string())?;
    if let Some(warning) = services.refresh_after_key(aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID) {
        eprintln!("aiden: {warning}");
    }
    let models: Vec<String> = services.antigravity_provider.get_models().into_iter().map(|m| m.id).collect();
    let default_model = models.first().cloned();
    Ok(Provider {
        id: aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned(),
        kind: aiden_acp::antigravity::ANTIGRAVITY_API.to_owned(),
        label: aiden_acp::antigravity::ANTIGRAVITY_LABEL.to_owned(),
        models,
        default_model,
        needs_key: true,
        has_key: services.antigravity.has_sign_in(),
        is_builtin: Some(true),
        can_logout: Some(services.antigravity.has_sign_in()),
        auth_methods: Some(aiden_json::json!([
            { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
        ])),
        ..Provider::default()
    })
}

/// Test/e2e seam: stub Google Antigravity's managed runtime status without touching the network.
pub fn stub_agent_runtime(s: &App, runtime: aiden_acp::shared::AcpHarnessRuntimeView) {
    s.services.provider_services.antigravity.set_status_override(Some(aiden_acp::shared::AcpHarnessStatus {
        provider_id: aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned(),
        publisher: Some(aiden_acp::antigravity::ANTIGRAVITY_PUBLISHER.to_owned()),
        runtime,
        signed_in: false,
        busy: false,
    }));
}

/// Test/e2e seam: broadcast a runtime status update the way main pushes `providers:harness:changed`.
pub fn push_agent_runtime(s: &App, runtime: aiden_acp::shared::AcpHarnessRuntimeView, finish_install: bool) {
    let status = aiden_acp::shared::AcpHarnessStatus {
        provider_id: aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID.to_owned(),
        publisher: Some(aiden_acp::antigravity::ANTIGRAVITY_PUBLISHER.to_owned()),
        runtime,
        signed_in: false,
        busy: false,
    };
    s.services.provider_services.antigravity.set_status_override(Some(status.clone()));
    s.services.ui.send(UiEvent::Providers(Event::HarnessChanged(Box::new(status))));
    if finish_install {
        s.services.provider_services.antigravity.finish_override_install();
    }
}

/// `providers:validateOnboardingApiKey`: check the key against the provider's catalog, store it
/// bound to that connection, then refresh the catalog (`catalogWarning` on failure).
fn validate_and_store_key(
    services: &ProviderServices,
    discovery: &ModelDiscovery,
    provider_id: &str,
    key: &str,
) -> Result<(Provider, Option<String>), String> {
    if provider_id != "openai" && provider_id != "anthropic" {
        return Err("This provider does not support onboarding API-key validation.".to_owned());
    }
    let key = normalize_provider_credential_input(key)
        .map_err(|error| error.to_string())?
        .ok_or("Enter an API key before validating the connection.")?;
    let key = key.as_str();
    let mut record = builtin_provider_records(&|_| false)
        .into_iter()
        .find(|provider| provider.id == provider_id)
        .ok_or_else(|| "This provider is unavailable in the installed catalog.".to_owned())?;
    if record.base_url.is_empty() {
        return Err("This provider does not expose a validation endpoint.".to_owned());
    }
    // The discovery connection carries the transport kind Pi uses for the validation request; the
    // accepted key is Pi's credential for the provider (`this.credentials.modify`).
    let kind = if provider_id == "anthropic" { "anthropic" } else { "openai" };
    let target = DiscoveryProvider::new(&record.id, kind, &record.base_url);
    let installed = record.models.clone();
    let accessible =
        validate_onboarding_provider_credential(discovery, &target, key, &installed, &|| true, &|api_key| {
            services.store_pi_api_key(provider_id, api_key, false)
        })?;
    let catalog_warning = services.refresh_after_key(provider_id);
    // The key is usable: the record lists the models the catalog proved accessible.
    record.models = accessible;
    let models = record.models.clone();
    if let Some(metadata) = record.model_metadata.as_mut() {
        metadata.retain(|id, _| models.contains(id));
    }
    record.has_key = true;
    record.can_logout = Some(true);
    // TS answers with the API-key method only.
    let label = registered_builtin_provider(provider_id).and_then(|p| p.api_key_name).unwrap_or("API key");
    let can_login = registered_builtin_provider(provider_id).is_some_and(|p| p.api_key_login);
    record.auth_methods = Some(aiden_json::json!([{ "type": "api_key", "label": label, "canLogin": can_login }]));
    Ok((record, catalog_warning))
}

/// `providers:auth:start` with Pi's API-key method (`envApiKeyAuth.login` prompts for the key and
/// answers `{ type: "api_key", key }`), then `commitCredential`: store it as a fresh grant, refresh
/// that provider's catalog, and answer the provider's new snapshot.
fn set_builtin_key(services: &ProviderServices, provider_id: &str, key: &str) -> Result<Provider, String> {
    if provider_id == aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID {
        return Err("ChatGPT / Codex uses its native OAuth sign-in.".to_owned());
    }
    let key = key.trim();
    if key.is_empty() {
        return Err("Enter an API key before continuing.".to_owned());
    }
    let pi = registered_builtin_provider(provider_id).ok_or("This Pi provider is no longer available.")?;
    if !pi.api_key_login {
        return Err(format!("{} does not offer interactive API-key setup.", pi.name));
    }
    services.store_pi_api_key(provider_id, key, true)?;
    if let Some(warning) = services.refresh_after_key(provider_id) {
        eprintln!("{warning}");
    }
    let mut provider = builtin_provider_records(&|_| false)
        .into_iter()
        .find(|provider| provider.id == provider_id)
        .ok_or("This Pi provider is no longer available.")?;
    let has_credential = services.has_pi_credential(provider_id);
    provider.has_key = has_credential || services.env_api_key(provider_id).is_some();
    provider.can_logout = Some(has_credential);
    Ok(provider)
}

/// `providers:save` with credential rotation (`main/handlers/providers.ts` +
/// `provider-credential-rotation.ts`): keyless-to-keyless saves never touch the secret store; a
/// typed key is ignored when `!provider.needs_key`; a changed connection or keyed→keyless
/// transition drops any old key before saving so a rotated endpoint never inherits the old secret.
/// The encrypted journal ([`ProviderCredentialRotation`](aiden_secrets::provider_credential_rotation::ProviderCredentialRotation))
/// lets an interrupted save converge.
pub fn save_with_key(
    services: &ProviderServices,
    provider: Provider,
    api_key: Option<&str>,
) -> Result<Provider, String> {
    // `saveProviderWithCredentialRotation`: a provider with no saved record before this save is a
    // new connection, counted once after it lands (never an edit or a failed save).
    let added = registered_builtin_provider(&provider.id).is_none()
        && load_custom_provider(&services.stores, &provider.id).is_none();
    let saved = save_with_key_inner(services, provider, api_key)?;
    if added {
        let local = aiden_provider_prefs::helpers::is_local_provider_deployment(
            saved.deployment.as_deref(),
            Some(saved.base_url.as_str()),
        );
        aiden_analytics::feature_reports::report_custom_provider_connected(saved.needs_key, local);
    }
    Ok(saved)
}

fn save_with_key_inner(
    services: &ProviderServices,
    provider: Provider,
    api_key: Option<&str>,
) -> Result<Provider, String> {
    if registered_builtin_provider(&provider.id).is_some() {
        return Err(format!("{} {BUILTIN_READ_ONLY}", provider.label));
    }
    let provider = parse_provider_payload(provider, artwork::persistable_provider_artwork)?;
    // TS `providers:save`: `const replacement = provider.needsKey ? replacementKey(keyOverride) : null;`
    let replacement = match api_key {
        Some(key) if provider.needs_key => {
            normalize_provider_credential_input(key).map_err(|error| error.to_string())?
        }
        _ => None,
    };
    services.credential_rotation.save(
        &services.key_store,
        &|id: &str| stored_connection(&services.stores, id),
        &provider_connection(&provider),
        replacement.as_deref(),
        &mut || crate::providers::save_provider(&services.stores, &provider),
    )?;
    let has_key = !provider.needs_key || services.has_stored_key(&provider);
    Ok(Provider { has_key, ..provider })
}

/// `providers:remove`: journaled, so a failed config write leaves the key recoverable and a
/// committed one always drops its key family. Known keyless providers never touch secrets.
fn remove_with_key(services: &ProviderServices, provider_id: &str) -> Result<(), String> {
    if FAIL_NEXT_REMOVE.swap(false, std::sync::atomic::Ordering::SeqCst) {
        return Err("Provider store is locked.".to_owned());
    }
    if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        rt.block_on(services.antigravity.sign_out());
        // Pi's marker always goes, so a failed agent sign-out cannot leave the provider looking
        // signed in (`deleteCredential`).
        services
            .pi_credentials
            .delete(aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID, None)
            .map_err(|error| error.to_string())?;
        return Ok(());
    }
    if registered_builtin_provider(provider_id).is_some() {
        return Err(REMOVE_BUILTIN.to_owned());
    }
    services.credential_rotation.remove(
        &services.key_store,
        &|id: &str| stored_connection(&services.stores, id),
        provider_id,
        &mut || crate::providers::remove_provider(&services.stores, provider_id),
    )
}

/// `configStore.getProvider(id)` as the rotation journal needs it: the connection on disk, or an
/// error when `config.json` cannot be read (never "absent", which would drop a key).
fn stored_connection(stores: &PortableConfigStores, provider_id: &str) -> Result<Option<ProviderConnection>, String> {
    Ok(load_custom_providers(stores, &|_| false)?
        .into_iter()
        .find(|provider| provider.id == provider_id)
        .map(|provider| provider_connection(&provider)))
}

/// `reconcilePendingProviderCredentialRotation` at launch: finish a provider save or removal a
/// crash interrupted. Nothing is decrypted unless a journal is stored.
pub fn reconcile_pending_credential_rotation(services: &ProviderServices) -> Result<(), String> {
    services.credential_rotation.reconcile(&services.key_store, &|id: &str| stored_connection(&services.stores, id))
}

/// `providers:updateCatalogs`: the one explicit models.dev request plus the Pi inventory refresh.
fn update_catalogs(services: &ProviderServices) -> Result<aiden_feature_providers::CatalogUpdate, String> {
    let result = services.catalog.update_catalogs()?;
    Ok(aiden_feature_providers::CatalogUpdate {
        inventory_ok: result.inventory_ok(),
        models_dev_ok: result.models_dev.ok,
    })
}

impl App {
    /// Loads the provider list (built-ins + `config.json` + the model cache), the models.dev
    /// display facts and the device-cache status, and keeps a usable selection.
    pub fn reload_providers(&mut self) {
        let provider_services = &self.services.provider_services;
        // Pi's stored credential ids and types, read once (metadata only, no decryption).
        let stored: std::collections::BTreeMap<String, String> = provider_services
            .pi_credentials
            .list(None)
            .map(|infos| infos.into_iter().map(|info| (info.provider_id, info.credential_type)).collect())
            .unwrap_or_default();
        let key_store = |provider: &Provider| {
            if services::is_builtin(&provider.id) {
                stored.contains_key(&provider.id) || provider_services.env_api_key(&provider.id).is_some()
            } else {
                provider_services.has_stored_key(provider)
            }
        };
        let can_logout = |id: &str| {
            stored.contains_key(id)
                || (id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID
                    && provider_services.antigravity.has_sign_in())
        };
        self.palette_faults.providers_list_calls += 1;
        let listed = if self.palette_faults.providers_list_fails {
            Err("Intentional palette provider failure".to_owned())
        } else {
            load_providers_with(&self.services.stores, &key_store, &can_logout)
        };
        match listed {
            Ok(mut list) => {
                // `providers:list`: the renderer derives `credentialType` from the stored credential
                // and marks a built-in whose exact saved key was opted in for connectors.
                let sharing: std::collections::BTreeSet<String> =
                    self.services.mcp.provider_auth().and_then(|auth| auth.shared_ids().ok()).unwrap_or_default();
                for provider in &mut list {
                    if provider.is_builtin != Some(true) {
                        continue;
                    }
                    provider.credential_type = stored.get(&provider.id).cloned();
                    // `builtinProviderRecord(provider, provider.getModels())`: the harness's live
                    // catalog (restored or discovered), not the fallback list.
                    if provider.id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
                        let live: Vec<String> =
                            provider_services.antigravity_provider.get_models().into_iter().map(|m| m.id).collect();
                        if !live.is_empty() {
                            provider.default_model = live.first().cloned();
                            provider.models = live;
                        }
                    } else {
                        // `provider.getModels()`: the pi.dev overlay or the provider's own catalog.
                        let mut live = provider_services.pi_models.get_models(&provider.id);
                        if let Some(usable) = provider_services.account_auth.available_models(&provider.id) {
                            live.retain(|model| usable.contains(&model.id));
                        }
                        *provider = with_registry_models(std::mem::take(provider), &live);
                    }
                    if provider.has_key
                        && provider.credential_type.as_deref() == Some("api_key")
                        && sharing.contains(&provider.id)
                    {
                        provider.connector_key_sharing = Some(true);
                    }
                }
                // `mergeCodexProvider`: ChatGPT joins the list only while its sign-in works.
                let codex = provider_services.codex.as_ref().and_then(|codex| codex.service.snapshot().ok());
                list = aiden_providers::provider_list::merge_codex_provider(&list, codex.as_ref());
                if let Some(provider) =
                    list.iter_mut().find(|p| p.id == aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID)
                {
                    provider.credential_type = stored.get(&provider.id).cloned();
                }
                if let Some((scene, models)) = &self.providers.scene_models {
                    if !list.iter().any(|p| p.id == scene.id) {
                        list.push(scene.clone());
                    }
                    if let Some(provider) = list.iter_mut().find(|p| p.id == scene.id) {
                        for model in models {
                            if !provider.models.contains(model) {
                                provider.models.push(model.clone());
                            }
                        }
                    }
                }
                self.providers.load_error = None;
                self.services.providers.set(list.clone());
                self.providers.models_info = Some(model_info(&self.services.provider_services, &list));
                self.providers.list = list;
                self.providers.loaded = true;
            }
            Err(e) => {
                self.toast_error_now("Providers could not be read.", Some(&e));
                self.providers.load_error = Some(e);
            }
        }
        let status = self.services.provider_services.catalog.catalog_status();
        self.providers.catalog_status =
            CatalogStatus { source: status.source.to_owned(), fetched_at: status.fetched_at.clone() };
        self.reload_agent_slider();
        self.migrate_remembered_provider();
        self.ensure_selection();
    }

    /// `migrateGoogleProviderPreferences` (`app.tsx`): the remembered provider follows a renamed
    /// Pi id, and then any id a custom provider used to have (`legacyIds`).
    fn migrate_remembered_provider(&mut self) {
        let aliases: BTreeMap<String, String> = self
            .providers
            .list
            .iter()
            .flat_map(|provider| {
                provider.legacy_ids.iter().flatten().map(|legacy| (legacy.clone(), provider.id.clone()))
            })
            .collect();
        let moved = aiden_provider_prefs::google_provider_migration::migrate_google_provider_preferences(
            &mut RememberedProvider(self),
            &aliases,
        );
        if moved {
            self.reload_settings();
        }
    }

    /// A usable chat model: keep the saved one while its provider lists it, else the first
    /// provider's default or first model. Only providers that can chat take part (a keyed
    /// built-in without a key never becomes the selection).
    fn ensure_selection(&mut self) {
        let can_chat = |p: &Provider| !p.models.is_empty() && (!p.needs_key || p.has_key);
        let valid = self.providers.list.iter().any(|p| {
            can_chat(p)
                && p.id == self.providers.selection.provider_id
                && p.models.contains(&self.providers.selection.model)
        });
        if valid {
            return;
        }
        if let Some((provider, model)) = self.providers.list.iter().filter(|p| can_chat(p)).find_map(|p| {
            p.default_model
                .clone()
                .filter(|m| p.models.contains(m))
                .or_else(|| p.models.first().cloned())
                .map(|m| (p.id.clone(), m))
        }) {
            self.providers.selection = ModelSelection { provider_id: provider, model, thinking_level: None };
        }
    }

    /// Saves the model selection to settings (`lastProviderId`, `lastModel`, `lastThinkingLevel`).
    pub fn save_selection(&mut self) {
        if self.providers.selection.model.is_empty() {
            return;
        }
        let mut patch = Object::new();
        patch.insert("lastProviderId", Value::from(self.providers.selection.provider_id.as_str()));
        patch.insert("lastModel", Value::from(self.providers.selection.model.as_str()));
        // `hostNewChatPatch`: a pick without a level clears the saved one (`null`).
        patch.insert(
            "lastThinkingLevel",
            self.providers.selection.thinking_level.as_deref().map_or(Value::Null, Value::from),
        );
        if let Err(e) = self.services.settings.set(&Value::Object(patch)) {
            self.toast_error_now("The model choice could not be saved.", Some(&e.to_string()));
        }
        if let Ok(settings) = self.services.settings.get() {
            self.settings = Some(settings);
        }
    }

    /// Computes the active model's effective thinking levels (`composerThinkingLevels`), taking
    /// custom model option overrides into account for `reasoning`.
    pub fn active_thinking_levels(
        &self,
    ) -> (Option<String>, aiden_provider_prefs::composer_thinking_levels::ComposerThinkingLevels) {
        let sel = aiden_feature_models::ModelsHost::model_selection(self);
        let Some(provider) = self.providers.list.iter().find(|p| p.id == sel.provider_id) else {
            return (None, Default::default());
        };
        let meta = provider.metadata(&sel.model);
        let override_reasoning = meta
            .and_then(|m| m.overrides.as_ref())
            .and_then(Value::as_object)
            .and_then(|o| o.get("reasoning"))
            .and_then(Value::as_bool);
        let catalog_reasoning = self
            .providers
            .models_info
            .as_ref()
            .and_then(|info| info.get(&sel.provider_id))
            .and_then(|models| models.get(&sel.model))
            .and_then(|info| info.reasoning);
        let reasoning = override_reasoning.or(catalog_reasoning).or_else(|| meta.and_then(|m| m.reasoning));
        let levels = aiden_provider_prefs::composer_thinking_levels::composer_thinking_levels(
            Some(provider),
            &sel.model,
            reasoning,
        );
        (Some(provider.label.clone()), levels)
    }

    /// Effective thinking level for the current selection, or `None` when the model exposes no
    /// thinking levels (a hidden selector must never leak a previously remembered level).
    ///
    /// `turnThinkingLevel` over chat-pane.tsx's four families: the chat's own level when the model
    /// offers it, else the level saved for this model (`googleThinkingByModel`,
    /// `codexThinkingByModel`, `anthropicThinkingByModel`, `providerThinkingByModel`), normalized
    /// to the offered levels (`normalize*ThinkingLevel`: the family default when none is saved).
    pub fn effective_thinking_level(&self, requested: Option<&str>) -> Option<String> {
        let (_, cfg) = self.active_thinking_levels();
        if cfg.levels.is_empty() {
            return None;
        }
        if let Some(level) = requested
            && cfg.levels.contains(&level)
        {
            return Some(level.to_owned());
        }
        let sel = aiden_feature_models::ModelsHost::model_selection(self);
        self.saved_model_thinking_level(&sel.provider_id, &sel.model, &cfg.levels)
            .or(cfg.default_level)
            .map(str::to_owned)
    }

    /// The level saved for `model` in its family's per-model map, when the model offers it.
    pub fn saved_model_thinking_level(
        &self,
        provider_id: &str,
        model: &str,
        levels: &[&'static str],
    ) -> Option<&'static str> {
        let extra = &self.settings.as_ref()?.extra;
        let stored = match thinking_family(provider_id) {
            ThinkingFamily::Provider => extra.get("providerThinkingByModel")?.get(provider_id)?.get(model),
            family => extra.get(family.settings_key())?.get(model),
        }?
        .as_str()?;
        levels.iter().copied().find(|l| *l == stored)
    }

    /// chat-pane.tsx `change*Thinking` + `saveThinkingSetting`: saves `level` as `model`'s own in
    /// its family's map (`settings:set{Google,Codex,Anthropic,Provider}Thinking`), then clears the
    /// chat's own level (`clearOwnThinkingLevel`) so the saved one applies.
    pub fn change_model_thinking_level(&mut self, level: &str) {
        let sel = aiden_feature_models::ModelsHost::model_selection(self);
        if sel.model.is_empty() {
            return;
        }
        let config = &self.services.config;
        let family = thinking_family(&sel.provider_id);
        // `parse{Anthropic,Google}ThinkingSelection`: only a level this exact model offers is saved.
        let (model, requested) = (Value::from(sel.model.as_str()), Value::from(level));
        let resolve =
            |id: &str| self.services.providers.native_model(&sel.provider_id, id).map(|model| thinking_model(&model));
        let checked = match family {
            ThinkingFamily::Google => {
                parse_google_thinking_selection_with(&model, &requested, &resolve).map(|_selection| ())
            }
            ThinkingFamily::Anthropic => {
                parse_anthropic_thinking_selection_with(&model, &requested, &resolve).map(|_selection| ())
            }
            // `parseThinkingSelection` of the Codex service.
            ThinkingFamily::Codex => match &self.services.provider_services.codex {
                Some(codex) => codex.service.parse_thinking_selection(&model, &requested).map(|_selection| ()),
                None => Err(CODEX_UNAVAILABLE.to_owned()),
            },
            ThinkingFamily::Provider => Ok(()),
        };
        let saved = checked.and_then(|()| {
            match family {
                ThinkingFamily::Google => config.set_google_thinking_level(&sel.model, level),
                ThinkingFamily::Codex => config.set_codex_thinking_level(&sel.model, level),
                ThinkingFamily::Anthropic => config.set_anthropic_thinking_level(&sel.model, level),
                ThinkingFamily::Provider => config.set_provider_thinking_level(&sel.provider_id, &sel.model, level),
            }
            .map_err(|error| error.to_string())
        });
        if let Err(err) = saved {
            let copy = match thinking_family(&sel.provider_id) {
                ThinkingFamily::Google => "Couldn't save the Gemini thinking level.",
                ThinkingFamily::Codex => "Couldn't save the Codex thinking level.",
                ThinkingFamily::Anthropic => "Couldn't save the Claude thinking level.",
                ThinkingFamily::Provider => "Couldn't save this model's thinking level.",
            };
            self.toast_error_now(copy, Some(&err));
            return;
        }
        if let Ok(settings) = self.services.settings.get() {
            self.settings = Some(settings);
        }
        if sel.thinking_level.is_none() {
            return;
        }
        if let Some((chat_id, _)) = self.open_chat_owning_model() {
            if let Err(err) = self.set_open_chat_model(&chat_id, &sel.provider_id, &sel.model, Some(None)) {
                self.toast_error_now("This chat's thinking level could not be changed.", Some(&err));
            }
            return;
        }
        self.providers.selection.thinking_level = None;
        self.save_selection();
    }

    /// chat-pane.tsx `localReasoningVisibilitySupported`: the selected provider runs locally
    /// (`isLocalProviderDeployment`).
    pub fn selected_provider_is_local(&self) -> bool {
        let sel = aiden_feature_models::ModelsHost::model_selection(self);
        self.providers.list.iter().find(|p| p.id == sel.provider_id).is_some_and(|p| {
            aiden_provider_prefs::helpers::is_local_provider_deployment(p.deployment.as_deref(), Some(&p.base_url))
        })
    }

    /// chat-pane.tsx `changeLocalReasoningVisibility`: saves `showLocalModelReasoning` and keeps
    /// the chat's own thinking level (presentation only).
    pub fn change_local_reasoning_visibility(&mut self, visible: bool) {
        if !self.selected_provider_is_local() {
            return;
        }
        let mut patch = Object::new();
        patch.insert("showLocalModelReasoning", Value::from(visible));
        if let Err(err) = self.services.settings.set(&Value::Object(patch)) {
            self.toast_error_now("Couldn't save the local reasoning visibility.", Some(&err.to_string()));
            return;
        }
        if let Ok(settings) = self.services.settings.get() {
            self.settings = Some(settings);
        }
    }

    /// A new Providers request id.
    pub fn next_request_id(&mut self) -> u64 {
        self.providers.next_request_id()
    }
}

/// Which of chat-pane.tsx's thinking families a provider's models save their level in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingFamily {
    Google,
    Codex,
    Anthropic,
    Provider,
}

impl ThinkingFamily {
    const fn settings_key(self) -> &'static str {
        match self {
            Self::Google => "googleThinkingByModel",
            Self::Codex => "codexThinkingByModel",
            Self::Anthropic => "anthropicThinkingByModel",
            Self::Provider => "providerThinkingByModel",
        }
    }
}

fn thinking_family(provider_id: &str) -> ThinkingFamily {
    match provider_id {
        aiden_shared::google_provider::GOOGLE_PROVIDER_ID => ThinkingFamily::Google,
        aiden_provider_prefs::composer_thinking_levels::OPENAI_CODEX_PROVIDER_ID => ThinkingFamily::Codex,
        "anthropic" => ThinkingFamily::Anthropic,
        _ => ThinkingFamily::Provider,
    }
}

/// `useProvidersModelInfo` (`providers:modelInfo`): each listed model's display facts through the
/// offline reader (device cache over the bundled snapshot; no network).
pub fn model_info(services: &ProviderServices, providers: &[Provider]) -> InfoByProvider {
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
            let models: std::collections::HashMap<String, aiden_provider_prefs::types::ModelInfo> =
                services.reader.info_many(&source, &p.models).into_iter().collect();
            (p.id.clone(), models)
        })
        .collect()
}

/// The generation runtime's key source: a built-in's stored Pi credential, else Pi's environment
/// key from the launch snapshot; a custom connection's key only for its exact connection.
pub fn credential_source(services: ProviderServices) -> crate::turns::generation::KeySource {
    Arc::new(move |provider_id: &str| {
        let provider = services.providers.get(provider_id)?;
        services.stored_key(&provider).map(|key| key.to_string())
    })
}
/// Registers the two Agent Slider step commands (`agentSlider.previous` / `agentSlider.next`) on
/// the assembled kernel; `commands::kernel()` owns every other v0.1 command.
pub fn register_slider_commands(kernel: &mut aiden_kernel::Kernel<App>) {
    // A duplicate would mean `commands::kernel()` already registered the id; the first wins.
    drop(kernel.commands.register(aiden_feature_models::feature::agent_slider_previous_handler::<App>()));
    drop(kernel.commands.register(aiden_feature_models::feature::agent_slider_next_handler::<App>()));
}

/// Applies one finished Providers request (the request bookkeeping, the page's dialog delivery
/// and the onboarding chooser's `onChoose`) or a finished catalog pass.
pub fn apply_event(s: &mut App, event: Event, tx: &mut rune::Tx) {
    let (id, reply) = match event {
        Event::Request { id, reply } => (id, reply),
        Event::CatalogRefreshed => {
            // A launch/hourly pi.dev pass: a changed catalog changes the list and model facts.
            s.reload_providers();
            return;
        }
        Event::Codex(event) => {
            codex_sign_in::apply(s, event, tx);
            return;
        }
        Event::Account(event) => {
            account_sign_in::apply(s, event, tx);
            return;
        }
        Event::HarnessChanged(status) => {
            aiden_feature_providers::harness_runtime::deliver_harness_status(s, *status, tx);
            return;
        }
        Event::BuiltinAuth(auth_ev) => {
            let open_failed = match &auth_ev {
                aiden_feature_providers::BuiltinAuthUiEvent::AuthUrl { provider_id, url, .. } => {
                    let Some(url) = external_https_url(url) else { return };
                    crate::links::open_external(s, &url).err().map(|_| provider_id.clone())
                }
                _ => None,
            };
            crate::hosts::onboarding::deliver_builtin_auth_event_both(s, auth_ev, open_failed, tx);
            return;
        }
    };
    let request = s.providers.requests.remove(&id);
    if matches!(
        request,
        Some(
            ProvidersRequest::Save { .. }
                | ProvidersRequest::Remove { .. }
                | ProvidersRequest::ValidateKey { .. }
                | ProvidersRequest::SetBuiltinKey { .. }
                | ProvidersRequest::StartBuiltinAuth { .. }
        )
    ) {
        s.reload_providers();
        s.save_selection();
    }
    if matches!(request, Some(ProvidersRequest::SetVisibility { .. })) {
        s.reload_settings();
    }
    if let (Some(ProvidersRequest::CodexLogout), ProvidersReply::CodexLogout(Ok(()))) = (&request, reply.as_ref())
        && let Some(auth) = s.services.mcp.provider_auth()
    {
        // The opt-in belongs to the removed sign-in. Failing to clear it undoes nothing.
        auth.set_sharing(aiden_providers::provider_list::OPENAI_CODEX_PROVIDER_ID, false).ok();
    }
    let saved = match (&request, reply.as_ref()) {
        (Some(ProvidersRequest::Save { .. }), aiden_feature_providers::ProvidersReply::Provider(Ok(provider)))
        | (
            Some(ProvidersRequest::ValidateKey { .. }),
            aiden_feature_providers::ProvidersReply::KeyStored { provider, .. },
        )
        | (
            Some(ProvidersRequest::SetBuiltinKey { .. }),
            aiden_feature_providers::ProvidersReply::Provider(Ok(provider)),
        )
        | (
            Some(ProvidersRequest::StartBuiltinAuth { .. }),
            aiden_feature_providers::ProvidersReply::Provider(Ok(provider))
            | aiden_feature_providers::ProvidersReply::KeyStored { provider, .. },
        ) => Some(provider.id.clone()),
        _ => None,
    };
    if let ProvidersReply::FoundationModels(result) = reply.as_ref() {
        crate::foundation_models::on_status_reply(s, result, tx);
    }
    let inline_reply = crate::hosts::onboarding::capture_inline_provider_reply(s, id, reply.as_ref());
    let refresh_status = matches!(request, Some(ProvidersRequest::UpdateCatalogs));
    aiden_feature_providers::deliver(s, id, *reply, tx);
    if refresh_status {
        s.reload_providers();
    }
    if saved.is_some() {
        s.save_selection();
    }
    crate::hosts::onboarding::handle_onboarding_provider_completion(
        s,
        id,
        request.as_ref(),
        inline_reply,
        saved.as_deref(),
        tx,
    );
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{EnvSnapshot, FakeClock, Platform, SequentialIds};
    use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
    use aiden_providers::discovery::ModelDiscovery;
    use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};

    use super::*;
    use crate::app::{AppPaths, LaunchEnv, UiSender, WakeSlot};
    use crate::providers::services::install_memory_keyring_for_test;
    use crate::turns::generation::ProviderBook;

    fn test_services() -> (tempfile::TempDir, ProviderServices) {
        install_memory_keyring_for_test();
        let temp = tempfile::tempdir().unwrap();
        let config_dir = temp.path().join("aiden");
        let user_data = temp.path().join("userData");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(config_dir.join("config.json"), r#"{"providers":[]}"#).unwrap();
        let stores = Arc::new(PortableConfigStores::new(
            ConfigRoots { portable: config_dir.clone(), user_data: user_data.clone(), home: home.clone() },
            StoreHooks::default(),
        ));
        let paths = AppPaths { config_dir, user_data, home };
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: EnvSnapshot::from_pairs([("HOME".to_owned(), paths.home.to_string_lossy().into_owned())]),
            clock: Arc::new(FakeClock::new(1_767_225_600_000)),
            ids: Arc::new(SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 900.0),
            version: "0.1.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::new()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let (ui, _rx) = UiSender::channel(WakeSlot::default());
        let services = ProviderServices::new(&paths, &env, stores, ProviderBook::default(), ui);
        (temp, services)
    }

    fn custom_provider(id: &str, base_url: &str, needs_key: bool) -> Provider {
        Provider {
            id: id.to_owned(),
            kind: "openai".to_owned(),
            label: "Custom Box".to_owned(),
            base_url: base_url.to_owned(),
            models: vec!["local-model".to_owned()],
            default_model: Some("local-model".to_owned()),
            needs_key,
            deployment: Some("local".to_owned()),
            ..Provider::default()
        }
    }

    #[test]
    fn save_with_key_sets_has_key_on_reload_and_drops_key_on_endpoint_rotation() {
        let (_temp, services) = test_services();
        let first = custom_provider("custom:box", "http://127.0.0.1:8080/v1", true);
        let saved = save_with_key(&services, first.clone(), Some("  sk-first-secret  ")).unwrap();
        assert!(saved.has_key);

        // Reload must consult key_store for custom providers (regression: previously hardcoded !needs_key).
        let reloaded = load_providers(&services.stores, &|p| services.has_stored_key(p)).unwrap();
        let row = reloaded.iter().find(|p| p.id == "custom:box").expect("saved custom provider");
        assert!(row.has_key, "reloaded custom provider with stored key must report has_key = true");
        assert_eq!(services.stored_key(row).map(|k| k.to_string()).as_deref(), Some("sk-first-secret"));

        // Rotating base_url without a replacement key must drop the prior key.
        let rotated = custom_provider("custom:box", "http://127.0.0.1:9090/v1", true);
        let saved_rotated = save_with_key(&services, rotated.clone(), None).unwrap();
        assert!(!saved_rotated.has_key);
        assert!(services.stored_key(&rotated).is_none(), "rotated endpoint must not inherit old key");
    }

    // NOTE S-final3: the analytics-save-events port lives in its own file for its port-of header.
    mod analytics_save_events;

    #[test]
    fn save_with_key_keyless_ignores_stray_key_and_remove_cleans_cache() {
        let (temp, services) = test_services();
        let keyless = custom_provider("custom:local", "http://127.0.0.1:1234/v1", false);
        let saved = save_with_key(&services, keyless, Some("stray-secret")).unwrap();
        assert!(saved.has_key);
        assert!(
            !temp.path().join("userData").join("provider-keys.json").exists(),
            "keyless-to-keyless save must not touch provider-keys.json"
        );

        remove_with_key(&services, "custom:local").unwrap();
        let cache = services.stores.model_cache.load().unwrap();
        assert!(
            cache.get("byProvider").and_then(|b| b.get("custom:local")).is_none(),
            "removing a provider must drop its model cache entry"
        );
    }

    #[test]
    fn custom_model_options_validate_round_trip_and_survive_rediscovery() {
        let (_temp, services) = test_services();
        let mut invalid = custom_provider("custom:opts", "http://127.0.0.1:8080/v1", false);
        invalid.model_metadata = Some(BTreeMap::from([(
            "local-model".to_owned(),
            ProviderModelMetadata {
                overrides: Some(aiden_json::json!({ "contextLength": 4096, "outputLimit": 8192 })),
                ..ProviderModelMetadata::new("provider")
            },
        )]));
        let err = save_with_key(&services, invalid, None).unwrap_err();
        assert_eq!(err, "Maximum output tokens cannot exceed the context length.");

        let mut valid = custom_provider("custom:opts", "http://127.0.0.1:8080/v1", false);
        valid.model_metadata = Some(BTreeMap::from([(
            "local-model".to_owned(),
            ProviderModelMetadata {
                overrides: Some(aiden_json::json!({
                    "effortControl": "openai",
                    "reasoning": true,
                    "maxImages": 2
                })),
                manually_added: Some(true),
                ..ProviderModelMetadata::new("provider")
            },
        )]));
        save_with_key(&services, valid.clone(), None).unwrap();

        let reloaded = load_custom_provider(&services.stores, "custom:opts").expect("reloaded");
        let meta = reloaded.model_metadata.as_ref().and_then(|m| m.get("local-model")).expect("metadata");
        assert_eq!(meta.manually_added, Some(true));
        assert_eq!(meta.overrides.as_ref().and_then(|o| o.get("maxImages")).and_then(Value::as_f64), Some(2.0));

        // Rediscovery must preserve overrides and manuallyAdded via merge_discovered_model_metadata.
        struct FakeModelsFetch;
        impl HttpFetch for FakeModelsFetch {
            fn fetch(&self, _request: &FetchRequest) -> Result<FetchResponse, FetchError> {
                Ok(FetchResponse::json(200, r#"{"data":[{"id":"local-model"}]}"#))
            }
        }
        let discovery = ModelDiscovery::new(Arc::new(FakeModelsFetch), Arc::new(FakeClock::new(1_767_225_600_000)));
        let ProvidersReply::Discovered(Ok(discovered)) =
            answer_request(&services, &discovery, ProvidersRequest::Discover { draft: reloaded, api_key: None })
        else {
            panic!("expected successful discovery");
        };
        let merged = discovered.model_metadata.get("local-model").expect("merged metadata");
        assert_eq!(merged.manually_added, Some(true));
        assert_eq!(
            merged.overrides.as_ref().and_then(|o| o.get("effortControl")).and_then(Value::as_str),
            Some("openai")
        );
    }
}
