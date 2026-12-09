//! port-of: renderer/shared/generative-ui-theme.test.ts

use aiden_genui_core::theme::{
    GENERATIVE_UI_DEFAULT_THEME_VARS, GENERATIVE_UI_THEME_VARIABLES, default_theme_vars,
    sanitize_generative_ui_theme_vars, sanitize_generative_ui_theme_vars_map,
};
use aiden_json::{Value, json};
use indexmap::IndexMap;

/// ts: theme vars keep allowlisted names with safe values only
#[test]
fn theme_vars_keep_allowlisted_names_with_safe_values_only() {
    let out = sanitize_generative_ui_theme_vars(&json!({
        "--accent": "#0B7DE5",
        "--status-green-surface": "rgba(30, 160, 90, 0.16)",
        "--status-warning-surface": "rgb(255 176 32 / 0.080)",
        "--radius-card": "12px",
        "--ui-font-size": "14px",
        "--font-ui-family": "\n    -apple-system, BlinkMacSystemFont, \"SF Pro Text\",\n    system-ui, sans-serif",
        "--motion-easing": "cubic-bezier(0.16, 1, 0.3, 1)",
        "--text-primary": "red; background: url(https://evil)",
        "--font-code-family": "x}body{display:none",
        "--surface-well": "url(data:x)",
        "--not-allowed": "#000000",
        "--chart-1": "oklch(0.7 0.1 250)",
        "--chart-2": ""
    }));
    let expected: IndexMap<String, String> = [
        ("--accent", "#0b7de5"),
        ("--status-green-surface", "rgba(30, 160, 90, 0.16)"),
        ("--status-warning-surface", "rgb(255 176 32 / 0.080)"),
        ("--radius-card", "12px"),
        ("--ui-font-size", "14px"),
        ("--font-ui-family", r#"-apple-system, BlinkMacSystemFont, "SF Pro Text", system-ui, sans-serif"#),
        ("--motion-easing", "cubic-bezier(0.16, 1, 0.3, 1)"),
        ("--chart-1", "oklch(0.7 0.1 250)"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    assert_eq!(out, expected);
}

/// ts: non-object input yields no vars
#[test]
fn non_object_input_yields_no_vars() {
    assert!(sanitize_generative_ui_theme_vars(&Value::Null).is_empty());
    assert!(sanitize_generative_ui_theme_vars(&json!(["--accent", "#fff"])).is_empty());
    assert!(sanitize_generative_ui_theme_vars(&json!({ "--accent": 5 })).is_empty());
}

/// ts: the allowlist includes the categorical chart series
#[test]
fn the_allowlist_includes_the_categorical_chart_series() {
    for i in 1..=8 {
        let key = format!("--chart-{i}");
        assert!(GENERATIVE_UI_THEME_VARIABLES.contains(&key.as_str()));
    }
}

/// ts: every default theme variable passes sanitization and includes Aiden semantic fills and motion
#[test]
fn every_default_theme_variable_passes_sanitization_and_includes_aiden_semantic_fills_and_motion() {
    let sanitized = sanitize_generative_ui_theme_vars_map(GENERATIVE_UI_DEFAULT_THEME_VARS);
    assert_eq!(sanitized, default_theme_vars());
    assert_eq!(sanitized.get("--text-primary").map(String::as_str), Some("#3d3f41"));
    assert_eq!(sanitized.get("--text-secondary").map(String::as_str), Some("#535862"));
    assert_eq!(sanitized.get("--accent").map(String::as_str), Some("#006ad6"));
    assert_eq!(sanitized.get("--fill-danger").map(String::as_str), Some("#b63129"));
    assert_eq!(sanitized.get("--fill-danger-foreground").map(String::as_str), Some("#ffffff"));
    assert_eq!(sanitized.get("--motion-fast-duration").map(String::as_str), Some("120ms"));
    assert_eq!(sanitized.get("--motion-decelerate-easing").map(String::as_str), Some("cubic-bezier(0, 0, 0.2, 1)"));
}
