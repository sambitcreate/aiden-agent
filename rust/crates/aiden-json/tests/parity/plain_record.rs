//! port-of: main/shared/plain-record.test.ts
//!
//! Proxies, getters, symbols, non-enumerable properties and prototypes cannot exist in a [`Value`],
//! so what is left of the first case is that non-objects are refused and `"__proto__"` stays an
//! ordinary own key.

use aiden_json::guards::{is_plain_object, snapshot_exact_plain_record, snapshot_plain_data_record};
use aiden_json::{Value, json, parse};

/// ts: snapshotPlainRecord rejects proxies before running traps and preserves __proto__ snapshots
#[test]
fn snapshot_plain_record_rejects_non_records_and_preserves_proto_keys() {
    for value in [Value::Null, json!([]), json!("x"), json!(1), json!(true)] {
        assert!(!is_plain_object(&value), "{value:?}");
        assert_eq!(snapshot_plain_data_record(&value), None, "{value:?}");
    }
    let reserved = parse(r#"{"__proto__":{"sentinel":"kept"},"id":"ok"}"#).unwrap();
    let snapshot = snapshot_plain_data_record(&reserved).unwrap();
    assert!(!snapshot.contains_key("sentinel"));
    assert_eq!(snapshot.get("__proto__"), Some(&json!({ "sentinel": "kept" })));
    assert_eq!(snapshot.get("id"), Some(&json!("ok")));
}

/// ts: snapshotExactPlainRecord enforces required and optional key allowlists on plain data snapshots
#[test]
fn snapshot_exact_plain_record_enforces_required_and_optional_key_allowlists_on_plain_data_snapshots() {
    let exact = |value: Value| snapshot_exact_plain_record(&value, ["a"], ["b"]).map(Value::Object);
    assert_eq!(exact(json!({ "a": 1, "b": 2 })), Some(json!({ "a": 1, "b": 2 })));
    assert_eq!(exact(json!({ "a": 1 })), Some(json!({ "a": 1 })));
    assert_eq!(exact(json!({ "b": 2 })), None);
    assert_eq!(exact(json!({ "a": 1, "extra": 3 })), None);
    assert_eq!(exact(json!([1])), None);
}
