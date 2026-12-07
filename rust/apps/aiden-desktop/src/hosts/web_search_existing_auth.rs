//! Desktop binding for Web Search's existing-provider auth (`web-search-auth-reuse-main.ts`): the
//! owner-only `web-search-existing-auth-bindings.json` store in userData, Pi's persisted provider
//! credentials (`piCredentialStore`) and the Pi model registry (`providerRegistry.models`).
//!
//! Consent and revoke only write the binding document; the model credential is never copied.
//! Bot inventory leases (the store's publication fence in TS) arrive with Bots (plan v0.5).

use std::path::Path;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::Value;
use aiden_providers::pi_catalog_refresh::PiModelsRegistry;
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_web::search::existing_auth::{
    CatalogModel, CatalogProvider, CredentialRead, ExistingAuthBindingDocument, ExistingAuthBindingStore,
    ExistingAuthModelCatalog, ExistingAuthReuseService, StoredCredential, empty_existing_auth_binding_document,
    normalize_existing_auth_binding_document,
};

/// `WEB_SEARCH_EXISTING_AUTH_BINDINGS_FILE`.
pub const WEB_SEARCH_EXISTING_AUTH_BINDINGS_FILE: &str = "web-search-existing-auth-bindings.json";
/// `WEB_SEARCH_EXISTING_AUTH_BINDINGS_MAX_BYTES`.
pub const WEB_SEARCH_EXISTING_AUTH_BINDINGS_MAX_BYTES: u64 = 128 * 1_024;

fn normalized(value: &Value) -> Result<ExistingAuthBindingDocument, StoreError> {
    normalize_existing_auth_binding_document(value).map_err(StoreError::other)
}

/// `webSearchExistingAuthBindingStore`: userData, never portable, 0600, 128 KiB, an unreadable or
/// unsafe file is kept aside and never overwritten.
pub struct FileBindingStore(DataStore<Value>);

impl FileBindingStore {
    /// The production store under `user_data`.
    pub fn new(user_data: &Path) -> Self {
        Self(DataStore::at(
            WEB_SEARCH_EXISTING_AUTH_BINDINGS_FILE,
            empty_existing_auth_binding_document().to_value(),
            user_data.to_path_buf(),
            DataStoreOptions {
                max_bytes: Some(WEB_SEARCH_EXISTING_AUTH_BINDINGS_MAX_BYTES),
                file_mode: Some(0o600),
                try_normalize: Some(Arc::new(|value: &Value| normalized(value).map(|document| document.to_value()))),
                is_safe: Some(Arc::new(|value: &Value| normalize_existing_auth_binding_document(value).is_ok())),
                preserve_corrupt_file: true,
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                ..DataStoreOptions::default()
            },
        ))
    }
}

impl ExistingAuthBindingStore for FileBindingStore {
    fn load(&self) -> Result<ExistingAuthBindingDocument, String> {
        let value = self.0.load().map_err(|error| error.to_string())?;
        normalize_existing_auth_binding_document(&value)
    }

    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut ExistingAuthBindingDocument),
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.0
            .update(
                |draft: &mut Value| {
                    let mut document = normalized(draft)?;
                    mutation(&mut document);
                    *draft = document.to_value();
                    Ok(())
                },
                is_current,
                None,
            )
            .map_err(|error| error.to_string())
    }
}

/// `piCredentialStore.read`: an unreadable store reads as no credential (TS `catch`).
pub struct PiCredentials(pub EncryptedPiCredentialStore);

impl CredentialRead for PiCredentials {
    fn read(&self, provider_id: &str) -> Option<StoredCredential> {
        let stored = self.0.read(provider_id, None).ok().flatten()?;
        let text = |key: &str| stored.get(key).and_then(Value::as_str).map(str::to_owned);
        match stored.get("type").and_then(Value::as_str) {
            Some("api_key") => {
                let key = text("key");
                // `{ type: "api_key", env: {...} }`: a key that only resolves from the environment.
                let ambient = key.is_none() && stored.get("env").is_some();
                Some(StoredCredential::ApiKey { key, ambient })
            }
            Some("oauth") => Some(StoredCredential::OAuth {
                access: text("access"),
                refresh: text("refresh"),
                expires: stored.get("expires").and_then(Value::as_f64),
            }),
            _ => None,
        }
    }
}

/// `providerRegistry.models`: synchronous catalog metadata, never auth resolution.
pub struct PiModels(pub PiModelsRegistry);

fn catalog_model(model: aiden_pi_ai::Model) -> CatalogModel {
    CatalogModel { id: model.id, name: model.name, api: model.api }
}

impl ExistingAuthModelCatalog for PiModels {
    fn provider(&self, provider_id: &str) -> Option<CatalogProvider> {
        self.0.get_provider(provider_id).map(|provider| CatalogProvider {
            id: provider.id().to_owned(),
            base_url: Some(provider.base_url().to_owned()).filter(|url| !url.is_empty()),
        })
    }

    fn model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel> {
        self.0.get_model(provider_id, model_id).map(catalog_model)
    }

    fn models(&self, provider_id: &str) -> Vec<CatalogModel> {
        self.0.get_models(provider_id).into_iter().map(catalog_model).collect()
    }
}

/// `webSearchExistingAuthReuse`: the main-only service over the app's own stores.
pub fn existing_auth_service(
    user_data: &Path,
    credentials: EncryptedPiCredentialStore,
    models: PiModelsRegistry,
    clock: Arc<dyn aiden_core::Clock>,
) -> ExistingAuthReuseService {
    ExistingAuthReuseService::new(
        Arc::new(PiCredentials(credentials)),
        Arc::new(PiModels(models)),
        Arc::new(FileBindingStore::new(user_data)),
        Arc::new(move || clock.now_ms() as f64),
    )
}

/// The adapter-side view of a resolved binding (`WebSearchResolvedExistingAuth`).
pub fn adapter_auth(
    resolved: aiden_web::search::existing_auth::ResolvedExistingAuth,
) -> aiden_web::search::adapters::ResolvedExistingAuth {
    aiden_web::search::adapters::ResolvedExistingAuth {
        target_provider_id: resolved.target_provider_id.to_owned(),
        source_provider_id: resolved.source_provider_id,
        model_id: resolved.model_id,
        model_api: resolved.model_api.as_str().to_owned(),
        endpoint: resolved.endpoint.as_str().to_owned(),
        credential: resolved.credential,
        headers: resolved.headers.into_iter().collect(),
    }
}
