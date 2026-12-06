//! port-of: main/services/model-runtime-core.test.ts
//!
//! Two TS cases also assert Pi's own default (an Anthropic request opens a message thread) before
//! asserting that Aiden's runtime does not. The Rust Anthropic transport does not implement
//! message threads at all (see `aiden_pi_ai::api::anthropic_messages`), so that Pi-default half
//! has nothing to observe; Aiden's half (no `thread`, no `message-threads` beta, whole transcript)
//! is asserted on the request the transport builds. Request bodies are captured from
//! `build_request` / `prepare_with_payload`, the exact bytes the transport sends, so nothing
//! reaches the network.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use aiden_json::{Object, Value};
use aiden_pi_ai::api::{anthropic_messages, openai_completions};
use aiden_pi_ai::catalog::builtin_model;
use aiden_pi_ai::{
    AbortHandle, Context, EventStream, Message, MessageContent, Model, ModelCost, SimpleStreamOptions, UserMessage,
};
use aiden_provider_prefs::types::Provider;
use aiden_providers::catalog::{RuntimeModelLimits, conservative_runtime_limits};
use aiden_providers::generation_runtime::resolve_generation_thinking_level;
use aiden_providers::pi_metadata::pi_levels_for_model;
use aiden_providers::runtime::*;

use crate::support::json;

/// One deferred request operation (`fetchDeferred` / `cancelDeferred`) over a saved handle.
type DeferredOperation<'a> = Box<dyn Fn(&Model, &RuntimeStreamOptions) -> Result<(), String> + 'a>;

fn object(text: &str) -> Object {
    json(text).as_object().cloned().unwrap_or_default()
}

fn codex_model() -> Model {
    Model {
        id: "gpt-5.4".to_owned(),
        name: "GPT-5.4".to_owned(),
        api: "openai-codex-responses".to_owned(),
        provider: "openai-codex".to_owned(),
        base_url: "https://chatgpt.com/backend-api".to_owned(),
        reasoning: true,
        input: vec!["text".to_owned(), "image".to_owned()],
        cost: ModelCost::default(),
        context_window: 272_000.0,
        max_tokens: 128_000.0,
        ..Model::default()
    }
}

fn google_model() -> Model {
    Model {
        id: "gemini-2.5-pro".to_owned(),
        name: "Gemini 2.5 Pro".to_owned(),
        api: "google-generative-ai".to_owned(),
        provider: "google".to_owned(),
        base_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
        reasoning: true,
        input: vec!["text".to_owned(), "image".to_owned()],
        cost: ModelCost::default(),
        context_window: 1_048_576.0,
        max_tokens: 65_536.0,
        ..Model::default()
    }
}

fn provider(id: &str, kind: &str, label: &str, base_url: &str, models: &[&str], needs_key: bool) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: kind.to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        needs_key,
        ..Provider::default()
    }
}

/// A stream that ends at once (`stream.end(...)`).
fn ended() -> EventStream {
    let (_, receiver) = mpsc::channel();
    EventStream::new(receiver, AbortHandle::new())
}

/// `(() => { throw new Error("not called"); })`.
fn not_called() -> Arc<StreamSimple> {
    Arc::new(|_model: &Model, _context: &Context, _options: &RuntimeStreamOptions| panic!("not called"))
}

fn provider_streams() -> Arc<RuntimeModels> {
    Arc::new(RuntimeModels::streaming(not_called()))
}

struct Fixture {
    provider: Option<Provider>,
    key: Option<String>,
    limits: RuntimeModelLimits,
    native: Option<(Provider, Model)>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self { provider: None, key: None, limits: conservative_runtime_limits(), native: None }
    }
}

fn dependencies(fixture: Fixture) -> ModelRuntimeDependencies {
    let provider = fixture.provider;
    let key = fixture.key;
    let limits = fixture.limits;
    let native = fixture.native;
    let native_for_provider = native.clone();
    ModelRuntimeDependencies {
        get_provider: Box::new(move |_| Ok(provider.clone())),
        get_api_key: Box::new(move |_| Ok(key.clone())),
        resolve_runtime_limits: Box::new(move |_, _| Ok(limits.clone())),
        codex_models: provider_streams(),
        codex_prepare_runtime_model: Box::new(|_, _| Ok(codex_model())),
        codex_stream_simple: not_called(),
        native_models: provider_streams(),
        native_get_provider: Box::new(move |id| {
            native_for_provider.as_ref().map(|(p, _)| p.clone()).filter(|p| p.id == id)
        }),
        native_get_model: Box::new(move |id, model| {
            native.as_ref().and_then(|(p, m)| (p.id == id && m.id == model).then(|| m.clone()))
        }),
        native_stream_simple: not_called(),
        stable_heads: Arc::default(),
    }
}

fn recording(routed: Arc<Mutex<Vec<Model>>>) -> Arc<StreamSimple> {
    Arc::new(move |model: &Model, _context: &Context, _options: &RuntimeStreamOptions| {
        routed.lock().unwrap().push(model.clone());
        Ok(ended())
    })
}

/// ts: routes Codex through Pi without consulting API-key providers
#[test]
fn routes_codex_through_pi_without_consulting_api_key_providers() {
    let legacy_reads = Arc::new(AtomicUsize::new(0));
    let reads = Arc::clone(&legacy_reads);
    let reads_key = Arc::clone(&legacy_reads);
    let mut deps = dependencies(Fixture::default());
    deps.get_provider = Box::new(move |_| {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    });
    deps.get_api_key = Box::new(move |_| {
        reads_key.fetch_add(1, Ordering::SeqCst);
        Ok(Some("must-not-be-read".to_owned()))
    });
    let received_signal = Arc::new(Mutex::new(None::<Arc<AtomicBool>>));
    let sink = Arc::clone(&received_signal);
    deps.codex_prepare_runtime_model = Box::new(move |model_id, signal| {
        assert_eq!(model_id, "gpt-5.4");
        *sink.lock().unwrap() = signal;
        Ok(codex_model())
    });
    let controller = Arc::new(AtomicBool::new(false));
    let runtime =
        resolve_model_runtime_with(&deps, "openai-codex", "gpt-5.4", Some(Arc::clone(&controller)), None).unwrap();
    assert_eq!(legacy_reads.load(Ordering::SeqCst), 0);
    assert!(Arc::ptr_eq(received_signal.lock().unwrap().as_ref().unwrap(), &controller));
    assert_eq!(runtime.model, codex_model());
    assert!(Arc::ptr_eq(&runtime.models, &deps.codex_models));
    assert!(Arc::ptr_eq(&runtime.streams, &deps.codex_stream_simple));
    assert_eq!(runtime.api_key, None);
    assert_eq!(runtime.headers, None);
    assert_eq!(runtime.provider.label, "ChatGPT / Codex");
}

/// ts: keeps the legacy API-key runtime contract unchanged
#[test]
fn keeps_the_legacy_api_key_runtime_contract_unchanged() {
    let configured = provider(
        "custom-openai",
        "openai",
        "Custom OpenAI",
        "https://models.example.test/v1",
        &["example-model"],
        true,
    );
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("  saved-key  ".to_owned()),
        ..Fixture::default()
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, "example-model", None, None).unwrap();
    assert_eq!(runtime.provider, configured);
    assert_eq!(runtime.model.api, "openai-completions");
    assert_eq!(runtime.model.base_url, configured.base_url);
    assert_eq!(runtime.api_key.as_deref(), Some("saved-key"));
    assert_eq!(runtime.headers, None);
    assert_eq!((runtime.models.get_model)(&configured.id, "example-model"), Some(runtime.model.clone()));
}

/// ts: preserves Anthropic adaptive-thinking metadata in the request model
#[test]
fn preserves_anthropic_adaptive_thinking_metadata_in_the_request_model() {
    let configured =
        provider("anthropic", "anthropic", "Anthropic", "https://api.anthropic.com/v1", &["claude-opus-4-8"], true);
    let limits = RuntimeModelLimits {
        context_window: 200_000.0,
        max_tokens: 128_000.0,
        reasoning: true,
        input: vec!["text", "image"],
        sampling_params_by_thinking_level: None,
        thinking_level_map: Some(json(r#"{"xhigh":"xhigh","max":"max"}"#)),
        force_adaptive_thinking: Some(true),
    };
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("saved-key".to_owned()),
        limits,
        ..Fixture::default()
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, "claude-opus-4-8", None, None).unwrap();
    assert_eq!(runtime.model.thinking_level_map, Some(object(r#"{"xhigh":"xhigh","max":"max"}"#)));
    assert_eq!(runtime.model.api, "anthropic-messages");
    assert_eq!(runtime.model.compat_bool("forceAdaptiveThinking"), Some(true));
}

/// ts: routes every Pi built-in through its native model and transport
#[test]
fn routes_every_pi_builtin_through_its_native_model_and_transport() {
    let configured = Provider {
        is_preset: Some(true),
        ..provider(
            "google",
            "openai",
            "Google Gemini",
            "https://generativelanguage.googleapis.com/v1beta",
            &["gemini-2.5-pro"],
            true,
        )
    };
    let limit_reads = Arc::new(AtomicUsize::new(0));
    let reads = Arc::clone(&limit_reads);
    let mut deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("saved-key".to_owned()),
        native: Some((configured.clone(), google_model())),
        ..Fixture::default()
    });
    deps.resolve_runtime_limits = Box::new(move |_, _| {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(conservative_runtime_limits())
    });
    let routed = Arc::new(Mutex::new(Vec::new()));
    deps.native_stream_simple = recording(Arc::clone(&routed));
    let runtime = resolve_model_runtime_with(&deps, &configured.id, "gemini-2.5-pro", None, None).unwrap();
    assert_eq!(limit_reads.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.provider, configured);
    assert_eq!(runtime.model, google_model());
    assert!(Arc::ptr_eq(&runtime.models, &deps.native_models));
    // The runtime stream hands the request to Pi's native transport.
    (runtime.streams)(&runtime.model, &Context::default(), &RuntimeStreamOptions::default()).unwrap().result();
    assert_eq!(*routed.lock().unwrap(), vec![runtime.model.clone()]);
    assert_eq!(runtime.api_key, None);
    assert_eq!(runtime.model.api, "google-generative-ai");
    assert_eq!(runtime.model.provider, "google");
    assert_eq!(runtime.model.base_url, "https://generativelanguage.googleapis.com/v1beta");
    assert_eq!(runtime.model.context_window, 1_048_576.0);
    assert_eq!(runtime.model.max_tokens, 65_536.0);
    assert!(runtime.model.reasoning);
}

/// ts: routes non-special Pi providers without reading legacy endpoint configuration
#[test]
fn routes_non_special_pi_providers_without_reading_legacy_endpoint_configuration() {
    let configured = Provider {
        is_builtin: Some(true),
        ..provider("deepseek", "openai", "DeepSeek", "https://api.deepseek.com", &["deepseek-chat"], true)
    };
    let native = Model {
        id: "deepseek-chat".to_owned(),
        name: "DeepSeek-V3.2".to_owned(),
        api: "openai-completions".to_owned(),
        provider: "deepseek".to_owned(),
        base_url: "https://api.deepseek.com".to_owned(),
        context_window: 163_840.0,
        max_tokens: 8_192.0,
        ..Model::default()
    };
    let mut deps = dependencies(Fixture { native: Some((configured.clone(), native.clone())), ..Fixture::default() });
    let routed = Arc::new(Mutex::new(Vec::new()));
    deps.native_stream_simple = recording(Arc::clone(&routed));
    let legacy_reads = Arc::new(AtomicUsize::new(0));
    let reads = Arc::clone(&legacy_reads);
    let reads_key = Arc::clone(&legacy_reads);
    deps.get_provider = Box::new(move |_| {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    });
    deps.get_api_key = Box::new(move |_| {
        reads_key.fetch_add(1, Ordering::SeqCst);
        Ok(Some("legacy-key".to_owned()))
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, &native.id, None, None).unwrap();
    assert_eq!(legacy_reads.load(Ordering::SeqCst), 0);
    assert_eq!(runtime.provider, configured);
    assert_eq!(runtime.model, native);
    // The runtime stream hands the request to Pi's native transport.
    (runtime.streams)(&runtime.model, &Context::default(), &RuntimeStreamOptions::default()).unwrap().result();
    assert_eq!(*routed.lock().unwrap(), vec![runtime.model.clone()]);
    assert_eq!(runtime.api_key, None);
    assert_eq!(runtime.headers, None);
}

/// ts: pins resolved Bot auth without asking Models to resolve ambient authority again
#[test]
fn pins_resolved_bot_auth_without_asking_models_to_resolve_ambient_authority_again() {
    let configured = Provider {
        is_builtin: Some(true),
        ..provider("google", "openai", "Google Gemini", &google_model().base_url, &[&google_model().id], true)
    };
    let deps = dependencies(Fixture { native: Some((configured.clone(), google_model())), ..Fixture::default() });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, &google_model().id, None, None).unwrap();
    let captured: Arc<Mutex<Option<(Model, RuntimeStreamOptions)>>> = Arc::default();
    let sink = Arc::clone(&captured);
    let provider_stream: Arc<StreamSimple> = Arc::new(move |model, _context, options| {
        *sink.lock().unwrap() = Some((model.clone(), options.clone()));
        Ok(ended())
    });
    let fetch_sink = Arc::clone(&captured);
    let cancel_sink = Arc::clone(&captured);
    let pinned = with_pinned_bot_provider_auth(
        runtime,
        AuthResult {
            api_key: Some("pinned-key".to_owned()),
            headers: Some(object(r#"{"Authorization":"Pinned"}"#)),
            base_url: Some("https://pinned.example.test/v1".to_owned()),
            env: Some(object(r#"{"GOOGLE_APPLICATION_CREDENTIALS":"/pinned/adc.json"}"#)),
        },
        provider_stream,
        Some(PinnedDeferred {
            fetch_deferred: Some(Arc::new(move |model, _handle, options| {
                *fetch_sink.lock().unwrap() = Some((model.clone(), options.clone()));
                Ok(ended().result())
            })),
            cancel_deferred: Some(Arc::new(move |model, _handle, options| {
                *cancel_sink.lock().unwrap() = Some((model.clone(), options.clone()));
                Ok(())
            })),
        }),
    );

    (pinned.streams)(
        &google_model(),
        &Context::default(),
        &RuntimeStreamOptions {
            options: SimpleStreamOptions {
                api_key: Some("later-key".to_owned()),
                headers: vec![
                    ("Authorization".to_owned(), Some("Later".to_owned())),
                    ("X-Request".to_owned(), Some("kept".to_owned())),
                ],
                ..SimpleStreamOptions::default()
            },
            env: Some(object(r#"{"GOOGLE_APPLICATION_CREDENTIALS":"/later/adc.json"}"#)),
            ..RuntimeStreamOptions::default()
        },
    )
    .unwrap()
    .result();

    let (model, options) = captured.lock().unwrap().clone().unwrap();
    assert_eq!(model.base_url, "https://pinned.example.test/v1");
    assert_eq!(options.options.api_key.as_deref(), Some("pinned-key"));
    let mut headers = options.options.headers.clone();
    headers.sort();
    assert_eq!(
        headers,
        vec![
            ("Authorization".to_owned(), Some("Pinned".to_owned())),
            ("X-Request".to_owned(), Some("kept".to_owned())),
        ]
    );
    assert_eq!(
        options.env.as_ref().and_then(|env| env.get("GOOGLE_APPLICATION_CREDENTIALS")).and_then(Value::as_str),
        Some("/pinned/adc.json")
    );
    let handle =
        json(r#"{"provider":"google","modelId":"gemini-2.5-pro","api":"google-generative-ai","id":"saved-request"}"#);
    let fetch = pinned.models.fetch_deferred.clone().unwrap();
    let cancel = pinned.models.cancel_deferred.clone().unwrap();
    let operations: [DeferredOperation<'_>; 2] = [
        Box::new(|model, options| fetch(model, &handle, options).map(|_| ())),
        Box::new(|model, options| cancel(model, &handle, options)),
    ];
    for operation in &operations {
        *captured.lock().unwrap() = None;
        operation(
            &google_model(),
            &RuntimeStreamOptions {
                options: SimpleStreamOptions {
                    api_key: Some("ambient-new-key".to_owned()),
                    headers: vec![("Authorization".to_owned(), Some("Ambient".to_owned()))],
                    ..SimpleStreamOptions::default()
                },
                env: Some(object(r#"{"GOOGLE_APPLICATION_CREDENTIALS":"/ambient/other-profile.json"}"#)),
                ..RuntimeStreamOptions::default()
            },
        )
        .unwrap();
        let (model, options) = captured.lock().unwrap().clone().unwrap();
        assert_eq!(model.base_url, "https://pinned.example.test/v1");
        assert_eq!(options.options.api_key.as_deref(), Some("pinned-key"));
        let authorization: Vec<_> = options
            .options
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("Authorization"))
            .map(|(_, value)| value.as_deref())
            .collect();
        assert_eq!(authorization, vec![Some("Pinned")]);
        assert_eq!(
            options.env.as_ref().and_then(|env| env.get("GOOGLE_APPLICATION_CREDENTIALS")).and_then(Value::as_str),
            Some("/pinned/adc.json")
        );
        let different = Model { id: "different-model".to_owned(), ..google_model() };
        let error = operation(&different, &RuntimeStreamOptions::default()).unwrap_err();
        assert!(error.contains("another model"), "{error}");
    }
}

/// ts: a pinned Bot runtime places the stable-head breakpoint on the wire
#[test]
fn a_pinned_bot_runtime_places_the_stable_head_breakpoint_on_the_wire() {
    let native = aiden_pi_ai::catalog::pinned_models("anthropic")
        .into_iter()
        .next()
        .expect("the fixture uses one of Pi's own Anthropic model records");
    let configured = Provider {
        is_preset: Some(true),
        ..provider("anthropic", "anthropic", "Anthropic", &native.base_url, &[&native.id], true)
    };
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        native: Some((configured.clone(), native.clone())),
        ..Fixture::default()
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, &native.id, None, None).unwrap();
    // `anthropicMessagesApi().streamSimple`, stopped once the request is built (before network).
    let body: Arc<Mutex<Option<Value>>> = Arc::default();
    let sink = Arc::clone(&body);
    let anthropic_stream: Arc<StreamSimple> = Arc::new(move |model, context, options| {
        let (request, _) = aiden_pi_ai::transport::prepare_with_payload(
            model,
            context,
            &options.options,
            0.0,
            options.on_payload.as_deref(),
        )?;
        sink.lock().unwrap().get_or_insert(aiden_json::parse(&request.body).unwrap());
        Ok(ended())
    });
    let pinned = with_pinned_bot_provider_auth(
        runtime,
        AuthResult { api_key: Some("offline-pinned-fixture".to_owned()), ..AuthResult::default() },
        anthropic_stream,
        None,
    );
    let head = "You are the fixture Bot.";
    deps.stable_heads.lock().unwrap().remember("pinned-bot-chat", Some(head));
    let context = Context {
        system_prompt: Some(format!("{head}\n\n<volatile_memory>fixture</volatile_memory>")),
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("Synthetic pinned check".to_owned()),
            timestamp: 1.0,
        })],
        tools: Some(vec![aiden_pi_ai::Tool {
            name: "read_fixture".to_owned(),
            description: "Read a fixture.".to_owned(),
            parameters: json(r#"{"type":"object","properties":{}}"#),
            constrained_sampling: None,
        }]),
    };
    let options = RuntimeStreamOptions::from(SimpleStreamOptions {
        session_id: Some("pinned-bot-chat".to_owned()),
        ..SimpleStreamOptions::default()
    });
    (pinned.streams)(&pinned.model, &context, &options).unwrap().result();
    let body = body.lock().unwrap().clone().expect("Pi built a request");
    assert_eq!(
        aiden_generation_core::prompt_cache::anthropic_cache_breakpoints(&body),
        aiden_generation_core::prompt_cache::MAX_ANTHROPIC_CACHE_BREAKPOINTS
    );
    let system = body.get("system").and_then(Value::as_array).unwrap();
    assert_eq!(system[0].get("text").and_then(Value::as_str), Some(format!("{head}\n\n").as_str()));
}

/// ts: rejects models absent from Pi's native catalog
#[test]
fn rejects_models_absent_from_pis_native_catalog() {
    let configured = Provider {
        is_preset: Some(true),
        ..provider(
            "google",
            "openai",
            "Google Gemini",
            "https://generativelanguage.googleapis.com/v1beta",
            &["gemini-retired"],
            true,
        )
    };
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("saved-key".to_owned()),
        native: Some((configured.clone(), google_model())),
        ..Fixture::default()
    });
    let error = resolve_model_runtime_with(&deps, "google", "gemini-retired", None, None).unwrap_err();
    assert!(error.to_lowercase().contains("not available through pi's google gemini provider"), "{error}");
}

/// ts: keeps missing legacy API keys on the existing actionable error path
#[test]
fn keeps_missing_legacy_api_keys_on_the_existing_actionable_error_path() {
    let configured = provider(
        "custom-openai",
        "openai",
        "Custom OpenAI",
        "https://models.example.test/v1",
        &["example-model"],
        true,
    );
    let deps = dependencies(Fixture { provider: Some(configured.clone()), key: None, ..Fixture::default() });
    let error = resolve_model_runtime_with(&deps, &configured.id, "example-model", None, None).unwrap_err();
    assert!(error.contains("No API key set for Custom OpenAI"), "{error}");
}

/// ts: rejects stale legacy model selections before reading provider credentials
#[test]
fn rejects_stale_legacy_model_selections_before_reading_provider_credentials() {
    let configured = provider(
        "custom-openai",
        "openai",
        "Custom OpenAI",
        "https://models.example.test/v1",
        &["current-model"],
        true,
    );
    let key_reads = Arc::new(AtomicUsize::new(0));
    let reads = Arc::clone(&key_reads);
    let mut deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("saved-key".to_owned()),
        ..Fixture::default()
    });
    deps.get_api_key = Box::new(move |_| {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(Some("saved-key".to_owned()))
    });
    let error = resolve_model_runtime_with(&deps, &configured.id, "removed-model", None, None).unwrap_err();
    assert!(error.contains("no longer available for Custom OpenAI"), "{error}");
    assert_eq!(key_reads.load(Ordering::SeqCst), 0);
}

/// ts: Anthropic requests through a resolved runtime send the whole conversation, never a message thread
#[test]
fn anthropic_requests_through_a_resolved_runtime_send_the_whole_conversation_never_a_message_thread() {
    let native = builtin_model("anthropic", "claude-sonnet-4-5").expect("pinned Anthropic model");
    let configured = Provider {
        is_preset: Some(true),
        ..provider("anthropic", "anthropic", "Anthropic", &native.base_url, &[&native.id], true)
    };
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        native: Some((configured.clone(), native.clone())),
        ..Fixture::default()
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, &native.id, None, None).unwrap();
    let context = Context {
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("Synthetic thread check".to_owned()),
            timestamp: 1.0,
        })],
        ..Context::default()
    };
    let options = SimpleStreamOptions {
        api_key: Some("offline-fixture".to_owned()),
        session_id: Some("thread-check-aiden".to_owned()),
        ..SimpleStreamOptions::default()
    };
    let request = anthropic_messages::build_request(&runtime.model, &context, &options).unwrap();
    let body = aiden_json::parse(&request.body).unwrap();
    assert!(body.get("thread").is_none(), "the request must not open a message thread");
    assert!(!request.header("anthropic-beta").unwrap_or_default().contains("message-threads"));
    assert_eq!(body.get("messages").and_then(Value::as_array).map(Vec::len), Some(1));
}

/// ts: a custom Anthropic connection on api.anthropic.com never opens a message thread
#[test]
fn a_custom_anthropic_connection_on_api_anthropic_com_never_opens_a_message_thread() {
    let configured = provider(
        "custom:anthropic-direct",
        "anthropic",
        "Anthropic direct",
        "https://api.anthropic.com",
        &["claude-sonnet-4-5"],
        true,
    );
    let deps = dependencies(Fixture {
        provider: Some(configured.clone()),
        key: Some("saved-key".to_owned()),
        ..Fixture::default()
    });
    let runtime = resolve_model_runtime_with(&deps, &configured.id, "claude-sonnet-4-5", None, None).unwrap();
    let context = Context {
        messages: vec![Message::User(UserMessage {
            content: MessageContent::Text("Synthetic thread check".to_owned()),
            timestamp: 1.0,
        })],
        ..Context::default()
    };
    let options = SimpleStreamOptions {
        api_key: Some("offline-fixture".to_owned()),
        session_id: Some("custom-thread-check-aiden".to_owned()),
        ..SimpleStreamOptions::default()
    };
    let request = anthropic_messages::build_request(&runtime.model, &context, &options).unwrap();
    let body = aiden_json::parse(&request.body).unwrap();
    assert!(body.get("thread").is_none());
    assert!(!request.header("anthropic-beta").unwrap_or_default().contains("message-threads"));
}

/// ts: custom effort presets serialize explicit thinking controls through the real Pi transport
#[test]
fn custom_effort_presets_serialize_explicit_thinking_controls_through_the_real_pi_transport() {
    let cases = [
        ("glm", "off", Some(("chat_template_kwargs", r#"{"enable_thinking":false}"#, None))),
        ("glm", "low", Some(("chat_template_kwargs", r#"{"enable_thinking":true,"reasoning_effort":"low"}"#, None))),
        ("glm", "high", Some(("chat_template_kwargs", r#"{"enable_thinking":true,"reasoning_effort":"high"}"#, None))),
        ("glm", "max", Some(("chat_template_kwargs", r#"{"enable_thinking":true,"reasoning_effort":"max"}"#, None))),
        ("openai", "off", Some(("reasoning_effort", "none", None))),
        ("openai", "low", Some(("reasoning_effort", "low", None))),
        ("openai", "medium", Some(("reasoning_effort", "medium", None))),
        ("openai", "high", Some(("reasoning_effort", "high", None))),
        ("openai", "xhigh", Some(("reasoning_effort", "xhigh", Some(r#"["off","xhigh","max"]"#)))),
        ("openai", "max", Some(("reasoning_effort", "max", Some(r#"["off","xhigh","max"]"#)))),
        (
            "glm",
            "medium",
            Some((
                "chat_template_kwargs",
                r#"{"enable_thinking":true,"reasoning_effort":"medium"}"#,
                Some(r#"["medium","xhigh"]"#),
            )),
        ),
        (
            "glm",
            "xhigh",
            Some((
                "chat_template_kwargs",
                r#"{"enable_thinking":true,"reasoning_effort":"xhigh"}"#,
                Some(r#"["medium","xhigh"]"#),
            )),
        ),
    ];
    for (preset, level, expected) in cases {
        let mut overrides = Object::new();
        overrides.insert("reasoning", Value::Bool(true));
        overrides.insert("effortControl", Value::from(preset));
        if let Some(selected) = expected.and_then(|(_, _, selected)| selected) {
            overrides.insert("effortLevels", json(selected));
        }
        let mut metadata = aiden_provider_prefs::types::ProviderModelMetadata::new("provider");
        metadata.overrides = Some(Value::Object(overrides));
        let mut configured = provider(
            "custom:effort",
            "openai",
            "Private server",
            "https://private.example.test/v1",
            &["private-model"],
            false,
        );
        let mut all = std::collections::BTreeMap::new();
        all.insert("private-model".to_owned(), metadata);
        configured.model_metadata = Some(all);
        let limits = aiden_providers::catalog::resolve_provider_runtime_limits(
            &Object::new(),
            &catalog_of(&configured),
            "private-model",
            None,
        );
        let model =
            aiden_providers::generation_runtime::build_model(&catalog_of(&configured), "private-model", &limits);
        let expected_levels: Vec<String> = match expected.and_then(|(_, _, selected)| selected) {
            Some(selected) => aiden_json::parse(selected)
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
            None if preset == "glm" => ["off", "low", "high", "max"].iter().map(|s| (*s).to_owned()).collect(),
            None => ["off", "low", "medium", "high"].iter().map(|s| (*s).to_owned()).collect(),
        };
        assert_eq!(pi_levels_for_model(&model).into_iter().map(str::to_owned).collect::<Vec<_>>(), expected_levels);
        let thinking = aiden_provider_prefs::thinking::ThinkingModel {
            reasoning: Some(model.reasoning),
            thinking_level_map: model.thinking_level_map.clone(),
        };
        assert_eq!(resolve_generation_thinking_level(&configured.id, &thinking, Some(level)), level);
        let context = Context {
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Text("Synthetic effort check".to_owned()),
                timestamp: 1.0,
            })],
            ..Context::default()
        };
        let options = SimpleStreamOptions {
            api_key: Some("offline-fixture".to_owned()),
            reasoning: (level != "off").then(|| level.to_owned()),
            ..SimpleStreamOptions::default()
        };
        let request = openai_completions::build_request(&model, &context, &options).unwrap();
        let payload = aiden_json::parse(&request.body).unwrap();
        match expected {
            Some(("chat_template_kwargs", nested, _)) => {
                assert_eq!(payload.get("chat_template_kwargs"), Some(&json(nested)), "{preset}/{level}");
                assert_eq!(
                    payload.get("reasoning_effort"),
                    None,
                    "Nested requests must not carry a conflicting top-level effort"
                );
            }
            Some((_, effort, _)) => {
                assert_eq!(payload.get("reasoning_effort").and_then(Value::as_str), Some(effort), "{preset}/{level}");
                assert_eq!(payload.get("chat_template_kwargs"), None);
            }
            None => {}
        }
    }
}

fn catalog_of(provider: &Provider) -> aiden_providers::catalog::CatalogProvider {
    aiden_providers::catalog::CatalogProvider {
        id: provider.id.clone(),
        kind: Some(provider.kind.clone()),
        base_url: provider.base_url.clone(),
        model_metadata: provider.model_metadata.clone(),
        deployment: None,
    }
}

/// ts: custom effort settings do not enable reasoning or alter other API formats implicitly
#[test]
fn custom_effort_settings_do_not_enable_reasoning_or_alter_other_api_formats_implicitly() {
    let mut configured =
        provider("custom:effort", "openai", "Private", "https://private.example.test/v1", &["private-model"], false);
    let mut metadata = aiden_provider_prefs::types::ProviderModelMetadata::new("provider");
    metadata.overrides = Some(json(r#"{"reasoning":false,"effortControl":"glm"}"#));
    configured.model_metadata = Some([("private-model".to_owned(), metadata)].into_iter().collect());
    let disabled = aiden_providers::generation_runtime::build_model(
        &catalog_of(&configured),
        "private-model",
        &aiden_providers::catalog::resolve_provider_runtime_limits(
            &Object::new(),
            &catalog_of(&configured),
            "private-model",
            None,
        ),
    );
    assert!(!disabled.reasoning);
    assert_eq!(disabled.compat, None);
    assert_eq!(disabled.thinking_level_map, None);

    let mut metadata = aiden_provider_prefs::types::ProviderModelMetadata::new("provider");
    metadata.overrides = Some(json(r#"{"reasoning":true,"effortControl":"glm","effortLevels":[]}"#));
    configured.model_metadata = Some([("private-model".to_owned(), metadata)].into_iter().collect());
    let cleared = aiden_providers::generation_runtime::build_model(
        &catalog_of(&configured),
        "private-model",
        &aiden_providers::catalog::resolve_provider_runtime_limits(
            &Object::new(),
            &catalog_of(&configured),
            "private-model",
            None,
        ),
    );
    assert_eq!(cleared.compat, None);
    assert_eq!(cleared.thinking_level_map, None);

    configured.kind = "anthropic".to_owned();
    let mut metadata = aiden_provider_prefs::types::ProviderModelMetadata::new("provider");
    metadata.overrides = Some(json(r#"{"reasoning":true,"effortControl":"glm","effortLevels":[]}"#));
    configured.model_metadata = Some([("private-model".to_owned(), metadata)].into_iter().collect());
    let anthropic = aiden_providers::generation_runtime::build_model(
        &catalog_of(&configured),
        "private-model",
        &aiden_providers::catalog::resolve_provider_runtime_limits(
            &Object::new(),
            &catalog_of(&configured),
            "private-model",
            None,
        ),
    );
    assert_eq!(anthropic.api, "anthropic-messages");
    assert_eq!(anthropic.compat, None);
    assert_eq!(anthropic.thinking_level_map, None);
}

/// ts: a listed custom endpoint routes by the chat id and an unlisted one sends no cache key
#[test]
fn a_listed_custom_endpoint_routes_by_the_chat_id_and_an_unlisted_one_sends_no_cache_key() {
    let sent = |base_url: &str, cache_retention: Option<&str>| {
        let configured = provider("custom:affinity", "openai", "Private", base_url, &["private-model"], false);
        let limits = aiden_providers::catalog::resolve_provider_runtime_limits(
            &Object::new(),
            &catalog_of(&configured),
            "private-model",
            None,
        );
        let model =
            aiden_providers::generation_runtime::build_model(&catalog_of(&configured), "private-model", &limits);
        let context = Context {
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Text("Synthetic affinity check".to_owned()),
                timestamp: 1.0,
            })],
            ..Context::default()
        };
        let options = SimpleStreamOptions {
            api_key: Some("offline-fixture".to_owned()),
            session_id: Some("chat-affinity-1".to_owned()),
            cache_retention: cache_retention.map(|_| aiden_pi_ai::CacheRetention::None),
            ..SimpleStreamOptions::default()
        };
        let request = openai_completions::build_request(&model, &context, &options).unwrap();
        let payload = aiden_json::parse(&request.body).unwrap();
        (payload, request.header("x-session-affinity").map(str::to_owned), cache_retention.is_some())
    };

    let (azure, _, _) = sent("https://contoso-east.openai.azure.com/openai/v1", None);
    assert_eq!(azure.get("prompt_cache_key").and_then(Value::as_str), Some("chat-affinity-1"));

    let (fireworks, affinity, _) = sent("https://api.fireworks.ai/inference/v1", None);
    assert_eq!(fireworks.get("prompt_cache_key"), None);
    assert_eq!(affinity.as_deref(), Some("chat-affinity-1"));

    for unlisted in [
        "https://private.example.test/v1",
        "https://openai.azure.com.example.test/v1",
        "http://contoso-east.openai.azure.com/openai/v1",
    ] {
        let (payload, affinity, _) = sent(unlisted, None);
        assert_eq!(payload.get("prompt_cache_key"), None, "{unlisted}");
        assert_eq!(affinity, None, "{unlisted}");
    }

    let (off, _, _) = sent("https://contoso-east.openai.azure.com/openai/v1", Some("none"));
    assert_eq!(off.get("prompt_cache_key"), None, "caching off sends no key");
}
