//! IPC handlers for pausing and unpausing a Bot (`bots:pause`, `bots:unpause`).
//! Port of `main/handlers/bot-pause.ts`.

use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::{BotSessionService, BotSessionState};
use aiden_bots::pause_store::BotPauseOrigin;
use aiden_json::Value;
use async_trait::async_trait;

use crate::bot_memory::BotExistsPort;
use crate::bot_params::parse_bot_id;
use crate::ipc::{BoxFuture, HandlerRegistrar, IpcResult};

/// IPC channel for pausing a Bot as the Mac.
pub const BOT_PAUSE_CHANNEL: &str = "bots:pause";
/// IPC channel for lifting a Bot's pause.
pub const BOT_UNPAUSE_CHANNEL: &str = "bots:unpause";

/// Runtime port for `register_bot_pause_handlers`.
#[async_trait]
pub trait BotPauseRuntimePort: Send + Sync {
    async fn pause(&self, bot_id: &str, by: BotPauseOrigin) -> IpcResult<BotSessionState>;
    async fn unpause(&self, bot_id: &str) -> IpcResult<BotSessionState>;
}

#[async_trait]
impl BotPauseRuntimePort for BotSessionService {
    async fn pause(&self, bot_id: &str, by: BotPauseOrigin) -> IpcResult<BotSessionState> {
        BotSessionService::pause(self, bot_id, by).await?;
        BotSessionService::state(self, bot_id).await
    }

    async fn unpause(&self, bot_id: &str) -> IpcResult<BotSessionState> {
        BotSessionService::unpause(self, bot_id).await?;
        BotSessionService::state(self, bot_id).await
    }
}

/// Factory returning the pause runtime port.
pub type BotPauseRuntimeFactory =
    Arc<dyn Fn() -> BoxFuture<'static, IpcResult<Arc<dyn BotPauseRuntimePort>>> + Send + Sync>;

fn serialize_session_state(state: &BotSessionState) -> IpcResult<Value> {
    let mut val = aiden_json::to_value(state).map_err(|e| e.to_string())?;
    if let Value::Object(obj) = &mut val
        && obj.get("interrupted").is_some_and(Value::is_null)
    {
        obj.remove("interrupted");
    }
    Ok(val)
}

/// Register `bots:pause` and `bots:unpause`.
/// The renderer cannot choose who paused the Bot: desktop pause always records `BotPauseOrigin::Mac`.
pub fn register_bot_pause_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    runtime_factory: BotPauseRuntimeFactory,
    bot_exists: Arc<dyn BotExistsPort>,
) {
    let pause_factory = runtime_factory.clone();
    registrar.register(
        BOT_PAUSE_CHANNEL,
        Arc::new(move |_owner, input| {
            let factory = pause_factory.clone();
            let bot_exists = bot_exists.clone();
            Box::pin(async move {
                let raw_id = match &input {
                    Value::Array(args) if !args.is_empty() => &args[0],
                    other => other,
                };
                let bot_id = parse_bot_id(raw_id)?;
                if !bot_exists.exists(&bot_id).await? {
                    return Err("This Bot no longer exists.".to_owned());
                }
                let runtime = factory().await?;
                let state = runtime.pause(&bot_id, BotPauseOrigin::Mac).await?;
                serialize_session_state(&state)
            })
        }),
    );

    registrar.register(
        BOT_UNPAUSE_CHANNEL,
        Arc::new(move |_owner, input| {
            let factory = runtime_factory.clone();
            Box::pin(async move {
                let bot_id = parse_bot_id(&input)?;
                let runtime = factory().await?;
                let state = runtime.unpause(&bot_id).await?;
                serialize_session_state(&state)
            })
        }),
    );
}
