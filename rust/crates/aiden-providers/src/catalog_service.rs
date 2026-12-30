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

    /// [`ModelCatalogReader::info_many`] for several providers, whose list is read only once.
    pub fn info_by_provider<'a>(
        &self,
        providers: impl IntoIterator<Item = (CatalogProvider, &'a [String])>,
    ) -> Vec<IndexMap<String, ModelInfo>> {
        let catalog = self.display_catalog();
        providers.into_iter().map(|(provider, model_ids)| info_in(&catalog, &provider, model_ids)).collect()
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

fn info_in(catalog: &ModelCatalog, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
    model_ids.iter().map(|id| (id.clone(), resolve_model_info(catalog, provider, id))).collect()
}

impl ModelCatalogReader for ModelsCatalogReader {
    fn info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        resolve_model_info(&self.display_catalog(), provider, model_id)
    }

    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
        info_in(&self.display_catalog(), provider, model_ids)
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

/// The verbatim "Update model catalogs" copy
/// (`renderer/components/settings/providers-settings.tsx`).
pub mod catalogs_copy {
    /// The idle button label.
    pub const BUTTON: &str = "Update model catalogs";
    /// The busy button label.
    pub const BUTTON_BUSY: &str = "Updating…";
    /// The outcome when the inventory and models.dev both refreshed.
    pub const UP_TO_DATE: &str = "Provider inventory and model details are up to date.";
    /// The success toast.
    pub const UP_TO_DATE_TOAST: &str = "Model catalogs updated.";
    /// The outcome when the update threw (`catch`).
    pub const FAILED_OUTCOME: &str = "Catalog update failed; cached data is still available.";
    /// The error toast when the failure carries no message.
    pub const FAILED_TOAST: &str = "Couldn't update model catalogs.";
    /// The partial outcome's inventory half when the inventory refreshed.
    pub const INVENTORY_UPDATED: &str = "Provider inventory updated";
    /// The partial outcome's inventory half when it did not.
    pub const INVENTORY_CACHED: &str = "Provider inventory kept cached data";
    /// The partial outcome's models.dev half when it refreshed.
    pub const DETAILS_UPDATED: &str = "model details updated";
    /// The partial outcome's models.dev half when it did not.
    pub const DETAILS_CACHED: &str = "model details kept cached data";
    /// The status line's prefix.
    pub const STATUS_PREFIX: &str = "Model details: ";
    /// `source: "device-cache"`.
    pub const STATUS_DEVICE_CACHE: &str = "device cache";
    /// `source: "bundled"`.
    pub const STATUS_BUNDLED: &str = "bundled snapshot";
    /// The separator before the localized update time.
    pub const STATUS_UPDATED: &str = " · updated ";
    /// The privacy note beside the button.
    pub const PRIVACY_NOTE: &str = "Updating contacts built-in catalog services and models.dev. It sends no prompts, chats or device identifier. A provider's own catalog service may use your sign-in for that provider; models.dev gets no credentials.";
}

/// Which toast one result state shows (`toast.success` / `toast.warning` / `toast.error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogToastKind {
    /// `toast.success`.
    Success,
    /// `toast.warning`.
    Warning,
    /// `toast.error`.
    Error,
}

/// `refreshProviders`'s result state: the inline `aria-live` line and the toast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogUpdateOutcome {
    /// `catalogOutcome`.
    pub message: String,
    /// The toast kind.
    pub toast_kind: CatalogToastKind,
    /// The toast text.
    pub toast: String,
}

impl CatalogUpdateResult {
    /// `result.inventoryErrors.length === 0`.
    pub fn inventory_ok(&self) -> bool {
        self.inventory_errors.as_array().is_none_or(Vec::is_empty)
    }

    /// The resolved `providers:updateCatalogs` answer as `providers-settings.tsx` shows it.
    pub fn outcome(&self) -> CatalogUpdateOutcome {
        if self.inventory_ok() && self.models_dev.ok {
            return CatalogUpdateOutcome {
                message: catalogs_copy::UP_TO_DATE.to_owned(),
                toast_kind: CatalogToastKind::Success,
                toast: catalogs_copy::UP_TO_DATE_TOAST.to_owned(),
            };
        }
        let message = format!(
            "{}; {}.",
            if self.inventory_ok() { catalogs_copy::INVENTORY_UPDATED } else { catalogs_copy::INVENTORY_CACHED },
            if self.models_dev.ok { catalogs_copy::DETAILS_UPDATED } else { catalogs_copy::DETAILS_CACHED }
        );
        CatalogUpdateOutcome { message: message.clone(), toast_kind: CatalogToastKind::Warning, toast: message }
    }
}

/// The `catch` branch of `refreshProviders`: the update itself failed (owner rejection, a failed Pi
/// inventory refresh), so the inline line is fixed and the toast carries the error.
pub fn catalog_update_failure(error: &str) -> CatalogUpdateOutcome {
    CatalogUpdateOutcome {
        message: catalogs_copy::FAILED_OUTCOME.to_owned(),
        toast_kind: CatalogToastKind::Error,
        toast: if error.is_empty() { catalogs_copy::FAILED_TOAST.to_owned() } else { error.to_owned() },
    }
}

/// The status line beside the button: `Model details: bundled snapshot`,
/// `Model details: device cache · updated <localized time>`. `updated_at_local` is the already
/// formatted `fetchedAt` (the app localizes the ISO string).
pub fn catalog_status_line(status: &ModelsDevCatalogStatus, updated_at_local: Option<&str>) -> String {
    let mut line = format!(
        "{}{}",
        catalogs_copy::STATUS_PREFIX,
        if status.source == "device-cache" {
            catalogs_copy::STATUS_DEVICE_CACHE
        } else {
            catalogs_copy::STATUS_BUNDLED
        }
    );
    if let Some(when) = updated_at_local.filter(|_| status.fetched_at.is_some()) {
        line.push_str(catalogs_copy::STATUS_UPDATED);
        line.push_str(when);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::Value;

    fn result(inventory_errors: Value, models_dev_ok: bool) -> CatalogUpdateResult {
        CatalogUpdateResult {
            providers: Value::Array(Vec::new()),
            inventory_errors,
            models_dev: ModelsDevUpdate { ok: models_dev_ok, status: ModelsDevCatalogStatus::bundled(), message: None },
        }
    }

    #[test]
    fn every_models_dev_update_state_uses_the_settings_copy_verbatim() {
        let both = result(Value::Array(Vec::new()), true);
        assert_eq!(both.outcome().message, "Provider inventory and model details are up to date.");
        assert_eq!(both.outcome().toast_kind, CatalogToastKind::Success);
        assert_eq!(both.outcome().toast, "Model catalogs updated.");

        let inventory_only = result(Value::Array(Vec::new()), false);
        assert_eq!(inventory_only.outcome().message, "Provider inventory updated; model details kept cached data.");
        assert_eq!(inventory_only.outcome().toast_kind, CatalogToastKind::Warning);
        assert_eq!(inventory_only.outcome().toast, inventory_only.outcome().message);

        let details_only = result(Value::Array(vec![Value::from("openai")]), true);
        assert_eq!(details_only.outcome().message, "Provider inventory kept cached data; model details updated.");

        let neither = result(Value::Array(vec![Value::from("openai")]), false);
        assert_eq!(neither.outcome().message, "Provider inventory kept cached data; model details kept cached data.");

        let failure = catalog_update_failure("");
        assert_eq!(failure.message, "Catalog update failed; cached data is still available.");
        assert_eq!(failure.toast_kind, CatalogToastKind::Error);
        assert_eq!(failure.toast, "Couldn't update model catalogs.");
        assert_eq!(catalog_update_failure("HTTP 503").toast, "HTTP 503");
    }

    #[test]
    fn the_status_line_names_the_source_and_the_localized_update_time() {
        assert_eq!(catalog_status_line(&ModelsDevCatalogStatus::bundled(), None), "Model details: bundled snapshot");
        let device =
            ModelsDevCatalogStatus { source: "device-cache", fetched_at: Some("2026-10-15T12:00:00.000Z".to_owned()) };
        assert_eq!(
            catalog_status_line(&device, Some("10/15/2026, 8:00 AM")),
            "Model details: device cache · updated 10/15/2026, 8:00 AM"
        );
        let stale = ModelsDevCatalogStatus { source: "device-cache", fetched_at: None };
        assert_eq!(catalog_status_line(&stale, Some("10/15/2026, 8:00 AM")), "Model details: device cache");
    }
}
