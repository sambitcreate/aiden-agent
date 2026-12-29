//! port-of: renderer/components/message-list-visuals.test.tsx

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::host::{HtmlVisualDraft, HtmlVisualItem};
use aiden_genui_core::aiden_ui::ChatUiVisualV1;
use serde_json::json;

use crate::support::{change, messages, mount, press, timeline};

fn html_visual() -> HtmlVisualItem {
    HtmlVisualItem {
        id: "html-live".to_owned(),
        title: "Chart".to_owned(),
        media_id: "media-live".to_owned(),
        size: 10,
    }
}

fn tool_step(id: &str, tool_call_id: &str, tool_name: &str, content_offset: usize) -> serde_json::Value {
    json!({
        "id": id,
        "order": 0,
        "kind": "tool",
        "toolCallId": tool_call_id,
        "toolName": tool_name,
        "label": tool_name,
        "status": "running",
        "startedAt": 1,
        "updatedAt": 1,
        "contentOffset": content_offset,
    })
}

fn native_visual_json() -> serde_json::Value {
    json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-board",
        "toolCallId": "call-ui",
        "title": "Board",
        "catalogVersion": 1,
        "tree": {
            "t": "Visual",
            "k": "0",
            "c": [
                { "t": "Text", "k": "0.0", "c": [{ "t": "#text", "k": "0.0.0", "s": "Native body" }] },
                {
                    "t": "Button",
                    "k": "0.1",
                    "p": { "action": { "act": "send", "text": { "op": "lit", "v": "Tell me more" } } },
                    "c": [{ "t": "#text", "k": "0.1.0", "s": "More" }]
                }
            ]
        },
        "fallbackText": "Native body"
    })
}

/// The top edge of the first element whose text contains `needle`.
fn text_top<S: 'static>(h: &aiden_rune_test::Harness<S>, needle: &str) -> Option<f32> {
    h.elements().into_iter().find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle))).map(|e| e.rect[1])
}

/// The top edge of the activity row for timeline step `step_id` (the `render_ui` tool row).
fn tool_row_top<S: 'static>(h: &aiden_rune_test::Harness<S>, step_id: &str) -> Option<f32> {
    let suffix = format!("-{step_id}");
    h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with(&suffix))).map(|e| e.rect[1])
}

/// The top edge of the element keyed `key`.
fn key_top<S: 'static>(h: &aiden_rune_test::Harness<S>, key: &str) -> Option<f32> {
    h.by_key(key).map(|n| n.info.rect[1])
}

/// Whether the accessibility node keyed `key` reports `state` (`aria-busy` is `busy`).
fn a11y_state<S: 'static>(h: &aiden_rune_test::Harness<S>, key: &str, state: &str) -> bool {
    fn walk(v: &serde_json::Value, key: &str, state: &str) -> Option<bool> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(
                v.get("states").and_then(serde_json::Value::as_array).is_some_and(|s| s.iter().any(|x| x == state)),
            );
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key, state))
    }
    walk(&h.a11y(), key, state).unwrap_or(false)
}

fn native_visual() -> ChatUiVisualV1 {
    serde_json::from_value(native_visual_json()).expect("native visual")
}

/// ts: a streaming draft renders in its tool row and yields to the presented visual
#[test]
fn streaming_draft_renders_in_tool_row_and_yields_to_presented_visual() {
    let intro = "Before chart.";
    let step = tool_step("tool-1", "call-render", "render_artifact", intro.len());
    let tl = timeline(json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "running",
        "startedAt": 1,
        "steps": [step],
    }));

    let mut host = FakeHost::new("chat-live", vec![]);
    host.snapshot.streaming_text = Some(format!("{intro} After chart."));
    host.snapshot.timeline = Some(tl);
    host.snapshot.streaming_html_placements.insert("media-live".to_owned(), "call-render".to_owned());
    host.snapshot.streaming_html_drafts.insert(
        "call-render".to_owned(),
        HtmlVisualDraft {
            src: format!("aiden-genui://preview/{}", "d".repeat(64)),
            title: Some("Chart".to_owned()),
            wide: false,
        },
    );

    let mut h = mount(host);
    assert!(h.by_key("inline-visual-draft-call-render").is_some(), "draft renders in its tool row");
    assert!(h.by_key("html-artifact-media-live").is_none());

    change(&mut h, |s| {
        s.snapshot.streaming_html_drafts.clear();
        s.snapshot.streaming_html_artifacts = vec![html_visual()];
    });

    assert!(h.by_key("inline-visual-draft-call-render").is_none());
    assert!(h.by_key("html-artifact-media-live").is_some());
}

/// rust-only: a visual still being written shows below the ones its row already presented
/// (`message-list.tsx:931-932`). A `render_artifact` call ends its row, so the visual that shares one
/// with a later draft was placed by another tool's call.
#[test]
fn a_streaming_draft_shows_below_the_visual_its_row_already_presented() {
    let steps =
        [tool_step("tool-1", "call-one", "run_script", 0), tool_step("tool-2", "call-two", "render_artifact", 0)];
    let mut host = FakeHost::new("chat-live", vec![]);
    host.snapshot.streaming_text = Some("Two charts.".to_owned());
    host.snapshot.timeline = Some(timeline(json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "running",
        "startedAt": 1,
        "steps": steps,
    })));
    host.snapshot.streaming_html_artifacts = vec![html_visual()];
    host.snapshot.streaming_html_placements.insert("media-live".to_owned(), "call-one".to_owned());
    let src = format!("aiden-genui://preview/{}", "d".repeat(64));
    let draft = HtmlVisualDraft { src, title: Some("Second".to_owned()), wide: false };
    host.snapshot.streaming_html_drafts.insert("call-two".to_owned(), draft);

    let h = mount(host);
    let presented = key_top(&h, "html-artifact-media-live").expect("the presented visual");
    let draft = key_top(&h, "inline-visual-draft-call-two").expect("the draft");
    assert!(presented < draft, "presented at {presented}, draft at {draft}");
}

/// ts: visuals the model asked to make wide render wide, live and once saved
#[test]
fn wide_visuals_render_wide_live_and_saved() {
    let step = tool_step("tool-1", "call-render", "render_artifact", 0);
    let tl = timeline(json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "running",
        "startedAt": 1,
        "steps": [step],
    }));

    let mut live_host = FakeHost::new("chat-live", vec![]);
    live_host.snapshot.streaming_text = Some("Board.".to_owned());
    live_host.snapshot.timeline = Some(tl);
    live_host.snapshot.streaming_html_artifacts = vec![html_visual()];
    live_host.snapshot.streaming_html_placements.insert("media-live".to_owned(), "call-render".to_owned());
    live_host.snapshot.streaming_wide_visuals.insert("media-live".to_owned());
    let live = mount(live_host);
    assert!(live.by_key("html-artifact-media-live-wide").is_some());

    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "htmlArtifacts": [
            { "version": 1, "kind": "html", "id": "html-live", "title": "Chart", "mimeType": "text/html", "size": 10, "mediaId": "media-live" },
            { "version": 1, "kind": "html", "id": "html-2", "title": "Card", "mimeType": "text/html", "size": 10, "mediaId": "media-column" }
        ],
        "htmlArtifactPlacements": [
            { "mediaId": "media-live", "toolCallId": "call-render", "layout": "wide" }
        ]
    }]));
    let saved = mount(FakeHost::new("chat-saved", saved_msgs));
    assert!(saved.by_key("html-artifact-media-live-wide").is_some());
    assert!(saved.by_key("html-artifact-media-column").is_some());
    assert!(saved.by_key("html-artifact-media-column-wide").is_none());
}

/// ts: a live visual keeps its node when a later tool step outruns the buffered text
#[test]
fn live_visual_keeps_node_when_later_tool_step_outruns_buffered_text() {
    let intro = "Before chart.";
    let render_step = tool_step("tool-1", "call-render", "render_artifact", intro.len());
    let mut host = FakeHost::new("chat-live", vec![]);
    host.snapshot.streaming_text = Some(format!("{intro} After"));
    host.snapshot.streaming_html_artifacts = vec![html_visual()];
    host.snapshot.streaming_html_placements.insert("media-live".to_owned(), "call-render".to_owned());
    host.snapshot.timeline = Some(timeline(json!({
        "version": 3,
        "generationId": "generation-1",
        "status": "running",
        "startedAt": 1,
        "steps": [render_step.clone()],
    })));
    let mut h = mount(host);
    assert!(h.by_key("html-artifact-media-live").is_some());

    let ahead = tool_step("tool-2", "call-read", "read_file", format!("{intro} After chart, more text").len());
    change(&mut h, |s| {
        s.snapshot.timeline = Some(timeline(json!({
            "version": 3,
            "generationId": "generation-1",
            "status": "running",
            "startedAt": 1,
            "steps": [render_step, ahead],
        })));
    });
    assert!(h.by_key("html-artifact-media-live").is_some());
}

/// ts: a saved native visual renders after its tool row and sends follow-ups through the shared handler
#[test]
fn saved_native_visual_renders_after_tool_row_and_sends_follow_ups() {
    let intro = "Before the board.";
    let mut step = tool_step("tool-1", "call-ui", "render_ui", intro.len());
    step["status"] = json!("completed");
    step["finishedAt"] = json!(2);

    let msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": format!("{intro} After the board."),
        "createdAt": 1,
        "timeline": {
            "version": 3,
            "generationId": "g",
            "status": "completed",
            "startedAt": 1,
            "finishedAt": 3,
            "steps": [step]
        },
        "uiVisuals": [native_visual_json()]
    }]));

    let mut h = mount(FakeHost::new("chat-saved", msgs));
    assert!(h.by_key("aiden-ui-ui-board").is_some());
    let activity_at = tool_row_top(&h, "tool-1").expect("tool row");
    let visual_at = key_top(&h, "aiden-ui-ui-board").expect("visual");
    let after_at = text_top(&h, "After the board.").expect("later prose");
    assert!(visual_at > activity_at && after_at > visual_at, "tool row → visual → later prose");

    press(&mut h, "More");
    assert!(h.state().visual_prompts.is_empty(), "a follow-up waits for confirmation");

    press(&mut h, "Send");
    assert_eq!(h.state().visual_prompts, vec!["Tell me more".to_owned()]);
}

/// ts: a reply starting or ending updates a saved visual's pending follow-up
#[test]
fn reply_starting_or_ending_updates_saved_visual_pending_follow_up() {
    let msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "uiVisuals": [native_visual_json()]
    }]));
    let mut h = mount(FakeHost::new("chat-saved", msgs));
    press(&mut h, "More");
    assert!(h.by_role("button", "Send").is_some());

    change(&mut h, |s| s.snapshot.visual_follow_up_busy = true);
    assert!(h.by_role("button", "Add to draft").is_some());
    assert!(h.by_role("button", "Send").is_none());

    change(&mut h, |s| s.snapshot.visual_follow_up_busy = false);
    assert!(h.by_role("button", "Send").is_some());
}

/// ts: a streaming native draft is inert in its row and the presented visual replaces it
#[test]
fn streaming_native_draft_is_inert_and_presented_visual_replaces_it() {
    let step = tool_step("tool-1", "call-ui", "render_ui", 0);
    let tl = timeline(json!({
        "version": 3,
        "generationId": "g",
        "status": "running",
        "startedAt": 1,
        "steps": [step],
    }));

    let mut draft = native_visual();
    draft.id = "draft-call-ui".to_owned();

    let mut host = FakeHost::new("chat-live", vec![]);
    host.snapshot.streaming_text = Some("Board.".to_owned());
    host.snapshot.timeline = Some(tl);
    host.snapshot.streaming_ui_drafts.insert("call-ui".to_owned(), draft);

    let mut h = mount(host);
    assert!(h.by_key("aiden-ui-draft-call-ui").is_some());
    // `aria-busy` is set on the figure (`El::busy`), but Rune's accessibility dump does not list
    // it; the draft's inert body (`inert` → disabled) is what a reader and a click see.
    assert!(a11y_state(&h, "aiden-ui-draft-call-ui-body", "disabled"), "the draft body is inert");
    assert!(h.by_role("button", "More").is_none(), "nothing inside a draft can be pressed");

    change(&mut h, |s| {
        s.snapshot.streaming_ui_drafts.clear();
        s.snapshot.streaming_ui_visuals = vec![native_visual()];
    });
    assert!(h.by_key("aiden-ui-draft-call-ui").is_none());
    assert!(h.by_key("aiden-ui-ui-board").is_some());
}

/// ts: a remote chat draws another computer's native visual as its text, after its tool row, with nothing to press inside
#[test]
fn remote_chat_draws_native_visual_as_text_with_nothing_to_press_inside() {
    let intro = "Before the board.";
    let mut step = tool_step("tool-1", "call-1", "render_ui", intro.len());
    step["status"] = json!("completed");
    step["finishedAt"] = json!(2);

    let msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": format!("{intro} After the board."),
        "createdAt": 1,
        "timeline": {
            "version": 3,
            "generationId": "g",
            "status": "completed",
            "startedAt": 1,
            "finishedAt": 3,
            "steps": [step]
        },
        "visuals": [{
            "id": "ui-remote",
            "kind": "ui",
            "title": "Revenue",
            "toolCallId": "call-1",
            "fallbackText": "By month (bar chart, 2 points)\nmonth: Jan · revenue: $1,200.00\n<Button label=\"Approve\" />"
        }]
    }]));

    let h = mount(FakeHost::new("chat-remote", msgs));
    assert!(h.by_key("aiden-ui-ui-remote").is_some(), "the visual is drawn");
    let activity_at = tool_row_top(&h, "tool-1").expect("tool row");
    let visual_at = key_top(&h, "aiden-ui-ui-remote").expect("visual");
    let after_at = text_top(&h, "After the board.").expect("later prose");
    assert!(activity_at < visual_at && visual_at < after_at);
    // Each line is its own paragraph, markup in the text included, and there is nothing to act on inside it.
    let lines: Vec<String> = (0..3)
        .map(|i| {
            h.by_key(&format!("aiden-ui-ui-remote-line-{i}")).and_then(|n| n.info.text.clone()).unwrap_or_default()
        })
        .collect();
    assert_eq!(
        lines,
        vec![
            "By month (bar chart, 2 points)".to_owned(),
            "month: Jan · revenue: $1,200.00".to_owned(),
            "<Button label=\"Approve\" />".to_owned(),
        ]
    );
    assert!(h.by_key("aiden-ui-ui-remote-line-3").is_none());
    assert!(h.by_role("button", "Approve").is_none());
    assert!(h.by_role("button", "Copy Revenue as text").is_some());
}

/// ts: a native visual offers Keep in Artifacts from its caption menu only once settled in a chat that can keep it
#[test]
fn native_visual_offers_keep_in_artifacts_from_caption_menu_only_once_settled_in_keepable_chat() {
    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "uiVisuals": [native_visual_json()]
    }]));

    // Without a workspace to keep it in (a Bot, the Assistant, a remote chat), Copy stays the only action.
    let plain = mount(FakeHost::new("chat-plain", saved_msgs.clone()));
    assert!(plain.by_role("button", "Copy Board as text").is_some());
    assert!(plain.by_role("button", "Actions for Board").is_none());

    // A visual still streaming has no saved reply to keep it from.
    let mut live_host = FakeHost::new("chat-live", Vec::new());
    live_host.snapshot.keep_visual_chat_id = Some("chat-live".to_owned());
    live_host.snapshot.streaming_text = Some("Board.".to_owned());
    live_host.snapshot.streaming_ui_visuals = vec![native_visual()];
    live_host.snapshot.timeline = Some(timeline(json!({
        "version": 3,
        "generationId": "g",
        "status": "running",
        "startedAt": 1,
        "steps": [tool_step("tool-1", "call-ui", "render_ui", 0)]
    })));
    let live = mount(live_host);
    assert!(live.by_role("button", "Copy Board as text").is_some());
    assert!(live.by_role("button", "Actions for Board").is_none());

    // Once settled in a chat that can keep it, the caption menu offers Copy as text + Keep in Artifacts.
    let mut keepable = FakeHost::new("chat-saved", saved_msgs);
    keepable.snapshot.keep_visual_chat_id = Some("chat-saved".to_owned());
    let mut h = mount(keepable);
    assert!(h.by_role("button", "Actions for Board").is_some());
    assert!(h.by_role("button", "Copy Board as text").is_none());
    press(&mut h, "Actions for Board");
    h.settle();
    assert!(h.by_role("menu", "Actions for Board").is_some());
    assert!(h.by_role("menuitem", "Copy as text").is_some(), "the visual's own action stays in the menu");
    let keep_item = h.by_role("menuitem", "Keep in Artifacts").expect("Keep in Artifacts menuitem");
    h.click_node(&keep_item);
    h.settle();
    assert!(
        h.elements().iter().any(|e| e.text.as_deref() == Some("Kept in Artifacts.")),
        "expected Kept in Artifacts. feedback"
    );
    assert_eq!(h.state().kept_visuals, vec![("chat-saved".to_owned(), "m-1".to_owned(), "ui-board".to_owned())]);
}

/// ts: a refused keep tells the person why without the IPC wrapper
#[test]
fn refused_keep_tells_person_why_without_ipc_wrapper() {
    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "uiVisuals": [native_visual_json()]
    }]));
    let mut host = FakeHost::new("chat-saved", saved_msgs);
    host.snapshot.keep_visual_chat_id = Some("chat-saved".to_owned());
    host.keep_visual_error = Some(
        "Error invoking remote method 'workspaces:artifacts:keepVisual': Error: This workspace already has 20 artifacts."
            .to_owned(),
    );
    let mut h = mount(host);
    press(&mut h, "Actions for Board");
    h.settle();
    let keep_item = h.by_role("menuitem", "Keep in Artifacts").expect("Keep in Artifacts menuitem");
    h.click_node(&keep_item);
    h.settle();
    let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts.iter().any(|t| t == "This workspace already has 20 artifacts."),
        "expected clean refusal reason without IPC wrapper, got: {texts:?}"
    );
    assert!(!texts.iter().any(|t| t.contains("Error invoking remote method")), "IPC wrapper leaked: {texts:?}");
}

/// ts: an HTML visual offers Send to canvas only where design mode is available, and sending turns design mode on
#[test]
fn html_visual_offers_send_to_canvas_only_where_design_mode_available_and_sending_turns_design_mode_on() {
    use aiden_feature_transcript::{DesignModeControls, DesignModeSource};

    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "htmlArtifacts": [
            { "version": 1, "kind": "html", "id": "html-live", "title": "Chart", "mimeType": "text/html", "size": 10, "mediaId": "media-live" }
        ]
    }]));

    // Without design mode controls, Export stays the only trailing action.
    let plain = mount(FakeHost::new("chat-saved", saved_msgs.clone()));
    assert!(plain.by_role("button", "Export Chart").is_some());
    assert!(plain.by_role("button", "Actions for Chart").is_none());

    // Design mode belongs to another chat: this one cannot send there.
    let mut other_host = FakeHost::new("chat-saved", saved_msgs.clone());
    other_host.snapshot.design_mode = Some(DesignModeControls { chat_id: "chat-other".to_owned(), on: false });
    let other = mount(other_host);
    assert!(other.by_role("button", "Export Chart").is_some());
    assert!(other.by_role("button", "Actions for Chart").is_none());

    // Design mode available for this chat: Actions menu offers Export… and Send to canvas.
    let mut host = FakeHost::new("chat-saved", saved_msgs);
    host.snapshot.design_mode = Some(DesignModeControls { chat_id: "chat-saved".to_owned(), on: false });
    let mut h = mount(host);
    assert!(h.by_role("button", "Actions for Chart").is_some());
    assert!(h.by_role("button", "Export Chart").is_none());
    press(&mut h, "Actions for Chart");
    h.settle();
    assert!(h.by_role("menu", "Actions for Chart").is_some());
    assert!(h.by_role("menuitem", "Export\u{2026}").is_some());
    let send_item = h.by_role("menuitem", "Send to canvas").expect("Send to canvas menuitem");
    h.click_node(&send_item);
    h.settle();
    assert!(h.by_role("status", "Sent to the canvas.").is_some(), "expected Sent to the canvas. status feedback");
    assert_eq!(h.state().placed_design_artifacts, vec![("chat-saved".to_owned(), "media-live".to_owned(), None)]);
    assert_eq!(h.state().design_mode_changes, vec![("chat-saved".to_owned(), true, DesignModeSource::Toggle)]);
}

/// ts: Send to canvas leaves design mode alone when it is on, and a canvas with no room says so
#[test]
fn send_to_canvas_leaves_design_mode_alone_when_on_and_canvas_with_no_room_says_so() {
    use aiden_feature_transcript::{
        DesignCanvasViewSize, DesignModeControls, PlaceDesignArtifactError, PlaceDesignArtifactResult,
    };

    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "htmlArtifacts": [
            { "version": 1, "kind": "html", "id": "html-live", "title": "Chart", "mimeType": "text/html", "size": 10, "mediaId": "media-live" }
        ]
    }]));

    let mut host = FakeHost::new("chat-saved", saved_msgs);
    host.snapshot.design_mode = Some(DesignModeControls { chat_id: "chat-saved".to_owned(), on: true });
    host.snapshot.design_canvas_view_size = Some(DesignCanvasViewSize { w: 1440, h: 900 });
    host.place_design_artifact_reply =
        Some(Ok(PlaceDesignArtifactResult::Already { frame_id: "frame-1".to_owned(), page: None }));
    let mut h = mount(host);

    press(&mut h, "Actions for Chart");
    h.settle();
    let send_item = h.by_role("menuitem", "Send to canvas").expect("Send to canvas");
    h.click_node(&send_item);
    h.settle();
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("That visual is already on the canvas.")));
    assert_eq!(
        h.state().placed_design_artifacts,
        vec![("chat-saved".to_owned(), "media-live".to_owned(), Some(DesignCanvasViewSize { w: 1440, h: 900 }))]
    );

    // Already there on another page: the feedback names the page.
    change(&mut h, |s| {
        s.place_design_artifact_reply = Some(Ok(PlaceDesignArtifactResult::Already {
            frame_id: "frame-1".to_owned(),
            page: Some("Ideas".to_owned()),
        }));
    });
    assert!(h.by_role("menu", "Actions for Chart").is_none());
    press(&mut h, "Actions for Chart");
    h.settle();
    let send_item = h.by_role("menuitem", "Send to canvas").expect("Send to canvas");
    h.click_node(&send_item);
    h.settle();
    assert!(
        h.elements()
            .iter()
            .any(|e| e.text.as_deref()
                == Some("That visual is already on the canvas, on the page \u{201c}Ideas\u{201d}."))
    );

    // Canvas full: explains why and leaves design mode untouched.
    change(&mut h, |s| {
        s.place_design_artifact_reply = Some(Ok(PlaceDesignArtifactResult::Error(PlaceDesignArtifactError::Full)));
    });
    assert!(h.by_role("menu", "Actions for Chart").is_none());
    press(&mut h, "Actions for Chart");
    h.settle();
    let send_item = h.by_role("menuitem", "Send to canvas").expect("Send to canvas");
    h.click_node(&send_item);
    h.settle();
    assert!(
        h.by_role("alert", "The canvas has no room for another frame. Remove one and try again.").is_some(),
        "expected no-room alert feedback"
    );
    assert!(h.state().design_mode_changes.is_empty(), "design mode was already on, and a refused send changes nothing");
}

#[test]
fn send_to_canvas_disables_menu_item_while_busy_and_default_host_refuses_unimplemented_placement() {
    use aiden_feature_transcript::{DesignModeControls, TranscriptActions, visuals::SEND_TO_CANVAS_FAILED};

    // While visual_canvas_busy marks a visual in flight, "Send to canvas" is disabled and
    // rejects duplicate presses.
    let saved_msgs = messages(json!([{
        "id": "m-1",
        "role": "assistant",
        "content": "Board.",
        "createdAt": 1,
        "htmlArtifacts": [
            { "version": 1, "kind": "html", "id": "html-live", "title": "Chart", "mimeType": "text/html", "size": 10, "mediaId": "media-live" }
        ]
    }]));
    let mut host = FakeHost::new("chat-saved", saved_msgs);
    host.snapshot.design_mode = Some(DesignModeControls { chat_id: "chat-saved".to_owned(), on: false });
    let mut h = mount(host);
    h.update(|s, _| {
        s.ui.visual_canvas_busy.insert("media-live".to_owned());
    });
    h.settle();

    // Default TranscriptActions::place_design_artifact must return Err(SEND_TO_CANVAS_FAILED),
    // never false Placed success.
    struct MinimalActions;
    impl TranscriptActions for MinimalActions {
        fn transcript_effect(&mut self, _: aiden_transcript_core::effects::TranscriptEffect, _: &mut rune::Tx) {}
        fn provider_failure_action(
            &mut self,
            _: &str,
            _: aiden_shared::provider_failure::ProviderFailureAction,
            _: &mut rune::Tx,
        ) {
        }
        fn switch_model(&mut self, _: &mut rune::Tx) {}
    }
    h.update(|_, tx| {
        let mut minimal = MinimalActions;
        assert_eq!(
            minimal.place_design_artifact("chat-saved", "media-live", None, tx),
            Err(SEND_TO_CANVAS_FAILED.to_owned())
        );
    });

    press(&mut h, "Actions for Chart");
    h.settle();
    let send_item = h.by_role("menuitem", "Send to canvas").expect("Send to canvas menuitem");
    assert!(
        crate::support::has_state(&h, "menuitem", "Send to canvas", "disabled"),
        "Send to canvas must be disabled while placement is busy"
    );
    h.click_node(&send_item);
    h.settle();
    assert!(h.state().placed_design_artifacts.is_empty(), "busy guard must block duplicate placement");
}
