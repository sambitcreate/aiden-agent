//! port-of: main/services/opencode-session-attribution.test.ts
//!
//! The Rust function changes the request's own copy of the model in place; `attributed` is that
//! copy, so "never mutates the catalog model" is asserted on what the native catalog hands out.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_pi_ai::transport::{self, Client};
use aiden_pi_ai::{
    AbortHandle, Context, EventStream, Message, MessageContent, Model, ModelCost, SimpleStreamOptions, UserMessage,
};
use aiden_provider_prefs::types::Provider;
use aiden_providers::catalog::conservative_runtime_limits;
use aiden_providers::generation_runtime::{OPENCODE_SESSION_HEADER, with_opencode_session_attribution};
use aiden_providers::runtime::*;
use aiden_testkit::FakeClock;

const GATEWAY: &str = "https://opencode.ai/zen/go/v1";
const NOW: i64 = 1_767_225_600_000;

fn model() -> Model {
    Model {
        id: "glm-5.3-flash".to_owned(),
        name: "GLM-5.3-Flash".to_owned(),
        api: "openai-completions".to_owned(),
        provider: "opencode-go".to_owned(),
        base_url: GATEWAY.to_owned(),
        reasoning: false,
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 1_000_000.0,
        max_tokens: 131_072.0,
        ..Model::default()
    }
}

fn at(provider: &str, base_url: &str) -> Model {
    Model { provider: provider.to_owned(), base_url: base_url.to_owned(), ..model() }
}

fn with_header(name: &str, value: &str) -> Model {
    let mut headers = Object::new();
    headers.insert(name, Value::from(value));
    Model { headers: Some(headers), ..model() }
}

fn attributed(mut model: Model, conversation: Option<&str>) -> Model {
    with_opencode_session_attribution(&mut model, conversation);
    model
}

fn header<'a>(model: &'a Model, name: &str) -> Option<&'a str> {
    model.headers.as_ref()?.get(name)?.as_str()
}

fn session(model: &Model) -> Option<&str> {
    header(model, OPENCODE_SESSION_HEADER)
}

/// ts: withOpenCodeSessionAttribution adds the session header for opencode-go
#[test]
fn with_opencode_session_attribution_adds_the_session_header_for_opencode_go() {
    assert_eq!(session(&attributed(model(), Some("chat-123"))), Some("chat-123"));
}

/// ts: withOpenCodeSessionAttribution never mutates the catalog model
#[test]
fn with_opencode_session_attribution_never_mutates_the_catalog_model() {
    let deps = native_dependencies();
    let runtime = resolve_model_runtime_with(&deps, "opencode-go", "glm-5.3-flash", None, Some("chat-123")).unwrap();
    assert_eq!(session(&runtime.model), Some("chat-123"));
    let catalog = (deps.native_get_model)("opencode-go", "glm-5.3-flash").unwrap();
    assert_eq!(catalog.headers, None);
}

/// ts: withOpenCodeSessionAttribution preserves existing model headers
#[test]
fn with_opencode_session_attribution_preserves_existing_model_headers() {
    let model = attributed(with_header("X-Custom", "keep"), Some("chat-123"));
    assert_eq!(session(&model), Some("chat-123"));
    assert_eq!(header(&model, "X-Custom"), Some("keep"));
}

/// ts: withOpenCodeSessionAttribution replaces a case-variant of the header
#[test]
fn with_opencode_session_attribution_replaces_a_case_variant_of_the_header() {
    let model = attributed(with_header("X-OPENCODE-SESSION", "caller"), Some("chat-123"));
    assert_eq!(header(&model, "X-OPENCODE-SESSION"), None);
    assert_eq!(session(&model), Some("chat-123"));
}

/// ts: withOpenCodeSessionAttribution covers opencode, opencode-zen, and host matches
#[test]
fn with_opencode_session_attribution_covers_opencode_opencode_zen_and_host_matches() {
    for provider in ["opencode", "opencode-zen", "custom:connection"] {
        assert_eq!(session(&attributed(at(provider, GATEWAY), Some("chat-1"))), Some("chat-1"), "{provider}");
    }
    // The named providers need no matching host.
    assert_eq!(session(&attributed(at("opencode", "http://127.0.0.1:1/v1"), Some("chat-1"))), Some("chat-1"));
}

/// ts: withOpenCodeSessionAttribution leaves unrelated providers untouched
#[test]
fn with_opencode_session_attribution_leaves_unrelated_providers_untouched() {
    let concentrate = at("concentrate", "https://api.concentrate.ai/v1");
    assert_eq!(attributed(concentrate.clone(), Some("chat-1")), concentrate);
}

/// ts: withOpenCodeSessionAttribution requires a non-empty conversation id
#[test]
fn with_opencode_session_attribution_requires_a_non_empty_conversation_id() {
    for conversation in [None, Some(""), Some("   ")] {
        assert_eq!(attributed(model(), conversation), model(), "{conversation:?}");
    }
}

/// ts: withOpenCodeSessionAttribution ignores malformed or foreign base urls
#[test]
fn with_opencode_session_attribution_ignores_malformed_or_foreign_base_urls() {
    for base_url in ["", "https://evil-opencode.ai.example.com/v1", "not a url"] {
        assert_eq!(attributed(at("custom", base_url), Some("chat-1")).headers, None, "{base_url:?}");
    }
}

/// ts: openCodeSessionHeaders is undefined for non-targets and blank ids
#[test]
fn opencode_session_headers_is_undefined_for_non_targets_and_blank_ids() {
    let headers = |provider: &str, id: &str| attributed(at(provider, ""), Some(id)).headers;
    let mut only = Object::new();
    only.insert(OPENCODE_SESSION_HEADER, Value::from("chat-1"));
    assert_eq!(headers("opencode-go", "chat-1"), Some(only));
    assert_eq!(headers("opencode-go", " "), None);
    assert_eq!(headers("concentrate", "chat-1"), None);
    assert_eq!(headers("", "chat-1"), None);
}

/// ts: openCodeSessionHeaders rejects ids that are not bounded tokens
#[test]
fn opencode_session_headers_rejects_ids_that_are_not_bounded_tokens() {
    // Header-injection safety: ids flow from renderer-adjacent inputs.
    let long = "x".repeat(129);
    for id in ["a\rb", "a\nb", "chat bad", long.as_str()] {
        assert_eq!(attributed(model(), Some(id)).headers, None, "{id:?}");
    }
    // UUIDs, chat ids, and request ids stay valid.
    for id in ["12375712-3dab-45dc-a97a-02b6bb36ac48", "req-1.a_b:c"] {
        assert_eq!(session(&attributed(model(), Some(id))), Some(id));
    }
}

/// A stream that ends at once.
fn ended() -> EventStream {
    let (_, receiver) = mpsc::channel();
    EventStream::new(receiver, AbortHandle::new())
}

fn unused_stream() -> Arc<StreamSimple> {
    Arc::new(|_: &Model, _: &Context, _: &RuntimeStreamOptions| Ok(ended()))
}

fn models() -> Arc<RuntimeModels> {
    Arc::new(RuntimeModels::streaming(unused_stream()))
}

fn gateway_provider(id: &str, label: &str) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: GATEWAY.to_owned(),
        models: vec![model().id],
        ..Provider::default()
    }
}

fn native_dependencies() -> ModelRuntimeDependencies {
    let native = Provider { needs_key: true, ..gateway_provider("opencode-go", "OpenCode Zen") };
    let custom = gateway_provider("custom:connection", "Custom");
    ModelRuntimeDependencies {
        get_provider: Box::new(move |id| Ok((id == custom.id).then(|| custom.clone()))),
        get_api_key: Box::new(|_| Ok(None)),
        resolve_runtime_limits: Box::new(|_, _| Ok(conservative_runtime_limits())),
        codex_models: models(),
        codex_prepare_runtime_model: Box::new(|_, _| Ok(model())),
        codex_stream_simple: unused_stream(),
        native_models: models(),
        native_get_provider: Box::new(move |id| (id == native.id).then(|| native.clone())),
        native_get_model: Box::new(|_, id| Some(model()).filter(|model| model.id == id)),
        native_stream_simple: unused_stream(),
        stable_heads: Arc::default(),
    }
}

/// ts: withPinnedBotProviderAuth preserves the session header on the dispatched model
#[test]
fn with_pinned_bot_provider_auth_preserves_the_session_header_on_the_dispatched_model() {
    let runtime =
        resolve_model_runtime_with(&native_dependencies(), "opencode-go", "glm-5.3-flash", None, Some("chat-bot"))
            .unwrap();
    let request_model = runtime.model.clone();
    let captured: Arc<Mutex<Vec<Model>>> = Arc::default();
    let sink = Arc::clone(&captured);
    let stream: Arc<StreamSimple> = Arc::new(move |model: &Model, _: &Context, _: &RuntimeStreamOptions| {
        sink.lock().unwrap().push(model.clone());
        Ok(ended())
    });
    let auth = AuthResult { api_key: Some("key".to_owned()), headers: None, base_url: None, env: None };
    let pinned = with_pinned_bot_provider_auth(runtime, auth, stream, None);
    (pinned.streams)(&request_model, &Context::default(), &RuntimeStreamOptions::default()).unwrap().result();
    let captured = captured.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(session(&captured[0]), Some("chat-bot"));
}

/// A loopback server that answers every request with a 400 and reports its headers.
fn rejecting_server() -> (String, mpsc::Receiver<HashMap<String, String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (sender, received) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok((mut socket, _)) = listener.accept() {
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut headers = HashMap::new();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                let Some((name, value)) = line.trim_end().split_once(':') else { break };
                headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            }
            let length = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = r#"{"error":{"message":"unused"}}"#;
            write!(
                socket,
                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            if sender.send(headers).is_err() {
                return;
            }
        }
    });
    (base_url, received)
}

/// ts: the attributed model's header reaches the outgoing HTTP request
#[test]
fn the_attributed_models_header_reaches_the_outgoing_http_request() {
    let context = Context {
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("hi".to_owned()),
            timestamp: NOW as f64,
        })],
        ..Context::default()
    };
    let options = SimpleStreamOptions { api_key: Some("test-key".to_owned()), ..SimpleStreamOptions::default() };
    // OpenCode Go models ship on three transports; each must merge the model's headers.
    for api in ["openai-completions", "openai-responses", "anthropic-messages"] {
        let (base_url, received) = rejecting_server();
        for (provider, expected) in [("opencode-go", Some("chat-wire")), ("concentrate", None)] {
            let model = Model { api: api.to_owned(), ..at(provider, &base_url) };
            let model = attributed(model, Some("chat-wire"));
            let client = Client::new(Arc::new(FakeClock::new(NOW)));
            transport::stream_simple(&client, &model, &context, &options, AbortHandle::new()).unwrap().result();
            let headers = received.recv_timeout(Duration::from_secs(20)).unwrap();
            assert_eq!(headers.get(OPENCODE_SESSION_HEADER).map(String::as_str), expected, "{api} {provider}");
            while received.try_recv().is_ok() {}
        }
    }
}

/// ts: resolveModelRuntimeWith attaches attribution on the native path
#[test]
fn resolve_model_runtime_with_attaches_attribution_on_the_native_path() {
    let runtime =
        resolve_model_runtime_with(&native_dependencies(), "opencode-go", "glm-5.3-flash", None, Some("chat-abc"))
            .unwrap();
    assert_eq!(session(&runtime.model), Some("chat-abc"));
}

/// ts: resolveModelRuntimeWith skips attribution without a conversation id
#[test]
fn resolve_model_runtime_with_skips_attribution_without_a_conversation_id() {
    let runtime =
        resolve_model_runtime_with(&native_dependencies(), "opencode-go", "glm-5.3-flash", None, None).unwrap();
    assert_eq!(runtime.model.headers, None);
}

/// ts: resolveModelRuntimeWith attaches attribution for custom OpenCode endpoints
#[test]
fn resolve_model_runtime_with_attaches_attribution_for_custom_opencode_endpoints() {
    let runtime = resolve_model_runtime_with(
        &native_dependencies(),
        "custom:connection",
        "glm-5.3-flash",
        None,
        Some("chat-custom"),
    )
    .unwrap();
    assert_eq!(session(&runtime.model), Some("chat-custom"));
}
