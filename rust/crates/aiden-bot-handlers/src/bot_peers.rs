//! IPC handlers for Bot peer messaging (`bots:peers:*`).
//! Port of `main/handlers/bot-peers.ts`.

use std::sync::Arc;

use aiden_json::Value;
use aiden_shared::bots::peers::{
    parse_bot_peer_catalog, parse_bot_peer_evidence, parse_bot_peer_exchange_detail, parse_bot_peer_exchange_list,
    parse_bot_peer_mutation, parse_bot_peer_mutation_result, parse_bot_peer_settings, parse_bot_peer_stop_mutation,
    parse_bot_peer_stop_result,
};
use async_trait::async_trait;

use crate::ipc::{BoxFuture, Defer, HandlerAbortSignal, HandlerRegistrar, IpcResult};

/// Bot peer IPC actions.
pub const BOT_PEER_ACTIONS: [&str; 7] = ["settings", "catalog", "mutate", "exchanges", "exchange", "stop", "evidence"];

/// Lifetime guard passed to mutating peer operations.
#[derive(Clone)]
pub struct BotPeerInvocation {
    pub signal: HandlerAbortSignal,
    pub assert_current: Arc<dyn Fn() -> IpcResult<()> + Send + Sync>,
}

impl BotPeerInvocation {
    pub fn assert_current(&self) -> IpcResult<()> {
        (self.assert_current)()
    }
}

/// Evidence kind (`source` or `result`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPeerEvidenceKind {
    Source,
    Result,
}

impl BotPeerEvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Result => "result",
        }
    }
}

/// Host port for `register_bot_peer_handlers`.
#[async_trait]
pub trait BotPeerOwnerPort: Send + Sync {
    async fn settings(&self, bot_id: &str) -> IpcResult<Value>;
    async fn catalog(&self, bot_id: &str) -> IpcResult<Value>;
    async fn mutate(&self, bot_id: &str, input: Value, lifetime: BotPeerInvocation) -> IpcResult<Value>;
    async fn exchanges(&self, bot_id: &str) -> IpcResult<Value>;
    async fn exchange(&self, bot_id: &str, exchange_id: &str) -> IpcResult<Option<Value>>;
    async fn stop(
        &self,
        bot_id: &str,
        exchange_id: &str,
        input: Value,
        lifetime: BotPeerInvocation,
    ) -> IpcResult<Value>;
    async fn evidence(&self, bot_id: &str, exchange_id: &str, kind: BotPeerEvidenceKind) -> IpcResult<Option<Value>>;
}

/// Factory returning the peer owner port.
pub type BotPeerServiceFactory =
    Arc<dyn Fn() -> BoxFuture<'static, IpcResult<Arc<dyn BotPeerOwnerPort>>> + Send + Sync>;

fn parse_peer_id(value: Option<&Value>) -> IpcResult<String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err("Invalid Bot messaging id.".to_owned());
    };
    if s.is_empty()
        || s.len() > 160
        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err("Invalid Bot messaging id.".to_owned());
    }
    Ok(s.to_owned())
}

/// Verify that an exchange detail belongs to `(bot_id, exchange_id)`.
pub fn assert_bot_peer_exchange_owner(bot_id: &str, id: &str, value: &Value) -> IpcResult<()> {
    let val_id = value.get("id").and_then(Value::as_str);
    let direction = value.get("direction").and_then(Value::as_str);
    let party_key = if direction == Some("sent") { "sender" } else { "recipient" };
    let party_bot_id = value.get(party_key).and_then(|p| p.get("botId")).and_then(Value::as_str);
    if val_id != Some(id) || party_bot_id != Some(bot_id) {
        return Err("The peer exchange belongs to another Bot.".to_owned());
    }
    Ok(())
}

/// Register all 7 `bots:peers:*` channels.
/// A renderer supplies an owner command, never delegation provenance.
pub fn register_bot_peer_handlers<R: HandlerRegistrar>(registrar: &mut R, service_factory: BotPeerServiceFactory) {
    for action in BOT_PEER_ACTIONS {
        let factory = service_factory.clone();
        let channel = format!("bots:peers:{action}");
        registrar.register(
            &channel,
            Arc::new(move |owner, raw| {
                let factory = factory.clone();
                Box::pin(async move {
                    let signal = HandlerAbortSignal::new();
                    let sig_check = signal.clone();
                    let owner_check = owner.clone();
                    let current: Arc<dyn Fn() -> IpcResult<()> + Send + Sync> = Arc::new(move || {
                        sig_check.throw_if_aborted()?;
                        if owner_check.is_destroyed() {
                            return Err("The application document is no longer active.".to_owned());
                        }
                        Ok(())
                    });
                    current()?;
                    let sig_inv = signal.clone();
                    let detach = owner.on_invalidated(move || sig_inv.abort());
                    let sig_drop = signal.clone();
                    let _cleanup = Defer::new(move || {
                        detach();
                        sig_drop.abort();
                    });

                    let (bot_id, exchange_id, kind, mutation, stop) = match action {
                        "mutate" => {
                            let parsed = parse_bot_peer_mutation(&raw).map_err(|e| e.to_string())?;
                            let bot_id = parsed.get("botId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            (bot_id, None, None, Some(parsed), None)
                        }
                        "stop" => {
                            let parsed = parse_bot_peer_stop_mutation(&raw).map_err(|e| e.to_string())?;
                            let bot_id = parsed.get("botId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let exchange_id =
                                parsed.get("exchangeId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            (bot_id, Some(exchange_id), None, None, Some(parsed))
                        }
                        _ => {
                            let Some(input) = raw.as_object() else {
                                return Err("Invalid Bot messaging request.".to_owned());
                            };
                            let keys: &[&str] = match action {
                                "evidence" => &["botId", "exchangeId", "kind"],
                                "exchange" => &["botId", "exchangeId"],
                                _ => &["botId"],
                            };
                            if input.len() != keys.len() || input.keys().any(|k| !keys.contains(&k.as_str())) {
                                return Err("Invalid Bot messaging request.".to_owned());
                            }
                            let bot_id = parse_peer_id(input.get("botId"))?;
                            let exchange_id = if matches!(action, "exchange" | "evidence") {
                                Some(parse_peer_id(input.get("exchangeId"))?)
                            } else {
                                None
                            };
                            let kind = if action == "evidence" {
                                match input.get("kind").and_then(Value::as_str) {
                                    Some("source") => Some(BotPeerEvidenceKind::Source),
                                    Some("result") => Some(BotPeerEvidenceKind::Result),
                                    _ => return Err("Invalid exchange evidence.".to_owned()),
                                }
                            } else {
                                None
                            };
                            (bot_id, exchange_id, kind, None, None)
                        }
                    };

                    let service = factory().await?;
                    current()?;

                    let value = match action {
                        "settings" => {
                            let res = parse_bot_peer_settings(&service.settings(&bot_id).await?)
                                .map_err(|e| e.to_string())?;
                            if res.get("botId").and_then(Value::as_str) != Some(bot_id.as_str()) {
                                return Err("Bot messaging settings changed owner.".to_owned());
                            }
                            res
                        }
                        "catalog" => {
                            let res =
                                parse_bot_peer_catalog(&service.catalog(&bot_id).await?).map_err(|e| e.to_string())?;
                            if res.get("botId").and_then(Value::as_str) != Some(bot_id.as_str()) {
                                return Err("The Bot catalog changed owner.".to_owned());
                            }
                            res
                        }
                        "mutate" => {
                            let mut_in = mutation.ok_or_else(|| "Invalid Bot messaging request.".to_owned())?;
                            let expected_mid =
                                mut_in.get("mutationId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let lifetime =
                                BotPeerInvocation { signal: signal.clone(), assert_current: current.clone() };
                            let res = parse_bot_peer_mutation_result(&service.mutate(&bot_id, mut_in, lifetime).await?)
                                .map_err(|e| e.to_string())?;
                            let ok = res.get("ok").and_then(Value::as_bool) == Some(true);
                            let mid_mismatch =
                                ok && res.get("mutationId").and_then(Value::as_str) != Some(&expected_mid);
                            let snap_mismatch = res
                                .get("snapshot")
                                .and_then(|s| s.get("botId"))
                                .and_then(Value::as_str)
                                .is_some_and(|id| id != bot_id);
                            if mid_mismatch || snap_mismatch {
                                return Err("The Bot pair receipt changed owner.".to_owned());
                            }
                            res
                        }
                        "exchanges" => {
                            let res = parse_bot_peer_exchange_list(&service.exchanges(&bot_id).await?)
                                .map_err(|e| e.to_string())?;
                            if res.get("botId").and_then(Value::as_str) != Some(bot_id.as_str()) {
                                return Err("The exchange list changed owner.".to_owned());
                            }
                            res
                        }
                        "exchange" => {
                            let eid =
                                exchange_id.as_deref().ok_or_else(|| "Invalid Bot messaging request.".to_owned())?;
                            match service.exchange(&bot_id, eid).await? {
                                None => Value::Null,
                                Some(raw_ex) => {
                                    let res = parse_bot_peer_exchange_detail(&raw_ex).map_err(|e| e.to_string())?;
                                    assert_bot_peer_exchange_owner(&bot_id, eid, &res)?;
                                    res
                                }
                            }
                        }
                        "stop" => {
                            let stop_in = stop.ok_or_else(|| "Invalid Bot messaging request.".to_owned())?;
                            let eid =
                                exchange_id.as_deref().ok_or_else(|| "Invalid Bot messaging request.".to_owned())?;
                            let expected_mid =
                                stop_in.get("mutationId").and_then(Value::as_str).unwrap_or_default().to_owned();
                            let lifetime =
                                BotPeerInvocation { signal: signal.clone(), assert_current: current.clone() };
                            let res = parse_bot_peer_stop_result(&service.stop(&bot_id, eid, stop_in, lifetime).await?)
                                .map_err(|e| e.to_string())?;
                            if res.get("ok").and_then(Value::as_bool) == Some(true)
                                && res.get("mutationId").and_then(Value::as_str) != Some(&expected_mid)
                            {
                                return Err("The exchange Stop receipt changed.".to_owned());
                            }
                            if let Some(ex) = res.get("exchange").filter(|v| !v.is_null()) {
                                assert_bot_peer_exchange_owner(&bot_id, eid, ex)?;
                            }
                            res
                        }
                        "evidence" => {
                            let eid =
                                exchange_id.as_deref().ok_or_else(|| "Invalid Bot messaging request.".to_owned())?;
                            let k = kind.ok_or_else(|| "Invalid exchange evidence.".to_owned())?;
                            match service.evidence(&bot_id, eid, k).await? {
                                None => Value::Null,
                                Some(raw_ev) => {
                                    let res = parse_bot_peer_evidence(&raw_ev).map_err(|e| e.to_string())?;
                                    if res.get("exchangeId").and_then(Value::as_str) != Some(eid)
                                        || res.get("kind").and_then(Value::as_str) != Some(k.as_str())
                                    {
                                        return Err("The exchange evidence changed owner.".to_owned());
                                    }
                                    res
                                }
                            }
                        }
                        _ => unreachable!(),
                    };
                    current()?;
                    Ok(value)
                })
            }),
        );
    }
}
