//! port-of: tests/e2e/subagent-workflows.spec.ts

mod startup_resume;
mod usage;

use std::path::Path;

use aiden_desktop::subagents_ui::ENVIRONMENT_SUBAGENTS_PANEL_KEY;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn snap(app: &mut AppHarness, name: &str) {
    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        app.h.advance(400.0);
        app.pump();
        std::fs::create_dir_all(&dir).unwrap();
        drop(app.h.snap_to(Path::new(&dir).join(name)));
    }
}

/// Text drawn inside the element keyed `key` (`toHaveText` / `toContainText`).
fn texts_within(app: &AppHarness, key: &str) -> String {
    let Some(node) = app.h.by_key(key) else { return String::new() };
    let [nx, ny, nw, nh] = node.info.rect;
    app.h
        .elements()
        .into_iter()
        .filter(|e| {
            let [x, y, w, h] = e.rect;
            !e.inert && x >= nx - 0.5 && y >= ny - 0.5 && x + w <= nx + nw + 0.5 && y + h <= ny + nh + 0.5
        })
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Launches the app and runs the two-lane pipeline whose API lane blocks at review (the
/// workflow ends `partial`); returns once the parent turn settles.
fn run_blocked_pipeline() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();

    // Lane A stage 0 (reviewer): returns structured verdict "blocked" via submit_result -> blocks Lane A & skips stage 1 ("fix").
    let _api_review = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "WF_E2E_API_REVIEW".to_owned(),
            calls: vec![ScriptedCall {
                name: "submit_result".to_owned(),
                arguments: object(aiden_json::json!({
                    "result": {
                        "verdict": "blocked",
                        "summary": "Missing input validation on API route"
                    }
                })),
            }],
            final_text: "Blocked: missing input validation on API route.".to_owned(),
        })
        .expect("enqueue API review");

    // Lane B stage 0 (scout) -> stage 1 (planner): completes sequentially in-process with zero parent LLM turns.
    let lane_b_stage_0 = app.provider.enqueue_streamed_reply("WF_E2E_UI_SCOUT").expect("enqueue UI scout");
    lane_b_stage_0.push("UI scout findings: header tokens match design guide.");
    lane_b_stage_0.finish(false);

    let lane_b_stage_1 = app.provider.enqueue_streamed_reply("WF_E2E_UI_PLAN").expect("enqueue UI plan");
    lane_b_stage_1.push("UI plan: no layout changes needed.");
    lane_b_stage_1.finish(false);

    let prompt = "Workflow E2E: run a two-lane declarative pipeline.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "action": "run_pipeline",
                    "pipeline": {
                        "label": "E2E Release Pipeline",
                        "concurrency": 2,
                        "failFast": false,
                        "lanes": [
                            {
                                "laneId": "lane-api",
                                "label": "API Lane",
                                "stages": [
                                    {
                                        "key": "review",
                                        "role": "reviewer",
                                        "label": "Review API",
                                        "task": "WF_E2E_API_REVIEW",
                                        "outputSchema": {
                                            "type": "object",
                                            "additionalProperties": false,
                                            "required": ["verdict", "summary"],
                                            "properties": {
                                                "verdict": { "type": "string" },
                                                "summary": { "type": "string" }
                                            }
                                        },
                                        "blockOnVerdicts": ["blocked"]
                                    },
                                    {
                                        "key": "fix",
                                        "role": "scout",
                                        "label": "Follow-up API",
                                        "task": "WF_E2E_API_FIX_MUST_NOT_RUN",
                                        "handoff": "previous_summary"
                                    }
                                ]
                            },
                            {
                                "laneId": "lane-ui",
                                "label": "UI Lane",
                                "stages": [
                                    {
                                        "key": "scout",
                                        "role": "scout",
                                        "label": "Audit UI",
                                        "task": "WF_E2E_UI_SCOUT"
                                    },
                                    {
                                        "key": "plan",
                                        "role": "planner",
                                        "label": "Plan UI",
                                        "task": "WF_E2E_UI_PLAN",
                                        "handoff": "previous_summary"
                                    }
                                ]
                            }
                        ]
                    }
                })),
            }],
            final_text: "Pipeline settled: UI lane completed while API lane blocked at review.".to_owned(),
        })
        .expect("enqueue workflow scenario");

    app.send_with_button(prompt);
    app.wait_until("pipeline settled reply visible", |a| {
        a.has_text_containing("Pipeline settled: UI lane completed while API lane blocked at review.")
    });
    assert!(scenario.state().error.is_none());
    app
}

/// Clicks the first transcript chip row once Playwright would: its box as drawn holds still
/// across frames and a click at its centre reaches it. The workflow card's rows arrive with the
/// run's snapshots and grow the reply open; until the row is revealed, its laid-out box is final
/// but only part of it is drawn, so a click at its centre lands on the conversation behind it.
fn click_first_chip_row(app: &mut AppHarness) {
    let first_row =
        |a: &AppHarness| a.all("button").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with("Open ")));
    let last = std::cell::Cell::new(None);
    app.wait_until("subagent chip row stable and receiving clicks", |a| {
        let now = first_row(a).filter(|n| a.hittable(n)).map(|n| n.info.visible);
        now.is_some() && last.replace(now) == now
    });
    let row = first_row(app).expect("subagent chip row button");
    app.h.click_node(&row);
}

/// ts: declarative multi-stage lane pipeline isolates blocked lane, skips downstream stage, completes sibling lane, and groups WorkflowNode -> LaneNode -> StageNode in Subagents tray
#[test]
fn declarative_multi_stage_lane_pipeline_isolates_blocked_lane_skips_downstream_stage_completes_sibling_lane() {
    let mut app = run_blocked_pipeline();

    let asked_as_user = |a: &AppHarness, task: &str| -> bool {
        a.provider.requests().into_iter().any(|req| {
            req.body.get("messages").and_then(Value::as_array).is_some_and(|msgs| {
                msgs.iter().any(|m| {
                    m.get("role").and_then(Value::as_str) == Some("user")
                        && aiden_json::to_string(m.get("content").unwrap_or(&Value::Null)).contains(task)
                })
            })
        })
    };
    assert!(asked_as_user(&app, "WF_E2E_UI_PLAN"), "UI Lane stage 1 must run");
    assert!(!asked_as_user(&app, "WF_E2E_API_FIX_MUST_NOT_RUN"), "blocked lane downstream stage must never run");

    // Open Environment Subagents panel from a transcript chip row and inspect WorkflowNode -> LaneNode -> StageNode.
    click_first_chip_row(&mut app);
    app.pump();

    app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
    if app.button("Back to subagents").is_some() {
        app.click_button("Back to subagents");
        app.pump();
    }

    assert!(app.has_text_containing("E2E Release Pipeline"));
    assert!(app.h.by_key("subagent-workflow-lane-lane-api").is_some());
    assert!(app.h.by_key("subagent-workflow-stepper-lane-api-1/2").is_some());
    assert_eq!(texts_within(&app, "subagent-workflow-pill-lane-api"), "Blocked");
    assert!(texts_within(&app, "subagent-workflow-stage-fix").contains("Skipped"));

    assert!(app.h.by_key("subagent-workflow-lane-lane-ui").is_some());
    assert!(app.h.by_key("subagent-workflow-stepper-lane-ui-2/2").is_some());
    assert_eq!(texts_within(&app, "subagent-workflow-pill-lane-ui"), "Done");
    snap(&mut app, "subagent-workflow-panel.png");
}

/// The panel's Resume (`environment-panel.tsx` `onResumeWorkflow` → main's
/// `installWorkflowResumeHandler`): reopened later, a partial workflow's saved stage carries
/// `canResumeWorkflow` from the run store, the Subagents panel offers Resume, and pressing it hands
/// the workflow to a chat turn told to call `resume_workflow`.
/// Rust-only: the React E2E suite has no panel Resume case.
#[test]
fn panel_resume_hands_a_partial_workflow_to_a_resume_turn() {
    let app = run_blocked_pipeline();
    let mut app = app.relaunch();
    let open_row =
        |a: &AppHarness| a.all("button").into_iter().find(|n| n.name().is_some_and(|name| name.starts_with("Open ")));
    if open_row(&app).is_none() {
        app.wait_until("saved chat listed", |a| a.button("Deterministic E2E response received").is_some());
        app.click_button("Deterministic E2E response received");
    }
    click_first_chip_row(&mut app);
    app.pump();
    app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
    if app.button("Back to subagents").is_some() {
        app.click_button("Back to subagents");
        app.pump();
    }
    app.wait_until("Resume offered for the partial workflow", |a| {
        a.button("Resume workflow E2E Release Pipeline").is_some()
    });
    let asked_before = app.provider.requests().len();
    app.click_button("Resume workflow E2E Release Pipeline");
    app.wait_until("resume turn asks the model to resume the workflow", |a| {
        a.provider.requests().into_iter().skip(asked_before).any(|req| {
            aiden_json::to_string(req.body.get("messages").unwrap_or(&Value::Null)).contains("resume_workflow")
        })
    });
}
