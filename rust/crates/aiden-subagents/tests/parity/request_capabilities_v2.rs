//! port-of: main/services/subagents/request-capabilities-v2.test.ts
use std::path::PathBuf;

use aiden_subagents::authority_v2::{
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpScopeV2, SubagentMcpTaskSupportV2,
    SubagentMcpToolScopeV2, subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::capability_profile::{SubagentCapabilityRequest, build_subagent_capability_tools};
use aiden_subagents::contracts::{
    ParseSubagentToolRequestOptions, SubagentRequestedCapabilities, SubagentRequestedMcpScope,
    effective_subagent_task_capabilities, parse_subagent_tool_request,
};
use aiden_subagents::request_capabilities_v2::{
    MAX_SUBAGENT_MODEL_MCP_NAME_BYTES, MAX_SUBAGENT_MODEL_MCP_TOOLS, SubagentRequestableMcpInventoryV2,
    bound_subagent_mcp_inventory_v2, project_requestable_subagent_mcp_inventory_v2,
    project_requestable_subagent_mcp_mutation_inventory_v2, resolve_requested_subagent_capabilities_v2,
};
use serde_json::json;

fn inventory() -> Vec<SubagentMcpScopeV2> {
    let classification = SubagentMcpMutationClassificationV2::DeclaredMutating;
    let destructive = SubagentMcpDestructiveProfileV2::Additive;
    let idempotency = SubagentMcpIdempotencyProfileV2::NotDeclared;
    let open_world = SubagentMcpOpenWorldProfileV2::Closed;
    let task_support = SubagentMcpTaskSupportV2::Forbidden;
    let fp =
        subagent_mcp_effect_profile_fingerprint_v2(classification, destructive, idempotency, open_world, task_support);
    vec![SubagentMcpScopeV2 {
        server_id: "docs".to_owned(),
        connection_fingerprint: "a".repeat(64),
        tools: vec![
            SubagentMcpToolScopeV2::Read { tool_name: "search".to_owned(), schema_hash: "b".repeat(64) },
            SubagentMcpToolScopeV2::Mutating {
                tool_name: "publish".to_owned(),
                schema_hash: "c".repeat(64),
                effect_profile: SubagentMcpMutationEffectProfileV2 {
                    classification,
                    destructive,
                    idempotency,
                    open_world,
                    task_support,
                    fingerprint: fp,
                },
            },
        ],
    }]
}

fn opts() -> ParseSubagentToolRequestOptions {
    ParseSubagentToolRequestOptions::default()
}

/// ts: legacy calls keep the workspace-read-only default
#[test]
fn legacy_calls_keep_the_workspace_read_only_default() {
    let req = parse_subagent_tool_request(
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect files" }] }),
        &opts(),
    )
    .unwrap();
    assert!(req.capabilities.is_none());
    assert!(req.tasks[0].capabilities.is_none());

    let explicit = parse_subagent_tool_request(
        &json!({
            "capabilities": { "workspaceRead": true, "web": false, "mcp": [] },
            "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect files" }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(
        explicit.capabilities,
        Some(SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: false,
            shell: None,
            delegate: None,
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        })
    );

    for bad in [
        json!({ "workspaceRead": true, "workspaceWrite": "yes", "web": false, "mcp": [] }),
        json!({ "workspaceRead": true, "workspaceWrite": null, "web": false, "mcp": [] }),
        json!({ "workspaceRead": true, "workspaceWrite": false, "web": false, "mcp": [], "unexpected": true }),
    ] {
        let err = parse_subagent_tool_request(
            &json!({
                "capabilities": bad,
                "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect files" }]
            }),
            &opts(),
        )
        .unwrap_err();
        assert!(err.contains("capability request"), "got: {err}");
    }
}

/// ts: implementer omission requests write and shell without widening omitted read roles
#[test]
fn implementer_omission_requests_write_and_shell_without_widening_omitted_read_roles() {
    let req = parse_subagent_tool_request(
        &json!({
            "tasks": [
                { "role": "implementer", "label": "Code", "task": "Make the change." },
                { "role": "scout", "label": "Inspect", "task": "Inspect the tree." }
            ]
        }),
        &opts(),
    )
    .unwrap();
    assert!(req.capabilities.as_ref().unwrap().workspace_write);
    assert_eq!(req.capabilities.as_ref().unwrap().shell, Some(true));
    let impl_eff = effective_subagent_task_capabilities(&req, &req.tasks[0]);
    assert_eq!(
        impl_eff,
        SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: true,
            shell: Some(true),
            delegate: Some(false),
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        }
    );
    let scout_eff = effective_subagent_task_capabilities(&req, &req.tasks[1]);
    assert!(!scout_eff.workspace_write);
    assert_eq!(scout_eff.shell, Some(false));
    assert_eq!(impl_eff.delegate, Some(false));

    let err = parse_subagent_tool_request(
        &json!({
            "tasks": [{ "role": "implementer", "label": "Code", "task": "Code.", "maxTurns": 72 }]
        }),
        &opts(),
    )
    .unwrap_err();
    assert!(err.contains("read-only capabilities"), "got: {err}");
}

/// ts: omitted root capabilities infer the exact mixed child lanes
#[test]
fn omitted_root_capabilities_infer_the_exact_mixed_child_lanes() {
    let parsed = parse_subagent_tool_request(
        &json!({
            "tasks": [
                {
                    "role": "scout",
                    "label": "Research upstream",
                    "task": "Research one public project.",
                    "capabilities": { "workspaceRead": false, "web": true, "mcp": [] }
                },
                {
                    "role": "scout",
                    "label": "Map workspace",
                    "task": "Inspect the current integration.",
                    "capabilities": { "workspaceRead": true, "web": false, "mcp": [] }
                }
            ]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(
        parsed.capabilities,
        Some(SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: false,
            shell: Some(false),
            delegate: Some(false),
            web: true,
            mcp: Vec::new(),
            mcp_mutations: None,
        })
    );
    assert!(parsed.tasks[0].capabilities.as_ref().unwrap().web);
    assert!(parsed.tasks[1].capabilities.as_ref().unwrap().workspace_read);
}

/// ts: capability inference pins omitted siblings to the legacy read-only lane
#[test]
fn capability_inference_pins_omitted_siblings_to_the_legacy_read_only_lane() {
    let parsed = parse_subagent_tool_request(
        &json!({
            "tasks": [
                {
                    "role": "scout",
                    "label": "Research upstream",
                    "task": "Research one public project.",
                    "capabilities": { "workspaceRead": false, "web": true, "mcp": [] }
                },
                { "role": "reviewer", "label": "Review workspace", "task": "Review local files." }
            ]
        }),
        &opts(),
    )
    .unwrap();
    assert!(parsed.capabilities.as_ref().unwrap().web);
    assert_eq!(
        parsed.tasks[1].capabilities,
        Some(SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: false,
            shell: Some(false),
            delegate: Some(false),
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        })
    );
}

/// ts: read and mutation requests for one server merge into one exact authority scope
#[test]
fn read_and_mutation_requests_for_one_server_merge_into_one_exact_authority_scope() {
    let inv = inventory();
    let resolved = resolve_requested_subagent_capabilities_v2(
        &SubagentRequestedCapabilities {
            workspace_read: false,
            workspace_write: false,
            shell: None,
            delegate: None,
            web: false,
            mcp: vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["search".to_owned()] }],
            mcp_mutations: Some(vec![SubagentRequestedMcpScope {
                server_id: "docs".to_owned(),
                tools: vec!["publish".to_owned()],
            }]),
        },
        &inv,
    )
    .unwrap();
    assert_eq!(resolved.mcp.len(), 1);
    let pairs: Vec<(&str, bool)> = resolved.mcp[0].tools.iter().map(|t| (t.tool_name(), t.is_read())).collect();
    assert_eq!(pairs, vec![("search", true), ("publish", false)]);
    assert_eq!(
        project_requestable_subagent_mcp_mutation_inventory_v2(&inv),
        vec![SubagentRequestableMcpInventoryV2 { server_id: "docs".to_owned(), tools: vec!["publish".to_owned()] }]
    );
}

/// ts: shell is positive, omitted by default, exact, and task-narrowed
#[test]
fn shell_is_positive_omitted_by_default_exact_and_task_narrowed() {
    assert!(
        parse_subagent_tool_request(
            &json!({ "tasks": [{ "role": "scout", "label": "Read", "task": "Read." }] }),
            &opts(),
        )
        .unwrap()
        .capabilities
        .is_none()
    );
    let parsed = parse_subagent_tool_request(
        &json!({
            "capabilities": { "workspaceRead": false, "shell": true, "web": false, "mcp": [] },
            "tasks": [{
                "role": "scout",
                "label": "Shell",
                "task": "Run.",
                "capabilities": { "workspaceRead": false, "shell": false, "web": false, "mcp": [] }
            }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(parsed.capabilities.as_ref().unwrap().shell, Some(true));
    assert_eq!(parsed.tasks[0].capabilities.as_ref().unwrap().shell, Some(false));
    let widen_err = parse_subagent_tool_request(
        &json!({
            "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
            "tasks": [{
                "role": "scout",
                "label": "Widen",
                "task": "No.",
                "capabilities": { "workspaceRead": false, "shell": true, "web": false, "mcp": [] }
            }]
        }),
        &opts(),
    )
    .unwrap_err();
    assert!(widen_err.contains("cannot widen"));

    let resolved = resolve_requested_subagent_capabilities_v2(
        &SubagentRequestedCapabilities {
            workspace_read: false,
            workspace_write: false,
            shell: Some(true),
            delegate: None,
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        },
        &[],
    )
    .unwrap();
    assert!(resolved.shell);
}

/// ts: delegate is positive, omitted by default, exact, and task-narrowed
#[test]
fn delegate_is_positive_omitted_by_default_exact_and_task_narrowed() {
    let omitted = parse_subagent_tool_request(
        &json!({
            "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
            "tasks": [{ "role": "scout", "label": "Read", "task": "Read." }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(omitted.capabilities.as_ref().unwrap().delegate, None);
    assert_eq!(effective_subagent_task_capabilities(&omitted, &omitted.tasks[0]).delegate, Some(false));

    let parsed = parse_subagent_tool_request(
        &json!({
            "capabilities": { "workspaceRead": false, "delegate": true, "web": false, "mcp": [] },
            "tasks": [{
                "role": "planner",
                "label": "Plan",
                "task": "Plan without delegating.",
                "capabilities": { "workspaceRead": false, "delegate": false, "web": false, "mcp": [] }
            }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(parsed.capabilities.as_ref().unwrap().delegate, Some(true));
    assert_eq!(parsed.tasks[0].capabilities.as_ref().unwrap().delegate, Some(false));
    assert!(resolve_requested_subagent_capabilities_v2(parsed.capabilities.as_ref().unwrap(), &[]).unwrap().delegation);

    assert!(
        parse_subagent_tool_request(
            &json!({
                "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
                "tasks": [{
                    "role": "scout",
                    "label": "Widen",
                    "task": "No.",
                    "capabilities": { "workspaceRead": false, "delegate": true, "web": false, "mcp": [] }
                }]
            }),
            &opts(),
        )
        .unwrap_err()
        .contains("cannot widen")
    );
    assert!(
        parse_subagent_tool_request(
            &json!({
                "capabilities": { "workspaceRead": false, "delegate": null, "web": false, "mcp": [] },
                "tasks": [{ "role": "scout", "label": "Bad", "task": "Null." }]
            }),
            &opts(),
        )
        .unwrap_err()
        .contains("capability request")
    );
}

/// ts: mutation requests are optional, disjoint, exact plain data, and task-narrowed
#[test]
fn mutation_requests_are_optional_disjoint_exact_plain_data_and_task_narrowed() {
    let parsed = parse_subagent_tool_request(
        &json!({
            "capabilities": {
                "workspaceRead": false,
                "web": false,
                "mcp": [{ "serverId": "docs", "tools": ["search"] }],
                "mcpMutations": [{ "serverId": "docs", "tools": ["publish"] }]
            },
            "tasks": [{
                "role": "reviewer",
                "label": "Publish",
                "task": "Prepare a bounded publication.",
                "capabilities": {
                    "workspaceRead": false,
                    "web": false,
                    "mcp": [],
                    "mcpMutations": [{ "serverId": "docs", "tools": ["publish"] }]
                }
            }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(
        parsed.capabilities.as_ref().unwrap().mcp_mutations,
        Some(vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["publish".to_owned()] }])
    );
    assert!(
        parse_subagent_tool_request(
            &json!({
                "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
                "tasks": [{ "role": "scout", "label": "Read", "task": "Read." }]
            }),
            &opts(),
        )
        .unwrap()
        .capabilities
        .unwrap()
        .mcp_mutations
        .is_none()
    );
    assert!(
        parse_subagent_tool_request(
            &json!({
                "capabilities": {
                    "workspaceRead": false,
                    "web": false,
                    "mcp": [{ "serverId": "docs", "tools": ["publish"] }],
                    "mcpMutations": [{ "serverId": "docs", "tools": ["publish"] }]
                },
                "tasks": [{ "role": "scout", "label": "Bad", "task": "Overlap." }]
            }),
            &opts(),
        )
        .unwrap_err()
        .contains("disjoint")
    );
    assert!(
        parse_subagent_tool_request(
            &json!({
                "capabilities": {
                    "workspaceRead": false,
                    "web": false,
                    "mcp": [],
                    "mcpMutations": [{ "serverId": "docs", "tools": ["publish"] }]
                },
                "tasks": [{
                    "role": "scout",
                    "label": "Bad",
                    "task": "Widen.",
                    "capabilities": {
                        "workspaceRead": false,
                        "web": false,
                        "mcp": [],
                        "mcpMutations": [{ "serverId": "docs", "tools": ["delete"] }]
                    }
                }]
            }),
            &opts(),
        )
        .unwrap_err()
        .contains("cannot widen")
    );
}

/// ts: strict task requests can only narrow root write, web, and logical MCP scope
#[test]
fn strict_task_requests_can_only_narrow_root_write_web_and_logical_mcp_scope() {
    let req = parse_subagent_tool_request(
        &json!({
            "capabilities": {
                "workspaceRead": true,
                "workspaceWrite": true,
                "web": true,
                "mcp": [{ "serverId": "docs", "tools": ["search"] }]
            },
            "tasks": [
                {
                    "role": "scout",
                    "label": "Web",
                    "task": "Search",
                    "capabilities": { "workspaceRead": false, "workspaceWrite": false, "web": true, "mcp": [] }
                },
                {
                    "role": "reviewer",
                    "label": "Docs",
                    "task": "Read docs",
                    "capabilities": {
                        "workspaceRead": true,
                        "workspaceWrite": true,
                        "web": false,
                        "mcp": [{ "serverId": "docs", "tools": ["search"] }]
                    }
                }
            ]
        }),
        &opts(),
    )
    .unwrap();
    assert!(!req.tasks[0].capabilities.as_ref().unwrap().workspace_read);
    assert!(req.tasks[1].capabilities.as_ref().unwrap().workspace_write);
    assert_eq!(req.tasks[1].capabilities.as_ref().unwrap().mcp[0].tools[0], "search");

    for payload in [
        json!({
            "capabilities": { "workspaceRead": false, "web": false, "mcp": [] },
            "tasks": [{ "role": "scout", "label": "Bad", "task": "Widen", "capabilities": { "workspaceRead": true, "web": false, "mcp": [] } }]
        }),
        json!({
            "capabilities": { "workspaceRead": true, "workspaceWrite": false, "web": false, "mcp": [] },
            "tasks": [{ "role": "scout", "label": "Bad", "task": "Widen write", "capabilities": { "workspaceRead": true, "workspaceWrite": true, "web": false, "mcp": [] } }]
        }),
        json!({
            "capabilities": { "workspaceRead": true, "web": false, "mcp": [{ "serverId": "docs", "tools": ["search"] }] },
            "tasks": [{ "role": "scout", "label": "Bad", "task": "Widen", "capabilities": { "workspaceRead": true, "web": false, "mcp": [{ "serverId": "docs", "tools": ["publish"] }] } }]
        }),
    ] {
        assert!(parse_subagent_tool_request(&payload, &opts()).unwrap_err().contains("cannot widen"));
    }
}

/// ts: unknown, duplicate, mutating, and unclassified logical tuples fail before launch
#[test]
fn unknown_duplicate_mutating_and_unclassified_logical_tuples_fail_before_launch() {
    let dup_err = parse_subagent_tool_request(
        &json!({
            "capabilities": {
                "workspaceRead": true,
                "web": false,
                "mcp": [
                    { "serverId": "docs", "tools": ["search"] },
                    { "serverId": "docs", "tools": ["search"] }
                ]
            },
            "tasks": [{ "role": "scout", "label": "Bad", "task": "Duplicate" }]
        }),
        &opts(),
    )
    .unwrap_err();
    assert!(dup_err.to_ascii_lowercase().contains("duplicate"));

    let inv = inventory();
    for (server_id, tool_name) in [("missing", "search"), ("docs", "missing"), ("docs", "publish")] {
        let err = resolve_requested_subagent_capabilities_v2(
            &SubagentRequestedCapabilities {
                workspace_read: true,
                workspace_write: false,
                shell: None,
                delegate: None,
                web: false,
                mcp: vec![SubagentRequestedMcpScope {
                    server_id: server_id.to_owned(),
                    tools: vec![tool_name.to_owned()],
                }],
                mcp_mutations: None,
            },
            &inv,
        )
        .unwrap_err();
        assert!(err.contains("unavailable") || err.contains("wrong lane"), "got: {err}");
    }
}

/// ts: host resolution injects exact bindings while the model inventory stays logical
#[test]
fn host_resolution_injects_exact_bindings_while_the_model_inventory_stays_logical() {
    let inv = inventory();
    let proj = project_requestable_subagent_mcp_inventory_v2(&inv);
    assert_eq!(
        proj,
        vec![SubagentRequestableMcpInventoryV2 { server_id: "docs".to_owned(), tools: vec!["search".to_owned()] }]
    );
    let resolved = resolve_requested_subagent_capabilities_v2(
        &SubagentRequestedCapabilities {
            workspace_read: true,
            workspace_write: true,
            shell: None,
            delegate: None,
            web: true,
            mcp: vec![SubagentRequestedMcpScope { server_id: "docs".to_owned(), tools: vec!["search".to_owned()] }],
            mcp_mutations: None,
        },
        &inv,
    )
    .unwrap();
    assert_eq!(resolved.mcp[0].connection_fingerprint, "a".repeat(64));
    assert!(resolved.workspace_write);
    assert_eq!(resolved.mcp[0].tools[0].schema_hash(), "b".repeat(64));
    assert!(resolved.mcp[0].tools[0].is_read());
    assert!(!serde_json::to_string(&proj).unwrap().contains("aaaa"));
}

/// ts: mutation resolution hard-fails stale or unavailable targets without model projection
#[test]
fn mutation_resolution_hard_fails_stale_or_unavailable_targets_without_model_projection() {
    let inv = inventory();
    let resolved = resolve_requested_subagent_capabilities_v2(
        &SubagentRequestedCapabilities {
            workspace_read: false,
            workspace_write: false,
            shell: None,
            delegate: None,
            web: false,
            mcp: Vec::new(),
            mcp_mutations: Some(vec![SubagentRequestedMcpScope {
                server_id: "docs".to_owned(),
                tools: vec!["publish".to_owned()],
            }]),
        },
        &inv,
    )
    .unwrap();
    assert!(!resolved.mcp[0].tools[0].is_read());
    assert_eq!(
        project_requestable_subagent_mcp_inventory_v2(&inv),
        vec![SubagentRequestableMcpInventoryV2 { server_id: "docs".to_owned(), tools: vec!["search".to_owned()] }]
    );
    for (server_id, tool_name) in [("missing", "publish"), ("docs", "missing"), ("docs", "search")] {
        let err = resolve_requested_subagent_capabilities_v2(
            &SubagentRequestedCapabilities {
                workspace_read: false,
                workspace_write: false,
                shell: None,
                delegate: None,
                web: false,
                mcp: Vec::new(),
                mcp_mutations: Some(vec![SubagentRequestedMcpScope {
                    server_id: server_id.to_owned(),
                    tools: vec![tool_name.to_owned()],
                }]),
            },
            &inv,
        )
        .unwrap_err();
        assert!(err.contains("stale") || err.contains("unavailable") || err.contains("wrong lane"), "got: {err}");
    }
}

/// ts: hostile inventories stay within per-scope, total, and model-context byte ceilings
#[test]
fn hostile_inventories_stay_within_per_scope_total_and_model_context_byte_ceilings() {
    let hostile: Vec<SubagentMcpScopeV2> = (0..16)
        .map(|s_idx| SubagentMcpScopeV2 {
            server_id: format!("server-{s_idx:02}"),
            connection_fingerprint: "a".repeat(64),
            tools: (0..256)
                .map(|t_idx| SubagentMcpToolScopeV2::Read {
                    tool_name: format!("tool-{t_idx:03}-{}", "x".repeat(100)),
                    schema_hash: "b".repeat(64),
                })
                .collect(),
        })
        .collect();
    let bounded = bound_subagent_mcp_inventory_v2(&hostile);
    let projection = project_requestable_subagent_mcp_inventory_v2(&hostile);
    let tool_count: usize = projection.iter().map(|s| s.tools.len()).sum();
    let name_bytes: usize =
        projection.iter().map(|s| s.server_id.len() + s.tools.iter().map(String::len).sum::<usize>()).sum();
    assert!(bounded.iter().all(|s| s.tools.len() <= 32));
    assert!(tool_count <= MAX_SUBAGENT_MODEL_MCP_TOOLS);
    assert!(name_bytes <= MAX_SUBAGENT_MODEL_MCP_NAME_BYTES);
    assert!(serde_json::to_string(&projection).unwrap().len() < 8_000);
}

/// ts: subagents can never request or receive simulator device tools
#[test]
fn subagents_can_never_request_or_receive_simulator_device_tools() {
    for extra_key in ["devices", "device", "device_open"] {
        let mut caps = json!({ "workspaceRead": true, "web": false, "mcp": [] });
        caps.as_object_mut().unwrap().insert(extra_key.into(), json!(true));
        let err = parse_subagent_tool_request(
            &json!({
                "capabilities": caps,
                "tasks": [{ "role": "scout", "label": "Device", "task": "Open a simulator." }]
            }),
            &opts(),
        )
        .unwrap_err();
        assert_eq!(err, "Invalid subagent capability request.");
    }
    let device_tools = vec!["device_list".to_owned(), "device_open".to_owned(), "device_screenshot".to_owned()];
    let root: PathBuf = std::env::temp_dir();
    for role in ["scout", "planner", "reviewer"] {
        let built = build_subagent_capability_tools(
            &root,
            "full",
            &SubagentCapabilityRequest {
                kind: "subagent".to_owned(),
                role: role.to_owned(),
                feature_policy: Some(device_tools.clone()),
                inherited_ceiling: None,
            },
            None,
        )
        .unwrap();
        assert!(built.tools.is_empty(), "{role}");
    }
}

/// ts: per-task model and effort are optional, independently revalidated, and never widen capabilities
#[test]
fn per_task_model_and_effort_are_optional_independently_revalidated_and_never_widen_capabilities() {
    let plain = parse_subagent_tool_request(
        &json!({ "tasks": [{ "role": "scout", "label": "Inspect", "task": "Inspect files" }] }),
        &opts(),
    )
    .unwrap();
    assert!(plain.tasks[0].model.is_none());
    assert!(plain.tasks[0].effort.is_none());

    let chosen = parse_subagent_tool_request(
        &json!({
            "tasks": [{
                "role": "scout",
                "label": "Inspect",
                "task": "Inspect files",
                "model": "openrouter/qwen/qwen3",
                "effort": "max"
            }]
        }),
        &opts(),
    )
    .unwrap();
    assert_eq!(chosen.tasks[0].model.as_deref(), Some("openrouter/qwen/qwen3"));
    assert_eq!(chosen.tasks[0].effort.as_deref(), Some("max"));
    assert_eq!(
        effective_subagent_task_capabilities(&chosen, &chosen.tasks[0]),
        effective_subagent_task_capabilities(&plain, &plain.tasks[0])
    );

    for invalid in [
        json!({ "model": "no-provider" }),
        json!({ "model": " anthropic/x" }),
        json!({ "model": 7 }),
        json!({ "effort": "turbo" }),
        json!({ "effort": "minimal" }),
    ] {
        let mut task = json!({ "role": "scout", "label": "Inspect", "task": "Inspect files" });
        for (k, v) in invalid.as_object().unwrap() {
            task.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        let err = parse_subagent_tool_request(&json!({ "tasks": [task] }), &opts()).unwrap_err();
        assert!(err.contains("Invalid subagent model") || err.contains("Invalid subagent effort"), "got: {err}");
    }
}
