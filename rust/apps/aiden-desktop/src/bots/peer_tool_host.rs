//! The app's Bot messages behind the `message_peer` and `open_work` tools
//! (`main/services/bot-peers/host-main.ts:219-262`).

use std::sync::{Arc, Weak};

use aiden_bot_runtime::bot_execution::bot_execution_runtime;
use aiden_bot_runtime::bot_execution_scope::{BotExecutionScope, bot_execution_scope};
use aiden_bot_runtime::bot_peers_source::resolve_bot_peer_source;
use aiden_bot_runtime::harness_host::SessionSlot;
use aiden_bot_runtime::tools::BotToolCall;
use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::open_work::store::BotOpenWorkOrigin;
use aiden_bots::open_work::types::BotOpenWorkSource;
use aiden_bots::peers::authority::{BotPeerSourceAuthority, BotPeerSourceFacts, issue_bot_peer_source};
use aiden_bots::peers::service::{BotPeerMessage, BotPeerService};

use super::agent_tools::{DesktopBotPeerHost, DesktopPeerAccepted, DesktopPeerSendRequest};
use super::runtime::DesktopBotRuntime;

/// Real [`DesktopBotPeerHost`] backed by [`super::peers::DesktopBotPeersService`],
/// [`resolve_bot_peer_source`], [`issue_bot_peer_source`], and `BotPeerService::catalog`/`accept`/`exchange`.
struct DesktopBotPeerHostAdapter {
    runtime: Weak<DesktopBotRuntime>,
}

#[async_trait::async_trait]
impl DesktopBotPeerHost for DesktopBotPeerHostAdapter {
    async fn discover(&self, bot_id: &str) -> Result<serde_json::Value, String> {
        let runtime = self.runtime.upgrade().ok_or_else(|| "Bot runtime is no longer running.".to_owned())?;
        let bot_id = bot_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let peers = super::peers::DesktopBotPeersService::shared(&runtime);
            let catalog = peers.service().catalog(&bot_id)?;
            serde_json::to_value(&catalog).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn accept(
        &self,
        bot_id: &str,
        call: BotToolCall,
        request: DesktopPeerSendRequest,
    ) -> Result<DesktopPeerAccepted, String> {
        let runtime = self.runtime.upgrade().ok_or_else(|| "Bot runtime is no longer running.".to_owned())?;
        let facts = peer_source(&runtime, bot_id, &call).await?;
        let abort_signal = BotAbortSignal::new();
        if call.signal.aborted() {
            abort_signal.abort(call.signal.reason_or("This operation was aborted."));
        }
        let call_signal = call.signal.clone();
        let token = issue_bot_peer_source(BotPeerSourceAuthority {
            facts,
            signal: abort_signal,
            assert_current: Arc::new(move || {
                if call_signal.aborted() { Err(call_signal.reason_or("This operation was aborted.")) } else { Ok(()) }
            }),
        });
        let kind = request.kind.clone();
        let message = BotPeerMessage {
            peer_id: request.peer_id,
            kind: request.kind,
            title: request.title,
            text: request.text,
            exchange_id: request.exchange_id,
        };
        let owner = bot_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let peers = super::peers::DesktopBotPeersService::shared(&runtime);
            let accepted = peers.accept(token, message)?;
            let detail = peers.service().exchange(&owner, &accepted.exchange_id)?;
            let (peer_bot_id, peer_name, at) = detail
                .map(|d| (d.recipient.bot_id, d.recipient.name, d.created_at))
                .unwrap_or_else(|| (String::new(), "Bot".to_owned(), runtime.tool_ctx.clock.now_ms()));
            Ok(DesktopPeerAccepted {
                exchange_id: accepted.exchange_id,
                revision: accepted.revision,
                state: accepted.state,
                replayed: accepted.replayed,
                peer_bot_id,
                peer_name,
                kind,
                at,
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn open_work_origin(&self, bot_id: &str, call: &BotToolCall) -> Result<BotOpenWorkOrigin, String> {
        let runtime = self.runtime.upgrade().ok_or_else(|| "Bot runtime is no longer running.".to_owned())?;
        let source = peer_source(&runtime, bot_id, call).await?;
        let owner = bot_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let peers = super::peers::DesktopBotPeersService::shared(&runtime);
            peer_open_work_origin(peers.service(), &owner, source)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

/// Which exchange a peer-started run may file work under (`botPeerOpenWorkOrigin`): the lease refuses a
/// pairing the person has since changed or stopped.
fn peer_open_work_origin(
    peers: &BotPeerService,
    bot_id: &str,
    source: BotPeerSourceFacts,
) -> Result<BotOpenWorkOrigin, String> {
    let peer = source.peer.ok_or("This input is not protected peer work.")?;
    let lease = peers.execution_lease(&peer)?;
    let exchange_id = match &peer.branch_id {
        Some(branch) if peer.kind == "return" => branch.clone(),
        _ => peer.exchange_id.clone(),
    };
    let exchange = lease.revalidate().and_then(|()| peers.exchange(bot_id, &exchange_id));
    lease.release();
    let exchange = exchange?.ok_or("This peer work has no owned exchange.")?;
    let sent = exchange.direction == "sent";
    Ok(BotOpenWorkOrigin {
        request_id: source.request_id,
        source: BotOpenWorkSource::Peer {
            exchange_id,
            role: if sent { "outgoing" } else { "incoming" }.to_owned(),
            peer_bot_id: if sent { exchange.recipient } else { exchange.sender }.bot_id,
            submission_id: Some(source.submission_id),
            entry_id: Some(source.entry_id),
        },
    })
}

/// The run that made this call, checked against its accepted input (`botPeerToolSource`).
async fn peer_source(
    runtime: &DesktopBotRuntime,
    bot_id: &str,
    call: &BotToolCall,
) -> Result<BotPeerSourceFacts, String> {
    let active = bot_execution_runtime().ok_or_else(|| "Messaging needs its actual calling Bot task.".to_owned())?;
    let claim = active.claim().clone();
    if claim.bot_id != bot_id {
        return Err("This peer message belongs to another Bot.".to_owned());
    }
    let scope = bot_execution_scope(Some(bot_id));
    let task_id =
        call.task_id.clone().or_else(|| scope.as_ref().map(|s| s.task_id.clone())).unwrap_or_else(|| claim.id.clone());
    let scope_id = scope.as_ref().and_then(|s| s.scope_id.clone()).unwrap_or_else(|| claim.id.clone());
    let run_request_ids = call.request_ids().map_err(|e| e.message().to_owned())?;
    let slot = scope.as_ref().map_or_else(|| SessionSlot::main(bot_id), BotExecutionScope::slot);
    let conversation = runtime.sessions.conversation_in(&slot).await?;
    let submission = conversation.submission_by_request(&claim.request_id).map_err(|e| e.to_string())?;
    let entries = call.history().map_err(|e| e.message().to_owned())?;
    let routine_quiet = claim.delivery_quiet.unwrap_or(false);
    let resolved = resolve_bot_peer_source(
        bot_id,
        &claim,
        &task_id,
        &scope_id,
        &call.call_id,
        &run_request_ids,
        submission.as_ref(),
        &entries,
        routine_quiet,
    )?;
    Ok(BotPeerSourceFacts {
        bot_id: resolved.bot_id,
        bot_incarnation: resolved.bot_incarnation,
        claim_id: resolved.claim_id,
        request_id: resolved.request_id,
        scope_id: resolved.scope_id,
        task_id: resolved.task_id,
        call_id: resolved.call_id,
        submission_id: resolved.submission_id,
        entry_id: resolved.entry_id,
        quiet: resolved.quiet.then_some(true),
        root: resolved.root,
        peer: claim.peer.clone(),
        watch: None,
    })
}

/// The host the `message_peer` and `open_work` tools ask.
pub(super) fn peer_tool_host(runtime: &Arc<DesktopBotRuntime>) -> Arc<dyn DesktopBotPeerHost> {
    Arc::new(DesktopBotPeerHostAdapter { runtime: Arc::downgrade(runtime) })
}
