//! port-of: renderer/shared/chat-input-source.test.ts
//!
//! The strict form guards a saved message's metadata (`parseChatAppend`).

use aiden_chat_orchestration::parse::{ChatInputSource, ParseError, parse_chat_append};
use aiden_json::{Value, json};

fn source_of(meta: &Value) -> Result<Option<ChatInputSource>, ParseError> {
    parse_chat_append(Some(&json!("chat-1")), Some(&json!({ "role": "user", "content": "Hi" })), Some(meta))
        .map(|parsed| parsed.input_source)
}

/// ts: an IPC envelope may omit the marker but never send another value
#[test]
fn an_ipc_envelope_may_omit_the_marker_but_never_send_another_value() {
    let turn = "4b1f0c4e-9a6f-4c57-9a55-0f8f4d1f1c11";
    assert_eq!(source_of(&json!({ "turnId": turn })).unwrap(), None);
    assert_eq!(source_of(&json!({ "turnId": turn, "inputSource": "voice" })).unwrap(), Some(ChatInputSource::Voice));
    for value in [json!("dictation"), json!(null)] {
        let error = source_of(&json!({ "turnId": turn, "inputSource": value })).unwrap_err();
        assert!(error.to_string().contains("input source"), "{error}");
    }
}
