//! port-of: tests/e2e/onboarding-lmstudio.spec.ts

use aiden_e2e::{
    AppHarness, E2E_MODEL_DISPLAY_NAME, E2E_MODEL_ID, E2E_PROFILE_NAME, LM_STUDIO_PROVIDER_ID, Options, read_json,
};
use aiden_json::Value;

const DEFAULT_LM_STUDIO_BASE_URL: &str = "http://127.0.0.1:1234/v1";

struct Persisted {
    provider: Value,
    by_provider: Value,
    provider_cache: Value,
    local: Value,
}

fn persisted_provider_state(app: &AppHarness) -> Persisted {
    let portable = read_json(&app.paths().config_dir.join("config.json"));
    let cache = read_json(&app.paths().user_data.join("provider-model-cache.json"));
    let local = read_json(&app.paths().user_data.join("config.json"));
    let provider = portable
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|list| list.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(LM_STUDIO_PROVIDER_ID)))
        .cloned()
        .expect("The canonical LM Studio provider was not persisted.");
    let by_provider = cache.get("byProvider").cloned().expect("provider model cache entries");
    let provider_cache = by_provider.get(LM_STUDIO_PROVIDER_ID).cloned().expect("LM Studio model cache");
    Persisted { provider, by_provider, provider_cache, local }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn assert_canonical_provider(provider: &Value, base_url: &str) {
    assert_eq!(str_field(provider, "id"), Some(LM_STUDIO_PROVIDER_ID));
    assert_eq!(str_field(provider, "kind"), Some("openai"));
    assert_eq!(str_field(provider, "label"), Some("LM Studio (local)"));
    assert_eq!(str_field(provider, "baseUrl"), Some(base_url));
    assert_eq!(str_field(provider, "defaultModel"), Some(E2E_MODEL_ID));
    assert_eq!(provider.get("needsKey").and_then(Value::as_bool), Some(false));
    assert_eq!(str_field(provider, "deployment"), Some("local"));
    assert!(provider.get("models").is_none(), "the provider record carries no models");
    assert!(provider.get("modelMetadata").is_none(), "the provider record carries no model metadata");
}

fn assert_cached_model(cache: &Value) {
    let models = cache.get("models").and_then(Value::as_array).expect("models");
    assert_eq!(models.iter().filter_map(Value::as_str).collect::<Vec<_>>(), vec![E2E_MODEL_ID]);
    let meta = cache.get("modelMetadata").and_then(|m| m.get(E2E_MODEL_ID)).expect("model metadata");
    assert_eq!(str_field(meta, "source"), Some("lmstudio"));
    assert_eq!(str_field(meta, "name"), Some(E2E_MODEL_DISPLAY_NAME));
    assert_eq!(str_field(meta, "type"), Some("llm"));
    assert_eq!(meta.get("vision").and_then(Value::as_bool), Some(true));
}

fn selected_model_visible(app: &AppHarness) -> bool {
    let prefix = format!("Selected model: {E2E_MODEL_DISPLAY_NAME}");
    app.all("button")
        .iter()
        .any(|b| b.name().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(". Choose a model.")))
}

fn keys_of(v: &Value) -> Vec<String> {
    v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

/// ts: onboarding expands inline API-key setup for Google without opening a secondary modal
#[test]
fn onboarding_opens_api_key_setup_for_an_additional_provider() {
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());

    app.click_key("onboarding-choice-google");
    // Setup expands inline inside the onboarding card without opening a secondary modal dialog.
    app.wait_until("inline Gemini API key button", |a| a.button("Gemini API key").is_some());
    assert!(app.role("dialog", "Set up Google").is_none(), "no secondary modal dialog opens");
    app.click_button("Gemini API key");
    app.wait_until("inline secure API-key input", |a| {
        a.h.by_key(aiden_feature_onboarding::view::INLINE_AUTH_INPUT_KEY).is_some()
            && a.state().onboarding_ui.inline_auth.as_ref().is_some_and(|auth| auth.input.is_secure())
    });
}

/// rust-only (R2): Google Antigravity shows its managed runtime section inside Step 2, keeps
/// Sign in disabled until the runtime is installed, and enables it once installed.
#[test]
fn onboarding_antigravity_gates_sign_in_on_runtime_install() {
    use aiden_acp::shared::{AcpHarnessRuntimeStatus, AcpHarnessRuntimeView};
    use aiden_desktop::providers::{push_agent_runtime, stub_agent_runtime};
    use aiden_feature_providers::harness_runtime::{HARNESS_INSTALL_KEY, HARNESS_SECTION_KEY};

    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());

    let mut initial = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled);
    initial.version = Some("1.3.0".to_owned());
    initial.download_bytes = Some(111_456_962);
    initial.required_bytes = Some(900_000_000);
    initial.download_host = Some("dl.google.com".to_owned());
    stub_agent_runtime(app.state(), initial);

    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());

    app.click_key("onboarding-choice-antigravity");
    app.wait_until("inline Antigravity runtime disclosure", |a| {
        a.h.by_key(HARNESS_SECTION_KEY).is_some()
            && a.h.by_key(HARNESS_INSTALL_KEY).is_some()
            && a.has_text_containing("Nothing is downloaded until you choose Install.")
    });
    let sign_in_key = "onboarding-builtin-method-antigravity-oauth";
    let sign_in_btn = app.h.by_key(sign_in_key).expect("Antigravity Sign in button");
    assert!(sign_in_btn.info.disabled, "Sign in must be disabled while runtime is not installed");
    assert!(
        app.h.by_key("onboarding-harness-sign-in-hint").is_some(),
        "sign-in hint shown while runtime is not installed"
    );

    let mut installed = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed);
    installed.version = Some("1.3.0".to_owned());
    push_agent_runtime(app.state(), installed, true);
    app.wait_until("Antigravity Sign in button enabled", |a| {
        a.h.by_key(sign_in_key).is_some_and(|n| !n.info.disabled)
            && a.h.by_key("onboarding-harness-sign-in-hint").is_none()
    });
}

/// ts: Capability Studio explains Calendar watches on supported desktop hosts
#[test]
fn the_feature_tour_explains_calendar_watches_on_supported_desktop_hosts() {
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Continue");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());

    app.click_button("Skip provider");
    app.wait_until("heading \"Project folder & safety\"", |a| a.role("heading", "Project folder & safety").is_some());
    app.click_button("Start using Aiden");
    app.wait_until("Get started strip", |a| a.role("region", "Get started").is_some());
    app.click_button("Explore capabilities");
    app.wait_until("Capabilities dialog", |a| a.role("dialog", "Capabilities").is_some());
    app.wait_until("Connected-app watches tile", |a| {
        a.all("article").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Connected-app watches.")))
    });
    let tile = app
        .all("article")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Connected-app watches.")))
        .expect("Connected-app watches tile");
    assert!(
        tile.name().is_some_and(|n| n.contains("Watch upcoming Calendar events on Mac or Linux")),
        "tile describes Calendar watches"
    );
    let art = aiden_feature_onboarding::gallery::art_key("botWatches");
    let art = app.h.by_key(&art).expect("the watches art").info.path;
    let texts: Vec<String> = app
        .h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&art) && !e.exiting)
        .filter_map(|e| e.text)
        .collect();
    for drawn in ["Calendar · Team events", "Next 2 hours"] {
        assert!(texts.iter().any(|t| t == drawn), "the art shows {drawn:?}: {texts:?}");
    }
    app.h.focus(&aiden_feature_onboarding::gallery::tile_key("botWatches"));
    app.pump();
    let description = aiden_feature_onboarding::gallery::description_key("botWatches");
    let description = app.h.by_key(&description).expect("the description").info.path;
    assert!(
        app.h.elements().iter().any(|e| e.path.starts_with(&description)
            && e.text.as_deref().is_some_and(|t| t.contains("Mail mailbox on Mac"))),
        "the description names the Mail mailbox"
    );
}

/// ts: onboarding creates the canonical LM Studio provider and survives relaunch
#[test]
fn onboarding_creates_the_canonical_lm_studio_provider_and_survives_relaunch() {
    let mut app = AppHarness::launch(Options::default().empty());
    let initial = read_json(&app.paths().config_dir.join("config.json"));
    assert_eq!(initial.get("providers").and_then(Value::as_array).map(Vec::len), Some(0));
    assert_ne!(app.provider.base_url(), DEFAULT_LM_STUDIO_BASE_URL);

    app.finish_lm_studio_onboarding();

    let before = persisted_provider_state(&app);
    assert_eq!(keys_of(&before.by_provider), vec![LM_STUDIO_PROVIDER_ID.to_owned()]);
    assert_canonical_provider(&before.provider, DEFAULT_LM_STUDIO_BASE_URL);
    assert_cached_model(&before.provider_cache);
    assert!(
        app.provider.requests().iter().any(|r| r.method == "GET" && r.url == "/api/v1/models"),
        "LM Studio's native catalog was read"
    );
    app.assert_no_persisted_provider_credentials();

    let mut app = app.relaunch();
    app.wait_until("the selected model", selected_model_visible);
    assert!(app.role("dialog", "Set up Aiden").is_none());
    let after = persisted_provider_state(&app);
    assert_eq!(after.provider, before.provider);
    assert_eq!(after.provider_cache, before.provider_cache);
    app.assert_no_persisted_provider_credentials();
}

/// ts: onboarding preserves an existing keyless LM Studio profile across a full relaunch
#[test]
fn onboarding_preserves_an_existing_keyless_lm_studio_profile_across_a_full_relaunch() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let selection = |app: &AppHarness| {
        let s = app.state().settings.clone().unwrap_or_default();
        (s.last_provider_id, s.last_model)
    };
    app.wait_until("the saved selection", |a| {
        selection(a) == (Some(LM_STUDIO_PROVIDER_ID.to_owned()), Some(E2E_MODEL_ID.to_owned()))
    });
    let before = persisted_provider_state(&app);
    let base_url = app.provider.base_url();
    assert_canonical_provider(&before.provider, &base_url);
    assert_eq!(keys_of(&before.by_provider), vec![LM_STUDIO_PROVIDER_ID.to_owned()]);
    assert_cached_model(&before.provider_cache);
    let meta = before.provider_cache.get("modelMetadata").and_then(|m| m.get(E2E_MODEL_ID)).unwrap();
    assert_eq!(meta.get("toolCall").and_then(Value::as_bool), Some(true));
    assert_eq!(meta.get("reasoning").and_then(Value::as_bool), Some(false));
    assert_eq!(meta.get("contextLength").and_then(Value::as_f64), Some(32_768.0));
    assert_eq!(str_field(meta, "parameterCount"), Some("1B"));
    assert_eq!(str_field(meta, "format"), Some("Q4_K_M"));
    assert_eq!(before.local.get("seeded").and_then(Value::as_bool), Some(true));
    assert!(before.local.get("workspaces").is_some());
    assert!(before.local.get("providers").is_none());
    app.assert_no_persisted_provider_credentials();

    let mut app = app.relaunch();
    app.wait_until("the selected model", selected_model_visible);
    assert!(app.role("dialog", "Set up Aiden").is_none());
    assert_eq!(selection(&app), (Some(LM_STUDIO_PROVIDER_ID.to_owned()), Some(E2E_MODEL_ID.to_owned())));
    let after = persisted_provider_state(&app);
    assert_eq!(after.provider, before.provider);
    assert_eq!(after.provider_cache, before.provider_cache);
    app.assert_no_persisted_provider_credentials();
}
