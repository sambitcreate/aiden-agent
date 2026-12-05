//! port-of: main/services/models-dev-cache-core.test.ts
//!
//! JS `fetch` init fields with no Rust request field (`redirect: "error"`, `credentials: "omit"`,
//! `referrerPolicy: "no-referrer"`) are properties of the transport: [`UreqFetch`] never follows
//! a redirect and keeps no cookie jar or referrer, so the anonymous-request case asserts the
//! whole request the transport receives instead.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_providers::catalog::{ModelCatalog, parse_model_catalog};
use aiden_providers::http::{FetchResponse, HttpFetch};
use aiden_providers::models_dev::*;

use crate::support::{FakeFetch, json};

fn catalog() -> ModelCatalog {
    parse_model_catalog(&json(r#"{"openai":{"models":{"gpt-test":{"name":"GPT Test"}}}}"#)).unwrap()
}

/// The TS `{ read, write }` store over one document, counting writes.
#[derive(Default)]
struct MemoryStore {
    document: Mutex<Option<ModelsDevCacheDocument>>,
    writes: AtomicUsize,
    record_writes: bool,
}

impl MemoryStore {
    fn with(document: ModelsDevCacheDocument, record_writes: bool) -> Arc<Self> {
        Arc::new(Self { document: Mutex::new(Some(document)), writes: AtomicUsize::new(0), record_writes })
    }
    fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }
}

impl ModelsDevCacheStore for MemoryStore {
    fn read(&self) -> Result<ModelsDevCacheDocument, String> {
        Ok(self.document.lock().unwrap().clone().unwrap_or_else(ModelsDevCacheDocument::empty))
    }
    fn write(&self, document: &ModelsDevCacheDocument) -> Result<(), String> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.record_writes {
            *self.document.lock().unwrap() = Some(document.clone());
        }
        Ok(())
    }
}

fn status(source: &'static str, fetched_at: Option<&str>) -> ModelsDevCatalogStatus {
    ModelsDevCatalogStatus { source, fetched_at: fetched_at.map(str::to_owned) }
}

/// ts: foreground fetch uses only the fixed anonymous models.dev request
#[test]
fn foreground_fetch_uses_only_the_fixed_anonymous_models_dev_request() {
    let fetch = FakeFetch::new(|_| {
        Ok(FetchResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: br#"{"openai":{"models":{"gpt-test":{"name":"GPT Test"}}}}"#.to_vec(),
        })
    });
    let result = fetch_models_dev_catalog_with_deadline(Arc::new(fetch.clone()), 1_000).unwrap();

    assert_eq!(result, catalog());
    let requests = fetch.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let captured = &requests[0];
    assert_eq!(captured.url, MODELS_DEV_ENDPOINT);
    assert_eq!(captured.headers, [("accept".to_owned(), "application/json".to_owned())]);
    assert_eq!(captured.method, "GET");
    assert_eq!(captured.body, None, "anonymous: no body");
}

/// ts: cache hydration is same-version only and refresh publishes after durable write
#[test]
fn cache_hydration_is_same_version_only_and_refresh_publishes_after_durable_write() {
    let store = MemoryStore::with(
        ModelsDevCacheDocument {
            app_version: "old".into(),
            fetched_at: Some("2026-01-01T00:00:00.000Z".into()),
            catalog: Some(catalog()),
        },
        true,
    );
    let newer = parse_model_catalog(&json(r#"{"anthropic":{"models":{"newest":{"name":"Newest"}}}}"#)).unwrap();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let entered_tx = Mutex::new(entered_tx);
    let fetched = newer.clone();
    let runtime = Arc::new(ModelsDevCacheRuntime::new(
        || "current".to_owned(),
        store.clone(),
        move || {
            entered_tx.lock().unwrap().send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
            Ok(fetched.clone())
        },
        || 1_788_091_200_000, // 2026-08-30T12:00:00.000Z
    ));

    let fallback = parse_model_catalog(&json(r#"{"google":{"models":{"fallback":{"name":"Fallback"}}}}"#)).unwrap();
    assert_eq!(runtime.catalog(fallback.clone()).unwrap(), fallback);
    assert_eq!(runtime.status().unwrap(), status("bundled", None));

    // `Promise.all([runtime.refresh(), runtime.refresh()])`: the second call arrives while the
    // first is in flight.
    let (first, second) = std::thread::scope(|scope| {
        let a = scope.spawn(|| runtime.refresh().unwrap());
        entered_rx.recv().unwrap();
        let b = scope.spawn(|| runtime.refresh().unwrap());
        while runtime.joined_refreshes() == 0 {
            std::thread::yield_now();
        }
        release_tx.send(()).unwrap();
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(store.writes(), 1);
    assert!(Arc::ptr_eq(&first.catalog, &second.catalog));
    assert_eq!(runtime.catalog(fallback).unwrap(), newer);
    assert_eq!(runtime.status().unwrap(), status("device-cache", Some("2026-08-30T12:00:00.000Z")));
}

/// ts: a failed refresh preserves last-known-good cache
#[test]
fn a_failed_refresh_preserves_last_known_good_cache() {
    let store = MemoryStore::with(
        ModelsDevCacheDocument {
            app_version: "current".into(),
            fetched_at: Some("2026-08-30T11:00:00.000Z".into()),
            catalog: Some(catalog()),
        },
        false,
    );
    let runtime = ModelsDevCacheRuntime::new(|| "current".to_owned(), store.clone(), || Err("offline".into()), || 0);
    let error = runtime.refresh().unwrap_err();
    assert!(error.contains("offline"), "{error}");
    assert_eq!(store.writes(), 0);
    assert_eq!(runtime.catalog(ModelCatalog::new()).unwrap(), catalog());
}

/// ts: foreground fetch rejects redirects, malformed data, and unsafe numeric limits
#[test]
fn foreground_fetch_rejects_redirects_malformed_data_and_unsafe_numeric_limits() {
    let reject = |status: u16, body: &'static str| {
        let fetch = FakeFetch::new(move |_| Ok(FetchResponse::json(status, body)));
        fetch_models_dev_catalog_with_deadline(Arc::new(fetch), 1_000).unwrap_err()
    };
    let error = reject(302, "redirect");
    assert!(error.contains("HTTP 302"), "{error}");
    let error = reject(200, "{");
    assert!(error.contains("malformed JSON"), "{error}");
    let error = reject(200, r#"{"openai":{"models":{"unsafe":{"name":"Unsafe","limit":{"context":99000000000}}}}}"#);
    assert!(error.contains("non-negative number"), "{error}");
}

/// A fetch that ignores its timeout and never answers until the test ends.
struct Hung(Mutex<mpsc::Receiver<()>>);

impl HttpFetch for Hung {
    fn fetch(
        &self,
        _: &aiden_providers::http::FetchRequest,
    ) -> Result<FetchResponse, aiden_providers::http::FetchError> {
        let _ = self.0.lock().unwrap().recv();
        Ok(FetchResponse::json(200, "{}"))
    }
}

/// ts: foreground fetch enforces its deadline when a fetch implementation ignores abort
#[test]
fn foreground_fetch_enforces_its_deadline_when_a_fetch_implementation_ignores_abort() {
    let (hold, never) = mpsc::channel::<()>();
    let error = fetch_models_dev_catalog_with_deadline(Arc::new(Hung(Mutex::new(never))), 10).unwrap_err();
    assert!(error.contains("refresh deadline"), "{error}");
    drop(hold);
}
