//! port-of: renderer/shared/btw.test.ts

use aiden_extensions::btw_shared::{BtwEventPayload, BtwEventV1, BtwTerminalStatus, parse_btw_event};
use aiden_json::json;

/// ts: BTW event parser accepts the bounded protocol and rejects malformed identities
#[test]
fn btw_event_parser_accepts_the_bounded_protocol_and_rejects_malformed_identities() {
    let event = json!({
        "version": 1,
        "chatId": "chat-1",
        "requestId": "btw_request-1",
        "sequence": 2,
        "type": "terminal",
        "status": "completed",
        "answer": "A side answer",
        "contextTrimmed": false
    });
    assert_eq!(
        parse_btw_event(&event),
        Some(BtwEventV1 {
            version: 1,
            chat_id: "chat-1".to_owned(),
            request_id: "btw_request-1".to_owned(),
            sequence: 2,
            payload: BtwEventPayload::Terminal {
                status: BtwTerminalStatus::Completed,
                answer: Some("A side answer".to_owned()),
                message: None,
                context_trimmed: false,
            },
        })
    );
    assert_eq!(
        parse_btw_event(
            &json!({ "version": 1, "chatId": "../private", "requestId": "btw_request-1", "sequence": 2, "type": "terminal", "status": "completed", "answer": "A side answer", "contextTrimmed": false })
        ),
        None
    );
    assert_eq!(
        parse_btw_event(
            &json!({ "version": 1, "chatId": "chat-1", "requestId": "btw_request-1", "sequence": -1, "type": "terminal", "status": "completed", "answer": "A side answer", "contextTrimmed": false })
        ),
        None
    );
    assert_eq!(
        parse_btw_event(
            &json!({ "version": 1, "chatId": "chat-1", "requestId": "btw_request-1", "sequence": 2, "type": "terminal", "status": "completed", "answer": { "secret": true }, "contextTrimmed": false })
        ),
        None
    );
}
