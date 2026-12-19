//! port-of: renderer/shared/design-canvas/view.test.ts

use aiden_design_core::schema::{DesignPage, DesignViewport, empty_design_canvas};
use aiden_design_core::view::{
    DESIGN_FRESH_VIEWPORT, DesignChatView, DesignViewSize, parse_design_chat_view, view_page_id,
};
use aiden_json::{Value, json};

fn two_pages() -> Vec<DesignPage> {
    vec![
        DesignPage { id: "a".into(), name: "A".into(), named_for: None },
        DesignPage { id: "b".into(), name: "B".into(), named_for: None },
    ]
}

/// ts: viewPageId falls back to the first page when the view's page is gone, or there is no view
#[test]
fn view_page_id_falls_back_to_the_first_page_when_the_views_page_is_gone_or_there_is_no_view() {
    let pages = two_pages();
    assert_eq!(view_page_id(&pages, Some("b")), "b");
    assert_eq!(view_page_id(&pages, Some("deleted-by-another-chat")), "a");
    assert_eq!(view_page_id(&pages, None), "a");
    let empty = empty_design_canvas();
    assert_eq!(view_page_id(&empty.pages, None), "page-1");
}

/// ts: parseDesignChatView clamps zoom to 0.1–4 and refuses a missing pageId or a non-finite viewport
#[test]
fn parse_design_chat_view_clamps_zoom_and_refuses_missing_page_id_or_non_finite_viewport() {
    assert_eq!(
        parse_design_chat_view(Some(&json!({"pageId": "a", "viewport": {"x": 10, "y": -20, "zoom": 9}}))),
        Some(DesignChatView {
            page_id: "a".into(),
            viewport: DesignViewport { x: 10.0, y: -20.0, zoom: 4.0 },
            size: None,
        })
    );
    assert_eq!(
        parse_design_chat_view(Some(&json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": 0.001}})))
            .map(|v| v.viewport.zoom),
        Some(0.1)
    );
    assert_eq!(
        parse_design_chat_view(Some(
            &json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": 1}, "size": {"w": 800, "h": 600}})
        ))
        .and_then(|v| v.size),
        Some(DesignViewSize { w: 800.0, h: 600.0 })
    );
    assert_eq!(
        parse_design_chat_view(Some(
            &json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": 1}, "size": {"w": -1, "h": 5}})
        ))
        .and_then(|v| v.size),
        None
    );

    let mut nan_vp = json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": 1}});
    nan_vp
        .as_object_mut()
        .unwrap()
        .get_mut("viewport")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("x", Value::Number(f64::NAN));
    let mut inf_vp = json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": 1}});
    inf_vp
        .as_object_mut()
        .unwrap()
        .get_mut("viewport")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("y", Value::Number(f64::INFINITY));

    let bad = vec![
        Value::Null,
        json!("view"),
        json!([]),
        json!({"viewport": {"x": 0, "y": 0, "zoom": 1}}),
        json!({"pageId": "", "viewport": {"x": 0, "y": 0, "zoom": 1}}),
        json!({"pageId": 4, "viewport": {"x": 0, "y": 0, "zoom": 1}}),
        json!({"pageId": "a"}),
        nan_vp,
        inf_vp,
        json!({"pageId": "a", "viewport": {"x": 0, "y": 0, "zoom": "1"}}),
    ];
    for case in &bad {
        assert_eq!(parse_design_chat_view(Some(case)), None, "{case:?}");
    }
}

/// ts: a fresh viewport looks at the origin at full size
#[test]
fn a_fresh_viewport_looks_at_the_origin_at_full_size() {
    assert_eq!(DESIGN_FRESH_VIEWPORT, DesignViewport { x: 0.0, y: 0.0, zoom: 1.0 });
}
