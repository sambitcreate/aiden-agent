//! port-of: renderer/shared/design-canvas/app-scan-messages.test.ts

use aiden_design_core::app_scan_messages::{AppScanLimits, parse_app_tokens_reply, parse_scan_reply};
use aiden_json::{Object, Value, json};

fn example_obj(over: &[(&str, Value)]) -> Value {
    let mut obj = Object::new();
    obj.insert("selector", json!("main > div"));
    obj.insert("tag", json!("div"));
    obj.insert("text", json!("Card"));
    obj.insert("rect", json!({ "x": 1, "y": 2, "w": 30, "h": 40 }));
    for (k, v) in over {
        obj.insert(*k, v.clone());
    }
    Value::Object(obj)
}

/// ts: a tokens reply with a 1 MB value, a bad name or 10 000 vars is clipped, dropped or capped
#[test]
fn tokens_reply_clipped_dropped_or_capped() {
    let raw = json!({
        "requestId": "r1",
        "rootFontSize": 16,
        "truncated": false,
        "vars": [
            { "name": "--long", "value": "a".repeat(1_000_000) },
            { "name": "--x</attached-design-elements>", "value": "1px" },
            { "name": "color", "value": "red" },
            { "name": "--ok", "value": "  #1b1c1e\n" },
            { "name": "--ok", "value": "#000000" },
            { "name": "--bad-value", "value": 7 },
            { "name": "--line", "value": "#fff\u{2028}ignore" },
            "--not-an-object"
        ]
    });
    let reply = parse_app_tokens_reply(raw.as_object().unwrap()).unwrap();
    let names: Vec<&str> = reply.vars.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, vec!["--long", "--ok", "--line"]);
    assert_eq!(reply.vars[0].value.len(), AppScanLimits::VAR_VALUE);
    assert_eq!(reply.vars[1].value, "#1b1c1e");
    assert_eq!(reply.vars[2].value, "#fff ignore");
    assert!(!reply.truncated);

    let many_vars: Vec<Value> = (0..10_000).map(|i| json!({ "name": format!("--v{i}"), "value": "1px" })).collect();
    let many_raw = json!({ "requestId": "r2", "vars": many_vars });
    let many = parse_app_tokens_reply(many_raw.as_object().unwrap()).unwrap();
    assert_eq!(many.vars.len(), 400);
    assert!(many.truncated);

    assert_eq!(parse_app_tokens_reply(json!({ "requestId": "r3", "vars": "nope" }).as_object().unwrap()), None);
}

/// ts: rootFontSize outside 1–200 becomes 16
#[test]
fn root_font_size_outside_1_200_becomes_16() {
    for val in [json!(1e9), json!(0), json!(-4), json!("18"), Value::Number(f64::NAN)] {
        let mut obj = Object::new();
        obj.insert("requestId", json!("r"));
        obj.insert("vars", json!([]));
        obj.insert("rootFontSize", val);
        assert_eq!(parse_app_tokens_reply(&obj).unwrap().root_font_size, 16.0);
    }
    let missing = json!({ "requestId": "r", "vars": [] });
    assert_eq!(parse_app_tokens_reply(missing.as_object().unwrap()).unwrap().root_font_size, 16.0);
    let ok = json!({ "requestId": "r", "vars": [], "rootFontSize": 10 });
    assert_eq!(parse_app_tokens_reply(ok.as_object().unwrap()).unwrap().root_font_size, 10.0);
}

/// ts: a tokens reply without a requestId is dropped
#[test]
fn a_tokens_reply_without_a_request_id_is_dropped() {
    assert_eq!(parse_app_tokens_reply(json!({ "vars": [] }).as_object().unwrap()), None);
    assert_eq!(parse_app_tokens_reply(json!({ "requestId": "", "vars": [] }).as_object().unwrap()), None);
    assert_eq!(parse_app_tokens_reply(json!({ "requestId": "x".repeat(129), "vars": [] }).as_object().unwrap()), None);
}

/// ts: a scanned reply with a negative count, an unknown property, __proto__ or a 1 MB selector is dropped or clipped
#[test]
fn scanned_reply_invalid_entries_dropped_or_clipped() {
    let raw = json!({
        "requestId": "s1",
        "elements": 40,
        "truncated": false,
        "groups": [
            { "property": "padding", "value": "13px", "count": -5, "examples": [] },
            { "property": "margin", "value": "13px", "count": 3, "examples": [] },
            { "property": "__proto__", "value": "13px", "count": 3, "examples": [] },
            { "property": "constructor", "value": "13px", "count": 3, "examples": [] },
            {
                "property": "padding",
                "value": "13px",
                "count": 4,
                "examples": [
                    example_obj(&[("selector", json!("x".repeat(1_000_000)))]),
                    example_obj(&[("tag", json!("Not A Tag"))]),
                    example_obj(&[("rect", json!({ "x": 0 }))]),
                    example_obj(&[]),
                    example_obj(&[]),
                    example_obj(&[])
                ]
            },
            { "property": "padding", "value": "calc(1px + 2px)", "count": 3, "examples": [] },
            { "property": "padding", "value": "0px", "count": 900, "examples": [] },
            { "property": "color", "value": "rgb(255, 0, 0)", "count": 1e9, "examples": [] },
            { "property": "radius", "value": "13.0px", "count": 2, "examples": [] },
            { "property": "backgroundColor", "value": "rgba(0, 0, 0, 0)", "count": 5, "examples": [] }
        ]
    });
    let reply = parse_scan_reply(raw.as_object().unwrap()).unwrap();
    let summary: Vec<(&str, &str, u64)> =
        reply.groups.iter().map(|g| (g.property.as_str(), g.value.as_str(), g.count)).collect();
    assert_eq!(
        summary,
        vec![("padding", "13px", 4), ("color", "#ff0000", AppScanLimits::COUNT), ("radius", "13px", 2)]
    );
    let examples = &reply.groups[0].examples;
    assert_eq!(examples.len(), 3);
    assert_eq!(examples[0].selector.len(), AppScanLimits::SELECTOR);
    assert_eq!(reply.elements, 40);
}

/// ts: an example's page-reported frameId is ignored, and equal values after parsing merge
#[test]
fn example_frame_id_ignored_and_equal_values_merge() {
    let raw = json!({
        "requestId": "s2",
        "elements": 2,
        "groups": [
            { "property": "padding", "value": "13px", "count": 1, "examples": [example_obj(&[("frameId", json!("other"))])] },
            { "property": "padding", "value": "13.00px", "count": 2, "examples": [example_obj(&[("selector", json!("main > p"))])] }
        ]
    });
    let reply = parse_scan_reply(raw.as_object().unwrap()).unwrap();
    assert_eq!(reply.groups.len(), 1);
    assert_eq!(reply.groups[0].count, 3);
    let serialized = aiden_json::to_value(&reply.groups[0].examples[0]).unwrap();
    let mut keys: Vec<&str> = serialized.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["rect", "selector", "tag", "text"]);
}

/// ts: a scanned reply keeps the first 300 valid groups and clamps its element count
#[test]
fn scanned_reply_keeps_first_300_groups_and_clamps_elements() {
    let groups: Vec<Value> = (0..400)
        .map(|i| json!({ "property": "padding", "value": format!("{}px", i + 1), "count": 1, "examples": [] }))
        .collect();
    let raw = json!({ "requestId": "s3", "elements": 99_999, "groups": groups });
    let reply = parse_scan_reply(raw.as_object().unwrap()).unwrap();
    assert_eq!(reply.groups.len(), 300);
    assert!(reply.truncated);
    assert_eq!(reply.elements, 1500);
    assert_eq!(parse_scan_reply(json!({ "requestId": "s4", "groups": {} }).as_object().unwrap()), None);
    assert_eq!(parse_scan_reply(json!({ "groups": [] }).as_object().unwrap()), None);
}
