//! The Bots a paired computer sees in its sidebar for this server (`remote.ts` `listBots`,
//! `remote-bots.ts` `botSignals`).

use std::collections::HashMap;
use std::sync::Arc;

use aiden_remote_host::HostError;
use aiden_remote_host::host_feed::{HostFeedSource, HostFeedState};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::workspace_application::ClosureHostFeedSource;
use aiden_remote_server::bots::RemoteBotsHost;
use aiden_remote_server::bots::host_feed::{host_feed_bot_rows, listed_bot_ids};

use super::bot::signals::CliBotSignals;

/// The chats and workspaces of `base` with this server's Bots.
pub(super) struct ServeHostFeedSource {
    base: ClosureHostFeedSource,
    bots: Arc<dyn RemoteBotsHost>,
    /// Absent while the server runs its Bots in chats: their rows then say nothing about a turn.
    signals: Option<Arc<CliBotSignals>>,
}

impl ServeHostFeedSource {
    pub(super) fn new(
        base: ClosureHostFeedSource,
        listed: Arc<dyn RemoteBotsHost>,
        signals: Option<Arc<CliBotSignals>>,
    ) -> Self {
        Self { base, bots: listed, signals }
    }
}

impl HostFeedSource for ServeHostFeedSource {
    fn read(&self) -> BoxFut<'_, Result<HostFeedState, HostError>> {
        Box::pin(async move {
            let mut state = self.base.read().await?;
            let list = self.bots.list().await?;
            let live = match &self.signals {
                Some(signals) => signals.rows.signals(&listed_bot_ids(&list)).await,
                None => HashMap::new(),
            };
            let rows = host_feed_bot_rows(&list, &live);
            state.bots = rows.legacy;
            state.handoff_bots = Some(rows.handoffs);
            Ok(state)
        })
    }
}
