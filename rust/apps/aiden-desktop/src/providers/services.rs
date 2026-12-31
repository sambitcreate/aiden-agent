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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bots::runtime_inventory_lease::BotRuntimeInventoryMutation;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, IdSource, Platform};
use aiden_json::Value;
use aiden_pi_ai::env_api_keys::{AmbientSignIn, ambient_sign_in, credential_api_key};
use aiden_provider_prefs::types::Provider;
use aiden_providers::bundled_catalog::{preload_shipped_catalog, shipped_catalog_if_ready};
use aiden_providers::catalog_service::{
    CatalogInventory, ModelsCatalogReader, ProviderCatalogDependencies, ProviderCatalogService,
};
use aiden_providers::concentrate_provider::{
    CONCENTRATE_API_KEY_ENV, CONCENTRATE_PROVIDER_ID, register_aiden_builtin_providers,
};
use aiden_providers::http::{HttpFetch, UreqFetch};
use aiden_providers::model_info::ModelCatalogReader;
use aiden_providers::models_dev::{
    DataStoreModelsDevCacheStore, MODELS_DEV_REFRESH_TIMEOUT_MS, ModelsDevCacheRuntime,
    fetch_models_dev_catalog_with_deadline, models_dev_cache_store,
};
use aiden_providers::oauth::ProviderOAuth;
use aiden_providers::pi_catalog_refresh::{
    AccountCatalogProvider, PiModelsRegistry, project_pi_catalog_refresh_errors,
};
use aiden_providers::pi_models_store::{OwnedPiModelsStore, PiModelsBackingStore, ProviderStoreFactory};
use aiden_providers::pi_registry_hydration::{PiCatalogRefresher, PiCatalogRefresherDeps};
use aiden_providers::pi_remote_catalog::{
    ApiKeyAuth, AuthConfig, AuthContext, CatalogProvider, PiRemoteCatalog, PiRemoteCatalogOptions,
    additional_aiden_pi_apis,
};
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, builtin_provider_records, registered_builtin_provider};
use aiden_providers::provider_login_identity::ProviderLoginDeviceId;
use aiden_providers::retired_model_scoring::{
    RETIRED_DESKTOP_MODEL_SCORING, RetiredCredentials, remove_file_forcefully, remove_retired_model_scoring_data,
    remove_retired_telegram_data,
};
use aiden_providers::sign_ins::SignIns;
use aiden_secrets::pi_store::{EncryptedPiCredentialStore, PiStoreOptions};
use aiden_secrets::provider_credential_rotation::ProviderCredentialRotation;
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_secrets::stored_secrets::remember_stored_secrets;
use aiden_secrets::{ElectronSafeStorage, LinuxBackend, SafeStorageNames, SecureStorage, system_keyring};
use zeroize::Zeroizing;

use crate::app::{AppPaths, LaunchEnv, UiEvent, UiSender};
use crate::bots::inventory_changes::BotInventoryChanges;
use crate::providers::account_auth::{AccountAuth, RequestKey};
use crate::providers::analytics::ConsentHandle;
use crate::providers::sign_in::{BuiltinAccounts, account_sign_ins};
use crate::turns::generation::{ProviderBook, RedirectFetch};

/// In-flight interactive Google sign-in session for Antigravity.
pub struct AntigravityAuthSession {
    pub cancel: tokio_util::sync::CancellationToken,
    pub manual_code_tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<String>>>,
}

/// The provider services one app run owns.
#[derive(Clone)]
pub struct ProviderServices {
    /// `provider-keys.json` (custom connections' bound keys) through Electron's `safeStorage`.
    pub key_store: Arc<ProviderKeyStore>,
    /// The journaled custom-provider save/remove queue (`provider-credential-rotation.ts`).
    pub credential_rotation: Arc<ProviderCredentialRotation>,
    /// `pi-provider-credentials.json`: Pi's credentials for the built-in providers.
    pub pi_credentials: EncryptedPiCredentialStore,
    /// Pi's model registry (`providerRegistry.models`), shared with the catalog refresher.
    pub pi_models: PiModelsRegistry,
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
    /// Display-only model facts: the device cache over the list that ships with the app.
    pub reader: Arc<ModelsCatalogReader>,
    /// The pinned pi.dev collection and its launch + hourly stale-only refresher.
    pub refresher: Arc<PiCatalogRefresher>,
    /// How far the keys of versions before Pi's credential store are moved into it.
    pub legacy_keys: Arc<super::legacy_keys::LegacyKeyMove>,
    /// Usage-data consent (`settings.json` root `analytics`).
    pub consent: ConsentHandle,
    /// The app's one portable credential snapshot (`portable-credential-snapshot.ts`): provider
    /// saves and removals run through its `mutate_and_sync` like TS
    /// `saveProviderWithCredentialRotation` / `removeProviderWithCredentialCleanup`. Its listener is
    /// installed by [`crate::credential_snapshot::install`].
    pub credential_snapshot: Arc<aiden_config::credential_snapshot::PortableCredentialSnapshot>,
    /// Managed ACP agent harness service for Google Antigravity (`main/services/acp/antigravity.ts`).
    pub antigravity: Arc<aiden_acp::antigravity::AntigravityService>,
    /// Pi provider wrapper backed by `antigravity` (`createAcpHarnessProvider`).
    pub antigravity_provider: Arc<aiden_acp::provider::AcpHarnessProvider>,
    /// Google Antigravity's persisted discovered catalog (Pi `models.json` entry
    /// `google-antigravity`, written by `refreshModels`' `publish({ persist })`).
    pub antigravity_models: Arc<dyn aiden_providers::pi_models_store::ProviderCatalogStore>,
    /// Active interactive Google sign-in session (cancel + manual callback fallback).
    pub antigravity_auth: Arc<std::sync::Mutex<Option<Arc<AntigravityAuthSession>>>>,
    /// Isolated per-chat scratch directories for folderless ACP turns (`scratch-directory.ts`).
    pub acp_scratch: Arc<aiden_acp::scratch_directory::AcpScratchDirectories>,
    /// Signing in to a provider's account, one at a time.
    pub sign_in: Arc<SignIns>,
    /// The built-in providers' stored account sign-ins, as requests use them.
    pub account_auth: AccountAuth,
    /// The ChatGPT / Codex sign-in and service. `None` only when Pi has no Codex provider.
    pub codex: Option<Arc<crate::providers::codex::DesktopCodex>>,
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
        Some(name @ ("Aiden Agent" | "Aiden Agent Dev" | crate::launch::trial::TRIAL_APP_NAME)) => name.to_owned(),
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
    // The app's own unit tests never reach this computer's keychain.
    #[cfg(test)]
    install_memory_keyring_for_test();
    let session_bus = if platform == Platform::Linux { aiden_secrets::linux_session_bus_address(env) } else { None };
    let keyring = system_keyring(platform, session_bus);
    let linux_backend = LinuxBackend::select(env, env.get(crate::launch::PASSWORD_STORE_VALUE));
    let cipher = ElectronSafeStorage::new(platform, linux_backend, SafeStorageNames::new(app_name), keyring)
        .with_item_creation(true);
    SecureStorage::new(platform, Arc::new(cipher))
}

/// `pi-credential-store.ts`' production store over `secure`. `fence_bots` runs around each changed
/// sign-in, which ends the Bot replies that use it.
pub fn pi_credential_store(
    user_data: &std::path::Path,
    secure: SecureStorage,
    fence_bots: Arc<dyn Fn() + Send + Sync>,
) -> EncryptedPiCredentialStore {
    EncryptedPiCredentialStore::new(PiStoreOptions::production(
        user_data.to_path_buf(),
        Arc::new(secure),
        fence_bots,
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

/// The pi.dev refresher's credential view: Pi's own store, exactly as `provider-registry.ts` hands
/// `this.credentials` to `refreshPiCatalogs`. `modify` runs under the store's per-provider lock,
/// so an OAuth rotation and its write are one critical section (Pi `refreshStoredOAuthCredential`).
use aiden_providers::pi_auth::EncryptedPiCredentials as PiCredentials;

fn api_key_credential(key: Option<&str>) -> aiden_json::Value {
    key.map_or_else(
        || aiden_json::json!({ "type": "api_key" }),
        |key| aiden_json::json!({ "type": "api_key", "key": key }),
    )
}

/// What `env` sets a built-in provider up with: a key, or AWS or Google Cloud credentials that have
/// none. A key that was read is masked in command output, errors and logs, like a stored one.
fn read_env_sign_in(provider_id: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<AmbientSignIn> {
    let found = if provider_id == CONCENTRATE_PROVIDER_ID {
        AmbientSignIn { key: Some(env(CONCENTRATE_API_KEY_ENV).filter(|key| !key.is_empty())?) }
    } else {
        ambient_sign_in(provider_id, env, &|path| path.exists())?
    };
    if let Some(key) = &found.key {
        remember_stored_secrets(Path::new("environment"), provider_id, key, [key]);
    }
    Some(found)
}

/// Pi's `auth.apiKey` for a built-in provider: the stored credential's key, else the first of
/// Pi's environment variables for it (`envApiKeyAuth`, `getApiKeyEnvVars`); and its `auth.oauth`,
/// which refreshes and uses a stored account sign-in.
fn provider_auth(provider_id: &str, env: &EnvSnapshot, sign_ins: &ProviderOAuth) -> Option<AuthConfig> {
    let api_key = registered_builtin_provider(provider_id)?.api_key_name.map(|name| {
        let env = env.clone();
        let id = provider_id.to_owned();
        ApiKeyAuth {
            name: name.to_owned(),
            resolve: Arc::new(move |context| {
                let lookup = |variable: &str| env.get(variable).map(str::to_owned).or_else(|| context.env(variable));
                Ok(read_env_sign_in(&id, &lookup).map(|found| {
                    let credential = api_key_credential(found.key.as_deref());
                    (found.key.unwrap_or_default(), credential)
                }))
            }),
        }
    });
    let oauth = sign_ins.auth(provider_id);
    (api_key.is_some() || oauth.is_some()).then_some(AuthConfig { api_key, oauth })
}

/// The pinned pi.dev collection: every built-in provider (Codex has its own sign-in
/// UI), each wrapped in the credential-free pi.dev overlay except Radius, whose account catalog
/// provider is its own refresh policy.
pub fn pi_registry(clock: Arc<dyn Clock>, env: &EnvSnapshot, sign_ins: &ProviderOAuth) -> PiModelsRegistry {
    let registry = PiModelsRegistry::new();
    for id in aiden_pi_ai::catalog::builtin_provider_ids() {
        if id == OPENAI_CODEX_PROVIDER_ID {
            continue;
        }
        let provider: Arc<dyn CatalogProvider> = if id == "radius" {
            let gateway = sign_ins.clone();
            let mut provider =
                AccountCatalogProvider::pinned(id).with_discovery(move |context| gateway.radius_models(context));
            if let Some(auth) = provider_auth(id, env, sign_ins) {
                provider = provider.with_auth(auth);
            }
            Arc::new(provider)
        } else {
            let mut provider = aiden_providers::pi_remote_catalog::StaticProvider::pinned(id);
            if let Some(auth) = provider_auth(id, env, sign_ins) {
                provider = provider.with_auth(auth);
            }
            Arc::new(PiRemoteCatalog::wrap(
                Arc::new(provider),
                PiRemoteCatalogOptions {
                    fetch: Some(sign_ins.http.clone()),
                    clock: Some(clock.clone()),
                    supported_apis: additional_aiden_pi_apis(id).into_iter().map(str::to_owned).collect(),
                    ..PiRemoteCatalogOptions::default()
                },
            ))
        };
        registry.set_provider(provider);
    }
    register_aiden_builtin_providers(&registry, sign_ins.http.clone(), env);
    registry
}

/// The built-in providers' account sign-ins (`provider.auth.oauth`). This installation's
/// `provider-login-device-id` is only read, or made, when a sign-in asks for it.
fn provider_oauth(paths: &AppPaths, env: &LaunchEnv, snapshot: &EnvSnapshot) -> ProviderOAuth {
    let file = paths.user_data.join("provider-login-device-id");
    let device = ProviderLoginDeviceId::new(move || file.clone());
    let mut oauth = ProviderOAuth::new(snapshot, Arc::new(move || device.get()));
    oauth.http = Arc::new(RedirectFetch { inner: UreqFetch, redirect: env.redirect.clone() });
    oauth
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
        bot_inventory: &BotInventoryChanges,
    ) -> Self {
        let fence_bots = bot_inventory.hook(BotRuntimeInventoryMutation::ProviderCredential);
        let snapshot = crate::providers::launch_snapshot(env);
        let secure = secure_storage(&safe_storage_app_name(&paths.user_data), env.platform, &snapshot);
        let key_store = Arc::new(
            ProviderKeyStore::new(paths.user_data.clone(), secure.clone()).with_publish_hook(Arc::clone(&fence_bots)),
        );
        let pi_credentials = pi_credential_store(&paths.user_data, secure, Arc::clone(&fence_bots));
        let models_dev =
            models_dev_runtime(&paths.user_data, &env.version, env.clock.clone(), env.ids.clone(), Arc::new(UreqFetch));
        let catalog_reader = Arc::new(ModelsCatalogReader::new(
            // The window reads this too, so it never waits for the file.
            || shipped_catalog_if_ready().unwrap_or_default(),
            Some(Arc::clone(&models_dev)),
            Arc::new(|message: &str, error: &str| eprintln!("{message}: {error}")),
        ));
        let list_ui = ui.clone();
        preload_shipped_catalog(move || {
            list_ui.send(UiEvent::Providers(crate::providers::Event::ModelListRead));
        });
        let oauth = provider_oauth(paths, env, &snapshot);
        let registry = pi_registry(env.clock.clone(), &snapshot, &oauth);
        let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(PiModelsBackingStore::production(
            aiden_providers::pi_models_store::user_data_root(paths.user_data.clone()),
        ))));
        let factory: ProviderStoreFactory = {
            let owned = Arc::clone(&owned);
            Arc::new(move |id: &str| owned.provider_store(id))
        };
        let listener_ui = ui.clone();
        let codex_ui = ui.clone();
        let harness_ui = ui;
        let pi_models = registry.clone();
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
            is_builtin_provider: Box::new(is_builtin),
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
        let antigravity = Arc::new(aiden_acp::antigravity::AntigravityService::new(
            paths.user_data.join("acp").join("antigravity"),
            env.program_env(),
            None,
        ));
        let antigravity_provider = antigravity.create_provider();
        providers.attach_antigravity(Arc::clone(&antigravity_provider));
        providers.attach_registry(pi_models.clone());
        let account_auth = AccountAuth::new(
            pi_models.clone(),
            PiCredentials(pi_credentials.clone()),
            AuthContext::from_env(snapshot.clone()),
            Arc::clone(&refresher),
        );
        providers.attach_account_auth(account_auth.clone());
        let mut codex_oauth = aiden_providers::codex_oauth::CodexOAuth::new(&snapshot);
        if let Some(redirect) = &env.redirect {
            let endpoints = &mut codex_oauth.endpoints;
            for url in [&mut endpoints.token, &mut endpoints.device_user_code, &mut endpoints.device_token] {
                *url = redirect.apply(url);
            }
        }
        let opener = env.opener.clone();
        let open_external = Arc::new(move |url: &str| {
            use aiden_providers::auth_flow::AuthFailure;
            let url = crate::links::parse_external(url)
                .ok_or_else(|| AuthFailure::new("Aiden only opens web and email links."))?;
            opener.open(aiden_core::OpenRequest::Url(url)).map_err(AuthFailure::new)
        });
        let codex_service = crate::providers::codex::service(
            Arc::new(PiCredentials(pi_credentials.clone())),
            &codex_oauth,
            env.clock.clone(),
            snapshot.clone(),
            fence_bots,
            codex_ui.clone(),
        )
        .map_err(|error| eprintln!("aiden: ChatGPT / Codex is unavailable: {error}"))
        .ok();
        let codex_backend =
            codex_service.clone().map(|service| Arc::new(crate::providers::codex::Backend::new(service, codex_oauth)));
        let sign_in = account_sign_ins(
            BuiltinAccounts {
                oauth,
                credentials: pi_credentials.clone(),
                refresher: Arc::clone(&refresher),
                ids: env.ids.clone(),
            },
            codex_backend,
            open_external,
        );
        let codex = codex_service
            .map(|service| crate::providers::codex::DesktopCodex::new(service, Arc::clone(&sign_in), codex_ui));
        if let Some(codex) = &codex {
            providers.attach_codex(Arc::clone(codex));
        }
        // `registerDesktopHarnessProviders`: the harness is a Pi provider like every built-in, so
        // checkAuth, hydration, the post-sign-in refresh and "Update model catalogs" reach it.
        if crate::providers::antigravity_enabled(snapshot.get("AIDEN_DISABLE_ANTIGRAVITY")) {
            pi_models.set_provider(Arc::new(aiden_acp::provider::AcpCatalogProvider::new(Arc::clone(
                &antigravity_provider,
            ))));
        }
        // Launch refresh (`refreshModels` with `stored`, offline): restore the catalog the last
        // discovery persisted, so a signed-in model stays selectable after a relaunch.
        let antigravity_models = factory(aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID);
        if let Ok(Some(stored)) = antigravity_models.read() {
            antigravity_provider.restore_stored(&stored.models);
        }
        let antigravity_auth = Arc::new(std::sync::Mutex::new(None));
        {
            let ag_weak = Arc::downgrade(&antigravity);
            let ui_sender = harness_ui;
            antigravity.on_change(move || {
                if let Some(ag) = ag_weak.upgrade() {
                    ui_sender.send(UiEvent::Providers(crate::providers::Event::HarnessChanged(Box::new(
                        ag.current_status(),
                    ))));
                }
            });
        }
        let scratch_root = paths.user_data.join("acp-scratch");
        let acp_scratch = Arc::new(aiden_acp::scratch_directory::AcpScratchDirectories::new(
            move || scratch_root.clone(),
            None,
            None,
        ));
        Self {
            key_store,
            credential_rotation: Arc::new(ProviderCredentialRotation::new()),
            legacy_keys: Arc::default(),
            pi_credentials,
            pi_models,
            ids: env.ids.clone(),
            stores: stores.clone(),
            providers,
            env: snapshot.clone(),
            catalog,
            reader: catalog_reader,
            refresher,
            consent: ConsentHandle {
                stores,
                env: snapshot,
                clock: env.clock.clone(),
                version: env.version.clone(),
                analytics: None,
            },
            credential_snapshot: Arc::new(aiden_config::credential_snapshot::PortableCredentialSnapshot::new()),
            antigravity,
            antigravity_provider,
            antigravity_models,
            antigravity_auth,
            acp_scratch,
            sign_in,
            account_auth,
            codex,
        }
    }

    /// The launch + hourly pi.dev refresh (`refreshBuiltinCatalogs(undefined, false)`), started
    /// once from `App::start`.
    pub fn start_launch_refresh(&self) {
        self.refresher.start_background();
    }

    /// `cleanUpRetiredData`: delete what the retired model scoring and Telegram integrations
    /// stored. Local, off the UI thread, and quiet: a miss is logged and retried next launch.
    pub fn clean_up_retired_model_scoring(&self, user_data: PathBuf) {
        let credentials = self.pi_credentials.clone();
        let key_store = Arc::clone(&self.key_store);
        std::thread::spawn(move || Self::remove_retired_data(&user_data, credentials, key_store));
    }

    /// The clean-up itself, on the calling thread (onboarding reset runs it before the restart).
    pub fn remove_retired_data(
        user_data: &std::path::Path,
        credentials: EncryptedPiCredentialStore,
        key_store: Arc<ProviderKeyStore>,
    ) {
        struct Credentials(EncryptedPiCredentialStore);
        impl RetiredCredentials for Credentials {
            fn has(&self, id: &str) -> Result<bool, String> {
                let stored = self.0.list(None).map_err(|error| error.to_string())?;
                Ok(stored.iter().any(|entry| entry.provider_id == id))
            }
            fn delete(&self, id: &str) -> Result<(), String> {
                self.0.delete(id, None).map_err(|error| error.to_string())
            }
        }
        let on_failure = |item: &str, _error: &str| {
            eprintln!("aiden: could not remove {item}; it will be retried next launch.");
        };
        remove_retired_model_scoring_data(
            user_data,
            &RETIRED_DESKTOP_MODEL_SCORING,
            &Credentials(credentials),
            &remove_file_forcefully,
            &on_failure,
        );
        remove_retired_telegram_data(
            user_data,
            &|| key_store.delete_key_family("telegram").map_err(|error| error.to_string()),
            &on_failure,
        );
    }

    /// `hasKey`: a custom connection's key for its exact connection; for a built-in, Pi's
    /// `checkAuth` (a stored credential or Pi's environment API key).
    pub fn has_stored_key(&self, provider: &Provider) -> bool {
        if provider.id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
            return self.antigravity.has_sign_in();
        }
        if is_builtin(&provider.id) {
            // An unreadable store is no credential, and leaves the environment's key unused.
            let stored = self.account_auth.stored(&provider.id);
            return stored.is_ok_and(|stored| stored || self.env_signed_in(&provider.id));
        }
        self.key_store.load(&provider_connection(provider)).is_some()
    }

    /// `canLogout`: Pi's store holds a credential for built-in `provider_id` (metadata only; no
    /// decryption, so listing never prompts for the Keychain).
    pub fn has_pi_credential(&self, provider_id: &str) -> bool {
        if provider_id == aiden_acp::antigravity::ANTIGRAVITY_PROVIDER_ID {
            return self.antigravity.has_sign_in();
        }
        self.account_auth.stored(provider_id) == Ok(true)
    }

    /// Whether the launch environment sets built-in `provider_id` up, with a key or without one.
    pub fn env_signed_in(&self, provider_id: &str) -> bool {
        read_env_sign_in(provider_id, &|name| self.env.get(name).map(str::to_owned)).is_some()
    }

    /// The API key a turn authenticates with: a built-in's stored Pi `api_key` credential, or Pi's
    /// environment key when nothing is stored; a custom connection's key only for its exact
    /// connection. An account sign-in has no key: [`AccountAuth::resolve`] is what uses it. Neither
    /// have AWS and Google Cloud credentials: [`AccountAuth::request_env`] says where they are.
    ///
    /// # Errors
    /// The stored credential could not be read. The environment's key never takes its place.
    pub fn stored_key(&self, provider: &Provider) -> Result<Option<Zeroizing<String>>, String> {
        if !is_builtin(&provider.id) {
            return Ok(self.key_store.load(&provider_connection(provider)));
        }
        let env = |name: &str| self.env.get(name).map(str::to_owned);
        let Some(credential) = self.account_auth.credential(&provider.id)? else {
            return Ok(read_env_sign_in(&provider.id, &env).and_then(|found| found.key).map(Zeroizing::new));
        };
        let key = (credential.get("type").and_then(Value::as_str) == Some("api_key"))
            .then(|| credential_api_key(&provider.id, &credential, &env))
            .flatten();
        Ok(key.map(Zeroizing::new))
    }

    /// `getBuiltinRequestAuth(providerId)`'s key for a request outside chats, such as voice input: the
    /// account sign-in's token or the API key. `None` when the provider is not set up. Finding out
    /// contacts nobody; calling the key may refresh the sign-in.
    ///
    /// # Errors
    /// The stored credential could not be read.
    pub fn request_key(&self, provider: &Provider) -> Result<Option<RequestKey>, String> {
        if is_builtin(&provider.id) && self.account_auth.signed_in(&provider.id)? {
            let (accounts, id) = (self.account_auth.clone(), provider.id.clone());
            return Ok(Some(Arc::new(move |cancelled: &(dyn Fn() -> bool + Sync)| {
                accounts
                    .resolve(&id, cancelled)?
                    .and_then(|auth| auth.api_key)
                    .ok_or_else(|| format!("Provider is not configured: {id}"))
            })));
        }
        let key = self.stored_key(provider)?.filter(|key| !key.trim().is_empty());
        Ok(key.map(|key| Arc::new(move |_: &(dyn Fn() -> bool + Sync)| Ok(key.to_string())) as RequestKey))
    }

    /// [`Self::request_key`] for a request that is about to be made: a credential that cannot be
    /// read fails the request instead of looking like a provider that is not set up.
    pub fn request_key_for(&self, provider_id: &str) -> Option<RequestKey> {
        let provider = self.providers.get(provider_id)?;
        self.request_key(&provider)
            .unwrap_or_else(|error| Some(Arc::new(move |_: &(dyn Fn() -> bool + Sync)| Err(error.clone()))))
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

/// The generation runtime's key source: a built-in's stored Pi credential, else Pi's environment
/// key from the launch snapshot; a custom connection's key only for its exact connection.
pub fn credential_source(services: ProviderServices) -> crate::turns::generation::KeySource {
    Arc::new(move |provider_id: &str| {
        let Some(provider) = services.providers.get(provider_id) else { return Ok(None) };
        Ok(services.stored_key(&provider)?.map(|key| key.to_string()))
    })
}

/// Whether `provider_id` is a Pi-owned built-in provider.
pub fn is_builtin(provider_id: &str) -> bool {
    registered_builtin_provider(provider_id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_environment_key_without_a_known_shape_is_masked_once_it_was_read() {
        let plain = "cedar-heron-forty-kettles";
        let shown = || aiden_shared::command_output::redact_command_output_line(plain).contains(plain);
        assert!(shown());
        let env = |name: &str| (name == "OPENAI_API_KEY").then(|| plain.to_owned());
        assert_eq!(read_env_sign_in("anthropic", &env).map(|found| found.key), None);
        assert!(shown());
        assert_eq!(read_env_sign_in("openai", &env).and_then(|found| found.key).as_deref(), Some(plain));
        assert!(!shown());
    }

    /// That a refresh ends nothing is tested where it is decided, in `aiden-secrets`.
    #[test]
    fn signing_in_with_another_account_ends_what_bots_were_allowed_with_the_first() {
        install_memory_keyring_for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let secure = secure_storage("Aiden Agent", Platform::MacOs, &EnvSnapshot::empty());
        let changes = BotInventoryChanges::default();
        let leases = Arc::new(aiden_bots::runtime_inventory_lease::BotRuntimeInventoryLeaseRegistry::new());
        changes.follow(&leases);
        let store =
            pi_credential_store(tmp.path(), secure, changes.hook(BotRuntimeInventoryMutation::ProviderCredential));
        let sign_in = |access: &str| {
            let account = aiden_json::json!({ "type": "oauth", "access": access, "refresh": "r", "expires": 1 });
            let account = account.as_object().cloned().expect("an object");
            let account = aiden_secrets::pi_store::pi_credential_with_fresh_grant(&account, &aiden_core::RandomIds);
            store.modify("anthropic", Box::new(move |_| Ok(Some(account))), None).expect("stored");
        };
        sign_in("first");
        let lease = leases.acquire();
        sign_in("second");
        assert!(lease.assert_current().is_err());
        lease.release();
    }

    #[test]
    fn remove_retired_data_deletes_saved_telegram_tokens_and_state_while_keeping_chats_and_other_keys() {
        install_memory_keyring_for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let user_data = tmp.path();
        let env = EnvSnapshot::empty();
        let key_store =
            Arc::new(ProviderKeyStore::new(user_data, secure_storage("Aiden Agent", Platform::MacOs, &env)));
        let pi_credentials =
            pi_credential_store(user_data, secure_storage("Aiden Agent", Platform::MacOs, &env), Arc::new(|| {}));

        key_store.set_key("custom:keep", "sk-keep").expect("save kept provider key");
        key_store.set_key("telegram", "123:default-bot").expect("save default telegram token");
        key_store.set_key("telegram:work", "456:work-bot").expect("save work telegram token");

        std::fs::write(user_data.join("telegram-threads.json"), "{}").expect("telegram-threads.json");
        std::fs::write(user_data.join("telegram-bot-bindings.json"), "{}").expect("telegram-bot-bindings.json");
        std::fs::write(user_data.join("telegram-runtime-work.json"), "{}").expect("telegram-runtime");
        std::fs::create_dir_all(user_data.join("telegram-bot-outbox")).expect("outbox");
        std::fs::write(user_data.join("telegram-bot-outbox/item.json"), "{}").expect("outbox item");
        std::fs::create_dir_all(user_data.join("telegram-owners")).expect("owners");
        std::fs::create_dir_all(user_data.join("telegram-inbox")).expect("inbox");
        std::fs::create_dir_all(user_data.join("chats")).expect("chats");
        std::fs::write(user_data.join("chats/telegram-42.json"), "{}").expect("telegram chat");

        ProviderServices::remove_retired_data(user_data, pi_credentials, Arc::clone(&key_store));

        assert!(!key_store.has_key("telegram"), "default telegram token removed");
        assert!(!key_store.has_key("telegram:work"), "profile telegram token removed");
        assert!(key_store.has_key("custom:keep"), "other provider keys stay");
        assert!(!user_data.join("telegram-threads.json").exists());
        assert!(!user_data.join("telegram-bot-bindings.json").exists());
        assert!(!user_data.join("telegram-runtime-work.json").exists());
        assert!(!user_data.join("telegram-bot-outbox").exists());
        assert!(!user_data.join("telegram-owners").exists());
        assert!(!user_data.join("telegram-inbox").exists());
        assert!(user_data.join("chats/telegram-42.json").exists(), "saved Telegram chats stay");
    }
}
