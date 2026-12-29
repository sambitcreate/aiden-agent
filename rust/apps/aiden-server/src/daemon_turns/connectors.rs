//! The person's MCP connectors in a turn: `createMcpExtension` of `packages/cli/src/mcp.ts`. A turn
//! has connections of its own, opened before its first request and closed when it ends. A connector
//! that can't be used costs only its own tools, and the person is told.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::mcp::{McpManager, McpTurnTools, load_mcp_servers_from_value};
use aiden_core::{EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};
use aiden_mcp::rpc::{McpError, McpErrorKind};
use tokio_util::sync::CancellationToken;

use super::{DaemonChats, lock, read_json_optional};
use crate::serve_parity::mcp_and_oauth::{mcp_files_ready, mcp_turn_sign_ins};

/// How long a turn's connectors may take to close. A local server still running then is killed.
const CLOSE_BUDGET: Duration = Duration::from_secs(3);

/// How long an ending process waits for them: the budget, and a moment to kill what is left.
const CLOSE_WAIT: Duration = Duration::from_secs(4);

/// Connections that are still closing, so a process that is about to end can wait for them. Each
/// token is cancelled once its connections are closed.
#[derive(Debug, Default)]
pub(super) struct ClosingConnectors(Mutex<Vec<CancellationToken>>);

impl ClosingConnectors {
    fn add(&self, closed: CancellationToken) {
        let mut all = lock(&self.0);
        all.retain(|closed| !closed.is_cancelled());
        all.push(closed);
    }

    /// Waits until every connection is closed, but never longer than [`CLOSE_WAIT`].
    pub(super) async fn wait(&self) {
        let all = std::mem::take(&mut *lock(&self.0));
        let closed = async {
            for closed in &all {
                closed.cancelled().await;
            }
        };
        tokio::time::timeout(CLOSE_WAIT, closed).await.ok();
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
        let closed = CancellationToken::new();
        if let Some(all) = &self.closing {
            all.add(closed.clone());
        }
        // A thread of its own: closing blocks, and the turn's own thread must not.
        std::thread::spawn(move || {
            // Told also when closing panics, and before the manager itself goes.
            let _told = closed.drop_guard();
            manager.shutdown_within(CLOSE_BUDGET);
        });
    }
}

/// The servers of an `aiden-mcp.json`: a list, or an object that holds one. `Err` for anything else,
/// which main can't read as a list either (`withoutRetiredMcpServers`).
fn parse_cli_mcp_servers(value: &Value) -> Result<Vec<aiden_mcp::server::McpServer>, String> {
    let listed = |key: &str| value.get(key).and_then(Value::as_array);
    let Some(items) = value.as_array().or_else(|| listed("servers")).or_else(|| listed("mcpServers")) else {
        return Err("aiden-mcp.json does not hold a list of servers".to_owned());
    };
    let mut wrapper = Object::new();
    wrapper.insert("mcpServers", Value::Array(items.clone()));
    Ok(load_mcp_servers_from_value(&Value::Object(wrapper)))
}

/// Creates a shared [`McpManager`] pool bound to `<agentDir>/aiden-mcp.json` so daemon surfaces
/// (such as scheduled runs) reuse live MCP stdio connections instead of spawning fresh child
/// processes per run.
pub fn shared_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Arc<McpManager> {
    let mcp_path = agent_dir.join("aiden-mcp.json");
    let config_dir = agent_dir.to_path_buf();
    let manager = McpManager::new(
        Arc::new(move || {
            if !mcp_files_ready(&config_dir) {
                return Vec::new();
            }
            let value = read_json_optional(&mcp_path).ok().flatten();
            value.and_then(|value| parse_cli_mcp_servers(&value).ok()).unwrap_or_default()
        }),
        agent_dir.join("mcp-stdio-approvals.json"),
        env.clone(),
        Arc::new(SystemClock::new()),
    )
    .with_cli_config(mcp_turn_sign_ins(agent_dir));
    Arc::new(manager)
}

/// Connections for the servers in `<agentDir>/aiden-mcp.json`; `None` when none is on. `Err` when the
/// list can't be read. While an old `mcp.json` can't be moved over there is none either, and
/// [`mcp_files_ready`] says why.
pub(super) fn load_cli_mcp_manager(agent_dir: &Path, env: &EnvSnapshot) -> Result<Option<Arc<McpManager>>, String> {
    if !mcp_files_ready(agent_dir) {
        return Ok(None);
    }
    let Some(value) = read_json_optional(&agent_dir.join("aiden-mcp.json"))? else { return Ok(None) };
    let any = parse_cli_mcp_servers(&value)?.iter().any(|server| server.enabled);
    Ok(any.then(|| shared_cli_mcp_manager(agent_dir, env)))
}

/// Asks the servers (those of `ids`, or all) for their tools. `None` when `cancel` came first: a stop
/// ends the wait for servers that do not answer.
pub(super) async fn discovered_tools(
    manager: Arc<McpManager>,
    ids: Option<Vec<String>>,
    cancel: &CancellationToken,
) -> Result<Option<McpTurnTools>, String> {
    let discovery = tokio::task::spawn_blocking(move || manager.turn_tools(ids.as_deref(), None, false));
    tokio::select! {
        biased;
        () = cancel.cancelled() => Ok(None),
        turn = discovery => turn.map(Some).map_err(|e| e.to_string()),
    }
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
    ) -> Result<(McpTurnTools, Option<OpenConnectors>), String> {
        let manager = match load_cli_mcp_manager(&self.agent_dir, &self.env) {
            Ok(Some(manager)) => manager,
            Ok(None) => return Ok((McpTurnTools::default(), None)),
            Err(error) => {
                self.log_diagnostic(&format!("MCP servers unavailable ({}).", short(&error)));
                return Ok((McpTurnTools::default(), None));
            }
        };
        let open = OpenConnectors::new(Arc::clone(&manager), Some(Arc::clone(&self.closing_connectors)));
        let discovered = discovered_tools(manager, None, cancel).await?;
        let turn = discovered.ok_or_else(|| "Generation cancelled.".to_owned())?;
        for (id, error) in &turn.unavailable {
            let why = error_text(error);
            self.log_diagnostic(&format!("MCP {id} unavailable ({why}). Check its configuration or sign in."));
        }
        Ok((turn, Some(open)))
    }
}
