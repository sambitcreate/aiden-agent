//! port-of: main/services/assistant/automation-runtime-contract.test.ts

use aiden_chat_orchestration::parse::{ChatStartMode, parse_chat_start};
use aiden_json::{Value, json};

fn params(mode: Option<&str>) -> Value {
    let mut params = json!({ "chatId": "chat-1", "providerId": "local-provider", "model": "model-1" });
    if let (Some(mode), Some(object)) = (mode, params.as_object_mut()) {
        object.insert("mode", mode.into());
    }
    params
}

/// ts: the renderer cannot request the internal unattended Assistant modes
#[test]
fn the_renderer_cannot_request_the_internal_unattended_assistant_modes() {
    assert_eq!(parse_chat_start(&params(Some("assistant"))).unwrap().mode, Some(ChatStartMode::Assistant));
    assert_eq!(parse_chat_start(&params(None)).unwrap().mode, None);
    for mode in ["assistant-automation", "assistant-unattended", "subagent"] {
        let Err(error) = parse_chat_start(&params(Some(mode))) else { panic!("{mode} was accepted") };
        assert!(error.message.contains("Invalid chat mode"), "{}", error.message);
    }
}
