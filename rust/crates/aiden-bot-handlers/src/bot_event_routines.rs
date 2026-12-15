//! IPC handlers for Bot event routines (`bots:eventRoutines:*`).
//! Port of `main/handlers/bot-event-routines.ts`.

use std::sync::Arc;

use aiden_bot_routine_events::store::{
    BotEventRoutineCreateInput, BotEventRoutineStore, BotEventRoutineUpdateInput, view_of,
};
use aiden_bots::routine_trigger::{BotRoutineTrigger, BotWatchSource, parse_bot_routine_trigger};
use aiden_json::{Object, Value, json};
use async_trait::async_trait;

use crate::bot_params::parse_bot_id;
use crate::ipc::{HandlerRegistrar, IpcResult, to_serde_value};

/// Event-routine IPC channels (`BOT_EVENT_ROUTINE_CHANNELS`).
pub const BOT_EVENT_ROUTINES_LIST_CHANNEL: &str = "bots:eventRoutines:list";
pub const BOT_EVENT_ROUTINES_CREATE_CHANNEL: &str = "bots:eventRoutines:create";
pub const BOT_EVENT_ROUTINES_UPDATE_CHANNEL: &str = "bots:eventRoutines:update";
pub const BOT_EVENT_ROUTINES_REMOVE_CHANNEL: &str = "bots:eventRoutines:remove";
pub const BOT_EVENT_ROUTINES_ROTATE_LINK_CHANNEL: &str = "bots:eventRoutines:rotateLink";

fn fields<'a>(value: &'a Value, allowed: &[&str]) -> IpcResult<&'a Object> {
    let Some(record) = value.as_object() else {
        return Err("Invalid event routine request.".to_owned());
    };
    if record.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("Invalid event routine request.".to_owned());
    }
    Ok(record)
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok() && value.len() == 36
}

fn routine_id(value: Option<&Value>) -> IpcResult<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| is_uuid(s))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid event routine id.".to_owned())
}

fn text_field(value: Option<&Value>) -> IpcResult<String> {
    value.and_then(Value::as_str).map(str::to_owned).ok_or_else(|| "Invalid event routine request.".to_owned())
}

/// Parse a trigger from renderer IPC and strip `agentProposed` on watches.
fn renderer_trigger(value: &Value) -> IpcResult<(BotRoutineTrigger, serde_json::Value)> {
    let mut trigger = parse_bot_routine_trigger(&to_serde_value(value))?;
    if let BotRoutineTrigger::Watch { agent_proposed, .. } = &mut trigger {
        *agent_proposed = None;
    }
    let mut trigger_json = serde_json::to_value(&trigger).map_err(|e| e.to_string())?;
    if let Some(obj) = trigger_json.as_object_mut() {
        obj.remove("agentProposed");
    }
    Ok((trigger, trigger_json))
}

/// Host port for generating webhook links and broadcasting changes.
#[async_trait]
pub trait BotEventRoutineHostPort: Send + Sync {
    async fn link_for(&self, token: &str) -> IpcResult<Option<String>>;
    fn changed(&self, bot_id: &str);
}

/// Register all 5 `bots:eventRoutines:*` channels.
pub fn register_bot_event_routine_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    store: BotEventRoutineStore,
    host: Arc<dyn BotEventRoutineHostPort>,
) {
    // list
    {
        let store = store.clone();
        registrar.register(
            BOT_EVENT_ROUTINES_LIST_CHANNEL,
            Arc::new(move |_owner, input| {
                let store = store.clone();
                Box::pin(async move {
                    let record = fields(&input, &["botId"])?;
                    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
                    let list: Vec<_> = store.list(&bot_id).await?.iter().map(view_of).collect();
                    aiden_json::to_value(&list).map_err(|e| e.to_string())
                })
            }),
        );
    }

    // create
    {
        let store = store.clone();
        let host = host.clone();
        registrar.register(
            BOT_EVENT_ROUTINES_CREATE_CHANNEL,
            Arc::new(move |_owner, input| {
                let store = store.clone();
                let host = host.clone();
                Box::pin(async move {
                    let record = fields(&input, &["botId", "name", "prompt", "trigger"])?;
                    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
                    let (parsed_trigger, trigger_json) =
                        renderer_trigger(record.get("trigger").unwrap_or(&Value::Null))?;
                    if matches!(
                        parsed_trigger,
                        BotRoutineTrigger::Watch { source: BotWatchSource::Connector { .. }, .. }
                    ) {
                        return Err("Create a connector watch through its approved source controls.".to_owned());
                    }
                    let created = store
                        .create(
                            &bot_id,
                            BotEventRoutineCreateInput {
                                id: None,
                                name: text_field(record.get("name"))?,
                                prompt: text_field(record.get("prompt"))?,
                                trigger: trigger_json,
                                enabled: None,
                                connector: None,
                                source_proposal_id: None,
                            },
                            None,
                            None,
                        )
                        .await?;
                    host.changed(&bot_id);
                    let mut reply = Object::new();
                    reply.insert(
                        "routine".to_owned(),
                        aiden_json::to_value(&view_of(&created.routine)).map_err(|e| e.to_string())?,
                    );
                    if let Some(token) = created.token {
                        let link = host.link_for(&token).await?;
                        reply.insert("link".to_owned(), json!(link));
                        reply.insert("token".to_owned(), Value::from(token));
                    }
                    Ok(Value::Object(reply))
                })
            }),
        );
    }

    // update
    {
        let store = store.clone();
        let host = host.clone();
        registrar.register(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            Arc::new(move |_owner, input| {
                let store = store.clone();
                let host = host.clone();
                Box::pin(async move {
                    let record = fields(
                        &input,
                        &["botId", "id", "name", "prompt", "trigger", "enabled", "approveOwnerUrl", "expectedTrigger"],
                    )?;
                    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
                    let enabled = match record.get("enabled") {
                        None => None,
                        Some(v) => Some(v.as_bool().ok_or_else(|| "Invalid event routine request.".to_owned())?),
                    };
                    let approve_owner_url = match record.get("approveOwnerUrl") {
                        None => None,
                        Some(Value::Bool(true)) => Some(true),
                        Some(_) => return Err("Invalid event routine request.".to_owned()),
                    };
                    let (parsed_trigger, trigger_json) = match record.get("trigger") {
                        None => (None, None),
                        Some(v) => {
                            let (t, j) = renderer_trigger(v)?;
                            (Some(t), Some(j))
                        }
                    };
                    if matches!(
                        parsed_trigger,
                        Some(BotRoutineTrigger::Watch { source: BotWatchSource::Connector { .. }, .. })
                    ) {
                        return Err("Edit a connector watch through its approved source controls.".to_owned());
                    }
                    let expected_trigger = match record.get("expectedTrigger") {
                        None => None,
                        Some(v) => {
                            let parsed = parse_bot_routine_trigger(&to_serde_value(v))?;
                            Some(serde_json::to_value(&parsed).map_err(|e| e.to_string())?)
                        }
                    };
                    if approve_owner_url == Some(true)
                        && !matches!(
                            parsed_trigger,
                            Some(BotRoutineTrigger::Watch { source: BotWatchSource::Url { .. }, .. })
                        )
                    {
                        return Err("Invalid event routine request.".to_owned());
                    }
                    let id = routine_id(record.get("id"))?;
                    let name = match record.get("name") {
                        None => None,
                        Some(v) => Some(text_field(Some(v))?),
                    };
                    let prompt = match record.get("prompt") {
                        None => None,
                        Some(v) => Some(text_field(Some(v))?),
                    };
                    let updated = store
                        .update(
                            &bot_id,
                            &id,
                            BotEventRoutineUpdateInput {
                                name,
                                prompt,
                                trigger: trigger_json,
                                enabled,
                                approve_owner_url,
                                expected_trigger,
                            },
                        )
                        .await?;
                    host.changed(&bot_id);
                    aiden_json::to_value(&view_of(&updated)).map_err(|e| e.to_string())
                })
            }),
        );
    }

    // remove
    {
        let store = store.clone();
        let host = host.clone();
        registrar.register(
            BOT_EVENT_ROUTINES_REMOVE_CHANNEL,
            Arc::new(move |_owner, input| {
                let store = store.clone();
                let host = host.clone();
                Box::pin(async move {
                    let record = fields(&input, &["botId", "id"])?;
                    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
                    let id = routine_id(record.get("id"))?;
                    let removed = store.remove(&bot_id, &id).await?;
                    host.changed(&bot_id);
                    Ok(json!({ "removed": removed }))
                })
            }),
        );
    }

    // rotateLink
    {
        registrar.register(
            BOT_EVENT_ROUTINES_ROTATE_LINK_CHANNEL,
            Arc::new(move |_owner, input| {
                let store = store.clone();
                let host = host.clone();
                Box::pin(async move {
                    let record = fields(&input, &["botId", "id"])?;
                    let bot_id = parse_bot_id(record.get("botId").unwrap_or(&Value::Null))?;
                    let id = routine_id(record.get("id"))?;
                    let token = store.rotate_token(&bot_id, &id).await?;
                    let link = host.link_for(&token).await?;
                    Ok(json!({ "link": link, "token": token }))
                })
            }),
        );
    }
}
