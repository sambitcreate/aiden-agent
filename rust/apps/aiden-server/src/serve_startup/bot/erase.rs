//! Deletes a Bot for good (`deleteEffects` in `packages/cli/src/bot-durable.ts:693-717`).

use aiden_bot_runtime::bot_session_service::bot_session_deletion_pending;

use super::super::routine_host::blocking;
use super::super::*;
use super::authority::forget_old_limits;
use super::host::PENDING_PURGE;
use super::inventory::blocking_here;
use super::old_folder::{remove_file, remove_old_folder};

impl CliBots {
    /// Deletes a Bot. First it takes no message and plans nothing more, then its turn ends, and only
    /// then is what it had removed (bot-session-service.ts:1985-2005). A deletion that fails part-way is
    /// finished at the next start.
    ///
    /// Its files are found by its id, so an id no Bot has removes nothing: on a disk that takes `BOT:1`
    /// for `bot:1` it could be another Bot's folder. When the list of Bots can't be read, the deletion
    /// starts, fails there and stays pending.
    pub async fn delete_bot(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        let unknown = self.bot_store.stored_ids().is_ok_and(|ids| !ids.iter().any(|id| id == bot_id));
        if unknown && !bot_session_deletion_pending(&self.agent_dir, bot_id)? {
            return Ok(());
        }
        self.host.bind(self);
        self.host.close(bot_id);
        self.stop_old_chats(bot_id).await;
        let deleted = self.bot_service.delete_bot(bot_id).await;
        self.bot_changed(bot_id);
        deleted
    }

    /// Ends what still writes into the folder of a Bot that is being deleted, before it is removed: a
    /// message to the person that is saved right now is waited for, and a later one writes nothing.
    pub(in crate::serve_startup) async fn stop_writing(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        let (deliveries, bot_id) = (Arc::clone(&self.deliveries), bot_id.to_owned());
        blocking(move || deliveries.forget_bot(&bot_id)).await
    }

    /// Removes what a deleted Bot had besides its session. Its access goes before the folder an earlier
    /// version of this server gave it. An error keeps the deletion pending, for the next start to finish.
    pub(in crate::serve_startup) async fn erase_bot(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        self.ensure_init().await?;
        self.forget_messages(bot_id)?;
        self.forget_routines(bot_id).await?;
        if let Err(error) = self.spending.forget_bot(bot_id) {
            eprintln!("aiden: Bot {bot_id} spending cleanup: {error}");
        }
        self.host.forget(bot_id);
        let deleted = bot_id.to_owned();
        self.with_application(move |application| application.delete_bot(&deleted)).await?;
        // The Bot is gone, so nothing is held back by what such a file says. The person is told.
        if let Err(error) = forget_old_limits(&self.agent_dir, bot_id) {
            eprintln!("aiden: the old access limits of the deleted Bot {bot_id} could not be removed: {error}");
        }
        // What an earlier version of this server kept.
        remove_file(&self.host.old_session(bot_id))?;
        blocking_here(|| remove_old_folder(&self.agent_dir.join("bots"), bot_id))?;
        let purge_dir = self.agent_dir.join("bots").join(PENDING_PURGE);
        ensure_private_dir_0700(&purge_dir)?;
        let purged = json!({ "botId": bot_id, "deletedAt": self.clock.now_ms() });
        atomic_json(&purge_dir.join(format!("{bot_id}.json")), &purged)
    }
}

#[cfg(test)]
mod tests;
