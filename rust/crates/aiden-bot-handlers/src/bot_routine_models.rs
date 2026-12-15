//! IPC handlers for Bot routine model settings (`bots:routineModels:*`).
//! Port of `main/handlers/bot-routine-models.ts`.

use std::sync::Arc;

use aiden_bots::routine_models::{
    BotRoutineModelCatalog, BotRoutineModelResult, BotRoutineModelRun, BotRoutineModelSave, BotRoutineModelSettings,
    parse_bot_routine_model_id, parse_bot_routine_model_save,
};
use aiden_json::Value;
use async_trait::async_trait;

use crate::ipc::{BoxFuture, Defer, HandlerAbortSignal, HandlerRegistrar, IpcResult};

/// Routine-model IPC actions.
pub const BOT_ROUTINE_MODEL_ACTIONS: [&str; 6] = ["read", "catalog", "runs", "save", "resumeStatus", "directory"];

/// Lifetime guard passed to `BotRoutineModelSettingsPort::save`.
#[derive(Clone)]
pub struct BotRoutineModelInvocation {
    pub signal: HandlerAbortSignal,
    pub assert_current: Arc<dyn Fn() -> IpcResult<()> + Send + Sync>,
}

impl BotRoutineModelInvocation {
    pub fn assert_current(&self) -> IpcResult<()> {
        (self.assert_current)()
    }
}

/// Host service port for `register_bot_routine_models`.
#[async_trait]
pub trait BotRoutineModelSettingsPort: Send + Sync {
    async fn list_routines(&self, bot_id: &str) -> IpcResult<Value>;
    async fn resume_status(&self, bot_id: &str) -> IpcResult<Value>;
    async fn read(&self, bot_id: &str, routine_id: &str) -> IpcResult<BotRoutineModelSettings>;
    async fn catalog(&self, bot_id: &str, routine_id: &str) -> IpcResult<BotRoutineModelCatalog>;
    async fn read_runs(&self, bot_id: &str, routine_id: &str) -> IpcResult<Vec<BotRoutineModelRun>>;
    async fn save(
        &self,
        input: BotRoutineModelSave,
        lifetime: BotRoutineModelInvocation,
    ) -> IpcResult<BotRoutineModelResult>;
}

/// Factory returning the routine model settings port.
pub type BotRoutineModelServiceFactory =
    Arc<dyn Fn() -> BoxFuture<'static, IpcResult<Arc<dyn BotRoutineModelSettingsPort>>> + Send + Sync>;

fn parse_save_value(input: &Value) -> IpcResult<BotRoutineModelSave> {
    let Some(obj) = input.as_object() else {
        return Err("Invalid routine model save.".to_owned());
    };
    const ALLOWED: &[&str] = &["botId", "routineId", "mutationId", "expectedRevision", "catalogRevision", "selection"];
    if !obj.keys().all(|k| ALLOWED.contains(&k.as_str())) {
        return Err("Invalid routine model save.".to_owned());
    }
    let parsed: BotRoutineModelSave =
        aiden_json::from_value(input.clone()).map_err(|_| "Invalid routine model save.".to_owned())?;
    parse_bot_routine_model_save(&parsed)
}

/// Register `bots:routineModels:{read,catalog,runs,save,resumeStatus,directory}`.
/// The active person can authorize a routine choice; JSON never carries that authority.
pub fn register_bot_routine_models<R: HandlerRegistrar>(
    registrar: &mut R,
    service_factory: BotRoutineModelServiceFactory,
) {
    for action in BOT_ROUTINE_MODEL_ACTIONS {
        let factory = service_factory.clone();
        let channel = format!("bots:routineModels:{action}");
        registrar.register(
            &channel,
            Arc::new(move |owner, input| {
                let factory = factory.clone();
                Box::pin(async move {
                    let signal = HandlerAbortSignal::new();
                    let signal_for_check = signal.clone();
                    let owner_for_check = owner.clone();
                    let current: Arc<dyn Fn() -> IpcResult<()> + Send + Sync> = Arc::new(move || {
                        signal_for_check.throw_if_aborted()?;
                        if owner_for_check.is_destroyed() {
                            return Err("The application document is no longer active.".to_owned());
                        }
                        Ok(())
                    });
                    current()?;
                    let signal_for_invalidate = signal.clone();
                    let detach = owner.on_invalidated(move || signal_for_invalidate.abort());
                    let signal_for_drop = signal.clone();
                    let _cleanup = Defer::new(move || {
                        detach();
                        signal_for_drop.abort();
                    });
                    current()?;

                    if action == "resumeStatus" || action == "directory" {
                        let Some(obj) = input.as_object() else {
                            return Err("Invalid Bot resume request.".to_owned());
                        };
                        if obj.len() != 1 || !obj.contains_key("botId") {
                            return Err("Invalid Bot resume request.".to_owned());
                        }
                        let bot_id = obj
                            .get("botId")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "Invalid Bot resume request.".to_owned())
                            .and_then(parse_bot_routine_model_id)?;
                        let service = factory().await?;
                        current()?;
                        let result = if action == "resumeStatus" {
                            service.resume_status(&bot_id).await?
                        } else {
                            service.list_routines(&bot_id).await?
                        };
                        current()?;
                        return Ok(result);
                    }

                    if action == "save" {
                        let request = parse_save_value(&input)?;
                        let service = factory().await?;
                        current()?;
                        let lifetime =
                            BotRoutineModelInvocation { signal: signal.clone(), assert_current: current.clone() };
                        let result = service.save(request, lifetime).await?;
                        current()?;
                        return aiden_json::to_value(&result).map_err(|e| e.to_string());
                    }

                    let Some(obj) = input.as_object() else {
                        return Err("Invalid routine model request.".to_owned());
                    };
                    if obj.len() != 2 || obj.keys().any(|k| k != "botId" && k != "routineId") {
                        return Err("Invalid routine model request.".to_owned());
                    }
                    let bot_id = obj
                        .get("botId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Invalid routine model request.".to_owned())
                        .and_then(parse_bot_routine_model_id)?;
                    let routine_id = obj
                        .get("routineId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| "Invalid routine model request.".to_owned())
                        .and_then(parse_bot_routine_model_id)?;
                    let service = factory().await?;
                    current()?;
                    let value = match action {
                        "runs" => aiden_json::to_value(&service.read_runs(&bot_id, &routine_id).await?),
                        "read" => aiden_json::to_value(&service.read(&bot_id, &routine_id).await?),
                        "catalog" => aiden_json::to_value(&service.catalog(&bot_id, &routine_id).await?),
                        _ => unreachable!(),
                    }
                    .map_err(|e| e.to_string())?;
                    current()?;
                    Ok(value)
                })
            }),
        );
    }
}
