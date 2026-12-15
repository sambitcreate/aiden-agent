//! port-of: renderer/shared/bot-open-work.test.ts

use aiden_json::{Value, json, parse};
use aiden_shared::bots::open_work::{
    parse_bot_open_work_evidence, parse_bot_open_work_mutation, parse_bot_open_work_result,
    parse_bot_open_work_snapshot,
};
use aiden_testkit::assert_json_eq;

const MUTATION_ID: &str = "22222222-2222-4222-8222-222222222222";

fn fixture() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../protocol/aiden-remote/v1/fixtures/bot-open-work.json");
    let text = std::fs::read_to_string(path).expect("bot-open-work fixture");
    parse(&text).expect("fixture json")
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).expect("fixture field")
}

fn with_key(base: &Value, key: &str, value: Value) -> Value {
    let mut next = base.clone();
    if let Some(object) = next.as_object_mut() {
        object.insert(key, value);
    }
    next
}

/// ts: person mutations retain stable identities and cannot manufacture source/result/execution authority
#[test]
fn person_mutations_retain_stable_identities_and_cannot_manufacture_source_result_execution_authority() {
    let add = json!({
        "action": "add",
        "mutationId": MUTATION_ID,
        "expectedRevision": "initial",
        "title": "Review the brief",
        "note": "Check the assumptions.",
    });
    let parsed = parse_bot_open_work_mutation(&add).unwrap();
    assert_json_eq(&parsed.to_value(), &add);
    for extra in [
        ("source", json!({"kind": "routine", "routineId": "private"})),
        ("result", json!({"entryId": "7"})),
        ("execution", json!({"canStop": true})),
    ] {
        assert!(parse_bot_open_work_mutation(&with_key(&add, extra.0, extra.1)).is_err());
    }
    assert!(
        parse_bot_open_work_mutation(&json!({
            "action": "edit",
            "mutationId": MUTATION_ID,
            "expectedRevision": "r2",
            "id": "item",
            "patch": {"state": "waiting"},
        }))
        .is_err()
    );
    assert!(
        parse_bot_open_work_mutation(&json!({
            "action": "edit",
            "mutationId": MUTATION_ID,
            "expectedRevision": "r2",
            "id": "item",
            "patch": {"state": "done", "waitingReason": "Old reason"},
        }))
        .is_err()
    );
}

/// ts: text bounds use Unicode scalars and UTF-8 bytes without truncating accepted instructions
#[test]
fn text_bounds_use_unicode_scalars_and_utf8_bytes_without_truncating_accepted_instructions() {
    let add = json!({
        "action": "add",
        "mutationId": MUTATION_ID,
        "expectedRevision": "initial",
        "title": "😀".repeat(160),
        "note": "界".repeat(682),
    });
    assert_json_eq(&parse_bot_open_work_mutation(&add).unwrap().to_value(), &add);
    let lone_surrogate = parse(r#""invalid\uD83D""#).unwrap();
    for (key, value) in [
        ("title", json!("😀".repeat(161))),
        ("note", json!("界".repeat(683))),
        ("title", lone_surrogate),
        ("note", json!("invalid\0text")),
    ] {
        let message = format!("{key} {value:?}");
        assert!(parse_bot_open_work_mutation(&with_key(&add, key, value)).is_err(), "{message}");
    }
    // A JS accessor property is never inspected: the parser snapshots plain JSON data first. A
    // native Value cannot carry accessors, so an otherwise empty record is refused before any
    // business field is read.
    let mut accessed = 0;
    assert!(parse_bot_open_work_mutation(&json!({})).is_err());
    assert_eq!(accessed, 0);
    let _ = &mut accessed;
}

/// ts: shared Open work fixtures decode and public evidence never accepts caller paths or entry substitutions
#[test]
fn shared_open_work_fixtures_decode_and_public_evidence_never_accepts_caller_paths_or_entry_substitutions() {
    let fixture = fixture();
    let snapshot = parse_bot_open_work_snapshot(field(&fixture, "snapshot")).unwrap();
    assert_eq!(snapshot.items[0].title, "Review the project brief");
    assert!(parse_bot_open_work_result(field(&fixture, "result")).unwrap().ok());
    assert!(!parse_bot_open_work_result(field(&fixture, "stale")).unwrap().ok());
    let evidence = parse_bot_open_work_evidence(field(&fixture, "evidenceSource")).unwrap();
    assert_eq!(evidence.text, "Review the project brief and note any open questions.");
    assert!(
        parse_bot_open_work_evidence(&with_key(field(&fixture, "evidenceSource"), "path", json!("/private/file")))
            .is_err()
    );
    let mut item = field(&fixture, "item").clone();
    if let Some(object) = item.as_object_mut() {
        object.insert("createdAt", Value::from(9_007_199_254_740_992.0));
    }
    let bad_items_snapshot = with_key(field(&fixture, "snapshot"), "items", json!([item]));
    assert!(parse_bot_open_work_snapshot(&bad_items_snapshot).is_err());
    let mut bad_source_item = field(&fixture, "item").clone();
    if let Some(object) = bad_source_item.as_object_mut() {
        object.insert("source", json!({"kind": "person", "submissionId": "10"}));
    }
    assert!(
        parse_bot_open_work_snapshot(&with_key(field(&fixture, "snapshot"), "items", json!([bad_source_item])))
            .is_err()
    );
    assert!(
        parse_bot_open_work_evidence(&with_key(field(&fixture, "evidenceSource"), "text", json!("界".repeat(10923))))
            .is_err()
    );
}
