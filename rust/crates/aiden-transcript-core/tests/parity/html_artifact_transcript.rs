//! port-of: renderer/lib/html-artifact-transcript.test.ts

use std::sync::Arc;

use aiden_protocol::{AgentStep, AgentToolStep};
use aiden_transcript_core::html_artifact_transcript::{
    ChatHtmlArtifactV1, PlacedVisualDraft, VisualDraft, VisualDraftEvent, VisualDrafts, html_artifact_slots,
    reduce_visual_drafts, reuse_unchanged_artifact_lists,
};
use aiden_transcript_core::presentation::PresentationRow;
use indexmap::IndexMap;

fn draft_src() -> String {
    format!("aiden-genui://preview/{}", "d".repeat(64))
}

fn draft_event(tool_call_id: &str, title: Option<&str>) -> VisualDraftEvent {
    VisualDraftEvent::Draft {
        tool_call_id: tool_call_id.to_owned(),
        title: title.map(str::to_owned),
        src: draft_src(),
        layout: None,
    }
}

fn keys(drafts: &VisualDrafts) -> Vec<&str> {
    drafts.keys().map(String::as_str).collect()
}

fn artifact(n: &str) -> ChatHtmlArtifactV1 {
    ChatHtmlArtifactV1 { id: n.repeat(64), title: format!("A{n}"), size: 1, media_id: n.repeat(64) }
}

fn tool_step(tool_call_id: &str) -> AgentStep {
    let tool: AgentToolStep = serde_json::from_value(serde_json::json!({
        "id": format!("s-{tool_call_id}"),
        "order": 0,
        "kind": "tool",
        "toolCallId": tool_call_id,
        "toolName": "render_artifact",
        "label": "Render artifact",
        "status": "completed",
        "startedAt": 0,
        "updatedAt": 0,
    }))
    .unwrap();
    AgentStep::Tool(tool)
}

fn rows() -> Vec<PresentationRow> {
    vec![
        PresentationRow::Text { key: "text-0".to_owned(), content: "Intro".to_owned(), start_offset: 0, end_offset: 5 },
        PresentationRow::Activity {
            key: "activity-5-a".to_owned(),
            content_offset: 5,
            steps: vec![tool_step("call_a")],
        },
        PresentationRow::Text {
            key: "text-5".to_owned(),
            content: "Middle".to_owned(),
            start_offset: 5,
            end_offset: 11,
        },
        PresentationRow::Activity {
            key: "activity-11-b".to_owned(),
            content_offset: 11,
            steps: vec![tool_step("call_b"), tool_step("call_c")],
        },
    ]
}

fn placements(pairs: &[(&ChatHtmlArtifactV1, &str)]) -> IndexMap<String, String> {
    pairs.iter().map(|(artifact, call)| (artifact.media_id.clone(), (*call).to_owned())).collect()
}

fn no_drafts() -> IndexMap<String, VisualDraft> {
    IndexMap::new()
}

/// ts: present clears the draft for its toolCallId; draft_end and reset clear too
#[test]
fn present_clears_the_draft_for_its_tool_call_id_draft_end_and_reset_clear_too() {
    let mut drafts: VisualDrafts = Arc::new(IndexMap::new());
    drafts = reduce_visual_drafts(&drafts, &draft_event("c1", Some("A")));
    drafts = reduce_visual_drafts(&drafts, &draft_event("c2", None));
    assert_eq!(keys(&drafts), ["c1", "c2"]);
    drafts = reduce_visual_drafts(&drafts, &VisualDraftEvent::Present { tool_call_id: Some("c1".to_owned()) });
    assert_eq!(keys(&drafts), ["c2"]);
    let unchanged = reduce_visual_drafts(&drafts, &VisualDraftEvent::Present { tool_call_id: None });
    assert!(Arc::ptr_eq(&unchanged, &drafts));
    drafts = reduce_visual_drafts(&drafts, &VisualDraftEvent::DraftEnd { tool_call_id: "c2".to_owned() });
    assert_eq!(drafts.len(), 0);
    drafts = reduce_visual_drafts(&drafts, &draft_event("c3", None));
    assert_eq!(reduce_visual_drafts(&drafts, &VisualDraftEvent::Reset).len(), 0);
}

/// ts: drafts sit in the row of their pending tool call and never beside a presented visual
#[test]
fn drafts_sit_in_the_row_of_their_pending_tool_call_and_never_beside_a_presented_visual() {
    let mut drafts = IndexMap::new();
    drafts.insert("call_a".to_owned(), VisualDraft { src: draft_src(), title: Some("A".to_owned()), wide: false });
    drafts.insert("call_b".to_owned(), VisualDraft { src: draft_src(), title: None, wide: false });
    drafts.insert("call_gone".to_owned(), VisualDraft { src: draft_src(), title: None, wide: false });
    let a = artifact("a");
    let rows = rows();
    let slots = html_artifact_slots(Some(&rows), std::slice::from_ref(&a), &placements(&[(&a, "call_a")]), &drafts);
    assert_eq!(slots.drafts_by_row_key.get("activity-5-a"), None);
    assert_eq!(
        slots.drafts_by_row_key.get("activity-11-b"),
        Some(&vec![PlacedVisualDraft {
            tool_call_id: "call_b".to_owned(),
            src: draft_src(),
            title: None,
            wide: false
        }])
    );
    assert!(!slots.drafts_by_row_key.values().flatten().any(|d| d.tool_call_id == "call_gone"));
}

/// ts: placed artifacts land after the activity row that produced them
#[test]
fn placed_artifacts_land_after_the_activity_row_that_produced_them() {
    let (a, b, c) = (artifact("a"), artifact("b"), artifact("c"));
    let rows = rows();
    let slots = html_artifact_slots(
        Some(&rows),
        &[a.clone(), b.clone(), c.clone()],
        &placements(&[(&a, "call_a"), (&b, "call_b"), (&c, "call_c")]),
        &no_drafts(),
    );
    assert_eq!(slots.by_row_key.get("activity-5-a"), Some(&vec![a]));
    assert_eq!(slots.by_row_key.get("activity-11-b"), Some(&vec![b, c]));
    assert_eq!(slots.trailing, Vec::<ChatHtmlArtifactV1>::new());
}

/// ts: unplaced and orphaned artifacts trail the message once
#[test]
fn unplaced_and_orphaned_artifacts_trail_the_message_once() {
    let (a, legacy, orphan) = (artifact("a"), artifact("l"), artifact("o"));
    let rows = rows();
    let slots = html_artifact_slots(
        Some(&rows),
        &[legacy.clone(), a.clone(), orphan.clone()],
        &placements(&[(&a, "call_a"), (&orphan, "call_missing")]),
        &no_drafts(),
    );
    assert_eq!(slots.by_row_key.get("activity-5-a"), Some(&vec![a]));
    assert_eq!(slots.trailing, vec![legacy, orphan]);
}

/// ts: legacy messages without presentation rows trail everything
#[test]
fn legacy_messages_without_presentation_rows_trail_everything() {
    let a = artifact("a");
    let slots = html_artifact_slots(None, std::slice::from_ref(&a), &placements(&[(&a, "call_a")]), &no_drafts());
    assert_eq!(slots.by_row_key.len(), 0);
    assert_eq!(slots.trailing, vec![a]);
}

/// ts: unchanged anchor lists keep their identity so memoized rows skip re-rendering
#[test]
fn unchanged_anchor_lists_keep_their_identity_so_memoized_rows_skip_re_rendering() {
    let (a, b) = (artifact("a"), artifact("b"));
    let lists = |entries: Vec<(&str, Vec<ChatHtmlArtifactV1>)>| -> IndexMap<String, Arc<Vec<ChatHtmlArtifactV1>>> {
        entries.into_iter().map(|(anchor, list)| (anchor.to_owned(), Arc::new(list))).collect()
    };
    let first = reuse_unchanged_artifact_lists(
        None,
        lists(vec![("message:1", vec![a.clone()]), ("message:2", vec![b.clone()])]),
    );
    let recomputed = reuse_unchanged_artifact_lists(
        Some(&first),
        lists(vec![("message:1", vec![a.clone()]), ("message:2", vec![b.clone()])]),
    );
    assert!(Arc::ptr_eq(&recomputed["message:1"], &first["message:1"]));
    assert!(Arc::ptr_eq(&recomputed["message:2"], &first["message:2"]));

    let replaced = ChatHtmlArtifactV1 { id: "z".repeat(64), ..a.clone() };
    let changed = reuse_unchanged_artifact_lists(
        Some(&recomputed),
        lists(vec![("message:1", vec![replaced.clone()]), ("message:2", vec![b.clone()])]),
    );
    assert!(!Arc::ptr_eq(&changed["message:1"], &first["message:1"]));
    assert_eq!(*changed["message:1"], vec![replaced]);
    assert!(Arc::ptr_eq(&changed["message:2"], &first["message:2"]));

    let grown = reuse_unchanged_artifact_lists(Some(&changed), lists(vec![("message:2", vec![b.clone(), a.clone()])]));
    assert!(!grown.contains_key("message:1"));
    assert_eq!(*grown["message:2"], vec![b, a]);
}
