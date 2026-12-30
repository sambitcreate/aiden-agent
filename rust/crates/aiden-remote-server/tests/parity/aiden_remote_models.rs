//! port-of: main/services/aiden-remote-models.test.ts
//!
//! The catalog cases run through `aiden_remote_server::catalog::RemoteModels`, the `/models`
//! projection both the desktop Remote host and `aiden-server` serve (its `ModelsPort::list` is
//! `AidenRemoteModelService.list`, its `resolve` is `.resolve`). The provider-creation cases run
//! through `aiden_remote_server::providers`, the `POST /providers` service.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_provider_prefs::types::Provider;
use aiden_remote_host::HostResult;
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::catalog::RemoteModels;
use aiden_remote_server::providers::{ProviderStore, RemoteProviderService, parse_remote_provider_creation};

fn merge(base: Value, overrides: Value) -> Value {
    let mut out = base.as_object().cloned().unwrap();
    for (key, value) in overrides.as_object().cloned().unwrap_or_default() {
        out.insert(key, value);
    }
    Value::Object(out)
}

fn provider_value(overrides: Value) -> Value {
    merge(
        json!({
            "id": "provider-1",
            "kind": "openai",
            "label": "Provider",
            "baseUrl": "https://secret-endpoint.example/v1",
            "models": ["chat-model", "embedding-model"],
            "modelMetadata": {
                "chat-model": {
                    "source": "provider",
                    "name": "Chat Model",
                    "type": "llm",
                    "thinkingLevels": ["low", "high"],
                    "thinkingCanDisable": false,
                },
                "embedding-model": {"source": "provider", "type": "embedding"},
            },
            "needsKey": true,
            "hasKey": true,
            "authMethods": [{"type": "api_key", "label": "Secret", "canLogin": true}],
        }),
        overrides,
    )
}

fn provider(overrides: Value) -> Provider {
    aiden_json::from_value(provider_value(overrides)).expect("a provider fixture")
}

fn service(providers: Vec<Provider>, settings: Value) -> RemoteModels {
    RemoteModels::new(Arc::new(move || providers.clone()), Arc::new(move || settings.clone()))
}

fn ids(models: &Value) -> Vec<String> {
    models.as_array().unwrap().iter().map(|m| m.get("id").and_then(Value::as_str).unwrap().to_owned()).collect()
}

fn first_models(projection: &Value) -> Value {
    projection
        .get("providers")
        .and_then(|p| p.as_array().and_then(|a| a.first()))
        .and_then(|p| p.get("models"))
        .cloned()
        .unwrap()
}

fn invalid_request<T: std::fmt::Debug>(result: HostResult<T>) -> bool {
    result.unwrap_err().code() == Some(ErrorCode::InvalidRequest)
}

/// ts: mobile catalogs omit legacy Google models and recover stale defaults
#[test]
fn mobile_catalogs_omit_legacy_google_models_and_recover_stale_defaults() {
    let models: Vec<String> =
        aiden_providers::pi_remote_catalog::google_provider_models().into_iter().map(|m| m.id).collect();
    let service = service(
        vec![provider(json!({"id": "google", "models": models.clone(), "modelMetadata": {}}))],
        json!({"lastProviderId": "google", "lastModel": "gemini-2.5-flash"}),
    );
    let catalog = service.list().unwrap();
    let listed = ids(&first_models(&catalog));
    assert!(!listed.is_empty());
    // `/^gemini-(?:2\.5|2\.0|1\.5)(?:-|$)/u`
    let legacy = |id: &str| {
        ["gemini-2.5", "gemini-2.0", "gemini-1.5"]
            .iter()
            .any(|prefix| id.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
    };
    assert!(listed.iter().all(|id| !legacy(id)));
    let default = catalog.get("defaults").and_then(|d| d.get("modelId")).and_then(Value::as_str).unwrap();
    assert!(models.iter().any(|m| m == default));
    assert!(invalid_request(service.resolve(Some("google"), Some("gemini-2.5-flash"), false)));
}

/// ts: model projection includes only configured chat models and no connection secrets
#[test]
fn model_projection_includes_only_configured_chat_models_and_no_connection_secrets() {
    let service = service(
        vec![provider(json!({})), provider(json!({"id": "missing-key", "hasKey": false}))],
        json!({"lastProviderId": "provider-1", "lastModel": "chat-model"}),
    );
    let projection = service.list().unwrap();
    assert_eq!(projection.get("defaults"), Some(&json!({"providerId": "provider-1", "modelId": "chat-model"})));
    assert_eq!(projection.get("providers").and_then(Value::as_array).unwrap().len(), 1);
    assert_eq!(
        first_models(&projection),
        json!([{
            "id": "chat-model",
            "label": "Chat Model",
            "supportsImages": false,
            "thinkingLevels": ["low", "high"],
            "defaultThinkingLevel": "high",
            "thinkingCanDisable": false,
        }])
    );
    let serialized = aiden_json::to_string(&projection);
    assert!(!serialized.contains("secret-endpoint"));
    assert!(!serialized.contains("authMethods"));
}

/// ts: custom provider artwork crosses the remote catalog only as bounded normalized PNG data
#[test]
fn custom_provider_artwork_crosses_the_remote_catalog_only_as_bounded_normalized_png_data() {
    let artwork = json!({
        "mimeType": "image/png",
        "dataBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    });
    let service = service(vec![provider(json!({"artwork": artwork.clone()}))], json!({}));
    let projection = service.list().unwrap();
    assert_eq!(
        projection.get("providers").and_then(|p| p.as_array().and_then(|a| a.first())).and_then(|p| p.get("artwork")),
        Some(&artwork)
    );
}

/// ts: model selection rejects missing providers and models
#[test]
fn model_selection_rejects_missing_providers_and_models() {
    let service = service(vec![provider(json!({}))], json!({}));
    let resolved = service.resolve(None, None, false).unwrap();
    assert_eq!(resolved.provider_id, "provider-1");
    assert_eq!(resolved.model_id, "chat-model");
    assert_eq!(resolved.thinking_levels, vec!["low".to_owned(), "high".to_owned()]);
    assert!(!resolved.supports_images);
    assert!(invalid_request(service.resolve(Some("provider-1"), Some("missing"), false)));
}

/// ts: hidden models are projected for clients, skipped by defaults, and remain resolvable
#[test]
fn hidden_models_are_projected_for_clients_skipped_by_defaults_and_remain_resolvable() {
    let service = service(
        vec![provider(json!({
            "models": ["hidden-model", "visible-model"],
            "defaultModel": "hidden-model",
            "modelMetadata": {
                "hidden-model": {"source": "provider", "name": "Hidden Model", "type": "llm"},
                "visible-model": {"source": "provider", "name": "Visible Model", "type": "llm"},
            },
        }))],
        json!({
            "lastProviderId": "provider-1",
            "lastModel": "hidden-model",
            "hiddenModelsByProvider": {"provider-1": ["hidden-model"]},
        }),
    );
    let projection = service.list().unwrap();
    assert_eq!(projection.get("defaults"), Some(&json!({"providerId": "provider-1", "modelId": "visible-model"})));
    assert_eq!(
        first_models(&projection),
        json!([
            {"id": "hidden-model", "label": "Hidden Model", "supportsImages": false, "hidden": true},
            {"id": "visible-model", "label": "Visible Model", "supportsImages": false},
        ])
    );
    let resolved = service.resolve(Some("provider-1"), Some("hidden-model"), false).unwrap();
    assert_eq!(
        (
            resolved.provider_id.as_str(),
            resolved.model_id.as_str(),
            resolved.thinking_levels.len(),
            resolved.supports_images
        ),
        ("provider-1", "hidden-model", 0, false)
    );
}

/// ts: without a saved model, phones start on the provider's default model
#[test]
fn without_a_saved_model_phones_start_on_the_providers_default_model() {
    let configured = vec![provider(json!({
        "models": ["first-model", "default-model"],
        "defaultModel": "default-model",
        "modelMetadata": {
            "first-model": {"source": "provider", "name": "First", "type": "llm"},
            "default-model": {"source": "provider", "name": "Default", "type": "llm"},
        },
    }))];
    let fresh = service(configured.clone(), json!({}));
    assert_eq!(
        fresh.list().unwrap().get("defaults"),
        Some(&json!({"providerId": "provider-1", "modelId": "default-model"}))
    );
    assert_eq!(fresh.resolve(None, None, false).unwrap().model_id, "default-model");
    let saved = service(configured, json!({"lastProviderId": "provider-1", "lastModel": "first-model"}));
    assert_eq!(
        saved.list().unwrap().get("defaults"),
        Some(&json!({"providerId": "provider-1", "modelId": "first-model"}))
    );
}

/// ts: a provider with every model hidden has no remote default
#[test]
fn a_provider_with_every_model_hidden_has_no_remote_default() {
    let service = service(
        vec![provider(json!({"models": ["chat-model"]}))],
        json!({"hiddenModelsByProvider": {"provider-1": ["chat-model"]}}),
    );
    assert_eq!(service.list().unwrap().get("defaults"), Some(&json!({})));
}

/// ts: transcription-only rejects new remote Google chat selection but allows a pinned chat
#[test]
fn transcription_only_rejects_new_remote_google_chat_selection_but_allows_a_pinned_chat() {
    let service = service(
        vec![provider(json!({"id": "google", "models": ["gemini-chat"], "defaultModel": "gemini-chat"}))],
        json!({"geminiUsageScope": "transcription_only", "hiddenModelsByProvider": {"google": ["*"]}}),
    );
    assert!(invalid_request(service.resolve(Some("google"), Some("gemini-chat"), false)));
    assert_eq!(service.resolve(Some("google"), Some("gemini-chat"), true).unwrap().model_id, "gemini-chat");
}

/// ts: remote catalog omits oversized model identities instead of truncating or colliding
#[test]
fn remote_catalog_omits_oversized_model_identities_instead_of_truncating_or_colliding() {
    let prefix = "x".repeat(256);
    let service =
        service(vec![provider(json!({"models": [format!("{prefix}a"), format!("{prefix}b"), "safe"]}))], json!({}));
    assert_eq!(ids(&first_models(&service.list().unwrap())), vec!["safe".to_owned()]);
}

/// ts: remote model projection remains below the generic iOS response ceiling
#[test]
fn remote_model_projection_remains_below_the_generic_ios_response_ceiling() {
    let models: Vec<String> = (0..20_000).map(|index| format!("model-{index:05}-{}", "x".repeat(120))).collect();
    let service = service(vec![provider(json!({"models": models.clone()}))], json!({}));
    let projection = service.list().unwrap();
    assert!(first_models(&projection).as_array().unwrap().len() < models.len());
    assert!(aiden_json::to_string(&projection).len() <= 900 * 1024);
}

/// ts: OpenCode Go projects remotely refreshed Ox Alpha metadata and thinking choices to iOS
#[test]
fn opencode_go_projects_remotely_refreshed_ox_alpha_metadata_and_thinking_choices_to_ios() {
    let service = service(
        vec![provider(json!({
            "id": "opencode-go",
            "label": "OpenCode Go",
            "models": ["ox-alpha-free"],
            "defaultModel": "ox-alpha-free",
            "modelMetadata": {
                "ox-alpha-free": {
                    "source": "provider",
                    "name": "Ox Alpha Free (Unlimited)",
                    "type": "llm",
                    "reasoning": true,
                    "thinkingLevels": ["low", "high", "max"],
                    "thinkingCanDisable": false,
                },
            },
        }))],
        json!({"providerThinkingByModel": {"opencode-go": {"ox-alpha-free": "max"}}}),
    );
    assert_eq!(
        first_models(&service.list().unwrap()),
        json!([{
            "id": "ox-alpha-free",
            "label": "Ox Alpha Free (Unlimited)",
            "supportsImages": false,
            "thinkingLevels": ["low", "high", "max"],
            "defaultThinkingLevel": "max",
            "thinkingCanDisable": false,
        }])
    );
}

/// ts: Google Gemini 4 models project xhigh and saved thinking preferences to paired devices
#[test]
fn google_gemini_4_models_project_xhigh_and_saved_thinking_preferences_to_paired_devices() {
    let service = service(
        vec![provider(json!({
            "id": "google",
            "label": "Google Gemini",
            "models": ["gemini-4-hydrogen"],
            "defaultModel": "gemini-4-hydrogen",
            "modelMetadata": {
                "gemini-4-hydrogen": {
                    "source": "provider",
                    "name": "Gemini 4 Hydrogen",
                    "type": "llm",
                    "vision": true,
                    "reasoning": true,
                    "thinkingLevels": ["off", "low", "medium", "high", "xhigh"],
                    "thinkingCanDisable": false,
                },
            },
        }))],
        json!({"googleThinkingByModel": {"gemini-4-hydrogen": "xhigh"}}),
    );
    assert_eq!(
        first_models(&service.list().unwrap()),
        json!([{
            "id": "gemini-4-hydrogen",
            "label": "Gemini 4 Hydrogen",
            "supportsImages": true,
            "thinkingLevels": ["off", "low", "medium", "high", "xhigh"],
            "defaultThinkingLevel": "xhigh",
            "thinkingCanDisable": false,
        }])
    );
}

/// ts: desktop local classifier opt-in does not alter the native chat catalog contract
#[test]
fn desktop_local_classifier_opt_in_does_not_alter_the_native_chat_catalog_contract() {
    let saved = provider(json!({
        "id": "custom:llama",
        "baseUrl": "http://localhost:8080/v1",
        "deployment": "local",
        "llamaCppClassifierEnabled": true,
    }));
    let projection = service(vec![saved], json!({})).list().unwrap();
    let first = projection
        .get("providers")
        .and_then(|p| p.as_array().and_then(|a| a.first()))
        .and_then(Value::as_object)
        .unwrap();
    let mut keys: Vec<&str> = first.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["id", "label", "models"]);
    assert_eq!(ids(&first_models(&projection)), vec!["chat-model".to_owned()]);
}

// --- provider creation (`aiden-remote-providers.ts`) ---------------------------------------

/// The `dependencies` the TS cases hand `AidenRemoteProviderService`.
#[derive(Default)]
struct FakeProviders {
    saved: Mutex<Option<Value>>,
    writes: AtomicUsize,
    received_key: Mutex<Option<String>>,
    /// The journaled key a partially published save leaves behind.
    pending: Mutex<Option<Option<String>>>,
    backend_available: Mutex<bool>,
    bound_key: Mutex<Option<String>>,
    /// `save` publishes the configuration and then fails (the partial-publication case).
    fail_after_publish: bool,
    /// `recoverCredential` throws (the keyless case).
    no_backend: bool,
    /// `recoverCredential` returns `receivedKey !== null` (the plain case).
    recover_by_received: bool,
}

impl ProviderStore for FakeProviders {
    fn get<'a>(&'a self, _id: &'a str) -> BoxFut<'a, HostResult<Option<Value>>> {
        Box::pin(async move { Ok(self.saved.lock().unwrap().clone()) })
    }

    fn save<'a>(
        &'a self,
        provider: &'a Value,
        key: Option<&'a str>,
        _is_current: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            self.writes.fetch_add(1, Ordering::SeqCst);
            *self.received_key.lock().unwrap() = key.map(str::to_owned);
            let split = aiden_providers::portable_provider::split_stored_provider(provider.as_object().unwrap());
            let composed =
                aiden_providers::portable_provider::compose_stored_provider(&split.intent, Some(&split.cache));
            *self.saved.lock().unwrap() = Some(Value::Object(composed.clone()));
            if self.fail_after_publish {
                *self.pending.lock().unwrap() = Some(key.map(str::to_owned));
                return Err(aiden_remote_host::HostError::msg(
                    "Credential backend is unavailable after configuration publication",
                ));
            }
            Ok(Value::Object(composed))
        })
    }

    fn recover_credential<'a>(&'a self, _provider: &'a Value) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async move {
            if self.no_backend {
                return Err(aiden_remote_host::HostError::msg("No system credential backend is available"));
            }
            if self.recover_by_received {
                return Ok(self.received_key.lock().unwrap().is_some());
            }
            if !*self.backend_available.lock().unwrap() {
                return Err(aiden_remote_host::HostError::msg("Credential backend is still unavailable"));
            }
            if let Some(key) = self.pending.lock().unwrap().take() {
                *self.bound_key.lock().unwrap() = key;
            }
            Ok(self.bound_key.lock().unwrap().is_some())
        })
    }

    fn changed(&self) {}
}

fn creation(overrides: Value) -> Value {
    merge(
        json!({
            "label": "Private",
            "baseUrl": "https://models.example.test/v1",
            "kind": "openai",
            "deployment": "hosted",
            "needsKey": true,
            "apiKey": "fixture-key",
            "confirmedForeground": true,
            "models": [{"id": "private-vision", "vision": true, "reasoning": false, "toolCall": true}],
        }),
        overrides,
    )
}

fn keyless(overrides: Value) -> Value {
    merge(
        json!({
            "label": "Local",
            "baseUrl": "http://localhost:1234/v1",
            "kind": "openai",
            "deployment": "local",
            "needsKey": false,
            "confirmedForeground": true,
            "models": [{"id": "local", "vision": false, "reasoning": false, "toolCall": true}],
        }),
        overrides,
    )
}

fn catalog_over(store: &FakeProviders, has_key: bool) -> RemoteModels {
    let configured = store
        .saved
        .lock()
        .unwrap()
        .clone()
        .map(|saved| {
            let mut value = saved.as_object().cloned().unwrap();
            value.insert("hasKey", Value::Bool(has_key));
            vec![aiden_json::from_value::<Provider>(Value::Object(value)).unwrap()]
        })
        .unwrap_or_default();
    service(configured, json!({}))
}

fn always() -> &'static (dyn Fn() -> bool + Send + Sync) {
    &|| true
}

fn code_of(result: HostResult<Value>) -> Option<ErrorCode> {
    result.unwrap_err().code()
}

fn sorted_keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().map(Object::keys).into_iter().flatten().cloned().collect();
    keys.sort_unstable();
    keys
}

/// ts: remote provider creation saves explicit image options and recovers a lost receipt without key rotation
#[tokio::test]
async fn remote_provider_creation_saves_explicit_image_options_and_recovers_a_lost_receipt_without_key_rotation() {
    let store = Arc::new(FakeProviders { recover_by_received: true, ..FakeProviders::default() });
    let input = creation(json!({}));
    let service = RemoteProviderService::new(Arc::clone(&store) as Arc<dyn ProviderStore>);
    let (first, repeated) = tokio::join!(
        service.create("device-one", "fixture-request-key", &input, always()),
        service.create("device-one", "fixture-request-key", &input, always()),
    );
    let (first, repeated) = (first.unwrap(), repeated.unwrap());
    assert_eq!(repeated, first);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    assert_eq!(store.received_key.lock().unwrap().as_deref(), Some("fixture-key"));
    assert_eq!(sorted_keys(&first), vec!["id", "label", "models"]);
    let saved = store.saved.lock().unwrap().clone().unwrap();
    assert_eq!(
        saved
            .get("modelMetadata")
            .and_then(|m| m.get("private-vision"))
            .and_then(|m| m.get("overrides"))
            .and_then(|o| o.get("vision")),
        Some(&Value::Bool(true))
    );
    let restarted = RemoteProviderService::new(Arc::clone(&store) as Arc<dyn ProviderStore>);
    assert_eq!(restarted.create("device-one", "fixture-request-key", &input, always()).await.unwrap(), first);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    let moved = creation(json!({"baseUrl": "https://other.example.test/v1"}));
    assert_eq!(
        code_of(restarted.create("device-one", "fixture-request-key", &moved, always()).await),
        Some(ErrorCode::IdempotencyConflict)
    );
    assert_eq!(
        code_of(service.create("device-one", "fixture-other-request", &input, &|| false).await),
        Some(ErrorCode::CredentialRevoked)
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    let catalog = catalog_over(&store, true);
    assert_eq!(
        first_models(&catalog.list().unwrap()).as_array().and_then(|a| a.first()).and_then(|m| m.get("supportsImages")),
        Some(&Value::Bool(true))
    );
}

/// ts: remote provider creation rejects malformed credentials, endpoint redirects, and ambiguous model declarations
#[test]
fn remote_provider_creation_rejects_malformed_credentials_endpoint_redirects_and_ambiguous_model_declarations() {
    let input = keyless(json!({}));
    assert_eq!(parse_remote_provider_creation(&input).unwrap().base_url, "http://localhost:1234/v1");
    let model = json!({"id": "local", "vision": false, "reasoning": false, "toolCall": true});
    let with_model = |patch: Value| {
        let mut m = model.as_object().cloned().unwrap();
        for (k, v) in patch.as_object().cloned().unwrap() {
            m.insert(k, v);
        }
        Value::Object(m)
    };
    for invalid in [
        keyless(json!({"confirmedForeground": false})),
        keyless(json!({"needsKey": true})),
        keyless(json!({"apiKey": "unneeded-secret"})),
        keyless(json!({"baseUrl": "https://user:password@example.test/v1"})),
        keyless(json!({"baseUrl": "http://169.254.169.254/"})),
        keyless(json!({"models": []})),
        keyless(json!({"models": [model.clone(), model.clone()]})),
        keyless(json!({"models": [with_model(json!({"vision": "true"}))]})),
        keyless(json!({"isBuiltin": true})),
        // `{ toString: null }` and `["local"]`: a non-string kind and deployment.
        keyless(json!({"kind": {"toString": null}})),
        keyless(json!({"deployment": ["local"]})),
        keyless(json!({"models": [with_model(json!({"contextLength": 100, "outputLimit": 101}))]})),
    ] {
        let error = parse_remote_provider_creation(&invalid).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidRequest), "{invalid:?}");
    }
}

/// ts: provider replay waits for the originally journaled credential after partial publication
#[tokio::test]
async fn provider_replay_waits_for_the_originally_journaled_credential_after_partial_publication() {
    let store = Arc::new(FakeProviders { fail_after_publish: true, ..FakeProviders::default() });
    let input = creation(
        json!({"apiKey": "original-journaled-key", "models": [{"id": "vision", "vision": true, "reasoning": false, "toolCall": true}]}),
    );
    let first = RemoteProviderService::new(Arc::clone(&store) as Arc<dyn ProviderStore>);
    let error = first.create("device", "partial-request-key", &input, always()).await.unwrap_err();
    assert!(error.to_string().contains("after configuration publication"));
    let bound = |store: &FakeProviders| store.bound_key.lock().unwrap().clone();
    assert_eq!(catalog_over(&store, bound(&store).is_some()).list().unwrap().get("providers"), Some(&json!([])));
    let restarted = RemoteProviderService::new(Arc::clone(&store) as Arc<dyn ProviderStore>);
    for _ in 0..2 {
        let error = restarted.create("device", "partial-request-key", &input, always()).await.unwrap_err();
        assert!(error.to_string().contains("still unavailable"));
        assert_eq!(bound(&store), None);
        assert_eq!(catalog_over(&store, bound(&store).is_some()).list().unwrap().get("providers"), Some(&json!([])));
    }
    *store.backend_available.lock().unwrap() = true;
    let replay = merge(input.clone(), json!({"apiKey": "must-not-rotate-on-replay"}));
    let receipt = restarted.create("device", "partial-request-key", &replay, always()).await.unwrap();
    let saved_id = store.saved.lock().unwrap().as_ref().and_then(|s| s.get("id").cloned());
    assert_eq!(receipt.get("id").cloned(), saved_id);
    assert_eq!(bound(&store).as_deref(), Some("original-journaled-key"));
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        catalog_over(&store, bound(&store).is_some())
            .list()
            .unwrap()
            .get("providers")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    *store.bound_key.lock().unwrap() = None;
    assert_eq!(
        code_of(restarted.create("device", "partial-request-key", &input, always()).await),
        Some(ErrorCode::InternalError)
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 1, "missing credentials cannot be replaced from a replay request");
}

/// ts: keyless provider replay does not require a credential backend
#[tokio::test]
async fn keyless_provider_replay_does_not_require_a_credential_backend() {
    let store = Arc::new(FakeProviders { no_backend: true, ..FakeProviders::default() });
    let service = RemoteProviderService::new(Arc::clone(&store) as Arc<dyn ProviderStore>);
    let input = keyless(json!({}));
    let receipt = service.create("device", "keyless-request-key", &input, always()).await.unwrap();
    assert_eq!(store.received_key.lock().unwrap().clone(), None);
    assert_eq!(service.create("device", "keyless-request-key", &input, always()).await.unwrap(), receipt);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

/// ts: phones never see agent-backed providers and cannot start turns on them
#[test]
fn phones_never_see_agent_backed_providers_and_cannot_start_turns_on_them() {
    let service = service(
        vec![provider(json!({"id": "antigravity", "label": "Google Antigravity"})), provider(json!({}))],
        json!({"lastProviderId": "antigravity", "lastModel": "chat-model"}),
    );
    let catalog = service.list().unwrap();
    let provider_ids: Vec<&str> = catalog
        .get("providers")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|p| p.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(provider_ids, vec!["provider-1"]);
    // Main starts the phone on `provider-1` here (aiden-remote-models.ts:317-331), which nobody chose
    // (ELECTRON-DEFECTS.md); this names no model, so the phone asks for one.
    assert_eq!(catalog.get("defaults"), Some(&json!({"providerId": "antigravity"})));
    let refused = service.resolve(Some("antigravity"), Some("chat-model"), false).unwrap_err();
    assert!(refused.to_string().contains("runs only in chats you have open on this computer"));
}

/// Rust-only: a chosen provider that can't answer (removed, signed out, all its models hidden) leaves
/// phones without a model for new chats. Main puts them on the first other provider
/// (aiden-remote-models.ts:317-331), so a prompt could go where nobody sent it.
#[test]
fn a_chosen_provider_that_cannot_answer_moves_no_phone_to_another_provider() {
    let own = |overrides: Value| {
        let base = json!({"id": "own", "label": "Own", "models": ["own-model"], "modelMetadata": {}});
        provider(merge(base, overrides))
    };
    let chosen = json!({"lastProviderId": "own", "lastModel": "own-model"});
    let hidden = merge(chosen.clone(), json!({"hiddenModelsByProvider": {"own": ["own-model"]}}));
    for (providers, settings) in [
        (vec![provider(json!({}))], chosen.clone()),
        (vec![provider(json!({})), own(json!({"hasKey": false}))], chosen.clone()),
        (vec![provider(json!({})), own(json!({}))], hidden),
    ] {
        let service = service(providers, settings);
        assert_eq!(service.list().unwrap().get("defaults"), Some(&json!({"providerId": "own"})));
        assert!(invalid_request(service.resolve(None, None, false)));
        assert_eq!(service.resolve(Some("provider-1"), Some("chat-model"), false).unwrap().model_id, "chat-model");
    }
    let works = service(vec![provider(json!({})), own(json!({}))], chosen);
    assert_eq!(works.resolve(None, None, false).unwrap().provider_id, "own");
}

fn slider_stops() -> Value {
    let long_model = "x".repeat(300);
    json!([
        {"id": "ready", "label": "Deep", "providerId": "provider-1", "model": "chat-model", "thinkingLevel": "high"},
        {"id": "fitted", "label": "Middle", "providerId": "provider-1", "model": "chat-model", "thinkingLevel": "medium"},
        {"id": "unassigned", "label": "Choose a model"},
        {"id": "gone", "label": "Gone", "providerId": "removed", "model": "chat-model"},
        {"id": "signed-out", "label": "Signed out", "providerId": "no-key", "model": "chat-model", "thinkingLevel": "low"},
        {"id": "signed-out-unnamed", "label": "Signed out, unnamed", "providerId": "no-key", "model": "unnamed-model"},
        {"id": "missing", "label": "Missing", "providerId": "provider-1", "model": "retired-model"},
        {"id": "embedding", "label": "Embedding", "providerId": "provider-1", "model": "embedding-model"},
        {"id": "long", "label": "Long", "providerId": "provider-1", "model": long_model, "thinkingLevel": "high"},
    ])
}

/// ts: the Agent Slider reaches phones with each stop's availability and a level its model offers
#[test]
fn the_agent_slider_reaches_phones_with_each_stops_availability_and_a_level_its_model_offers() {
    let long_model = "x".repeat(300);
    let stops = slider_stops();
    let settings = json!({
        "lastProviderId": "provider-1",
        "lastModel": "chat-model",
        "agentSlider": {"version": 1, "stops": stops.clone(), "homeStopId": "ready"},
    });
    let service = service(
        vec![
            provider(json!({"models": ["chat-model", "embedding-model", long_model]})),
            provider(
                json!({"id": "no-key", "label": "Keyless Co", "hasKey": false, "models": ["chat-model", "unnamed-model"]}),
            ),
        ],
        settings.clone(),
    );
    let projection = service.list().unwrap();
    let slider = projection.get("agentSlider").cloned().expect("a slider");
    assert_eq!(slider.get("homeStopId").and_then(Value::as_str), Some("ready"));
    let projected = slider.get("stops").and_then(Value::as_array).cloned().unwrap();
    assert_eq!(ids(&Value::Array(projected.clone())), ids(&stops), "order and every stop survive");
    let by_id = |id: &str| projected.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id)).cloned().unwrap();
    assert_eq!(
        by_id("ready"),
        json!({
            "id": "ready",
            "label": "Deep",
            "providerId": "provider-1",
            "modelId": "chat-model",
            "providerLabel": "Provider",
            "modelLabel": "Chat Model",
            "thinkingLevel": "high",
            "availability": "ready",
        })
    );
    // The model offers low and high only, so a phone is told a level it can actually send.
    let offered = first_models(&projection)
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some("chat-model"))
        .and_then(|m| m.get("thinkingLevels"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let fitted = by_id("fitted");
    assert_eq!(fitted.get("availability").and_then(Value::as_str), Some("ready"));
    let level = fitted.get("thinkingLevel").cloned().expect("a fitted level");
    assert!(offered.contains(&level), "fitted level {level:?} is offered");
    assert_eq!(
        by_id("unassigned"),
        json!({"id": "unassigned", "label": "Choose a model", "availability": "unassigned"})
    );
    // Unavailable stops name what to fix in words, never by id, and carry no level.
    assert_eq!(by_id("gone"), json!({"id": "gone", "label": "Gone", "availability": "provider-missing"}));
    assert_eq!(
        by_id("signed-out"),
        json!({"id": "signed-out", "label": "Signed out", "providerLabel": "Keyless Co", "modelLabel": "Chat Model", "availability": "not-signed-in"})
    );
    assert_eq!(
        by_id("signed-out-unnamed"),
        json!({"id": "signed-out-unnamed", "label": "Signed out, unnamed", "providerLabel": "Keyless Co", "availability": "not-signed-in"}),
        "a model known only by its id gets no label"
    );
    assert_eq!(
        by_id("missing"),
        json!({"id": "missing", "label": "Missing", "providerLabel": "Provider", "availability": "model-missing"})
    );
    // Runs on the computer, but the phone catalog leaves the model out: nothing about it is sent.
    assert_eq!(by_id("embedding"), json!({"id": "embedding", "label": "Embedding", "availability": "computer-only"}));
    assert_eq!(by_id("long"), json!({"id": "long", "label": "Long", "availability": "computer-only"}));
    // Every stop the host sends meets the published contract (in slider-sized groups of three).
    for group in projected.chunks(3) {
        let value = json!({"stops": group.to_vec(), "homeStopId": group[0].get("id").cloned().unwrap()});
        aiden_remote_proto::agent_slider::parse_agent_slider(&value, "Agent Slider").expect("a contract-valid group");
    }
    let sources = stops.as_array().unwrap();
    for stop in &projected {
        let id = stop.get("id").and_then(Value::as_str).unwrap();
        let source = sources.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id)).unwrap();
        let ready = stop.get("availability").and_then(Value::as_str) == Some("ready");
        assert_eq!(stop.get("providerId").is_some(), ready, "{id}: ids only when ready");
        assert!(stop.get("thinkingLevel").is_none() || ready, "{id}: level only when ready");
        if let Some(model) = source.get("model") {
            assert_ne!(stop.get("modelLabel"), Some(model), "{id}: model label is never the id");
        }
        if let Some(provider_id) = source.get("providerId") {
            assert_ne!(stop.get("providerLabel"), Some(provider_id), "{id}: provider label is never the id");
        }
    }

    let hidden_settings = merge(settings.clone(), json!({"hiddenModelsByProvider": {"provider-1": ["chat-model"]}}));
    let hidden = service_with(vec![provider(json!({}))], hidden_settings);
    assert_eq!(
        hidden
            .list()
            .unwrap()
            .get("agentSlider")
            .and_then(|s| s.get("stops"))
            .and_then(|s| s.as_array().and_then(|a| a.first())),
        Some(
            &json!({"id": "ready", "label": "Deep", "providerLabel": "Provider", "modelLabel": "Chat Model", "availability": "hidden"})
        )
    );

    let mut harness_stops = stops.as_array().cloned().unwrap();
    if let Some(first) = harness_stops.get_mut(0).and_then(Value::as_object_mut) {
        first.insert("providerId", Value::from("antigravity"));
    }
    let harness_settings =
        merge(settings.clone(), json!({"agentSlider": {"version": 1, "stops": harness_stops, "homeStopId": "ready"}}));
    let harness = service_with(
        vec![provider(json!({"id": "antigravity", "label": "Google Antigravity"})), provider(json!({}))],
        harness_settings,
    );
    assert_eq!(
        harness
            .list()
            .unwrap()
            .get("agentSlider")
            .and_then(|s| s.get("stops"))
            .and_then(|s| s.as_array().and_then(|a| a.first())),
        Some(&json!({"id": "ready", "label": "Deep", "availability": "computer-only"})),
        "agent harness stops stay on the computer and phones never learn the provider"
    );

    for without in [json!({"lastProviderId": "provider-1"}), merge(settings, json!({"agentSliderUnreadable": true}))] {
        let service = service_with(vec![provider(json!({}))], without);
        assert!(service.list().unwrap().get("agentSlider").is_none());
    }
}

fn service_with(providers: Vec<Provider>, settings: Value) -> RemoteModels {
    service(providers, settings)
}

/// ts: with a slider, new chats default to the computer's last stop level, fitted, only when the default is that last model
#[test]
fn with_a_slider_new_chats_default_to_the_computers_last_stop_level_fitted_only_when_the_default_is_that_last_model() {
    let agent_slider = json!({
        "version": 1,
        "stops": [{"id": "deep", "label": "Deep", "providerId": "provider-1", "model": "chat-model", "thinkingLevel": "high"}],
        "homeStopId": "deep",
    });
    let defaults = |settings: Value, providers: Vec<Provider>| {
        service(providers, settings).list().unwrap().get("defaults").cloned().unwrap()
    };
    let base = || vec![provider(json!({}))];
    assert_eq!(
        defaults(
            json!({"lastProviderId": "provider-1", "lastModel": "chat-model", "lastThinkingLevel": "high", "agentSlider": agent_slider.clone()}),
            base()
        ),
        json!({"providerId": "provider-1", "modelId": "chat-model", "thinkingLevel": "high"})
    );
    // The model offers low and high only: an xhigh last level runs, and starts, at a level it offers.
    let fitted = defaults(
        json!({"lastProviderId": "provider-1", "lastModel": "chat-model", "lastThinkingLevel": "xhigh", "agentSlider": agent_slider.clone()}),
        base(),
    );
    let level = fitted.get("thinkingLevel").and_then(Value::as_str).unwrap_or_default().to_owned();
    assert!(["low", "high"].contains(&level.as_str()), "fitted {level}");
    // The last model is gone, so the default falls back to another model: no level from the old one.
    assert_eq!(
        defaults(
            json!({"lastProviderId": "provider-1", "lastModel": "retired-model", "lastThinkingLevel": "high", "agentSlider": agent_slider.clone()}),
            base()
        ),
        json!({"providerId": "provider-1", "modelId": "chat-model"})
    );
    // A model with no levels takes no level.
    assert_eq!(
        defaults(
            json!({"lastProviderId": "provider-1", "lastModel": "chat-model", "lastThinkingLevel": "high", "agentSlider": agent_slider.clone()}),
            vec![provider(
                json!({"modelMetadata": {"chat-model": {"source": "provider", "name": "Chat Model", "type": "llm"}}})
            )]
        ),
        json!({"providerId": "provider-1", "modelId": "chat-model"})
    );
    for without_slider in [
        json!({"lastProviderId": "provider-1", "lastModel": "chat-model", "lastThinkingLevel": "high"}),
        json!({"lastProviderId": "provider-1", "lastModel": "chat-model", "lastThinkingLevel": "high", "agentSlider": agent_slider, "agentSliderUnreadable": true}),
    ] {
        assert_eq!(
            defaults(without_slider, base()),
            json!({"providerId": "provider-1", "modelId": "chat-model"}),
            "no slider, no level"
        );
    }
}
