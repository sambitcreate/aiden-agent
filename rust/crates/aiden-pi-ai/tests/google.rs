//! Byte goldens and loopback behaviour for the Google Gemini wire (`google-generative-ai`).
//!
//! `rust/tools/ts-fixtures/provider-protocol/google-golden.mjs` drives the real pi-ai 1.10.0
//! adapter through `streamSimple` with the global `fetch` replaced by an in-process responder, and
//! records each request (URL, headers, exact body bytes), the SSE chunks and every event.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_json::Value;
use aiden_pi_ai::api::{self, ProtocolStream};
use aiden_pi_ai::error::RequestFailure;
use aiden_pi_ai::transport::{Client, prepare, stream_simple};
use aiden_pi_ai::{
    AbortHandle, AssistantMessageEvent, CacheRetention, Context, Model, SimpleStreamOptions, StopReason,
};
use aiden_testkit::net::{FakeHttp, Response};
use base64::Engine as _;

const FIXTURE: &str = "rust/parity/fixtures/provider-protocol/google-golden.json";
const NOW: i64 = 1_767_225_600_000;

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
    let mut out: Vec<(String, String)> = request
        .get("headers")
        .and_then(Value::as_object)
        .map(|headers| {
            headers.iter().map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_owned())).collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn check_case(name: &str) {
    let fixture = fixture();
    let now = fixture.get("now").and_then(Value::as_f64).expect("fixture now");
    let case = fixture
        .get("cases")
        .and_then(Value::as_array)
        .expect("cases")
        .iter()
        .find(|case| case.get("name").and_then(Value::as_str) == Some(name))
        .expect("case exists");
    let model: Model = aiden_json::from_value_ref(case.get("model").expect("model")).expect("model deserializes");
    let context: Context =
        aiden_json::from_value_ref(case.get("context").expect("context")).expect("context deserializes");
    let request = case.get("request").expect("request");
    let expected_headers = recorded_headers(request);
    let user_agent = expected_headers.iter().find(|(name, _)| name == "user-agent").map(|(_, value)| value.as_str());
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
        .map(|chunk| {
            base64::engine::general_purpose::STANDARD.decode(chunk.as_str().expect("chunk string")).expect("base64")
        })
        .collect::<Vec<_>>();
    let events = if (200..300).contains(&status) {
        api::run_body(parser.as_mut() as &mut dyn ProtocolStream, chunks.iter().map(Vec::as_slice), &|| false)
    } else {
        let body = String::from_utf8(chunks.concat()).expect("utf-8 error body");
        vec![api::run_failure(parser.as_mut(), &RequestFailure::Http { status, body }, false)]
    };
    let actual: Vec<Value> = events.iter().map(AssistantMessageEvent::to_json).collect();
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
    google_text => "google-text",
    google_tools => "google-tools",
    google_thinking_level => "google-thinking-level",
    google_budget_thinking => "google-budget-thinking",
    google_gemini3_tool_history => "google-gemini3-tool-history",
    google_gemini4_level => "google-gemini4-level",
    google_prefixed_gemini3_off => "google-prefixed-gemini3-off",
    google_gemini4_xhigh => "google-gemini4-xhigh",
    google_budget_xhigh => "google-budget-xhigh",
    google_prompt_blocked => "google-prompt-blocked",
    google_http_400 => "google-http-400",
    google_safety => "google-safety",
    google_cut_off => "google-cut-off",
    google_sse_error => "google-sse-error",
}

#[test]
fn every_recorded_google_case_has_a_test() {
    let fixture = fixture();
    let recorded: Vec<String> = fixture
        .get("cases")
        .and_then(Value::as_array)
        .expect("cases")
        .iter()
        .map(|case| str_field(case, "name").to_owned())
        .collect();
    assert_eq!(recorded, CASES.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>());
    assert_eq!(fixture.get("piAi").and_then(Value::as_str), Some(aiden_pi_ai::PI_AI_VERSION));
}

/// A model pointed at a loopback server (no catalog base URL is ever contacted).
fn loopback_model(base_url: String) -> Model {
    Model {
        id: "gemini-2.5-flash".to_owned(),
        name: "Gemini 2.5 Flash".to_owned(),
        api: "google-generative-ai".to_owned(),
        provider: "google".to_owned(),
        base_url,
        reasoning: false,
        input: vec!["text".to_owned()],
        cost: aiden_pi_ai::ModelCost::default(),
        context_window: 1_048_576.0,
        max_tokens: 65_536.0,
        ..Model::default()
    }
}

#[test]
fn a_loopback_server_streams_text_through_the_transport() {
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}],\"role\":\"model\"},\"index\":0}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}],\"role\":\"model\"},\"finishReason\":\"STOP\",\"index\":0}],",
        "\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":2,\"totalTokenCount\":7},\"responseId\":\"r-1\"}\n\n",
    );
    let fake = FakeHttp::start(move |_| Response {
        status: 200,
        headers: vec![("content-type".to_owned(), "text/event-stream".to_owned())],
        chunks: body.as_bytes().chunks(23).map(<[u8]>::to_vec).collect(),
    });
    let model = loopback_model(format!("{}/v1beta", fake.url()));
    let context = Context {
        system_prompt: Some("Be brief.".to_owned()),
        messages: vec![aiden_pi_ai::Message::User(aiden_pi_ai::UserMessage {
            content: aiden_pi_ai::MessageContent::Text("Hi".to_owned()),
            timestamp: 1.0,
        })],
        tools: None,
    };
    let options = SimpleStreamOptions { api_key: Some("loopback-key".to_owned()), ..SimpleStreamOptions::default() };
    let client = Client::new(Arc::new(FakeClock::new(NOW)));
    let mut stream = stream_simple(&client, &model, &context, &options, AbortHandle::new()).expect("stream starts");
    let mut kinds = Vec::new();
    while let Some(event) = stream.next_event() {
        kinds.push(event.kind());
    }
    assert_eq!(kinds, ["start", "text_start", "text_delta", "text_delta", "text_end", "done"]);

    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse");
    assert_eq!(requests[0].header("x-goog-api-key"), Some("loopback-key"));
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    let sent: Value = aiden_json::parse(&requests[0].body_text()).expect("request body is JSON");
    assert_eq!(
        sent.get("systemInstruction").and_then(|s| s.get("parts")).cloned(),
        Some(aiden_json::json!([{ "text": "Be brief." }]))
    );
    assert_eq!(sent.get("contents").and_then(Value::as_array).map(Vec::len), Some(1));
}

#[test]
fn the_stream_result_carries_the_parsed_message() {
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Done.\"}],\"role\":\"model\"},\"finishReason\":\"STOP\",\"index\":0}]}\n\n";
    let fake = FakeHttp::start(move |_| Response {
        status: 200,
        headers: vec![("content-type".to_owned(), "text/event-stream".to_owned())],
        chunks: vec![body.as_bytes().to_vec()],
    });
    let model = loopback_model(format!("{}/v1beta", fake.url()));
    let context = Context { messages: vec![], system_prompt: None, tools: None };
    let options = SimpleStreamOptions { api_key: Some("k".to_owned()), ..SimpleStreamOptions::default() };
    let client = Client::new(Arc::new(FakeClock::new(NOW)));
    let stream = stream_simple(&client, &model, &context, &options, AbortHandle::new()).expect("stream starts");
    let message = stream.result().expect("final message");
    assert_eq!(message.stop_reason, StopReason::Stop);
    assert_eq!(message.api, "google-generative-ai");
    assert_eq!(message.content.len(), 1);
}

#[test]
fn a_missing_api_key_is_refused_before_sending() {
    let model = loopback_model("http://127.0.0.1:9/v1beta".to_owned());
    let context = Context { messages: vec![], system_prompt: None, tools: None };
    let error = match prepare(&model, &context, &SimpleStreamOptions::default(), NOW as f64) {
        Err(error) => error,
        Ok(_) => panic!("a missing key must be refused"),
    };
    assert_eq!(error, "No API key for provider: google");
    let empty = SimpleStreamOptions { api_key: Some(String::new()), ..SimpleStreamOptions::default() };
    let error = match prepare(&model, &context, &empty, NOW as f64) {
        Err(error) => error,
        Ok(_) => panic!("an empty key must be refused"),
    };
    assert_eq!(error, "No API key for provider: google");
}

#[test]
fn an_http_error_reports_the_sdk_json_message() {
    let error = api::google_generative_ai::google_http_error(
        400,
        r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT"}}"#,
    );
    assert_eq!(error, r#"{"error":{"code":400,"message":"API key not valid.","status":"INVALID_ARGUMENT"}}"#);
    let text = api::google_generative_ai::google_http_error(503, "upstream unavailable");
    assert_eq!(text, r#"{"error":{"message":"upstream unavailable","code":503,"status":""}}"#);
}
