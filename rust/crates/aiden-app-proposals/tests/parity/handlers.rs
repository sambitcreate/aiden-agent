//! `main/handlers/app-proposals.test.ts`: chat ownership and submitted-secret bounds.

use aiden_app_proposals::*;
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

fn view() -> ProposalView {
    ProposalView {
        chat_id: "chat-1".to_owned(),
        workspace_id: Some("ws-1".to_owned()),
        ..ProposalView::new("prop_1", ProposalKind::SystemSpending, "Update Spending Limits", "Save limits.")
    }
}

fn chat(workspace: Option<&str>, extra: Value) -> Value {
    let mut chat = json!({
        "id": "chat-1",
        "messages": [{ "role": "assistant", "appProposals": [aiden_json::to_value(&view().reference()).unwrap()] }]
    });
    let object = chat.as_object_mut().unwrap();
    if let Some(workspace) = workspace {
        object.insert("workspaceId", json!(workspace));
    }
    for (key, value) in extra.as_object().unwrap() {
        object.insert(key.clone(), value.clone());
    }
    chat
}

#[test]
fn a_card_belongs_only_to_the_ordinary_chat_and_workspace_that_shows_it() {
    let check = |chat_id: &str, chat: Option<Value>| {
        owned_proposal(Some(&view()), "prop_1", chat_id, chat.as_ref().and_then(Value::as_object))
    };
    assert_eq!(check("chat-1", Some(chat(Some("ws-1"), json!({})))), Ok(Some("ws-1".to_owned())));
    assert!(check("chat-other", Some(chat(Some("ws-1"), json!({})))).unwrap_err().contains("does not belong"));
    assert!(
        check("chat-1", Some(chat(Some("ws-1"), json!({ "botId": "bot-1" })))).unwrap_err().contains("unavailable")
    );
    // An ordinary chat may be stored with an empty Bot.
    for none in [json!(null), json!("")] {
        assert_eq!(check("chat-1", Some(chat(Some("ws-1"), json!({ "botId": none })))), Ok(Some("ws-1".to_owned())));
    }
    assert!(check("chat-1", None).unwrap_err().contains("unavailable"));
    let no_reference = chat(Some("ws-1"), json!({ "messages": [{ "role": "assistant", "content": "nothing here" }] }));
    assert!(check("chat-1", Some(no_reference)).unwrap_err().contains("does not belong"));
    assert!(check("chat-1", Some(chat(Some("ws-other"), json!({})))).unwrap_err().contains("workspace changed"));
    assert!(check("chat-1", Some(chat(None, json!({})))).unwrap_err().contains("workspace changed"));
}

#[test]
fn submitted_secrets_stay_inside_the_wire_bounds() {
    let nine: aiden_json::Object = (0..9).map(|i| (format!("k{i}"), json!("v"))).collect();
    let message = |value: Value| parse_secrets(&value).unwrap_err();
    assert!(message(Value::Object(nine)).contains("Too many secret fields"));
    assert!(message(aiden_json::parse(r#"{"__proto__":"evil"}"#).unwrap()).contains("Invalid secret field key"));
    assert!(message(json!({ ("a".repeat(65)): "val" })).contains("Invalid secret field key"));
    assert!(message(json!({ "a": 1 })).contains("Invalid secret field value"));
    assert!(message(json!({ "a": "x".repeat(16_385) })).contains("too large"));
    assert!(message(json!({ "a": "x".repeat(15_000), "b": "y".repeat(10_000) })).contains("too large"));
    assert!(message(json!([])).contains("Invalid proposal secrets payload"));
    assert_eq!(parse_secrets(&json!({ "apiKey": "v" })).unwrap().get("apiKey"), Some("v"));
}
