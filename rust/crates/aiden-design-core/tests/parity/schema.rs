//! port-of: renderer/shared/design-canvas/schema.test.ts

use std::collections::HashSet;

use aiden_design_core::app_frame::{AppViewport, DESIGN_FRAME_HEADER_PX};
use aiden_design_core::component_frame::component_card_key;
use aiden_design_core::connectors::DesignBox;
use aiden_design_core::measures::can_keep_measures;
use aiden_design_core::placement::{PlaceFrameInput, PlaceFrameResult, place_frame};
use aiden_design_core::ready_for_dev::DesignReadyForDev;
use aiden_design_core::schema::{
    DesignArrow, DesignAuthor, DesignCanvas, DesignCanvasLimits, DesignCanvasParseResult, DesignColor,
    DesignColorScheme, DesignFrame, DesignFrameKind, DesignGuide, DesignPage, DesignShapeKind, DesignTextSize,
    app_route_key, can_design_guide, empty_design_canvas, is_app_route_key, is_design_relative_path, is_source_stamp,
    parse_design_canvas, shown_component_cards, styles_frame_on, with_removed_component_cards,
};
use aiden_json::{Object, Value, json};
use indexmap::IndexMap;
use pretty_assertions::assert_eq;

fn roundtrip_value(doc: &DesignCanvas) -> Value {
    let val = aiden_json::to_value(doc).unwrap();
    aiden_json::parse(&aiden_json::to_string(&val)).unwrap()
}

fn merge_obj(mut base: Value, overrides: Value) -> Value {
    if let (Some(base_obj), Some(over_obj)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in over_obj.iter() {
            base_obj.insert(k.as_str(), v.clone());
        }
    }
    base
}

fn frame_val(overrides: Value) -> Value {
    merge_obj(
        json!({
            "id": "f1",
            "kind": "note",
            "title": "Note",
            "x": 0,
            "y": 0,
            "w": 200,
            "h": 120,
            "text": "hello",
            "createdBy": "person",
        }),
        overrides,
    )
}

fn frame_without(overrides: Value, remove_keys: &[&str]) -> Value {
    let mut v = frame_val(overrides);
    if let Some(obj) = v.as_object_mut() {
        for k in remove_keys {
            obj.remove(k);
        }
    }
    v
}

fn canvas_val(overrides: Value) -> Value {
    merge_obj(
        json!({
            "version": 3,
            "revision": 3,
            "pages": [{ "id": "page-1", "name": "Page 1" }],
            "chatPages": {},
            "frames": [],
            "comments": [],
        }),
        overrides,
    )
}

fn parsed(value: &Value) -> (DesignCanvas, usize) {
    match parse_design_canvas(value) {
        DesignCanvasParseResult::Ok { doc, dropped } => (doc, dropped),
        DesignCanvasParseResult::Err { issues } => panic!("expected ok parse, got issues: {}", issues.join("; ")),
    }
}

fn app_frame_val(overrides: Value) -> Value {
    frame_without(
        merge_obj(
            json!({
                "id": "app-1",
                "kind": "app",
                "title": "Pricing",
                "appRoot": ".",
                "route": "/pricing",
                "viewport": { "width": 1280, "height": 800 },
                "scale": 0.5,
                "w": 9999,
                "h": 9999,
            }),
            overrides,
        ),
        &["text"],
    )
}

fn raw_measure(id: &str, overrides: Value) -> Value {
    merge_obj(
        json!({
            "id": id,
            "from": { "selector": "main > h1", "tag": "h1", "text": "Pricing", "rect": { "x": 100, "y": 100, "w": 400, "h": 40 } },
            "to": { "selector": "main > section", "tag": "section", "text": "Pro", "rect": { "x": 100, "y": 164, "w": 400, "h": 300 } },
            "relation": "apart",
            "gaps": { "kind": "apart", "horizontal": null, "vertical": 24 },
            "state": "ok",
            "createdAt": "2026-11-29T00:00:00.000Z",
        }),
        overrides,
    )
}

fn styles_frame_val(overrides: Value) -> Value {
    merge_obj(
        json!({
            "id": "s1",
            "kind": "styles",
            "title": "Web",
            "appRoot": "apps/web",
            "x": 0,
            "y": 0,
            "w": 960,
            "h": 720,
            "createdBy": "person",
        }),
        overrides,
    )
}

fn component_frame_val(overrides: Value) -> Value {
    merge_obj(
        json!({
            "id": "c1",
            "kind": "component",
            "title": "Primary",
            "x": 20,
            "y": 30,
            "w": 999,
            "h": 999,
            "appRoot": "apps/web",
            "componentFile": "src/Button.canvas.tsx",
            "exportName": "Primary",
            "viewport": { "width": 400, "height": 240 },
            "scale": 1,
            "colorScheme": "dark",
            "label": "Hover",
            "guide": "columns-4",
            "createdBy": "person",
        }),
        overrides,
    )
}

/// ts: an empty canvas parses with nothing dropped
#[test]
fn empty_canvas_parses_with_nothing_dropped() {
    let empty = empty_design_canvas();
    assert_eq!(empty.revision, 0);
    assert_eq!(empty.version, 3);
    assert_eq!(empty.pages, vec![DesignPage { id: "page-1".into(), name: "Page 1".into(), named_for: None }]);
    assert!(empty.chat_pages.is_empty());
    let val = aiden_json::to_value(&empty).unwrap();
    let (doc, dropped) = parsed(&val);
    assert_eq!(dropped, 0);
    assert_eq!(doc, empty);
}

/// ts: a frame of an unknown kind is dropped and counted
#[test]
fn unknown_kind_frame_dropped() {
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [frame_val(json!({ "id": "a", "kind": "page" })), frame_val(json!({ "id": "b" }))]
    })));
    let ids: Vec<&str> = doc.frames.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["b"]);
    assert_eq!(dropped, 1);
}

/// ts: sizes clamp to 40..8000 and coordinates to +-1,000,000
#[test]
fn sizes_and_coordinates_clamp() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "small", "w": 5, "h": 5 })),
            frame_val(json!({ "id": "big", "w": 99999, "x": 5_000_000_000.0, "y": -5_000_000_000.0 })),
        ]
    })));
    assert_eq!(doc.frames[0].w, 40.0);
    assert_eq!(doc.frames[0].h, 40.0);
    assert_eq!(doc.frames[1].w, 8000.0);
    assert_eq!(doc.frames[1].x, 1_000_000.0);
    assert_eq!(doc.frames[1].y, -1_000_000.0);
}

/// ts: file frames whose path escapes the workspace or names a hidden file are dropped
#[test]
fn unsafe_file_frame_paths_dropped() {
    let unsafe_paths = ["../a.html", "/abs.html", ".git/config", "design/.env", "a\\b.html", "a\u{0000}.html"];
    let mut frames: Vec<Value> = unsafe_paths
        .iter()
        .enumerate()
        .map(|(i, p)| frame_val(json!({ "id": format!("bad{i}"), "kind": "file", "path": p })))
        .collect();
    frames.push(frame_val(json!({ "id": "good", "kind": "file", "path": "design/hero.html" })));
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": frames })));
    let got: Vec<(&str, Option<&str>)> = doc.frames.iter().map(|e| (e.id.as_str(), e.path.as_deref())).collect();
    assert_eq!(got, vec![("good", Some("design/hero.html"))]);
    assert_eq!(dropped, unsafe_paths.len());
}

/// ts: a page keeps at most 400 frames, in document order
#[test]
fn page_keeps_at_most_400_frames() {
    let one_page: Vec<Value> = (0..401).map(|i| frame_val(json!({ "id": format!("f{i}") }))).collect();
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": one_page })));
    assert_eq!(doc.frames.len(), 400);
    assert_eq!(doc.frames[0].id, "f0");
    assert_eq!(doc.frames[399].id, "f399");
    assert_eq!(dropped, 1);
}

/// ts: caps pages at 200, frames at 4000 and comments at 2000
#[test]
fn caps_pages_frames_and_comments() {
    assert_eq!(DesignCanvasLimits::PAGES, 200);
    let pages: Vec<Value> = (0..205).map(|i| json!({ "id": format!("p{i}"), "name": format!("P{i}") })).collect();
    let mut spread = Vec::new();
    for p in 0..11 {
        let pid = format!("p{p}");
        for i in 0..400 {
            spread.push(frame_val(json!({ "id": format!("{pid}-{i}"), "pageId": pid })));
        }
    }
    let comments: Vec<Value> = (0..2005)
        .map(|i| {
            json!({
                "id": format!("c{i}"),
                "x": 0,
                "y": 0,
                "note": "",
                "state": "open",
                "anchorState": "anchored",
                "createdAt": "t",
            })
        })
        .collect();
    let (doc, dropped) = parsed(&canvas_val(json!({ "pages": pages, "frames": spread, "comments": comments })));
    assert_eq!(doc.pages.len(), 200);
    assert_eq!(doc.pages[199].id, "p199");
    assert_eq!(doc.frames.len(), 4000);
    assert_eq!(doc.frames.iter().filter(|e| e.page_id == "p10").count(), 0);
    assert_eq!(doc.frames.iter().filter(|e| e.page_id == "p9").count(), 400);
    assert_eq!(doc.comments.len(), 2000);
    assert_eq!(dropped, 5 + 400 + 5);
}

/// ts: a groupId naming a missing group is removed but the frame stays
#[test]
fn missing_group_id_removed_frame_stays() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_without(json!({ "id": "g", "kind": "group", "title": "Group" }), &["text"]),
            frame_val(json!({ "id": "inside", "groupId": "g" })),
            frame_val(json!({ "id": "orphan", "groupId": "missing" })),
            frame_val(json!({ "id": "not-a-group", "groupId": "inside" })),
        ]
    })));
    let by_id = |id: &str| doc.frames.iter().find(|e| e.id == id);
    assert_eq!(by_id("inside").unwrap().group_id.as_deref(), Some("g"));
    assert!(by_id("orphan").is_some());
    assert!(by_id("orphan").unwrap().group_id.is_none());
    assert!(by_id("not-a-group").unwrap().group_id.is_none());
}

/// ts: duplicate frame ids keep the first occurrence
#[test]
fn duplicate_frame_ids_keep_first() {
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "same", "title": "First" })),
            frame_val(json!({ "id": "same", "title": "Second" })),
        ]
    })));
    let titles: Vec<&str> = doc.frames.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, vec!["First"]);
    assert_eq!(dropped, 1);
}

/// ts: refuses version 1 and 2 documents
#[test]
fn refuses_version_1_and_2() {
    for version in [1, 2, 4] {
        assert!(matches!(
            parse_design_canvas(&canvas_val(json!({ "version": version }))),
            DesignCanvasParseResult::Err { .. }
        ));
    }
    let v2 = json!({
        "version": 2,
        "revision": 4,
        "pages": [{ "id": "page-1", "name": "Page 1", "viewport": { "x": 0, "y": 0, "zoom": 1 } }],
        "activePageId": "page-1",
        "frames": [],
        "comments": [],
    });
    assert!(matches!(parse_design_canvas(&v2), DesignCanvasParseResult::Err { .. }));
}

/// ts: a non-object is refused
#[test]
fn non_object_refused() {
    for value in [Value::Null, json!("canvas"), json!(42), json!([])] {
        match parse_design_canvas(&value) {
            DesignCanvasParseResult::Err { issues } => assert!(!issues.is_empty()),
            DesignCanvasParseResult::Ok { .. } => panic!("expected Err"),
        }
    }
}

/// ts: drops activePageId and page viewports from input
#[test]
fn drops_active_page_id_and_viewports() {
    let (doc, _) = parsed(&canvas_val(json!({
        "pages": [
            { "id": "a", "name": "A", "viewport": { "x": 5, "y": 6, "zoom": 2 } },
            { "id": "b", "name": "B", "viewport": { "x": 1, "y": 1, "zoom": 1 } },
        ],
        "activePageId": "b",
        "viewport": { "x": 1, "y": 2, "zoom": 3 },
    })));
    let serialized = aiden_json::to_value(&doc).unwrap();
    let pages = serialized.get("pages").unwrap().as_array().unwrap();
    for p in pages {
        let mut keys: Vec<&str> = p.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["id", "name"]);
    }
    assert!(serialized.get("activePageId").is_none());
    assert!(serialized.get("viewport").is_none());
}

/// ts: parses a v3 document and keeps chatPages entries that name existing pages and safe chat ids
#[test]
fn parses_v3_and_keeps_valid_chat_pages() {
    let long_key = format!("c{}", "x".repeat(200));
    let mut chat_pages = Object::new();
    chat_pages.insert("chat-1", json!("a"));
    chat_pages.insert("chat:2.x_y", json!("b"));
    chat_pages.insert("chat-3", json!("missing"));
    chat_pages.insert("../x", json!("a"));
    chat_pages.insert("..", json!("a"));
    chat_pages.insert("chat-4", json!(7));
    chat_pages.insert(long_key.as_str(), json!("a"));

    let (doc, _) = parsed(&canvas_val(json!({
        "pages": [{ "id": "a", "name": "A" }, { "id": "b", "name": "B" }],
        "chatPages": Value::Object(chat_pages),
    })));
    let mut expected = IndexMap::new();
    expected.insert("chat-1".to_owned(), "a".to_owned());
    expected.insert("chat:2.x_y".to_owned(), "b".to_owned());
    assert_eq!(doc.chat_pages, expected);

    let mut no_cp = canvas_val(json!({}));
    no_cp.as_object_mut().unwrap().remove("chatPages");
    assert!(parsed(&no_cp).0.chat_pages.is_empty());
    assert!(parsed(&canvas_val(json!({ "chatPages": ["a"] }))).0.chat_pages.is_empty());

    let rt = roundtrip_value(&doc);
    assert_eq!(parsed(&rt).0, doc);
}

/// ts: keeps namedFor only when it is a safe chat id
#[test]
fn keeps_named_for_only_when_safe() {
    let (doc, _) = parsed(&canvas_val(json!({
        "pages": [
            { "id": "a", "name": "A", "namedFor": "chat-1" },
            { "id": "b", "name": "B", "namedFor": "../x" },
            { "id": "c", "name": "C", "namedFor": 4 },
        ]
    })));
    assert_eq!(
        doc.pages,
        vec![
            DesignPage { id: "a".into(), name: "A".into(), named_for: Some("chat-1".into()) },
            DesignPage { id: "b".into(), name: "B".into(), named_for: None },
            DesignPage { id: "c".into(), name: "C".into(), named_for: None },
        ]
    );
    let rt = roundtrip_value(&doc);
    assert_eq!(parsed(&rt).0.pages, doc.pages);
}

/// ts: parse keeps the first 2 000 chatPages entries and counts the rest in dropped, without setting the canvas aside
#[test]
fn parse_keeps_first_2000_chat_pages() {
    let mut chat_pages = Object::new();
    for i in 0..(DesignCanvasLimits::CHAT_PAGES + 3) {
        chat_pages.insert(format!("chat-{i}"), json!("page-1"));
    }
    let (doc, dropped) = parsed(&canvas_val(json!({ "chatPages": Value::Object(chat_pages) })));
    assert_eq!(doc.chat_pages.len(), DesignCanvasLimits::CHAT_PAGES);
    assert_eq!(doc.chat_pages.get("chat-0").map(String::as_str), Some("page-1"));
    assert!(doc.chat_pages.get(&format!("chat-{}", DesignCanvasLimits::CHAT_PAGES)).is_none());
    assert_eq!(dropped, 3);
}

/// ts: keeps chatId on artifact frames and comments only when it is a safe chat id
#[test]
fn keeps_chat_id_on_artifact_and_comments_only_when_safe() {
    let comment = |id: &str, chat_id: Value| {
        json!({
            "id": id,
            "chatId": chat_id,
            "x": 0,
            "y": 0,
            "note": "",
            "state": "open",
            "anchorState": "anchored",
            "createdAt": "t",
        })
    };
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_without(json!({ "id": "art", "kind": "artifact", "mediaId": "m1", "chatId": "chat-1" }), &["text"]),
            frame_without(json!({ "id": "bad-art", "kind": "artifact", "mediaId": "m2", "chatId": "../x" }), &["text"]),
            frame_val(json!({ "id": "note", "chatId": "chat-1" })),
        ],
        "comments": [
            comment("c1", json!("chat-1")),
            comment("c2", json!("a/b")),
            comment("c3", json!(5)),
        ]
    })));
    let by_id = |id: &str| doc.frames.iter().find(|e| e.id == id).unwrap();
    assert_eq!(by_id("art").chat_id.as_deref(), Some("chat-1"));
    assert!(by_id("bad-art").chat_id.is_none());
    assert!(by_id("note").chat_id.is_none());
    let comment_chat_ids: Vec<Option<&str>> = doc.comments.iter().map(|c| c.chat_id.as_deref()).collect();
    assert_eq!(comment_chat_ids, vec![Some("chat-1"), None, None]);
}

/// ts: a long note is cut to 2000 characters
#[test]
fn long_comment_note_cut_to_2000() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [frame_val(json!({ "id": "n" }))],
        "comments": [{
            "id": "c1",
            "frameId": "n",
            "x": 10,
            "y": 10,
            "note": "x".repeat(2500),
            "state": "open",
            "anchorState": "anchored",
            "createdAt": "2026-10-31T00:00:00.000Z",
        }]
    })));
    assert_eq!(doc.comments[0].note.len(), 2000);
}

/// ts: pages: duplicates and nameless pages are fixed, and unknown pages fall back to the first
#[test]
fn pages_duplicates_nameless_and_unknown_fallback() {
    let (doc, _) = parsed(&json!({
        "version": 3,
        "revision": 1,
        "pages": [
            { "id": "a", "name": "  Home  " },
            { "id": "a", "name": "Again" },
            { "id": "b", "name": "" },
            "not a page",
        ],
        "chatPages": {},
        "frames": [
            frame_val(json!({ "id": "on-b", "pageId": "b" })),
            frame_val(json!({ "id": "lost", "pageId": "gone" })),
        ],
        "comments": [],
    }));
    assert_eq!(
        doc.pages,
        vec![
            DesignPage { id: "a".into(), name: "Home".into(), named_for: None },
            DesignPage { id: "b".into(), name: "Page 2".into(), named_for: None },
        ]
    );
    let page_ids: Vec<&str> = doc.frames.iter().map(|e| e.page_id.as_str()).collect();
    assert_eq!(page_ids, vec!["b", "a"]);
    let (empty, _) = parsed(&json!({ "version": 3, "revision": 0, "pages": [], "frames": [], "comments": [] }));
    assert_eq!(empty.pages.len(), 1);
}

/// ts: a frame leaves a group on another page, and a comment on a frame moves to that frame's page
#[test]
fn cross_page_group_and_comment_page_repair() {
    let (doc, _) = parsed(&json!({
        "version": 3,
        "revision": 1,
        "pages": [{ "id": "a", "name": "A" }, { "id": "b", "name": "B" }],
        "chatPages": {},
        "frames": [
            frame_val(json!({ "id": "g", "kind": "group", "pageId": "a" })),
            frame_val(json!({ "id": "n", "groupId": "g", "pageId": "b" })),
        ],
        "comments": [{
            "id": "c",
            "frameId": "n",
            "pageId": "a",
            "x": 0,
            "y": 0,
            "note": "",
            "state": "open",
            "anchorState": "anchored",
            "createdAt": "t",
        }],
    }));
    assert!(doc.frames[1].group_id.is_none());
    assert_eq!(doc.comments[0].page_id, "b");
}

/// ts: relative path check refuses anything outside a plain workspace-relative path
#[test]
fn relative_path_check() {
    let long = "a".repeat(1025);
    for bad in ["", long.as_str(), "C:/x.html", "c:x.html", "design/../x.html", "design/./x.html", "design//x.html"] {
        assert!(!is_design_relative_path(bad), "{bad}");
    }
    for good in ["index.html", "design/hero.html", "design/my page.html", "a/b/c.css"] {
        assert!(is_design_relative_path(good), "{good}");
    }
}

/// ts: drawn items keep their own fields, and small boxes, through a save
#[test]
fn drawn_items_keep_fields_and_small_boxes() {
    let frames = vec![
        frame_val(
            json!({ "id": "t", "kind": "text", "text": "Checkout", "size": "large", "color": "red", "w": 120, "h": 20 }),
        ),
        frame_val(
            json!({ "id": "s", "kind": "shape", "shape": "oval", "text": "Start", "fill": "green", "color": "ink", "strokeWidth": 3, "w": 12, "h": 12 }),
        ),
        frame_val(
            json!({ "id": "c", "kind": "connector", "ends": [{ "x": 0, "y": 0 }, { "x": 50, "y": 0 }], "arrow": "both", "color": "gray", "strokeWidth": 2 }),
        ),
        frame_val(
            json!({ "id": "p", "kind": "stroke", "points": [[0, 0], [1, 1]], "handles": [[0, 0], [0.2, -0.3]], "closed": true, "w": 3, "h": 3 }),
        ),
        frame_val(json!({ "id": "board", "kind": "frame", "title": "Mobile", "w": 390, "h": 844 })),
    ];
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": frames })));
    assert_eq!(dropped, 0);
    let by_id = |id: &str| doc.frames.iter().find(|e| e.id == id).unwrap();
    let t = by_id("t");
    assert_eq!(t.text.as_deref(), Some("Checkout"));
    assert_eq!(t.size, Some(DesignTextSize::Large));
    assert_eq!(t.color, Some(DesignColor::Red));
    assert_eq!(t.h, 20.0);
    let s = by_id("s");
    assert_eq!(s.shape, Some(DesignShapeKind::Oval));
    assert_eq!(s.text.as_deref(), Some("Start"));
    assert_eq!(s.fill, Some(DesignColor::Green));
    assert_eq!(s.color, Some(DesignColor::Ink));
    assert_eq!(s.w, 12.0);
    assert_eq!(by_id("c").arrow, Some(DesignArrow::Both));
    assert_eq!(by_id("p").handles.as_deref(), Some(&[[0.0, 0.0], [0.2, -0.3]][..]));
    assert_eq!(by_id("p").closed, Some(true));
    assert_eq!((by_id("board").w, by_id("board").h), (390.0, 844.0));
    let rt = aiden_json::to_value(&doc).unwrap();
    assert_eq!(parsed(&rt).0, doc);
}

/// ts: drawn items that cannot be drawn are dropped, and unknown colours and sizes are left out
#[test]
fn undrawable_items_dropped_unknown_colors_left_out() {
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "no-shape", "kind": "shape" })),
            frame_val(json!({ "id": "one-end", "kind": "connector", "ends": [{ "x": 0, "y": 0 }] })),
            frame_val(json!({ "id": "one-point", "kind": "stroke", "points": [[0, 0]] })),
            frame_val(json!({ "id": "bad-point", "kind": "stroke", "points": [[0, 0], ["x", 1]] })),
            frame_val(json!({ "id": "odd", "kind": "shape", "shape": "rect", "fill": "#ff0000", "color": "chartreuse", "strokeWidth": 400 })),
            frame_val(json!({ "id": "loud", "kind": "text", "size": "huge" })),
            frame_val(json!({ "id": "tiny-note", "kind": "note", "w": 5, "h": 5 })),
        ]
    })));
    let ids: Vec<&str> = doc.frames.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["odd", "loud", "tiny-note"]);
    assert_eq!(dropped, 4);
    let odd = &doc.frames[0];
    assert_eq!(odd.fill, None);
    assert_eq!(odd.color, None);
    assert_eq!(odd.stroke_width, Some(24.0));
    assert_eq!(doc.frames[1].size, None);
    assert_eq!((doc.frames[2].w, doc.frames[2].h), (40.0, 40.0));
}

/// ts: items sit in a group or an artboard, but those never sit in each other
#[test]
fn containers_never_nest() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_without(json!({ "id": "board", "kind": "frame", "title": "Board" }), &["text"]),
            frame_without(json!({ "id": "g", "kind": "group", "title": "Group", "groupId": "board" }), &["text"]),
            frame_val(json!({ "id": "card", "kind": "shape", "shape": "rect", "groupId": "board" })),
            frame_val(json!({ "id": "inner", "kind": "frame", "title": "Inner", "groupId": "g" })),
        ]
    })));
    let by_id = |id: &str| doc.frames.iter().find(|e| e.id == id).unwrap();
    assert_eq!(by_id("card").group_id.as_deref(), Some("board"));
    assert_eq!(by_id("g").group_id, None);
    assert_eq!(by_id("inner").group_id, None);
}

/// ts: a note keeps its formatted words, size, text colour and note colour; a page frame takes none of them
#[test]
fn note_keeps_style_fields_page_ignores_them() {
    let words = "**Bold** and [a link](https://example.com)\n- item";
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "n", "kind": "note", "text": words, "size": "large", "color": "purple", "fill": "yellow" })),
            frame_val(json!({ "id": "f", "kind": "file", "path": "design/a.html", "size": "large", "color": "purple", "fill": "yellow" })),
        ]
    })));
    let (note, page) = (&doc.frames[0], &doc.frames[1]);
    assert_eq!(note.text.as_deref(), Some(words));
    assert_eq!(note.size, Some(DesignTextSize::Large));
    assert_eq!(note.color, Some(DesignColor::Purple));
    assert_eq!(note.fill, Some(DesignColor::Yellow));
    assert_eq!((page.size, page.color, page.fill), (None, None, None));
}

/// ts: the side panel's fields: an artboard keeps its background, radius and guide; hide and lock work on anything
#[test]
fn side_panel_fields() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "board", "kind": "frame", "fill": "teal", "radius": 12.4, "guide": "columns-12", "hidden": true })),
            frame_val(json!({ "id": "rect", "kind": "shape", "shape": "rect", "radius": 999, "locked": true })),
            frame_val(json!({ "id": "oval", "kind": "shape", "shape": "oval", "radius": 8, "guide": "grid-8" })),
            frame_val(json!({ "id": "page", "kind": "file", "path": "a.html", "guide": "grid-8", "radius": 8, "hidden": "yes" })),
            frame_val(json!({ "id": "note", "kind": "note", "guide": "columns-4", "locked": 1 })),
            frame_val(json!({ "id": "odd", "kind": "frame", "guide": "columns-5", "radius": -3 })),
        ]
    })));
    let field = |id: &str| {
        let e = doc.frames.iter().find(|item| item.id == id).unwrap();
        (e.fill, e.radius, e.guide, e.hidden, e.locked)
    };
    assert_eq!(field("board"), (Some(DesignColor::Teal), Some(12.0), Some(DesignGuide::Columns12), Some(true), None));
    assert_eq!(field("rect"), (None, Some(200.0), None, None, Some(true)));
    assert_eq!(field("oval"), (None, None, None, None, None));
    assert_eq!(field("page"), (None, None, Some(DesignGuide::Grid8), None, None));
    assert_eq!(field("note"), (None, None, None, None, None));
    assert_eq!(field("odd"), (None, Some(0.0), None, None, None));
}

/// ts: tweaks: pages and artifacts keep the Dark switch, and only pages keep tweak values, read safely
#[test]
fn tweaks_and_dark_fields() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [
            frame_val(json!({ "id": "page", "kind": "file", "path": "a.html", "dark": true, "tweaks": { "--accent": "#ff0055", "data-x": "a;b", "color": "red" } })),
            frame_val(json!({ "id": "chart", "kind": "artifact", "mediaId": "media-1", "dark": true, "tweaks": { "--accent": "#ff0055" } })),
            frame_val(json!({ "id": "note", "kind": "note", "dark": true })),
            frame_val(json!({ "id": "plain", "kind": "file", "path": "b.html", "dark": "yes", "tweaks": { "color": "red" } })),
        ]
    })));
    let by_id = |id: &str| doc.frames.iter().find(|item| item.id == id).unwrap();
    let mut expected_tweaks = IndexMap::new();
    expected_tweaks.insert("--accent".to_owned(), "#ff0055".to_owned());
    assert_eq!(by_id("page").dark, Some(true));
    assert_eq!(by_id("page").tweaks.as_ref(), Some(&expected_tweaks));
    assert_eq!(by_id("chart").dark, Some(true));
    assert_eq!(by_id("chart").tweaks, None);
    assert_eq!(by_id("note").dark, None);
    assert_eq!(by_id("note").tweaks, None);
    assert_eq!(by_id("plain").dark, None);
    assert_eq!(by_id("plain").tweaks, None);
}

/// ts: app frames: every field parses, and the box is recomputed from the viewport and scale
#[test]
fn app_frames_parse_and_recompute_box() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [app_frame_val(json!({
            "colorScheme": "dark",
            "label": "x".repeat(80),
            "variantOf": "app-0",
            "guide": "columns-12",
        }))]
    })));
    let app = &doc.frames[0];
    assert_eq!(app.kind, DesignFrameKind::App);
    assert_eq!(app.app_root.as_deref(), Some("."));
    assert_eq!(app.route.as_deref(), Some("/pricing"));
    assert_eq!(app.viewport, Some(AppViewport { width: 1280, height: 800 }));
    assert_eq!(app.scale, Some(0.5));
    assert_eq!(app.w, 640.0);
    assert_eq!(app.h, 400.0 + 36.0);
    assert_eq!(app.color_scheme, Some(DesignColorScheme::Dark));
    assert_eq!(app.label.as_deref(), Some("x".repeat(60).as_str()));
    assert_eq!(app.variant_of.as_deref(), Some("app-0"));
    assert_eq!(app.guide, Some(DesignGuide::Columns12));
}

/// ts: app frames: a bad route, root, viewport or scale drops the frame
#[test]
fn app_frames_bad_fields_drop() {
    let mut missing_root = app_frame_val(json!({}));
    missing_root.as_object_mut().unwrap().remove("appRoot");
    let mut missing_vp = app_frame_val(json!({}));
    missing_vp.as_object_mut().unwrap().remove("viewport");

    let bad = vec![
        app_frame_val(json!({ "route": "pricing" })),
        app_frame_val(json!({ "route": "//evil.com" })),
        app_frame_val(json!({ "appRoot": "../web" })),
        missing_root,
        app_frame_val(json!({ "viewport": { "width": 199, "height": 800 } })),
        app_frame_val(json!({ "viewport": { "width": 1280, "height": 4001 } })),
        app_frame_val(json!({ "viewport": { "width": 1.5, "height": 800 } })),
        missing_vp,
        app_frame_val(json!({ "scale": 0.01 })),
        app_frame_val(json!({ "scale": 3 })),
        app_frame_val(json!({ "scale": "0.5" })),
    ];
    for entry in bad {
        let (doc, dropped) = parsed(&canvas_val(json!({ "frames": [entry] })));
        assert!(doc.frames.is_empty());
        assert_eq!(dropped, 1);
    }
}

/// ts: app frames: the route's fragment is dropped, and a scale keeps 4 decimals
#[test]
fn app_frames_fragment_dropped_scale_4_decimals() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [app_frame_val(json!({ "route": "/pricing?plan=team#faq", "scale": 0.333333 }))]
    })));
    assert_eq!(doc.frames[0].route.as_deref(), Some("/pricing?plan=team"));
    assert_eq!(doc.frames[0].scale, Some(0.3333));
}

/// ts: app frames: page-only fields are dropped
#[test]
fn app_frames_page_only_fields_dropped() {
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [app_frame_val(json!({
            "designWidth": 1280,
            "tweaks": { "--accent": "#fff" },
            "dark": true,
            "printMode": "fixed",
            "paper": "a4",
            "path": "a.html",
        }))]
    })));
    let app = &doc.frames[0];
    assert_eq!(app.design_width, None);
    assert_eq!(app.tweaks, None);
    assert_eq!(app.dark, None);
    assert_eq!(app.print_mode, None);
    assert_eq!(app.paper, None);
    assert_eq!(app.path, None);
}

/// ts: app frames: parse, serialize and parse again is a fixed point
#[test]
fn app_frames_round_trip_fixed_point() {
    for overrides in [
        json!({ "scale": 0.3333, "viewport": { "width": 1333, "height": 777 } }),
        json!({ "scale": 0.05, "viewport": { "width": 200, "height": 200 } }),
        json!({ "scale": 2, "viewport": { "width": 4000, "height": 4000 } }),
    ] {
        let (first, _) = parsed(&canvas_val(json!({ "frames": [app_frame_val(overrides)] })));
        let rt = roundtrip_value(&first);
        let (second, _) = parsed(&rt);
        assert_eq!(second.frames, first.frames);
        let app = &first.frames[0];
        assert!(app.w <= DesignCanvasLimits::MAX_SIZE && app.h <= DesignCanvasLimits::MAX_SIZE);
    }
    let (tiny_doc, _) = parsed(&canvas_val(json!({
        "frames": [app_frame_val(json!({ "scale": 0.05, "viewport": { "width": 200, "height": 200 } }))]
    })));
    assert_eq!(tiny_doc.frames[0].w, 10.0);
}

/// ts: 3b: removedAppRoutes parses valid keys, dedupes them and keeps the newest 200
#[test]
fn removed_app_routes_dedupes_and_caps_200() {
    let keys: Vec<String> = (0..250).map(|i| app_route_key(".", &format!("/r{i}"))).collect();
    let mut raw: Vec<Value> = vec![
        json!(keys[0]),
        json!(keys[0]),
        json!("no-separator"),
        json!(app_route_key("../x", "/")),
        json!(app_route_key(".", "pricing")),
    ];
    raw.extend(keys.iter().map(|k| json!(k)));
    let empty = empty_design_canvas();
    let mut base = aiden_json::to_value(&empty).unwrap();
    base.as_object_mut().unwrap().insert("removedAppRoutes", Value::Array(raw));
    let (doc, _) = parsed(&base);
    let routes = doc.removed_app_routes.unwrap();
    assert_eq!(routes.len(), 200);
    assert_eq!(routes[199], keys[249]);
    assert_eq!(routes[0], keys[50]);
}

/// ts: 3b: isAppRouteKey needs a valid root, one separator and a valid route
#[test]
fn is_app_route_key_validation() {
    assert!(is_app_route_key(&app_route_key(".", "/pricing")));
    assert!(is_app_route_key(&app_route_key("apps/web", "/a?b=1")));
    assert!(!is_app_route_key("../x\u{0000}/"));
    assert!(!is_app_route_key("design/home.html"));
    assert!(!is_app_route_key(&app_route_key(".", "/a#b")));
    assert!(!is_app_route_key(".\u{0000}/a\u{0000}/b"));
}

/// ts: isSourceStamp refuses ws:src/App.tsx:3 and keeps src/App.tsx:3
#[test]
fn is_source_stamp_rules() {
    assert!(is_source_stamp("src/App.tsx:3"));
    assert!(is_source_stamp("src/App.tsx"));
    for stamp in ["ws:src/App.tsx:3", "ws:src/App.tsx", "file:src/a.tsx", "src/a:b.tsx:3"] {
        assert!(!is_source_stamp(stamp), "{stamp}");
    }
}

/// ts: a saved comment whose anchor has a ws: stamp loads without its sourcePath
#[test]
fn comment_anchor_ws_stamp_dropped() {
    let anchor = |id: &str, source_path: &str| json!({ "commentId": id, "selector": "#hero", "text": "Hero", "tag": "h1", "sourcePath": source_path });
    let (doc, _) = parsed(&canvas_val(json!({
        "frames": [frame_val(json!({ "id": "n" }))],
        "comments": [
            { "id": "c1", "frameId": "n", "x": 0, "y": 0, "note": "", "state": "open", "anchorState": "anchored", "createdAt": "t", "anchor": anchor("c1", "ws:src/Hero.tsx:4") },
            { "id": "c2", "frameId": "n", "x": 0, "y": 0, "note": "", "state": "open", "anchorState": "anchored", "createdAt": "t", "anchor": anchor("c2", "src/Hero.tsx:4") },
        ]
    })));
    assert_eq!(doc.comments[0].anchor.as_ref().unwrap().selector, "#hero");
    assert_eq!(doc.comments[0].anchor.as_ref().unwrap().source_path, None);
    assert_eq!(doc.comments[1].anchor.as_ref().unwrap().source_path.as_deref(), Some("src/Hero.tsx:4"));
}

/// ts: 4c: a version-3 canvas without measures parses as before
#[test]
fn v3_canvas_without_measures_parses() {
    let input = canvas_val(json!({ "frames": [app_frame_val(json!({})), frame_val(json!({ "id": "n1" }))] }));
    let (doc, dropped) = parsed(&input);
    assert_eq!(dropped, 0);
    assert!(doc.frames.iter().all(|e| e.measures.is_none()));
    let rt = roundtrip_value(&doc);
    assert_eq!(parsed(&rt).0, doc);
}

/// ts: 4c: an app frame's measures round-trip; a note's are dropped
#[test]
fn measures_round_trip_on_app_and_file_dropped_on_note() {
    let m1 = raw_measure("m1", json!({}));
    let m2 = raw_measure(
        "m2",
        json!({ "relation": "inside", "gaps": { "kind": "inside", "top": 1, "right": 2, "bottom": 3, "left": 4 }, "state": "stale" }),
    );
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            app_frame_val(json!({ "measures": [m1.clone(), m2.clone()] })),
            frame_without(json!({ "id": "page", "kind": "file", "path": "design/home.html", "measures": [raw_measure("m3", json!({}))] }), &["text"]),
            frame_val(json!({ "id": "n1", "measures": [raw_measure("m4", json!({}))] })),
        ]
    })));
    assert_eq!(dropped, 1);
    let serialized_measures = aiden_json::to_value(doc.frames[0].measures.as_ref().unwrap()).unwrap();
    assert_eq!(serialized_measures, json!([m1, m2]));
    assert_eq!(doc.frames[1].measures.as_ref().map(Vec::len), Some(1));
    assert_eq!(doc.frames[2].measures, None);
    let rt = roundtrip_value(&doc);
    assert_eq!(parsed(&rt).0, doc);
}

/// ts: 4c: a frame keeps its first 20 measures, and a page keeps 100, counting each drop
#[test]
fn measures_frame_and_page_caps() {
    let many = |frame_id: &str, count: usize| -> Vec<Value> {
        (0..count).map(|i| raw_measure(&format!("{frame_id}-{i}"), json!({}))).collect()
    };
    let frames: Vec<Value> = (0..6)
        .map(|i| {
            let fid = format!("app-{i}");
            app_frame_val(json!({ "id": fid, "measures": many(&fid, if i == 0 { 25 } else { 20 }) }))
        })
        .collect();
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": frames })));
    let counts: Vec<usize> = doc.frames.iter().map(|e| e.measures.as_ref().map_or(0, Vec::len)).collect();
    assert_eq!(counts, vec![20, 20, 20, 20, 20, 0]);
    assert_eq!(doc.frames[0].measures.as_ref().unwrap()[19].id, "app-0-19");
    assert_eq!(dropped, 5 + 20);
}

/// ts: 4c: a measure whose id is over 64 characters is dropped
#[test]
fn measure_id_over_64_dropped() {
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [app_frame_val(json!({
            "measures": [raw_measure(&"x".repeat(65), json!({})), raw_measure(&"y".repeat(64), json!({}))]
        }))]
    })));
    let lens: Vec<usize> = doc.frames[0].measures.as_ref().unwrap().iter().map(|m| m.id.len()).collect();
    assert_eq!(lens, vec![64]);
    assert_eq!(dropped, 1);
}

/// ts: 4c: a measure with a 1 MB selector, a NaN rect, an unknown relation or a gaps shape that doesn't match its relation is dropped
#[test]
fn invalid_measures_dropped() {
    let end = |overrides: Value| {
        merge_obj(
            json!({ "selector": "h1", "tag": "h1", "text": "", "rect": { "x": 0, "y": 0, "w": 1, "h": 1 } }),
            overrides,
        )
    };
    let bad = vec![
        raw_measure("huge", json!({ "from": end(json!({ "selector": "a".repeat(1_000_000) })) })),
        raw_measure("nan", json!({ "to": end(json!({ "rect": { "x": null, "y": 0, "w": 1, "h": 1 } })) })),
        raw_measure("rel", json!({ "relation": "near" })),
        raw_measure("shape", json!({ "relation": "inside" })),
        raw_measure("dup", json!({})),
        raw_measure("dup", json!({})),
    ];
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": [app_frame_val(json!({ "measures": bad }))] })));
    let ids: Vec<&str> = doc.frames[0].measures.as_ref().unwrap().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["dup"]);
    assert_eq!(dropped, 5);
}

/// ts: 4c: selectors and text with newlines and bidi characters come back single-line and clipped
#[test]
fn measure_selectors_and_text_sanitized() {
    let sneaky = raw_measure(
        "m1",
        json!({
            "from": {
                "selector": "main\n> h1\u{202e}",
                "tag": "H1",
                "text": format!("Ship\u{2028}faster {}", "x".repeat(200)),
                "rect": { "x": 0, "y": 0, "w": 1, "h": 1 },
            }
        }),
    );
    let (doc, _) = parsed(&canvas_val(json!({ "frames": [app_frame_val(json!({ "measures": [sneaky] }))] })));
    let from = &doc.frames[0].measures.as_ref().unwrap()[0].from;
    assert_eq!(from.selector, "main > h1");
    assert_eq!(from.tag, "h1");
    assert!(from.text.len() <= 80);
    assert!(from.text.starts_with("Ship faster x"));
    assert!(from.text["Ship faster ".len()..].chars().all(|c| c == 'x'));
}

/// ts: 5b: a styles frame with a safe appRoot parses, keeps its box, and a stored 100 × 100 box comes back 480 × 360
#[test]
fn styles_frame_parses_and_clamps_minimum() {
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            styles_frame_val(json!({})),
            styles_frame_val(json!({ "id": "s2", "appRoot": ".", "w": 100, "h": 100 })),
        ]
    })));
    assert_eq!(dropped, 0);
    let (web, root) = (&doc.frames[0], &doc.frames[1]);
    assert_eq!(web.kind, DesignFrameKind::Styles);
    assert_eq!(web.title, "Web");
    assert_eq!(web.app_root.as_deref(), Some("apps/web"));
    assert_eq!((web.w, web.h), (960.0, 720.0));
    assert_eq!(web.created_by, DesignAuthor::Person);
    assert_eq!(root.app_root.as_deref(), Some("."));
    assert_eq!((root.w, root.h), (480.0, 360.0));
}

/// ts: 5b: a stored 600 × 200 styles frame keeps its width and grows to 360 high
#[test]
fn styles_frame_clamps_height_independently() {
    let (doc, _) = parsed(&canvas_val(json!({ "frames": [styles_frame_val(json!({ "w": 600, "h": 200 }))] })));
    assert_eq!((doc.frames[0].w, doc.frames[0].h), (600.0, 360.0));
}

/// ts: 5b: a styles frame with an unsafe or missing appRoot is dropped
#[test]
fn styles_frame_unsafe_app_root_dropped() {
    let unsafe_roots: Vec<Value> =
        vec![json!("../web"), json!("/abs"), json!("apps/../web"), json!(".hidden"), json!("apps\\web"), json!(7)];
    let mut frames: Vec<Value> = unsafe_roots
        .iter()
        .enumerate()
        .map(|(i, r)| styles_frame_val(json!({ "id": format!("bad-{i}"), "appRoot": r })))
        .collect();
    let mut missing = styles_frame_val(json!({ "id": "missing" }));
    missing.as_object_mut().unwrap().remove("appRoot");
    frames.push(missing);
    frames.push(styles_frame_val(json!({ "id": "good" })));
    let (doc, dropped) = parsed(&canvas_val(json!({ "frames": frames })));
    let ids: Vec<&str> = doc.frames.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["good"]);
    assert_eq!(dropped, unsafe_roots.len() + 1);
}

/// ts: 5b: two styles frames for one app root on a page keep the first and count one dropped; two app roots, or two pages, keep both
#[test]
fn styles_frame_dedup_per_page_and_app_root() {
    let pages = json!([{ "id": "page-1", "name": "One" }, { "id": "page-2", "name": "Two" }]);
    let (doc, dropped) = parsed(&canvas_val(json!({
        "pages": pages,
        "frames": [
            styles_frame_val(json!({ "id": "first", "pageId": "page-1" })),
            styles_frame_val(json!({ "id": "again", "pageId": "page-1", "x": 2000 })),
            styles_frame_val(json!({ "id": "other-app", "appRoot": "apps/admin", "pageId": "page-1" })),
            styles_frame_val(json!({ "id": "other-page", "pageId": "page-2" })),
        ]
    })));
    let ids: Vec<&str> = doc.frames.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["first", "other-app", "other-page"]);
    assert_eq!(dropped, 1);
    assert_eq!(styles_frame_on(&doc, "page-1", "apps/web").map(|f| f.id.as_str()), Some("first"));
    assert_eq!(styles_frame_on(&doc, "page-2", "apps/web").map(|f| f.id.as_str()), Some("other-page"));
    assert!(styles_frame_on(&doc, "page-2", "apps/admin").is_none());
}

/// ts: 5b: a note's minimum is unchanged
#[test]
fn note_minimum_unchanged() {
    let (doc, _) = parsed(&canvas_val(json!({ "frames": [frame_val(json!({ "w": 10, "h": 10 }))] })));
    assert_eq!((doc.frames[0].w, doc.frames[0].h), (DesignCanvasLimits::MIN_SIZE, DesignCanvasLimits::MIN_SIZE));
}

/// ts: 5b: placeFrame of a 300 × 200 styles frame comes out 480 × 360, and a note's box is unchanged
#[test]
fn place_frame_styles_min_vs_note() {
    let view = DesignBox { x: 0.0, y: 0.0, w: 2000.0, h: 2000.0 };
    let mut styles_f = DesignFrame::new("", DesignFrameKind::Styles, "Web", "page-1");
    styles_f.w = 300.0;
    styles_f.h = 200.0;
    styles_f.created_by = DesignAuthor::Person;
    styles_f.app_root = Some("apps/web".into());
    let PlaceFrameResult::Placed { doc: styles_doc, .. } =
        place_frame(&empty_design_canvas(), PlaceFrameInput { frame: styles_f, x: None, y: None }, view, || "s".into())
    else {
        panic!("expected placed");
    };
    assert_eq!((styles_doc.frames[0].w, styles_doc.frames[0].h), (480.0, 360.0));

    let mut note_f = DesignFrame::new("", DesignFrameKind::Note, "n", "page-1");
    note_f.w = 300.0;
    note_f.h = 200.0;
    note_f.created_by = DesignAuthor::Person;
    note_f.text = Some(String::new());
    let PlaceFrameResult::Placed { doc: note_doc, .. } =
        place_frame(&empty_design_canvas(), PlaceFrameInput { frame: note_f, x: None, y: None }, view, || "n".into())
    else {
        panic!("expected placed");
    };
    assert_eq!((note_doc.frames[0].w, note_doc.frames[0].h), (300.0, 200.0));
}

/// ts: Phase 7 (S382): stored v3 canvases with legacy removedPagePaths parse cleanly and drop the retired field
#[test]
fn legacy_removed_page_paths_dropped() {
    let empty = empty_design_canvas();
    let mut raw = aiden_json::to_value(&empty).unwrap();
    let obj = raw.as_object_mut().unwrap();
    obj.insert("frames", json!([frame_val(json!({ "id": "kept-note" }))]));
    obj.insert("removedPagePaths", json!(["design/old.html"]));
    let (doc, _) = parsed(&raw);
    let serialized = aiden_json::to_value(&doc).unwrap();
    assert!(serialized.get("removedPagePaths").is_none());
    let ids: Vec<&str> = doc.frames.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["kept-note"]);
}

/// ts: Phase 6a (S396): valid component frame parses, recomputes box from viewport/scale, and supports guides & measures
#[test]
fn component_frame_parses_and_recomputes_box() {
    assert!(can_design_guide(DesignFrameKind::Component));
    assert!(can_keep_measures(DesignFrameKind::Component));
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            component_frame_val(json!({})),
            component_frame_val(json!({ "id": "bad-file", "componentFile": "src/Button.tsx" })),
            component_frame_val(json!({ "id": "bad-export", "exportName": "primary" })),
            component_frame_val(json!({ "id": "bad-vp", "viewport": { "width": 80, "height": 240 } })),
        ]
    })));
    assert_eq!(dropped, 3);
    assert_eq!(doc.frames.len(), 1);
    let kept = &doc.frames[0];
    assert_eq!(kept.kind, DesignFrameKind::Component);
    assert_eq!(kept.app_root.as_deref(), Some("apps/web"));
    assert_eq!(kept.component_file.as_deref(), Some("src/Button.canvas.tsx"));
    assert_eq!(kept.export_name.as_deref(), Some("Primary"));
    assert_eq!(kept.viewport, Some(AppViewport { width: 400, height: 240 }));
    assert_eq!(kept.scale, Some(1.0));
    assert_eq!(kept.w, 400.0);
    assert_eq!(kept.h, 240.0 + DESIGN_FRAME_HEADER_PX as f64);
    assert_eq!(kept.color_scheme, Some(DesignColorScheme::Dark));
    assert_eq!(kept.label.as_deref(), Some("Hover"));
    assert_eq!(kept.guide, Some(DesignGuide::Columns4));
}

/// ts: Phase 6a (S410): shownComponentCards and withRemovedComponentCards mirror removedAppRoutes with undo and cap 200
#[test]
fn shown_and_removed_component_cards() {
    let key1 = component_card_key("apps/web", "src/Button.canvas.tsx", "Primary");
    let key2 = component_card_key("apps/web", "src/Button.canvas.tsx", "Secondary");
    let (before, _) = parsed(&canvas_val(json!({
        "frames": [
            component_frame_val(json!({ "id": "c1", "exportName": "Primary" })),
            component_frame_val(json!({ "id": "c2", "exportName": "Secondary" })),
        ]
    })));
    let shown: Vec<String> = shown_component_cards(&before).into_iter().collect();
    assert_eq!(shown, vec![key1.clone(), key2]);

    let empty_skip = HashSet::new();
    let mut after_remove = before.clone();
    after_remove.frames = vec![before.frames[1].clone()];
    let person_removed = with_removed_component_cards(&before, &after_remove, true, &empty_skip);
    assert_eq!(person_removed.removed_component_cards.as_deref(), Some(&[key1.clone()][..]));

    let mut skip = HashSet::new();
    skip.insert(key1.clone());
    let undone = with_removed_component_cards(&before, &after_remove, true, &skip);
    assert_eq!(undone.removed_component_cards, None);

    let aiden_removed = with_removed_component_cards(&before, &after_remove, false, &empty_skip);
    assert_eq!(aiden_removed.removed_component_cards, None);

    let readded = with_removed_component_cards(&person_removed, &before, true, &empty_skip);
    assert_eq!(readded.removed_component_cards, None);

    let many: Vec<String> =
        (0..205).map(|i| component_card_key(".", "Buttons.canvas.tsx", &format!("Card{i}"))).collect();
    let mut raw_list: Vec<Value> = many.iter().map(|k| json!(k)).collect();
    raw_list.push(json!("bad-key"));
    let (capped, _) = parsed(&canvas_val(json!({ "removedComponentCards": raw_list })));
    let removed = capped.removed_component_cards.unwrap();
    assert_eq!(removed.len(), 200);
    assert_eq!(removed[0], many[5]);
}

/// ts: H7: readyForDev round-trips on app, component, and file frames; malformed stamps drop without dropping the frame; notes ignore it
#[test]
fn ready_for_dev_round_trips() {
    let stamp = json!({
        "markedAt": "2026-12-04T12:00:00.000Z",
        "markedBy": "person",
        "fingerprint": "component|apps/web|src/Button.canvas.tsx#Primary|400x240|dark",
    });
    let (doc, dropped) = parsed(&canvas_val(json!({
        "frames": [
            component_frame_val(json!({ "id": "c-ready", "readyForDev": stamp })),
            component_frame_val(json!({ "id": "c-bad-ready", "readyForDev": { "markedAt": "not-a-date", "markedBy": "person" } })),
            {
                "id": "f-ready",
                "kind": "file",
                "title": "Landing",
                "path": "design/landing.html",
                "x": 0,
                "y": 0,
                "w": 640,
                "h": 480,
                "createdBy": "person",
                "readyForDev": { "markedAt": "2026-12-04T12:00:00.000Z", "markedBy": "aiden" },
            },
            frame_val(json!({ "id": "note-with-ready", "readyForDev": stamp })),
        ]
    })));
    assert_eq!(dropped, 0);
    let by_id = |id: &str| doc.frames.iter().find(|e| e.id == id).unwrap();
    assert_eq!(
        by_id("c-ready").ready_for_dev,
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Person,
            fingerprint: Some("component|apps/web|src/Button.canvas.tsx#Primary|400x240|dark".into()),
        })
    );
    assert_eq!(by_id("c-bad-ready").ready_for_dev, None);
    assert_eq!(
        by_id("f-ready").ready_for_dev,
        Some(DesignReadyForDev {
            marked_at: "2026-12-04T12:00:00.000Z".into(),
            marked_by: DesignAuthor::Aiden,
            fingerprint: None,
        })
    );
    assert_eq!(by_id("note-with-ready").ready_for_dev, None);
}
