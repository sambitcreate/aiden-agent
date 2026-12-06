//! port-of: main/services/web-search-wave1-adapters.test.ts
//!
//! The provider fixtures and the shared adapter request/transport seams live in
//! `crate::web_search_adapters_support`.

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    BRAVE_WEB_SEARCH_ORIGIN, BRAVE_WEB_SEARCH_QUERY_MAX_CHARS, HttpRequest, JSON_RESPONSE_MAX_BYTES,
    OPENAI_WEB_SEARCH_ENDPOINT, OPENAI_WEB_SEARCH_MODEL, ResolvedExistingAuth, TAVILY_WEB_SEARCH_ENDPOINT,
    TAVILY_WEB_SEARCH_ORIGIN, TransportError, build_json_request, build_openai_request, parse_json_payload,
    parse_openai_payload,
};
use aiden_web::search::core::{CaughtError, WebSearchError};
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, api_key_request, fixture_json, secure_headers};

fn openai_request(query: &str, credential: Option<&str>) -> HttpRequest {
    build_openai_request(&AdapterRequest {
        query: query.to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: credential.map(str::to_owned),
        existing_auth: None,
    })
    .unwrap()
}

fn json_request(provider_id: &str, query: &str, credential: Option<&str>) -> Result<HttpRequest, WebSearchError> {
    build_json_request(
        provider_id,
        &AdapterRequest {
            query: query.to_owned(),
            num_results: 2,
            credential_mode: CredentialMode::ApiKey,
            credential: credential.map(str::to_owned),
            existing_auth: None,
        },
    )
}

fn kind(error: CaughtError) -> &'static str {
    match error {
        CaughtError::Search(error) => error.kind,
        _ => "opaque",
    }
}

fn header_names(request: &HttpRequest) -> Vec<(String, String)> {
    request.headers.clone()
}

fn parse(provider_id: &str, payload: &Value, maximum: usize) -> Option<Value> {
    let body = aiden_json::to_string(payload);
    let parsed = match provider_id {
        "openai" => parse_openai_payload(body.as_bytes(), Some("application/json"), maximum).ok(),
        other => parse_json_payload(other, body.as_bytes(), Some("application/json"), maximum).ok(),
    }?;
    let mut normalized = Vec::new();
    for result in parsed.get("results")?.as_array()? {
        normalized.push(json!({
            "title": result.get("title").cloned().unwrap_or(Value::Null),
            "url": result.get("url").cloned().unwrap_or(Value::Null),
            "text": result.get("text").cloned().unwrap_or(Value::Null),
        }));
    }
    Some(json!({ "results": normalized }))
}

/// ts: OpenAI builder follows the reviewed Responses web-search JSON contract
#[test]
fn openai_builder_follows_the_reviewed_responses_web_search_json_contract() {
    let request = openai_request("  current OpenAI docs  ", Some(&format!("  {PRIVATE_KEY}  ")));
    assert_eq!(request.url, OPENAI_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&request.url).unwrap().origin().ascii_serialization(), "https://api.openai.com");
    assert_eq!(request.method, "POST");
    secure_headers(&request);
    assert_eq!(
        header_names(&request),
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(request.body.as_deref().unwrap()).unwrap(),
        json!({
            "model": OPENAI_WEB_SEARCH_MODEL,
            "tools": [{ "type": "web_search" }],
            "input": "current OpenAI docs",
            "include": ["web_search_call.action.sources"],
            "store": false,
        })
    );
    assert!(!request.body.as_deref().unwrap().contains(PRIVATE_KEY));
    assert!(!request.url.contains(PRIVATE_KEY));
    // `PRIVATE_BODY` is never placed in a request by any builder.
    assert!(!request.body.as_deref().unwrap().contains("WAVE1_PRIVATE_UPSTREAM_BODY"));
}

/// ts: OpenAI existing-auth requests honor the exact bound model and secure fixed contract
#[test]
fn openai_existing_auth_requests_honor_the_exact_bound_model_and_secure_fixed_contract() {
    let transport = FakeTransport::reply(
        200,
        r#"{"output":[{"type":"web_search_call","status":"completed"},{"type":"message","content":[{"type":"output_text","text":"Source","annotations":[{"type":"url_citation","url":"https://example.test/source"}]}]}]}"#,
    );
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("openai", Arc::new(transport.clone())).unwrap();
    let existing_auth = ResolvedExistingAuth {
        target_provider_id: "openai".to_owned(),
        source_provider_id: "openai".to_owned(),
        model_id: "gpt-5.4-bound".to_owned(),
        model_api: "openai-responses".to_owned(),
        endpoint: OPENAI_WEB_SEARCH_ENDPOINT.to_owned(),
        credential: PRIVATE_KEY.to_owned(),
        headers: vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ],
    };
    let result = adapter
        .search(&AdapterRequest {
            query: "current provider documentation".to_owned(),
            num_results: 2,
            credential_mode: CredentialMode::ExistingProviderAuth,
            credential: None,
            existing_auth: Some(existing_auth.clone()),
        })
        .unwrap();
    assert_eq!(result.provider_id, "openai");
    let sent = transport.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, OPENAI_WEB_SEARCH_ENDPOINT);
    secure_headers(&sent[0]);
    assert_eq!(sent[0].headers, existing_auth.headers);
    assert_eq!(
        aiden_json::parse(sent[0].body.as_deref().unwrap()).unwrap().get("model").and_then(Value::as_str),
        Some("gpt-5.4-bound")
    );
}

/// ts: OpenAI adapter rejects anonymous and mismatched credential modes before fetch
#[test]
fn openai_adapter_rejects_anonymous_and_mismatched_credential_modes_before_fetch() {
    let transport = FakeTransport::reply(200, "{}");
    let adapter =
        aiden_web::search::adapters::provider_adapter_with_transport("openai", Arc::new(transport.clone())).unwrap();
    let anonymous = adapter.search(&AdapterRequest {
        query: "current provider documentation".to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::Anonymous,
        credential: None,
        existing_auth: None,
    });
    assert_eq!(kind(anonymous.unwrap_err()), "config");
    let mismatched = adapter.search(&AdapterRequest {
        query: "current provider documentation".to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: Some(PRIVATE_KEY.to_owned()),
        existing_auth: Some(ResolvedExistingAuth {
            target_provider_id: "openai".to_owned(),
            source_provider_id: "openai".to_owned(),
            model_id: "gpt-5.4-bound".to_owned(),
            model_api: "openai-responses".to_owned(),
            endpoint: OPENAI_WEB_SEARCH_ENDPOINT.to_owned(),
            credential: PRIVATE_KEY.to_owned(),
            headers: vec![
                ("Accept".to_owned(), "application/json".to_owned()),
                ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
                ("Content-Type".to_owned(), "application/json".to_owned()),
            ],
        }),
    });
    assert_eq!(kind(mismatched.unwrap_err()), "config");
    assert_eq!(transport.requests().len(), 0, "no request may be sent");
}

/// ts: Brave builder keeps query data in its reviewed URL and key in its auth header
#[test]
fn brave_builder_keeps_query_data_in_its_reviewed_url_and_key_in_its_auth_header() {
    let request = json_request("brave", "  current Brave docs  ", Some(PRIVATE_KEY)).unwrap();
    let url = url::Url::parse(&request.url).unwrap();
    assert_eq!(url.origin().ascii_serialization(), BRAVE_WEB_SEARCH_ORIGIN);
    assert_eq!(url.path(), "/res/v1/web/search");
    let query: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    assert!(query.contains(&("q".to_owned(), "current Brave docs".to_owned())));
    assert!(query.contains(&("count".to_owned(), "2".to_owned())));
    assert_eq!(request.method, "GET");
    secure_headers(&request);
    assert_eq!(
        header_names(&request),
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("X-Subscription-Token".to_owned(), PRIVATE_KEY.to_owned()),
        ]
    );
    assert!(!request.url.contains(PRIVATE_KEY));
    let too_long = "x".repeat(BRAVE_WEB_SEARCH_QUERY_MAX_CHARS + 1);
    let error = json_request("brave", &too_long, Some(PRIVATE_KEY)).unwrap_err();
    assert_eq!(error.kind, "invalid-request");
}

/// ts: Tavily builder uses only the documented JSON fields and bearer auth
#[test]
fn tavily_builder_uses_only_the_documented_json_fields_and_bearer_auth() {
    let request = json_request("tavily", "  current Tavily docs  ", Some(PRIVATE_KEY)).unwrap();
    assert_eq!(request.url, TAVILY_WEB_SEARCH_ENDPOINT);
    assert_eq!(url::Url::parse(&request.url).unwrap().origin().ascii_serialization(), TAVILY_WEB_SEARCH_ORIGIN);
    assert_eq!(request.method, "POST");
    secure_headers(&request);
    assert_eq!(
        header_names(&request),
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Authorization".to_owned(), format!("Bearer {PRIVATE_KEY}")),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(request.body.as_deref().unwrap()).unwrap(),
        json!({ "query": "current Tavily docs", "search_depth": "basic", "max_results": 2 })
    );
    assert!(!request.body.as_deref().unwrap().contains(PRIVATE_KEY));
    assert!(!request.url.contains(PRIVATE_KEY));
}

/// ts: provider parsers normalize deterministic fixtures into bounded untrusted evidence
#[test]
fn provider_parsers_normalize_deterministic_fixtures_into_bounded_untrusted_evidence() {
    let openai = parse("openai", &fixture_json("openai-responses/json-success.json"), 2).unwrap();
    assert_eq!(
        openai,
        json!({ "results": [
            {
                "title": "OpenAI web search documentation",
                "url": "https://platform.openai.com/docs/guides/tools-web-search",
                "text": "OpenAI web search returns current evidence from the public web.".chars().take(4096).collect::<String>(),
            },
            {
                "title": "Second source",
                "url": "https://example.test/openai-second",
                "text": "OpenAI web search returns current evidence from the public web.",
            },
        ]})
    );
    let brave = parse("brave", &fixture_json("brave-search/json-success.json"), 2).unwrap();
    assert_eq!(
        brave,
        json!({ "results": [
            {
                "title": "Brave Search API",
                "url": "https://api.search.brave.com/app/documentation/web-search",
                "text": "The Brave Search API returns web results with titles, URLs, and descriptions.",
            },
            {
                "title": "Second Brave source",
                "url": "https://example.test/brave-second",
                "text": "A second untrusted search result.",
            },
        ]})
    );
    let tavily = parse("tavily", &fixture_json("tavily-search/json-success.json"), 2).unwrap();
    assert_eq!(
        tavily,
        json!({ "results": [
            {
                "title": "Tavily Search API",
                "url": "https://docs.tavily.com/documentation/api-reference/endpoint/search",
                "text": "Tavily Search returns source results with title, URL, and content.",
            },
            {
                "title": "Second Tavily source",
                "url": "https://example.test/tavily-second",
                "text": "A second untrusted search result.",
            },
        ]})
    );
}

/// ts: provider parsers drop result URLs that hide control characters
#[test]
fn provider_parsers_drop_result_urls_that_hide_control_characters() {
    fn replace_string(value: &Value, from: &str, to: &str) -> Value {
        match value {
            Value::String(s) if s.as_str() == from => Value::from(to),
            Value::Array(items) => Value::Array(items.iter().map(|i| replace_string(i, from, to)).collect()),
            Value::Object(o) => {
                let mut out = aiden_json::Object::new();
                for (k, item) in o {
                    out.insert(k.clone(), replace_string(item, from, to));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    let cases = [
        ("openai", "openai-responses/json-success.json", "https://platform.openai.com/docs/guides/tools-web-search"),
        ("brave", "brave-search/json-success.json", "https://api.search.brave.com/app/documentation/web-search"),
        (
            "tavily",
            "tavily-search/json-success.json",
            "https://docs.tavily.com/documentation/api-reference/endpoint/search",
        ),
    ];
    for (provider, file, url) in cases {
        for control in ["\t", "\n", "\r", "\u{0}", "\u{7f}"] {
            let hostile = url.replacen("https://", &format!("https://evil.test{control}"), 1);
            let smuggled = url::Url::parse(&hostile.replace(control, "")).unwrap().to_string();
            let payload = replace_string(&fixture_json(file), url, &hostile);
            let parsed = parse(provider, &payload, 2);
            let urls: Vec<String> = parsed
                .as_ref()
                .and_then(|p| p.get("results"))
                .and_then(Value::as_array)
                .map(|results| {
                    results.iter().filter_map(|r| r.get("url").and_then(Value::as_str).map(str::to_owned)).collect()
                })
                .unwrap_or_default();
            assert!(!urls.contains(&smuggled), "{control:?} leaked {smuggled}");
            assert!(
                !urls.iter().any(|u| u.chars().any(|c| (c as u32) <= 0x1f || (0x7f..=0x9f).contains(&(c as u32)))),
                "a control character survived"
            );
        }
    }
}

/// ts: malformed JSON envelopes fail closed without returning provider data
#[test]
fn malformed_json_envelopes_fail_closed_without_returning_provider_data() {
    assert!(parse("openai", &fixture_json("openai-responses/malformed.json"), 2).is_none());
    assert!(parse("brave", &fixture_json("brave-search/malformed.json"), 2).is_none());
    assert!(parse("tavily", &fixture_json("tavily-search/malformed.json"), 2).is_none());
    assert_eq!(
        parse("brave", &json!({ "web": null }), 2).unwrap().get("results").unwrap().as_array().unwrap().len(),
        0
    );
}

/// ts: factories enforce fixed origin, shared fetch policy, and result attribution
#[test]
fn factories_enforce_fixed_origin_shared_fetch_policy_and_result_attribution() {
    for (provider, file, endpoint) in [
        ("openai", "openai-responses/json-success.json", OPENAI_WEB_SEARCH_ENDPOINT),
        ("brave", "brave-search/json-success.json", BRAVE_WEB_SEARCH_ORIGIN),
        ("tavily", "tavily-search/json-success.json", TAVILY_WEB_SEARCH_ENDPOINT),
    ] {
        let body = aiden_json::to_string(&fixture_json(file));
        let transport = FakeTransport::reply(200, &body);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let request = api_key_request("current provider documentation");
        let result = adapter.search(&request).unwrap();
        let sent = transport.requests();
        assert_eq!(sent.len(), 1);
        secure_headers(&sent[0]);
        assert_eq!(result.provider_id, provider);
        assert!(result.to_value().get("untrusted") == Some(&Value::Bool(true)));
        if provider == "brave" {
            assert_eq!(url::Url::parse(&sent[0].url).unwrap().origin().ascii_serialization(), endpoint);
        } else {
            assert_eq!(sent[0].url, endpoint);
        }
        for (name, value) in &sent[0].headers {
            assert!(!value.contains("WAVE1_PRIVATE_UPSTREAM_BODY"), "{name} leaked the body");
        }
    }
}

/// ts: HTTP categories, redirect policy, and malformed bodies stay closed and secret-free
#[test]
fn http_categories_redirect_policy_and_malformed_bodies_stay_closed_and_secret_free() {
    use aiden_web::search::kit::classify_http_status;
    for provider in ["openai", "brave", "tavily"] {
        for (status, kind) in [
            (400.0, "invalid-request"),
            (401.0, "auth"),
            (403.0, "auth"),
            (408.0, "timeout"),
            (429.0, "quota"),
            (500.0, "transient"),
        ] {
            let category = classify_http_status(Some(status));
            assert_eq!(category.web_search_error_kind(), kind, "{provider} {status}");
            let message = aiden_web::search::core::web_search_error(kind, Some(provider)).message;
            assert!(!message.contains("WAVE1_PRIVATE_UPSTREAM_BODY"));
            assert!(!message.contains(PRIVATE_KEY));
        }
        assert_eq!(classify_http_status(Some(302.0)).web_search_error_kind(), "config", "{provider} redirect");
    }
    use aiden_web::search::kit::classify_http_status_with_quota;
    assert_eq!(classify_http_status_with_quota(Some(432.0), &[432, 433]).web_search_error_kind(), "quota");
    assert_eq!(classify_http_status_with_quota(Some(433.0), &[432, 433]).web_search_error_kind(), "quota");

    let transport = FakeTransport::reply(401, "WAVE1_PRIVATE_UPSTREAM_BODY_4e3d9c");
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport("tavily", Arc::new(transport)).unwrap();
    let error = adapter.search(&api_key_request("current provider documentation")).unwrap_err();
    assert_eq!(kind(error), "auth");
    assert!(!aiden_web::search::core::web_search_error("auth", Some("tavily")).message.contains(PRIVATE_KEY));

    let redirect = FakeTransport::fail(TransportError::Redirect);
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport("brave", Arc::new(redirect)).unwrap();
    assert_eq!(kind(adapter.search(&api_key_request("current provider documentation")).unwrap_err()), "config");

    let malformed = FakeTransport::reply(200, "not-json");
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport("openai", Arc::new(malformed)).unwrap();
    assert_eq!(
        kind(adapter.search(&api_key_request("current provider documentation")).unwrap_err()),
        "invalid-response"
    );
}

/// ts: declared and streamed byte bounds are enforced before JSON parsing
#[test]
fn declared_and_streamed_byte_bounds_are_enforced_before_json_parsing() {
    // The transport refuses to hand over a body larger than the bound (declared `content-length`
    // and streamed bytes alike), so parsing never sees an oversized payload.
    let mut oversized = vec![b' '; JSON_RESPONSE_MAX_BYTES + 1];
    oversized[0] = b'{';
    oversized[JSON_RESPONSE_MAX_BYTES] = b'}';
    let transport = FakeTransport::reply_bytes(200, oversized);
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport("tavily", Arc::new(transport)).unwrap();
    assert_eq!(
        kind(adapter.search(&api_key_request("current provider documentation")).unwrap_err()),
        "invalid-response"
    );
    let transport = FakeTransport::reply_bytes(200, vec![b' '; JSON_RESPONSE_MAX_BYTES + 1]);
    let adapter = aiden_web::search::adapters::provider_adapter_with_transport("brave", Arc::new(transport)).unwrap();
    assert_eq!(
        kind(adapter.search(&api_key_request("current provider documentation")).unwrap_err()),
        "invalid-response"
    );
}

/// ts: API keys and malformed credentials fail closed without echoing input
#[test]
fn api_keys_and_malformed_credentials_fail_closed_without_echoing_input() {
    fn request(_provider_id: &str, credential: &str) -> AdapterRequest {
        AdapterRequest {
            query: "query".to_owned(),
            num_results: 1,
            credential_mode: CredentialMode::ApiKey,
            credential: Some(credential.to_owned()),
            existing_auth: None,
        }
    }
    let cases: Vec<Box<dyn Fn() -> Result<HttpRequest, WebSearchError>>> = vec![
        Box::new(|| build_openai_request(&request("openai", &format!("{PRIVATE_KEY}\n")))),
        Box::new(|| build_json_request("brave", &request("brave", &format!("{PRIVATE_KEY}\r")))),
        Box::new(|| build_json_request("tavily", &request("tavily", ""))),
        Box::new(|| build_openai_request(&request("openai", &"x".repeat(4_097)))),
    ];
    for build in cases {
        let error = build().unwrap_err();
        assert_eq!(error.kind, "auth");
        assert!(!error.message.contains(PRIVATE_KEY));
    }
}

/// ts: caller cancellation is propagated to fetch and does not become a network error
#[test]
fn caller_cancellation_is_propagated_to_fetch_and_does_not_become_a_network_error() {
    use aiden_web::search::{WebSearchService, core::WebSearchRequest};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let cancelled = Arc::new(AtomicBool::new(false));
    let transport = FakeTransport::hang_until(Arc::clone(&cancelled));
    {
        let cancelled = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            let (_tx, rx) = std::sync::mpsc::channel::<()>();
            rx.recv_timeout(Duration::from_millis(30)).ok();
            cancelled.store(true, Ordering::SeqCst);
        });
    }
    let service = WebSearchService::new(Arc::new(move |entry: &aiden_web::search::registry::RouteEntry| {
        (entry.provider_id == "openai")
            .then(|| {
                aiden_web::search::adapters::provider_adapter_with_transport("openai", Arc::new(transport.clone()))
            })
            .flatten()
    }))
    .with_timeout(Duration::from_secs(5))
    .with_credentials(aiden_web::search::Credentials {
        get_credential: Arc::new(|_| Some(PRIVATE_KEY.to_owned())),
        get_credential_pool: None,
        resolve_existing_auth: None,
    });
    let settings = aiden_json::json!({
        "version": 2,
        "enabled": true,
        "selection": { "mode": "fixed", "providerId": "openai", "credentialMode": "api-key" },
        "providerConfig": {},
    });
    let settings = aiden_web::search::registry::normalize_web_search_settings(&settings).unwrap();
    let prepared = service
        .prepare(&settings, &|_| aiden_web::search::registry::ProviderReadiness {
            has_credential: true,
            ..Default::default()
        })
        .unwrap();
    let probe: aiden_web::transport::CancelProbe = {
        let cancelled = Arc::clone(&cancelled);
        Arc::new(move || cancelled.load(Ordering::SeqCst).then(|| "The operation was aborted.".to_owned()))
    };
    let error = service
        .execute(&prepared, &WebSearchRequest { query: "q".to_owned(), num_results: 1 }, Some(&probe))
        .unwrap_err();
    assert_eq!(error.kind, "cancelled");
    // A deadline is reported as a timeout, never as a network error.
    let service = WebSearchService::new(Arc::new(move |entry: &aiden_web::search::registry::RouteEntry| {
        (entry.provider_id == "tavily")
            .then(|| {
                aiden_web::search::adapters::provider_adapter_with_transport("tavily", Arc::new(FakeTransport::hang()))
            })
            .flatten()
    }))
    .with_timeout(Duration::from_millis(50))
    .with_credentials(aiden_web::search::Credentials {
        get_credential: Arc::new(|_| Some(PRIVATE_KEY.to_owned())),
        get_credential_pool: None,
        resolve_existing_auth: None,
    });
    let settings = aiden_json::json!({
        "version": 2,
        "enabled": true,
        "selection": { "mode": "fixed", "providerId": "tavily", "credentialMode": "api-key" },
        "providerConfig": {},
    });
    let settings = aiden_web::search::registry::normalize_web_search_settings(&settings).unwrap();
    let prepared = service
        .prepare(&settings, &|_| aiden_web::search::registry::ProviderReadiness {
            has_credential: true,
            ..Default::default()
        })
        .unwrap();
    let error =
        service.execute(&prepared, &WebSearchRequest { query: "q".to_owned(), num_results: 1 }, None).unwrap_err();
    assert_eq!(error.kind, "timeout");
}
