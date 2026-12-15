//! The strict Open Work parsers (`renderer/shared/bot-open-work.ts`): every record from disk, a
//! model or a person passes through them, and an unknown field is refused, never dropped.

use std::collections::HashSet;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::types::{BotOpenWorkEvidence, BotOpenWorkMutation, BotOpenWorkSnapshot};

const MUTATION_BYTES: usize = 16 * 1024;
const PUBLIC_BYTES: usize = 900 * 1024;
const EVIDENCE_BYTES: usize = 256 * 1024;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

type Parsed<T> = Result<T, String>;

fn invalid<T>() -> Parsed<T> {
    Err("Invalid Open work data.".into())
}

fn ensure(valid: bool) -> Parsed<()> {
    if valid { Ok(()) } else { invalid() }
}

fn typed<T: DeserializeOwned>(value: Value) -> Parsed<T> {
    serde_json::from_value(value).or_else(|_| invalid())
}

fn fields<'a>(value: &'a Value, allowed: &[&str]) -> Parsed<&'a Map<String, Value>> {
    match value.as_object() {
        Some(data) if data.keys().all(|key| allowed.contains(&key.as_str())) => Ok(data),
        _ => invalid(),
    }
}

/// The bounds of a plain JSON copy: nodes, depth, array length and bytes.
fn bounded(value: &Value, maximum: usize) -> Parsed<()> {
    fn walk(value: &Value, depth: usize, nodes: &mut usize) -> bool {
        *nodes += 1;
        if *nodes > 20_000 || depth > 12 {
            return false;
        }
        match value {
            Value::Array(items) => items.len() <= 1_024 && items.iter().all(|item| walk(item, depth + 1, nodes)),
            Value::Object(data) => data.values().all(|item| walk(item, depth + 1, nodes)),
            _ => true,
        }
    }
    ensure(walk(value, 0, &mut 0) && value.to_string().len() <= maximum)
}

fn string(value: Option<&Value>) -> Parsed<&str> {
    value.and_then(Value::as_str).map_or_else(invalid, Ok)
}

fn text(value: Option<&Value>, scalars: usize, bytes: usize, empty: bool) -> Parsed<&str> {
    let text = string(value)?;
    ensure(
        !text.contains('\0')
            && text.chars().count() <= scalars
            && text.len() <= bytes
            && (empty || !text.trim().is_empty()),
    )?;
    Ok(text)
}

fn title(value: Option<&Value>) -> Parsed<&str> {
    text(value, 160, 640, false)
}

fn note(value: Option<&Value>) -> Parsed<&str> {
    text(value, 1_000, 2_048, true)
}

/// `parseBotOpenWorkId`.
pub fn valid_bot_open_work_id(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

fn id(value: Option<&Value>) -> Parsed<&str> {
    let id = string(value)?;
    ensure(valid_bot_open_work_id(id))?;
    Ok(id)
}

fn uuid(value: Option<&Value>) -> Parsed<String> {
    let uuid = string(value)?.to_ascii_lowercase();
    let shaped = uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => (b'1'..=b'8').contains(&byte),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        });
    ensure(shaped)?;
    Ok(uuid)
}

/// A host-issued submission or entry id: `[1-9][0-9]{0,31}`.
pub(crate) fn valid_decimal(value: &str) -> bool {
    (1..=32).contains(&value.len()) && !value.starts_with('0') && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn decimal(value: Option<&Value>) -> Parsed<()> {
    ensure(valid_decimal(string(value)?))
}

fn at(value: Option<&Value>) -> Parsed<()> {
    ensure(value.and_then(Value::as_i64).is_some_and(|at| (0..=MAX_SAFE_INTEGER).contains(&at)))
}

fn one_of(value: Option<&Value>, allowed: &[&str]) -> Parsed<()> {
    ensure(allowed.contains(&string(value)?))
}

fn optional(value: Option<&Value>, check: impl FnOnce(Option<&Value>) -> Parsed<()>) -> Parsed<()> {
    if value.is_some() { check(value) } else { Ok(()) }
}

/// `parseBotOpenWorkMutation`: the command with its identity lowercased and its texts trimmed.
pub fn parse_bot_open_work_mutation(value: &Value) -> Parsed<BotOpenWorkMutation> {
    bounded(value, MUTATION_BYTES)?;
    let base = ["mutationId", "action", "expectedRevision"];
    let only = |more: &[&str]| fields(value, &[&base[..], more].concat());
    let data = value.as_object().map_or_else(invalid, Ok)?;
    let action = string(data.get("action"))?;
    let mut command = json!({
        "action": action,
        "mutationId": uuid(data.get("mutationId"))?,
        "expectedRevision": id(data.get("expectedRevision"))?,
    });
    match action {
        "add" => {
            only(&["title", "note"])?;
            command["title"] = json!(title(data.get("title"))?.trim());
            if data.contains_key("note") {
                command["note"] = json!(note(data.get("note"))?);
            }
        }
        "undo" => {
            only(&["undoOf"])?;
            command["undoOf"] = json!(uuid(data.get("undoOf"))?);
        }
        "dismiss" | "stop" | "stop_and_dismiss" => {
            only(&["id"])?;
            command["id"] = json!(id(data.get("id"))?);
        }
        "edit" => {
            only(&["id", "patch"])?;
            command["id"] = json!(id(data.get("id"))?);
            let raw =
                fields(data.get("patch").map_or_else(invalid, Ok)?, &["title", "note", "state", "waitingReason"])?;
            ensure(!raw.is_empty())?;
            let mut patch = Map::new();
            if raw.contains_key("title") {
                patch.insert("title".into(), json!(title(raw.get("title"))?.trim()));
            }
            if raw.contains_key("note") {
                patch.insert("note".into(), json!(note(raw.get("note"))?));
            }
            if let Some(state) = raw.get("state") {
                one_of(Some(state), &["open", "waiting", "done", "dismissed"])?;
                ensure((state == "waiting") == raw.contains_key("waitingReason"))?;
                patch.insert("state".into(), state.clone());
            }
            if raw.contains_key("waitingReason") {
                patch.insert("waitingReason".into(), json!(title(raw.get("waitingReason"))?.trim()));
            }
            command["patch"] = Value::Object(patch);
        }
        _ => return invalid(),
    }
    typed(command)
}

fn submission(data: &Map<String, Value>) -> Parsed<()> {
    decimal(data.get("submissionId"))?;
    decimal(data.get("entryId"))
}

fn source(value: Option<&Value>) -> Parsed<()> {
    let value = value.map_or_else(invalid, Ok)?;
    let linked = value.get("submissionId").is_some() || value.get("entryId").is_some();
    match value.get("kind").and_then(Value::as_str) {
        Some("person") => {
            let data = fields(value, &["kind", "submissionId", "entryId"])?;
            if linked { submission(data) } else { Ok(()) }
        }
        Some("peer") => {
            let data = fields(value, &["kind", "exchangeId", "role", "peerBotId", "submissionId", "entryId"])?;
            one_of(data.get("role"), &["incoming", "outgoing"])?;
            id(data.get("exchangeId"))?;
            id(data.get("peerBotId"))?;
            if linked { submission(data) } else { Ok(()) }
        }
        Some("routine") => {
            let data = fields(value, &["kind", "submissionId", "entryId", "routineId", "runId"])?;
            submission(data)?;
            id(data.get("routineId"))?;
            id(data.get("runId")).map(|_| ())
        }
        _ => invalid(),
    }
}

fn link(value: &Value) -> Parsed<()> {
    let ids = |names: [&str; 2]| {
        let data = fields(value, &["kind", names[0], names[1]])?;
        id(data.get(names[0]))?;
        id(data.get(names[1])).map(|_| ())
    };
    match value.get("kind").and_then(Value::as_str) {
        Some("source" | "result") => submission(fields(value, &["kind", "submissionId", "entryId"])?),
        Some("routine") => ids(["routineId", "runId"]),
        Some("peer") => ids(["exchangeId", "peerBotId"]),
        Some("issue") => id(fields(value, &["kind", "issueId"])?.get("issueId")).map(|_| ()),
        _ => invalid(),
    }
}

fn stop(value: Option<&Value>) -> Parsed<()> {
    let data =
        fields(value.map_or_else(invalid, Ok)?, &["mutationId", "state", "requestedAt", "finishedAt", "reason"])?;
    uuid(data.get("mutationId"))?;
    one_of(data.get("state"), &["requested", "stopped", "already_finished", "not_running", "uncertain", "blocked"])?;
    at(data.get("requestedAt"))?;
    optional(data.get("finishedAt"), at)?;
    optional(data.get("reason"), |reason| {
        one_of(reason, &["mixed_inputs", "host_unavailable", "deadline", "source_missing"])
    })
}

/// A receipt's Stop, as `parseBotOpenWorkResult` accepts it.
pub(super) fn valid_stop(value: &Value) -> bool {
    stop(Some(value)).is_ok()
}

fn item(value: &Value) -> Parsed<()> {
    let data = fields(
        value,
        &[
            "id",
            "revision",
            "title",
            "note",
            "state",
            "waitingReason",
            "createdAt",
            "updatedAt",
            "source",
            "links",
            "completion",
            "execution",
            "lastStop",
        ],
    )?;
    let state = string(data.get("state"))?;
    one_of(data.get("state"), &["open", "waiting", "done", "dismissed"])?;
    ensure((state == "waiting") == data.contains_key("waitingReason"))?;
    id(data.get("id"))?;
    id(data.get("revision"))?;
    title(data.get("title"))?;
    note(data.get("note"))?;
    optional(data.get("waitingReason"), |reason| title(reason).map(|_| ()))?;
    at(data.get("createdAt"))?;
    at(data.get("updatedAt"))?;
    source(data.get("source"))?;
    let links = data.get("links").and_then(Value::as_array).map_or_else(invalid, Ok)?;
    links.iter().try_for_each(link)?;
    ensure(links.len() <= 4 && links.iter().map(Value::to_string).collect::<HashSet<_>>().len() == links.len())?;
    if let Some(completion) = data.get("completion") {
        ensure(state == "done")?;
        let completion = fields(completion, &["by", "at", "result"])?;
        one_of(completion.get("by"), &["person", "bot"])?;
        at(completion.get("at"))?;
        if let Some(result) = completion.get("result") {
            submission(fields(result, &["submissionId", "entryId"])?)?;
        }
    }
    let execution = fields(data.get("execution").map_or_else(invalid, Ok)?, &["state", "canStop", "blockedReason"])?;
    one_of(execution.get("state"), &["idle", "queued", "running", "interrupted", "stopping"])?;
    let can_stop = execution.get("canStop").and_then(Value::as_bool).map_or_else(invalid, Ok)?;
    let blocked = execution.get("blockedReason");
    optional(blocked, |reason| one_of(reason, &["mixed_inputs", "not_linked", "host_unavailable"]))?;
    let stoppable = execution.get("state").is_some_and(|state| state != "idle" && state != "stopping");
    ensure(!can_stop || (blocked.is_none() && stoppable))?;
    optional(data.get("lastStop"), stop)
}

/// `parseBotOpenWorkSnapshot`.
pub fn parse_bot_open_work_snapshot(value: &Value) -> Parsed<BotOpenWorkSnapshot> {
    bounded(value, PUBLIC_BYTES)?;
    let data = fields(value, &["botId", "revision", "items", "undo"])?;
    id(data.get("botId"))?;
    id(data.get("revision"))?;
    let rows = |key: &str| data.get(key).and_then(Value::as_array).map_or_else(invalid, Ok);
    let (items, undo) = (rows("items")?, rows("undo")?);
    ensure(items.len() <= 192 && undo.len() <= 192)?;
    items.iter().try_for_each(item)?;
    for option in undo {
        let option = fields(option, &["mutationId", "itemId", "expectedRevision", "expiresAt"])?;
        uuid(option.get("mutationId"))?;
        id(option.get("itemId"))?;
        id(option.get("expectedRevision"))?;
        at(option.get("expiresAt"))?;
    }
    let snapshot: BotOpenWorkSnapshot = typed(value.clone())?;
    let active = snapshot.items.iter().filter(|item| item.state.is_active()).count();
    let item_ids: HashSet<&str> = snapshot.items.iter().map(|item| item.id.as_str()).collect();
    let undo_ids: HashSet<&str> = snapshot.undo.iter().map(|option| option.item_id.as_str()).collect();
    ensure(
        item_ids.len() == snapshot.items.len()
            && undo_ids.len() == snapshot.undo.len()
            && active <= 64
            && snapshot.items.len() - active <= 128
            && snapshot.undo.iter().all(|option| {
                snapshot.items.iter().any(|item| item.id == option.item_id && item.revision == option.expected_revision)
            }),
    )?;
    Ok(snapshot)
}

/// `parseBotOpenWorkEvidence`.
pub fn parse_bot_open_work_evidence(value: &Value) -> Parsed<BotOpenWorkEvidence> {
    bounded(value, EVIDENCE_BYTES)?;
    let data =
        fields(value, &["itemId", "kind", "submissionId", "entryId", "title", "text", "truncated", "createdAt"])?;
    one_of(data.get("kind"), &["source", "result"])?;
    id(data.get("itemId"))?;
    submission(data)?;
    title(data.get("title"))?;
    text(data.get("text"), 32_768, 32_768, true)?;
    optional(data.get("createdAt"), at)?;
    typed(value.clone())
}
