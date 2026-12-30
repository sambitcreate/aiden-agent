//! Byte goldens for the cloud providers: Mistral, Azure OpenAI, Google Vertex AI, Cloudflare and
//! Amazon Bedrock.
//!
//! `rust/tools/ts-fixtures/provider-protocol/cloud-golden.mjs` drives the real pi-ai 1.10.0 adapters
//! through `streamSimple` and records each request (URL, headers, exact body bytes), the response
//! chunks and every event. It uses no network, no key and no profile of the computer it runs on.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use aiden_json::{Object, Value};
use aiden_pi_ai::api::{self, ProtocolStream};
use aiden_pi_ai::aws::credentials::Credentials;
use aiden_pi_ai::aws::event_stream::EventStreamDecoder;
use aiden_pi_ai::aws::sigv4::{Scope, Unsigned, sign};
use aiden_pi_ai::credential_http::CredentialReply;
use aiden_pi_ai::error::RequestFailure;
use aiden_pi_ai::google_credentials;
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

/// The settings of a case: its environment and what the stored credential holds, with `home` as the
/// person's own folder.
fn settings(case: &Value, home: &str) -> ProviderEnv {
    let ambient = object(case, "ambient");
    let ambient = |name: &str| match name {
        "HOME" => Some(home.to_owned()),
        name => ambient.get(name).and_then(Value::as_str).map(str::to_owned),
    };
    let mut stored = object(case, "env");
    for (name, value) in case.get("credential").map(|credential| object(credential, "env")).unwrap_or_default() {
        stored.insert(name, value);
    }
    for (_, value) in stored.iter_mut() {
        *value = Value::from(value.as_str().unwrap_or_default().replace("{HOME}", home));
    }
    ProviderEnv::of(text(case.get("model").expect("model"), "provider"), Some(&stored), &ambient)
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
    let stored_key = case.get("credential").map(|credential| text(credential, "key").to_owned());
    SimpleStreamOptions {
        api_key: string("apiKey").or(stored_key),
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
        env: settings(case, "/nobody"),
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

/// The address without the machine: the AWS SDK sent its requests to the generator's own server.
fn path_of(url: &str) -> &str {
    url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|at| &rest[at..])).unwrap_or(url)
}

/// What lets a request through and is asked for when it is sent: a token of Google Cloud.
fn is_token(name: &str) -> bool {
    name == "authorization" || name == "x-goog-user-project"
}

/// Google's own library asked for these tokens, with these files.
fn check_tokens(case: &Value, name: &str) {
    let home = tempfile::tempdir().unwrap();
    for (path, content) in object(case, "files").iter() {
        let path = home.path().join(&**path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, aiden_json::to_string(content)).unwrap();
    }
    let env = settings(case, &home.path().display().to_string());
    let list = |key: &str| case.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let (expected, replies) = (list("tokenRequests"), list("tokenReplies"));
    let sent = std::cell::Cell::new(0);
    let headers = google_credentials::headers(&env, 1_767_225_600_000.0, &|request| {
        let (index, recorded) = (sent.get(), &expected[sent.get()]);
        sent.set(index + 1);
        assert_eq!((request.method, request.url), (text(recorded, "method"), text(recorded, "url")), "{name}");
        assert_eq!(request.body, Some(text(recorded, "body")), "{name}");
        let headers = request.headers.iter().filter(|(name, _)| name != "content-type");
        let headers: Object = headers.map(|(name, value)| (name.clone(), Value::from(value.as_str()))).collect();
        assert_eq!(headers, object(recorded, "headers"), "{name}");
        Ok(CredentialReply { status: 200, body: aiden_json::to_string(&replies[index]) })
    });
    assert_eq!(sent.get(), expected.len(), "{name}: requests for a token");
    let recorded = object(case.get("request").expect("request"), "headers");
    let recorded = recorded.iter().filter(|(name, _)| is_token(name));
    let recorded: Vec<_> =
        recorded.map(|(name, value)| (name.to_string(), value.as_str().unwrap().to_owned())).collect();
    assert_eq!(headers, Ok(recorded), "{name}");
}

/// What signs a request changes with the time and the port, so a recorded signature names only the
/// key, the region and the service. The request before it is signed has none of its headers.
fn unsigned(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let signs = |name: &str| name == "authorization" || name.starts_with("x-amz-");
    let signed = headers.iter().any(|(_, value)| value.starts_with("AWS4-HMAC-SHA256"));
    headers.into_iter().filter(|(name, _)| !(signed && signs(name))).collect()
}

/// What this app says instead of the SDK, which only says that such an answer is not JSON or has no
/// name (`bedrock-http-…`). Everything else is as recorded.
const CLEARER_ERRORS: [(&str, &str); 2] =
    [("bedrock-http-403-gateway", "403: <html>Blocked</html>"), ("bedrock-http-400-empty", "400: Bad Request")];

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
    let mut expected = case.get("events").and_then(Value::as_array).expect("events").to_vec();
    if let Some((_, error)) = CLEARER_ERRORS.iter().find(|(case, _)| *case == name) {
        let said = expected.last_mut().and_then(|event| event.as_object_mut()?.get_mut("error")?.as_object_mut());
        said.expect("an error event").insert("errorMessage", Value::from(*error));
    }
    let Some(request) = case.get("request") else {
        // Pi reports this on the stream; here the request is refused before there is one.
        let error = expected.last().and_then(|event| event.get("error")).expect("an error event");
        assert_eq!(prepared.err().as_deref(), Some(text(error, "errorMessage")), "{name}");
        return;
    };
    let (built, mut parser) = prepared.expect("the request builds");
    let url = text(request, "url");
    assert_eq!(if url.starts_with('/') { path_of(&built.url) } else { &built.url }, url, "{name}: url");
    assert_same_json(&built.body, text(request, "body"), &format!("{name}: body"));
    let mut actual_headers = built.headers.clone();
    actual_headers.sort();
    let mut expected_headers = unsigned(headers(request));
    if case.get("tokenRequests").is_some() {
        check_tokens(case, name);
        assert!(parser.authorizer().is_some(), "{name}: the request asks for a token");
        expected_headers.retain(|(name, _)| !is_token(name));
    }
    pretty_assertions::assert_eq!(without_product(actual_headers), expected_headers, "{name}: headers");

    let response = case.get("response").expect("response");
    let status = response.get("status").and_then(Value::as_f64).expect("status") as u16;
    let chunks: Vec<Vec<u8>> = response
        .get("chunksBase64")
        .and_then(Value::as_array)
        .expect("chunks")
        .iter()
        .map(|chunk| base64::engine::general_purpose::STANDARD.decode(chunk.as_str().expect("text")).expect("base64"))
        .collect();
    let head = object(response, "headers");
    let head: Vec<(String, String)> =
        head.iter().map(|(name, value)| (name.to_string(), value.as_str().unwrap_or_default().to_owned())).collect();
    parser.response_head(status, &head);
    let events = if (200..300).contains(&status) {
        api::run_body(parser.as_mut() as &mut dyn ProtocolStream, chunks.iter().map(Vec::as_slice), &|| false)
    } else {
        let body = String::from_utf8(chunks.concat()).expect("the error body is text");
        vec![api::run_failure(parser.as_mut(), &RequestFailure::Http { status, body }, false)]
    };
    let actual: Vec<Value> = events.iter().map(AssistantMessageEvent::to_json).collect();
    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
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
    azure_text => "azure-text",
    azure_own_endpoint => "azure-own-endpoint",
    azure_proxy_endpoint => "azure-proxy-endpoint",
    azure_reasoning => "azure-reasoning",
    azure_no_off => "azure-no-off",
    azure_http_401 => "azure-http-401",
    azure_http_404 => "azure-http-404",
    azure_failed => "azure-failed",
    azure_cut_off => "azure-cut-off",
    azure_no_endpoint => "azure-no-endpoint",
    azure_bad_endpoint => "azure-bad-endpoint",
    azure_no_key => "azure-no-key",
    azure_chat => "azure-chat",
    azure_chat_no_endpoint => "azure-chat-no-endpoint",
    vertex_api_key => "vertex-api-key",
    vertex_person => "vertex-person",
    vertex_service_account => "vertex-service-account",
    vertex_impersonated => "vertex-impersonated",
    vertex_own_address => "vertex-own-address",
    vertex_own_address_and_version => "vertex-own-address-and-version",
    vertex_blocked => "vertex-blocked",
    vertex_cut_off => "vertex-cut-off",
    vertex_http_403 => "vertex-http-403",
    vertex_no_project => "vertex-no-project",
    vertex_no_location => "vertex-no-location",
    cloudflare_gateway_openai => "cloudflare-gateway-openai",
    cloudflare_gateway_anthropic => "cloudflare-gateway-anthropic",
    cloudflare_gateway_compat => "cloudflare-gateway-compat",
    cloudflare_workers => "cloudflare-workers",
    bedrock_text => "bedrock-text",
    bedrock_long_cache => "bedrock-long-cache",
    bedrock_no_cache => "bedrock-no-cache",
    bedrock_history => "bedrock-history",
    bedrock_foreign_history => "bedrock-foreign-history",
    bedrock_adaptive_xhigh => "bedrock-adaptive-xhigh",
    bedrock_adaptive_low => "bedrock-adaptive-low",
    bedrock_budget => "bedrock-budget",
    bedrock_budget_small => "bedrock-budget-small",
    bedrock_nova => "bedrock-nova",
    bedrock_kimi_off => "bedrock-kimi-off",
    bedrock_kimi_high => "bedrock-kimi-high",
    bedrock_kimi_replay => "bedrock-kimi-replay",
    bedrock_gpt_redacted => "bedrock-gpt-redacted",
    bedrock_gpt_oss => "bedrock-gpt-oss",
    bedrock_govcloud => "bedrock-govcloud",
    bedrock_application_profile => "bedrock-application-profile",
    bedrock_headers => "bedrock-headers",
    bedrock_keys => "bedrock-keys",
    bedrock_stored_token => "bedrock-stored-token",
    bedrock_skip_auth => "bedrock-skip-auth",
    bedrock_unstopped_blocks => "bedrock-unstopped-blocks",
    bedrock_stopped => "bedrock-stopped",
    bedrock_cut_off => "bedrock-cut-off",
    bedrock_truncated_frame => "bedrock-truncated-frame",
    bedrock_user_start => "bedrock-user-start",
    bedrock_unknown_event => "bedrock-unknown-event",
    bedrock_throttled_midway => "bedrock-throttled-midway",
    bedrock_stream_error_midway => "bedrock-stream-error-midway",
    bedrock_unknown_exception => "bedrock-unknown-exception",
    bedrock_unmodeled_error => "bedrock-unmodeled-error",
    bedrock_http_400 => "bedrock-http-400",
    bedrock_http_403_type_in_body => "bedrock-http-403-type-in-body",
    bedrock_http_403_gateway => "bedrock-http-403-gateway",
    bedrock_http_404_unmodeled => "bedrock-http-404-unmodeled",
    bedrock_http_400_empty => "bedrock-http-400-empty",
    bedrock_http_400_retention => "bedrock-http-400-retention",
}

#[test]
fn every_recorded_cloud_case_has_a_test() {
    let fixture = fixture();
    let recorded: Vec<&str> = cases(&fixture).iter().map(|case| text(case, "name")).collect();
    assert_eq!(recorded, CASES);
    assert_eq!(fixture.get("piAi").and_then(Value::as_str), Some(aiden_pi_ai::PI_AI_VERSION));
}

#[test]
fn a_bedrock_request_goes_to_the_region_that_was_chosen() {
    let fixture = fixture();
    let targets = fixture.get("targets").and_then(Value::as_array).expect("targets");
    assert_eq!(targets.len(), 16);
    for case in targets {
        let name = text(case, "name");
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config");
        std::fs::write(&config, text(case, "config")).unwrap();
        let ambient = object(case, "ambient");
        let env = ProviderEnv::of("amazon-bedrock", Some(&object(case, "env")), &|name| match name {
            "HOME" => Some(home.path().display().to_string()),
            "AWS_CONFIG_FILE" => Some(config.display().to_string()),
            name => ambient.get(name).and_then(Value::as_str).map(str::to_owned),
        });
        let model: Model = aiden_json::from_value_ref(case.get("model").expect("model")).expect("model");
        let found = api::bedrock_converse_stream::target(&model, &env);
        match case.get("error").and_then(Value::as_str) {
            Some(error) => assert_eq!(found.err().as_deref(), Some(error), "{name}"),
            None => {
                let found = found.expect(name);
                assert_eq!(
                    (&*found.region, &*found.endpoint),
                    (text(case, "region"), text(case, "endpoint")),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn a_signature_is_the_one_of_the_aws_signer() {
    let fixture = fixture();
    let signatures = fixture.get("signatures").and_then(Value::as_array).expect("signatures");
    assert_eq!(signatures.len(), 3);
    for case in signatures {
        let record = |key: &str| -> Vec<(String, String)> {
            let record = object(case, key);
            record.iter().map(|(name, value)| (name.to_string(), value.as_str().unwrap().to_owned())).collect()
        };
        let headers = record("headers");
        let sent: Vec<_> = headers.iter().filter(|(name, _)| name != "host").cloned().collect();
        let session = case.get("sessionToken").and_then(Value::as_str);
        let credentials = Credentials::new("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", session);
        let added = sign(
            &Unsigned {
                method: "POST",
                host: "bedrock-runtime.eu-west-1.amazonaws.com",
                path: text(case, "path"),
                headers: &sent,
                body: text(case, "body"),
            },
            &credentials,
            &Scope { region: "eu-west-1", service: "bedrock", now_ms: 1_767_225_600_000.0 },
        );
        let mut actual = [headers, added].concat();
        let mut expected = record("signed");
        actual.sort();
        expected.sort();
        pretty_assertions::assert_eq!(actual, expected);
    }
}

#[test]
fn every_kind_of_header_of_an_event_stream_is_passed_over() {
    let fixture = fixture();
    let bytes = text(fixture.get("eventStreams").expect("eventStreams"), "everyHeaderType");
    let mut decoder = EventStreamDecoder::default();
    decoder.push(&base64::engine::general_purpose::STANDARD.decode(bytes).unwrap());
    let message = decoder.next_message().unwrap().expect("a message");
    assert_eq!((message.header(":event-type"), message.header(":message-type")), ("last", "event"));
    assert_eq!(message.payload, b"{}");
}
