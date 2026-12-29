//! port-of: main/services/subagents/capability-profile.test.ts
use std::collections::HashSet;
use std::path::PathBuf;

use aiden_json::json;
use aiden_subagents::capability_profile::{
    AgentToolAssemblyMode, AmbientToolSources, AssembleAgentToolsInput, SUBAGENT_READ_TOOL_NAMES, SUBAGENT_ROLES,
    SubagentCapabilityRequest, assemble_agent_tools_for_mode, build_subagent_capability_tools,
    inherited_subagent_read_tool_ceiling, parse_subagent_capability_request, resolve_capability_profile,
};

fn req(role: &str) -> SubagentCapabilityRequest {
    SubagentCapabilityRequest {
        kind: "subagent".to_owned(),
        role: role.to_owned(),
        feature_policy: None,
        inherited_ceiling: None,
    }
}

/// ts: every V1 role resolves through the same positive read/search ceiling
#[test]
fn every_v1_role_resolves_through_the_same_positive_read_search_ceiling() {
    for role in SUBAGENT_ROLES {
        let profile = resolve_capability_profile(&req(role), "full").expect("resolve");
        assert_eq!(profile.tools, SUBAGENT_READ_TOOL_NAMES);
    }
}

/// ts: capabilities are the parent, role, feature, and inherited intersection
#[test]
fn capabilities_are_the_parent_role_feature_and_inherited_intersection() {
    let resolved = resolve_capability_profile(
        &SubagentCapabilityRequest {
            kind: "subagent".to_owned(),
            role: "reviewer".to_owned(),
            feature_policy: Some(vec!["read_file".to_owned(), "grep".to_owned(), "run_command".to_owned()]),
            inherited_ceiling: Some(vec!["grep".to_owned(), "glob".to_owned(), "write_file".to_owned()]),
        },
        "ask",
    )
    .expect("resolve");
    assert_eq!(resolved.tools, vec!["grep"]);

    let none_resolved = resolve_capability_profile(&req("scout"), "none").expect("resolve none");
    assert!(none_resolved.tools.is_empty());
}

/// ts: parent tool exclusions become a positive child read-tool ceiling
#[test]
fn parent_tool_exclusions_become_a_positive_child_read_tool_ceiling() {
    let excluded: HashSet<String> = ["read_file", "grep", "run_command"].into_iter().map(str::to_owned).collect();
    assert_eq!(inherited_subagent_read_tool_ceiling(Some(&excluded)), vec!["list_dir", "glob"]);
    assert_eq!(inherited_subagent_read_tool_ceiling(None), SUBAGENT_READ_TOOL_NAMES);
}

/// ts: unknown roles fail closed before workspace tool construction
#[test]
fn unknown_roles_fail_closed_before_workspace_tool_construction() {
    let err = resolve_capability_profile(&req("worker"), "full").unwrap_err();
    assert!(err.contains("Unknown subagent role"), "got: {err}");

    let nonexistent = std::env::temp_dir().join("does-not-need-to-exist");
    let err = build_subagent_capability_tools(&nonexistent, "none", &req("stale-role"), None)
        .err()
        .expect("unknown role must fail");
    assert!(err.contains("Unknown subagent role"), "got: {err}");
}

/// ts: an empty capability intersection performs no workspace construction
#[test]
fn an_empty_capability_intersection_performs_no_workspace_construction() {
    let nonexistent = std::env::temp_dir().join("deleted-or-unavailable-workspace");
    let resolved = build_subagent_capability_tools(&nonexistent, "none", &req("scout"), None).expect("empty ok");
    assert!(resolved.profile.tools.is_empty());
    assert!(resolved.tools.is_empty());
}

/// ts: malformed capability profiles and permissions fail closed
#[test]
fn malformed_capability_profiles_and_permissions_fail_closed() {
    let malformed = [
        json!(null),
        json!({}),
        json!({ "kind": "workspace", "role": "scout" }),
        json!({ "kind": "subagent", "role": "scout", "unexpected": true }),
        json!({ "kind": "subagent", "role": "scout", "featurePolicy": "read_file" }),
    ];
    for input in &malformed {
        let err = parse_subagent_capability_request(input).unwrap_err();
        assert!(err.contains("Invalid subagent capability"), "got: {err}");
    }
    let err = resolve_capability_profile(&req("scout"), "owner").unwrap_err();
    assert!(err.contains("Invalid parent workspace permission"), "got: {err}");
}

/// ts: the child builder constructs only the four permitted tool objects
#[test]
fn the_child_builder_constructs_only_the_four_permitted_tool_objects() {
    let root: PathBuf = std::env::temp_dir();
    let resolved = build_subagent_capability_tools(&root, "full", &req("planner"), None).expect("build tools");
    let names: Vec<&str> = resolved.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["read_file", "list_dir", "glob", "grep"]);
    let forbidden =
        ["edit_file", "write_file", "run_command", "computer_use", "schedule_task", "subagent", "web_search"];
    assert!(!names.iter().any(|n| forbidden.contains(n)));
}

/// ts: production assembly resolves capability tools before ambient services or factories
#[test]
fn production_assembly_resolves_capability_tools_before_ambient_services_or_factories() {
    let root = std::env::temp_dir();
    let mut ambient_reads: Vec<&'static str> = Vec::new();
    let mut mcp_hit = false;
    let mut web_hit = false;
    let mut skills_hit = false;
    let mut snapshot_hit = false;
    let mut factory_hit = false;

    let profile = req("planner");
    {
        let mut mcp = || mcp_hit = true;
        let mut web = || web_hit = true;
        let mut skills = || skills_hit = true;
        let mut snap = || snapshot_hit = true;
        let mut factory = || factory_hit = true;
        let mut sources = AmbientToolSources {
            configured_mcp_tools: &mut mcp,
            web_search_tool_for_generation: &mut web,
            skills_enabled: &mut skills,
            skill_snapshot: &mut snap,
        };
        let tools = assemble_agent_tools_for_mode(
            AssembleAgentToolsInput {
                mode: Some(AgentToolAssemblyMode::Subagent),
                workspace_root: &root,
                permission: "full",
                has_capability_profile_key: true,
                capability_profile: Some(&profile),
                create_subagent_tool: Some(&mut factory),
                owner_key: None,
            },
            &mut sources,
        )
        .expect("subagent assembly");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["read_file", "list_dir", "glob", "grep"]);
    }
    if mcp_hit {
        ambient_reads.push("mcp");
    }
    if web_hit {
        ambient_reads.push("web_search");
    }
    if skills_hit {
        ambient_reads.push("skills");
    }
    if snapshot_hit {
        ambient_reads.push("skill_snapshot");
    }
    assert!(ambient_reads.is_empty(), "no ambient service is read for a child");
    assert!(!factory_hit, "a child never constructs the subagent tool");

    for maybe_profile in [Some(&profile), None] {
        let mut mcp = || mcp_hit = true;
        let mut web = || web_hit = true;
        let mut skills = || skills_hit = true;
        let mut snap = || snapshot_hit = true;
        let mut factory = || factory_hit = true;
        let mut sources = AmbientToolSources {
            configured_mcp_tools: &mut mcp,
            web_search_tool_for_generation: &mut web,
            skills_enabled: &mut skills,
            skill_snapshot: &mut snap,
        };
        let err = assemble_agent_tools_for_mode(
            AssembleAgentToolsInput {
                mode: None,
                workspace_root: &root,
                permission: "full",
                has_capability_profile_key: true,
                capability_profile: maybe_profile,
                create_subagent_tool: Some(&mut factory),
                owner_key: None,
            },
            &mut sources,
        )
        .expect_err("non-subagent mode must reject capabilityProfile");
        assert!(err.contains("Subagent capabilities require the explicit subagent tool mode"), "got: {err}");
    }
    assert!(!mcp_hit && !web_hit && !skills_hit && !snapshot_hit && !factory_hit);
}
