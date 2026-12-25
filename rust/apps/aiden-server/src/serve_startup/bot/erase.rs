//! Deletes a Bot for good (`deleteEffects` in `packages/cli/src/bot-durable.ts:693-717`).

use super::super::*;
use super::authority::forget_old_limits;
use super::host::PENDING_PURGE;

impl CliBots {
    /// Deletes a Bot. First it takes no message and plans nothing more, then its turn ends, and only
    /// then is what it had removed (bot-session-service.ts:1985-2005). A deletion that fails part-way is
    /// finished at the next start.
    pub async fn delete_bot(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        self.host.bind(self);
        self.host.close(bot_id);
        self.stop_old_chats(bot_id).await;
        let deleted = self.bot_service.delete_bot(bot_id).await;
        self.bot_changed(bot_id);
        deleted
    }

    /// Removes what a deleted Bot had besides its folder and conversation. Its access goes last, so a
    /// deletion cut short never leaves a Bot that acts.
    pub(in crate::serve_startup) async fn erase_bot(self: &Arc<Self>, bot_id: &str) -> Result<(), String> {
        self.purge_messages_for_bot(bot_id)?;
        self.forget_routines(bot_id).await?;
        if let Err(error) = self.spending.forget_bot(bot_id) {
            eprintln!("aiden: Bot {bot_id} spending cleanup: {error}");
        }
        self.host.forget(bot_id);
        drop(fs::remove_file(self.host.old_session(bot_id)));
        let deleted = bot_id.to_owned();
        self.with_application(move |application| application.delete_bot(&deleted)).await?;
        forget_old_limits(&self.agent_dir, bot_id)?;
        let purge_dir = self.agent_dir.join("bots").join(PENDING_PURGE);
        ensure_private_dir_0700(&purge_dir)?;
        let purged = json!({ "botId": bot_id, "deletedAt": self.clock.now_ms() });
        atomic_json(&purge_dir.join(format!("{bot_id}.json")), &purged)
    }
}
