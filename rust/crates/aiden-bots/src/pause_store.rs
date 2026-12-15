//! Which Bots the person paused, and since when: `main/services/bot-pause-store.ts`.
//!
//! Kept apart from `BotDefinition` so pausing never bumps a Bot's identity revision. Fails
//! closed: an unparseable file or one from a newer shape is never trusted or overwritten.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::{JsString, Object, Value};

use crate::types::BOT_ID_CHARS;

/// `BOT_PAUSES_FILE`.
pub const BOT_PAUSES_FILE: &str = "bot-pauses.json";
const MAX_BYTES: u64 = 1024 * 1024;

/// Where the pause came from: the Mac, a phone (Remote) or the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BotPauseOrigin {
    /// The Mac app.
    Mac,
    /// A phone (Remote).
    Phone,
    /// The CLI.
    Cli,
}

impl BotPauseOrigin {
    /// The TS string value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Phone => "phone",
            Self::Cli => "cli",
        }
    }

    /// Parse a TS origin string.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "mac" => Self::Mac,
            "phone" => Self::Phone,
            "cli" => Self::Cli,
            _ => return None,
        })
    }
}

/// One Bot's pause record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPauseRecord {
    /// When the Bot was paused (epoch ms); pausing again keeps the first time.
    pub since: i64,
    /// Where the pause came from.
    pub by: BotPauseOrigin,
}

/// A Bot pause store failure.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BotPauseError {
    /// `BotPauseStoreCorruptError`.
    #[error("Aiden can't read which Bots are paused ({BOT_PAUSES_FILE}). Fix or remove that file to continue.")]
    Corrupt,
    /// Invalid Bot id.
    #[error("That Bot id isn't valid.")]
    InvalidBotId,
    /// Invalid pause origin.
    #[error("That pause origin isn't valid.")]
    InvalidOrigin,
    /// The file was readable but the write failed.
    #[error("{0}")]
    Store(String),
}

/// Options for [`BotPauseStore`].
#[derive(Clone)]
pub struct BotPauseStoreOptions {
    /// Directory holding `bot-pauses.json`.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Time source; defaults to the system clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl BotPauseStoreOptions {
    /// Options rooted at one directory.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Arc::new(root), now: None }
    }

    /// Use a fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Some(Arc::new(now));
        self
    }
}

/// Persistent pause records (`createBotPauseStore`).
pub struct BotPauseStore {
    store: DataStore<Value>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn empty_state() -> Value {
    let mut state = Object::new();
    state.insert("version", Value::Number(1.0));
    state.insert("bots", Value::Object(Object::new()));
    Value::Object(state)
}

fn valid_bot_id(value: &str) -> bool {
    let units = value.encode_utf16().count();
    !value.is_empty()
        && units <= BOT_ID_CHARS
        && value.trim() == value
        && value != "__proto__"
        && !value.chars().any(|c| (c as u32) <= 0x1f || c as u32 == 0x7f)
}

fn parse_record(value: &Value) -> Option<BotPauseRecord> {
    let record = value.as_object()?;
    if !record.keys().all(|key| key == "since" || key == "by") {
        return None;
    }
    let since = record.get("since")?.as_i64()?;
    if since < 0 {
        return None;
    }
    let by = BotPauseOrigin::parse(record.get("by")?.as_str()?)?;
    Some(BotPauseRecord { since, by })
}

fn parse_state(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    if object.get("version").and_then(Value::as_i64) != Some(1) {
        return None;
    }
    if !object.keys().all(|key| key == "version" || key == "bots") {
        return None;
    }
    let bots = object.get("bots")?.as_object()?;
    let mut out = Object::new();
    for (bot_id, raw) in bots.iter() {
        if !valid_bot_id(bot_id) {
            return None;
        }
        let record = parse_record(raw)?;
        let mut entry = Object::new();
        entry.insert("since", Value::Number(record.since as f64));
        entry.insert("by", Value::String(JsString::from(record.by.as_str())));
        out.insert(bot_id.clone(), Value::Object(entry));
    }
    let mut state = Object::new();
    state.insert("version", Value::Number(1.0));
    state.insert("bots", Value::Object(out));
    Some(Value::Object(state))
}

fn normalize_state(value: &Value) -> Value {
    parse_state(value).unwrap_or_else(empty_state)
}

fn is_safe_state(value: &Value) -> bool {
    parse_state(value).is_some()
}

impl BotPauseStore {
    /// Create the store.
    pub fn new(options: BotPauseStoreOptions) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            options.now.unwrap_or_else(|| Arc::new(|| SystemClock::new().now_ms()));
        let store_options = DataStoreOptions::<Value> {
            max_bytes: Some(MAX_BYTES),
            file_mode: Some(0o600),
            compact: true,
            normalize: Some(Arc::new(normalize_state)),
            is_safe: Some(Arc::new(is_safe_state)),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        };
        let store = DataStore::new(BOT_PAUSES_FILE, empty_state(), options.root, store_options);
        Self { store, now }
    }

    /// A store rooted at one fixed directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(BotPauseStoreOptions::new(move || root.clone()))
    }

    fn unreadable(&self) -> Result<bool, BotPauseError> {
        let corrupt = self.store.loaded_from_corrupt_file().map_err(store_error)?;
        let unsafe_file = self.store.loaded_from_unsafe_file().map_err(store_error)?;
        Ok(corrupt || unsafe_file)
    }

    fn readable(&self) -> Result<Value, BotPauseError> {
        let mut state = self.store.load().map_err(store_error)?;
        if self.unreadable()? {
            self.store.reload().map_err(store_error)?;
            if self.unreadable()? {
                return Err(BotPauseError::Corrupt);
            }
            state = self.store.load().map_err(store_error)?;
        }
        Ok(state)
    }

    fn update(
        &self,
        mutation: impl FnOnce(&mut Object) -> Result<Value, aiden_fs::StoreError>,
    ) -> Result<Value, BotPauseError> {
        self.readable()?;
        match self.store.mutate(|draft| {
            let bots = draft
                .as_object_mut()
                .ok_or_else(|| aiden_fs::StoreError::other("Bot pause state is unreadable."))?
                .get_mut("bots")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| aiden_fs::StoreError::other("Bot pause state is unreadable."))?;
            mutation(bots)
        }) {
            Ok(value) => Ok(value),
            Err(error) => {
                if self.unreadable().unwrap_or(true) {
                    Err(BotPauseError::Corrupt)
                } else {
                    Err(store_error(error))
                }
            }
        }
    }

    /// The Bot's pause, or `None` when it runs.
    pub fn get(&self, bot_id: &str) -> Result<Option<BotPauseRecord>, BotPauseError> {
        if !valid_bot_id(bot_id) {
            return Ok(None);
        }
        let state = self.readable()?;
        let bots = state.get("bots").and_then(Value::as_object).ok_or(BotPauseError::Corrupt)?;
        match bots.get(bot_id) {
            Some(raw) => Ok(parse_record(raw)),
            None => Ok(None),
        }
    }

    /// Every paused Bot, in stored order.
    pub fn list(&self) -> Result<Vec<(String, BotPauseRecord)>, BotPauseError> {
        let state = self.readable()?;
        let bots = state.get("bots").and_then(Value::as_object).ok_or(BotPauseError::Corrupt)?;
        Ok(bots.iter().filter_map(|(id, raw)| parse_record(raw).map(|record| (id.clone(), record))).collect())
    }

    /// Idempotent: an already paused Bot keeps its first `since` and `by`.
    pub fn pause(&self, bot_id: &str, by: BotPauseOrigin) -> Result<BotPauseRecord, BotPauseError> {
        self.pause_str(bot_id, by.as_str())
    }

    /// Pause with an unvalidated origin string (the TS `pause(botId, by)` wire shape).
    pub fn pause_str(&self, bot_id: &str, by: &str) -> Result<BotPauseRecord, BotPauseError> {
        if !valid_bot_id(bot_id) {
            return Err(BotPauseError::InvalidBotId);
        }
        let by = BotPauseOrigin::parse(by).ok_or(BotPauseError::InvalidOrigin)?;
        let now = self.now.clone();
        let record = self.update(|bots| {
            if !bots.contains_key(bot_id) {
                let mut entry = Object::new();
                entry.insert("since", Value::Number((now)() as f64));
                entry.insert("by", Value::String(JsString::from(by.as_str())));
                bots.insert(bot_id, Value::Object(entry));
            }
            let existing = bots
                .get(bot_id)
                .and_then(parse_record)
                .ok_or_else(|| aiden_fs::StoreError::other(BotPauseError::Corrupt.to_string()))?;
            let mut out = Object::new();
            out.insert("since", Value::Number(existing.since as f64));
            out.insert("by", Value::String(JsString::from(existing.by.as_str())));
            Ok(Value::Object(out))
        })?;
        let since = record.get("since").and_then(Value::as_i64).ok_or(BotPauseError::Corrupt)?;
        let by =
            record.get("by").and_then(Value::as_str).and_then(BotPauseOrigin::parse).ok_or(BotPauseError::Corrupt)?;
        Ok(BotPauseRecord { since, by })
    }

    /// Clear the pause; returns the record it cleared, or `None` when the Bot was not paused.
    pub fn unpause(&self, bot_id: &str) -> Result<Option<BotPauseRecord>, BotPauseError> {
        if !valid_bot_id(bot_id) {
            return Ok(None);
        }
        let state = self.readable()?;
        let bots = state.get("bots").and_then(Value::as_object).ok_or(BotPauseError::Corrupt)?;
        let Some(raw) = bots.get(bot_id) else { return Ok(None) };
        let record = parse_record(raw).ok_or(BotPauseError::Corrupt)?;
        self.update(|bots| {
            if let Some(raw) = bots.remove(bot_id)
                && let Some(record) = parse_record(&raw)
            {
                let mut out = Object::new();
                out.insert("since", Value::Number(record.since as f64));
                out.insert("by", Value::String(JsString::from(record.by.as_str())));
                return Ok(Value::Object(out));
            }
            Ok(Value::Null)
        })?;
        Ok(Some(record))
    }

    /// Called when a Bot is deleted; finishes even when the file is unreadable.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), BotPauseError> {
        if !valid_bot_id(bot_id) {
            return Ok(());
        }
        let state = match self.readable() {
            Ok(state) => state,
            Err(BotPauseError::Corrupt) => return Ok(()),
            Err(error) => return Err(error),
        };
        let exists = state.get("bots").and_then(Value::as_object).is_some_and(|bots| bots.contains_key(bot_id));
        if !exists {
            return Ok(());
        }
        self.update(|bots| {
            bots.remove(bot_id);
            Ok(Value::Null)
        })?;
        Ok(())
    }
}

fn store_error(error: aiden_fs::StoreError) -> BotPauseError {
    BotPauseError::Store(error.to_string())
}
