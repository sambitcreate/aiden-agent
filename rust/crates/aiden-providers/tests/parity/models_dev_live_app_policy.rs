//! port-of: main/services/models-dev-live-app-policy.test.ts
//!
//! The TS file drives the real IPC handlers over Electron `IpcMainInvokeEvent`s; the Rust port
//! drives [`ProviderCatalogService`] over the same injected seams. `providerAuthOwner(event)` is
//! the app's document-owner check: the fixture flips it for the subframe case, with the production
//! message. `credentials: "omit"` and `redirect: "error"` are properties of the transport
//! ([`aiden_providers::http::UreqFetch`] keeps no cookie jar and never follows a redirect), so the
//! anonymous-request case asserts the whole captured request instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_provider_prefs::types::ModelInfo;
use aiden_providers::catalog::{CatalogProvider, parse_model_catalog};
use aiden_providers::catalog_service::{
    CatalogInventory, ModelsCatalogReader, ModelsDevUpdate, ProviderCatalogDependencies, ProviderCatalogService,
};
use aiden_providers::http::{FetchRequest, FetchResponse};
use aiden_providers::model_info::{ModelCatalogReader, ProviderModelInfo, ProviderModelInfoDependencies};
use aiden_providers::models_dev::{
    ModelsDevCacheDocument, ModelsDevCacheRuntime, ModelsDevCacheStore, ModelsDevCatalogStatus,
    fetch_models_dev_catalog,
};
use indexmap::IndexMap;

use crate::support::{FakeFetch, json};

const BUNDLED: &str = r#"{"openai":{"id":"openai","models":{"gpt-x":{"id":"gpt-x","name":"GPT X (bundled)","limit":{"context":1000,"output":100}}}}}"#;
const REMOTE: &str = r#"{"openai":{"id":"openai","models":{"gpt-x":{"id":"gpt-x","name":"GPT X (models.dev)","limit":{"context":9000,"output":900}}}}}"#;
const NOW_MS: i64 = 1_792_065_600_000; // 2026-10-15T12:00:00.000Z
const NOT_OWNER: &str = "Provider authentication must start from the active application document.";

/// One recorded `refreshProviderCatalogs(providerIds, force)` call.
type InventoryCall = (Option<Vec<String>>, Option<bool>);

/// The TS `{ read, write }` store over one document.
struct SharedStore(Mutex<ModelsDevCacheDocument>);

impl ModelsDevCacheStore for SharedStore {
    fn read(&self) -> Result<ModelsDevCacheDocument, String> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn write(&self, document: &ModelsDevCacheDocument) -> Result<(), String> {
        *self.0.lock().unwrap() = document.clone();
        Ok(())
    }
}

/// `dyn ModelCatalogReader` over the shared display reader.
struct ReaderAdapter(Arc<ModelsCatalogReader>);

impl ModelCatalogReader for ReaderAdapter {
    fn info(&self, provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        self.0.info(provider, model_id)
    }

    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
        self.0.info_many(provider, model_ids)
    }
}

/// The providers catalog channels wired over a real models.dev runtime and model-info reader whose
/// only network seam is a recording fetch, as `providers.ts` wires them.
struct Fixture {
    fetch: FakeFetch,
    reader: Arc<ModelsCatalogReader>,
    service: ProviderCatalogService,
    inventory: Arc<Mutex<Vec<InventoryCall>>>,
    owner: Arc<AtomicBool>,
}

impl Fixture {
    fn new(fail: bool) -> Self {
        let fetch = FakeFetch::new(move |_| {
            Ok(if fail { FetchResponse::json(503, "unavailable") } else { FetchResponse::json(200, REMOTE) })
        });
        let store = Arc::new(SharedStore(Mutex::new(ModelsDevCacheDocument::empty())));
        let fetch_catalog = fetch.clone();
        let runtime = Arc::new(ModelsDevCacheRuntime::new(
            || "1.0.0".to_owned(),
            store,
            move || fetch_models_dev_catalog(&fetch_catalog, 1_000),
            || NOW_MS,
        ));
        let reader = Arc::new(ModelsCatalogReader::new(
            || Arc::new(parse_model_catalog(&json(BUNDLED)).unwrap()),
            Some(runtime.clone()),
            Arc::new(|_, _| {}),
        ));
        let model_info = Arc::new(ProviderModelInfo::new(ProviderModelInfoDependencies {
            models_catalog: Box::new(ReaderAdapter(reader.clone())),
            legacy_provider: Box::new(|id| {
                Ok(CatalogProvider {
                    id: id.to_owned(),
                    base_url: "https://api.openai.com/v1".to_owned(),
                    ..CatalogProvider::default()
                })
            }),
            codex_model_info: Box::new(|_| None),
        }));
        let inventory = Arc::new(Mutex::new(Vec::new()));
        let owner = Arc::new(AtomicBool::new(true));
        let recorded_inventory = inventory.clone();
        let owner_check = owner.clone();
        let info = model_info.clone();
        let service = ProviderCatalogService::new(ProviderCatalogDependencies {
            provider_auth_owner: Box::new(move || {
                if owner_check.load(Ordering::SeqCst) { Ok(()) } else { Err(NOT_OWNER.to_owned()) }
            }),
            is_builtin_provider: Box::new(|id| id == "openai"),
            refresh_provider_catalogs: Box::new(move |provider_ids, force| {
                recorded_inventory.lock().unwrap().push((provider_ids.map(<[String]>::to_vec), force));
                Ok(CatalogInventory { providers: json(r#"[{"id":"openai"}]"#), errors: json("[]") })
            }),
            models_dev: runtime,
            model_info: Box::new(move |provider_id, model_ids| info.info_many(provider_id, model_ids)),
        });
        Self { fetch, reader, service, inventory, owner }
    }

    /// The metadata reader the handlers wired, for the runtime-limits case.
    fn requests(&self) -> Vec<FetchRequest> {
        self.fetch.requests.lock().unwrap().clone()
    }

    fn inventory(&self) -> Vec<InventoryCall> {
        self.inventory.lock().unwrap().clone()
    }
}

/// `modelsDevCacheStatus()` answers `{ source: "bundled", fetchedAt: null }` at first.
fn bundled_status() -> ModelsDevCatalogStatus {
    ModelsDevCatalogStatus::bundled()
}

/// ts: constructing the runtime and registering provider handlers never contacts models.dev
#[test]
fn constructing_the_runtime_and_registering_provider_handlers_never_contacts_models_dev() {
    let fixture = Fixture::new(false);
    // Registering the handlers is constructing the service; nothing ran on the network.
    assert_eq!(fixture.service.catalog_status(), bundled_status());
    assert!(fixture.requests().is_empty());
}

/// ts: updateCatalogs makes exactly one anonymous request to the fixed models.dev endpoint
#[test]
fn update_catalogs_makes_exactly_one_anonymous_request_to_the_fixed_models_dev_endpoint() {
    let fixture = Fixture::new(false);
    let result = fixture.service.update_catalogs().unwrap();

    assert_eq!(
        result.models_dev,
        ModelsDevUpdate {
            ok: true,
            status: ModelsDevCatalogStatus {
                source: "device-cache",
                fetched_at: Some("2026-10-15T12:00:00.000Z".to_owned()),
            },
            message: None,
        }
    );
    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url, "https://models.dev/api.json");
    assert_eq!(request.method, "GET");
    assert_eq!(request.headers, [("accept".to_owned(), "application/json".to_owned())]);
    assert_eq!(request.body, None);
    for name in ["authorization", "cookie", "x-api-key", "x-device-id"] {
        assert!(!request.headers.iter().any(|(header, _)| header.eq_ignore_ascii_case(name)), "{name}");
    }
    // The button's result copy comes from `providers-settings.tsx` (`catalog_update_outcome`).
    assert_eq!(result.outcome().message, "Provider inventory and model details are up to date.");
}

/// ts: updateCatalogs from a non-owner document is rejected before any fetch or inventory refresh
#[test]
fn update_catalogs_from_a_non_owner_document_is_rejected_before_any_fetch_or_inventory_refresh() {
    let fixture = Fixture::new(false);
    fixture.owner.store(false, Ordering::SeqCst);

    let error = fixture.service.update_catalogs().unwrap_err();
    assert!(error.contains("must start from the active application document"), "{error}");
    assert!(fixture.requests().is_empty());
    assert!(fixture.inventory().is_empty());
}

/// ts: catalog status, model info and Pi inventory refreshes read offline only
#[test]
fn catalog_status_model_info_and_pi_inventory_refreshes_read_offline_only() {
    let fixture = Fixture::new(false);

    assert_eq!(fixture.service.catalog_status(), bundled_status());
    let before = fixture.service.models_info("openai", &["gpt-x".to_owned()]).unwrap();
    assert_eq!(before["gpt-x"].name.as_deref(), Some("GPT X (bundled)"));
    fixture.service.refresh(Some("openai")).unwrap();
    fixture.service.refresh_if_stale().unwrap();
    assert_eq!(fixture.inventory().len(), 2);
    assert!(fixture.requests().is_empty(), "ordinary reads and Pi refreshes must not contact models.dev");

    fixture.service.update_catalogs().unwrap();
    let after = fixture.service.models_info("openai", &["gpt-x".to_owned()]).unwrap();
    assert_eq!(after["gpt-x"].name.as_deref(), Some("GPT X (models.dev)"), "display reads use the device cache");
    fixture.service.catalog_status();
    assert_eq!(fixture.requests().len(), 1, "reads after the update are served from the cache");
}

/// ts: the device-local models.dev cache never changes runtime limits
#[test]
fn the_device_local_models_dev_cache_never_changes_runtime_limits() {
    let fixture = Fixture::new(false);
    let provider = CatalogProvider {
        id: "openai".to_owned(),
        kind: Some("openai".to_owned()),
        base_url: "https://api.openai.com/v1".to_owned(),
        ..CatalogProvider::default()
    };
    let bundled = fixture.reader.runtime_limits(&provider, "gpt-x", None);

    fixture.service.update_catalogs().unwrap();

    assert_eq!(fixture.reader.runtime_limits(&provider, "gpt-x", None), bundled);
    assert_eq!(bundled.context_window, 1_000.0);
    assert_eq!(fixture.reader.bundled_info(&provider, "gpt-x").name.as_deref(), Some("GPT X (bundled)"));
}

/// ts: a failed update reports the error and keeps the bundled status without retrying
#[test]
fn a_failed_update_reports_the_error_and_keeps_the_bundled_status_without_retrying() {
    let fixture = Fixture::new(true);

    let result = fixture.service.update_catalogs().unwrap();

    assert!(!result.models_dev.ok);
    assert_eq!(result.models_dev.status, bundled_status());
    assert!(
        result.models_dev.message.as_deref().is_some_and(|message| message.contains("HTTP 503")),
        "{:?}",
        result.models_dev.message
    );
    assert_eq!(fixture.requests().len(), 1);
}
