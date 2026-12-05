//! Ports of `main/services/models-catalog-reader.ts` and
//! `main/handlers/provider-catalog-handlers.ts`: the offline model-info reader and the provider
//! catalog requests Settings → Providers sends (Pi inventory refreshes, offline model info and
//! the one explicit models.dev update).
//!
//! Network policy (AGENTS.md, master plan D27, 6.4): [`ProviderCatalogService::update_catalogs`]
//! is the only call here that may contact models.dev, and only the "Update model catalogs" click
//! calls it. Reads ([`ProviderCatalogService::catalog_status`],
//! [`ProviderCatalogService::models_info`]) and Pi inventory refreshes never do. The device cache
//! is display-only: request-time limits read the bundled snapshot alone.

use std::sync::Arc;

use aiden_json::Value;
use aiden_provider_prefs::types::ModelInfo;
use indexmap::IndexMap;

use crate::catalog::{
    CatalogProvider, ModelCatalog, RuntimeModelLimits, RuntimeModelMetadata, lookup_catalog_model_info,
    resolve_model_info, resolve_provider_runtime_limits,
};
use crate::model_info::ModelCatalogReader;
use crate::models_dev::{ModelsDevCacheRuntime, ModelsDevCatalogStatus};

/// `logger.warn(message, { error })`.
pub type Warn = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Port of `createModelsCatalogReader`: the bundled models.dev snapshot (parsed once by the
/// caller's loader), optionally overlaid by the device cache for display. Never fetches.
pub struct ModelsCatalogReader {
    bundled: Arc<dyn Fn() -> Arc<ModelCatalog> + Send + Sync>,
    display_cache: Option<Arc<ModelsDevCacheRuntime>>,
    warn: Warn,
}

impl std::fmt::Debug for ModelsCatalogReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelsCatalogReader").finish_non_exhaustive()
    }
}

impl ModelsCatalogReader {
    /// `createModelsCatalogReader({ loadBundled, displayCache, warn })`. `bundled` is the
    /// memoized loader ([`crate::catalog::model_catalog_loader`]).
    pub fn new(
        bundled: impl Fn() -> Arc<ModelCatalog> + Send + Sync + 'static,
        display_cache: Option<Arc<ModelsDevCacheRuntime>>,
        warn: Warn,
    ) -> Self {
        Self { bundled: Arc::new(bundled), display_cache, warn }
    }

    fn display_catalog(&self) -> ModelCatalog {
        let bundled = ModelCatalog::clone(&(self.bundled)());
        let Some(cache) = &self.display_cache else { return bundled };
        match cache.catalog(bundled.clone()) {
            Ok(catalog) => catalog,
            Err(error) => {
                (self.warn)("Could not read the device-local models.dev cache.", &error);
                bundled
            }
        }
    }

    /// Request-time limits from Pi-exact metadata and the bundled offline snapshot only.
    pub fn runtime_limits(
        &self,
        provider: &CatalogProvider,
        model_id: &str,
        exact: Option<&RuntimeModelMetadata>,
    ) -> RuntimeModelLimits {
        resolve_provider_runtime_limits(&(self.bundled)(), provider, model_id, exact)
    }

    /// Bundled-only capability lookup for request admission.
    pub fn bundled_info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        lookup_catalog_model_info(&(self.bundled)(), &provider.id, model_id)
    }
}

impl ModelCatalogReader for ModelsCatalogReader {
    fn info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        resolve_model_info(&self.display_catalog(), provider, model_id)
    }

    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
        let catalog = self.display_catalog();
        model_ids.iter().map(|id| (id.clone(), resolve_model_info(&catalog, provider, id))).collect()
    }
}

/// What a Pi inventory refresh answers (`{ providers, errors }`).
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogInventory {
    /// The refreshed providers.
    pub providers: Value,
    /// Per-provider errors (bounded app copy).
    pub errors: Value,
}

/// `modelsDev` in the `providers:updateCatalogs` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelsDevUpdate {
    /// Whether models.dev was refreshed.
    pub ok: bool,
    /// The status after the attempt.
    pub status: ModelsDevCatalogStatus,
    /// The failure (at most 240 characters), when `ok` is false.
    pub message: Option<String>,
}

/// The `providers:updateCatalogs` answer.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogUpdateResult {
    /// `inventory.providers`.
    pub providers: Value,
    /// `inventory.errors`.
    pub inventory_errors: Value,
    /// The models.dev outcome.
    pub models_dev: ModelsDevUpdate,
}

/// `providerAuthOwner(event)`: refuses a request that did not start from the active app
/// document ("… must start from the active application document.").
pub type AuthOwnerCheck = Box<dyn Fn() -> Result<(), String> + Send + Sync>;
/// `refreshProviderCatalogs(providerIds, force)`: the Pi inventory refresh (pi.dev only).
pub type RefreshProviderCatalogs =
    Box<dyn Fn(Option<&[String]>, Option<bool>) -> Result<CatalogInventory, String> + Send + Sync>;
/// `modelInfo.infoMany(providerId, modelIds)`.
pub type ModelInfoMany = Box<dyn Fn(&str, &[String]) -> Result<IndexMap<String, ModelInfo>, String> + Send + Sync>;

/// `ProviderCatalogHandlerDependencies`.
pub struct ProviderCatalogDependencies {
    /// `providerAuthOwner(event)`.
    pub provider_auth_owner: AuthOwnerCheck,
    /// `isBuiltinProvider(id)`.
    pub is_builtin_provider: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// `refreshProviderCatalogs`.
    pub refresh_provider_catalogs: RefreshProviderCatalogs,
    /// The only path that may contact models.dev.
    pub models_dev: Arc<ModelsDevCacheRuntime>,
    /// `modelInfo.infoMany`.
    pub model_info: ModelInfoMany,
}

impl std::fmt::Debug for ProviderCatalogDependencies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderCatalogDependencies").finish_non_exhaustive()
    }
}

/// Port of `registerProviderCatalogHandlers`: one method per channel.
#[derive(Debug)]
pub struct ProviderCatalogService(ProviderCatalogDependencies);

/// The fallback copy when a models.dev failure carries no message.
pub const MODELS_DEV_UPDATE_FALLBACK: &str = "The models.dev catalog could not be updated.";

impl ProviderCatalogService {
    /// Wire the dependencies.
    pub fn new(dependencies: ProviderCatalogDependencies) -> Self {
        Self(dependencies)
    }

    /// `providers:refresh`: refresh one built-in provider's Pi catalog (or all of them).
    pub fn refresh(&self, provider_id: Option<&str>) -> Result<CatalogInventory, String> {
        // A catalog refresh can renew OAuth credentials inside Pi: an owner-only operation.
        (self.0.provider_auth_owner)()?;
        if let Some(id) = provider_id
            && !(self.0.is_builtin_provider)(id)
        {
            return Err("Only provider catalogs built into Aiden can be refreshed.".into());
        }
        let ids = provider_id.map(|id| vec![id.to_owned()]);
        (self.0.refresh_provider_catalogs)(ids.as_deref(), None)
    }

    /// `providers:refreshIfStale`: the launch and hourly revalidation (pi.dev only).
    pub fn refresh_if_stale(&self) -> Result<CatalogInventory, String> {
        (self.0.provider_auth_owner)()?;
        (self.0.refresh_provider_catalogs)(None, Some(false))
    }

    /// `providers:catalogStatus`. Offline.
    pub fn catalog_status(&self) -> ModelsDevCatalogStatus {
        self.0.models_dev.status_or_bundled()
    }

    /// `models:info`: offline, display-only model metadata for one provider's models.
    pub fn models_info(&self, provider_id: &str, model_ids: &[String]) -> Result<IndexMap<String, ModelInfo>, String> {
        (self.0.model_info)(provider_id, model_ids)
    }

    /// `providers:updateCatalogs`: the explicit "Update model catalogs" click. Refreshes the Pi
    /// inventory, then makes the one models.dev request.
    pub fn update_catalogs(&self) -> Result<CatalogUpdateResult, String> {
        (self.0.provider_auth_owner)()?;
        let inventory = (self.0.refresh_provider_catalogs)(None, None)?;
        let models_dev = match self.0.models_dev.refresh() {
            Ok(refreshed) => ModelsDevUpdate { ok: true, status: refreshed.status, message: None },
            Err(error) => ModelsDevUpdate {
                ok: false,
                status: self.0.models_dev.status_or_bundled(),
                message: Some(if error.is_empty() {
                    MODELS_DEV_UPDATE_FALLBACK.to_owned()
                } else {
                    slice_utf16(&error, 240)
                }),
            },
        };
        Ok(CatalogUpdateResult { providers: inventory.providers, inventory_errors: inventory.errors, models_dev })
    }
}

/// `value.slice(0, n)` over UTF-16 code units.
fn slice_utf16(value: &str, n: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}
