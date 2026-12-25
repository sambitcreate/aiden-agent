//! The Bots a paired desktop sees in its sidebar for this server (`remote.ts` `listBots`,
//! `remote-bots.ts` `botSignals`).

use std::sync::Arc;

use aiden_remote_host::HostError;
use aiden_remote_host::host_feed::{BotLiveSignals, HostFeedBotSignalsCache, HostFeedSource, HostFeedState};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_application::ClosureHostFeedSource;
use aiden_remote_server::bots::RemoteBotsHost;
use aiden_remote_server::bots::host_feed::{host_feed_bot_rows, listed_bot_ids};
use serde_json::Value;

use super::CliBots;

/// The chats and workspaces of `base` with this server's Bots.
pub(super) struct ServeHostFeedSource {
    base: ClosureHostFeedSource,
    bots: Arc<dyn RemoteBotsHost>,
    /// Absent while the server runs its Bots in chats: their rows then say nothing about a turn.
    signals: Option<Arc<HostFeedBotSignalsCache>>,
}

impl ServeHostFeedSource {
    pub(super) fn new(base: ClosureHostFeedSource, listed: Arc<dyn RemoteBotsHost>, bots: &Arc<CliBots>) -> Self {
        let live = Arc::clone(bots);
        let signals = bots.is_durable_active().then(|| {
            Arc::new(HostFeedBotSignalsCache::new(
                Arc::new(move |bot_id: &str| {
                    let (bots, bot_id) = (Arc::clone(&live), bot_id.to_owned());
                    Box::pin(async move { live_signals(&bots, &bot_id).await })
                }),
                None,
            ))
        });
        Self { base, bots: listed, signals }
    }

    /// Reads the Bots' turns again on the feed's next refresh.
    pub(super) fn bots_changed(&self) {
        if let Some(signals) = &self.signals {
            signals.invalidate(None);
        }
    }
}

impl HostFeedSource for ServeHostFeedSource {
    fn read(&self) -> BoxFut<'_, Result<HostFeedState, HostError>> {
        Box::pin(async move {
            let mut state = self.base.read().await?;
            let list = self.bots.list().await?;
            let live = match &self.signals {
                Some(signals) => signals.signals(&listed_bot_ids(&list)).await,
                None => std::collections::HashMap::new(),
            };
            let rows = host_feed_bot_rows(&list, &live);
            state.bots = rows.legacy;
            state.handoff_bots = Some(rows.handoffs);
            Ok(state)
        })
    }
}

/// What one Bot's row says about its conversation: how its last turn ended, whether it waits on the
/// person, and its newest reply.
async fn live_signals(bots: &CliBots, bot_id: &str) -> Result<Option<BotLiveSignals>, HostError> {
    let session = bots.durable_session_snapshot(bot_id).await.map_err(HostError::msg)?;
    let needs_you = !bots.signals().bot_needs_you(&[bot_id.to_owned()]).await.is_empty();
    let entries = ["entries", "runningEntries"].into_iter().filter_map(|key| session[key].as_array()).flatten();
    let said: Vec<&Value> = entries
        .filter(|entry| {
            entry["stopReason"] != "error"
                && matches!(entry["role"].as_str(), Some("user" | "assistant"))
                && entry["content"].as_str().is_some_and(|text| !text.trim().is_empty())
        })
        .collect();
    let reply = said.iter().rev().find(|entry| entry["role"] == "assistant");
    Ok(Some(BotLiveSignals {
        state_kind: session["status"].as_str().unwrap_or("idle").to_owned(),
        needs_you,
        last_reply_at: reply.and_then(|entry| entry["createdAt"].as_f64()),
        preview: said.last().and_then(|entry| entry["content"].as_str()).map(str::to_owned),
    }))
}
