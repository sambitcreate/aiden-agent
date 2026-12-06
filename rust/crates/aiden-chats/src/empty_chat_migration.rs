//! port-of: main/services/empty-chat-migration.test.ts

//! One-time cleanup of legacy empty workspace chats (`main/services/empty-chat-migration.ts`).
//!
//! Startup-only, before any renderer or remote writer starts. The exact legacy candidates are
//! persisted before anything is deleted, so a retry never sweeps chats created by newer clients
//! after the first attempt.

use std::collections::HashSet;

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};

use crate::contracts::chat_surface;
use crate::store::DEFAULT_WORKSPACE_ID;

/// `EmptyChatMigrationSnapshotError`.
#[derive(Debug, thiserror::Error)]
#[error("The empty-chat migration snapshot could not be saved safely.")]
pub struct EmptyChatMigrationSnapshotError {
    /// The underlying failure.
    pub cause: String,
}

/// Any other migration failure, carrying the TS message.
#[derive(Debug, thiserror::Error)]
pub enum EmptyChatMigrationError {
    /// The initial enumeration/snapshot failed.
    #[error(transparent)]
    Snapshot(#[from] EmptyChatMigrationSnapshotError),
    /// A later step failed; the receipt makes a retry resume.
    #[error("{0}")]
    Message(String),
}

/// One frozen candidate (`EmptyChatCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyChatCandidate {
    /// The chat id.
    pub id: String,
    /// `sha256(JSON.stringify(chat))` at snapshot time.
    pub fingerprint: String,
}

/// `EmptyChatMigrationState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyChatMigrationState {
    /// `None` means the legacy snapshot has not been taken yet.
    pub pending: Option<Vec<EmptyChatCandidate>>,
    /// Whether every candidate has been visited.
    pub complete: bool,
}

impl EmptyChatMigrationState {
    /// The state before the first attempt.
    pub fn initial() -> Self {
        Self { pending: None, complete: false }
    }
}

fn is_safe_id(value: &str) -> bool {
    (1..=160).contains(&value.chars().count())
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".:_-".contains(&byte))
}

fn is_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `isEmptyChatMigrationState`.
pub fn is_empty_chat_migration_state(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    if !object.contains_key("version")
        || !object.contains_key("pending")
        || !object.contains_key("complete")
        || object.get("version").and_then(Value::as_f64) != Some(1.0)
    {
        return false;
    }
    let Some(complete) = object.get("complete").and_then(Value::as_bool) else { return false };
    let pending = match object.get("pending") {
        Some(Value::Null) => None,
        Some(Value::Array(candidates)) => {
            let mut seen = HashSet::new();
            let mut parsed = Vec::new();
            for candidate in candidates {
                let Some(candidate) = candidate.as_object() else { return false };
                let (Some(id), Some(fingerprint)) =
                    (candidate.get("id").and_then(Value::as_str), candidate.get("fingerprint").and_then(Value::as_str))
                else {
                    return false;
                };
                if !is_safe_id(id) || !is_hash(fingerprint) || !seen.insert(id.to_owned()) {
                    return false;
                }
                parsed.push(EmptyChatCandidate { id: id.to_owned(), fingerprint: fingerprint.to_owned() });
            }
            Some(parsed)
        }
        _ => return false,
    };
    !(complete && pending.as_ref().is_none_or(|pending| !pending.is_empty()))
}

/// The state as JSON.
pub fn migration_state_value(state: &EmptyChatMigrationState) -> Value {
    let pending = match &state.pending {
        None => Value::Null,
        Some(candidates) => Value::Array(
            candidates
                .iter()
                .map(|candidate| {
                    Value::Object(Object::from_iter([
                        ("id".to_owned(), Value::from(candidate.id.as_str())),
                        ("fingerprint".to_owned(), Value::from(candidate.fingerprint.as_str())),
                    ]))
                })
                .collect(),
        ),
    };
    Value::Object(Object::from_iter([
        ("version".to_owned(), Value::from(1.0)),
        ("pending".to_owned(), pending),
        ("complete".to_owned(), Value::Bool(state.complete)),
    ]))
}

/// `isEmptyChatMigrationState` → state, or a refusal.
pub fn parse_migration_state(value: &Value) -> Result<EmptyChatMigrationState, EmptyChatMigrationError> {
    if !is_empty_chat_migration_state(value) {
        return Err(EmptyChatMigrationError::Message("Invalid empty-chat migration state.".to_owned()));
    }
    let Some(object) = value.as_object() else {
        return Err(EmptyChatMigrationError::Message("Invalid empty-chat migration state.".to_owned()));
    };
    let complete = object.get("complete").and_then(Value::as_bool).unwrap_or(false);
    let pending = match object.get("pending") {
        Some(Value::Array(candidates)) => Some(
            candidates
                .iter()
                .filter_map(|candidate| {
                    Some(EmptyChatCandidate {
                        id: candidate.get("id").and_then(Value::as_str)?.to_owned(),
                        fingerprint: candidate.get("fingerprint").and_then(Value::as_str)?.to_owned(),
                    })
                })
                .collect(),
        ),
        _ => None,
    };
    Ok(EmptyChatMigrationState { pending, complete })
}

fn fingerprint(chat: &Value) -> String {
    sha256_hex(aiden_json::to_string(chat).as_bytes())
}

/// `isLegacyEmptyWorkspaceChat`.
pub fn is_legacy_empty_workspace_chat(
    chat: &Object,
    workspace_ids: &HashSet<String>,
    reserved_chat_ids: &HashSet<String>,
) -> bool {
    let workspace_id = match chat.get("workspaceId") {
        None => DEFAULT_WORKSPACE_ID,
        Some(Value::String(value)) => value.as_str(),
        Some(_) => return false,
    };
    let no_messages = chat.get("messages").and_then(Value::as_array).is_some_and(Vec::is_empty);
    let id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
    no_messages
        && chat_surface(chat) == "regular"
        && workspace_ids.contains(workspace_id)
        && !id.starts_with("telegram-")
        && !id.starts_with("assistant-")
        && !reserved_chat_ids.contains(id)
}

/// `remove(id, assertCurrent)`: the second call rechecks after deleting private stores.
pub type MigrateRemove<'a> =
    &'a dyn Fn(&str, &dyn Fn(&Value) -> Result<(), EmptyChatMigrationError>) -> Result<(), EmptyChatMigrationError>;

/// What the migration needs from the app (`migrateEmptyWorkspaceChats` deps).
pub struct EmptyChatMigrationDeps<'a> {
    /// `load()`.
    pub load: &'a dyn Fn() -> Result<Value, EmptyChatMigrationError>,
    /// `save(state)`.
    pub save: &'a dyn Fn(Value) -> Result<(), EmptyChatMigrationError>,
    /// `list()`.
    pub list: &'a dyn Fn() -> Result<Vec<Value>, EmptyChatMigrationError>,
    /// `get(id)`.
    pub get: &'a dyn Fn(&str) -> Result<Option<Value>, EmptyChatMigrationError>,
    /// `eligible(chat)`.
    pub eligible: &'a dyn Fn(&Value) -> Result<bool, EmptyChatMigrationError>,
    /// `remove(id, assertCurrent)`.
    pub remove: MigrateRemove<'a>,
    /// `onPreserved(error)`: a candidate kept because eligibility could not be read.
    pub on_preserved: Option<&'a dyn Fn(&EmptyChatMigrationError)>,
}

fn read_candidate<'a>(
    deps: &'a EmptyChatMigrationDeps<'a>,
    id: &str,
) -> Result<Option<Value>, EmptyChatMigrationError> {
    match (deps.get)(id) {
        Ok(chat) => Ok(chat),
        Err(error) => {
            if let Some(on_preserved) = deps.on_preserved {
                on_preserved(&error);
            }
            Ok(None)
        }
    }
}

/// `migrateEmptyWorkspaceChats(deps)`: the number of chats removed.
pub fn migrate_empty_workspace_chats(deps: &EmptyChatMigrationDeps<'_>) -> Result<usize, EmptyChatMigrationError> {
    let mut state = parse_migration_state(&(deps.load)()?)?;
    if state.complete {
        return Ok(0);
    }
    if state.pending.is_none() {
        let snapshot = (|| -> Result<Vec<EmptyChatCandidate>, EmptyChatMigrationError> {
            let mut candidates = Vec::new();
            let mut seen = HashSet::new();
            for meta in (deps.list)()? {
                let Some(id) = meta.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Some(chat) = read_candidate(deps, &id)? else { continue };
                let empty = chat.get("messages").and_then(Value::as_array).is_some_and(Vec::is_empty);
                if empty {
                    candidates.push(EmptyChatCandidate { id, fingerprint: fingerprint(&chat) });
                }
            }
            let next = EmptyChatMigrationState { pending: Some(candidates.clone()), complete: false };
            (deps.save)(migration_state_value(&next))?;
            Ok(candidates)
        })();
        let candidates = match snapshot {
            Ok(candidates) => candidates,
            Err(error) => {
                return Err(EmptyChatMigrationError::Snapshot(EmptyChatMigrationSnapshotError {
                    cause: error.to_string(),
                }));
            }
        };
        state = EmptyChatMigrationState { pending: Some(candidates), complete: false };
    }
    let mut removed = 0usize;
    for candidate in state.pending.clone().unwrap_or_default() {
        let id = candidate.id.clone();
        let chat = read_candidate(deps, &id)?;
        let mut eligible = false;
        if let Some(chat) = &chat
            && fingerprint(chat) == candidate.fingerprint
        {
            match (deps.eligible)(chat) {
                Ok(value) => eligible = value,
                Err(error) => {
                    if let Some(on_preserved) = deps.on_preserved {
                        on_preserved(&error);
                    }
                }
            }
        }
        if eligible {
            let expected = candidate.fingerprint.clone();
            let fence = move |current: &Value| {
                let empty = current.get("messages").and_then(Value::as_array).is_some_and(Vec::is_empty);
                if !empty || fingerprint(current) != expected {
                    return Err(EmptyChatMigrationError::Message(
                        "The empty chat changed during migration.".to_owned(),
                    ));
                }
                Ok(())
            };
            (deps.remove)(&id, &fence)?;
            removed += 1;
        }
        // Eligibility uncertainty preserves this candidate permanently. It cannot keep a
        // pre-snapshot retry window open or sweep newer chats on restart.
        let pending: Vec<EmptyChatCandidate> =
            state.pending.clone().unwrap_or_default().into_iter().filter(|entry| entry.id != id).collect();
        state = EmptyChatMigrationState { pending: Some(pending), complete: false };
        (deps.save)(migration_state_value(&state))?;
    }
    state = EmptyChatMigrationState { pending: Some(Vec::new()), complete: true };
    (deps.save)(migration_state_value(&state))?;
    Ok(removed)
}
