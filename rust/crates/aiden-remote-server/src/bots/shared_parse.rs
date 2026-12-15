//! The strict shared parsers the Bot routes run on request bodies and host answers:
//! `renderer/shared/bot-peers.ts`, `bot-routine-models.ts`, `bot-routine-model-directory.ts`,
//! `bot-execution-resume.ts`, and `connectorFields` (`bot-routine-events/connector-service.ts`).
//!
//! Each returns the normalized record with only its declared fields, in wire order. Every
//! failure is the same [`Invalid`]: the router answers its own text and never the parser's.

use std::collections::HashSet;

use aiden_json::{Object, Value};
use aiden_shared::js;

/// The value does not match its shared contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// A parse result.
pub type Parsed<T> = Result<T, Invalid>;

/// `BOT_PEER_LIMITS.mutationBytes` and `BOT_ROUTINE_MODEL_LIMITS.mutationBytes`.
pub const MUTATION_BYTES: usize = 16 * 1024;
const PUBLIC_BYTES: usize = 900 * 1024;
const PEER_EVIDENCE_RESPONSE_BYTES: usize = 256 * 1024;
const PEER_MESSAGE_BYTES: usize = 8 * 1024;
const PEER_RESULT_BYTES: usize = 16 * 1024;
const PEER_EVIDENCE_BYTES: usize = 32 * 1024;
const PEER_DESCRIPTION_BYTES: usize = 2_048;
const PEER_RECORDS: usize = 128;
const ROUTINE_PROVIDERS: usize = 64;
const ROUTINE_MODELS: usize = 512;
const ROUTINE_RUNS: usize = 64;
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn ensure(ok: bool) -> Parsed<()> {
    if ok { Ok(()) } else { Err(Invalid) }
}

/// `bounded(raw, bytes)`: the UTF-8 size of the encoded value.
fn bounded(value: &Value, bytes: usize) -> Parsed<()> {
    ensure(aiden_json::to_string(value).len() <= bytes)
}

/// `object(raw)` and `fields(row, required, optional)`.
fn fields<'a>(value: &'a Value, required: &[&str], optional: &[&str]) -> Parsed<&'a Object> {
    let row = value.as_object().ok_or(Invalid)?;
    ensure(required.iter().all(|key| row.contains_key(key)))?;
    ensure(row.keys().all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str())))?;
    Ok(row)
}

fn string(value: Option<&Value>) -> Parsed<&str> {
    let text = value.and_then(Value::as_js_string).ok_or(Invalid)?;
    ensure(!text.has_lone_surrogates())?;
    Ok(text.as_str())
}

/// `parseBotPeerId` / `parseBotRoutineModelId`: `^[A-Za-z0-9._:-]{1,160}$`.
fn id(value: Option<&Value>) -> Parsed<Value> {
    let id = string(value)?;
    ensure(is_bot_id(id))?;
    Ok(id.into())
}

/// `^[A-Za-z0-9._:-]{1,160}$`, the Bot and Bot-item path id.
pub fn is_bot_id(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn uuid(value: Option<&Value>) -> Parsed<Value> {
    let uuid = string(value)?;
    let shaped = uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => (b'1'..=b'8').contains(&byte),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
            _ => byte.is_ascii_hexdigit(),
        });
    ensure(shaped)?;
    Ok(uuid.into())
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
    let at = js::safe_integer(value).filter(|at| *at >= 0.0).ok_or(Invalid)?;
    Ok(Value::from(at))
}

fn boolean(value: Option<&Value>) -> Parsed<Value> {
    Ok(value.and_then(Value::as_bool).ok_or(Invalid)?.into())
}

fn choice(value: Option<&Value>, allowed: &[&str]) -> Parsed<Value> {
    let chosen = value.and_then(Value::as_str).ok_or(Invalid)?;
    ensure(allowed.contains(&chosen))?;
    Ok(chosen.into())
}

/// `[1-9][0-9]{0,31}`: a host-issued submission or entry id.
fn decimal(value: Option<&Value>) -> Parsed<Value> {
    let id = string(value)?;
    ensure((1..=32).contains(&id.len()) && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit()))?;
    Ok(id.into())
}

fn array(value: Option<&Value>, limit: usize) -> Parsed<&Vec<Value>> {
    value.and_then(Value::as_array).filter(|items| items.len() <= limit).ok_or(Invalid)
}

/// Refuses two rows with the same `key`.
fn unique(rows: &[Value], key: impl Fn(&Value) -> Option<String>) -> Parsed<()> {
    let mut seen = HashSet::new();
    ensure(rows.iter().all(|row| key(row).is_some_and(|id| seen.insert(id))))
}

fn member(row: &Value, name: &str) -> Option<String> {
    row.get(name).and_then(Value::as_str).map(str::to_owned)
}

/// A record built in wire order, leaving out absent optional fields.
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

// --- Bot peers ------------------------------------------------------------------------------

fn identity(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(Invalid)?, &["botId", "name"], &[])?;
    Ok(Row::default().with("botId", id(row.get("botId"))?).with("name", label(row.get("name"))?).done())
}

/// `parseBotPeerSettings`.
pub fn parse_bot_peer_settings(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["botId", "revision", "routingDescription", "pairs", "updatedAt"], &["lastMutationId"])?;
    let bot_id = id(row.get("botId"))?;
    let pairs = array(row.get("pairs"), PEER_RECORDS)?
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
        .with("routingDescription", text(row.get("routingDescription"), 1_000, PEER_DESCRIPTION_BYTES, true)?.into())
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
    let bots = array(row.get("bots"), PEER_RECORDS)?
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
        .with("action", action.clone())
        .with("botId", id(row.get("botId"))?)
        .with("mutationId", uuid(row.get("mutationId"))?)
        .with("expectedRevision", id(row.get("expectedRevision"))?);
    for key in own {
        let field = if *key == "routingDescription" {
            js::trim(text(row.get(key), 1_000, PEER_DESCRIPTION_BYTES, true)?).into()
        } else {
            id(row.get(key))?
        };
        command = command.with(key, field);
    }
    Ok(command.done())
}

fn stop_receipt(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(Invalid)?, &["mutationId", "state", "at"], &["reason"])?;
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
        .maybe("blockedReason", row, |raw| Ok(text(raw, 1_000, 2_048, false)?.into()))?
        .maybe("lastStop", row, stop_receipt)
}

/// `parseBotPeerExchangeDetail`.
pub fn parse_bot_peer_exchange_detail(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let base = exchange_summary(value, true)?;
    let row = value.as_object().ok_or(Invalid)?;
    let request = fields(row.get("request").ok_or(Invalid)?, &["text"], &[])?;
    let request = text(request.get("text"), PEER_MESSAGE_BYTES, PEER_MESSAGE_BYTES, false)?;
    Ok(base
        .with("request", Row::default().with("text", request.into()).done())
        .maybe("result", row, |raw| {
            let row = fields(raw.ok_or(Invalid)?, &["outcome", "text", "truncated", "createdAt"], &[])?;
            Ok(Row::default()
                .with("outcome", choice(row.get("outcome"), &["completed", "failed", "cancelled", "expired"])?)
                .with("text", text(row.get("text"), PEER_RESULT_BYTES, PEER_RESULT_BYTES, true)?.into())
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
    let exchanges = array(row.get("exchanges"), PEER_RECORDS)?
        .iter()
        .map(|raw| Ok(exchange_summary(raw, false)?.done()))
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&exchanges, |exchange| member(exchange, "id"))?;
    let owner = bot_id.as_str().unwrap_or_default();
    ensure(exchanges.iter().all(|exchange| exchange_belongs_to(exchange, owner)))?;
    Ok(Row::default()
        .with("botId", bot_id.clone())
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

/// The `{ ok: true, …, <payload> } | { ok: false, code, error, <payload>? }` peer results.
fn peer_result(value: &Value, payload: &str, parse: fn(&Value) -> Parsed<Value>) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let parse = |raw: Option<&Value>| parse(raw.ok_or(Invalid)?);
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
                .with("error", text(row.get("error"), 1_000, 2_048, false)?.into())
                .maybe(payload, row, parse)?
                .done())
        }
        None => Err(Invalid),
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
        .with("text", text(row.get("text"), PEER_EVIDENCE_BYTES, PEER_EVIDENCE_BYTES, true)?.into())
        .with("truncated", boolean(row.get("truncated"))?)
        .maybe("createdAt", row, time)?
        .done())
}

// --- Routine models -------------------------------------------------------------------------

fn model_choice(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(Invalid)?, &["providerId", "modelId", "thinkingLevel"], &[])?;
    let level = choice(row.get("thinkingLevel"), &THINKING_LEVELS)?;
    Ok(Row::default()
        .with("providerId", id(row.get("providerId"))?)
        .with("modelId", id(row.get("modelId"))?)
        .with("thinkingLevel", level)
        .done())
}

fn model_selection(value: Option<&Value>) -> Parsed<Value> {
    let row = fields(value.ok_or(Invalid)?, &["mode"], &["primary", "fallback"])?;
    match row.get("mode").and_then(Value::as_str) {
        Some("inherit") if row.len() == 1 => Ok(Row::default().with("mode", "inherit".into()).done()),
        Some("selected") => Ok(Row::default()
            .with("mode", "selected".into())
            .with("primary", model_choice(row.get("primary"))?)
            .maybe("fallback", row, model_choice)?
            .done()),
        _ => Err(Invalid),
    }
}

/// `parseBotRoutineModelSave`.
pub fn parse_bot_routine_model_save(value: &Value) -> Parsed<Value> {
    let required = ["botId", "routineId", "mutationId", "expectedRevision", "catalogRevision", "selection"];
    let row = fields(value, &required, &[])?;
    Ok(Row::default()
        .with("botId", id(row.get("botId"))?)
        .with("routineId", id(row.get("routineId"))?)
        .with("mutationId", uuid(row.get("mutationId"))?)
        .with("expectedRevision", id(row.get("expectedRevision"))?)
        .with("catalogRevision", id(row.get("catalogRevision"))?)
        .with("selection", model_selection(row.get("selection"))?)
        .done())
}

/// `parseBotRoutineModelSettings`.
pub fn parse_bot_routine_model_settings(value: &Value) -> Parsed<Value> {
    let required = ["botId", "routineId", "revision", "selection", "updatedAt"];
    let row = fields(value, &required, &["lastMutationId"])?;
    Ok(Row::default()
        .with("botId", id(row.get("botId"))?)
        .with("routineId", id(row.get("routineId"))?)
        .with("revision", id(row.get("revision"))?)
        .with("selection", model_selection(row.get("selection"))?)
        .with("updatedAt", time(row.get("updatedAt"))?)
        .maybe("lastMutationId", row, uuid)?
        .done())
}

/// `parseBotRoutineModelCatalog`.
pub fn parse_bot_routine_model_catalog(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["revision", "providers"], &[])?;
    let mut count = 0;
    let providers = array(row.get("providers"), ROUTINE_PROVIDERS)?
        .iter()
        .map(|raw| {
            let provider = fields(raw, &["id", "label", "available", "models"], &[])?;
            let models = array(provider.get("models"), ROUTINE_MODELS)?;
            count += models.len();
            ensure(count <= ROUTINE_MODELS)?;
            let models = models
                .iter()
                .map(|raw| {
                    let model = fields(raw, &["id", "label", "available", "supportsImages", "thinkingLevels"], &[])?;
                    let levels = array(model.get("thinkingLevels"), THINKING_LEVELS.len())?
                        .iter()
                        .map(|level| choice(Some(level), &THINKING_LEVELS))
                        .collect::<Parsed<Vec<Value>>>()?;
                    unique(&levels, |level| level.as_str().map(str::to_owned))?;
                    Ok(Row::default()
                        .with("id", id(model.get("id"))?)
                        .with("label", label(model.get("label"))?)
                        .with("available", boolean(model.get("available"))?)
                        .with("supportsImages", boolean(model.get("supportsImages"))?)
                        .with("thinkingLevels", Value::Array(levels))
                        .done())
                })
                .collect::<Parsed<Vec<Value>>>()?;
            unique(&models, |model| member(model, "id"))?;
            Ok(Row::default()
                .with("id", id(provider.get("id"))?)
                .with("label", label(provider.get("label"))?)
                .with("available", boolean(provider.get("available"))?)
                .with("models", Value::Array(models))
                .done())
        })
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&providers, |provider| member(provider, "id"))?;
    Ok(Row::default().with("revision", id(row.get("revision"))?).with("providers", Value::Array(providers)).done())
}

fn run_model(value: Option<&Value>) -> Parsed<Value> {
    let required = ["chosen", "actual", "providerLabel", "modelLabel", "chosenProviderLabel", "chosenModelLabel"];
    let row = fields(value.ok_or(Invalid)?, &required, &["fallbackReason"])?;
    Ok(Row::default()
        .with("chosen", model_choice(row.get("chosen"))?)
        .with("actual", model_choice(row.get("actual"))?)
        .with("providerLabel", label(row.get("providerLabel"))?)
        .with("modelLabel", label(row.get("modelLabel"))?)
        .with("chosenProviderLabel", label(row.get("chosenProviderLabel"))?)
        .with("chosenModelLabel", label(row.get("chosenModelLabel"))?)
        .maybe("fallbackReason", row, |raw| choice(raw, &["model_unavailable", "credentials_unavailable"]))?
        .done())
}

/// `parseBotRoutineModelRuns`.
pub fn parse_bot_routine_model_runs(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let runs = array(Some(value), ROUTINE_RUNS)?
        .iter()
        .map(|raw| {
            let required = ["runId", "admittedAt", "triggerKind", "model"];
            let row = fields(raw, &required, &["submissionId", "startedAt", "scheduledFor", "timezone"])?;
            ensure(!row.contains_key("scheduledFor") || row.contains_key("timezone"))?;
            let triggers = ["scheduled", "manual", "event", "retry", "catch_up"];
            Row::default()
                .with("runId", id(row.get("runId"))?)
                .with("admittedAt", time(row.get("admittedAt"))?)
                .with("triggerKind", choice(row.get("triggerKind"), &triggers)?)
                .with("model", run_model(row.get("model"))?)
                .maybe("submissionId", row, decimal)?
                .maybe("startedAt", row, time)?
                .maybe("scheduledFor", row, time)?
                .maybe("timezone", row, |raw| {
                    let zone = string(raw)?;
                    ensure(zone.len() <= 100 && aiden_schedule::tz::validate_timezone(zone).is_ok())?;
                    Ok(zone.into())
                })
                .map(Row::done)
        })
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&runs, |run| member(run, "runId"))?;
    Ok(Value::Array(runs))
}

/// `parseBotRoutineModelResult`.
pub fn parse_bot_routine_model_result(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let settings = |raw: Option<&Value>| parse_bot_routine_model_settings(raw.ok_or(Invalid)?);
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => {
            let row = fields(value, &["ok", "settings", "mutationId", "replayed"], &[])?;
            Ok(Row::default()
                .with("ok", true.into())
                .with("settings", settings(row.get("settings"))?)
                .with("mutationId", uuid(row.get("mutationId"))?)
                .with("replayed", boolean(row.get("replayed"))?)
                .done())
        }
        Some(false) => {
            let row = fields(value, &["ok", "code", "error"], &["settings"])?;
            let codes = ["conflict", "invalid", "unavailable", "not_found", "history_full"];
            Ok(Row::default()
                .with("ok", false.into())
                .with("code", choice(row.get("code"), &codes)?)
                .with("error", label(row.get("error"))?)
                .maybe("settings", row, settings)?
                .done())
        }
        None => Err(Invalid),
    }
}

/// `parseBotRoutineModelDirectory`.
pub fn parse_bot_routine_model_directory(value: &Value) -> Parsed<Value> {
    bounded(value, PUBLIC_BYTES)?;
    let row = fields(value, &["botId", "routines"], &[])?;
    let routines = array(row.get("routines"), 1_024)?
        .iter()
        .map(|raw| {
            let routine = fields(raw, &["id", "name", "kind"], &[])?;
            Ok(Row::default()
                .with("id", id(routine.get("id"))?)
                .with("name", label(routine.get("name"))?)
                .with("kind", choice(routine.get("kind"), &["scheduled", "event", "watch"])?)
                .done())
        })
        .collect::<Parsed<Vec<Value>>>()?;
    unique(&routines, |routine| member(routine, "id"))?;
    Ok(Row::default().with("botId", id(row.get("botId"))?).with("routines", Value::Array(routines)).done())
}

/// `cost_[a-f0-9]{64}`.
fn cost_receipt(value: Option<&Value>) -> Parsed<Value> {
    let receipt = string(value)?;
    let digest = receipt.strip_prefix("cost_").ok_or(Invalid)?;
    ensure(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))?;
    Ok(receipt.into())
}

/// `parseBotExecutionResumeStatus`.
pub fn parse_bot_execution_resume_status(value: &Value) -> Parsed<Value> {
    let optional = ["interruptedSubmissionId", "costReceiptId"];
    let row = fields(value, &["requiresUnknownCostAcknowledgement"], &optional)?;
    let required = row.get("requiresUnknownCostAcknowledgement").and_then(Value::as_bool).ok_or(Invalid)?;
    ensure(!required || row.contains_key("interruptedSubmissionId"))?;
    ensure(required == row.contains_key("costReceiptId"))?;
    Ok(Row::default()
        .with("requiresUnknownCostAcknowledgement", required.into())
        .maybe("interruptedSubmissionId", row, decimal)?
        .maybe("costReceiptId", row, cost_receipt)?
        .done())
}

// --- Connector watches ----------------------------------------------------------------------

/// `copyBoundedJson` with `{ maxNodes: 200, maxDepth: 5, maxSize: 256 KiB, measure: utf8Size }`.
fn within_json_bounds(value: &Value) -> bool {
    const MAX_NODES: usize = 200;
    const MAX_DEPTH: usize = 5;
    struct Budget {
        nodes: usize,
        remaining: i64,
    }
    fn size(text: &str) -> i64 {
        i64::try_from(text.len()).unwrap_or(i64::MAX / 4)
    }
    fn visit(value: &Value, depth: usize, budget: &mut Budget) -> bool {
        budget.nodes += 1;
        if budget.nodes > MAX_NODES || depth > MAX_DEPTH || budget.remaining <= 0 {
            return false;
        }
        match value {
            Value::Null | Value::Bool(_) => budget.remaining -= 5,
            Value::Number(_) => budget.remaining -= 32,
            Value::String(text) => {
                budget.remaining -= size(text.as_str()) + 2;
                if budget.remaining < 0 {
                    return false;
                }
            }
            Value::Array(items) => {
                budget.remaining -= 2;
                for (index, item) in items.iter().enumerate() {
                    budget.remaining -= size(&index.to_string()) + 4;
                    if !visit(item, depth + 1, budget) {
                        return false;
                    }
                }
            }
            Value::Object(row) => {
                budget.remaining -= 2;
                for (key, item) in row {
                    budget.remaining -= size(key) + 4;
                    if !visit(item, depth + 1, budget) {
                        return false;
                    }
                }
            }
        }
        true
    }
    visit(value, 0, &mut Budget { nodes: 0, remaining: 256 * 1024 })
}

/// `connectorFields(value, allowed)`: a small record with only `allowed` keys.
pub fn connector_fields(value: &Value, allowed: &[&str]) -> Parsed<Object> {
    let row = value.as_object().ok_or(Invalid)?;
    ensure(within_json_bounds(value) && row.keys().all(|key| allowed.contains(&key.as_str())))?;
    Ok(row.clone())
}
