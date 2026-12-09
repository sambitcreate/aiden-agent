//! port-of: main/services/web-search-provider-registry.test.ts
//!
//! The release-map cases. The streaming-body cleanup cases (watchdog timing around
//! `readBoundedWebSearchResponse`) have no Rust equivalent: the ureq transport reads the body to
//! the declared bound before parsing, so there is no in-flight body to cancel; the bound itself
//! is covered by the adapter byte-bound cases.

use std::collections::BTreeSet;

use aiden_web::search::adapters::{JSON_PROVIDERS, shipped_provider_ids, web_search_adapter_available};
use aiden_web::search::registry::{ReleaseState, WEB_SEARCH_PROVIDER_REGISTRY, web_search_provider_definition};

const SHIPPED: [&str; 17] = [
    "openai",
    "brave",
    "parallel-mcp",
    "tavily",
    "perplexity",
    "gemini",
    "exa",
    "parallel",
    "tinyfish",
    "search1api",
    "jina",
    "kagi",
    "ollama",
    "serper",
    "serpdive",
    "valyu",
    "xcrawl",
];

/// ts: release state is exactly the reviewed adapter-backed providers
#[test]
fn release_state_is_exactly_the_reviewed_adapter_backed_providers() {
    let shipped: BTreeSet<&str> = WEB_SEARCH_PROVIDER_REGISTRY
        .iter()
        .filter(|d| d.release_state == ReleaseState::Shipped)
        .map(|d| d.id)
        .collect();
    let expected: BTreeSet<&str> = SHIPPED.into_iter().collect();
    assert_eq!(shipped, expected);
    for provider_id in ["openai", "brave", "parallel-mcp", "tavily", "perplexity", "gemini"] {
        let definition = web_search_provider_definition(provider_id).unwrap();
        assert_eq!(definition.release_state, ReleaseState::Shipped);
        assert_eq!(definition.adapter_version, 1);
        assert_eq!(definition.fixed_origins.len(), 1, "{provider_id}");
    }
    assert_eq!(web_search_provider_definition("exa").unwrap().release_state, ReleaseState::Shipped);
    for provider_id in
        ["parallel", "tinyfish", "search1api", "jina", "kagi", "ollama", "serper", "serpdive", "valyu", "xcrawl"]
    {
        let definition = web_search_provider_definition(provider_id).unwrap();
        assert_eq!(definition.release_state, ReleaseState::Shipped, "{provider_id}");
        assert_eq!(definition.adapter_version, 1, "{provider_id}");
        assert!(definition.explicit_only, "{provider_id}");
        assert!(!definition.automatic_by_default, "{provider_id}");
    }
    assert_eq!(web_search_provider_definition("serpbase").unwrap().release_state, ReleaseState::Blocked);
}

/// ts: the main registry exposes only shipped adapter factories and keeps experimental routes closed
#[test]
fn the_main_registry_exposes_only_shipped_adapter_factories_and_keeps_experimental_routes_closed() {
    let available: BTreeSet<&str> = shipped_provider_ids().into_iter().collect();
    assert_eq!(available, SHIPPED.into_iter().collect());
    for provider_id in SHIPPED {
        assert!(web_search_adapter_available(provider_id), "{provider_id}");
        assert!(
            aiden_web::search::adapters::provider_adapter(provider_id).is_some(),
            "{provider_id} constructs without I/O"
        );
        assert!(JSON_PROVIDERS.iter().filter(|p| p.id == provider_id).count() <= 1);
    }
    for provider_id in ["anysearch", "brightdata", "duckduckgo", "firecrawl", "searxng", "serpbase"] {
        assert!(!web_search_adapter_available(provider_id), "{provider_id}");
        assert!(aiden_web::search::adapters::provider_adapter(provider_id).is_none(), "{provider_id}");
    }
}

/// ts: shipped adapter origins are fixed HTTPS origins with no query, fragment, or credentials
#[test]
fn shipped_adapter_origins_are_fixed_https_origins_with_no_query_fragment_or_credentials() {
    for provider_id in SHIPPED {
        let definition = web_search_provider_definition(provider_id).unwrap();
        for origin in definition.fixed_origins {
            let parsed = url::Url::parse(origin).unwrap();
            assert_eq!(parsed.scheme(), "https", "{provider_id}");
            assert_eq!(parsed.origin().ascii_serialization(), *origin, "{provider_id}");
            assert!(parsed.username().is_empty() && parsed.password().is_none(), "{provider_id}");
            assert!(parsed.query().is_none() && parsed.fragment().is_none(), "{provider_id}");
        }
        // Every JSON-transport endpoint stays on one of the definition's fixed origins.
        if let Some(provider) = JSON_PROVIDERS.iter().find(|p| p.id == provider_id) {
            let endpoint = url::Url::parse(provider.endpoint).unwrap();
            assert!(
                definition.fixed_origins.contains(&endpoint.origin().ascii_serialization().as_str()),
                "{provider_id}: {} is outside the registry origins",
                provider.endpoint
            );
        }
    }
}

mod streaming_body_cleanup {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use aiden_testkit::{Clock as _, SystemClock};

    use aiden_json::json;
    use aiden_web::search::adapters::{
        HttpRequest, HttpResponse, HttpTransport, TransportError, provider_adapter_with_transport,
    };
    use aiden_web::search::core::{WebSearchRequest, WebSearchResult, WebSearchResultSet, web_search_error};
    use aiden_web::search::kit::{
        BoundedBodyChunk, BoundedBodyError, BoundedBodySource, read_bounded_web_search_json_response,
        read_bounded_web_search_response,
    };
    use aiden_web::search::registry::{CredentialMode, ProviderReadiness, RouteEntry, normalize_web_search_settings};
    use aiden_web::search::{AdapterRequest, Credentials, SearchAdapter, WebSearchService};
    use aiden_web::transport::CancelProbe;

    struct Gate {
        released: Mutex<bool>,
        cv: Condvar,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self { released: Mutex::new(false), cv: Condvar::new() })
        }

        fn wait(&self) {
            let mut g = self.released.lock().unwrap();
            while !*g {
                g = self.cv.wait(g).unwrap();
            }
        }

        fn release(&self) {
            let mut g = self.released.lock().unwrap();
            *g = true;
            self.cv.notify_all();
        }
    }

    struct TestBodySource {
        declared_length: Option<u64>,
        chunks: Mutex<VecDeque<BoundedBodyChunk>>,
        locked: AtomicBool,
        cancel_calls: AtomicUsize,
        cancel_gate: Option<Arc<Gate>>,
        cancel_error: Option<String>,
        block_until_abort: bool,
    }

    impl TestBodySource {
        fn new(chunks: Vec<BoundedBodyChunk>) -> Arc<Self> {
            Arc::new(Self {
                declared_length: None,
                chunks: Mutex::new(chunks.into()),
                locked: AtomicBool::new(false),
                cancel_calls: AtomicUsize::new(0),
                cancel_gate: None,
                cancel_error: None,
                block_until_abort: false,
            })
        }
    }

    impl BoundedBodySource for TestBodySource {
        fn declared_content_length(&self) -> Option<u64> {
            self.declared_length
        }

        fn lock(&self) {
            self.locked.store(true, Ordering::SeqCst);
        }

        fn unlock(&self) {
            self.locked.store(false, Ordering::SeqCst);
        }

        fn next_chunk(&self, abort: &AtomicBool) -> BoundedBodyChunk {
            if let Some(chunk) = self.chunks.lock().unwrap().pop_front() {
                return chunk;
            }
            if self.block_until_abort {
                while !abort.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                return BoundedBodyChunk::Eof;
            }
            BoundedBodyChunk::Eof
        }

        fn cancel(&self) -> Result<(), String> {
            self.cancel_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.cancel_gate {
                gate.wait();
            }
            if let Some(err) = &self.cancel_error {
                return Err(err.clone());
            }
            Ok(())
        }
    }

    fn wait_for_cancel(counter: &AtomicUsize) {
        // A real-time watchdog (TS `settlesPromptly`): the cleanup thread runs on its own.
        let clock = SystemClock::new();
        while counter.load(Ordering::SeqCst) == 0 && clock.monotonic() < Duration::from_millis(250) {
            std::thread::yield_now();
        }
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    /// ts: ${label} body ${failure} settles and unlocks while source cancellation is pending
    #[test]
    fn bounded_body_failures_settle_and_unlock_while_source_cancellation_is_pending() {
        type ReaderFn = fn(Arc<TestBodySource>, &AtomicBool, usize, &str) -> Result<Vec<u8>, BoundedBodyError>;
        let readers: [(&str, ReaderFn); 2] =
            [("MCP", read_bounded_web_search_response), ("JSON", read_bounded_web_search_json_response)];
        for (label, read) in readers {
            for failure in ["declared-size", "streamed-size", "invalid-chunk", "abort"] {
                let gate = Gate::new();
                let chunks = match failure {
                    "streamed-size" => vec![BoundedBodyChunk::Bytes(vec![0; 5])],
                    "invalid-chunk" => vec![BoundedBodyChunk::Invalid],
                    _ => Vec::new(),
                };
                let source = Arc::new(TestBodySource {
                    declared_length: (failure == "declared-size").then_some(5),
                    chunks: Mutex::new(chunks.into()),
                    locked: AtomicBool::new(false),
                    cancel_calls: AtomicUsize::new(0),
                    cancel_gate: Some(Arc::clone(&gate)),
                    cancel_error: None,
                    block_until_abort: failure == "abort",
                });
                let abort = Arc::new(AtomicBool::new(failure == "abort"));
                let started = SystemClock::new();
                let res = read(Arc::clone(&source), &abort, 4, "brave");
                assert!(started.monotonic() < Duration::from_millis(250), "{label} {failure} waited for body cleanup");
                match (failure, res) {
                    ("abort", Err(BoundedBodyError::Aborted)) => {}
                    (_, Err(BoundedBodyError::InvalidResponse(err))) => {
                        assert_eq!(err.kind, "invalid-response", "{label} {failure}");
                        assert_eq!(err.provider_id.as_deref(), Some("brave"), "{label} {failure}");
                    }
                    (_, other) => panic!("{label} {failure}: unexpected result {other:?}"),
                }
                assert!(!source.locked.load(Ordering::SeqCst), "{label} {failure} left stream locked");
                wait_for_cancel(&source.cancel_calls);
                gate.release();
            }
        }
    }

    /// ts: ${label} preserves the bounded error when source cancellation rejects
    #[test]
    fn bounded_body_preserves_bounded_error_when_source_cancellation_rejects() {
        type ReaderFn = fn(Arc<TestBodySource>, &AtomicBool, usize, &str) -> Result<Vec<u8>, BoundedBodyError>;
        let readers: [(&str, ReaderFn); 2] =
            [("MCP", read_bounded_web_search_response), ("JSON", read_bounded_web_search_json_response)];
        for (label, read) in readers {
            let source = Arc::new(TestBodySource {
                declared_length: None,
                chunks: Mutex::new(vec![BoundedBodyChunk::Bytes(vec![0; 5])].into()),
                locked: AtomicBool::new(false),
                cancel_calls: AtomicUsize::new(0),
                cancel_gate: None,
                cancel_error: Some("private provider cleanup detail".to_owned()),
                block_until_abort: false,
            });
            let abort = AtomicBool::new(false);
            let err = read(Arc::clone(&source), &abort, 4, "brave").unwrap_err();
            match err {
                BoundedBodyError::InvalidResponse(e) => {
                    assert_eq!(e.kind, "invalid-response", "{label}");
                    assert!(!e.message.contains("private"), "{label}: leaked private detail");
                }
                other => panic!("{label}: unexpected {other:?}"),
            }
            assert!(!source.locked.load(Ordering::SeqCst));
        }
    }

    /// ts: ${label} accepts exact-byte-limit chunks without cancelling a completed body
    #[test]
    fn bounded_body_accepts_exact_byte_limit_chunks_without_cancelling_completed_body() {
        type ReaderFn = fn(Arc<TestBodySource>, &AtomicBool, usize, &str) -> Result<Vec<u8>, BoundedBodyError>;
        let readers: [(&str, ReaderFn); 2] =
            [("MCP", read_bounded_web_search_response), ("JSON", read_bounded_web_search_json_response)];
        for (label, read) in readers {
            let source = TestBodySource::new(vec![
                BoundedBodyChunk::Bytes(vec![1, 2]),
                BoundedBodyChunk::Bytes(vec![3, 4]),
                BoundedBodyChunk::Eof,
            ]);
            let abort = AtomicBool::new(false);
            let got = read(Arc::clone(&source), &abort, 4, "brave").unwrap();
            assert_eq!(got, vec![1, 2, 3, 4], "{label}");
            assert_eq!(source.cancel_calls.load(Ordering::SeqCst), 0, "{label}");
            assert!(!source.locked.load(Ordering::SeqCst), "{label}");
        }
    }

    struct QuotaDiscardTransport {
        gate: Arc<Gate>,
        cancel_calls: Arc<AtomicUsize>,
    }

    impl HttpTransport for QuotaDiscardTransport {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            let gate = Arc::clone(&self.gate);
            let calls = Arc::clone(&self.cancel_calls);
            let _ = std::thread::spawn(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                gate.wait();
            });
            Ok(HttpResponse { status: 429, body: Vec::new(), content_type: None })
        }
    }

    /// ts: ${providerId} HTTP quota errors do not wait for discarded body cleanup
    #[test]
    fn http_quota_errors_do_not_wait_for_discarded_body_cleanup() {
        for provider_id in ["brave", "perplexity", "jina"] {
            let gate = Gate::new();
            let cancel_calls = Arc::new(AtomicUsize::new(0));
            let transport =
                Arc::new(QuotaDiscardTransport { gate: Arc::clone(&gate), cancel_calls: Arc::clone(&cancel_calls) });
            let adapter = provider_adapter_with_transport(provider_id, transport).unwrap();
            let started = SystemClock::new();
            let err = adapter
                .search(&AdapterRequest {
                    query: "test".to_owned(),
                    num_results: 1,
                    credential_mode: CredentialMode::ApiKey,
                    credential: Some("test-key".to_owned()),
                    existing_auth: None,
                })
                .unwrap_err();
            assert!(started.monotonic() < Duration::from_millis(250), "{provider_id} waited for body cleanup");
            match err {
                aiden_web::search::core::CaughtError::Search(e) => {
                    assert_eq!(e.kind, "quota", "{provider_id}");
                    assert_eq!(e.provider_id.as_deref(), Some(provider_id));
                }
                other => panic!("{provider_id}: unexpected {other:?}"),
            }
            wait_for_cancel(&cancel_calls);
            gate.release();
        }
    }

    struct StalledAdapter {
        gate: Arc<Gate>,
        cancel_calls: Arc<AtomicUsize>,
        started: Arc<Gate>,
    }

    impl SearchAdapter for StalledAdapter {
        fn search(
            &self,
            _request: &AdapterRequest,
        ) -> Result<WebSearchResultSet, aiden_web::search::core::CaughtError> {
            self.started.release();
            self.cancel_calls.fetch_add(1, Ordering::SeqCst);
            self.gate.wait();
            Err(aiden_web::search::core::CaughtError::Search(web_search_error("unavailable", None)))
        }
    }

    /// ts: ${providerId} service reports ${failure} while body cleanup is pending
    #[test]
    fn service_reports_timeout_or_cancelled_while_body_cleanup_is_pending() {
        for provider_id in ["exa", "brave"] {
            for failure in ["timeout", "cancelled"] {
                let gate = Gate::new();
                let started_gate = Gate::new();
                let cancel_calls = Arc::new(AtomicUsize::new(0));
                let adapter = Arc::new(StalledAdapter {
                    gate: Arc::clone(&gate),
                    cancel_calls: Arc::clone(&cancel_calls),
                    started: Arc::clone(&started_gate),
                });
                let service = WebSearchService::new(Arc::new(move |entry: &RouteEntry| {
                    (entry.provider_id == provider_id).then(|| Arc::clone(&adapter) as Arc<dyn SearchAdapter>)
                }))
                .with_timeout(if failure == "timeout" { Duration::from_millis(20) } else { Duration::from_secs(10) })
                .with_credentials(Credentials {
                    get_credential: Arc::new(|_| Some("test-key".to_owned())),
                    get_credential_pool: None,
                    resolve_existing_auth: None,
                });
                let settings = normalize_web_search_settings(&json!({
                    "version": 2,
                    "enabled": true,
                    "selection": { "mode": "fixed", "providerId": provider_id, "credentialMode": "api-key" }
                }))
                .unwrap();
                let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
                let aborted = Arc::new(AtomicBool::new(false));
                let aborted_for_thread = Arc::clone(&aborted);
                let started_for_thread = Arc::clone(&started_gate);
                if failure == "cancelled" {
                    std::thread::spawn(move || {
                        started_for_thread.wait();
                        aborted_for_thread.store(true, Ordering::SeqCst);
                    });
                }
                let cancel_probe: CancelProbe =
                    Arc::new(move || aborted.load(Ordering::SeqCst).then(|| "cancelled".to_owned()));
                let t0 = SystemClock::new();
                let err = service
                    .execute(
                        &prepared,
                        &WebSearchRequest { query: "test".to_owned(), num_results: 5 },
                        Some(&cancel_probe),
                    )
                    .unwrap_err();
                assert!(t0.monotonic() < Duration::from_millis(250), "{provider_id} {failure} waited for cleanup");
                assert_eq!(err.kind, failure, "{provider_id} {failure}");
                assert_eq!(err.provider_id.as_deref(), Some(provider_id));
                wait_for_cancel(&cancel_calls);
                gate.release();
            }
        }
    }

    /// ts: a stalled discarded body does not block the explicitly configured fallback
    #[test]
    fn stalled_discarded_body_does_not_block_explicitly_configured_fallback() {
        let gate = Gate::new();
        let cancel_calls = Arc::new(AtomicUsize::new(0));
        struct FirstInvalidThenOk {
            gate: Arc<Gate>,
            cancel_calls: Arc<AtomicUsize>,
        }
        impl SearchAdapter for FirstInvalidThenOk {
            fn search(
                &self,
                _request: &AdapterRequest,
            ) -> Result<WebSearchResultSet, aiden_web::search::core::CaughtError> {
                let source = Arc::new(TestBodySource {
                    declared_length: Some(5),
                    chunks: Mutex::new(VecDeque::new()),
                    locked: AtomicBool::new(false),
                    cancel_calls: AtomicUsize::new(0),
                    cancel_gate: Some(Arc::clone(&self.gate)),
                    cancel_error: None,
                    block_until_abort: false,
                });
                let calls = Arc::clone(&self.cancel_calls);
                let abort = AtomicBool::new(false);
                let Err(BoundedBodyError::InvalidResponse(err)) =
                    read_bounded_web_search_response(Arc::clone(&source), &abort, 4, "exa")
                else {
                    unreachable!()
                };
                calls.fetch_add(1, Ordering::SeqCst);
                Err(aiden_web::search::core::CaughtError::Search(err))
            }
        }
        struct OkBrave;
        impl SearchAdapter for OkBrave {
            fn search(
                &self,
                _request: &AdapterRequest,
            ) -> Result<WebSearchResultSet, aiden_web::search::core::CaughtError> {
                Ok(WebSearchResultSet {
                    provider_id: "brave".to_owned(),
                    results: vec![WebSearchResult {
                        title: "Fallback".to_owned(),
                        url: "https://example.test/fallback".to_owned(),
                        text: "Recovered".to_owned(),
                    }],
                })
            }
        }

        let first = Arc::new(FirstInvalidThenOk { gate: Arc::clone(&gate), cancel_calls: Arc::clone(&cancel_calls) });
        let second = Arc::new(OkBrave);
        let service = WebSearchService::new(Arc::new(move |entry: &RouteEntry| match entry.provider_id.as_str() {
            "exa" => Some(Arc::clone(&first) as Arc<dyn SearchAdapter>),
            "brave" => Some(Arc::clone(&second) as Arc<dyn SearchAdapter>),
            _ => None,
        }))
        .with_credentials(Credentials {
            get_credential: Arc::new(|_| Some("test-key".to_owned())),
            get_credential_pool: None,
            resolve_existing_auth: None,
        });
        let settings = normalize_web_search_settings(&json!({
            "version": 2,
            "enabled": true,
            "selection": {
                "mode": "automatic",
                "route": [
                    { "providerId": "exa", "credentialMode": "anonymous" },
                    { "providerId": "brave", "credentialMode": "api-key" }
                ],
                "fallbackOn": ["invalid-response"]
            }
        }))
        .unwrap();
        let prepared = service.prepare(&settings, &|_| ProviderReadiness::default()).unwrap();
        let t0 = SystemClock::new();
        let result =
            service.execute(&prepared, &WebSearchRequest { query: "test".to_owned(), num_results: 5 }, None).unwrap();
        assert!(t0.monotonic() < Duration::from_millis(250), "fallback waited on stalled cleanup");
        assert_eq!(result.provider_id, "brave");
        assert_eq!(result.results[0].url, "https://example.test/fallback");
        assert_eq!(cancel_calls.load(Ordering::SeqCst), 1);
        gate.release();
    }
}
