//! port-of: main/services/chat-orchestration/result-schema.test.ts

use std::sync::Arc;

use aiden_core::{Clock as _, SystemClock};

use aiden_chat_orchestration::child_chats::result_schema::{
    RESULT_MAX_BYTES, RESULT_SCHEMA_MAX_BYTES, check_result, compile_result_schema, is_storable_result_schema,
};
use aiden_json::{Object, Value};

fn sample_schema() -> Value {
    aiden_json::json!({
        "type": "object",
        "properties": {
            "files": { "type": "array", "items": { "type": "string" } },
            "passed": { "type": "boolean" }
        },
        "required": ["files", "passed"],
        "additionalProperties": false
    })
}

fn nest(levels: usize) -> Value {
    let mut schema = aiden_json::json!({ "type": "string" });
    for _ in 0..levels {
        schema = aiden_json::json!({ "anyOf": [schema] });
    }
    schema
}

fn tree(depth: usize, fan: usize, leaf: Value) -> Value {
    let mut defs = Object::new();
    defs.insert(format!("d{depth}"), leaf);
    for level in 0..depth {
        let refs: Vec<Value> =
            (0..fan).map(|_| aiden_json::json!({ "$ref": format!("#/$defs/d{}", level + 1) })).collect();
        defs.insert(format!("d{level}"), aiden_json::json!({ "anyOf": refs }));
    }
    Value::Object(defs)
}

fn branching(depth: usize, width: usize) -> Value {
    aiden_json::json!({
        "$defs": tree(depth, width, aiden_json::json!({ "type": "string" })),
        "$ref": "#/$defs/d0"
    })
}

/// ts: a result that matches is accepted, and one that doesn't names the field to fix
#[test]
fn a_result_that_matches_is_accepted_and_one_that_doesnt_names_the_field_to_fix() {
    let schema = sample_schema();
    assert_eq!(check_result(&schema, Some(&aiden_json::json!({ "files": ["a.ts"], "passed": true }))), Ok(()));
    let err1 = check_result(&schema, Some(&aiden_json::json!({ "files": "a.ts", "passed": true }))).unwrap_err();
    assert!(err1.contains("/files must be array"), "got: {err1}");
    let err2 = check_result(&schema, Some(&aiden_json::json!({ "files": [] }))).unwrap_err();
    assert!(err2.contains("/passed is required"), "got: {err2}");
    let err3 =
        check_result(&schema, Some(&aiden_json::json!({ "files": [], "passed": true, "extra": 1 }))).unwrap_err();
    assert!(err3.contains("/extra is not allowed"), "got: {err3}");
    let err4 = check_result(&schema, None).unwrap_err();
    assert!(err4.contains("needs a result"), "got: {err4}");
}

/// ts: a schema that refers outside itself, is too large or doesn't compile is refused
#[test]
fn a_schema_that_refers_outside_itself_is_too_large_or_doesnt_compile_is_refused() {
    assert!(compile_result_schema(&sample_schema()).is_ok());
    assert!(
        compile_result_schema(&aiden_json::json!({ "$defs": { "n": { "type": "number" } }, "$ref": "#/$defs/n" }))
            .is_ok()
    );
    assert!(
        compile_result_schema(
            &aiden_json::json!({ "definitions": { "n": { "type": "number" } }, "$ref": "#/definitions/n" })
        )
        .is_ok()
    );

    let loop_err =
        compile_result_schema(&aiden_json::json!({ "type": "object", "properties": { "child": { "$ref": "#" } } }))
            .unwrap_err();
    assert!(loop_err.contains("refs must not loop"), "got: {loop_err}");

    let defs_loop = aiden_json::json!({
        "$defs": {
            "a": { "$ref": "#/$defs/b" },
            "b": { "anyOf": [{ "type": "string" }, { "$ref": "#/$defs/a" }] }
        },
        "$ref": "#/$defs/a"
    });
    assert!(compile_result_schema(&defs_loop).is_err());
    assert!(!is_storable_result_schema(&defs_loop));

    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "remote $ref",
            aiden_json::json!({ "$ref": "https://example.com/schema.json" }),
            "; https://example.com/schema.json isn't",
        ),
        (
            "nested remote $ref",
            aiden_json::json!({ "properties": { "a": { "$ref": "other.json#/a" } } }),
            "other.json#/a isn't",
        ),
        (
            "pointer into another keyword",
            aiden_json::json!({ "properties": { "a": { "$ref": "#/properties/b" } } }),
            "#/properties/b isn't",
        ),
        (
            "escaped pointer",
            aiden_json::json!({ "$defs": { "a/b": {} }, "$ref": "#/$defs/a~1b" }),
            "#/$defs/a~1b isn't",
        ),
        ("anchor", aiden_json::json!({ "$ref": "#thing" }), "#thing isn't"),
        ("nested too deeply", nest(70), "nested more than 64 levels"),
        ("too large", aiden_json::json!({ "description": "x".repeat(RESULT_SCHEMA_MAX_BYTES) }), "larger than 16 KB"),
        ("not an object", aiden_json::json!([1, 2]), "must be a JSON Schema object"),
        ("won't compile", aiden_json::json!({ "type": "not-a-type" }), "doesn't compile"),
    ];
    for (name, schema, needle) in cases {
        let err = compile_result_schema(&schema).unwrap_err();
        assert!(err.contains(needle), "{name}: expected {needle:?} in {err:?}");
        // `/may only refer to .*; https:\/\/example\.com\/schema\.json isn't/u`.
        if name == "remote $ref" {
            let at = err.find("may only refer to ").unwrap_or_else(|| panic!("{name}: {err:?}"));
            assert!(err[at..].contains(needle), "{name}: {err:?}");
        }
    }
}

/// ts: a schema with a regular expression anywhere is refused, so a crafted pattern can't freeze Aiden
#[test]
fn a_schema_with_a_regular_expression_anywhere_is_refused() {
    let nested =
        aiden_json::json!({ "type": "object", "properties": { "id": { "type": "string", "pattern": "^(a+)+$" } } });
    let keyed = aiden_json::json!({ "type": "object", "patternProperties": { "^x": { "type": "string" } } });
    let names = aiden_json::json!({ "type": "object", "propertyNames": { "pattern": "^[a-z]+$" } });
    let deep = aiden_json::json!({
        "type": "object",
        "$defs": { "item": { "anyOf": [{ "type": "string", "pattern": "(.*a){20}" }] } },
        "properties": { "item": { "$ref": "#/$defs/item" } }
    });
    for (schema, keyword) in
        [(&nested, "pattern"), (&keyed, "patternProperties"), (&names, "pattern"), (&deep, "pattern")]
    {
        let err = compile_result_schema(schema).unwrap_err();
        assert!(err.contains(&format!("can't contain the key \"{keyword}\"")), "got: {err}");
        assert!(!is_storable_result_schema(schema));
    }

    let value_named =
        aiden_json::json!({ "type": "object", "properties": { "kind": { "type": "string", "enum": ["pattern"] } } });
    assert!(compile_result_schema(&value_named).is_ok());
    assert_eq!(check_result(&value_named, Some(&aiden_json::json!({ "kind": "pattern" }))), Ok(()));

    let field_named = aiden_json::json!({ "type": "object", "properties": { "pattern": { "type": "string" } } });
    assert!(compile_result_schema(&field_named).unwrap_err().contains("even as a property name"));

    let started = SystemClock::new();
    assert!(check_result(&nested, Some(&aiden_json::json!({ "id": format!("{}!", "a".repeat(28)) }))).is_err());
    assert!(started.monotonic().as_millis() < 1_000);
}

/// ts: a pattern hidden in data keywords, $defs names or dependentSchemas is refused, and a ref can't reach it
#[test]
fn a_pattern_hidden_in_data_keywords_defs_names_or_dependent_schemas_is_refused() {
    let evil = aiden_json::json!({ "type": "string", "pattern": "^(a+)+$" });
    let refusals = vec![
        ("#/default", aiden_json::json!({ "default": evil.clone(), "$ref": "#/default" })),
        ("#/examples/0", aiden_json::json!({ "examples": [evil.clone()], "$ref": "#/examples/0" })),
        ("#/enum/0", aiden_json::json!({ "enum": [evil.clone()], "$ref": "#/enum/0" })),
        ("#/const", aiden_json::json!({ "const": evil.clone(), "$ref": "#/const" })),
        (
            "$defs named pattern",
            aiden_json::json!({ "$defs": { "pattern": { "type": "string" } }, "$ref": "#/$defs/pattern" }),
        ),
        ("$defs map holding pattern", aiden_json::json!({ "$defs": { "pattern": "^(a+)+$" } })),
        (
            "dependentSchemas",
            aiden_json::json!({ "type": "object", "dependentSchemas": { "pattern": { "type": "object" } } }),
        ),
        (
            "dependentSchemas holding a pattern",
            aiden_json::json!({ "type": "object", "dependentSchemas": { "a": { "properties": { "b": evil.clone() } } } }),
        ),
        ("data keyword alone", aiden_json::json!({ "default": evil })),
    ];
    let val = Value::from(format!("{}!", "a".repeat(27)));
    for (name, schema) in refusals {
        assert!(compile_result_schema(&schema).is_err(), "{name}");
        assert!(!is_storable_result_schema(&schema), "{name}");
        let started = SystemClock::new();
        assert!(check_result(&schema, Some(&val)).is_err(), "{name}");
        assert!(started.monotonic().as_millis() < 500, "{name}");
    }
    for reference in ["#/default", "#/examples/0", "#/enum/0", "#/const"] {
        let s = aiden_json::json!({ "default": { "type": "string" }, "examples": [{}], "enum": [{}], "const": {}, "$ref": reference });
        assert!(compile_result_schema(&s).is_err(), "{reference}");
    }
    assert!(is_storable_result_schema(
        &aiden_json::json!({ "$defs": { "n": { "type": "number" } }, "$ref": "#/$defs/n" })
    ));
}

/// ts: a schema whose branches multiply through references is refused before ajv sees it, in milliseconds
#[test]
fn a_schema_whose_branches_multiply_through_references_is_refused() {
    for depth in 4..=8 {
        let schema = branching(depth, 10);
        let started = SystemClock::new();
        let err = compile_result_schema(&schema).unwrap_err();
        assert!(err.contains("could take too long to check"), "depth {depth}: {err}");
        assert!(check_result(&schema, Some(&Value::Number(1.0))).is_err());
        assert!(!is_storable_result_schema(&schema));
        assert!(started.monotonic().as_millis() < 100, "depth {depth}");
    }
    let mut props = Object::new();
    for i in 0..300 {
        props.insert(format!("f{i}"), aiden_json::json!({ "$ref": "#/$defs/s" }));
    }
    let refs = aiden_json::json!({ "$defs": { "s": { "type": "string" } }, "type": "object", "properties": Value::Object(props) });
    assert!(compile_result_schema(&refs).unwrap_err().contains("more than 256 references"));
    let unique = aiden_json::json!({ "type": "array", "uniqueItems": true });
    assert!(compile_result_schema(&unique).unwrap_err().contains("uniqueItems needs items with a plain type"));
    assert!(
        compile_result_schema(
            &aiden_json::json!({ "type": "array", "uniqueItems": true, "items": { "type": "string" } })
        )
        .is_ok()
    );
}

/// ts: a reasonable nested schema is accepted, and checking hostile values against it stays fast
#[test]
fn a_reasonable_nested_schema_is_accepted_and_hostile_values_stay_fast() {
    let schema = aiden_json::json!({
        "type": "object",
        "$defs": {
            "file": { "type": "object", "properties": { "path": { "type": "string" }, "lines": { "type": "array", "items": { "type": "integer" } } }, "required": ["path"] },
            "status": { "enum": ["passed", "failed", "skipped"] },
            "note": { "anyOf": [{ "type": "string" }, { "type": "null" }, { "$ref": "#/$defs/file" }] }
        },
        "properties": {
            "files": { "type": "array", "items": { "$ref": "#/$defs/file" } },
            "status": { "$ref": "#/$defs/status" },
            "notes": { "type": "array", "items": { "$ref": "#/$defs/note" } },
            "tags": { "type": "array", "uniqueItems": true, "items": { "type": "string" } },
            "groups": { "type": "array", "items": { "type": "array", "items": { "anyOf": [{ "type": "string" }, { "type": "boolean" }, { "type": "integer" }] } } }
        },
        "required": ["files", "status"]
    });
    assert!(compile_result_schema(&schema).is_ok());
    assert!(compile_result_schema(&branching(2, 10)).is_ok());

    let hostile = vec![
        aiden_json::json!({ "files": [], "status": "passed", "notes": (0..16_000).map(|_| aiden_json::json!([1])).collect::<Vec<_>>() }),
        aiden_json::json!({ "files": [], "status": "passed", "tags": (0..6_000).map(|i| Value::from(format!("t{i}"))).collect::<Vec<_>>() }),
        aiden_json::json!({ "files": [], "status": "passed", "groups": (0..12_000).map(|_| aiden_json::json!([{}])).collect::<Vec<_>>() }),
        aiden_json::json!({ "files": (0..5_000).map(|_| aiden_json::json!({ "path": 1 })).collect::<Vec<_>>(), "status": "nope" }),
    ];
    for value in hostile {
        assert!(aiden_json::to_string(&value).len() <= RESULT_MAX_BYTES);
        let started = SystemClock::new();
        let _ = check_result(&schema, Some(&value));
        assert!(started.monotonic().as_millis() < 100);
    }
}

/// ts: a large result against a schema whose branches are costly is refused quickly, before ajv walks it
#[test]
fn a_large_result_against_a_costly_schema_is_refused_quickly() {
    let min_lengths = aiden_json::json!({
        "anyOf": (0..8).map(|_| aiden_json::json!({ "minLength": 999_999 })).collect::<Vec<_>>()
    });
    let attacks = vec![
        (
            "items through a branch tree",
            aiden_json::json!({
                "$defs": tree(3, 16, aiden_json::json!({ "type": "string" })),
                "type": "array",
                "items": { "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "number" }] }
            }),
            Value::Array(vec![Value::Number(0.0); 9_000]),
        ),
        (
            "minLength per branch",
            aiden_json::json!({
                "$defs": tree(3, 8, min_lengths.clone()),
                "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "string" }]
            }),
            Value::from("a".repeat(64_000)),
        ),
        (
            "minLength per branch, surrogate pairs",
            aiden_json::json!({
                "$defs": tree(3, 8, min_lengths.clone()),
                "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "string" }]
            }),
            Value::from("\u{1F600}".repeat(10_000)),
        ),
        (
            "minLength inside items",
            aiden_json::json!({
                "$defs": tree(3, 8, min_lengths),
                "type": "array",
                "items": { "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "string" }] }
            }),
            aiden_json::json!(["a".repeat(63_000)]),
        ),
    ];
    for (name, schema, value) in &attacks {
        assert!(compile_result_schema(schema).is_ok(), "{name}");
        assert!(aiden_json::to_string(value).len() <= RESULT_MAX_BYTES, "{name}");
        let started = SystemClock::new();
        let err = check_result(schema, Some(value)).unwrap_err();
        assert!(err.contains("too large to check against this schema"), "{name}: {err}");
        assert!(started.monotonic().as_millis() < 100, "{name}");
    }

    let costly = &attacks[0].1;
    assert_eq!(check_result(costly, Some(&aiden_json::json!([1, 2, 3, "x"]))), Ok(()));
    let err = check_result(costly, Some(&aiden_json::json!([1, {}]))).unwrap_err();
    assert!(err.contains("doesn't match the schema"), "got: {err}");
}

/// ts: a result with too many values or too deep a nesting is refused before it is checked or serialized
#[test]
fn a_result_with_too_many_values_or_too_deep_nesting_is_refused() {
    let started = SystemClock::new();
    let err =
        check_result(&aiden_json::json!({ "type": "array" }), Some(&Value::Array(vec![Value::Number(0.0); 32_000])))
            .unwrap_err();
    assert!(err.contains("more than 10,000 values"), "got: {err}");
    assert!(started.monotonic().as_millis() < 100);

    let mut deep = Value::Number(0.0);
    for _ in 0..50_000 {
        deep = Value::Array(vec![deep]);
    }
    let started = SystemClock::new();
    let err = check_result(&aiden_json::json!({ "type": "array" }), Some(&deep)).unwrap_err();
    assert!(err.contains("nested more than 64 levels"), "got: {err}");
    assert!(started.monotonic().as_millis() < 100);
    // Taken apart a level at a time: dropping 50,000 nested arrays recursively would overflow
    // the test thread's stack (JS frees it with the garbage collector).
    let mut layer = deep;
    while let Value::Array(mut items) = layer {
        layer = items.pop().unwrap_or(Value::Null);
    }

    assert_eq!(
        check_result(&aiden_json::json!({ "type": "array" }), Some(&aiden_json::json!([1, [2, [3]], []]))),
        Ok(())
    );
    let report = aiden_json::json!({
        "files": (0..400).map(|i| Value::from(format!("src/file-{i}.ts"))).collect::<Vec<_>>(),
        "passed": true
    });
    assert_eq!(check_result(&sample_schema(), Some(&report)), Ok(()));
}

/// ts: long enum, const and required lists count toward a schema's cost, so branching over them is refused quickly
#[test]
fn long_enum_const_and_required_lists_count_toward_a_schemas_cost() {
    let six_thousand = aiden_json::json!({
        "enum": (0..6_000).map(|i| Value::Number((i % 10) as f64)).collect::<Vec<_>>()
    });
    let names: Vec<Value> = (0..1_700).map(|i| Value::from(format!("k{i}"))).collect();
    let mut const_obj = Object::new();
    for i in 0..1_200 {
        const_obj.insert(format!("a{i}"), Value::Number((i % 10) as f64));
    }
    let const_val = Value::Object(const_obj);
    let mut modified = const_val.clone();
    modified.as_object_mut().unwrap().insert("a1199", Value::Number(99.0));

    let refused = vec![
        (
            "enum 70x70",
            aiden_json::json!({ "$defs": tree(2, 70, six_thousand.clone()), "$ref": "#/$defs/d0" }),
            Value::Number(-1.0),
        ),
        (
            "enum 70x70 items",
            aiden_json::json!({ "$defs": tree(2, 70, six_thousand), "type": "array", "items": { "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "string" }] } }),
            Value::Array(vec![Value::Number(-1.0); 90]),
        ),
        (
            "enum 12x12x12",
            aiden_json::json!({
                "$defs": tree(3, 12, aiden_json::json!({ "enum": (0..5_000).map(|i| Value::Number((i % 10) as f64)).collect::<Vec<_>>() })),
                "type": "array",
                "items": { "anyOf": [{ "$ref": "#/$defs/d0" }, { "type": "string" }] }
            }),
            aiden_json::json!([-1]),
        ),
        (
            "required 70x70",
            aiden_json::json!({ "$defs": tree(2, 70, aiden_json::json!({ "required": names })), "$ref": "#/$defs/d0" }),
            aiden_json::json!({}),
        ),
        (
            "const 70x70",
            aiden_json::json!({ "$defs": tree(2, 70, aiden_json::json!({ "const": const_val })), "$ref": "#/$defs/d0" }),
            modified,
        ),
    ];
    for (name, schema, value) in refused {
        let started = SystemClock::new();
        let err = compile_result_schema(&schema).unwrap_err();
        assert!(err.contains("could take too long to check"), "{name}: {err}");
        assert!(check_result(&schema, Some(&value)).is_err(), "{name}");
        assert!(!is_storable_result_schema(&schema), "{name}");
        assert!(started.monotonic().as_millis() < 100, "{name}");
    }

    let labels = aiden_json::json!({
        "type": "array",
        "items": { "enum": (0..200).map(|i| Value::from(format!("label-{i}"))).collect::<Vec<_>>() }
    });
    let ok_val = Value::Array((0..100).map(|i| Value::from(format!("label-{i}"))).collect());
    assert_eq!(check_result(&labels, Some(&ok_val)), Ok(()));
    let err = check_result(&labels, Some(&aiden_json::json!(["label-1", "nope"]))).unwrap_err();
    assert!(err.contains("/1 must be equal to one of the allowed values"), "got: {err}");
}

/// ts: a schema whose shared $defs entry is referred to from many branches compiles and checks quickly
#[test]
fn a_schema_whose_shared_defs_entry_is_referred_to_from_many_branches_compiles_quickly() {
    let keywords = aiden_json::json!({
        "type": ["number", "string", "object", "array"],
        "minimum": 1, "maximum": 2, "exclusiveMinimum": 0, "exclusiveMaximum": 3, "multipleOf": 0.37,
        "minLength": 5, "maxLength": 9, "minItems": 1, "maxItems": 3, "minProperties": 1, "maxProperties": 4
    });
    let mut leaf_props = Object::new();
    for i in 0..38 {
        leaf_props.insert(format!("p{i}"), keywords.clone());
    }
    let leaf = aiden_json::json!({ "properties": Value::Object(leaf_props) });
    for (outer, inner) in [(2usize, 120usize), (3, 80)] {
        let middle = aiden_json::json!({
            "anyOf": (0..inner).map(|_| aiden_json::json!({ "$ref": "#/$defs/leaf" })).collect::<Vec<_>>()
        });
        let schema = aiden_json::json!({
            "description": format!("shared entry {outer}x{inner}"),
            "$defs": { "leaf": leaf.clone(), "middle": middle },
            "anyOf": (0..outer).map(|_| aiden_json::json!({ "$ref": "#/$defs/middle" })).collect::<Vec<_>>()
        });
        let started = SystemClock::new();
        assert_eq!(check_result(&schema, Some(&Value::Number(-1.0))), Ok(()), "{outer}x{inner}");
        assert!(started.monotonic().as_millis() < 100, "{outer}x{inner}");
        assert!(check_result(&schema, Some(&aiden_json::json!({ "p0": 1.5 }))).is_err());
    }
}

/// ts: a schema is compiled once: the same schema, in any key order, reuses its validator
#[test]
fn a_schema_is_compiled_once_and_reuses_its_validator() {
    let schema = aiden_json::json!({
        "type": "object",
        "properties": { "done": { "type": "boolean" }, "notes": { "type": "string" } },
        "required": ["done"],
        "description": "compiled once"
    });
    let reordered = aiden_json::json!({
        "description": "compiled once",
        "required": ["done"],
        "properties": { "notes": { "type": "string" }, "done": { "type": "boolean" } },
        "type": "object"
    });
    let first = compile_result_schema(&schema).unwrap();
    let second = compile_result_schema(&reordered).unwrap();
    assert!(Arc::ptr_eq(&first.validate, &second.validate));
    assert_eq!(check_result(&schema, Some(&aiden_json::json!({ "done": true }))), Ok(()));

    let other = compile_result_schema(&aiden_json::json!({
        "type": "object",
        "properties": { "done": { "type": "boolean" }, "notes": { "type": "string" } },
        "required": ["notes"],
        "description": "compiled once"
    }))
    .unwrap();
    assert!(!Arc::ptr_eq(&first.validate, &other.validate));

    for i in 0..40 {
        let _ = compile_result_schema(&aiden_json::json!({ "type": "string", "description": format!("filler {i}") }));
    }
    let again = compile_result_schema(&schema).unwrap();
    assert!(!Arc::ptr_eq(&first.validate, &again.validate));
    assert_eq!(check_result(&schema, Some(&aiden_json::json!({ "done": false }))), Ok(()));
}

/// ts: a schema with a number JSON can't carry is refused, at start and when a stored link loads
#[test]
fn a_schema_with_a_number_json_cant_carry_is_refused() {
    // 1e400 parses to Infinity; saved with the link it would come back as null.
    for text in [
        r#"{"type":"number","maximum":1e400}"#,
        r#"{"type":"number","minimum":-1e400}"#,
        r#"{"type":"array","items":{"enum":[1,1e999]}}"#,
    ] {
        let schema = aiden_json::parse(text).unwrap();
        let err = compile_result_schema(&schema).unwrap_err();
        assert!(err.contains("number too large to write as JSON"), "{text}: {err}");
        assert!(!is_storable_result_schema(&schema), "{text}");
    }
    let nan_const = {
        let mut obj = Object::new();
        obj.insert("const", Value::Number(f64::NAN));
        Value::Object(obj)
    };
    assert!(compile_result_schema(&nan_const).is_err());

    let with_null = aiden_json::json!({ "type": "number", "maximum": null, "description": "not a twin" });
    let mut with_inf = Object::new();
    with_inf.insert("type", Value::from("number"));
    with_inf.insert("maximum", Value::Number(f64::INFINITY));
    with_inf.insert("description", Value::from("not a twin"));
    let _ = compile_result_schema(&Value::Object(with_inf));
    assert!(compile_result_schema(&with_null).is_err());
    assert!(compile_result_schema(&aiden_json::json!({ "type": "number", "maximum": 1e300 })).is_ok());
}
