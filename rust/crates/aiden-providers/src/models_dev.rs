//! The manual models.dev display cache (port of `models-dev-cache-core.ts` and
//! `models-dev-cache.ts`, master plan D27).
//!
//! Network policy: [`ModelsDevCache::refresh`] is the only call here that fetches, it fetches
//! only the fixed [`MODELS_DEV_ENDPOINT`], and only the "Update model catalogs" click calls it.
//! Construction, [`ModelsDevCache::catalog`] and [`ModelsDevCache::status`] read the device
//! file and never touch the network. List prices in the catalog are display-only.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use aiden_core::{Clock, IdSource};
use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value};

use crate::catalog::{MAX_MODELS_DEV_ID_LENGTH, MAX_MODELS_DEV_NUMERIC_VALUE, ModelCatalog, parse_model_catalog};
use crate::http::{FetchError, FetchRequest, HttpFetch};

/// The one fixed models.dev URL.
pub const MODELS_DEV_ENDPOINT: &str = "https://models.dev/api.json";
/// `models-dev-display-cache.json`.
pub const MODELS_DEV_CACHE_FILE: &str = "models-dev-display-cache.json";
/// Cache document schema.
pub const MODELS_DEV_CACHE_SCHEMA_VERSION: f64 = 1.0;
/// Largest response accepted.
pub const MAX_MODELS_DEV_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// The refresh deadline.
pub const MODELS_DEV_REFRESH_TIMEOUT_MS: u64 = 30_000;

/// Where the catalog the app shows came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelsDevCatalogStatus {
    /// `bundled` or `device-cache`.
    pub source: &'static str,
    /// ISO time of the last manual refresh.
    pub fetched_at: Option<String>,
}

impl ModelsDevCatalogStatus {
    /// `{ source: "bundled", fetchedAt: null }`.
    pub fn bundled() -> Self {
        Self { source: "bundled", fetched_at: None }
    }
}

/// The parsed cache file.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelsDevCacheDocument {
    /// App version that wrote it; another version's cache is ignored.
    pub app_version: String,
    /// ISO time of the fetch.
    pub fetched_at: Option<String>,
    /// The catalog.
    pub catalog: Option<ModelCatalog>,
}

impl ModelsDevCacheDocument {
    /// The empty file.
    pub fn empty() -> Self {
        Self { app_version: String::new(), fetched_at: None, catalog: None }
    }

    /// The JSON written to disk, keys in TS order.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("schemaVersion", Value::Number(MODELS_DEV_CACHE_SCHEMA_VERSION));
        object.insert("appVersion", Value::from(self.app_version.as_str()));
        object.insert("fetchedAt", self.fetched_at.as_deref().map_or(Value::Null, Value::from));
        object.insert("catalog", self.catalog.as_deref().cloned().map_or(Value::Null, Value::Object));
        Value::Object(object)
    }
}

/// `validateModelsDevCatalog`: the shared catalog parser plus the refresh's own bounds.
pub fn validate_models_dev_catalog(value: &Value) -> Result<ModelCatalog, String> {
    let catalog = parse_model_catalog(value)?;
    let mut count = 0usize;
    for (provider_id, provider) in catalog.iter() {
        if provider_id.is_empty() || provider_id.encode_utf16().count() > MAX_MODELS_DEV_ID_LENGTH {
            return Err("models.dev returned an invalid provider identity.".into());
        }
        let models = provider.get("models").and_then(Value::as_object);
        for (model_id, model) in models.into_iter().flatten() {
            count += 1;
            if model_id.is_empty() || model_id.encode_utf16().count() > MAX_MODELS_DEV_ID_LENGTH {
                return Err(format!("models.dev provider {provider_id} returned an invalid model identity."));
            }
            let limit = model.get("limit");
            for key in ["context", "output"] {
                if limit
                    .and_then(|l| l.get(key))
                    .and_then(Value::as_f64)
                    .is_some_and(|v| v > MAX_MODELS_DEV_NUMERIC_VALUE)
                {
                    return Err(format!("models.dev model {provider_id}/{model_id} returned an unsafe limit."));
                }
            }
        }
    }
    if count == 0 {
        return Err("models.dev returned an empty catalog.".into());
    }
    Ok(catalog)
}

/// `parseModelsDevCacheDocument`.
pub fn parse_models_dev_cache_document(value: &Value) -> Result<ModelsDevCacheDocument, String> {
    let Some(document) = value.as_object() else { return Err("models.dev cache must be an object.".into()) };
    if document.get("schemaVersion").and_then(Value::as_f64) != Some(MODELS_DEV_CACHE_SCHEMA_VERSION) {
        return Err("models.dev cache schema version is invalid.".into());
    }
    let Some(app_version) = document.get("appVersion").and_then(Value::as_str) else {
        return Err("models.dev cache app version is invalid.".into());
    };
    let fetched_at = match document.get("fetchedAt") {
        Some(Value::Null) => None,
        Some(value @ Value::String(_)) => value.as_str().map(str::to_owned),
        _ => return Err("models.dev cache timestamp is invalid.".into()),
    };
    let catalog = match document.get("catalog") {
        Some(Value::Null) => None,
        Some(catalog) => Some(validate_models_dev_catalog(catalog)?),
        None => return Err("models.dev cache must be an object.".into()),
    };
    Ok(ModelsDevCacheDocument { app_version: app_version.to_owned(), fetched_at, catalog })
}

/// `fetchModelsDevCatalog`: one anonymous GET of the fixed endpoint, no redirects, bounded.
pub fn fetch_models_dev_catalog(fetch: &dyn HttpFetch, timeout_ms: u64) -> Result<ModelCatalog, String> {
    if timeout_ms == 0 {
        return Err("models.dev refresh timeout must be positive.".into());
    }
    let request = FetchRequest::get(
        MODELS_DEV_ENDPOINT,
        vec![("accept".into(), "application/json".into())],
        timeout_ms,
        MAX_MODELS_DEV_RESPONSE_BYTES,
    );
    let response = fetch.fetch(&request).map_err(|error| match error {
        FetchError::TooLarge => "models.dev returned more data than Aiden can safely process.".to_owned(),
        FetchError::Timeout => "models.dev did not respond before the refresh deadline.".to_owned(),
        FetchError::Cancelled => "models.dev refresh was cancelled.".to_owned(),
        FetchError::Transport(_) => "Couldn't reach models.dev.".to_owned(),
    })?;
    let too_large = response
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .is_some_and(|n| n > MAX_MODELS_DEV_RESPONSE_BYTES as u64);
    if too_large || response.body.len() > MAX_MODELS_DEV_RESPONSE_BYTES {
        return Err("models.dev returned more data than Aiden can safely process.".into());
    }
    if !(200..300).contains(&response.status) {
        return Err(format!("models.dev request failed with HTTP {}.", response.status));
    }
    let text = String::from_utf8(response.body).map_err(|_| "models.dev returned malformed JSON.".to_owned())?;
    let value = aiden_json::parse(&text).map_err(|_| "models.dev returned malformed JSON.".to_owned())?;
    validate_models_dev_catalog(&value)
}

/// The cache file store: 65 MiB, 0600, no rescue copy (display-only cache of a manual fetch).
/// `clock` and `ids` name staging files.
pub fn models_dev_cache_store(
    root: impl Into<PathBuf>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
) -> DataStore<Value> {
    let options = DataStoreOptions {
        clock,
        ids,
        max_bytes: Some(65 * 1024 * 1024),
        file_mode: Some(0o600),
        preserve_corrupt_file: false,
        ..DataStoreOptions::default()
    };
    DataStore::at(MODELS_DEV_CACHE_FILE, ModelsDevCacheDocument::empty().to_value(), root, options)
}

/// `ModelsDevCacheStore`: where the cache document lives (a [`DataStore`] in the app).
pub trait ModelsDevCacheStore: Send + Sync {
    /// `read()`.
    fn read(&self) -> Result<ModelsDevCacheDocument, String>;
    /// `write(document)`.
    fn write(&self, document: &ModelsDevCacheDocument) -> Result<(), String>;
}

/// The app's store (`models-dev-cache.ts`): the [`models_dev_cache_store`] file, normalized
/// through [`parse_models_dev_cache_document`] on read and write.
pub struct DataStoreModelsDevCacheStore(pub DataStore<Value>);

impl std::fmt::Debug for DataStoreModelsDevCacheStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DataStoreModelsDevCacheStore")
    }
}

impl ModelsDevCacheStore for DataStoreModelsDevCacheStore {
    fn read(&self) -> Result<ModelsDevCacheDocument, String> {
        let value = self.0.load().map_err(|error| error.to_string())?;
        parse_models_dev_cache_document(&value)
    }

    fn write(&self, document: &ModelsDevCacheDocument) -> Result<(), String> {
        let document = parse_models_dev_cache_document(&document.to_value())?;
        // The store's own message is what the settings toast shows (`error.message`).
        self.0.save(document.to_value(), &|| true).map_err(|error| error.to_string())
    }
}

/// `ModelsDevRefreshResult`. Joined refreshes share one catalog ([`Arc::ptr_eq`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelsDevRefreshResult {
    /// The fetched catalog.
    pub catalog: Arc<ModelCatalog>,
    /// The new status.
    pub status: ModelsDevCatalogStatus,
}

/// `fetchCatalog`.
pub type FetchCatalog = Box<dyn Fn() -> Result<ModelCatalog, String> + Send + Sync>;

type Flight = (Mutex<Option<Result<ModelsDevRefreshResult, String>>>, Condvar);

/// Port of `ModelsDevCacheRuntime` (`models-dev-cache-core.ts`): reads the device cache, and
/// refreshes it only when [`Self::refresh`] is called. Concurrent refreshes share one fetch and
/// one durable write, then every caller gets the same result.
pub struct ModelsDevCacheRuntime {
    app_version: Box<dyn Fn() -> String + Send + Sync>,
    store: Arc<dyn ModelsDevCacheStore>,
    fetch_catalog: FetchCatalog,
    now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
    in_flight: Mutex<Option<Arc<Flight>>>,
    joined: AtomicUsize,
}

impl std::fmt::Debug for ModelsDevCacheRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsDevCacheRuntime").finish_non_exhaustive()
    }
}

impl ModelsDevCacheRuntime {
    /// `new ModelsDevCacheRuntime({ appVersion, store, fetchCatalog, now })`. Makes no request.
    pub fn new(
        app_version: impl Fn() -> String + Send + Sync + 'static,
        store: Arc<dyn ModelsDevCacheStore>,
        fetch_catalog: impl Fn() -> Result<ModelCatalog, String> + Send + Sync + 'static,
        now_ms: impl Fn() -> i64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            app_version: Box::new(app_version),
            store,
            fetch_catalog: Box::new(fetch_catalog),
            now_ms: Box::new(now_ms),
            in_flight: Mutex::new(None),
            joined: AtomicUsize::new(0),
        }
    }

    fn current_document(&self) -> Result<Option<ModelsDevCacheDocument>, String> {
        let document = self.store.read()?;
        Ok((document.app_version == (self.app_version)() && document.catalog.is_some()).then_some(document))
    }

    /// `catalog(fallback)`: this version's cached catalog, else `fallback`. No network.
    pub fn catalog(&self, fallback: ModelCatalog) -> Result<ModelCatalog, String> {
        Ok(self.current_document()?.and_then(|d| d.catalog).unwrap_or(fallback))
    }

    /// `status()`. No network.
    pub fn status(&self) -> Result<ModelsDevCatalogStatus, String> {
        Ok(self.current_document()?.map_or_else(ModelsDevCatalogStatus::bundled, |d| ModelsDevCatalogStatus {
            source: "device-cache",
            fetched_at: d.fetched_at,
        }))
    }

    /// `modelsDevCacheStatus()`: an unreadable cache reads as bundled.
    pub fn status_or_bundled(&self) -> ModelsDevCatalogStatus {
        self.status().unwrap_or_else(|_| ModelsDevCatalogStatus::bundled())
    }

    /// How many callers joined an in-flight refresh so far (diagnostics and tests).
    pub fn joined_refreshes(&self) -> usize {
        self.joined.load(Ordering::SeqCst)
    }

    fn run_refresh(&self) -> Result<ModelsDevRefreshResult, String> {
        let catalog = (self.fetch_catalog)()?;
        let fetched_at = aiden_fs::time::iso_string((self.now_ms)());
        let document = ModelsDevCacheDocument {
            app_version: (self.app_version)(),
            fetched_at: Some(fetched_at.clone()),
            catalog: Some(catalog.clone()),
        };
        self.store.write(&document)?;
        Ok(ModelsDevRefreshResult {
            catalog: Arc::new(catalog),
            status: ModelsDevCatalogStatus { source: "device-cache", fetched_at: Some(fetched_at) },
        })
    }

    /// `refresh()`: the "Update model catalogs" click. Fetches, writes durably, then publishes.
    /// A caller that arrives while a refresh runs waits for it and gets its result.
    pub fn refresh(&self) -> Result<ModelsDevRefreshResult, String> {
        let (flight, owner) = {
            let mut slot = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.as_ref() {
                Some(flight) => {
                    self.joined.fetch_add(1, Ordering::SeqCst);
                    (Arc::clone(flight), false)
                }
                None => {
                    let flight: Arc<Flight> = Arc::new((Mutex::new(None), Condvar::new()));
                    *slot = Some(Arc::clone(&flight));
                    (flight, true)
                }
            }
        };
        if owner {
            let result = self.run_refresh();
            *self.in_flight.lock().unwrap_or_else(PoisonError::into_inner) = None;
            *flight.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(result.clone());
            flight.1.notify_all();
            return result;
        }
        let mut done = flight.0.lock().unwrap_or_else(PoisonError::into_inner);
        while done.is_none() {
            done = flight.1.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
        done.clone().unwrap_or_else(|| Err("models.dev refresh is unavailable.".to_owned()))
    }
}

/// `fetchModelsDevCatalog(fetch, timeoutMs)` with the deadline enforced even when `fetch`
/// ignores its own timeout: the request runs on a worker and the caller stops waiting at the
/// deadline.
pub fn fetch_models_dev_catalog_with_deadline(
    fetch: Arc<dyn HttpFetch>,
    timeout_ms: u64,
) -> Result<ModelCatalog, String> {
    if timeout_ms == 0 {
        return Err("models.dev refresh timeout must be positive.".into());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("models-dev-refresh".into())
        .spawn(move || {
            // A caller that stopped at the deadline has already reported the timeout.
            drop(tx.send(fetch_models_dev_catalog(fetch.as_ref(), timeout_ms)));
        })
        .map_err(|_| "Couldn't reach models.dev.".to_owned())?;
    match rx.recv_timeout(Duration::from_millis(timeout_ms)) {
        Ok(result) => result,
        Err(_) => Err("models.dev did not respond before the refresh deadline.".into()),
    }
}

/// The app's models.dev cache (`models-dev-cache.ts`): [`ModelsDevCacheRuntime`] over the
/// [`models_dev_cache_store`] file and the fixed endpoint.
pub struct ModelsDevCache {
    runtime: ModelsDevCacheRuntime,
}

impl std::fmt::Debug for ModelsDevCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsDevCache").finish_non_exhaustive()
    }
}

impl ModelsDevCache {
    /// A cache over `store`. Makes no request.
    pub fn new(
        app_version: impl Into<String>,
        store: DataStore<Value>,
        fetch: Arc<dyn HttpFetch>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let app_version = app_version.into();
        let runtime = ModelsDevCacheRuntime::new(
            move || app_version.clone(),
            Arc::new(DataStoreModelsDevCacheStore(store)),
            move || fetch_models_dev_catalog_with_deadline(Arc::clone(&fetch), MODELS_DEV_REFRESH_TIMEOUT_MS),
            move || clock.now_ms(),
        );
        Self { runtime }
    }

    /// The shared runtime (for [`crate::catalog_service::ProviderCatalogService`]).
    pub fn runtime(&self) -> &ModelsDevCacheRuntime {
        &self.runtime
    }

    /// This version's cached catalog, else `fallback` (the bundled snapshot). No network.
    pub fn catalog(&self, fallback: ModelCatalog) -> ModelCatalog {
        self.runtime.catalog(fallback.clone()).unwrap_or(fallback)
    }

    /// Bundled or device cache. An invalid cache reads as bundled. No network.
    pub fn status(&self) -> ModelsDevCatalogStatus {
        self.runtime.status_or_bundled()
    }

    /// The "Update model catalogs" click: fetch, write durably, then publish. One refresh at a
    /// time; a failure keeps the last good cache.
    pub fn refresh(&self) -> Result<(ModelCatalog, ModelsDevCatalogStatus), String> {
        let result = self.runtime.refresh()?;
        Ok((ModelCatalog::clone(&result.catalog), result.status))
    }
}
