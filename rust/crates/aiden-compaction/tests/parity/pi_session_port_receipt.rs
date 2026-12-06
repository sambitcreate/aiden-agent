//! port-of: main/services/pi-session-port.test.ts
//!
//! The migration receipt parser half; the projector view half lives in
//! `aiden-agent-runtime/tests/parity/pi_session_port.rs`.

use aiden_compaction::migration::{INVALID_RECEIPT, parse_pi_session_migration_receipt};
use aiden_json::{Value, json};

fn valid() -> Value {
    json!({
        "version": 1,
        "chatId": "chat-1",
        "oldFormat": "pi-session-v3",
        "newFormat": "pi-session-v4",
        "sourceSha256": "a".repeat(64),
        "promotedPath": "/private/new.jsonl",
        "backupPath": "/private/old.jsonl.backup",
        "counts": { "entries": 5, "messages": 2, "compactions": 1, "customEntries": 2, "abandonedEntries": 0 },
        "validation": "passed",
        "createdAt": "2026-08-31T12:00:00.000Z",
    })
}

fn with(mut value: Value, key: &str, replace: Value) -> Value {
    value.as_object_mut().unwrap().insert(key, replace);
    value
}

fn counts(mut value: Value, key: &str, replace: Value) -> Value {
    value.as_object_mut().unwrap().get_mut("counts").unwrap().as_object_mut().unwrap().insert(key, replace);
    value
}

/// ts: migration receipt parser accepts metadata and rejects transcript-shaped fields
#[test]
fn migration_receipt_parser_accepts_metadata_and_rejects_transcript_shaped_fields() {
    assert_eq!(parse_pi_session_migration_receipt(&valid()).unwrap(), valid());
    for malformed in [
        with(valid(), "transcript", Value::from("private")),
        counts(valid(), "entries", Value::from(1.0)),
        counts(valid(), "abandonedEntries", Value::from(6.0)),
        with(valid(), "newFormat", Value::from("pi-session-v3")),
        with(valid(), "backupPath", Value::from("/private/new.jsonl")),
    ] {
        assert_eq!(parse_pi_session_migration_receipt(&malformed), Err(INVALID_RECEIPT.to_owned()), "{malformed:?}");
    }
}
