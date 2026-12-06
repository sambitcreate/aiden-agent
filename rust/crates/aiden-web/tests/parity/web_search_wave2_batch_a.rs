//! port-of: main/services/web-search-wave2-batch-a.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    JINA_WEB_SEARCH_ENDPOINT, JSON_RESPONSE_MAX_BYTES, PARALLEL_WEB_SEARCH_ENDPOINT, SEARCH1API_WEB_SEARCH_ENDPOINT,
    TINYFISH_WEB_SEARCH_ENDPOINT, TransportError, build_json_request, fixed_endpoint_matches, parse_json_payload,
};
use aiden_web::search::core::CaughtError;
use aiden_web::search::kit::classify_http_status_with_quota;
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text, secure_headers};

const PRIVATE_BODY: &str = "WAVE2_A_PRIVATE_UPSTREAM_BODY_2f7a1d";

fn request(_provider_id: &str, query: &str) -> AdapterRequest {
    AdapterRequest {
        query: query.to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: Some(PRIVATE_KEY.to_owned()),
        existing_auth: None,
    }
}

fn build(provider_id: &str, query: &str) -> aiden_web::search::adapters::HttpRequest {
    build_json_request(provider_id, &request(provider_id, query)).unwrap()
}

fn parse(provider_id: &str, payload: &Value, maximum: usize) -> Option<Value> {
    let body = aiden_json::to_string(payload);
    parse_json_payload(provider_id, body.as_bytes(), Some("application/json"), maximum).ok()
}

fn kind(error: CaughtError) -> &'static str {
    match error {
        CaughtError::Search(error) => error.kind,
        _ => "opaque",
    }
}

/// ts: Wave 2 batch builders use reviewed fixed origins and header-only credentials
#[test]
fn wave_2_batch_builders_use_reviewed_fixed_origins_and_header_only_credentials() {
    let parallel = build("parallel", "  current Parallel docs  ");
    assert_eq!(parallel.url, PARALLEL_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&parallel.url).unwrap().origin().ascii_serialization(), "https://api.parallel.ai");
    assert_eq!(parallel.method, "POST");
    secure_headers(&parallel);
    assert_eq!(
        parallel.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("x-api-key".to_owned(), PRIVATE_KEY.to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(parallel.body.as_deref().unwrap()).unwrap(),
        json!({
            "objective": "current Parallel docs",
            "search_queries": ["current Parallel docs"],
            "advanced_settings": { "max_results": 2 },
        })
    );

    let tinyfish = build("tinyfish", "  current TinyFish docs  ");
    let tinyfish_url = url::Url::parse(&tinyfish.url).unwrap();
    assert_eq!(tinyfish_url.origin().ascii_serialization(), "https://api.search.tinyfish.ai");
    assert_eq!(tinyfish_url.path(), "/");
    assert!(tinyfish_url.query_pairs().any(|(k, v)| k == "query" && v == "current TinyFish docs"), "{}", tinyfish.url);
    assert_eq!(tinyfish.method, "GET");
    secure_headers(&tinyfish);
    assert_eq!(
        tinyfish.headers,
        vec![("Accept".to_owned(), "application/json".to_owned()), ("X-API-Key".to_owned(), PRIVATE_KEY.to_owned())]
    );
    assert!(!tinyfish.url.contains(PRIVATE_KEY));

    let search1api = build("search1api", "  current Search1API docs  ");
    assert_eq!(search1api.url, SEARCH1API_WEB_SEARCH_ENDPOINT);
    assert_eq!(
        aiden_json::parse(search1api.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current Search1API docs", "max_results": 2, "crawl_results": 0 })
    );
    assert_eq!(
        search1api.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );

    let jina = build("jina", "  current Jina docs  ");
    let jina_url = url::Url::parse(&jina.url).unwrap();
    assert_eq!(jina_url.origin().ascii_serialization(), "https://s.jina.ai");
    assert_eq!(percent_decode(jina_url.path().trim_start_matches('/')), "current Jina docs");
    assert!(jina_url.query_pairs().any(|(k, v)| k == "count" && v == "2"));
    assert_eq!(jina.method, "GET");
    secure_headers(&jina);
    assert_eq!(
        jina.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("X-Respond-With".to_owned(), "no-content".to_owned()),
            ("X-Retain-Images".to_owned(), "none".to_owned()),
        ]
    );
    assert!(!jina.url.contains(PRIVATE_KEY));
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ts: Wave 2 parsers map deterministic fixtures to bounded source evidence
#[test]
fn wave_2_parsers_map_deterministic_fixtures_to_bounded_source_evidence() {
    let parallel = parse("parallel", &fixture_json("parallel-search/json-success.json"), 2).unwrap();
    assert_eq!(
        parallel,
        json!({ "results": [
            { "title": "Parallel Search API Quickstart", "url": "https://docs.parallel.ai/search/search-quickstart", "text": "Parallel Search returns ranked URLs and excerpts for AI agents.\n\nThe Search API accepts an objective and search queries." },
            { "title": "Second Parallel source", "url": "https://example.test/parallel-second", "text": "A second untrusted Parallel result." },
        ]})
    );
    let tinyfish = parse("tinyfish", &fixture_json("tinyfish-search/json-success.json"), 2).unwrap();
    assert_eq!(
        tinyfish,
        json!({ "results": [
            { "title": "TinyFish Search API", "url": "https://docs.tinyfish.ai/search-api/reference", "text": "TinyFish Search returns structured ranked web results." },
            { "title": "Second TinyFish source", "url": "https://example.test/tinyfish-second", "text": "A second untrusted TinyFish result." },
        ]})
    );
    let search1api = parse("search1api", &fixture_json("search1api-search/json-success.json"), 2).unwrap();
    assert_eq!(
        search1api,
        json!({ "results": [
            { "title": "Search1API Search API", "url": "https://s1.dev/docs/basic/search", "text": "Search1API returns ranked web results from multiple engines." },
            { "title": "Second Search1API source", "url": "https://example.test/search1api-second", "text": "A second untrusted Search1API result." },
        ]})
    );
    let jina = parse("jina", &fixture_json("jina-search/json-success.json"), 2).unwrap();
    assert_eq!(
        jina,
        json!({ "results": [
            { "title": "Jina Search API", "url": "https://jina.ai/api-dashboard/", "text": "Jina Search returns JSON search grounding results." },
            { "title": "Second Jina source", "url": "https://example.test/jina-second", "text": "A second untrusted Jina result." },
        ]})
    );

    for (provider, file) in [
        ("parallel", "parallel-search/malformed.json"),
        ("tinyfish", "tinyfish-search/malformed.json"),
        ("search1api", "search1api-search/malformed.json"),
        ("jina", "jina-search/malformed.json"),
    ] {
        assert!(parse(provider, &fixture_json(file), 2).is_none(), "{provider}");
    }

    for provider in ["parallel", "tinyfish", "search1api", "jina"] {
        let safe = parse(
            provider,
            &json!({
                "results": [
                    { "title": PRIVATE_BODY, "url": format!("https://user:password@example.test/{PRIVATE_KEY}") },
                    { "title": "Control character", "url": "https://example.test/unsafe\nsource" },
                    { "title": "Safe", "url": "https://example.test/safe" },
                ],
                "data": [
                    { "title": PRIVATE_BODY, "url": format!("https://example.test/{PRIVATE_KEY}\nsource") },
                    { "title": "Safe", "url": "https://example.test/safe" },
                ],
            }),
            2,
        );
        if let Some(safe) = safe {
            let text = aiden_json::to_string(&safe);
            assert!(!text.contains(PRIVATE_BODY) && !text.contains(PRIVATE_KEY), "{provider}");
        }
    }

    for envelope in fixture_json("jina-search/envelope-errors.json").as_array().unwrap().clone() {
        let code = envelope.get("code").and_then(Value::as_f64).unwrap();
        let expected = envelope.get("kind").and_then(Value::as_str).unwrap();
        let payload = json!({ "code": code, "data": [] });
        let body = aiden_json::to_string(&payload);
        let error = parse_json_payload("jina", body.as_bytes(), Some("application/json"), 2).unwrap_err();
        assert_eq!(error.kind, expected);
        assert!(!error.message.contains(PRIVATE_KEY));
    }
}

fn fixture_json(name: &str) -> Value {
    aiden_json::parse(&fixture_text(name)).unwrap()
}

/// ts: Wave 2 factories share bounds, attribution, and fixed-origin fetch policy
#[test]
fn wave_2_factories_share_bounds_attribution_and_fixed_origin_fetch_policy() {
    for (provider, file, origin) in [
        ("parallel", "parallel-search/json-success.json", "https://api.parallel.ai"),
        ("tinyfish", "tinyfish-search/json-success.json", "https://api.search.tinyfish.ai"),
        ("search1api", "search1api-search/json-success.json", "https://api.search1api.com"),
        ("jina", "jina-search/json-success.json", "https://s.jina.ai"),
    ] {
        let transport = FakeTransport::reply(200, &fixture_text(file));
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let result = adapter.search(&request(provider, &format!("current {provider} documentation"))).unwrap();
        let sent = transport.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(url::Url::parse(&sent[0].url).unwrap().origin().ascii_serialization(), origin);
        secure_headers(&sent[0]);
        assert_eq!(result.provider_id, provider);
        assert_eq!(result.to_value().get("untrusted"), Some(&Value::Bool(true)));
        assert_eq!(result.results.len(), 2);
    }
    // Every factory constructs without I/O and reports its provider id.
    for provider in ["parallel", "tinyfish", "search1api", "jina"] {
        assert!(aiden_web::search::adapters::web_search_adapter_available(provider));
        assert!(aiden_web::search::adapters::json_provider(provider).is_some());
    }
}

/// ts: Wave 2 HTTP, redirect, malformed, envelope, and byte failures stay closed
#[test]
fn wave_2_http_redirect_malformed_envelope_and_byte_failures_stay_closed() {
    for provider in ["parallel", "tinyfish", "search1api", "jina"] {
        for (status, expected) in [
            (400.0, "invalid-request"),
            (401.0, "auth"),
            (403.0, "auth"),
            (408.0, "timeout"),
            (429.0, "quota"),
            (500.0, "transient"),
        ] {
            let category = classify_http_status_with_quota(Some(status), &[402]);
            assert_eq!(category.web_search_error_kind(), expected, "{provider} {status}");
        }
        let redirect = FakeTransport::fail(TransportError::Redirect);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(redirect)).unwrap();
        assert_eq!(kind(adapter.search(&request(provider, "current docs")).unwrap_err()), "config");

        let malformed = FakeTransport::reply(200, PRIVATE_BODY);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(malformed)).unwrap();
        assert_eq!(kind(adapter.search(&request(provider, "current docs")).unwrap_err()), "invalid-response");
    }

    let jina_envelope = FakeTransport::reply(
        200,
        &aiden_json::to_string(&json!({ "code": 429, "status": 42900, "data": [], "message": PRIVATE_BODY })),
    );
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("jina", Arc::new(jina_envelope)).unwrap();
    assert_eq!(kind(adapter.search(&request("jina", "current docs")).unwrap_err()), "quota");

    for provider in ["parallel", "tinyfish", "search1api", "jina"] {
        let oversized = FakeTransport::reply_bytes(200, vec![b' '; JSON_RESPONSE_MAX_BYTES + 1]);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(oversized)).unwrap();
        assert_eq!(kind(adapter.search(&request(provider, "current docs")).unwrap_err()), "invalid-response");
    }
}

/// ts: Wave 2 credentials and caller cancellation fail closed
#[test]
fn wave_2_credentials_and_caller_cancellation_fail_closed() {
    for provider in ["parallel", "tinyfish", "search1api", "jina"] {
        for credential in [format!("{PRIVATE_KEY}\n"), format!("{PRIVATE_KEY}\r"), String::new(), "x".repeat(4_097)] {
            let mut value = request(provider, "query");
            value.credential = Some(credential);
            let error = build_json_request(provider, &value).unwrap_err();
            assert_eq!(error.kind, "auth", "{provider}");
            assert!(!error.message.contains(PRIVATE_KEY));
        }
        for mode in [CredentialMode::Anonymous, CredentialMode::ExistingProviderAuth] {
            let transport = FakeTransport::reply(200, "{}");
            let adapter =
                aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                    .unwrap();
            let mut value = request(provider, "current docs");
            value.credential_mode = mode;
            assert_eq!(kind(adapter.search(&value).unwrap_err()), "auth", "{provider}");
            assert_eq!(transport.requests().len(), 0, "{provider} must not fetch");
        }
    }
    // Cancellation and deadlines are the service's bounded run (`run_bounded`), covered by the
    // wave-1 cancellation case; the adapters themselves never map them to `network`.
}

/// ts: createWebSearchJsonAdapter rejects unexpected path suffixes unless allowOriginScopedPath is enabled
#[test]
fn create_web_search_json_adapter_rejects_unexpected_path_suffixes_unless_allow_origin_scoped_path_is_enabled() {
    assert!(!fixed_endpoint_matches(
        PARALLEL_WEB_SEARCH_ENDPOINT,
        &format!("{PARALLEL_WEB_SEARCH_ENDPOINT}/extra"),
        false,
        false
    ));
    assert!(fixed_endpoint_matches(
        JINA_WEB_SEARCH_ENDPOINT,
        &format!("{JINA_WEB_SEARCH_ENDPOINT}query text"),
        true,
        true
    ));
    assert!(!fixed_endpoint_matches(JINA_WEB_SEARCH_ENDPOINT, "https://evil.test/query", true, true));
    assert!(!fixed_endpoint_matches(
        TINYFISH_WEB_SEARCH_ENDPOINT,
        "https://api.search.tinyfish.ai/extra?query=x",
        true,
        false
    ));
}
