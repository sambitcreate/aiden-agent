//! Event routines store per Bot (`main/services/bot-routine-events/store.ts`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bots::issues::store::{bot_id_from_directory_name, bot_session_directory};
use aiden_bots::routine_trigger::{BotRoutineTrigger, BotWatchSource, parse_bot_routine_trigger};
use aiden_core::Clock;
use aiden_schedule::trigger::ConnectorWatchCondition;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::connector_types::{
    BotConnectorWatchBaseline, BotConnectorWatchBinding, BotConnectorWatchPrivate, ConnectorWatchStorageError,
    parse_connector_baseline, parse_connector_private,
};
use crate::runtime_scope::run_blocking_scoped;
use crate::url_watch_authority::BotUrlWatchAuthority;
use crate::util::{BoxFuture, js_trim, slice_utf16, utf16_len, write_json_atomic_fenced};

pub const BOT_EVENT_ROUTINES_FILE: &str = "event-routines.json";
pub const BOT_EVENT_ROUTINES_MAX: usize = 16;
pub const BOT_WEBHOOK_TOKEN_BYTES: usize = 32;
pub const BOT_WEBHOOK_BODY_BYTES: usize = 16_384;
pub const BOT_WATCH_SNAPSHOT_CHARS: usize = 16_000;
pub const BOT_EVENT_RUNNING_MAX: usize = 4;
pub const BOT_EVENT_DROP_NOTICE_TRIES: usize = 6;
pub const BOT_ROUTINE_EVENT_SEEN_IDS: usize = 200;
pub const BOT_ROUTINE_EVENT_PAYLOAD_CHARS: usize = 4_000;
pub const BOT_ROUTINE_EVENT_MIN_GAP_MS: i64 = 5 * 60_000;
pub const BOT_ROUTINE_EVENT_PER_DAY: usize = 24;
pub const BOT_ROUTINE_EVENT_COALESCE_MS: u64 = 30_000;

/// `BotEventExecutionSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventExecutionSnapshot {
    pub name: String,
    pub prompt: String,
    pub trigger: BotRoutineTrigger,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<ConnectorWatchCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_hash: Option<String>,
}

/// `BotEventReceipt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventReceipt {
    pub event_id: String,
    pub payload: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<BotEventExecutionSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<usize>,
}

/// `BotEventDropPart`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotEventDropPart {
    Card,
    Log,
}

/// `BotEventDropNotice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventDropNotice {
    pub id: String,
    pub reason: String,
    pub held: BotEventReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<Vec<BotEventDropPart>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures: Option<usize>,
}

/// `BotWatchPending`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWatchPending {
    pub event_id: String,
    pub payload: String,
    pub revision: i64,
    pub next_attempt_at: i64,
}

/// `BotWatchState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BotWatchState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_baseline: Option<BotConnectorWatchBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector_item_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<BotWatchPending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    pub failures: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsettled_failure: Option<bool>,
}

/// `BotEventDayCount`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotEventDayCount {
    pub key: String,
    pub count: usize,
}

/// `BotEventRoutine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventRoutine {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub trigger: BotRoutineTrigger,
    pub enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_proposal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connector: Option<BotConnectorWatchPrivate>,
    pub seen_event_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<BotEventDayCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<BotEventReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<Vec<BotEventReceipt>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_notices: Option<Vec<BotEventDropNotice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<BotWatchState>,
}

/// `BotWatchView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotWatchView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_since: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    pub failures: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// `BotEventRoutineView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotEventRoutineView {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub trigger: BotRoutineTrigger,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<BotWatchView>,
}

/// `viewOf`.
pub fn view_of(routine: &BotEventRoutine) -> BotEventRoutineView {
    let watch = if matches!(routine.trigger, BotRoutineTrigger::Watch { .. }) {
        routine.watch.as_ref().map(|w| BotWatchView {
            same_since: w.same_since,
            last_check_at: w.last_check_at,
            next_check_at: w.next_check_at,
            last_result: w.last_result.clone(),
            failures: w.failures,
            last_error: w.last_error.clone(),
        })
    } else {
        None
    };
    BotEventRoutineView {
        id: routine.id.clone(),
        bot_id: routine.bot_id.clone(),
        name: routine.name.clone(),
        prompt: routine.prompt.clone(),
        trigger: routine.trigger.clone(),
        enabled: routine.enabled,
        last_run_at: routine.last_run_at,
        watch,
    }
}

/// `hashWebhookToken`.
pub fn hash_webhook_token(token: &str) -> String {
    crate::util::sha256_hex(token)
}

/// `mintBotWebhookToken`: the token and its stored hash. Fails rather than mint a guessable token
/// when the system has no randomness.
pub fn mint_bot_webhook_token() -> Result<(String, String), String> {
    let mut bytes = [0u8; BOT_WEBHOOK_TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| format!("A secure link could not be made: {error}"))?;
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let hash = hash_webhook_token(&token);
    Ok((token, hash))
}

fn same_hash(a: &str, b: &str) -> bool {
    if a.len() != 64 || b.len() != 64 {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn fresh_watch(at: i64) -> BotWatchState {
    BotWatchState { failures: 0, next_check_at: Some(at), ..Default::default() }
}

fn strip_untrusted_persisted_false(value: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    if obj.get("kind").and_then(serde_json::Value::as_str) == Some("watch")
        && obj.get("agentProposed") == Some(&serde_json::Value::Bool(false))
        && obj
            .get("source")
            .and_then(serde_json::Value::as_object)
            .and_then(|s| s.get("type"))
            .and_then(serde_json::Value::as_str)
            == Some("url")
    {
        let mut copy = obj.clone();
        copy.remove("agentProposed");
        return serde_json::Value::Object(copy);
    }
    value.clone()
}

fn is_valid_pending_event_id(id: &str) -> bool {
    let Some((left, right)) = id.split_once('-') else {
        return false;
    };
    left.len() == 24
        && left.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !right.is_empty()
        && right.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn parse_watch_pending(value: &serde_json::Value) -> Option<BotWatchPending> {
    let obj = value.as_object()?;
    let event_id = obj.get("eventId")?.as_str()?;
    let payload = obj.get("payload")?.as_str()?;
    let revision = obj.get("revision")?.as_i64()?;
    let next_attempt_at = obj.get("nextAttemptAt")?.as_i64()?;
    if !is_valid_pending_event_id(event_id)
        || utf16_len(payload) > BOT_ROUTINE_EVENT_PAYLOAD_CHARS * 2
        || payload.chars().count() > BOT_ROUTINE_EVENT_PAYLOAD_CHARS
        || revision < 0
        || next_attempt_at < 0
    {
        return None;
    }
    Some(BotWatchPending { event_id: event_id.to_owned(), payload: payload.to_owned(), revision, next_attempt_at })
}

fn parse_watch_state(
    value: Option<&serde_json::Value>,
    binding: Option<&BotConnectorWatchBinding>,
) -> Result<BotWatchState, ConnectorWatchStorageError> {
    let Some(obj) = value.and_then(serde_json::Value::as_object) else {
        if binding.is_some() && value.is_some() {
            return Err(ConnectorWatchStorageError);
        }
        return Ok(BotWatchState::default());
    };
    let pending = obj.get("pending").and_then(parse_watch_pending);
    let aiden_baseline_val = obj.get("connectorBaseline").and_then(|v| aiden_json::to_value(v).ok());
    let connector_baseline = parse_connector_baseline(aiden_baseline_val.as_ref(), binding)?;
    const WATCH_RESULTS: [&str; 4] = ["baseline", "no_change", "changed", "error"];
    if binding.is_some() {
        const KNOWN: [&str; 12] = [
            "pending",
            "connectorBaseline",
            "connectorItemCount",
            "hash",
            "snapshot",
            "sameSince",
            "lastCheckAt",
            "nextCheckAt",
            "lastResult",
            "failures",
            "lastError",
            "unsettledFailure",
        ];
        if obj.keys().any(|k| !KNOWN.contains(&k.as_str()))
            || (obj.contains_key("pending") && pending.is_none())
            || (obj.contains_key("hash")
                && (obj.get("hash").and_then(serde_json::Value::as_str).is_none_or(|h| !is_hex_64(h))
                    || connector_baseline.is_none()))
            || (obj.contains_key("connectorItemCount")
                && obj.get("connectorItemCount").and_then(serde_json::Value::as_i64).is_none_or(|n| n < 0))
            || ["sameSince", "lastCheckAt", "nextCheckAt"]
                .iter()
                .any(|k| obj.contains_key(*k) && obj.get(*k).and_then(serde_json::Value::as_i64).is_none_or(|n| n < 0))
            || (obj.contains_key("failures")
                && obj.get("failures").and_then(serde_json::Value::as_i64).is_none_or(|n| n < 0))
            || (obj.contains_key("lastResult")
                && obj
                    .get("lastResult")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|r| !WATCH_RESULTS.contains(&r)))
        {
            return Err(ConnectorWatchStorageError);
        }
    }
    Ok(BotWatchState {
        pending,
        connector_baseline,
        connector_item_count: obj.get("connectorItemCount").and_then(serde_json::Value::as_i64).filter(|&n| n >= 0),
        hash: obj.get("hash").and_then(serde_json::Value::as_str).filter(|h| is_hex_64(h)).map(str::to_owned),
        snapshot: obj
            .get("snapshot")
            .and_then(serde_json::Value::as_str)
            .map(|s| slice_utf16(s, BOT_WATCH_SNAPSHOT_CHARS)),
        same_since: obj.get("sameSince").and_then(serde_json::Value::as_i64),
        last_check_at: obj.get("lastCheckAt").and_then(serde_json::Value::as_i64),
        next_check_at: obj.get("nextCheckAt").and_then(serde_json::Value::as_i64),
        last_result: obj
            .get("lastResult")
            .and_then(serde_json::Value::as_str)
            .filter(|r| WATCH_RESULTS.contains(r))
            .map(str::to_owned),
        failures: obj.get("failures").and_then(serde_json::Value::as_i64).filter(|&n| n >= 0).unwrap_or(0),
        last_error: obj.get("lastError").and_then(serde_json::Value::as_str).map(|s| slice_utf16(s, 200)),
        unsettled_failure: if obj.get("unsettledFailure") == Some(&serde_json::Value::Bool(true)) {
            Some(true)
        } else {
            None
        },
    })
}

fn clean_input(
    name: &str,
    prompt: &str,
    trigger_val: &serde_json::Value,
) -> Result<(String, String, BotRoutineTrigger), String> {
    let name = js_trim(name);
    let prompt = js_trim(prompt);
    if name.is_empty() || name.chars().count() > 120 {
        return Err("Give the routine a name of at most 120 characters.".to_owned());
    }
    if prompt.is_empty() || utf16_len(prompt) > 32 * 1024 {
        return Err("Say what the routine should do.".to_owned());
    }
    let trigger = parse_bot_routine_trigger(trigger_val)?;
    Ok((name.to_owned(), prompt.to_owned(), trigger))
}

fn parse_execution_snapshot(
    value: Option<&serde_json::Value>,
    connector: Option<&BotConnectorWatchPrivate>,
) -> Result<Option<BotEventExecutionSnapshot>, ConnectorWatchStorageError> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(row) = val.as_object() else {
        return Err(ConnectorWatchStorageError);
    };
    let Some(name) = row.get("name").and_then(serde_json::Value::as_str) else {
        return Err(ConnectorWatchStorageError);
    };
    let Some(prompt) = row.get("prompt").and_then(serde_json::Value::as_str) else {
        return Err(ConnectorWatchStorageError);
    };
    let Some(created_at) = row.get("createdAt").and_then(serde_json::Value::as_i64) else {
        return Err(ConnectorWatchStorageError);
    };
    let Some(updated_at) = row.get("updatedAt").and_then(serde_json::Value::as_i64) else {
        return Err(ConnectorWatchStorageError);
    };
    let choice_hash = match row.get("choiceHash") {
        None => None,
        Some(v) => {
            let Some(s) = v.as_str() else {
                return Err(ConnectorWatchStorageError);
            };
            if !is_hex_64(s) {
                return Err(ConnectorWatchStorageError);
            }
            Some(s.to_owned())
        }
    };
    let Some(trigger_val) = row.get("trigger") else {
        return Err(ConnectorWatchStorageError);
    };
    let (clean_name, clean_prompt, trigger) =
        clean_input(name, prompt, trigger_val).map_err(|_| ConnectorWatchStorageError)?;
    let condition = match row.get("condition") {
        None => None,
        Some(cond_val) => {
            let Some(conn) = connector else {
                return Err(ConnectorWatchStorageError);
            };
            let mut probe = aiden_json::to_value(conn).map_err(|_| ConnectorWatchStorageError)?;
            let aiden_cond = aiden_json::to_value(cond_val).map_err(|_| ConnectorWatchStorageError)?;
            probe.as_object_mut().ok_or(ConnectorWatchStorageError)?.insert("condition", aiden_cond);
            let parsed = parse_connector_private(&probe).ok_or(ConnectorWatchStorageError)?;
            Some(parsed.condition)
        }
    };
    Ok(Some(BotEventExecutionSnapshot {
        name: clean_name,
        prompt: clean_prompt,
        trigger,
        created_at,
        updated_at,
        condition,
        choice_hash,
    }))
}

fn parse_routine(
    value: &serde_json::Value,
    bot_id: &str,
) -> Result<Option<BotEventRoutine>, ConnectorWatchStorageError> {
    let Some(record) = value.as_object() else {
        return Ok(None);
    };
    if record.get("botId").and_then(serde_json::Value::as_str) != Some(bot_id) {
        return Ok(None);
    }
    let Some(id) = record.get("id").and_then(serde_json::Value::as_str) else { return Ok(None) };
    let Some(name) = record.get("name").and_then(serde_json::Value::as_str) else { return Ok(None) };
    let Some(prompt) = record.get("prompt").and_then(serde_json::Value::as_str) else { return Ok(None) };
    let Some(enabled) = record.get("enabled").and_then(serde_json::Value::as_bool) else { return Ok(None) };
    let Some(created_at) = record.get("createdAt").and_then(serde_json::Value::as_i64) else { return Ok(None) };
    let Some(updated_at) = record.get("updatedAt").and_then(serde_json::Value::as_i64) else { return Ok(None) };
    let Some(raw_trigger) = record.get("trigger") else { return Ok(None) };
    let stripped = strip_untrusted_persisted_false(raw_trigger);
    let Ok(mut trigger) = parse_bot_routine_trigger(&stripped) else {
        return Ok(None);
    };
    let source_proposal_id = record.get("sourceProposalId").and_then(serde_json::Value::as_str).map(str::to_owned);
    if let BotRoutineTrigger::Watch { source: BotWatchSource::Url { .. }, ref mut agent_proposed, .. } = trigger
        && source_proposal_id.is_some()
    {
        *agent_proposed = Some(true);
    }
    let connector = record
        .get("connector")
        .and_then(|value| aiden_json::to_value(value).ok())
        .and_then(|value| parse_connector_private(&value));
    if let BotRoutineTrigger::Watch { source: BotWatchSource::Connector { ref watch_id }, .. } = trigger
        && (connector.is_none() || watch_id != id)
    {
        return Err(ConnectorWatchStorageError);
    }
    let token_hash = if matches!(trigger, BotRoutineTrigger::Webhook) {
        let Some(h) = record.get("tokenHash").and_then(serde_json::Value::as_str) else {
            return Ok(None);
        };
        if !is_hex_64(h) {
            return Ok(None);
        }
        Some(h.to_owned())
    } else {
        None
    };
    let seen_event_ids: Vec<String> = record
        .get("seenEventIds")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            let mut v: Vec<String> = arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
            if v.len() > BOT_ROUTINE_EVENT_SEEN_IDS {
                v = v.split_off(v.len() - BOT_ROUTINE_EVENT_SEEN_IDS);
            }
            v
        })
        .unwrap_or_default();
    let day = record.get("day").and_then(serde_json::Value::as_object).and_then(|d| {
        Some(BotEventDayCount { key: d.get("key")?.as_str()?.to_owned(), count: d.get("count")?.as_u64()? as usize })
    });
    let held = record.get("held").and_then(serde_json::Value::as_object).and_then(|h| {
        Some(BotEventReceipt {
            event_id: h.get("eventId")?.as_str()?.to_owned(),
            payload: h.get("payload")?.as_str()?.to_owned(),
            at: h.get("at")?.as_i64()?,
            watch_revision: h.get("watchRevision").and_then(serde_json::Value::as_i64),
            claim_pending: None,
            execution: None,
            // Only scheduled tasks retry, so the Bot store doesn't keep these.
            retries: None,
        })
    });
    let mut running = Vec::new();
    if let Some(rows) = record.get("running").and_then(serde_json::Value::as_array) {
        let valid: Vec<_> = rows
            .iter()
            .filter_map(|row| {
                let row = row.as_object()?;
                let event_id = row.get("eventId")?.as_str()?;
                let payload = row.get("payload")?.as_str()?;
                Some((row, event_id, payload, row.get("at")?.as_i64()?))
            })
            .collect();
        for &(row, event_id, payload, at) in &valid[valid.len().saturating_sub(BOT_EVENT_RUNNING_MAX)..] {
            let execution = parse_execution_snapshot(row.get("execution"), connector.as_ref())?;
            let claim_pending = match row.get("claimPending") {
                None => None,
                Some(serde_json::Value::Bool(true))
                    if execution.as_ref().is_some_and(|snapshot| snapshot.choice_hash.is_some()) =>
                {
                    Some(true)
                }
                Some(_) => return Err(ConnectorWatchStorageError),
            };
            running.push(BotEventReceipt {
                event_id: event_id.to_owned(),
                payload: payload.to_owned(),
                at,
                watch_revision: row.get("watchRevision").and_then(serde_json::Value::as_i64),
                claim_pending,
                execution,
                retries: None,
            });
        }
    }
    let running = (!running.is_empty()).then_some(running);
    let watch = if matches!(trigger, BotRoutineTrigger::Watch { .. }) {
        Some(parse_watch_state(record.get("watch"), connector.as_ref().map(|c| &c.binding))?)
    } else {
        None
    };
    Ok(Some(BotEventRoutine {
        id: id.to_owned(),
        bot_id: bot_id.to_owned(),
        name: name.to_owned(),
        prompt: prompt.to_owned(),
        trigger,
        enabled,
        created_at,
        updated_at,
        token_hash,
        source_proposal_id,
        connector,
        seen_event_ids,
        last_run_at: record.get("lastRunAt").and_then(serde_json::Value::as_i64),
        day,
        held,
        running,
        drop_notices: None,
        watch,
    }))
}

fn next_watch_state(
    state: &BotWatchState,
    before: &BotRoutineTrigger,
    after: &BotRoutineTrigger,
    reenabled: bool,
    at: i64,
) -> BotWatchState {
    let (
        BotRoutineTrigger::Watch { source: before_src, every_minutes: before_min, agent_proposed: before_ap },
        BotRoutineTrigger::Watch { source: after_src, every_minutes: after_min, agent_proposed: after_ap },
    ) = (before, after)
    else {
        return state.clone();
    };
    if before_src != after_src {
        let unsettled = state.unsettled_failure == Some(true)
            || state.failures > 0
            || state.last_result.as_deref() == Some("error");
        let mut fresh = fresh_watch(at);
        if unsettled {
            fresh.unsettled_failure = Some(true);
        }
        return fresh;
    }
    let mut next = state.clone();
    if before_min != after_min {
        next.next_check_at = Some(next.last_check_at.unwrap_or(at) + (*after_min as i64) * 60_000);
    }
    if *before_ap == Some(true) && *after_ap != Some(true) {
        let unsettled = state.unsettled_failure == Some(true)
            || state.failures > 0
            || state.last_result.as_deref() == Some("error");
        if state.hash.is_none() {
            let mut fresh = fresh_watch(at);
            if unsettled {
                fresh.unsettled_failure = Some(true);
            }
            return fresh;
        }
        next.last_error = None;
        if next.last_result.as_deref() == Some("error") {
            next.last_result = None;
        }
        next.failures = 0;
        next.next_check_at = Some(at);
        if unsettled {
            next.unsettled_failure = Some(true);
        }
    }
    if reenabled {
        next.failures = 0;
        next.next_check_at = Some(at);
    }
    next
}

/// `BotEventPublicationGuard`.
#[derive(Clone)]
pub struct BotEventPublicationGuard {
    pub assert_current: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    pub before_publish: Option<Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>>,
}

/// `BotEventRoutineCreateInput`.
#[derive(Debug, Clone)]
pub struct BotEventRoutineCreateInput {
    pub id: Option<String>,
    pub name: String,
    pub prompt: String,
    pub trigger: serde_json::Value,
    pub enabled: Option<bool>,
    pub connector: Option<BotConnectorWatchPrivate>,
    pub source_proposal_id: Option<String>,
}

/// `BotEventRoutineUpdateInput`.
#[derive(Debug, Clone, Default)]
pub struct BotEventRoutineUpdateInput {
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub trigger: Option<serde_json::Value>,
    pub enabled: Option<bool>,
    pub approve_owner_url: Option<bool>,
    pub expected_trigger: Option<serde_json::Value>,
}

/// Result of `create`.
#[derive(Debug, Clone)]
pub struct CreatedBotEventRoutine {
    pub routine: BotEventRoutine,
    pub token: Option<String>,
}

/// Options for [`create_bot_event_routine_store`].
pub struct BotEventRoutineStoreOptions {
    pub profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub url_watch_authority: Option<Arc<dyn BotUrlWatchAuthority>>,
}

/// `BotEventRoutineStore`.
#[derive(Clone)]
pub struct BotEventRoutineStore {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    url_watch_authority: Option<Arc<dyn BotUrlWatchAuthority>>,
    locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

fn default_now_ms() -> i64 {
    aiden_core::SystemClock::new().now_ms()
}

impl BotEventRoutineStore {
    fn lock_for(&self, bot_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_EVENT_ROUTINES_FILE))
    }

    async fn lock(&self, bot_id: &str) -> Arc<OwnedMutexGuard<()>> {
        Arc::new(self.lock_for(bot_id).lock_owned().await)
    }

    async fn load(&self, bot_id: &str) -> Result<Vec<BotEventRoutine>, String> {
        let file = self.file_of(bot_id)?;
        let raw = match tokio::fs::read(&file).await {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(ConnectorWatchStorageError.to_string()),
        };
        // JavaScript text may hold half a surrogate pair, which serde_json would refuse outright.
        let parsed =
            aiden_json::parse(&String::from_utf8_lossy(&raw)).map_err(|_| ConnectorWatchStorageError.to_string())?;
        let parsed = serde_json::Value::from(&parsed);
        let Some(arr) = parsed.as_array() else {
            return Err(ConnectorWatchStorageError.to_string());
        };
        let mut routines = Vec::new();
        for item in arr {
            if let Some(routine) = parse_routine(item, bot_id).map_err(|e| e.to_string())? {
                routines.push(routine);
            }
        }
        let has_url_watch = routines
            .iter()
            .any(|r| matches!(r.trigger, BotRoutineTrigger::Watch { source: BotWatchSource::Url { .. }, .. }));
        if !has_url_watch {
            return Ok(routines);
        }
        let Some(auth) = &self.url_watch_authority else {
            return Ok(routines);
        };
        let owner_sources = auth.owner_sources_for_bot(bot_id).await;
        for routine in &mut routines {
            if let BotRoutineTrigger::Watch {
                source: BotWatchSource::Url { ref url }, ref mut agent_proposed, ..
            } = routine.trigger
            {
                if owner_sources.get(&routine.id).is_some_and(|u| u == url) {
                    *agent_proposed = None;
                } else {
                    *agent_proposed = Some(true);
                }
            }
        }
        Ok(routines)
    }

    /// Publishes off the async threads. The Bot's lock moves in with the write, so a caller that
    /// is dropped midway can neither abandon it half done nor let the next change start early.
    async fn save(
        &self,
        bot_id: &str,
        routines: &[BotEventRoutine],
        guard: Option<&BotEventPublicationGuard>,
        lock: &Arc<OwnedMutexGuard<()>>,
    ) -> Result<(), String> {
        if let Some(guard) = guard {
            (guard.assert_current)()?;
        }
        let file = self.file_of(bot_id)?;
        let value = aiden_json::to_value(routines).map_err(|error| error.to_string())?;
        let guard = guard.cloned();
        let lock = lock.clone();
        run_blocking_scoped(move |runtime| {
            let fence = || {
                let Some(guard) = &guard else { return Ok(()) };
                if let Some(before_publish) = &guard.before_publish {
                    runtime.block_on(before_publish())?;
                }
                (guard.assert_current)()
            };
            let written = write_json_atomic_fenced(&file, &value, false, 0o600, Some(0o700), Some(&fence), None);
            drop(lock);
            written
        })
        .await?
    }

    /// `list`.
    pub async fn list(&self, bot_id: &str) -> Result<Vec<BotEventRoutine>, String> {
        self.load(bot_id).await
    }

    /// `all`: every Bot's event routines, for the sources that watch for events.
    pub async fn all(&self) -> Result<Vec<BotEventRoutine>, String> {
        let root = (self.profile_dir)().join("bots");
        let mut names = Vec::new();
        if let Ok(mut entries) = tokio::fs::read_dir(&root).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                names.push(entry.file_name());
            }
        }
        names.sort();
        let mut routines = Vec::new();
        for name in names {
            let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else { continue };
            if let Some(bot_id) = bot_id_from_directory_name(name) {
                routines.extend(self.load(&bot_id).await?);
            }
        }
        Ok(routines)
    }

    /// `create`.
    pub async fn create(
        &self,
        bot_id: &str,
        input: BotEventRoutineCreateInput,
        validate: Option<&(dyn Fn(&[BotEventRoutine]) -> Result<(), String> + Send + Sync)>,
        guard: Option<&BotEventPublicationGuard>,
    ) -> Result<CreatedBotEventRoutine, String> {
        let lock = self.lock(bot_id).await;
        let (clean_name, clean_prompt, clean_trigger) = clean_input(&input.name, &input.prompt, &input.trigger)?;
        let is_bot_proposed_url = matches!(
            clean_trigger,
            BotRoutineTrigger::Watch { source: BotWatchSource::Url { .. }, agent_proposed, .. }
            if input.source_proposal_id.is_some() || agent_proposed == Some(true)
        );
        let trigger = if is_bot_proposed_url {
            match clean_trigger {
                BotRoutineTrigger::Watch { source, every_minutes, .. } => {
                    BotRoutineTrigger::Watch { source, every_minutes, agent_proposed: Some(true) }
                }
                other => other,
            }
        } else {
            clean_trigger
        };
        if let BotRoutineTrigger::Watch { source: BotWatchSource::Connector { ref watch_id }, .. } = trigger
            && (input.connector.is_none() || input.id.as_deref() != Some(watch_id.as_str()))
        {
            return Err("A connector watch requires an approved host binding.".to_owned());
        }
        let now_ts = (self.now)();
        let routines: Vec<BotEventRoutine> = self
            .load(bot_id)
            .await?
            .into_iter()
            .filter(|r| r.connector.as_ref().and_then(|c| c.deleted_at).is_none_or(|d| d >= now_ts - 86_400_000))
            .collect();
        if routines.iter().filter(|r| r.connector.as_ref().and_then(|c| c.deleted_at).is_some()).count() >= 128 {
            return Err("Too many recent deleted connector watches. Try again tomorrow.".to_owned());
        }
        if let Some(ref id) = input.id
            && let Some(existing) = routines.iter().find(|r| r.id == *id)
        {
            return Ok(CreatedBotEventRoutine { routine: existing.clone(), token: None });
        }
        if let Some(ref prop_id) = input.source_proposal_id
            && let Some(existing) = routines.iter().find(|r| r.source_proposal_id.as_deref() == Some(prop_id.as_str()))
        {
            return Ok(CreatedBotEventRoutine { routine: existing.clone(), token: None });
        }
        if routines.iter().filter(|r| r.connector.as_ref().and_then(|c| c.deleted_at).is_none()).count()
            >= BOT_EVENT_ROUTINES_MAX
        {
            return Err("This Bot has as many event routines as it can keep.".to_owned());
        }
        let at = (self.now)();
        let minted = if matches!(trigger, BotRoutineTrigger::Webhook) { Some(mint_bot_webhook_token()?) } else { None };
        let routine = BotEventRoutine {
            id: input.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            bot_id: bot_id.to_owned(),
            name: clean_name,
            prompt: clean_prompt,
            trigger: trigger.clone(),
            enabled: input.enabled.unwrap_or(true),
            created_at: at,
            updated_at: at,
            token_hash: minted.as_ref().map(|(_, h)| h.clone()),
            source_proposal_id: input.source_proposal_id,
            connector: input.connector,
            seen_event_ids: Vec::new(),
            last_run_at: None,
            day: None,
            held: None,
            running: None,
            drop_notices: None,
            watch: if matches!(trigger, BotRoutineTrigger::Watch { .. }) { Some(fresh_watch(at)) } else { None },
        };
        let mut next = routines;
        next.push(routine.clone());
        if let Some(g) = guard {
            (g.assert_current)()?;
        }
        if let Some(v) = validate {
            v(&next)?;
        }
        if let (Some(auth), false, BotRoutineTrigger::Watch { source: BotWatchSource::Url { url }, .. }) =
            (&self.url_watch_authority, is_bot_proposed_url, &trigger)
        {
            auth.approve_owner_source(bot_id, &routine.id, url).await?;
            if let Err(err) = self.save(bot_id, &next, guard, &lock).await {
                auth.revoke(bot_id, &routine.id).await.ok();
                return Err(err);
            }
        } else {
            self.save(bot_id, &next, guard, &lock).await?;
        }
        Ok(CreatedBotEventRoutine { routine, token: minted.map(|(t, _)| t) })
    }

    /// `findBySourceProposal`.
    pub async fn find_by_source_proposal(
        &self,
        bot_id: &str,
        proposal_id: &str,
    ) -> Result<Option<BotEventRoutine>, String> {
        Ok(self.load(bot_id).await?.into_iter().find(|r| r.source_proposal_id.as_deref() == Some(proposal_id)))
    }

    /// `update`.
    pub async fn update(
        &self,
        bot_id: &str,
        id: &str,
        input: BotEventRoutineUpdateInput,
    ) -> Result<BotEventRoutine, String> {
        let lock = self.lock(bot_id).await;
        if let Some(false) = input.approve_owner_url {
            return Err("Invalid event routine update.".to_owned());
        }
        let approve_owner_url = input.approve_owner_url == Some(true);
        if approve_owner_url && input.trigger.is_none() {
            return Err("Approving a watch address requires a web address watch trigger.".to_owned());
        }
        let mut routines = self.load(bot_id).await?;
        let Some(index) = routines.iter().position(|r| r.id == id) else {
            return Err("This routine no longer exists.".to_owned());
        };
        let current = routines[index].clone();
        if current.connector.is_some() {
            return Err("Use the connector watch controls to edit this watch.".to_owned());
        }
        let trigger_val = match &input.trigger {
            Some(v) => v.clone(),
            None => serde_json::to_value(&current.trigger).map_err(|e| e.to_string())?,
        };
        let (clean_name, clean_prompt, clean_trigger) = clean_input(
            input.name.as_deref().unwrap_or(&current.name),
            input.prompt.as_deref().unwrap_or(&current.prompt),
            &trigger_val,
        )?;
        let same_kind = std::mem::discriminant(&clean_trigger) == std::mem::discriminant(&current.trigger);
        if !same_kind {
            return Err("Make a new routine to change what starts it.".to_owned());
        }
        if let Some(ref expected_val) = input.expected_trigger
            && let BotRoutineTrigger::Watch { source: ref cur_src, .. } = current.trigger
        {
            let expected = parse_bot_routine_trigger(expected_val)?;
            let matches_src =
                matches!(expected, BotRoutineTrigger::Watch { source: ref exp_src, .. } if exp_src == cur_src);
            if !matches_src {
                return Err(
                    "What this routine watches changed while you were editing it. Close it and open it again to see the change."
                        .to_owned(),
                );
            }
        }
        if approve_owner_url
            && !matches!(clean_trigger, BotRoutineTrigger::Watch { source: BotWatchSource::Url { .. }, .. })
        {
            return Err("Approving a watch address requires a web address watch trigger.".to_owned());
        }
        let mut trigger = clean_trigger;
        enum AuthorityAction {
            Approve { url: String, previous_url: Option<String> },
            Revoke { previous_url: Option<String> },
        }
        let mut authority_action: Option<AuthorityAction> = None;
        if let (
            BotRoutineTrigger::Watch { source: new_src, every_minutes, .. },
            BotRoutineTrigger::Watch { source: cur_src, agent_proposed: cur_ap, .. },
        ) = (&trigger, &current.trigger)
        {
            let source_changed = new_src != cur_src;
            let previous_owner_url = match cur_src {
                BotWatchSource::Url { url } if *cur_ap != Some(true) => Some(url.clone()),
                _ => None,
            };
            match new_src {
                BotWatchSource::Url { url } => {
                    let next_url = url.clone();
                    if source_changed || approve_owner_url {
                        trigger = BotRoutineTrigger::Watch {
                            source: new_src.clone(),
                            every_minutes: *every_minutes,
                            agent_proposed: None,
                        };
                        authority_action =
                            Some(AuthorityAction::Approve { url: next_url, previous_url: previous_owner_url });
                    } else {
                        trigger = BotRoutineTrigger::Watch {
                            source: new_src.clone(),
                            every_minutes: *every_minutes,
                            agent_proposed: if *cur_ap == Some(true) { Some(true) } else { None },
                        };
                    }
                }
                _ => {
                    if matches!(cur_src, BotWatchSource::Url { .. }) {
                        authority_action = Some(AuthorityAction::Revoke { previous_url: previous_owner_url });
                    }
                }
            }
        }
        let at = (self.now)();
        let revision = at.max(current.updated_at + 1);
        let enabled = input.enabled.unwrap_or(current.enabled);
        let mut next = BotEventRoutine {
            name: clean_name.clone(),
            prompt: clean_prompt.clone(),
            trigger: trigger.clone(),
            enabled,
            updated_at: revision,
            ..current.clone()
        };
        if matches!(trigger, BotRoutineTrigger::FileChange { .. }) && trigger != current.trigger {
            next.held = None;
            next.running = None;
        }
        if matches!(trigger, BotRoutineTrigger::Watch { .. })
            && matches!(current.trigger, BotRoutineTrigger::Watch { .. })
        {
            let mut next_w = next_watch_state(
                current.watch.as_ref().unwrap_or(&BotWatchState::default()),
                &current.trigger,
                &trigger,
                !current.enabled && enabled,
                at,
            );
            if let Some(ref mut pending) = next_w.pending {
                if clean_prompt != current.prompt {
                    next_w.pending = None;
                } else {
                    pending.revision = revision;
                }
            }
            next.watch = Some(next_w);
            let same_src = match (&trigger, &current.trigger) {
                (BotRoutineTrigger::Watch { source: a, .. }, BotRoutineTrigger::Watch { source: b, .. }) => a == b,
                _ => false,
            };
            if clean_prompt == current.prompt && same_src {
                if let Some(ref mut h) = next.held
                    && h.watch_revision == Some(current.updated_at)
                {
                    h.watch_revision = Some(revision);
                }
                if let Some(ref mut run_list) = next.running {
                    for ev in run_list.iter_mut() {
                        if ev.watch_revision == Some(current.updated_at) {
                            ev.watch_revision = Some(revision);
                        }
                    }
                }
            } else {
                next.held = None;
                next.running = None;
            }
        }
        routines[index] = next.clone();
        if let (Some(auth), Some(action)) = (&self.url_watch_authority, authority_action) {
            match &action {
                AuthorityAction::Approve { url, .. } => auth.approve_owner_source(bot_id, id, url).await?,
                AuthorityAction::Revoke { .. } => auth.revoke(bot_id, id).await?,
            }
            if let Err(err) = self.save(bot_id, &routines, None, &lock).await {
                match action {
                    AuthorityAction::Approve { previous_url: Some(prev), .. }
                    | AuthorityAction::Revoke { previous_url: Some(prev) } => {
                        auth.approve_owner_source(bot_id, id, &prev).await.ok();
                    }
                    AuthorityAction::Approve { previous_url: None, .. } => {
                        auth.revoke(bot_id, id).await.ok();
                    }
                    AuthorityAction::Revoke { previous_url: None } => {}
                }
                return Err(err);
            }
        } else {
            self.save(bot_id, &routines, None, &lock).await?;
        }
        Ok(next)
    }

    /// `pause`.
    pub async fn pause(&self, bot_id: &str, id: &str) -> Result<BotEventRoutine, String> {
        let lock = self.lock(bot_id).await;
        let mut routines = self.load(bot_id).await?;
        let Some(index) =
            routines.iter().position(|r| r.id == id && r.connector.as_ref().and_then(|c| c.deleted_at).is_none())
        else {
            return Err("This routine no longer exists.".to_owned());
        };
        let current = routines[index].clone();
        if !current.enabled {
            return Ok(current);
        }
        let revision = (self.now)().max(current.updated_at + 1);
        let mut next = BotEventRoutine { enabled: false, updated_at: revision, ..current.clone() };
        if let Some(ref mut w) = next.watch {
            if let Some(ref mut p) = w.pending {
                p.revision = revision;
            }
            if let Some(ref mut h) = next.held
                && h.watch_revision == Some(current.updated_at)
            {
                h.watch_revision = Some(revision);
            }
            if let Some(run_list) = current.running {
                let updated: Vec<BotEventReceipt> = run_list
                    .into_iter()
                    .filter(|ev| ev.watch_revision == Some(current.updated_at))
                    .map(|mut ev| {
                        ev.watch_revision = Some(revision);
                        ev
                    })
                    .collect();
                next.running = if updated.is_empty() { None } else { Some(updated) };
            }
        }
        routines[index] = next.clone();
        self.save(bot_id, &routines, None, &lock).await?;
        Ok(next)
    }

    /// `rotateToken`.
    pub async fn rotate_token(&self, bot_id: &str, id: &str) -> Result<String, String> {
        let lock = self.lock(bot_id).await;
        let mut routines = self.load(bot_id).await?;
        let Some(index) = routines.iter().position(|r| r.id == id) else {
            return Err("This routine has no link.".to_owned());
        };
        if !matches!(routines[index].trigger, BotRoutineTrigger::Webhook) {
            return Err("This routine has no link.".to_owned());
        }
        let (token, hash) = mint_bot_webhook_token()?;
        routines[index].token_hash = Some(hash);
        routines[index].updated_at = (self.now)();
        self.save(bot_id, &routines, None, &lock).await?;
        Ok(token)
    }

    /// `remove`.
    pub async fn remove(&self, bot_id: &str, id: &str) -> Result<bool, String> {
        let lock = self.lock(bot_id).await;
        let routines = self.load(bot_id).await?;
        if routines.iter().any(|r| r.id == id && r.connector.is_some()) {
            return Err("Use the connector watch controls to delete this watch.".to_owned());
        }
        let Some(removed) = routines.iter().find(|r| r.id == id).cloned() else {
            return Ok(false);
        };
        let kept: Vec<BotEventRoutine> = routines.into_iter().filter(|r| r.id != id).collect();
        let previous_owner_url = match &removed.trigger {
            BotRoutineTrigger::Watch { source: BotWatchSource::Url { url }, agent_proposed, .. }
                if *agent_proposed != Some(true) =>
            {
                Some(url.clone())
            }
            _ => None,
        };
        if let Some(auth) = &self.url_watch_authority {
            auth.revoke(bot_id, id).await?;
            if let Err(err) = self.save(bot_id, &kept, None, &lock).await {
                if let Some(prev) = previous_owner_url {
                    auth.approve_owner_source(bot_id, id, &prev).await.ok();
                }
                return Err(err);
            }
        } else {
            self.save(bot_id, &kept, None, &lock).await?;
        }
        Ok(true)
    }

    /// `findByToken`.
    pub async fn find_by_token(&self, token: &str) -> Result<Option<BotEventRoutine>, String> {
        if !(20..=100).contains(&token.len())
            || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Ok(None);
        }
        let hash = hash_webhook_token(token);
        Ok(self.all().await?.into_iter().find(|r| {
            matches!(r.trigger, BotRoutineTrigger::Webhook)
                && r.token_hash.as_deref().is_some_and(|h| same_hash(h, &hash))
        }))
    }

    /// `mutate`.
    pub async fn mutate<T, F>(
        &self,
        bot_id: &str,
        id: &str,
        change: F,
        guard: Option<&BotEventPublicationGuard>,
    ) -> Result<Option<T>, String>
    where
        F: FnOnce(
            BotEventRoutine,
            Vec<BotEventRoutine>,
        ) -> BoxFuture<'static, Result<(Option<BotEventRoutine>, T), String>>,
    {
        let lock = self.lock(bot_id).await;
        let mut routines = self.load(bot_id).await?;
        let Some(index) = routines.iter().position(|r| r.id == id) else {
            return Ok(None);
        };
        if let Some(g) = guard {
            (g.assert_current)()?;
        }
        let (next, result) = change(routines[index].clone(), routines.clone()).await?;
        if let Some(updated) = next {
            routines[index] = updated;
            self.save(bot_id, &routines, guard, &lock).await?;
        }
        Ok(Some(result))
    }
}

/// `createBotEventRoutineStore`.
pub fn create_bot_event_routine_store(options: BotEventRoutineStoreOptions) -> BotEventRoutineStore {
    BotEventRoutineStore {
        profile_dir: options.profile_dir,
        now: options.now.unwrap_or_else(|| Arc::new(default_now_ms)),
        url_watch_authority: options.url_watch_authority,
        locks: Arc::new(Mutex::new(HashMap::new())),
    }
}
