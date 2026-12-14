//! port-of: main/services/generative-ui-html.test.ts

use aiden_feature_transcript::fakes::FakeHost;
use aiden_genui_core::generative_ui::{RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME};
use aiden_transcript_core::activity::{
    AgentActivityInput, AgentActivityPhase, ToolActivity, ToolActivityState, live_presentation_activity_visibility,
    resolve_agent_activity, resolve_visible_agent_activity,
};
use aiden_transcript_core::presentation::live_assistant_presentation_rows;
use serde_json::json;

use crate::support::{change, messages, mount, press, timeline};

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

/// ts: artifact chrome promotes one interactive iframe into the modal top layer
#[test]
fn artifact_chrome_promotes_one_interactive_iframe_into_modal_top_layer() {
    // 1. Artifact card chrome promotes into modal dialog on Expand and returns focus on Close;
    //    errors carry data-html-artifact-error metadata and user-facing recovery text.
    let saved_msgs = messages(json!([{
        "id": "m-html",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 1,
        "htmlArtifacts": [{
            "version": 1,
            "kind": "html",
            "id": "html-1",
            "title": "Revenue",
            "mimeType": "text/html",
            "size": 12,
            "mediaId": "media-rev"
        }]
    }]));
    let mut h = mount(FakeHost::new("chat-html", saved_msgs));
    change(&mut h, |s| {
        s.ui.visual_html_errors
            .insert("media-rev".to_owned(), ("load".to_owned(), "Showing the previous version".to_owned()));
    });
    assert!(h.by_role("button", "Expand Revenue").is_some());
    assert!(h.by_role("dialog", "Revenue").is_none());
    assert!(h.elements().iter().any(|e| {
        e.description.as_deref() == Some("data-html-artifact-error=load")
            || e.text.as_deref() == Some("Showing the previous version")
    }));

    press(&mut h, "Expand Revenue");
    h.settle();
    assert!(h.by_role("dialog", "Revenue").is_some());
    assert!(h.by_role("button", "Close Revenue").is_some());
    assert_eq!(h.focused().as_deref(), Some("html-artifact-close-media-rev"));

    press(&mut h, "Close Revenue");
    h.settle();
    assert!(h.by_role("dialog", "Revenue").is_none());
    assert_eq!(h.focused().as_deref(), Some("html-artifact-expand-media-rev"));

    // 2. Live presentation visibility & visualizing activity behavior (from generative-ui-html.test.ts).
    let visualizing = resolve_agent_activity(&AgentActivityInput {
        streaming_text: Some(String::new()),
        tool_activity: Some(ToolActivity {
            state: ToolActivityState::Running,
            label: "Render artifact".to_owned(),
            tool_name: RENDER_ARTIFACT_TOOL_NAME.to_owned(),
        }),
        ..AgentActivityInput::default()
    })
    .expect("visualizing activity");
    assert_eq!(visualizing.phase, AgentActivityPhase::Visualizing);

    let visibility_for = |tool_name: &str, status: &str| {
        let mut step = tool_step("step-1", "call-1", tool_name, 0);
        step["status"] = json!(status);
        if status == "completed" {
            step["finishedAt"] = json!(2);
        }
        let tl = timeline(json!({
            "version": 1,
            "generationId": "gen-visual-visibility",
            "status": "running",
            "startedAt": 1,
            "steps": [step]
        }));
        let rows = live_assistant_presentation_rows("", Some(&tl), "");
        live_presentation_activity_visibility(rows.as_deref())
    };

    for (tool_name, status) in [
        (RENDER_ARTIFACT_TOOL_NAME, "pending"),
        (RENDER_ARTIFACT_TOOL_NAME, "running"),
        (RENDER_UI_TOOL_NAME, "running"),
    ] {
        let vis = visibility_for(tool_name, status);
        assert!(!vis.reasoning_visible && vis.visualizing_visible && vis.tool_visible, "{tool_name}/{status}: {vis:?}");
        assert!(resolve_visible_agent_activity(Some(visualizing.clone()), vis).is_none());
    }
    let non_vis = visibility_for("read_file", "running");
    assert!(!non_vis.reasoning_visible && !non_vis.visualizing_visible && non_vis.tool_visible);
    assert_eq!(resolve_visible_agent_activity(Some(visualizing.clone()), non_vis), Some(visualizing.clone()));

    let done_vis = visibility_for(RENDER_ARTIFACT_TOOL_NAME, "completed");
    assert!(!done_vis.reasoning_visible && !done_vis.visualizing_visible && !done_vis.tool_visible);
    assert_eq!(resolve_visible_agent_activity(Some(visualizing.clone()), done_vis), Some(visualizing));
}
