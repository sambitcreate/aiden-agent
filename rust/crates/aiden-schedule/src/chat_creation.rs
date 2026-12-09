//! Dedicated scheduled chat claim preservation across indeterminate index repair.
//!
//! 1:1 port of `main/services/scheduled-chat-creation.ts`.

use std::future::Future;

/// Outcome of attempting to create a dedicated chat for a scheduled task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledChatCreateError {
    /// The chat transcript was written durably, but index repair remained indeterminate.
    ReconciliationRequired { chat_id: String, message: String },
    /// Any other creation failure.
    Other(String),
}

/// Preserve the exact main-minted chat identity when background creation is durable
/// but its metadata repair remains indeterminate.
pub async fn create_scheduled_chat_claim<Fut>(
    claimed_chat_id: &str,
    create: impl FnOnce() -> Fut,
) -> Result<String, String>
where
    Fut: Future<Output = Result<String, ScheduledChatCreateError>>,
{
    match create().await {
        Ok(created_id) => {
            if created_id != claimed_chat_id {
                return Err("Scheduled chat creation returned the wrong identity.".to_owned());
            }
            Ok(created_id)
        }
        Err(ScheduledChatCreateError::ReconciliationRequired { chat_id, .. }) => {
            if chat_id != claimed_chat_id {
                return Err("Scheduled chat reconciliation returned the wrong identity.".to_owned());
            }
            Ok(chat_id)
        }
        Err(ScheduledChatCreateError::Other(err)) => Err(err),
    }
}
