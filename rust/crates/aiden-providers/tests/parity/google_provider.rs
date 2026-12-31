//! port-of: main/services/google-provider.test.ts
//!
//! Pi's SDK hands `onPayload` the GenerateContent parameters (`config.thinkingConfig`); the Rust
//! transport hands it the wire body (`generationConfig.thinkingConfig`), so the hook in the
//! loopback case reads the latter.

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_pi_ai::catalog::pinned_models;
use aiden_pi_ai::transport::Client;
use aiden_pi_ai::{
    Content, Context, Message, MessageContent, Model, ModelCost, SimpleStreamOptions, StopReason, UserMessage,
};
use aiden_provider_prefs::thinking::ThinkingModel;
use aiden_provider_prefs::types::Provider;
use aiden_providers::google_provider::{
    GOOGLE_BASE_URL, GOOGLE_PROVIDER_ID, GoogleProviderService, LastSelection, canonical_google_provider,
    migrate_google_provider_config, migrate_google_provider_key_map, parse_google_thinking_selection,
    parse_google_thinking_selection_with,
};
use aiden_providers::pi_provider_compatibility::{adapt_google_xhigh_stream_options, with_aiden_pi_compatibility};
use aiden_providers::runtime::{RuntimeStreamOptions, StreamSimple, pi_transport_stream};
use aiden_providers::thinking_selection::ThinkingSelection;

use crate::support::Loopback;

fn provider(id: &str, label: &str, base_url: &str, models: &[&str]) -> Provider {
    Provider {
        id: id.to_owned(),
        kind: "openai".to_owned(),
        label: label.to_owned(),
        base_url: base_url.to_owned(),
        models: models.iter().map(|id| (*id).to_owned()).collect(),
        needs_key: true,
        ..Provider::default()
    }
}

fn thinking_levels<'a>(provider: &'a Provider, model: &str) -> &'a [String] {
    provider.model_metadata.as_ref().unwrap()[model].thinking_levels.as_deref().unwrap()
}

fn can_disable(provider: &Provider, model: &str) -> Option<bool> {
    provider.model_metadata.as_ref().unwrap()[model].thinking_can_disable
}

fn transport() -> Arc<StreamSimple> {
    pi_transport_stream(Client::new(Arc::new(aiden_testkit::FakeClock::new(1))))
}

fn context(text: &str) -> Context {
    Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage { content: MessageContent::Text(text.to_owned()), timestamp: 1.0 })],
        tools: None,
    }
}

fn options(reasoning: &str) -> RuntimeStreamOptions {
    RuntimeStreamOptions::from(SimpleStreamOptions {
        api_key: Some("native-test-key".to_owned()),
        reasoning: Some(reasoning.to_owned()),
        ..SimpleStreamOptions::default()
    })
}

fn sse(event: &Value) -> String {
    format!("data: {}\n\n", aiden_json::to_string(event))
}

/// rust-only: a case main had until v0.75.0, "configuration migration replaces the legacy preset and preserves selection"
#[test]
fn configuration_migration_replaces_the_legacy_preset_and_preserves_selection() {
    let mut providers = vec![
        provider("openai", "OpenAI", "https://api.openai.com/v1", &["gpt"]),
        Provider {
            default_model: Some("gemini-2.0-flash".to_owned()),
            is_preset: Some(true),
            ..provider(
                "gemini",
                "Old Gemini",
                "https://generativelanguage.googleapis.com/v1beta/openai",
                &["gemini-2.0-flash", "gemini-1.5-pro"],
            )
        },
    ];
    let mut settings =
        LastSelection { provider_id: Some("gemini".to_owned()), model: Some("gemini-2.0-flash".to_owned()) };

    assert!(migrate_google_provider_config(&mut providers, &mut settings));
    assert_eq!(providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["openai", GOOGLE_PROVIDER_ID]);
    let google = &providers[1];
    assert_eq!(google.base_url, GOOGLE_BASE_URL);
    assert_eq!(google.default_model.as_deref(), Some("gemini-2.5-flash"));
    assert!(google.models.iter().any(|id| id == "gemini-2.5-pro"));
    assert!(!google.models.iter().any(|id| id == "gemini-1.5-pro"));
    assert_eq!(settings.provider_id.as_deref(), Some(GOOGLE_PROVIDER_ID));
    assert_eq!(settings.model.as_deref(), Some("gemini-2.0-flash"));
    assert!(!migrate_google_provider_config(&mut providers, &mut settings));
}

/// ts: canonicalization preserves a discovered native subset
#[test]
fn canonicalization_preserves_a_discovered_native_subset() {
    let provider = canonical_google_provider(Some(&Provider {
        default_model: Some("gemini-2.5-pro".to_owned()),
        needs_key: false,
        ..provider(GOOGLE_PROVIDER_ID, "Edited", "https://example.invalid", &["gemini-2.5-pro", "unsupported"])
    }));
    assert_eq!(provider.models, ["gemini-2.5-pro"]);
    assert_eq!(provider.default_model.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(provider.base_url, GOOGLE_BASE_URL);
    assert!(provider.needs_key);
    assert_eq!(provider.is_preset, Some(true));
    assert_eq!(thinking_levels(&provider, "gemini-2.5-pro"), ["off", "low", "medium", "high"]);
    assert_eq!(can_disable(&provider, "gemini-2.5-pro"), Some(true));
}

/// ts: native thinking metadata preserves only distinct choices
#[test]
fn native_thinking_metadata_preserves_only_distinct_choices() {
    let provider = canonical_google_provider(None);
    assert_eq!(thinking_levels(&provider, "gemini-3.1-pro-preview"), ["off", "low", "medium", "high"]);
    assert_eq!(can_disable(&provider, "gemini-3.1-pro-preview"), Some(false));
    assert_eq!(thinking_levels(&provider, "gemma-4-26b-a4b-it"), ["off", "high"]);
}

/// ts: native thinking mutations reject unsupported or unknown selections
#[test]
fn native_thinking_mutations_reject_unsupported_or_unknown_selections() {
    let parse = |model: &str, level: &str| parse_google_thinking_selection(&json!(model), &json!(level));
    let selection = |model: &str, level: &'static str| ThinkingSelection { model_id: model.to_owned(), level };
    assert_eq!(parse("gemini-3.1-pro-preview", "low").unwrap(), selection("gemini-3.1-pro-preview", "low"));
    assert!(parse("gemini-3.1-pro-preview", "xhigh").unwrap_err().contains("not supported"));
    assert!(parse("gemini-2.0-flash", "high").unwrap_err().contains("does not support"));
    assert!(parse("unknown", "high").unwrap_err().contains("does not support"));

    let remote = |id: &str| {
        let xhigh = match id {
            "gemini-4-hydrogen" => json!("xhigh"),
            "gemini-4-carbon" => Value::Null,
            _ => return None,
        };
        let mut map =
            json!({ "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "max": null });
        map.as_object_mut().unwrap().insert("xhigh", xhigh);
        Some(ThinkingModel::reasoning(map.as_object().cloned()))
    };
    let parse = |model: &str, level: &str| parse_google_thinking_selection_with(&json!(model), &json!(level), &remote);
    assert_eq!(parse("gemini-4-hydrogen", "high").unwrap(), selection("gemini-4-hydrogen", "high"));
    assert_eq!(parse("gemini-4-hydrogen", "xhigh").unwrap(), selection("gemini-4-hydrogen", "xhigh"));
    assert!(parse("gemini-4-hydrogen", "max").unwrap_err().contains("not supported"));
    assert!(parse("gemini-4-carbon", "xhigh").unwrap_err().contains("not supported"));
}

/// ts: canonicalization preserves an explicit empty native discovery result
#[test]
fn canonicalization_preserves_an_explicit_empty_native_discovery_result() {
    let provider = canonical_google_provider(Some(&Provider {
        is_preset: Some(true),
        ..provider(GOOGLE_PROVIDER_ID, "Google Gemini", GOOGLE_BASE_URL, &[])
    }));
    assert!(provider.models.is_empty());
    assert_eq!(provider.default_model, None);
}

/// rust-only: a case main had until v0.75.0, "credential migration moves ciphertext without overwriting a native key"
#[test]
fn credential_migration_moves_ciphertext_without_overwriting_a_native_key() {
    let migrate = |map: &mut Value| migrate_google_provider_key_map(map.as_object_mut().unwrap());
    let mut legacy_only = json!({ "gemini": "legacy-ciphertext" });
    assert!(migrate(&mut legacy_only));
    assert_eq!(legacy_only, json!({ "google": "legacy-ciphertext" }));

    let mut both = json!({ "gemini": "legacy-ciphertext", "google": "native-ciphertext" });
    assert!(migrate(&mut both));
    assert_eq!(both, json!({ "google": "native-ciphertext" }));
    assert!(!migrate(&mut both));
}

/// ts: native Google streaming sends Gemini thinking through the google-generative-ai protocol
#[test]
fn native_google_streaming_sends_gemini_thinking_through_the_google_generative_ai_protocol() {
    let server = Loopback::serve(
        1,
        "text/event-stream",
        sse(&json!({
            "candidates": [{
                "content": { "role": "model", "parts": [
                    { "text": "Native Google thought", "thought": true },
                    { "text": "Native Google response" }
                ] },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 3, "candidatesTokenCount": 4, "cachedContentTokenCount": 2, "totalTokenCount": 7
            }
        })),
    );
    let service = GoogleProviderService::new(transport());
    let model =
        Model { base_url: format!("{}/v1beta", server.origin), ..service.get_model("gemini-2.5-flash").unwrap() };
    let context = Context { system_prompt: Some("Keep the response short.".to_owned()), ..context("Hello") };
    let result = service.stream_simple(&model, &context, &options("high")).unwrap().result().unwrap();

    assert_eq!(result.api, "google-generative-ai");
    assert_eq!(result.provider, GOOGLE_PROVIDER_ID);
    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(result.usage.input, 1.0);
    assert_eq!(result.usage.cache_read, 2.0);
    match &result.content[0] {
        Content::Thinking(thinking) => assert_eq!(thinking.thinking, "Native Google thought"),
        other => panic!("expected thinking, got {other:?}"),
    }
    match &result.content[1] {
        Content::Text(text) => assert_eq!(text.text, "Native Google response"),
        other => panic!("expected text, got {other:?}"),
    }
    let request = server.request();
    assert!(request.path.contains("/v1beta/models/gemini-2.5-flash:streamGenerateContent"), "{}", request.path);
    assert_eq!(request.header("x-goog-api-key"), Some("native-test-key"));
    let body = aiden_json::parse(&request.body).unwrap();
    assert!(body.get("systemInstruction").is_some_and(|value| !value.is_null()));
    assert_eq!(
        body.get("generationConfig").and_then(|config| config.get("thinkingConfig")).unwrap(),
        &json!({ "includeThoughts": true, "thinkingBudget": 24_576 })
    );
    assert!(!request.path.contains("/openai"));
}

/// ts: Google compatibility wrapper sends XHIGH thinkingLevel for Gemini 4 models on Pi 1.5.2
#[test]
fn google_compatibility_wrapper_sends_xhigh_thinking_level_for_gemini_4_models() {
    let server = Loopback::serve(
        1,
        "text/event-stream",
        sse(&json!({
            "candidates": [{
                "content": { "role": "model", "parts": [
                    { "text": "Deep reasoning", "thought": true }, { "text": "Done" }
                ] },
                "finishReason": "STOP"
            }]
        })),
    );
    let stream = with_aiden_pi_compatibility(GOOGLE_PROVIDER_ID, transport());
    let hydrogen = Model {
        id: "gemini-4-hydrogen".to_owned(),
        name: "Gemini 4 Hydrogen".to_owned(),
        base_url: format!("{}/v1beta", server.origin),
        reasoning: true,
        thinking_level_map: json!({
            "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh", "max": null
        })
        .as_object()
        .cloned(),
        ..pinned_models(GOOGLE_PROVIDER_ID).remove(0)
    };
    let observed: Arc<Mutex<Option<Value>>> = Arc::default();
    let seen = Arc::clone(&observed);
    let options = RuntimeStreamOptions {
        on_payload: Some(Arc::new(move |payload: &Value, _model: &Model| {
            *seen.lock().unwrap() =
                payload.get("generationConfig")?.get("thinkingConfig")?.get("thinkingLevel").cloned();
            None
        })),
        ..options("xhigh")
    };
    let result = stream(&hydrogen, &context("Solve"), &options).unwrap().result().unwrap();

    assert_eq!(result.stop_reason, StopReason::Stop);
    assert_eq!(observed.lock().unwrap().as_ref().and_then(Value::as_str), Some("XHIGH"));
    let request = server.request();
    assert!(request.path.contains("/v1beta/models/gemini-4-hydrogen:streamGenerateContent"), "{}", request.path);
    let body = aiden_json::parse(&request.body).unwrap();
    assert_eq!(
        body.get("generationConfig").and_then(|config| config.get("thinkingConfig")).unwrap(),
        &json!({ "includeThoughts": true, "thinkingLevel": "XHIGH" })
    );
}

/// The `thinkingConfig` of the request a stream through the compatibility hook sends for `model`.
fn sent_thinking_config(model: &Model) -> Value {
    let server = Loopback::serve(
        1,
        "text/event-stream",
        sse(
            &json!({ "candidates": [{ "content": { "role": "model", "parts": [{ "text": "Hi" }] }, "finishReason": "STOP" }] }),
        ),
    );
    let model = Model { base_url: format!("{}/v1beta", server.origin), ..model.clone() };
    let stream = with_aiden_pi_compatibility(&model.provider, transport());
    let result = stream(&model, &context("Hi"), &options("xhigh")).unwrap().result().unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop);
    let body = aiden_json::parse(&server.request().body).unwrap();
    body.get("generationConfig").and_then(|config| config.get("thinkingConfig")).cloned().unwrap()
}

/// ts: Pi 1.8 natively handles Google xhigh on google-vertex, opencode, opencode-go, and budget models
/// rust-only: a case main had until v0.75.0, "Google xhigh compatibility covers google-vertex, opencode, fallback levels, and caller onPayload overrides"
///
/// Main's "Pi 1.8 natively handles Google xhigh on google-vertex, opencode, opencode-go, and budget
/// models": the hook passes the request through and the wire module maps the level itself. The Rust
/// port has no `google-vertex` transport, so Vertex is covered at the hook only.
#[test]
fn google_xhigh_passes_through_and_is_native_on_opencode_and_budget_models() {
    let vertex = Model {
        id: "gemini-4-neon".to_owned(),
        name: "Gemini 4 Neon".to_owned(),
        api: "google-vertex".to_owned(),
        provider: "google-vertex".to_owned(),
        base_url: "https://example.invalid".to_owned(),
        reasoning: true,
        thinking_level_map: json!({
            "off": null, "minimal": null, "low": "low", "medium": "medium", "high": null, "xhigh": "xhigh", "max": null
        })
        .as_object()
        .cloned(),
        input: vec!["text".to_owned()],
        cost: ModelCost::default(),
        context_window: 1_048_576.0,
        max_tokens: 65_536.0,
        ..Model::default()
    };
    // The caller's options reach the provider's own stream unchanged, hook included.
    let tagged = RuntimeStreamOptions {
        on_payload: Some(Arc::new(|_payload: &Value, _model: &Model| Some(json!({ "extraTag": "kept" })))),
        ..options("xhigh")
    };
    let adapted = adapt_google_xhigh_stream_options(&vertex, &tagged);
    assert_eq!(adapted.options.reasoning.as_deref(), Some("xhigh"));
    let hook = adapted.on_payload.as_ref().unwrap();
    assert_eq!(hook(&json!({ "untouched": true }), &vertex), Some(json!({ "extraTag": "kept" })));

    // opencode and opencode-go also serve google-generative-ai models.
    for provider_id in ["google", "opencode", "opencode-go"] {
        let model = Model {
            api: "google-generative-ai".to_owned(),
            provider: provider_id.to_owned(),
            thinking_level_map: json!({ "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh" })
                .as_object()
                .cloned(),
            ..vertex.clone()
        };
        assert_eq!(
            sent_thinking_config(&model),
            json!({ "includeThoughts": true, "thinkingLevel": "XHIGH" }),
            "{provider_id}"
        );
        // Budget-based Gemini 2.5 models take the high budget rather than mixing in a level.
        let budget = Model { id: "gemini-2.5-pro".to_owned(), ..model };
        assert_eq!(
            sent_thinking_config(&budget),
            json!({ "includeThoughts": true, "thinkingBudget": 32_768 }),
            "{provider_id}"
        );
    }
}
