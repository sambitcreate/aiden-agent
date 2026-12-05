//! port-of: renderer/lib/app-capabilities.test.ts

use aiden_json::{Value, json};
use aiden_shell_core::capabilities::{AppCapabilities, DISABLED_APP_CAPABILITIES, parse_app_capabilities};

fn parse(value: &Value) -> AppCapabilities {
    parse_app_capabilities(Some(value))
}

/// Non-`true` values a flag must reject; `None` stands for `undefined` (the key left out).
fn not_true(with_undefined: bool) -> Vec<Option<Value>> {
    let mut values = vec![Some(json!("true")), Some(json!(1)), Some(json!("1")), Some(json!({})), Some(Value::Null)];
    if with_undefined {
        values.push(None);
    }
    values
}

fn record(key: &str, value: Option<Value>, also: &[(&str, bool)]) -> Value {
    let mut object = aiden_json::Object::new();
    if let Some(value) = value {
        object.insert(key, value);
    }
    for (other, on) in also {
        object.insert(*other, Value::Bool(*on));
    }
    Value::Object(object)
}

/// ts: studio capabilities fail closed until main enables them with a literal true
#[test]
fn studio_capabilities_fail_closed() {
    let disabled = DISABLED_APP_CAPABILITIES;
    assert!(!disabled.create_images);
    assert!(!parse(&json!({})).create_images);
    for value in not_true(false) {
        assert!(!parse(&record("createImages", value.clone(), &[])).create_images, "{value:?}");
    }
}

/// ts: design mode fails closed until main enables it with a literal true
#[test]
fn design_mode_fails_closed() {
    let disabled = DISABLED_APP_CAPABILITIES;
    assert!(!disabled.design_mode);
    assert!(!parse(&json!({})).design_mode);
    for value in not_true(false) {
        assert!(!parse(&record("designMode", value.clone(), &[])).design_mode, "{value:?}");
    }
    assert_eq!(
        parse(&json!({ "designMode": true })),
        AppCapabilities { design_mode: true, ..DISABLED_APP_CAPABILITIES }
    );
}

/// ts: live apps fail closed until main enables them with a literal true
#[test]
fn live_apps_fail_closed() {
    let disabled = DISABLED_APP_CAPABILITIES;
    assert!(!disabled.design_live);
    for value in not_true(true) {
        assert!(!parse(&record("designLive", value.clone(), &[("designMode", true)])).design_live, "{value:?}");
    }
    assert_eq!(
        parse(&json!({ "designMode": true, "designLive": true })),
        AppCapabilities { design_mode: true, design_live: true, ..DISABLED_APP_CAPABILITIES }
    );
}

/// ts: a retired Design Studio capability from an older main is dropped
#[test]
fn retired_design_studio_dropped() {
    assert_eq!(parse(&json!({ "designStudio": true })), DISABLED_APP_CAPABILITIES);
}

/// ts: each studio capability is independent of the others
#[test]
fn studio_capabilities_independent() {
    assert_eq!(
        parse(&json!({ "createImages": true, "devices": true })),
        AppCapabilities { create_images: true, devices: true, ..DISABLED_APP_CAPABILITIES }
    );
}

/// ts: Bot computers fail closed and stand apart from Computer Use
#[test]
fn bot_computers_fail_closed() {
    let disabled = DISABLED_APP_CAPABILITIES;
    assert!(!disabled.bot_computers);
    for value in [Some(json!("true")), Some(json!(1)), Some(json!({})), Some(Value::Null), None] {
        assert!(!parse(&record("botComputers", value.clone(), &[("computerUse", true)])).bot_computers, "{value:?}");
    }
    assert_eq!(
        parse(&json!({ "botComputers": true })),
        AppCapabilities { bot_computers: true, ..DISABLED_APP_CAPABILITIES }
    );
}

/// ts: the app icon badge fails closed until main reports a literal true
#[test]
fn badge_fails_closed() {
    let disabled = DISABLED_APP_CAPABILITIES;
    assert!(!disabled.badge_count);
    for value in [Some(json!("true")), Some(json!(1)), Some(json!({})), Some(Value::Null), None] {
        assert!(!parse(&record("badgeCount", value.clone(), &[("dockIcon", true)])).badge_count, "{value:?}");
    }
    assert_eq!(
        parse(&json!({ "badgeCount": true })),
        AppCapabilities { badge_count: true, ..DISABLED_APP_CAPABILITIES }
    );
}
