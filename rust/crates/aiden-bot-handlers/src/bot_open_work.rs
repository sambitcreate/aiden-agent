//! IPC handlers for Bot Open Work (`bots:openWork:snapshot`, `bots:openWork:mutate`, `bots:openWork:evidence`).
//! Port of `main/handlers/bot-open-work.ts`.

use std::sync::Arc;

use aiden_bots::open_work::{
    BotOpenWorkEvidence, BotOpenWorkMutation, BotOpenWorkResult, BotOpenWorkService, BotOpenWorkSnapshot,
    parse_bot_open_work_mutation,
};
use aiden_json::{Value, json};
use aiden_shared::bots::open_work::parse_bot_open_work_id;
use async_trait::async_trait;

use crate::bot_params::parse_bot_id;
use crate::ipc::{BoxFuture, HandlerRegistrar, IpcResult, to_serde_value};

/// Open-work IPC channels (`BOT_OPEN_WORK_CHANNELS`).
pub const BOT_OPEN_WORK_SNAPSHOT_CHANNEL: &str = "bots:openWork:snapshot";
pub const BOT_OPEN_WORK_MUTATE_CHANNEL: &str = "bots:openWork:mutate";
pub const BOT_OPEN_WORK_EVIDENCE_CHANNEL: &str = "bots:openWork:evidence";

/// Evidence kind (`source` or `result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotOpenWorkEvidenceKind {
    Source,
    Result,
}

impl BotOpenWorkEvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Result => "result",
        }
    }
}

/// Host port for `register_bot_open_work_handlers`.
#[async_trait]
pub trait BotOpenWorkOwnerPort: Send + Sync {
    async fn snapshot(&self, bot_id: &str) -> IpcResult<BotOpenWorkSnapshot>;
    async fn mutate_by_person(&self, bot_id: &str, mutation: BotOpenWorkMutation) -> IpcResult<BotOpenWorkResult>;
    async fn evidence(
        &self,
        bot_id: &str,
        id: &str,
        kind: BotOpenWorkEvidenceKind,
    ) -> IpcResult<Option<BotOpenWorkEvidence>>;
}

#[async_trait]
impl BotOpenWorkOwnerPort for BotOpenWorkService {
    async fn snapshot(&self, bot_id: &str) -> IpcResult<BotOpenWorkSnapshot> {
        BotOpenWorkService::snapshot(self, bot_id)
    }

    async fn mutate_by_person(&self, bot_id: &str, mutation: BotOpenWorkMutation) -> IpcResult<BotOpenWorkResult> {
        Ok(BotOpenWorkService::mutate_by_person(self, bot_id, mutation))
    }

    async fn evidence(
        &self,
        bot_id: &str,
        id: &str,
        kind: BotOpenWorkEvidenceKind,
    ) -> IpcResult<Option<BotOpenWorkEvidence>> {
        BotOpenWorkService::evidence(self, bot_id, id, kind.as_str())
    }
}

/// Factory returning the open-work service port.
pub type BotOpenWorkServiceFactory =
    Arc<dyn Fn() -> BoxFuture<'static, IpcResult<Arc<dyn BotOpenWorkOwnerPort>>> + Send + Sync>;

type ParsedOpenWorkRequest = (String, Option<BotOpenWorkMutation>, Option<String>, Option<BotOpenWorkEvidenceKind>);

/// Register `bots:openWork:snapshot`, `bots:openWork:mutate`, and `bots:openWork:evidence`.
pub fn register_bot_open_work_handlers<R: HandlerRegistrar>(
    registrar: &mut R,
    service_factory: BotOpenWorkServiceFactory,
) {
    let actions = [
        ("snapshot", BOT_OPEN_WORK_SNAPSHOT_CHANNEL),
        ("mutate", BOT_OPEN_WORK_MUTATE_CHANNEL),
        ("evidence", BOT_OPEN_WORK_EVIDENCE_CHANNEL),
    ];
    for (action, channel) in actions {
        let factory = service_factory.clone();
        registrar.register(
            channel,
            Arc::new(move |owner, value| {
                let factory = factory.clone();
                Box::pin(async move {
                    if owner.is_destroyed() {
                        return Err("This Open work request came from an inactive application document.".to_owned());
                    }
                    let parsed = (|| -> IpcResult<ParsedOpenWorkRequest> {
                        let Some(data) = value.as_object() else {
                            return Err("Invalid request.".to_owned());
                        };
                        let allowed: &[&str] = match action {
                            "mutate" => &["botId", "mutation"],
                            "evidence" => &["botId", "id", "kind"],
                            _ => &["botId"],
                        };
                        if data.keys().any(|k| !allowed.contains(&k.as_str())) {
                            return Err("Invalid request.".to_owned());
                        }
                        let bot_id = parse_bot_id(data.get("botId").unwrap_or(&Value::Null))?;
                        let mutation = if action == "mutate" {
                            Some(parse_bot_open_work_mutation(&to_serde_value(
                                data.get("mutation").unwrap_or(&Value::Null),
                            ))?)
                        } else {
                            None
                        };
                        let (id, kind) = if action == "evidence" {
                            let id = parse_bot_open_work_id(data.get("id").unwrap_or(&Value::Null))
                                .map_err(|e| e.to_string())?;
                            let kind = match data.get("kind").and_then(Value::as_str) {
                                Some("source") => BotOpenWorkEvidenceKind::Source,
                                Some("result") => BotOpenWorkEvidenceKind::Result,
                                _ => return Err("Invalid evidence.".to_owned()),
                            };
                            (Some(id), Some(kind))
                        } else {
                            (None, None)
                        };
                        Ok((bot_id, mutation, id, kind))
                    })();

                    let (bot_id, mutation, id, kind) = match parsed {
                        Ok(parts) => parts,
                        Err(_) => {
                            if action == "mutate" {
                                return Ok(json!({
                                    "ok": false,
                                    "code": "invalid",
                                    "error": "Review this Open work change and try again."
                                }));
                            }
                            return Err("Invalid Open work request.".to_owned());
                        }
                    };

                    let service = factory().await?;
                    match action {
                        "evidence" => {
                            let id_str = id.as_deref().ok_or_else(|| "Invalid Open work request.".to_owned())?;
                            let ev_kind = kind.ok_or_else(|| "Invalid Open work request.".to_owned())?;
                            let evidence = service.evidence(&bot_id, id_str, ev_kind).await?;
                            match evidence {
                                None => Ok(Value::Null),
                                Some(ev) => aiden_json::to_value(&ev).map_err(|e| e.to_string()),
                            }
                        }
                        "snapshot" => {
                            let snap = service.snapshot(&bot_id).await?;
                            aiden_json::to_value(&snap).map_err(|e| e.to_string())
                        }
                        "mutate" => {
                            let mut_cmd = mutation.ok_or_else(|| "Invalid Open work request.".to_owned())?;
                            let res = service.mutate_by_person(&bot_id, mut_cmd).await?;
                            aiden_json::to_value(&res).map_err(|e| e.to_string())
                        }
                        _ => unreachable!(),
                    }
                })
            }),
        );
    }
}
