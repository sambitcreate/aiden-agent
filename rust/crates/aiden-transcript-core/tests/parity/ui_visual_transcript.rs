//! port-of: renderer/lib/ui-visual-transcript.test.ts

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use aiden_genui_core::aiden_ui::{AidenUiNodeV1, ChatUiVisualV1};
use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep};
use aiden_transcript_core::presentation::PresentationRow;
use aiden_transcript_core::ui_visual_transcript::{
    TranscriptMessageVisuals, UiDrafts, UiVisualEvent, UiVisualList, reduce_ui_drafts, reduce_ui_visuals,
    reuse_unchanged_ui_lists, ui_visual_slots, ui_visuals_by_message,
};

fn visual(id: &str, tool_call_id: Option<&str>) -> ChatUiVisualV1 {
    ChatUiVisualV1 {
        version: 1,
        kind: "ui".to_string(),
        id: id.to_string(),
        tool_call_id: tool_call_id.map(ToString::to_string),
        title: id.to_string(),
        catalog_version: 1,
        tree: AidenUiNodeV1 { t: "Visual".to_string(), k: "0".to_string(), p: None, c: None, e: None, s: None },
        data_json: None,
        state: None,
        fallback_text: id.to_string(),
        layout: None,
    }
}

fn activity_row(key: &str, tool_call_id: &str) -> PresentationRow {
    let tool: AgentToolStep = serde_json::from_value(serde_json::json!({
        "id": "tool-1",
        "order": 0,
        "toolCallId": tool_call_id,
        "toolName": "render_ui",
        "label": "Draw visual",
        "status": AgentStepStatus::Completed,
        "startedAt": 1,
        "updatedAt": 1,
    }))
    .unwrap();
    PresentationRow::Activity { key: key.to_string(), content_offset: 0, steps: vec![AgentStep::Tool(tool)] }
}

/// ts: native visuals sit after their tool row; unplaced ones trail; drafts yield to presented visuals
#[test]
fn native_visuals_sit_after_their_tool_row_unplaced_ones_trail_drafts_yield_to_presented_visuals() {
    let rows = vec![activity_row("row-a", "call-1"), activity_row("row-b", "call-2")];
    let visuals = vec![visual("ui-1", Some("call-1")), visual("ui-x", Some("call-9")), visual("ui-y", None)];
    let mut drafts = BTreeMap::new();
    drafts.insert("call-1".to_string(), visual("draft-call-1", Some("call-1")));
    drafts.insert("call-2".to_string(), visual("draft-call-2", Some("call-2")));

    let slots = ui_visual_slots(Some(&rows), &visuals, &drafts);
    assert_eq!(
        slots.by_row_key.get("row-a").map(|list| list.iter().map(|v| v.id.as_str()).collect::<Vec<_>>()),
        Some(vec!["ui-1"])
    );
    assert_eq!(slots.trailing.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), vec!["ui-x", "ui-y"]);
    assert!(!slots.drafts_by_row_key.contains_key("row-a"));
    assert_eq!(
        slots.drafts_by_row_key.get("row-b").map(|list| list.iter().map(|v| v.id.as_str()).collect::<Vec<_>>()),
        Some(vec!["draft-call-2"])
    );
}

/// ts: live events update the presented list and the draft map
#[test]
fn live_events_update_the_presented_list_and_the_draft_map() {
    let mut visuals: UiVisualList = Arc::new(Vec::new());
    let mut drafts: UiDrafts = Arc::new(BTreeMap::new());

    drafts = reduce_ui_drafts(
        &drafts,
        &UiVisualEvent::UiDraft { tool_call_id: "call-1".to_string(), visual: visual("draft-call-1", Some("call-1")) },
    );
    assert_eq!(drafts.len(), 1);

    let presented = visual("ui-1", Some("call-1"));
    visuals = reduce_ui_visuals(&visuals, &UiVisualEvent::Ui { visual: presented.clone() });
    drafts = reduce_ui_drafts(&drafts, &UiVisualEvent::Ui { visual: presented.clone() });
    assert_eq!(drafts.len(), 0);

    let mut revised = presented;
    revised.fallback_text = "revised".to_string();
    visuals = reduce_ui_visuals(&visuals, &UiVisualEvent::Ui { visual: revised });
    assert_eq!(visuals.iter().map(|v| v.fallback_text.as_str()).collect::<Vec<_>>(), vec!["revised"]);

    drafts = reduce_ui_drafts(
        &drafts,
        &UiVisualEvent::UiDraft { tool_call_id: "call-2".to_string(), visual: visual("draft-call-2", Some("call-2")) },
    );
    drafts = reduce_ui_drafts(&drafts, &UiVisualEvent::DraftEnd { tool_call_id: "call-2".to_string() });
    assert_eq!(drafts.len(), 0);

    assert!(reduce_ui_visuals(&visuals, &UiVisualEvent::Reset).is_empty());

    let unchanged = reduce_ui_drafts(&drafts, &UiVisualEvent::DraftEnd { tool_call_id: "call-9".to_string() });
    assert!(Arc::ptr_eq(&unchanged, &drafts), "irrelevant events keep identity");
}

/// ts: a saved visual stays hidden while its live copy still owns the streaming row
#[test]
fn a_saved_visual_stays_hidden_while_its_live_copy_still_owns_the_streaming_row() {
    let saved = vec![visual("ui-1", None), visual("ui-2", None)];
    let messages = vec![TranscriptMessageVisuals { id: "m-1", is_assistant: true, ui_visuals: &saved }];
    let live_ids: HashSet<String> = ["ui-1".to_string()].into_iter().collect();

    let during = ui_visuals_by_message(&messages, &live_ids, true);
    assert_eq!(
        during.get("m-1").map(|list| list.iter().map(|v| v.id.as_str()).collect::<Vec<_>>()),
        Some(vec!["ui-2"])
    );

    let after = ui_visuals_by_message(&messages, &live_ids, false);
    assert_eq!(
        after.get("m-1").map(|list| list.iter().map(|v| v.id.as_str()).collect::<Vec<_>>()),
        Some(vec!["ui-1", "ui-2"])
    );

    let empty_live = HashSet::new();
    let again = reuse_unchanged_ui_lists(Some(&after), ui_visuals_by_message(&messages, &empty_live, false));
    assert!(
        Arc::ptr_eq(again.get("m-1").unwrap(), after.get("m-1").unwrap()),
        "unchanged lists keep identity for memoized rows"
    );
}
