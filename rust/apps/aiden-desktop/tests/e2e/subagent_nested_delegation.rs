//! TS `subagent-nesting-core.test.ts` + `subagent-foreground-persistence-v2.test.ts` through the
//! app: a foreground helper granted `delegate` gets the nested `subagent` tool (llm-client
//! `subagentDelegationEnabled`, child runner `executeNested`), and its depth-2 batch runs through
//! the generation's supervisor (`executeNestedBatch` -> `lease.runDescendants`) under a grant the
//! foreground persistence mints from the exact live parent. Delegation past the TS limits is
//! refused to the helper as its tool error: a depth-2 request cannot carry `delegate`, a nested request
//! never widens its parent's ceiling, and descendants spend the generation's launch budget.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn user_text(request: &aiden_fake_provider::CapturedRequest) -> Option<String> {
    let messages = request.body.as_object()?.get("messages")?.as_array()?.clone();
    Some(
        messages
            .iter()
            .filter(|m| m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user"))
            .map(aiden_json::to_string)
            .collect(),
    )
}

/// The tool names offered on the first model request whose user turn carries `marker`.
fn offered_tools(app: &AppHarness, marker: &str) -> Option<Vec<String>> {
    app.provider.requests().into_iter().find_map(|request| {
        if !user_text(&request)?.contains(marker) {
            return None;
        }
        let tools = request.body.as_object()?.get("tools")?.as_array()?.clone();
        Some(
            tools
                .iter()
                .filter_map(|tool| {
                    let function = tool.as_object()?.get("function")?.as_object()?;
                    function.get("name")?.as_str().map(str::to_owned)
                })
                .collect(),
        )
    })
}

/// Whether any model request ran a child whose user turn carries `marker`.
fn child_ran(app: &AppHarness, marker: &str) -> bool {
    app.provider.requests().iter().any(|request| user_text(request).is_some_and(|text| text.contains(marker)))
}

/// Every persisted V2 grant (`authority` objects carrying `providerFingerprint`) under `dir`.
fn persisted_authorities(dir: &std::path::Path) -> Vec<Object> {
    fn collect(value: &Value, out: &mut Vec<Object>) {
        match value {
            Value::Object(obj) => {
                if obj.contains_key("providerFingerprint") && obj.contains_key("grantId") {
                    out.push(obj.clone());
                }
                for (_, v) in obj.iter() {
                    collect(v, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else if let Ok(text) = std::fs::read_to_string(&path)
            && text.contains("providerFingerprint")
        {
            for line in std::iter::once(text.as_str()).chain(text.lines()) {
                if let Ok(value) = aiden_json::parse(line) {
                    collect(&value, &mut out);
                }
            }
        }
    }
    out
}

fn launch() -> AppHarness {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    app
}

fn delegating_helper_call(helper_marker: &str) -> ScriptedCall {
    ScriptedCall {
        name: "subagent".to_owned(),
        arguments: object(aiden_json::json!({
            "execution": "foreground",
            "capabilities": { "workspaceRead": true, "delegate": true, "mcp": [] },
            "tasks": [{ "role": "planner", "label": "Plan the audit", "task": helper_marker }]
        })),
    }
}

/// Within the TS limits: the helper delegates one depth-2 scout, which runs and reports back to
/// the helper (never to the main chat), and the depth-2 scout is not offered delegation itself.
#[test]
fn a_delegating_helper_runs_a_depth_2_sub_helper_and_reads_its_report() {
    let mut app = launch();
    let helper_marker = "E2E nested helper plans the notes audit";
    let sub_marker = "E2E nested sub-helper reads the notes folder";
    let sub_helper = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: sub_marker.to_owned(),
            calls: Vec::new(),
            final_text: "Sub-helper finding: the notes folder is tidy.".to_owned(),
        })
        .expect("enqueue sub-helper");
    let helper = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: helper_marker.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "tasks": [{ "role": "scout", "label": "Read the notes", "task": sub_marker }]
                })),
            }],
            final_text: "Helper plan: keep the notes as they are.".to_owned(),
        })
        .expect("enqueue helper");
    let prompt = "Nested delegation: have a helper plan the notes audit.";
    let parent = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![delegating_helper_call(helper_marker)],
            final_text: "The audit plan is ready.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(prompt);
    app.wait_until("parent turn settles", |a| a.has_text_containing("The audit plan is ready."));

    for (name, handle) in [("parent", &parent), ("helper", &helper), ("sub-helper", &sub_helper)] {
        let state = handle.state();
        assert!(state.error.is_none(), "{name}: {:?}", state.error);
        assert!(state.completed, "{name} scenario completed");
    }
    let helper_tools = offered_tools(&app, helper_marker).expect("helper request");
    assert!(
        helper_tools.iter().any(|t| t == "subagent"),
        "the delegating helper is offered subagent: {helper_tools:?}"
    );
    let sub_tools = offered_tools(&app, sub_marker).expect("sub-helper request");
    assert!(!sub_tools.iter().any(|t| t == "subagent"), "a depth-2 helper never delegates: {sub_tools:?}");
    // The nested batch's formatted report is the helper's tool result.
    let nested = aiden_json::to_string(&helper.state().results[0].1);
    assert!(nested.contains("Sub-helper finding: the notes folder is tidy."), "nested report: {nested}");
    assert!(nested.contains("Read the notes"), "nested report names the sub-helper: {nested}");

    // The grants the app minted (TS `prepareAuthority`): real provider / model fingerprints (never
    // a placeholder), and a depth-2 grant bound to its exact depth-1 parent and tree root.
    let grants = persisted_authorities(&app.paths().user_data);
    let field = |grant: &Object, key: &str| grant.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let helper_grant = grants
        .iter()
        .find(|g| g.get("depth").and_then(Value::as_f64) == Some(1.0))
        .unwrap_or_else(|| panic!("depth-1 grant persisted: {grants:?}"));
    let sub_grant = grants
        .iter()
        .find(|g| g.get("depth").and_then(Value::as_f64) == Some(2.0))
        .unwrap_or_else(|| panic!("depth-2 grant persisted: {grants:?}"));
    for grant in [helper_grant, sub_grant] {
        for key in ["providerFingerprint", "modelFingerprint"] {
            let fp = field(grant, key);
            assert!(
                fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit()) && fp != "0".repeat(64),
                "{key} is a real sha256: {fp}"
            );
        }
        assert!(field(grant, "grantId").starts_with("grant-"), "{grant:?}");
        assert!(field(grant, "treeRootId").starts_with("tree-"), "{grant:?}");
    }
    assert_eq!(field(sub_grant, "parentRunId"), field(helper_grant, "runId"));
    assert_eq!(field(sub_grant, "treeRootId"), field(helper_grant, "treeRootId"));
    assert_eq!(field(sub_grant, "providerFingerprint"), field(helper_grant, "providerFingerprint"));
    let delegation = |grant: &Object| {
        grant.get("capabilities").and_then(Value::as_object).and_then(|c| c.get("delegation")).and_then(Value::as_bool)
    };
    assert_eq!(delegation(helper_grant), Some(true), "the helper was granted delegation");
    assert_eq!(delegation(sub_grant), Some(false), "a depth-2 grant never delegates");
}

/// Past the TS limits: a nested task that asks to delegate, a nested request wider than its
/// parent's grant, and a nested batch larger than the generation's remaining launches are each
/// refused to the helper with the TS error, and none of those sub-helpers ever runs.
#[test]
fn nested_delegation_past_the_ts_limits_is_refused_to_the_helper() {
    let mut app = launch();
    let helper_marker = "E2E limited helper plans the cleanup";
    let deep_marker = "E2E depth-3 request must never run";
    let wide_marker = "E2E widened request must never run";
    let over_marker = "E2E over-budget request must never run";
    let scout = |label: &str, task: String| aiden_json::json!({ "role": "scout", "label": label, "task": task });
    let helper = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: helper_marker.to_owned(),
            calls: vec![
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({
                        "tasks": [{
                            "role": "scout",
                            "label": "Delegate again",
                            "task": deep_marker,
                            "capabilities": { "workspaceRead": true, "delegate": true, "mcp": [] }
                        }]
                    })),
                },
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({
                        "capabilities": { "workspaceRead": true, "web": true, "mcp": [] },
                        "tasks": [scout("Search the web", wide_marker.to_owned())]
                    })),
                },
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({
                        "tasks": (1..=4).map(|i| scout("Over budget", format!("{over_marker} #{i}"))).collect::<Vec<_>>()
                    })),
                },
            ],
            final_text: "Helper stopped at the delegation limits.".to_owned(),
        })
        .expect("enqueue helper");
    let prompt = "Nested limits: scout four folders, then have a helper plan the cleanup.";
    let parent = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![
                // Four foreground depth-1 launches first: the generation has 8, so the
                // delegating helper's tree may launch 4 more (the helper itself and 3 descendants).
                ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(aiden_json::json!({
                        "execution": "foreground",
                        "tasks": (1..=4).map(|i| scout("Folder scout", format!("E2E folder scout {i}"))).collect::<Vec<_>>()
                    })),
                },
                delegating_helper_call(helper_marker),
            ],
            final_text: "Cleanup planning finished.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(prompt);
    app.wait_until("parent turn settles", |a| a.has_text_containing("Cleanup planning finished."));

    for (name, handle) in [("parent", &parent), ("helper", &helper)] {
        let state = handle.state();
        assert!(state.error.is_none(), "{name}: {:?}", state.error);
        assert!(state.completed, "{name} scenario completed");
    }
    let results: Vec<String> = helper.state().results.iter().map(|(_, v)| aiden_json::to_string(v)).collect();
    assert_eq!(results.len(), 3, "{results:?}");
    // TS: the depth-2 declaration (`createSubagentTool(..., delegationEnabled = false)`) has no
    // `delegate` capability, so the request fails validation before any preparation.
    assert!(
        results[0].contains("tasks.0.capabilities: must NOT have additional property 'delegate'"),
        "depth refusal: {}",
        results[0]
    );
    assert!(
        results[1].contains("A nested subagent request cannot widen its parent capability ceiling."),
        "ceiling refusal: {}",
        results[1]
    );
    assert!(results[2].contains("Subagent tree launch budget exhausted."), "launch refusal: {}", results[2]);
    for marker in [deep_marker, wide_marker, over_marker] {
        assert!(!child_ran(&app, marker), "a refused sub-helper never runs: {marker}");
    }
    // The refusals reached the helper only: the helper itself completed its turn.
    let parent_results: Vec<String> = parent.state().results.iter().map(|(_, v)| aiden_json::to_string(v)).collect();
    assert!(parent_results[1].contains("Helper stopped at the delegation limits."), "{}", parent_results[1]);
}
