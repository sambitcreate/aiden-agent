//! The connectors a Bot's turn needs: every one its access names has to answer, or the turn ends with
//! that connector's name (`strict` in main/services/mcp-tool-discovery-core.ts).
//!
//! A Bot with full access may use whatever is on and answers in time, so a connector that didn't is
//! only left out; the turn says so.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_execution::{BotExecutionError, BotExecutionErrorKind, bot_execution_runtime};
use aiden_bot_runtime::bot_execution_scope::bot_execution_slot;
use aiden_bot_runtime::bot_session_service::BOT_NOTICE_ENTRY_KIND;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bot_runtime::live_projection::{BotLeftOutConnector, connectors_left_out_notice};
use aiden_bots::capability::bindings::BoundBotCustomSelection;
use aiden_bots::mcp_inventory::UNUSABLE_TOOL_LIST;
use aiden_chat_orchestration::mcp::{McpManager, McpTurnTools};
use aiden_mcp::exposure::{is_mcp_tool_hidden, mcp_server_offers_tools};
use aiden_mcp::inventory::bot_connector_inventory_server;
use aiden_mcp::server::McpServer;
use aiden_mcp::status_events::McpLiveState;

use super::authority::DesktopBotCatalog;
use super::locked;
use super::tools::DesktopBotToolContext;

/// Why a stopped run has no connectors, when its Stop gave no reason.
const STOPPED: &str = "This Bot reply was stopped.";

/// The connectors of each run of a Bot: a routine can run beside its chat.
#[derive(Default)]
pub(super) struct BotRunConnectors {
    runs: Mutex<HashMap<SessionSlot, RunConnectors>>,
    /// Conversations whose turn has just ended at a connector.
    missing: Mutex<HashSet<SessionSlot>>,
}

/// Bound once, in the run's first round (main builds a Bot's tools when a message is sent and when a
/// paused reply goes on, `registry.refresh()` in bot-extension.ts).
struct RunConnectors {
    claim_id: String,
    servers: Vec<String>,
    tools: McpTurnTools,
    told: bool,
}

impl RunConnectors {
    fn tools_of(&self, servers: &[String]) -> McpTurnTools {
        let kept = self
            .tools
            .metadata
            .iter()
            .filter(|tool| tool.identity.as_ref().is_some_and(|identity| servers.contains(&identity.server_id)));
        let metadata: Vec<_> = kept.cloned().collect();
        let names: HashSet<&str> = metadata.iter().map(|tool| tool.name.as_str()).collect();
        let tools = self.tools.tools.iter().filter(|tool| names.contains(tool.name())).cloned().collect();
        McpTurnTools { tools, metadata, ..McpTurnTools::default() }
    }
}

impl BotRunConnectors {
    /// The tools of `servers`, or the reason the turn ends. A Stop ends the wait for them.
    pub(super) async fn tools(
        &self,
        manager: &Arc<McpManager>,
        bot_id: &str,
        servers: &[String],
    ) -> Result<McpTurnTools, String> {
        let (claim_id, slot) = (current_claim(), bot_execution_slot(bot_id));
        if let Some(bound) = locked(&self.runs).get(&slot)
            && claim_id.as_ref() == Some(&bound.claim_id)
            && servers.iter().all(|server| bound.servers.contains(server))
        {
            return Ok(bound.tools_of(servers));
        }
        let tools = if servers.is_empty() {
            McpTurnTools::default()
        } else {
            let stop = bot_execution_runtime().map(|run| run.signal().clone()).unwrap_or_default();
            tokio::select! {
                biased;
                () = stop.cancelled() => return Err(stop.reason_or(STOPPED)),
                tools = manager.strict_tools_or_drop(Some(servers), None) => tools.inspect_err(|_| {
                    locked(&self.missing).insert(slot.clone());
                })?,
            }
        };
        if let Some(claim_id) = claim_id {
            let mut runs = locked(&self.runs);
            let told = runs.get(&slot).is_some_and(|bound| bound.claim_id == claim_id && bound.told);
            let bound = RunConnectors { claim_id, servers: servers.to_vec(), tools: tools.clone(), told };
            runs.insert(slot, bound);
        }
        Ok(tools)
    }

    /// Says in the transcript, once a run, which connectors a Bot with full access goes without, and
    /// tries them again for its next message. `servers` are the ones the turn has.
    pub(super) async fn tell_left_out(
        &self,
        manager: &Arc<McpManager>,
        ctx: &DesktopBotToolContext,
        bot_id: &str,
        servers: &[String],
    ) {
        // A watch only uses its own connector.
        if bot_connector_inventory_server().is_some() {
            return;
        }
        let slot = bot_execution_slot(bot_id);
        match locked(&self.runs).get_mut(&slot) {
            Some(run) if !run.told => run.told = true,
            _ => return,
        }
        let left_out = left_out(manager, &ctx.catalog, servers);
        if left_out.is_empty() {
            return;
        }
        let connectors: Vec<_> = left_out.iter().map(|(_, left_out)| left_out.clone()).collect();
        // One that sent a list Aiden can't use is connected, so there is nothing to try again.
        let away = left_out.into_iter().filter(|(_, left_out)| left_out.reason != UNUSABLE_TOOL_LIST);
        let ids: Vec<String> = away.map(|(id, _)| id).collect();
        let notice = connectors_left_out_notice(&connectors);
        let told = ctx.sessions.conversation_in(&slot).await.and_then(|conversation| {
            conversation
                .append_entry(BOT_NOTICE_ENTRY_KIND, Some(notice), Vec::new())
                .map_err(|error| error.to_string())
        });
        if let Err(error) = told {
            eprintln!("aiden-desktop: Bot {bot_id} could not say which connectors it went without: {error}");
        }
        let manager = Arc::clone(manager);
        tokio::spawn(async move {
            for id in ids {
                let id = std::slice::from_ref(&id);
                // The first try may only join a start that is about to run out of time.
                if manager.strict_tools_or_drop(Some(id), None).await.is_err()
                    && let Err(error) = manager.strict_tools_or_drop(Some(id), None).await
                {
                    let error = aiden_shared::redaction::redact_diagnostic_text(&error.to_string());
                    eprintln!("aiden-desktop: a connector is still not available to the Bots: {error}");
                }
            }
        });
    }

    /// What a failed tool build does to the run: a missing connector ends the turn.
    pub(super) fn turn_error(&self, slot: &SessionSlot, message: String) -> BotExecutionError {
        let kind = if locked(&self.missing).remove(slot) {
            BotExecutionErrorKind::ConnectorUnavailable
        } else {
            BotExecutionErrorKind::Unavailable
        };
        BotExecutionError::new(kind, message)
    }

    pub(super) fn run_ended(&self, slot: &SessionSlot) {
        locked(&self.runs).remove(slot);
    }
}

fn current_claim() -> Option<String> {
    bot_execution_runtime().map(|runtime| runtime.claim().id.clone())
}

/// The connectors a Bot without a workspace could use.
fn usable(server: &McpServer) -> bool {
    server.enabled
        && server.auth_provider.is_none()
        && !server.is_workspace_only()
        && mcp_server_offers_tools(Some(server.exposure))
}

/// The ids of the connectors a Bot could use and `wanted` picks.
pub(super) fn usable_connectors(manager: &McpManager, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let usable = manager.configured_servers().into_iter().filter(usable);
    usable.map(|server| server.id).filter(|id| wanted(id)).collect()
}

/// Whether a connector that listed `count` tools has none that is switched on.
fn offers_nothing(manager: &McpManager, server: &McpServer, count: usize) -> bool {
    // A long list is kept in part. What is missing from it may be on.
    let listed = manager.tool_list(&server.id).filter(|tools| tools.len() == count).unwrap_or_default();
    let hidden = |name: &str| is_mcp_tool_hidden(Some(server.exposure), &server.hidden_tools, name);
    listed.len() == count && listed.iter().all(|tool| hidden(&tool.name))
}

/// The connectors that are on and not among `servers`, by id, each with why. One that answered and has
/// no tools, or none that is switched on, is not missed.
fn left_out(
    manager: &McpManager,
    catalog: &DesktopBotCatalog,
    servers: &[String],
) -> Vec<(String, BotLeftOutConnector)> {
    let statuses = manager.live_statuses();
    let missing = manager.configured_servers().into_iter().filter(|s| usable(s) && !servers.contains(&s.id));
    missing
        .filter_map(|server| {
            let status = statuses.iter().find(|status| status.server_id == server.id);
            let state = status.and_then(|status| status.state);
            let tools = status.and_then(|status| status.tool_count);
            let reason = match (state, status.and_then(|status| status.error.as_deref())) {
                (Some(McpLiveState::Connected), _)
                    if tools.is_some_and(|count| offers_nothing(manager, &server, count)) =>
                {
                    return None;
                }
                (Some(McpLiveState::Failed), Some(error)) => error.to_owned(),
                (Some(McpLiveState::Connected), _) if catalog.lists_unusable_tools(&server.id) => {
                    UNUSABLE_TOOL_LIST.to_owned()
                }
                _ => "It did not answer in time.".to_owned(),
            };
            Some((server.id, BotLeftOutConnector { name: server.name, reason }))
        })
        .collect()
}

/// Connects what a Bot with chosen access was given and that is not connected yet, so one that is slow
/// to start or away ends the turn with its name, not with "access changed". A connector that the person
/// turned off or removed is not started: the admission that follows refuses it. `stop` ends the wait.
pub(super) async fn connect_chosen(
    manager: Arc<McpManager>,
    binding: Option<BoundBotCustomSelection>,
    stop: &BotSignal,
) -> Result<(), BotExecutionError> {
    let Some(binding) = binding else { return Ok(()) };
    let configured = manager.configured_servers();
    let away: Vec<String> = binding
        .connections
        .iter()
        .map(|connection| &connection.source_id)
        .filter(|id| configured.iter().any(|server| server.id == **id && usable(server)))
        .filter(|id| !manager.has_existing_connector(id))
        .cloned()
        .collect();
    if away.is_empty() {
        return Ok(());
    }
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(BotExecutionError::new(BotExecutionErrorKind::Aborted, stop.reason_or(STOPPED))),
        connected = manager.strict_tools_or_drop(Some(&away), None) => connected
            .map(drop)
            .map_err(|message| BotExecutionError::new(BotExecutionErrorKind::ConnectorUnavailable, message)),
    }
}
