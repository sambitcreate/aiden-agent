//! port-of: main/services/web-search-exa-core.test.ts

use aiden_json::{Value, json};
use aiden_web::search::exa::{
    EXA_MCP_ENDPOINT, EXA_MCP_ORIGIN, ExaCredential, ExaMcpResponse, MAX_EXA_MCP_RESPONSE_BYTES, build_exa_mcp_request,
    exa_mcp_http_error, exa_mcp_transport_error, parse_exa_mcp_response,
};
use aiden_web::search::kit::Body;

use crate::support::fixture;

const PRIVATE_KEY: &str = "exa-private-key-7dbfe9";
const PRIVATE_BODY: &str = "PRIVATE_UPSTREAM_BODY_7dbfe9";

fn exa(name: &str) -> String {
    fixture(&format!("exa-mcp/{name}"))
}

fn response(status: f64, content_type: &str, body: Body) -> ExaMcpResponse {
    ExaMcpResponse { status: Some(status), body, content_type: Some(Value::from(content_type)) }
}

fn outcome_json(outcome: &Result<aiden_web::search::exa::ExaMcpEvidence, aiden_web::search::kit::CoreError>) -> String {
    match outcome {
        Ok(v) => aiden_json::to_string(&json!({ "ok": true, "value": v.to_value() })),
        Err(e) => aiden_json::to_string(&json!({ "ok": false, "error": e.to_value() })),
    }
}

/// ts: anonymous and keyed MCP requests are fixed-origin, bounded, and never redirect
#[test]
fn anonymous_and_keyed_mcp_requests_are_fixed_origin_bounded_and_never_redirect() {
    let anonymous = build_exa_mcp_request("  current Exa docs  ", Some(3.0), &ExaCredential::Anonymous).unwrap();
    assert_eq!(anonymous.url, EXA_MCP_ENDPOINT);
    assert_eq!(url::Url::parse(anonymous.url).unwrap().origin().ascii_serialization(), EXA_MCP_ORIGIN);
    assert_eq!(anonymous.method, "POST");
    assert_eq!(anonymous.redirect, "error");
    assert_eq!(
        anonymous.headers,
        vec![
            ("accept", "application/json, text/event-stream".to_owned()),
            ("content-type", "application/json".to_owned())
        ]
    );
    assert_eq!(
        aiden_json::parse(&anonymous.body).unwrap(),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "web_search_exa", "arguments": { "query": "current Exa docs", "numResults": 3 } } })
    );
    let keyed = build_exa_mcp_request(
        "current Exa docs",
        Some(3.0),
        &ExaCredential::ApiKey(Some(format!("  {PRIVATE_KEY}  "))),
    )
    .unwrap();
    assert_eq!(keyed.header("x-api-key"), Some(PRIVATE_KEY));
    assert!(!keyed.url.contains(PRIVATE_KEY));
    assert!(!keyed.body.contains(PRIVATE_KEY));
    let re = regex::Regex::new("(?i)author|cookie|client|install").unwrap();
    assert!(!keyed.headers.iter().any(|(name, _)| re.is_match(name)));
}

/// ts: request validation closes query, count, and credential bounds without echoing input
#[test]
fn request_validation_closes_query_count_and_credential_bounds_without_echoing_input() {
    assert!(build_exa_mcp_request(&"😀".repeat(2_000), Some(10.0), &ExaCredential::Anonymous).is_ok());
    let anon = ExaCredential::Anonymous;
    let cases: Vec<Result<_, String>> = vec![
        build_exa_mcp_request("", Some(5.0), &anon),
        build_exa_mcp_request("x\nprivate", Some(5.0), &anon),
        build_exa_mcp_request("x\u{85}private", Some(5.0), &anon),
        build_exa_mcp_request(&"😀".repeat(2_001), Some(5.0), &anon),
        build_exa_mcp_request("query", Some(0.0), &anon),
        build_exa_mcp_request("query", Some(11.0), &anon),
        build_exa_mcp_request("query", Some(1.5), &anon),
        build_exa_mcp_request("query", Some(5.0), &ExaCredential::ApiKey(Some(format!("{PRIVATE_KEY}\n")))),
        build_exa_mcp_request("query", Some(5.0), &ExaCredential::ApiKey(Some("😀".repeat(2_049)))),
    ];
    for case in cases {
        let message = case.unwrap_err();
        assert!(!message.contains(PRIVATE_KEY));
        assert!(!message.contains("private"));
    }
}

/// ts: the deterministic JSON fixture normalizes capped untrusted evidence
#[test]
fn the_deterministic_json_fixture_normalizes_capped_untrusted_evidence() {
    let outcome = parse_exa_mcp_response(
        Some(&response(200.0, "application/json; charset=utf-8", Body::Text(exa("json-success.json")))),
        10.0,
    );
    assert_eq!(
        aiden_json::parse(&outcome_json(&outcome)).unwrap(),
        json!({ "ok": true, "value": { "providerId": "exa", "trust": "untrusted-web-evidence", "results": [
            { "title": "Exa documentation", "url": "https://exa.ai/docs/reference/exa-mcp", "text": "Hosted MCP search evidence." },
            { "title": "Source 3", "url": "https://example.test/second", "text": "Second result" }
        ] } })
    );
}

/// ts: the deterministic SSE fixture skips non-RPC events and parses formatted results
#[test]
fn the_deterministic_sse_fixture_skips_non_rpc_events_and_parses_formatted_results() {
    let outcome =
        parse_exa_mcp_response(Some(&response(200.0, "text/event-stream", Body::Text(exa("sse-success.sse")))), 1.0);
    assert_eq!(
        aiden_json::parse(&outcome_json(&outcome)).unwrap(),
        json!({ "ok": true, "value": { "providerId": "exa", "trust": "untrusted-web-evidence", "results": [
            { "title": "First result", "url": "https://example.test/first", "text": "First line. Second line." }
        ] } })
    );
}

/// ts: malformed, oversized, unsupported, and RPC-error responses close without leakage
#[test]
fn malformed_oversized_unsupported_and_rpc_error_responses_close_without_leakage() {
    let rpc_error = aiden_json::to_string(
        &json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32_000, "message": PRIVATE_BODY, "data": PRIVATE_KEY } }),
    );
    let cases = [
        parse_exa_mcp_response(Some(&response(200.0, "text/event-stream", Body::Text(exa("malformed.sse")))), 10.0),
        parse_exa_mcp_response(
            Some(&response(
                200.0,
                "application/json",
                Body::Text("😀".repeat(MAX_EXA_MCP_RESPONSE_BYTES.div_ceil(4) + 1)),
            )),
            10.0,
        ),
        parse_exa_mcp_response(Some(&response(200.0, "text/html", Body::Text(PRIVATE_BODY.to_owned()))), 10.0),
        parse_exa_mcp_response(Some(&response(200.0, "application/json", Body::Text(rpc_error))), 10.0),
        parse_exa_mcp_response(Some(&response(200.0, "application/json", Body::Bytes(vec![0xc3, 0x28]))), 10.0),
    ];
    for outcome in cases {
        let text = outcome_json(&outcome);
        assert!(!text.contains(PRIVATE_BODY));
        assert!(!text.contains(PRIVATE_KEY));
        assert_eq!(outcome.unwrap_err().category.as_str(), "invalid_response");
    }
}

/// ts: HTTP error fixtures map redirects, auth, quota, and upstream failures to closed categories
#[test]
fn http_error_fixtures_map_redirects_auth_quota_and_upstream_failures_to_closed_categories() {
    let cases = aiden_json::parse(&exa("http-errors.json")).unwrap();
    for expected in cases.as_array().unwrap() {
        let status = expected.get("status").and_then(Value::as_f64).unwrap();
        let direct = exa_mcp_http_error(Some(status));
        assert_eq!(Some(direct.category.as_str()), expected.get("category").and_then(Value::as_str));
        assert_eq!(Some(direct.fallback_eligible), expected.get("fallbackEligible").and_then(Value::as_bool));
        let parsed = parse_exa_mcp_response(
            Some(&response(status, "text/plain", Body::Text(format!("{PRIVATE_BODY}:{PRIVATE_KEY}")))),
            10.0,
        );
        let text = outcome_json(&parsed);
        assert!(!text.contains(PRIVATE_BODY));
        assert!(!text.contains(PRIVATE_KEY));
        assert_eq!(parsed.unwrap_err(), direct);
    }
}

/// ts: transport errors expose only stable route-policy categories
#[test]
fn transport_errors_expose_only_stable_route_policy_categories() {
    let mapped: Vec<Value> =
        ["network", "timeout", "cancelled", "redirect"].iter().map(|k| exa_mcp_transport_error(k).to_value()).collect();
    assert_eq!(
        Value::Array(mapped),
        json!([
            { "providerId": "exa", "category": "network", "fallbackEligible": true, "message": "Exa search could not reach the provider." },
            { "providerId": "exa", "category": "timeout", "fallbackEligible": true, "message": "Exa search timed out." },
            { "providerId": "exa", "category": "cancelled", "fallbackEligible": false, "message": "Exa search was cancelled." },
            { "providerId": "exa", "category": "policy", "fallbackEligible": false, "message": "Exa search was blocked by the network policy." }
        ])
    );
    assert_eq!(
        exa_mcp_transport_error(&format!("network:{PRIVATE_BODY}:{PRIVATE_KEY}")).to_value(),
        json!({ "providerId": "exa", "category": "invalid_response", "fallbackEligible": true, "message": "Exa returned an invalid response." })
    );
}

/// ts: malformed contract values fail closed without exposing input
#[test]
fn malformed_contract_values_fail_closed_without_exposing_input() {
    let private_body = "PRIVATE_MALFORMED_BODY_7dbfe9";
    let malformed = [
        None,
        None,
        Some(ExaMcpResponse { status: None, body: Body::Text(private_body.to_owned()), content_type: None }),
        Some(ExaMcpResponse {
            status: Some(200.0),
            body: Body::Text(private_body.to_owned()),
            content_type: Some(Value::Number(42.0)),
        }),
        Some(ExaMcpResponse { status: Some(200.0), body: Body::Other, content_type: None }),
    ];
    for response in &malformed {
        let outcome = parse_exa_mcp_response(response.as_ref(), 10.0);
        assert!(!outcome_json(&outcome).contains(private_body));
        assert_eq!(outcome.unwrap_err().category.as_str(), "invalid_response");
    }
    for credential in [ExaCredential::Invalid, ExaCredential::Invalid, ExaCredential::ApiKey(None)] {
        let message = build_exa_mcp_request("query", Some(5.0), &credential).unwrap_err();
        assert!(!message.contains(private_body));
    }
}
