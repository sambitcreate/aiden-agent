//! port-of: main/services/pi-remote-catalog.test.ts
//!
//! Every case drives the real overlay ([`aiden_providers::pi_remote_catalog`]), the owned catalog
//! store ([`aiden_providers::pi_models_store`]) and the refresh service
//! ([`aiden_providers::pi_catalog_refresh`]) through injected clock, fetch, credential store and
//! data-store seams. No test touches the network or the OS keychain.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::EnvSnapshot;
use aiden_fs::{DataStore, DataStoreOptions, StoreError};
use aiden_json::{Object, Value};
use aiden_pi_ai::api::openai_responses;
use aiden_pi_ai::types::Model;
use aiden_pi_ai::{AbortHandle, AssistantMessageEvent, Context, EventStream, SimpleStreamOptions};
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use aiden_providers::pi_catalog_refresh::*;
use aiden_providers::pi_models_store::*;
use aiden_providers::pi_provider_compatibility::{
    ProviderStreamOverrides, ProviderStreams, with_provider_stream_overrides,
};
use aiden_providers::pi_remote_catalog::*;
use aiden_providers::runtime::RuntimeStreamOptions;

use crate::support::json;

// ---------------------------------------------------------------------------
// Fixtures

fn object(text: &str) -> Object {
    json(text).as_object().cloned().unwrap_or_default()
}

fn model_value(model: &Model) -> Value {
    aiden_json::to_value(model).expect("model serializes")
}

/// `opencodeGoProvider()`: the pinned OpenCode Go catalog.
fn opencode_go() -> Arc<StaticProvider> {
    Arc::new(StaticProvider::pinned("opencode-go"))
}

fn opencode_go_template() -> Model {
    aiden_pi_ai::catalog::pinned_models("opencode-go").into_iter().next().expect("pinned OpenCode Go")
}

/// `oxAlphaModel()`.
fn ox_alpha() -> Model {
    let mut model = opencode_go_template();
    model.id = "ox-alpha-free".to_owned();
    model.name = "Ox Alpha Free (Unlimited)".to_owned();
    model.provider = "opencode-go".to_owned();
    model.reasoning = true;
    model.input = vec!["text".to_owned(), "image".to_owned()];
    model.thinking_level_map =
        Some(object(r#"{"off":null,"minimal":null,"low":"low","medium":null,"high":"high","xhigh":null,"max":"max"}"#));
    model.context_window = 1_000_000.0;
    model.max_tokens = 131_072.0;
    model
}

fn overlay_with(provider: Arc<dyn CatalogProvider>, options: PiRemoteCatalogOptions) -> Arc<PiRemoteCatalog> {
    Arc::new(PiRemoteCatalog::wrap(provider, options))
}

fn fixed_clock(ms: i64) -> Arc<dyn aiden_core::Clock> {
    Arc::new(aiden_testkit::FakeClock::new(ms))
}

const BASELINE_MS: i64 = 1_790_105_504_346; // 2026-09-22T19:31:44Z, the TS fixed baseline

fn options_with_baseline(now: i64, fetch: Arc<dyn HttpFetch>) -> PiRemoteCatalogOptions {
    PiRemoteCatalogOptions {
        clock: Some(fixed_clock(now)),
        fetch: Some(fetch),
        local_generated_at: Some(BASELINE_MS),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// Fetch fake

type Handler = Box<dyn Fn(&FetchRequest) -> Result<FetchResponse, FetchError> + Send + Sync>;

#[derive(Clone)]
struct FakeFetch {
    handler: Arc<Mutex<Handler>>,
    requests: Arc<Mutex<Vec<FetchRequest>>>,
}

impl FakeFetch {
    fn new(handler: impl Fn(&FetchRequest) -> Result<FetchResponse, FetchError> + Send + Sync + 'static) -> Self {
        Self { handler: Arc::new(Mutex::new(Box::new(handler))), requests: Arc::default() }
    }
    fn requests(&self) -> Vec<FetchRequest> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl HttpFetch for FakeFetch {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).push(request.clone());
        (self.handler.lock().unwrap_or_else(PoisonError::into_inner))(request)
    }
}

fn response(status: u16, headers: &[(&str, &str)], body: &str) -> FetchResponse {
    FetchResponse {
        status,
        headers: headers.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect(),
        body: body.as_bytes().to_vec(),
    }
}

fn json_response(body: &Value, headers: &[(&str, &str)]) -> FetchResponse {
    response(200, headers, &aiden_json::to_string(body))
}

fn header<'a>(request: &'a FetchRequest, name: &str) -> Option<&'a str> {
    request.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

// ---------------------------------------------------------------------------
// Catalog stores

#[derive(Clone, Default)]
struct MemoryBacking {
    entry: Arc<Mutex<Option<ModelsStoreEntry>>>,
}

impl MemoryBacking {
    fn new(entry: Option<ModelsStoreEntry>) -> Self {
        Self { entry: Arc::new(Mutex::new(entry)) }
    }
    fn snapshot(&self) -> Option<ModelsStoreEntry> {
        self.entry.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl CatalogBacking for MemoryBacking {
    fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
        Ok(self.snapshot())
    }
    fn write(
        &self,
        _provider_id: &str,
        entry: &ModelsStoreEntry,
        _receipt: Option<&mut aiden_fs::PublicationReceipt>,
    ) -> Result<(), PiError> {
        *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = Some(entry.clone());
        Ok(())
    }
    fn delete(&self, _provider_id: &str, _receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
        *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
}

struct MemoryStore {
    provider: Arc<dyn ProviderCatalogStore>,
    backing: MemoryBacking,
}

fn memory_provider_store(initial: Option<ModelsStoreEntry>) -> MemoryStore {
    let backing = MemoryBacking::new(initial);
    let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(backing.clone())));
    let provider = owned.provider_store("test");
    MemoryStore { provider, backing }
}

impl MemoryStore {
    fn snapshot(&self) -> Option<ModelsStoreEntry> {
        self.backing.snapshot()
    }
    fn factory(self: &Arc<Self>) -> ProviderStoreFactory {
        let provider = Arc::clone(&self.provider);
        Arc::new(move |_| Arc::clone(&provider))
    }
}

#[derive(Clone, Default)]
struct RefreshOptions {
    allow_network: bool,
    force: bool,
    credential: Option<Credential>,
}

fn refresh_provider(
    provider: &dyn CatalogProvider,
    store: &Arc<dyn ProviderCatalogStore>,
    options: RefreshOptions,
) -> Result<(), PiError> {
    let stored = store.read()?;
    // Keep the provider's own view consistent with what the store holds, as Pi's refresh does.
    let _ = &stored;
    let can = || Ok(true);
    let current = || true;
    provider.refresh_models(RefreshModelsContext {
        credential: options.credential,
        stored: store.read()?,
        publish: &|publication| store.publish(publication, &can, &current),
        allow_network: options.allow_network,
        force: options.force,
        signal: CancelToken::new(),
    })
}

fn entry(models: Vec<Model>, checked_at: i64, last_modified: i64) -> ModelsStoreEntry {
    ModelsStoreEntry { models, checked_at: Some(checked_at), last_modified: Some(last_modified), etag: None }
}

const CHECKED_AT: i64 = 1_790_179_260_000; // 2026-09-23T16:01:00Z

fn last_modified_1600() -> i64 {
    1_790_179_200_000
}

/// ts: Google catalog policy excludes legacy families without excluding current models
#[test]
fn google_catalog_policy_excludes_legacy_families_without_excluding_current_models() {
    for id in [
        "gemini-2.5",
        "gemini-2.5-pro",
        "gemini-2.5-flash-lite",
        "gemini-2.5-computer-use-preview-10-2025",
        "gemini-2.0-flash-001",
        "gemini-1.5-pro-latest",
        "models/gemini-2.5-flash",
    ] {
        assert!(!aiden_shared::google_provider::is_selectable_google_catalog_model(id), "{id}");
    }
    for id in ["gemini-3.5-flash", "gemini-3.1-pro-preview", "gemma-4-31b-it", "gemini-25-flash"] {
        assert!(aiden_shared::google_provider::is_selectable_google_catalog_model(id), "{id}");
    }
    let models = google_provider_models();
    assert!(!models.is_empty());
    assert!(models.iter().all(|model| aiden_shared::google_provider::is_selectable_google_catalog_model(&model.id)));
}

/// ts: Google legacy models stay excluded across bundled, cached, and refreshed catalogs
#[test]
fn google_legacy_models_stay_excluded_across_bundled_cached_and_refreshed_catalogs() {
    let current = aiden_pi_ai::catalog::pinned_model("google", "gemini-3.5-flash").expect("current Gemini");
    let legacy: Vec<Model> = ["gemini-2.5-flash", "gemini-2.0-flash", "gemini-1.5-pro"]
        .iter()
        .map(|id| Model { id: (*id).to_owned(), name: (*id).to_owned(), ..current.clone() })
        .collect();
    let baseline = Arc::new(StaticProvider::new(
        "google",
        "https://generativelanguage.googleapis.com/v1beta",
        std::iter::once(current.clone()).chain(legacy.clone()).collect(),
    ));
    let checked_at = 1_790_179_260_000i64; // 2026-09-23T16:01:00Z
    let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
        models: legacy.clone(),
        checked_at: Some(checked_at),
        last_modified: Some(last_modified_1600()),
        etag: None,
    })));
    let fetch = Arc::new(FakeFetch::new({
        let current = current.clone();
        let legacy = legacy.clone();
        move |_| {
            Ok(json_response(
                &Value::Array(std::iter::once(model_value(&current)).chain(legacy.iter().map(model_value)).collect()),
                &[("last-modified", "Wed, 23 Sep 2026 16:00:00 GMT")],
            ))
        }
    }));
    let mut options = options_with_baseline(checked_at, fetch);
    options.local_generated_at = Some(BASELINE_MS);
    let provider = overlay_with(baseline.clone(), options);
    let assert_catalog = |provider: &PiRemoteCatalog| {
        assert_eq!(provider.models().iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![current.id.clone()]);
    };
    assert_catalog(&provider);
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline refresh");
    assert_catalog(&provider);
    refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect("forced refresh");
    assert_catalog(&provider);

    let other = overlay_with(
        Arc::new(StaticProvider::new("custom:google", "https://generativelanguage.googleapis.com/v1beta", {
            std::iter::once(current.clone()).chain(legacy.clone()).collect()
        })),
        PiRemoteCatalogOptions::default(),
    );
    assert_eq!(
        other.models().iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        std::iter::once(current.id.clone()).chain(legacy.iter().map(|m| m.id.clone())).collect::<Vec<_>>()
    );
}

/// ts: remote catalog parser accepts Pi's keyed response and pins provider identity
#[test]
fn remote_catalog_parser_accepts_pis_keyed_response_and_pins_provider_identity() {
    let model = ox_alpha();
    let mut keyed = Object::new();
    keyed.insert(model.id.as_str(), {
        let mut value = model_value(&model);
        value.as_object_mut().expect("model object").insert("provider", Value::from("attacker-controlled"));
        value
    });
    let parsed = parse_pi_remote_catalog("opencode-go", &Value::Object(keyed), &CatalogPolicy::default())
        .expect("keyed catalog");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].id, "ox-alpha-free");
    assert_eq!(parsed[0].provider, "opencode-go");
    assert!(parse_pi_remote_catalog("opencode-go", &json(r#"{"models":"wrong"}"#), &CatalogPolicy::default()).is_err());
}

/// ts: mixed Pi catalogs never admit non-chat operations to the chat inventory
#[test]
fn mixed_pi_catalogs_never_admit_non_chat_operations_to_the_chat_inventory() {
    let chat = {
        let mut value = model_value(&ox_alpha());
        value.as_object_mut().expect("model").insert("type", Value::from("chat"));
        value
    };
    let with = |changes: Value| {
        let mut value = chat.clone();
        for (key, entry) in changes.as_object().into_iter().flatten() {
            value.as_object_mut().expect("model").insert(key.as_str(), entry.clone());
        }
        value
    };
    let entries = vec![
        with(json(r#"{"type":"image","output":["image"]}"#)),
        with(json(r#"{"type":"classifier"}"#)),
        with(json(r#"{"type":"future-operation"}"#)),
        chat.clone(),
    ];
    let parsed = parse_pi_remote_catalog("opencode-go", &Value::Array(entries.clone()), &CatalogPolicy::default())
        .expect("mixed catalog");
    assert_eq!(parsed.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec!["ox-alpha-free"]);
    let document = normalize_pi_models_document(&json(r#"{"entries":{"opencode-go":{"models":[]}}}"#));
    let _ = document;
    let mut entries_by_provider = Object::new();
    entries_by_provider.insert("opencode-go", json(r#"{"models":[]}"#));
    let mut doc = Object::new();
    doc.insert("entries", Value::Object(entries_by_provider));
    let mut models_holder = Object::new();
    models_holder.insert("models", Value::Array(entries.clone()));
    let mut entries_object = Object::new();
    entries_object.insert("opencode-go", Value::Object(models_holder));
    let mut document = Object::new();
    document.insert("entries", Value::Object(entries_object));
    let normalized = normalize_pi_models_document(&Value::Object(document));
    let ids: Vec<String> = normalized
        .get("entries")
        .and_then(Value::as_object)
        .and_then(|entries| entries.get("opencode-go"))
        .and_then(|entry| entry.get("models"))
        .and_then(Value::as_array)
        .map(|models| models.iter().filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_owned)).collect())
        .unwrap_or_default();
    assert_eq!(ids, vec!["ox-alpha-free"]);
    assert!(
        parse_pi_remote_catalog(
            "opencode-go",
            &Value::Array(vec![with(json(r#"{"contextWindow":0}"#))]),
            &CatalogPolicy::default()
        )
        .is_err()
    );
}

/// ts: Ox Alpha publishes its native low, high, and max thinking contract
#[test]
fn ox_alpha_publishes_its_native_low_high_and_max_thinking_contract() {
    let metadata = aiden_providers::pi_metadata::pi_model_metadata_for("opencode-go", &ox_alpha());
    assert_eq!(metadata.source, "provider");
    assert_eq!(metadata.name, "Ox Alpha Free (Unlimited)");
    assert_eq!(metadata.model_type, "llm");
    assert!(metadata.vision);
    assert!(metadata.reasoning);
    assert_eq!(metadata.thinking_levels, Some(vec!["low", "high", "max"]));
    assert_eq!(metadata.thinking_can_disable, Some(false));
    assert_eq!(metadata.context_length, 1_000_000.0);
}

/// ts: OpenCode Go overlay publishes ox-alpha without sending provider credentials
#[test]
fn opencode_go_overlay_publishes_ox_alpha_without_sending_provider_credentials() {
    let store = Arc::new(memory_provider_store(None));
    let fetch = Arc::new(FakeFetch::new(move |_| {
        Ok(json_response(
            &{
                let mut keyed = Object::new();
                keyed.insert("ox-alpha-free", model_value(&ox_alpha()));
                Value::Object(keyed)
            },
            &[("etag", "\"catalog-v1\""), ("last-modified", "Wed, 23 Sep 2026 16:00:00 GMT")],
        ))
    }));
    let provider = overlay_with(opencode_go(), options_with_baseline(CHECKED_AT, fetch.clone()));
    refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: Some(api_key_credential("must-not-leak")) },
    )
    .expect("refresh");

    let requests = fetch.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://pi.dev/api/models/providers/opencode-go");
    assert_eq!(header(&requests[0], "authorization"), None);
    assert_eq!(header(&requests[0], "x-api-key"), None);
    assert_eq!(header(&requests[0], "cookie"), None);
    assert_eq!(header(&requests[0], "user-agent"), Some(AIDEN_PI_CATALOG_USER_AGENT));
    assert!(provider.models().iter().any(|model| model.id == "ox-alpha-free"));
    assert!(store.snapshot().expect("entry").models.iter().any(|model| model.id == "ox-alpha-free"));
}

/// ts: cached overlays hydrate offline and honor freshness unless force refreshed
#[test]
fn cached_overlays_hydrate_offline_and_honor_freshness_unless_force_refreshed() {
    let store = Arc::new(memory_provider_store(Some(entry(vec![ox_alpha()], CHECKED_AT, last_modified_1600()))));
    let fetches = Arc::new(AtomicUsize::new(0));
    let fetch = Arc::new(FakeFetch::new({
        let fetches = Arc::clone(&fetches);
        move |_| {
            fetches.fetch_add(1, Ordering::SeqCst);
            Ok(response(304, &[], ""))
        }
    }));
    let provider = overlay_with(
        opencode_go(),
        options_with_baseline(CHECKED_AT + PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS - 1, fetch),
    );
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
    assert!(provider.models().iter().any(|model| model.id == "ox-alpha-free"));
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions { allow_network: true, ..Default::default() })
        .expect("fresh");
    assert_eq!(fetches.load(Ordering::SeqCst), 0);
    refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect("forced");
    assert_eq!(fetches.load(Ordering::SeqCst), 1);
    assert!(provider.models().iter().any(|model| model.id == "ox-alpha-free"));
}

/// ts: fresh empty and negative catalog results do not refetch on every launch
#[test]
fn fresh_empty_and_negative_catalog_results_do_not_refetch_on_every_launch() {
    let checked_at = 1_790_352_000_000i64; // 2026-09-25T16:00:00Z
    let responses: Vec<Box<dyn Fn() -> FetchResponse + Send + Sync>> = vec![
        Box::new(|| json_response(&json("{}"), &[("last-modified", "Fri, 25 Sep 2026 15:59:00 GMT")])),
        Box::new(|| response(404, &[], "")),
        Box::new(|| response(501, &[], "")),
    ];
    for first_response in responses {
        let store = Arc::new(memory_provider_store(None));
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetch = Arc::new(FakeFetch::new({
            let fetches = Arc::clone(&fetches);
            move |_| {
                fetches.fetch_add(1, Ordering::SeqCst);
                Ok(first_response())
            }
        }));
        let provider = overlay_with(opencode_go(), options_with_baseline(checked_at, fetch));
        refresh_provider(
            provider.as_ref(),
            &store.provider,
            RefreshOptions { allow_network: true, ..Default::default() },
        )
        .expect("first");
        refresh_provider(
            provider.as_ref(),
            &store.provider,
            RefreshOptions { allow_network: true, ..Default::default() },
        )
        .expect("second");
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert_eq!(store.snapshot().expect("entry").models, Vec::<Model>::new());
    }
}

/// ts: conditional refresh sends only the safe ETag validator and keeps a 304 overlay
#[test]
fn conditional_refresh_sends_only_the_safe_etag_validator_and_keeps_a_304_overlay() {
    let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
        models: vec![ox_alpha()],
        checked_at: Some(CHECKED_AT),
        last_modified: Some(last_modified_1600()),
        etag: Some("\"catalog-v1\"".to_owned()),
    })));
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let fetch = Arc::new(FakeFetch::new({
        let seen = Arc::clone(&seen);
        move |request| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push((
                header(request, "if-none-match").map(str::to_owned),
                header(request, "if-modified-since").map(str::to_owned),
            ));
            Ok(response(304, &[], ""))
        }
    }));
    let provider = overlay_with(opencode_go(), options_with_baseline(CHECKED_AT, fetch));
    refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect("refresh");
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(seen[0].0.as_deref(), Some("\"catalog-v1\""));
    assert_eq!(seen[0].1, None);
    assert!(provider.models().iter().any(|model| model.id == "ox-alpha-free"));
}

/// ts: configured provider refresh is isolated and publishes before its caller continues
#[test]
fn configured_provider_refresh_is_isolated_and_publishes_before_its_caller_continues() {
    let template = opencode_go();
    let overlay = overlay_with(
        template.clone(),
        PiRemoteCatalogOptions {
            supported_apis: additional_aiden_pi_apis("opencode-go").into_iter().map(str::to_owned).collect(),
            clock: Some(fixed_clock(CHECKED_AT)),
            local_generated_at: Some(BASELINE_MS),
            fetch: Some(Arc::new(FakeFetch::new(move |_| {
                let mut luna = ox_alpha();
                luna.id = "gpt-5.6-luna".to_owned();
                luna.name = "GPT-5.6 Luna".to_owned();
                luna.api = "openai-responses".to_owned();
                let mut keyed = Object::new();
                keyed.insert("ox-alpha-free", model_value(&ox_alpha()));
                keyed.insert("gpt-5.6-luna", model_value(&luna));
                Ok(json_response(&Value::Object(keyed), &[("last-modified", "Wed, 23 Sep 2026 16:00:00 GMT")]))
            }))),
            ..Default::default()
        },
    );
    let registry = PiModelsRegistry::new();
    registry.set_provider(overlay);
    let credentials = Arc::new(InMemoryCredentialStore::new());
    credentials.modify("opencode-go", &|_| Ok(api_key_credential("configured"))).expect("configured");
    let memory = Arc::new(memory_provider_store(None));
    let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, memory.factory());
    options.provider_ids = Some(vec!["opencode-go".to_owned()]);
    let result = refresh_pi_catalogs(options);
    assert!(!result.aborted);
    assert!(result.errors.is_empty());
    assert!(registry.get_model("opencode-go", "ox-alpha-free").is_some());
    assert!(registry.get_model("opencode-go", "gpt-5.6-luna").is_some());
}

/// ts: catalog parser preserves OpenRouter's documented unknown-price sentinel
#[test]
fn catalog_parser_preserves_openrouters_documented_unknown_price_sentinel() {
    let mut model = model_value(&ox_alpha());
    {
        let object = model.as_object_mut().expect("model");
        object.insert("provider", Value::from("openrouter"));
        object.insert("cost", json(r#"{"input":-1000000,"output":-1000000,"cacheRead":0,"cacheWrite":0}"#));
    }
    let parsed = parse_pi_remote_catalog("openrouter", &Value::Array(vec![model.clone()]), &CatalogPolicy::default())
        .expect("sentinel accepted");
    assert_eq!(parsed[0].cost.input, -1_000_000.0);
    let mut invalid = model.clone();
    invalid
        .as_object_mut()
        .expect("model")
        .insert("cost", json(r#"{"input":-1,"output":0,"cacheRead":0,"cacheWrite":0}"#));
    assert!(parse_pi_remote_catalog("openrouter", &Value::Array(vec![invalid]), &CatalogPolicy::default()).is_err());
}

/// ts: catalog parser rejects duplicate ids, unsafe origins, credential headers, and unsupported APIs
#[test]
fn catalog_parser_rejects_duplicate_ids_unsafe_origins_credential_headers_and_unsupported_apis() {
    let model = model_value(&ox_alpha());
    let array = |value: Value| Value::Array(vec![value]);
    assert!(parse_pi_remote_catalog("opencode-go", &array(model.clone()), &CatalogPolicy::default()).is_ok());
    assert!(
        parse_pi_remote_catalog(
            "opencode-go",
            &Value::Array(vec![model.clone(), model.clone()]),
            &CatalogPolicy::default()
        )
        .is_err()
    );
    let mut http = model.clone();
    http.as_object_mut().expect("model").insert("baseUrl", Value::from("http://example.test/v1"));
    assert!(parse_pi_remote_catalog("opencode-go", &array(http), &CatalogPolicy::default()).is_err());
    let mut authorization = model.clone();
    authorization.as_object_mut().expect("model").insert("headers", json(r#"{"Authorization":"secret"}"#));
    assert!(parse_pi_remote_catalog("opencode-go", &array(authorization), &CatalogPolicy::default()).is_err());
    let mut unicode_header = model.clone();
    unicode_header.as_object_mut().expect("model").insert("headers", json(r#"{"Key":"value"}"#));
    assert!(parse_pi_remote_catalog("opencode-go", &array(unicode_header), &CatalogPolicy::default()).is_err());
    let mut compat = model.clone();
    compat.as_object_mut().expect("model").insert("compat", json(r#"{"nested":{"constructor":"poison"}}"#));
    assert!(parse_pi_remote_catalog("opencode-go", &array(compat), &CatalogPolicy::default()).is_err());
    let mut unknown_api = model.clone();
    unknown_api.as_object_mut().expect("model").insert("api", Value::from("unknown-api"));
    let policy = CatalogPolicy {
        allowed_apis: Some(["openai-responses".to_owned()].into_iter().collect()),
        ..Default::default()
    };
    assert!(parse_pi_remote_catalog("opencode-go", &array(unknown_api), &policy).is_err());
    let mut unsafe_origin = model.clone();
    unsafe_origin.as_object_mut().expect("model").insert("baseUrl", Value::from("https://evil.example/v1"));
    let origin = url::Url::parse(model.get("baseUrl").and_then(Value::as_str).expect("base url"))
        .expect("url")
        .origin()
        .ascii_serialization();
    let policy = CatalogPolicy { allowed_origins: Some([origin].into_iter().collect()), ..Default::default() };
    assert!(parse_pi_remote_catalog("opencode-go", &array(unsafe_origin), &policy).is_err());
}

/// ts: last-known-good catalog survives 404, 501, server errors, and malformed payloads
#[test]
fn last_known_good_catalog_survives_404_501_server_errors_and_malformed_payloads() {
    let responses: Vec<Box<dyn Fn() -> FetchResponse + Send + Sync>> = vec![
        Box::new(|| response(404, &[], "")),
        Box::new(|| response(501, &[], "")),
        Box::new(|| response(500, &[], "")),
        Box::new(|| json_response(&json(r#"{"models":"invalid"}"#), &[])),
    ];
    for make_response in responses {
        let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
            models: vec![ox_alpha()],
            checked_at: Some(CHECKED_AT),
            last_modified: Some(last_modified_1600()),
            etag: Some("\"old\"".to_owned()),
        })));
        let fetch = Arc::new(FakeFetch::new(move |_| Ok(make_response())));
        let provider = overlay_with(
            opencode_go(),
            options_with_baseline(CHECKED_AT + PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS, fetch),
        );
        refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
        drop(refresh_provider(
            provider.as_ref(),
            &store.provider,
            RefreshOptions { allow_network: true, force: true, credential: None },
        ));
        assert!(provider.models().iter().any(|model| model.id == "ox-alpha-free"));
        assert!(store.snapshot().expect("entry").models.iter().any(|model| model.id == "ox-alpha-free"));
    }
}

/// ts: minimum-version and oversized responses fail closed without replacing the cache
#[test]
fn minimum_version_and_oversized_responses_fail_closed_without_replacing_the_cache() {
    let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
        models: vec![ox_alpha()],
        checked_at: Some(1),
        last_modified: Some(last_modified_1600()),
        etag: None,
    })));
    let responses: Vec<Box<dyn Fn() -> FetchResponse + Send + Sync>> = vec![
        Box::new(|| {
            let mut keyed = Object::new();
            keyed.insert("ox-alpha-free", model_value(&ox_alpha()));
            json_response(&Value::Object(keyed), &[("x-pi-model-catalog-minimum-version", "999.0.0")])
        }),
        Box::new(|| response(200, &[("content-type", "application/json")], &"x".repeat(5 * 1024 * 1024 + 1))),
        Box::new(|| {
            let mut keyed = Object::new();
            keyed.insert("ox-alpha-free", model_value(&ox_alpha()));
            json_response(&Value::Object(keyed), &[("last-modified", "Thu, 01 Jan 2026 00:00:00 GMT")])
        }),
    ];
    for make_response in responses {
        let fetch = Arc::new(FakeFetch::new(move |_| Ok(make_response())));
        let provider = overlay_with(opencode_go(), options_with_baseline(CHECKED_AT, fetch));
        let result = refresh_provider(
            provider.as_ref(),
            &store.provider,
            RefreshOptions { allow_network: true, force: true, credential: None },
        );
        assert!(result.is_err());
        assert!(store.snapshot().expect("entry").models.iter().any(|model| model.id == "ox-alpha-free"));
    }
}

/// ts: an older valid catalog cannot roll back a newer cached generation
#[test]
fn an_older_valid_catalog_cannot_roll_back_a_newer_cached_generation() {
    let cached = ox_alpha();
    let store = Arc::new(memory_provider_store(Some(entry(vec![cached.clone()], CHECKED_AT, last_modified_1600()))));
    let fetch = Arc::new(FakeFetch::new({
        let cached = cached.clone();
        move |_| {
            let mut replacement = cached.clone();
            replacement.id = "replacement".to_owned();
            replacement.name = "Older replacement".to_owned();
            let mut keyed = Object::new();
            keyed.insert("replacement", model_value(&replacement));
            Ok(json_response(&Value::Object(keyed), &[("last-modified", "Wed, 23 Sep 2026 15:59:00 GMT")]))
        }
    }));
    let provider = overlay_with(opencode_go(), options_with_baseline(CHECKED_AT, fetch));
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
    let error = refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect_err("rejected");
    assert!(error.message().contains("older than the cached generation"), "{error}");
    assert_eq!(
        store.snapshot().expect("entry").models.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![cached.id.clone()]
    );
    assert_eq!(
        provider.models().iter().filter(|model| model.id == cached.id).map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![cached.id.clone()]
    );
}

/// ts: a future generation cannot poison the cache and a current catalog recovers it
#[test]
fn a_future_generation_cannot_poison_the_cache_and_a_current_catalog_recovers_it() {
    let now = 1_790_359_200_000i64; // 2026-09-25T18:00:00Z
    let poisoned = Model { id: "future-poison".to_owned(), name: "Future poison".to_owned(), ..ox_alpha() };
    let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
        models: vec![poisoned.clone()],
        checked_at: Some(now),
        last_modified: Some(253_402_300_799_000),
        etag: Some("\"future\"".to_owned()),
    })));
    let recovered = Model { id: "recovered".to_owned(), name: "Recovered".to_owned(), ..ox_alpha() };
    let fetch = Arc::new(FakeFetch::new({
        let recovered = recovered.clone();
        move |_| {
            let mut keyed = Object::new();
            keyed.insert("recovered", model_value(&recovered));
            Ok(json_response(&Value::Object(keyed), &[("last-modified", "Fri, 25 Sep 2026 17:59:00 GMT")]))
        }
    }));
    let provider = overlay_with(opencode_go(), options_with_baseline(now, fetch));
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
    assert!(!provider.models().iter().any(|model| model.id == poisoned.id));
    refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect("recovered");
    assert_eq!(
        store.snapshot().expect("entry").models.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![recovered.id.clone()]
    );
    assert!(provider.models().iter().any(|model| model.id == recovered.id));

    let future_fetch = Arc::new(FakeFetch::new({
        let poisoned = poisoned.clone();
        move |_| {
            let mut keyed = Object::new();
            keyed.insert("future-poison", model_value(&poisoned));
            Ok(json_response(&Value::Object(keyed), &[("last-modified", "Fri, 31 Dec 9999 23:59:59 GMT")]))
        }
    }));
    let future = overlay_with(opencode_go(), options_with_baseline(now, future_fetch));
    let error = refresh_provider(
        future.as_ref(),
        &memory_provider_store(None).provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect_err("future rejected");
    assert!(error.message().contains("invalid future generation timestamp"), "{error}");
}

/// ts: clock rollback retains the last-known-good catalog and its downgrade fence
#[test]
fn clock_rollback_retains_the_last_known_good_catalog_and_its_downgrade_fence() {
    let accepted_at = 1_790_359_200_000i64;
    let cached = Model { id: "newer-cached".to_owned(), name: "Newer cached".to_owned(), ..ox_alpha() };
    let store = Arc::new(memory_provider_store(Some(entry(vec![cached.clone()], accepted_at, 1_790_359_140_000))));
    let older = Model { id: "older-remote".to_owned(), name: "Older remote".to_owned(), ..ox_alpha() };
    let fetch = Arc::new(FakeFetch::new(move |_| {
        let mut keyed = Object::new();
        keyed.insert("older-remote", model_value(&older));
        Ok(json_response(&Value::Object(keyed), &[("last-modified", "Fri, 25 Sep 2026 16:59:00 GMT")]))
    }));
    let provider = overlay_with(opencode_go(), options_with_baseline(1_790_355_600_000, fetch));
    refresh_provider(provider.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
    assert!(provider.models().iter().any(|model| model.id == cached.id));
    let error = refresh_provider(
        provider.as_ref(),
        &store.provider,
        RefreshOptions { allow_network: true, force: true, credential: None },
    )
    .expect_err("downgrade rejected");
    assert!(error.message().contains("older than the cached generation"));
    assert_eq!(
        store.snapshot().expect("entry").models.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![cached.id.clone()]
    );
}

/// ts: clock-rollback revalidation retains its acceptance boundary across restart
#[test]
fn clock_rollback_revalidation_retains_its_acceptance_boundary_across_restart() {
    let accepted_at = 1_790_359_200_000i64;
    let rolled_back_now = 1_790_355_600_000i64;
    let cached = Model { id: "rollback-cached".to_owned(), name: "Rollback cached".to_owned(), ..ox_alpha() };
    let responses: Vec<Box<dyn Fn() -> FetchResponse + Send + Sync>> = vec![
        Box::new(|| response(304, &[], "")),
        Box::new(|| response(404, &[], "")),
        Box::new(|| response(501, &[], "")),
    ];
    for make_response in responses {
        let store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
            models: vec![cached.clone()],
            checked_at: Some(accepted_at),
            last_modified: Some(1_790_359_140_000),
            etag: Some("\"accepted\"".to_owned()),
        })));
        let fetch = Arc::new(FakeFetch::new(move |_| Ok(make_response())));
        let provider = overlay_with(opencode_go(), options_with_baseline(rolled_back_now, fetch));
        refresh_provider(
            provider.as_ref(),
            &store.provider,
            RefreshOptions { allow_network: true, force: true, credential: None },
        )
        .expect("revalidation");
        assert_eq!(store.snapshot().expect("entry").checked_at, Some(accepted_at));

        let restarted = overlay_with(
            opencode_go(),
            PiRemoteCatalogOptions {
                clock: Some(fixed_clock(rolled_back_now)),
                local_generated_at: Some(BASELINE_MS),
                ..Default::default()
            },
        );
        refresh_provider(restarted.as_ref(), &store.provider, RefreshOptions::default()).expect("offline");
        assert!(restarted.models().iter().any(|model| model.id == cached.id));
    }
}

/// ts: renderer catalog errors contain only bounded app-owned copy
#[test]
fn renderer_catalog_errors_contain_only_bounded_app_owned_copy() {
    let secret = "sk-upstream-token-canary";
    let errors = vec![("radius\n<script>".to_owned(), PiError::new(format!("upstream reflected {secret}")))];
    let projected = project_pi_catalog_refresh_errors(&errors);
    assert_eq!(
        projected,
        vec![ProjectedPiCatalogRefreshError {
            provider_id: "radiusscript".to_owned(),
            message: "Catalog refresh failed. Cached models were kept.".to_owned(),
        }]
    );
    let text = aiden_json::to_string(&Value::Array(
        projected
            .iter()
            .map(|error| {
                let mut object = Object::new();
                object.insert("providerId", Value::from(error.provider_id.as_str()));
                object.insert("message", Value::from(error.message.as_str()));
                Value::Object(object)
            })
            .collect(),
    ));
    assert!(!text.contains(secret));
    assert!(!text.contains("<script>"));
}

/// ts: persisted Pi catalog normalization strips unsafe entries and validators
#[test]
fn persisted_pi_catalog_normalization_strips_unsafe_entries_and_validators() {
    let model = model_value(&ox_alpha());
    let mut model_with_cookie = model.clone();
    model_with_cookie.as_object_mut().expect("model").insert("headers", json(r#"{"Cookie":"secret"}"#));
    let mut entries = Object::new();
    entries.insert(
        "opencode-go",
        json(&format!(
            r#"{{"models":[{}],"checkedAt":123,"lastModified":456,"etag":"\"safe\""}}"#,
            aiden_json::to_string(&model)
        )),
    );
    entries.insert("../unsafe", json(&format!(r#"{{"models":[{}]}}"#, aiden_json::to_string(&model))));
    entries.insert("poisoned", json(&format!(r#"{{"models":[{}]}}"#, aiden_json::to_string(&model_with_cookie))));
    let mut source = Object::new();
    source.insert("version", Value::Number(999.0));
    source.insert("entries", Value::Object(entries));
    let normalized = normalize_pi_models_document(&Value::Object(source));
    assert_eq!(normalized.get("version").and_then(Value::as_f64), Some(1.0));
    let normalized_entries = normalized.get("entries").and_then(Value::as_object).expect("entries");
    assert_eq!(normalized_entries.keys().cloned().collect::<Vec<_>>(), vec!["opencode-go"]);
    assert_eq!(
        normalized_entries.get("opencode-go").and_then(|entry| entry.get("etag")).and_then(Value::as_str),
        Some("\"safe\"")
    );
}

/// ts: Azure cached catalogs migrate on disk and deletion cannot resurrect the old identity
#[test]
fn azure_cached_catalogs_migrate_on_disk_and_deletion_cannot_resurrect_the_old_identity() {
    let root = aiden_testkit::TempRoot::new();
    let directory = root.user_data();
    let open = || {
        let options = aiden_fs::DataStoreOptions::<Value> {
            normalize: Some(Arc::new(normalize_pi_models_document)),
            is_safe: Some(Arc::new(safe_pi_models_document)),
            ..Default::default()
        };
        let root: Arc<dyn Fn() -> std::path::PathBuf + Send + Sync> = {
            let directory = directory.clone();
            Arc::new(move || directory.clone())
        };
        aiden_fs::DataStore::new(PI_MODELS_STORE_FILE, normalize_pi_models_document(&json("{}")), root, options)
    };
    let disk = open();
    let azure_model = Model { provider: "azure-openai-responses".to_owned(), ..opencode_go_template() };
    let entry_value = entry_to_value(&ModelsStoreEntry {
        models: vec![azure_model],
        checked_at: Some(1234),
        last_modified: None,
        etag: None,
    });
    disk.mutate(|document| {
        let mut entries = Object::new();
        entries.insert("azure-openai-responses", entry_value.clone());
        let mut next = Object::new();
        next.insert("version", Value::Number(1.0));
        next.insert("entries", Value::Object(entries));
        *document = Value::Object(next);
        Ok(())
    })
    .expect("seed");
    let backing = PiModelsBackingStore::new(Arc::new(open()));
    let entry = backing.read("azure").expect("read").expect("entry");
    assert_eq!(entry.models[0].provider, "azure");
    assert_eq!(entry.models[0].api, opencode_go_template().api);
    assert_eq!(entry.checked_at, Some(1234));
    assert!(
        open()
            .load()
            .expect("load")
            .get("entries")
            .and_then(Value::as_object)
            .is_some_and(|entries| !entries.contains_key("azure-openai-responses"))
    );
    backing.delete("azure", None).expect("delete");
    assert!(PiModelsBackingStore::new(Arc::new(open())).read("azure").expect("read").is_none());
}

/// ts: piModelMetadataFor projects Gemini 4 xhigh on google and google-vertex while keeping carbon capped at high
#[test]
fn pi_model_metadata_for_projects_gemini_4_xhigh_on_google_and_google_vertex_while_keeping_carbon_capped_at_high() {
    let hydrogen = Model {
        id: "gemini-4-hydrogen".to_owned(),
        name: "Gemini 4 Hydrogen".to_owned(),
        api: "google-generative-ai".to_owned(),
        provider: "google".to_owned(),
        reasoning: true,
        thinking_level_map: Some(object(
            r#"{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":"xhigh","max":null}"#,
        )),
        ..ox_alpha()
    };
    let carbon = Model {
        id: "gemini-4-carbon".to_owned(),
        name: "Gemini 4 Carbon".to_owned(),
        thinking_level_map: Some(object(
            r#"{"off":null,"minimal":null,"low":"low","medium":"medium","high":"high","xhigh":null,"max":null}"#,
        )),
        ..hydrogen.clone()
    };
    assert_eq!(
        aiden_providers::pi_metadata::pi_model_metadata_for("google", &hydrogen).thinking_levels,
        Some(vec!["off", "low", "medium", "high", "xhigh"])
    );
    assert_eq!(
        aiden_providers::pi_metadata::pi_model_metadata_for("google", &hydrogen).thinking_can_disable,
        Some(false)
    );
    assert_eq!(
        aiden_providers::pi_metadata::pi_model_metadata_for("google", &carbon).thinking_levels,
        Some(vec!["off", "low", "medium", "high"])
    );
    assert_eq!(
        aiden_providers::pi_metadata::pi_model_metadata_for(
            "google-vertex",
            &Model { api: "google-vertex".to_owned(), provider: "google-vertex".to_owned(), ..hydrogen.clone() }
        )
        .thinking_levels,
        Some(vec!["low", "medium", "high", "xhigh"])
    );
}

// ---------------------------------------------------------------------------
// Ownership, publication and startup hydration

struct Gate {
    open: Mutex<bool>,
    wake: std::sync::Condvar,
}

impl Gate {
    fn new() -> Self {
        Self { open: Mutex::new(false), wake: std::sync::Condvar::new() }
    }
    fn close(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            open = self.wake.wait(open).unwrap_or_else(PoisonError::into_inner);
        }
    }
    fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }
}

struct Signal {
    reached: Sender<()>,
    wait: Mutex<Receiver<()>>,
}

impl Signal {
    fn new() -> Self {
        let (reached, wait) = std::sync::mpsc::channel();
        Self { reached, wait: Mutex::new(wait) }
    }
    fn fire(&self) {
        self.reached.send(()).unwrap_or(());
    }
    fn wait(&self) {
        self.wait.lock().unwrap_or_else(PoisonError::into_inner).recv().expect("signal reached");
    }
}

fn provider_with(
    id: &str,
    refresh: impl Fn(RefreshModelsContext<'_>) -> Result<(), PiError> + Send + Sync + 'static,
) -> Arc<StaticProvider> {
    Arc::new(StaticProvider::new(id, "", aiden_pi_ai::catalog::pinned_models("opencode-go")).with_refresh(refresh))
}

fn configured_credentials(provider_ids: &[&str]) -> Arc<InMemoryCredentialStore> {
    let credentials = InMemoryCredentialStore::new();
    for id in provider_ids {
        credentials.modify(id, &|_| Ok(api_key_credential("configured"))).expect("configured");
    }
    Arc::new(credentials)
}

/// ts: provider-scoped refresh isolates failures and aborts a hung provider promptly
#[test]
fn provider_scoped_refresh_isolates_failures_and_aborts_a_hung_provider_promptly() {
    let registry = PiModelsRegistry::new();
    let gate = Arc::new(Gate::new());
    let entered = Arc::new(Signal::new());
    let broken_entered = Arc::new(Signal::new());
    registry.set_provider(provider_with("ok-provider", |_| Ok(())));
    {
        let broken_entered = Arc::clone(&broken_entered);
        registry.set_provider(provider_with("broken-provider", move |_| {
            broken_entered.fire();
            Err(PiError::new("offline"))
        }));
    }
    {
        let gate = Arc::clone(&gate);
        let entered = Arc::clone(&entered);
        registry.set_provider(provider_with("hung-provider", move |_| {
            entered.fire();
            gate.close();
            Ok(())
        }));
    }
    let credentials = configured_credentials(&["ok-provider", "broken-provider", "hung-provider"]);
    let (controller, signal) = abort_controller();
    let memory = Arc::new(memory_provider_store(None));
    let worker = {
        let registry = registry.clone();
        let credentials = Arc::clone(&credentials);
        let factory = memory.factory();
        std::thread::spawn(move || {
            let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, factory);
            options.provider_ids =
                Some(vec!["ok-provider".to_owned(), "broken-provider".to_owned(), "hung-provider".to_owned()]);
            options.signal = signal;
            refresh_pi_catalogs(options)
        })
    };
    entered.wait();
    broken_entered.wait();
    // `setTimeout(() => controller.abort(), 10)`: the broken provider has settled by then.
    let (_timer, timer) = std::sync::mpsc::channel::<()>();
    timer.recv_timeout(std::time::Duration::from_millis(10)).ok();
    controller.abort();
    let result = worker.join().expect("refresh thread");
    assert!(result.aborted);
    assert!(result.error("broken-provider").is_some_and(|error| error.message().contains("offline")));
    gate.open();
}

/// ts: provider-scoped refresh aborts a non-mutating auth check without invoking OAuth resolution
#[test]
fn provider_scoped_refresh_aborts_a_non_mutating_auth_check_without_invoking_oauth_resolution() {
    let registry = PiModelsRegistry::new();
    let gate = Arc::new(Gate::new());
    let entered = Arc::new(Signal::new());
    let rotations = Arc::new(AtomicUsize::new(0));
    let auth = AuthConfig {
        api_key: Some(ApiKeyAuth {
            name: "Hung".to_owned(),
            resolve: {
                let gate = Arc::clone(&gate);
                let entered = Arc::clone(&entered);
                Arc::new(move |_| {
                    entered.fire();
                    gate.close();
                    Ok(None)
                })
            },
        }),
        oauth: Some(OAuthAuth {
            name: "Synthetic OAuth".to_owned(),
            login: Arc::new(|| Ok(api_key_credential("login"))),
            refresh: {
                let rotations = Arc::clone(&rotations);
                Arc::new(move |credential| {
                    rotations.fetch_add(1, Ordering::SeqCst);
                    Ok(credential.clone())
                })
            },
            to_auth: Arc::new(|_| Ok(json("null"))),
        }),
    };
    let provider = StaticProvider::new("hung-auth", "", Vec::new()).with_auth(auth).with_refresh(|_| Ok(()));
    registry.set_provider(Arc::new(provider));
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let memory = Arc::new(memory_provider_store(None));
    let (controller, signal) = abort_controller();
    let worker = {
        let registry = registry.clone();
        let credentials = Arc::clone(&credentials);
        let factory = memory.factory();
        std::thread::spawn(move || {
            let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, factory);
            options.provider_ids = Some(vec!["hung-auth".to_owned()]);
            options.signal = signal;
            refresh_pi_catalogs(options)
        })
    };
    entered.wait();
    controller.abort();
    let result = worker.join().expect("refresh thread");
    assert!(result.aborted);
    assert_eq!(result.error("hung-auth").map(PiError::name), Some("AbortError"));
    assert_eq!(rotations.load(Ordering::SeqCst), 0);
    gate.open();
}

/// ts: post-write validation errors retire the entry before a queued native publisher
#[test]
fn post_write_validation_errors_retire_the_entry_before_a_queued_native_publisher() {
    struct RecordingBacking {
        inner: MemoryBacking,
        log: Mutex<Vec<&'static str>>,
    }
    impl CatalogBacking for RecordingBacking {
        fn read(&self, provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
            self.inner.read(provider_id)
        }
        fn write(
            &self,
            provider_id: &str,
            entry: &ModelsStoreEntry,
            receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            self.log.lock().unwrap_or_else(PoisonError::into_inner).push("write");
            self.inner.write(provider_id, entry, receipt)
        }
        fn delete(&self, provider_id: &str, receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
            self.log.lock().unwrap_or_else(PoisonError::into_inner).push("delete");
            self.inner.delete(provider_id, receipt)
        }
    }

    let backing = Arc::new(RecordingBacking { inner: MemoryBacking::new(None), log: Mutex::new(Vec::new()) });
    let owned = Arc::new(OwnedPiModelsStore::new(Arc::clone(&backing) as Arc<dyn CatalogBacking>));
    let checks = Arc::new(AtomicUsize::new(0));
    let validating = Arc::new(Signal::new());
    let release = Arc::new(Gate::new());
    let obsolete = {
        let owned = Arc::clone(&owned);
        let checks = Arc::clone(&checks);
        let validating = Arc::clone(&validating);
        let release = Arc::clone(&release);
        std::thread::spawn(move || {
            let can_publish = move || {
                if checks.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                    validating.fire();
                    release.close();
                    return Err(PiError::new("keychain unavailable"));
                }
                Ok(true)
            };
            owned.provider_store("radius").publish(
                Publication::persist(Persist::Entry(ModelsStoreEntry {
                    models: Vec::new(),
                    checked_at: Some(1),
                    ..Default::default()
                })),
                &can_publish,
                &|| true,
            )
        })
    };
    validating.wait();
    let latest = ModelsStoreEntry { models: Vec::new(), checked_at: Some(2), ..Default::default() };
    let queued = {
        let owned = Arc::clone(&owned);
        let latest = latest.clone();
        std::thread::spawn(move || owned.models_store().write("radius", latest, None))
    };
    while owned.queued_operations("radius") < 1 {
        std::thread::yield_now();
    }
    release.open();
    let result = obsolete.join().expect("publish thread");
    assert!(result.is_err_and(|error| error.message().contains("keychain unavailable")));
    queued.join().expect("queued write thread").expect("queued write");
    assert_eq!(*backing.log.lock().unwrap_or_else(PoisonError::into_inner), vec!["write", "delete", "write"]);
    assert_eq!(backing.inner.snapshot(), Some(latest));
}

/// ts: failed retirement quarantines same-process hydration until a confirmed replacement
#[test]
fn failed_retirement_quarantines_same_process_hydration_until_a_confirmed_replacement() {
    struct UncertainBacking {
        entry: Mutex<Option<ModelsStoreEntry>>,
        storage_failed: Mutex<bool>,
        writes: Mutex<usize>,
    }
    impl CatalogBacking for UncertainBacking {
        fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
            Ok(self.entry.lock().unwrap_or_else(PoisonError::into_inner).clone())
        }
        fn write(
            &self,
            _provider_id: &str,
            entry: &ModelsStoreEntry,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            let storage_failed = *self.storage_failed.lock().unwrap_or_else(PoisonError::into_inner);
            let mut writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
            *writes += 1;
            if storage_failed && *writes > 1 {
                return Err(PiError::new("replacement unavailable"));
            }
            *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = Some(entry.clone());
            if storage_failed {
                return Err(PiError::new("uncertain initial write"));
            }
            Ok(())
        }
        fn delete(
            &self,
            _provider_id: &str,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            if *self.storage_failed.lock().unwrap_or_else(PoisonError::into_inner) {
                return Err(PiError::new("delete unavailable"));
            }
            *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = None;
            Ok(())
        }
    }
    let backing =
        Arc::new(UncertainBacking { entry: Mutex::new(None), storage_failed: Mutex::new(true), writes: Mutex::new(0) });
    let owned = Arc::new(OwnedPiModelsStore::new(backing.clone()));
    let result = owned.provider_store("radius").publish(
        Publication::persist(Persist::Entry(ModelsStoreEntry {
            models: vec![Model { provider: "radius".to_owned(), id: "uncertain-model".to_owned(), ..ox_alpha() }],
            ..Default::default()
        })),
        &|| Ok(true),
        &|| true,
    );
    assert!(result.is_err_and(|error| error.cause().is_some_and(|cause| cause.message() == "uncertain initial write")));
    assert!(backing.entry.lock().unwrap_or_else(PoisonError::into_inner).is_some());

    let offline = PiModelsRegistry::new();
    offline.set_provider(Arc::new(AccountCatalogProvider::pinned("radius")));
    let credentials = InMemoryCredentialStore::new();
    let models_store = owned.models_store();
    offline.refresh(&NativeRefresh {
        provider_ids: Some(vec!["radius".to_owned()]),
        force: true,
        allow_network: false,
        auth_context: &AuthContext::default(),
        credentials: &credentials,
        store: models_store.as_ref(),
        signal: CancelToken::new(),
    });
    assert!(offline.get_model("radius", "uncertain-model").is_none());

    *backing.storage_failed.lock().unwrap_or_else(PoisonError::into_inner) = false;
    let replacement = ModelsStoreEntry { models: Vec::new(), checked_at: Some(5), ..Default::default() };
    owned.models_store().write("radius", replacement.clone(), None).expect("replacement");
    assert_eq!(owned.models_store().read("radius", None).expect("read"), Some(replacement));
}

/// ts: queued native catalog ${operation} observes cancellation before touching storage
#[test]
fn queued_native_catalog_operations_observe_cancellation_before_touching_storage() {
    struct CountingBacking {
        calls: Arc<AtomicUsize>,
        entry: Mutex<Option<ModelsStoreEntry>>,
    }
    impl CatalogBacking for CountingBacking {
        fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.entry.lock().unwrap_or_else(PoisonError::into_inner).clone())
        }
        fn write(
            &self,
            _provider_id: &str,
            entry: &ModelsStoreEntry,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = Some(entry.clone());
            Ok(())
        }
        fn delete(
            &self,
            _provider_id: &str,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.entry.lock().unwrap_or_else(PoisonError::into_inner) = None;
            Ok(())
        }
    }
    for operation in ["read", "write", "delete"] {
        let calls = Arc::new(AtomicUsize::new(0));
        let backing = Arc::new(CountingBacking {
            calls: Arc::clone(&calls),
            entry: Mutex::new(Some(ModelsStoreEntry { models: Vec::new(), checked_at: Some(1), ..Default::default() })),
        });
        let owned = Arc::new(OwnedPiModelsStore::new(backing.clone()));
        let gate = Arc::new(Gate::new());
        let entered = Arc::new(Signal::new());
        let active_owned = Arc::clone(&owned);
        let active_gate = Arc::clone(&gate);
        let active_entered = Arc::clone(&entered);
        let active = std::thread::spawn(move || {
            active_owned.provider_store("radius").publish(
                Publication::persist(Persist::Unchanged),
                &|| {
                    active_entered.fire();
                    active_gate.close();
                    Ok(true)
                },
                &|| true,
            )
        });
        entered.wait();
        let (controller, signal) = abort_controller();
        let queued_owned = Arc::clone(&owned);
        let queued = std::thread::spawn(move || match operation {
            "write" => queued_owned.models_store().write(
                "radius",
                ModelsStoreEntry { models: Vec::new(), checked_at: Some(2), ..Default::default() },
                Some(&signal),
            ),
            "delete" => queued_owned.models_store().delete("radius", Some(&signal)),
            _ => queued_owned.models_store().read("radius", Some(&signal)).map(|_| ()),
        });
        controller.abort();
        gate.open();
        drop(active.join().expect("active publish"));
        let result = queued.join().expect("queued op");
        assert!(matches!(&result, Err(error) if error.name() == "AbortError"), "{operation}: {result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{operation} touched storage");
        assert_eq!(
            backing.entry.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            Some(ModelsStoreEntry { models: Vec::new(), checked_at: Some(1), ..Default::default() })
        );
    }
}

/// ts: ${allowNetwork ? "full" : "offline"} refresh distinguishes ${failRead ? "failed" : "missing"} credentials
#[test]
fn full_and_offline_refresh_distinguish_failed_from_missing_credentials() {
    struct FailingStore {
        inner: InMemoryCredentialStore,
        fail: bool,
    }
    impl CredentialStore for FailingStore {
        fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
            if self.fail {
                return Err(PiError::new("synthetic keychain unavailable"));
            }
            self.inner.read(provider_id)
        }
        fn modify(
            &self,
            provider_id: &str,
            modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
        ) -> Result<Credential, PiError> {
            self.inner.modify(provider_id, modify)
        }
        fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
            self.inner.list()
        }
        fn delete(&self, provider_id: &str) -> Result<(), PiError> {
            self.inner.delete(provider_id)
        }
    }
    for allow_network in [false, true] {
        for fail_read in [false, true] {
            let credentials = Arc::new(FailingStore { inner: InMemoryCredentialStore::new(), fail: fail_read });
            let registry = PiModelsRegistry::new();
            let radius = AccountCatalogProvider::pinned("radius").with_auth(AuthConfig {
                api_key: Some(ApiKeyAuth { name: "Unconfigured".to_owned(), resolve: Arc::new(|_| Ok(None)) }),
                oauth: None,
            });
            registry.set_provider(Arc::new(radius));
            let cached = Model { provider: "radius".to_owned(), id: "cached-model".to_owned(), ..ox_alpha() };
            let memory = Arc::new(memory_provider_store(Some(ModelsStoreEntry::models(vec![cached.clone()]))));
            let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, memory.factory());
            options.allow_network = allow_network;
            let result = refresh_pi_catalogs(options);
            assert!(!result.aborted);
            if fail_read {
                assert_eq!(result.errors.len(), 1);
                let error = result.error("radius").expect("radius error");
                assert!(error.message().contains("Credential store read failed"));
                assert_eq!(error.cause().map(PiError::message), Some("synthetic keychain unavailable"));
                assert!(registry.get_model("radius", &cached.id).is_none());
            } else {
                assert!(result.errors.is_empty());
                assert!(registry.get_model("radius", &cached.id).is_some());
            }
            assert_eq!(memory.snapshot().expect("stored").models, vec![cached]);
        }
    }
}

/// ts: offline guarded refresh does not resolve the supplied custom auth context
#[test]
fn offline_guarded_refresh_does_not_resolve_the_supplied_custom_auth_context() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let auth_context = AuthContext {
        env: Arc::new(|_| panic!("offline env resolution")),
        file_exists: Arc::new(|_| panic!("offline file resolution")),
    };
    let registry = PiModelsRegistry::new();
    let offline = Arc::new(AtomicUsize::new(0));
    {
        let offline = Arc::clone(&offline);
        registry.set_provider(provider_with("opencode-go", move |context| {
            assert!(!context.allow_network);
            offline.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }));
    }
    let memory = Arc::new(memory_provider_store(None));
    let native = registry.refresh(&NativeRefresh {
        provider_ids: None,
        force: true,
        allow_network: false,
        auth_context: &auth_context,
        credentials: credentials.as_ref(),
        store: &FactoryModelsStore::new(memory.factory()),
        signal: CancelToken::new(),
    });
    assert!(native.errors.is_empty());
    let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, memory.factory());
    options.auth_context = Some(&auth_context);
    options.allow_network = false;
    assert!(refresh_pi_catalogs(options).errors.is_empty());
    assert_eq!(offline.load(Ordering::SeqCst), 2);
}

/// ts: ${mode} catalog preserves native OAuth policy for ${expires === 0 ? "expired" : "valid"} credentials
#[test]
fn catalog_preserves_native_oauth_policy_for_expired_and_valid_credentials() {
    let now = {
        use aiden_core::Clock;
        aiden_core::SystemClock::new().now_ms()
    };
    for mode in ["full", "scoped", "offline"] {
        for expires in [0, now + 3_600_000] {
            let credentials: Arc<dyn CredentialStore> = Arc::new(InMemoryCredentialStore::new());
            let original = oauth_credential("old-access", "synthetic", expires);
            let rotated = oauth_credential("rotated-access", "synthetic", now + 3_600_000);
            let rotations = Arc::new(AtomicUsize::new(0));
            let published = Arc::new(AtomicUsize::new(0));
            let network_phases = Arc::new(AtomicUsize::new(0));
            let registry = PiModelsRegistry::new();
            let auth = AuthConfig {
                api_key: None,
                oauth: Some(OAuthAuth {
                    name: "Synthetic OAuth".to_owned(),
                    login: {
                        let original = original.clone();
                        Arc::new(move || Ok(original.clone()))
                    },
                    refresh: {
                        let rotated = rotated.clone();
                        let rotations = Arc::clone(&rotations);
                        Arc::new(move |_| {
                            rotations.fetch_add(1, Ordering::SeqCst);
                            Ok(rotated.clone())
                        })
                    },
                    to_auth: Arc::new(|_| Err(PiError::new("Catalog refresh does not resolve inference auth"))),
                }),
            };
            registry.set_provider(Arc::new(
                StaticProvider::new("opencode-go", "", aiden_pi_ai::catalog::pinned_models("opencode-go"))
                    .with_auth(auth)
                    .with_refresh({
                        let original = original.clone();
                        let rotated = rotated.clone();
                        let network_phases = Arc::clone(&network_phases);
                        let published = Arc::clone(&published);
                        move |context| {
                            if !context.allow_network {
                                return Ok(());
                            }
                            network_phases.fetch_add(1, Ordering::SeqCst);
                            let expected = if mode == "full" && expires == 0 { &rotated } else { &original };
                            assert_eq!(context.credential.as_ref(), Some(expected));
                            if (context.publish)(Publication::persist(Persist::Entry(ModelsStoreEntry {
                                models: Vec::new(),
                                checked_at: Some(1),
                                ..Default::default()
                            })))? {
                                published.fetch_add(1, Ordering::SeqCst);
                            }
                            Ok(())
                        }
                    }),
            ));
            credentials.modify("opencode-go", &|_| Ok(original.clone())).expect("seed");
            let memory = Arc::new(memory_provider_store(None));
            let mut options = RefreshPiCatalogsOptions::new(&registry, Arc::clone(&credentials), memory.factory());
            options.provider_ids = if mode == "scoped" { Some(vec!["opencode-go".to_owned()]) } else { None };
            options.allow_network = mode != "offline";
            let result = refresh_pi_catalogs(options);
            assert!(result.errors.is_empty(), "{mode}/{expires}: {result:?}");
            assert_eq!(
                rotations.load(Ordering::SeqCst),
                usize::from(mode == "full" && expires == 0),
                "{mode}/{expires}"
            );
            assert_eq!(network_phases.load(Ordering::SeqCst), usize::from(mode != "offline"));
            assert_eq!(published.load(Ordering::SeqCst), usize::from(mode != "offline"));
            assert_eq!(
                credentials.read("opencode-go").expect("read"),
                Some(if rotations.load(Ordering::SeqCst) == 1 { rotated } else { original })
            );
        }
    }
}

/// ts: scoped catalog cancellation fences a hung publication credential check
#[test]
fn scoped_catalog_cancellation_fences_a_hung_publication_credential_check() {
    struct BlockingStore {
        inner: InMemoryCredentialStore,
        publishing: Arc<Mutex<bool>>,
        checking: Arc<Signal>,
        release: Arc<Gate>,
    }
    impl CredentialStore for BlockingStore {
        fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
            if *self.publishing.lock().unwrap_or_else(PoisonError::into_inner) {
                self.checking.fire();
                self.release.close();
            }
            self.inner.read(provider_id)
        }
        fn modify(
            &self,
            provider_id: &str,
            modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
        ) -> Result<Credential, PiError> {
            self.inner.modify(provider_id, modify)
        }
        fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
            self.inner.list()
        }
        fn delete(&self, provider_id: &str) -> Result<(), PiError> {
            self.inner.delete(provider_id)
        }
    }
    let publishing = Arc::new(Mutex::new(false));
    let checking = Arc::new(Signal::new());
    let release = Arc::new(Gate::new());
    let credentials = Arc::new(BlockingStore {
        inner: InMemoryCredentialStore::new(),
        publishing: Arc::clone(&publishing),
        checking: Arc::clone(&checking),
        release: Arc::clone(&release),
    });
    credentials.inner.modify("opencode-go", &|_| Ok(api_key_credential("synthetic"))).expect("seed");
    let updates = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::new(Mutex::new(None::<bool>));
    let finished = Arc::new(Signal::new());
    let registry = PiModelsRegistry::new();
    registry.set_provider(provider_with("opencode-go", {
        let publishing = Arc::clone(&publishing);
        let accepted = Arc::clone(&accepted);
        let updates = Arc::clone(&updates);
        let finished = Arc::clone(&finished);
        move |context| {
            *publishing.lock().unwrap_or_else(PoisonError::into_inner) = true;
            let result = (context.publish)(Publication::with_update(
                Persist::Entry(ModelsStoreEntry { models: Vec::new(), checked_at: Some(1), ..Default::default() }),
                {
                    let updates = Arc::clone(&updates);
                    move || {
                        updates.fetch_add(1, Ordering::SeqCst);
                    }
                },
            ))?;
            *accepted.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
            finished.fire();
            Ok(())
        }
    }));
    let memory = Arc::new(memory_provider_store(None));
    let (controller, signal) = abort_controller();
    let worker = {
        let registry = registry.clone();
        let credentials = Arc::clone(&credentials);
        let factory = memory.factory();
        std::thread::spawn(move || {
            let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, factory);
            options.provider_ids = Some(vec!["opencode-go".to_owned()]);
            options.signal = signal;
            refresh_pi_catalogs(options)
        })
    };
    checking.wait();
    controller.abort();
    let result = worker.join().expect("refresh thread");
    assert!(result.aborted);
    release.open();
    finished.wait();
    let accepted = *accepted.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(accepted, Some(false));
    assert!(memory.snapshot().is_none());
    assert_eq!(updates.load(Ordering::SeqCst), 0);
}

/// ts: stale launch refresh selects only stale pi.dev overlays
#[test]
fn stale_launch_refresh_selects_only_stale_pi_dev_overlays() {
    let now = 1_790_359_200_000i64;
    let stale =
        overlay_with(opencode_go(), PiRemoteCatalogOptions { clock: Some(fixed_clock(now)), ..Default::default() });
    let fresh_provider = Arc::new(StaticProvider::new(
        "fresh-overlay",
        "https://opencode.ai/inference/go/anthropic",
        aiden_pi_ai::catalog::pinned_models("opencode-go"),
    ));
    let fresh =
        overlay_with(fresh_provider, PiRemoteCatalogOptions { clock: Some(fixed_clock(now)), ..Default::default() });
    let radius = Arc::new(StaticProvider::pinned("radius"));
    let concentrate = Arc::new(StaticProvider::new("concentrate", "https://concentrate.invalid", Vec::new()));
    let stale_store = Arc::new(memory_provider_store(None));
    let fresh_store = Arc::new(memory_provider_store(Some(ModelsStoreEntry {
        models: Vec::new(),
        checked_at: Some(now - 1_000),
        ..Default::default()
    })));
    let stores: std::collections::HashMap<String, Arc<dyn ProviderCatalogStore>> =
        [(stale.id().to_owned(), stale_store.provider.clone()), (fresh.id().to_owned(), fresh_store.provider.clone())]
            .into_iter()
            .collect();
    let factory: ProviderStoreFactory = {
        let stores = Arc::new(stores);
        let memory: Arc<dyn ProviderCatalogStore> = memory_provider_store(None).provider;
        Arc::new(move |id: &str| stores.get(id).cloned().unwrap_or_else(|| Arc::clone(&memory)))
    };
    let providers: Vec<Arc<dyn CatalogProvider>> =
        vec![stale.clone(), fresh.clone(), radius.clone(), concentrate.clone()];
    let ids = stale_catalog_provider_ids(&providers, &factory);
    assert!(!ids.contains(&"radius".to_owned()));
    assert!(!ids.contains(&"concentrate".to_owned()));
    assert_eq!(ids, vec![stale.id().to_owned()]);
    assert!(ids.iter().all(|id| providers.iter().find(|p| p.id() == id).is_some_and(|p| p.has_refresh())));
}

// ---------------------------------------------------------------------------
// Ownership fences across refreshes

/// A fetch whose responses the test resolves one by one (`deferred<Response>()` per request).
#[derive(Default)]
struct DeferredFetch {
    pending: Mutex<Vec<Sender<FetchResponse>>>,
    started: Mutex<Option<Sender<()>>>,
}

impl DeferredFetch {
    fn new() -> (Arc<Self>, Receiver<()>) {
        let (started, starts) = std::sync::mpsc::channel();
        (Arc::new(Self { pending: Mutex::default(), started: Mutex::new(Some(started)) }), starts)
    }
    fn count(&self) -> usize {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
    fn resolve(&self, index: usize, response: FetchResponse) {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        pending[index].send(response).unwrap_or(());
    }
}

impl HttpFetch for DeferredFetch {
    fn fetch(&self, _request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let (resolve, response) = std::sync::mpsc::channel();
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).push(resolve);
        if let Some(started) = self.started.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            started.send(()).unwrap_or(());
        }
        response.recv().map_err(|_| FetchError::Cancelled)
    }
}

fn spawn_refresh(
    registry: &PiModelsRegistry,
    credentials: &Arc<InMemoryCredentialStore>,
    factory: ProviderStoreFactory,
    provider_ids: Option<Vec<String>>,
    allow_network: bool,
    signal: CancelToken,
) -> std::thread::JoinHandle<RefreshPiCatalogsResult> {
    let registry = registry.clone();
    let credentials: Arc<dyn CredentialStore> = Arc::clone(credentials) as Arc<dyn CredentialStore>;
    std::thread::spawn(move || {
        let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, factory);
        options.provider_ids = provider_ids;
        options.allow_network = allow_network;
        options.signal = signal;
        refresh_pi_catalogs(options)
    })
}

fn scoped_ids(mode: &str, provider_id: &str) -> Option<Vec<String>> {
    (mode == "scoped").then(|| vec![provider_id.to_owned()])
}

/// ts: scoped catalog rejects ${persistence} publication after ${invalidation}
#[test]
fn scoped_catalog_rejects_publication_after_invalidation() {
    for invalidation in ["abort", "replace", "remove", "credential-change", "logout"] {
        for persistence in ["write", "delete", "none"] {
            let credentials = Arc::new(InMemoryCredentialStore::new());
            let registry = PiModelsRegistry::new();
            let original = ModelsStoreEntry { models: vec![ox_alpha()], checked_at: Some(1), ..Default::default() };
            let memory = Arc::new(memory_provider_store(Some(original.clone())));
            let started = Arc::new(Signal::new());
            let release = Arc::new(Gate::new());
            let finished = Arc::new(Signal::new());
            let accepted = Arc::new(Mutex::new(None::<bool>));
            let updates = Arc::new(AtomicUsize::new(0));
            let provider = {
                let (started, release, finished) = (Arc::clone(&started), Arc::clone(&release), Arc::clone(&finished));
                let (accepted, updates) = (Arc::clone(&accepted), Arc::clone(&updates));
                provider_with("opencode-go", move |context| {
                    started.fire();
                    release.close(); // Simulate a provider/body read ignoring cancellation.
                    let persist = match persistence {
                        "write" => Persist::Entry(ModelsStoreEntry {
                            models: Vec::new(),
                            checked_at: Some(2),
                            ..Default::default()
                        }),
                        "delete" => Persist::Delete,
                        _ => Persist::Unchanged,
                    };
                    let updates = Arc::clone(&updates);
                    let result = (context.publish)(Publication::with_update(persist, move || {
                        updates.fetch_add(1, Ordering::SeqCst);
                    }));
                    if let Ok(value) = &result {
                        *accepted.lock().unwrap_or_else(PoisonError::into_inner) = Some(*value);
                    }
                    finished.fire();
                    result.map(|_| ())
                })
            };
            registry.set_provider(provider);
            credentials.modify("opencode-go", &|_| Ok(api_key_credential("synthetic"))).expect("seed");
            let (controller, signal) = abort_controller();
            let mut pending = Some(spawn_refresh(
                &registry,
                &credentials,
                memory.factory(),
                Some(vec!["opencode-go".to_owned()]),
                true,
                signal,
            ));
            started.wait();
            match invalidation {
                "abort" => {
                    controller.abort();
                    let result = pending.take().expect("pending").join().expect("refresh thread");
                    assert!(result.aborted);
                }
                "replace" => registry.set_provider(provider_with("opencode-go", |_| Ok(()))),
                "remove" => registry.delete_provider("opencode-go"),
                "credential-change" => {
                    credentials.modify("opencode-go", &|_| Ok(api_key_credential("new-synthetic"))).expect("change");
                }
                _ => credentials.delete("opencode-go").expect("logout"),
            }
            release.open();
            finished.wait();
            if let Some(pending) = pending {
                pending.join().expect("refresh thread");
            }
            let label = format!("{persistence} after {invalidation}");
            assert_eq!(*accepted.lock().unwrap_or_else(PoisonError::into_inner), Some(false), "{label}");
            assert_eq!(memory.snapshot(), Some(original), "{label}");
            assert_eq!(updates.load(Ordering::SeqCst), 0, "{label}");
        }
    }
}

/// ts: scoped catalog suppresses in-memory update when ${invalidation} happens during persistence
#[test]
fn scoped_catalog_suppresses_in_memory_update_when_invalidated_during_persistence() {
    struct BlockingWrite {
        inner: MemoryBacking,
        writing: Arc<Signal>,
        release: Arc<Gate>,
    }
    impl CatalogBacking for BlockingWrite {
        fn read(&self, provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
            self.inner.read(provider_id)
        }
        fn write(
            &self,
            provider_id: &str,
            entry: &ModelsStoreEntry,
            receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            self.writing.fire();
            self.release.close();
            self.inner.write(provider_id, entry, receipt)
        }
        fn delete(&self, provider_id: &str, receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
            self.inner.delete(provider_id, receipt)
        }
    }
    for invalidation in ["abort", "replace", "credential-change", "logout"] {
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let registry = PiModelsRegistry::new();
        let writing = Arc::new(Signal::new());
        let release = Arc::new(Gate::new());
        let finished = Arc::new(Signal::new());
        let updates = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::new(Mutex::new(None::<bool>));
        let provider = {
            let (finished, updates, accepted) = (Arc::clone(&finished), Arc::clone(&updates), Arc::clone(&accepted));
            provider_with("opencode-go", move |context| {
                let updates = Arc::clone(&updates);
                let result = (context.publish)(Publication::with_update(
                    Persist::Entry(ModelsStoreEntry { models: Vec::new(), checked_at: Some(1), ..Default::default() }),
                    move || {
                        updates.fetch_add(1, Ordering::SeqCst);
                    },
                ));
                if let Ok(value) = &result {
                    *accepted.lock().unwrap_or_else(PoisonError::into_inner) = Some(*value);
                }
                finished.fire();
                result.map(|_| ())
            })
        };
        registry.set_provider(provider);
        credentials.modify("opencode-go", &|_| Ok(api_key_credential("synthetic"))).expect("seed");
        let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(BlockingWrite {
            inner: MemoryBacking::new(None),
            writing: Arc::clone(&writing),
            release: Arc::clone(&release),
        })));
        let factory: ProviderStoreFactory = {
            let owned = Arc::clone(&owned);
            Arc::new(move |id| owned.provider_store(id))
        };
        let (controller, signal) = abort_controller();
        let pending =
            spawn_refresh(&registry, &credentials, factory, Some(vec!["opencode-go".to_owned()]), true, signal);
        writing.wait();
        match invalidation {
            "abort" => controller.abort(),
            "replace" => registry.set_provider(provider_with("opencode-go", |_| Ok(()))),
            "credential-change" => {
                credentials.modify("opencode-go", &|_| Ok(api_key_credential("new-synthetic"))).expect("change");
            }
            _ => credentials.delete("opencode-go").expect("logout"),
        }
        release.open();
        finished.wait();
        pending.join().expect("refresh thread");
        assert_eq!(*accepted.lock().unwrap_or_else(PoisonError::into_inner), Some(false), "{invalidation}");
        assert_eq!(updates.load(Ordering::SeqCst), 0, "{invalidation}");
        assert_eq!(owned.models_store().read("opencode-go", None).expect("read"), None, "{invalidation}");
    }
}

/// ts: ${mode} pi.dev response cannot publish after credential ${change}
#[test]
fn pi_dev_response_cannot_publish_after_credential_change() {
    for mode in ["scoped", "full"] {
        for change in ["replace", "logout"] {
            let credentials = Arc::new(InMemoryCredentialStore::new());
            let memory = Arc::new(memory_provider_store(None));
            let (fetch, starts) = DeferredFetch::new();
            let provider = overlay_with(
                opencode_go(),
                PiRemoteCatalogOptions {
                    clock: Some(fixed_clock(CHECKED_AT)),
                    local_generated_at: Some(BASELINE_MS),
                    fetch: Some(Arc::clone(&fetch) as Arc<dyn HttpFetch>),
                    ..Default::default()
                },
            );
            let registry = PiModelsRegistry::new();
            registry.set_provider(provider);
            credentials.modify("opencode-go", &|_| Ok(api_key_credential("old-synthetic"))).expect("seed");
            let pending = spawn_refresh(
                &registry,
                &credentials,
                memory.factory(),
                scoped_ids(mode, "opencode-go"),
                true,
                CancelToken::new(),
            );
            starts.recv().expect("request started");
            if change == "replace" {
                credentials.modify("opencode-go", &|_| Ok(api_key_credential("new-synthetic"))).expect("replace");
            } else {
                credentials.delete("opencode-go").expect("logout");
            }
            let obsolete = Model { id: "obsolete-catalog-model".to_owned(), ..ox_alpha() };
            fetch.resolve(
                0,
                json_response(
                    &Value::Array(vec![model_value(&obsolete)]),
                    &[("last-modified", "Wed, 23 Sep 2026 16:00:00 GMT")],
                ),
            );
            let result = pending.join().expect("refresh thread");
            assert!(result.errors.is_empty(), "{mode}/{change}: {result:?}");
            assert_eq!(memory.snapshot(), None, "{mode}/{change}");
            assert!(registry.get_model("opencode-go", &obsolete.id).is_none(), "{mode}/{change}");
        }
    }
}

/// ts: offline startup rejects Radius hydration after a credential changes during the cache read
#[test]
fn offline_startup_rejects_radius_hydration_after_a_credential_changes_during_the_cache_read() {
    struct BlockingRead {
        reading: Arc<Signal>,
        release: Arc<Gate>,
    }
    impl CatalogBacking for BlockingRead {
        fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
            self.reading.fire();
            self.release.close();
            Ok(Some(ModelsStoreEntry::models(vec![Model {
                provider: "radius".to_owned(),
                id: "old-account-model".to_owned(),
                ..ox_alpha()
            }])))
        }
        fn write(
            &self,
            _provider_id: &str,
            _entry: &ModelsStoreEntry,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            Err(PiError::new("Offline hydration must not write"))
        }
        fn delete(
            &self,
            _provider_id: &str,
            _receipt: Option<&mut aiden_fs::PublicationReceipt>,
        ) -> Result<(), PiError> {
            Err(PiError::new("Offline hydration must not delete"))
        }
    }
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let registry = PiModelsRegistry::new();
    let reading = Arc::new(Signal::new());
    let release = Arc::new(Gate::new());
    let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(BlockingRead {
        reading: Arc::clone(&reading),
        release: Arc::clone(&release),
    })));
    let network_calls = Arc::new(AtomicUsize::new(0));
    registry.set_provider(Arc::new(AccountCatalogProvider::pinned("radius").with_discovery({
        let network_calls = Arc::clone(&network_calls);
        move |_| {
            network_calls.fetch_add(1, Ordering::SeqCst);
            Err(PiError::new("Unexpected network"))
        }
    })));
    credentials.modify("radius", &|_| Ok(api_key_credential("old-synthetic"))).expect("seed");
    let factory: ProviderStoreFactory = {
        let owned = Arc::clone(&owned);
        Arc::new(move |id| owned.provider_store(id))
    };
    let pending = spawn_refresh(&registry, &credentials, factory, None, false, CancelToken::new());
    reading.wait();
    credentials.modify("radius", &|_| Ok(api_key_credential("new-synthetic"))).expect("change");
    release.open();
    assert!(pending.join().expect("refresh thread").errors.is_empty());
    assert_eq!(network_calls.load(Ordering::SeqCst), 0);
    assert!(registry.get_model("radius", "old-account-model").is_none());
}

/// ts: a new full pi.dev refresh does not join the aborted scoped network request
#[test]
fn a_new_full_pi_dev_refresh_does_not_join_the_aborted_scoped_network_request() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let memory = Arc::new(memory_provider_store(None));
    let (fetch, starts) = DeferredFetch::new();
    let provider = overlay_with(
        opencode_go(),
        PiRemoteCatalogOptions {
            clock: Some(fixed_clock(CHECKED_AT)),
            local_generated_at: Some(BASELINE_MS),
            fetch: Some(Arc::clone(&fetch) as Arc<dyn HttpFetch>),
            ..Default::default()
        },
    );
    let registry = PiModelsRegistry::new();
    registry.set_provider(provider);
    credentials.modify("opencode-go", &|_| Ok(api_key_credential("synthetic"))).expect("seed");
    let old = spawn_refresh(
        &registry,
        &credentials,
        memory.factory(),
        Some(vec!["opencode-go".to_owned()]),
        true,
        CancelToken::new(),
    );
    starts.recv().expect("first request");
    let next = spawn_refresh(&registry, &credentials, memory.factory(), None, true, CancelToken::new());
    // `await setImmediate`: give the new refresh its chance to issue (or wrongly join) a request.
    starts.recv_timeout(std::time::Duration::from_secs(5)).ok();
    let count = fetch.count();
    for index in 0..count {
        let id = if index == 0 { "obsolete-model" } else { "newest-model" };
        fetch.resolve(
            index,
            json_response(
                &Value::Array(vec![model_value(&Model { id: id.to_owned(), ..ox_alpha() })]),
                &[("last-modified", "Wed, 23 Sep 2026 16:00:00 GMT")],
            ),
        );
    }
    old.join().expect("old refresh");
    next.join().expect("next refresh");
    assert_eq!(count, 2);
    assert!(registry.get_model("opencode-go", "obsolete-model").is_none());
    assert!(registry.get_model("opencode-go", "newest-model").is_some());
}

/// ts: ${nextMode} refresh supersedes an older ${firstMode} refresh without late publication
#[test]
fn refresh_supersedes_an_older_refresh_without_late_publication() {
    for first_mode in ["scoped", "full"] {
        for next_mode in ["scoped", "full"] {
            let credentials = Arc::new(InMemoryCredentialStore::new());
            let registry = PiModelsRegistry::new();
            let memory = Arc::new(memory_provider_store(None));
            let started = Arc::new(Signal::new());
            let release = Arc::new(Gate::new());
            let (late_sender, late) = std::sync::mpsc::channel::<bool>();
            let late_sender = Arc::new(Mutex::new(late_sender));
            let requests = Arc::new(AtomicUsize::new(0));
            let live = Arc::new(AtomicUsize::new(0));
            let provider = {
                let (started, release) = (Arc::clone(&started), Arc::clone(&release));
                let (requests, live) = (Arc::clone(&requests), Arc::clone(&live));
                provider_with("opencode-go", move |context| {
                    if !context.allow_network {
                        return Ok(());
                    }
                    let request = requests.fetch_add(1, Ordering::SeqCst) + 1;
                    if request == 1 {
                        started.fire();
                        release.close();
                    }
                    let live = Arc::clone(&live);
                    let accepted = (context.publish)(Publication::with_update(
                        Persist::Entry(ModelsStoreEntry {
                            models: Vec::new(),
                            checked_at: Some(request as i64),
                            ..Default::default()
                        }),
                        move || live.store(request, Ordering::SeqCst),
                    ))?;
                    if request == 1 {
                        late_sender.lock().unwrap_or_else(PoisonError::into_inner).send(accepted).unwrap_or(());
                    }
                    Ok(())
                })
            };
            registry.set_provider(provider);
            credentials.modify("opencode-go", &|_| Ok(api_key_credential("synthetic"))).expect("seed");
            let first = spawn_refresh(
                &registry,
                &credentials,
                memory.factory(),
                scoped_ids(first_mode, "opencode-go"),
                true,
                CancelToken::new(),
            );
            started.wait();
            let next = spawn_refresh(
                &registry,
                &credentials,
                memory.factory(),
                scoped_ids(next_mode, "opencode-go"),
                true,
                CancelToken::new(),
            )
            .join()
            .expect("next refresh");
            let label = format!("{next_mode} after {first_mode}");
            assert!(next.errors.is_empty(), "{label}: {next:?}");
            // Supersession must release the old caller even when the provider ignores abort.
            first.join().expect("first refresh");
            release.open();
            assert!(!late.recv().expect("late publication"), "{label}");
            assert_eq!(live.load(Ordering::SeqCst), 2, "{label}");
            assert_eq!(memory.snapshot().and_then(|entry| entry.checked_at), Some(2), "{label}");
        }
    }
}

/// ts: full OAuth refresh rejects a later account replacement after its legitimate rotation
#[test]
fn full_oauth_refresh_rejects_a_later_account_replacement_after_its_legitimate_rotation() {
    let now = {
        use aiden_core::Clock;
        aiden_core::SystemClock::new().now_ms()
    };
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let registry = PiModelsRegistry::new();
    let memory = Arc::new(memory_provider_store(None));
    let started = Arc::new(Signal::new());
    let release = Arc::new(Gate::new());
    let accepted = Arc::new(Mutex::new(None::<bool>));
    let updates = Arc::new(AtomicUsize::new(0));
    let expired = oauth_credential("expired", "synthetic", 0);
    let auth = AuthConfig {
        api_key: None,
        oauth: Some(OAuthAuth {
            name: "Synthetic OAuth".to_owned(),
            login: {
                let expired = expired.clone();
                Arc::new(move || Ok(expired.clone()))
            },
            refresh: Arc::new(move |_| Ok(oauth_credential("rotated", "synthetic", now + 3_600_000))),
            to_auth: Arc::new(|credential| {
                let mut auth = Object::new();
                auth.insert("apiKey", Value::from(credential_access(credential).unwrap_or_default()));
                Ok(Value::Object(auth))
            }),
        }),
    };
    let provider = {
        let (started, release) = (Arc::clone(&started), Arc::clone(&release));
        let (accepted, updates) = (Arc::clone(&accepted), Arc::clone(&updates));
        StaticProvider::new("opencode-go", "", aiden_pi_ai::catalog::pinned_models("opencode-go"))
            .with_auth(auth)
            .with_refresh(move |context| {
                if !context.allow_network {
                    return Ok(());
                }
                let credential = context.credential.as_ref().expect("network credential");
                assert_eq!(credential_type(credential), Some("oauth"));
                assert_eq!(credential_access(credential), Some("rotated"));
                started.fire();
                release.close();
                let updates = Arc::clone(&updates);
                let value = (context.publish)(Publication::with_update(
                    Persist::Entry(ModelsStoreEntry { models: Vec::new(), checked_at: Some(1), ..Default::default() }),
                    move || {
                        updates.fetch_add(1, Ordering::SeqCst);
                    },
                ))?;
                *accepted.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
                Ok(())
            })
    };
    registry.set_provider(Arc::new(provider));
    credentials.modify("opencode-go", &|_| Ok(expired.clone())).expect("seed");
    let pending = spawn_refresh(&registry, &credentials, memory.factory(), None, true, CancelToken::new());
    started.wait();
    credentials
        .modify("opencode-go", &|_| Ok(oauth_credential("new-account", "synthetic", now + 3_600_000)))
        .expect("replace account");
    release.open();
    assert!(pending.join().expect("refresh thread").errors.is_empty());
    assert_eq!(*accepted.lock().unwrap_or_else(PoisonError::into_inner), Some(false));
    assert_eq!(updates.load(Ordering::SeqCst), 0);
    assert_eq!(memory.snapshot(), None);
}

/// ts: guarded refresh preserves custom env and file auth context (${fileAvailable ? "available" : "missing"} profile)
#[test]
fn guarded_refresh_preserves_custom_env_and_file_auth_context() {
    for file_available in [false, true] {
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let memory = Arc::new(memory_provider_store(None));
        let env_reads = Arc::new(AtomicUsize::new(0));
        let file_reads = Arc::new(AtomicUsize::new(0));
        let auth_context = AuthContext {
            env: {
                let env_reads = Arc::clone(&env_reads);
                Arc::new(move |name| {
                    env_reads.fetch_add(1, Ordering::SeqCst);
                    (name == "AIDEN_CUSTOM_CONTEXT_CANARY").then(|| "synthetic-custom-context-key".to_owned())
                })
            },
            file_exists: {
                let file_reads = Arc::clone(&file_reads);
                Arc::new(move |path| {
                    file_reads.fetch_add(1, Ordering::SeqCst);
                    file_available && path == "virtual://aiden-profile"
                })
            },
        };
        let observed = Arc::new(Mutex::new(Vec::<Option<Credential>>::new()));
        let provider = {
            let observed = Arc::clone(&observed);
            StaticProvider::new("opencode-go", "", aiden_pi_ai::catalog::pinned_models("opencode-go"))
                .with_auth(AuthConfig {
                    api_key: Some(ApiKeyAuth {
                        name: "Synthetic custom-context auth".to_owned(),
                        resolve: Arc::new(|ctx| {
                            let key = ctx.env("AIDEN_CUSTOM_CONTEXT_CANARY");
                            let exists = ctx.file_exists("virtual://aiden-profile");
                            Ok(key.filter(|_| exists).map(|key| (key.clone(), api_key_credential(&key))))
                        }),
                    }),
                    oauth: None,
                })
                .with_refresh(move |context| {
                    if !context.allow_network {
                        return Ok(());
                    }
                    observed.lock().unwrap_or_else(PoisonError::into_inner).push(context.credential.clone());
                    (context.publish)(Publication::persist(Persist::Entry(ModelsStoreEntry {
                        models: Vec::new(),
                        checked_at: Some(1),
                        ..Default::default()
                    })))?;
                    Ok(())
                })
        };
        let registry = PiModelsRegistry::new();
        registry.set_provider(Arc::new(provider));
        let models_store = FactoryModelsStore::new(memory.factory());
        let direct = registry.refresh(&NativeRefresh {
            provider_ids: None,
            force: true,
            allow_network: true,
            auth_context: &auth_context,
            credentials: credentials.as_ref(),
            store: &models_store,
            signal: CancelToken::new(),
        });
        // Both collections must receive the same caller-owned context.
        let mut options = RefreshPiCatalogsOptions::new(&registry, credentials, memory.factory());
        options.auth_context = Some(&auth_context);
        let guarded = refresh_pi_catalogs(options);
        assert!(direct.errors.is_empty());
        assert!(guarded.errors.is_empty());
        assert_eq!(env_reads.load(Ordering::SeqCst), 2);
        assert_eq!(file_reads.load(Ordering::SeqCst), 2);
        let observed = observed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert_eq!(observed.len(), if file_available { 2 } else { 0 });
        if file_available {
            assert_eq!(observed[1], observed[0]);
            assert_eq!(observed[1].as_ref().and_then(credential_key), Some("synthetic-custom-context-key"));
        }
    }
}

// ---------------------------------------------------------------------------
// Durable-store fault matrix, Radius ownership across restart, ambient auth and provider stream
// compatibility (the remaining `pi-remote-catalog.test.ts` cases)

/// `new DataStore("catalog.json", {}, () => root)` holding one entry under `entry`.
fn entry_disk(directory: PathBuf) -> Arc<DataStore<Value>> {
    let resolver: Arc<dyn Fn() -> PathBuf + Send + Sync> = Arc::new(move || directory.clone());
    Arc::new(DataStore::new("catalog.json", json("{}"), resolver, DataStoreOptions::default()))
}

fn stored_entry(document: &Value) -> Option<ModelsStoreEntry> {
    document.get("entry").and_then(entry_from_value)
}

/// `{ version: 1, entries }`.
fn catalog_document(entries: Object) -> Value {
    let mut document = Object::new();
    document.insert("version", Value::Number(1.0));
    document.insert("entries", Value::Object(entries));
    Value::Object(document)
}

/// A startup-hydration reader over a fresh disk; every write is an offline violation.
struct OfflineDisk {
    disk: Arc<DataStore<Value>>,
}

impl CatalogBacking for OfflineDisk {
    fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
        let document = self.disk.load().map_err(|error| PiError::new(error.to_string()))?;
        Ok(stored_entry(&document))
    }
    fn write(
        &self,
        _provider_id: &str,
        _entry: &ModelsStoreEntry,
        _receipt: Option<&mut aiden_fs::PublicationReceipt>,
    ) -> Result<(), PiError> {
        Err(PiError::new("offline write"))
    }
    fn delete(&self, _provider_id: &str, _receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
        Err(PiError::new("offline delete"))
    }
}

/// A backing whose first write blocks after admission and commits before the caller can see it.
struct BlockingDiskBacking {
    disk: Arc<DataStore<Value>>,
    admitted: Arc<Mutex<Option<ModelsStoreEntry>>>,
    writing: Arc<Signal>,
    release: Arc<Gate>,
    written: Arc<Signal>,
}

impl CatalogBacking for BlockingDiskBacking {
    fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
        let document = self.disk.load().map_err(|error| PiError::new(error.to_string()))?;
        Ok(stored_entry(&document))
    }
    fn write(
        &self,
        _provider_id: &str,
        entry: &ModelsStoreEntry,
        _receipt: Option<&mut aiden_fs::PublicationReceipt>,
    ) -> Result<(), PiError> {
        *self.admitted.lock().unwrap_or_else(PoisonError::into_inner) = Some(entry.clone());
        self.writing.fire();
        self.release.close();
        self.disk
            .mutate(|document| {
                document.as_object_mut().expect("document").insert("entry", entry_to_value(entry));
                Ok(())
            })
            .map_err(|error| PiError::new(error.to_string()))?;
        self.written.fire();
        Ok(())
    }
    fn delete(&self, _provider_id: &str, _receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
        self.disk
            .mutate(|document| {
                document.as_object_mut().expect("document").remove("entry");
                Ok(())
            })
            .map_err(|error| PiError::new(error.to_string()))
    }
}

/// A backing that commits the first write and then reports a directory-fsync failure, with the
/// configured retirement cleanup.
struct CommittedRejectBacking {
    disk: Arc<DataStore<Value>>,
    writing: Arc<Signal>,
    release: Arc<Gate>,
    failure: PiError,
    cleanup: &'static str,
    writes: Mutex<usize>,
    deletions: Mutex<usize>,
}

impl CatalogBacking for CommittedRejectBacking {
    fn read(&self, _provider_id: &str) -> Result<Option<ModelsStoreEntry>, PiError> {
        let document = self.disk.load().map_err(|error| PiError::new(error.to_string()))?;
        Ok(stored_entry(&document))
    }
    fn write(
        &self,
        _provider_id: &str,
        entry: &ModelsStoreEntry,
        _receipt: Option<&mut aiden_fs::PublicationReceipt>,
    ) -> Result<(), PiError> {
        let count = {
            let mut writes = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
            *writes += 1;
            *writes
        };
        if count == 1 {
            self.writing.fire();
            self.release.close();
        }
        self.disk
            .mutate(|document| {
                document.as_object_mut().expect("document").insert("entry", entry_to_value(entry));
                Ok(())
            })
            .map_err(|error| PiError::new(error.to_string()))?;
        if count == 1 || (count == 2 && self.cleanup == "fallback-fsync-error") {
            return Err(self.failure.clone());
        }
        Ok(())
    }
    fn delete(&self, _provider_id: &str, _receipt: Option<&mut aiden_fs::PublicationReceipt>) -> Result<(), PiError> {
        *self.deletions.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if self.cleanup != "delete" {
            return Err(PiError::new("retirement delete failed"));
        }
        self.disk
            .mutate(|document| {
                document.as_object_mut().expect("document").remove("entry");
                Ok(())
            })
            .map_err(|error| PiError::new(error.to_string()))
    }
}

/// ts: DataStore ${stage} rejection preserves only a still-owned previous catalog (${changed ? "changed" : "stable"} account)
#[test]
fn datastore_rejection_preserves_only_a_still_owned_previous_catalog() {
    for stage in ["size-check", "before-rename", "directory-fsync", "after-rename"] {
        for changed in [false, true] {
            let root = aiden_testkit::TempRoot::new();
            let directory = root.user_data();
            let resolver: Arc<dyn Fn() -> PathBuf + Send + Sync> = {
                let directory = directory.clone();
                Arc::new(move || directory.clone())
            };
            let fail = Arc::new(AtomicBool::new(false));
            let options = DataStoreOptions::<Value> {
                max_bytes: Some(4096),
                before_write_publish: Some({
                    let fail = Arc::clone(&fail);
                    Arc::new(move |_previous: Option<&Value>, _next: &Value| {
                        if stage == "before-rename" && fail.swap(false, Ordering::SeqCst) {
                            return Err(StoreError::other(format!("{stage} failure")));
                        }
                        Ok(())
                    })
                }),
                after_write_publish: Some({
                    let fail = Arc::clone(&fail);
                    Arc::new(move |_previous: Option<&Value>, _next: &Value| {
                        if stage == "after-rename" && fail.swap(false, Ordering::SeqCst) {
                            return Err(StoreError::other(format!("{stage} failure")));
                        }
                        Ok(())
                    })
                }),
                sync_directory: Some({
                    let fail = Arc::clone(&fail);
                    Arc::new(move |path: &std::path::Path| {
                        if stage == "directory-fsync" && fail.swap(false, Ordering::SeqCst) {
                            return Err(io::Error::other(format!("{stage} failure")));
                        }
                        aiden_fs::sync_directory(path)
                    })
                }),
                ..Default::default()
            };
            let disk = Arc::new(DataStore::<Value>::new(
                "catalog.json",
                catalog_document(Object::new()),
                Arc::clone(&resolver),
                options,
            ));
            let original = ModelsStoreEntry::models(vec![Model {
                provider: "radius".to_owned(),
                id: "last-good".to_owned(),
                ..ox_alpha()
            }]);
            disk.mutate(|document| {
                let mut entries = Object::new();
                entries.insert("radius", entry_to_value(&original));
                *document = catalog_document(entries);
                Ok(())
            })
            .expect("seed");
            let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(PiModelsBackingStore::new(Arc::clone(&disk)))));
            let credentials = Arc::new(InMemoryCredentialStore::new());
            credentials.modify("radius", &|_| Ok(api_key_credential("original-synthetic"))).expect("credential");
            let expected = credentials.read("radius").expect("read credential");
            let checks = Arc::new(AtomicUsize::new(0));
            let can_publish = {
                let credentials = Arc::clone(&credentials);
                let expected = expected.clone();
                let checks = Arc::clone(&checks);
                move || -> Result<bool, PiError> {
                    let current = credentials.read("radius")?;
                    if checks.fetch_add(1, Ordering::SeqCst) == 0 && changed {
                        credentials.modify("radius", &|_| Ok(api_key_credential("replacement-synthetic")))?;
                    }
                    Ok(current == expected)
                }
            };
            fail.store(true, Ordering::SeqCst);
            let next = ModelsStoreEntry::models(vec![Model {
                provider: "radius".to_owned(),
                id: if stage == "size-check" { "x".repeat(5000) } else { "rejected-model".to_owned() },
                ..ox_alpha()
            }]);
            let error = owned
                .provider_store("radius")
                .publish(Publication::persist(Persist::Entry(next)), &can_publish, &|| true)
                .expect_err("rejected publication");
            let label = format!("{stage}/{changed}");
            if stage == "size-check" {
                assert!(error.message().contains("schema is not safe"), "{label}: {error}");
            } else {
                assert_eq!(error.message(), format!("{stage} failure"), "{label}");
            }
            let retained = (!changed && (stage == "size-check" || stage == "before-rename")).then(|| original.clone());
            assert_eq!(owned.models_store().read("radius", None).expect("read"), retained, "{label}");
            let fresh = DataStore::<Value>::new(
                "catalog.json",
                catalog_document(Object::new()),
                resolver,
                DataStoreOptions::default(),
            );
            let document = fresh.load().expect("fresh load");
            let fresh_entry = document
                .get("entries")
                .and_then(Value::as_object)
                .and_then(|entries| entries.get("radius"))
                .and_then(entry_from_value);
            assert_eq!(fresh_entry, retained, "{label}");
        }
    }
}

/// ts: committed write rejection uses ${cleanup} before ${newer ? "new publisher" : "offline restart"}
#[test]
fn committed_write_rejection_uses_cleanup_before_a_new_publisher_or_offline_restart() {
    for cleanup in ["delete", "empty-fallback", "fallback-fsync-error"] {
        for newer in [false, true] {
            let root = aiden_testkit::TempRoot::new();
            let disk = entry_disk(root.user_data());
            let writing = Arc::new(Signal::new());
            let release = Arc::new(Gate::new());
            let failure = PiError::new("directory fsync failed after rename");
            let backing = Arc::new(CommittedRejectBacking {
                disk: Arc::clone(&disk),
                writing: Arc::clone(&writing),
                release: Arc::clone(&release),
                failure: failure.clone(),
                cleanup,
                writes: Mutex::new(0),
                deletions: Mutex::new(0),
            });
            let owned = Arc::new(OwnedPiModelsStore::new(Arc::clone(&backing) as Arc<dyn CatalogBacking>));
            let credentials = Arc::new(InMemoryCredentialStore::new());
            credentials.modify("radius", &|_| Ok(api_key_credential("old-synthetic"))).expect("credential");
            let expected = credentials.read("radius").expect("read credential");
            let stale = ModelsStoreEntry::models(vec![Model {
                provider: "radius".to_owned(),
                id: "old-account-model".to_owned(),
                ..ox_alpha()
            }]);
            let fresh = ModelsStoreEntry::models(vec![Model {
                provider: "radius".to_owned(),
                id: "new-account-model".to_owned(),
                ..ox_alpha()
            }]);
            let publication = {
                let owned = Arc::clone(&owned);
                let credentials = Arc::clone(&credentials);
                let expected = expected.clone();
                std::thread::spawn(move || {
                    let can_publish = || -> Result<bool, PiError> { Ok(credentials.read("radius")? == expected) };
                    owned.provider_store("radius").publish(
                        Publication::persist(Persist::Entry(stale)),
                        &can_publish,
                        &|| true,
                    )
                })
            };
            writing.wait();
            credentials.modify("radius", &|_| Ok(api_key_credential("new-synthetic"))).expect("rotate");
            let next = newer.then(|| {
                let owned = Arc::clone(&owned);
                let fresh = fresh.clone();
                std::thread::spawn(move || owned.models_store().write("radius", fresh, None))
            });
            if newer {
                while owned.queued_operations("radius") < 1 {
                    std::thread::yield_now();
                }
            }
            release.open();
            let error = publication.join().expect("publication thread").expect_err("rejected publication");
            let label = format!("{cleanup}/{newer}");
            if cleanup == "fallback-fsync-error" {
                assert_eq!(error.cause(), Some(&failure), "{label}");
            } else {
                assert_eq!(error, failure, "{label}");
            }
            if let Some(next) = next {
                next.join().expect("newer write thread").expect("newer write");
            }
            assert_eq!(*backing.deletions.lock().unwrap_or_else(PoisonError::into_inner), 1, "{label}");
            let models =
                owned.models_store().read("radius", None).expect("read").map(|entry| entry.models).unwrap_or_default();
            assert_eq!(models, if newer { fresh.models.clone() } else { Vec::new() }, "{label}");

            let restarted_store = OwnedPiModelsStore::new(Arc::new(OfflineDisk { disk: entry_disk(root.user_data()) }));
            let restarted = PiModelsRegistry::new();
            restarted.set_provider(Arc::new(AccountCatalogProvider::pinned("radius")));
            let models_store = restarted_store.models_store();
            let restarted_credentials = InMemoryCredentialStore::new();
            let result = restarted.refresh(&NativeRefresh {
                provider_ids: Some(vec!["radius".to_owned()]),
                force: true,
                allow_network: false,
                auth_context: &AuthContext::default(),
                credentials: &restarted_credentials,
                store: models_store.as_ref(),
                signal: CancelToken::new(),
            });
            assert!(result.errors.is_empty(), "{label}: {result:?}");
            let ids: Vec<String> = restarted.get_models("radius").into_iter().map(|model| model.id).collect();
            if newer {
                assert_eq!(ids, vec!["new-account-model".to_owned()], "{label}");
            } else {
                let pinned: Vec<String> =
                    aiden_pi_ai::catalog::pinned_models("radius").into_iter().map(|model| model.id).collect();
                assert_eq!(ids, pinned, "{label}");
            }
        }
    }
}

/// ts: ${mode} Radius offline restart retires ${invalidation} write and preserves ${newer} publisher
#[test]
fn radius_offline_restart_retires_an_invalidated_write_and_preserves_the_newer_publisher() {
    for mode in ["scoped", "full"] {
        for invalidation in ["credential-change", "abort"] {
            for newer in ["none", "identical", "different"] {
                let root = aiden_testkit::TempRoot::new();
                let disk = entry_disk(root.user_data());
                let admitted = Arc::new(Mutex::new(None::<ModelsStoreEntry>));
                let writing = Arc::new(Signal::new());
                let release = Arc::new(Gate::new());
                let written = Arc::new(Signal::new());
                let owned = Arc::new(OwnedPiModelsStore::new(Arc::new(BlockingDiskBacking {
                    disk: Arc::clone(&disk),
                    admitted: Arc::clone(&admitted),
                    writing: Arc::clone(&writing),
                    release: Arc::clone(&release),
                    written: Arc::clone(&written),
                })));
                let store = owned.provider_store("radius");
                let credentials = Arc::new(InMemoryCredentialStore::new());
                credentials.modify("radius", &|_| Ok(api_key_credential("old-synthetic"))).expect("credential");
                let registry = PiModelsRegistry::new();
                registry.set_provider(Arc::new(AccountCatalogProvider::pinned("radius").with_discovery(|_| {
                    Ok(vec![Model { provider: "radius".to_owned(), id: "old-account-model".to_owned(), ..ox_alpha() }])
                })));
                let factory: ProviderStoreFactory = {
                    let store = Arc::clone(&store);
                    Arc::new(move |_id| Arc::clone(&store))
                };
                let (controller, signal) = abort_controller();
                let pending = spawn_refresh(&registry, &credentials, factory, scoped_ids(mode, "radius"), true, signal);
                writing.wait();
                match invalidation {
                    "credential-change" => {
                        credentials.modify("radius", &|_| Ok(api_key_credential("new-synthetic"))).expect("change");
                    }
                    _ => controller.abort(),
                }
                let mut latest =
                    admitted.lock().unwrap_or_else(PoisonError::into_inner).take().expect("admitted entry");
                if newer == "different" {
                    latest.models = vec![Model { id: "new-account-model".to_owned(), ..latest.models[0].clone() }];
                }
                let newer_write = (newer != "none").then(|| {
                    let owned = Arc::clone(&owned);
                    let latest = latest.clone();
                    std::thread::spawn(move || owned.models_store().write("radius", latest, None))
                });
                if newer != "none" {
                    while owned.queued_operations("radius") < 1 {
                        std::thread::yield_now();
                    }
                }
                let (read_sender, read_result) = std::sync::mpsc::channel();
                {
                    let store = Arc::clone(&store);
                    std::thread::spawn(move || {
                        read_sender.send(store.read()).unwrap_or(());
                    });
                }
                let expected_queued = if newer != "none" { 2 } else { 1 };
                while owned.queued_operations("radius") < expected_queued {
                    std::thread::yield_now();
                }
                let label = format!("{mode}/{invalidation}/{newer}");
                assert!(
                    read_result.recv_timeout(std::time::Duration::from_millis(50)).is_err(),
                    "{label}: offline reads wait for ownership validation and retirement"
                );
                release.open();
                written.wait();
                pending.join().expect("refresh thread");
                if let Some(newer_write) = newer_write {
                    newer_write.join().expect("newer write thread").expect("newer write");
                }
                let entry = read_result.recv().expect("read result").expect("read");
                assert_eq!(entry, (newer != "none").then(|| latest.clone()), "{label}");

                // A fresh disk reader and the real pinned Radius provider reproduce startup hydration.
                let restarted_store =
                    OwnedPiModelsStore::new(Arc::new(OfflineDisk { disk: entry_disk(root.user_data()) }));
                let restarted = PiModelsRegistry::new();
                restarted.set_provider(Arc::new(AccountCatalogProvider::pinned("radius")));
                let models_store = restarted_store.models_store();
                let result = restarted.refresh(&NativeRefresh {
                    provider_ids: Some(vec!["radius".to_owned()]),
                    force: true,
                    allow_network: false,
                    auth_context: &AuthContext::default(),
                    credentials: credentials.as_ref(),
                    store: models_store.as_ref(),
                    signal: CancelToken::new(),
                });
                assert!(result.errors.is_empty(), "{label}: {result:?}");
                let ids: Vec<String> = restarted.get_models("radius").into_iter().map(|model| model.id).collect();
                let expected = match newer {
                    "none" => aiden_pi_ai::catalog::pinned_models("radius").into_iter().map(|model| model.id).collect(),
                    "identical" => vec!["old-account-model".to_owned()],
                    _ => vec!["new-account-model".to_owned()],
                };
                assert_eq!(ids, expected, "{label}");
            }
        }
    }
}

/// ts: guarded full refresh preserves production default env and file auth resolution
#[test]
fn guarded_full_refresh_preserves_production_default_env_and_file_auth_resolution() {
    let root = aiden_testkit::TempRoot::new();
    let profile = root.join("synthetic-auth-profile");
    std::fs::write(&profile, "synthetic fixture").expect("profile fixture");
    let profile = profile.to_string_lossy().into_owned();
    let variable = "AIDEN_CATALOG_AUTH_CONTEXT_TEST";
    // Rust's production registry captures the launch environment once and passes an
    // `EnvSnapshot`; the TS test sets `process.env` because Node reads it directly.
    let auth_context = AuthContext::from_env(EnvSnapshot::from_pairs([(variable, "synthetic-context-key")]));
    let credentials: Arc<dyn CredentialStore> = Arc::new(InMemoryCredentialStore::new());
    let memory = Arc::new(memory_provider_store(None));
    let observed = Arc::new(Mutex::new(Vec::<Option<Credential>>::new()));
    let provider = StaticProvider::pinned("opencode-go")
        .with_auth(AuthConfig {
            api_key: Some(ApiKeyAuth {
                name: "Synthetic ambient auth".to_owned(),
                resolve: {
                    let profile = profile.clone();
                    Arc::new(move |ctx: &AuthContext| {
                        let Some(key) = ctx.env(variable) else { return Ok(None) };
                        if !ctx.file_exists(&profile) {
                            return Ok(None);
                        }
                        Ok(Some((key.clone(), api_key_credential(&key))))
                    })
                },
            }),
            oauth: None,
        })
        .with_refresh({
            let observed = Arc::clone(&observed);
            move |context| {
                if context.allow_network {
                    observed.lock().unwrap_or_else(PoisonError::into_inner).push(context.credential.clone());
                    (context.publish)(Publication::persist(Persist::Entry(ModelsStoreEntry {
                        models: Vec::new(),
                        checked_at: Some(1),
                        ..Default::default()
                    })))?;
                }
                Ok(())
            }
        });
    let registry = PiModelsRegistry::new();
    registry.set_provider(Arc::new(provider));
    let native_store = FactoryModelsStore::new(memory.factory());
    let native = registry.refresh(&NativeRefresh {
        provider_ids: None,
        force: true,
        allow_network: true,
        auth_context: &auth_context,
        credentials: credentials.as_ref(),
        store: &native_store,
        signal: CancelToken::new(),
    });
    assert!(native.errors.is_empty(), "{native:?}");
    let mut options = RefreshPiCatalogsOptions::new(&registry, Arc::clone(&credentials), memory.factory());
    options.auth_context = Some(&auth_context);
    let guarded = refresh_pi_catalogs(options);
    assert!(guarded.errors.is_empty(), "{guarded:?}");
    let observed = observed.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[1], observed[0]);
    let credential = observed[1].as_ref().expect("resolved credential");
    assert_eq!(credential_type(credential), Some("api_key"));
    assert_eq!(credential_key(credential), Some("synthetic-context-key"));
}

fn marker_stream(label: &str) -> EventStream {
    let (sender, receiver) = std::sync::mpsc::channel();
    sender.send(AssistantMessageEvent::TextDelta { content_index: 0, delta: label.to_owned() }).unwrap_or(());
    drop(sender);
    EventStream::new(receiver, AbortHandle::default())
}

/// ts: provider stream overrides dispatch a newly cataloged API without altering other APIs
#[test]
fn provider_stream_overrides_dispatch_a_newly_cataloged_api_without_altering_other_apis() {
    let selected = Arc::new(Mutex::new(String::new()));
    let overrides = {
        let mut overrides = ProviderStreamOverrides::new();
        let stream_selected = Arc::clone(&selected);
        let simple_selected = Arc::clone(&selected);
        overrides.insert(
            "openai-responses".to_owned(),
            ProviderStreams {
                stream: Arc::new(move |model, _context, options, now| {
                    *stream_selected.lock().unwrap_or_else(PoisonError::into_inner) = "responses".to_owned();
                    Ok((
                        aiden_pi_ai::api::HttpRequest {
                            url: "marker://responses".to_owned(),
                            headers: Vec::new(),
                            body: "{}".to_owned(),
                        },
                        Box::new(openai_responses::Parser::new(model, options, now)),
                    ))
                }),
                stream_simple: Arc::new(move |_model, _context, _options| {
                    *simple_selected.lock().unwrap_or_else(PoisonError::into_inner) = "responses-simple".to_owned();
                    Ok(marker_stream("responses-simple"))
                }),
            },
        );
        overrides
    };
    let base_selected = Arc::clone(&selected);
    let base = ProviderStreams {
        stream: Arc::new(aiden_pi_ai::transport::prepare),
        stream_simple: Arc::new(move |_model: &Model, _context: &Context, _options: &RuntimeStreamOptions| {
            *base_selected.lock().unwrap_or_else(PoisonError::into_inner) = "base".to_owned();
            Ok(marker_stream("base"))
        }),
    };
    let provider = with_provider_stream_overrides(base, overrides);
    let options = SimpleStreamOptions { api_key: Some("fixture".to_owned()), ..Default::default() };
    let responses = Model { api: "openai-responses".to_owned(), ..ox_alpha() };
    let (request, _parser) = provider.stream(&responses, &Context::default(), &options, 0.0).expect("override stream");
    assert_eq!(request.url, "marker://responses");
    assert_eq!(*selected.lock().unwrap_or_else(PoisonError::into_inner), "responses");
    let mut stream = provider
        .stream_simple(&responses, &Context::default(), &RuntimeStreamOptions::default())
        .expect("override streamSimple");
    assert_eq!(
        stream.next_event(),
        Some(AssistantMessageEvent::TextDelta { content_index: 0, delta: "responses-simple".to_owned() })
    );
    assert_eq!(*selected.lock().unwrap_or_else(PoisonError::into_inner), "responses-simple");

    // Every other API keeps the provider's own implementation.
    let anthropic = Model { api: "anthropic-messages".to_owned(), ..ox_alpha() };
    let (request, _parser) = provider.stream(&anthropic, &Context::default(), &options, 0.0).expect("fallback stream");
    let expected =
        aiden_pi_ai::transport::prepare(&anthropic, &Context::default(), &options, 0.0).expect("pinned prepare").0.url;
    assert_eq!(request.url, expected);
    assert_eq!(*selected.lock().unwrap_or_else(PoisonError::into_inner), "responses-simple");
    let mut stream = provider
        .stream_simple(&anthropic, &Context::default(), &RuntimeStreamOptions::default())
        .expect("fallback streamSimple");
    assert_eq!(
        stream.next_event(),
        Some(AssistantMessageEvent::TextDelta { content_index: 0, delta: "base".to_owned() })
    );
    assert_eq!(*selected.lock().unwrap_or_else(PoisonError::into_inner), "base");
}
