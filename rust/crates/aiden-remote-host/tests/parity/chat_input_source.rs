//! port-of: renderer/shared/chat-input-source.test.ts

use aiden_json::json;
use aiden_remote_host::chats::parse_chat_input_source;

/// ts: only the voice marker is kept; stored or wire values it does not know read as typed
#[test]
fn only_the_voice_marker_is_kept_stored_or_wire_values_it_does_not_know_read_as_typed() {
    assert_eq!(parse_chat_input_source(Some(&json!("voice"))), Some("voice"));
    assert_eq!(parse_chat_input_source(None), None);
    for value in [json!(null), json!(""), json!("Voice"), json!("dictation"), json!(1), json!({ "kind": "voice" })] {
        assert_eq!(parse_chat_input_source(Some(&value)), None, "{value:?}");
    }
}
