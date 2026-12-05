//! port-of: renderer/lib/agent-activity.test.ts

use aiden_json::json;
use aiden_protocol::{AgentStep, GenerationTimeline};
use aiden_transcript_core::activity::{
    ActivityMark, AgentActivity, AgentActivityInput, AgentActivityPhase, AgentActivityVisibility, ToolActivity,
    ToolActivityState, activity_presentation_delay, live_presentation_activity_visibility, resolve_agent_activity,
    resolve_visible_agent_activity,
};
use aiden_transcript_core::model_call_retry::ModelCallRetryView;
use aiden_transcript_core::presentation::{PresentationRow, live_assistant_presentation_rows};
use aiden_transcript_core::timeline::{
    RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME, has_active_tool_step, latest_active_agent_step,
};

fn idle() -> AgentActivityInput {
    AgentActivityInput::default()
}

fn activity(phase: AgentActivityPhase, label: &str, mark: ActivityMark) -> Option<AgentActivity> {
    Some(AgentActivity { phase, label: label.to_owned(), mark, can_retry_now: None })
}

fn running(label: &str, tool_name: &str) -> Option<ToolActivity> {
    Some(ToolActivity { state: ToolActivityState::Running, label: label.to_owned(), tool_name: tool_name.to_owned() })
}

fn streaming(text: &str, text_streaming: bool) -> AgentActivityInput {
    AgentActivityInput { streaming_text: Some(text.to_owned()), text_streaming, ..idle() }
}

fn visibility(reasoning: bool, visualizing: bool, tool: bool) -> AgentActivityVisibility {
    AgentActivityVisibility { reasoning_visible: reasoning, visualizing_visible: visualizing, tool_visible: tool }
}

/// ts: maps each active generation phase to a purposeful activity mark
#[test]
fn maps_each_active_generation_phase_to_a_purposeful_activity_mark() {
    assert_eq!(resolve_agent_activity(&idle()), None);
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { is_starting: true, ..idle() }),
        activity(AgentActivityPhase::Preparing, "Preparing…", ActivityMark::Bounce)
    );
    assert_eq!(
        resolve_agent_activity(&streaming("", false)),
        activity(AgentActivityPhase::Thinking, "Thinking", ActivityMark::TriStep)
    );
    assert_eq!(
        resolve_agent_activity(&streaming("Hello", true)),
        activity(AgentActivityPhase::Responding, "Responding…", ActivityMark::Compose)
    );
}

/// ts: stale prose does not pin the row while the model works elsewhere
#[test]
fn stale_prose_does_not_pin_the_row_while_the_model_works_elsewhere() {
    assert_eq!(
        resolve_agent_activity(&streaming("Hello", false)),
        activity(AgentActivityPhase::Thinking, "Thinking", ActivityMark::TriStep)
    );
    assert_eq!(resolve_agent_activity(&streaming("Hello", false)), resolve_agent_activity(&streaming("", false)));
}

/// ts: shows model loading ahead of empty-stream thinking
#[test]
fn shows_model_loading_ahead_of_empty_stream_thinking() {
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { is_model_loading: true, ..streaming("", false) }),
        activity(AgentActivityPhase::Loading, "Model loading…", ActivityMark::Bounce)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            is_starting: true,
            is_model_loading: true,
            ..streaming("", false)
        })
        .map(|a| a.phase),
        Some(AgentActivityPhase::Preparing)
    );
}

/// ts: distinguishes discovery tools from other agent work
#[test]
fn distinguishes_discovery_tools_from_other_agent_work() {
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { tool_activity: running("Read file…", "read_file"), ..idle() }),
        activity(AgentActivityPhase::Searching, "Read file…", ActivityMark::ScanGrid)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { tool_activity: running("Edit file…", "edit_file"), ..idle() }),
        activity(AgentActivityPhase::Working, "Edit file…", ActivityMark::QuadShuffle)
    );
}

/// ts: render_ui also surfaces the Visualizing phase
#[test]
fn render_ui_also_surfaces_the_visualizing_phase() {
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { tool_activity: running("Draw visual", "render_ui"), ..idle() }),
        activity(AgentActivityPhase::Visualizing, "Visualizing", ActivityMark::ScanGrid)
    );
}

/// ts: render_artifact surfaces a Visualizing phase
#[test]
fn render_artifact_surfaces_a_visualizing_phase() {
    let rendering = running("Render artifact", "render_artifact");
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            tool_activity: rendering.clone(),
            ..streaming("Here is the chart.", true)
        }),
        activity(AgentActivityPhase::Visualizing, "Visualizing", ActivityMark::ScanGrid)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { is_model_loading: true, tool_activity: rendering, ..idle() })
            .map(|a| a.phase),
        Some(AgentActivityPhase::Visualizing)
    );
}

/// ts: transcript-owned reasoning and visualization replace the generic activity row
#[test]
fn transcript_owned_reasoning_and_visualization_replace_the_generic_activity_row() {
    let thinking = resolve_agent_activity(&streaming("", false));
    assert_eq!(resolve_visible_agent_activity(thinking, visibility(true, false, false)), None);
    let visualizing = resolve_agent_activity(&AgentActivityInput {
        tool_activity: running("Render artifact", "render_artifact"),
        ..idle()
    });
    assert_eq!(resolve_visible_agent_activity(visualizing.clone(), visibility(true, true, false)), None);
    assert_eq!(resolve_visible_agent_activity(visualizing.clone(), visibility(true, false, false)), visualizing);
    let reading =
        resolve_agent_activity(&AgentActivityInput { tool_activity: running("Read file", "read_file"), ..idle() });
    assert_eq!(reading.as_ref().map(|a| a.phase), Some(AgentActivityPhase::Searching));
    assert_eq!(resolve_visible_agent_activity(reading.clone(), visibility(false, false, true)), None);
    assert_eq!(resolve_visible_agent_activity(reading.clone(), visibility(false, false, false)), reading);
}

/// ts: stopping and approval take precedence over other live signals
#[test]
fn stopping_and_approval_take_precedence_over_other_live_signals() {
    let command = running("Run command…", "run_command");
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            pending_approval: true,
            tool_activity: command.clone(),
            ..streaming("Partial answer", true)
        })
        .map(|a| a.phase),
        Some(AgentActivityPhase::Waiting)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            is_stopping: true,
            pending_approval: true,
            tool_activity: command,
            ..idle()
        })
        .map(|a| a.phase),
        Some(AgentActivityPhase::Stopping)
    );
}

/// ts: terminal tool states do not keep the activity animation running
#[test]
fn terminal_tool_states_do_not_keep_the_activity_animation_running() {
    let finished = ToolActivity {
        state: ToolActivityState::Finished,
        label: "Read file finished".to_owned(),
        tool_name: "read_file".to_owned(),
    };
    assert_eq!(resolve_agent_activity(&AgentActivityInput { tool_activity: Some(finished), ..idle() }), None);
}

/// ts: phase smoothing keeps first feedback and approval immediate
#[test]
fn phase_smoothing_keeps_first_feedback_and_approval_immediate() {
    let thinking = resolve_agent_activity(&streaming("", false)).expect("thinking");
    let working =
        resolve_agent_activity(&AgentActivityInput { tool_activity: running("Reading", "read_file"), ..idle() })
            .expect("working");
    let waiting = resolve_agent_activity(&AgentActivityInput { pending_approval: true, ..idle() }).expect("waiting");
    assert_eq!(activity_presentation_delay(None, Some(&thinking), false), 0.0);
    assert_eq!(activity_presentation_delay(Some(&thinking), Some(&working), false), 120.0);
    assert_eq!(activity_presentation_delay(Some(&working), Some(&waiting), false), 0.0);
    assert_eq!(activity_presentation_delay(Some(&working), None, false), 0.0);
    assert_eq!(activity_presentation_delay(Some(&thinking), Some(&working), true), 0.0);
}

/// ts: a retry wait counts down to the next try and yields to Stop and approvals
#[test]
fn a_retry_wait_counts_down_to_the_next_try_and_yields_to_stop_and_approvals() {
    let retry = Some(ModelCallRetryView { attempt: 2.0, max_attempts: 6.0, retry_at: 10_000.0 });
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { model_call_retry: retry, now: 2_500.0, ..streaming("", false) }),
        activity(AgentActivityPhase::Retrying, "Trying again in 8s (2 of 6)", ActivityMark::Glance)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput { model_call_retry: retry, now: 10_000.0, ..streaming("", false) })
            .map(|a| a.label),
        Some("Trying again (2 of 6)…".to_owned())
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            is_stopping: true,
            model_call_retry: retry,
            now: 2_500.0,
            ..idle()
        })
        .map(|a| a.phase),
        Some(AgentActivityPhase::Stopping)
    );
    assert_eq!(
        resolve_agent_activity(&AgentActivityInput {
            pending_approval: true,
            model_call_retry: retry,
            now: 2_500.0,
            ..idle()
        })
        .map(|a| a.phase),
        Some(AgentActivityPhase::Waiting)
    );
}

struct Resolved {
    rows: Option<Vec<PresentationRow>>,
    timeline_activity: Option<AgentActivity>,
    visible: Option<AgentActivity>,
}

fn parallel_step(
    order: u32,
    id: &str,
    tool_name: &str,
    label: &str,
    status: &str,
    started_at: u32,
    finished_at: Option<u32>,
) -> AgentStep {
    let mut value = json!({
        "kind": "tool", "order": order, "toolCallId": format!("tool-{id}"), "updatedAt": finished_at.unwrap_or(started_at),
        "contentOffset": 0, "id": id, "toolName": tool_name, "label": label, "status": status, "startedAt": started_at,
    });
    if let (Some(finished), Some(object)) = (finished_at, value.as_object_mut()) {
        object.insert("finishedAt", finished.into());
    }
    crate::support::step_from(value)
}

fn resolve_for_timeline(steps: &[AgentStep]) -> Resolved {
    let current: GenerationTimeline = aiden_json::from_value(json!({
        "version": 1, "generationId": "gen-1", "status": "running", "startedAt": 1,
        "steps": aiden_json::to_value(steps).expect("steps"),
    }))
    .expect("timeline");
    let active = latest_active_agent_step(Some(&current));
    let agent_activity = resolve_agent_activity(&AgentActivityInput {
        tool_activity: active.and_then(|step| running(&step.label, &step.tool_name)),
        ..streaming("", false)
    });
    let visualizing_live = has_active_tool_step(Some(&current), RENDER_ARTIFACT_TOOL_NAME)
        || has_active_tool_step(Some(&current), RENDER_UI_TOOL_NAME);
    let timeline_activity = if visualizing_live
        && !matches!(
            agent_activity.as_ref().map(|a| a.phase),
            Some(AgentActivityPhase::Waiting | AgentActivityPhase::Stopping)
        ) {
        activity(AgentActivityPhase::Visualizing, "Visualizing", ActivityMark::ScanGrid)
    } else {
        agent_activity
    };
    let rows = live_assistant_presentation_rows("", Some(&current), "");
    let visible = resolve_visible_agent_activity(
        timeline_activity.clone(),
        live_presentation_activity_visibility(rows.as_deref()),
    );
    Resolved { rows, timeline_activity, visible }
}

/// ts: mixed-status parallel activity rows suppress duplicate live footers when a later sibling settles first
#[test]
fn mixed_status_parallel_activity_rows_suppress_duplicate_live_footers_when_a_later_sibling_settles_first() {
    let phase = |activity: &Option<AgentActivity>| activity.as_ref().map(|a| a.phase);
    let running_result = resolve_for_timeline(&[
        parallel_step(1, "call-1", "read_file", "Read file", "running", 1, None),
        parallel_step(2, "call-2", "grep", "Search", "completed", 2, Some(3)),
    ]);
    let rows = running_result.rows.as_deref().unwrap_or_default();
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0], PresentationRow::Activity { .. }));
    assert_eq!(phase(&running_result.timeline_activity), Some(AgentActivityPhase::Searching));
    assert_eq!(running_result.visible, None);

    let pending_result = resolve_for_timeline(&[
        parallel_step(1, "call-1", "edit_file", "Edit file", "pending", 1, None),
        parallel_step(2, "call-2", "read_file", "Read file", "completed", 2, Some(3)),
    ]);
    assert_eq!(phase(&pending_result.timeline_activity), Some(AgentActivityPhase::Working));
    assert_eq!(pending_result.visible, None);

    let anchor_settled = resolve_for_timeline(&[
        parallel_step(1, "call-1", "read_file", "Read file", "running", 1, None),
        parallel_step(2, "call-2", RENDER_ARTIFACT_TOOL_NAME, "Render artifact", "completed", 2, Some(3)),
    ]);
    assert_eq!(anchor_settled.rows.as_deref().map(<[PresentationRow]>::len), Some(1));
    assert_eq!(phase(&anchor_settled.timeline_activity), Some(AgentActivityPhase::Searching));
    assert_eq!(anchor_settled.visible, None);

    assert_eq!(
        resolve_for_timeline(&[
            parallel_step(1, "call-1", "read_file", "Read file", "completed", 1, Some(2)),
            parallel_step(2, "call-2", RENDER_ARTIFACT_TOOL_NAME, "Render artifact", "running", 2, None),
        ])
        .visible,
        None
    );

    let split_visual = resolve_for_timeline(&[
        parallel_step(1, "call-1", RENDER_ARTIFACT_TOOL_NAME, "Render artifact", "running", 1, None),
        parallel_step(2, "call-2", "read_file", "Read file", "completed", 2, Some(3)),
    ]);
    assert_eq!(split_visual.rows.as_deref().map(<[PresentationRow]>::len), Some(2));
    assert_eq!(phase(&split_visual.visible), Some(AgentActivityPhase::Visualizing));

    let settled = resolve_for_timeline(&[
        parallel_step(1, "call-1", "read_file", "Read file", "completed", 1, Some(4)),
        parallel_step(2, "call-2", "grep", "Search", "completed", 2, Some(3)),
    ]);
    assert_eq!(phase(&settled.visible), Some(AgentActivityPhase::Thinking));
}
