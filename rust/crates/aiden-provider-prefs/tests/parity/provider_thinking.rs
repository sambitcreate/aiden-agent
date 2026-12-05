//! port-of: renderer/shared/provider-thinking.test.ts

use aiden_json::{Value, json};
use aiden_provider_prefs::thinking::{
    merge_provider_thinking_preference, normalize_provider_thinking_level, parse_provider_thinking_preferences,
};
use aiden_testkit::assert_json_eq;

/// ts: provider thinking preferences are bounded, nested, and model-specific
#[test]
fn provider_thinking_preferences_are_bounded_nested_and_model_specific() {
    let current = json!({ "opencode-go": { "ox-alpha-free": "low" } });
    assert_json_eq(
        &Value::Object(
            merge_provider_thinking_preference(Some(&current), "opencode-go", "ox-alpha-free", "max").unwrap(),
        ),
        &json!({ "opencode-go": { "ox-alpha-free": "max" } }),
    );
    assert!(parse_provider_thinking_preferences(Some(&json!({ "p": { "m": "ultra" } }))).is_err());
}

/// ts: provider thinking normalization prefers medium and stays inside declared levels
#[test]
fn provider_thinking_normalization_prefers_medium_and_stays_inside_declared_levels() {
    assert_eq!(normalize_provider_thinking_level(&["low", "high", "max"], Some("medium")), "high");
    assert_eq!(normalize_provider_thinking_level(&["low", "medium", "high"], None), "medium");
    assert_eq!(normalize_provider_thinking_level(&["high", "max"], Some("max")), "max");
}
