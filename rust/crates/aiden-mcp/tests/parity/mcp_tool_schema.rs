//! port-of: main/services/mcp-tool-schema.test.ts
//!
//! The TS file uses Ajv (draft-07 and 2020-12) as its independent oracle: after normalization the
//! schema compiles and accepts the documented range, and rejects values just outside it. The Rust
//! port uses the `jsonschema` crate the same way; the "raw schema is rejected" case asserts the
//! fact that makes it reject — the schema declares formats no strict consumer knows — because the
//! crate treats an unknown format as an annotation rather than a compile error.

use aiden_json::{Value, json};
use aiden_mcp::schema::{normalize_mcp_tool_input_schema, numeric_format_range};
use jsonschema::Draft;

fn serde_value(value: &Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap()
}

fn validator(schema: &Value, draft: Draft) -> jsonschema::Validator {
    jsonschema::options().with_draft(draft).should_validate_formats(true).build(&serde_value(schema)).unwrap()
}

fn validates(schema: &Value, draft: Draft, instance: &Value) -> bool {
    validator(schema, draft).is_valid(&serde_value(instance))
}

// Shape emitted by schemars 0.8 (draft-07, `definitions`, float minimums).
fn schemars08_fixture() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": "ReadArgs",
        "type": "object",
        "required": ["delta", "format", "path", "ratio", "retries", "tags"],
        "properties": {
            "path": { "type": "string" },
            "offset": { "type": ["integer", "null"], "format": "uint64", "minimum": 0.0 },
            "limit": { "type": ["integer", "null"], "format": "uint32", "minimum": 0.0 },
            "retries": { "type": "integer", "format": "uint8", "minimum": 0.0 },
            "delta": { "type": "integer", "format": "int16" },
            "ratio": { "type": "number", "format": "double" },
            "created": { "type": "string", "format": "date-time" },
            "format": { "type": "string", "description": "Output format name." },
            "tags": { "type": "array", "items": { "$ref": "#/definitions/Tag" } },
            "window": { "anyOf": [{ "$ref": "#/definitions/Window" }, { "type": "null" }] }
        },
        "definitions": {
            "Tag": {
                "type": "object",
                "required": ["id", "weight"],
                "properties": {
                    "id": { "type": "integer", "format": "uint", "minimum": 0.0 },
                    "weight": { "type": "number", "format": "float" }
                }
            },
            "Window": {
                "type": "array",
                "items": [
                    { "type": "integer", "format": "int32" },
                    { "type": "integer", "format": "int32" }
                ],
                "maxItems": 2,
                "minItems": 2
            }
        }
    })
}

// Shape emitted by schemars 1.x (2020-12, `$defs`, explicit u8 maximum, `prefixItems`).
fn schemars1_fixture() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Resize",
        "type": "object",
        "required": ["channels", "size"],
        "properties": {
            "channels": { "type": "integer", "format": "uint8", "minimum": 0, "maximum": 255 },
            "level": { "type": "integer", "format": "int8", "minimum": -10 },
            "size": { "$ref": "#/$defs/Size" },
            "extra": {
                "type": "object",
                "additionalProperties": { "type": "integer", "format": "uint16", "minimum": 0 }
            }
        },
        "$defs": {
            "Size": {
                "type": "array",
                "prefixItems": [
                    { "type": "integer", "format": "uint32", "minimum": 0 },
                    { "type": "integer", "format": "uint32", "minimum": 0 }
                ],
                "minItems": 2,
                "maxItems": 2
            }
        }
    })
}

fn formats_in(value: &Value, parent_key: Option<&str>, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                formats_in(item, parent_key, out);
            }
        }
        Value::Object(map) => {
            for (key, entry) in map.iter() {
                if key == "format" && parent_key != Some("properties") {
                    if let Some(text) = entry.as_str() {
                        out.push(text.to_owned());
                    }
                } else {
                    formats_in(entry, Some(key), out);
                }
            }
        }
        _ => {}
    }
}

fn formats(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    formats_in(value, None, &mut out);
    out
}

/// ts: raw schemars schemas are rejected by a strict JSON Schema consumer
#[test]
fn raw_schemars_schemas_are_rejected_by_a_strict_json_schema_consumer() {
    // The numeric formats Ajv rejects as unknown; `numeric_format_range` is exactly that set.
    for fixture in [schemars08_fixture(), schemars1_fixture()] {
        let numeric: Vec<String> = formats(&fixture)
            .into_iter()
            .filter(|format| numeric_format_range(&format.to_lowercase()).is_some())
            .collect();
        assert!(!numeric.is_empty(), "the raw schema declares a non-standard numeric format");
    }
    let raw = schemars08_fixture();
    assert!(formats(&raw).iter().any(|format| format == "uint64"));
    let raw = schemars1_fixture();
    assert!(formats(&raw).iter().any(|format| format == "uint8"));
}

/// ts: schemars 0.8 schemas compile after normalization and keep their numeric ranges
#[test]
fn schemars_0_8_schemas_compile_after_normalization_and_keep_their_numeric_ranges() {
    let raw = schemars08_fixture();
    let snapshot = raw.clone();
    let normalized = normalize_mcp_tool_input_schema(&raw);
    assert_eq!(raw, snapshot, "the server's raw schema must not be mutated");
    assert_eq!(formats(&normalized), ["date-time"]);

    let valid = json!({
        "path": "a.txt",
        "offset": null,
        "limit": 4_294_967_295i64,
        "retries": 255,
        "delta": -32_768,
        "ratio": 0.5,
        "created": "2026-09-27T10:00:00Z",
        "format": "json",
        "tags": [{ "id": 3, "weight": 1.5 }],
        "window": [-2_147_483_648i64, 2_147_483_647i64]
    });
    assert!(validates(&normalized, Draft::Draft7, &valid), "the valid fixture passes");
    for invalid in [
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_295i64, "retries": 256, "delta": -32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_296i64, "retries": 255, "delta": -32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
        json!({ "path": "a.txt", "offset": -1, "limit": 4_294_967_295i64, "retries": 255, "delta": -32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_295i64, "retries": 255, "delta": 32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_295i64, "retries": 255, "delta": -32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": -1, "weight": 1 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_295i64, "retries": 255, "delta": -32_768, "ratio": 0.5, "created": "2026-09-27T10:00:00Z", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [0, 2_147_483_648i64] }),
        json!({ "path": "a.txt", "offset": null, "limit": 4_294_967_295i64, "retries": 255, "delta": -32_768, "ratio": 0.5, "created": "yesterday", "format": "json", "tags": [{ "id": 3, "weight": 1.5 }], "window": [-2_147_483_648i64, 2_147_483_647i64] }),
    ] {
        assert!(!validates(&normalized, Draft::Draft7, &invalid), "rejects {}", aiden_json::to_string(&invalid));
    }
}

/// ts: schemars 1.x schemas normalize nested $defs, prefixItems, and additionalProperties
#[test]
fn schemars_1_x_schemas_normalize_nested_defs_prefix_items_and_additional_properties() {
    let normalized = normalize_mcp_tool_input_schema(&schemars1_fixture());
    assert_eq!(formats(&normalized), Vec::<String>::new());
    let valid = json!({ "channels": 3, "level": -10, "size": [640, 480], "extra": { "a": 65_535 } });
    assert!(validates(&normalized, Draft::Draft202012, &valid));
    assert!(
        !validates(
            &normalized,
            Draft::Draft202012,
            &json!({ "channels": 3, "level": -11, "size": [640, 480], "extra": { "a": 65_535 } })
        ),
        "a tighter server minimum must survive"
    );
    assert!(!validates(
        &normalized,
        Draft::Draft202012,
        &json!({ "channels": 3, "level": 128, "size": [640, 480], "extra": { "a": 65_535 } })
    ));
    assert!(!validates(
        &normalized,
        Draft::Draft202012,
        &json!({ "channels": 3, "level": -10, "size": [640, -1], "extra": { "a": 65_535 } })
    ));
    assert!(!validates(
        &normalized,
        Draft::Draft202012,
        &json!({ "channels": 3, "level": -10, "size": [640, 480], "extra": { "a": 65_536 } })
    ));
}

/// ts: 64-bit and float formats are dropped without inventing inexact bounds
#[test]
fn sixty_four_bit_and_float_formats_are_dropped_without_inventing_inexact_bounds() {
    let normalized = normalize_mcp_tool_input_schema(&json!({
        "type": "object",
        "properties": {
            "id": { "type": "integer", "format": "int64" },
            "big": { "type": "integer", "format": "uint128", "minimum": 0.0 },
            "ratio": { "type": "number", "format": "float" }
        }
    }));
    assert_eq!(
        normalized.get("properties").cloned(),
        Some(json!({
            "id": { "type": "integer" },
            "big": { "type": "integer", "minimum": 0 },
            "ratio": { "type": "number" }
        }))
    );
}

/// ts: numeric format names on non-numeric schemas lose the format but gain no bounds
#[test]
fn numeric_format_names_on_non_numeric_schemas_lose_the_format_but_gain_no_bounds() {
    let normalized = normalize_mcp_tool_input_schema(&json!({
        "type": "object",
        "properties": { "snowflake": { "type": "string", "format": "uint64", "pattern": "^[0-9]+$" } }
    }));
    assert_eq!(
        normalized.get("properties").and_then(|properties| properties.get("snowflake")).cloned(),
        Some(json!({ "type": "string", "pattern": "^[0-9]+$" }))
    );
}

/// ts: schemas without schemars formats pass through unchanged
#[test]
fn schemas_without_schemars_formats_pass_through_unchanged() {
    let schema = json!({
        "type": "object",
        "properties": {
            "url": { "type": "string", "format": "uri" },
            "count": { "type": "integer", "minimum": 1, "maximum": 10 }
        },
        "required": ["url"]
    });
    assert_eq!(normalize_mcp_tool_input_schema(&schema), schema);
    assert_eq!(normalize_mcp_tool_input_schema(&Value::Null), Value::Null);
}

/// ts: draft-07 dependencies normalize schemas while preserving property lists
#[test]
fn draft_07_dependencies_normalize_schemas_while_preserving_property_lists() {
    let schema = json!({
        "type": "object",
        "dependencies": {
            "mode": { "properties": { "retries": { "type": "integer", "format": "uint8" } } },
            "name": ["mode"]
        }
    });
    let normalized = normalize_mcp_tool_input_schema(&schema);
    assert_eq!(
        normalized
            .get("dependencies")
            .and_then(|deps| deps.get("mode"))
            .and_then(|mode| mode.get("properties"))
            .and_then(|properties| properties.get("retries"))
            .cloned(),
        Some(json!({ "type": "integer", "minimum": 0, "maximum": 255 }))
    );
    assert_eq!(normalized.get("dependencies").and_then(|deps| deps.get("name")).cloned(), Some(json!(["mode"])));
    assert_eq!(
        schema
            .get("dependencies")
            .and_then(|deps| deps.get("mode"))
            .and_then(|mode| mode.get("properties"))
            .and_then(|properties| properties.get("retries"))
            .and_then(|retries| retries.get("format"))
            .and_then(Value::as_str),
        Some("uint8")
    );
    let validate = validator(&normalized, Draft::Draft7);
    assert!(!validate.is_valid(&serde_value(&json!({ "mode": true, "retries": 256 }))));
    assert!(validate.is_valid(&serde_value(&json!({ "mode": true, "retries": 255 }))));
}

/// ts: deep schemas normalize every numeric leaf without a recursive depth cutoff
#[test]
fn deep_schemas_normalize_every_numeric_leaf_without_a_recursive_depth_cutoff() {
    let leaf = json!({ "type": "integer", "format": "uint32" });
    let normalized = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let mut schema = json!({ "type": "integer", "format": "uint32" });
            for _ in 0..2_000 {
                schema = json!({ "type": "object", "properties": { "child": schema } });
            }
            let mut normalized = normalize_mcp_tool_input_schema(&schema);
            // Walk down without cloning or recursively dropping the deeply nested trees.
            for _ in 0..2_000 {
                let Value::Object(mut root) = normalized else { panic!("expected an object") };
                let Value::Object(mut properties) = root.remove("properties").unwrap() else {
                    panic!("expected properties")
                };
                normalized = properties.remove("child").unwrap();
                drop(properties);
                drop(root);
            }
            // Dismantle the raw schema iteratively; its recursive Drop would overflow this stack.
            let mut stack = vec![schema];
            while let Some(value) = stack.pop() {
                match value {
                    Value::Array(items) => stack.extend(items),
                    Value::Object(map) => stack.extend(map.into_iter().map(|(_, entry)| entry)),
                    _ => {}
                }
            }
            normalized
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(normalized, json!({ "type": "integer", "minimum": 0, "maximum": 4_294_967_295i64 }));
    assert_eq!(leaf, json!({ "type": "integer", "format": "uint32" }));
}

/// ts: two servers that send one schema in different key orders produce identical tool bytes
#[test]
fn two_servers_that_send_one_schema_in_different_key_orders_produce_identical_tool_bytes() {
    let first = json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "description": "What to find." },
            "limit": { "type": "integer", "format": "uint8", "default": 10 },
            "filters": {
                "type": "object",
                "properties": { "since": { "type": "string", "format": "date-time" }, "tags": { "type": "array", "items": { "type": "string" } } }
            }
        },
        "required": ["query"],
        "additionalProperties": false
    });
    let second = json!({
        "additionalProperties": false,
        "required": ["query"],
        "properties": {
            "filters": {
                "properties": { "tags": { "items": { "type": "string" }, "type": "array" }, "since": { "format": "date-time", "type": "string" } },
                "type": "object"
            },
            "limit": { "default": 10, "format": "uint8", "type": "integer" },
            "query": { "description": "What to find.", "type": "string" }
        },
        "type": "object"
    });
    let bytes = |schema: &Value| aiden_json::to_string(&normalize_mcp_tool_input_schema(schema));
    assert_eq!(bytes(&first), bytes(&second));
    // The meaning is kept: the numeric format still becomes its range, and arrays keep their order.
    let normalized = normalize_mcp_tool_input_schema(&second);
    assert_eq!(
        normalized.get("properties").and_then(|properties| properties.get("limit")).cloned(),
        Some(json!({ "default": 10, "maximum": 255, "minimum": 0, "type": "integer" }))
    );
    assert_eq!(normalized.get("required").cloned(), Some(json!(["query"])));
    let validate = validator(&normalized, Draft::Draft7);
    assert!(!validate.is_valid(&serde_value(&json!({ "query": "x", "limit": 256 }))));
}
