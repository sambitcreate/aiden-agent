//! port-of: renderer/shared/google-thinking.test.ts

use aiden_json::{Object, Value, json};
use aiden_provider_prefs::thinking::{GOOGLE, ThinkingModel};
use aiden_testkit::assert_json_eq;

fn model(reasoning: bool, map: Option<Value>) -> ThinkingModel {
    ThinkingModel { reasoning: Some(reasoning), thinking_level_map: map.and_then(|m| m.as_object().cloned()) }
}

/// ts: Google thinking levels stay a small explicit request contract
#[test]
fn google_thinking_levels_stay_a_small_explicit_request_contract() {
    assert_eq!(GOOGLE.levels, ["off", "low", "medium", "high", "xhigh"]);
    assert_eq!(GOOGLE.default_level, "off");
    for value in [json!("minimal"), json!("max"), json!("dynamic"), json!(""), json!(null), json!(1)] {
        assert!(!GOOGLE.is_level(Some(&value)), "{value:?}");
    }
}

/// ts: Google thinking preferences validate model ids, values, and size
#[test]
fn google_thinking_preferences_validate_model_ids_values_and_size() {
    assert_json_eq(
        &Value::Object(
            GOOGLE
                .parse_preferences(Some(&json!({ "gemini-2.5-pro": "high", "gemini-3-flash-preview": "low" })))
                .unwrap(),
        ),
        &json!({ "gemini-2.5-pro": "high", "gemini-3-flash-preview": "low" }),
    );
    let invalid = |value: Option<&Value>| GOOGLE.parse_preferences(value).unwrap_err().to_string();
    assert!(invalid(Some(&json!(null))).contains("Invalid Google thinking preferences"));
    assert!(invalid(Some(&json!({ "gemini-2.5-pro": "dynamic" }))).contains("Invalid Google thinking preference"));
    let mut long = Object::new();
    long.insert("x".repeat(257), Value::from("low"));
    assert!(invalid(Some(&Value::Object(long))).contains("Invalid Google thinking preference"));
    let many = Value::Object((0..257).map(|i| (format!("model-{i}"), Value::from("off"))).collect());
    assert!(invalid(Some(&many)).contains("Too many Google thinking preferences"));
}

/// ts: Google thinking choices expose only distinct native outcomes
#[test]
fn google_thinking_choices_expose_only_distinct_native_outcomes() {
    assert!(GOOGLE.levels_for_model(&model(false, None)).is_empty());
    assert_eq!(GOOGLE.levels_for_model(&model(true, None)), ["off", "low", "medium", "high"]);
    assert_eq!(
        GOOGLE.levels_for_model(&model(
            true,
            Some(json!({ "off": null, "minimal": null, "low": "LOW", "medium": null, "high": "HIGH" }))
        )),
        ["off", "low", "high"]
    );
    assert_eq!(
        GOOGLE.levels_for_model(&model(
            true,
            Some(json!({ "off": null, "minimal": "MINIMAL", "low": null, "medium": null, "high": "HIGH" }))
        )),
        ["off", "high"]
    );
    assert_eq!(
        GOOGLE.levels_for_model(&model(
            true,
            Some(json!({ "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh", "max": null }))
        )),
        ["off", "low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        GOOGLE.levels_for_model(&model(
            true,
            Some(json!({ "off": null, "minimal": null, "low": "low", "medium": "medium", "high": "high", "xhigh": null, "max": null }))
        )),
        ["off", "low", "medium", "high"]
    );
    assert!(GOOGLE.can_disable(&model(true, None)));
    assert!(!GOOGLE.can_disable(&model(true, Some(json!({ "off": null })))));
    assert_eq!(GOOGLE.normalize(&["off", "low", "high"], Some("medium")), "off");
}

/// ts: one preference mutation preserves current and opaque future model values
#[test]
fn one_preference_mutation_preserves_current_and_opaque_future_model_values() {
    assert_json_eq(
        &Value::Object(
            GOOGLE.merge_preference(Some(&json!({ "gemini-2.5-pro": "high" })), "gemini-2.5-flash", "low").unwrap(),
        ),
        &json!({ "gemini-2.5-pro": "high", "gemini-2.5-flash": "low" }),
    );
    assert_json_eq(
        &Value::Object(
            GOOGLE.merge_preference(Some(&json!({ "gemini-2.5-pro": "invalid" })), "gemini-2.5-flash", "low").unwrap(),
        ),
        &json!({ "gemini-2.5-pro": "invalid", "gemini-2.5-flash": "low" }),
    );
}

/// ts: updating a full preference map preserves every unrelated model
#[test]
fn updating_a_full_preference_map_preserves_every_unrelated_model() {
    let full = Value::Object((0..256).map(|i| (format!("model-{i}"), Value::from("high"))).collect());
    let updated = GOOGLE.merge_preference(Some(&full), "model-0", "low").unwrap();
    assert_eq!(updated.len(), 256);
    assert_eq!(updated.get("model-0").and_then(Value::as_str), Some("low"));
    assert_eq!(updated.get("model-255").and_then(Value::as_str), Some("high"));
    let error = GOOGLE.merge_preference(Some(&full), "model-new", "low").unwrap_err();
    assert!(error.to_string().contains("Too many Google thinking preferences"));
}
