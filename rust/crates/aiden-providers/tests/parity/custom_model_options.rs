//! port-of: main/services/custom-model-options.test.ts
//!
//! The remote-model cases at the end run through [`aiden_providers::remote_models`], the port of
//! `AidenRemoteModelService`'s projection.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_pi_ai::api::openai_completions;
use aiden_pi_ai::{Context, Message, MessageContent, SimpleStreamOptions, UserMessage};
use aiden_provider_prefs::custom_model_options::*;
use aiden_provider_prefs::types::{ModelInfo, ProviderModelMetadata};
use aiden_providers::catalog::{CatalogProvider, ModelCatalog, resolve_provider_runtime_limits};
use aiden_providers::generation_runtime::build_model;
use aiden_providers::model_info::*;
use aiden_providers::portable_provider::{compose_stored_provider, split_stored_provider};
use aiden_providers::remote_models::{RemoteModelService, RemoteModelSettings, RemoteProvider};
use indexmap::IndexMap;

use crate::support::json;

fn object(text: &str) -> Object {
    json(text).as_object().cloned().unwrap_or_default()
}

fn provider() -> Object {
    object(
        r#"{
        "id": "custom:tailnet",
        "label": "Private server",
        "kind": "openai",
        "baseUrl": "http://server.ts.net:1234/v1",
        "needsKey": false,
        "hasKey": false,
        "models": ["custom-model"],
        "modelMetadata": {
            "custom-model": {
                "source": "provider",
                "vision": true,
                "reasoning": true,
                "contextLength": 128000,
                "manuallyAdded": true,
                "overrides": {
                    "vision": false,
                    "reasoning": false,
                    "toolCall": false,
                    "contextLength": 4096,
                    "outputLimit": 1024,
                    "maxImages": 2,
                    "video": true
                }
            }
        }
    }"#,
    )
}

/// The TS tests' `{}` catalog (passed as is, not through `parseModelCatalog`).
fn empty_catalog() -> ModelCatalog {
    ModelCatalog::new()
}

/// `{ ...provider, modelMetadata: { "custom-model": { source: "provider", overrides } } }`.
fn with_overrides(overrides: Value) -> Object {
    let mut configured = provider();
    let mut metadata = Object::new();
    metadata.insert("source", Value::from("provider"));
    metadata.insert("overrides", overrides);
    let mut all = Object::new();
    all.insert("custom-model", Value::Object(metadata));
    configured.insert("modelMetadata", Value::Object(all));
    configured
}

/// A `RemoteModelService` whose `listProviders` reads the shared, mutable provider objects.
fn remote_service(providers: Arc<Mutex<Vec<Object>>>, settings: RemoteModelSettings) -> RemoteModelService {
    RemoteModelService::new(
        Box::new(move || {
            Ok(providers
                .lock()
                .unwrap()
                .iter()
                .map(|p| aiden_json::from_value::<RemoteProvider>(Value::Object(p.clone())).unwrap())
                .collect())
        }),
        Box::new(move || Ok(settings.clone())),
    )
}

/// `provider.modelMetadata["custom-model"].overrides` as a mutable object.
fn overrides_mut(provider: &mut Object) -> &mut Object {
    provider
        .get_mut("modelMetadata")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut("custom-model"))
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut("overrides"))
        .and_then(Value::as_object_mut)
        .unwrap()
}

fn catalog_provider(provider: &Object) -> CatalogProvider {
    let metadata: Option<BTreeMap<String, ProviderModelMetadata>> =
        provider.get("modelMetadata").and_then(|m| aiden_json::from_value(m.clone()).ok());
    CatalogProvider {
        id: provider.get("id").and_then(Value::as_str).unwrap_or_default().to_owned(),
        kind: provider.get("kind").and_then(Value::as_str).map(str::to_owned),
        base_url: provider.get("baseUrl").and_then(Value::as_str).unwrap_or_default().to_owned(),
        model_metadata: metadata,
        deployment: None,
    }
}

fn metadata_of(provider: &Object, id: &str) -> ProviderModelMetadata {
    aiden_json::from_value(provider.get("modelMetadata").and_then(|m| m.get(id)).cloned().unwrap_or(Value::Null))
        .unwrap()
}

fn info_service(provider: &Object, catalog: ModelInfo) -> ProviderModelInfo {
    let stored = catalog_provider(provider);
    ProviderModelInfo::new(ProviderModelInfoDependencies {
        models_catalog: Box::new(FixedCatalog { provider: stored.clone(), info: catalog }),
        legacy_provider: Box::new(move |_| Ok(stored.clone())),
        codex_model_info: Box::new(|_| None),
    })
}

struct FixedCatalog {
    provider: CatalogProvider,
    info: ModelInfo,
}

impl ModelCatalogReader for FixedCatalog {
    fn info(&self, _provider: &CatalogProvider, model_id: &str) -> ModelInfo {
        ModelInfo { id: model_id.to_owned(), ..self.info.clone() }
    }
    fn info_many(&self, provider: &CatalogProvider, model_ids: &[String]) -> IndexMap<String, ModelInfo> {
        let _ = &self.provider;
        model_ids.iter().map(|id| (id.clone(), self.info(provider, id))).collect()
    }
}

/// ts: custom options reject malformed values and preserve explicit false and zero
#[test]
fn custom_options_reject_malformed_values_and_preserve_explicit_false_and_zero() {
    assert_eq!(
        parse_custom_model_options(Some(&json(r#"{"vision":false,"maxImages":0}"#))).unwrap(),
        Some(CustomModelOptions { vision: Some(false), max_images: Some(0.0), ..CustomModelOptions::default() })
    );
    let number = |key: &str, n: f64| {
        let mut value = Object::new();
        value.insert(key, Value::Number(n));
        Value::Object(value)
    };
    for value in [
        json("null"),
        json("[]"),
        json(r#"{"vision":"true"}"#),
        json(r#"{"maxImages":-1}"#),
        json(r#"{"contextLength":0}"#),
        json(r#"{"outputLimit":1.5}"#),
        number("contextLength", f64::INFINITY),
        number("maxImages", f64::NAN),
        json(r#"{"contextLength":1,"outputLimit":2}"#),
    ] {
        assert!(parse_custom_model_options(Some(&value)).is_err(), "{value:?}");
    }
}

/// ts: discovery refresh preserves overrides and manually entered IDs' metadata
#[test]
fn discovery_refresh_preserves_overrides_and_manually_entered_ids_metadata() {
    let discovered: BTreeMap<String, ProviderModelMetadata> =
        aiden_json::from_value(json(r#"{"custom-model":{"source":"provider","vision":true,"contextLength":256000}}"#))
            .unwrap();
    let previous = provider().get("modelMetadata").cloned().unwrap_or(Value::Null);
    let previous: BTreeMap<String, ProviderModelMetadata> = aiden_json::from_value(previous).unwrap();
    let merged = merge_discovered_model_metadata(discovered, &previous);
    assert_eq!(merged["custom-model"].overrides, previous["custom-model"].overrides);
    assert_eq!(merged["custom-model"].context_length, Some(256_000.0));
    assert_eq!(merged["custom-model"].manually_added, Some(true));
}

/// ts: persistence split and composition retain custom model settings
#[test]
fn persistence_split_and_composition_retain_custom_model_settings() {
    let split = split_stored_provider(&provider());
    let composed = compose_stored_provider(&split.intent, Some(&split.cache));
    assert_eq!(
        composed.get("modelMetadata").cloned().unwrap_or(Value::Null),
        provider().get("modelMetadata").cloned().unwrap_or(Value::Null)
    );
}

/// ts: runtime uses custom limits and negative capability overrides
#[test]
fn runtime_uses_custom_limits_and_negative_capability_overrides() {
    let limits =
        resolve_provider_runtime_limits(&empty_catalog(), &catalog_provider(&provider()), "custom-model", None);
    assert_eq!(limits.context_window, 4_096.0);
    assert_eq!(limits.max_tokens, 1_024.0);
    assert!(!limits.reasoning);
    assert_eq!(limits.input, vec!["text"]);
}

/// ts: manual capability values win over matched display catalogs
#[test]
fn manual_capability_values_win_over_matched_display_catalogs() {
    let catalog = ModelInfo {
        id: "custom-model".to_owned(),
        vision: Some(true),
        reasoning: Some(true),
        context_length: Some(128_000.0),
        matched: true,
        metadata_source: "provider".to_owned(),
        input_modalities: Some(vec!["text".to_owned(), "image".to_owned()]),
        ..ModelInfo::default()
    };
    let service = info_service(&provider(), catalog);
    let one = service.info("custom:tailnet", "custom-model").unwrap();
    let many = service.info_many("custom:tailnet", &["custom-model".to_owned()]).unwrap()["custom-model"].clone();
    for actual in [one, many] {
        assert_eq!(actual.vision, Some(false));
        assert_eq!(actual.reasoning, Some(false));
        assert_eq!(actual.context_length, Some(4_096.0));
        assert_eq!(actual.input_modalities, Some(vec!["text".to_owned(), "video".to_owned()]));
    }
}

/// ts: native clients receive overridden image support and existing visibility policy
#[test]
fn native_clients_receive_overridden_image_support_and_existing_visibility_policy() {
    let configured = aiden_json::from_value::<RemoteProvider>(Value::Object(provider())).unwrap();
    let mut hidden = Object::new();
    hidden.insert(&configured.id, json(r#"["custom-model"]"#));
    let settings = RemoteModelSettings {
        hidden_models_by_provider: Some(Value::Object(hidden)),
        ..RemoteModelSettings::default()
    };
    let service =
        RemoteModelService::new(Box::new(move || Ok(vec![configured.clone()])), Box::new(move || Ok(settings.clone())));
    let result = service.list().unwrap();
    assert!(!result.providers[0].models[0].supports_images);
    assert!(result.providers[0].models[0].hidden);
}

/// ts: image count enforcement accepts the limit and rejects excess for native and desktop requests
#[test]
fn image_count_enforcement_accepts_the_limit_and_rejects_excess_for_native_and_desktop_requests() {
    let messages = vec![ImageLimitMessage {
        role: "user".to_owned(),
        attachment_kinds: vec!["image".to_owned(), "text".to_owned()],
    }];
    let at_limit = CustomModelOptions { max_images: Some(1.0), ..CustomModelOptions::default() };
    assert!(assert_custom_model_image_limit(Some(&at_limit), &messages, None).is_ok());
    let zero = CustomModelOptions { max_images: Some(0.0), ..CustomModelOptions::default() };
    let error = assert_custom_model_image_limit(Some(&zero), &messages, None).unwrap_err();
    assert!(error.to_string().contains("at most 0"), "{error}");
    assert!(assert_custom_model_image_limit(None, &messages, None).is_ok());
}

/// rust-only: main's "image count enforcement uses the default per-message budget when no override
/// is configured" (#1147).
#[test]
fn image_count_enforcement_uses_the_default_budget_when_no_override_is_configured() {
    let message = |images: usize| ImageLimitMessage {
        role: "user".to_owned(),
        attachment_kinds: vec!["image".to_owned(); images],
    };
    assert!(assert_custom_model_image_limit(None, &[message(8)], Some(8.0)).is_ok());
    let error = assert_custom_model_image_limit(None, &[message(9)], Some(8.0)).unwrap_err();
    assert!(error.to_string().contains("at most 8 images per message"), "{error}");
    let zero = CustomModelOptions { max_images: Some(0.0), ..CustomModelOptions::default() };
    assert!(assert_custom_model_image_limit(Some(&zero), &[message(0)], Some(8.0)).is_ok());
}

/// ts: portable intent restores manual IDs and overrides without a discovery cache
#[test]
fn portable_intent_restores_manual_ids_and_overrides_without_a_discovery_cache() {
    let split = split_stored_provider(&provider());
    let restored = compose_stored_provider(&split.intent, None);
    assert_eq!(restored.get("models"), Some(&json(r#"["custom-model"]"#)),);
    let overrides = restored.get("modelMetadata").and_then(|m| m.get("custom-model")).and_then(|m| m.get("overrides"));
    assert_eq!(
        overrides,
        provider().get("modelMetadata").and_then(|m| m.get("custom-model")).and_then(|m| m.get("overrides"))
    );
}

/// ts: reset removes portable overrides while keeping manual IDs
#[test]
fn reset_removes_portable_overrides_while_keeping_manual_ids() {
    let mut reset = provider();
    reset.insert("modelMetadata", json(r#"{"custom-model":{"source":"provider","manuallyAdded":true}}"#));
    let split = split_stored_provider(&reset);
    assert_eq!(split.intent.get("customModelOptions"), Some(&json(r#"{"custom-model":{"manuallyAdded":true}}"#)));
}

/// ts: zero images consistently disables desktop, runtime and native capability
#[test]
fn zero_images_consistently_disables_desktop_runtime_and_native_capability() {
    let zero = object(
        r#"{"id":"custom:tailnet","label":"Private server","kind":"openai","baseUrl":"http://server.ts.net:1234/v1",
        "needsKey":false,"hasKey":false,"models":["custom-model"],
        "modelMetadata":{"custom-model":{"source":"provider","vision":true,"overrides":{"maxImages":0}}}}"#,
    );
    let catalog = ModelInfo {
        id: "custom-model".to_owned(),
        vision: Some(true),
        matched: true,
        metadata_source: "provider".to_owned(),
        input_modalities: Some(vec!["text".to_owned(), "image".to_owned()]),
        ..ModelInfo::default()
    };
    let info = info_service(&zero, catalog);
    let row = info.info("custom:tailnet", "custom-model").unwrap();
    assert_eq!(row.vision, Some(false));
    assert_eq!(row.input_modalities, Some(vec!["text".to_owned()]));
    assert_eq!(row.detected_capabilities.as_ref().and_then(|d| d.get("vision")), Some(&Value::Bool(true)));
    assert_eq!(
        info.info_many("custom:tailnet", &["custom-model".to_owned()]).unwrap()["custom-model"].vision,
        Some(false)
    );
    assert_eq!(
        resolve_provider_runtime_limits(&empty_catalog(), &catalog_provider(&zero), "custom-model", None).input,
        vec!["text"]
    );
    let remote = supported_remote_providers(&zero);
    assert!(!remote[0].models[0].supports_images);
}

/// ts: portable intent clears cached overrides and handles prototype-shaped IDs as data
#[test]
fn portable_intent_clears_cached_overrides_and_handles_prototype_shaped_ids_as_data() {
    let split = split_stored_provider(&provider());
    let mut cleared_intent = split.intent.clone();
    cleared_intent.insert("customModelOptions", Value::Object(Object::new()));
    let cleared = compose_stored_provider(&cleared_intent, Some(&split.cache));
    // TS reads `cleared.modelMetadata?.["custom-model"].overrides`, which throws if the row is gone.
    let cleared_row = cleared.get("modelMetadata").and_then(|m| m.get("custom-model")).unwrap();
    assert_eq!(cleared_row.get("overrides"), None);
    let mut proto_intent = split.intent.clone();
    proto_intent.insert("customModelOptions", json(r#"{"__proto__":{"vision":true,"manuallyAdded":true}}"#));
    let manual = compose_stored_provider(&proto_intent, None);
    let metadata = manual.get("modelMetadata").and_then(Value::as_object).unwrap();
    assert!(metadata.contains_key("__proto__"));
    assert_eq!(
        metadata.get("__proto__").and_then(|m| m.get("overrides")).and_then(|o| o.get("vision")),
        Some(&Value::Bool(true))
    );
    assert!(manual.get("models").and_then(Value::as_array).unwrap().iter().any(|m| m.as_str() == Some("__proto__")));
}

/// ts: generated assistant images are not counted as model inputs
#[test]
fn generated_assistant_images_are_not_counted_as_model_inputs() {
    let options = CustomModelOptions { max_images: Some(1.0), ..CustomModelOptions::default() };
    let messages = vec![
        ImageLimitMessage {
            role: "assistant".to_owned(),
            attachment_kinds: vec!["image".to_owned(), "image".to_owned()],
        },
        ImageLimitMessage { role: "user".to_owned(), attachment_kinds: vec!["image".to_owned()] },
    ];
    assert!(assert_custom_model_image_limit(Some(&options), &messages, None).is_ok());
}

/// ts: disabled tools skip deferred browser discovery without altering context
#[test]
fn disabled_tools_skip_deferred_browser_discovery_without_altering_context() {
    let calls = AtomicUsize::new(0);
    let context = json(r#"{"tools":[]}"#);
    let mut prepare = |_: Value| {
        calls.fetch_add(1, Ordering::SeqCst);
        json(r#"{"tools":["browser"]}"#)
    };
    let disabled = CustomModelOptions { tool_call: Some(false), ..CustomModelOptions::default() };
    assert_eq!(prepare_custom_model_tool_context(context.clone(), Some(&mut prepare), Some(&disabled)), context);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let enabled = CustomModelOptions { tool_call: Some(true), ..CustomModelOptions::default() };
    assert_eq!(
        prepare_custom_model_tool_context(context.clone(), Some(&mut prepare), Some(&enabled)),
        json(r#"{"tools":["browser"]}"#)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(prepare_custom_model_tool_context(context.clone(), None, None), context);
}

/// ts: per-thinking-level sampling survives portable storage and reaches the provider request
#[test]
fn per_thinking_level_sampling_survives_portable_storage_and_reaches_the_provider_request() {
    let options = json(
        r#"{"reasoning":true,"samplingParamsByThinkingLevel":{"off":{"temperature":0.2},"high":{"temperature":0.7,"top_p":0.9}}}"#,
    );
    let options = parse_custom_model_options(Some(&options)).unwrap().unwrap();
    let configured = with_overrides(options.to_value());
    let split = split_stored_provider(&configured);
    let restored = Value::Object(compose_stored_provider(&split.intent, None));
    let stored = aiden_json::from_value::<aiden_provider_prefs::types::Provider>(restored.clone()).unwrap();
    let catalog = CatalogProvider {
        id: stored.id.clone(),
        kind: Some(stored.kind.clone()),
        base_url: stored.base_url.clone(),
        model_metadata: stored.model_metadata.clone(),
        deployment: None,
    };
    let limits = resolve_provider_runtime_limits(&empty_catalog(), &catalog, "custom-model", None);
    let model = build_model(&catalog, "custom-model", &limits);
    for (reasoning, temperature, top_p) in [("off", 0.2, None), ("high", 0.7, Some(0.9))] {
        let context = Context {
            messages: vec![Message::User(UserMessage {
                content: MessageContent::Text("sampling fixture".to_owned()),
                timestamp: 0.0,
            })],
            ..Context::default()
        };
        let options = SimpleStreamOptions {
            api_key: Some("synthetic".to_owned()),
            reasoning: (reasoning != "off").then(|| reasoning.to_owned()),
            ..SimpleStreamOptions::default()
        };
        let request = openai_completions::build_request(&model, &context, &options).unwrap();
        let payload = aiden_json::parse(&request.body).unwrap();
        assert_eq!(payload.get("temperature").and_then(Value::as_f64), Some(temperature));
        assert_eq!(payload.get("top_p").and_then(Value::as_f64), top_p);
        assert_eq!(payload.get("model").and_then(Value::as_str), Some("custom-model"));
    }
    for (value, message) in [
        (json(r#"{"samplingParamsByThinkingLevel":{"high":{"messages":[]}}}"#), "sampling parameter"),
        (json(r#"{"samplingParamsByThinkingLevel":{"imaginary":{"temperature":0.5}}}"#), "thinking level"),
    ] {
        let error = parse_custom_model_options(Some(&value)).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}

/// ts: effort presets validate portable intent and expose only supported levels
#[test]
fn effort_presets_validate_portable_intent_and_expose_only_supported_levels() {
    let options =
        parse_custom_model_options(Some(&json(r#"{"reasoning":true,"effortControl":"glm"}"#))).unwrap().unwrap();
    assert_eq!(custom_model_thinking_levels(Some(&options)), Some(vec!["off", "low", "high", "max"]));
    let preset = |reasoning: Option<bool>, control: Option<&str>| CustomModelOptions {
        reasoning,
        effort_control: control.map(str::to_owned),
        ..CustomModelOptions::default()
    };
    assert_eq!(
        custom_model_thinking_levels(Some(&preset(Some(true), Some("openai")))),
        Some(vec!["off", "low", "medium", "high"])
    );
    assert_eq!(custom_model_thinking_levels(Some(&preset(Some(false), Some("glm")))), None);
    assert_eq!(custom_model_thinking_levels(Some(&preset(Some(true), None))), None);
    assert_eq!(custom_model_thinking_levels(Some(&preset(None, Some("glm")))), None);
    for control in [json("null"), json("false"), json(r#""unknown""#), json("{}"), json(r#"["glm"]"#)] {
        let mut value = Object::new();
        value.insert("effortControl", control);
        let error = parse_custom_model_options(Some(&Value::Object(value))).unwrap_err();
        assert!(error.to_string().contains("Invalid effort control format"), "{error}");
    }
    let configured = with_overrides(options.to_value());
    let split = split_stored_provider(&configured);
    let restored = compose_stored_provider(&split.intent, Some(&split.cache));
    let restored_metadata = metadata_of(&restored, "custom-model");
    assert_eq!(
        restored_metadata.overrides.as_ref().and_then(|o| o.get("effortControl")).and_then(Value::as_str),
        Some("glm")
    );
    let refreshed = merge_discovered_model_metadata(
        aiden_json::from_value(json(r#"{"custom-model":{"source":"provider"}}"#)).unwrap(),
        &aiden_json::from_value(restored.get("modelMetadata").cloned().unwrap()).unwrap(),
    );
    assert_eq!(
        refreshed["custom-model"].overrides.as_ref().and_then(|o| o.get("effortControl")).and_then(Value::as_str),
        Some("glm")
    );
    let mut reset_intent = split.intent.clone();
    reset_intent.insert("customModelOptions", Value::Object(Object::new()));
    let reset = compose_stored_provider(&reset_intent, Some(&split.cache));
    let reset_metadata = metadata_of(&reset, "custom-model");
    let reset_options = parse_custom_model_options(reset_metadata.overrides.as_ref()).unwrap();
    assert_eq!(custom_model_thinking_levels(reset_options.as_ref()), None);
}

/// ts: remote custom models expose the configured effort ladder and remembered choice
#[test]
fn remote_custom_models_expose_the_configured_effort_ladder_and_remembered_choice() {
    let configured = Arc::new(Mutex::new(vec![with_overrides(json(r#"{"reasoning":true,"effortControl":"glm"}"#))]));
    let mut thinking = Object::new();
    let mut per_model = Object::new();
    per_model.insert("custom-model", Value::from("max"));
    thinking.insert("custom:tailnet", Value::Object(per_model));
    let settings = RemoteModelSettings {
        provider_thinking_by_model: Some(Value::Object(thinking)),
        ..RemoteModelSettings::default()
    };
    let service = remote_service(configured.clone(), settings);
    let projection = service.list().unwrap();
    let model = &projection.providers[0].models[0];
    assert_eq!(
        model.thinking_levels.as_deref(),
        Some(&["off".to_owned(), "low".to_owned(), "high".to_owned(), "max".to_owned()][..])
    );
    assert_eq!(model.default_thinking_level.as_deref(), Some("max"));
    assert_eq!(model.thinking_can_disable, Some(true));
    assert_eq!(
        service.resolve(Some("custom:tailnet"), Some("custom-model")).unwrap().thinking_levels,
        vec!["off", "low", "high", "max"]
    );
    overrides_mut(&mut configured.lock().unwrap()[0]).insert("reasoning", Value::Bool(false));
    assert_eq!(service.list().unwrap().providers[0].models[0].thinking_levels, None);
}

/// ts: explicit per-model effort subsets survive storage and discovery without adding unselected levels
#[test]
fn explicit_per_model_effort_subsets_survive_storage_and_discovery_without_adding_unselected_levels() {
    let options = parse_custom_model_options(Some(&json(
        r#"{"reasoning":true,"effortControl":"openai","effortLevels":["max","medium","xhigh"]}"#,
    )))
    .unwrap()
    .unwrap();
    assert_eq!(options.effort_levels.as_deref(), Some(&["medium", "xhigh", "max"][..]));
    assert_eq!(custom_model_thinking_levels(Some(&options)), Some(vec!["medium", "xhigh", "max"]));
    let configured = with_overrides(options.to_value());
    let split = split_stored_provider(&configured);
    let restored = compose_stored_provider(&split.intent, Some(&split.cache));
    let refreshed = merge_discovered_model_metadata(
        aiden_json::from_value(json(r#"{"custom-model":{"source":"provider"}}"#)).unwrap(),
        &aiden_json::from_value(restored.get("modelMetadata").cloned().unwrap()).unwrap(),
    );
    assert_eq!(
        refreshed["custom-model"].overrides.as_ref().and_then(|o| o.get("effortLevels")),
        Some(&json(r#"["medium","xhigh","max"]"#))
    );
    let mut listed = restored;
    listed.insert("hasKey", Value::Bool(false));
    let restored = Arc::new(Mutex::new(vec![listed]));
    let service = remote_service(restored.clone(), RemoteModelSettings::default());
    let model = &service.list().unwrap().providers[0].models[0];
    assert_eq!(
        model.thinking_levels.as_deref(),
        Some(&["medium".to_owned(), "xhigh".to_owned(), "max".to_owned()][..])
    );
    assert_eq!(model.thinking_can_disable, Some(false));
    {
        let mut providers = restored.lock().unwrap();
        overrides_mut(&mut providers[0]).insert("effortLevels", json("[]"));
        let row = providers[0]
            .get_mut("modelMetadata")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut("custom-model"))
            .and_then(Value::as_object_mut)
            .unwrap();
        row.insert("thinkingLevels", json(r#"["off","high"]"#));
    }
    assert_eq!(service.list().unwrap().providers[0].models[0].thinking_levels, None);
    let empty = CustomModelOptions {
        reasoning: Some(true),
        effort_control: Some("glm".to_owned()),
        effort_levels: Some(Vec::new()),
        ..CustomModelOptions::default()
    };
    assert_eq!(custom_model_thinking_levels(Some(&empty)), None);
    for levels in [
        json("null"),
        json(r#""high""#),
        json(r#"["minimal"]"#),
        json(r#"["unknown"]"#),
        json(r#"["high","high"]"#),
        json("[1]"),
    ] {
        let mut value = Object::new();
        value.insert("effortLevels", levels);
        let error = parse_custom_model_options(Some(&Value::Object(value))).unwrap_err();
        assert!(error.to_string().contains("Invalid supported effort levels"), "{error}");
    }
}

fn supported_remote_providers(provider: &Object) -> Vec<aiden_providers::remote_models::RemoteProviderProjection> {
    remote_service(Arc::new(Mutex::new(vec![provider.clone()])), RemoteModelSettings::default())
        .list()
        .unwrap()
        .providers
}
