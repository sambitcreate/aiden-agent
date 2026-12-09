//! port-of: main/services/web-search.test.ts
//!
//! The routing/credential cases reached by the Rust service seam: keyed routes read only the
//! provider the route selected, a keyless keyed route is closed before any request, a route that
//! cannot run publishes no tool, automatic routing charges and fences each sent attempt, existing
//! provider auth is re-verified before and after I/O, and a pooled provider fails over across its
//! keys and then falls back along the automatic route. Every request goes to a fake transport or
//! adapter; nothing touches the network.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_json::{Value, json};
use aiden_web::search::adapters::ResolvedExistingAuth;
use aiden_web::search::adapters::{HttpRequest, HttpResponse, HttpTransport, TransportError};
use aiden_web::search::core::{CaughtError, WebSearchError, WebSearchResult, WebSearchResultSet, web_search_error};
use aiden_web::search::key_pool::{CooldownReason, KeyPoolTracker};
use aiden_web::search::key_pool::{KeyPool, KeyPoolStrategy, PooledKey};
use aiden_web::search::registry::RouteEntry;
use aiden_web::search::registry::{ProviderReadiness, normalize_web_search_settings};
use aiden_web::search::{AdapterRequest, SearchAdapter, SearchHooks};
use aiden_web::search::{Credentials, WebSearchService, core::WebSearchRequest};

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text};

struct RecordingTransport {
    inner: FakeTransport,
    sent: Arc<AtomicUsize>,
}

impl Clone for RecordingTransport {
    fn clone(&self) -> Self {
        Self { inner: self.inner.clone(), sent: Arc::clone(&self.sent) }
    }
}

impl HttpTransport for RecordingTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        self.inner.send(request)
    }
}

fn settings(value: Value) -> aiden_web::search::registry::WebSearchSettings {
    normalize_web_search_settings(&value).unwrap()
}

fn request() -> WebSearchRequest {
    WebSearchRequest { query: "current provider documentation".to_owned(), num_results: 2 }
}

fn keyed_fixed_route(provider_id: &str) -> aiden_web::search::registry::WebSearchSettings {
    settings(json!({
        "version": 2,
        "enabled": true,
        "selection": { "mode": "fixed", "providerId": provider_id, "credentialMode": "api-key" },
        "providerConfig": {},
    }))
}

/// ts: keyed Wave 1 routes read only the routed provider credential and publish results
#[test]
fn keyed_wave_1_routes_read_only_the_routed_provider_credential_and_publish_results() {
    let reads = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let reads_for_reader = Arc::clone(&reads);
    let credentials = Credentials {
        get_credential: Arc::new(move |provider_id: &str| {
            reads_for_reader.lock().unwrap().push(provider_id.to_owned());
            (provider_id == "brave").then(|| format!("  {PRIVATE_KEY}  "))
        }),
        get_credential_pool: None,
        resolve_existing_auth: None,
    };
    let transport = FakeTransport::reply(200, &fixture_text("brave-search/json-success.json"));
    let provider = "brave";
    let service = Arc::new(
        WebSearchService::new(Arc::new(move |entry: &aiden_web::search::registry::RouteEntry| {
            (entry.provider_id == provider)
                .then(|| {
                    aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                })
                .flatten()
        }))
        .with_credentials(credentials),
    );
    let prepared = service.prepare(&keyed_fixed_route("brave"), &|_| ProviderReadiness::default()).unwrap();
    assert!(prepared.attempts[0].ready, "the routed key makes the attempt ready");
    let result = service.execute(&prepared, &request(), None).unwrap();
    assert_eq!(result.provider_id, "brave");
    assert_eq!(result.results.len(), 2);
    assert_eq!(*reads.lock().unwrap(), ["brave"], "only the routed provider's key is read");
}

/// ts: a keyed Wave 1 route without its provider credential is closed before fetch
#[test]
fn a_keyed_wave_1_route_without_its_provider_credential_is_closed_before_fetch() {
    let sent = Arc::new(AtomicUsize::new(0));
    let transport = RecordingTransport {
        inner: FakeTransport::reply(200, &fixture_text("brave-search/json-success.json")),
        sent: Arc::clone(&sent),
    };
    let provider = "brave";
    let service = WebSearchService::new(Arc::new(move |entry: &aiden_web::search::registry::RouteEntry| {
        (entry.provider_id == provider)
            .then(|| {
                aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
            })
            .flatten()
    }))
    .with_credentials(Credentials {
        get_credential: Arc::new(|_| None),
        get_credential_pool: None,
        resolve_existing_auth: None,
    });
    let prepared = service.prepare(&keyed_fixed_route("brave"), &|_| ProviderReadiness::default()).unwrap();
    assert!(!prepared.attempts[0].ready);
    let error = service.execute(&prepared, &request(), None).unwrap_err();
    assert_eq!(error.kind, "config");
    assert_eq!(sent.load(Ordering::SeqCst), 0, "nothing may be fetched without its key");
}

type Search = Arc<dyn Fn(&AdapterRequest) -> Result<WebSearchResultSet, CaughtError> + Send + Sync>;

/// A provider adapter answering from a closure (TS `adapterFactories` overrides).
struct FnAdapter(Search);

impl SearchAdapter for FnAdapter {
    fn search(&self, request: &AdapterRequest) -> Result<WebSearchResultSet, CaughtError> {
        (self.0)(request)
    }
}

fn fn_adapter(
    search: impl Fn(&AdapterRequest) -> Result<WebSearchResultSet, CaughtError> + Send + Sync + 'static,
) -> Arc<dyn SearchAdapter> {
    Arc::new(FnAdapter(Arc::new(search)))
}

/// A service whose adapter table maps provider ids to the given adapters.
fn service_with(adapters: Vec<(&'static str, Arc<dyn SearchAdapter>)>) -> WebSearchService {
    WebSearchService::new(Arc::new(move |entry: &RouteEntry| {
        adapters.iter().find(|(id, _)| *id == entry.provider_id).map(|(_, adapter)| Arc::clone(adapter))
    }))
}

fn evidence(provider_id: &str) -> WebSearchResultSet {
    WebSearchResultSet {
        provider_id: provider_id.to_owned(),
        results: vec![WebSearchResult {
            title: "Result".to_owned(),
            url: "https://example.test/result".to_owned(),
            text: "Evidence".to_owned(),
        }],
    }
}

fn quota(provider_id: &str) -> CaughtError {
    CaughtError::Search(web_search_error("quota", Some(provider_id)))
}

fn route(selection: Value) -> aiden_web::search::registry::WebSearchSettings {
    settings(json!({ "version": 2, "enabled": true, "selection": selection, "providerConfig": {} }))
}

fn automatic(first: (&str, &str), second: (&str, &str)) -> aiden_web::search::registry::WebSearchSettings {
    route(json!({
        "mode": "automatic",
        "route": [
            { "providerId": first.0, "credentialMode": first.1 },
            { "providerId": second.0, "credentialMode": second.1 },
        ],
        "fallbackOn": ["quota"],
    }))
}

fn fixed(provider_id: &str, credential_mode: &str) -> aiden_web::search::registry::WebSearchSettings {
    route(json!({ "mode": "fixed", "providerId": provider_id, "credentialMode": credential_mode }))
}

fn ready(_: &str) -> ProviderReadiness {
    ProviderReadiness::default()
}

fn kind(result: Result<WebSearchResultSet, WebSearchError>) -> (&'static str, Option<String>) {
    let error = result.expect_err("the search must fail");
    (error.kind, error.provider_id)
}

/// ts: Parallel MCP supports anonymous and keyed routes without cross-reading credentials
#[test]
fn parallel_mcp_supports_anonymous_and_keyed_routes_without_cross_reading_credentials() {
    let run = |credential_mode: &str| {
        let reads = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let reads_for_reader = Arc::clone(&reads);
        let transport = FakeTransport::reply(200, &fixture_text("parallel-mcp/json-success.json"));
        let sent = transport.clone();
        let service = service_with(vec![(
            "parallel-mcp",
            aiden_web::search::adapters::provider_adapter_with_transport("parallel-mcp", Arc::new(transport)).unwrap(),
        )])
        .with_credentials(Credentials {
            get_credential: Arc::new(move |provider_id: &str| {
                reads_for_reader.lock().unwrap().push(provider_id.to_owned());
                (provider_id == "parallel-mcp").then(|| PRIVATE_KEY.to_owned())
            }),
            get_credential_pool: None,
            resolve_existing_auth: None,
        });
        let prepared = service.prepare(&fixed("parallel-mcp", credential_mode), &ready).unwrap();
        let result = service.execute(&prepared, &request(), None).unwrap();
        let reads = reads.lock().unwrap().clone();
        (reads, sent.requests().remove(0), result)
    };

    let (calls, init, result) = run("anonymous");
    assert!(calls.is_empty(), "an anonymous route reads no credential");
    assert_eq!(result.provider_id, "parallel-mcp");
    assert_eq!(init.header("Authorization"), None);

    let (calls, init, result) = run("api-key");
    assert_eq!(calls, ["parallel-mcp"]);
    assert_eq!(result.provider_id, "parallel-mcp");
    assert_eq!(init.header("Authorization"), Some(format!("Bearer {PRIVATE_KEY}").as_str()));
    assert!(!init.body.unwrap_or_default().contains(PRIVATE_KEY), "the key never goes in the body");
}

/// ts: enabled routes without a ready adapter do not publish an unusable tool
#[test]
fn enabled_routes_without_a_ready_adapter_do_not_publish_an_unusable_tool() {
    let sent = Arc::new(AtomicUsize::new(0));
    let transport = RecordingTransport { inner: FakeTransport::reply(200, "{}"), sent: Arc::clone(&sent) };
    let service = WebSearchService::new(Arc::new(move |entry: &RouteEntry| {
        aiden_web::search::adapters::provider_adapter_with_transport(&entry.provider_id, Arc::new(transport.clone()))
    }))
    .with_credentials(Credentials {
        get_credential: Arc::new(|_| None),
        get_credential_pool: None,
        resolve_existing_auth: None,
    });
    let prepared = service.prepare(&fixed("exa", "api-key"), &ready).unwrap();
    assert!(prepared.enabled);
    assert!(!prepared.attempts[0].ready, "keyed Exa without its key needs setup");
    assert!(!prepared.has_runnable_attempt(), "no tool is published for a route that cannot run");
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}

/// ts: automatic routing charges each sent attempt, preserves order, and falls back only on selected errors
#[test]
fn automatic_routing_charges_each_sent_attempt_preserves_order_and_falls_back_only_on_selected_errors() {
    let service = service_with(vec![
        ("exa", fn_adapter(|_| Err(quota("exa")))),
        ("parallel-mcp", fn_adapter(|_| Ok(evidence("parallel-mcp")))),
    ]);
    let prepared = service.prepare(&automatic(("exa", "anonymous"), ("parallel-mcp", "anonymous")), &ready).unwrap();
    let calls = std::sync::Mutex::new(Vec::<String>::new());
    let revalidated = std::sync::Mutex::new(Vec::<String>::new());
    let before = |provider_id: &str| -> Result<(), WebSearchError> {
        calls.lock().unwrap().push(provider_id.to_owned());
        Ok(())
    };
    let after = |provider_id: &str, _: &WebSearchResultSet| {
        revalidated.lock().unwrap().push(provider_id.to_owned());
        true
    };
    let hooks = SearchHooks { before_provider_attempt: Some(&before), revalidate_after_attempt: Some(&after) };
    let result = service.execute_with(&prepared, &request(), None, &hooks).unwrap();
    assert_eq!(result.provider_id, "parallel-mcp");
    assert_eq!(*calls.lock().unwrap(), ["exa", "parallel-mcp"]);
    assert_eq!(*revalidated.lock().unwrap(), ["parallel-mcp"]);
}

/// ts: fixed routing never falls back and a failed post-I/O revalidation never publishes evidence
#[test]
fn fixed_routing_never_falls_back_and_a_failed_post_io_revalidation_never_publishes_evidence() {
    let fixed_calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&fixed_calls);
    let service = service_with(vec![
        (
            "exa",
            fn_adapter(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Err(quota("exa"))
            }),
        ),
        ("parallel-mcp", fn_adapter(|_| Ok(evidence("parallel-mcp")))),
    ]);
    let prepared = service.prepare(&fixed("exa", "anonymous"), &ready).unwrap();
    assert_eq!(kind(service.execute(&prepared, &request(), None)).0, "quota");
    assert_eq!(fixed_calls.load(Ordering::SeqCst), 1);

    let fenced = service_with(vec![("exa", fn_adapter(|_| Ok(evidence("exa"))))]);
    let prepared = fenced.prepare(&aiden_web::search::registry::fresh_web_search_settings(), &ready).unwrap();
    let refuse = |_: &str, _: &WebSearchResultSet| false;
    let hooks = SearchHooks { revalidate_after_attempt: Some(&refuse), ..SearchHooks::default() };
    assert_eq!(kind(fenced.execute_with(&prepared, &request(), None, &hooks)).0, "unavailable");
}

/// ts: the pre-attempt fence can refuse a later automatic destination without issuing its request
#[test]
fn the_pre_attempt_fence_can_refuse_a_later_automatic_destination_without_issuing_its_request() {
    let second_request = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&second_request);
    let service = service_with(vec![
        ("exa", fn_adapter(|_| Err(quota("exa")))),
        (
            "parallel-mcp",
            fn_adapter(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(evidence("parallel-mcp"))
            }),
        ),
    ]);
    let prepared = service.prepare(&automatic(("exa", "anonymous"), ("parallel-mcp", "anonymous")), &ready).unwrap();
    let before = |provider_id: &str| -> Result<(), WebSearchError> {
        if provider_id == "parallel-mcp" { Err(web_search_error("unavailable", Some(provider_id))) } else { Ok(()) }
    };
    let hooks = SearchHooks { before_provider_attempt: Some(&before), ..SearchHooks::default() };
    assert_eq!(kind(service.execute_with(&prepared, &request(), None, &hooks)).0, "unavailable");
    assert_eq!(second_request.load(Ordering::SeqCst), 0);
}

/// ts: timeout and caller cancellation are closed before a result can escape
#[test]
fn timeout_and_caller_cancellation_are_closed_before_a_result_can_escape() {
    let started = Arc::new(AtomicUsize::new(0));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Arc::new(std::sync::Mutex::new(held));
    let counted = Arc::clone(&started);
    let service = service_with(vec![(
        "exa",
        fn_adapter(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            // Hold the request well past the 5 ms limit; whatever it returns afterwards is late.
            held.lock().unwrap().recv_timeout(std::time::Duration::from_secs(5)).ok();
            Ok(evidence("exa"))
        }),
    )])
    .with_timeout(std::time::Duration::from_millis(5));
    let prepared = service.prepare(&aiden_web::search::registry::fresh_web_search_settings(), &ready).unwrap();
    assert_eq!(kind(service.execute(&prepared, &request(), None)), ("timeout", Some("exa".to_owned())));
    assert_eq!(started.load(Ordering::SeqCst), 1, "the request was in flight when the limit passed");
    release.send(()).ok();

    let cancelled: aiden_web::transport::CancelProbe = Arc::new(|| Some("aborted".to_owned()));
    assert_eq!(kind(service.execute(&prepared, &request(), Some(&cancelled))).0, "cancelled");
    assert_eq!(started.load(Ordering::SeqCst), 1, "a cancelled search sends nothing");
}

fn openai_existing_resolution(credential: &str) -> ResolvedExistingAuth {
    ResolvedExistingAuth {
        target_provider_id: "openai".to_owned(),
        source_provider_id: "openai".to_owned(),
        model_id: "gpt-5.6".to_owned(),
        model_api: "openai-responses".to_owned(),
        endpoint: aiden_web::search::adapters::OPENAI_WEB_SEARCH_ENDPOINT.to_owned(),
        credential: credential.to_owned(),
        headers: vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {credential}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ],
    }
}

/// The host's redacted status: an existing-auth binding that targets OpenAI.
fn openai_existing_status(provider_id: &str) -> ProviderReadiness {
    ProviderReadiness { has_existing_provider_auth: provider_id == "openai", ..ProviderReadiness::default() }
}

fn existing_auth_credentials(
    resolve: impl Fn() -> Option<ResolvedExistingAuth> + Send + Sync + 'static,
) -> Credentials {
    Credentials {
        get_credential: Arc::new(|_| None),
        get_credential_pool: None,
        resolve_existing_auth: Some(Arc::new(resolve)),
    }
}

/// ts: existing-auth readiness is bound to the attempted provider identity
#[test]
fn existing_auth_readiness_is_bound_to_the_attempted_provider_identity() {
    let adapter_calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&adapter_calls);
    let service = service_with(vec![(
        "xai",
        fn_adapter(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(WebSearchResultSet { provider_id: "xai".to_owned(), results: Vec::new() })
        }),
    )])
    .with_credentials(existing_auth_credentials(|| Some(openai_existing_resolution("bound-openai-key"))));
    let prepared = service.prepare(&fixed("xai", "existing-provider-auth"), &openai_existing_status).unwrap();
    assert!(!prepared.attempts[0].ready, "an OpenAI binding does not make xAI ready");
    assert_eq!(kind(service.execute(&prepared, &request(), None)), ("config", Some("xai".to_owned())));
    assert_eq!(adapter_calls.load(Ordering::SeqCst), 0);
}

/// ts: failed existing-auth resolution does not consume an attempt or issue a request
#[test]
fn failed_existing_auth_resolution_does_not_consume_an_attempt_or_issue_a_request() {
    let adapter_calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&adapter_calls);
    let service = service_with(vec![(
        "openai",
        fn_adapter(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(WebSearchResultSet { provider_id: "openai".to_owned(), results: Vec::new() })
        }),
    )])
    // The binding is revoked: resolution fails every time.
    .with_credentials(existing_auth_credentials(|| None));
    let prepared = service.prepare(&fixed("openai", "existing-provider-auth"), &openai_existing_status).unwrap();
    assert!(prepared.attempts[0].ready, "the redacted status still reports the binding");
    let before_calls = AtomicUsize::new(0);
    let before = |_: &str| -> Result<(), WebSearchError> {
        before_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    let hooks = SearchHooks { before_provider_attempt: Some(&before), ..SearchHooks::default() };
    assert_eq!(kind(service.execute_with(&prepared, &request(), None, &hooks)), ("auth", Some("openai".to_owned())));
    assert_eq!(before_calls.load(Ordering::SeqCst), 0);
    assert_eq!(adapter_calls.load(Ordering::SeqCst), 0);
}

/// Runs a fixed OpenAI existing-auth search whose request is held until `during` has run.
fn deferred_existing_auth_search(
    resolve: impl Fn() -> Option<ResolvedExistingAuth> + Send + Sync + 'static,
    during: impl FnOnce(),
) -> (Result<WebSearchResultSet, WebSearchError>, usize) {
    let adapter_calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&adapter_calls);
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let started_tx = std::sync::Mutex::new(started_tx);
    let release_rx = std::sync::Mutex::new(release_rx);
    let service = service_with(vec![(
        "openai",
        fn_adapter(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            started_tx.lock().unwrap().send(()).ok();
            release_rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(10)).ok();
            Ok(WebSearchResultSet { provider_id: "openai".to_owned(), results: Vec::new() })
        }),
    )])
    .with_credentials(existing_auth_credentials(resolve));
    let prepared = service.prepare(&fixed("openai", "existing-provider-auth"), &openai_existing_status).unwrap();
    let search = std::thread::spawn(move || service.execute(&prepared, &request(), None));
    started_rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the adapter started");
    during();
    release_tx.send(()).ok();
    (search.join().unwrap(), adapter_calls.load(Ordering::SeqCst))
}

/// ts: same-model key re-consent during deferred I/O fences old evidence before publication
#[test]
fn same_model_key_re_consent_during_deferred_io_fences_old_evidence_before_publication() {
    let current_key = Arc::new(std::sync::Mutex::new("existing-key-before-reconsent".to_owned()));
    let reader = Arc::clone(&current_key);
    // The redacted status stays ready with the same model; only the exact main-only resolution
    // tells the keys apart.
    let (result, adapter_calls) = deferred_existing_auth_search(
        move || Some(openai_existing_resolution(&reader.lock().unwrap())),
        || *current_key.lock().unwrap() = "existing-key-after-reconsent".to_owned(),
    );
    assert_eq!(kind(result), ("auth", Some("openai".to_owned())));
    assert_eq!(adapter_calls, 1);
}

/// ts: revocation during deferred existing-auth I/O fences evidence before publication
#[test]
fn revocation_during_deferred_existing_auth_io_fences_evidence_before_publication() {
    let revoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = Arc::clone(&revoked);
    let (result, adapter_calls) = deferred_existing_auth_search(
        move || (!reader.load(Ordering::SeqCst)).then(|| openai_existing_resolution("existing-key-before-revoke")),
        || revoked.store(true, Ordering::SeqCst),
    );
    assert_eq!(kind(result), ("auth", Some("openai".to_owned())));
    assert_eq!(adapter_calls, 1);
}

/// ts: a pooled Tavily route fails over between keys, charges each keyed request, and then falls back
#[test]
fn a_pooled_tavily_route_fails_over_between_keys_charges_each_keyed_request_and_then_falls_back() {
    type Statuses = Arc<std::sync::Mutex<std::collections::HashMap<String, u16>>>;
    #[derive(Clone)]
    struct PoolTransport {
        sent: Arc<std::sync::Mutex<Vec<String>>>,
        status_by_key: Statuses,
    }
    impl HttpTransport for PoolTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            let key = request.header("Authorization").unwrap_or_default().trim_start_matches("Bearer ").to_owned();
            self.sent.lock().unwrap().push(key.clone());
            let status = self.status_by_key.lock().unwrap().get(&key).copied().unwrap_or(500);
            let body = if status == 200 {
                r#"{"results":[{"title":"Pooled","url":"https://example.test/pooled","content":"Evidence"}]}"#
            } else {
                "{}"
            };
            Ok(HttpResponse {
                status,
                body: body.as_bytes().to_vec(),
                content_type: Some("application/json".to_owned()),
            })
        }
    }
    let status_by_key: Statuses = Arc::new(std::sync::Mutex::new(
        [("tvly-first".to_owned(), 429), ("tvly-second".to_owned(), 200)].into_iter().collect(),
    ));
    let sent = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let transport = PoolTransport { sent: Arc::clone(&sent), status_by_key: Arc::clone(&status_by_key) };
    let tracker = Arc::new(KeyPoolTracker::new(Arc::new(|| 1_000)));
    let service = service_with(vec![
        (
            "tavily",
            aiden_web::search::adapters::provider_adapter_with_transport("tavily", Arc::new(transport)).unwrap(),
        ),
        ("parallel-mcp", fn_adapter(|_| Ok(evidence("parallel-mcp")))),
    ])
    .with_key_pool_tracker(Arc::clone(&tracker))
    .with_credentials(Credentials {
        get_credential: Arc::new(|_| Some("tvly-first".to_owned())),
        get_credential_pool: Some(Arc::new(|provider_id: &str| {
            (provider_id == "tavily").then(|| KeyPool {
                strategy: KeyPoolStrategy::Ordered,
                keys: vec![
                    PooledKey { id: "primary".to_owned(), key: "tvly-first".to_owned() },
                    PooledKey { id: "second".to_owned(), key: "tvly-second".to_owned() },
                ],
            })
        })),
        resolve_existing_auth: None,
    });
    let prepared = service.prepare(&automatic(("tavily", "api-key"), ("parallel-mcp", "anonymous")), &ready).unwrap();
    let charged = std::sync::Mutex::new(Vec::<String>::new());
    let charge = |provider_id: &str| -> Result<(), WebSearchError> {
        charged.lock().unwrap().push(provider_id.to_owned());
        Ok(())
    };
    let hooks = SearchHooks { before_provider_attempt: Some(&charge), ..SearchHooks::default() };

    let first = service.execute_with(&prepared, &request(), None, &hooks).unwrap();
    assert_eq!(first.provider_id, "tavily");
    assert_eq!(first.results[0].url, "https://example.test/pooled");
    assert_eq!(*sent.lock().unwrap(), ["tvly-first", "tvly-second"]);
    assert_eq!(*charged.lock().unwrap(), ["tavily", "tavily"]);
    assert_eq!(tracker.cooldown("tavily", "primary").map(|c| c.reason), Some(CooldownReason::Quota));

    // Once every pooled key is limited, the route falls back to the next provider.
    status_by_key.lock().unwrap().insert("tvly-second".to_owned(), 432);
    sent.lock().unwrap().clear();
    charged.lock().unwrap().clear();
    let second = service.execute_with(&prepared, &request(), None, &hooks).unwrap();
    assert_eq!(*sent.lock().unwrap(), ["tvly-second"]);
    assert_eq!(second.provider_id, "parallel-mcp");
    assert_eq!(*charged.lock().unwrap(), ["tavily", "parallel-mcp"]);

    sent.lock().unwrap().clear();
    let third = service.execute(&prepared, &request(), None).unwrap();
    assert_eq!(third.provider_id, "parallel-mcp");
    assert!(sent.lock().unwrap().is_empty(), "a fully cooling pool sends no Tavily request");
}

fn exa_rpc_body(title: &str, url: &str, text: &str) -> String {
    let inner = aiden_json::to_string(&json!({ "results": [{ "title": title, "url": url, "text": text }] }));
    aiden_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "content": [{
                "type": "text",
                "text": inner,
            }],
        },
    }))
}

/// ts: fresh foreground construction persists the anonymous Exa route and sends no key
#[test]
fn fresh_foreground_construction_persists_the_anonymous_exa_route_and_sends_no_key() {
    use aiden_json::Object;
    use aiden_web::search::registry::{WebSearchSettings, fresh_web_search_settings};
    use aiden_web::search::resolve_web_search_settings_for_foreground;

    let persisted = Arc::new(std::sync::Mutex::new(Option::<WebSearchSettings>::None));
    let captured = Arc::new(std::sync::Mutex::new(Option::<HttpRequest>::None));
    struct CaptureTransport {
        body: String,
        captured: Arc<std::sync::Mutex<Option<HttpRequest>>>,
    }
    impl HttpTransport for CaptureTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            *self.captured.lock().unwrap() = Some(request.clone());
            Ok(HttpResponse {
                status: 200,
                content_type: Some("application/json".to_owned()),
                body: self.body.as_bytes().to_vec(),
            })
        }
    }

    let mut marker = Object::new();
    marker.insert("seeded", Value::Bool(false));
    let persisted_for_save = Arc::clone(&persisted);
    let resolved = resolve_web_search_settings_for_foreground(
        &Object::new(),
        Some(&marker),
        &|| None,
        Some(&|saved| {
            *persisted_for_save.lock().unwrap() = Some(saved.clone());
            Ok(())
        }),
    )
    .unwrap();

    let transport = Arc::new(CaptureTransport {
        body: exa_rpc_body("Exa docs", "https://exa.ai/docs", "Docs"),
        captured: Arc::clone(&captured),
    });
    let service = WebSearchService::new(Arc::new(move |entry: &RouteEntry| {
        (entry.provider_id == "exa")
            .then(|| {
                aiden_web::search::adapters::provider_adapter_with_transport(
                    "exa",
                    Arc::clone(&transport) as Arc<dyn HttpTransport>,
                )
            })
            .flatten()
    }));

    let prepared = service.prepare_resolved(&resolved, &|_| ProviderReadiness::default()).unwrap();
    assert!(prepared.has_runnable_attempt());
    let result = service
        .execute(&prepared, &WebSearchRequest { query: "current Exa documentation".to_owned(), num_results: 5 }, None)
        .unwrap();
    assert_eq!(result.provider_id, "exa");
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].title, "Exa docs");
    assert_eq!(result.results[0].url, "https://exa.ai/docs");
    assert_eq!(result.results[0].text, "Docs");

    let req = captured.lock().unwrap().clone().expect("exa request sent");
    assert_eq!(req.url, "https://mcp.exa.ai/mcp?tools=web_search_exa");
    assert!(!req.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("x-api-key")));
    assert!(!format!("{req:?}").contains(PRIVATE_KEY));
    assert_eq!(*persisted.lock().unwrap(), Some(fresh_web_search_settings()));

    let availability = service.availability(&resolved.settings, &|_| ProviderReadiness::default());
    assert!(availability.enabled);
    assert!(availability.ready);
    assert!(!format!("{availability:?}").contains(PRIVATE_KEY));
}

/// ts: legacy keyed Exa migration uses a fixed API-key snapshot without putting the key in the request body
#[test]
fn legacy_keyed_exa_migration_uses_a_fixed_api_key_snapshot_without_putting_the_key_in_the_request_body() {
    use aiden_json::Object;
    use aiden_web::search::registry::CredentialMode;
    use aiden_web::search::resolve_web_search_settings_for_foreground;

    let captured = Arc::new(std::sync::Mutex::new(Option::<HttpRequest>::None));
    struct CaptureTransport {
        body: String,
        captured: Arc<std::sync::Mutex<Option<HttpRequest>>>,
    }
    impl HttpTransport for CaptureTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            *self.captured.lock().unwrap() = Some(request.clone());
            Ok(HttpResponse {
                status: 200,
                content_type: Some("application/json".to_owned()),
                body: self.body.as_bytes().to_vec(),
            })
        }
    }

    let mut marker = Object::new();
    marker.insert("seeded", Value::Bool(true));
    let mut settings_obj = Object::new();
    settings_obj.insert("exaEnabled", Value::Bool(true));

    let reads = Arc::new(AtomicUsize::new(0));
    let reads_for_legacy = Arc::clone(&reads);
    let resolved = resolve_web_search_settings_for_foreground(
        &settings_obj,
        Some(&marker),
        &|| {
            reads_for_legacy.fetch_add(1, Ordering::SeqCst);
            Some(PRIVATE_KEY.to_owned())
        },
        Some(&|_| Ok(())),
    )
    .unwrap();

    let transport = Arc::new(CaptureTransport {
        body: exa_rpc_body("Keyed", "https://example.test/keyed", "Keyed"),
        captured: Arc::clone(&captured),
    });
    let reads_for_creds = Arc::clone(&reads);
    let service = WebSearchService::new(Arc::new(move |entry: &RouteEntry| {
        (entry.provider_id == "exa")
            .then(|| {
                aiden_web::search::adapters::provider_adapter_with_transport(
                    "exa",
                    Arc::clone(&transport) as Arc<dyn HttpTransport>,
                )
            })
            .flatten()
    }))
    .with_credentials(Credentials {
        get_credential: Arc::new(move |_| {
            reads_for_creds.fetch_add(1, Ordering::SeqCst);
            Some(PRIVATE_KEY.to_owned())
        }),
        get_credential_pool: None,
        resolve_existing_auth: None,
    });

    let prepared = service.prepare_resolved(&resolved, &|_| ProviderReadiness::default()).unwrap();
    assert_eq!(prepared.route.mode, "fixed");
    assert_eq!(prepared.route.route, vec![RouteEntry::new("exa", CredentialMode::ApiKey)]);
    assert!(prepared.route.fallback_on.is_empty());
    assert_eq!(reads.load(Ordering::SeqCst), 1, "legacy Exa key read once for migration and reused");

    let result = service
        .execute(&prepared, &WebSearchRequest { query: "current Exa documentation".to_owned(), num_results: 5 }, None)
        .unwrap();
    assert_eq!(result.provider_id, "exa");

    let req = captured.lock().unwrap().clone().expect("keyed exa request sent");
    let api_key_header = req.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("x-api-key")).map(|(_, v)| v.as_str());
    assert_eq!(api_key_header, Some(PRIVATE_KEY));
    assert!(!req.body.as_deref().unwrap_or("").contains(PRIVATE_KEY));
    assert!(!format!("{:?}", prepared.route).contains(PRIVATE_KEY));
}

/// ts: a search that returned evidence counts its provider, and a failed or fenced one counts nothing
#[test]
fn search_that_returned_evidence_counts_its_provider_and_failed_or_fenced_counts_nothing() {
    let sent = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let sent_ok = Arc::clone(&sent);
    let working = WebSearchService::new(Arc::new(|entry: &RouteEntry| {
        (entry.provider_id == "exa").then(|| {
            Arc::new(FnAdapter(Arc::new(|_| {
                Ok(WebSearchResultSet {
                    provider_id: "exa".to_owned(),
                    results: vec![WebSearchResult {
                        title: "Result".to_owned(),
                        url: "https://example.test/result".to_owned(),
                        text: "Evidence".to_owned(),
                    }],
                })
            }))) as Arc<dyn SearchAdapter>
        })
    }))
    .with_on_search_used(Arc::new(move |provider| {
        sent_ok.lock().unwrap().push(("web_search_used".to_owned(), provider.to_owned()));
    }));

    let cfg = settings(json!({
        "version": 2,
        "enabled": true,
        "selection": { "mode": "fixed", "providerId": "exa", "credentialMode": "anonymous" }
    }));
    let prepared = working.prepare(&cfg, &|_| ProviderReadiness::default()).unwrap();
    working.execute(&prepared, &request(), None).unwrap();
    assert_eq!(*sent.lock().unwrap(), vec![("web_search_used".to_owned(), "exa".to_owned())]);

    sent.lock().unwrap().clear();
    let sent_fail = Arc::clone(&sent);
    let failing = WebSearchService::new(Arc::new(|entry: &RouteEntry| {
        (entry.provider_id == "exa").then(|| {
            Arc::new(FnAdapter(Arc::new(|_| Err(CaughtError::Search(web_search_error("quota", Some("exa")))))))
                as Arc<dyn SearchAdapter>
        })
    }))
    .with_on_search_used(Arc::new(move |provider| {
        sent_fail.lock().unwrap().push(("web_search_used".to_owned(), provider.to_owned()));
    }));
    let fail_prepared = failing.prepare(&cfg, &|_| ProviderReadiness::default()).unwrap();
    assert!(failing.execute(&fail_prepared, &request(), None).is_err());

    let reject_after = |_: &str, _: &WebSearchResultSet| false;
    let hooks = SearchHooks { revalidate_after_attempt: Some(&reject_after), ..SearchHooks::default() };
    assert!(working.execute_with(&prepared, &request(), None, &hooks).is_err());
    assert!(sent.lock().unwrap().is_empty());
}
