//! Host-owned Open work records (`renderer/shared/bot-open-work.ts`). Public mutations cannot
//! author provenance or execution links; every record from disk, a model or a person passes
//! through these strict parsers, and an unknown field is refused, never dropped.

use super::util::js_trim;
use std::collections::HashSet;

use aiden_json::{Object, Value};

use crate::js::is_safe_integer;

const MUTATION_BYTES: usize = 16 * 1024;
const PUBLIC_BYTES: usize = 900 * 1024;
const EVIDENCE_BYTES: usize = 256 * 1024;

/// `BOT_OPEN_WORK_CHANNELS`.
pub const BOT_OPEN_WORK_CHANNELS_SNAPSHOT: &str = "bots:openWork:snapshot";
/// `BOT_OPEN_WORK_CHANNELS.mutate`.
pub const BOT_OPEN_WORK_CHANNELS_MUTATE: &str = "bots:openWork:mutate";
/// `BOT_OPEN_WORK_CHANNELS.evidence`.
pub const BOT_OPEN_WORK_CHANNELS_EVIDENCE: &str = "bots:openWork:evidence";
/// `BOT_OPEN_WORK_CHANNELS.changed`.
pub const BOT_OPEN_WORK_CHANNELS_CHANGED: &str = "bots:openWork:changed";

/// `BOT_OPEN_WORK_ERROR_CODES`.
pub const BOT_OPEN_WORK_ERROR_CODES: [&str; 12] = [
    "invalid",
    "not_found",
    "stale",
    "active_full",
    "history_full",
    "receipts_full",
    "mutation_conflict",
    "undo_conflict",
    "undo_expired",
    "mixed_inputs",
    "unavailable",
    "deleted",
];

/// `BotOpenWorkErrorCode`.
pub type BotOpenWorkErrorCode = &'static str;

/// The parser error (`"Invalid Open work data."`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Invalid Open work data.")]
pub struct OpenWorkError;

fn invalid<T>() -> Result<T, OpenWorkError> {
    Err(OpenWorkError)
}

fn ensure(valid: bool) -> Result<(), OpenWorkError> {
    if valid { Ok(()) } else { Err(OpenWorkError) }
}

fn json_bounded(value: &Value, maximum: usize) -> Result<Value, OpenWorkError> {
    fn walk(value: &Value, depth: usize, nodes: &mut usize) -> bool {
        *nodes += 1;
        if *nodes > 20_000 || depth > 12 {
            return false;
        }
        match value {
            Value::Number(n) => n.is_finite(),
            Value::Array(items) => items.len() <= 1024 && items.iter().all(|item| walk(item, depth + 1, nodes)),
            Value::Object(data) => data.values().all(|item| walk(item, depth + 1, nodes)),
            _ => true,
        }
    }
    if !walk(value, 0, &mut 0) || aiden_json::to_string(value).len() > maximum {
        return invalid();
    }
    Ok(value.clone())
}

fn fields<'a>(value: &'a Value, allowed: &[&str]) -> Result<&'a Object, OpenWorkError> {
    let Some(data) = value.as_object() else { return invalid() };
    ensure(data.keys().all(|key| allowed.contains(&key.as_str())))?;
    Ok(data)
}

fn string(value: Option<&Value>) -> Result<&str, OpenWorkError> {
    value.and_then(Value::as_str).map_or_else(invalid, Ok)
}

fn text(value: Option<&Value>, scalars: usize, bytes: usize, empty: bool) -> Result<String, OpenWorkError> {
    let Some(raw) = value.and_then(|v| v.as_js_string()) else { return invalid() };
    ensure(!raw.has_lone_surrogates())?;
    let text = raw.as_str();
    ensure(
        !text.contains('\0')
            && text.chars().count() <= scalars
            && text.len() <= bytes
            && (empty || !js_trim(text).is_empty()),
    )?;
    Ok(text.to_owned())
}

fn is_id(value: &str) -> bool {
    (1..=160).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// `parseBotOpenWorkId` for a Rust string.
pub fn valid_bot_open_work_id(value: &str) -> bool {
    is_id(value)
}

/// `parseBotOpenWorkId`.
pub fn parse_bot_open_work_id(value: &Value) -> Result<String, OpenWorkError> {
    let id = string(Some(value))?;
    ensure(is_id(id))?;
    Ok(id.to_owned())
}

fn id(value: Option<&Value>) -> Result<String, OpenWorkError> {
    let id = string(value)?;
    ensure(is_id(id))?;
    Ok(id.to_owned())
}

fn uuid(value: Option<&Value>) -> Result<String, OpenWorkError> {
    let raw = string(value)?;
    let lower = raw.to_ascii_lowercase();
    let shaped = lower.len() == 36
        && lower.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => (b'1'..=b'8').contains(&byte),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
        });
    ensure(shaped)?;
    Ok(lower)
}

fn decimal(value: Option<&Value>) -> Result<String, OpenWorkError> {
    let id = string(value)?;
    ensure(!id.is_empty() && id.len() <= 32 && !id.starts_with('0') && id.bytes().all(|byte| byte.is_ascii_digit()))?;
    Ok(id.to_owned())
}

fn at(value: Option<&Value>) -> Result<i64, OpenWorkError> {
    let number = value.and_then(Value::as_f64).filter(|n| is_safe_integer(*n) && *n >= 0.0);
    let Some(number) = number else { return invalid() };
    Ok(number as i64)
}

fn state_name(value: Option<&Value>) -> Result<BotOpenWorkState, OpenWorkError> {
    match string(value)? {
        "open" => Ok(BotOpenWorkState::Open),
        "waiting" => Ok(BotOpenWorkState::Waiting),
        "done" => Ok(BotOpenWorkState::Done),
        "dismissed" => Ok(BotOpenWorkState::Dismissed),
        _ => invalid(),
    }
}

/// `BotOpenWorkState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotOpenWorkState {
    /// `"open"`.
    Open,
    /// `"waiting"`.
    Waiting,
    /// `"done"`.
    Done,
    /// `"dismissed"`.
    Dismissed,
}

impl BotOpenWorkState {
    /// The TS string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Dismissed => "dismissed",
        }
    }

    /// Whether the state counts as active.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::Waiting)
    }
}

/// `BotOpenWorkSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOpenWorkSource {
    /// Person-initiated.
    Person {
        /// Submission id.
        submission_id: Option<String>,
        /// Entry id.
        entry_id: Option<String>,
    },
    /// Routine-initiated.
    Routine {
        /// Submission id.
        submission_id: String,
        /// Entry id.
        entry_id: String,
        /// Routine id.
        routine_id: String,
        /// Run id.
        run_id: String,
    },
    /// Peer-Bot exchange.
    Peer {
        /// Exchange id.
        exchange_id: String,
        /// `incoming` or `outgoing`.
        role: String,
        /// Peer Bot id.
        peer_bot_id: String,
        /// Submission id.
        submission_id: Option<String>,
        /// Entry id.
        entry_id: Option<String>,
    },
}

fn submission(data: &Object) -> Result<(String, String), OpenWorkError> {
    Ok((decimal(data.get("submissionId"))?, decimal(data.get("entryId"))?))
}

fn source(value: Option<&Value>) -> Result<BotOpenWorkSource, OpenWorkError> {
    let value = value.ok_or(OpenWorkError)?;
    let data =
        fields(value, &["kind", "submissionId", "entryId", "routineId", "runId", "exchangeId", "role", "peerBotId"])?;
    match string(data.get("kind"))? {
        "peer" => {
            let data = fields(value, &["kind", "exchangeId", "role", "peerBotId", "submissionId", "entryId"])?;
            let role = string(data.get("role"))?;
            ensure(role == "incoming" || role == "outgoing")?;
            let linked = data.contains_key("submissionId") || data.contains_key("entryId");
            let (submission_id, entry_id) = if linked {
                (Some(decimal(data.get("submissionId"))?), Some(decimal(data.get("entryId"))?))
            } else {
                (None, None)
            };
            Ok(BotOpenWorkSource::Peer {
                exchange_id: id(data.get("exchangeId"))?,
                role: role.to_owned(),
                peer_bot_id: id(data.get("peerBotId"))?,
                submission_id,
                entry_id,
            })
        }
        "person" => {
            let data = fields(value, &["kind", "submissionId", "entryId"])?;
            if !data.contains_key("submissionId") && !data.contains_key("entryId") {
                return Ok(BotOpenWorkSource::Person { submission_id: None, entry_id: None });
            }
            let (submission_id, entry_id) = submission(data)?;
            Ok(BotOpenWorkSource::Person { submission_id: Some(submission_id), entry_id: Some(entry_id) })
        }
        "routine" => {
            let data = fields(value, &["kind", "submissionId", "entryId", "routineId", "runId"])?;
            let (submission_id, entry_id) = submission(data)?;
            Ok(BotOpenWorkSource::Routine {
                submission_id,
                entry_id,
                routine_id: id(data.get("routineId"))?,
                run_id: id(data.get("runId"))?,
            })
        }
        _ => invalid(),
    }
}

/// `BotOpenWorkLink`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOpenWorkLink {
    /// Source entry.
    Source {
        /// Submission id.
        submission_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// Result entry.
    Result {
        /// Submission id.
        submission_id: String,
        /// Entry id.
        entry_id: String,
    },
    /// Routine.
    Routine {
        /// Routine id.
        routine_id: String,
        /// Run id.
        run_id: String,
    },
    /// Issue.
    Issue {
        /// Issue id.
        issue_id: String,
    },
    /// Peer.
    Peer {
        /// Exchange id.
        exchange_id: String,
        /// Peer Bot id.
        peer_bot_id: String,
    },
}

fn link(value: &Value) -> Result<BotOpenWorkLink, OpenWorkError> {
    let data = fields(
        value,
        &["kind", "submissionId", "entryId", "routineId", "runId", "issueId", "exchangeId", "peerBotId"],
    )?;
    match string(data.get("kind"))? {
        "peer" => {
            let data = fields(value, &["kind", "exchangeId", "peerBotId"])?;
            Ok(BotOpenWorkLink::Peer {
                exchange_id: id(data.get("exchangeId"))?,
                peer_bot_id: id(data.get("peerBotId"))?,
            })
        }
        kind @ ("source" | "result") => {
            let data = fields(value, &["kind", "submissionId", "entryId"])?;
            let submission_id = decimal(data.get("submissionId"))?;
            let entry_id = decimal(data.get("entryId"))?;
            if kind == "source" {
                Ok(BotOpenWorkLink::Source { submission_id, entry_id })
            } else {
                Ok(BotOpenWorkLink::Result { submission_id, entry_id })
            }
        }
        "routine" => {
            let data = fields(value, &["kind", "routineId", "runId"])?;
            Ok(BotOpenWorkLink::Routine { routine_id: id(data.get("routineId"))?, run_id: id(data.get("runId"))? })
        }
        "issue" => {
            let data = fields(value, &["kind", "issueId"])?;
            Ok(BotOpenWorkLink::Issue { issue_id: id(data.get("issueId"))? })
        }
        _ => invalid(),
    }
}

/// `BotOpenWorkStopReceipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkStopReceipt {
    /// Mutation id.
    pub mutation_id: String,
    /// Receipt state.
    pub state: String,
    /// Requested timestamp.
    pub requested_at: i64,
    /// Finished timestamp.
    pub finished_at: Option<i64>,
    /// Reason.
    pub reason: Option<String>,
}

fn stop(value: Option<&Value>) -> Result<BotOpenWorkStopReceipt, OpenWorkError> {
    let value = value.ok_or(OpenWorkError)?;
    let data = fields(value, &["mutationId", "state", "requestedAt", "finishedAt", "reason"])?;
    let state = string(data.get("state"))?;
    ensure(matches!(state, "requested" | "stopped" | "already_finished" | "not_running" | "uncertain" | "blocked"))?;
    let reason = match data.get("reason") {
        None => None,
        Some(value) => {
            let reason = string(Some(value))?;
            ensure(matches!(reason, "mixed_inputs" | "host_unavailable" | "deadline" | "source_missing"))?;
            Some(reason.to_owned())
        }
    };
    Ok(BotOpenWorkStopReceipt {
        mutation_id: uuid(data.get("mutationId"))?,
        state: state.to_owned(),
        requested_at: at(data.get("requestedAt"))?,
        finished_at: match data.get("finishedAt") {
            None => None,
            Some(value) => Some(at(Some(value))?),
        },
        reason,
    })
}

/// `BotOpenWorkUndoOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkUndoOption {
    /// Mutation id.
    pub mutation_id: String,
    /// Item id.
    pub item_id: String,
    /// Expected revision.
    pub expected_revision: String,
    /// Expiry timestamp.
    pub expires_at: i64,
}

fn undo(value: Option<&Value>) -> Result<BotOpenWorkUndoOption, OpenWorkError> {
    let value = value.ok_or(OpenWorkError)?;
    let data = fields(value, &["mutationId", "itemId", "expectedRevision", "expiresAt"])?;
    Ok(BotOpenWorkUndoOption {
        mutation_id: uuid(data.get("mutationId"))?,
        item_id: id(data.get("itemId"))?,
        expected_revision: id(data.get("expectedRevision"))?,
        expires_at: at(data.get("expiresAt"))?,
    })
}

/// `BotOpenWorkExecution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkExecution {
    /// Execution state.
    pub state: String,
    /// Whether Stop is allowed.
    pub can_stop: bool,
    /// Why Stop is blocked.
    pub blocked_reason: Option<String>,
}

/// `BotOpenWorkCompletion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkCompletion {
    /// `person` or `bot`.
    pub by: String,
    /// Completion timestamp.
    pub at: i64,
    /// Result link.
    pub result: Option<(String, String)>,
}

/// `BotOpenWorkItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkItem {
    /// Item id.
    pub id: String,
    /// Revision.
    pub revision: String,
    /// Title.
    pub title: String,
    /// Note.
    pub note: String,
    /// State.
    pub state: BotOpenWorkState,
    /// Waiting reason.
    pub waiting_reason: Option<String>,
    /// Created timestamp.
    pub created_at: i64,
    /// Updated timestamp.
    pub updated_at: i64,
    /// Source.
    pub source: BotOpenWorkSource,
    /// Links.
    pub links: Vec<BotOpenWorkLink>,
    /// Completion.
    pub completion: Option<BotOpenWorkCompletion>,
    /// Execution.
    pub execution: BotOpenWorkExecution,
    /// Last stop receipt.
    pub last_stop: Option<BotOpenWorkStopReceipt>,
}

fn item(value: &Value) -> Result<BotOpenWorkItem, OpenWorkError> {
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
    let state = state_name(data.get("state"))?;
    let links_value = data.get("links").and_then(Value::as_array).ok_or(OpenWorkError)?;
    ensure(links_value.len() <= 4)?;
    ensure((state == BotOpenWorkState::Waiting) == data.contains_key("waitingReason"))?;
    let parsed_links = links_value.iter().map(link).collect::<Result<Vec<_>, _>>()?;
    let mut seen = HashSet::new();
    for parsed in &parsed_links {
        let key = match parsed {
            BotOpenWorkLink::Source { submission_id, entry_id } => format!("source:{submission_id}:{entry_id}"),
            BotOpenWorkLink::Result { submission_id, entry_id } => format!("result:{submission_id}:{entry_id}"),
            BotOpenWorkLink::Routine { routine_id, run_id } => format!("routine:{routine_id}:{run_id}"),
            BotOpenWorkLink::Issue { issue_id } => format!("issue:{issue_id}"),
            BotOpenWorkLink::Peer { exchange_id, peer_bot_id } => format!("peer:{exchange_id}:{peer_bot_id}"),
        };
        ensure(seen.insert(key))?;
    }
    let completion = match data.get("completion") {
        None => None,
        Some(value) => {
            ensure(state == BotOpenWorkState::Done)?;
            let raw = fields(value, &["by", "at", "result"])?;
            let by = string(raw.get("by"))?;
            ensure(by == "person" || by == "bot")?;
            let result = match raw.get("result") {
                None => None,
                Some(result) => {
                    let result_fields = fields(result, &["submissionId", "entryId"])?;
                    Some(submission(result_fields)?)
                }
            };
            Some(BotOpenWorkCompletion { by: by.to_owned(), at: at(raw.get("at"))?, result })
        }
    };
    let execution = fields(data.get("execution").ok_or(OpenWorkError)?, &["state", "canStop", "blockedReason"])?;
    let execution_state = string(execution.get("state"))?;
    ensure(matches!(execution_state, "idle" | "queued" | "running" | "interrupted" | "stopping"))?;
    let can_stop = execution.get("canStop").and_then(Value::as_bool).ok_or(OpenWorkError)?;
    let blocked_reason = match execution.get("blockedReason") {
        None => None,
        Some(value) => {
            let reason = string(Some(value))?;
            ensure(matches!(reason, "mixed_inputs" | "not_linked" | "host_unavailable"))?;
            Some(reason.to_owned())
        }
    };
    ensure(!(can_stop && (blocked_reason.is_some() || execution_state == "idle" || execution_state == "stopping")))?;
    Ok(BotOpenWorkItem {
        id: id(data.get("id"))?,
        revision: id(data.get("revision"))?,
        title: text(data.get("title"), 160, 640, false)?,
        note: text(data.get("note"), 1000, 2048, true)?,
        state,
        waiting_reason: match data.get("waitingReason") {
            None => None,
            Some(value) => Some(text(Some(value), 160, 640, false)?),
        },
        created_at: at(data.get("createdAt"))?,
        updated_at: at(data.get("updatedAt"))?,
        source: source(data.get("source"))?,
        links: parsed_links,
        completion,
        execution: BotOpenWorkExecution { state: execution_state.to_owned(), can_stop, blocked_reason },
        last_stop: match data.get("lastStop") {
            None => None,
            Some(value) => Some(stop(Some(value))?),
        },
    })
}

/// `BotOpenWorkSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkSnapshot {
    /// Bot id.
    pub bot_id: String,
    /// Snapshot revision.
    pub revision: String,
    /// Items.
    pub items: Vec<BotOpenWorkItem>,
    /// Undo options.
    pub undo: Vec<BotOpenWorkUndoOption>,
}

/// `parseBotOpenWorkSnapshot`.
pub fn parse_bot_open_work_snapshot(value: &Value) -> Result<BotOpenWorkSnapshot, OpenWorkError> {
    let value = json_bounded(value, PUBLIC_BYTES)?;
    let data = fields(&value, &["botId", "revision", "items", "undo"])?;
    let items_values = data.get("items").and_then(Value::as_array).ok_or(OpenWorkError)?;
    let undo_values = data.get("undo").and_then(Value::as_array).ok_or(OpenWorkError)?;
    ensure(items_values.len() <= 192 && undo_values.len() <= 192)?;
    let items = items_values.iter().map(item).collect::<Result<Vec<_>, _>>()?;
    let undo = undo_values.iter().map(|raw| undo(Some(raw))).collect::<Result<Vec<_>, _>>()?;
    let mut item_ids = HashSet::new();
    for parsed in &items {
        ensure(item_ids.insert(parsed.id.as_str()))?;
    }
    let mut undo_ids = HashSet::new();
    for option in &undo {
        ensure(undo_ids.insert(option.item_id.as_str()))?;
        ensure(items.iter().any(|parsed| parsed.id == option.item_id && parsed.revision == option.expected_revision))?;
    }
    let active = items.iter().filter(|parsed| parsed.state.is_active()).count();
    let terminal = items.len() - active;
    ensure(active <= 64 && terminal <= 128)?;
    Ok(BotOpenWorkSnapshot { bot_id: id(data.get("botId"))?, revision: id(data.get("revision"))?, items, undo })
}

/// `BotOpenWorkEvidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotOpenWorkEvidence {
    /// Item id.
    pub item_id: String,
    /// `source` or `result`.
    pub kind: String,
    /// Submission id.
    pub submission_id: String,
    /// Entry id.
    pub entry_id: String,
    /// Title.
    pub title: String,
    /// Text.
    pub text: String,
    /// Whether truncated.
    pub truncated: bool,
    /// Created timestamp.
    pub created_at: Option<i64>,
}

/// `parseBotOpenWorkEvidence`.
pub fn parse_bot_open_work_evidence(value: &Value) -> Result<BotOpenWorkEvidence, OpenWorkError> {
    let value = json_bounded(value, EVIDENCE_BYTES)?;
    let data =
        fields(&value, &["itemId", "kind", "submissionId", "entryId", "title", "text", "truncated", "createdAt"])?;
    let kind = string(data.get("kind"))?;
    ensure(kind == "source" || kind == "result")?;
    let truncated = data.get("truncated").and_then(Value::as_bool).ok_or(OpenWorkError)?;
    Ok(BotOpenWorkEvidence {
        item_id: id(data.get("itemId"))?,
        kind: kind.to_owned(),
        submission_id: decimal(data.get("submissionId"))?,
        entry_id: decimal(data.get("entryId"))?,
        title: text(data.get("title"), 160, 640, false)?,
        text: text(data.get("text"), 32_768, 32_768, true)?,
        truncated,
        created_at: match data.get("createdAt") {
            None => None,
            Some(value) => Some(at(Some(value))?),
        },
    })
}

/// `BotOpenWorkMutation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOpenWorkMutation {
    /// Add a person item.
    Add {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Title.
        title: String,
        /// Note.
        note: Option<String>,
    },
    /// Edit an item.
    Edit {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Item id.
        id: String,
        /// Patch.
        patch: BotOpenWorkPatch,
    },
    /// Undo a mutation.
    Undo {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Undo target.
        undo_of: String,
    },
    /// Dismiss an item.
    Dismiss {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Item id.
        id: String,
    },
    /// Stop an item's execution.
    Stop {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Item id.
        id: String,
    },
    /// Stop and dismiss an item.
    StopAndDismiss {
        /// Mutation id.
        mutation_id: String,
        /// Expected revision.
        expected_revision: String,
        /// Item id.
        id: String,
    },
}

/// `BotOpenWorkMutation` edit patch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotOpenWorkPatch {
    /// New title.
    pub title: Option<String>,
    /// New note.
    pub note: Option<String>,
    /// New state.
    pub state: Option<BotOpenWorkState>,
    /// New waiting reason.
    pub waiting_reason: Option<String>,
}

impl BotOpenWorkMutation {
    /// The normalized TS JSON shape.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        let mut base = |action: &str, mutation_id: &str, expected: &str| {
            out.insert("action", Value::from(action));
            out.insert("mutationId", Value::from(mutation_id));
            out.insert("expectedRevision", Value::from(expected));
        };
        match self {
            Self::Add { mutation_id, expected_revision, title, note } => {
                base("add", mutation_id, expected_revision);
                out.insert("title", Value::from(title.as_str()));
                if let Some(note) = note {
                    out.insert("note", Value::from(note.as_str()));
                }
            }
            Self::Edit { mutation_id, expected_revision, id, patch } => {
                base("edit", mutation_id, expected_revision);
                out.insert("id", Value::from(id.as_str()));
                let mut patch_value = Object::new();
                if let Some(title) = &patch.title {
                    patch_value.insert("title", Value::from(title.as_str()));
                }
                if let Some(note) = &patch.note {
                    patch_value.insert("note", Value::from(note.as_str()));
                }
                if let Some(state) = patch.state {
                    patch_value.insert("state", Value::from(state.as_str()));
                }
                if let Some(reason) = &patch.waiting_reason {
                    patch_value.insert("waitingReason", Value::from(reason.as_str()));
                }
                out.insert("patch", Value::Object(patch_value));
            }
            Self::Undo { mutation_id, expected_revision, undo_of } => {
                base("undo", mutation_id, expected_revision);
                out.insert("undoOf", Value::from(undo_of.as_str()));
            }
            Self::Dismiss { mutation_id, expected_revision, id } => {
                base("dismiss", mutation_id, expected_revision);
                out.insert("id", Value::from(id.as_str()));
            }
            Self::Stop { mutation_id, expected_revision, id } => {
                base("stop", mutation_id, expected_revision);
                out.insert("id", Value::from(id.as_str()));
            }
            Self::StopAndDismiss { mutation_id, expected_revision, id } => {
                base("stop_and_dismiss", mutation_id, expected_revision);
                out.insert("id", Value::from(id.as_str()));
            }
        }
        Value::Object(out)
    }
}

/// `parseBotOpenWorkMutation`: the command with its identity lowercased and its texts trimmed.
pub fn parse_bot_open_work_mutation(value: &Value) -> Result<BotOpenWorkMutation, OpenWorkError> {
    let value = json_bounded(value, MUTATION_BYTES)?;
    let data = fields(&value, &["mutationId", "action", "expectedRevision", "title", "note", "id", "patch", "undoOf"])?;
    let action = string(data.get("action"))?;
    let mutation_id = uuid(data.get("mutationId"))?;
    let expected_revision = id(data.get("expectedRevision"))?;
    match action {
        "add" => {
            let data = fields(&value, &["mutationId", "action", "expectedRevision", "title", "note"])?;
            let title = js_trim(&text(data.get("title"), 160, 640, false)?).to_owned();
            let note = match data.get("note") {
                None => None,
                Some(value) => Some(text(Some(value), 1000, 2048, true)?),
            };
            Ok(BotOpenWorkMutation::Add { mutation_id, expected_revision, title, note })
        }
        "undo" => {
            let data = fields(&value, &["mutationId", "action", "expectedRevision", "undoOf"])?;
            Ok(BotOpenWorkMutation::Undo { mutation_id, expected_revision, undo_of: uuid(data.get("undoOf"))? })
        }
        "dismiss" | "stop" | "stop_and_dismiss" => {
            let id = id(data.get("id"))?;
            let data = fields(&value, &["mutationId", "action", "expectedRevision", "id"])?;
            let _ = data;
            Ok(match action {
                "dismiss" => BotOpenWorkMutation::Dismiss { mutation_id, expected_revision, id },
                "stop" => BotOpenWorkMutation::Stop { mutation_id, expected_revision, id },
                _ => BotOpenWorkMutation::StopAndDismiss { mutation_id, expected_revision, id },
            })
        }
        "edit" => {
            let id = id(data.get("id"))?;
            let data = fields(&value, &["mutationId", "action", "expectedRevision", "id", "patch"])?;
            let raw = fields(data.get("patch").ok_or(OpenWorkError)?, &["title", "note", "state", "waitingReason"])?;
            ensure(!raw.is_empty())?;
            let state = match raw.get("state") {
                None => None,
                Some(value) => Some(state_name(Some(value))?),
            };
            match state {
                Some(BotOpenWorkState::Waiting) => ensure(raw.contains_key("waitingReason"))?,
                Some(_) => ensure(!raw.contains_key("waitingReason"))?,
                None => {}
            }
            Ok(BotOpenWorkMutation::Edit {
                mutation_id,
                expected_revision,
                id,
                patch: BotOpenWorkPatch {
                    title: match raw.get("title") {
                        None => None,
                        Some(value) => Some(js_trim(&text(Some(value), 160, 640, false)?).to_owned()),
                    },
                    note: match raw.get("note") {
                        None => None,
                        Some(value) => Some(text(Some(value), 1000, 2048, true)?),
                    },
                    state,
                    waiting_reason: match raw.get("waitingReason") {
                        None => None,
                        Some(value) => Some(js_trim(&text(Some(value), 160, 640, false)?).to_owned()),
                    },
                },
            })
        }
        _ => invalid(),
    }
}

/// `BotOpenWorkResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOpenWorkResult {
    /// Success.
    Ok {
        /// Mutation id.
        mutation_id: String,
        /// Whether replayed.
        replayed: bool,
        /// Item id.
        item_id: Option<String>,
        /// Snapshot.
        snapshot: Box<BotOpenWorkSnapshot>,
        /// Undo option.
        undo: Option<BotOpenWorkUndoOption>,
        /// Stop receipt.
        stop: Option<BotOpenWorkStopReceipt>,
    },
    /// Refusal.
    Err {
        /// Error code.
        code: String,
        /// Error text.
        error: String,
        /// Current snapshot.
        snapshot: Option<Box<BotOpenWorkSnapshot>>,
    },
}

impl BotOpenWorkResult {
    /// `result.ok`.
    pub fn ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
}

/// `parseBotOpenWorkResult`.
pub fn parse_bot_open_work_result(value: &Value) -> Result<BotOpenWorkResult, OpenWorkError> {
    let value = json_bounded(value, PUBLIC_BYTES)?;
    let data =
        fields(&value, &["ok", "mutationId", "replayed", "itemId", "snapshot", "undo", "stop", "code", "error"])?;
    if data.get("ok") == Some(&Value::Bool(false)) {
        let data = fields(&value, &["ok", "code", "error", "snapshot"])?;
        let code = string(data.get("code"))?;
        ensure(BOT_OPEN_WORK_ERROR_CODES.contains(&code))?;
        let error = text(data.get("error"), 280, 1120, false)?;
        let snapshot = match data.get("snapshot") {
            None => None,
            Some(value) => Some(Box::new(parse_bot_open_work_snapshot(value)?)),
        };
        return Ok(BotOpenWorkResult::Err { code: code.to_owned(), error, snapshot });
    }
    let replayed = data.get("replayed").and_then(Value::as_bool);
    ensure(data.get("ok") == Some(&Value::Bool(true)) && replayed.is_some())?;
    let data = fields(&value, &["ok", "mutationId", "replayed", "itemId", "snapshot", "undo", "stop"])?;
    let snapshot = parse_bot_open_work_snapshot(data.get("snapshot").ok_or(OpenWorkError)?)?;
    let item_id = match data.get("itemId") {
        None => None,
        Some(value) => Some(id(Some(value))?),
    };
    let undo = match data.get("undo") {
        None => None,
        Some(value) => Some(undo(Some(value))?),
    };
    let stop = match data.get("stop") {
        None => None,
        Some(value) => Some(stop(Some(value))?),
    };
    Ok(BotOpenWorkResult::Ok {
        mutation_id: uuid(data.get("mutationId"))?,
        replayed: replayed.unwrap_or(false),
        item_id,
        snapshot: Box::new(snapshot),
        undo,
        stop,
    })
}
