//! Network policy: building and reading provider state makes no request; the models.dev
//! refresh fetches only the fixed endpoint and only when called.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_providers::catalog::{ModelCatalog, parse_model_catalog, resolve_runtime_limits};
use aiden_providers::discovery::ModelDiscovery;
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use aiden_providers::models_dev::{MODELS_DEV_CACHE_FILE, MODELS_DEV_ENDPOINT, ModelsDevCache, models_dev_cache_store};
use aiden_providers::provider_list::{merge_codex_provider, provider_display_label};
use aiden_testkit::{FakeClock, SequentialIds, TempRoot};

const NOW: i64 = 1_793_016_000_000; // 2026-10-26T12:00:00Z

/// Records every request; answers from a swappable result.
#[derive(Default)]
struct Recorder {
    requests: Mutex<Vec<FetchRequest>>,
    answer: Mutex<Option<Result<FetchResponse, FetchError>>>,
}

impl Recorder {
    fn answer(&self, answer: Result<FetchResponse, FetchError>) {
        *self.answer.lock().unwrap() = Some(answer);
    }
    fn urls(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().map(|r| r.url.clone()).collect()
    }
}

impl HttpFetch for Recorder {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        self.requests.lock().unwrap().push(request.clone());
        self.answer.lock().unwrap().clone().unwrap_or(Err(FetchError::Transport("no answer".into())))
    }
}

fn cache(root: &TempRoot, fetch: Arc<Recorder>, version: &str) -> ModelsDevCache {
    let clock = Arc::new(FakeClock::new(NOW));
    let store = models_dev_cache_store(root.path(), clock.clone(), Arc::new(SequentialIds::new(1, 1)));
    ModelsDevCache::new(version, store, fetch, clock)
}

fn bundled() -> ModelCatalog {
    parse_model_catalog(
        &aiden_json::parse(
            r#"{"google":{"models":{"gemini-2.5-pro":{"name":"Bundled","limit":{"context":1000,"output":100}}}}}"#,
        )
        .unwrap(),
    )
    .unwrap()
}

const FRESH: &str = r#"{"google":{"models":{"gemini-2.5-pro":{"name":"Fresh","cost":{"input":9,"output":9},"limit":{"context":2000,"output":200}}}}}"#;

#[test]
fn startup_listing_and_catalog_reads_make_no_request() {
    let root = TempRoot::new();
    let fetch = Arc::new(Recorder::default());
    let models_dev = cache(&root, fetch.clone(), "1.0.0");
    let _discovery = ModelDiscovery::new(fetch.clone(), Arc::new(FakeClock::new(NOW)));
    let catalog = models_dev.catalog(bundled());
    assert_eq!(models_dev.status().source, "bundled");
    assert_eq!(resolve_runtime_limits(&catalog, "gemini", "gemini-2.5-pro", None).context_window, 1000.0);
    assert!(merge_codex_provider(&[], None).iter().all(|p| !p.id.is_empty()));
    assert_eq!(provider_display_label("opencode-go", "opencode-go"), "OpenCode Go");
    assert!(fetch.urls().is_empty(), "no request without an explicit refresh");
    assert!(!root.join(MODELS_DEV_CACHE_FILE).exists(), "reads never create the cache file");
}

#[test]
fn the_manual_refresh_fetches_only_the_fixed_endpoint_and_keeps_the_last_good_cache() {
    let root = TempRoot::new();
    let fetch = Arc::new(Recorder::default());
    let models_dev = cache(&root, fetch.clone(), "1.0.0");
    fetch.answer(Ok(FetchResponse::json(200, FRESH)));
    let (catalog, status) = models_dev.refresh().unwrap();
    assert_eq!(fetch.urls(), [MODELS_DEV_ENDPOINT]);
    let request = fetch.requests.lock().unwrap()[0].clone();
    assert_eq!(request.method, "GET");
    assert_eq!(request.headers, [("accept".to_owned(), "application/json".to_owned())], "anonymous: no credentials");
    assert_eq!(status.source, "device-cache");
    assert_eq!(status.fetched_at.as_deref(), Some("2026-10-26T12:00:00.000Z"));
    assert_eq!(models_dev.catalog(bundled()), catalog);
    // A list price is display-only: limits come from `limit`, never from cost.
    assert_eq!(resolve_runtime_limits(&catalog, "gemini", "gemini-2.5-pro", None).context_window, 2000.0);

    // Failures keep the last good cache.
    for answer in [
        Ok(FetchResponse::json(500, "{}")),
        Ok(FetchResponse::json(200, "{not json")),
        Ok(FetchResponse::json(200, "{}")),
        Ok(FetchResponse {
            status: 302,
            headers: vec![("location".into(), "https://elsewhere.example/".into())],
            body: Vec::new(),
        }),
        Ok(FetchResponse::json(200, r#"{"p":{"models":{"m":{"name":"M","limit":{"context":10000000000}}}}}"#)),
        Err(FetchError::Timeout),
        Err(FetchError::TooLarge),
    ] {
        fetch.answer(answer);
        assert!(models_dev.refresh().is_err());
        assert_eq!(models_dev.catalog(bundled()), catalog);
    }
    assert!(fetch.urls().iter().all(|url| url == MODELS_DEV_ENDPOINT));

    // Another app version's cache is ignored.
    let next = cache(&root, fetch.clone(), "1.0.1");
    assert_eq!(next.status().source, "bundled");
    assert_eq!(next.catalog(bundled()), bundled());
    let on_disk = aiden_json::parse(&std::fs::read_to_string(root.join(MODELS_DEV_CACHE_FILE)).unwrap()).unwrap();
    assert_eq!(on_disk.get("appVersion").and_then(Value::as_str), Some("1.0.0"));
}
