//! port-of: renderer/components/settings/custom-model-options.test.tsx

use std::collections::BTreeMap;

use aiden_feature_providers::dialogs;
use aiden_feature_providers::fake::{FakeProvidersHost, provider};
use aiden_json::{Value, json};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_rune_test::Harness;

use crate::{click, mount_tall, states, text_in};

const SUMMARY: &str = "provider-model-summary-private";

/// The editor's Model options for one private model saved with these overrides.
fn render(overrides: Option<Value>, kind: &str) -> Harness<FakeProvidersHost> {
    let metadata = ProviderModelMetadata {
        name: Some("Private model".to_owned()),
        vision: Some(false),
        reasoning: Some(false),
        tool_call: Some(true),
        overrides,
        ..ProviderModelMetadata::new("provider")
    };
    let saved = Provider {
        kind: kind.to_owned(),
        model_metadata: Some(BTreeMap::from([("private".to_owned(), metadata)])),
        ..provider("custom:lab", "Lab", "http://127.0.0.1:8080/v1", &["private"], false, false)
    };
    let mut h = mount_tall(FakeProvidersHost::with_providers(vec![saved.clone()]));
    h.update(|s, tx| dialogs::open_editor(s, saved, None, tx));
    h.settle();
    click(&mut h, "provider-editor-advanced");
    click(&mut h, "provider-editor-model-options-toggle");
    h
}

fn open_model(h: &mut Harness<FakeProvidersHost>) {
    h.update(|s, _| {
        s.ui.editor.as_mut().unwrap().expanded_models.insert("private".to_owned());
    });
    h.settle();
}

fn vision_on(h: &mut Harness<FakeProvidersHost>) -> bool {
    open_model(h);
    assert_eq!(h.by_key("provider-model-opt-private-vision").unwrap().name(), Some("private: Vision"));
    states(h, "provider-model-opt-private-vision").iter().any(|state| state == "checked" || state == "toggled")
}

/// ts: private model summary and switches distinguish text-only from explicitly enabled images
#[test]
fn private_model_summary_and_switches_distinguish_text_only_from_explicitly_enabled_images() {
    let mut initial = render(None, "openai");
    assert!(text_in(&initial, SUMMARY).contains("Text only"));
    assert!(initial.by_key("provider-model-opt-private-vision").is_none(), "the model starts collapsed");
    assert!(!vision_on(&mut initial));

    let mut enabled = render(Some(json!({ "vision": true, "reasoning": true })), "openai");
    assert!(text_in(&enabled, SUMMARY).contains("Images enabled"));
    assert!(vision_on(&mut enabled));

    let mut disabled = render(Some(json!({ "vision": true, "maxImages": 0 })), "openai");
    assert!(text_in(&disabled, SUMMARY).contains("Text only"));
    assert!(!vision_on(&mut disabled));
}

const FORMAT: &str = "provider-model-effort-control-private";

/// ts: effort format is a labeled setting with explicit server presets
#[test]
fn effort_format_is_a_labeled_setting_with_explicit_server_presets() {
    let mut h = render(Some(json!({ "reasoning": true, "effortControl": "glm" })), "openai");
    open_model(&mut h);
    let control = h.by_role("combobox", "private: Effort request format").expect("effort format");
    assert!(text_in(&h, control.key()).contains("GLM / vLLM"));

    let mut plain = render(None, "openai");
    open_model(&mut plain);
    assert!(text_in(&plain, FORMAT).contains("Not configured"));

    let mut incompatible = render(Some(json!({ "effortControl": "glm" })), "anthropic");
    open_model(&mut incompatible);
    assert!(states(&incompatible, FORMAT).contains(&"disabled".to_owned()));
}

const LEVELS: &str = "provider-model-effort-levels-private";

/// ts: supported effort multi-select summarizes a per-model subset and disables without a format
#[test]
fn supported_effort_multi_select_summarizes_a_per_model_subset_and_disables_without_a_format() {
    let chosen =
        json!({ "reasoning": true, "effortControl": "openai", "effortLevels": ["off", "medium", "xhigh", "max"] });
    let mut h = render(Some(chosen), "openai");
    open_model(&mut h);
    assert_eq!(h.by_key(LEVELS).unwrap().name(), Some("private: Supported effort levels"));
    assert_eq!(text_in(&h, LEVELS), "None, Medium, Extra high, Max");
    assert!(!states(&h, LEVELS).contains(&"disabled".to_owned()));
    assert_eq!(crate::a11y_field(&h, LEVELS, "hasPopup").as_deref(), Some("menu"));

    let mut empty = render(None, "openai");
    open_model(&mut empty);
    assert!(states(&empty, LEVELS).contains(&"disabled".to_owned()));
}
