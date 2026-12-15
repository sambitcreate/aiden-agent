//! Owner-only peer controls (`renderer/shared/bot-peers.ts`). Host-private delegation authority
//! never crosses this contract.

use std::collections::HashSet;

use aiden_json::{Object, Value};

use crate::js;

/// `BOT_PEER_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPeerLimits {
    /// Pairs.
    pub pairs: usize,
    /// Catalog.
    pub catalog: usize,
    /// Exchanges.
    pub exchanges: usize,
    /// Receipts.
    pub receipts: usize,
    /// Hops.
    pub hops: u8,
    /// Requests.
    pub requests: usize,
    /// Inbound.
    pub inbound: usize,
    /// Pending ms.
    pub pending_ms: i64,
    /// Mutation bytes.
    pub mutation_bytes: usize,
    /// Public bytes.
    pub public_bytes: usize,
    /// Message bytes.
    pub message_bytes: usize,
    /// Result bytes.
    pub result_bytes: usize,
    /// Evidence bytes.
    pub evidence_bytes: usize,
    /// Description bytes.
    pub description_bytes: usize,
}

/// `BOT_PEER_LIMITS`.
pub const BOT_PEER_LIMITS: BotPeerLimits = BotPeerLimits {
    pairs: 128,
    catalog: 128,
    exchanges: 128,
    receipts: 512,
    hops: 3,
    requests: 8,
    inbound: 8,
    pending_ms: 86_400_000,
    mutation_bytes: 16 * 1024,
    public_bytes: 900 * 1024,
    message_bytes: 8 * 1024,
    result_bytes: 16 * 1024,
    evidence_bytes: 32 * 1024,
    description_bytes: 2048,
};

const MUTATION_BYTES: usize = 16 * 1024;
const PUBLIC_BYTES: usize = 900 * 1024;
const PEER_EVIDENCE_RESPONSE_BYTES: usize = 256 * 1024;

/// The parser refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Invalid peer record.")]
pub struct PeerParseError;

type Parsed<T> = Result<T, PeerParseError>;

fn ensure(valid: bool) -> Parsed<()> {
    if valid { Ok(()) } else { Err(PeerParseError) }
}

fn bounded(value: &Value, bytes: usize) -> Parsed<()> {
    ensure(aiden_json::to_string(value).len() <= bytes)
}

fn fields<'a>(value: &'a Value, required: &[&str], optional: &[&str]) -> Parsed<&'a Object> {
    let row = value.as_object().ok_or(PeerParseError)?;
    ensure(required.iter().all(|key| row.contains_key(key)))?;
    ensure(row.keys().all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str())))?;
    Ok(row)
}

fn string(value: Option<&Value>) -> Parsed<&str> {
    let text = value.and_then(Value::as_js_string).ok_or(PeerParseError)?;
    ensure(!text.has_lone_surrogates())?;
    Ok(text.as_str())
}

fn id(value: Option<&Value>) -> Parsed<Value> {
    let id = string(value)?;
    ensure(
        (1..=160).contains(&id.len())
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')),
    )?;
    Ok(id.into())
}

fn uuid(value: Option<&Value>) -> Parsed<Value> {
    let raw = string(value)?;
    let shaped = raw.len() == 36
        && raw.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => (b'1'..=b'8').contains(&byte),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
            _ => byte.is_ascii_hexdigit(),
        });
    ensure(shaped)?;
    Ok(raw.into())
}

fn text(value: Option<&Value>, scalars: usize, bytes: usize, empty: bool) -> Parsed<&str> {
    let text = string(value)?;
    ensure(
        !text.contains('\0')
            && (empty || !js::trim(text).is_empty())
            && text.chars().count() <= scalars
            && text.len() <= bytes,
    )?;
    Ok(text)
}

fn label(value: Option<&Value>) -> Parsed<Value> {
    Ok(text(value, 160, 640, false)?.into())
}

fn time(value: Option<&Value>) -> Parsed<Value> {
    let at = js::safe_integer(value).filter(|at| *at >= 0.0).ok_or(PeerParseError)?;
    Ok(Value::from(at))
}

fn boolean(value: Option<&Value>) -> Parsed<Value> {
    Ok(value.and_then(Value::as_bool).ok_or(PeerParseError)?.into())
}

fn choice(value: Option<&Value>, allowed: &[&str]) -> Parsed<Value> {
    let chosen = value.and_then(Value::as_str).ok_or(PeerParseError)?;
    ensure(allowed.contains(&chosen))?;
    Ok(chosen.into())
}

fn decimal(value: Option<&Value>) -> Parsed<Value> {
    let id = string(value)?;
    ensure((1..=32).contains(&id.len()) && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit()))?;
    Ok(id.into())
}

fn array(value: Option<&Value>, limit: usize) -> Parsed<&Vec<Value>> {
    value.and_then(Value::as_array).filter(|items| items.len() <= limit).ok_or(PeerParseError)
}

fn unique(rows: &[Value], key: impl Fn(&Value) -> Option<String>) -> Parsed<()> {
    let mut seen = HashSet::new();
    ensure(rows.iter().all(|row| key(row).is_some_and(|id| seen.insert(id))))
}

fn member(row: &Value, name: &str) -> Option<String> {
    row.get(name).and_then(Value::as_str).map(str::to_owned)
}

#[derive(Default)]
struct Row(Object);

impl Row {
    fn with(mut self, key: &str, value: Value) -> Self {
        self.0.insert(key, value);
        self
    }

    fn maybe(
        mut self,
        key: &str,
        source: &Object,
        parse: impl FnOnce(Option<&Value>) -> Parsed<Value>,
    ) -> Parsed<Self> {
        if source.contains_key(key) {
            self.0.insert(key, parse(source.get(key))?);
        }
        Ok(self)
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn identity(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(PeerParseError)?, &["botId", "name"], &[])?;
    Ok(Row::default().with("botId", id(row.get("botId"))?).with("name", label(row.get("name"))?).done())
}

/// `parseBotPeerSettings`.
pub fn parse_bot_peer_settings(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["botId", "revision", "routingDescription", "pairs", "updatedAt"], &["lastMutationId"])?;
    let bot_id = id(row.get("botId"))?;
    let pairs = array(row.get("pairs"), BOT_PEER_LIMITS.pairs)?
        .iter()
        .map(|raw| {
            let pair = fields(raw, &["id", "revision", "peer", "approvedAt"], &[])?;
            let peer = identity(pair.get("peer"))?;
            ensure(peer.get("botId") != Some(&bot_id))?;
            Ok(Row::default()
                .with("id", id(pair.get("id"))?)
                .with("revision", id(pair.get("revision"))?)
                .with("peer", peer)
                .with("approvedAt", time(pair.get("approvedAt"))?)
                .done())
        })
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&pairs, |pair| member(pair, "id"))?;
    unique(&pairs, |pair| pair.get("peer").and_then(|peer| member(peer, "botId")))?;
    Ok(Row::default()
        .with("botId", bot_id)
        .with("revision", id(row.get("revision"))?)
        .with(
            "routingDescription",
            text(row.get("routingDescription"), 1000, BOT_PEER_LIMITS.description_bytes, true)?.into(),
        )
        .with("pairs", Value::Array(pairs))
        .with("updatedAt", time(row.get("updatedAt"))?)
        .maybe("lastMutationId", row, uuid)?
        .done())
}

/// `parseBotPeerCatalog`.
pub fn parse_bot_peer_catalog(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["botId", "revision", "bots"], &[])?;
    let bot_id = id(row.get("botId"))?;
    let bots = array(row.get("bots"), BOT_PEER_LIMITS.catalog)?
        .iter()
        .map(|raw| {
            let bot = fields(raw, &["botId", "name", "available"], &[])?;
            let peer = id(bot.get("botId"))?;
            ensure(peer != bot_id)?;
            Ok(Row::default()
                .with("botId", peer)
                .with("name", label(bot.get("name"))?)
                .with("available", boolean(bot.get("available"))?)
                .done())
        })
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&bots, |bot| member(bot, "botId"))?;
    Ok(Row::default()
        .with("botId", bot_id)
        .with("revision", id(row.get("revision"))?)
        .with("bots", Value::Array(bots))
        .done())
}

/// `parseBotPeerMutation`.
pub fn parse_bot_peer_mutation(value: &Value) -> Parsed<Value> {
    const COMMON: [&str; 4] = ["action", "botId", "mutationId", "expectedRevision"];
    bounded(value, MUTATION_BYTES)?;
    let action = choice(value.get("action"), &["describe", "approve", "revoke"])?;
    let own: &[&str] = match action.as_str() {
        Some("describe") => &["routingDescription"],
        Some("approve") => &["catalogRevision", "peerBotId"],
        _ => &["pairId", "pairRevision"],
    };
    let row = fields(value, &[&COMMON[..], own].concat(), &[])?;
    let mut command = Row::default()
        .with("action", action)
        .with("botId", id(row.get("botId"))?)
        .with("mutationId", uuid(row.get("mutationId"))?)
        .with("expectedRevision", id(row.get("expectedRevision"))?);
    for key in own {
        let field = if *key == "routingDescription" {
            js::trim(text(row.get(key), 1000, BOT_PEER_LIMITS.description_bytes, true)?).into()
        } else {
            id(row.get(key))?
        };
        command = command.with(key, field);
    }
    Ok(command.done())
}

fn stop_receipt(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(PeerParseError)?, &["mutationId", "state", "at"], &["reason"])?;
    Ok(Row::default()
        .with("mutationId", uuid(row.get("mutationId"))?)
        .with("state", choice(row.get("state"), &["requested", "uncertain", "stopped", "not_running", "blocked"])?)
        .with("at", time(row.get("at"))?)
        .maybe("reason", row, |raw| choice(raw, &["mixed_inputs", "host_unavailable", "stale_source"]))?
        .done())
}

fn exchange_summary(value: &Value, detail: bool) -> Parsed<Row> {
    let mut required = vec![
        "id",
        "revision",
        "pairId",
        "sender",
        "recipient",
        "direction",
        "kind",
        "title",
        "state",
        "createdAt",
        "updatedAt",
        "expiresAt",
        "canStop",
        "returnState",
    ];
    let mut optional = vec!["parentExchangeId", "rootExchangeId", "blockedReason", "lastStop"];
    if detail {
        required.push("request");
        optional.push("result");
    }
    let row = fields(value, &required, &optional)?;
    let sender = identity(row.get("sender"))?;
    let recipient = identity(row.get("recipient"))?;
    ensure(sender.get("botId") != recipient.get("botId"))?;
    let states = [
        "waiting",
        "queued",
        "running",
        "interrupted",
        "stopping",
        "completed",
        "failed",
        "cancelled",
        "expired",
        "uncertain",
    ];
    let returns = ["reserved", "waiting", "queued", "delivered", "not_applicable"];
    Row::default()
        .with("id", id(row.get("id"))?)
        .with("revision", id(row.get("revision"))?)
        .with("pairId", id(row.get("pairId"))?)
        .with("sender", sender)
        .with("recipient", recipient)
        .with("direction", choice(row.get("direction"), &["sent", "received"])?)
        .with("kind", choice(row.get("kind"), &["request", "question", "status", "fyi"])?)
        .with("title", label(row.get("title"))?)
        .with("state", choice(row.get("state"), &states)?)
        .with("createdAt", time(row.get("createdAt"))?)
        .with("updatedAt", time(row.get("updatedAt"))?)
        .with("expiresAt", time(row.get("expiresAt"))?)
        .with("canStop", boolean(row.get("canStop"))?)
        .with("returnState", choice(row.get("returnState"), &returns)?)
        .maybe("parentExchangeId", row, id)?
        .maybe("rootExchangeId", row, id)?
        .maybe("blockedReason", row, |raw| Ok(text(raw, 1000, 2048, false)?.into()))?
        .maybe("lastStop", row, stop_receipt)
}

/// `parseBotPeerExchangeDetail`.
pub fn parse_bot_peer_exchange_detail(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let base = exchange_summary(value, true)?;
    let row = value.as_object().ok_or(PeerParseError)?;
    let request = fields(row.get("request").ok_or(PeerParseError)?, &["text"], &[])?;
    let request = text(request.get("text"), BOT_PEER_LIMITS.message_bytes, BOT_PEER_LIMITS.message_bytes, false)?;
    Ok(base
        .with("request", Row::default().with("text", request.into()).done())
        .maybe("result", row, |raw| {
            let row = fields(raw.ok_or(PeerParseError)?, &["outcome", "text", "truncated", "createdAt"], &[])?;
            Ok(Row::default()
                .with("outcome", choice(row.get("outcome"), &["completed", "failed", "cancelled", "expired"])?)
                .with(
                    "text",
                    text(row.get("text"), BOT_PEER_LIMITS.result_bytes, BOT_PEER_LIMITS.result_bytes, true)?.into(),
                )
                .with("truncated", boolean(row.get("truncated"))?)
                .with("createdAt", time(row.get("createdAt"))?)
                .done())
        })?
        .done())
}

/// Whether `exchange` was sent or received by `bot_id`, as its direction says.
pub fn exchange_belongs_to(exchange: &Value, bot_id: &str) -> bool {
    let side = if exchange.get("direction").and_then(Value::as_str) == Some("sent") { "sender" } else { "recipient" };
    exchange.get(side).and_then(|peer| peer.get("botId")).and_then(Value::as_str) == Some(bot_id)
}

/// `parseBotPeerExchangeList`.
pub fn parse_bot_peer_exchange_list(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["botId", "revision", "exchanges"], &[])?;
    let bot_id = id(row.get("botId"))?;
    let exchanges = array(row.get("exchanges"), BOT_PEER_LIMITS.exchanges)?
        .iter()
        .map(|raw| Ok(exchange_summary(raw, false)?.done()))
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&exchanges, |exchange| member(exchange, "id"))?;
    let owner = bot_id.as_str().unwrap_or_default();
    ensure(exchanges.iter().all(|exchange| exchange_belongs_to(exchange, owner)))?;
    Ok(Row::default()
        .with("botId", bot_id)
        .with("revision", id(row.get("revision"))?)
        .with("exchanges", Value::Array(exchanges))
        .done())
}

/// `parseBotPeerStopMutation`.
pub fn parse_bot_peer_stop_mutation(value: &Value) -> Parsed<Value> {
    bounded(value, MUTATION_BYTES)?;
    let row = fields(value, &["botId", "exchangeId", "mutationId", "expectedRevision"], &[])?;
    Ok(Row::default()
        .with("botId", id(row.get("botId"))?)
        .with("exchangeId", id(row.get("exchangeId"))?)
        .with("mutationId", uuid(row.get("mutationId"))?)
        .with("expectedRevision", id(row.get("expectedRevision"))?)
        .done())
}

fn peer_result(value: &Value, payload: &str, parse: fn(&Value) -> Parsed<Value>) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let parse = |raw: Option<&Value>| parse(raw.ok_or(PeerParseError)?);
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => {
            let row = fields(value, &["ok", "mutationId", "replayed", payload], &[])?;
            Ok(Row::default()
                .with("ok", true.into())
                .with("mutationId", uuid(row.get("mutationId"))?)
                .with("replayed", boolean(row.get("replayed"))?)
                .with(payload, parse(row.get(payload))?)
                .done())
        }
        Some(false) => {
            let row = fields(value, &["ok", "code", "error"], &[payload])?;
            let codes = ["invalid", "conflict", "unavailable", "history_full", "access_changed", "not_found"];
            Ok(Row::default()
                .with("ok", false.into())
                .with("code", choice(row.get("code"), &codes)?)
                .with("error", text(row.get("error"), 1000, 2048, false)?.into())
                .maybe(payload, row, parse)?
                .done())
        }
        None => Err(PeerParseError),
    }
}

/// `parseBotPeerMutationResult`.
pub fn parse_bot_peer_mutation_result(value: &Value) -> Parsed<Value> {
    peer_result(value, "snapshot", parse_bot_peer_settings)
}

/// `parseBotPeerStopResult`.
pub fn parse_bot_peer_stop_result(value: &Value) -> Parsed<Value> {
    peer_result(value, "exchange", parse_bot_peer_exchange_detail)
}

/// `parseBotPeerEvidence`.
pub fn parse_bot_peer_evidence(value: &Value) -> Parsed<Value> {
    bounded(value, PEER_EVIDENCE_RESPONSE_BYTES)?;
    let required = ["exchangeId", "kind", "botId", "submissionId", "entryId", "title", "text", "truncated"];
    let row = fields(value, &required, &["createdAt"])?;
    Ok(Row::default()
        .with("exchangeId", id(row.get("exchangeId"))?)
        .with("kind", choice(row.get("kind"), &["source", "result"])?)
        .with("botId", id(row.get("botId"))?)
        .with("submissionId", decimal(row.get("submissionId"))?)
        .with("entryId", decimal(row.get("entryId"))?)
        .with("title", label(row.get("title"))?)
        .with(
            "text",
            text(row.get("text"), BOT_PEER_LIMITS.evidence_bytes, BOT_PEER_LIMITS.evidence_bytes, true)?.into(),
        )
        .with("truncated", boolean(row.get("truncated"))?)
        .maybe("createdAt", row, time)?
        .done())
}
