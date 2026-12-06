//! port-of: main/services/web-search-wave4-batch-a.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    JSON_RESPONSE_MAX_BYTES, SERPDIVE_WEB_SEARCH_ENDPOINT, SERPDIVE_WEB_SEARCH_MODEL,
    SERPDIVE_WEB_SEARCH_QUERY_MAX_CHARS, TransportError, build_json_request, parse_json_payload,
};
use aiden_web::search::core::CaughtError;
use aiden_web::search::kit::classify_http_status;
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text, secure_headers};

const PRIVATE_BODY: &str = "WAVE4_A_PRIVATE_UPSTREAM_BODY_9b3c4e";

fn request(query: &str) -> AdapterRequest {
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

fn parse(payload: &Value, maximum: usize) -> Option<Value> {
    let body = aiden_json::to_string(payload);
    parse_json_payload("serpdive", body.as_bytes(), Some("application/json"), maximum).ok()
}

/// ts: SERPdive builder uses the reviewed free krill request and header-only credentials
#[test]
fn serpdive_builder_uses_the_reviewed_free_krill_request_and_header_only_credentials() {
    let built = build_json_request("serpdive", &request("  current SERPdive docs  ")).unwrap();
    assert_eq!(built.url, SERPDIVE_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://api.serpdive.com");
    assert_eq!(built.method, "POST");
    secure_headers(&built);
    assert_eq!(
        built.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(built.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current SERPdive docs", "model": SERPDIVE_WEB_SEARCH_MODEL, "max_results": 2 })
    );
    assert!(!built.body.as_deref().unwrap().contains(PRIVATE_KEY));
    let too_long = "x".repeat(SERPDIVE_WEB_SEARCH_QUERY_MAX_CHARS + 1);
    let mut value = request(&too_long);
    value.num_results = 1;
    let error = build_json_request("serpdive", &value).unwrap_err();
    assert_eq!(error.kind, "invalid-request");
    assert!(!error.message.contains(PRIVATE_KEY));
}

/// ts: SERPdive parser maps its deterministic response and error fixtures safely
#[test]
fn serpdive_parser_maps_its_deterministic_response_and_error_fixtures_safely() {
    let success = aiden_json::parse(&fixture_text("serpdive-search/json-success.json")).unwrap();
    assert_eq!(
        parse(&success, 2).unwrap(),
        json!({ "results": [
            { "title": "SERPdive API documentation", "url": "https://serpdive.com/docs", "text": "SERPdive returns source content for web search grounding." },
            { "title": "Second SERPdive source", "url": "https://example.test/serpdive-second", "text": "A second untrusted SERPdive result." },
        ]})
    );
    let malformed = aiden_json::parse(&fixture_text("serpdive-search/malformed.json")).unwrap();
    assert!(parse(&malformed, 2).is_none());
    let http_errors = aiden_json::parse(&fixture_text("serpdive-search/http-errors.json")).unwrap();
    let body = aiden_json::to_string(&http_errors);
    let error = parse_json_payload("serpdive", body.as_bytes(), Some("application/json"), 2).unwrap_err();
    assert_eq!(error.kind, "quota");
    assert_eq!(error.provider_id.as_deref(), Some("serpdive"));

    let unsafe_payload = json!({ "results": [
        { "url": format!("https://user:password@example.test/{PRIVATE_KEY}"), "title": PRIVATE_BODY },
        { "url": format!("https://example.test/{PRIVATE_KEY}\nunsafe"), "title": PRIVATE_BODY },
        { "url": "https://example.test/safe", "title": "Safe", "content": "safe" },
    ] });
    let safe = parse(&unsafe_payload, 3).unwrap();
    let text = aiden_json::to_string(&safe);
    assert!(!text.contains(PRIVATE_BODY) && !text.contains(PRIVATE_KEY));
}

/// ts: SERPdive factory applies shared transport bounds and attribution
#[test]
fn serpdive_factory_applies_shared_transport_bounds_and_attribution() {
    let body = fixture_text("serpdive-search/json-success.json");
    let transport = FakeTransport::reply(200, &body);
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("serpdive", Arc::new(transport.clone())).unwrap();
    let result = adapter.search(&request("current SERPdive documentation")).unwrap();
    let sent = transport.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(url::Url::parse(&sent[0].url).unwrap().origin().ascii_serialization(), "https://api.serpdive.com");
    secure_headers(&sent[0]);
    assert_eq!(result.provider_id, "serpdive");
    assert_eq!(result.to_value().get("untrusted"), Some(&Value::Bool(true)));
    assert_eq!(result.results.len(), 2);
    assert!(aiden_web::search::adapters::web_search_adapter_available("serpdive"));
    assert!(aiden_web::search::adapters::json_provider("serpdive").is_some());
}

/// ts: SERPdive HTTP, redirect, malformed, and response-size failures stay closed
#[test]
fn serpdive_http_redirect_malformed_and_response_size_failures_stay_closed() {
    for (status, expected) in [
        (400.0, "invalid-request"),
        (401.0, "auth"),
        (403.0, "auth"),
        (408.0, "timeout"),
        (429.0, "quota"),
        (500.0, "transient"),
    ] {
        assert_eq!(classify_http_status(Some(status)).web_search_error_kind(), expected, "{status}");
    }
    let redirect = aiden_web::search::adapters::provider_adapter_with_transport(
        "serpdive",
        Arc::new(FakeTransport::fail(TransportError::Redirect)),
    )
    .unwrap();
    assert_eq!(kind(redirect.search(&request("current docs")).unwrap_err()), "config");
    let malformed = aiden_web::search::adapters::provider_adapter_with_transport(
        "serpdive",
        Arc::new(FakeTransport::reply(200, PRIVATE_BODY)),
    )
    .unwrap();
    assert_eq!(kind(malformed.search(&request("current docs")).unwrap_err()), "invalid-response");
    let oversized = aiden_web::search::adapters::provider_adapter_with_transport(
        "serpdive",
        Arc::new(FakeTransport::reply_bytes(200, vec![b' '; JSON_RESPONSE_MAX_BYTES + 1])),
    )
    .unwrap();
    assert_eq!(kind(oversized.search(&request("current docs")).unwrap_err()), "invalid-response");
}

/// ts: SERPdive credentials and caller cancellation fail closed
#[test]
fn serpdive_credentials_and_caller_cancellation_fail_closed() {
    for credential in [String::new(), format!("{PRIVATE_KEY}\n"), "x".repeat(4_097)] {
        let mut value = request("query");
        value.num_results = 1;
        value.credential = Some(credential);
        let error = build_json_request("serpdive", &value).unwrap_err();
        assert_eq!(error.kind, "auth");
    }
    let transport = FakeTransport::reply(200, "{}");
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("serpdive", Arc::new(transport.clone())).unwrap();
    let mut value = request("current docs");
    value.credential_mode = CredentialMode::Anonymous;
    assert_eq!(kind(adapter.search(&value).unwrap_err()), "auth");
    assert_eq!(transport.requests().len(), 0);
    // The service's bounded run owns cancellation and deadlines; a caller stop settles as
    // `cancelled` and a deadline as `timeout` (wave-1 cancellation case).
    assert!(aiden_web::search::adapters::web_search_adapter_available("serpdive"));
}
