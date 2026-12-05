//! port-of: main/services/generation-timeline.test.ts
//!
//! Stand-ins for TS helpers this crate does not own, each documented where used:
//! - The MCP label resolver returns the labels `mcpAgentToolPresentation` builds for the two
//!   fixture servers (the MCP crate owns the real one).
//! - `terminalAssistantThinkingSegments` (generation runtime) is replaced by the literal spans it
//!   returns for the fixture message.
//! - The questionnaire, web-extract and check-back recap parsers (composer crates) are small
//!   fakes that apply the rules these tests exercise.
//! - `assistantPresentationRows` and `activityLineText` come from aiden-transcript-core.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_generation_core::compaction::CompactionEngine;
use aiden_generation_core::recaps::{NoRecaps, StepRecaps};
use aiden_generation_core::timeline::{
    CompactionMetrics, ContentAnchors, GenerationTimelineProjector, ReasoningSpan, parse_generation_timeline_value,
    safe_tool_descriptor, safe_tool_issue_details, safe_tool_issue_value, to_typed,
};
use aiden_json::{JsString, Value, json};
use aiden_protocol::AgentStep;
use aiden_transcript_core::presentation::{PresentationRow, assistant_presentation_rows};
use aiden_transcript_core::steps::activity_line_text;

type Published = Arc<Mutex<Vec<Value>>>;
type Now = Box<dyn FnMut() -> f64 + Send>;

fn ticking(start: f64, step: f64) -> Now {
    let mut now = start;
    Box::new(move || {
        now += step;
        now
    })
}

fn fixed(now: f64) -> Now {
    Box::new(move || now)
}

/// `new GenerationTimelineProjector(id, () => {})` with a wall clock stand-in.
fn projector(id: &str) -> GenerationTimelineProjector {
    GenerationTimelineProjector::new(id, Box::new(|_| {}), ticking(1_700_000_000_000.0, 1.0))
}

fn recorded(id: &str, now: Now) -> (GenerationTimelineProjector, Published) {
    let published: Published = Arc::default();
    let sink = published.clone();
    let projector = GenerationTimelineProjector::new(
        id,
        Box::new(move |timeline| sink.lock().unwrap().push(timeline.clone())),
        now,
    );
    (projector, published)
}

fn steps(timeline: &Value) -> &Vec<Value> {
    timeline.get("steps").and_then(Value::as_array).unwrap()
}

fn tool_steps(timeline: &Value) -> Vec<&Value> {
    steps(timeline).iter().filter(|step| step.get("kind").and_then(Value::as_str) == Some("tool")).collect()
}

fn text<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step.get(key).and_then(Value::as_str)
}

fn number(step: &Value, key: &str) -> Option<f64> {
    step.get(key).and_then(Value::as_f64)
}

fn parse(value: &Value) -> Option<Value> {
    parse_generation_timeline_value(value, None, None, &NoRecaps)
}

/// `JSON.parse(JSON.stringify(value))`.
fn reload(value: &Value) -> Value {
    aiden_json::parse(&aiden_json::to_string(value)).unwrap()
}

fn serialized(value: &Value) -> String {
    aiden_json::to_string(value)
}

/// `{ ...value, [key]: next }`, or the key removed for `undefined`.
fn with(value: &Value, key: &str, next: Option<Value>) -> Value {
    let mut out = value.clone();
    let object = out.as_object_mut().unwrap();
    match next {
        Some(next) => {
            object.insert(key, next);
        }
        None => {
            object.remove(key);
        }
    }
    out
}

/// `{ ...timeline, steps: [{ ...timeline.steps[index], ...patch }] }`.
fn with_only_step(timeline: &Value, index: usize, patch: &[(&str, Option<Value>)]) -> Value {
    let mut step = steps(timeline)[index].clone();
    for (key, value) in patch {
        step = with(&step, key, value.clone());
    }
    with(timeline, "steps", Some(Value::Array(vec![step])))
}

fn started(projector: &mut GenerationTimelineProjector, id: &str, name: &str, args: Value) {
    projector.tool_started(id, name, Some(&args));
}

fn finished(projector: &mut GenerationTimelineProjector, id: &str, status: &str) {
    projector.tool_finished(id, status, None, false);
}

fn descriptor(name: &str, args: Value) -> Value {
    safe_tool_descriptor(name, Some(&args)).to_value()
}

fn span(start: f64, end: f64) -> ReasoningSpan {
    ReasoningSpan { start, end }
}

fn rows(content: &str, timeline: &Value, reasoning: &str) -> Option<Vec<PresentationRow>> {
    assistant_presentation_rows(content, Some(&to_typed(timeline).unwrap()), reasoning)
}

/// ts: codemode and nested raw call IDs project to distinct renderer-safe activity identities
#[test]
fn codemode_and_nested_raw_call_ids_project_to_distinct_renderer_safe_activity_identities() {
    let mut projector = projector("generation-codemode");
    started(&mut projector, "private-script", "codemode", json!({ "code": "private script source" }));
    started(&mut projector, "private-script/1", "read_file", json!({ "path": "README.md" }));
    finished(&mut projector, "private-script/1", "completed");
    finished(&mut projector, "private-script", "completed");
    let timeline = projector.finish("completed", None);
    let identities: Vec<[&str; 3]> = tool_steps(&timeline)
        .iter()
        .map(|step| [text(step, "id").unwrap(), text(step, "toolCallId").unwrap(), text(step, "toolName").unwrap()])
        .collect();
    assert_eq!(identities, vec![["tool-1", "call-1", "codemode"], ["tool-2", "call-2", "read_file"]]);
    assert!(parse(&timeline).is_some());
    let bytes = serialized(&timeline);
    assert!(!bytes.contains("private-script") && !bytes.contains("private script source"));
}

/// ts: MCP tool steps carry the server/tool label while toolName and the wire shape stay unchanged
#[test]
fn mcp_tool_steps_carry_the_server_tool_label_while_toolname_and_the_wire_shape_stay_unchanged() {
    let mut projector = projector("generation-mcp");
    // The labels `mcpAgentToolPresentation` builds; a host tool (read_file) has none.
    projector.set_tool_labels(Box::new(|name| match name {
        "github__create_issue" => Some("GitHub/Create issue".into()),
        "long__tool" => Some(format!("{}/{}…", "S".repeat(64), "t".repeat(63))),
        _ => None,
    }));
    started(&mut projector, "a", "github__create_issue", json!({}));
    started(&mut projector, "a", "github__create_issue", json!({ "title": "bug" }));
    started(&mut projector, "b", "long__tool", json!({}));
    started(&mut projector, "c", "read_file", json!({ "path": "README.md" }));
    started(&mut projector, "d", "other__unknown", json!({}));
    for id in ["a", "b", "c", "d"] {
        finished(&mut projector, id, "completed");
    }
    let timeline = projector.finish("completed", None);
    let steps = tool_steps(&timeline);
    let labels: Vec<(&str, &str)> =
        steps.iter().map(|step| (text(step, "toolName").unwrap(), text(step, "label").unwrap())).collect();
    let long_label = labels[1].1;
    assert_eq!(
        labels,
        vec![
            ("github__create_issue", "GitHub/Create issue"),
            ("long__tool", long_label),
            ("read_file", "Read file"),
            ("other__unknown", "Other Unknown"),
        ]
    );
    assert!(long_label.starts_with(&format!("{}/t", "S".repeat(64))), "{long_label}");
    assert!(JsString::from(long_label).utf16_len() <= 120, "labels stay within the native clients' 120-unit limit");
    assert!(parse(&timeline).is_some(), "the relabelled timeline still parses on the shared contract");
}

/// ts: keeps tool order stable when parallel calls finish out of order
#[test]
fn keeps_tool_order_stable_when_parallel_calls_finish_out_of_order() {
    let (mut projector, published) = recorded("generation-1", ticking(100.0, 1.0));
    started(&mut projector, "call-a", "read_file", json!({ "path": "src/a.ts" }));
    started(&mut projector, "call-b", "grep", json!({ "path": "src", "query": "secret-search-value" }));
    projector.tool_running("call-a");
    projector.tool_running("call-b");
    finished(&mut projector, "call-b", "completed");
    finished(&mut projector, "call-a", "completed");
    let final_timeline = projector.finish("completed", None);
    let order: Vec<(&str, f64, &str)> = tool_steps(&final_timeline)
        .iter()
        .map(|step| (text(step, "toolCallId").unwrap(), number(step, "order").unwrap(), text(step, "status").unwrap()))
        .collect();
    assert_eq!(order, vec![("call-1", 0.0, "completed"), ("call-2", 1.0, "completed")]);
    assert_eq!(text(published.lock().unwrap().last().unwrap(), "status"), Some("completed"));
}

/// ts: binds approval and denial to the existing tool step
#[test]
fn binds_approval_and_denial_to_the_existing_tool_step() {
    let mut projector = projector("generation-1");
    started(
        &mut projector,
        "call-a",
        "edit_file",
        json!({ "path": "renderer/app.tsx", "old_string": "private-old-value", "new_string": "private-new-value" }),
    );
    projector.tool_awaiting_approval("call-a");
    finished(&mut projector, "call-a", "blocked");
    let snapshot = projector.snapshot();
    let step = &steps(&snapshot)[0];
    let mut expected = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "edit_file",
        "label": "Edit file", "status": "blocked", "contentOffset": 0, "target": "renderer/app.tsx"
    });
    for key in ["startedAt", "updatedAt", "finishedAt"] {
        if let Some(value) = step.get(key) {
            expected.as_object_mut().unwrap().insert(key, value.clone());
        }
    }
    assert_eq!(step, &expected);
}

/// ts: projects only safe completed file line changes
#[test]
fn projects_only_safe_completed_file_line_changes() {
    let mut projector = projector("generation-1");
    let changes = |additions: i32, deletions: i32| json!({ "kind": "file_line_changes", "version": 1, "additions": additions, "deletions": deletions });
    started(&mut projector, "edit", "edit_file", json!({ "path": "src/app.ts" }));
    projector.tool_finished("edit", "completed", Some(&changes(12, 3)), false);
    started(&mut projector, "read", "read_file", json!({ "path": "src/app.ts" }));
    projector.tool_finished("read", "completed", Some(&changes(99, 99)), false);
    started(&mut projector, "failed", "write_file", json!({ "path": "failed.ts" }));
    projector.tool_finished("failed", "failed", Some(&changes(2, 1)), false);
    started(&mut projector, "invalid", "write_file", json!({ "path": "invalid.ts" }));
    let invalid = json!({
        "kind": "file_line_changes", "version": 1, "additions": -1, "deletions": 0,
        "privateContent": "must not cross the renderer boundary"
    });
    projector.tool_finished("invalid", "completed", Some(&invalid), false);

    let snapshot = projector.snapshot();
    let tools = tool_steps(&snapshot);
    assert_eq!(tools[0].get("lineChanges"), Some(&json!({ "additions": 12, "deletions": 3 })));
    assert_eq!(tools[1].get("lineChanges"), None);
    assert_eq!(tools[2].get("lineChanges"), None);
    assert_eq!(tools[3].get("lineChanges"), None);
    let bytes = serialized(&snapshot);
    assert!(!bytes.contains("privateContent") && !bytes.contains("must not cross"));
}

/// ts: projects only allowlisted actionable terminal tool issues
#[test]
fn projects_only_allowlisted_actionable_terminal_tool_issues() {
    let mut projector = projector("generation-1");
    let result = |message: &str| json!({ "content": [{ "type": "text", "text": message }] });
    let mut finish_with_issue = |id: &str, tool: &str, status: &str, message: &str| {
        started(&mut projector, id, tool, json!({}));
        let issue = safe_tool_issue_details(tool, status, Some(&result(message))).map(safe_tool_issue_value);
        projector.tool_finished(id, status, issue.as_ref(), false);
    };
    finish_with_issue(
        "budget",
        "subagent",
        "failed",
        "Subagent tree tokens budget exhausted (181,132 attempted; 128,000 allowed). Start a new parent turn with narrower tasks.",
    );
    finish_with_issue(
        "approval",
        "share_image",
        "blocked",
        "Approval is unavailable while this response continues in the background. Return to the chat and retry the action.",
    );
    finish_with_issue("private", "subagent", "failed", "Provider leaked /Users/alice/private and secret-token");

    let snapshot = projector.snapshot();
    let tools = tool_steps(&snapshot);
    assert_eq!(text(tools[0], "detail"), Some("budget exhausted; start a new parent turn with narrower tasks"));
    assert_eq!(text(tools[1], "detail"), Some("approval unavailable while the response continues in the background"));
    assert_eq!(text(tools[2], "detail"), None);
    let bytes = serialized(&snapshot);
    assert!(!bytes.contains("alice") && !bytes.contains("secret-token"));
}

/// ts: does not expose raw command, search, content, or absolute path arguments
#[test]
fn does_not_expose_raw_command_search_content_or_absolute_path_arguments() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 1.0));
    started(&mut projector, "command", "run_command", json!({ "command": "echo SUPER_SECRET_TOKEN" }));
    started(
        &mut projector,
        "search",
        "grep",
        json!({ "path": "/Users/person/private", "query": "SUPER_SECRET_QUERY" }),
    );
    started(
        &mut projector,
        "write",
        "write_file",
        json!({ "path": "../outside.txt", "content": "SUPER_SECRET_CONTENT" }),
    );
    let bytes = serialized(&Value::Array(published.lock().unwrap().clone()));
    assert!(!bytes.contains("SUPER_SECRET"));
    assert!(!bytes.contains("/Users/person"));
    assert!(!bytes.contains("../outside"));
}

/// ts: labels a workspace artifact restore as a restore, not an update
#[test]
fn labels_a_workspace_artifact_restore_as_a_restore_not_an_update() {
    assert_eq!(
        descriptor("workspace_artifact", json!({ "operation": "restore", "id": "art1", "revision": 2 })),
        json!({ "label": "Restore artifact" })
    );
    assert_eq!(
        text(&descriptor("workspace_artifact", json!({ "operation": "update", "id": "art1" })), "label"),
        Some("Update artifact")
    );
}

/// ts: projects display_image as a safe relative GUI artifact action
#[test]
fn projects_display_image_as_a_safe_relative_gui_artifact_action() {
    assert_eq!(
        descriptor("display_image", json!({ "path": "previews/page.png" })),
        json!({ "label": "Display image", "target": "previews/page.png" })
    );
    assert_eq!(
        descriptor("render_artifact", json!({ "title": "Dependencies" })),
        json!({ "label": "Render artifact", "detail": "Dependencies" })
    );
    assert_eq!(
        descriptor("render_ui", json!({ "title": "Q3 revenue", "markup": "<Visual />" })),
        json!({ "label": "Draw visual", "detail": "Q3 revenue" })
    );
    assert_eq!(
        descriptor("display_image", json!({ "path": "/private/page.png" })),
        json!({ "label": "Display image" })
    );
}

/// ts: projects a Bot computer step with its intent, never typed text or the command
#[test]
fn projects_a_bot_computer_step_with_its_intent_never_typed_text_or_the_command() {
    assert_eq!(
        descriptor("computer", json!({ "action": "type", "text": "SECRET TEXT", "intent": "Type the search terms" })),
        json!({ "label": "Use its computer", "detail": "Type the search terms" })
    );
    assert_eq!(
        descriptor("computer_shell", json!({ "command": "export TOKEN=SECRET", "description": "Set up the project" })),
        json!({ "label": "Run command in its computer", "detail": "Set up the project" })
    );
}

/// ts: projects generate_image with only its model and a known aspect ratio, never the prompt
#[test]
fn projects_generate_image_with_only_its_model_and_a_known_aspect_ratio_never_the_prompt() {
    let generated = descriptor(
        "generate_image",
        json!({ "provider": "fal", "model": "fal-ai/flux", "prompt": "SECRET PROMPT", "aspectRatio": "16:9" }),
    );
    assert_eq!(generated, json!({ "label": "Generate image", "target": "fal/fal-ai/flux", "detail": "16:9" }));
    assert!(!serialized(&generated).contains("SECRET"));
    assert_eq!(
        descriptor("generate_image", json!({ "prompt": "x", "aspectRatio": "21:9" })),
        json!({ "label": "Generate image" })
    );
    // Only known providers and plain model ids become targets.
    for (provider, model) in [
        (json!("openai"), json!("dall-e-3")),
        (json!("fal"), json!("../secrets")),
        (json!("fal"), json!("fal-ai/flux prompt text")),
        (json!("fal"), json!("/abs")),
        (json!("replicate"), json!("a".repeat(300))),
        (json!("openrouter"), json!(42)),
    ] {
        let args = json!({ "provider": provider.clone(), "model": model.clone() });
        assert_eq!(descriptor("generate_image", args).get("target"), None, "{provider:?}/{model:?}");
    }
    assert_eq!(
        text(
            &descriptor(
                "generate_image",
                json!({ "provider": "openrouter", "model": "google/gemini-2.5-flash-image" })
            ),
            "target"
        ),
        Some("openrouter/google/gemini-2.5-flash-image")
    );
}

/// ts: terminal cancellation settles active steps
#[test]
fn terminal_cancellation_settles_active_steps() {
    let mut projector = projector("generation-1");
    started(&mut projector, "call-a", "read_file", json!({ "path": "README.md" }));
    projector.tool_running("call-a");
    let final_timeline = projector.finish("cancelled", Some("user_stop"));
    assert_eq!(text(&final_timeline, "status"), Some("cancelled"));
    assert_eq!(text(&final_timeline, "cancellationOrigin"), Some("user_stop"));
    assert_eq!(parse(&reload(&final_timeline)).as_ref(), Some(&final_timeline));
    assert_eq!(parse(&with(&final_timeline, "cancellationOrigin", Some(json!("renderer_lifecycle")))), None);
    assert_eq!(parse(&with(&final_timeline, "status", Some(json!("completed")))), None);
    assert_eq!(text(tool_steps(&final_timeline)[0], "status"), Some("cancelled"));
    assert!(number(&final_timeline, "finishedAt").is_some());
    assert!(number(&steps(&final_timeline)[0], "finishedAt").is_some());
}

/// ts: explicit tool cancellation remains cancelled at generation settlement
#[test]
fn explicit_tool_cancellation_remains_cancelled_at_generation_settlement() {
    let mut projector = projector("generation-1");
    started(&mut projector, "provider-call-id", "run_command", json!({ "command": "long private command" }));
    projector.tool_running("provider-call-id");
    finished(&mut projector, "provider-call-id", "cancelled");
    let final_timeline = projector.finish("cancelled", None);
    assert_eq!(text(tool_steps(&final_timeline)[0], "status"), Some("cancelled"));
}

/// ts: Stop marks exactly the steps it cancels, and the mark survives a reload
#[test]
fn stop_marks_exactly_the_steps_it_cancels_and_the_mark_survives_a_reload() {
    let mut projector = projector("generation-stop");
    started(&mut projector, "done", "read_file", json!({ "path": "README.md" }));
    finished(&mut projector, "done", "completed");
    // Cancelled earlier for another reason: no mark, even after a later Stop.
    started(&mut projector, "earlier", "edit_file", json!({ "path": "a.ts" }));
    finished(&mut projector, "earlier", "cancelled");
    // The tool that ended after the person pressed Stop.
    started(&mut projector, "ended", "run_command", json!({ "command": "private" }));
    projector.tool_running("ended");
    projector.tool_finished("ended", "cancelled", None, true);
    // Still running when the generation settles: swept by the Stop.
    started(&mut projector, "swept", "grep", json!({ "pattern": "x" }));
    projector.tool_running("swept");
    // A completed call is never marked, whatever the caller says.
    started(&mut projector, "late", "list_dir", json!({ "path": "." }));
    projector.tool_finished("late", "completed", None, true);

    let final_timeline = projector.finish("cancelled", Some("user_stop"));
    let marks: Vec<(&str, &str, Option<bool>)> = tool_steps(&final_timeline)
        .iter()
        .map(|step| {
            (
                text(step, "toolName").unwrap(),
                text(step, "status").unwrap(),
                step.get("stoppedByUser").and_then(Value::as_bool),
            )
        })
        .collect();
    assert_eq!(
        marks,
        vec![
            ("read_file", "completed", None),
            ("edit_file", "cancelled", None),
            ("run_command", "cancelled", Some(true)),
            ("grep", "cancelled", Some(true)),
            ("list_dir", "completed", None),
        ]
    );
    assert_eq!(parse(&reload(&final_timeline)), Some(final_timeline));
}

/// ts: cancellations from any other origin, or none, never carry the Stop mark
#[test]
fn cancellations_from_any_other_origin_or_none_never_carry_the_stop_mark() {
    for origin in [None, Some("application_shutdown"), Some("chat_deletion"), Some("scheduled_task_cancel")] {
        let mut projector = projector("generation-other");
        started(&mut projector, "swept", "grep", json!({ "pattern": "x" }));
        projector.tool_running("swept");
        let final_timeline = projector.finish("cancelled", origin);
        assert_eq!(text(tool_steps(&final_timeline)[0], "status"), Some("cancelled"), "{origin:?}");
        assert_eq!(tool_steps(&final_timeline)[0].get("stoppedByUser"), None, "{origin:?}");
    }
    let mut failed = projector("generation-failed");
    started(&mut failed, "swept", "grep", json!({ "pattern": "x" }));
    assert_eq!(tool_steps(&failed.finish("failed", None))[0].get("stoppedByUser"), None);
}

/// ts: a stored Stop mark is accepted only on a cancelled current-version step
#[test]
fn a_stored_stop_mark_is_accepted_only_on_a_cancelled_current_version_step() {
    let mut projector = projector("generation-stored");
    started(&mut projector, "swept", "grep", json!({ "pattern": "x" }));
    let final_timeline = reload(&projector.finish("cancelled", Some("user_stop")));
    let parsed = parse(&final_timeline).unwrap();
    assert_eq!(tool_steps(&parsed)[0].get("stoppedByUser"), Some(&json!(true)));
    assert_eq!(parse(&with_only_step(&final_timeline, 0, &[("status", Some(json!("failed")))])), None);
    assert_eq!(parse(&with_only_step(&final_timeline, 0, &[("stoppedByUser", Some(json!(false)))])), None);
    assert_eq!(parse(&with_only_step(&final_timeline, 0, &[("stoppedByUser", Some(json!("yes")))])), None);
    assert_eq!(parse(&with(&with_only_step(&final_timeline, 0, &[]), "version", Some(json!(2)))), None);
    let unmarked = parse(&with_only_step(&final_timeline, 0, &[("stoppedByUser", None)])).unwrap();
    assert_eq!(tool_steps(&unmarked)[0].get("stoppedByUser"), None);
}

/// ts: terminal steps and timelines ignore replayed lifecycle events
#[test]
fn terminal_steps_and_timelines_ignore_replayed_lifecycle_events() {
    let mut projector = projector("generation-1");
    started(&mut projector, "provider-call-id", "read_file", json!({ "path": "README.md" }));
    projector.tool_running("provider-call-id");
    finished(&mut projector, "provider-call-id", "completed");
    projector.tool_running("provider-call-id");
    finished(&mut projector, "provider-call-id", "failed");
    projector.finish("completed", None);
    started(&mut projector, "late-call-id", "read_file", json!({ "path": "late.txt" }));
    let final_timeline = projector.snapshot();
    assert_eq!(steps(&final_timeline).len(), 1);
    assert_eq!(text(tool_steps(&final_timeline)[0], "status"), Some("completed"));
}

/// ts: provider call ids never cross the safe timeline boundary
#[test]
fn provider_call_ids_never_cross_the_safe_timeline_boundary() {
    let mut projector = projector("generation-1");
    let hostile_id = format!("provider-private-{}", "x".repeat(1_000));
    started(&mut projector, &hostile_id, "read_file", json!({ "path": "README.md" }));
    assert!(!serialized(&projector.snapshot()).contains("provider-private"));
    assert_eq!(projector.public_tool_call_id(&hostile_id).as_deref(), Some("call-1"));
}

/// ts: safe tool descriptors retain only relative targets
#[test]
fn safe_tool_descriptors_retain_only_relative_targets() {
    assert_eq!(
        descriptor("read_file", json!({ "path": "src/index.ts" })),
        json!({ "label": "Read file", "target": "src/index.ts" })
    );
    assert_eq!(descriptor("run_command", json!({ "command": "npm test" })), json!({ "label": "Run command" }));
    assert_eq!(
        descriptor("share_image", json!({ "path": "/Users/person/Result.png" })),
        json!({ "label": "Share image" })
    );
    assert_eq!(descriptor("read_file", json!({ "path": "/tmp/private.txt" })), json!({ "label": "Read file" }));
}

/// ts: device tool rows name the simulator action and never keep the device ids
#[test]
fn device_tool_rows_name_the_simulator_action_and_never_keep_the_device_ids() {
    let args = json!({ "hostId": "local", "deviceId": "5A1E2E00-0000-4000-8000-00000000E2E0" });
    assert_eq!(descriptor("device_list", json!({})), json!({ "label": "List simulators" }));
    assert_eq!(descriptor("device_open", args.clone()), json!({ "label": "Open simulator" }));
    assert_eq!(descriptor("device_screenshot", args.clone()), json!({ "label": "Screenshot simulator" }));
    assert_eq!(descriptor("device_close", args.clone()), json!({ "label": "Close simulator" }));
    assert_eq!(
        descriptor("device_close", with(&args, "shutdown", Some(json!(true)))),
        json!({ "label": "Shut down simulator" })
    );
}

/// ts: a command's detail is the model's description, never the command
#[test]
fn a_command_s_detail_is_the_model_s_description_never_the_command() {
    assert_eq!(
        descriptor(
            "run_command",
            json!({
                "command": "curl -H 'Authorization: SUPER_SECRET' https://example.com",
                "description": "Fetch the release manifest"
            })
        ),
        json!({ "label": "Run command", "detail": "Fetch the release manifest" })
    );
}

/// ts: displayable details survive while unsafe ones are collapsed or dropped
#[test]
fn displayable_details_survive_while_unsafe_ones_are_collapsed_or_dropped() {
    let detail = |name: &str, args: Value| text(&descriptor(name, args), "detail").map(str::to_owned);
    assert_eq!(
        detail("grep", json!({ "path": "services", "pattern": "export (const|class)" })).as_deref(),
        Some("export (const|class)")
    );
    assert_eq!(detail("glob", json!({ "pattern": "  src/**/*.ts\n\n" })).as_deref(), Some("src/**/*.ts"));
    assert_eq!(detail("web_search", json!({ "query": "line one\nline two" })).as_deref(), Some("line one line two"));
    assert_eq!(detail("glob", json!({ "pattern": "   " })), None);
    assert_eq!(detail("glob", json!({ "pattern": 42 })), None);
    assert_eq!(
        detail("glob", json!({ "pattern": "x".repeat(400) })).map(|value| JsString::from(value).utf16_len()),
        Some(120)
    );
}

/// ts: consecutive reasoning blocks merge into one timed stretch
#[test]
fn consecutive_reasoning_blocks_merge_into_one_timed_stretch() {
    let mut projector = GenerationTimelineProjector::new("generation-1", Box::new(|_| {}), ticking(1_000.0, 500.0));
    projector.thinking_started();
    projector.thinking_ended();
    projector.thinking_started();
    projector.thinking_ended();
    started(&mut projector, "call-a", "read_file", json!({ "path": "README.md" }));
    finished(&mut projector, "call-a", "completed");
    projector.thinking_started();

    let final_timeline = projector.finish("completed", None);
    let kinds: Vec<(&str, &str)> =
        steps(&final_timeline).iter().map(|step| (text(step, "id").unwrap(), text(step, "kind").unwrap())).collect();
    assert_eq!(kinds, vec![("think-1", "thinking"), ("tool-1", "tool"), ("think-2", "thinking")]);
    assert_eq!(number(&steps(&final_timeline)[0], "durationMs"), Some(1_000.0));
    // finish() settles reasoning that was still open when the turn ended.
    assert_eq!(number(&steps(&final_timeline)[2], "durationMs"), Some(500.0));
    assert!(number(&steps(&final_timeline)[2], "finishedAt").is_some());
}

fn thinking_steps(timeline: &Value) -> Vec<&Value> {
    steps(timeline).iter().filter(|step| text(step, "kind") == Some("thinking")).collect()
}

/// ts: readable reasoning spans remain ordered across tools and reconcile to terminal content
#[test]
fn readable_reasoning_spans_remain_ordered_across_tools_and_reconcile_to_terminal_content() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 1.0));
    let first_step = projector.step_count();
    projector.thinking_started();
    projector.reasoning_delta(0.0, 5.0);
    projector.thinking_ended();
    started(&mut projector, "call-a", "read_file", json!({}));
    finished(&mut projector, "call-a", "completed");
    projector.thinking_started();
    projector.reasoning_delta(7.0, 13.0);
    projector.thinking_ended();
    projector.reconcile_reasoning_segments(first_step, &[span(0.0, 5.0), span(7.0, 14.0)], 14.0);
    let final_timeline = projector.finish("completed", None);
    let offsets: Vec<(Option<f64>, Option<f64>)> = thinking_steps(&final_timeline)
        .iter()
        .map(|step| (number(step, "reasoningStartOffset"), number(step, "reasoningEndOffset")))
        .collect();
    assert_eq!(offsets, vec![(Some(0.0), Some(5.0)), (Some(7.0), Some(14.0))]);
    assert_eq!(
        parse_generation_timeline_value(&final_timeline, Some(0.0), Some(14.0), &NoRecaps).as_ref(),
        Some(&final_timeline)
    );
    assert_eq!(parse_generation_timeline_value(&final_timeline, Some(0.0), Some(13.0), &NoRecaps), None);
    assert!(published.lock().unwrap().iter().any(|snapshot| steps(snapshot).get(2).is_some_and(|step| {
        text(step, "kind") == Some("thinking") && number(step, "reasoningEndOffset") == Some(14.0)
    })));
}

/// ts: redacted Pi thinking between readable blocks keeps one chronological span
#[test]
fn redacted_pi_thinking_between_readable_blocks_keeps_one_chronological_span() {
    let mut projector = projector("generation-1");
    let first_step = projector.step_count();
    projector.thinking_started();
    projector.reasoning_delta(0.0, 13.0);
    projector.thinking_ended();
    projector.thinking_started();
    projector.reasoning_delta(15.0, 29.0);
    projector.thinking_ended();
    // `terminalAssistantThinkingSegments` for ["visible first", <redacted>, "visible second"]:
    // the consecutive thinking blocks form one span over the joined visible text.
    projector.reconcile_reasoning_segments(first_step, &[span(0.0, 29.0)], 29.0);
    let final_timeline = projector.finish("completed", None);
    let thought = &steps(&final_timeline)[0];
    assert_eq!(text(thought, "kind"), Some("thinking"));
    assert_eq!(number(thought, "reasoningStartOffset"), Some(0.0));
    assert_eq!(number(thought, "reasoningEndOffset"), Some(29.0));
}

/// ts: ambiguous terminal thinking and retry remove stale public spans
#[test]
fn ambiguous_terminal_thinking_and_retry_remove_stale_public_spans() {
    let mut projector = projector("generation-1");
    projector.thinking_started();
    projector.reasoning_delta(0.0, 5.0);
    projector.thinking_ended();
    projector.reconcile_reasoning_segments(0, &[], 0.0);
    let snapshot = projector.snapshot();
    assert_eq!(number(thinking_steps(&snapshot)[0], "reasoningStartOffset"), None);
    projector.thinking_started();
    projector.reasoning_delta(0.0, 3.0);
    projector.rewind_reasoning_offset(0.0);
    let snapshot = projector.snapshot();
    assert_eq!(number(thinking_steps(&snapshot)[0], "reasoningStartOffset"), None);
}

/// ts: a reopened merged thinking step reads open again on the live timeline
#[test]
fn a_reopened_merged_thinking_step_reads_open_again_on_the_live_timeline() {
    let (mut projector, published) = recorded("generation-1", ticking(1_000.0, 500.0));
    projector.thinking_started();
    projector.thinking_ended();
    {
        let published = published.lock().unwrap();
        let settled = &steps(published.last().unwrap())[0];
        assert_eq!(number(settled, "finishedAt"), Some(2_500.0));
        assert_eq!(number(settled, "durationMs"), Some(500.0));
    }
    projector.thinking_started();
    {
        let published = published.lock().unwrap();
        let reopened = published.last().unwrap();
        assert_eq!(steps(reopened).len(), 1);
        assert_eq!(number(&steps(reopened)[0], "finishedAt"), None);
    }
    projector.thinking_ended();
    let final_timeline = projector.finish("completed", None);
    assert_eq!(number(&steps(&final_timeline)[0], "finishedAt"), Some(3_500.0));
    assert_eq!(number(&steps(&final_timeline)[0], "durationMs"), Some(1_000.0));
}

/// ts: an early toolcall_start step upgrades instead of duplicating
#[test]
fn an_early_toolcall_start_step_upgrades_instead_of_duplicating() {
    let mut projector = GenerationTimelineProjector::new("generation-1", Box::new(|_| {}), ticking(100.0, 1.0));
    // toolcall_start fires before arguments resolve, so args are empty.
    started(&mut projector, "call-a", "render_artifact", json!({}));
    let early = projector.snapshot();
    assert_eq!(steps(&early).len(), 1);
    assert_eq!(text(tool_steps(&early)[0], "status"), Some("pending"));
    assert_eq!(text(tool_steps(&early)[0], "detail"), None);

    // beforeToolCall / tool_execution_start repeat the id with real args.
    started(&mut projector, "call-a", "render_artifact", json!({ "title": "Coverage", "html": "<p>x</p>" }));
    projector.tool_running("call-a");
    finished(&mut projector, "call-a", "completed");
    let final_timeline = projector.finish("completed", None);
    let tools = tool_steps(&final_timeline);
    assert_eq!(tools.len(), 1);
    assert_eq!(text(tools[0], "status"), Some("completed"));
    assert_eq!(text(tools[0], "label"), Some("Render artifact"));
    assert_eq!(text(tools[0], "detail"), Some("Coverage"));
    // The raw HTML argument never crosses the timeline boundary.
    assert!(!serialized(&final_timeline).contains("<p>x</p>"));
}

/// ts: terminal tool steps ignore late repeated toolStarted calls
#[test]
fn terminal_tool_steps_ignore_late_repeated_toolstarted_calls() {
    let mut projector = projector("generation-1");
    started(&mut projector, "call-a", "read_file", json!({ "path": "README.md" }));
    finished(&mut projector, "call-a", "failed");
    started(&mut projector, "call-a", "read_file", json!({ "path": "secret-path" }));
    let final_timeline = projector.finish("completed", None);
    let tools = tool_steps(&final_timeline);
    assert_eq!(tools.len(), 1);
    assert_eq!(text(tools[0], "status"), Some("failed"));
    assert_eq!(text(tools[0], "target"), Some("README.md"));
}

/// ts: reasoning steps replay only from the current version
#[test]
fn reasoning_steps_replay_only_from_the_current_version() {
    let mut projector = GenerationTimelineProjector::new("generation-1", Box::new(|_| {}), fixed(100.0));
    projector.thinking_started();
    projector.thinking_ended();
    started(&mut projector, "call-a", "grep", json!({ "path": "src", "pattern": "export" }));
    finished(&mut projector, "call-a", "completed");
    let final_timeline = projector.finish("completed", None);
    let stored = reload(&final_timeline);
    assert_eq!(parse(&stored).as_ref(), Some(&final_timeline));
    // Version 1 predates reasoning steps, so one appearing there is untrusted data.
    assert_eq!(parse(&with(&stored, "version", Some(json!(1)))), None);
    assert_eq!(
        parse(&with_only_step(
            &final_timeline,
            1,
            &[("order", Some(json!(0))), ("detail", Some(json!("multi\nline")))]
        )),
        None
    );
}

fn content_offsets(projector: &mut GenerationTimelineProjector) -> Vec<f64> {
    steps(&projector.snapshot()).iter().map(|step| number(step, "contentOffset").unwrap()).collect()
}

/// ts: anchors activity to assistant text and groups parallel calls at one boundary
#[test]
fn anchors_activity_to_assistant_text_and_groups_parallel_calls_at_one_boundary() {
    let mut projector = projector("generation-1");
    projector.set_content_offset(7.0);
    started(&mut projector, "call-a", "read_file", json!({ "path": "a.ts" }));
    started(&mut projector, "call-b", "grep", json!({ "pattern": "export" }));
    projector.set_content_offset(15.0);
    projector.thinking_started();
    projector.thinking_ended();
    started(&mut projector, "call-c", "subagent", json!({}));
    assert_eq!(content_offsets(&mut projector), vec![7.0, 7.0, 15.0, 15.0]);
}

/// ts: terminal reconciliation and retry rewind keep future offsets monotonic
#[test]
fn terminal_reconciliation_and_retry_rewind_keep_future_offsets_monotonic() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 1.0));
    projector.set_content_offset(20.0);
    projector.thinking_started();
    projector.thinking_ended();
    projector.reconcile_content_offset(10.0, &JsString::from("0123456789"), &JsString::from("01234"), None);
    started(&mut projector, "after-terminal", "read_file", json!({}));
    projector.set_content_offset(30.0);
    started(&mut projector, "failed-attempt", "grep", json!({}));
    projector.rewind_content_offset(15.0);
    started(&mut projector, "retry", "edit_file", json!({}));
    assert_eq!(content_offsets(&mut projector), vec![15.0, 15.0, 15.0, 15.0]);
    assert!(!published.lock().unwrap().is_empty());
}

/// ts: terminal Pi block order reanchors tools after rewritten text
#[test]
fn terminal_pi_block_order_reanchors_tools_after_rewritten_text() {
    let mut projector = projector("generation-1");
    projector.set_content_offset(3.0);
    started(&mut projector, "call-a", "read_file", json!({}));
    projector.set_content_offset(6.0);
    projector.thinking_started();
    let anchors = ContentAnchors {
        step_start: 0,
        text_start: 0.0,
        thinking_offsets: vec![4.0],
        tool_offsets: vec![("call-a".into(), 1.0)],
    };
    projector.reconcile_content_offset(0.0, &JsString::from("abcXYZ"), &JsString::from("aXYZ"), Some(&anchors));
    assert_eq!(content_offsets(&mut projector), vec![1.0, 4.0]);
}

/// ts: version 1 timelines replay without pretending to have presentation offsets
#[test]
fn version_1_timelines_replay_without_pretending_to_have_presentation_offsets() {
    let legacy = json!({
        "version": 1, "generationId": "generation-1", "status": "completed", "startedAt": 100, "finishedAt": 200,
        "steps": [{
            "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "read_file",
            "label": "Read file", "status": "completed", "startedAt": 100, "updatedAt": 150, "finishedAt": 150,
            "target": "README.md"
        }]
    });
    let parsed = parse(&legacy).unwrap();
    assert_eq!(number(&parsed, "version"), Some(1.0));
    assert_eq!(steps(&parsed).len(), 1);
    assert_eq!(text(tool_steps(&parsed)[0], "target"), Some("README.md"));
}

/// ts: version 2 reasoning timelines replay without presentation offsets
#[test]
fn version_2_reasoning_timelines_replay_without_presentation_offsets() {
    let legacy = json!({
        "version": 2, "generationId": "generation-1", "status": "completed", "startedAt": 100, "finishedAt": 200,
        "steps": [{
            "id": "think-1", "order": 0, "kind": "thinking", "startedAt": 100, "updatedAt": 150, "finishedAt": 150,
            "durationMs": 50
        }]
    });
    let parsed = parse(&legacy).unwrap();
    assert_eq!(number(&parsed, "version"), Some(2.0));
    assert_eq!(steps(&parsed)[0].get("contentOffset"), None);
    let with_offsets =
        with_only_step(&legacy, 0, &[("reasoningStartOffset", Some(json!(0))), ("reasoningEndOffset", Some(json!(2)))]);
    assert_eq!(parse(&with_offsets), None);
}

/// ts: compaction is a renderer-safe bounded activity milestone
#[test]
fn compaction_is_a_renderer_safe_bounded_activity_milestone() {
    let now = Arc::new(Mutex::new(100.0));
    let clock = now.clone();
    let mut projector =
        GenerationTimelineProjector::new("generation-1", Box::new(|_| {}), Box::new(move || *clock.lock().unwrap()));
    let id = projector.compaction_started();
    *now.lock().unwrap() = 180.0;
    projector.compaction_finished(&id, "completed", None, false);
    let snapshot = projector.snapshot();
    let step = tool_steps(&snapshot)[0];
    assert_eq!(text(step, "toolName"), Some("compact_context"));
    assert_eq!(text(step, "label"), Some("Compact context"));
    assert_eq!(text(step, "status"), Some("completed"));
    assert_eq!(text(step, "detail"), None);
    assert_eq!(text(step, "target"), None);
}

/// ts: validates persisted timelines and rejects unsafe replay data
#[test]
fn validates_persisted_timelines_and_rejects_unsafe_replay_data() {
    let mut projector = GenerationTimelineProjector::new("generation-1", Box::new(|_| {}), fixed(100.0));
    started(&mut projector, "provider-call", "read_file", json!({ "path": "src/index.ts" }));
    finished(&mut projector, "provider-call", "completed");
    let final_timeline = projector.finish("completed", None);

    assert_eq!(parse(&reload(&final_timeline)).as_ref(), Some(&final_timeline));
    let editable = with_only_step(
        &final_timeline,
        0,
        &[
            ("toolName", Some(json!("edit_file"))),
            ("label", Some(json!("Edit file"))),
            ("lineChanges", Some(json!({ "additions": 7, "deletions": 2 }))),
        ],
    );
    assert_eq!(parse(&editable).as_ref(), Some(&editable));
    assert_eq!(
        parse(&with_only_step(&final_timeline, 0, &[("target", Some(json!("/Users/person/private.txt")))])),
        None
    );
    assert_eq!(parse(&with_only_step(&final_timeline, 0, &[("label", Some(json!("x".repeat(121))))])), None);
    assert_eq!(
        parse(&with_only_step(&editable, 0, &[("lineChanges", Some(json!({ "additions": -1, "deletions": 2 })))])),
        None
    );
    assert_eq!(parse(&with_only_step(&editable, 0, &[("status", Some(json!("failed")))])), None);
    let claim = json!({ "kind": "unverified_success", "stepIds": ["tool-1"] });
    let claimed = with(
        &with_only_step(&final_timeline, 0, &[("status", Some(json!("failed")))]),
        "claimCheck",
        Some(claim.clone()),
    );
    assert_eq!(parse(&claimed).and_then(|parsed| parsed.get("claimCheck").cloned()), Some(claim));
    let missing = json!({ "kind": "unverified_success", "stepIds": ["tool-404"] });
    assert_eq!(parse(&with(&final_timeline, "claimCheck", Some(missing))), None);
    assert_eq!(parse(&with_only_step(&final_timeline, 0, &[("contentOffset", Some(json!(-1)))])), None);
}

/// ts: streaming tool updates do not republish a timeline whose visible status is unchanged
#[test]
fn streaming_tool_updates_do_not_republish_a_timeline_whose_visible_status_is_unchanged() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 1.0));
    started(&mut projector, "call-a", "run_command", json!({ "description": "install deps" }));
    let after_start = published.lock().unwrap().len();
    projector.tool_running("call-a");
    let after_first_running = published.lock().unwrap().len();
    assert_eq!(after_first_running, after_start + 1);
    assert_eq!(text(tool_steps(&published.lock().unwrap()[after_first_running - 1])[0], "status"), Some("running"));

    for _ in 0..2_000 {
        projector.tool_running("call-a");
    }
    assert_eq!(published.lock().unwrap().len(), after_first_running);
    let bytes = serialized(&projector.snapshot()).len();
    assert!(bytes < 4_096, "one-line tool timeline exceeded 4096 bytes: {bytes}");

    finished(&mut projector, "call-a", "completed");
    let published = published.lock().unwrap();
    assert_eq!(published.len(), after_first_running + 1);
    assert_eq!(text(tool_steps(published.last().unwrap())[0], "status"), Some("completed"));
}

/// ts: history recall activity never projects queries or recalled excerpts
#[test]
fn history_recall_activity_never_projects_queries_or_recalled_excerpts() {
    assert_eq!(
        descriptor("vcc_recall", json!({ "query": "private query", "reference": "private-entry" })),
        json!({ "label": "Recall chat history" })
    );
}

/// ts: automatic compaction publishes bounded engine metrics without summary content
#[test]
fn automatic_compaction_publishes_bounded_engine_metrics_without_summary_content() {
    let mut projector = GenerationTimelineProjector::new("metrics", Box::new(|_| {}), fixed(100.0));
    let id = projector.compaction_started();
    // The compaction result's summary and retained tail never reach the projector: only the
    // bounded metrics do.
    let metrics = CompactionMetrics {
        engine: Some(CompactionEngine::Vcc),
        duration_ms: Some(400.0),
        tokens_before: 25_900.0,
        estimated_tokens_after: 6_758.0,
    };
    projector.compaction_finished(&id, "completed", Some(metrics), false);
    let snapshot = projector.snapshot();
    assert_eq!(text(tool_steps(&snapshot)[0], "detail"), Some("pi-vcc · 0.4s · ~25900 → 6758 tokens"));
    assert_eq!(parse(&reload(&snapshot)).as_ref(), Some(&snapshot));
    assert!(!serialized(&snapshot).contains("PRIVATE"));
}

/// ts: produced files require completed host mutation provenance and survive timeline replay
#[test]
fn produced_files_require_completed_host_mutation_provenance_and_survive_timeline_replay() {
    let file = json!({ "relativePath": "out/report.txt", "operation": "written", "bytes": 12 });
    let details = json!({ "kind": "file_line_changes", "version": 1, "additions": 1, "deletions": 0, "producedFile": file.clone() });
    let mut projector = projector("generation-1");
    for (id, tool, status) in
        [("good", "write_file", "completed"), ("mcp", "mcp_write", "completed"), ("failed", "write_file", "failed")]
    {
        started(&mut projector, id, tool, json!({ "path": "out/report.txt" }));
        projector.tool_finished(id, status, Some(&details), false);
    }
    let snapshot = projector.snapshot();
    let produced: Vec<Option<&Value>> = tool_steps(&snapshot).iter().map(|step| step.get("producedFile")).collect();
    assert_eq!(produced, vec![Some(&file), None, None]);
    assert_eq!(tool_steps(&parse(&snapshot).unwrap())[0].get("producedFile"), Some(&file));
    for relative_path in ["/Users/private.txt", "../secret", "out/../secret", "a\\b", "bad\nname", "a//b"] {
        let invalid = with_only_step(
            &snapshot,
            0,
            &[("producedFile", Some(with(&file, "relativePath", Some(json!(relative_path)))))],
        );
        // Keep the other steps: only the first step's file changes.
        let mut all = steps(&snapshot).clone();
        all[0] = steps(&invalid)[0].clone();
        assert_eq!(parse(&with(&snapshot, "steps", Some(Value::Array(all)))), None, "{relative_path}");
    }
}

/// Stand-ins for the composer crates' `parseAskUserQuestionRecap`, `parseWebExtractRecap` and
/// `checkBackWhen`, applying the rules these tests exercise.
struct FakeRecaps;

impl StepRecaps for FakeRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        let outcome = text(value, "outcome")?;
        let items = value.get("items")?.as_array()?;
        let valid = number(value, "version") == Some(1.0)
            && ["answered", "dismissed", "expired"].contains(&outcome)
            && !items.is_empty()
            && items.iter().all(|item| {
                let answers = item.get("answers").and_then(Value::as_array);
                text(item, "question").is_some()
                    && text(item, "header").is_some()
                    && answers.is_some_and(|answers| match text(item, "kind") {
                        Some("skipped") => answers.is_empty(),
                        _ => outcome == "answered" && !answers.is_empty(),
                    })
            });
        valid.then(|| value.clone())
    }

    fn extraction(&self, value: &Value) -> Option<Value> {
        let fields = value.get("fields")?.as_array()?;
        let valid = number(value, "version") == Some(1.0)
            && value.get("cut").and_then(Value::as_bool).is_some()
            && text(value, "host").is_some_and(|host| !host.is_empty())
            && !fields.is_empty()
            && fields.iter().all(|field| match text(field, "status") {
                Some("extracted" | "uncertain") => text(field, "name").is_some() && text(field, "sourceLine").is_some(),
                Some("null") => text(field, "name").is_some() && field.get("sourceLine").is_none(),
                _ => false,
            });
        valid.then(|| value.clone())
    }

    /// Same-day times in UTC, `at h:mm AM`.
    fn check_back_when(&self, fire_at: f64, _now: f64) -> Option<String> {
        let minutes = (fire_at / 60_000.0).floor() as i64 % (24 * 60);
        let (hour, minute) = (minutes / 60, minutes % 60);
        let suffix = if hour < 12 { "AM" } else { "PM" };
        let twelve = if hour % 12 == 0 { 12 } else { hour % 12 };
        Some(format!("at {twelve}:{minute:02} {suffix}"))
    }
}

fn recap_projector(id: &str, now: Now) -> GenerationTimelineProjector {
    let mut projector = GenerationTimelineProjector::new(id, Box::new(|_| {}), now);
    projector.set_recaps(Box::new(FakeRecaps));
    projector
}

fn parse_with_recaps(value: &Value) -> Option<Value> {
    parse_generation_timeline_value(value, None, None, &FakeRecaps)
}

/// `structuredClone(timeline)` with `steps[index][key] = value`.
fn set_step_key(timeline: &Value, index: usize, key: &str, value: Option<Value>) -> Value {
    let mut all = steps(timeline).clone();
    all[index] = with(&all[index], key, value);
    with(timeline, "steps", Some(Value::Array(all)))
}

/// ts: an answered questionnaire keeps its recap through timeline replay, and only there
#[test]
fn an_answered_questionnaire_keeps_its_recap_through_timeline_replay_and_only_there() {
    let recap = json!({
        "version": 1,
        "outcome": "answered",
        "items": [{ "question": "Which database?", "header": "Database", "kind": "option", "answers": ["Postgres"] }]
    });
    let mut projector = recap_projector("generation-1", ticking(0.0, 1.0));
    let forged = with(&recap, "outcome", Some(json!("dismissed")));
    for (id, tool, status, details) in [
        ("asked", "ask_user_question", "completed", &recap),
        ("other", "read_file", "completed", &recap),
        ("failed", "ask_user_question", "failed", &recap),
        ("forged", "ask_user_question", "completed", &forged),
    ] {
        started(&mut projector, id, tool, json!({}));
        projector.tool_finished(id, status, Some(details), false);
    }
    let snapshot = projector.finish("completed", None);
    let recaps: Vec<Option<&Value>> = tool_steps(&snapshot).iter().map(|step| step.get("questionnaire")).collect();
    assert_eq!(recaps, vec![Some(&recap), None, None, None]);
    assert_eq!(parse_with_recaps(&reload(&snapshot)).as_ref(), Some(&snapshot));

    // One malformed recap rejects the stored timeline rather than rendering it.
    let mut emptied = recap.clone();
    emptied.as_object_mut().unwrap().insert(
        "items",
        json!([{ "question": "Which database?", "header": "Database", "kind": "option", "answers": [] }]),
    );
    assert_eq!(parse_with_recaps(&set_step_key(&snapshot, 0, "questionnaire", Some(emptied))), None);
    assert_eq!(parse_with_recaps(&set_step_key(&snapshot, 1, "questionnaire", Some(recap))), None);
}

/// ts: a web page step shows only the host, and an extract recap survives replay
#[test]
fn a_web_page_step_shows_only_the_host_and_an_extract_recap_survives_replay() {
    let recap = json!({
        "version": 1,
        "host": "acme.example",
        "cut": false,
        "fields": [{ "name": "price", "status": "extracted", "value": "20", "confidence": 0.97, "sourceLine": "Pro is $20 per month." }]
    });
    let mut projector = recap_projector("generation-1", ticking(0.0, 1.0));
    let null = Value::Null;
    for (id, tool, status, details, url) in [
        ("read", "web_fetch", "completed", &recap, Some("https://acme.example/pricing?token=secret")),
        ("bare", "web_fetch", "completed", &null, Some("acme.example/docs")),
        ("other", "read_file", "completed", &recap, None),
        ("failed", "web_fetch", "failed", &recap, Some("https://acme.example")),
    ] {
        started(&mut projector, id, tool, url.map_or_else(|| json!({}), |url| json!({ "url": url })));
        projector.tool_finished(id, status, Some(details), false);
    }
    let snapshot = projector.finish("completed", None);
    let tools = tool_steps(&snapshot);
    let details: Vec<Option<&str>> = tools.iter().map(|step| text(step, "detail")).collect();
    assert_eq!(details, vec![Some("acme.example"), Some("acme.example"), None, Some("acme.example")]);
    let bytes = serialized(&snapshot);
    assert!(!bytes.contains("token") && !bytes.contains("secret") && !bytes.contains("pricing"));
    let extractions: Vec<Option<&Value>> = tools.iter().map(|step| step.get("extraction")).collect();
    assert_eq!(extractions, vec![Some(&recap), None, None, None]);
    assert_eq!(parse_with_recaps(&reload(&snapshot)).as_ref(), Some(&snapshot));

    let mut field = recap.get("fields").and_then(Value::as_array).unwrap()[0].clone();
    field.as_object_mut().unwrap().remove("sourceLine");
    let tampered = with(&recap, "fields", Some(json!([field])));
    assert_eq!(parse_with_recaps(&set_step_key(&snapshot, 0, "extraction", Some(tampered))), None);
    assert_eq!(parse_with_recaps(&set_step_key(&snapshot, 2, "extraction", Some(recap))), None);
}

/// ts: a recording stop step carries only the video's id, type, length and size, and survives replay
#[test]
fn a_recording_stop_step_carries_only_the_video_s_id_type_length_and_size_and_survives_replay() {
    let recording = json!({
        "id": "recording-0f1e2d3c-4b5a-4678-9abc-def012345678",
        "mimeType": "video/mp4",
        "durationMs": 12_400,
        "sizeBytes": 1_048_576
    });
    let mut projector = projector("generation-1");
    let cases = [
        // What the browser tool returns: the path and tab stay in the model's text, not the step.
        ("stop", "browser_recording_stop", "completed", json!({ "recording": recording.clone() })),
        (
            "path",
            "browser_recording_stop",
            "completed",
            json!({ "recording": with(&recording, "path", Some(json!("/Users/me/Library/rec.mp4"))) }),
        ),
        (
            "gif",
            "browser_recording_stop",
            "completed",
            json!({ "recording": with(&recording, "mimeType", Some(json!("image/gif"))) }),
        ),
        ("other", "browser_snapshot", "completed", json!({ "recording": recording.clone() })),
        ("failed", "browser_recording_stop", "failed", json!({ "recording": recording.clone() })),
    ];
    for (id, tool, status, details) in &cases {
        started(&mut projector, id, tool, json!({}));
        projector.tool_finished(id, status, Some(details), false);
    }
    let snapshot = projector.finish("completed", None);
    let recordings: Vec<Option<&Value>> = tool_steps(&snapshot).iter().map(|step| step.get("recording")).collect();
    assert_eq!(recordings, vec![Some(&recording), None, None, None, None]);
    let bytes = serialized(&snapshot);
    assert!(!bytes.contains("Users") && !bytes.contains("rec.mp4"));
    assert_eq!(parse(&reload(&snapshot)).as_ref(), Some(&snapshot));

    let tampered = with(&recording, "id", Some(json!("../../etc/passwd")));
    assert_eq!(parse(&set_step_key(&snapshot, 0, "recording", Some(tampered))), None);
    assert_eq!(parse(&set_step_key(&snapshot, 3, "recording", Some(recording))), None);
}

/// ts: form fill activity persists counts without source or field values
#[test]
fn form_fill_activity_persists_counts_without_source_or_field_values() {
    let mut projector = projector("generation-1");
    started(
        &mut projector,
        "call-a",
        "form_fill",
        json!({ "attachment_id": "private-document", "pid": 42, "window_id": 7 }),
    );
    let details = json!({
        "filled": 1, "notAttempted": 1, "stoppedEarly": true, "sourceDocument": "private-document",
        "rows": [{ "label": "Secret field", "value": "secret-value" }]
    });
    projector.tool_finished("call-a", "completed", Some(&details), false);
    let timeline = projector.finish("completed", None);
    assert_eq!(text(tool_steps(&timeline)[0], "detail"), Some("1 filled · 1 not attempted · stopped early"));
    let bytes = serialized(&timeline);
    assert!(!bytes.contains("private-document") && !bytes.contains("Secret field") && !bytes.contains("secret-value"));
}

fn is_tool(step: &Value) -> bool {
    text(step, "kind") == Some("tool")
}

/// ts: a long run's saved timeline stays readable past the step limit
#[test]
fn a_long_run_s_saved_timeline_stays_readable_past_the_step_limit() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 100.0));
    let mut reasoning = String::new();
    let think = |projector: &mut GenerationTimelineProjector, reasoning: &mut String| {
        projector.thinking_started();
        let start = reasoning.len();
        reasoning.push_str(&format!("thought {start}. "));
        projector.reasoning_delta(start as f64, reasoning.len() as f64);
        projector.thinking_ended();
    };
    think(&mut projector, &mut reasoning);
    started(&mut projector, "edit", "edit_file", json!({ "path": "src/app.ts" }));
    projector.tool_finished(
        "edit",
        "completed",
        Some(&json!({ "kind": "file_line_changes", "version": 1, "additions": 4, "deletions": 1 })),
        false,
    );
    think(&mut projector, &mut reasoning);
    started(&mut projector, "image", "display_image", json!({ "path": "previews/page.png" }));
    finished(&mut projector, "image", "completed");
    think(&mut projector, &mut reasoning);
    started(&mut projector, "broken", "run_command", json!({ "description": "Run the tests" }));
    finished(&mut projector, "broken", "failed");
    for round in 0..150 {
        think(&mut projector, &mut reasoning);
        started(
            &mut projector,
            &format!("read-{round}"),
            "read_file",
            json!({ "path": format!("src/file-{round}.ts") }),
        );
        finished(&mut projector, &format!("read-{round}"), "completed");
    }
    think(&mut projector, &mut reasoning);
    started(&mut projector, "last", "grep", json!({ "pattern": "TODO" }));

    {
        let published = published.lock().unwrap();
        assert!(published.iter().all(|snapshot| steps(snapshot).len() <= 200));
        let newest = steps(published.last().unwrap()).last().unwrap();
        assert!(is_tool(newest));
        assert_eq!(text(newest, "status"), Some("pending"));
    }

    let final_timeline = projector.finish("completed", None);
    // 306 steps were recorded; the reader that used to drop the whole timeline now accepts it.
    assert!(steps(&final_timeline).len() <= 200);
    assert_eq!(
        parse_generation_timeline_value(&final_timeline, Some(0.0), Some(reasoning.len() as f64), &NoRecaps).as_ref(),
        Some(&final_timeline)
    );
    // Every thought is still shown, in order, and keeps its time.
    let rows = rows("", &final_timeline, &reasoning).unwrap();
    let shown: String = rows
        .iter()
        .filter_map(|row| match row {
            PresentationRow::Reasoning { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, reasoning);
    let thinking_ms: f64 = steps(&final_timeline)
        .iter()
        .filter(|step| !is_tool(step))
        .map(|step| number(step, "durationMs").unwrap_or(0.0))
        .sum();
    assert_eq!(thinking_ms, 154.0 * 100.0);
    // Steps that carry something are kept: the edit's line counts, the image's anchor, the failure.
    let kept = tool_steps(&final_timeline);
    let edit = kept.iter().find(|step| text(step, "toolName") == Some("edit_file")).unwrap();
    assert_eq!(edit.get("lineChanges"), Some(&json!({ "additions": 4, "deletions": 1 })));
    assert!(kept.iter().any(|step| text(step, "toolName") == Some("display_image")));
    assert!(kept.iter().any(|step| text(step, "status") == Some("failed")));
    // Thoughts stay where they happened: none sits above a call that started before it ended.
    let all = steps(&final_timeline);
    for (index, step) in all.iter().enumerate() {
        if let Some(next) = all.get(index + 1)
            && !is_tool(step)
        {
            assert!(
                number(step, "finishedAt").unwrap_or(0.0) <= number(next, "startedAt").unwrap(),
                "{:?}",
                text(step, "id")
            );
        }
    }
    // The oldest plain reads made the room; the reads still listed are the newest ones.
    let reads: Vec<&str> = kept
        .iter()
        .filter(|step| text(step, "toolName") == Some("read_file"))
        .map(|step| text(step, "target").unwrap())
        .collect();
    assert!(reads.len() < 150);
    let expected: Vec<String> =
        (0..reads.len()).map(|index| format!("src/file-{}.ts", 150 - reads.len() + index)).collect();
    assert_eq!(reads, expected);
}

/// ts: a run of more tool calls than the step limit drops the oldest plain reads first
#[test]
fn a_run_of_more_tool_calls_than_the_step_limit_drops_the_oldest_plain_reads_first() {
    let mut projector = projector("generation-1");
    started(&mut projector, "edit", "edit_file", json!({ "path": "src/app.ts" }));
    projector.tool_finished(
        "edit",
        "completed",
        Some(&json!({ "kind": "file_line_changes", "version": 1, "additions": 4, "deletions": 1 })),
        false,
    );
    started(&mut projector, "image", "display_image", json!({ "path": "previews/page.png" }));
    finished(&mut projector, "image", "completed");
    started(&mut projector, "broken", "run_command", json!({ "description": "Run the tests" }));
    finished(&mut projector, "broken", "failed");
    for round in 0..250 {
        started(
            &mut projector,
            &format!("read-{round}"),
            "read_file",
            json!({ "path": format!("src/file-{round}.ts") }),
        );
        finished(&mut projector, &format!("read-{round}"), "completed");
    }
    let final_timeline = projector.finish("completed", None);
    assert_eq!(steps(&final_timeline).len(), 200);
    assert_eq!(parse(&final_timeline).as_ref(), Some(&final_timeline));
    let kept = tool_steps(&final_timeline);
    let first: Vec<&str> = kept[..3].iter().map(|step| text(step, "toolName").unwrap()).collect();
    assert_eq!(first, vec!["edit_file", "display_image", "run_command"]);
    assert_eq!(text(kept[2], "status"), Some("failed"));
    // The newest 197 reads remain; the 53 oldest went.
    assert_eq!(text(kept[3], "target"), Some("src/file-53.ts"));
    assert_eq!(text(kept[kept.len() - 1], "target"), Some("src/file-249.ts"));
    // Public call ids still name the original calls, so anything placed after them stays put.
    assert_eq!(text(kept[1], "toolCallId"), Some("call-2"));
}

/// ts: a step folded out of a long run never comes back while the run goes on
#[test]
fn a_step_folded_out_of_a_long_run_never_comes_back_while_the_run_goes_on() {
    let (mut projector, published) = recorded("generation-1", ticking(0.0, 1.0));
    started(&mut projector, "slow", "read_file", json!({ "path": "src/slow.ts" }));
    projector.tool_running("slow");
    started(&mut projector, "write", "write_file", json!({ "path": "notes.md" }));
    finished(&mut projector, "write", "completed");
    for round in 0..199 {
        started(
            &mut projector,
            &format!("edit-{round}"),
            "edit_file",
            json!({ "path": format!("src/file-{round}.ts") }),
        );
        finished(&mut projector, &format!("edit-{round}"), "completed");
    }
    // The slow read settles after the limit was reached, becoming the cheapest step to fold.
    finished(&mut projector, "slow", "completed");
    projector.finish("completed", None);

    let mut seen: HashSet<String> = HashSet::new();
    let mut gone: HashSet<String> = HashSet::new();
    for snapshot in published.lock().unwrap().iter() {
        assert!(steps(snapshot).len() <= 200);
        let ids: HashSet<String> = steps(snapshot).iter().map(|step| text(step, "id").unwrap().to_owned()).collect();
        for id in &gone {
            assert!(!ids.contains(id), "{id} came back");
        }
        for id in &seen {
            if !ids.contains(id) {
                gone.insert(id.clone());
            }
        }
        seen.extend(ids);
    }
    assert!(!gone.is_empty());
}

/// The key of the activity row holding the tool call `call_id`.
fn activity_row_key(timeline: &Value, call_id: &str) -> Option<String> {
    rows("", timeline, "")?.into_iter().find_map(|row| match row {
        PresentationRow::Activity { key, steps, .. }
            if steps.iter().any(|step| matches!(step, AgentStep::Tool(tool) if tool.tool_call_id == call_id)) =>
        {
            Some(key)
        }
        _ => None,
    })
}

/// ts: folding keeps a later image row's first step after an earlier media boundary
#[test]
fn folding_keeps_a_later_image_row_s_first_step_after_an_earlier_media_boundary() {
    let mut projector = projector("generation-images");
    for (id, name) in [("first-image", "display_image"), ("lead", "read_file"), ("second-image", "share_image")] {
        started(&mut projector, id, name, json!({}));
        finished(&mut projector, id, "completed");
    }
    let before = activity_row_key(&projector.snapshot(), "call-3").unwrap();
    for index in 0..210 {
        started(&mut projector, &format!("read-{index}"), "read_file", json!({ "path": format!("file-{index}.ts") }));
        finished(&mut projector, &format!("read-{index}"), "completed");
    }
    let final_timeline = projector.finish("completed", None);
    assert_eq!(steps(&final_timeline).len(), 200);
    assert_eq!(
        activity_row_key(&final_timeline, "call-3"),
        Some(before),
        "folding must not remount the later image's activity row"
    );
}

/// ts: careful folding keeps a closing media boundary ahead of a retained image row
#[test]
fn careful_folding_keeps_a_closing_media_boundary_ahead_of_a_retained_image_row() {
    let mut projector = projector("generation-images");
    for (id, name) in [
        ("lead-one", "read_file"),
        ("first-image", "display_image"),
        ("lead-two", "read_file"),
        ("second-image", "share_image"),
    ] {
        started(&mut projector, id, name, json!({}));
        finished(&mut projector, id, "completed");
    }
    let before = activity_row_key(&projector.snapshot(), "call-4").unwrap();
    // Failed plain calls rank after media calls, but they can make room without
    // merging rows. A closing image call must not be chosen merely by rank.
    for index in 0..210 {
        started(&mut projector, &format!("failed-{index}"), "run_command", json!({}));
        finished(&mut projector, &format!("failed-{index}"), "failed");
    }
    let final_timeline = projector.finish("completed", None);
    assert_eq!(steps(&final_timeline).len(), 200);
    assert_eq!(activity_row_key(&final_timeline, "call-4"), Some(before));
    assert!(
        tool_steps(&final_timeline).iter().any(|step| text(step, "toolCallId") == Some("call-2")),
        "the preceding boundary stays while less disruptive folds exist"
    );
}

/// ts: folding a long run never moves its reply text or an image's row
#[test]
fn folding_a_long_run_never_moves_its_reply_text_or_an_image_s_row() {
    let mut projector = projector("generation-1");
    let mut content = String::new();
    let say = |projector: &mut GenerationTimelineProjector, content: &mut String, text: &str| {
        content.push_str(text);
        projector.set_content_offset(content.len() as f64);
    };
    // A lone read between two paragraphs, then a row that opens with a read and shows a visual.
    started(&mut projector, "between", "read_file", json!({ "path": "src/between.ts" }));
    finished(&mut projector, "between", "completed");
    say(&mut projector, &mut content, "First paragraph. ");
    started(&mut projector, "lead", "read_file", json!({ "path": "src/lead.ts" }));
    finished(&mut projector, "lead", "completed");
    started(&mut projector, "visual", "render_ui", json!({ "title": "Chart" }));
    finished(&mut projector, "visual", "completed");
    say(&mut projector, &mut content, "Second paragraph. ");
    for round in 0..260 {
        started(
            &mut projector,
            &format!("read-{round}"),
            "read_file",
            json!({ "path": format!("src/file-{round}.ts") }),
        );
        finished(&mut projector, &format!("read-{round}"), "completed");
    }
    let full = projector.finish("completed", None);
    assert_eq!(steps(&full).len(), 200);

    let rows = rows(&content, &full, "").unwrap();
    let texts: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            PresentationRow::Text { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["First paragraph. ", "Second paragraph. "]);
    let visual_row = rows
        .iter()
        .find_map(|row| match row {
            PresentationRow::Activity { steps, .. }
                if steps.iter().any(|step| matches!(step, AgentStep::Tool(tool) if tool.tool_name == "render_ui")) =>
            {
                Some(steps)
            }
            _ => None,
        })
        .unwrap();
    let AgentStep::Tool(first) = &visual_row[0] else { panic!("the row opens with a tool step") };
    assert_eq!(first.target.as_ref().map(|target| target.as_str()), Some("src/lead.ts"));
}

/// ts: a run that writes a line before every call still keeps a timeline past the step limit
#[test]
fn a_run_that_writes_a_line_before_every_call_still_keeps_a_timeline_past_the_step_limit() {
    let mut projector = projector("generation-1");
    let mut content = String::new();
    for round in 0..230 {
        content.push_str(&format!("Now reading file {round}. "));
        projector.set_content_offset(content.len() as f64);
        started(
            &mut projector,
            &format!("read-{round}"),
            "read_file",
            json!({ "path": format!("src/file-{round}.ts") }),
        );
        finished(&mut projector, &format!("read-{round}"), "completed");
    }
    let final_timeline = projector.finish("completed", None);
    assert_eq!(steps(&final_timeline).len(), 200);
    assert_eq!(
        parse_generation_timeline_value(&final_timeline, Some(content.len() as f64), None, &NoRecaps).as_ref(),
        Some(&final_timeline)
    );
    // The reply's words all survive; only where some calls sat between them is lost.
    let shown: String = rows(&content, &final_timeline, "")
        .unwrap()
        .iter()
        .filter_map(|row| match row {
            PresentationRow::Text { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, content);
    assert_eq!(text(tool_steps(&final_timeline)[0], "target"), Some("src/file-30.ts"));
}

/// `Date.UTC(2026, 10, 22, 14, 50)`.
const NOV_22_14_50: f64 = 1_795_359_000_000.0;
/// `Date.UTC(2026, 10, 22, 15, 10)`.
const NOV_22_15_10: f64 = 1_795_360_200_000.0;

/// ts: a started-chats row names the action and how many chats, never a task or message
#[test]
fn a_started_chats_row_names_the_action_and_how_many_chats_never_a_task_or_message() {
    let mut projector =
        GenerationTimelineProjector::new("generation-child-chats", Box::new(|_| {}), fixed(NOV_22_14_50));
    started(
        &mut projector,
        "start",
        "child_chats",
        json!({
            "action": "start",
            "chats": [
                { "title": "Docs", "task": "private task about the release" },
                { "title": "Tests", "task": "another private task" }
            ]
        }),
    );
    started(
        &mut projector,
        "send",
        "child_chats",
        json!({ "action": "send", "chat_id": "c1", "text": "private follow-up" }),
    );
    started(&mut projector, "wait", "child_chats", json!({ "action": "wait", "chat_ids": ["c1"] }));
    started(&mut projector, "result", "submit_result", json!({ "result": { "summary": "private result" } }));
    let snapshot = projector.snapshot();
    let tools = tool_steps(&snapshot);
    assert_eq!(text(tools[3], "label"), Some("Submit result"));
    assert_eq!(text(tools[0], "label"), Some("Start chats"));
    assert_eq!(text(tools[0], "detail"), Some("2 chats"));
    assert_eq!(text(tools[1], "label"), Some("Send to a started chat"));
    assert_eq!(text(tools[2], "label"), Some("Wait for started chats"));
    assert!(!serialized(&snapshot).contains("private"));
}

/// ts: a check-back row names its time once set, and never the note
#[test]
fn a_check_back_row_names_its_time_once_set_and_never_the_note() {
    let mut projector = recap_projector("generation-check-back", fixed(NOV_22_14_50));
    started(
        &mut projector,
        "set",
        "check_back",
        json!({ "action": "set", "in_minutes": 20, "note": "private note about the deploy" }),
    );
    started(&mut projector, "list", "check_back", json!({ "action": "list" }));
    projector.tool_finished("set", "completed", Some(&json!({ "checkBack": { "fireAt": NOV_22_15_10 } })), false);
    projector.tool_finished("list", "completed", Some(&json!({})), false);
    let snapshot = projector.snapshot();
    let tools = tool_steps(&snapshot);
    let step = |value: &Value| -> AgentStep { aiden_json::from_value_ref(value).unwrap() };
    let detail = text(tools[0], "detail").unwrap();
    assert_eq!(activity_line_text(&step(tools[0]), false), format!("Will check back {detail}"));
    let (prefix, time) = detail.rsplit_once(' ').map_or(("", ""), |(rest, suffix)| (rest, suffix));
    assert!(["AM", "PM"].contains(&time), "{detail}");
    assert!(prefix.starts_with("at ") || prefix.starts_with("tomorrow at "), "{detail}");
    assert_eq!(activity_line_text(&step(tools[1]), false), "List check-backs");
    assert!(!serialized(&snapshot).contains("private note"));
}
