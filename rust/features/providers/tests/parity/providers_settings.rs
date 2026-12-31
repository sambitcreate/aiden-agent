//! port-of: renderer/components/settings/providers-settings.test.tsx
//!
//! Settings → Providers. The TS IPC mock is [`FakeProvidersHost`]: it records every request and
//! answers when the test calls `respond`, so "no call was made" is a check on `requests`.

use std::collections::BTreeMap;

use aiden_feature_providers::dialogs::{KEY_INPUT, LOCAL_DIALOG};
use aiden_feature_providers::fake::{FakeProvidersHost, builtin};
use aiden_feature_providers::page::{ADVANCED_KEY, CONNECT_KEY, HINT_KEY};
use aiden_feature_providers::{
    Discovery, FoundationModelsConnectionStatus, FoundationModelsState, ProvidersReply, ProvidersRequest,
};
use aiden_json::json;
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use rune::TextEdit;

use crate::{click, dialog_open, has_text, mount};

fn anthropic(accepted: bool) -> Provider {
    let mut p = builtin("anthropic", "Anthropic", &["fixture-model"], accepted);
    p.auth_methods = Some(json!([{ "type": "api_key", "canLogin": true, "label": "API key" }]));
    p
}

fn set_key(h: &mut aiden_rune_test::Harness<FakeProvidersHost>, value: &str) {
    h.update(|s, _| {
        if let Some(d) = s.ui.key_dialog.as_mut() {
            d.key = TextEdit::new(value.to_owned()).secure();
        }
    });
    h.settle();
}

/// The app's `providers:validateOnboardingApiKey` handler.
fn answer_validation(h: &mut aiden_rune_test::Harness<FakeProvidersHost>) {
    h.update(|s, tx| {
        let Some((_, ProvidersRequest::ValidateKey { provider_id, key })) = s.last_request().cloned() else {
            panic!("expected a key validation, got {:?}", s.last_request());
        };
        assert_eq!(provider_id, "anthropic");
        let reply = if key == "accepted-fixture" {
            s.providers = Some(vec![anthropic(true)]);
            ProvidersReply::Provider(Ok(anthropic(true)))
        } else {
            ProvidersReply::Provider(Err("Key rejected".into()))
        };
        s.respond(reply, tx);
    });
    h.settle();
}

/// ts: connecting an Anthropic key retries rejection, then updates the saved connection list
#[test]
fn connecting_an_anthropic_key_retries_rejection_then_updates_the_saved_connection_list() {
    let mut h = mount(FakeProvidersHost::with_providers(vec![anthropic(false)]));
    assert!(has_text(&h, "Give Aiden a way to reply"));
    assert_eq!(h.by_key(CONNECT_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Connect AI"));
    click(&mut h, CONNECT_KEY);
    let api_key = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains("I have an API key")))
        .expect("api key method");
    h.click_node(&api_key);
    h.settle();
    let choice = h.by_role("button", "Anthropic").expect("Anthropic choice");
    h.click_node(&choice);
    h.settle();
    let input = h.by_key(KEY_INPUT).expect("key input");
    assert_eq!(crate::a11y_field(&h, KEY_INPUT, "placeholder").as_deref(), Some("Paste your API key"));
    assert_eq!(h.focused().as_deref().map(|k| k.ends_with(KEY_INPUT)), Some(true), "{:?}", input.key());
    assert!(
        !h.state().requests.iter().any(|(_, r)| matches!(
            r,
            ProvidersRequest::StartBuiltinAuth { .. }
                | ProvidersRequest::ValidateKey { .. }
                | ProvidersRequest::UpdateCatalogs
        )),
        "opening the dialog calls nothing"
    );

    set_key(&mut h, "bad-fixture");
    let validate = h.by_role("button", "Validate key").expect("Validate key");
    h.click_node(&validate);
    h.settle();
    answer_validation(&mut h);
    let alert = h.all_by_role("alert");
    assert!(!alert.is_empty(), "the rejection shows as an alert");
    assert!(has_text(&h, "Key rejected"));

    set_key(&mut h, "accepted-fixture");
    let validate = h.by_role("button", "Validate key").expect("Validate key");
    h.click_node(&validate);
    h.settle();
    answer_validation(&mut h);
    assert!(h.by_role("button", "Manage Anthropic").is_some(), "the saved connection is listed");
    assert!(!dialog_open(&h), "setup dialog should close");
    assert!(has_text(&h, "fixture-model"));
}

fn metadata(source: &str) -> ProviderModelMetadata {
    ProviderModelMetadata { source: source.to_owned(), ..ProviderModelMetadata::default() }
}

/// ts: checking an existing local server preserves overrides and manual entries, and retries an empty server
#[test]
fn checking_an_existing_local_server_preserves_overrides_and_manual_entries_and_retries_an_empty_server() {
    let provider = Provider {
        id: "custom:lmstudio".into(),
        kind: "openai".into(),
        label: "Private Studio".into(),
        base_url: "http://studio.test/v1".into(),
        needs_key: false,
        has_key: false,
        models: vec!["local".into(), "manual".into()],
        default_model: Some("local".into()),
        model_metadata: Some(BTreeMap::from([
            (
                "local".to_owned(),
                ProviderModelMetadata { overrides: Some(json!({ "contextWindow": 16000 })), ..metadata("provider") },
            ),
            ("manual".to_owned(), ProviderModelMetadata { manually_added: Some(true), ..metadata("provider") }),
        ])),
        ..Provider::default()
    };
    let mut h = mount(FakeProvidersHost::with_providers(vec![provider]));
    assert_eq!(h.by_key(CONNECT_KEY).and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Connect another AI"));
    click(&mut h, CONNECT_KEY);
    let local = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains("I run a local model")))
        .expect("local method");
    h.click_node(&local);
    h.settle();
    let studio = h.by_role("button", "LM Studio").expect("LM Studio");
    h.click_node(&studio);
    h.settle();
    let discovers = |s: &FakeProvidersHost| s.count(|r| matches!(r, ProvidersRequest::Discover { .. }));
    let saves = |s: &FakeProvidersHost| s.count(|r| matches!(r, ProvidersRequest::Save { .. }));
    assert_eq!(discovers(h.state()), 0, "opening checks nothing");

    let discovered = |models: &[&str]| Discovery {
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        model_metadata: BTreeMap::from([(
            "local".to_owned(),
            ProviderModelMetadata { reasoning: Some(true), ..metadata("provider") },
        )]),
        recommended_model: None,
    };
    click(&mut h, &format!("{LOCAL_DIALOG}-confirm"));
    h.update(|s, tx| s.respond(ProvidersReply::Discovered(Ok(discovered(&[]))), tx));
    h.settle();
    assert!(has_text(&h, "Server reached, but no chat models were found"));
    assert_eq!(saves(h.state()), 0);

    click(&mut h, &format!("{LOCAL_DIALOG}-confirm"));
    h.update(|s, tx| s.respond(ProvidersReply::Discovered(Ok(discovered(&["local"]))), tx));
    h.settle();
    let Some((_, ProvidersRequest::Save { provider: saved, .. })) = h.state().last_request().cloned() else {
        panic!("expected a save, got {:?}", h.state().last_request());
    };
    h.update(|s, tx| s.respond(ProvidersReply::Provider(Ok(saved.clone())), tx));
    h.settle();
    assert!(!dialog_open(&h), "setup dialog should close");
    assert_eq!(saved.base_url, "http://studio.test/v1");
    assert_eq!(saved.models, vec!["local".to_owned(), "manual".to_owned()]);
    let meta = saved.model_metadata.expect("metadata");
    assert_eq!(
        meta.get("local"),
        Some(&ProviderModelMetadata {
            reasoning: Some(true),
            overrides: Some(json!({ "contextWindow": 16000 })),
            ..metadata("provider")
        })
    );
    assert_eq!(meta.get("manual").and_then(|m| m.manually_added), Some(true));
}

/// ts: the page explains provider connections from hints, not dialogs
#[test]
fn the_page_explains_provider_connections_from_hints_not_dialogs() {
    let mut h = mount(FakeProvidersHost::default());
    click(&mut h, ADVANCED_KEY);
    let hint = h.by_role("button", "About provider connections").expect("hint trigger");
    assert!(hint.key().ends_with(HINT_KEY));
    h.click_node(&hint);
    h.settle();
    assert!(!h.all_by_role("tooltip").is_empty(), "the hint opens as a tooltip");
    assert!(!dialog_open(&h));
}

/// ts: an imported on-device title preference stays explicit on an unsupported host
#[test]
fn an_imported_on_device_title_preference_stays_explicit_on_an_unsupported_host() {
    let mut host = FakeProvidersHost::default();
    host.apple_foundation_models = false;
    host.chat_title_provider_id = Some("apple-foundation-models".to_owned());
    host.ui.advanced_open = true;
    let h = mount(host);
    assert!(has_text(&h, "Choose Automatic or Selected chat model to allow your selected model to generate titles"));
    let select = h.by_role("combobox", "Chat title provider").expect("Chat title provider combobox");
    assert!(select.key().ends_with("providers-chat-title-select"));
    assert!(has_text(&h, "On-device only (unavailable)"), "select should show On-device only (unavailable)");
}

/// ts: chat title generation is one row whose hint says what stays on the device
#[test]
fn chat_title_generation_is_one_row_whose_hint_says_what_stays_on_the_device() {
    let mut host = FakeProvidersHost::default();
    host.apple_foundation_models = true;
    host.chat_title_provider_id = Some("automatic".to_owned());
    host.ui.foundation_models = Some(FoundationModelsConnectionStatus {
        state: FoundationModelsState::Ready,
        detail: "Ready for private, on-device chat titles.".to_owned(),
    });
    host.ui.advanced_open = true;
    let mut h = mount(host);
    let row = h.by_role("group", "Chat title generation").expect("Chat title generation group");
    assert!(row.key().ends_with("providers-chat-title"));
    assert!(h.by_role("combobox", "Chat title provider").is_some());
    let hint = h.by_role("button", "About chat title generation").expect("About chat title generation");
    h.click_node(&hint);
    h.settle();
    let tooltips = h.all_by_role("tooltip");
    assert!(!tooltips.is_empty(), "tooltip should open");
    assert!(has_text(&h, "On-device only never sends your message to a network provider."));
}
