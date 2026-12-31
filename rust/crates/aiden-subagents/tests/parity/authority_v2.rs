//! port-of: main/services/subagents/authority-v2.test.ts
use std::collections::HashSet;

use aiden_json::json;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, ResolveSubagentCapabilitiesV2Input, SUBAGENT_AUTHORITY_VERSION,
    SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2, SubagentLaunchRequestV2, SubagentLaunchTaskV2,
    SubagentMcpDestructiveProfileV2, SubagentMcpIdempotencyProfileV2, SubagentMcpMutationClassificationV2,
    SubagentMcpMutationEffectProfileV2, SubagentMcpOpenWorldProfileV2, SubagentMcpScopeV2, SubagentMcpTaskSupportV2,
    SubagentMcpToolScopeV2, SubagentRolloutPolicyV2, WorkspaceEgressApproval, assert_subagent_launch_rollout_v2,
    create_subagent_authority_v2, intersect_subagent_budgets_v2, parse_subagent_launch_request_v2,
    resolve_subagent_capabilities_v2, subagent_capabilities_are_subset_v2, subagent_mcp_effect_profile_fingerprint_v2,
};
use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole};

fn inspect() -> SubagentCapabilitySetV2 {
    SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: false,
        shell: false,
        web: false,
        delegation: false,
        mcp: Vec::new(),
    }
}

fn mcp_conn(server_id: &str) -> String {
    match server_id {
        "linear" => "a".repeat(64),
        "notion" => "b".repeat(64),
        _ => "0".repeat(64),
    }
}

fn mcp_schema(tool_name: &str) -> String {
    match tool_name {
        "get_issue" => "c".repeat(64),
        "update_issue" => "d".repeat(64),
        "get_page" => "e".repeat(64),
        "update_page" => "f".repeat(64),
        _ => "0".repeat(64),
    }
}

fn mcp_scope(server_id: &str, tool_names: &[&str]) -> SubagentMcpScopeV2 {
    SubagentMcpScopeV2 {
        server_id: server_id.to_owned(),
        connection_fingerprint: mcp_conn(server_id),
        tools: tool_names
            .iter()
            .map(|tool_name| {
                if tool_name.starts_with("get_") {
                    SubagentMcpToolScopeV2::Read {
                        tool_name: (*tool_name).to_owned(),
                        schema_hash: mcp_schema(tool_name),
                    }
                } else {
                    let classification = SubagentMcpMutationClassificationV2::DeclaredMutating;
                    let destructive = SubagentMcpDestructiveProfileV2::Unknown;
                    let idempotency = SubagentMcpIdempotencyProfileV2::NotDeclared;
                    let open_world = SubagentMcpOpenWorldProfileV2::Unknown;
                    let task_support = SubagentMcpTaskSupportV2::Forbidden;
                    let fingerprint = subagent_mcp_effect_profile_fingerprint_v2(
                        classification,
                        destructive,
                        idempotency,
                        open_world,
                        task_support,
                    );
                    SubagentMcpToolScopeV2::Mutating {
                        tool_name: (*tool_name).to_owned(),
                        schema_hash: mcp_schema(tool_name),
                        effect_profile: SubagentMcpMutationEffectProfileV2 {
                            classification,
                            destructive,
                            idempotency,
                            open_world,
                            task_support,
                            fingerprint,
                        },
                    }
                }
            })
            .collect(),
    }
}

fn everything() -> SubagentCapabilitySetV2 {
    SubagentCapabilitySetV2 {
        workspace_read: true,
        workspace_write: true,
        shell: true,
        web: true,
        delegation: true,
        mcp: vec![mcp_scope("linear", &["get_issue", "update_issue"])],
    }
}

fn rollout_closed() -> SubagentRolloutPolicyV2 {
    SubagentRolloutPolicyV2 {
        background: false,
        fork: false,
        workspace_write: false,
        shell: false,
        web: false,
        mcp: false,
        delegation: false,
    }
}

fn default_budget() -> SubagentBudgetV2 {
    SubagentBudgetV2 {
        deadline_ms: 60_000,
        max_turns: 24,
        max_tool_calls: 64,
        max_output_chars: 120_000,
        max_tokens: 200_000,
        max_launches: 8,
        max_depth: 2,
        max_active: 4,
        max_queued: 8,
        max_network_operations: 16,
    }
}

fn request_struct() -> SubagentLaunchRequestV2 {
    SubagentLaunchRequestV2 {
        version: SUBAGENT_AUTHORITY_VERSION,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        capabilities: inspect(),
        limits: default_budget(),
        tasks: vec![SubagentLaunchTaskV2 {
            role: SubagentRole::Reviewer,
            label: "Review".to_owned(),
            task: "Review the authority boundary.".to_owned(),
        }],
    }
}

fn request_json() -> aiden_json::Value {
    serde_json::to_value(request_struct()).expect("serialize").into()
}

fn authority_input() -> CreateSubagentAuthorityV2Input {
    CreateSubagentAuthorityV2Input {
        grant_id: "grant-1".to_owned(),
        tree_root_id: "tree-1".to_owned(),
        run_id: "run-1".to_owned(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "generation-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        workspace_revision: "workspace-revision-1".to_owned(),
        owner_document_id: "document-1".to_owned(),
        provider_fingerprint: "provider-fingerprint".to_owned(),
        model_fingerprint: "model-fingerprint".to_owned(),
        context_revision: "context-revision".to_owned(),
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "high".to_owned(),
        capabilities: inspect(),
        budgets: default_budget(),
        expires_at: 10_000,
    }
}

struct SeededRng(u32);
impl SeededRng {
    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(self.0) / 4_294_967_296.0
    }
}

fn random_capability_set(rng: &mut SeededRng) -> SubagentCapabilitySetV2 {
    let mut mcp = Vec::new();
    for (server_id, tools) in
        [("linear", &["get_issue", "update_issue"][..]), ("notion", &["get_page", "update_page"][..])]
    {
        let picked: Vec<&str> = tools.iter().copied().filter(|_| rng.next_f64() < 0.5).collect();
        if !picked.is_empty() {
            mcp.push(mcp_scope(server_id, &picked));
        }
    }
    SubagentCapabilitySetV2 {
        workspace_read: rng.next_f64() < 0.5,
        workspace_write: rng.next_f64() < 0.5,
        shell: rng.next_f64() < 0.5,
        web: rng.next_f64() < 0.5,
        delegation: rng.next_f64() < 0.5,
        mcp,
    }
}

fn narrow_capabilities(source: &SubagentCapabilitySetV2, mask: &SubagentCapabilitySetV2) -> SubagentCapabilitySetV2 {
    let mask_pairs: HashSet<String> = mask
        .mcp
        .iter()
        .flat_map(|s| {
            s.tools.iter().map(move |t| {
                format!(
                    "{}\0{}\0{}\0{}\0{}",
                    s.server_id,
                    s.connection_fingerprint,
                    t.tool_name(),
                    t.schema_hash(),
                    if t.is_read() { "read" } else { "mutating" }
                )
            })
        })
        .collect();
    SubagentCapabilitySetV2 {
        workspace_read: source.workspace_read && mask.workspace_read,
        workspace_write: source.workspace_write && mask.workspace_write,
        shell: source.shell && mask.shell,
        web: source.web && mask.web,
        delegation: source.delegation && mask.delegation,
        mcp: source
            .mcp
            .iter()
            .filter_map(|s| {
                let narrowed: Vec<_> = s
                    .tools
                    .iter()
                    .filter(|t| {
                        let key = format!(
                            "{}\0{}\0{}\0{}\0{}",
                            s.server_id,
                            s.connection_fingerprint,
                            t.tool_name(),
                            t.schema_hash(),
                            if t.is_read() { "read" } else { "mutating" }
                        );
                        mask_pairs.contains(&key)
                    })
                    .cloned()
                    .collect();
                if narrowed.is_empty() {
                    None
                } else {
                    Some(SubagentMcpScopeV2 {
                        server_id: s.server_id.clone(),
                        connection_fingerprint: s.connection_fingerprint.clone(),
                        tools: narrowed,
                    })
                }
            })
            .collect(),
    }
}

/// ts: V2 launch parsing is exact, bounded, and independently revalidates V1 tasks
#[test]
fn v2_launch_parsing_is_exact_bounded_and_independently_revalidates_v1_tasks() {
    assert_eq!(parse_subagent_launch_request_v2(&request_json()).expect("valid"), request_struct());

    let mut with_extra = request_json();
    with_extra.as_object_mut().unwrap().insert("extra", json!(true));
    assert!(parse_subagent_launch_request_v2(&with_extra).unwrap_err().contains("launch"));

    let mut bad_cap = request_json();
    bad_cap
        .as_object_mut()
        .unwrap()
        .get_mut("capabilities")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("shell", json!("yes"));
    assert!(parse_subagent_launch_request_v2(&bad_cap).unwrap_err().contains("capability"));

    let mut bad_role = request_json();
    bad_role
        .as_object_mut()
        .unwrap()
        .insert("tasks", json!([{ "role": "worker", "label": "Escalate", "task": "Gain tools." }]));
    assert!(parse_subagent_launch_request_v2(&bad_role).unwrap_err().contains("Unknown subagent role"));

    let mut bad_depth = request_json();
    bad_depth.as_object_mut().unwrap().get_mut("limits").unwrap().as_object_mut().unwrap().insert("maxDepth", json!(3));
    assert!(parse_subagent_launch_request_v2(&bad_depth).unwrap_err().contains("depth budget"));
}

/// ts: capability resolution is a monotonic positive intersection
#[test]
fn capability_resolution_is_a_monotonic_positive_intersection() {
    let all = everything();
    let effective = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &inspect(),
        rollout: rollout_closed(),
        user_grant: &all,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::Unavailable,
    })
    .expect("resolve");
    assert_eq!(effective, inspect());
    assert!(subagent_capabilities_are_subset_v2(&effective, &all));
    assert!(!subagent_capabilities_are_subset_v2(&all, &effective));

    let mut ro = rollout_closed();
    ro.workspace_write = true;
    ro.shell = true;
    let none_eff = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &all,
        workspace_permission: "none",
        workspace_egress_approval: WorkspaceEgressApproval::Unavailable,
    })
    .expect("resolve none");
    assert_eq!(
        none_eff,
        SubagentCapabilitySetV2 {
            workspace_read: false,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        }
    );
}

/// ts: randomized capability intersections can only preserve or narrow authority
#[test]
fn randomized_capability_intersections_can_only_preserve_or_narrow_authority() {
    let mut rng = SeededRng(0xa1de_0002);
    for iteration in 0..512 {
        let requested = random_capability_set(&mut rng);
        let root = random_capability_set(&mut rng);
        let parent = random_capability_set(&mut rng);
        let role = random_capability_set(&mut rng);
        let user_grant = random_capability_set(&mut rng);
        let ro = SubagentRolloutPolicyV2 {
            background: rng.next_f64() < 0.5,
            fork: rng.next_f64() < 0.5,
            workspace_write: rng.next_f64() < 0.5,
            shell: rng.next_f64() < 0.5,
            web: rng.next_f64() < 0.5,
            mcp: rng.next_f64() < 0.5,
            delegation: rng.next_f64() < 0.5,
        };
        let p = rng.next_f64();
        let ws_perm = if p < 0.25 {
            "none"
        } else if p < 0.5 {
            "ask"
        } else {
            "full"
        };
        let effective = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
            requested: &requested,
            root: &root,
            parent: &parent,
            role: &role,
            rollout: ro,
            user_grant: &user_grant,
            workspace_permission: ws_perm,
            workspace_egress_approval: WorkspaceEgressApproval::PerCall,
        })
        .expect("resolve");
        for source in [&requested, &root, &parent, &role, &user_grant] {
            assert!(
                subagent_capabilities_are_subset_v2(&effective, source),
                "iteration {iteration} widened beyond an input ceiling"
            );
        }
        let mask = random_capability_set(&mut rng);
        let narrowed_root = narrow_capabilities(&root, &mask);
        let after = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
            requested: &requested,
            root: &narrowed_root,
            parent: &parent,
            role: &role,
            rollout: ro,
            user_grant: &user_grant,
            workspace_permission: ws_perm,
            workspace_egress_approval: WorkspaceEgressApproval::PerCall,
        })
        .expect("resolve narrowed");
        assert!(
            subagent_capabilities_are_subset_v2(&after, &effective),
            "iteration {iteration} gained authority after narrowing root"
        );
    }
}

/// ts: randomized budget intersections never exceed any contributing ceiling
#[test]
fn randomized_budget_intersections_never_exceed_any_contributing_ceiling() {
    let mut rng = SeededRng(0xb0d6_e700);
    for iteration in 0..512 {
        let count = 2 + (rng.next_f64() * 6.0) as usize;
        let budgets: Vec<SubagentBudgetV2> = (0..count)
            .map(|_| SubagentBudgetV2 {
                deadline_ms: 1 + (rng.next_f64() * 86_400_000.0) as u64,
                max_turns: 1 + (rng.next_f64() * 128.0) as u32,
                max_tool_calls: 1 + (rng.next_f64() * 512.0) as u32,
                max_output_chars: 1 + (rng.next_f64() * 1_000_000.0) as u32,
                max_tokens: 1 + (rng.next_f64() * 10_000_000.0) as u64,
                max_launches: 1 + (rng.next_f64() * 64.0) as u32,
                max_depth: 1 + (rng.next_f64() * 2.0) as u32,
                max_active: 1 + (rng.next_f64() * 32.0) as u32,
                max_queued: 1 + (rng.next_f64() * 32.0) as u32,
                max_network_operations: 1 + (rng.next_f64() * 512.0) as u32,
            })
            .collect();
        let effective = intersect_subagent_budgets_v2(&budgets).expect("intersect");
        for ceiling in &budgets {
            assert!(effective.deadline_ms <= ceiling.deadline_ms, "iter {iteration}");
            assert!(effective.max_turns <= ceiling.max_turns, "iter {iteration}");
            assert!(effective.max_tool_calls <= ceiling.max_tool_calls, "iter {iteration}");
            assert!(effective.max_output_chars <= ceiling.max_output_chars, "iter {iteration}");
            assert!(effective.max_tokens <= ceiling.max_tokens, "iter {iteration}");
            assert!(effective.max_launches <= ceiling.max_launches, "iter {iteration}");
            assert!(effective.max_depth <= ceiling.max_depth, "iter {iteration}");
            assert!(effective.max_active <= ceiling.max_active, "iter {iteration}");
            assert!(effective.max_queued <= ceiling.max_queued, "iter {iteration}");
            assert!(effective.max_network_operations <= ceiling.max_network_operations, "iter {iteration}");
        }
    }
}

/// ts: exact MCP scopes intersect by server and tool identity
#[test]
fn exact_mcp_scopes_intersect_by_server_and_tool_identity() {
    let all = everything();
    let mut ro = rollout_closed();
    ro.mcp = true;
    let mut user_grant = all.clone();
    user_grant.mcp = vec![mcp_scope("linear", &["get_issue"])];
    let effective = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &user_grant,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::PerCall,
    })
    .expect("resolve");
    assert_eq!(effective.mcp, vec![mcp_scope("linear", &["get_issue"])]);
    assert!(subagent_capabilities_are_subset_v2(&effective, &all));

    let mut drifted_scope = mcp_scope("linear", &["get_issue"]);
    drifted_scope.connection_fingerprint = "9".repeat(64);
    let mut drifted_grant = all.clone();
    drifted_grant.mcp = vec![drifted_scope];
    let drifted = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &drifted_grant,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::PerCall,
    })
    .expect("resolve drifted");
    assert!(drifted.mcp.is_empty());
}

/// ts: mutating MCP authority binds every effect profile field and recomputed fingerprint
#[test]
fn mutating_mcp_authority_binds_every_effect_profile_field_and_recomputed_fingerprint() {
    let mutating = mcp_scope("linear", &["update_issue"]);
    let (tool_name, schema_hash, effect_profile) = match &mutating.tools[0] {
        SubagentMcpToolScopeV2::Mutating { tool_name, schema_hash, effect_profile } => {
            (tool_name.clone(), schema_hash.clone(), effect_profile.clone())
        }
        _ => panic!("expected mutating tool"),
    };
    let drifted_fp = subagent_mcp_effect_profile_fingerprint_v2(
        effect_profile.classification,
        SubagentMcpDestructiveProfileV2::Destructive,
        effect_profile.idempotency,
        effect_profile.open_world,
        effect_profile.task_support,
    );
    let drifted = SubagentMcpScopeV2 {
        server_id: mutating.server_id.clone(),
        connection_fingerprint: mutating.connection_fingerprint.clone(),
        tools: vec![SubagentMcpToolScopeV2::Mutating {
            tool_name: tool_name.clone(),
            schema_hash: schema_hash.clone(),
            effect_profile: SubagentMcpMutationEffectProfileV2 {
                destructive: SubagentMcpDestructiveProfileV2::Destructive,
                fingerprint: drifted_fp,
                ..effect_profile.clone()
            },
        }],
    };
    let mut all_mut = everything();
    all_mut.mcp = vec![mutating.clone()];
    let mut user_grant = everything();
    user_grant.mcp = vec![drifted];
    let mut ro = rollout_closed();
    ro.mcp = true;
    let effective = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all_mut,
        root: &all_mut,
        parent: &all_mut,
        role: &all_mut,
        rollout: ro,
        user_grant: &user_grant,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::PerCall,
    })
    .expect("resolve");
    assert!(effective.mcp.is_empty());

    let mut bad_req = request_struct();
    bad_req.capabilities.mcp = vec![SubagentMcpScopeV2 {
        server_id: mutating.server_id,
        connection_fingerprint: mutating.connection_fingerprint,
        tools: vec![SubagentMcpToolScopeV2::Mutating {
            tool_name,
            schema_hash,
            effect_profile: SubagentMcpMutationEffectProfileV2 { fingerprint: "0".repeat(64), ..effect_profile },
        }],
    }];
    let bad_json: aiden_json::Value = serde_json::to_value(bad_req).unwrap().into();
    let err = parse_subagent_launch_request_v2(&bad_json).unwrap_err();
    assert!(err.contains("stale") || err.contains("profile"), "unexpected error: {err}");
}

/// ts: workspace read plus any outbound capability requires a combined grant
#[test]
fn workspace_read_plus_any_outbound_capability_requires_a_combined_grant() {
    let all = everything();
    let mut ro = rollout_closed();
    ro.web = true;
    let err = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &all,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::Unavailable,
    })
    .unwrap_err();
    assert!(err.contains("combined grant"), "got: {err}");
}

/// ts: workspace write requires both rollout and a per-call approval grant
#[test]
fn workspace_write_requires_both_rollout_and_a_per_call_approval_grant() {
    let all = everything();
    let mut ro = rollout_closed();
    ro.workspace_write = true;
    let without = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &all,
        workspace_permission: "full",
        workspace_egress_approval: WorkspaceEgressApproval::Unavailable,
    })
    .expect("without approval");
    assert!(!without.workspace_write);

    let approved = resolve_subagent_capabilities_v2(&ResolveSubagentCapabilitiesV2Input {
        requested: &all,
        root: &all,
        parent: &all,
        role: &all,
        rollout: ro,
        user_grant: &all,
        workspace_permission: "ask",
        workspace_egress_approval: WorkspaceEgressApproval::PerCall,
    })
    .expect("approved");
    assert!(approved.workspace_write);
    assert!(!approved.shell);
    assert!(!approved.delegation);
}

/// ts: rollout denies background and fork independently
#[test]
fn rollout_denies_background_and_fork_independently() {
    let ro = rollout_closed();
    assert_subagent_launch_rollout_v2(SubagentExecutionModeV2::Foreground, SubagentContextModeV2::Fresh, ro)
        .expect("fg fresh ok");
    let bg_err =
        assert_subagent_launch_rollout_v2(SubagentExecutionModeV2::Background, SubagentContextModeV2::Fresh, ro)
            .unwrap_err();
    assert!(bg_err.contains("Background"), "got: {bg_err}");
    let fork_err =
        assert_subagent_launch_rollout_v2(SubagentExecutionModeV2::Foreground, SubagentContextModeV2::Fork, ro)
            .unwrap_err();
    assert!(fork_err.contains("Forked"), "got: {fork_err}");
}

/// ts: authority records are deeply immutable and budgets only narrow
#[test]
fn authority_records_are_deeply_immutable_and_budgets_only_narrow() {
    let b = default_budget();
    let narrowed = intersect_subagent_budgets_v2(&[b.clone(), SubagentBudgetV2 { max_turns: 10, max_depth: 1, ..b }])
        .expect("narrow");
    assert_eq!(narrowed.max_turns, 10);
    assert_eq!(narrowed.max_depth, 1);

    let mut inp = authority_input();
    inp.budgets = narrowed.clone();
    let authority = create_subagent_authority_v2(inp).expect("create authority");
    assert_eq!(authority.budgets.max_turns, 10);

    let mut bad_direct = authority_input();
    bad_direct.parent_run_id = Some("run-parent".to_owned());
    bad_direct.budgets = narrowed;
    assert!(create_subagent_authority_v2(bad_direct).unwrap_err().contains("direct subagent"));

    let mut bad_self = authority_input();
    bad_self.depth = 2;
    bad_self.parent_run_id = Some("run-1".to_owned());
    assert!(create_subagent_authority_v2(bad_self).unwrap_err().contains("own parent"));
}

/// rust-only: the store's own tests hold main's `parseSubagentAuthorityV2` to this.
#[test]
fn a_stored_authority_of_another_version_or_with_unknown_keys_is_refused() {
    let authority = create_subagent_authority_v2(authority_input()).unwrap();
    let saved = serde_json::to_value(&authority).unwrap();
    let read = |value: &serde_json::Value| serde_json::from_value::<SubagentAuthorityV2>(value.clone());
    assert_eq!(read(&saved).unwrap(), authority);
    for (at, key, value) in [
        ("", "version", serde_json::json!(3)),
        ("", "sandbox", serde_json::json!("strict")),
        ("", "parentRunId", serde_json::Value::Null),
        ("", "depth", serde_json::json!(9)),
        ("/capabilities", "camera", serde_json::json!(true)),
        ("/budgets", "maxCost", serde_json::json!(5)),
        ("/budgets", "maxTurns", serde_json::json!(0)),
    ] {
        let mut changed = saved.clone();
        changed.pointer_mut(at).unwrap()[key] = value;
        assert!(read(&changed).is_err(), "{at}/{key}");
    }
}

/// ts: authority creation rejects every malformed or unknown thinking level
#[test]
fn authority_creation_rejects_every_malformed_or_unknown_thinking_level() {
    for bad in ["", "ultra", "HIGH", "none"] {
        let mut inp = authority_input();
        inp.thinking_level = bad.to_owned();
        let err = create_subagent_authority_v2(inp).unwrap_err();
        assert!(err.contains("authority fields"), "bad={bad}, err={err}");
    }
    for valid in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
        let mut inp = authority_input();
        inp.thinking_level = valid.to_owned();
        let created = create_subagent_authority_v2(inp).expect("valid thinking level");
        assert_eq!(created.thinking_level, valid);
    }
}
