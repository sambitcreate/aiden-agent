//! The agent's `list_mcp_events` (`createListMcpEventsTool`, mcp-push-events.ts).

use super::*;

/// `createListMcpEventsTool`: what the connected servers this workspace uses can push. It never
/// opens a connection.
pub(crate) fn list_mcp_events_tool(
    stores: &PortableConfigStores,
    mcp: Arc<aiden_chat_orchestration::mcp::McpManager>,
    disabled: Vec<String>,
) -> Option<aiden_tools::seam::ToolSpec> {
    use aiden_schedule::mcp_push::events_tool as events;
    let handle = scheduler_for_stores(stores)?.handle.clone();
    let mut spec = aiden_tools::seam::ToolSpec::new(
        events::LIST_MCP_EVENTS_TOOL_NAME,
        Arc::new(move |call, signal| {
            let connected = mcp.configured_servers().into_iter().filter_map(|server| {
                let offered = server.enabled && !disabled.contains(&server.id);
                let client = offered.then(|| mcp.live_client_if_connected(&server.id)).flatten()?;
                let client = Arc::new(crate::scheduled_ext::mcp_push_driver::McpClientPushAdapter(client));
                Some(events::ConnectedMcpServer { id: server.id, name: server.name, client })
            });
            let args = to_serde(&call.arguments);
            let listing = events::list_connected_mcp_events(&args, connected.collect());
            let Some(listed) = block_on(&handle, until_stopped(signal, listing)) else {
                return Err(aiden_tools::seam::ToolError::new("Listing MCP events was cancelled."));
            };
            Ok(aiden_tools::seam::ToolResult::text(format!("{listed:#}")))
        }),
    );
    spec.label = events::LIST_MCP_EVENTS_TOOL_LABEL.to_owned();
    spec.description = events::LIST_MCP_EVENTS_TOOL_DESCRIPTION.to_owned();
    spec.parameters = aiden_json::parse(&events::list_mcp_events_tool_parameters().to_string()).unwrap_or_default();
    Some(spec)
}

/// The answer of `work`, or `None` as soon as the call it is for is stopped: what `work` still waits for is
/// dropped, and it asks nothing more.
pub(super) async fn until_stopped<T>(
    signal: Option<&aiden_approvals::coordinator::AbortSignal>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    let Some(signal) = signal else { return Some(work.await) };
    let stopped = Arc::new(tokio::sync::Notify::new());
    let wake = Arc::clone(&stopped);
    let listener = signal.add_listener(move || wake.notify_one());
    if signal.aborted() {
        stopped.notify_one();
    }
    let answer = tokio::select! {
        biased;
        () = stopped.notified() => None,
        answer = work => Some(answer),
    };
    signal.remove_listener(listener);
    answer
}
