//! port-of: renderer/shared/chat-artifacts.test.ts

use aiden_chats::chat_artifacts::{ChatArtifactEventV1, parse_chat_artifact_event_v1, parse_chat_artifact_v1};
use aiden_genui_core::generative_ui::MAX_HTML_ARTIFACT_BYTES;
use aiden_genui_core::placements::{HtmlArtifactPlacementV1, parse_html_artifact_placements};
use aiden_json::{Value, json};

fn ui_visual() -> Value {
    json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "toolCallId": "call-2",
        "title": "Board",
        "catalogVersion": 1,
        "tree": { "t": "Visual", "k": "0", "c": [{ "t": "Text", "k": "0.0", "c": [{ "t": "#text", "k": "0.0.0", "s": "Hi" }] }] },
        "fallbackText": "Hi",
    })
}

fn image_artifact() -> Value {
    json!({
        "version": 1,
        "kind": "image",
        "attachment": {
            "id": "att-1",
            "name": "preview.png",
            "mimeType": "image/png",
            "kind": "image",
            "size": 1,
            "data": "AA==",
        },
    })
}

fn html_artifact() -> Value {
    json!({
        "version": 1,
        "kind": "html",
        "id": "html-1",
        "title": "Dependencies",
        "mimeType": "text/html",
        "size": 12,
        "mediaId": "media-1",
    })
}

/// ts: native visual events carry a validated visual
#[test]
fn native_visual_events_carry_a_validated_visual() {
    let vis = ui_visual();
    let ui_ev = json!({ "version": 1, "operation": "ui", "visual": vis.clone() });
    assert_eq!(parse_chat_artifact_event_v1(&ui_ev).unwrap().to_value(), ui_ev);

    let draft_ev = json!({ "version": 1, "operation": "ui_draft", "toolCallId": "call-2", "visual": vis.clone() });
    assert_eq!(parse_chat_artifact_event_v1(&draft_ev).unwrap().to_value(), draft_ev);

    let mut bad_vis = vis.clone();
    bad_vis.as_object_mut().unwrap().remove("tree");
    for bad in [
        json!({ "version": 1, "operation": "ui", "visual": bad_vis }),
        json!({ "version": 1, "operation": "ui", "visual": vis.clone(), "extra": 1 }),
        json!({ "version": 1, "operation": "ui_draft", "visual": vis.clone() }),
        json!({ "version": 1, "operation": "ui_draft", "toolCallId": "", "visual": vis }),
    ] {
        assert!(parse_chat_artifact_event_v1(&bad).is_none(), "{bad:?}");
    }
}

/// ts: parseChatArtifactV1 accepts html artifacts without weakening image admission
#[test]
fn parse_chat_artifact_v1_accepts_html_artifacts_without_weakening_image_admission() {
    assert_eq!(parse_chat_artifact_v1(&image_artifact()).unwrap().to_value(), image_artifact());
    assert_eq!(parse_chat_artifact_v1(&html_artifact()).unwrap().to_value(), html_artifact());
}

/// ts: html parser rejects extra keys, paths, and oversized payloads
#[test]
fn html_parser_rejects_extra_keys_paths_and_oversized_payloads() {
    let base = html_artifact();
    let patch = |k: &str, v: Value| {
        let mut c = base.clone();
        c.as_object_mut().unwrap().insert(k, v);
        c
    };
    assert!(parse_chat_artifact_v1(&patch("path", json!("/tmp/x.html"))).is_none());
    assert!(parse_chat_artifact_v1(&patch("html", json!("<p>x</p>"))).is_none());
    assert!(parse_chat_artifact_v1(&patch("title", json!(" leading"))).is_none());
    assert!(parse_chat_artifact_v1(&patch("title", json!("bad\ntitle"))).is_none());
    assert!(parse_chat_artifact_v1(&patch("mediaId", json!("../etc/passwd"))).is_none());
    assert!(parse_chat_artifact_v1(&patch("size", json!((MAX_HTML_ARTIFACT_BYTES + 1) as f64))).is_none());
    assert!(parse_chat_artifact_v1(&patch("mimeType", json!("text/plain"))).is_none());
}

/// ts: mutated image payloads still fail closed after the html kind exists
#[test]
fn mutated_image_payloads_still_fail_closed_after_the_html_kind_exists() {
    let mut with_extra = image_artifact();
    with_extra.as_object_mut().unwrap().insert("extra", json!(true));
    assert!(parse_chat_artifact_v1(&with_extra).is_none());

    let mut bad_data = image_artifact();
    bad_data
        .as_object_mut()
        .unwrap()
        .get_mut("attachment")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("data", json!("<script>"));
    assert!(parse_chat_artifact_v1(&bad_data).is_none());

    assert!(
        parse_chat_artifact_v1(&json!({
            "version": 1,
            "kind": "image",
            "id": "x",
            "title": "nope",
            "mimeType": "text/html",
            "size": 1,
            "mediaId": "media-1",
        }))
        .is_none()
    );
}

/// ts: unknown kinds and mixed image/html shapes drop
#[test]
fn unknown_kinds_and_mixed_image_html_shapes_drop() {
    let mut widget = html_artifact();
    widget.as_object_mut().unwrap().insert("kind", json!("widget"));
    assert!(parse_chat_artifact_v1(&widget).is_none());

    assert!(
        parse_chat_artifact_v1(&json!({
            "version": 1,
            "kind": "html",
            "attachment": image_artifact().get("attachment").unwrap().clone(),
        }))
        .is_none()
    );

    let mut extra_html = html_artifact();
    extra_html.as_object_mut().unwrap().insert("extra", json!(true));
    assert!(
        parse_chat_artifact_event_v1(&json!({
            "version": 1,
            "operation": "present",
            "artifact": extra_html,
        }))
        .is_none()
    );

    let present = json!({ "version": 1, "operation": "present", "artifact": html_artifact() });
    assert_eq!(parse_chat_artifact_event_v1(&present).unwrap().to_value(), present);
}

/// ts: placements keep valid entries and drop malformed ones individually
#[test]
fn placements_keep_valid_entries_and_drop_malformed_ones_individually() {
    let placed_media = "a".repeat(64);
    assert!(parse_html_artifact_placements(&Value::Null).is_none());
    assert!(parse_html_artifact_placements(&json!("nope")).is_none());
    let parsed = parse_html_artifact_placements(&json!([
        { "mediaId": placed_media, "toolCallId": "call_1" },
        { "mediaId": placed_media, "toolCallId": "call_dup" },
        { "mediaId": "bad id with spaces", "toolCallId": "call_2" },
        { "mediaId": "b".repeat(64), "toolCallId": "" },
        { "mediaId": "d".repeat(64), "toolCallId": "call_4" },
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        vec![
            HtmlArtifactPlacementV1 { media_id: placed_media, tool_call_id: "call_1".to_owned(), layout: None },
            HtmlArtifactPlacementV1 { media_id: "d".repeat(64), tool_call_id: "call_4".to_owned(), layout: None },
        ]
    );
    assert!(parse_html_artifact_placements(&json!([{ "mediaId": "x", "toolCallId": 1 }])).is_none());
}

/// ts: placements carry a wide layout and tolerate fields from newer builds
#[test]
fn placements_carry_a_wide_layout_and_tolerate_fields_from_newer_builds() {
    let parsed = parse_html_artifact_placements(&json!([
        { "mediaId": "a".repeat(64), "toolCallId": "call_1", "layout": "wide" },
        { "mediaId": "b".repeat(64), "toolCallId": "call_2", "layout": "column" },
        { "mediaId": "c".repeat(64), "toolCallId": "call_3", "layout": "fullscreen" },
        { "mediaId": "d".repeat(64), "toolCallId": "call_4", "futureField": { "any": true } },
    ]))
    .unwrap();
    assert_eq!(
        parsed,
        vec![
            HtmlArtifactPlacementV1 {
                media_id: "a".repeat(64),
                tool_call_id: "call_1".to_owned(),
                layout: Some("wide".to_owned())
            },
            HtmlArtifactPlacementV1 { media_id: "b".repeat(64), tool_call_id: "call_2".to_owned(), layout: None },
            HtmlArtifactPlacementV1 { media_id: "c".repeat(64), tool_call_id: "call_3".to_owned(), layout: None },
            HtmlArtifactPlacementV1 { media_id: "d".repeat(64), tool_call_id: "call_4".to_owned(), layout: None },
        ]
    );
}

/// ts: present and draft events may mark a visual wide
#[test]
fn present_and_draft_events_may_mark_a_visual_wide() {
    let src = format!("aiden-genui://preview/{}", "e".repeat(64));
    let present = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "present", "artifact": html_artifact(), "toolCallId": "call_1", "src": src, "layout": "wide",
    }))
    .unwrap();
    assert!(matches!(present, ChatArtifactEventV1::Present { layout: Some(ref l), .. } if l == "wide"));

    let draft = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "draft", "toolCallId": "call_1", "title": "Chart", "src": src, "layout": "wide",
    }))
    .unwrap();
    assert!(matches!(draft, ChatArtifactEventV1::Draft { layout: Some(ref l), .. } if l == "wide"));

    let narrow_present = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "present", "artifact": html_artifact(), "layout": "huge",
    }))
    .unwrap();
    assert!(matches!(narrow_present, ChatArtifactEventV1::Present { layout: None, .. }));
    assert!(narrow_present.to_value().get("layout").is_none());

    let narrow_draft = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "draft", "toolCallId": "call_1", "src": src, "layout": "column",
    }))
    .unwrap();
    assert_eq!(
        narrow_draft.to_value(),
        json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "src": src })
    );
}

/// ts: draft events carry a preview URL for one tool call and nothing else
#[test]
fn draft_events_carry_a_preview_url_for_one_tool_call_and_nothing_else() {
    let src = format!("aiden-genui://preview/{}", "a".repeat(64));
    let d1 = json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "title": "Chart", "src": src });
    assert_eq!(parse_chat_artifact_event_v1(&d1).unwrap().to_value(), d1);
    let d2 = json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "src": src });
    assert_eq!(parse_chat_artifact_event_v1(&d2).unwrap().to_value(), d2);
    let de = json!({ "version": 1, "operation": "draft_end", "toolCallId": "call_1" });
    assert_eq!(parse_chat_artifact_event_v1(&de).unwrap().to_value(), de);

    for bad in [
        json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "src": "https://example.com/x" }),
        json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "src": format!("{src}?x=1") }),
        json!({ "version": 1, "operation": "draft", "toolCallId": "", "src": src }),
        json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "src": src, "html": "<p>" }),
        json!({ "version": 1, "operation": "draft", "toolCallId": "call_1", "title": " padded", "src": src }),
        json!({ "version": 1, "operation": "draft_end", "toolCallId": "call_1", "src": src }),
    ] {
        assert!(parse_chat_artifact_event_v1(&bad).is_none(), "{bad:?}");
    }
}

/// ts: present events may carry a ready preview URL and nothing else
#[test]
fn present_events_may_carry_a_ready_preview_url_and_nothing_else() {
    let src = format!("aiden-genui://preview/{}", "b".repeat(64));
    let parsed = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "present", "artifact": html_artifact(), "toolCallId": "call_1", "src": src,
    }))
    .unwrap();
    assert!(matches!(parsed, ChatArtifactEventV1::Present { src: Some(ref s), .. } if s == &src));
    assert!(
        parse_chat_artifact_event_v1(&json!({
            "version": 1, "operation": "present", "artifact": html_artifact(), "toolCallId": "call_1", "src": "https://x.test/a",
        }))
        .is_none()
    );
    assert!(
        parse_chat_artifact_event_v1(&json!({
            "version": 1, "operation": "present", "artifact": html_artifact(), "src": "<p>html</p>",
        }))
        .is_none()
    );
}

/// ts: present events may carry the producing toolCallId
#[test]
fn present_events_may_carry_the_producing_tool_call_id() {
    let parsed = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "present", "artifact": html_artifact(), "toolCallId": "call_9",
    }))
    .unwrap();
    assert!(matches!(parsed, ChatArtifactEventV1::Present { tool_call_id: Some(ref id), .. } if id == "call_9"));
    assert!(
        parse_chat_artifact_event_v1(&json!({
            "version": 1, "operation": "present", "artifact": html_artifact(), "toolCallId": "",
        }))
        .is_none()
    );
    let legacy = parse_chat_artifact_event_v1(&json!({
        "version": 1, "operation": "present", "artifact": html_artifact(),
    }))
    .unwrap();
    assert!(matches!(legacy, ChatArtifactEventV1::Present { tool_call_id: None, .. }));
}
