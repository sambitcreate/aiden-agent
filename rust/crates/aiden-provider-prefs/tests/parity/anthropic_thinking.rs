//! port-of: renderer/shared/anthropic-thinking.test.ts

use aiden_json::{Object, Value, json};
use aiden_provider_prefs::thinking::{ANTHROPIC, ThinkingModel};
use aiden_testkit::assert_json_eq;

fn model(reasoning: bool, map: Option<Value>) -> ThinkingModel {
    ThinkingModel { reasoning: Some(reasoning), thinking_level_map: map.and_then(|m| m.as_object().cloned()) }
}

/// ts: exposes only distinct Claude effort choices supported by the model
#[test]
fn exposes_only_distinct_claude_effort_choices_supported_by_the_model() {
    assert_eq!(ANTHROPIC.levels_for_model(&model(true, None)), ["off", "low", "medium", "high"]);
    assert_eq!(
        ANTHROPIC.levels_for_model(&model(true, Some(json!({ "xhigh": "xhigh", "max": "max" })))),
        ["off", "low", "medium", "high", "xhigh", "max"]
    );
    assert!(ANTHROPIC.levels_for_model(&model(false, None)).is_empty());
}

/// ts: uses high by default and treats always-on thinking as hideable
#[test]
fn uses_high_by_default_and_treats_always_on_thinking_as_hideable() {
    let levels = ANTHROPIC.levels_for_model(&model(true, Some(json!({ "off": null, "xhigh": "xhigh", "max": "max" }))));
    assert_eq!(ANTHROPIC.normalize(&levels, None), "high");
    assert!(!ANTHROPIC.can_disable(&model(true, Some(json!({ "off": null })))));
}

/// ts: validates persisted Anthropic choices
#[test]
fn validates_persisted_anthropic_choices() {
    assert_json_eq(
        &Value::Object(ANTHROPIC.parse_preferences(Some(&json!({ "claude-opus-4-8": "xhigh" }))).unwrap()),
        &json!({ "claude-opus-4-8": "xhigh" }),
    );
    let error = ANTHROPIC.parse_preferences(Some(&json!({ "claude-opus-4-8": "minimal" }))).unwrap_err();
    assert!(error.to_string().contains("Invalid Anthropic thinking preference"));
}

/// ts: updating a full preference map preserves every unrelated model
#[test]
fn updating_a_full_preference_map_preserves_every_unrelated_model() {
    let full: Object = (0..256).map(|i| (format!("model-{i}"), Value::from("high"))).collect();
    let full = Value::Object(full);
    let updated = ANTHROPIC.merge_preference(Some(&full), "model-0", "low").unwrap();
    assert_eq!(updated.len(), 256);
    assert_eq!(updated.get("model-0").and_then(Value::as_str), Some("low"));
    assert_eq!(updated.get("model-255").and_then(Value::as_str), Some("high"));
    let error = ANTHROPIC.merge_preference(Some(&full), "model-new", "low").unwrap_err();
    assert!(error.to_string().contains("Too many Anthropic thinking preferences"));
}
