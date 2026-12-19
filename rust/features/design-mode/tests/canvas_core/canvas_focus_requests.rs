//! port-of: renderer/design/canvas-focus-requests.test.ts

use aiden_feature_design_mode::canvas_core::canvas_focus_requests::{
    CanvasFocusRequest, FocusNode, FocusTree, PersonCanvasActivity, canvas_focus_from, canvas_focus_lost,
    focus_yields_to_person,
};
use aiden_json::parse;
use pretty_assertions::assert_eq;

/// ts: canvasFocusFrom keeps a string pageId and a focusId, and drops anything else
#[test]
fn canvas_focus_from_keeps_a_string_page_id_and_a_focus_id_and_drops_anything_else() {
    let full =
        canvas_focus_from(&parse(r#"{"chatId":"chat-1","pageId":"p2","frameIds":["a",7,"b"],"focusId":3}"#).unwrap())
            .expect("parsed full payload");
    assert_eq!(full.chat_id, "chat-1");
    assert_eq!(full.request.ids, vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(full.request.page_id.as_deref(), Some("p2"));
    assert_eq!(full.request.focus_id, Some(3));

    for raw in [
        r#"{"chatId":"chat-1","pageId":42,"frameIds":[],"focusId":"3"}"#,
        r#"{"chatId":"chat-1","pageId":"","frameIds":[],"focusId":-1}"#,
        r#"{"chatId":"chat-1","pageId":null,"frameIds":[],"focusId":1.5}"#,
        r#"{"chatId":"chat-1","pageId":{"id":"p2"},"frameIds":[]}"#,
    ] {
        let parsed = canvas_focus_from(&parse(raw).unwrap()).expect("request itself still stands");
        assert_eq!(parsed.request.page_id, None, "{raw}");
        assert_eq!(parsed.request.focus_id, None, "{raw}");
    }
    assert_eq!(canvas_focus_from(&parse(r#"{"pageId":"p2","frameIds":[]}"#).unwrap()), None);
    assert_eq!(canvas_focus_from(&parse(r#""p2""#).unwrap()), None);
}

/// ts: canvasFocusFrom marks a request as the person's own only for own: true
#[test]
fn canvas_focus_from_marks_a_request_as_the_persons_own_only_for_own_true() {
    let own = canvas_focus_from(&parse(r#"{"chatId":"chat-1","frameIds":["a"],"own":true}"#).unwrap()).unwrap();
    assert!(own.request.own);
    for raw in [
        r#"{"chatId":"chat-1","frameIds":["a"],"own":false}"#,
        r#"{"chatId":"chat-1","frameIds":["a"],"own":"true"}"#,
        r#"{"chatId":"chat-1","frameIds":["a"],"own":1}"#,
        r#"{"chatId":"chat-1","frameIds":["a"]}"#,
    ] {
        let parsed = canvas_focus_from(&parse(raw).unwrap()).unwrap();
        assert!(!parsed.request.own, "{raw}");
    }
}

/// ts: Aiden's focus waits out the person's recent canvas work; the person's own Add is shown at once
#[test]
fn aidens_focus_waits_out_the_persons_recent_canvas_work_the_persons_own_add_is_shown_at_once() {
    let aiden = CanvasFocusRequest {
        ids: vec!["a".into()],
        page_id: None,
        focus_id: None,
        own: false,
        select: false,
        keep_focus: false,
        at: 0,
    };
    let own = CanvasFocusRequest { own: true, ..aiden.clone() };
    let quiet = PersonCanvasActivity { gesture: false, since_interaction_ms: 10_000, quiet_ms: 3_000 };
    let busy = PersonCanvasActivity { gesture: false, since_interaction_ms: 200, quiet_ms: 3_000 };
    let dragging = PersonCanvasActivity { gesture: true, since_interaction_ms: 10_000, quiet_ms: 3_000 };

    let got: Vec<[bool; 2]> = [quiet, busy, dragging]
        .into_iter()
        .map(|person| [focus_yields_to_person(aiden.own, person), focus_yields_to_person(own.own, person)])
        .collect();
    assert_eq!(got, vec![[false, false], [true, false], [true, false]]);
}

/// ts: canvasFocusLost: focus left in a closing popover comes back to the canvas, focus the person moved elsewhere stays (S363)
#[test]
fn canvas_focus_lost_focus_left_in_a_closing_popover_comes_back_to_the_canvas_focus_moved_elsewhere_stays() {
    let mut tree = FocusTree::new();
    tree.insert(FocusNode {
        id: "body".into(),
        is_connected: true,
        is_body: true,
        data_slot: None,
        data_state: None,
        parent: None,
    });
    tree.insert(FocusNode {
        id: "host".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: Some("body".into()),
    });
    tree.insert(FocusNode {
        id: "on-canvas".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: Some("host".into()),
    });
    tree.insert(FocusNode {
        id: "popover".into(),
        is_connected: true,
        is_body: false,
        data_slot: Some("popover-content".into()),
        data_state: Some("open".into()),
        parent: Some("body".into()),
    });
    tree.insert(FocusNode {
        id: "cancel".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: Some("popover".into()),
    });
    tree.insert(FocusNode {
        id: "trigger".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: Some("closed".into()),
        parent: Some("body".into()),
    });
    tree.insert(FocusNode {
        id: "composer".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: Some("body".into()),
    });
    tree.insert(FocusNode {
        id: "gone".into(),
        is_connected: true,
        is_body: false,
        data_slot: None,
        data_state: None,
        parent: Some("body".into()),
    });

    assert!(canvas_focus_lost(&tree, Some("body"), Some("host")));
    assert!(canvas_focus_lost(&tree, None, Some("host")));
    assert!(canvas_focus_lost(&tree, Some("on-canvas"), Some("host")));
    assert!(!canvas_focus_lost(&tree, Some("cancel"), Some("host")));

    tree.get_mut("popover").unwrap().data_state = Some("closed".into());
    assert!(canvas_focus_lost(&tree, Some("cancel"), Some("host")));
    assert!(!canvas_focus_lost(&tree, Some("trigger"), Some("host")));
    assert!(!canvas_focus_lost(&tree, Some("composer"), Some("host")));

    tree.disconnect("gone");
    assert!(canvas_focus_lost(&tree, Some("gone"), Some("host")));
}
