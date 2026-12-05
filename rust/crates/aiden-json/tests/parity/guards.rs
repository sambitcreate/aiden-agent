//! port-of: main/shared/guards.test.ts
//!
//! JavaScript-only inputs (`undefined`, `Date`, `Map`, class instances, inherited prototypes,
//! accessors, symbol keys, non-enumerable keys) cannot be expressed as an `aiden_json::Value`;
//! each test keeps the cases a JSON value can express.

use aiden_json::guards::{as_string, has_exact_keys, is_plain_object, is_record, snapshot_plain_data_record};
use aiden_json::{Value, json, parse};

/// ts: isRecord accepts only non-array objects
#[test]
fn is_record_accepts_only_non_array_objects() {
    assert!(is_record(&json!({})));
    for value in [Value::Null, json!([]), json!("x"), json!(1), json!(true)] {
        assert!(!is_record(&value), "{value:?}");
    }
}

/// ts: isPlainObject rejects arrays, class instances, and inherited prototypes
#[test]
fn is_plain_object_rejects_arrays_class_instances_and_inherited_prototypes() {
    assert!(is_plain_object(&json!({})));
    for value in [Value::Null, json!([]), json!("x"), json!(1), json!(true)] {
        assert!(!is_plain_object(&value), "{value:?}");
    }
}

/// ts: hasExactKeys enforces own required keys, accepts Set and empty required iterables, and rejects unknown keys
#[test]
fn has_exact_keys_enforces_own_required_keys_accepts_set_and_empty_required_iterables_and_rejects_unknown_keys() {
    let obj = |v: Value| v.as_object().cloned().unwrap();
    assert!(has_exact_keys(&obj(json!({"a": 1, "b": 2})), ["a"], ["b"]));
    assert!(has_exact_keys(&obj(json!({"a": 1})), ["a"], ["b"]));
    assert!(!has_exact_keys(&obj(json!({"b": 2})), ["a"], ["b"]));
    assert!(!has_exact_keys(&obj(json!({"a": 1, "extra": true})), ["a"], []));

    let required_set = std::collections::BTreeSet::from(["a", "b"]);
    let optional_set = std::collections::BTreeSet::from(["c"]);
    assert!(has_exact_keys(&obj(json!({"a": 1, "b": 2})), required_set.iter().copied(), optional_set.iter().copied()));
    assert!(has_exact_keys(
        &obj(json!({"a": 1, "b": 2, "c": 3})),
        required_set.iter().copied(),
        optional_set.iter().copied()
    ));
    assert!(!has_exact_keys(&obj(json!({"a": 1, "c": 3})), required_set.iter().copied(), optional_set.iter().copied()));
    assert!(!has_exact_keys(&obj(json!({"b": 2})), [], optional_set.iter().copied()));
    assert!(has_exact_keys(&obj(json!({"c": 3})), [], optional_set.iter().copied()));
    assert!(has_exact_keys(&obj(json!({})), [], optional_set.iter().copied()));

    let parsed = parse(r#"{"a":1,"__proto__":{"b":2}}"#).unwrap();
    assert!(!has_exact_keys(parsed.as_object().unwrap(), ["a"], ["b"]));
}

/// ts: asString returns the string when non-empty
#[test]
fn as_string_returns_the_string_when_non_empty() {
    assert_eq!(as_string(Some(&json!("hello")), "x").unwrap(), "hello");
    assert_eq!(as_string(Some(&json!("0")), "x").unwrap(), "0");
}

/// ts: asString rejects empty and non-string input but preserves whitespace-only strings
#[test]
fn as_string_rejects_empty_and_non_string_input_but_preserves_whitespace_only_strings() {
    let message = |v: Option<&Value>| as_string(v, "name").unwrap_err().to_string();
    assert_eq!(message(Some(&json!(""))), "Expected non-empty string for \"name\".");
    assert_eq!(message(Some(&json!(123))), "Expected non-empty string for \"name\".");
    assert_eq!(message(Some(&Value::Null)), "Expected non-empty string for \"name\".");
    assert_eq!(message(None), "Expected non-empty string for \"name\".");
    assert_eq!(as_string(Some(&json!("   ")), "x").unwrap(), "   ");
}

/// ts: snapshotPlainDataRecord rejects hostile shapes without running accessors and preserves __proto__ as own data
#[test]
fn snapshot_plain_data_record_rejects_hostile_shapes_without_running_accessors_and_preserves_proto_as_own_data() {
    assert_eq!(snapshot_plain_data_record(&Value::Null), None);
    assert_eq!(snapshot_plain_data_record(&json!([])), None);

    let plain = json!({"a": 1, "b": "two"});
    assert_eq!(snapshot_plain_data_record(&plain).map(Value::Object), Some(plain));

    let proto_payload = parse(r#"{"a":1,"__proto__":{"polluted":true}}"#).unwrap();
    let snap = snapshot_plain_data_record(&proto_payload).unwrap();
    assert!(!snap.contains_key("polluted"));
    assert!(snap.contains_key("__proto__"));
    assert_eq!(snap.get("__proto__"), Some(&json!({"polluted": true})));
}
