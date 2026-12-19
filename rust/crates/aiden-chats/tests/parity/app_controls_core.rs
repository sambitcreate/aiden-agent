//! port-of: main/services/app-controls-core.test.ts
//!
//! The cards a stored reply carries; the service is tested in `aiden-settings-service`.

use aiden_chats::app_controls::parse_app_control_panels;
use aiden_json::{Object, Value, json};

fn panel(id: &str) -> Object {
    json!({ "version": 1, "id": id, "topic": "memory", "fallback": "Memory controls" }).as_object().cloned().unwrap()
}

fn parse(panels: Vec<Object>) -> Option<Vec<Value>> {
    parse_app_control_panels(Some(&Value::Array(panels.into_iter().map(Value::Object).collect())))
}

/// ts: viewing controls and restoring descriptors never writes preferences
#[test]
fn a_stored_descriptor_is_restored_without_any_setting_in_it() {
    assert_eq!(parse(vec![panel("panel")]), Some(vec![Value::Object(panel("panel"))]));
}

/// ts: portable profile rejects executable or malformed descriptors and operations
#[test]
fn portable_profile_rejects_executable_or_malformed_descriptors() {
    let mut executable = panel("id");
    executable.insert("on", json!({ "mount": "execute" }));
    assert_eq!(parse(vec![executable]), None);
    assert_eq!(parse(vec![panel("id"), panel("id")]), None);
    assert_eq!(parse((0..5).map(|n| panel(&n.to_string())).collect()), None);
}
