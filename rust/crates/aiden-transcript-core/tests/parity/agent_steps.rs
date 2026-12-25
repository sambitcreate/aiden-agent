//! port-of: renderer/lib/agent-steps.test.ts

use aiden_json::{Value, json};
use aiden_protocol::{AgentStep, GenerationTimelineStatus};
use aiden_transcript_core::presentation::{
    PresentationRow, activity_timeline_fragment, assistant_presentation_rows, live_assistant_presentation_rows,
};
use aiden_transcript_core::steps::{
    ActivityLine, ActivityTone, activity_issue_count, activity_line, activity_line_text,
    activity_trail_needs_attention, format_thinking_duration, is_active_step, is_compact_context_only,
    is_stopped_by_user, reasoning_activity_label, summarize_activity,
};
use aiden_transcript_core::timeline::{
    extraction, has_active_thinking_step, has_active_tool_step, is_tool_step, questionnaire, recording,
};

use crate::support::{positioned_tool, step, thinking, timeline, timeline_with, tool, tools, with, without};

fn line(verb: &str, object: Option<&str>, tone: ActivityTone) -> ActivityLine {
    ActivityLine { verb: verb.to_owned(), object: object.map(str::to_owned), tone, preparing: false }
}

fn text(step: &AgentStep) -> String {
    activity_line_text(step, false)
}

/// Rows as `kind:payload` strings, like the TypeScript `rows.map(...)` projections.
fn shape(rows: &[PresentationRow]) -> Vec<String> {
    rows.iter()
        .map(|row| match row {
            PresentationRow::Text { content, .. } => format!("text:{content}"),
            PresentationRow::Reasoning { content, .. } => format!("reasoning:{content}"),
            PresentationRow::Activity { steps, .. } => {
                let ids: Vec<&str> = steps.iter().map(step_id).collect();
                format!("activity:{}", ids.join(","))
            }
            PresentationRow::Questionnaire { step, .. } => {
                let answers = questionnaire(step)
                    .and_then(|q| q.get("items"))
                    .and_then(Value::as_array)
                    .and_then(|items| items.first())
                    .and_then(|item| item.get("answers"))
                    .cloned();
                format!("questionnaire:{}", aiden_json::to_string(&answers.unwrap_or(Value::Null)))
            }
            PresentationRow::Extraction { step, .. } => {
                let value = extraction(step)
                    .and_then(|e| e.get("fields"))
                    .and_then(Value::as_array)
                    .and_then(|fields| fields.first())
                    .and_then(|field| field.get("value"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                format!("extraction:{}", value.unwrap_or_default())
            }
            PresentationRow::Recording { step, .. } => {
                let id = recording(step).and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_owned);
                format!("recording:{}", id.unwrap_or_default())
            }
        })
        .collect()
}

fn step_id(step: &AgentStep) -> &str {
    match step {
        AgentStep::Tool(tool) => &tool.id,
        AgentStep::Thinking(thinking) => &thinking.id,
    }
}

fn s(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// ts: all browser actions have readable activity labels
#[test]
fn all_browser_actions_have_readable_activity_labels() {
    let expected = [
        ["browser", "Loading browser tools", "Loaded browser tools"],
        ["browser_status", "Checking browser", "Checked browser"],
        ["browser_open", "Opening browser", "Opened browser"],
        // rust-only: main has no words for it (agent-steps.ts).
        ["browser_close", "Closing browser tab", "Closed browser tab"],
        ["browser_navigate", "Navigating browser", "Navigated browser"],
        ["browser_resize", "Resizing browser", "Resized browser"],
        ["browser_set_appearance", "Setting browser appearance", "Set browser appearance"],
        ["browser_snapshot", "Inspecting browser", "Inspected browser"],
        ["browser_click", "Clicking in browser", "Clicked in browser"],
        ["browser_type", "Typing in browser", "Typed in browser"],
        ["browser_press", "Pressing browser keys", "Pressed browser keys"],
        ["browser_scroll", "Scrolling browser", "Scrolled browser"],
        ["browser_evaluate", "Evaluating page", "Evaluated page"],
        ["browser_wait_for", "Waiting for page", "Waited for page"],
        ["browser_recording_start", "Starting browser recording", "Started browser recording"],
        ["browser_recording_stop", "Stopping browser recording", "Stopped browser recording"],
    ];
    for [name, active, complete] in expected {
        assert_eq!(activity_line(&tool(name, 0, name, "running"), false).verb, active);
        assert_eq!(activity_line(&tool(name, 0, name, "completed"), false).verb, complete);
    }
}

/// ts: a Bot's own computer reads as its computer, not the person's Mac
#[test]
fn a_bot_s_own_computer_reads_as_its_computer_not_the_person_s_mac() {
    assert_eq!(activity_line(&tool("c", 0, "computer", "running"), false).verb, "Using its computer");
    assert_eq!(activity_line(&tool("c", 0, "computer", "completed"), false).verb, "Used its computer");
    assert_eq!(activity_line(&tool("s", 0, "computer_shell", "completed"), false).verb, "Ran in its computer");
}

/// ts: simulator device tools read as compact timeline rows
#[test]
fn simulator_device_tools_read_as_compact_timeline_rows() {
    let rows = [
        ["device_list", "List simulators", "Listed simulators"],
        ["device_open", "Open simulator", "Opened simulator"],
        ["device_screenshot", "Screenshot simulator", "Took simulator screenshot"],
        ["device_close", "Close simulator", "Closed simulator"],
    ];
    for [name, label, complete] in rows {
        assert_eq!(text(&step(name, 0, name, "completed", json!({ "label": label }))), complete);
        assert_eq!(text(&step(name, 0, name, "failed", json!({ "label": label }))), format!("{label} failed"));
    }
    assert_eq!(
        text(&step("close", 0, "device_close", "awaiting_approval", json!({ "label": "Shut down simulator" }))),
        "Shut down simulator needs approval"
    );
}

/// ts: splits a row into a verb and the object it acted on
#[test]
fn splits_a_row_into_a_verb_and_the_object_it_acted_on() {
    assert_eq!(
        activity_line(&step("read", 0, "read_file", "completed", json!({ "target": "src/app.ts" })), false),
        line("Read", Some("src/app.ts"), ActivityTone::Normal)
    );
    assert_eq!(
        activity_line(&step("glob", 1, "glob", "running", json!({ "detail": "src/**/*.ts" })), false),
        line("Searching files", Some("src/**/*.ts"), ActivityTone::Normal)
    );
    assert_eq!(text(&tool("automation", 2, "edit_automation", "completed")), "Edited automation");
}

/// ts: a tool call whose arguments are still streaming reads as preparing, not as work
#[test]
fn a_tool_call_whose_arguments_are_still_streaming_reads_as_preparing_not_as_work() {
    let preparing = step("read", 0, "read_file", "pending", json!({ "label": "Read file", "target": "src/app.ts" }));
    assert_eq!(text(&preparing), "Preparing Read file");
    assert!(activity_line(&preparing, false).preparing);
    assert!(is_active_step(&preparing));
    let running = with(&preparing, json!({ "status": "running" }));
    assert_eq!(text(&running), "Reading src/app.ts");
    assert!(!activity_line(&running, false).preparing);
}

/// ts: alternates prose and grouped activity at exact assistant-text boundaries
#[test]
fn alternates_prose_and_grouped_activity_at_exact_assistant_text_boundaries() {
    let rows = assistant_presentation_rows(
        "Before.Between.After.",
        Some(&timeline(
            "completed",
            &[positioned_tool(0, 7, "read_file"), positioned_tool(1, 15, "grep"), positioned_tool(2, 15, "subagent")],
        )),
        "",
    )
    .expect("rows");
    assert_eq!(
        shape(&rows),
        s(&["text:Before.", "activity:tool-1", "text:Between.", "activity:tool-2,tool-3", "text:After."])
    );
}

/// ts: an answered questionnaire becomes its own row and leaves the activity group
#[test]
fn an_answered_questionnaire_becomes_its_own_row_and_leaves_the_activity_group() {
    let recap = json!({
        "version": 1, "outcome": "answered",
        "items": [{ "question": "Which database?", "header": "Database", "kind": "option", "answers": ["Postgres"] }],
    });
    let asked = step("ask", 1, "ask_user_question", "completed", json!({ "contentOffset": 7, "questionnaire": recap }));
    let rows = assistant_presentation_rows(
        "Before.After.",
        Some(&timeline("completed", &[positioned_tool(0, 7, "read_file"), asked, positioned_tool(2, 7, "grep")])),
        "",
    )
    .expect("rows");
    assert_eq!(
        shape(&rows),
        s(&["text:Before.", "activity:tool-1", "questionnaire:[\"Postgres\"]", "activity:tool-3", "text:After."])
    );

    let stopped = step("ask", 1, "ask_user_question", "cancelled", json!({ "contentOffset": 7 }));
    let stopped_rows =
        assistant_presentation_rows("Before.", Some(&timeline("cancelled", &[stopped])), "").expect("rows");
    assert_eq!(shape(&stopped_rows), s(&["text:Before.", "activity:ask"]));
}

/// ts: extracted values show as a card under their activity line, which stays in the group
#[test]
fn extracted_values_show_as_a_card_under_their_activity_line_which_stays_in_the_group() {
    let recap = json!({
        "version": 1, "host": "acme.example", "cut": false,
        "fields": [{ "name": "price", "status": "extracted", "value": "20", "confidence": 0.97, "sourceLine": "Pro is $20 per month." }],
    });
    let fetched = step("fetch", 1, "web_fetch", "completed", json!({ "contentOffset": 7, "extraction": recap }));
    let rows = assistant_presentation_rows(
        "Before.After.",
        Some(&timeline("completed", &[positioned_tool(0, 7, "read_file"), fetched, positioned_tool(2, 7, "grep")])),
        "",
    )
    .expect("rows");
    assert_eq!(
        shape(&rows),
        s(&["text:Before.", "activity:tool-1,fetch", "extraction:20", "activity:tool-3", "text:After."])
    );
}

/// ts: a browser recording shows as a card under its activity line, which stays in the group
#[test]
fn a_browser_recording_shows_as_a_card_under_its_activity_line_which_stays_in_the_group() {
    let id = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";
    let recording = json!({ "id": id, "mimeType": "video/mp4", "durationMs": 12_400, "sizeBytes": 1_048_576 });
    let stopped =
        step("stop", 1, "browser_recording_stop", "completed", json!({ "contentOffset": 7, "recording": recording }));
    let rows = assistant_presentation_rows(
        "Before.After.",
        Some(&timeline("completed", &[positioned_tool(0, 7, "browser_recording_start"), stopped])),
        "",
    )
    .expect("rows");
    assert_eq!(shape(&rows), s(&["text:Before.", "activity:tool-1,stop", &format!("recording:{id}"), "text:After."]));
}

/// ts: unreadable thinking remains a chronological status row
#[test]
fn unreadable_thinking_remains_a_chronological_status_row() {
    let thought = with(&thinking("think-1", 0, Some(1_000.0)), json!({ "contentOffset": 7 }));
    let rows =
        assistant_presentation_rows("Before.After.", Some(&timeline("completed", std::slice::from_ref(&thought))), "")
            .expect("rows");
    assert_eq!(shape(&rows), s(&["text:Before.", "reasoning:", "text:After."]));
    assert_eq!(reasoning_activity_label(Some(&timeline("running", &[thinking("think-2", 0, None)])), true), "Thinking");
    assert_eq!(reasoning_activity_label(Some(&timeline("completed", &[thought])), false), "Thought briefly");
}

/// ts: reasoning rows follow prose and tools in event order
#[test]
fn reasoning_rows_follow_prose_and_tools_in_event_order() {
    let steps = [
        with(
            &thinking("think-1", 0, Some(500.0)),
            json!({ "contentOffset": 0, "reasoningStartOffset": 0, "reasoningEndOffset": 5 }),
        ),
        positioned_tool(1, 0, "read_file"),
        with(
            &thinking("think-2", 2, Some(600.0)),
            json!({ "contentOffset": 7, "reasoningStartOffset": 7, "reasoningEndOffset": 13 }),
        ),
    ];
    let rows = assistant_presentation_rows("Before.After.", Some(&timeline("completed", &steps)), "First\n\nSecond")
        .expect("rows");
    assert_eq!(
        shape(&rows),
        s(&["reasoning:First", "activity:tool-2", "text:Before.", "reasoning:Second", "text:After."])
    );
    assert!(assistant_presentation_rows("", Some(&timeline("completed", &steps)), "First\n\nSecond").is_none());
}

/// ts: assistant presentation fails closed for legacy or invalid offsets
#[test]
fn assistant_presentation_fails_closed_for_legacy_or_invalid_offsets() {
    let current = timeline("completed", &[positioned_tool(0, 2, "read_file"), positioned_tool(1, 3, "read_file")]);
    let legacy: Vec<AgentStep> = current.steps.iter().map(|entry| without(entry, &["contentOffset"])).collect();
    assert!(assistant_presentation_rows("text", Some(&timeline("completed", &legacy)), "").is_none());
    let reversed = [positioned_tool(0, 3, "read_file"), positioned_tool(1, 2, "read_file")];
    assert!(assistant_presentation_rows("text", Some(&timeline("completed", &reversed)), "").is_none());
    assert!(
        assistant_presentation_rows("text", Some(&timeline("completed", &[positioned_tool(0, 5, "read_file")])), "")
            .is_none()
    );
}

/// ts: a live reply keeps its chronological rows while streamed reasoning and text trail the timeline
#[test]
fn a_live_reply_keeps_its_chronological_rows_while_streamed_reasoning_and_text_trail_the_timeline() {
    let settled = with(
        &thinking("think-1", 0, Some(500.0)),
        json!({ "contentOffset": 0, "reasoningStartOffset": 0, "reasoningEndOffset": 11 }),
    );
    let tool_step = positioned_tool(1, 7, "read_file");
    let next = with(&thinking("think-2", 2, None), json!({ "contentOffset": 7, "reasoningStartOffset": 13 }));
    let kinds = |rows: Option<Vec<PresentationRow>>| rows.map(|rows| shape(&rows));

    assert_eq!(
        kinds(live_assistant_presentation_rows(
            "",
            Some(&timeline("running", std::slice::from_ref(&settled))),
            "First"
        )),
        Some(s(&["reasoning:First"]))
    );
    let all = [settled.clone(), tool_step, next];
    assert_eq!(
        kinds(live_assistant_presentation_rows("Bef", Some(&timeline("running", &all)), "First")),
        Some(s(&["reasoning:First", "text:Bef", "activity:tool-2", "reasoning:"]))
    );
    assert_eq!(
        kinds(live_assistant_presentation_rows("Before.", Some(&timeline("running", &all)), "First think\n\nSecond")),
        Some(s(&["reasoning:First think", "text:Before.", "activity:tool-2", "reasoning:Second"]))
    );
    assert!(assistant_presentation_rows("", Some(&timeline("completed", &[settled])), "First").is_none());
}

/// ts: the active prose segment keeps a stable key while streaming grows
#[test]
fn the_active_prose_segment_keeps_a_stable_key_while_streaming_grows() {
    let positioned = timeline("running", &[positioned_tool(0, 7, "read_file")]);
    let first = assistant_presentation_rows("Before.A", Some(&positioned), "").expect("rows");
    let second = assistant_presentation_rows("Before.A longer tail", Some(&positioned), "").expect("rows");
    assert_eq!(first.last().map(PresentationRow::key), second.last().map(PresentationRow::key));
}

/// ts: activity fragments keep only local claim checks and settle inactive live groups
#[test]
fn activity_fragments_keep_only_local_claim_checks_and_settle_inactive_live_groups() {
    let first = positioned_tool(0, 0, "read_file");
    let second = with(&positioned_tool(1, 0, "edit_file"), json!({ "status": "failed" }));
    let source = timeline_with(
        "running",
        &[first.clone(), second.clone()],
        json!({ "claimCheck": { "kind": "unverified_success", "stepIds": ["tool-2"] } }),
    );
    let first_fragment = activity_timeline_fragment(&source, &[first]);
    let second_fragment = activity_timeline_fragment(&source, &[second]);
    assert_eq!(first_fragment.status, GenerationTimelineStatus::Completed);
    assert!(first_fragment.claim_check.is_none());
    assert_eq!(second_fragment.claim_check.map(|check| check.step_ids), Some(vec!["tool-2".to_owned()]));
}

/// ts: grep reads as a pattern scoped to a directory
#[test]
fn grep_reads_as_a_pattern_scoped_to_a_directory() {
    assert_eq!(
        text(&step(
            "grep",
            0,
            "grep",
            "completed",
            json!({ "detail": "export (function|const|class)", "target": "services" })
        )),
        "Grepped export (function|const|class) in services"
    );
}

/// ts: a command shows the model's description, never the command
#[test]
fn a_command_shows_the_model_s_description_never_the_command() {
    assert_eq!(
        text(&step("run", 0, "run_command", "completed", json!({ "detail": "Count tests in the workspace" }))),
        "Ran Count tests in the workspace"
    );
    assert_eq!(text(&tool("bare", 1, "run_command", "completed")), "Ran");
}

/// ts: terminal outcomes name the action and carry a tone
#[test]
fn terminal_outcomes_name_the_action_and_carry_a_tone() {
    assert_eq!(
        activity_line(&tool("cancel", 0, "run_command", "cancelled"), false),
        line("run_command cancelled", None, ActivityTone::Warning)
    );
    assert_eq!(activity_line(&tool("fail", 1, "edit_file", "failed"), false).tone, ActivityTone::Error);
    assert_eq!(activity_line(&tool("deny", 2, "write_file", "blocked"), false).tone, ActivityTone::Warning);
    assert_eq!(activity_line(&tool("ask", 3, "write_file", "awaiting_approval"), false).tone, ActivityTone::Warning);
}

/// ts: reasoning rows report measured time and stay active until they settle
#[test]
fn reasoning_rows_report_measured_time_and_stay_active_until_they_settle() {
    assert_eq!(format_thinking_duration(None), "briefly");
    assert_eq!(format_thinking_duration(Some(900.0)), "briefly");
    assert_eq!(format_thinking_duration(Some(4_200.0)), "for 4s");
    assert_eq!(format_thinking_duration(Some(65_000.0)), "for 1m 5s");
    assert_eq!(format_thinking_duration(Some(120_000.0)), "for 2m");
    assert_eq!(text(&thinking("think-1", 0, Some(4_200.0))), "Thought for 4s");
    assert_eq!(text(&thinking("think-1", 0, None)), "Thinking");
    assert!(is_active_step(&thinking("think-1", 0, None)));
    assert!(!is_active_step(&thinking("think-1", 0, Some(100.0))));
}

/// ts: summarizes a finished turn as one deterministic sentence
#[test]
fn summarizes_a_finished_turn_as_one_deterministic_sentence() {
    let summary = |counts: &[(&str, usize)]| summarize_activity(&timeline("completed", &tools(counts)));
    assert_eq!(
        summary(&[("read_file", 8), ("grep", 3), ("glob", 1), ("run_command", 1)]),
        "Explored 8 files, 4 searches, ran 1 command"
    );
    assert_eq!(
        summary(&[("read_file", 1), ("list_dir", 2), ("edit_file", 3)]),
        "Explored 1 file, 2 directories, edited 3 files"
    );
    assert_eq!(summary(&[("web_search", 2), ("computer_use", 1)]), "2 web searches, 1 Computer Use action");
    assert_eq!(summary(&[("web_search", 1), ("web_fetch", 2)]), "1 web search, 2 web pages");
}

/// ts: summary leads with the work when nothing was explored
#[test]
fn summary_leads_with_the_work_when_nothing_was_explored() {
    let summary = |counts: &[(&str, usize)]| summarize_activity(&timeline("completed", &tools(counts)));
    assert_eq!(summary(&[("edit_file", 2)]), "Edited 2 files");
    assert_eq!(summary(&[("run_command", 1)]), "Ran 1 command");
    assert_eq!(text(&tool("compact", 0, "compact_context", "running")), "Compacting context");
    assert_eq!(summary(&[("compact_context", 1)]), "Compacted context");
    assert!(is_compact_context_only(&tools(&[("compact_context", 1)])));
    assert!(!is_compact_context_only(&tools(&[("compact_context", 1), ("read_file", 1)])));
    assert!(!is_compact_context_only(&tools(&[("compact_context", 2)])));
    assert!(!is_compact_context_only(&[]));
    assert!(!is_compact_context_only(&[
        thinking("think-1", 0, Some(1_000.0)),
        tool("compact", 1, "compact_context", "completed")
    ]));
}

/// ts: uncounted tools fall back to a neutral tool-call tally
#[test]
fn uncounted_tools_fall_back_to_a_neutral_tool_call_tally() {
    assert_eq!(
        summarize_activity(&timeline(
            "completed",
            &tools(&[("read_file", 1), ("schedule_task", 1), ("notion__search", 1)])
        )),
        "Explored 1 file, 2 tool calls"
    );
}

/// ts: a denied call is skipped, not counted as work done
#[test]
fn a_denied_call_is_skipped_not_counted_as_work_done() {
    assert_eq!(
        summarize_activity(&timeline("completed", &[tool("deny", 0, "run_command", "blocked")])),
        "Skipped 1 command"
    );
    assert_eq!(
        summarize_activity(&timeline(
            "completed",
            &[
                tool("read", 0, "read_file", "completed"),
                tool("deny-edit", 1, "edit_file", "blocked"),
                tool("deny-write", 2, "write_file", "blocked"),
            ]
        )),
        "Explored 1 file, skipped 2 file changes"
    );
    assert_eq!(
        summarize_activity(&timeline(
            "completed",
            &[
                tool("run", 0, "run_command", "completed"),
                tool("deny-run", 1, "run_command", "blocked"),
                tool("deny-fetch", 2, "web_fetch", "blocked"),
            ]
        )),
        "Ran 1 command, skipped 2 actions"
    );
    assert_eq!(
        summarize_activity(&timeline("cancelled", &[tool("stop", 0, "run_command", "cancelled")])),
        "Ran 1 command"
    );
}

/// ts: a call waiting for approval is not reported as running
#[test]
fn a_call_waiting_for_approval_is_not_reported_as_running() {
    assert_eq!(
        summarize_activity(&timeline("running", &[tool("ask", 0, "run_command", "awaiting_approval")])),
        "Waiting for approval"
    );
    assert_eq!(
        summarize_activity(&timeline(
            "running",
            &[tool("read", 0, "read_file", "completed"), tool("ask", 1, "edit_file", "awaiting_approval")]
        )),
        "Exploring 1 file"
    );
}

/// ts: a live turn reads in the present tense
#[test]
fn a_live_turn_reads_in_the_present_tense() {
    assert_eq!(
        summarize_activity(&timeline("running", &tools(&[("read_file", 2), ("run_command", 1)]))),
        "Exploring 2 files, running 1 command"
    );
    assert_eq!(summarize_activity(&timeline("running", &[thinking("think-1", 0, None)])), "Thinking");
    assert_eq!(summarize_activity(&timeline("completed", &[thinking("think-1", 0, Some(3_000.0))])), "Thought for 3s");
}

/// ts: reasoning never inflates the tool tally
#[test]
fn reasoning_never_inflates_the_tool_tally() {
    let steps = [
        thinking("think-1", 0, Some(3_000.0)),
        tool("read", 1, "read_file", "completed"),
        thinking("think-2", 2, Some(1_000.0)),
    ];
    assert_eq!(summarize_activity(&timeline("completed", &steps)), "Explored 1 file");
}

/// ts: issues surface for review without reopening a healthy trail
#[test]
fn issues_surface_for_review_without_reopening_a_healthy_trail() {
    let clean = timeline("completed", &tools(&[("read_file", 1)]));
    assert_eq!(activity_issue_count(&clean), 0);
    assert!(!activity_trail_needs_attention(&clean));
    let failed =
        timeline("completed", &[tool("edit", 0, "edit_file", "failed"), tool("run", 1, "run_command", "cancelled")]);
    assert_eq!(activity_issue_count(&failed), 2);
    assert!(activity_trail_needs_attention(&failed));
}

/// ts: a call the person stopped is not an issue; other cancellations are
#[test]
fn a_call_the_person_stopped_is_not_an_issue_other_cancellations_are() {
    let stopped_step = step("run", 1, "run_command", "cancelled", json!({ "stoppedByUser": true }));
    let steps = vec![tool("edit", 0, "edit_file", "completed"), stopped_step.clone()];
    let stopped = timeline_with("cancelled", &steps, json!({ "cancellationOrigin": "user_stop" }));
    assert!(is_stopped_by_user(&stopped, &stopped_step));
    assert!(!is_stopped_by_user(&stopped, &steps[0]));
    assert_eq!(activity_issue_count(&stopped), 0);
    assert!(!activity_trail_needs_attention(&stopped));
    assert_eq!(activity_line(&stopped_step, true), line("run_command stopped", None, ActivityTone::Normal));

    let detached = tool("permit", 2, "edit_file", "cancelled");
    let mut mixed_steps = steps.clone();
    mixed_steps.push(detached.clone());
    let mixed = timeline_with("cancelled", &mixed_steps, json!({ "cancellationOrigin": "user_stop" }));
    assert!(!is_stopped_by_user(&mixed, &detached));
    assert_eq!(activity_issue_count(&mixed), 1);
    assert!(activity_trail_needs_attention(&mixed));

    for origin in ["application_shutdown", "chat_deletion", "scheduled_task_cancel"] {
        let unmarked = [steps[0].clone(), tool("run", 1, "run_command", "cancelled")];
        let other = timeline_with("cancelled", &unmarked, json!({ "cancellationOrigin": origin }));
        assert!(!is_stopped_by_user(&other, &unmarked[1]), "{origin}");
        assert_eq!(activity_issue_count(&other), 1, "{origin}");
        assert!(activity_trail_needs_attention(&other), "{origin}");
    }
    let failed_stop = timeline_with(
        "cancelled",
        &[tool("edit", 0, "edit_file", "failed")],
        json!({ "cancellationOrigin": "user_stop" }),
    );
    assert_eq!(activity_issue_count(&failed_stop), 1);
}

/// ts: active thinking and named tool helpers match live timeline steps
#[test]
fn active_thinking_and_named_tool_helpers_match_live_timeline_steps() {
    let live_think = timeline("running", &[thinking("think-1", 0, None)]);
    let done_think = timeline("completed", &[thinking("think-1", 0, Some(3_000.0))]);
    let rendering = timeline("running", &[tool("render", 0, "render_artifact", "running")]);
    assert!(has_active_thinking_step(Some(&live_think)));
    assert!(!has_active_thinking_step(Some(&done_think)));
    assert!(!has_active_thinking_step(None));
    assert!(has_active_tool_step(Some(&rendering), "render_artifact"));
    assert!(!has_active_tool_step(Some(&rendering), "read_file"));
    assert!(is_tool_step(&rendering.steps[0]));
}

/// ts: agent-run activity changes tense like Aiden's own tools, with the same lines as both phone apps
#[test]
fn agent_run_activity_changes_tense_like_aiden_s_own_tools_with_the_same_lines_as_both_phone_apps() {
    type Row<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>, &'a str);
    let expected: [Row<'_>; 8] = [
        ("delete_file", "Delete file", "running", Some("old.ts"), None, "Deleting old.ts"),
        ("delete_file", "Delete file", "completed", Some("old.ts"), None, "Deleted old.ts"),
        ("move_file", "Move file", "completed", Some("src/a.ts"), None, "Moved src/a.ts"),
        ("web_fetch", "Fetch web page", "completed", None, None, "Fetched web page"),
        ("agent_subagents", "Run subagents", "completed", None, None, "Ran subagents"),
        ("agent_tool", "Use agent tool", "running", None, None, "Using an agent tool"),
        (
            "agent_context_rebuilt",
            "Started a fresh agent session from this chat",
            "completed",
            None,
            None,
            "Started a fresh agent session",
        ),
        ("run_command", "Run command", "completed", None, Some("a command"), "Ran a command"),
    ];
    for (tool_name, label, status, target, detail, expected_line) in expected {
        let mut extra = json!({ "label": label });
        if let (Some(target), Some(object)) = (target, extra.as_object_mut()) {
            object.insert("target", Value::from(target));
        }
        if let (Some(detail), Some(object)) = (detail, extra.as_object_mut()) {
            object.insert("detail", Value::from(detail));
        }
        assert_eq!(text(&step(tool_name, 0, tool_name, status, extra)), expected_line);
    }
}

/// ts: an image generation row reads naturally and names its ratio once settled
#[test]
fn an_image_generation_row_reads_naturally_and_names_its_ratio_once_settled() {
    let base = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "generate_image",
        "label": "Generate image", "startedAt": 1, "updatedAt": 1, "detail": "16:9",
    });
    let at = |extra: Value| crate::support::step_from(crate::support::merge(base.clone(), extra));
    assert_eq!(text(&at(json!({ "status": "running" }))), "Generating image");
    assert_eq!(text(&at(json!({ "status": "completed" }))), "Generated image 16:9");
    assert_eq!(text(&at(json!({ "status": "failed" }))), "Generate image failed 16:9");
    assert_eq!(
        text(&at(json!({ "status": "completed", "target": "fal/fal-ai/nano-banana-pro" }))),
        "Generated image 16:9 · Nano Banana Pro"
    );
    let unshaped = |extra: Value| without(&at(extra), &["detail"]);
    assert_eq!(
        text(&unshaped(json!({ "status": "completed", "target": "openrouter/google/gemini-2.5-flash-image" }))),
        "Generated image gemini-2.5-flash-image"
    );
    assert_eq!(text(&unshaped(json!({ "status": "completed", "target": "unknown/model" }))), "Generated image");
}
