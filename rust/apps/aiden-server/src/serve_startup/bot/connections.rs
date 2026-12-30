//! The connections of a durable Bot on `aiden serve`: opened before its access is read, so that a stop
//! ends the wait for one that does not answer, and named when they are away.

use aiden_bot_runtime::bot_session_service::BOT_NOTICE_ENTRY_KIND;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bot_runtime::live_projection::{BotLeftOutConnector, connectors_left_out_notice};
use aiden_bots::capability::shared::{BotNoticeDecision, BotNoticeStatus};
use aiden_bots::mcp_inventory::{BotMcpRemoteTool, BotMcpServer, UNUSABLE_TOOL_LIST};
use aiden_mcp::discovery::{MCP_DISCOVERY_DEADLINES, mcp_server_discovery_budget_ms, race_deadline};
use aiden_mcp::exposure::mcp_server_offers_tools;
use futures_util::stream::StreamExt;

use super::super::*;
use super::access::CONNECTIONS_AT_ONCE;
use super::authority::refuse_old_limits;
use super::host::locked;

/// Why each connection that is away did not answer, by id.
#[derive(Clone, Default)]
pub(in crate::serve_startup) struct AwayConnections(Arc<Mutex<HashMap<String, Away>>>);

struct Away {
    reason: String,
    /// Asked just now, before the access was read: reading it does not ask again.
    just_asked: bool,
}

impl AwayConnections {
    fn away(&self) -> std::sync::MutexGuard<'_, HashMap<String, Away>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the answer of a connection that was asked just before, if it had none to give.
    pub(super) fn just_refused(&self, id: &str) -> Option<String> {
        let mut away = self.away();
        let away = away.get_mut(id).filter(|away| away.just_asked)?;
        away.just_asked = false;
        Some(away.reason.clone())
    }

    /// Keeps what a connection answered to the reading of the Bots' access.
    pub(super) fn answered<T>(&self, id: &str, answer: &Result<T, String>) {
        self.keep(id, answer, false);
    }

    fn keep<T>(&self, id: &str, answer: &Result<T, String>, just_asked: bool) {
        match answer {
            Ok(_) => drop(self.away().remove(id)),
            Err(reason) => drop(self.away().insert(id.to_owned(), Away { reason: reason.clone(), just_asked })),
        }
    }
}

fn id_of(server: &Value) -> &str {
    server["id"].as_str().unwrap_or_default()
}

fn name_of(server: &Value) -> &str {
    server["name"].as_str().unwrap_or_else(|| id_of(server))
}

/// Main's words for work that can't go on without a connection (`mergeMcpServerDiscovery`, strict).
pub(super) fn unavailable(server: &Value, reason: &str) -> String {
    format!("MCP server \"{}\" is unavailable: {reason}", name_of(server))
}

/// The tools `server` lists within `limit_ms`. An attempt that takes longer ends.
pub(super) async fn listed_in_time(
    pool: &CliMcpPool,
    server: &Value,
    limit_ms: u64,
) -> Result<Vec<BotMcpRemoteTool>, String> {
    let label = format!("MCP server \"{}\"", name_of(server));
    race_deadline(pool.listed_tools(server), limit_ms, &label, None)
        .await
        .map_err(|error| error.message().to_owned())?
}

impl CliBots {
    /// The connections that are on and that a Bot could use.
    async fn usable_connections(&self) -> Vec<Value> {
        let servers = self.host.mcp.offered_servers().await.into_iter();
        let usable = servers.filter(|server| {
            let server = BotMcpServer::from_value(&serde_to_aiden_json(server));
            let shared = server.auth_provider.is_none() && !server.is_workspace_only();
            server.enabled && shared && mcp_server_offers_tools(Some(server.exposure))
        });
        usable.collect()
    }

    /// Opens what `bot_id` may use and is not open yet. Reading its access waits for each connection
    /// and can't be stopped; the wait happens here first, and dropping this future ends it.
    ///
    /// Every connection the person chose has to answer. One that a Bot with full access only may use is
    /// left out of the turn. Reading the access also asks the connections a Bot was not given, once each,
    /// so those are waited for here too; how they answer makes no difference to the Bot.
    pub(super) async fn open_connections(&self, bot_id: &str) -> Result<(), String> {
        let (pool, scopes, away) = (&self.host.mcp, self.catalog.mcp_scopes(), self.catalog.away());
        refuse_old_limits(&self.agent_dir, bot_id)?;
        let policy = self.capability_store.get_bot_policy(bot_id).map_err(|error| error.to_string())?;
        let chosen = policy.access_mode == "custom";
        let notice =
            self.capability_store.notice_status(CLI_BOT_OWNER_AUDIENCE_ID).map_err(|error| error.to_string())?;
        let accepted = match notice {
            BotNoticeStatus::Acknowledged { accepted_decision, .. } => {
                chosen || accepted_decision == BotNoticeDecision::ContinueFull
            }
            BotNoticeStatus::Pending => false,
        };
        if !accepted {
            // Its turn is refused, so nothing is opened for it.
            return Ok(());
        }
        let held = if chosen { self.capability_store.get_bot_binding(bot_id) } else { Ok(None) };
        let held = held.map_err(|error| error.to_string())?.map(|held| held.connections).unwrap_or_default();
        let mut asked = Vec::new();
        for server in self.usable_connections().await {
            let id = id_of(&server);
            let given = held.iter().any(|grant| grant.source_id == id);
            let ask =
                if given { !pool.is_open(id).await } else { scopes.is_unknown(id) || (!chosen && scopes.is_due(id)) };
            if ask {
                asked.push((server, given));
            }
        }
        let limit = mcp_server_discovery_budget_ms(MCP_DISCOVERY_DEADLINES);
        let answers = asked.into_iter().map(|(server, given)| async move {
            let answer = listed_in_time(pool, &server, limit).await;
            (server, given, answer)
        });
        let mut answers = futures_util::stream::iter(answers).buffer_unordered(CONNECTIONS_AT_ONCE);
        while let Some((server, given, answer)) = answers.next().await {
            away.keep(id_of(&server), &answer, !given);
            match answer {
                Ok(_) => scopes.forget_failure(id_of(&server)),
                Err(reason) if given => return Err(unavailable(&server, &reason)),
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// Keeps which connections the tools of `slot`, made for a Bot with full access and `authority`, go
    /// without.
    pub(super) async fn note_left_out(&self, slot: &SessionSlot, authority: &BotRuntimeEffectiveAuthority) {
        let mut left_out = Vec::new();
        if authority.access_mode == "full" {
            let usable = self.usable_connections().await;
            let away = self.catalog.away().away();
            let missing =
                usable.iter().filter(|server| authority.connections.iter().all(|has| has.source_id != id_of(server)));
            let scopes = self.catalog.mcp_scopes();
            // One that answered and has no tools is not missed.
            left_out.extend(missing.filter_map(|server| {
                let unusable = || scopes.lists_unusable_tools(id_of(server)).then(|| UNUSABLE_TOOL_LIST.to_owned());
                let reason = away.get(id_of(server)).map(|away| away.reason.clone()).or_else(unusable)?;
                Some(BotLeftOutConnector { name: name_of(server).to_owned(), reason })
            }));
        }
        let _ = locked(&self.host.left_out).insert(slot.clone(), left_out);
    }

    /// Says in the conversation, once a turn, which connections the turn that runs goes without.
    pub(super) async fn tell_left_out(&self, slot: &SessionSlot) {
        let left_out = locked(&self.host.left_out).get(slot).cloned().unwrap_or_default();
        if left_out.is_empty() {
            return;
        }
        let told = async {
            let conversation = self.bot_service.conversation_in(slot).await?;
            let running = conversation.running_inputs();
            let Some(turn) = running.first() else { return Ok(false) };
            // A turn that goes on after it was cut off may lack others than before.
            let names: Vec<&str> = left_out.iter().map(|connector| connector.name.as_str()).collect();
            let once = format!("{turn}:{}", names.join("\n"));
            let notice = connectors_left_out_notice(&left_out);
            self.bot_service.append_entry_in(slot, BOT_NOTICE_ENTRY_KIND, Some(notice), Some(&once)).await
        };
        if let Err(error) = told.await {
            eprintln!("aiden: Bot {} could not say which connections it went without: {error}", slot.bot_id());
        }
    }
}
