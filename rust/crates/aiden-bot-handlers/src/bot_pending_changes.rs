//! IPC handler for retiring pending Bot settings changes (`bots:pendingChanges:retired`).
//! Port of `main/handlers/bot-pending-changes.ts`.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_bots::routine_models::parse_bot_routine_model_id;
use async_trait::async_trait;

use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel name for pending-change retirement checks.
pub const BOT_PENDING_CHANGES_RETIRED_CHANNEL: &str = "bots:pendingChanges:retired";

/// Host port for `register_bot_pending_change_cleanup`.
#[async_trait]
pub trait BotPendingChangeCleanupPort: Send + Sync {
    async fn initialize(&self) -> IpcResult<()>;
    async fn stored_ids(&self) -> IpcResult<Vec<String>>;
    async fn absent_authorities(&self, ids: &[String]) -> IpcResult<Vec<String>>;
}

/// Register `bots:pendingChanges:retired`.
/// Raw identities plus authenticated authority distinguish deletion from a filtered/corrupt list.
pub fn register_bot_pending_change_cleanup<R: HandlerRegistrar>(
    registrar: &mut R,
    port: Arc<dyn BotPendingChangeCleanupPort>,
) {
    registrar.register(
        BOT_PENDING_CHANGES_RETIRED_CHANNEL,
        Arc::new(move |owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let current = || -> IpcResult<()> {
                    if owner.is_destroyed() {
                        return Err("The application document is no longer active.".to_owned());
                    }
                    Ok(())
                };
                current()?;
                let Some(items) = input.as_array() else {
                    return Err("Invalid saved-change identities.".to_owned());
                };
                if items.len() > 256 {
                    return Err("Invalid saved-change identities.".to_owned());
                }
                let mut ids = Vec::with_capacity(items.len());
                let mut seen = HashSet::with_capacity(items.len());
                for item in items {
                    let Some(raw) = item.as_str() else {
                        return Err("Invalid saved-change identities.".to_owned());
                    };
                    if !seen.insert(raw) {
                        return Err("Invalid saved-change identities.".to_owned());
                    }
                    ids.push(parse_bot_routine_model_id(raw)?);
                }
                port.initialize().await?;
                current()?;
                let stored: HashSet<String> = port.stored_ids().await?.into_iter().collect();
                current()?;
                let absent = port.absent_authorities(&ids).await?;
                current()?;
                if absent.iter().any(|id| !ids.contains(id)) {
                    return Err("Invalid absent authority identity.".to_owned());
                }
                let retired: Vec<String> = absent.into_iter().filter(|id| !stored.contains(id)).collect();
                aiden_json::to_value(&retired).map_err(|e| e.to_string())
            })
        }),
    );
}
