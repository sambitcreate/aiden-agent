//! Stopping the work between Bots that one Bot's input started or answers (`hasSource`, `stopSource`
//! and `abortBotLeases` of `main/services/bot-peers/service.ts`).

use std::collections::HashSet;

use super::{BotPeerHostIdentity, BotPeerService, ExchangeRecord, PeerServiceInner, RootRecord, new_uuid};

/// Requests a request may start in turn.
const DEEPEST_REQUEST: usize = 3;

impl PeerServiceInner {
    pub(super) fn abort_bot_leases(&self, bot_id: &str) {
        for lease in self.leases.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if lease.bots.contains(bot_id) {
                lease.signal.abort("An owning Bot paused or retired this peer work.");
            }
        }
    }
}

fn started_by(root: &RootRecord, bot: &BotPeerHostIdentity, request_ids: &HashSet<&str>) -> bool {
    root.retired != Some(true)
        && root.source.bot_incarnation == bot.incarnation
        && root.source.bot_id == bot.bot_id
        && (request_ids.contains(root.source.request_id.as_str())
            || request_ids.contains(root.source.root.request_id.as_str()))
}

fn delivered_as(row: &ExchangeRecord, bot: &BotPeerHostIdentity, request_ids: &HashSet<&str>) -> bool {
    let ours = |side: &BotPeerHostIdentity, retired: Option<bool>, request_id: &str| {
        retired != Some(true)
            && side.incarnation == bot.incarnation
            && side.bot_id == bot.bot_id
            && request_ids.contains(request_id)
    };
    ours(&row.recipient, row.recipient_retired, &row.delivery.request_id)
        || ours(&row.sender, row.sender_retired, &row.returning.request_id)
}

impl BotPeerService {
    /// End the requests `bot_id` takes part in that run now: it was paused.
    pub fn abort_bot_leases(&self, bot_id: &str) {
        self.inner.abort_bot_leases(bot_id);
    }

    /// Whether one of these inputs of `bot_id` started work for another Bot, or answers one.
    pub fn has_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String> {
        let bot = self.inner.owner(bot_id).map_err(|e| e.message)?;
        let ids: HashSet<&str> = request_ids.iter().map(String::as_str).collect();
        let (state, _) = self.inner.load().map_err(|e| e.message)?;
        Ok(state.roots.iter().any(|root| started_by(root, &bot, &ids))
            || state.exchanges.iter().any(|row| delivered_as(row, &bot, &ids)))
    }

    /// Stop the requests these inputs of `bot_id` started, and those that came from them, wherever they
    /// run. `false` when there are none.
    pub fn stop_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String> {
        let bot = self.inner.owner(bot_id).map_err(|e| e.message)?;
        let ids: HashSet<&str> = request_ids.iter().map(String::as_str).collect();
        let (roots, branches) = {
            let _serial = self.inner.serial.lock().unwrap_or_else(|e| e.into_inner());
            let (mut state, mut previous) = self.inner.load().map_err(|e| e.message)?;
            let roots: HashSet<String> =
                state.roots.iter().filter(|root| started_by(root, &bot, &ids)).map(|root| root.id.clone()).collect();
            let mut branches: HashSet<String> =
                state.exchanges.iter().filter(|row| delivered_as(row, &bot, &ids)).map(|row| row.id.clone()).collect();
            for _ in 0..DEEPEST_REQUEST {
                for row in &state.exchanges {
                    if row.parent_exchange_id.as_ref().is_some_and(|parent| branches.contains(parent)) {
                        branches.insert(row.id.clone());
                    }
                }
            }
            let at = self.inner.now().map_err(|e| e.message)?;
            let mut changed = !roots.is_empty();
            for root in state.roots.iter_mut().filter(|root| roots.contains(&root.id)) {
                root.closed = true;
            }
            for row in &mut state.exchanges {
                if (roots.contains(&row.root_id) || branches.contains(&row.id))
                    && row.result.is_none()
                    && (row.kind == "request" || row.kind == "question")
                {
                    row.state = "stopping".to_owned();
                    row.updated_at = at;
                    row.revision = new_uuid();
                    changed = true;
                }
            }
            if changed {
                self.inner.save(&mut state, &mut previous, &|| Ok(()), &|| true).map_err(|e| e.message)?;
            }
            (roots, branches)
        };
        for lease in self.inner.leases.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if roots.contains(&lease.root_id) || !lease.branches.is_disjoint(&branches) {
                lease.signal.abort("The initiating task stopped.");
            }
        }
        Ok(!roots.is_empty() || !branches.is_empty())
    }
}
