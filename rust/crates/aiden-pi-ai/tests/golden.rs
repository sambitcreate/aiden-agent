//! Byte goldens recorded from pi-ai 1.10.0 by
//! `rust/tools/ts-fixtures/provider-protocol/pi-golden.mjs`: for each case the request URL,
//! headers (minus the SDKs' `x-stainless-*` telemetry) and exact body bytes, then the event
//! sequence pi emits for the recorded response chunks.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "golden tests fail loudly on malformed fixtures")]

use aiden_json::{Object, Value};
use aiden_pi_ai::api::{self, ProtocolStream};
use aiden_pi_ai::error::RequestFailure;
use aiden_pi_ai::transport::prepare;
use aiden_pi_ai::{CacheRetention, Context, Model, SimpleStreamOptions};
use base64::Engine as _;

const FIXTURE: &str = "rust/parity/fixtures/provider-protocol/pi-golden.json";

fn fixture() -> Value {
    let text = aiden_testkit::repo_file(FIXTURE);
    aiden_json::parse(&text).expect("golden fixture parses")
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("missing string field {key}"))
}

fn options_from(raw: &Value, user_agent: Option<&str>) -> SimpleStreamOptions {
    let raw = raw.as_object().cloned().unwrap_or_default();
    let string = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |key: &str| raw.get(key).and_then(Value::as_f64);
    for key in raw.keys() {
        assert!(
            [
                "apiKey",
                "sessionId",
                "maxTokens",
                "temperature",
                "toolChoice",
                "reasoning",
                "cacheRetention",
                "metadata"
            ]
            .contains(&key.as_str()),
            "golden option {key} is not mapped"
        );
    }
    SimpleStreamOptions {
        api_key: string("apiKey"),
        session_id: string("sessionId"),
        max_tokens: number("maxTokens"),
        temperature: number("temperature"),
        tool_choice: string("toolChoice"),
        reasoning: string("reasoning"),
        cache_retention: string("cacheRetention").map(|r| match r.as_str() {
            "none" => CacheRetention::None,
            "long" => CacheRetention::Long,
            _ => CacheRetention::Short,
        }),
        metadata: raw.get("metadata").and_then(Value::as_object).cloned(),
        user_agent: user_agent.map(str::to_owned),
        ..SimpleStreamOptions::default()
    }
}

fn recorded_headers(request: &Value) -> Vec<(String, String)> {
    let headers = request.get("headers").and_then(Value::as_object).cloned().unwrap_or_else(Object::new);
    let mut out: Vec<(String, String)> = headers
        .iter()
        .filter(|(name, _)| !name.starts_with("x-stainless-"))
        .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_owned()))
        .collect();
    out.sort();
    out
}

fn check_case(name: &str) {
    let fixture = fixture();
    let now = fixture.get("now").and_then(Value::as_f64).expect("fixture now");
    let cases = fixture.get("cases").and_then(Value::as_array).expect("fixture cases");
    let case = cases.iter().find(|c| c.get("name").and_then(Value::as_str) == Some(name)).expect("case exists");

    let model: Model = aiden_json::from_value_ref(case.get("model").expect("model")).expect("model deserializes");
    let context: Context =
        aiden_json::from_value_ref(case.get("context").expect("context")).expect("context deserializes");
    let request = case.get("request").expect("request");
    let expected_headers = recorded_headers(request);
    let user_agent = expected_headers.iter().find(|(n, _)| n == "user-agent").map(|(_, v)| v.as_str());
    let options = options_from(case.get("options").unwrap_or(&Value::Null), user_agent);

    let (built, mut parser) = prepare(&model, &context, &options, now).expect("request builds");
    assert_eq!(built.url, str_field(request, "url"), "{name}: url");
    let expected_body = str_field(request, "body");
    if built.body != expected_body {
        pretty_assertions::assert_eq!(
            aiden_json::to_string_pretty(&aiden_json::parse(&built.body).expect("body is JSON")),
            aiden_json::to_string_pretty(&aiden_json::parse(expected_body).expect("golden body is JSON")),
            "{name}: body"
        );
        pretty_assertions::assert_eq!(built.body, expected_body, "{name}: body bytes (key order or number form)");
    }
    let mut actual_headers = built.headers.clone();
    actual_headers.sort();
    pretty_assertions::assert_eq!(actual_headers, expected_headers, "{name}: headers");

    let response = case.get("response").expect("response");
    let status = response.get("status").and_then(Value::as_f64).expect("status") as u16;
    let chunks: Vec<Vec<u8>> = response
        .get("chunksBase64")
        .and_then(Value::as_array)
        .expect("chunks")
        .iter()
        .map(|c| base64::engine::general_purpose::STANDARD.decode(c.as_str().expect("chunk string")).expect("base64"))
        .collect();
    let events = if (200..300).contains(&status) {
        api::run_body(parser.as_mut() as &mut dyn ProtocolStream, chunks.iter().map(Vec::as_slice), &|| false)
    } else {
        let body = String::from_utf8(chunks.concat()).expect("utf-8 error body");
        vec![api::run_failure(parser.as_mut(), &RequestFailure::Http { status, body }, false)]
    };
    let actual: Vec<Value> = events.iter().map(|e| e.to_json()).collect();
    let expected = case.get("events").and_then(Value::as_array).expect("events").clone();
    for (index, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        if a != e {
            pretty_assertions::assert_eq!(
                aiden_json::to_string_pretty(a),
                aiden_json::to_string_pretty(e),
                "{name}: event {index}"
            );
        }
    }
    assert_eq!(actual.len(), expected.len(), "{name}: event count");
}

macro_rules! golden {
    ($($test:ident => $name:literal,)*) => {
        $(
            #[test]
            fn $test() {
                check_case($name);
            }
        )*

        const CASES: &[&str] = &[$($name),*];
    };
}

golden! {
    completions_text => "completions-text",
    completions_tools => "completions-tools",
    completions_reasoning => "completions-reasoning",
    completions_openrouter => "completions-openrouter",
    completions_deepseek => "completions-deepseek",
    completions_openrouter_reasoning_details => "completions-openrouter-reasoning-details",
    completions_reasoning_opaque => "completions-reasoning-opaque",
    completions_openrouter_empty_stop => "completions-openrouter-empty-stop",
    completions_cut_off => "completions-cut-off",
    completions_http_400 => "completions-http-400",
    completions_http_500_text => "completions-http-500-text",
    completions_http_429_empty => "completions-http-429-empty",
    completions_stream_error => "completions-stream-error",
    anthropic_tools => "anthropic-tools",
    anthropic_budget_thinking => "anthropic-budget-thinking",
    anthropic_adaptive_managed => "anthropic-adaptive-managed",
    anthropic_oauth => "anthropic-oauth",
    anthropic_copilot => "anthropic-copilot",
    anthropic_copilot_tool_result => "anthropic-copilot-tool-result",
    anthropic_tool_schema_dialect => "anthropic-tool-schema-dialect",
    anthropic_refusal => "anthropic-refusal",
    anthropic_cut_off => "anthropic-cut-off",
    anthropic_http_400 => "anthropic-http-400",
    anthropic_http_529_text => "anthropic-http-529-text",
    anthropic_sse_error => "anthropic-sse-error",
    responses_tools => "responses-tools",
    responses_catalog_compat => "responses-catalog-compat",
    responses_incomplete => "responses-incomplete",
    responses_failed => "responses-failed",
    responses_http_401 => "responses-http-401",
    responses_cut_off => "responses-cut-off",
}

#[test]
fn every_recorded_case_has_a_test() {
    let fixture = fixture();
    let recorded: Vec<String> = fixture
        .get("cases")
        .and_then(Value::as_array)
        .expect("cases")
        .iter()
        .map(|c| str_field(c, "name").to_owned())
        .collect();
    assert_eq!(recorded, CASES.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>());
    assert_eq!(fixture.get("piAi").and_then(Value::as_str), Some(aiden_pi_ai::PI_AI_VERSION));
}
