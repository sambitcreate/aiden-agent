//! Per-routine notepad for Bot routines: `main/services/bot-routine-notes.ts`.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::issues::store::bot_session_directory;
use crate::json_file::{KeyedLocks, read_text, within_chars, write_private_json};

/// Tool name (`ROUTINE_NOTES_TOOL_NAME`).
pub const ROUTINE_NOTES_TOOL_NAME: &str = "routine_notes";
/// Stored filename (`BOT_ROUTINE_NOTES_FILE`).
pub const BOT_ROUTINE_NOTES_FILE: &str = "routine-notes.json";
/// Header line prepended to a routine's input (`BOT_ROUTINE_NOTES_HEADER`).
pub const BOT_ROUTINE_NOTES_HEADER: &str = "Notes you kept from earlier runs of this routine:";
/// Maximum keys per routine.
pub const BOT_ROUTINE_NOTES_MAX_KEYS: usize = 16;
/// Maximum key characters.
pub const BOT_ROUTINE_NOTES_MAX_KEY_CHARS: usize = 64;
/// Maximum value characters.
pub const BOT_ROUTINE_NOTES_MAX_VALUE_CHARS: usize = 2_000;
/// Maximum combined UTF-8 bytes of all keys and values per routine.
pub const BOT_ROUTINE_NOTES_MAX_TOTAL_BYTES: usize = 8_000;

/// One stored routine note (`BotRoutineNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRoutineNote {
    /// Note text.
    pub value: String,
    /// Last updated timestamp (ms).
    pub updated_at: i64,
}

/// One routine's notes by key, in the order they were first written (`BotRoutineNotes`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotRoutineNotes(Vec<(String, BotRoutineNote)>);

impl BotRoutineNotes {
    /// One note.
    pub fn get(&self, key: &str) -> Option<&BotRoutineNote> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, note)| note)
    }

    /// The keys, in order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(key, _)| key)
    }

    /// Every note, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &BotRoutineNote)> {
        self.0.iter().map(|(key, note)| (key, note))
    }

    /// How many notes there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn insert(&mut self, key: &str, note: BotRoutineNote) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some((_, current)) => *current = note,
            None => self.0.push((key.to_owned(), note)),
        }
    }

    fn parse(value: &Value) -> Self {
        let mut notes = Self::default();
        for (key, note) in value.as_object().into_iter().flatten() {
            if let Some(value) = note.get("value").and_then(Value::as_str)
                && let Some(updated_at) = note.get("updatedAt").and_then(Value::as_f64)
                && valid_key(key)
                && within_chars(value, BOT_ROUTINE_NOTES_MAX_VALUE_CHARS)
            {
                notes.insert(key, BotRoutineNote { value: value.to_owned(), updated_at: updated_at as i64 });
            }
        }
        notes
    }

    fn to_json(&self) -> Value {
        let notes =
            self.iter().map(|(key, note)| (key.clone(), json!({ "value": note.value, "updatedAt": note.updated_at })));
        Value::Object(notes.collect())
    }

    fn values(&self) -> Value {
        Value::Object(self.iter().map(|(key, note)| (key.clone(), Value::String(note.value.clone()))).collect())
    }
}

/// Write outcome (`BotRoutineNotesWriteResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotRoutineNotesWriteResult {
    /// Succeeded.
    Ok {
        /// Updated notes map.
        notes: BotRoutineNotes,
    },
    /// Refused (`"notes_full"` or `"invalid"`).
    Err {
        /// Refusal code.
        code: String,
        /// Error message.
        error: String,
        /// Unchanged notes map.
        notes: BotRoutineNotes,
    },
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.trim() == key
        && key.chars().count() <= BOT_ROUTINE_NOTES_MAX_KEY_CHARS
        && !key.contains('\r')
        && !key.contains('\n')
}

fn total_bytes(notes: &BotRoutineNotes) -> usize {
    notes.iter().map(|(k, v)| k.len() + v.value.len()).sum()
}

/// Render a routine's notes block (`renderBotRoutineNotes`).
pub fn render_bot_routine_notes(notes: &BotRoutineNotes) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut entries: Vec<(&String, &BotRoutineNote)> = notes.iter().collect();
    entries.sort_by_key(|(_, n)| n.updated_at);
    let mut out = String::from(BOT_ROUTINE_NOTES_HEADER);
    for (k, n) in entries {
        let flat = n.value.replace("\r\n", " ").replace('\n', " ");
        out.push_str(&format!("\n- {k}: {flat}"));
    }
    out
}

pub use crate::ingress::bot_ingress_allows_tool;

/// Minimal conversation entry for resolving the active routine task id (`routineTaskIdOfCall`).
#[derive(Debug, Clone)]
pub struct RoutineCallEntry {
    /// Entry kind (`"aiden.bot-notice"`, `"pi.user"`, etc.).
    pub kind: String,
    /// Optional routine request id (`routine:<taskId>:<fire>`).
    pub request_id: Option<String>,
}

/// Resolve the routine task id currently being served by a call (`routineTaskIdOfCall`).
pub fn routine_task_id_of_call(
    newest_first_entries: &[RoutineCallEntry],
    submission_status: &dyn Fn(&str) -> Option<&'static str>,
) -> Option<String> {
    for entry in newest_first_entries {
        if entry.kind != "aiden.bot-notice" {
            continue;
        }
        let Some(ref req_id) = entry.request_id else { continue };
        if !req_id.starts_with("routine:") {
            continue;
        }
        if submission_status(req_id) == Some("placed") {
            let rest = &req_id["routine:".len()..];
            if let Some((task_id, _)) = rest.split_once(':') {
                return Some(task_id.to_owned());
            }
        }
    }
    None
}

/// Per-Bot durable routine notes store (`createBotRoutineNotesStore`).
#[derive(Clone)]
pub struct BotRoutineNotesStore {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    locks: Arc<KeyedLocks>,
}

impl BotRoutineNotesStore {
    /// Create a new routine notes store.
    pub fn new(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { profile_dir, now, locks: Arc::new(KeyedLocks::default()) }
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_ROUTINE_NOTES_FILE))
    }

    /// Every routine's notes. Malformed content reads as no notes; a file that can't be read is an
    /// error, so a later write never replaces notes nobody saw.
    fn load(&self, bot_id: &str) -> Result<Map<String, Value>, String> {
        let text = read_text(&self.file_of(bot_id)?).map_err(|error| error.to_string())?;
        let Some(Value::Object(raw)) = text.and_then(|text| serde_json::from_str(&text).ok()) else {
            return Ok(Map::new());
        };
        Ok(raw
            .into_iter()
            .map(|(task_id, notes)| (task_id, BotRoutineNotes::parse(&notes)))
            .filter(|(_, notes)| !notes.is_empty())
            .map(|(task_id, notes)| (task_id, notes.to_json()))
            .collect())
    }

    fn save(&self, bot_id: &str, routines: Map<String, Value>) -> Result<(), String> {
        write_private_json(&self.file_of(bot_id)?, &Value::Object(routines))
    }

    /// Read notes for `(bot_id, task_id)`.
    pub fn read(&self, bot_id: &str, task_id: &str) -> Result<BotRoutineNotes, String> {
        Ok(self.load(bot_id)?.get(task_id).map(BotRoutineNotes::parse).unwrap_or_default())
    }

    /// Render notes block for `(bot_id, task_id)`.
    pub fn render(&self, bot_id: &str, task_id: &str) -> Result<String, String> {
        Ok(render_bot_routine_notes(&self.read(bot_id, task_id)?))
    }

    /// Set one note. A write over a cap changes nothing and returns `notes_full`.
    pub fn set(
        &self,
        bot_id: &str,
        task_id: &str,
        key: &str,
        value: &str,
    ) -> Result<BotRoutineNotesWriteResult, String> {
        self.locks.with(bot_id, || {
            let mut routines = self.load(bot_id)?;
            let current = routines.get(task_id).map(BotRoutineNotes::parse).unwrap_or_default();
            let refused = |code: &str, error: String, notes: BotRoutineNotes| {
                Ok(BotRoutineNotesWriteResult::Err { code: code.to_owned(), error, notes })
            };
            if !valid_key(key) {
                let error = format!("A note key is 1 to {BOT_ROUTINE_NOTES_MAX_KEY_CHARS} characters on one line.");
                return refused("invalid", error, current);
            }
            if !within_chars(value, BOT_ROUTINE_NOTES_MAX_VALUE_CHARS) {
                let error = format!("A note value is at most {BOT_ROUTINE_NOTES_MAX_VALUE_CHARS} characters.");
                return refused("invalid", error, current);
            }
            let mut next = current.clone();
            next.insert(key, BotRoutineNote { value: value.to_owned(), updated_at: (self.now)() });
            if next.len() > BOT_ROUTINE_NOTES_MAX_KEYS || total_bytes(&next) > BOT_ROUTINE_NOTES_MAX_TOTAL_BYTES {
                let error = format!(
                    "This routine's notes are full ({BOT_ROUTINE_NOTES_MAX_KEYS} notes, {BOT_ROUTINE_NOTES_MAX_TOTAL_BYTES} bytes). Delete or shorten a note first."
                );
                return refused("notes_full", error, current);
            }
            routines.insert(task_id.to_owned(), next.to_json());
            self.save(bot_id, routines)?;
            Ok(BotRoutineNotesWriteResult::Ok { notes: next })
        })
    }

    /// Delete one note key; a missing key succeeds without a write.
    pub fn delete(&self, bot_id: &str, task_id: &str, key: &str) -> Result<BotRoutineNotesWriteResult, String> {
        self.locks.with(bot_id, || {
            let mut routines = self.load(bot_id)?;
            let mut notes = routines.get(task_id).map(BotRoutineNotes::parse).unwrap_or_default();
            if notes.get(key).is_none() {
                return Ok(BotRoutineNotesWriteResult::Ok { notes });
            }
            notes.0.retain(|(name, _)| name != key);
            if notes.is_empty() {
                routines.shift_remove(task_id);
            } else {
                routines.insert(task_id.to_owned(), notes.to_json());
            }
            self.save(bot_id, routines)?;
            Ok(BotRoutineNotesWriteResult::Ok { notes })
        })
    }

    /// Clear all notes for a deleted routine.
    pub fn clear(&self, bot_id: &str, task_id: &str) -> Result<(), String> {
        self.locks.with(bot_id, || {
            let mut routines = self.load(bot_id)?;
            match routines.shift_remove(task_id) {
                Some(_) => self.save(bot_id, routines),
                None => Ok(()),
            }
        })
    }

    /// Execute a `routine_notes` call bound to the routine whose run is calling; `None` means the
    /// call is not part of a routine run, and nothing is written.
    pub fn execute_tool(&self, bot_id: &str, task_id: Option<&str>, args: &Value) -> Result<Value, String> {
        let Some(task_id) = task_id else {
            return Ok(
                json!({ "ok": false, "code": "unavailable", "error": "Routine notes are only available while a routine runs." }),
            );
        };
        let key = args.get("key").and_then(Value::as_str);
        let outcome = match (args.get("action").and_then(Value::as_str), args.get("value")) {
            // A key that isn't text is refused by the store's own key rule.
            (Some("set"), Some(Value::String(value))) => self.set(bot_id, task_id, key.unwrap_or_default(), value)?,
            (Some("delete"), None) => self.delete(bot_id, task_id, key.unwrap_or_default())?,
            _ => BotRoutineNotesWriteResult::Err {
                code: "invalid".into(),
                error: "Use set with key and value, or delete with key.".into(),
                notes: BotRoutineNotes::default(),
            },
        };
        Ok(match outcome {
            BotRoutineNotesWriteResult::Ok { notes } => json!({ "ok": true, "notes": notes.values() }),
            BotRoutineNotesWriteResult::Err { code, error, notes } => {
                json!({ "ok": false, "code": code, "error": error, "notes": notes.values() })
            }
        })
    }
}

/// The tool's name, label, description and parameters (`createRoutineNotesTool`).
pub fn routine_notes_tool_declaration() -> Value {
    json!({
        "name": ROUTINE_NOTES_TOOL_NAME,
        "label": "Routine notes",
        "description": "Keep short notes for this routine's next run, like what you already reported. They appear at the top of the routine's message next time. Only available while a routine runs. action \"set\" needs key and value; \"delete\" needs key.",
        "parameters": {
            "type": "object",
            "required": ["action", "key"],
            "properties": {
                "action": { "anyOf": [{ "const": "set", "type": "string" }, { "const": "delete", "type": "string" }] },
                "key": { "minLength": 1, "maxLength": BOT_ROUTINE_NOTES_MAX_KEY_CHARS, "type": "string" },
                "value": { "maxLength": BOT_ROUTINE_NOTES_MAX_VALUE_CHARS, "type": "string" }
            },
            "additionalProperties": false
        }
    })
}
