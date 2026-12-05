//! port-of: main/services/bounded-json.test.ts
//!
//! JavaScript-only shapes (cycles, sparse arrays, accessors, `Date`, `Map`, `undefined`,
//! functions, bigints, symbols) cannot be built as an `aiden_json::Value`; the non-JSON number
//! cases (`NaN`, `Infinity`) can, and are kept.

use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size, worst_case_json_size};
use aiden_json::{Value, json, parse, to_string};

const ROOMY: JsonCopyBounds = JsonCopyBounds { max_nodes: 1000, max_depth: 16, max_size: 100_000, measure: utf8_size };

/// ts: plain JSON is copied exactly into detached null-prototype containers
#[test]
fn plain_json_is_copied_exactly_into_detached_null_prototype_containers() {
    let shared = json!({"tag": "reused"});
    let source = json!({"text": "héllo", "count": -0.5, "flag": false, "none": null,
        "list": [1, "two", [shared.clone(), shared.clone()]], "nested": {"shared": shared}});
    let copy = copy_bounded_json(&source, &ROOMY).unwrap();
    assert_eq!(to_string(&copy), to_string(&source));
    assert_eq!(copy_bounded_json(&json!("just a string"), &ROOMY), Some(json!("just a string")));
}

/// ts: non-JSON shapes are rejected whole and accessors never run
#[test]
fn non_json_shapes_are_rejected_whole_and_accessors_never_run() {
    for number in [f64::NAN, f64::INFINITY] {
        let mut value = json!({"value": 0});
        value.as_object_mut().unwrap().insert("value", Value::Number(number));
        assert_eq!(copy_bounded_json(&value, &ROOMY), None);
    }
}

/// ts: node, depth and size bounds each reject oversized input
#[test]
fn node_depth_and_size_bounds_each_reject_oversized_input() {
    let deep = |levels: usize| {
        let mut value = json!("leaf");
        for _ in 0..levels {
            value = Value::Array(vec![value]);
        }
        value
    };
    assert!(copy_bounded_json(&deep(16), &ROOMY).is_some());
    assert_eq!(copy_bounded_json(&deep(17), &ROOMY), None);
    assert!(copy_bounded_json(&Value::Array(vec![json!(0); 999]), &ROOMY).is_some());
    assert_eq!(copy_bounded_json(&Value::Array(vec![json!(0); 1000]), &ROOMY), None);
    let block = Value::Array(vec![json!(0); 400]);
    assert_eq!(copy_bounded_json(&Value::Array(vec![block.clone(), block.clone(), block]), &ROOMY), None);
}

/// ts: the string measure decides the size budget
#[test]
fn the_string_measure_decides_the_size_budget() {
    let accented = Value::from("é".repeat(1000));
    let bytes = JsonCopyBounds { max_size: 2002, ..ROOMY };
    assert_eq!(copy_bounded_json(&accented, &bytes), Some(accented.clone()));
    assert_eq!(copy_bounded_json(&accented, &JsonCopyBounds { max_size: 2001, ..bytes }), None);
    assert_eq!(copy_bounded_json(&accented, &JsonCopyBounds { measure: worst_case_json_size, ..bytes }), None);
    assert_eq!(
        copy_bounded_json(&accented, &JsonCopyBounds { max_size: 6002, measure: worst_case_json_size, ..bytes }),
        Some(accented.clone())
    );
    let keyed: Value = Value::Object([("é".repeat(1000), json!(1))].into_iter().collect());
    assert_eq!(copy_bounded_json(&keyed, &JsonCopyBounds { max_size: 2004, ..ROOMY }), None);
    assert!(copy_bounded_json(&keyed, &JsonCopyBounds { max_size: 2050, ..ROOMY }).is_some());
}

/// ts: ordinary objects keep Object.prototype while __proto__ stays an own key
#[test]
fn ordinary_objects_keep_object_prototype_while_proto_stays_an_own_key() {
    let source = parse(r#"{"__proto__": {"polluted": true}, "nested": {"value": 1}}"#).unwrap();
    let copy = copy_bounded_json(&source, &ROOMY).unwrap();
    assert_eq!(copy.get("polluted"), None);
    assert_eq!(to_string(&copy), r#"{"__proto__":{"polluted":true},"nested":{"value":1}}"#);
    assert_eq!(copy_bounded_json(&json!({"a": [1, {"b": "c"}]}), &ROOMY), Some(json!({"a": [1, {"b": "c"}]})));
}
