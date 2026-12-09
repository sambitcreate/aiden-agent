//! port-of: main/handlers/chat-ui-visual-state.test.ts

use aiden_chats::{AppendMeta, NewChat};
use aiden_genui_core::aiden_ui::parse_ui_visual_state_update;
use aiden_json::{Value, json};

use crate::support::{Scratch, id, messages, store};

fn visual() -> Value {
    json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-abc",
        "title": "Board",
        "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0", "c": [{ "t": "Text", "k": "0.0", "c": [{ "t": "#text", "k": "0.0.0", "s": "Hi" }] }] },
        "state": { "tab": "a" },
        "fallbackText": "Hi"
    })
}

/// ts: a visual's local state update is parsed strictly
#[test]
fn a_visuals_local_state_update_is_parsed_strictly() {
    let parsed = parse_ui_visual_state_update(&json!({
        "chatId": "c",
        "messageId": "m",
        "visualId": "ui-abc",
        "state": { "tab": "b", "seats": 5 }
    }))
    .unwrap();
    assert_eq!(parsed.chat_id, "c");
    assert_eq!(parsed.message_id, "m");
    assert_eq!(parsed.visual_id, "ui-abc");
    assert_eq!(parsed.state.get("tab"), Some(&serde_json::json!("b")));
    assert_eq!(parsed.state.get("seats"), Some(&serde_json::json!(5)));

    for bad in [
        Value::Null,
        json!({ "chatId": "c", "messageId": "m", "visualId": "ui-abc" }),
        json!({ "chatId": "c", "messageId": "m", "visualId": "ui-abc", "state": [] }),
        json!({ "chatId": "c", "messageId": "m", "visualId": "", "state": {} }),
        json!({ "chatId": "c", "messageId": "m", "visualId": "ui-abc", "state": { "prompt": "x" } }),
        json!({ "chatId": "c", "messageId": "m", "visualId": "ui-abc", "state": { "note": "x".repeat(5000) } }),
    ] {
        assert!(parse_ui_visual_state_update(&bad).is_err(), "{bad:?}");
    }
}

/// ts: the store keeps a visual's latest local state and refuses everything else
#[test]
fn the_store_keeps_a_visuals_latest_local_state_and_refuses_everything_else() {
    let dir = Scratch::new("aiden-ui-state-");
    let st = store(dir.path());
    let chat = st
        .create(NewChat {
            title: Some("State".into()),
            workspace_id: Some("w".into()),
            provider_id: Some("p".into()),
            model: Some("m".into()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = id(&chat);
    st.append_message(&chat_id, &json!({ "role": "user", "content": "Show it" }), AppendMeta::default()).unwrap();
    let with_visual = st
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Here", "uiVisuals": [visual()] }),
            AppendMeta::default(),
        )
        .unwrap();
    let msgs = messages(&with_visual);
    let user_id = msgs[0].get("id").and_then(Value::as_str).unwrap().to_owned();
    let assistant_id = msgs[1].get("id").and_then(Value::as_str).unwrap().to_owned();

    assert!(st.update_ui_visual_state(&chat_id, &assistant_id, "ui-abc", &json!({ "tab": "b" })).unwrap());
    let reread = store(dir.path()).get(&chat_id).unwrap().unwrap();
    let reread_msgs = messages(&reread);
    let state =
        reread_msgs[1].get("uiVisuals").and_then(Value::as_array).and_then(|v| v.first()).and_then(|v| v.get("state"));
    assert_eq!(state, Some(&json!({ "tab": "b" })));

    assert!(!st.update_ui_visual_state(&chat_id, &assistant_id, "ui-missing", &json!({ "tab": "c" })).unwrap());
    assert!(!st.update_ui_visual_state(&chat_id, &user_id, "ui-abc", &json!({ "tab": "c" })).unwrap());
    assert!(!st.update_ui_visual_state("no-chat", &assistant_id, "ui-abc", &json!({ "tab": "c" })).unwrap());
}
