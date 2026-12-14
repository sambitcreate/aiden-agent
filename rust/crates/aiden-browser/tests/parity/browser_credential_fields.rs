//! port-of: main/services/browser/credential-fields.test.ts

use std::cell::Cell;
use std::collections::HashSet;

use aiden_browser::credential_fields::{
    CdpDomNode, SensitiveFieldMemory, autocomplete_field_tokens, is_sensitive_field, quads_bounds, scan_credential_tree,
};
use aiden_browser::policies::CssRect;
use serde_json::{Value, json};

thread_local! {
    static NEXT_ID: Cell<i64> = const { Cell::new(1) };
}

fn next_id() -> i64 {
    NEXT_ID.with(|id| {
        let value = id.get();
        id.set(value + 1);
        value
    })
}

/// `element(localName, attributes, children, extra)` as the CDP JSON the walker reads.
fn element(local_name: &str, attributes: &[(&str, &str)], children: Vec<Value>, extra: Value) -> Value {
    let mut node = json!({
        "backendNodeId": next_id(),
        "nodeType": 1,
        "nodeName": local_name.to_ascii_uppercase(),
        "localName": local_name,
        "attributes": attributes.iter().flat_map(|(k, v)| [*k, *v]).collect::<Vec<_>>(),
        "children": children,
    });
    if let Value::Object(extra) = extra {
        node.as_object_mut().unwrap().extend(extra);
    }
    node
}

fn document_node(children: Vec<Value>) -> Value {
    json!({ "backendNodeId": next_id(), "nodeType": 9, "nodeName": "#document", "children": children })
}

fn id(node: &Value) -> i64 {
    node["backendNodeId"].as_i64().unwrap()
}

fn sensitive(node: &Value) -> bool {
    let parsed: CdpDomNode = serde_json::from_value(node.clone()).unwrap();
    is_sensitive_field(parsed.local_name.as_deref().unwrap_or(&parsed.node_name), parsed.attributes.as_deref())
}

/// ts: password inputs and credential, one-time code and card autocomplete fields are sensitive
#[test]
fn password_inputs_and_credential_one_time_code_and_card_autocomplete_fields_are_sensitive() {
    let none = || json!({});
    let sensitive_nodes = [
        element("input", &[("type", "password")], vec![], none()),
        element("input", &[("type", " PassWord ")], vec![], none()),
        element("input", &[("type", "text"), ("autocomplete", "one-time-code")], vec![], none()),
        element("input", &[("autocomplete", "section-login current-password")], vec![], none()),
        element("input", &[("autocomplete", "new-password webauthn")], vec![], none()),
        element("input", &[("autocomplete", "billing cc-number")], vec![], none()),
        element("input", &[("autocomplete", "shipping cc-csc")], vec![], none()),
        element("select", &[("autocomplete", "cc-exp-month")], vec![], none()),
        element("div", &[("contenteditable", "true"), ("autocomplete", "one-time-code")], vec![], none()),
    ];
    for node in &sensitive_nodes {
        assert!(sensitive(node), "{}", node["attributes"]);
    }
    let ordinary = [
        element("input", &[("type", "text"), ("name", "password")], vec![], none()),
        element("input", &[("type", "email"), ("autocomplete", "username")], vec![], none()),
        element("input", &[("autocomplete", "shipping postal-code")], vec![], none()),
        element("input", &[("autocomplete", "section-cc tel")], vec![], none()),
        element("div", &[("type", "password")], vec![], none()),
        element("input", &[("type", "search"), ("aria-label", "Password manager search")], vec![], none()),
    ];
    for node in &ordinary {
        assert!(!sensitive(node), "{}", node["attributes"]);
    }
    assert_eq!(autocomplete_field_tokens(Some("section-a billing CC-Number")), ["cc-number"]);
}

/// ts: the walker finds fields in shadow roots and same-process frames, and reports unreadable frames
#[test]
fn the_walker_finds_fields_in_shadow_roots_and_same_process_frames_and_reports_unreadable_frames() {
    let none = || json!({});
    let shadow_password = element("input", &[("type", "password")], vec![], none());
    let framed = element("input", &[("autocomplete", "one-time-code")], vec![], none());
    let card = element("input", &[("autocomplete", "cc-number")], vec![], none());
    let templated = element("input", &[("type", "password")], vec![], none());
    let remote = element("iframe", &[("src", "https://pay.example/")], vec![], json!({ "frameId": "remote" }));
    let embed = element("embed", &[("type", "application/pdf")], vec![], none());
    let fragment = json!({
        "backendNodeId": next_id(), "nodeType": 11, "nodeName": "#document-fragment", "children": [shadow_password.clone()],
    });
    let host = element("login-form", &[], vec![], json!({ "shadowRoots": [fragment] }));
    let same_origin = element(
        "iframe",
        &[("src", "/frame")],
        vec![],
        json!({
            "frameId": "local",
            "contentDocument": document_node(vec![element("html", &[], vec![element("body", &[], vec![framed.clone()], none())], none())]),
        }),
    );
    let template = element("template", &[], vec![], json!({ "templateContent": document_node(vec![templated]) }));
    let root = document_node(vec![element(
        "html",
        &[],
        vec![element(
            "body",
            &[],
            vec![host, same_origin, card.clone(), template, remote.clone(), embed.clone()],
            none(),
        )],
        none(),
    )]);
    let root: CdpDomNode = serde_json::from_value(root).unwrap();
    let scan = scan_credential_tree(&root, &HashSet::new()).unwrap();
    assert_eq!(scan.sensitive, [id(&shadow_password), id(&framed), id(&card)]);
    assert_eq!(scan.opaque_frames, [id(&remote), id(&embed)]);
}

fn sorted(set: HashSet<i64>) -> Vec<i64> {
    let mut items: Vec<i64> = set.into_iter().collect();
    items.sort_unstable();
    items
}

/// ts: a tab remembers the fields it saw per renderer process, newest kept
#[test]
fn a_tab_remembers_the_fields_it_saw_per_renderer_process_newest_kept() {
    let mut memory = SensitiveFieldMemory::new();
    memory.remember(7, [41, 42]);
    assert_eq!(sorted(memory.of(7)), [41, 42]);
    assert_eq!(memory.of(8).len(), 0, "another process's node ids are other nodes");
    memory.remember(7, (0..10_000).map(|index| 1_000 + index));
    assert!(memory.of(7).contains(&10_999));
    assert!(!memory.of(7).contains(&41));
    assert!(memory.of(7).len() < 10_000);
    memory.remember(9, [5]);
    for process in 10..100 {
        memory.remember(process, [1]);
        memory.remember(9, [5]);
    }
    assert!(memory.of(9).contains(&5));
    assert_eq!(memory.of(10).len(), 0, "a process not seen for long is forgotten");
}

/// ts: quads become one bounding box; degenerate quads are none
#[test]
fn quads_become_one_bounding_box_degenerate_quads_are_none() {
    assert_eq!(
        quads_bounds(&[
            vec![10.0, 20.0, 110.0, 20.0, 110.0, 60.0, 10.0, 60.0],
            vec![0.0, 70.0, 50.0, 70.0, 50.0, 90.0, 0.0, 90.0]
        ]),
        Some(CssRect { x: 0.0, y: 20.0, width: 110.0, height: 70.0 })
    );
    assert_eq!(quads_bounds(&[vec![5.0; 8]]), None);
    assert_eq!(quads_bounds(&[]), None);
}
