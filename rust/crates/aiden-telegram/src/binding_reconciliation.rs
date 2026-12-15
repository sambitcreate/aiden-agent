//! Startup reconciliation closing the crash window between durably binding
//! a Telegram route and making its Bot-owned backing chat visible.
//! Port of `main/services/telegram/telegram-bot-binding-reconciliation.ts`.

use async_trait::async_trait;

use crate::binding_store::TelegramBotBinding;
use crate::profile_config::telegram_bot_notice_audience_id;

/// Minimal chat identity verified during reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledBackingChat {
    pub id: String,
    pub workspace_id: String,
    pub bot_id: Option<String>,
}

/// Operations exposed inside a Bot mutation gate during reconciliation.
#[async_trait]
pub trait TelegramBotMutationOps: Send + Sync {
    fn managed_workspace_id(&self) -> &str;
    async fn create_chat(&self, audience_id: &str, chat_id: &str) -> Result<ReconciledBackingChat, String>;
}

/// Dependencies for [`reconcile_telegram_bot_bindings`].
#[async_trait]
pub trait TelegramBotBindingReconciliationDeps: Send + Sync {
    async fn list_bindings(&self) -> Result<Vec<TelegramBotBinding>, String>;
    async fn disable_binding(&self, bot_id: &str) -> Result<(), String>;
    async fn with_bot_mutation(&self, bot_id: &str) -> Result<Box<dyn TelegramBotMutationOps>, String>;
    async fn get_chat(&self, chat_id: &str) -> Result<Option<ReconciledBackingChat>, String>;
    async fn get_chat_access_bot_id(&self, chat_id: &str) -> Result<String, String>;
}

/// Summary of a reconciliation pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelegramBotBindingReconciliationResult {
    pub inspected: usize,
    pub repaired: usize,
    pub disabled: usize,
}

fn assert_backing_chat(binding: &TelegramBotBinding, chat: &ReconciledBackingChat) -> Result<(), String> {
    if chat.id != binding.backing_chat_id
        || chat.bot_id.as_deref() != Some(binding.bot_id.as_str())
        || chat.workspace_id != binding.backing_workspace_id
    {
        return Err("The Telegram binding's backing chat identity does not match its Bot home.".to_owned());
    }
    Ok(())
}

/// Reconcile every enabled Telegram Bot binding: repair missing backing chats under
/// the Bot mutation gate, or durably disable any binding whose home/chat/policy cannot be proven.
pub async fn reconcile_telegram_bot_bindings(
    deps: &dyn TelegramBotBindingReconciliationDeps,
) -> Result<TelegramBotBindingReconciliationResult, String> {
    let bindings: Vec<TelegramBotBinding> = deps.list_bindings().await?.into_iter().filter(|b| b.enabled).collect();
    let mut repaired = 0usize;
    let mut disabled = 0usize;

    for binding in &bindings {
        let outcome: Result<bool, String> = async {
            let ops = deps.with_bot_mutation(&binding.bot_id).await?;
            if ops.managed_workspace_id() != binding.backing_workspace_id {
                return Err("The Telegram binding points outside its Bot's managed home.".to_owned());
            }
            match deps.get_chat(&binding.backing_chat_id).await? {
                None => {
                    let audience_id = telegram_bot_notice_audience_id(&binding.profile, binding.owner_user_id)?;
                    let created = ops.create_chat(&audience_id, &binding.backing_chat_id).await?;
                    assert_backing_chat(binding, &created)?;
                    Ok(true)
                }
                Some(existing) => {
                    assert_backing_chat(binding, &existing)?;
                    let access_bot_id = deps.get_chat_access_bot_id(&binding.backing_chat_id).await?;
                    if access_bot_id != binding.bot_id {
                        return Err("The Telegram backing chat access policy has the wrong Bot owner.".to_owned());
                    }
                    Ok(false)
                }
            }
        }
        .await;

        match outcome {
            Ok(did_repair) => {
                if did_repair {
                    repaired += 1;
                }
            }
            Err(_) => {
                // Propagate durable-disable failure so Telegram startup remains closed.
                deps.disable_binding(&binding.bot_id).await?;
                disabled += 1;
            }
        }
    }

    Ok(TelegramBotBindingReconciliationResult { inspected: bindings.len(), repaired, disabled })
}
