//! port-of: main/services/context-pressure-tools.test.ts
//!
//! The two codemode cases ("the passive context estimate counts the codemode lane…" and "codemode
//! estimates also count MCP tools from servers set to Always visible") assert the `codemode` and
//! `tool_search` lane declarations, which arrive with codemode (plan §10 v0.4 "codemode, MCP in the
//! loop"); they are excluded to v0.4 in the ledger.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_chat_orchestration::generation::{ContextTool, MAX_AMBIENT_MCP_TOOLS, ambient_runtime_tool_estimate};
use aiden_json::json;
use aiden_mcp::discovery::{Dependency, McpBuiltToolsMemo};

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

#[derive(Clone)]
struct Built {
    tools: Vec<ContextTool>,
}

/// ts: declared MCP tools in the estimate are capped
#[test]
fn declared_mcp_tools_in_the_estimate_are_capped() {
    let many: Vec<ContextTool> = (0..MAX_AMBIENT_MCP_TOOLS + 50).map(mcp).collect();
    assert_eq!(ambient_runtime_tool_estimate(&many).len(), MAX_AMBIENT_MCP_TOOLS);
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
