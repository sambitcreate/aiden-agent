//! The provider services the desktop app runs on: the encrypted credential stores, the models.dev
//! cache + the manual catalog service, the pinned pi.dev model collection and its launch/hourly
//! refresher, and the usage-data consent handle.
//!
//! Credentials live where Electron keeps them, so one profile works in both apps: a built-in
//! (Pi-owned) provider's credential is Pi's `{ type: "api_key", key }` in
//! `pi-provider-credentials.json` (`provider-registry.ts` `this.credentials`), and a custom
//! connection's key is the connection-bound entry in `provider-keys.json` (`secrets.setProviderKey`).
//! Both encrypt through the same Electron-compatible `safeStorage`.
//!
//! Network policy (AGENTS.md, plan D27): the models.dev runtime is only reached from
//! [`aiden_providers::catalog_service::ProviderCatalogService::update_catalogs`], which only the
//! "Update model catalogs" click calls. The pi.dev overlay refresher is the one allowed
//! launch-time call: it hydrates offline first and refreshes only stale overlays whose auth resolves
//! (a stored credential or Pi's environment API key), so a profile with none makes no request.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, IdSource, Platform};
use aiden_json::Value;
use aiden_provider_prefs::types::Provider;
use aiden_providers::catalog::{ModelCatalog, model_catalog_loader};
use aiden_providers::catalog_service::{
    CatalogInventory, ModelsCatalogReader, ProviderCatalogDependencies, ProviderCatalogService,
};
use aiden_providers::http::{HttpFetch, UreqFetch};
use aiden_providers::model_info::ModelCatalogReader;
use aiden_providers::models_dev::{
    DataStoreModelsDevCacheStore, MODELS_DEV_REFRESH_TIMEOUT_MS, ModelsDevCacheRuntime,
    fetch_models_dev_catalog_with_deadline, models_dev_cache_store,
};
use aiden_providers::pi_catalog_refresh::{
    AccountCatalogProvider, CredentialStore, PiModelsRegistry, project_pi_catalog_refresh_errors,
};
use aiden_providers::pi_models_store::{OwnedPiModelsStore, PiModelsBackingStore, ProviderStoreFactory};
use aiden_providers::pi_registry_hydration::{PiCatalogRefresher, PiCatalogRefresherDeps};
use aiden_providers::pi_remote_catalog::{
    ApiKeyAuth, AuthConfig, AuthContext, CatalogProvider, PiError, PiRemoteCatalog, PiRemoteCatalogOptions,
    additional_aiden_pi_apis,
};
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, builtin_provider_records};
use aiden_secrets::pi_store::{EncryptedPiCredentialStore, PiStoreOptions};
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_secrets::{ElectronSafeStorage, LinuxBackend, SafeStorageNames, SecureStorage, system_keyring};
use zeroize::Zeroizing;

use crate::app::{AppPaths, LaunchEnv, UiEvent, UiSender};
use crate::providers::analytics::ConsentHandle;
use crate::turns::generation::ProviderBook;

/// The provider services one app run owns.
#[derive(Clone)]
pub struct ProviderServices {
    /// `provider-keys.json` (custom connections' bound keys) through Electron's `safeStorage`.
    pub key_store: Arc<ProviderKeyStore>,
    /// `pi-provider-credentials.json`: Pi's credentials for the built-in providers.
    pub pi_credentials: EncryptedPiCredentialStore,
    /// Fresh grant ids for explicit sign-ins (`piCredentialWithFreshGrant`).
    pub ids: Arc<dyn IdSource>,
    /// `provider-model-cache.json` and `config.json` for the provider list.
    pub stores: Arc<PortableConfigStores>,
    /// The shared provider list generation resolves models through (same book).
    pub providers: ProviderBook,
    /// The environment the app captured at launch (ambient API keys).
    pub env: EnvSnapshot,
    /// The manual models.dev cache and the offline display reader over it.
    pub catalog: Arc<ProviderCatalogService>,
    /// Display-only model facts: the device cache over the (empty in v0.1) bundled snapshot.
    pub reader: Arc<ModelsCatalogReader>,
    /// The pinned pi.dev collection and its launch + hourly stale-only refresher.
    pub refresher: Arc<PiCatalogRefresher>,
    /// Usage-data consent (`settings.json` root `analytics`).
    pub consent: ConsentHandle,
}

impl std::fmt::Debug for ProviderServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderServices").finish_non_exhaustive()
    }
}

/// The app name Electron stores the Safe Storage item under. Production userData ends in the
/// resolved profile's app name; tests use a temp `userData`, where the fixed name is harmless
/// because the process keyring is an in-memory one (COMMON.md rule 7).
pub fn safe_storage_app_name(user_data: &std::path::Path) -> String {
    match user_data.file_name().and_then(|name| name.to_str()) {
        Some(name @ ("Aiden Agent" | "Aiden Agent Dev")) => name.to_owned(),
        _ => "Aiden Agent".to_owned(),
    }
}

/// The review-W1-10 key store recipe: Electron-compatible Safe Storage over the platform keyring,
/// allowed to create the missing item the way Chromium does on first use (a machine that never ran
/// Electron can still save keys).
pub fn key_store(user_data: PathBuf, platform: Platform, env: &EnvSnapshot) -> Arc<ProviderKeyStore> {
    let secure = secure_storage(&safe_storage_app_name(&user_data), platform, env);
    Arc::new(ProviderKeyStore::new(user_data, secure))
}

/// `secureStorage`: the one Electron-compatible Safe Storage both credential files encrypt with.
pub fn secure_storage(app_name: &str, platform: Platform, env: &EnvSnapshot) -> SecureStorage {
    let keyring = system_keyring(platform);
    let linux_backend = LinuxBackend::select(env, env.get("ELECTRON_USE_PASSWORD_STORE"));
    let cipher = ElectronSafeStorage::new(platform, linux_backend, SafeStorageNames::new(app_name), keyring)
        .with_item_creation(true);
    SecureStorage::new(platform, Arc::new(cipher))
}

/// `pi-credential-store.ts`' production store over `secure`. v0.1 has no Bot runtime, so the
/// grant-change fence has nothing to invalidate.
pub fn pi_credential_store(user_data: &std::path::Path, secure: SecureStorage) -> EncryptedPiCredentialStore {
    EncryptedPiCredentialStore::new(PiStoreOptions::production(
        user_data.to_path_buf(),
        Arc::new(secure),
        Arc::new(|| {}),
        Arc::new(|error| eprintln!("Pi credentials were saved, but durability could not be confirmed: {error}")),
    ))
}

/// Tests only: every provider key store built afterwards encrypts through a process-local
/// [`aiden_secrets::MemoryKeyring`] (COMMON.md rule 7: no test touches the real OS keyring).
pub fn install_memory_keyring_for_test() {
    aiden_secrets::install_test_keyring(Arc::new(aiden_secrets::MemoryKeyring::new()));
}

/// `providerConnectionSnapshot(provider)`: the binding a saved key is released for.
pub fn provider_connection(provider: &Provider) -> ProviderConnection {
    ProviderConnection {
        id: provider.id.clone(),
        kind: provider.kind.clone(),
        base_url: provider.base_url.clone(),
        needs_key: provider.needs_key,
    }
}

/// The models.dev runtime over `<userData>/models-dev-display-cache.json`.
fn models_dev_runtime(
    user_data: &std::path::Path,
    version: &str,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    fetch: Arc<dyn HttpFetch>,
) -> Arc<ModelsDevCacheRuntime> {
    let store = DataStoreModelsDevCacheStore(models_dev_cache_store(user_data, clock.clone(), ids));
    let version = version.to_owned();
    Arc::new(ModelsDevCacheRuntime::new(
        move || version.clone(),
        Arc::new(store),
        move || fetch_models_dev_catalog_with_deadline(Arc::clone(&fetch), MODELS_DEV_REFRESH_TIMEOUT_MS),
        move || clock.now_ms(),
    ))
}

/// The v0.1 bundled models.dev snapshot: the Rust app ships none yet, so display facts come from
/// the device cache the manual refresh writes (unmatched rows otherwise).
fn bundled_catalog_loader() -> impl Fn() -> Arc<ModelCatalog> + Send + Sync {
    model_catalog_loader(|| Ok(aiden_json::Value::Object(aiden_json::Object::new())), |_| {})
}

/// The pi.dev refresher's credential view: Pi's own store, exactly as `provider-registry.ts` hands
/// `this.credentials` to `refreshPiCatalogs`.
struct PiCredentials(EncryptedPiCredentialStore);

fn pi_error(error: aiden_secrets::SecretsError) -> PiError {
    PiError::new(error.to_string())
}

impl CredentialStore for PiCredentials {
    fn read(&self, provider_id: &str) -> Result<Option<Value>, PiError> {
        Ok(self.0.read(provider_id, None).map_err(pi_error)?.map(Value::Object))
    }

    fn modify(
        &self,
        provider_id: &str,
        modify: &(dyn Fn(Option<&Value>) -> Result<Value, PiError> + Send + Sync),
    ) -> Result<Value, PiError> {
        // The store's modifier must own its state, so compute the next credential from a read and
        // commit it only while the stored credential is still that read (compare-and-set).
        for _ in 0..8 {
            let current = self.0.read(provider_id, None).map_err(pi_error)?;
            let next = modify(current.clone().map(Value::Object).as_ref())?;
            let Value::Object(next_object) = next.clone() else {
                return Err(PiError::new("A provider credential must be an object."));
            };
            let expected = current.clone();
            let stale = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = Arc::clone(&stale);
            self.0
                .modify(
                    provider_id,
                    Box::new(move |stored| {
                        if stored != expected {
                            flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            return Ok(None);
                        }
                        Ok(Some(next_object))
                    }),
                    None,
                )
                .map_err(pi_error)?;
            if !stale.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(next);
            }
        }
        Err(PiError::new("The provider credential kept changing; try again."))
    }

    fn list(&self) -> Result<Vec<(String, Value)>, PiError> {
        let infos = self.0.list(None).map_err(pi_error)?;
        let mut out = Vec::new();
        for info in infos {
            if let Some(credential) = self.0.read(&info.provider_id, None).map_err(pi_error)? {
                out.push((info.provider_id, Value::Object(credential)));
            }
        }
        Ok(out)
    }

    fn delete(&self, provider_id: &str) -> Result<(), PiError> {
        self.0.delete(provider_id, None).map_err(pi_error)
    }
}

fn api_key_credential(key: &str) -> aiden_json::Value {
    aiden_json::json!({ "type": "api_key", "key": key })
}

/// Pi's `auth.apiKey` for a built-in provider: the stored credential's key, else the first of
/// Pi's environment variables for it (`envApiKeyAuth`, `getApiKeyEnvVars`). Providers without
/// API-key auth (Codex) resolve nothing.
fn provider_auth(provider_id: &str, env: &EnvSnapshot) -> Option<AuthConfig> {
    let name = aiden_pi_ai::catalog::provider(provider_id)?.api_key_name?;
    let env = env.clone();
    let id = provider_id.to_owned();
    Some(AuthConfig {
        api_key: Some(ApiKeyAuth {
            name: name.to_owned(),
            resolve: Arc::new(move |context| {
                let lookup = |variable: &str| env.get(variable).map(str::to_owned).or_else(|| context.env(variable));
                let key = aiden_pi_ai::env_api_keys::env_api_key(&id, &lookup);
                Ok(key.map(|key| (key.clone(), api_key_credential(&key))))
            }),
        }),
        oauth: None,
    })
}

/// The pinned pi.dev collection: every built-in provider Aiden ships (Codex has its own sign-in
/// UI), each wrapped in the credential-free pi.dev overlay except Radius, whose account catalog
/// provider is its own refresh policy.
pub fn pi_registry(clock: Arc<dyn Clock>, env: &EnvSnapshot) -> PiModelsRegistry {
    let registry = PiModelsRegistry::new();
    for id in aiden_pi_ai::catalog::builtin_provider_ids() {
        if id == OPENAI_CODEX_PROVIDER_ID {
            continue;
        }
        let provider: Arc<dyn CatalogProvider> = if id == "radius" {
            let mut provider = AccountCatalogProvider::pinned(id);
            if let Some(auth) = provider_auth(id, env) {
                provider = provider.with_auth(auth);
            }
            Arc::new(provider)
        } else {
            let mut provider = aiden_providers::pi_remote_catalog::StaticProvider::pinned(id);
            if let Some(auth) = provider_auth(id, env) {
                provider = provider.with_auth(auth);
            }
            Arc::new(PiRemoteCatalog::wrap(
                Arc::new(provider),
                PiRemoteCatalogOptions {
                    clock: Some(clock.clone()),
                    supported_apis: additional_aiden_pi_apis(id).into_iter().map(str::to_owned).collect(),
                    ..PiRemoteCatalogOptions::default()
                },
            ))
        };
        registry.set_provider(provider);
    }
    registry
}

impl ProviderServices {
    /// Wire the key store, the models.dev catalog service and the pi.dev refresher for one app
    /// run. Nothing here runs in the background or touches the network.
    pub fn new(
        paths: &AppPaths,
        env: &LaunchEnv,
        stores: Arc<PortableConfigStores>,
        providers: ProviderBook,
        ui: UiSender,
    ) -> Self {
        let snapshot = crate::providers::launch_snapshot(env);
        let secure = secure_storage(&safe_storage_app_name(&paths.user_data), env.platform, &snapshot);
        let key_store = Arc::new(ProviderKeyStore::new(paths.user_data.clone(), secure.clone()));
        let pi_credentials = pi_credential_store(&paths.user_data, secure);
        let models_dev =
            models_dev_runtime(&paths.user_data, &env.version, env.clock.clone(), env.ids.clone(), Arc::new(UreqFetch));
        let catalog_reader = Arc::new(ModelsCatalogReader::new(
            bundled_catalog_loader(),
            Some(Arc::clone(&models_dev)),
            Arc::new(|message: &str, error: &str| eprintln!("{message}: {error}")),
        ));
        let registry = pi_registry(env.clock.clone(), &snapshot);
        let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(PiModelsBackingStore::production(
            aiden_providers::pi_models_store::user_data_root(paths.user_data.clone()),
        ))));
        let factory: ProviderStoreFactory = {
            let owned = Arc::clone(&owned);
            Arc::new(move |id: &str| owned.provider_store(id))
        };
        let listener_ui = ui;
        let refresher = PiCatalogRefresher::new(PiCatalogRefresherDeps {
            models: registry,
            credentials: Arc::new(PiCredentials(pi_credentials.clone())),
            provider_models_store: Arc::clone(&factory),
            auth_context: AuthContext::from_env(snapshot.clone()),
            clock: env.clock.clone(),
            interval: None,
            timeout: None,
            on_refreshed: Some(Arc::new(move |_result| {
                listener_ui.send(UiEvent::Providers(crate::providers::Event::CatalogRefreshed));
            })),
        });
        let reader_for_info = Arc::clone(&catalog_reader);
        let refresher_for_catalogs = Arc::clone(&refresher);
        let catalog = Arc::new(ProviderCatalogService::new(ProviderCatalogDependencies {
            provider_auth_owner: Box::new(|| Ok(())),
            is_builtin_provider: Box::new(|id: &str| aiden_pi_ai::catalog::provider(id).is_some()),
            refresh_provider_catalogs: Box::new(move |ids: Option<&[String]>, force: Option<bool>| {
                let result =
                    refresher_for_catalogs.refresh_builtin_catalogs(ids.map(<[String]>::to_vec), force.unwrap_or(true));
                let errors = project_pi_catalog_refresh_errors(&result.errors)
                    .into_iter()
                    .map(|error| {
                        aiden_json::json!({
                            "providerId": error.provider_id,
                            "message": error.message,
                        })
                    })
                    .collect();
                Ok(CatalogInventory {
                    providers: aiden_json::Value::Array(Vec::new()),
                    errors: aiden_json::Value::Array(errors),
                })
            }),
            models_dev,
            model_info: Box::new(move |provider_id: &str, ids: &[String]| {
                let source = builtin_provider_records(&|_| false)
                    .into_iter()
                    .find(|provider| provider.id == provider_id)
                    .unwrap_or_else(|| Provider {
                        id: provider_id.to_owned(),
                        models: ids.to_vec(),
                        ..Provider::default()
                    });
                let source = aiden_providers::catalog::CatalogProvider {
                    id: source.id,
                    kind: Some(source.kind),
                    base_url: source.base_url,
                    model_metadata: source.model_metadata,
                    deployment: source.deployment,
                };
                Ok(reader_for_info.info_many(&source, ids))
            }),
        }));
        Self {
            key_store,
            pi_credentials,
            ids: env.ids.clone(),
            stores: stores.clone(),
            providers,
            env: snapshot.clone(),
            catalog,
            reader: catalog_reader,
            refresher,
            consent: ConsentHandle { stores, env: snapshot, clock: env.clock.clone(), version: env.version.clone() },
        }
    }

    /// The launch + hourly pi.dev refresh (`refreshBuiltinCatalogs(undefined, false)`), started
    /// once from `App::start`.
    pub fn start_launch_refresh(&self) {
        self.refresher.start_background();
    }

    /// `hasKey`: a custom connection's key for its exact connection; for a built-in, Pi's
    /// `checkAuth` (a stored credential or Pi's environment API key).
    pub fn has_stored_key(&self, provider: &Provider) -> bool {
        if is_builtin(&provider.id) {
            return self.has_pi_credential(&provider.id) || self.env_api_key(&provider.id).is_some();
        }
        self.key_store.load(&provider_connection(provider)).is_some()
    }

    /// `canLogout`: Pi's store holds a credential for built-in `provider_id` (metadata only; no
    /// decryption, so listing never prompts for the Keychain).
    pub fn has_pi_credential(&self, provider_id: &str) -> bool {
        self.pi_credentials
            .list(None)
            .map(|infos| infos.iter().any(|info| info.provider_id == provider_id))
            .unwrap_or(false)
    }

    /// Pi's environment API key for built-in `provider_id` from the launch snapshot.
    pub fn env_api_key(&self, provider_id: &str) -> Option<String> {
        aiden_pi_ai::env_api_keys::env_api_key(provider_id, &|name| self.env.get(name).map(str::to_owned))
    }

    /// The API key a turn authenticates with: a built-in's stored Pi `api_key` credential, else
    /// Pi's environment key; a custom connection's key only for its exact connection.
    pub fn stored_key(&self, provider: &Provider) -> Option<Zeroizing<String>> {
        if is_builtin(&provider.id) {
            let stored = self.pi_credentials.read(&provider.id, None).ok().flatten().and_then(|credential| {
                (credential.get("type").and_then(Value::as_str) == Some("api_key"))
                    .then(|| credential.get("key").and_then(Value::as_str).map(str::to_owned))
                    .flatten()
            });
            return stored.or_else(|| self.env_api_key(&provider.id)).map(Zeroizing::new);
        }
        self.key_store.load(&provider_connection(provider))
    }

    /// Store Pi's `{ type: "api_key", key }` for built-in `provider_id`. An explicit sign-in is a
    /// new grant (`piCredentialWithFreshGrant`); onboarding validation stores the plain credential.
    pub fn store_pi_api_key(&self, provider_id: &str, key: &str, fresh_grant: bool) -> Result<(), String> {
        let key = key.trim();
        aiden_secrets::provider_keys::assert_provider_credential_length(key).map_err(|error| error.to_string())?;
        let mut credential = aiden_json::Object::new();
        credential.insert("type", Value::from("api_key"));
        credential.insert("key", Value::from(key));
        if fresh_grant {
            credential = aiden_secrets::pi_store::pi_credential_with_fresh_grant(&credential, self.ids.as_ref());
        }
        self.pi_credentials
            .modify(provider_id, Box::new(move |_| Ok(Some(credential))), None)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// `providerRegistry.validateAndStoreOnboardingApiKey`'s follow-up: refresh that provider's
    /// catalog and report the bounded warning on failure.
    pub fn refresh_after_key(&self, provider_id: &str) -> Option<String> {
        let result = self.refresher.refresh_builtin_catalogs(Some(vec![provider_id.to_owned()]), true);
        aiden_providers::pi_catalog_refresh::catalog_refresh_warning(&result.errors)
    }
}

/// Whether `provider_id` is a Pi-owned built-in provider.
pub fn is_builtin(provider_id: &str) -> bool {
    aiden_pi_ai::catalog::provider(provider_id).is_some()
}
