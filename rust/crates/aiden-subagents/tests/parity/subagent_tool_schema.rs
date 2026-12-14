//! port-of: main/services/subagents/subagent-tool-schema.test.ts
use std::sync::{Arc, Mutex};

use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, effective_subagent_task_capabilities, has_disallowed_label_char,
    parse_subagent_tool_request,
};
use aiden_subagents::eligibility::{
    SubagentWorkspaceWriteEligibilityInput, subagent_workspace_write_allowed_for_generation,
};
use aiden_subagents::request_capabilities_v2::SubagentRequestableMcpInventoryV2;
use aiden_subagents::subagent_tool::{
    SubagentModelChoice, SubagentModelToolOptions, SubagentToolDeclaration, SubagentToolDeclarationOptions,
    create_subagent_tool,
};
use serde_json::{Value, json};

fn make_tool(
    write_enabled: bool,
    mutations_enabled: bool,
    shell_enabled: bool,
    delegation_enabled: bool,
) -> SubagentToolDeclaration {
    create_subagent_tool(
        Arc::new(|_| Box::pin(async { Ok("done".to_owned()) })),
        vec![
            SubagentRequestableMcpInventoryV2 {
                server_id: "docs".to_owned(),
                tools: vec!["lookup".to_owned(), "search".to_owned()],
            },
            SubagentRequestableMcpInventoryV2 {
                server_id: "calendar".to_owned(),
                tools: vec!["list_events".to_owned()],
            },
        ],
        write_enabled,
        if mutations_enabled {
            vec![SubagentRequestableMcpInventoryV2 { server_id: "docs".to_owned(), tools: vec!["publish".to_owned()] }]
        } else {
            Vec::new()
        },
        shell_enabled,
        delegation_enabled,
        None,
        SubagentToolDeclarationOptions::default(),
    )
}

fn request_val(server_id: &str, tool_name: &str) -> Value {
    json!({
        "capabilities": {
            "workspaceRead": false,
            "web": false,
            "mcp": [{ "serverId": server_id, "tools": [tool_name] }]
        },
        "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source" }]
    })
}

fn validate_schema(schema: &Value, instance: &Value) -> bool {
    // Strip JS-only negative-lookahead pattern before compiling with Rust regex-backed jsonschema,
    // and enforce the exact label pattern directly via `has_disallowed_label_char`.
    fn strip_pattern(v: &Value) -> Value {
        match v {
            Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (k, val) in map {
                    if k == "pattern" {
                        continue;
                    }
                    out.insert(k.clone(), strip_pattern(val));
                }
                Value::Object(out)
            }
            Value::Array(arr) => Value::Array(arr.iter().map(strip_pattern).collect()),
            other => other.clone(),
        }
    }
    let clean = strip_pattern(schema);
    let validator = jsonschema::validator_for(&clean).expect("compile schema");
    if !validator.is_valid(instance) {
        return false;
    }
    if let Some(tasks) = instance.get("tasks").and_then(Value::as_array) {
        for task in tasks {
            if let Some(label) = task.get("label").and_then(Value::as_str)
                && (label.trim() != label || has_disallowed_label_char(label))
            {
                return false;
            }
        }
    }
    true
}

/// ts: the declaration is the same for every inventory; action list returns the live one
#[tokio::test]
async fn the_declaration_is_the_same_for_every_inventory_action_list_returns_the_live_one() {
    let base = make_tool(false, false, false, false);
    let other = create_subagent_tool(
        Arc::new(|_| Box::pin(async { Ok("done".to_owned()) })),
        vec![SubagentRequestableMcpInventoryV2 { server_id: "tickets".to_owned(), tools: vec!["find".to_owned()] }],
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions::default(),
    );
    let empty = create_subagent_tool(
        Arc::new(|_| Box::pin(async { Ok("done".to_owned()) })),
        Vec::new(),
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions::default(),
    );
    for declared in [&other, &empty] {
        assert_eq!(declared.description, base.description);
        assert_eq!(declared.parameters, base.parameters);
    }
    assert!(validate_schema(&base.parameters, &request_val("docs", "lookup")));
    assert!(validate_schema(&base.parameters, &json!({ "action": "list" })));

    let listed = make_tool(false, true, false, false).execute("call-1", json!({ "action": "list" })).await.unwrap();
    let inventory: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(
        inventory["mcp"],
        json!([
            { "serverId": "docs", "tools": ["lookup", "search"] },
            { "serverId": "calendar", "tools": ["list_events"] }
        ])
    );
    assert_eq!(inventory["mcpMutations"], json!([{ "serverId": "docs", "tools": ["publish"] }]));
    assert_eq!(inventory["models"], json!([]));
}

/// ts: action list launches nothing; any other call reaches the supervisor
#[tokio::test]
async fn action_list_launches_nothing_any_other_call_reaches_the_supervisor() {
    let calls: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let c_clone = Arc::clone(&calls);
    let delegated = create_subagent_tool(
        Arc::new(move |params| {
            c_clone.lock().unwrap().push(params);
            Box::pin(async { Ok("ran".to_owned()) })
        }),
        vec![SubagentRequestableMcpInventoryV2 { server_id: "docs".to_owned(), tools: vec!["lookup".to_owned()] }],
        false,
        Vec::new(),
        false,
        false,
        None,
        SubagentToolDeclarationOptions::default(),
    );

    delegated.execute("call-1", json!({ "action": "list" })).await.unwrap();
    assert!(calls.lock().unwrap().is_empty());

    let mut run_req = request_val("docs", "lookup");
    run_req.as_object_mut().unwrap().insert("action".into(), json!("run"));
    let ran = delegated.execute("call-2", run_req).await.unwrap();
    assert_eq!(ran, "ran");
    assert_eq!(calls.lock().unwrap().len(), 1);

    let tasks = request_val("docs", "lookup")["tasks"].clone();
    assert_eq!(
        parse_subagent_tool_request(
            &json!({ "action": "run", "tasks": tasks }),
            &ParseSubagentToolRequestOptions::default()
        )
        .unwrap()
        .tasks
        .len(),
        1
    );
    for action in [json!("list"), json!("delegate"), json!(1)] {
        assert!(
            parse_subagent_tool_request(
                &json!({ "action": action, "tasks": tasks }),
                &ParseSubagentToolRequestOptions::default()
            )
            .unwrap_err()
            .contains("Invalid subagent request")
        );
    }
}

/// ts: two no-capability scouts need no model-supplied resource budget
#[test]
fn two_no_capability_scouts_need_no_model_supplied_resource_budget() {
    let delegated = make_tool(false, false, false, false);
    let rhymes = json!({
        "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
        "tasks": [
            { "role": "scout", "label": "Cat rhyme", "task": "Write a four-line rhyme about a cat." },
            { "role": "scout", "label": "Moon rhyme", "task": "Write a four-line rhyme about the moon." }
        ]
    });
    assert!(validate_schema(&delegated.parameters, &rhymes));
    let mut with_deadline = rhymes.clone();
    with_deadline.as_object_mut().unwrap().insert("deadlineMs".into(), json!(60_000));
    assert!(!validate_schema(&delegated.parameters, &with_deadline));
    assert!(delegated.description.contains("read-only task may request maxTurns"));
    assert!(delegated.description.contains("Never send execution, deadline, or other budget fields"));

    let mut max_128 = rhymes.clone();
    max_128["tasks"] = json!([{ "role": "scout", "label": "Cat rhyme", "task": "Write a four-line rhyme about a cat.", "maxTurns": 128 }]);
    assert!(validate_schema(&delegated.parameters, &max_128));
    let mut max_129 = rhymes;
    max_129["tasks"] = json!([{ "role": "scout", "label": "Cat rhyme", "task": "Write a four-line rhyme about a cat.", "maxTurns": 129 }]);
    assert!(!validate_schema(&delegated.parameters, &max_129));
    assert!(delegated.description.contains("infers only their exact union"));
    assert!(delegated.description.contains("read-only role defaults"));
}

/// ts: implementer role is advertised only when a write or shell lane is requestable
#[test]
fn implementer_role_is_advertised_only_when_a_write_or_shell_lane_is_requestable() {
    let impl_task = json!({
        "tasks": [{ "role": "implementer", "label": "Code", "task": "Update one file." }]
    });
    let read_only = make_tool(false, false, false, false);
    assert!(!validate_schema(&read_only.parameters, &impl_task));
    assert!(!serde_json::to_string(&read_only.parameters).unwrap().contains("implementer"));
    assert!(!read_only.description.contains("implementer requests workspace writes"));
    assert!(read_only.description.contains("implementer role is unavailable"));

    for enabled in [
        make_tool(true, false, false, false),
        make_tool(false, false, true, false),
        make_tool(true, false, true, false),
    ] {
        assert!(validate_schema(&enabled.parameters, &impl_task));
        assert!(enabled.description.contains("scout/planner/reviewer read-only"));
        assert!(enabled.description.contains("implementer requests workspace writes and shell"));
    }
}

/// ts: Phase 5E exposes shell only after the complete positive production gate
#[test]
fn phase_5e_exposes_shell_only_after_the_complete_positive_production_gate() {
    let mut with_shell = request_val("docs", "lookup");
    with_shell["capabilities"]["shell"] = json!(true);
    assert!(!validate_schema(&make_tool(false, false, false, false).parameters, &with_shell));
    let enabled = make_tool(false, false, true, false);
    assert!(validate_schema(&enabled.parameters, &with_shell));
    assert!(enabled.description.contains("full-host execution"));
    assert!(enabled.description.contains("not OS-sandboxed or rolled back"));
}

/// ts: Phase 6A schema remains inert unless the Phase 6B gate is enabled
#[test]
fn phase_6a_schema_remains_inert_unless_the_phase_6b_gate_is_enabled() {
    let mut with_delegate = request_val("docs", "lookup");
    with_delegate["capabilities"]["delegate"] = json!(true);
    for delegated in [make_tool(false, false, false, false), make_tool(true, true, true, false)] {
        assert!(!validate_schema(&delegated.parameters, &with_delegate));
        assert!(!serde_json::to_string(&delegated.parameters).unwrap().contains("\"delegate\""));
    }
}

/// ts: Phase 6B exposes delegate only behind its exact production schema gate
#[test]
fn phase_6b_exposes_delegate_only_behind_its_exact_production_schema_gate() {
    let mut with_delegate = request_val("docs", "lookup");
    with_delegate["capabilities"]["delegate"] = json!(true);
    assert!(!validate_schema(&make_tool(false, false, false, false).parameters, &with_delegate));
    let enabled = make_tool(false, false, false, true);
    assert!(validate_schema(&enabled.parameters, &with_delegate));
    assert!(enabled.description.contains("depth-1 child"));
    assert!(enabled.description.contains("fresh context by default"));
    assert!(enabled.description.contains("explicit immutable user-visible fork"));
    assert!(enabled.description.contains("depth-2 children cannot delegate"));
}

/// ts: model-facing MCP copy is truthful about server-declared read-only metadata
#[test]
fn model_facing_mcp_copy_is_truthful_about_server_declared_read_only_metadata() {
    let delegated = make_tool(false, false, false, false);
    assert!(delegated.description.contains("server-declared read-only MCP"));
    assert!(delegated.description.contains("configured server controls the actual effect"));
    assert!(!delegated.description.contains("Requestable read-only MCP"));
    assert!(serde_json::to_string(&delegated.parameters).unwrap().contains("server-declared read-only"));
}

/// ts: task-label schema matches renderer-safe attended approval labels
#[test]
fn task_label_schema_matches_renderer_safe_attended_approval_labels() {
    let params = make_tool(true, false, false, false).parameters;
    for label in [" Leading", "Trailing ", "Bi\u{202e}di", "Bad\nline"] {
        let mut req = request_val("docs", "lookup");
        req["tasks"] = json!([{ "role": "scout", "label": label, "task": "Inspect one source" }]);
        assert!(!validate_schema(&params, &req), "accepted {label:?}");
    }
    let mut safe = request_val("docs", "lookup");
    safe["tasks"] = json!([{ "role": "scout", "label": "Safe label", "task": "Inspect one source" }]);
    assert!(validate_schema(&params, &safe));
}

/// ts: workspace-write schema exposure is positive, rollbackable, and truthful about attended tools
#[test]
fn workspace_write_schema_exposure_is_positive_rollbackable_and_truthful_about_attended_tools() {
    let disabled = make_tool(false, false, false, false);
    let mut with_write = request_val("docs", "lookup");
    with_write["capabilities"]["workspaceWrite"] = json!(true);
    assert!(!validate_schema(&disabled.parameters, &with_write));
    assert!(!disabled.description.contains("workspace-write"));

    let enabled = make_tool(true, false, false, false);
    assert!(validate_schema(&enabled.parameters, &with_write));
    let edits = json!({
        "tasks": [
            {
                "role": "scout",
                "label": "Update notes",
                "task": "Edit the notes",
                "capabilities": { "workspaceRead": true, "workspaceWrite": true }
            },
            { "role": "scout", "label": "Read notes", "task": "Review the notes" }
        ]
    });
    assert!(validate_schema(&enabled.parameters, &edits));
    let parsed = parse_subagent_tool_request(&edits, &ParseSubagentToolRequestOptions::default()).unwrap();
    let writer = effective_subagent_task_capabilities(&parsed, &parsed.tasks[0]);
    let reader = effective_subagent_task_capabilities(&parsed, &parsed.tasks[1]);
    assert!(writer.workspace_write);
    assert!(writer.shell != Some(true) && !writer.web && writer.mcp.is_empty());
    assert!(reader.workspace_read);
    assert!(!reader.workspace_write);
    assert!(enabled.description.contains("positive foreground authority request"));
    assert!(enabled.description.contains("Only write_file/edit_file calls are exposed"));
    assert!(serde_json::to_string(&enabled.parameters).unwrap().contains("run-scoped grant"));
}

/// ts: read-only parent schema omits write requests over a full stored workspace
#[test]
fn read_only_parent_schema_omits_write_requests_over_a_full_stored_workspace() {
    let write_enabled = subagent_workspace_write_allowed_for_generation(&SubagentWorkspaceWriteEligibilityInput {
        subagents_allowed: true,
        child_write_rollout: true,
        v2_store_selected: true,
        workspace_permission: Some("full"),
        generation_permission: "read-only",
    });
    assert!(!write_enabled);
    let delegated = make_tool(write_enabled, false, false, false);
    assert!(!serde_json::to_string(&delegated.parameters).unwrap().contains("workspaceWrite"));
    assert!(!delegated.description.contains("workspace-write"));
}

/// ts: Phase 5C exposes only exact rollback-gated mutation requests
#[test]
fn phase_5c_exposes_only_exact_rollback_gated_mutation_requests() {
    let mut mut_req = request_val("docs", "lookup");
    mut_req["capabilities"]["mcpMutations"] = json!([{ "serverId": "docs", "tools": ["publish"] }]);
    let disabled = make_tool(true, false, false, false);
    assert!(!validate_schema(&disabled.parameters, &mut_req));
    assert!(!serde_json::to_string(&disabled.parameters).unwrap().contains("mcpMutations"));

    let enabled = make_tool(true, true, false, false);
    assert!(validate_schema(&enabled.parameters, &mut_req));
    assert!(serde_json::to_string(&enabled.parameters).unwrap().contains("mcpMutations"));
    assert!(enabled.description.contains("never retries automatically"));
    assert!(enabled.description.contains("rollback is unavailable"));
}

/// ts: llm-client resolves write rollout before schema and authority exposure
#[test]
fn llm_client_resolves_write_rollout_before_schema_and_authority_exposure() {
    assert!(!subagent_workspace_write_allowed_for_generation(&SubagentWorkspaceWriteEligibilityInput {
        subagents_allowed: true,
        child_write_rollout: false,
        v2_store_selected: true,
        workspace_permission: Some("full"),
        generation_permission: "full",
    }));
    assert!(subagent_workspace_write_allowed_for_generation(&SubagentWorkspaceWriteEligibilityInput {
        subagents_allowed: true,
        child_write_rollout: true,
        v2_store_selected: true,
        workspace_permission: Some("full"),
        generation_permission: "full",
    }));
}

fn model_tool(with_choices: bool) -> SubagentToolDeclaration {
    create_subagent_tool(
        Arc::new(|_| Box::pin(async { Ok("done".to_owned()) })),
        Vec::new(),
        false,
        Vec::new(),
        false,
        false,
        if with_choices {
            Some(SubagentModelToolOptions {
                models: vec![
                    SubagentModelChoice {
                        provider_id: "anthropic".to_owned(),
                        provider_label: "Anthropic".to_owned(),
                        model_id: "claude-sonnet".to_owned(),
                        model_label: "Claude Sonnet".to_owned(),
                    },
                    SubagentModelChoice {
                        provider_id: "openrouter".to_owned(),
                        provider_label: "OpenRouter".to_owned(),
                        model_id: "qwen/qwen3".to_owned(),
                        model_label: "Qwen 3".to_owned(),
                    },
                ],
                efforts: vec!["off".to_owned(), "low".to_owned(), "medium".to_owned()],
            })
        } else {
            None
        },
        SubagentToolDeclarationOptions::default(),
    )
}

/// ts: per-task model and effort stay optional and the models come from action list
#[tokio::test]
async fn per_task_model_and_effort_stay_optional_and_the_models_come_from_action_list() {
    let tool = model_tool(true);
    assert!(validate_schema(
        &tool.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source" }] })
    ));
    assert!(validate_schema(
        &tool.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source", "model": "openrouter/qwen/qwen3", "effort": "low" }] })
    ));
    assert!(!validate_schema(
        &tool.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source", "effort": "extreme" }] })
    ));
    assert!(tool.description.contains("Omit model and effort unless the user asks"));
    assert!(!tool.description.contains("qwen"));

    let listed = tool.execute("call-1", json!({ "action": "list" })).await.unwrap();
    let inv: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(inv["currentModel"], json!("anthropic/claude-sonnet"));
    let models: Vec<&str> = inv["models"].as_array().unwrap().iter().map(|m| m["model"].as_str().unwrap()).collect();
    assert_eq!(models, vec!["anthropic/claude-sonnet", "openrouter/qwen/qwen3"]);
    assert_eq!(inv["efforts"], json!(["off", "low", "medium"]));
}

/// ts: model and effort are hidden when only the parent model is allowed
#[test]
fn model_and_effort_are_hidden_when_only_the_parent_model_is_allowed() {
    let delegated = model_tool(false);
    assert!(validate_schema(
        &delegated.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source" }] })
    ));
    assert!(!validate_schema(
        &delegated.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source", "model": "anthropic/claude-sonnet" }] })
    ));
    assert!(!validate_schema(
        &delegated.parameters,
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect one source", "effort": "low" }] })
    ));
    assert!(!delegated.description.contains("optional model"));
}
