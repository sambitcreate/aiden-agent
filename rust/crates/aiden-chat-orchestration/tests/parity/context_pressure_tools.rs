//! port-of: main/services/context-pressure-tools.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_chat_orchestration::generation::{
    ContextTool, GenerationContextOptions, MAX_AMBIENT_MCP_TOOLS, ambient_runtime_tool_estimate_for,
    project_chat_context_pressure,
};
use aiden_json::json;
use aiden_mcp::discovery::{Dependency, McpBuiltToolsMemo};

fn base_tool() -> ContextTool {
    ContextTool::builtin(
        "read_file",
        "Read",
        "Read a file.",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
        }),
    )
}

fn mcp(index: usize) -> ContextTool {
    ContextTool::builtin(
        format!("mcp_tool_{index}"),
        format!("Server/tool {index}"),
        format!("Remote tool {index} {}", "d".repeat(400)),
        json!({
            "type": "object",
            "properties": { "query": { "type": "string", "description": "q".repeat(200) } },
            "required": ["query"],
        }),
    )
}

fn static_tokens(tools: Vec<ContextTool>) -> f64 {
    let options = GenerationContextOptions {
        context_window: 200_000.0,
        system_prompt: "prompt".to_owned(),
        tools,
        ..GenerationContextOptions::default()
    };
    project_chat_context_pressure(&[], &options, 1_000.0).static_tokens
}

#[derive(Clone)]
struct Built {
    tools: Vec<ContextTool>,
}

/// ts: the passive context estimate counts the codemode lane in workspace turns and declared MCP tools elsewhere
#[test]
fn passive_context_estimate_counts_codemode_lane_in_workspace_turns_and_declared_mcp_tools_elsewhere() {
    let remote: Vec<ContextTool> = (0..20).map(mcp).collect();
    let without = static_tokens(vec![base_tool()]);
    let codemode = ambient_runtime_tool_estimate_for(true, &remote);
    let mut names: Vec<String> = codemode.iter().map(|t| t.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["codemode", "tool_search"]);
    let mut with_codemode = vec![base_tool()];
    with_codemode.extend(codemode);
    assert!(static_tokens(with_codemode) > without);

    let direct = ambient_runtime_tool_estimate_for(false, &remote);
    let mut with_direct = vec![base_tool()];
    with_direct.extend(direct);
    assert!(static_tokens(with_direct) - without > (20 * 100) as f64);
}

/// ts: declared MCP tools in the estimate are capped
#[test]
fn declared_mcp_tools_in_the_estimate_are_capped() {
    let many: Vec<ContextTool> = (0..MAX_AMBIENT_MCP_TOOLS + 50).map(mcp).collect();
    assert_eq!(ambient_runtime_tool_estimate_for(false, &many).len(), MAX_AMBIENT_MCP_TOOLS);
}

/// ts: peeking built MCP tools never returns tools whose lease is no longer current
#[test]
fn peeking_built_mcp_tools_never_returns_tools_whose_lease_is_no_longer_current() {
    let memo = McpBuiltToolsMemo::<Built>::new();
    let current = Arc::new(AtomicBool::new(true));
    let lease = Arc::clone(&current);
    memo.set(
        "server",
        &[Dependency::Equal(json!("client"))],
        Arc::new(move || lease.load(Ordering::SeqCst)),
        Built { tools: vec![mcp(1)] },
    );
    assert_eq!(
        memo.peek("server").map(|built| built.tools.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>()),
        Some(vec!["mcp_tool_1".to_owned()])
    );
    assert!(memo.peek("other").is_none());
    current.store(false, Ordering::SeqCst);
    assert!(memo.peek("server").is_none());
}

/// ts: codemode estimates also count MCP tools from servers set to Always visible
#[test]
fn codemode_estimates_also_count_mcp_tools_from_servers_set_to_always_visible() {
    let deferred = mcp(1);
    let mut pinned = mcp(2);
    pinned.codemode = true;
    pinned.always_declared = true;
    let mut names: Vec<String> =
        ambient_runtime_tool_estimate_for(true, &[deferred, pinned]).into_iter().map(|tool| tool.name).collect();
    names.sort();
    assert_eq!(names, vec!["codemode", "mcp_tool_2", "tool_search"]);
}
