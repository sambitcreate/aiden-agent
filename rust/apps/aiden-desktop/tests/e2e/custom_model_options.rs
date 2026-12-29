//! port-of: tests/e2e/custom-model-options.spec.ts

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, E2E_MODEL_DISPLAY_NAME, E2E_MODEL_ID, Options};
use aiden_fake_provider::CapturedRequest;
use aiden_feature_providers::dialogs::EDITOR_URL;
use aiden_feature_providers::model_options::{ADD_MODEL_INPUT, LLAMA_CPP_CLASSIFIER_SWITCH};
use aiden_json::Value;

const DIALOG: &str = "Configure LM Studio (local)";
const CONFIGURE_KEY: &str = "provider-manage-custom:lmstudio";

fn last_user_text(request: &CapturedRequest) -> Option<String> {
    if request.url != "/v1/chat/completions" {
        return None;
    }
    let messages = request.body.get("messages")?.as_array()?;
    let user = messages.iter().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("user"))?;
    let content = user.get("content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_owned());
    }
    let parts = content.as_array()?;
    Some(parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""))
}

pub(crate) fn open_providers(app: &mut AppHarness) {
    app.finish_lm_studio_onboarding();
    crate::open_settings_section(app, aiden_settings_core::SettingsSection::Providers);
}

fn scroll_dialog_to(app: &mut AppHarness, key: &str) {
    const BODY_KEY: &str = "provider-editor-body";
    // Let a disclosure that just opened finish its height animation, as Playwright waits for a stable box.
    app.h.advance(1000.0);
    app.pump();
    for _ in 0..8 {
        let Some(node) = app.h.by_key(key) else { return };
        let Some(body) = app.h.by_key(BODY_KEY) else { return };
        let [_, ny, _, nh] = node.info.rect;
        let [_, by, _, bh] = body.info.rect;
        let mid_y = ny + nh * 0.5;
        if mid_y >= by + 8.0 && mid_y <= by + bh - 8.0 {
            return;
        }
        let target_y = by + bh * 0.5;
        let delta = target_y - mid_y;
        app.h.wheel(BODY_KEY, delta);
        app.pump();
    }
}

pub(crate) fn click_in_dialog(app: &mut AppHarness, key: &str) {
    scroll_dialog_to(app, key);
    app.click_key(key);
}

fn fill_in_dialog(app: &mut AppHarness, key: &str, value: &str) {
    scroll_dialog_to(app, key);
    app.fill(key, value);
}

pub(crate) fn open_model_options(app: &mut AppHarness) {
    app.click_key(CONFIGURE_KEY);
    app.wait_until("editor dialog", |a| a.role("dialog", DIALOG).is_some());
    click_in_dialog(app, "provider-editor-advanced");
    app.wait_until("Model options button", |a| a.h.by_key("provider-editor-model-options-toggle").is_some());
    click_in_dialog(app, "provider-editor-model-options-toggle");
    app.wait_until("custom-model-options section", |a| a.h.by_key("custom-model-options").is_some());
}

fn expand_model(app: &mut AppHarness, model_id: &str) {
    let key = format!("provider-model-summary-{model_id}");
    app.wait_until("model summary", |a| a.h.by_key(&key).is_some());
    click_in_dialog(app, &key);
}

fn switch_checked(app: &AppHarness, label: &str) -> bool {
    app.has_state("switch", label, "checked")
}

fn spinbutton_value(app: &AppHarness, key: &str) -> String {
    app.h.by_key(key).and_then(|n| n.info.text.clone()).unwrap_or_default()
}

/// The visible text inside `key` (`locator.toHaveText`): its text descendants, in order.
fn text_of(app: &AppHarness, key: &str) -> String {
    let node = app.h.by_key(key).unwrap_or_else(|| panic!("{key} is rendered"));
    app.h
        .elements()
        .iter()
        .filter(|e| e.path.starts_with(&format!("{}/", node.info.path)) && !e.exiting)
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join("")
}

fn wait_discover_enabled(app: &mut AppHarness) {
    click_in_dialog(app, "provider-editor-discover");
    app.wait_until("Discover models enabled", |a| {
        a.button("Discover models").is_some() && !a.is_disabled("button", "Discover models")
    });
}

pub(crate) fn save_and_wait_hidden(app: &mut AppHarness) {
    app.click_button("Save");
    app.wait_until("editor dialog hidden", |a| a.role("dialog", DIALOG).is_none());
}

/// ts: custom model options survive save and rediscovery, and can be reset
#[test]
fn custom_model_options_survive_save_and_rediscovery_and_can_be_reset() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    open_model_options(&mut app);
    expand_model(&mut app, E2E_MODEL_ID);

    let vision_key = format!("provider-model-opt-{E2E_MODEL_ID}-vision");
    let open_weights_key = format!("provider-model-opt-{E2E_MODEL_ID}-openWeights");
    let reset_key = format!("provider-model-reset-{E2E_MODEL_ID}");
    let vision_label = format!("{E2E_MODEL_ID}: Vision");
    let open_weights_label = format!("{E2E_MODEL_ID}: Open weights");
    let max_images_key = format!("provider-model-num-{E2E_MODEL_ID}-maxImages");
    let ctx_key = format!("provider-model-num-{E2E_MODEL_ID}-contextLength");

    assert!(switch_checked(&app, &vision_label), "Vision starts checked");

    fill_in_dialog(&mut app, &max_images_key, "0");
    assert!(!switch_checked(&app, &vision_label), "maxImages=0 unchecks Vision");
    assert!(
        app.h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Text only for this connection"))),
        "Text only for this connection shown when maxImages=0"
    );

    click_in_dialog(&mut app, &vision_key);
    assert_eq!(spinbutton_value(&app, &max_images_key), "", "enabling Vision clears maxImages=0");
    assert!(switch_checked(&app, &vision_label), "Vision is checked");

    click_in_dialog(&mut app, &vision_key);
    assert!(!switch_checked(&app, &vision_label), "Vision toggled off");
    click_in_dialog(&mut app, &open_weights_key);
    fill_in_dialog(&mut app, &ctx_key, "8192");
    fill_in_dialog(&mut app, &max_images_key, "2");
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    expand_model(&mut app, E2E_MODEL_ID);
    assert!(!switch_checked(&app, &vision_label), "Vision=false survived save");
    assert_eq!(spinbutton_value(&app, &ctx_key), "8192", "contextLength survived save");

    wait_discover_enabled(&mut app);
    assert!(!switch_checked(&app, &vision_label), "Vision=false survived rediscovery");

    fill_in_dialog(&mut app, &ctx_key, "");
    let placeholder_visible = app.h.by_key(&ctx_key).and_then(|n| n.info.text.clone()).unwrap_or_default();
    assert_eq!(placeholder_visible, "", "cleared context length input is empty");
    // The detected context length (32768) is retained in metadata as the placeholder.
    let meta_ctx = app
        .state()
        .providers_ui
        .editor
        .as_ref()
        .and_then(|e| e.model_metadata.get(E2E_MODEL_ID))
        .and_then(|m| m.context_length);
    assert_eq!(meta_ctx, Some(32_768.0), "detected contextLength placeholder is 32768");

    click_in_dialog(&mut app, &reset_key);
    assert!(switch_checked(&app, &vision_label), "Use detected capabilities restores Vision");
    assert!(!switch_checked(&app, &open_weights_label), "Use detected capabilities resets Open weights");

    fill_in_dialog(&mut app, ADD_MODEL_INPUT, "manual-private-model");
    click_in_dialog(&mut app, "provider-editor-add-model-btn");
    expand_model(&mut app, "manual-private-model");
    let manual_ctx_key = "provider-model-num-manual-private-model-contextLength";
    fill_in_dialog(&mut app, manual_ctx_key, "7777");
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    wait_discover_enabled(&mut app);
    assert!(
        app.h.by_key("provider-model-summary-manual-private-model").is_some(),
        "manual-private-model survives rediscovery"
    );

    fill_in_dialog(&mut app, EDITOR_URL, "http://127.0.0.1:1/v1");
    fill_in_dialog(&mut app, ADD_MODEL_INPUT, "manual-without-discovery");
    click_in_dialog(&mut app, "provider-editor-add-model-btn");
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    fill_in_dialog(&mut app, EDITOR_URL, "http://127.0.0.1:2/v1");
    fill_in_dialog(&mut app, ADD_MODEL_INPUT, "manual-without-discovery");
    click_in_dialog(&mut app, "provider-editor-add-model-btn");
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    assert!(
        app.h.by_key("provider-model-summary-manual-without-discovery").is_some(),
        "manual-without-discovery persisted"
    );
    expand_model(&mut app, "manual-private-model");
    assert_eq!(
        spinbutton_value(&app, manual_ctx_key),
        "7777",
        "manual-private-model contextLength survived URL change and manual add"
    );
}

/// ts: local classifier capability is off by default and survives provider save
#[test]
fn local_classifier_capability_is_off_by_default_and_survives_provider_save() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);
    open_model_options(&mut app);

    let cap = "Enable llama.cpp classification";
    assert!(!switch_checked(&app, cap), "classifier capability starts off");
    click_in_dialog(&mut app, LLAMA_CPP_CLASSIFIER_SWITCH);
    assert!(switch_checked(&app, cap), "classifier capability toggled on");
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    assert!(switch_checked(&app, cap), "classifier capability survived save");

    // Local -> Hosted disables and unchecks.
    click_in_dialog(&mut app, "provider-editor-deployment");
    click_in_dialog(&mut app, "provider-editor-deployment-hosted");
    assert!(app.is_disabled("switch", cap), "Hosted disables classifier switch");
    assert!(!switch_checked(&app, cap), "Hosted unchecks classifier switch");

    // Hosted -> Local re-enables.
    click_in_dialog(&mut app, "provider-editor-deployment");
    click_in_dialog(&mut app, "provider-editor-deployment-local");
    assert!(!app.is_disabled("switch", cap), "Local re-enables classifier switch");
    click_in_dialog(&mut app, LLAMA_CPP_CLASSIFIER_SWITCH);
    assert!(switch_checked(&app, cap), "classifier switch re-checked");

    // OpenAI-compatible -> Anthropic-compatible disables and unchecks.
    click_in_dialog(&mut app, "provider-editor-kind");
    click_in_dialog(&mut app, "provider-editor-kind-anthropic");
    assert!(app.is_disabled("switch", cap), "Anthropic-compatible disables classifier switch");
    assert!(!switch_checked(&app, cap), "Anthropic-compatible unchecks classifier switch");

    // Anthropic-compatible -> OpenAI-compatible re-enables; discover before saving.
    click_in_dialog(&mut app, "provider-editor-kind");
    click_in_dialog(&mut app, "provider-editor-kind-openai");
    assert!(!app.is_disabled("switch", cap), "OpenAI-compatible re-enables classifier switch");
    wait_discover_enabled(&mut app);
    save_and_wait_hidden(&mut app);

    open_model_options(&mut app);
    assert!(!switch_checked(&app, cap), "classifier capability remains unchecked after save");
}

/// The request that `prompt` sent, as its whole text and its tools.
fn sent(app: &AppHarness, prompt: &str) -> (String, usize) {
    let requests = app.provider.requests();
    // The title request repeats the prompt too, after the chat's own.
    let request = requests.iter().find(|r| last_user_text(r).as_deref() == Some(prompt)).expect("the chat's request");
    let tools = request.body.get("tools").and_then(Value::as_array).map_or(0, <[Value]>::len);
    (aiden_json::to_string(&request.body), tools)
}

/// `applyCustomModelToolPolicy` (`main/services/custom-model-options.ts`): the switch reaches the provider, and a
/// new chat's prompt speaks of no tool.
#[test]
fn a_model_with_tool_calling_off_gets_no_tools_and_hears_of_none() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().with_workspace("aiden-e2e-workspace"));
    app.finish_lm_studio_onboarding();
    app.send("With tools");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    let (body, tools) = sent(&app, "With tools");
    assert!(tools > 5 && body.contains("<available_skills>") && body.contains("read_file"), "{tools} tools");

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    open_model_options(&mut app);
    expand_model(&mut app, E2E_MODEL_ID);
    let label = format!("{E2E_MODEL_ID}: Tool calling");
    let key = format!("provider-model-opt-{E2E_MODEL_ID}-toolCall");
    if !switch_checked(&app, &label) {
        click_in_dialog(&mut app, &key);
    }
    click_in_dialog(&mut app, &key);
    assert!(!switch_checked(&app, &label), "Tool calling is off");
    save_and_wait_hidden(&mut app);
    app.click_button("Back to app");

    app.send("Same chat, no tools");
    app.wait_until("the second request", |a| {
        a.provider.requests().iter().any(|r| last_user_text(r).as_deref() == Some("Same chat, no tools"))
    });
    assert_eq!(sent(&app, "Same chat, no tools").1, 0, "a chat that had tools sends none now");

    app.click_button("New Agent");
    app.send("New chat, no tools");
    app.wait_until("the third request", |a| {
        a.provider.requests().iter().any(|r| last_user_text(r).as_deref() == Some("New chat, no tools"))
    });
    let (body, tools) = sent(&app, "New chat, no tools");
    assert_eq!(tools, 0);
    for name in ["<available_skills>", "read_file", "web_search", "ask_user_question", "workspace_artifact"] {
        assert!(!body.contains(name), "the prompt still speaks of {name}: {body}");
    }
}

/// ts: custom GLM effort selector persists and sends every supported thinking mode
#[test]
fn custom_glm_effort_selector_persists_and_sends_every_supported_thinking_mode() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    open_providers(&mut app);

    let open_options = |app: &mut AppHarness| {
        open_model_options(app);
        expand_model(app, E2E_MODEL_ID);
    };

    let selector_key = format!("provider-model-effort-control-{E2E_MODEL_ID}");
    let levels_key = format!("provider-model-effort-levels-{E2E_MODEL_ID}");
    let reasoning_label = format!("{E2E_MODEL_ID}: Reasoning");

    open_options(&mut app);
    assert_eq!(text_of(&app, &selector_key), "Not configured", "effort selector starts Not configured");
    click_in_dialog(&mut app, &selector_key);
    click_in_dialog(&mut app, &format!("provider-model-effort-opt-{E2E_MODEL_ID}-glm"));
    assert!(switch_checked(&app, &reasoning_label), "choosing GLM / vLLM enables Reasoning");

    click_in_dialog(&mut app, &levels_key);
    for (label, expected) in
        [("None", true), ("Low", true), ("Medium", false), ("High", true), ("Extra high", false), ("Max", true)]
    {
        assert_eq!(
            app.has_state("menuitemcheckbox", label, "checked"),
            expected,
            "initial GLM effort level {label} checked={expected}"
        );
    }

    click_in_dialog(&mut app, &format!("provider-model-effort-level-{E2E_MODEL_ID}-medium"));
    click_in_dialog(&mut app, &format!("provider-model-effort-level-{E2E_MODEL_ID}-xhigh"));
    let high_key = format!("provider-model-effort-level-{E2E_MODEL_ID}-high");
    scroll_dialog_to(&mut app, &high_key);
    app.h.focus(&high_key);
    app.pump();
    app.press("Space");
    assert!(!app.has_state("menuitemcheckbox", "High", "checked"), "Space unchecked High");
    app.press("Escape");
    assert_eq!(
        text_of(&app, &levels_key),
        "None, Low, Medium, Extra high, Max",
        "supported levels button summarizes checked items"
    );

    save_and_wait_hidden(&mut app);
    open_options(&mut app);
    assert_eq!(text_of(&app, &selector_key), "GLM / vLLM", "GLM / vLLM persisted");
    assert_eq!(text_of(&app, &levels_key), "None, Low, Medium, Extra high, Max", "effort levels persisted");

    wait_discover_enabled(&mut app);
    assert_eq!(text_of(&app, &selector_key), "GLM / vLLM", "GLM / vLLM survived rediscovery");

    // Narrow viewport (430x850) fit check.
    app.resize((430.0, 850.0));
    scroll_dialog_to(&mut app, &selector_key);
    let sel_node = app.h.by_key(&selector_key).expect("effort selector at 430px");
    let [x, _, w, _] = sel_node.info.rect;
    assert!(x >= 0.0 && x + w <= 430.0, "effort selector fits in 430px viewport: {:?}", sel_node.info.rect);
    scroll_dialog_to(&mut app, &levels_key);
    let lvl_node = app.h.by_key(&levels_key).expect("supported levels at 430px");
    let [x, y, w, h] = lvl_node.info.rect;
    assert!(x >= 0.0 && x + w <= 430.0, "supported levels fits in 430px viewport: {:?}", lvl_node.info.rect);
    // `scrollHeight <= clientHeight`: the wrapped summary text is not clipped by the button.
    for e in
        app.h.elements().iter().filter(|e| e.path.starts_with(&format!("{}/", lvl_node.info.path)) && e.text.is_some())
    {
        let [_, ty, _, th] = e.rect;
        assert!(
            ty >= y - 0.5 && ty + th <= y + h + 0.5,
            "supported levels text fits its button: {:?} in {:?}",
            e.rect,
            lvl_node.info.rect
        );
        assert!(!e.text_cut, "supported levels text is not cut");
    }
    click_in_dialog(&mut app, &levels_key);
    assert_eq!(app.all("menuitemcheckbox").len(), 6, "all 6 effort levels listed");
    app.press("Escape");
    app.resize((1280.0, 900.0));

    save_and_wait_hidden(&mut app);
    app.click_button("Show sidebar");
    app.click_button("Back to app");
    app.click_button("New Agent");

    let controls_label = "LM Studio (local) thinking level";
    app.wait_until("thinking radiogroup", |a| a.role("radiogroup", controls_label).is_some());
    let group = app.role("radiogroup", controls_label).expect("thinking radiogroup");
    let radios = app.within(&group.info.path, "radio");
    assert_eq!(radios.len(), 5, "5 supported effort levels in composer");
    assert!(app.role("radio", "Thinking: high effort").is_none(), "high effort was unchecked");

    let expected_modes: [(&str, Value); 5] = [
        ("low", aiden_json::json!({ "enable_thinking": true, "reasoning_effort": "low" })),
        ("medium", aiden_json::json!({ "enable_thinking": true, "reasoning_effort": "medium" })),
        ("xhigh", aiden_json::json!({ "enable_thinking": true, "reasoning_effort": "xhigh" })),
        ("max", aiden_json::json!({ "enable_thinking": true, "reasoning_effort": "max" })),
        ("off", aiden_json::json!({ "enable_thinking": false })),
    ];
    for (level, expected) in &expected_modes {
        let radio_label =
            if *level == "off" { "Thinking: off".to_owned() } else { format!("Thinking: {level} effort") };
        let radio_key = aiden_feature_models::thinking::radio_key("composer-thinking", level);
        // `controls.hover()`, then focus holds the group open while the click selects.
        app.h.hover("composer-thinking");
        app.h.focus(&radio_key);
        app.h.advance(500.0);
        app.pump();
        app.click_key(&radio_key);
        assert!(app.has_state("radio", &radio_label, "checked"), "{radio_label} is checked");

        let prompt = format!("Custom effort check {level}");
        app.fill("composer-input", &prompt);
        app.click_button("Send message");
        app.wait_until("captured request for effort level", |a| {
            a.provider.requests().iter().any(|r| last_user_text(r).as_deref() == Some(prompt.as_str()))
        });
        let reqs = app.provider.requests();
        let req = reqs
            .iter()
            .rev()
            .find(|r| last_user_text(r).as_deref() == Some(prompt.as_str()))
            .expect("captured completion request");
        let body = req.body.as_object().expect("request body object");
        assert_eq!(body.get("chat_template_kwargs"), Some(expected), "chat_template_kwargs for level {level}");
        assert_eq!(body.get("reasoning_effort"), None, "top-level reasoning_effort omitted for GLM");
        app.wait_until("turn finishes", |a| {
            a.role("radiogroup", controls_label).is_some() && !a.is_disabled("radiogroup", controls_label)
        });
    }

    // Remember max effort across relaunch, then reset and verify no stale effort leaks.
    let max_key = aiden_feature_models::thinking::radio_key("composer-thinking", "max");
    app.h.hover("composer-thinking");
    app.h.focus(&max_key);
    app.h.advance(500.0);
    app.pump();
    app.click_key(&max_key);
    assert!(app.has_state("radio", "Thinking: max effort", "checked"));

    let mut app = app.relaunch();
    app.wait_until("max effort after relaunch", |a| a.has_state("radio", "Thinking: max effort", "checked"));

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    open_options(&mut app);
    click_in_dialog(&mut app, &format!("provider-model-reset-{E2E_MODEL_ID}"));
    assert_eq!(
        text_of(&app, &format!("provider-model-effort-control-{E2E_MODEL_ID}")),
        "Not configured",
        "reset restores Not configured"
    );
    save_and_wait_hidden(&mut app);
    app.click_button("Back to app");
    assert!(app.role("radiogroup", controls_label).is_none(), "thinking radiogroup hidden after reset");

    let prompt = "Custom effort reset check";
    app.fill("composer-input", prompt);
    app.click_button("Send message");
    app.wait_until("captured reset request", |a| {
        a.provider.requests().iter().any(|r| last_user_text(r).as_deref() == Some(prompt))
    });
    let reqs = app.provider.requests();
    let req = reqs.iter().rev().find(|r| last_user_text(r).as_deref() == Some(prompt)).expect("captured reset request");
    let body = req.body.as_object().expect("reset body object");
    assert_eq!(body.get("chat_template_kwargs"), None, "chat_template_kwargs omitted after reset");
    assert_eq!(body.get("reasoning_effort"), None, "reasoning_effort omitted after reset");

    let _ = E2E_MODEL_DISPLAY_NAME;
}
