//! port-of: main/handlers/chat-create-params.test.ts

use aiden_chat_orchestration::parse::{ParsedChatCreate, parse_chat_create};
use aiden_json::{Object, Value, json};

/// ts: public chat creation uses an exact bounded envelope
#[test]
fn public_chat_creation_uses_an_exact_bounded_envelope() {
    let envelope =
        json!({ "title": "Review", "workspaceId": "workspace-1", "providerId": "provider-1", "model": "model-1" });
    assert_eq!(
        parse_chat_create(&envelope),
        Ok(ParsedChatCreate {
            title: Some("Review".to_owned()),
            workspace_id: "workspace-1".to_owned(),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
        })
    );
    let refusal = |value: Value| parse_chat_create(&value).unwrap_err().message;
    assert!(refusal(json!({ "title": "x".repeat(121) })).contains("Invalid chat title"));
    assert!(refusal(json!({})).contains("Invalid workspace id"));
}

/// ts: chat creation rejects excess keys lazily with constant errors
#[test]
fn chat_creation_rejects_excess_keys_with_constant_errors() {
    let mut fields = Object::new();
    fields.insert("workspaceId", json!("workspace-1"));
    for index in 0..10_000 {
        fields.insert(format!("extra-{index}"), json!(index));
    }
    let error = parse_chat_create(&Value::Object(fields)).unwrap_err();
    assert_eq!(error.message, "Invalid chat creation fields.");
}
