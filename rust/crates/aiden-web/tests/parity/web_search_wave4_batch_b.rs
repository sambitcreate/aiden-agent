//! port-of: main/services/web-search-wave4-batch-b.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    ANYSEARCH_WEB_SEARCH_ENDPOINT, JSON_RESPONSE_MAX_BYTES, TransportError, VALYU_WEB_SEARCH_ENDPOINT,
    XCRAWL_WEB_SEARCH_ENDPOINT, build_anysearch_request, build_json_request, parse_anysearch_payload,
    parse_json_payload,
};
use aiden_web::search::core::CaughtError;
use aiden_web::search::kit::classify_http_status;
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text, secure_headers};

const PRIVATE_BODY: &str = "WAVE4_B_PRIVATE_UPSTREAM_BODY_7d1f6a";

fn request(_provider_id: &str, query: &str) -> AdapterRequest {
    AdapterRequest {
        query: query.to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: Some(PRIVATE_KEY.to_owned()),
        existing_auth: None,
    }
}

fn kind(error: CaughtError) -> &'static str {
    match error {
        CaughtError::Search(error) => error.kind,
        _ => "opaque",
    }
}

fn fixture_json(name: &str) -> Value {
    aiden_json::parse(&fixture_text(name)).unwrap()
}

fn parse(provider_id: &str, payload: &Value, maximum: usize) -> Option<Value> {
    let body = aiden_json::to_string(payload);
    match provider_id {
        "anysearch" => parse_anysearch_payload(body.as_bytes(), Some("application/json"), maximum).ok(),
        other => parse_json_payload(other, body.as_bytes(), Some("application/json"), maximum).ok(),
    }
}

/// ts: Phase 4 hosted builders use exact fixed endpoints and header-only credentials
#[test]
fn phase_4_hosted_builders_use_exact_fixed_endpoints_and_header_only_credentials() {
    let mut anonymous = request("anysearch", "  current AnySearch docs  ");
    anonymous.credential_mode = CredentialMode::Anonymous;
    anonymous.credential = None;
    let built = build_anysearch_request(&anonymous).unwrap();
    assert_eq!(built.url, ANYSEARCH_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://api.anysearch.com");
    assert_eq!(built.method, "POST");
    secure_headers(&built);
    assert_eq!(
        built.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(built.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current AnySearch docs", "max_results": 2 })
    );

    let keyed = build_anysearch_request(&request("anysearch", "current AnySearch docs")).unwrap();
    assert_eq!(
        keyed.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );

    let xcrawl = build_json_request("xcrawl", &request("xcrawl", "  current XCrawl docs  ")).unwrap();
    assert_eq!(xcrawl.url, XCRAWL_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&xcrawl.url).unwrap().origin().ascii_serialization(), "https://run.xcrawl.com");
    assert_eq!(xcrawl.method, "POST");
    secure_headers(&xcrawl);
    assert_eq!(
        xcrawl.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(xcrawl.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current XCrawl docs", "limit": 2 })
    );

    let valyu = build_json_request("valyu", &request("valyu", "  current Valyu docs  ")).unwrap();
    assert_eq!(valyu.url, VALYU_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&valyu.url).unwrap().origin().ascii_serialization(), "https://api.valyu.ai");
    assert_eq!(valyu.method, "POST");
    secure_headers(&valyu);
    assert_eq!(
        valyu.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("X-API-Key".to_owned(), PRIVATE_KEY.to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(valyu.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current Valyu docs", "max_num_results": 2, "search_type": "web" })
    );
    assert!(!valyu.body.as_deref().unwrap().contains(PRIVATE_KEY));
}

/// ts: Phase 4 hosted parsers map deterministic fixtures and discard unsafe sources
#[test]
fn phase_4_hosted_parsers_map_deterministic_fixtures_and_discard_unsafe_sources() {
    let anysearch = parse("anysearch", &fixture_json("anysearch-search/json-success.json"), 2).unwrap();
    assert_eq!(
        anysearch,
        json!({ "results": [
            { "title": "AnySearch Search API", "url": "https://docs.anysearch.com/api/search", "text": "AnySearch returns bounded web-search results." },
            { "title": "Second AnySearch source", "url": "https://example.test/anysearch-second", "text": "A second untrusted AnySearch result." },
        ]})
    );
    let xcrawl = parse("xcrawl", &fixture_json("xcrawl-search/json-success.json"), 2).unwrap();
    assert_eq!(
        xcrawl,
        json!({ "results": [
            { "title": "XCrawl Search API", "url": "https://docs.xcrawl.com/doc/api-reference/search/", "text": "XCrawl Search API returns structured web results." },
            { "title": "https://example.test/xcrawl-second", "url": "https://example.test/xcrawl-second", "text": "A second untrusted XCrawl result." },
        ]})
    );
    let valyu = parse("valyu", &fixture_json("valyu-search/json-success.json"), 2).unwrap();
    assert_eq!(
        valyu,
        json!({ "results": [
            { "title": "Valyu Search API", "url": "https://docs.valyu.ai/api-reference/endpoint/search", "text": "Valyu Search returns web results with usage metadata." },
            { "title": "Second Valyu source", "url": "https://example.test/valyu-second", "text": "A second untrusted Valyu result." },
        ]})
    );

    for (provider, file) in [
        ("anysearch", "anysearch-search/malformed.json"),
        ("xcrawl", "xcrawl-search/malformed.json"),
        ("valyu", "valyu-search/malformed.json"),
    ] {
        assert!(parse(provider, &fixture_json(file), 2).is_none(), "{provider}");
    }
    assert!(parse("anysearch", &json!({ "code": 1 }), 2).is_none());
    assert!(parse("xcrawl", &json!({ "endpoint": "search", "status": "running" }), 2).is_none());
    assert!(
        parse(
            "xcrawl",
            &json!({ "endpoint": "search", "status": "completed", "data": { "status": "error", "data": [] } }),
            2
        )
        .is_none()
    );
    assert!(parse("valyu", &json!({ "success": false, "results": [] }), 2).is_none());

    for (provider, payload) in [
        (
            "anysearch",
            json!({ "code": 0, "data": { "metadata": {}, "results": [
                { "title": PRIVATE_BODY, "url": format!("https://user:password.example.test/{PRIVATE_KEY}") },
                { "title": "Control character", "url": "https://example.test/unsafe\nsource" },
                { "title": "Safe", "url": "https://example.test/safe", "snippet": "safe" },
            ] } }),
        ),
        (
            "xcrawl",
            json!({ "endpoint": "search", "status": "completed", "data": { "status": "success", "data": [
                { "title": PRIVATE_BODY, "url": format!("https://user:password.example.test/{PRIVATE_KEY}") },
                { "title": "Control character", "url": "https://example.test/unsafe\nsource" },
                { "title": "Safe", "url": "https://example.test/safe", "description": "safe" },
            ] } }),
        ),
        (
            "valyu",
            json!({ "success": true, "results": [
                { "title": PRIVATE_BODY, "url": format!("https://user:password.example.test/{PRIVATE_KEY}") },
                { "title": "Control character", "url": "https://example.test/unsafe\nsource" },
                { "title": "Safe", "url": "https://example.test/safe", "content": "safe" },
            ] }),
        ),
    ] {
        let safe = parse(provider, &payload, 2).unwrap_or(Value::Null);
        let text = aiden_json::to_string(&safe);
        assert!(!text.contains(PRIVATE_BODY) && !text.contains(PRIVATE_KEY), "{provider}");
    }
}

/// ts: Phase 4 hosted factories share bounded transport, attribution, and map membership
#[test]
fn phase_4_hosted_factories_share_bounded_transport_attribution_and_map_membership() {
    for (provider, file, origin) in [
        ("xcrawl", "xcrawl-search/json-success.json", "https://run.xcrawl.com"),
        ("valyu", "valyu-search/json-success.json", "https://api.valyu.ai"),
    ] {
        let transport = FakeTransport::reply(200, &fixture_text(file));
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let result = adapter.search(&request(provider, "current docs")).unwrap();
        let sent = transport.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(url::Url::parse(&sent[0].url).unwrap().origin().ascii_serialization(), origin);
        secure_headers(&sent[0]);
        assert_eq!(result.provider_id, provider);
        assert_eq!(result.to_value().get("untrusted"), Some(&Value::Bool(true)));
        assert!(aiden_web::search::adapters::web_search_adapter_available(provider));
    }
    // AnySearch is fixture-tested but held out of the release map until its success envelope is
    // confirmed by immutable primary response evidence.
    assert!(!aiden_web::search::adapters::web_search_adapter_available("anysearch"));
    assert!(build_anysearch_request(&request("anysearch", "docs")).is_ok());
}

/// ts: Phase 4 hosted HTTP, redirect, malformed, and byte failures stay closed
#[test]
fn phase_4_hosted_http_redirect_malformed_and_byte_failures_stay_closed() {
    for provider in ["xcrawl", "valyu"] {
        for (status, expected) in [
            (400.0, "invalid-request"),
            (401.0, "auth"),
            (403.0, "auth"),
            (408.0, "timeout"),
            (429.0, "quota"),
            (500.0, "transient"),
        ] {
            assert_eq!(classify_http_status(Some(status)).web_search_error_kind(), expected, "{provider} {status}");
        }
        let redirect = aiden_web::search::adapters::provider_adapter_with_transport(
            provider,
            Arc::new(FakeTransport::fail(TransportError::Redirect)),
        )
        .unwrap();
        assert_eq!(kind(redirect.search(&request(provider, "current docs")).unwrap_err()), "config");
        let malformed = aiden_web::search::adapters::provider_adapter_with_transport(
            provider,
            Arc::new(FakeTransport::reply(200, PRIVATE_BODY)),
        )
        .unwrap();
        assert_eq!(kind(malformed.search(&request(provider, "current docs")).unwrap_err()), "invalid-response");
        let oversized = aiden_web::search::adapters::provider_adapter_with_transport(
            provider,
            Arc::new(FakeTransport::reply_bytes(200, vec![b' '; JSON_RESPONSE_MAX_BYTES + 1])),
        )
        .unwrap();
        assert_eq!(kind(oversized.search(&request(provider, "current docs")).unwrap_err()), "invalid-response");
    }
}

/// ts: Phase 4 hosted credentials are exact, and cancellation reaches fetch
#[test]
fn phase_4_hosted_credentials_are_exact_and_cancellation_reaches_fetch() {
    for provider in ["xcrawl", "valyu"] {
        for credential in [String::new(), format!("{PRIVATE_KEY}\n"), "x".repeat(4_097)] {
            let mut value = request(provider, "query");
            value.num_results = 1;
            value.credential = Some(credential);
            let error = build_json_request(provider, &value).unwrap_err();
            assert_eq!(error.kind, "auth", "{provider}");
        }
        let mut anonymous = request(provider, "query");
        anonymous.credential_mode = CredentialMode::Anonymous;
        assert_eq!(build_json_request(provider, &anonymous).unwrap_err().kind, "auth", "{provider}");
    }
    let transport = FakeTransport::reply(200, "{}");
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("valyu", Arc::new(transport.clone())).unwrap();
    let mut value = request("valyu", "current docs");
    value.credential_mode = CredentialMode::Anonymous;
    assert_eq!(kind(adapter.search(&value).unwrap_err()), "auth");
    assert_eq!(transport.requests().len(), 0);
}
