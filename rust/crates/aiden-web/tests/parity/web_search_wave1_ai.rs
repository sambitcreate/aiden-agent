//! port-of: main/services/web-search-wave1-ai.test.ts

use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::{
    GEMINI_API_ENDPOINT, MAX_GEMINI_RESPONSE_BYTES, MAX_PARALLEL_MCP_RESPONSE_BYTES, MAX_PERPLEXITY_RESPONSE_BYTES,
    PARALLEL_MCP_ENDPOINT, PERPLEXITY_ENDPOINT, PERPLEXITY_MODEL, build_core_request, parse_gemini_payload,
    parse_parallel_mcp_payload, parse_perplexity_payload,
};
use aiden_web::search::core::CaughtError;
use aiden_web::search::kit::{classify_http_status, classify_transport_failure, core_error};
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, PRIVATE_KEY, fixture_text, secure_headers};

const PRIVATE_BODY: &str = "WAVE1_AI_PRIVATE_UPSTREAM_BODY_1f4a9c";

fn request(mode: CredentialMode, credential: Option<&str>) -> AdapterRequest {
    AdapterRequest {
        query: "current provider documentation".to_owned(),
        num_results: 2,
        credential_mode: mode,
        credential: credential.map(str::to_owned),
        existing_auth: None,
    }
}

fn kind(error: CaughtError) -> &'static str {
    match error {
        CaughtError::Search(error) => error.kind,
        _ => "opaque",
    }
}

fn parse(provider_id: &str, body: &str, content_type: Option<&str>, maximum: usize) -> Option<Value> {
    let parsed = match provider_id {
        "parallel-mcp" => parse_parallel_mcp_payload(body.as_bytes(), content_type, maximum).ok(),
        "perplexity" => parse_perplexity_payload(body.as_bytes(), content_type, maximum).ok(),
        "gemini" => parse_gemini_payload(body.as_bytes(), content_type, maximum).ok(),
        _ => None,
    }?;
    Some(parsed)
}

/// ts: Parallel MCP builder uses the fixed hosted endpoint and optional bearer auth
#[test]
fn parallel_mcp_builder_uses_the_fixed_hosted_endpoint_and_optional_bearer_auth() {
    let mut anonymous_request = request(CredentialMode::Anonymous, None);
    anonymous_request.query = "  current Parallel docs  ".to_owned();
    let anonymous = build_core_request("parallel-mcp", &anonymous_request).unwrap();
    assert_eq!(anonymous.url, PARALLEL_MCP_ENDPOINT);
    assert_eq!(url::Url::parse(&anonymous.url).unwrap().origin().ascii_serialization(), "https://search.parallel.ai");
    secure_headers(&anonymous);
    assert_eq!(
        anonymous.headers,
        vec![
            ("Accept".to_owned(), "application/json, text/event-stream".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(anonymous.body.as_deref().unwrap()).unwrap(),
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "web_search", "arguments": {
                "objective": "current Parallel docs",
                "search_queries": ["current Parallel docs"],
            } },
        })
    );
    let mut keyed_request = request(CredentialMode::ApiKey, Some(&format!("  {PRIVATE_KEY}  ")));
    keyed_request.query = "current Parallel docs".to_owned();
    let keyed = build_core_request("parallel-mcp", &keyed_request).unwrap();
    assert_eq!(keyed.header("Authorization"), Some(format!("Bearer {PRIVATE_KEY}").as_str()));
    assert!(!keyed.url.contains(PRIVATE_KEY));
    assert!(!keyed.body.as_deref().unwrap().contains(PRIVATE_KEY));
    let _ = fixture_text;
}

/// ts: Perplexity builder uses Sonar chat completions with bearer auth in the header
#[test]
fn perplexity_builder_uses_sonar_chat_completions_with_bearer_auth_in_the_header() {
    let mut value = request(CredentialMode::ApiKey, Some(&format!("  {PRIVATE_KEY}  ")));
    value.query = "  current Perplexity docs  ".to_owned();
    let built = build_core_request("perplexity", &value).unwrap();
    assert_eq!(built.url, PERPLEXITY_ENDPOINT);
    assert_eq!(url::Url::parse(&built.url).unwrap().origin().ascii_serialization(), "https://api.perplexity.ai");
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
        json!({
            "model": PERPLEXITY_MODEL,
            "messages": [{ "role": "user", "content": "current Perplexity docs" }],
            "max_tokens": 1_024,
            "return_related_questions": false,
        })
    );
    assert!(!built.body.as_deref().unwrap().contains(PRIVATE_KEY));
    assert!(!built.url.contains(PRIVATE_KEY));
}

/// ts: Gemini builder uses generateContent Google Search grounding and x-goog-api-key
#[test]
fn gemini_builder_uses_generatecontent_google_search_grounding_and_x_goog_api_key() {
    let mut value = request(CredentialMode::ApiKey, Some(&format!("  {PRIVATE_KEY}  ")));
    value.query = "  current Gemini docs  ".to_owned();
    let built = build_core_request("gemini", &value).unwrap();
    assert_eq!(built.url, GEMINI_API_ENDPOINT);
    assert_eq!(
        url::Url::parse(&built.url).unwrap().origin().ascii_serialization(),
        "https://generativelanguage.googleapis.com"
    );
    assert_eq!(url::Url::parse(&built.url).unwrap().path(), "/v1beta/models/gemini-3.6-flash:generateContent");
    secure_headers(&built);
    assert_eq!(
        built.headers,
        vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("x-goog-api-key".to_owned(), PRIVATE_KEY.to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ]
    );
    assert_eq!(
        aiden_json::parse(built.body.as_deref().unwrap()).unwrap(),
        json!({
            "contents": [{ "role": "user", "parts": [{ "text": "current Gemini docs" }] }],
            "tools": [{ "google_search": {} }],
        })
    );
    assert!(!built.body.as_deref().unwrap().contains(PRIVATE_KEY));
    assert!(!built.url.contains(PRIVATE_KEY));
}

/// ts: the provider fixtures normalize only bounded, safe source evidence
#[test]
fn the_provider_fixtures_normalize_only_bounded_safe_source_evidence() {
    let parallel = parse(
        "parallel-mcp",
        &fixture_text("parallel-mcp/json-success.json"),
        Some("application/json; charset=utf-8"),
        2,
    )
    .unwrap();
    assert_eq!(
        parallel,
        json!({ "results": [
            { "title": "Parallel MCP programmatic use", "url": "https://docs.parallel.ai/integrations/mcp/programmatic-use", "text": "Parallel Search MCP exposes web search over JSON-RPC." },
            { "title": "Source 2", "url": "https://example.test/parallel-second", "text": "A second untrusted Parallel source." },
        ]})
    );
    let sse =
        parse("parallel-mcp", &fixture_text("parallel-mcp/sse-success.sse"), Some("text/event-stream"), 1).unwrap();
    assert_eq!(
        sse,
        json!({ "results": [{ "title": "SSE source", "url": "https://example.test/parallel-sse", "text": "SSE evidence" }] })
    );
    let perplexity =
        parse("perplexity", &fixture_text("perplexity/json-success.json"), Some("application/json"), 2).unwrap();
    assert_eq!(
        perplexity,
        json!({ "results": [
            { "title": "Perplexity Sonar API", "url": "https://docs.perplexity.ai/api-reference/sonar-post", "text": "The Sonar API returns web-grounded answers and citations." },
            { "title": "Second Perplexity source", "url": "https://example.test/perplexity-second", "text": "A second untrusted Perplexity source." },
        ]})
    );
    let citations_only = parse("perplexity", &fixture_text("perplexity/citations-only.json"), None, 2).unwrap();
    let urls: Vec<&str> = citations_only
        .get("results")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|r| r.get("url").and_then(Value::as_str))
        .collect();
    assert_eq!(urls, ["https://example.test/perplexity-citation-one", "https://example.test/perplexity-citation-two"]);
    let gemini =
        parse("gemini", &fixture_text("gemini/json-success.json"), Some("application/json; charset=utf-8"), 2).unwrap();
    assert_eq!(
        gemini,
        json!({ "results": [
            { "title": "Grounding with Google Search", "url": "https://ai.google.dev/gemini-api/docs/google-search", "text": "Google Search grounding supports this source." },
            { "title": "Second Gemini source", "url": "https://example.test/gemini-second", "text": "The second source has separate evidence." },
        ]})
    );
}

/// ts: malformed and unsafe provider bodies fail closed without leakage
#[test]
fn malformed_and_unsafe_provider_bodies_fail_closed_without_leakage() {
    for (provider, file) in [
        ("parallel-mcp", "parallel-mcp/malformed.json"),
        ("perplexity", "perplexity/malformed.json"),
        ("gemini", "gemini/malformed.json"),
    ] {
        let body = fixture_text(file);
        assert!(parse(provider, &body, Some("application/json"), 2).is_none(), "{provider}");
        assert!(!body.contains(PRIVATE_BODY) && !body.contains(PRIVATE_KEY));
    }
    let body =
        aiden_json::to_string(&json!({ "citations": [PRIVATE_BODY, "file:///tmp/private", "https://safe.test"] }));
    let unsafe_result = parse("perplexity", &body, None, 5).unwrap();
    let urls: Vec<&str> = unsafe_result
        .get("results")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|r| r.get("url").and_then(Value::as_str))
        .collect();
    assert_eq!(urls, ["https://safe.test"]);
    assert!(!aiden_json::to_string(&unsafe_result).contains(PRIVATE_BODY));
}

/// ts: HTTP and transport categories are closed and provider-attributed
#[test]
fn http_and_transport_categories_are_closed_and_provider_attributed() {
    let cases = aiden_json::parse(&fixture_text("parallel-mcp/http-errors.json")).unwrap();
    for expected in cases.as_array().unwrap() {
        let status = expected.get("status").and_then(Value::as_f64).unwrap();
        let category = expected.get("category").and_then(Value::as_str).unwrap();
        let fallback = expected.get("fallbackEligible").and_then(Value::as_bool).unwrap();
        for (provider, label) in [("parallel-mcp", "Parallel MCP"), ("perplexity", "Perplexity"), ("gemini", "Gemini")]
        {
            let error = core_error(provider, label, classify_http_status(Some(status)));
            assert_eq!(error.category.as_str(), category);
            assert_eq!(error.fallback_eligible, fallback);
            assert!(!error.message.contains(PRIVATE_BODY) && !error.message.contains(PRIVATE_KEY));
        }
        let body = format!("{PRIVATE_BODY}:{PRIVATE_KEY}");
        for provider in ["parallel-mcp", "perplexity", "gemini"] {
            assert!(parse(provider, &body, Some("application/json"), 5).is_none());
        }
    }
    assert_eq!(classify_transport_failure("redirect").as_str(), "policy");
    assert_eq!(classify_transport_failure("network").as_str(), "network");
    assert_eq!(classify_transport_failure("cancelled").as_str(), "cancelled");
}

/// ts: factories enforce the shared fetch policy, auth placement, and attribution
#[test]
fn factories_enforce_the_shared_fetch_policy_auth_placement_and_attribution() {
    for (provider, file, mode, endpoint) in [
        ("parallel-mcp", "parallel-mcp/json-success.json", CredentialMode::Anonymous, PARALLEL_MCP_ENDPOINT),
        ("perplexity", "perplexity/json-success.json", CredentialMode::ApiKey, PERPLEXITY_ENDPOINT),
        ("gemini", "gemini/json-success.json", CredentialMode::ApiKey, GEMINI_API_ENDPOINT),
    ] {
        let transport = FakeTransport::reply(200, &fixture_text(file));
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport.clone()))
                .unwrap();
        let result = adapter.search(&request(mode, Some(PRIVATE_KEY))).unwrap();
        let sent = transport.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, endpoint);
        secure_headers(&sent[0]);
        assert_eq!(result.provider_id, provider);
        assert_eq!(result.to_value().get("untrusted"), Some(&Value::Bool(true)));
    }
}

/// ts: AI adapters enforce response byte bounds before parsing and do not echo secrets
#[test]
fn ai_adapters_enforce_response_byte_bounds_before_parsing_and_do_not_echo_secrets() {
    for (provider, bound, mode) in [
        ("parallel-mcp", MAX_PARALLEL_MCP_RESPONSE_BYTES, CredentialMode::Anonymous),
        ("perplexity", MAX_PERPLEXITY_RESPONSE_BYTES, CredentialMode::ApiKey),
        ("gemini", MAX_GEMINI_RESPONSE_BYTES, CredentialMode::ApiKey),
    ] {
        let transport = FakeTransport::reply_bytes(200, vec![b' '; bound + 1]);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport)).unwrap();
        let error = match adapter.search(&request(mode, Some(PRIVATE_KEY))) {
            Err(CaughtError::Search(error)) => error,
            other => panic!("{provider}: {:?}", other.map(|r| r.provider_id)),
        };
        assert_eq!(error.kind, "invalid-response");
        assert!(!error.message.contains(PRIVATE_KEY));
        assert!(!error.message.contains(PRIVATE_BODY));
    }
}

/// ts: AI adapter credentials and redirects fail closed
#[test]
fn ai_adapter_credentials_and_redirects_fail_closed() {
    for build in [
        Box::new(|| {
            build_core_request("parallel-mcp", &request(CredentialMode::ApiKey, Some(&format!("{PRIVATE_KEY}\n"))))
        }) as Box<dyn Fn() -> Result<_, _>>,
        Box::new(|| {
            build_core_request("perplexity", &request(CredentialMode::ApiKey, Some(&format!("{PRIVATE_KEY}\r"))))
        }),
        Box::new(|| build_core_request("gemini", &request(CredentialMode::ApiKey, Some("")))),
    ] {
        let error = build().unwrap_err();
        assert!(!error.message.contains(PRIVATE_KEY) && !error.message.contains(PRIVATE_BODY));
    }

    for provider in ["parallel-mcp", "perplexity", "gemini"] {
        let transport = FakeTransport::reply(200, "{}");
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport)).unwrap();
        let error = adapter.search(&request(CredentialMode::ApiKey, Some(&format!("{PRIVATE_KEY}\n")))).unwrap_err();
        assert_eq!(kind(error), "auth", "{provider}");
    }

    for (provider, mode) in [
        ("parallel-mcp", CredentialMode::Anonymous),
        ("perplexity", CredentialMode::ApiKey),
        ("gemini", CredentialMode::ApiKey),
    ] {
        let transport = FakeTransport::fail(aiden_web::search::adapters::TransportError::Redirect);
        let adapter =
            aiden_web::search::adapters::provider_adapter_with_transport(provider, Arc::new(transport)).unwrap();
        let error = adapter.search(&request(mode, Some(PRIVATE_KEY))).unwrap_err();
        assert_eq!(kind(error), "config", "{provider}");
    }
}
