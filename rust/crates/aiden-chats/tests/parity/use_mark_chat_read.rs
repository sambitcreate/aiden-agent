//! port-of: renderer/lib/use-mark-chat-read.test.ts

use aiden_chats::latest_readable_message_id;
use aiden_json::json;

/// ts: read reports cover the newest persisted conversational message only
#[test]
fn read_reports_cover_the_newest_persisted_conversational_message_only() {
    assert_eq!(latest_readable_message_id(None), None);
    assert_eq!(latest_readable_message_id(Some(&[])), None);
    assert_eq!(
        latest_readable_message_id(Some(&[
            json!({ "id": "u1", "role": "user" }),
            json!({ "id": "a1", "role": "assistant" }),
            json!({ "id": "sys", "role": "system" }),
        ])),
        Some("a1".to_owned())
    );
    let tool = [json!({ "id": "tool", "role": "tool" })];
    assert_eq!(latest_readable_message_id(Some(&tool)), None);
}
