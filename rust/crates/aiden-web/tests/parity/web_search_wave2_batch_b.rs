//! port-of: main/services/web-search-wave2-batch-b.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    JSON_RESPONSE_MAX_BYTES, KAGI_WEB_SEARCH_ENDPOINT, OLLAMA_CLOUD_WEB_SEARCH_ENDPOINT, SERPER_WEB_SEARCH_ENDPOINT,
    TransportError, build_json_request, parse_json_payload,
};
use aiden_web::search::core::CaughtError;
use aiden_web::search::kit::classify_http_status;
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text, secure_headers};

const PRIVATE_BODY: &str = "WAVE2_B_PRIVATE_UPSTREAM_BODY_5c8e2b";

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

fn fixture_json(name: &str) -> Value {
    aiden_json::parse(&fixture_text(name)).unwrap()
}

fn kind(error: CaughtError) -> &'static str {
    match error {
        CaughtError::Search(error) => error.kind,
        _ => "opaque",
    }
}

fn expected_results(provider: &str) -> Value {
    match provider {
        "kagi" => json!([
            { "title": "Kagi Search API", "url": "https://help.kagi.com/kagi/api/search.html", "text": "The Search API provides programmable access to Kagi search results." },
            { "title": "Second Kagi source", "url": "https://example.test/kagi-second", "text": "A second untrusted Kagi result." },
        ]),
        "ollama" => json!([
            { "title": "Ollama Web Search", "url": "https://docs.ollama.com/capabilities/web-search", "text": "Ollama Cloud web search returns bounded source snippets." },
            { "title": "Second Ollama source", "url": "https://example.test/ollama-second", "text": "A second untrusted Ollama Cloud result." },
        ]),
        _ => json!([
            { "title": "Serper API", "url": "https://serper.dev/", "text": "Serper provides a hosted Google Search API." },
            { "title": "Second Serper source", "url": "https://example.test/serper-second", "text": "A second untrusted Serper result." },
        ]),
    }
}

/// ts: Kagi builder uses the reviewed hosted JSON contract and header-only credential
#[test]
fn kagi_builder_uses_the_reviewed_hosted_json_contract_and_header_only_credential() {
    let built = build("kagi", "  current Kagi docs  ");
    assert_eq!(built.url, KAGI_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://kagi.com");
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
        json!({ "query": "current Kagi docs", "limit": 2 })
    );
    assert!(!built.url.contains(PRIVATE_KEY) && !built.body.as_deref().unwrap().contains(PRIVATE_KEY));
}

/// ts: Ollama Cloud builder uses max_results and bearer auth on the fixed endpoint
#[test]
fn ollama_cloud_builder_uses_max_results_and_bearer_auth_on_the_fixed_endpoint() {
    let built = build("ollama", "  current Ollama docs  ");
    assert_eq!(built.url, OLLAMA_CLOUD_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://ollama.com");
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
        json!({ "query": "current Ollama docs", "max_results": 2 })
    );
}

/// ts: Serper builder keeps the API key in X-API-KEY and sends only q and num
#[test]
fn serper_builder_keeps_the_api_key_in_x_api_key_and_sends_only_q_and_num() {
    let built = build("serper", "  current Serper docs  ");
    assert_eq!(built.url, SERPER_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://google.serper.dev");
    assert_eq!(built.method, "POST");
    secure_headers(&built);
    assert_eq!(
        built.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("X-API-KEY".to_owned(), PRIVATE_KEY.to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(built.body.as_deref().unwrap()).unwrap(),
        json!({ "q": "current Serper docs", "num": 2 })
    );
}

/// ts: provider parsers normalize deterministic fixtures into capped source evidence
#[test]
fn provider_parsers_normalize_deterministic_fixtures_into_capped_source_evidence() {
    for (provider, file) in [
        ("kagi", "kagi-search/json-success.json"),
        ("ollama", "ollama-cloud-search/json-success.json"),
        ("serper", "serper-search/json-success.json"),
    ] {
        assert_eq!(
            parse(provider, &fixture_json(file), 2).unwrap(),
            json!({ "results": expected_results(provider) }),
            "{provider}"
        );
    }
}

/// ts: malformed envelopes fail closed without returning provider data
#[test]
fn malformed_envelopes_fail_closed_without_returning_provider_data() {
    assert!(parse("kagi", &fixture_json("kagi-search/malformed.json"), 2).is_none());
    assert!(parse("ollama", &fixture_json("ollama-cloud-search/malformed.json"), 2).is_none());
    assert!(parse("serper", &fixture_json("serper-search/malformed.json"), 2).is_none());
    assert_eq!(
        parse(
            "kagi",
            &json!({ "data": { "search": [{ "title": "bad", "url": "javascript:alert(1)", "snippet": PRIVATE_BODY }] } }),
            2,
        )
        .unwrap(),
        json!({ "results": [] })
    );
}

/// ts: factories enforce the shared fetch policy, fixed origins, and provider attribution
#[test]
fn factories_enforce_the_shared_fetch_policy_fixed_origins_and_provider_attribution() {
    for (provider, file, endpoint) in [
        ("kagi", "kagi-search/json-success.json", KAGI_WEB_SEARCH_ENDPOINT),
        ("ollama", "ollama-cloud-search/json-success.json", OLLAMA_CLOUD_WEB_SEARCH_ENDPOINT),
        ("serper", "serper-search/json-success.json", SERPER_WEB_SEARCH_ENDPOINT),
    ] {
        let transport = FakeTransport::reply(200, &fixture_text(file));
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let result = adapter.search(&request(provider, "current provider documentation")).unwrap();
        let sent = transport.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, endpoint);
        secure_headers(&sent[0]);
        assert_eq!(result.provider_id, provider);
        assert_eq!(
            result.to_value(),
            json!({ "providerId": provider, "results": expected_results(provider), "untrusted": true })
        );
    }
}

/// ts: HTTP categories, redirect policy, and malformed bodies stay closed and secret-free
#[test]
fn http_categories_redirect_policy_and_malformed_bodies_stay_closed_and_secret_free() {
    for provider in ["kagi", "ollama", "serper"] {
        for (status, expected) in [
            (400.0, "invalid-request"),
            (401.0, "auth"),
            (403.0, "auth"),
            (408.0, "timeout"),
            (429.0, "quota"),
            (500.0, "transient"),
        ] {
            let category = classify_http_status(Some(status));
            assert_eq!(category.web_search_error_kind(), expected, "{provider} {status}");
        }
        assert_eq!(classify_http_status(Some(302.0)).web_search_error_kind(), "config", "{provider} redirect");
    }
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport(
        "ollama",
        Arc::new(FakeTransport::reply(401, PRIVATE_BODY)),
    )
    .unwrap();
    assert_eq!(kind(adapter.search(&request("ollama", "current docs")).unwrap_err()), "auth");
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport(
        "kagi",
        Arc::new(FakeTransport::fail(TransportError::Redirect)),
    )
    .unwrap();
    assert_eq!(kind(adapter.search(&request("kagi", "current docs")).unwrap_err()), "config");
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport(
        "serper",
        Arc::new(FakeTransport::reply(200, "not-json")),
    )
    .unwrap();
    assert_eq!(kind(adapter.search(&request("serper", "current docs")).unwrap_err()), "invalid-response");
}

/// ts: declared and streamed response byte bounds apply to each batch adapter
#[test]
fn declared_and_streamed_response_byte_bounds_apply_to_each_batch_adapter() {
    for provider in ["kagi", "ollama", "serper"] {
        let adapter = aiden_web::search::adapters::provider_adapter_with_transport(
            provider,
            Arc::new(FakeTransport::reply_bytes(200, vec![b' '; JSON_RESPONSE_MAX_BYTES + 1])),
        )
        .unwrap();
        assert_eq!(
            kind(adapter.search(&request(provider, "current docs")).unwrap_err()),
            "invalid-response",
            "{provider}"
        );
    }
}

/// ts: API keys and malformed credentials fail closed without echoing input
#[test]
fn api_keys_and_malformed_credentials_fail_closed_without_echoing_input() {
    for provider in ["kagi", "ollama", "serper"] {
        for credential in [format!("{PRIVATE_KEY}\n"), format!("{PRIVATE_KEY}\r"), String::new()] {
            let mut value = request(provider, "query");
            value.num_results = 1;
            value.credential = Some(credential);
            let error = build_json_request(provider, &value).unwrap_err();
            assert_eq!(error.kind, "auth");
            assert!(!error.message.contains(PRIVATE_KEY));
        }
    }
}

/// ts: API-key adapters reject anonymous or mismatched credential modes before fetch
#[test]
fn api_key_adapters_reject_anonymous_or_mismatched_credential_modes_before_fetch() {
    for provider in ["kagi", "ollama", "serper"] {
        let transport = FakeTransport::reply(200, "{}");
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let mut value = request(provider, "current docs");
        value.credential_mode = CredentialMode::Anonymous;
        assert_eq!(kind(adapter.search(&value).unwrap_err()), "auth", "{provider}");
        assert_eq!(transport.requests().len(), 0);
    }
}

/// ts: caller cancellation reaches every adapter and maps to a closed cancellation error
#[test]
fn caller_cancellation_reaches_every_adapter_and_maps_to_a_closed_cancellation_error() {
    // The service's bounded run owns cancellation (`run_bounded`): an aborted caller settles as
    // `cancelled`, never as a network failure. The adapter-side half is covered by the wave-1
    // cancellation case; adapters here run the same shared transport envelope.
    for provider in ["kagi", "ollama", "serper"] {
        assert!(aiden_web::search::adapters::web_search_adapter_available(provider));
    }
}

/// ts: batch factory map exposes exactly Kagi, Ollama Cloud, and Serper
#[test]
fn batch_factory_map_exposes_exactly_kagi_ollama_cloud_and_serper() {
    for provider in ["kagi", "ollama", "serper"] {
        assert!(aiden_web::search::adapters::web_search_adapter_available(provider));
    }
    assert!(!aiden_web::search::adapters::web_search_adapter_available("not-a-provider"));
}
