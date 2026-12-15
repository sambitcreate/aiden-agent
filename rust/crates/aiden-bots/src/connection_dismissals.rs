//! Per-Bot memory of connect cards answered with Not now:
//! `main/services/bot-connection-dismissals.ts`.
//!
//! Guarded JSON: an unreadable or newer-shaped file is kept, never overwritten.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::{Clock, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value};

use crate::types::BOT_ID_CHARS;

/// `BOT_CONNECTION_DISMISSALS_FILE`.
pub const BOT_CONNECTION_DISMISSALS_FILE: &str = "bot-connection-dismissals.json";
const MAX_BYTES: u64 = 1024 * 1024;

/// A connection dismissal store failure.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BotConnectionDismissalError {
    /// Invalid Bot id.
    #[error("That Bot id isn't valid.")]
    InvalidBotId,
    /// Invalid plugin/connection id.
    #[error("That connection id isn't valid.")]
    InvalidConnectionId,
    /// A guarded store failure (corrupt or newer-shaped file).
    #[error("{0}")]
    Store(String),
}

impl From<aiden_fs::StoreError> for BotConnectionDismissalError {
    fn from(error: aiden_fs::StoreError) -> Self {
        Self::Store(error.to_string())
    }
}

/// Options for [`BotConnectionDismissalStore`].
#[derive(Clone)]
pub struct BotConnectionDismissalStoreOptions {
    /// Directory holding the file.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// File name override.
    pub filename: Option<String>,
    /// Time source; defaults to the system clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
}

impl BotConnectionDismissalStoreOptions {
    /// Options rooted at one directory.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Arc::new(root), filename: None, now: None }
    }

    /// Use a fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Some(Arc::new(now));
        self
    }
}

/// Persistent dismissal records (`createBotConnectionDismissalStore`).
pub struct BotConnectionDismissalStore {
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

fn valid_plugin_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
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
    let mut out_bots = Object::new();
    for (bot_id, plugins) in bots.iter() {
        if !valid_bot_id(bot_id) {
            return None;
        }
        let plugins = plugins.as_object()?;
        let mut out_plugins = Object::new();
        for (plugin_id, at) in plugins.iter() {
            if !valid_plugin_id(plugin_id) {
                return None;
            }
            let at = at.as_f64()?;
            if !at.is_finite() || at < 0.0 {
                return None;
            }
            out_plugins.insert(plugin_id.clone(), Value::Number(at));
        }
        out_bots.insert(bot_id.clone(), Value::Object(out_plugins));
    }
    let mut state = Object::new();
    state.insert("version", Value::Number(1.0));
    state.insert("bots", Value::Object(out_bots));
    Some(Value::Object(state))
}

fn normalize_state(value: &Value) -> Value {
    parse_state(value).unwrap_or_else(empty_state)
}

fn is_safe_state(value: &Value) -> bool {
    parse_state(value).is_some()
}

impl BotConnectionDismissalStore {
    /// Create the store.
    pub fn new(options: BotConnectionDismissalStoreOptions) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            options.now.unwrap_or_else(|| Arc::new(|| SystemClock::new().now_ms()));
        let filename = options.filename.clone().unwrap_or_else(|| BOT_CONNECTION_DISMISSALS_FILE.to_owned());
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
        let store = DataStore::new(filename, empty_state(), options.root, store_options);
        Self { store, now }
    }

    /// A store rooted at one fixed directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(BotConnectionDismissalStoreOptions::new(move || root.clone()))
    }

    fn plugins_for(&self, bot_id: &str) -> Result<Option<Object>, BotConnectionDismissalError> {
        if !valid_bot_id(bot_id) {
            return Ok(None);
        }
        let state = self.store.load()?;
        let Some(bots) = state.get("bots").and_then(Value::as_object) else { return Ok(None) };
        Ok(bots.get(bot_id).and_then(Value::as_object).cloned())
    }

    /// Whether the Bot dismissed this plugin's connect card.
    pub fn is_dismissed(&self, bot_id: &str, plugin_id: &str) -> Result<bool, BotConnectionDismissalError> {
        if !valid_plugin_id(plugin_id) {
            return Ok(false);
        }
        Ok(self.plugins_for(bot_id)?.is_some_and(|plugins| plugins.contains_key(plugin_id)))
    }

    /// Record a dismissal; idempotent and keeps the first dismissal time.
    pub fn dismiss(&self, bot_id: &str, plugin_id: &str) -> Result<(), BotConnectionDismissalError> {
        if !valid_bot_id(bot_id) {
            return Err(BotConnectionDismissalError::InvalidBotId);
        }
        if !valid_plugin_id(plugin_id) {
            return Err(BotConnectionDismissalError::InvalidConnectionId);
        }
        let now = self.now.clone();
        self.store
            .mutate(|draft| {
                let root = draft
                    .as_object_mut()
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot dismissal state is unreadable."))?;
                let bots = root
                    .get_mut("bots")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot dismissal state is unreadable."))?;
                if !bots.contains_key(bot_id) {
                    bots.insert(bot_id, Value::Object(Object::new()));
                }
                let entry = bots
                    .get_mut(bot_id)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot dismissal state is unreadable."))?;
                if !entry.contains_key(plugin_id) {
                    entry.insert(plugin_id, Value::Number(now() as f64));
                }
                Ok(())
            })
            .map_err(BotConnectionDismissalError::from)
    }

    /// Dismissed plugin ids for a Bot, sorted.
    pub fn list(&self, bot_id: &str) -> Result<Vec<String>, BotConnectionDismissalError> {
        let Some(plugins) = self.plugins_for(bot_id)? else { return Ok(Vec::new()) };
        let mut ids: Vec<String> = plugins.keys().cloned().collect();
        ids.sort();
        Ok(ids)
    }

    /// Called when a Bot is deleted.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), BotConnectionDismissalError> {
        if !valid_bot_id(bot_id) {
            return Ok(());
        }
        if self.plugins_for(bot_id)?.is_none() {
            return Ok(());
        }
        self.store
            .mutate(|draft| {
                let bots = draft
                    .as_object_mut()
                    .and_then(|object| object.get_mut("bots"))
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot dismissal state is unreadable."))?;
                bots.remove(bot_id);
                Ok(())
            })
            .map_err(BotConnectionDismissalError::from)
    }
}
