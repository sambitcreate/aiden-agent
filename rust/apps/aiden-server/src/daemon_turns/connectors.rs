//! The person's MCP connectors in a turn: `createMcpExtension` of `packages/cli/src/mcp.ts`. A turn
//! has connections of its own, opened before its first request and closed when it ends. A connector
//! that can't be used costs only its own tools, and the person is told.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use aiden_agent_core::AgentTool;
use aiden_chat_orchestration::mcp::{McpManager, load_mcp_servers_from_value};
use aiden_core::{EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_mcp::rpc::{McpError, McpErrorKind};
use tokio_util::sync::CancellationToken;

use super::{DaemonChats, lock, read_json_optional};

/// How long a turn's connectors may take to close. A local server still running then is killed.
const CLOSE_BUDGET: Duration = Duration::from_secs(3);

/// Connections that are still closing, so a process that is about to end can wait for them.
#[derive(Debug, Default)]
pub(super) struct ClosingConnectors(Mutex<Vec<JoinHandle<()>>>);

impl ClosingConnectors {
    fn add(&self, closing: JoinHandle<()>) {
        let mut all = lock(&self.0);
        all.retain(|closing| !closing.is_finished());
        all.push(closing);
    }

    /// Waits until every connection is closed, which takes [`CLOSE_BUDGET`] at most.
    pub(super) async fn wait(&self) {
        let all = std::mem::take(&mut *lock(&self.0));
        let closed = tokio::task::spawn_blocking(move || {
            for closing in all {
                closing.join().ok();
            }
        });
        closed.await.ok();
    }
}

/// Closes a turn's connections when the turn ends, however it does (`pool.close()`). Anything still
/// connecting gives up.
pub(super) struct OpenConnectors {
    manager: Arc<McpManager>,
    closing: Option<Arc<ClosingConnectors>>,
}

impl OpenConnectors {
    pub(super) fn new(manager: Arc<McpManager>, closing: Option<Arc<ClosingConnectors>>) -> Self {
        Self { manager, closing }
    }
}

impl Drop for OpenConnectors {
    fn drop(&mut self) {
        let manager = Arc::clone(&self.manager);
        // A thread of its own: closing blocks, and the turn's own thread must not.
        let closing = std::thread::spawn(move || {
            manager.shutdown_within(CLOSE_BUDGET);
        });
        if let Some(all) = &self.closing {
            all.add(closing);
        }
    }
}

fn parse_cli_mcp_servers(value: &Value) -> Vec<aiden_mcp::server::McpServer> {
    if let Some(items) = value.as_array().or_else(|| value.get("servers").and_then(Value::as_array)) {
        let mut wrapper = Object::new();
        wrapper.insert("mcpServers", Value::Array(items.clone()));
        return load_mcp_servers_from_value(&Value::Object(wrapper));
    }
    load_mcp_servers_from_value(value)
}

/// Creates a shared [`McpManager`] pool bound to `<agentDir>/aiden-mcp.json` so daemon surfaces
/// (such as scheduled runs) reuse live MCP stdio connections instead of spawning fresh child
/// processes per run.
pub fn shared_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Arc<McpManager> {
    let mcp_path = agent_dir.join("aiden-mcp.json");
    let mcp_path_c = mcp_path.clone();
    let manager = McpManager::new(
        Arc::new(move || {
            read_json_optional(&mcp_path_c).ok().flatten().map(|v| parse_cli_mcp_servers(&v)).unwrap_or_default()
        }),
        agent_dir.join("mcp-stdio-approvals.json"),
        env.clone(),
        Arc::new(SystemClock::new()),
    )
    .with_cli_config_launches();
    Arc::new(manager)
}

/// Connections for the servers in `<agentDir>/aiden-mcp.json`; `None` when none is on. `Err` when the
/// list can't be read.
pub(super) fn load_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Result<Option<Arc<McpManager>>, String> {
    let value = read_json_optional(&agent_dir.join("aiden-mcp.json"))?;
    let any = value.is_some_and(|value| parse_cli_mcp_servers(&value).iter().any(|server| server.enabled));
    Ok(any.then(|| shared_cli_mcp_manager(agent_dir, env)))
}

/// `errorText`: one short line.
fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().take(300).collect();
    if line.is_empty() { "unknown error".to_owned() } else { line }
}

fn error_text(error: &McpError) -> String {
    if *error.kind() == McpErrorKind::Timeout { "timed out".to_owned() } else { short(error.message()) }
}

impl DaemonChats {
    /// The tools of the person's connectors for one turn, and what closes their connections after it.
    /// `Err` only when the turn was stopped meanwhile, which says nothing about the servers.
    pub(super) async fn connector_tools(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Arc<dyn AgentTool>>, Option<OpenConnectors>), String> {
        let manager = match load_cli_mcp_manager(&self.agent_dir, &self.env) {
            Ok(Some(manager)) => manager,
            Ok(None) => return Ok((Vec::new(), None)),
            Err(error) => {
                self.log_diagnostic(&format!("MCP servers unavailable ({}).", short(&error)));
                return Ok((Vec::new(), None));
            }
        };
        let open = OpenConnectors::new(Arc::clone(&manager), Some(Arc::clone(&self.closing_connectors)));
        let discovery = tokio::task::spawn_blocking(move || manager.turn_tools(None, None, false));
        // A stop ends the wait for servers that do not answer.
        let turn = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err("Generation cancelled.".to_owned()),
            turn = discovery => turn.map_err(|e| e.to_string())?,
        };
        for (id, error) in &turn.unavailable {
            let why = error_text(error);
            self.log_diagnostic(&format!("MCP {id} unavailable ({why}). Check its configuration or sign in."));
        }
        Ok((turn.tools, Some(open)))
    }
}
