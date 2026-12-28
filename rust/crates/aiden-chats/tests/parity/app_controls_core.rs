//! port-of: main/services/app-controls-core.test.ts
//!
//! The cards a stored reply carries; the service is tested in `aiden-settings-service`.

use aiden_json::{Object, Value, json};
use aiden_shared::app_controls::parse_app_control_panels;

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

/// Both apps share the chat files. A newer Aiden's card is not one this version can draw, but the
/// good card beside it still shows, and saving the chat keeps both.
#[test]
fn a_card_of_a_newer_version_is_kept_on_disk_and_not_shown() {
    let mut newer = panel("newer");
    newer.insert("topic", "display-wall".into());
    newer.insert("columns", json!(3));
    let details = Value::Object({
        let mut details = panel("details");
        details.insert("topic", "appearance-details".into());
        details
    });
    let panels = json!([Value::Object(newer), details.clone()]);
    let message = json!({
        "id": "m", "role": "assistant", "content": "", "createdAt": 1, "appPanels": panels.clone(),
    });
    let stored = aiden_chats::message_fields::rebuild_stored_message(message.as_object().unwrap(), None);
    assert_eq!(stored.get("appPanels"), Some(&panels));
    let mut saved = Object::new();
    aiden_chats::message_fields::insert_stored_message_fields(&mut saved, &stored);
    assert_eq!(saved.get("appPanels"), Some(&panels));
    assert_eq!(parse_app_control_panels(stored.get("appPanels")), Some(vec![details]));
    // A bad card of a topic both know is still refused with the rest.
    let mut bad = panel("bad");
    bad.insert("fallback", "x".repeat(501).as_str().into());
    let message = json!({ "role": "assistant", "appPanels": [Value::Object(bad), Value::Object(panel("good"))] });
    let stored = aiden_chats::message_fields::rebuild_stored_message(message.as_object().unwrap(), None);
    assert_eq!(stored.get("appPanels"), None);
}
