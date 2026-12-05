//! port-of: renderer/shared/codex-thinking.test.ts

use aiden_json::{Object, Value, json};
use aiden_provider_prefs::thinking::{CODEX, ThinkingModel};
use aiden_testkit::assert_json_eq;

fn model(reasoning: bool, map: Option<Value>) -> ThinkingModel {
    ThinkingModel { reasoning: Some(reasoning), thinking_level_map: map.and_then(|m| m.as_object().cloned()) }
}

/// ts: Codex thinking levels stay a small explicit request contract
#[test]
fn codex_thinking_levels_stay_a_small_explicit_request_contract() {
    assert_eq!(CODEX.levels, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(CODEX.default_level, "medium");
    for value in [json!("off"), json!("minimal"), json!("dynamic"), json!(""), json!(null), json!(1)] {
        assert!(!CODEX.is_level(Some(&value)), "{value:?}");
    }
}

/// ts: Codex choices expose only distinct native outcomes
#[test]
fn codex_choices_expose_only_distinct_native_outcomes() {
    assert!(CODEX.levels_for_model(&model(false, None)).is_empty());
    assert_eq!(
        CODEX.levels_for_model(&model(true, Some(json!({ "minimal": "low", "xhigh": "xhigh" })))),
        ["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        CODEX.levels_for_model(&model(
            true,
            Some(json!({ "minimal": "low", "medium": null, "xhigh": "xhigh", "max": "max" }))
        )),
        ["low", "high", "xhigh", "max"]
    );
    assert_eq!(CODEX.normalize(&["low", "medium", "high"], None), "medium");
    assert_eq!(CODEX.normalize(&["low", "high"], Some("medium")), "low");
}

/// ts: Codex thinking preferences validate and merge bounded model entries
#[test]
fn codex_thinking_preferences_validate_and_merge_bounded_model_entries() {
    assert_json_eq(
        &Value::Object(CODEX.parse_preferences(Some(&json!({ "gpt-5.4": "xhigh", "gpt-5.6-sol": "max" }))).unwrap()),
        &json!({ "gpt-5.4": "xhigh", "gpt-5.6-sol": "max" }),
    );
    let invalid = |value: Value| CODEX.parse_preferences(Some(&value)).unwrap_err().to_string();
    assert!(invalid(json!({ "gpt-5.4": "minimal" })).contains("Invalid Codex thinking preference"));
    let mut long = Object::new();
    long.insert("x".repeat(257), Value::from("low"));
    assert!(invalid(Value::Object(long)).contains("Invalid Codex thinking preference"));
    let many: Object = (0..257).map(|i| (format!("model-{i}"), Value::from("medium"))).collect();
    assert!(invalid(Value::Object(many)).contains("Too many Codex thinking preferences"));
    assert_json_eq(
        &Value::Object(CODEX.merge_preference(Some(&json!({ "gpt-5.4": "high" })), "gpt-5.6-sol", "max").unwrap()),
        &json!({ "gpt-5.4": "high", "gpt-5.6-sol": "max" }),
    );
    assert_json_eq(
        &Value::Object(
            CODEX.merge_preference(Some(&json!({ "gpt-5.4": "minimal" })), "gpt-5.6-sol", "medium").unwrap(),
        ),
        &json!({ "gpt-5.4": "minimal", "gpt-5.6-sol": "medium" }),
    );
}

/// ts: updating a full preference map preserves every unrelated model
#[test]
fn updating_a_full_preference_map_preserves_every_unrelated_model() {
    let full = Value::Object((0..256).map(|i| (format!("model-{i}"), Value::from("high"))).collect());
    let updated = CODEX.merge_preference(Some(&full), "model-0", "low").unwrap();
    assert_eq!(updated.len(), 256);
    assert_eq!(updated.get("model-0").and_then(Value::as_str), Some("low"));
    assert_eq!(updated.get("model-255").and_then(Value::as_str), Some("high"));
    let error = CODEX.merge_preference(Some(&full), "model-new", "low").unwrap_err();
    assert!(error.to_string().contains("Too many Codex thinking preferences"));
}
