//! Desktop Web Search & Web Pages host wiring over `WebSearchCredentialAccess` + `ProviderKeyStore`
//! and `PortableConfigStores` (`main/handlers/phase2.ts`, `main/services/web-search-credentials.ts`).
//!
//! Keys are stored exclusively in `aiden_secrets::ProviderKeyStore` under the exact TS bindings
//! (`web-search:<provider>:api-key`, `web-extract:cloudflare-workers-ai:api-key`, `:pool:<id>`,
//! `:pool-index`), never in `settings.json` or logs.

use std::sync::Arc;

use aiden_feature_settings::web_search::{
    CLOUDFLARE_CLAIRIC_MODEL, WebFetchExtractSettingsDoc, WebFetchSettingsDoc, WebFetchSnapshot,
    WebSearchExistingAuthModelView, WebSearchExistingAuthOptionView, WebSearchExistingAuthStatusView,
    WebSearchExistingAuthView, WebSearchProviderView, WebSearchRouteReadinessView, WebSearchSnapshot,
    normalize_web_extract_account_id, route_for_selection,
};
use aiden_json::{Object, Value, json};
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_web::extract_keys::WEB_EXTRACT_POOL_ID;
use aiden_web::search::adapters::{shipped_adapters, web_search_adapter_available};
use aiden_web::search::existing_auth::{ExistingAuthBindingState, ExistingAuthRendererStatus};
use aiden_web::search::key_pool::{KeyPoolStrategy, KeyPoolTracker, RendererState, renderer_state};
use aiden_web::search::registry::{
    ConfigurationStatus, CredentialKind, CredentialMode, ProviderConfig, ProviderReadiness, ReleaseState, RouteEntry,
    Selection, WEB_SEARCH_PROVIDER_IDS, WebSearchSettings, fresh_web_search_settings, normalize_web_search_settings,
    parse_web_search_settings, web_search_provider_definition, web_search_route_entry_ready,
};
use aiden_web::search::rollout::{
    WebSearchRolloutMutation, WebSearchRolloutPolicy, assert_web_search_rollout_mutation_allowed,
    web_search_provider_visible, web_search_settings_for_rollout,
};
use aiden_web::search::{WebSearchService, resolve_web_search_settings_for_foreground};
use aiden_web::web_search_credentials::{IsCurrent, WebSearchCredentialAccess, WebSearchSecretPort};

use crate::app::App;

/// Adapter bridging `aiden_secrets::ProviderKeyStore` to `aiden_web`'s [`WebSearchSecretPort`].
pub struct ProviderKeyStoreWebSearchPort(pub Arc<ProviderKeyStore>);

impl WebSearchSecretPort for ProviderKeyStoreWebSearchPort {
    fn get_provider_key(&self, secret_id: &str, binding: &str) -> Option<String> {
        self.0.get_provider_key(secret_id, binding).map(|key| key.to_string())
    }

    fn get_or_bind_legacy_provider_key(&self, secret_id: &str, binding: &str) -> Option<String> {
        self.0.get_or_bind_legacy_provider_key(secret_id, binding).map(|key| key.to_string())
    }

    fn set_provider_key(
        &self,
        secret_id: &str,
        key: &str,
        binding: &str,
        is_current: IsCurrent<'_>,
    ) -> Result<(), String> {
        self.0.set_provider_key_guarded(secret_id, key, binding, is_current).map_err(|err| err.to_string())
    }

    fn delete_key(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String> {
        self.0.delete_key_guarded(secret_id, is_current).map_err(|err| err.to_string())
    }

    fn delete_key_family(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String> {
        if !is_current() {
            return Err("Web Search credential write was superseded.".to_owned());
        }
        self.0.delete_key_family(secret_id).map_err(|err| err.to_string())
    }
}

/// Builds a [`WebSearchCredentialAccess`] backed by `key_store` and `clock`.
pub fn web_search_credentials_for(
    key_store: Arc<ProviderKeyStore>,
    clock: Arc<dyn aiden_core::Clock>,
) -> WebSearchCredentialAccess {
    WebSearchCredentialAccess::new(Arc::new(ProviderKeyStoreWebSearchPort(key_store)), Arc::new(move || clock.now_ms()))
}

/// Builds a [`WebSearchCredentialAccess`] for `app`.
pub fn web_search_credentials(app: &App) -> WebSearchCredentialAccess {
    web_search_credentials_for(Arc::clone(&app.services.provider_services.key_store), Arc::clone(&app.env.clock))
}

pub(crate) fn shared_tracker(app: &App) -> Arc<KeyPoolTracker> {
    let clock = Arc::clone(&app.env.clock);
    KeyPoolTracker::shared(|| Arc::new(move || clock.now_ms()))
}

fn migration_marker(local_doc: Option<&Value>) -> Object {
    let local = local_doc.and_then(Value::as_object);
    let profile_kind = local
        .and_then(|l| l.get("webSearchProfileKind"))
        .and_then(Value::as_str)
        .filter(|k| matches!(*k, "fresh" | "upgrade"))
        .unwrap_or_else(|| {
            if local.and_then(|l| l.get("aidenDirMigratedAt")).and_then(Value::as_f64).is_some() {
                "upgrade"
            } else if local.and_then(|l| l.get("seeded")).and_then(Value::as_bool) == Some(false) {
                "fresh"
            } else {
                "upgrade"
            }
        });
    let mut marker = Object::new();
    marker.insert("profileKind", Value::from(profile_kind));
    marker.insert("hasPersistedProfile", Value::Bool(profile_kind == "upgrade"));
    if let Some(seeded) = local.and_then(|l| l.get("seeded")) {
        marker.insert("seeded", seeded.clone());
    }
    marker
}

/// TS `updateWebSearchSettings` refusal for a present document this build cannot read.
const UNSUPPORTED_WEB_SEARCH_DOCUMENT: &str =
    "Web Search settings are invalid or from a newer version; repair settings.json before changing them.";

/// `getWebSearchSettings`: a present but unsupported/future document reads closed (the raw value
/// stays durable for a newer build).
pub(crate) fn resolve_settings(app: &App) -> Result<WebSearchSettings, String> {
    resolve_settings_inner(app, false)
}

/// The current settings for a mutation; an unsupported document is refused, never replaced.
pub(crate) fn resolve_settings_for_write(app: &App) -> Result<WebSearchSettings, String> {
    resolve_settings_inner(app, true)
}

fn resolve_settings_inner(app: &App, for_write: bool) -> Result<WebSearchSettings, String> {
    let settings_doc = app.services.stores.settings.load().map_err(|e| e.to_string())?;
    let local_doc = app.services.stores.local.load().ok();
    let settings_obj = settings_doc.get("settings").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(raw) = settings_obj.get("webSearch")
        && parse_web_search_settings(raw).is_none()
    {
        if for_write {
            return Err(UNSUPPORTED_WEB_SEARCH_DOCUMENT.to_owned());
        }
        return Ok(WebSearchSettings { enabled: false, ..fresh_web_search_settings() });
    }
    let marker = migration_marker(local_doc.as_ref());
    let creds = web_search_credentials(app);
    let read_legacy_exa = || creds.reference("exa", None).ok().and_then(|r| creds.read(&r));
    let resolved = resolve_web_search_settings_for_foreground(&settings_obj, Some(&marker), &read_legacy_exa, None)?;
    Ok(resolved.settings)
}

fn write_settings_field(app: &mut App, field: &str, value: Value) -> Result<(), String> {
    if !app.services.stores.writable() {
        return Err("Settings store is read-only.".to_owned());
    }
    let val_for_store = value.clone();
    app.services
        .stores
        .settings
        .mutate(|document| {
            let Some(root) = document.as_object_mut() else {
                return Err(aiden_fs::StoreError::other("Invalid settings document."));
            };
            if !root.get("settings").is_some_and(Value::is_object) {
                root.insert("settings", Value::Object(Object::new()));
            }
            let Some(settings) = root.get_mut("settings").and_then(Value::as_object_mut) else {
                return Err(aiden_fs::StoreError::other("Invalid settings document."));
            };
            settings.insert(field, val_for_store.clone());
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let mut patch_obj = Object::new();
    patch_obj.insert(field, value);
    let patch = Value::Object(patch_obj);
    app.reload_settings();
    app.broadcast_notification(crate::shell_wiring::SETTINGS_CHANGED_CHANNEL, &patch);
    app.sync();
    Ok(())
}

pub(crate) fn persist_web_search(app: &mut App, next: &WebSearchSettings) -> Result<WebSearchSnapshot, String> {
    let normalized = normalize_web_search_settings(&next.to_value())?;
    write_settings_field(app, "webSearch", normalized.to_value())?;
    web_search_snapshot(app)
}

/// The process's pinned provider-zoo rollout (`webSearchRollout`).
fn rollout(app: &App) -> WebSearchRolloutPolicy {
    app.services.web_tools.rollout()
}

/// `assertWebSearchRolloutMutationAllowed(mutation, providerId, webSearchRollout)`.
pub(crate) fn fence(app: &App, mutation: WebSearchRolloutMutation, provider_id: Option<&str>) -> Result<(), String> {
    assert_web_search_rollout_mutation_allowed(mutation, provider_id, rollout(app))
}

fn status_view(status: &ExistingAuthRendererStatus) -> WebSearchExistingAuthStatusView {
    WebSearchExistingAuthStatusView {
        target_provider_id: status.target_provider_id.to_owned(),
        state: status.state.as_str().to_owned(),
        configured: status.configured,
        source_provider_id: status.source_provider_id.clone(),
        model_id: status.model_id.clone(),
    }
}

/// `existingAuth` for the snapshot: options and redacted status. Without the service (a test app
/// that never installed it) the state reads `invalid`, as TS reads a failing service.
fn existing_auth_view(app: &App) -> WebSearchExistingAuthView {
    let Some(service) = app.services.web_tools.existing_auth() else {
        return WebSearchExistingAuthView {
            options: Vec::new(),
            status: WebSearchExistingAuthStatusView {
                state: ExistingAuthBindingState::Invalid.as_str().to_owned(),
                ..WebSearchExistingAuthStatusView::default()
            },
        };
    };
    let options = service
        .options()
        .into_iter()
        .map(|option| WebSearchExistingAuthOptionView {
            source_provider_id: option.source_provider_id,
            label: option.label,
            available: option.available,
            models: option
                .models
                .into_iter()
                .map(|model| WebSearchExistingAuthModelView { id: model.id, label: model.label })
                .collect(),
        })
        .collect();
    WebSearchExistingAuthView { options, status: status_view(&service.status()) }
}

fn provider_view(
    id: &str,
    settings: &WebSearchSettings,
    creds: &WebSearchCredentialAccess,
    has_existing_provider_auth: bool,
) -> Option<WebSearchProviderView> {
    let def = web_search_provider_definition(id)?;
    let config = settings.config(id);
    let supports_key = matches!(
        def.credential_kind,
        CredentialKind::OptionalApiKey
            | CredentialKind::ApiKey
            | CredentialKind::EndpointAndApiKey
            | CredentialKind::ApiKeyAndZone
    );
    let has_credential = supports_key && creds.reference(id, config).ok().is_some_and(|r| creds.has(&r));
    let has_endpoint = config.and_then(|c| c.endpoint.as_deref()).is_some_and(|e| !e.is_empty());
    let has_zone = config.and_then(|c| c.zone.as_deref()).is_some_and(|z| !z.is_empty());
    let has_adapter = web_search_adapter_available(id);
    // `hasExistingProviderAuth`: only OpenAI, and only while its binding re-verifies as ready.
    let has_existing_provider_auth = has_existing_provider_auth && id == "openai";

    let mut configured_modes = Vec::new();
    if has_credential {
        configured_modes.push(CredentialMode::ApiKey);
    }
    if has_existing_provider_auth {
        configured_modes.push(CredentialMode::ExistingProviderAuth);
    }
    if has_endpoint && def.credential_kind == CredentialKind::Endpoint {
        configured_modes.push(CredentialMode::Endpoint);
    }

    let (configuration_status, ready) = if def.release_state == ReleaseState::Blocked {
        (ConfigurationStatus::Invalid, false)
    } else {
        match def.credential_kind {
            CredentialKind::None => (ConfigurationStatus::NotRequired, has_adapter),
            CredentialKind::OptionalApiKey => {
                if has_credential {
                    (ConfigurationStatus::Configured, has_adapter)
                } else {
                    (ConfigurationStatus::NotRequired, has_adapter)
                }
            }
            CredentialKind::ApiKey => {
                if has_credential || has_existing_provider_auth {
                    (ConfigurationStatus::Configured, has_adapter)
                } else {
                    (ConfigurationStatus::NeedsSetup, false)
                }
            }
            CredentialKind::Endpoint => {
                if has_endpoint {
                    (ConfigurationStatus::Configured, has_adapter)
                } else {
                    (ConfigurationStatus::NeedsSetup, false)
                }
            }
            CredentialKind::EndpointAndApiKey => {
                if has_endpoint && has_credential {
                    (ConfigurationStatus::Configured, has_adapter)
                } else {
                    (ConfigurationStatus::NeedsSetup, false)
                }
            }
            CredentialKind::ApiKeyAndZone => {
                if has_zone && has_credential {
                    (ConfigurationStatus::Configured, has_adapter)
                } else {
                    (ConfigurationStatus::NeedsSetup, false)
                }
            }
            CredentialKind::ExistingProviderAuth => (ConfigurationStatus::NeedsSetup, false),
        }
    };

    Some(WebSearchProviderView {
        id: def.id.to_owned(),
        label: def.label.to_owned(),
        description: def.description.to_owned(),
        credential_kind: def.credential_kind,
        cost_class: def.cost_class,
        capabilities: def.capabilities.to_vec(),
        privacy_url: def.privacy_url.to_owned(),
        terms_url: def.terms_url.to_owned(),
        adapter_version: def.adapter_version,
        release_state: def.release_state,
        explicit_only: def.explicit_only,
        automatic_by_default: def.automatic_by_default,
        configuration_status,
        ready,
        configured_credential_modes: configured_modes,
    })
}

/// `webSearch:get`.
pub fn web_search_snapshot(app: &App) -> Result<WebSearchSnapshot, String> {
    // The rollout is an immutable projection: the durable document stays untouched, so re-enabling
    // the provider zoo restores the saved route, configs and credentials exactly.
    let policy = rollout(app);
    let settings = web_search_settings_for_rollout(&resolve_settings(app)?, policy);
    let creds = web_search_credentials(app);
    let existing_auth = existing_auth_view(app);
    let existing_auth_ready = existing_auth.status.state == ExistingAuthBindingState::Ready.as_str();
    let providers: Vec<WebSearchProviderView> = WEB_SEARCH_PROVIDER_IDS
        .iter()
        .filter(|id| web_search_provider_visible(id, policy))
        .filter_map(|id| provider_view(id, &settings, &creds, existing_auth_ready))
        .collect();
    let readiness = |provider_id: &str| {
        let modes = providers.iter().find(|p| p.id == provider_id).map(|p| &p.configured_credential_modes);
        ProviderReadiness {
            has_credential: modes.is_some_and(|modes| modes.contains(&CredentialMode::ApiKey)),
            has_existing_provider_auth: modes
                .is_some_and(|modes| modes.contains(&CredentialMode::ExistingProviderAuth)),
        }
    };
    let route = route_for_selection(&settings.selection);
    let service = WebSearchService::new(shipped_adapters());
    let availability = service.availability(&settings, &|provider_id| readiness(provider_id));
    let route_readiness: Vec<WebSearchRouteReadinessView> = route
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            if let Some(av) = availability.route.get(idx) {
                WebSearchRouteReadinessView {
                    provider_id: av.provider_id.clone(),
                    ready: av.ready,
                    configuration_status: av.configuration_status,
                }
            } else {
                let ready = web_search_route_entry_ready(
                    entry,
                    settings.config(&entry.provider_id),
                    readiness(&entry.provider_id),
                ) && web_search_adapter_available(&entry.provider_id);
                WebSearchRouteReadinessView {
                    provider_id: entry.provider_id.clone(),
                    ready,
                    configuration_status: if ready {
                        ConfigurationStatus::Configured
                    } else {
                        ConfigurationStatus::NeedsSetup
                    },
                }
            }
        })
        .collect();
    Ok(WebSearchSnapshot {
        selection: settings.selection.clone(),
        settings,
        providers,
        route,
        route_readiness,
        existing_auth,
    })
}

/// `webSearch:existingAuth:consent`: a provider-scoped confirmation; route and switch untouched.
pub fn web_search_consent_existing_auth(
    app: &mut App,
    source_provider_id: &str,
    model_id: &str,
) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::ExistingAuth, None)?;
    let service = app.services.web_tools.existing_auth().ok_or("Web Search existing sign-in is unavailable.")?;
    let request = json!({
        "targetProviderId": "openai",
        "sourceProviderId": source_provider_id,
        "modelId": model_id,
        "consent": true,
    });
    service.consent(&request, &|| true).map_err(|error| error.message)?;
    web_search_snapshot(app)
}

/// `webSearch:existingAuth:revoke`: removes only the Web Search binding; the model credential stays.
pub fn web_search_revoke_existing_auth(app: &mut App) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::ExistingAuth, None)?;
    let service = app.services.web_tools.existing_auth().ok_or("Web Search existing sign-in is unavailable.")?;
    service.revoke(&|| true).map_err(|error| error.message)?;
    web_search_snapshot(app)
}

/// `webSearch:setEnabled`.
pub fn web_search_set_enabled(app: &mut App, enabled: bool) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetEnabled, None)?;
    let mut settings = resolve_settings_for_write(app)?;
    settings.enabled = enabled;
    persist_web_search(app, &settings)
}

/// `webSearch:setSelection`.
pub fn web_search_set_selection(app: &mut App, selection: &Selection) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetSelection, None)?;
    let mut settings = resolve_settings_for_write(app)?;
    settings.selection = selection.clone();
    persist_web_search(app, &settings)
}

/// `webSearch:setAutomaticRoute`.
pub fn web_search_set_automatic_route(app: &mut App, route: &[RouteEntry]) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetAutomaticRoute, None)?;
    let mut settings = resolve_settings_for_write(app)?;
    let fallback_on = match &settings.selection {
        Selection::Automatic { fallback_on, .. } => fallback_on.clone(),
        Selection::Fixed { .. } => {
            aiden_feature_settings::web_search::DEFAULT_FALLBACK_ON.iter().map(|s| (*s).to_owned()).collect()
        }
    };
    settings.selection = Selection::Automatic { route: route.to_vec(), fallback_on };
    persist_web_search(app, &settings)
}

/// `webSearch:setProviderConfig`.
pub fn web_search_set_provider_config(
    app: &mut App,
    provider_id: &str,
    config: &ProviderConfig,
) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetProviderConfig, Some(provider_id))?;
    let mut settings = resolve_settings_for_write(app)?;
    if let Some((_, existing)) = settings.provider_config.iter_mut().find(|(id, _)| id == provider_id) {
        *existing = config.clone();
    } else {
        settings.provider_config.push((provider_id.to_owned(), config.clone()));
    }
    persist_web_search(app, &settings)
}

/// `webSearch:setCredential`: stores the key in `ProviderKeyStore` via `WebSearchCredentialAccess`.
pub fn web_search_set_credential(app: &mut App, provider_id: &str, key: &str) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    creds.set(&reference, &Value::from(key))?;
    web_search_snapshot(app)
}

/// `webSearch:removeCredential`: deletes the provider's key/family via `WebSearchCredentialAccess`.
pub fn web_search_remove_credential(app: &mut App, provider_id: &str) -> Result<WebSearchSnapshot, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    creds.remove(&reference)?;
    shared_tracker(app).clear(provider_id, None);
    web_search_snapshot(app)
}

/// `webSearch:keyPool:get`.
pub fn web_search_key_pool_get(app: &App, provider_id: &str) -> Result<RendererState, String> {
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    let document = creds.list_pool(&reference)?;
    Ok(renderer_state(provider_id, &document, &shared_tracker(app)))
}

/// `webSearch:keyPool:add`.
pub fn web_search_key_pool_add(
    app: &mut App,
    provider_id: &str,
    key: &str,
    label: Option<&str>,
) -> Result<RendererState, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    let document = creds.add_pool_key(&reference, &Value::from(key), label)?;
    Ok(renderer_state(provider_id, &document, &shared_tracker(app)))
}

/// `webSearch:keyPool:remove`.
pub fn web_search_key_pool_remove(app: &mut App, provider_id: &str, entry_id: &str) -> Result<RendererState, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    let document = creds.remove_pool_key(&reference, entry_id)?;
    shared_tracker(app).clear(provider_id, Some(entry_id));
    Ok(renderer_state(provider_id, &document, &shared_tracker(app)))
}

/// `webSearch:keyPool:reorder`.
pub fn web_search_key_pool_reorder(
    app: &mut App,
    provider_id: &str,
    ordered_ids: &[String],
) -> Result<RendererState, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    let document = creds.reorder_pool(&reference, ordered_ids)?;
    Ok(renderer_state(provider_id, &document, &shared_tracker(app)))
}

/// `webSearch:keyPool:setStrategy`.
pub fn web_search_key_pool_set_strategy(
    app: &mut App,
    provider_id: &str,
    strategy: KeyPoolStrategy,
) -> Result<RendererState, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    let settings = resolve_settings(app)?;
    let creds = web_search_credentials(app);
    let reference = creds.reference(provider_id, settings.config(provider_id))?;
    let strategy_str = match strategy {
        KeyPoolStrategy::Ordered => "ordered",
        KeyPoolStrategy::RoundRobin => "round-robin",
    };
    let document = creds.set_pool_strategy(&reference, strategy_str)?;
    Ok(renderer_state(provider_id, &document, &shared_tracker(app)))
}

/// `webSearch:keyPool:resetCooldown`.
pub fn web_search_key_pool_reset_cooldown(
    app: &mut App,
    provider_id: &str,
    entry_id: &str,
) -> Result<RendererState, String> {
    fence(app, WebSearchRolloutMutation::SetCredential, Some(provider_id))?;
    if !aiden_web::search::key_pool::is_entry_id(entry_id) {
        return Err("Invalid Web Search key entry.".to_owned());
    }
    shared_tracker(app).clear(provider_id, Some(entry_id));
    web_search_key_pool_get(app, provider_id)
}

fn read_web_fetch_doc(app: &App) -> WebFetchSettingsDoc {
    let settings_doc = app.services.stores.settings.load().ok();
    let (read_settings, extract_settings) = aiden_tools::web::resolve_web_fetch_document(settings_doc.as_ref());
    WebFetchSettingsDoc {
        enabled: read_settings.enabled,
        extract: WebFetchExtractSettingsDoc {
            enabled: extract_settings.enabled,
            model: CLOUDFLARE_CLAIRIC_MODEL.id.to_owned(),
            account_id: extract_settings.account_id,
        },
    }
}

fn persist_web_fetch_doc(app: &mut App, doc: &WebFetchSettingsDoc) -> Result<WebFetchSnapshot, String> {
    let mut extract = Object::new();
    extract.insert("enabled", Value::Bool(doc.extract.enabled));
    extract.insert("model", Value::from(doc.extract.model.as_str()));
    if let Some(ref id) = doc.extract.account_id {
        extract.insert("accountId", Value::from(id.as_str()));
    }
    let val = json!({
        "version": 1,
        "enabled": doc.enabled,
        "extract": Value::Object(extract),
    });
    write_settings_field(app, "webFetch", val)?;
    web_fetch_snapshot(app).ok_or_else(|| "Web pages settings are unavailable.".to_owned())
}

/// `webSearch:pages:get`.
pub fn web_fetch_snapshot(app: &App) -> Option<WebFetchSnapshot> {
    let doc = read_web_fetch_doc(app);
    let web_search_enabled = resolve_settings(app).map(|s| s.enabled).unwrap_or(false);
    let creds = web_search_credentials(app);
    let key_count = creds
        .reference(WEB_EXTRACT_POOL_ID, None)
        .ok()
        .and_then(|r| creds.list_pool(&r).ok())
        .map(|d| d.entries.len())
        .unwrap_or(0);
    Some(WebFetchSnapshot::from_settings(doc, web_search_enabled, key_count))
}

/// `webSearch:pages:setEnabled`.
pub fn web_fetch_set_enabled(app: &mut App, enabled: bool) -> Result<WebFetchSnapshot, String> {
    let mut doc = read_web_fetch_doc(app);
    doc.enabled = enabled;
    persist_web_fetch_doc(app, &doc)
}

/// `webSearch:pages:setExtractEnabled`.
pub fn web_fetch_set_extract_enabled(app: &mut App, enabled: bool) -> Result<WebFetchSnapshot, String> {
    if enabled && !web_fetch_snapshot(app).is_some_and(|s| s.extract.ready) {
        return Err("Add the Cloudflare account ID and at least one API key before turning on extract mode.".to_owned());
    }
    let mut doc = read_web_fetch_doc(app);
    doc.extract.enabled = enabled;
    persist_web_fetch_doc(app, &doc)
}

/// `webSearch:pages:setExtractAccountId`.
pub fn web_fetch_set_extract_account_id(app: &mut App, account_id: Option<&str>) -> Result<WebFetchSnapshot, String> {
    let normalized = match account_id {
        None => None,
        Some(raw) if raw.trim().is_empty() => None,
        Some(raw) => Some(
            normalize_web_extract_account_id(raw)
                .ok_or_else(|| "An account ID is 32 letters and digits (0–9, a–f).".to_owned())?,
        ),
    };
    let mut doc = read_web_fetch_doc(app);
    doc.extract.account_id = normalized;
    persist_web_fetch_doc(app, &doc)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use super::*;
    use crate::launch::{bootstrap, launch_env, test_profile};
    use crate::providers::services::install_memory_keyring_for_test;
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_web::extract_keys::{web_search_binding, web_search_secret_id};
    use tempfile::TempDir;

    fn test_app(temp: &TempDir) -> App {
        install_memory_keyring_for_test();
        let paths = test_profile(temp.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        App::new(paths, env)
    }

    /// True when no file under `dir` contains `needle` in plaintext.
    fn profile_files_without(dir: &std::path::Path, needle: &str) -> bool {
        let mut stack = vec![dir.to_path_buf()];
        let mut files = 0;
        while let Some(next) = stack.pop() {
            for entry in std::fs::read_dir(&next).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files += 1;
                    let bytes = std::fs::read(&path).unwrap_or_default();
                    if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                        return false;
                    }
                }
            }
        }
        files > 0
    }

    #[test]
    fn desktop_web_search_credentials_write_only_to_key_store_never_settings_json() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);

        let secret = "sk-desktop-websearch-sentinel-991a";
        // A settings write first, so settings.json exists and holds `webSearch`.
        web_search_set_enabled(&mut app, true).unwrap();
        let snap = web_search_set_credential(&mut app, "brave", secret).unwrap();
        let brave = snap.providers.iter().find(|p| p.id == "brave").unwrap();
        assert_eq!(brave.configuration_status, ConfigurationStatus::Configured);
        assert!(brave.ready);

        // Key lives in ProviderKeyStore under the exact TS id + binding.
        let binding = web_search_binding("brave", None).unwrap();
        let stored = app
            .services
            .provider_services
            .key_store
            .get_provider_key(&web_search_secret_id("brave"), &binding)
            .map(|k| k.to_string());
        assert_eq!(stored.as_deref(), Some(secret));

        // The plaintext key is in no profile file: settings.json exists and never names it, and
        // the key store holds it encrypted.
        let settings_text = std::fs::read_to_string(app.paths.user_data.join("settings.json")).unwrap();
        assert!(settings_text.contains("\"webSearch\""));
        assert!(!settings_text.contains(secret));
        assert!(profile_files_without(temp.path(), secret));

        // A key without a known shape is masked in this app's text while it is saved.
        let plain = "poplar-walrus-eighty-bells";
        let shown = || aiden_shared::command_output::CommandOutputRedactor::redact_text(plain).contains(plain);
        web_search_set_credential(&mut app, "brave", plain).unwrap();
        assert!(!shown());

        // Removing clears the key store.
        let snap_after = web_search_remove_credential(&mut app, "brave").unwrap();
        let brave_after = snap_after.providers.iter().find(|p| p.id == "brave").unwrap();
        assert_eq!(brave_after.configuration_status, ConfigurationStatus::NeedsSetup);
        assert!(shown());
        assert!(
            app.services
                .provider_services
                .key_store
                .get_provider_key(&web_search_secret_id("brave"), &binding)
                .is_none()
        );
    }

    #[test]
    fn a_future_web_search_document_reads_closed_and_is_never_overwritten() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let future = json!({ "version": 99, "enabled": true, "somethingNew": [1, 2] });
        let raw = future.clone();
        app.services
            .stores
            .settings
            .mutate(move |document| {
                let root = document.as_object_mut().unwrap();
                if !root.get("settings").is_some_and(Value::is_object) {
                    root.insert("settings", Value::Object(Object::new()));
                }
                root.get_mut("settings").and_then(Value::as_object_mut).unwrap().insert("webSearch", raw.clone());
                Ok(())
            })
            .unwrap();

        // Settings opens on a closed projection instead of failing.
        let snap = web_search_snapshot(&app).unwrap();
        assert!(!snap.settings.enabled);

        // Changes are refused with the TS repair message and the document stays as written.
        let err = web_search_set_enabled(&mut app, true).unwrap_err();
        assert_eq!(err, UNSUPPORTED_WEB_SEARCH_DOCUMENT);
        let stored = app.services.stores.settings.load().unwrap();
        assert_eq!(stored.get("settings").and_then(|s| s.get("webSearch")), Some(&future));
    }

    #[test]
    fn desktop_key_pool_add_reorder_strategy_and_remove_go_through_credential_core() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);

        let s1 = web_search_key_pool_add(&mut app, "tavily", "tvly-key-one", Some("Primary")).unwrap();
        assert_eq!(s1.entries.len(), 1);
        assert_eq!(s1.entries[0].label, "Primary");

        let s2 = web_search_key_pool_add(&mut app, "tavily", "tvly-key-two", Some("Backup")).unwrap();
        assert_eq!(s2.entries.len(), 2);

        let reversed = vec![s2.entries[1].id.clone(), s2.entries[0].id.clone()];
        let s3 = web_search_key_pool_reorder(&mut app, "tavily", &reversed).unwrap();
        assert_eq!(s3.entries[0].label, "Backup");

        let s4 = web_search_key_pool_set_strategy(&mut app, "tavily", KeyPoolStrategy::RoundRobin).unwrap();
        assert_eq!(s4.strategy, KeyPoolStrategy::RoundRobin);

        let s5 = web_search_key_pool_remove(&mut app, "tavily", &s3.entries[0].id).unwrap();
        assert_eq!(s5.entries.len(), 1);
        assert_eq!(s5.entries[0].label, "Primary");
    }

    fn test_app_with_env(temp: &TempDir, env: EnvSnapshot) -> App {
        install_memory_keyring_for_test();
        let paths = test_profile(temp.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        App::new(paths, launch_env(&env, Platform::MacOs, (1280.0, 800.0)))
    }

    fn save_openai_key(app: &App, key: &str) {
        let credential = match json!({ "type": "api_key", "key": key }) {
            Value::Object(object) => object,
            _ => unreachable!(),
        };
        app.services
            .provider_services
            .pi_credentials
            .modify("openai", Box::new(move |_| Ok(Some(credential))), None)
            .unwrap();
    }

    #[test]
    fn consenting_to_reuse_an_openai_sign_in_makes_openai_web_search_ready_and_revoke_keeps_the_key() {
        let temp = TempDir::new().unwrap();
        let mut app = test_app(&temp);
        let secret = "sk-existing-auth-sentinel-7c1d";

        // Nothing stored: OpenAI is offered but unavailable, and the status is not consented.
        let before = web_search_snapshot(&app).unwrap();
        assert_eq!(before.existing_auth.status.state, "not-consented");
        let openai = before.existing_auth.options.iter().find(|o| o.source_provider_id == "openai").unwrap();
        assert!(!openai.available);
        assert_eq!(
            before.providers.iter().find(|p| p.id == "openai").unwrap().configuration_status,
            ConfigurationStatus::NeedsSetup
        );

        save_openai_key(&app, secret);
        let offered = web_search_snapshot(&app).unwrap();
        let openai = offered.existing_auth.options.iter().find(|o| o.source_provider_id == "openai").unwrap();
        assert!(openai.available);
        let model = openai.models.first().expect("a catalog model that speaks the Responses API").id.clone();
        // Codex sign-in is listed but never offered.
        assert!(offered.existing_auth.options.iter().any(|o| o.source_provider_id == "openai-codex" && !o.available));

        let consented = web_search_consent_existing_auth(&mut app, "openai", &model).unwrap();
        assert_eq!(consented.existing_auth.status.state, "ready");
        assert!(consented.existing_auth.status.configured);
        assert_eq!(consented.existing_auth.status.source_provider_id.as_deref(), Some("openai"));
        assert_eq!(consented.existing_auth.status.model_id.as_deref(), Some(model.as_str()));
        let view = consented.providers.iter().find(|p| p.id == "openai").unwrap();
        assert_eq!(view.configuration_status, ConfigurationStatus::Configured);
        assert!(view.ready);
        assert_eq!(view.configured_credential_modes, vec![CredentialMode::ExistingProviderAuth]);
        // Consent never touches the route or the global switch.
        assert_eq!(consented.settings, before.settings);

        // The binding is owner-only and records identity, never the key.
        let file =
            app.paths.user_data.join(crate::hosts::web_search_existing_auth::WEB_SEARCH_EXISTING_AUTH_BINDINGS_FILE);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains(secret));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // The turn path resolves the exact OpenAI Responses identity from the same service.
        let resolved = app.services.web_tools.existing_auth().unwrap().resolve().unwrap();
        let adapter = crate::hosts::web_search_existing_auth::adapter_auth(resolved);
        assert_eq!(adapter.credential, secret);
        assert_eq!(adapter.model_id, model);
        assert_eq!(adapter.target_provider_id, "openai");
        assert_eq!(adapter.model_api, "openai-responses");
        assert_eq!(adapter.endpoint, aiden_web::search::existing_auth::ExistingAuthEndpoint::OpenAi.as_str());
        assert_eq!(
            adapter.headers.iter().find(|(name, _)| name == "Authorization").map(|(_, v)| v.as_str()),
            Some(format!("Bearer {secret}").as_str())
        );

        let revoked = web_search_revoke_existing_auth(&mut app).unwrap();
        assert_eq!(revoked.existing_auth.status.state, "not-consented");
        assert_eq!(
            revoked.providers.iter().find(|p| p.id == "openai").unwrap().configuration_status,
            ConfigurationStatus::NeedsSetup
        );
        // Revoke removes only the Web Search binding; the model credential stays.
        let still = app.services.provider_services.pi_credentials.read("openai", None).unwrap().unwrap();
        assert_eq!(still.get("key").and_then(Value::as_str), Some(secret));
    }

    #[test]
    fn a_rolled_back_provider_zoo_shows_only_exa_and_fences_every_other_mutation() {
        let temp = TempDir::new().unwrap();
        let mut app =
            test_app_with_env(&temp, EnvSnapshot::from_pairs([("AIDEN_WEB_SEARCH_PROVIDER_ZOO_ENABLED", " 0 ")]));
        let fenced = aiden_web::search::rollout::ROLLBACK_FENCE_MESSAGE;

        let snapshot = web_search_snapshot(&app).unwrap();
        assert_eq!(snapshot.providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["exa"]);
        assert!(matches!(&snapshot.selection, Selection::Fixed { provider_id, .. } if provider_id == "exa"));

        assert_eq!(web_search_consent_existing_auth(&mut app, "openai", "gpt-5").unwrap_err(), fenced);
        assert_eq!(web_search_revoke_existing_auth(&mut app).unwrap_err(), fenced);
        assert_eq!(web_search_set_credential(&mut app, "brave", "k").unwrap_err(), fenced);
        assert_eq!(web_search_key_pool_add(&mut app, "brave", "k", None).unwrap_err(), fenced);
        assert_eq!(
            web_search_set_selection(
                &mut app,
                &Selection::Fixed { provider_id: "brave".into(), credential_mode: CredentialMode::ApiKey }
            )
            .unwrap_err(),
            fenced
        );
        assert_eq!(web_search_set_automatic_route(&mut app, &[]).unwrap_err(), fenced);
        assert_eq!(
            web_search_set_provider_config(&mut app, "searxng", &ProviderConfig::default()).unwrap_err(),
            fenced
        );
        // The global switch and Exa's credential stay changeable.
        web_search_set_enabled(&mut app, false).unwrap();
        web_search_set_credential(&mut app, "exa", "exa-key-rollback").unwrap();
    }
}
