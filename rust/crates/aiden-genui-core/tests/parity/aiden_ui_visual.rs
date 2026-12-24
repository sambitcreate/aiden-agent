//! port-of: renderer/shared/aiden-ui/visual.test.ts

use aiden_genui_core::aiden_ui::{AIDEN_UI_LIMITS, is_wire_safe_key, parse_chat_ui_visual_v1, parse_chat_ui_visuals};
use aiden_json::{Object, Value, json};

fn visual() -> Object {
    let v = json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "toolCallId": "call-1",
        "title": "Revenue",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [
                { "t": "Stat", "k": "0.0", "p": { "label": { "op": "lit", "v": "Total" }, "value": { "op": "var", "name": "total" } } },
                { "t": "Button", "k": "0.1", "p": { "action": { "act": "send", "text": { "op": "lit", "v": "More" } } }, "c": [{ "t": "#text", "k": "0.1.0", "s": "More" }] }
            ]
        },
        "dataJson": "{\"total\":3}",
        "fallbackText": "Total: 3"
    });
    v.as_object().cloned().unwrap_or_default()
}

/// ts: a valid visual round-trips and unknown top-level keys are ignored
#[test]
fn a_valid_visual_round_trips_and_unknown_top_level_keys_are_ignored() {
    let mut with_extra = visual();
    with_extra.insert("futureField", true.into());
    let parsed = parse_chat_ui_visual_v1(&Value::Object(with_extra)).expect("valid visual");
    let expected = parse_chat_ui_visual_v1(&Value::Object(visual())).expect("expected visual");
    assert_eq!(parsed, expected);
    let serialized = parsed.to_aiden_value();
    assert!(serialized.as_object().is_some_and(|o| !o.contains_key("futureField")));
}

/// ts: one malformed visual is dropped while its neighbours survive
#[test]
fn one_malformed_visual_is_dropped_while_its_neighbours_survive() {
    let mut broken = visual();
    broken.insert("id", "ui-2".into());
    broken.remove("tree");

    let mut third = visual();
    third.insert("id", "ui-3".into());
    third.insert("layout", "wide".into());

    let parsed = parse_chat_ui_visuals(&Value::Array(vec![
        Value::Object(visual()),
        Value::Object(broken.clone()),
        Value::Object(third),
    ]))
    .expect("surviving visuals");
    let ids: Vec<&str> = parsed.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["ui-1", "ui-3"]);
    assert_eq!(parsed[1].layout.as_deref(), Some("wide"));
    assert_eq!(parse_chat_ui_visuals(&Value::from("nope")), None);
    assert_eq!(parse_chat_ui_visuals(&Value::Array(vec![Value::Object(broken)])), None);
}

/// ts: wire-unsafe key names are recognised after normalisation
#[test]
fn wire_unsafe_key_names_are_recognised_after_normalisation() {
    for name in ["Path", "tool_args", "children", "subAgents", "refresh-token", "Results", "prompt", "api.key"] {
        assert!(!is_wire_safe_key(name), "{name}");
    }
    for name in ["child", "child_id", "subagent", "sub-agent-run"] {
        assert!(!is_wire_safe_key(name), "{name}");
    }
    for key in aiden_shared::private_wire_keys::BASE_PRIVATE_WIRE_KEYS {
        let separated = format!("{}_{}", &key[..2], &key[2..]).to_uppercase();
        assert!(!is_wire_safe_key(key) && !is_wire_safe_key(&separated), "{key}, {separated}");
    }
    for name in ["label", "text", "c", "k", "op", "value", "url", "columns"] {
        assert!(is_wire_safe_key(name), "{name}");
    }
}

/// ts: a tree carrying a wire-unsafe key anywhere is rejected
#[test]
fn a_tree_carrying_a_wire_unsafe_key_anywhere_is_rejected() {
    let mut unsafe_prop = visual();
    unsafe_prop.insert(
        "tree",
        json!({ "t": "Visual", "k": "0", "c": [{ "t": "Text", "k": "0.0", "p": { "path": { "op": "lit", "v": 1 } } }] }),
    );
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(unsafe_prop)), None);

    let mut unsafe_expr = visual();
    unsafe_expr
        .insert("tree", json!({ "t": "Visual", "k": "0", "p": { "title": { "op": "json", "v": { "token": "x" } } } }));
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(unsafe_expr)), None);
}

/// ts: data, tree, depth, node, and state caps reject oversized visuals
#[test]
fn data_tree_depth_node_and_state_caps_reject_oversized_visuals() {
    let mut big_data = visual();
    big_data.insert("dataJson", format!(r#"{{"x":"{}"}}"#, "a".repeat(AIDEN_UI_LIMITS.data_bytes)).into());
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(big_data)), None);

    let children: Vec<Value> =
        (0..=AIDEN_UI_LIMITS.nodes).map(|i| json!({ "t": "Text", "k": format!("0.{i}") })).collect();
    let mut wide_tree = visual();
    wide_tree.insert("tree", json!({ "t": "Visual", "k": "0", "c": Value::Array(children) }));
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(wide_tree)), None);

    let mut deep = json!({ "t": "Text", "k": "x" });
    for level in 0..=AIDEN_UI_LIMITS.depth {
        deep = json!({ "t": "Stack", "k": format!("d{level}"), "c": [deep] });
    }
    let mut deep_vis = visual();
    deep_vis.insert("tree", json!({ "t": "Visual", "k": "0", "c": [deep] }));
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(deep_vis)), None);

    let mut huge_text = visual();
    huge_text.insert(
        "tree",
        json!({ "t": "Visual", "k": "0", "c": [{ "t": "#text", "k": "0.0", "s": "a".repeat(AIDEN_UI_LIMITS.tree_bytes) }] }),
    );
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(huge_text)), None);

    let mut big_state = visual();
    big_state.insert("state", json!({ "note": "a".repeat(AIDEN_UI_LIMITS.state_bytes) }));
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(big_state)), None);

    let mut ok_state = visual();
    ok_state.insert("state", json!({ "tab": "a" }));
    assert!(parse_chat_ui_visual_v1(&Value::Object(ok_state)).is_some());
}

/// ts: identity, title, catalog version, and layout are validated
#[test]
fn identity_title_catalog_version_and_layout_are_validated() {
    let mut bad_id = visual();
    bad_id.insert("id", "bad id".into());
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(bad_id)), None);

    let mut bad_title = visual();
    bad_title.insert("title", " padded".into());
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(bad_title)), None);

    let mut bad_ver = visual();
    bad_ver.insert("catalogVersion", 2.0.into());
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(bad_ver)), None);

    let mut bad_layout = visual();
    bad_layout.insert("layout", "huge".into());
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(bad_layout)).and_then(|v| v.layout), None);

    let mut no_call = visual();
    no_call.remove("toolCallId");
    assert_eq!(parse_chat_ui_visual_v1(&Value::Object(no_call)).and_then(|v| v.tool_call_id), None);
}
