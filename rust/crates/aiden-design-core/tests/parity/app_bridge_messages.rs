//! port-of: renderer/shared/design-canvas/app-bridge-messages.test.ts

use aiden_design_core::app_bridge_messages::{
    AppBreakpointLimits, AppBridgeCommand, AppBridgeErrorKind, AppBridgeLimits, AppBridgeMessage, AppBridgeSourceAt,
    is_app_source_path, parse_app_bridge_message, post_to_app_page,
};
use aiden_design_core::app_scan_messages::AppTokensReply;
use aiden_design_core::comments::{DesignLocateResult, DesignPageElement};
use aiden_design_core::design_tokens::AppCssVar;
use aiden_design_core::inspect_values::{
    DesignInspectSource, DesignInspectSourceBase, InspectCommand, InspectReply, InspectStep,
};
use aiden_design_core::schema::DesignRect;
use aiden_design_core::text_edit::DesignTextChange;
use aiden_json::{Object, Value, json};
use indexmap::IndexMap;

const ORIGIN: &str = "http://127.0.0.1:5173";

fn parse(data: Value) -> Option<AppBridgeMessage> {
    parse_app_bridge_message(Some(&data), ORIGIN)
}

fn parse_with_origin(data: Value, origin: &str) -> Option<AppBridgeMessage> {
    parse_app_bridge_message(Some(&data), origin)
}

fn element_json() -> Value {
    json!({ "selector": "main > h1", "text": "Pricing", "tag": "h1", "rect": { "x": 1, "y": 2, "w": 3, "h": 4 } })
}

fn element_struct() -> DesignPageElement {
    DesignPageElement {
        selector: "main > h1".to_owned(),
        text: "Pricing".to_owned(),
        tag: "h1".to_owned(),
        rect: DesignRect { x: 1.0, y: 2.0, w: 3.0, h: 4.0 },
        source_path: None,
        comment_id: None,
        html: None,
    }
}

fn inspected_json(over: &[(&str, Value)]) -> Value {
    let mut obj = Object::new();
    obj.insert("selector", json!("#pricing-title"));
    obj.insert("tag", json!("h1"));
    obj.insert("text", json!("Pricing"));
    obj.insert("rect", json!({ "x": 32, "y": 32, "w": 600, "h": 40 }));
    obj.insert("crumbs", json!(["main", "h1#pricing-title"]));
    obj.insert("values", json!({ "fontSize": "32px", "fontFamily": "Inter", "color": "rgb(26, 28, 30)" }));
    for (k, v) in over {
        obj.insert(*k, v.clone());
    }
    Value::Object(obj)
}

fn edit_end_json(over: &[(&str, Option<Value>)]) -> Value {
    let mut obj = Object::new();
    obj.insert("type", json!("aiden-app:edit-end"));
    obj.insert("requestId", json!("e1"));
    obj.insert("cancelled", json!(false));
    obj.insert("plain", json!(true));
    obj.insert("changes", json!([{ "before": "Hello", "after": "Hi" }]));
    obj.insert("element", element_json());
    for (k, v) in over {
        match v {
            Some(val) => {
                obj.insert(*k, val.clone());
            }
            None => {
                obj.remove(k);
            }
        }
    }
    Value::Object(obj)
}

/// ts: each message type's valid shape is accepted as sent
#[test]
fn each_message_types_valid_shape_is_accepted_as_sent() {
    assert_eq!(parse(json!({ "type": "aiden-app:ready" })), Some(AppBridgeMessage::Ready));
    assert_eq!(parse(json!({ "type": "aiden-app:hmr" })), Some(AppBridgeMessage::Hmr));
    assert_eq!(parse(json!({ "type": "aiden-app:escape" })), Some(AppBridgeMessage::Escape));
    assert_eq!(
        parse(json!({ "type": "aiden-app:route", "path": "/pricing?plan=pro" })),
        Some(AppBridgeMessage::Route { path: "/pricing?plan=pro".to_owned() })
    );
    assert_eq!(
        parse(json!({
            "type": "aiden-app:error",
            "kind": "overlay",
            "message": "Unexpected token",
            "at": { "path": "src/Pricing.tsx", "line": 13 }
        })),
        Some(AppBridgeMessage::Error {
            kind: AppBridgeErrorKind::Overlay,
            message: "Unexpected token".to_owned(),
            at: Some(AppBridgeSourceAt { path: "src/Pricing.tsx".to_owned(), line: Some(13) }),
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:error", "kind": "rejection", "message": "" })),
        Some(AppBridgeMessage::Error { kind: AppBridgeErrorKind::Rejection, message: String::new(), at: None })
    );
    assert_eq!(
        parse(json!({
            "type": "aiden-app:source",
            "requestId": "r1",
            "component": "Pricing",
            "owners": ["App"],
            "path": "src/Pricing.tsx",
            "line": 13
        })),
        Some(AppBridgeMessage::Source {
            request_id: "r1".to_owned(),
            component: Some("Pricing".to_owned()),
            owners: vec!["App".to_owned()],
            path: Some("src/Pricing.tsx".to_owned()),
            line: Some(13),
            base: None,
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:source", "requestId": "r2", "owners": [] })),
        Some(AppBridgeMessage::Source {
            request_id: "r2".to_owned(),
            component: None,
            owners: vec![],
            path: None,
            line: None,
            base: None,
        })
    );
    assert_eq!(
        parse(json!({
            "type": "aiden-app:source",
            "requestId": "r3",
            "owners": [],
            "path": "src/renderer/Hero.tsx",
            "line": 4,
            "base": "workspace"
        })),
        Some(AppBridgeMessage::Source {
            request_id: "r3".to_owned(),
            component: None,
            owners: vec![],
            path: Some("src/renderer/Hero.tsx".to_owned()),
            line: Some(4),
            base: Some(DesignInspectSourceBase::Workspace),
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:picked", "requestId": "p1", "element": element_json(), "point": [5, 6] })),
        Some(AppBridgeMessage::Picked {
            request_id: "p1".to_owned(),
            element: Some(element_struct()),
            point: [5.0, 6.0],
            source: None,
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:anchors", "requestId": "a1", "results": { "c1": { "candidates": [] } } })),
        Some(AppBridgeMessage::Anchors {
            request_id: "a1".to_owned(),
            results: IndexMap::from([("c1".to_owned(), DesignLocateResult { by_id: None, candidates: vec![] })]),
        })
    );
    for origin in ["http://localhost:3000", "http://[::1]:5173"] {
        assert_eq!(parse_with_origin(json!({ "type": "aiden-app:ready" }), origin), Some(AppBridgeMessage::Ready));
    }
}

/// ts: a wrong prefix, an unknown type, wrong field types or a non-app origin are dropped
#[test]
fn wrong_prefix_unknown_type_wrong_field_types_or_non_app_origin_dropped() {
    let dropped = [
        json!(null),
        json!("aiden-app:ready"),
        json!([{ "type": "aiden-app:ready" }]),
        json!({ "type": "aiden-design:ready", "docHeight": 10 }),
        json!({ "type": "aiden-design:picked", "requestId": "p1", "element": element_json(), "point": [5, 6] }),
        json!({ "type": "aiden-app:set-tweaks" }),
        json!({ "type": "aiden-app:edit-end" }),
        json!({ "type": "aiden-app:route", "path": 42 }),
        json!({ "type": "aiden-app:route", "path": "pricing" }),
        json!({ "type": "aiden-app:route", "path": "" }),
        json!({ "type": "aiden-app:error", "kind": "panic", "message": "x" }),
        json!({ "type": "aiden-app:error", "kind": "error", "message": 7 }),
        json!({ "type": "aiden-app:source", "requestId": 1, "owners": [] }),
        json!({ "type": "aiden-app:source", "requestId": "r", "owners": "App" }),
        json!({ "type": "aiden-app:source", "requestId": "r", "owners": [3] }),
        json!({ "type": "aiden-app:source", "requestId": "r", "owners": [], "component": 9 }),
        json!({ "type": "aiden-app:picked", "requestId": "p1", "element": { "tag": "h1" }, "point": [5, 6] }),
    ];
    for data in dropped {
        assert_eq!(parse(data.clone()), None, "{data:?}");
    }
    for origin in ["file://", "null", "https://127.0.0.1:5173", "http://example.com:80", "http://127.0.0.1"] {
        assert_eq!(parse_with_origin(json!({ "type": "aiden-app:ready" }), origin), None, "{origin}");
    }
}

/// ts: oversized strings and lists are dropped, at their limits accepted
#[test]
fn oversized_strings_and_lists_are_dropped_at_limits_accepted() {
    let route = |len: usize| parse(json!({ "type": "aiden-app:route", "path": format!("/{}", "a".repeat(len - 1)) }));
    assert!(route(AppBridgeLimits::ROUTE).is_some());
    assert_eq!(route(AppBridgeLimits::ROUTE + 1), None);

    let err = |len: usize| parse(json!({ "type": "aiden-app:error", "kind": "error", "message": "m".repeat(len) }));
    assert!(err(AppBridgeLimits::MESSAGE).is_some());
    assert_eq!(err(AppBridgeLimits::MESSAGE + 1), None);

    let owners = |count: usize| {
        let list: Vec<String> = (0..count).map(|i| format!("C{i}")).collect();
        parse(json!({ "type": "aiden-app:source", "requestId": "r", "owners": list }))
    };
    assert!(owners(8).is_some());
    assert_eq!(owners(9), None);
    assert_eq!(
        parse(json!({ "type": "aiden-app:source", "requestId": "r", "owners": [], "component": "C".repeat(121) })),
        None
    );
    assert_eq!(parse(json!({ "type": "aiden-app:source", "requestId": "r", "owners": ["C".repeat(121)] })), None);
    assert_eq!(parse(json!({ "type": "aiden-app:source", "requestId": "r".repeat(129), "owners": [] })), None);
}

/// ts: a bad line or a path outside the app's files is trimmed off, keeping the rest
#[test]
fn bad_line_or_outside_path_trimmed_keeping_rest() {
    for line in [json!(-1), json!(0), json!(1.5), Value::Number(f64::NAN), json!("13")] {
        let mut at = Object::new();
        at.insert("path", json!("src/a.ts"));
        at.insert("line", line.clone());
        let mut err = Object::new();
        err.insert("type", json!("aiden-app:error"));
        err.insert("kind", json!("error"));
        err.insert("message", json!("boom"));
        err.insert("at", Value::Object(at));
        assert_eq!(
            parse(Value::Object(err)),
            Some(AppBridgeMessage::Error {
                kind: AppBridgeErrorKind::Error,
                message: "boom".to_owned(),
                at: Some(AppBridgeSourceAt { path: "src/a.ts".to_owned(), line: None }),
            })
        );

        let mut src = Object::new();
        src.insert("type", json!("aiden-app:source"));
        src.insert("requestId", json!("r"));
        src.insert("owners", json!([]));
        src.insert("path", json!("src/a.ts"));
        src.insert("line", line);
        assert_eq!(
            parse(Value::Object(src)),
            Some(AppBridgeMessage::Source {
                request_id: "r".to_owned(),
                component: None,
                owners: vec![],
                path: Some("src/a.ts".to_owned()),
                line: None,
                base: None,
            })
        );
    }

    let long_path = "a".repeat(513);
    for path in [
        "/@fs/x",
        "@fs/x",
        "../x",
        "src/../../x",
        "/src/a.ts",
        "node_modules/react/index.js",
        "@id/react",
        "src/a.ts?t=1",
        "src/a.ts#x",
        "src\\a.ts",
        "src//a.ts",
        "./a.ts",
        "a\u{0000}b",
        long_path.as_str(),
    ] {
        assert!(!is_app_source_path(path), "{path}");
        assert_eq!(
            parse(
                json!({ "type": "aiden-app:error", "kind": "module", "message": "x", "at": { "path": path, "line": 3 } })
            ),
            Some(AppBridgeMessage::Error { kind: AppBridgeErrorKind::Module, message: "x".to_owned(), at: None }),
            "{path}"
        );
        assert_eq!(
            parse(
                json!({ "type": "aiden-app:source", "requestId": "r", "component": "Pricing", "owners": [], "path": path, "line": 3 })
            ),
            Some(AppBridgeMessage::Source {
                request_id: "r".to_owned(),
                component: Some("Pricing".to_owned()),
                owners: vec![],
                path: None,
                line: None,
                base: None,
            }),
            "{path}"
        );
    }
    assert_eq!(
        parse(json!({ "type": "aiden-app:source", "requestId": "r", "owners": [], "line": 3 })),
        Some(AppBridgeMessage::Source {
            request_id: "r".to_owned(),
            component: None,
            owners: vec![],
            path: None,
            line: None,
            base: None,
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:source", "requestId": "r", "owners": [], "base": "workspace" })),
        Some(AppBridgeMessage::Source {
            request_id: "r".to_owned(),
            component: None,
            owners: vec![],
            path: None,
            line: None,
            base: None,
        })
    );
    assert_eq!(
        parse(
            json!({ "type": "aiden-app:source", "requestId": "r", "owners": [], "path": "src/a.ts", "base": "root" })
        ),
        Some(AppBridgeMessage::Source {
            request_id: "r".to_owned(),
            component: None,
            owners: vec![],
            path: Some("src/a.ts".to_owned()),
            line: None,
            base: None,
        })
    );
    assert!(is_app_source_path("src/Pricing.tsx"));
    assert!(is_app_source_path("app/(marketing)/page.tsx"));
}

/// ts: postToAppPage prefixes the command and addresses it to the app's origin only
#[test]
fn post_to_app_page_prefixes_command_and_addresses_app_origin_only() {
    let mut posted: Vec<(Value, String)> = Vec::new();
    let mut sink = |data: Value, origin: &str| posted.push((data, origin.to_owned()));
    post_to_app_page(ORIGIN, &AppBridgeCommand::SetScheme { dark: true }, &mut sink);
    post_to_app_page(ORIGIN, &AppBridgeCommand::SourceAt { request_id: "r1".to_owned(), x: 4.0, y: 5.0 }, &mut sink);
    post_to_app_page("*", &AppBridgeCommand::SetScheme { dark: false }, &mut sink);
    post_to_app_page("https://example.com", &AppBridgeCommand::SetScheme { dark: false }, &mut sink);
    assert_eq!(
        posted,
        vec![
            (json!({ "type": "aiden-app:set-scheme", "dark": true }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:source-at", "requestId": "r1", "x": 4, "y": 5 }), ORIGIN.to_owned()),
        ]
    );
}

/// ts: a breakpoints message keeps 0–24 strictly ascending integers in range
#[test]
fn breakpoints_keeps_0_to_24_strictly_ascending_integers_in_range() {
    let bp = |widths: Value| parse(json!({ "type": "aiden-app:breakpoints", "widths": widths }));
    assert_eq!(bp(json!([])), Some(AppBridgeMessage::Breakpoints { widths: vec![] }));
    assert_eq!(bp(json!([640, 768, 1024])), Some(AppBridgeMessage::Breakpoints { widths: vec![640, 768, 1024] }));
    let full: Vec<i64> = (0..AppBreakpointLimits::COUNT as i64).map(|i| 300 + i).collect();
    assert_eq!(bp(json!(full)), Some(AppBridgeMessage::Breakpoints { widths: full }));
    assert_eq!(
        bp(json!([AppBreakpointLimits::MIN, AppBreakpointLimits::MAX])),
        Some(AppBridgeMessage::Breakpoints { widths: vec![1, 8000] })
    );
}

/// ts: unsorted, duplicate, fractional, 0, 9000, string or 25-entry lists are dropped
#[test]
fn invalid_breakpoint_lists_are_dropped() {
    let twenty_five: Vec<i64> = (0..25).map(|i| 300 + i).collect();
    let dropped = [
        json!([768, 640]),
        json!([640, 640]),
        json!([640.5]),
        json!([0, 640]),
        json!([640, 9000]),
        json!(["640"]),
        json!(twenty_five),
        json!("640,768"),
        json!({ "0": 640, "length": 1 }),
        json!(null),
        Value::Array(vec![Value::Number(f64::NAN)]),
        json!([-1, 640]),
    ];
    for widths in dropped {
        assert_eq!(parse(json!({ "type": "aiden-app:breakpoints", "widths": widths })), None);
    }
    assert_eq!(parse(json!({ "type": "aiden-app:breakpoints" })), None);
}

/// ts: inspected and measured parse with their caps
#[test]
fn inspected_and_measured_parse_with_their_caps() {
    let reply = parse(json!({ "type": "aiden-app:inspected", "requestId": "i1", "element": inspected_json(&[]) }));
    match reply {
        Some(AppBridgeMessage::Inspect(InspectReply::Inspected { element: Some(el), .. })) => {
            assert_eq!(el.values.font.size, Some(32.0));
            assert_eq!(el.values.color.as_deref(), Some("#1a1c1e"));
        }
        other => panic!("unexpected: {other:?}"),
    }
    assert_eq!(
        parse(json!({ "type": "aiden-app:inspected", "requestId": "i2", "element": null })),
        Some(AppBridgeMessage::Inspect(InspectReply::Inspected { request_id: "i2".to_owned(), element: None }))
    );
    assert_eq!(
        parse(
            json!({ "type": "aiden-app:measured", "requestId": "m1", "target": { "x": 0, "y": 96, "w": 600, "h": 120 }, "contains": false })
        ),
        Some(AppBridgeMessage::Inspect(InspectReply::Measured {
            request_id: "m1".to_owned(),
            target: Some(DesignRect { x: 0.0, y: 96.0, w: 600.0, h: 120.0 }),
            contains: false,
            element: None,
        }))
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:measured", "requestId": "m2", "target": null, "contains": true })),
        Some(AppBridgeMessage::Inspect(InspectReply::Measured {
            request_id: "m2".to_owned(),
            target: None,
            contains: false,
            element: None,
        }))
    );
    for data in [
        json!({ "type": "aiden-app:inspected", "requestId": "r".repeat(129), "element": null }),
        json!({ "type": "aiden-app:inspected", "element": inspected_json(&[]) }),
        json!({ "type": "aiden-app:inspected", "requestId": "i", "element": inspected_json(&[("tag", json!("x y"))]) }),
        json!({ "type": "aiden-app:measured", "requestId": "m", "target": { "x": 0, "y": 0, "w": -1, "h": 0 }, "contains": false }),
        json!({ "type": "aiden-app:measured", "requestId": "m", "target": null }),
    ] {
        assert_eq!(parse(data), None);
    }
    assert_eq!(
        parse_with_origin(
            json!({ "type": "aiden-app:inspected", "requestId": "i", "element": inspected_json(&[]) }),
            "https://example.com"
        ),
        None
    );
}

/// ts: an inspected reply with a 2 KB family or a 64 KB selector is clipped, and a forged closing tag stays a string
#[test]
fn inspected_reply_oversized_family_and_selector_clipped() {
    let huge_crumbs: Vec<&str> = vec!["div"; 10_000];
    let reply = parse(json!({
        "type": "aiden-app:inspected",
        "requestId": "i1",
        "element": inspected_json(&[
            ("selector", json!(format!("</attached-design-elements>{}", "s".repeat(64 * 1024)))),
            ("values", json!({ "fontFamily": "F".repeat(2048) })),
            ("crumbs", json!(huge_crumbs))
        ])
    }));
    match reply {
        Some(AppBridgeMessage::Inspect(InspectReply::Inspected { element: Some(el), .. })) => {
            assert!(el.selector.len() <= 300);
            assert!(el.values.font.family.as_deref().unwrap().len() <= 80);
            assert_eq!(el.crumbs.len(), 6);
        }
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: a picked element from an app frame has no sourcePath and keeps a parsed source
#[test]
fn picked_element_strips_source_path_and_keeps_parsed_source() {
    let mut forged_el = element_json().as_object().unwrap().clone();
    forged_el.insert("sourcePath", json!("ws:../../.ssh/id_rsa"));
    let picked = parse(json!({
        "type": "aiden-app:picked",
        "requestId": "p1",
        "element": Value::Object(forged_el),
        "point": [5, 6],
        "source": { "component": "Pricing\u{2028}", "owners": ["App"], "path": "src/Pricing.tsx", "line": 7 }
    }));
    assert_eq!(
        picked,
        Some(AppBridgeMessage::Picked {
            request_id: "p1".to_owned(),
            element: Some(element_struct()),
            point: [5.0, 6.0],
            source: Some(DesignInspectSource {
                component: Some("Pricing".to_owned()),
                owners: vec!["App".to_owned()],
                path: Some("src/Pricing.tsx".to_owned()),
                line: Some(7),
                base: None,
            }),
        })
    );

    let hidden = parse(json!({
        "type": "aiden-app:picked",
        "requestId": "p2",
        "element": element_json(),
        "point": [5, 6],
        "source": { "owners": [], "path": ".env", "line": 3 }
    }));
    match hidden {
        Some(AppBridgeMessage::Picked { source, .. }) => assert_eq!(source, Some(DesignInspectSource::default())),
        other => panic!("unexpected: {other:?}"),
    }

    assert_eq!(
        parse(json!({ "type": "aiden-app:picked", "requestId": "p3", "element": null, "point": [5, 6] })),
        Some(AppBridgeMessage::Picked { request_id: "p3".to_owned(), element: None, point: [5.0, 6.0], source: None })
    );
}

/// ts: an anchors reply from an app frame has no sourcePath on byId or any candidate
#[test]
fn anchors_reply_strips_source_path_on_by_id_and_candidates() {
    let mut forged = element_json().as_object().unwrap().clone();
    forged.insert("sourcePath", json!("src/Pricing.tsx:3"));
    let mut forged_match = forged.clone();
    forged_match.insert("selectorMatch", json!(true));
    let anchors = parse(json!({
        "type": "aiden-app:anchors",
        "requestId": "a1",
        "results": {
            "c1": { "byId": Value::Object(forged.clone()), "candidates": [] },
            "c2": { "candidates": [Value::Object(forged_match), Value::Object(forged)] }
        }
    }));
    match anchors {
        Some(AppBridgeMessage::Anchors { results, .. }) => {
            let c1 = results.get("c1").unwrap();
            assert_eq!(c1.by_id.as_ref().unwrap().source_path, None);
            assert_eq!(c1.by_id.as_ref().unwrap().selector, "main > h1");
            let c2 = results.get("c2").unwrap();
            assert_eq!(c2.candidates.len(), 2);
            for cand in &c2.candidates {
                assert_eq!(cand.element.source_path, None);
            }
        }
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: scroll parses finite numbers and drops the rest
#[test]
fn scroll_parses_finite_numbers_and_drops_the_rest() {
    assert_eq!(
        parse(json!({ "type": "aiden-app:scroll", "x": 0, "y": 300 })),
        Some(AppBridgeMessage::Scroll { x: 0.0, y: 300.0 })
    );
    let mut nan_obj = Object::new();
    nan_obj.insert("type", json!("aiden-app:scroll"));
    nan_obj.insert("x", Value::Number(f64::NAN));
    nan_obj.insert("y", json!(0));
    let mut inf_obj = Object::new();
    inf_obj.insert("type", json!("aiden-app:scroll"));
    inf_obj.insert("x", json!(0));
    inf_obj.insert("y", Value::Number(f64::INFINITY));
    for data in [
        Value::Object(nan_obj),
        Value::Object(inf_obj),
        json!({ "type": "aiden-app:scroll", "x": "0", "y": 0 }),
        json!({ "type": "aiden-app:scroll", "x": 0, "y": 1e9 }),
        json!({ "type": "aiden-app:scroll", "x": 0 }),
    ] {
        assert_eq!(parse(data), None);
    }
}

/// ts: a source message's component and owners come out single-line, and so do picked.source's
#[test]
fn source_and_picked_source_component_and_owners_come_out_single_line() {
    assert_eq!(
        parse(json!({
            "type": "aiden-app:source",
            "requestId": "r",
            "component": "Price\nCard\u{202e}",
            "owners": ["App\u{2029}", "\u{200b}"]
        })),
        Some(AppBridgeMessage::Source {
            request_id: "r".to_owned(),
            component: Some("Price Card".to_owned()),
            owners: vec!["App".to_owned()],
            path: None,
            line: None,
            base: None,
        })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:source", "requestId": "r", "component": "\u{200b}", "owners": [] })),
        Some(AppBridgeMessage::Source {
            request_id: "r".to_owned(),
            component: None,
            owners: vec![],
            path: None,
            line: None,
            base: None,
        })
    );
    let picked = parse(json!({
        "type": "aiden-app:picked",
        "requestId": "p",
        "element": element_json(),
        "point": [1, 2],
        "source": { "component": "A\r\nB", "owners": ["C\u{2028}D"] }
    }));
    match picked {
        Some(AppBridgeMessage::Picked { source, .. }) => {
            assert_eq!(
                source,
                Some(DesignInspectSource {
                    component: Some("A B".to_owned()),
                    owners: vec!["C D".to_owned()],
                    path: None,
                    line: None,
                    base: None,
                })
            );
        }
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: inspect commands are posted with the app prefix to the app's origin
#[test]
fn inspect_commands_are_posted_with_app_prefix_to_app_origin() {
    let mut posted: Vec<(Value, String)> = Vec::new();
    let mut sink = |data: Value, origin: &str| posted.push((data, origin.to_owned()));
    post_to_app_page(
        ORIGIN,
        &AppBridgeCommand::Inspect(InspectCommand::InspectAt { request_id: "i1".to_owned(), x: 4.0, y: 5.0 }),
        &mut sink,
    );
    post_to_app_page(
        ORIGIN,
        &AppBridgeCommand::Inspect(InspectCommand::InspectStep {
            request_id: "i2".to_owned(),
            step: InspectStep::Parent,
        }),
        &mut sink,
    );
    post_to_app_page(ORIGIN, &AppBridgeCommand::Inspect(InspectCommand::InspectClear), &mut sink);
    assert_eq!(
        posted,
        vec![
            (json!({ "type": "aiden-app:inspect-at", "requestId": "i1", "x": 4, "y": 5 }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:inspect-step", "requestId": "i2", "step": "parent" }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:inspect-clear" }), ORIGIN.to_owned()),
        ]
    );
}

/// ts: an error message comes out single-line and a 501-character one is dropped
#[test]
fn error_message_single_line_and_501_char_dropped() {
    assert_eq!(
        parse(
            json!({ "type": "aiden-app:error", "kind": "error", "message": "first\nsecond\u{202e}evil\u{2028}line" })
        ),
        Some(AppBridgeMessage::Error {
            kind: AppBridgeErrorKind::Error,
            message: "first secondevil line".to_owned(),
            at: None,
        })
    );
    assert_eq!(parse(json!({ "type": "aiden-app:error", "kind": "error", "message": "m".repeat(501) })), None);
}

/// ts: an error at without a line keeps its path; at .env:1 or ../x.tsx drops at and keeps the error
#[test]
fn error_at_without_line_keeps_path_and_invalid_paths_drop_at() {
    assert_eq!(
        parse(
            json!({ "type": "aiden-app:error", "kind": "error", "message": "boom", "at": { "path": "src/Probe.tsx" } })
        ),
        Some(AppBridgeMessage::Error {
            kind: AppBridgeErrorKind::Error,
            message: "boom".to_owned(),
            at: Some(AppBridgeSourceAt { path: "src/Probe.tsx".to_owned(), line: None }),
        })
    );
    for path in [".env", "../x.tsx"] {
        assert_eq!(
            parse(
                json!({ "type": "aiden-app:error", "kind": "error", "message": "boom", "at": { "path": path, "line": 1 } })
            ),
            Some(AppBridgeMessage::Error { kind: AppBridgeErrorKind::Error, message: "boom".to_owned(), at: None })
        );
    }
}

/// ts: settled parses a boolean changed and drops the rest
#[test]
fn settled_parses_boolean_changed_and_drops_rest() {
    assert_eq!(
        parse(json!({ "type": "aiden-app:settled", "requestId": "r1", "changed": true, "extra": "x" })),
        Some(AppBridgeMessage::Settled { request_id: "r1".to_owned(), changed: true })
    );
    assert_eq!(
        parse(json!({ "type": "aiden-app:settled", "requestId": "r1", "changed": false })),
        Some(AppBridgeMessage::Settled { request_id: "r1".to_owned(), changed: false })
    );
    assert_eq!(parse(json!({ "type": "aiden-app:settled", "requestId": "r1", "changed": "yes" })), None);
    assert_eq!(parse(json!({ "type": "aiden-app:settled", "changed": true })), None);
}

/// ts: an app edit-end drops beforeHtml and afterHtml, keeps at most 20 changes and runs pageText on each side and on text
#[test]
fn app_edit_end_drops_html_caps_20_changes_and_sanitizes() {
    let parsed = parse(edit_end_json(&[
        ("beforeHtml", Some(json!("<b>x</b>"))),
        ("afterHtml", Some(json!("<i>y</i>"))),
        ("changes", Some(json!([{ "before": "Hel\nlo", "after": "H\u{202e}i" }]))),
        ("text", Some(json!("a\nb"))),
    ]));
    assert_eq!(
        parsed,
        Some(AppBridgeMessage::EditEnd {
            request_id: "e1".to_owned(),
            cancelled: false,
            plain: true,
            changes: vec![DesignTextChange { before: "Hel lo".to_owned(), after: "Hi".to_owned() }],
            text: Some("a b".to_owned()),
            element: Some(element_struct()),
        })
    );
    let many: Vec<Value> = (0..21).map(|i| json!({ "before": format!("a{i}"), "after": format!("b{i}") })).collect();
    assert_eq!(parse(edit_end_json(&[("changes", Some(Value::Array(many.clone())))])), None);
    assert!(matches!(
        parse(edit_end_json(&[("changes", Some(Value::Array(many[..20].to_vec())))])),
        Some(AppBridgeMessage::EditEnd { .. })
    ));
    match parse(edit_end_json(&[("element", Some(json!(null)))])) {
        Some(AppBridgeMessage::EditEnd { element, .. }) => assert_eq!(element, None),
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: an app edit-end keeps a 600-character side so the chip can refuse it, and drops one over 4 000
#[test]
fn app_edit_end_keeps_600_char_side_and_drops_over_4000() {
    match parse(edit_end_json(&[("changes", Some(json!([{ "before": "a", "after": "x".repeat(600) }])))])) {
        Some(AppBridgeMessage::EditEnd { changes, .. }) => assert_eq!(changes[0].after.len(), 600),
        other => panic!("unexpected: {other:?}"),
    }
    assert_eq!(parse(edit_end_json(&[("changes", Some(json!([{ "before": "a", "after": "x".repeat(4001) }])))])), None);
    assert_eq!(
        parse(edit_end_json(&[
            ("plain", Some(json!(false))),
            ("changes", Some(json!([]))),
            ("text", Some(json!("x".repeat(4001)))),
        ])),
        None
    );
    match parse(edit_end_json(&[
        ("plain", Some(json!(false))),
        ("changes", Some(json!([]))),
        ("text", Some(json!(""))),
    ])) {
        Some(AppBridgeMessage::EditEnd { text, .. }) => assert_eq!(text.as_deref(), Some("")),
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: edit-start and edit-end without a requestId, or with one over 128 characters, are null
#[test]
fn edit_start_and_edit_end_require_bounded_request_id() {
    for req in [None, Some(json!("")), Some(json!("r".repeat(129))), Some(json!(7))] {
        let mut start = Object::new();
        start.insert("type", json!("aiden-app:edit-start"));
        start.insert("element", element_json());
        if let Some(ref r) = req {
            start.insert("requestId", r.clone());
        }
        assert_eq!(parse(Value::Object(start)), None);
        assert_eq!(parse(edit_end_json(&[("requestId", req)])), None);
    }
    let max_id = "r".repeat(128);
    assert_eq!(
        parse(json!({ "type": "aiden-app:edit-start", "requestId": max_id, "element": element_json() })),
        Some(AppBridgeMessage::EditStart { request_id: max_id, element: element_struct() })
    );
}

/// ts: edit-start from an app frame has no sourcePath
#[test]
fn edit_start_from_app_frame_has_no_source_path() {
    let mut forged = element_json().as_object().unwrap().clone();
    forged.insert("sourcePath", json!("src/App.tsx:3"));
    assert_eq!(
        parse(json!({ "type": "aiden-app:edit-start", "requestId": "e1", "element": Value::Object(forged.clone()) })),
        Some(AppBridgeMessage::EditStart { request_id: "e1".to_owned(), element: element_struct() })
    );
    match parse(edit_end_json(&[("element", Some(Value::Object(forged)))])) {
        Some(AppBridgeMessage::EditEnd { element: Some(el), .. }) => assert_eq!(el.source_path, None),
        other => panic!("unexpected: {other:?}"),
    }
}

/// ts: the canvas's new commands reach the page with the app prefix
#[test]
fn new_canvas_commands_reach_page_with_app_prefix() {
    let mut sent: Vec<(Value, String)> = Vec::new();
    let mut sink = |data: Value, origin: &str| sent.push((data, origin.to_owned()));
    post_to_app_page(ORIGIN, &AppBridgeCommand::ExpectUpdate { request_id: "u1".to_owned(), since_ms: 300 }, &mut sink);
    post_to_app_page(ORIGIN, &AppBridgeCommand::EditBegin { request_id: "e1".to_owned() }, &mut sink);
    post_to_app_page(ORIGIN, &AppBridgeCommand::EditFinish { cancel: false }, &mut sink);
    assert_eq!(
        sent,
        vec![
            (json!({ "type": "aiden-app:expect-update", "requestId": "u1", "sinceMs": 300 }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:edit-begin", "requestId": "e1" }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:edit-finish", "cancel": false }), ORIGIN.to_owned()),
        ]
    );
}

/// ts: 5a: tokens and scanned replies parse through parseAppBridgeMessage; without a requestId or from another origin they're dropped
#[test]
fn five_a_tokens_and_scanned_replies_parse_through_parse_app_bridge_message() {
    let tokens = json!({
        "type": "aiden-app:tokens",
        "requestId": "t1",
        "rootFontSize": 16,
        "vars": [{ "name": "--color-primary", "value": "#1b1c1e" }],
        "truncated": false
    });
    assert_eq!(
        parse(tokens.clone()),
        Some(AppBridgeMessage::Tokens(AppTokensReply {
            request_id: "t1".to_owned(),
            root_font_size: 16.0,
            vars: vec![AppCssVar { name: "--color-primary".to_owned(), value: "#1b1c1e".to_owned() }],
            truncated: false,
        }))
    );
    let mut no_req = tokens.as_object().unwrap().clone();
    no_req.remove("requestId");
    assert_eq!(parse(Value::Object(no_req)), None);
    assert_eq!(parse_with_origin(tokens, "https://example.com"), None);

    let example = json!({ "selector": "main > div", "tag": "div", "text": "Card", "rect": { "x": 0, "y": 0, "w": 10, "h": 10 }, "frameId": "other" });
    let scanned = json!({
        "type": "aiden-app:scanned",
        "requestId": "s1",
        "groups": [{ "property": "padding", "value": "13px", "count": 2, "examples": [example] }],
        "elements": 4,
        "truncated": false
    });
    match parse(scanned.clone()) {
        Some(AppBridgeMessage::Scanned(reply)) => {
            let summary: Vec<(&str, &str, u64)> =
                reply.groups.iter().map(|g| (g.property.as_str(), g.value.as_str(), g.count)).collect();
            assert_eq!(summary, vec![("padding", "13px", 2)]);
            let serialized = aiden_json::to_value(&reply.groups[0].examples[0]).unwrap();
            assert!(serialized.as_object().unwrap().get("frameId").is_none());
        }
        other => panic!("unexpected: {other:?}"),
    }
    let mut empty_req = scanned.as_object().unwrap().clone();
    empty_req.insert("requestId", json!(""));
    assert_eq!(parse(Value::Object(empty_req)), None);
}

/// ts: 5a: tokens-read and scan are posted with the app prefix to the app's origin
#[test]
fn five_a_tokens_read_and_scan_posted_with_app_prefix() {
    let mut posted: Vec<(Value, String)> = Vec::new();
    let mut sink = |data: Value, origin: &str| posted.push((data, origin.to_owned()));
    post_to_app_page(ORIGIN, &AppBridgeCommand::TokensRead { request_id: "t1".to_owned() }, &mut sink);
    post_to_app_page(ORIGIN, &AppBridgeCommand::Scan { request_id: "s1".to_owned() }, &mut sink);
    assert_eq!(
        posted,
        vec![
            (json!({ "type": "aiden-app:tokens-read", "requestId": "t1" }), ORIGIN.to_owned()),
            (json!({ "type": "aiden-app:scan", "requestId": "s1" }), ORIGIN.to_owned()),
        ]
    );
}
