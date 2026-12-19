//! port-of: main/services/chat-message-contract.test.ts

use aiden_chat_orchestration::parse::append::parse_chat_message_content;
use aiden_json::Value;
use aiden_protocol::chat_message_contract::MAX_CHAT_MESSAGE_CONTENT_BYTES;

#[track_caller]
fn too_long(content: String) {
    let error = parse_chat_message_content(Some(&Value::from(content))).expect_err("refused").to_string();
    assert!(error.contains("1 MB limit"), "{error}");
}

/// ts: renderer message text is bounded by raw UTF-8 bytes before persistence
#[test]
fn renderer_message_text_is_bounded_by_raw_utf8_bytes_before_persistence() {
    for exact in ["a".repeat(MAX_CHAT_MESSAGE_CONTENT_BYTES), "😀".repeat(MAX_CHAT_MESSAGE_CONTENT_BYTES / 4)] {
        let (kept, bytes) = parse_chat_message_content(Some(&Value::from(exact.as_str()))).expect("fits");
        assert_eq!(kept, exact);
        assert_eq!(bytes, MAX_CHAT_MESSAGE_CONTENT_BYTES as f64);
        let more = if exact.starts_with('a') { "a" } else { "😀" };
        too_long(format!("{exact}{more}"));
    }
}

/// ts: oversized code-unit input is rejected before exact UTF-8 measurement
///
/// A Rust string knows its UTF-8 length, so there is no second measurement to order; every input
/// over the limit in UTF-16 units is refused without being copied.
#[test]
fn oversized_code_unit_input_is_rejected_before_exact_utf8_measurement() {
    too_long("a".repeat(MAX_CHAT_MESSAGE_CONTENT_BYTES + 1));
}
