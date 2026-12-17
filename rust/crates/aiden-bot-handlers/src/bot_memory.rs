//! IPC handlers for Bot Memory (`bots:memory:get`, `bots:memory:edit`).
//! Port of `main/handlers/bot-memory.ts`.

use std::sync::Arc;

use aiden_bots::memory::service::BotMemoryService;
use aiden_bots::memory::types::{BotMemoryEditResult, BotMemoryView};
use aiden_json::{Value, json};
use async_trait::async_trait;

use crate::bot_params::{parse_bot_id, parse_bot_memory_edit};
use crate::ipc::{HandlerRegistrar, IpcResult};

/// IPC channel for reading a Bot's memory view.
pub const BOT_MEMORY_GET_CHANNEL: &str = "bots:memory:get";
/// IPC channel for editing a Bot's memory.
pub const BOT_MEMORY_EDIT_CHANNEL: &str = "bots:memory:edit";

/// Async predicate checking whether a Bot exists.
#[async_trait]
pub trait BotExistsPort: Send + Sync {
    async fn exists(&self, bot_id: &str) -> IpcResult<bool>;
}

/// Validate a raw Bot id and require that the Bot exists.
pub async fn require_bot(bot_exists: &dyn BotExistsPort, raw: &Value) -> IpcResult<String> {
    let bot_id = parse_bot_id(raw)?;
    if !bot_exists.exists(&bot_id).await? {
        return Err("This Bot no longer exists.".to_owned());
    }
    Ok(bot_id)
}

fn memory_view_to_json(view: &BotMemoryView) -> Value {
    let store_json = |store: &aiden_bots::memory::types::BotMemoryStoreView| {
        let entries: Vec<Value> = store.entries.iter().map(|e| json!({ "id": e.id, "text": e.text })).collect();
        json!({
            "entries": entries,
            "usedChars": store.used_chars,
            "limitChars": store.limit_chars,
            "overBudget": store.over_budget,
        })
    };
    json!({
        "botId": view.bot_id,
        "revision": view.revision,
        "readable": view.readable,
        "updatedAt": view.updated_at,
        "memory": store_json(&view.memory),
        "user": store_json(&view.user),
    })
}

fn memory_edit_result_to_json(result: &BotMemoryEditResult) -> Value {
    if result.ok {
        json!({
            "ok": true,
            "view": memory_view_to_json(&result.view),
        })
    } else {
        let mut obj = aiden_json::Object::new();
        obj.insert("ok".to_owned(), json!(false));
        if let Some(code) = result.code {
            obj.insert("code".to_owned(), json!(code.as_str()));
        }
        if let Some(message) = &result.message {
            obj.insert("message".to_owned(), json!(message));
        }
        obj.insert("view".to_owned(), memory_view_to_json(&result.view));
        Value::Object(obj)
    }
}

/// Register `bots:memory:get` and `bots:memory:edit`.
pub fn register_bot_memory_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    memory: Arc<dyn BotMemoryService>,
    bot_exists: Arc<dyn BotExistsPort>,
) {
    let mem_get = memory.clone();
    let exists_get = bot_exists.clone();
    registrar.register(
        BOT_MEMORY_GET_CHANNEL,
        Arc::new(move |_owner, raw_bot_id| {
            let memory = mem_get.clone();
            let exists = exists_get.clone();
            Box::pin(async move {
                let bot_id = require_bot(exists.as_ref(), &raw_bot_id).await?;
                let view = memory.view(&bot_id).map_err(|e| e.to_string())?;
                Ok(memory_view_to_json(&view))
            })
        }),
    );

    registrar.register(
        BOT_MEMORY_EDIT_CHANNEL,
        Arc::new(move |_owner, input| {
            let memory = memory.clone();
            let exists = bot_exists.clone();
            Box::pin(async move {
                let parsed = parse_bot_memory_edit(&input)?;
                require_bot(exists.as_ref(), &Value::from(parsed.bot_id.clone())).await?;
                let result = memory.edit(&parsed).map_err(|e| e.to_string())?;
                Ok(memory_edit_result_to_json(&result))
            })
        }),
    );
}
