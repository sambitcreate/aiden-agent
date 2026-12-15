//! IPC handler for a Bot's browser workspace (`bots:browser:workspace`).
//! Port of `main/handlers/bot-browser.ts`.

use std::sync::Arc;

use aiden_bots::types::{BOT_ID_CHARS, is_path_safe_bot_capability_id};
use aiden_json::{Value, json};
use async_trait::async_trait;

use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel name for resolving a Bot's browser workspace id.
pub const BOT_BROWSER_WORKSPACE_CHANNEL: &str = "bots:browser:workspace";

/// Host port for `register_bot_browser_handlers`.
#[async_trait]
pub trait BotBrowserHandlerPort: Send + Sync {
    /// The Bot's browser workspace, admitted to the browser service; `None` when the Bot is gone.
    async fn workspace(&self, bot_id: &str) -> IpcResult<Option<String>>;
}

fn bot_id_of(value: &Value) -> IpcResult<String> {
    value
        .as_str()
        .filter(|id| is_path_safe_bot_capability_id(id, BOT_ID_CHARS))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid bot id.".to_owned())
}

/// Register `bots:browser:workspace`.
pub fn register_bot_browser_handlers<R: HandlerRegistrar>(registrar: &mut R, port: Arc<dyn BotBrowserHandlerPort>) {
    registrar.register(
        BOT_BROWSER_WORKSPACE_CHANNEL,
        Arc::new(move |_owner, input| {
            let port = port.clone();
            Box::pin(async move {
                let bot_id = bot_id_of(&input)?;
                let workspace_id = port.workspace(&bot_id).await?;
                Ok(match workspace_id {
                    None => Value::Null,
                    Some(workspace_id) => json!({ "workspaceId": workspace_id }),
                })
            })
        }),
    );
}
