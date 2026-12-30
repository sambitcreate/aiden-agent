//! Byte goldens for the cloud providers: Mistral, Azure OpenAI, Google Vertex AI and Amazon Bedrock.
//!
//! `rust/tools/ts-fixtures/provider-protocol/cloud-golden.mjs` drives the real pi-ai 1.10.0 adapters
//! through `streamSimple` and records each request (URL, headers, exact body bytes), the response
//! chunks and every event. It uses no network, no key and no profile of the computer it runs on.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use aiden_json::{Object, Value};
use aiden_pi_ai::api::{self, ProtocolStream};
use aiden_pi_ai::error::RequestFailure;
use aiden_pi_ai::provider_env::ProviderEnv;
use aiden_pi_ai::transport::prepare;
use aiden_pi_ai::{AssistantMessageEvent, CacheRetention, Context, Model, SimpleStreamOptions};
use base64::Engine as _;

fn fixture() -> Value {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/provider-protocol/cloud-golden.json");
    aiden_json::parse(&text).expect("golden fixture parses")
}

fn cases(fixture: &Value) -> &[Value] {
    fixture.get("cases").and_then(Value::as_array).expect("cases")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("missing text field {key}"))
}

fn object(value: &Value, key: &str) -> Object {
    value.get(key).and_then(Value::as_object).cloned().unwrap_or_default()
}

fn options(case: &Value) -> SimpleStreamOptions {
    let raw = object(case, "options");
    let string = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
    let number = |key: &str| raw.get(key).and_then(Value::as_f64);
    let known =
        ["apiKey", "cacheRetention", "headers", "maxTokens", "reasoning", "sessionId", "temperature", "toolChoice"];
    for key in raw.keys() {
        assert!(known.contains(&&**key), "option {key} is not passed on");
    }
    let headers = raw.get("headers").and_then(Value::as_object).cloned().unwrap_or_default();
    let ambient = object(case, "ambient");
    SimpleStreamOptions {
        api_key: string("apiKey"),
        session_id: string("sessionId"),
        max_tokens: number("maxTokens"),
        temperature: number("temperature"),
        tool_choice: string("toolChoice"),
        reasoning: string("reasoning"),
        cache_retention: string("cacheRetention").map(|retention| match retention.as_str() {
            "none" => CacheRetention::None,
            "long" => CacheRetention::Long,
            _ => CacheRetention::Short,
        }),
        headers: headers.iter().map(|(name, value)| (name.to_string(), value.as_str().map(str::to_owned))).collect(),
        env: ProviderEnv::of(
            text(case.get("model").expect("model"), "provider"),
            Some(&object(case, "env")),
            &|name| ambient.get(name).and_then(Value::as_str).map(str::to_owned),
        ),
        ..SimpleStreamOptions::default()
    }
}

/// The recorded headers without the product string, which names the runtime.
fn headers(request: &Value) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = object(request, "headers")
        .iter()
        .map(|(name, value)| (name.to_string(), value.as_str().unwrap_or_default().to_owned()))
        .collect();
    headers.sort();
    without_product(headers)
}

fn without_product(mut headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let before = headers.len();
    headers.retain(|(name, _)| name != "user-agent");
    assert_eq!(headers.len() + 1, before, "a request names its product");
    headers
}

fn assert_same_json(actual: &str, expected: &str, what: &str) {
    if actual != expected {
        let pretty = |text: &str| aiden_json::to_string_pretty(&aiden_json::parse(text).expect("JSON"));
        pretty_assertions::assert_eq!(pretty(actual), pretty(expected), "{what}");
        pretty_assertions::assert_eq!(actual, expected, "{what}: bytes (key order or number form)");
    }
}

fn check_case(name: &str) {
    let fixture = fixture();
    let now = fixture.get("now").and_then(Value::as_f64).expect("now");
    let case = cases(&fixture).iter().find(|case| text(case, "name") == name).expect("the case exists");
    let model: Model = aiden_json::from_value_ref(case.get("model").expect("model")).expect("model");
    let context: Context = aiden_json::from_value_ref(case.get("context").expect("context")).expect("context");
    let prepared = prepare(&model, &context, &options(case), now);
    if let Some(thrown) = case.get("thrown").and_then(Value::as_str) {
        assert_eq!(prepared.err().as_deref(), Some(thrown), "{name}");
        return;
    }
    let expected = case.get("events").and_then(Value::as_array).expect("events");
    let Some(request) = case.get("request") else {
        // Pi reports this on the stream; here the request is refused before there is one.
        let error = expected.last().and_then(|event| event.get("error")).expect("an error event");
        assert_eq!(prepared.err().as_deref(), Some(text(error, "errorMessage")), "{name}");
        return;
    };
    let (built, mut parser) = prepared.expect("the request builds");
    assert_eq!(built.url, text(request, "url"), "{name}: url");
    assert_same_json(&built.body, text(request, "body"), &format!("{name}: body"));
    let mut actual_headers = built.headers.clone();
    actual_headers.sort();
    pretty_assertions::assert_eq!(without_product(actual_headers), headers(request), "{name}: headers");

    let response = case.get("response").expect("response");
    let status = response.get("status").and_then(Value::as_f64).expect("status") as u16;
    let chunks: Vec<Vec<u8>> = response
        .get("chunksBase64")
        .and_then(Value::as_array)
        .expect("chunks")
        .iter()
        .map(|chunk| base64::engine::general_purpose::STANDARD.decode(chunk.as_str().expect("text")).expect("base64"))
        .collect();
    let events = if (200..300).contains(&status) {
        api::run_body(parser.as_mut() as &mut dyn ProtocolStream, chunks.iter().map(Vec::as_slice), &|| false)
    } else {
        let body = String::from_utf8(chunks.concat()).expect("the error body is text");
        vec![api::run_failure(parser.as_mut(), &RequestFailure::Http { status, body }, false)]
    };
    let actual: Vec<Value> = events.iter().map(AssistantMessageEvent::to_json).collect();
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        if actual != expected {
            pretty_assertions::assert_eq!(
                aiden_json::to_string_pretty(actual),
                aiden_json::to_string_pretty(expected),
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
    mistral_text => "mistral-text",
    mistral_tools => "mistral-tools",
    mistral_foreign_history => "mistral-foreign-history",
    mistral_mid_conversation_system => "mistral-mid-conversation-system",
    mistral_reasoning_effort => "mistral-reasoning-effort",
    mistral_reasoning_off => "mistral-reasoning-off",
    mistral_prompt_mode => "mistral-prompt-mode",
    mistral_stopped => "mistral-stopped",
    mistral_cut_off => "mistral-cut-off",
    mistral_invalid_event => "mistral-invalid-event",
    mistral_http_401 => "mistral-http-401",
    mistral_http_503_empty => "mistral-http-503-empty",
    mistral_no_key => "mistral-no-key",
}

#[test]
fn every_recorded_cloud_case_has_a_test() {
    let fixture = fixture();
    let recorded: Vec<&str> = cases(&fixture).iter().map(|case| text(case, "name")).collect();
    assert_eq!(recorded, CASES);
    assert_eq!(fixture.get("piAi").and_then(Value::as_str), Some(aiden_pi_ai::PI_AI_VERSION));
}
