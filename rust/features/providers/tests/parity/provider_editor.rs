//! port-of: renderer/components/settings/provider-editor.test.tsx

use aiden_feature_providers::ProvidersReply;
use aiden_feature_providers::ProvidersRequest;
use aiden_feature_providers::dialogs::{self, EDITOR_KEY, EDITOR_NAME, EDITOR_URL};
use aiden_feature_providers::fake::{FakeProvidersHost, provider};
use aiden_json::json;
use aiden_provider_prefs::types::Provider;

use crate::{a11y_field, click, has_text, mount_tall, text_in};

fn lab() -> Provider {
    Provider {
        default_model: Some("large".to_owned()),
        ..provider("custom-lab", "Lab server", "http://127.0.0.1:8080/v1", &["small", "large"], true, false)
    }
}

fn open(host: FakeProvidersHost) -> aiden_rune_test::Harness<FakeProvidersHost> {
    let mut h = mount_tall(host);
    h.update(|s, tx| dialogs::open_editor(s, lab(), None, tx));
    h.settle();
    h
}

/// ts: every connection control is named by its row, so it can be found and read on its own
#[test]
fn every_connection_control_is_named_by_its_row_so_it_can_be_found_and_read_on_its_own() {
    let mut h = open(FakeProvidersHost::with_providers(vec![lab()]));
    assert!(!h.all_by_role("dialog").is_empty());
    let value = |h: &aiden_rune_test::Harness<FakeProvidersHost>, key: &str| a11y_field(h, key, "value");
    for (key, name, text) in [(EDITOR_NAME, "Name", "Lab server"), (EDITOR_URL, "Base URL", "http://127.0.0.1:8080/v1")]
    {
        assert_eq!(h.by_key(key).unwrap().name(), Some(name));
        assert_eq!(value(&h, key).as_deref(), Some(text));
    }
    assert_eq!(h.by_key(EDITOR_KEY).unwrap().name(), Some("API key"));
    assert!(h.state().ui.editor.as_ref().unwrap().api_key.is_secure(), "the API key is never shown");
    assert!(h.by_role("combobox", "Authentication").is_some());
    assert!(has_text(&h, "API key"));
    let default_model = h.by_role("combobox", "Default model").expect("Default model");
    assert!(text_in(&h, default_model.key()).to_lowercase().contains("large"));
    click(&mut h, "provider-editor-advanced");
    let format = h.by_role("combobox", "API format").expect("API format");
    assert!(text_in(&h, format.key()).contains("OpenAI-compatible"));
    let deployment = h.by_role("combobox", "Deployment").expect("Deployment");
    assert!(text_in(&h, deployment.key()).contains("Local"));
}

/// The default model offers visible models, and keeps a hidden saved one readable.
#[test]
fn the_default_model_offers_visible_models_and_marks_a_hidden_saved_one() {
    let mut host = FakeProvidersHost::with_providers(vec![lab()]);
    host.hidden = Some(json!({ "custom-lab": { "defaultVisibility": "shown", "exceptions": ["large"] } }));
    let mut h = open(host);
    let trigger = h.by_role("combobox", "Default model").unwrap();
    assert!(text_in(&h, trigger.key()).ends_with("· Hidden"));
    h.click_node(&trigger);
    h.settle();
    click(&mut h, "provider-editor-default-model-small");
    assert_eq!(h.state().ui.editor.as_ref().unwrap().default_model.as_deref(), Some("small"));
    assert!(h.by_key("provider-editor-default-model-options").is_none());
}

/// A chosen icon is normalized once and can be dropped again.
#[test]
fn a_chosen_icon_is_normalized_once_and_can_be_dropped_again() {
    let mut h = open(FakeProvidersHost::with_providers(vec![lab()]));
    click(&mut h, "provider-editor-advanced");
    assert!(h.by_role("button", "Choose image").is_some());
    h.update(|s, _| dialogs::artwork_chosen(s, "icon.png", &vec![0; 512 * 1024 + 1]));
    assert!(h.state().requests.is_empty(), "an oversized file is refused before it is read");
    h.update(|s, _| {
        dialogs::artwork_chosen(s, "icon.png", b"png");
        dialogs::artwork_chosen(s, "icon.png", b"png");
    });
    h.settle();
    assert_eq!(h.state().count(|r| matches!(r, ProvidersRequest::NormalizeArtwork { .. })), 1);
    assert!(h.by_role("button", "Normalizing…").is_some());
    h.update(|s, tx| s.respond(ProvidersReply::Artwork(Ok(json!({ "mimeType": "image/png" }))), tx));
    h.settle();
    assert!(h.by_role("button", "Replace").is_some());
    click(&mut h, "provider-editor-artwork-default");
    assert_eq!(h.state().ui.editor.as_ref().unwrap().provider.artwork, None);
}

/// rust-only: llama.cpp classification keeps its second sentence behind an info button (#1180)
#[test]
fn llama_cpp_classification_keeps_the_rest_behind_an_info_button() {
    let mut h = open(FakeProvidersHost::with_providers(vec![lab()]));
    h.update(|s, _| {
        let editor = s.ui.editor.as_mut().unwrap();
        (editor.advanced_open, editor.more_options_open) = (true, true);
    });
    h.settle();
    let rest = "No models are downloaded or loaded by this option.";
    assert!(has_text(&h, "Makes saved models available to the classifier tool with your approval."));
    assert!(!has_text(&h, rest));
    let hint = h.by_role("button", "About llama.cpp classification").expect("info button").key().to_owned();
    h.focus(&hint);
    h.press("Enter");
    assert!(has_text(&h, rest));
    h.press("Escape");
    assert!(!has_text(&h, rest));
    assert!(!h.all_by_role("dialog").is_empty(), "Escape closes the hint, not the editor");
}
