//! Bot identity store: `main/services/bot-store-core.ts`.
//!
//! Persists `bots.json` at the Bot service root through `aiden-fs`'s `DataStore` (same byte
//! layout, recovery files, and write guards as TS), projects legacy records on read, and hashes
//! each record into its `botrev_` revision.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, IdSource, RandomIds, SystemClock};
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::{JsString, Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::types::{
    BOT_DESCRIPTION_CHARS, BOT_ID_CHARS, BOT_INSTRUCTIONS_CHARS, BOT_NAME_CHARS, BotAvatarAppearance, BotCreateInput,
    BotDefinition, BotRoutineThinkingLevel, BotUpdateInput, bot_avatar_value, bot_chat_activity_value,
    bot_interruptions_value, parse_bot_avatar_appearance, parse_bot_chat_activity, parse_bot_interruptions,
};

/// `bots.json`.
pub const BOT_STORE_FILE: &str = "bots.json";
/// The maximum number of Bot records the store keeps.
pub const MAX_BOTS: usize = 256;
/// `MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A Bot store failure with the TS error message.
#[derive(Debug, Clone, thiserror::Error)]
pub enum BotStoreError {
    /// Invalid Bot id.
    #[error("Invalid bot id.")]
    InvalidBotId,
    /// Missing or over-long name.
    #[error("Give this bot a name.")]
    InvalidName,
    /// Description longer than the limit.
    #[error("Bot description is too long.")]
    DescriptionTooLong,
    /// Missing or over-long instructions.
    #[error("Give this bot instructions.")]
    InvalidInstructions,
    /// Invalid avatar recipe.
    #[error("Choose a valid bot avatar.")]
    InvalidAvatar,
    /// Invalid chat activity setting.
    #[error("Choose a valid chat activity.")]
    InvalidChatActivity,
    /// Invalid interruption setting.
    #[error("Invalid interruption settings.")]
    InvalidInterruptions,
    /// Invalid thinking level.
    #[error("Choose a valid thinking level.")]
    InvalidThinkingLevel,
    /// The pre-minted identity already exists.
    #[error("A bot with this identity already exists.")]
    AlreadyExists,
    /// The store is at its 256 Bots limit.
    #[error("Aiden supports up to 256 bots.")]
    TooManyBots,
    /// The Bot was deleted or archived.
    #[error("This bot is no longer available.")]
    Unavailable,
    /// Optimistic concurrency conflict (`BotIdentityRevisionConflictError`).
    #[error("This Bot changed on another surface. Refresh it and try again.")]
    RevisionConflict {
        /// The current revision of the stored Bot.
        current_revision: String,
    },
    /// The identity clock is invalid.
    #[error("Bot identity clock is invalid.")]
    InvalidClock,
    /// The identity revision clock is exhausted.
    #[error("Bot identity revision clock is exhausted.")]
    ClockExhausted,
    /// The stored file did not parse and was preserved.
    #[error("Bot identity storage is unreadable and was preserved.")]
    Corrupt,
    /// The stored file has an unsupported version and was preserved.
    #[error("Bot identity storage has an unsupported version and was preserved.")]
    UnsupportedVersion,
    /// A DataStore failure.
    #[error("{0}")]
    Store(String),
}

impl From<aiden_fs::StoreError> for BotStoreError {
    fn from(error: aiden_fs::StoreError) -> Self {
        Self::Store(error.to_string())
    }
}

/// Options for [`BotStore`].
#[derive(Clone)]
pub struct BotStoreOptions {
    /// Directory holding `bots.json`.
    pub root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Time source (milliseconds since the epoch); defaults to the system clock.
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Id source for new Bots and wake-up generations; defaults to random UUID v4.
    pub ids: Option<Arc<dyn IdSource>>,
}

impl BotStoreOptions {
    /// Options rooted at one directory.
    pub fn new(root: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self { root: Arc::new(root), now: None, ids: None }
    }

    /// Use a fixed clock.
    pub fn with_now(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Some(Arc::new(now));
        self
    }

    /// Use a fixed id source.
    pub fn with_ids(mut self, ids: Arc<dyn IdSource>) -> Self {
        self.ids = Some(ids);
        self
    }
}

/// The Bot identity store (`createBotStore`).
pub struct BotStore {
    store: DataStore<Value>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ids: Arc<dyn IdSource>,
    queue: Mutex<()>,
}

fn empty_state() -> Value {
    let mut state = Object::new();
    state.insert("version", Value::Number(1.0));
    state.insert("bots", Value::Array(Vec::new()));
    Value::Object(state)
}

fn is_safe_bot_state(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    object.get("version").and_then(Value::as_i64) == Some(1) && object.get("bots").is_some_and(Value::is_array)
}

fn clean_text_value(value: &Value, maximum: usize, required: bool) -> Option<String> {
    let js = value.as_js_string()?;
    if js.has_lone_surrogates() {
        return None;
    }
    let text = js.as_str().trim();
    if (required && text.is_empty()) || (!text.is_empty() && text.chars().count() > maximum) {
        return None;
    }
    if text.is_empty() { None } else { Some(text.to_owned()) }
}

fn valid_bot_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= BOT_ID_CHARS
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn next_identity_timestamp(previous: i64, now: &(dyn Fn() -> i64 + Send + Sync)) -> Result<i64, BotStoreError> {
    let observed = now();
    if !(0..=MAX_SAFE_INTEGER).contains(&observed) {
        return Err(BotStoreError::InvalidClock);
    }
    if previous >= MAX_SAFE_INTEGER {
        return Err(BotStoreError::ClockExhausted);
    }
    Ok(observed.max(previous + 1))
}

fn safe_integer(value: &Value) -> Option<i64> {
    value.as_i64()
}

fn stored_thinking_level(value: Option<&Value>) -> Option<BotRoutineThinkingLevel> {
    let level = BotRoutineThinkingLevel::parse(value?.as_str()?)?;
    (level != BotRoutineThinkingLevel::Off).then_some(level)
}

fn project_bot(value: &Value) -> Option<Value> {
    let bot = value.as_object()?;
    let id_js = bot.get("id")?.as_js_string()?;
    if id_js.has_lone_surrogates() || !valid_bot_id(id_js.as_str()) {
        return None;
    }
    let name = clean_text_value(bot.get("name")?, BOT_NAME_CHARS, true)?;
    let description = match bot.get("description") {
        None => None,
        Some(description) => Some(clean_text_value(description, BOT_DESCRIPTION_CHARS, false)?),
    };
    let instructions = clean_text_value(bot.get("instructions")?, BOT_INSTRUCTIONS_CHARS, true)?;
    let created_at = safe_integer(bot.get("createdAt")?)?;
    let updated_at = safe_integer(bot.get("updatedAt")?)?;
    let archived_at = match bot.get("archivedAt") {
        None => None,
        Some(value) => Some(safe_integer(value)?),
    };
    let avatar = parse_bot_avatar_appearance(bot.get("avatar").unwrap_or(&Value::Null)).unwrap_or_default();
    let chat_activity = bot.get("chatActivity").and_then(parse_bot_chat_activity);
    let interruptions = bot.get("interruptions").and_then(|value| parse_bot_interruptions(value).ok());
    let self_wake_ups_off = matches!(bot.get("selfWakeUps"), Some(Value::Bool(false)));
    let accepts_off = matches!(bot.get("acceptsBotMessages"), Some(Value::Bool(false)));
    let messages_other_off = matches!(bot.get("messagesOtherBots"), Some(Value::Bool(false)));
    let thinking_level = stored_thinking_level(bot.get("thinkingLevel"));
    let self_wake_up_generation = bot.get("selfWakeUpGeneration").and_then(Value::as_js_string).cloned();

    let mut projected = Object::new();
    projected.insert("id", Value::String(id_js.clone()));
    projected.insert("name", Value::String(JsString::from(name)));
    if let Some(description) = description {
        projected.insert("description", Value::String(JsString::from(description)));
    }
    projected.insert("instructions", Value::String(JsString::from(instructions)));
    projected.insert("avatar", bot_avatar_value(&avatar));
    projected.insert("createdAt", Value::Number(created_at as f64));
    projected.insert("updatedAt", Value::Number(updated_at as f64));
    if let Some(archived_at) = archived_at {
        projected.insert("archivedAt", Value::Number(archived_at as f64));
    }
    if let Some(activity) = chat_activity {
        projected.insert("chatActivity", bot_chat_activity_value(&activity));
    }
    if let Some(interruptions) = interruptions {
        projected.insert("interruptions", bot_interruptions_value(&interruptions));
    }
    if self_wake_ups_off {
        projected.insert("selfWakeUps", Value::Bool(false));
    }
    if accepts_off {
        projected.insert("acceptsBotMessages", Value::Bool(false));
    }
    if messages_other_off {
        projected.insert("messagesOtherBots", Value::Bool(false));
    }
    if let Some(level) = thinking_level {
        projected.insert("thinkingLevel", Value::String(JsString::from(level.as_str())));
    }
    if let Some(generation) = self_wake_up_generation {
        projected.insert("selfWakeUpGeneration", Value::String(generation));
    }
    Some(Value::Object(projected))
}

fn normalize_state(value: &Value) -> Value {
    let Some(object) = value.as_object() else { return empty_state() };
    if object.get("version").and_then(Value::as_i64) != Some(1) {
        return empty_state();
    }
    let Some(raw_bots) = object.get("bots").and_then(Value::as_array) else { return empty_state() };
    let mut seen = std::collections::HashSet::new();
    let mut bots = Vec::new();
    for entry in raw_bots {
        let Some(projected) = project_bot(entry) else { continue };
        let Some(id) = projected.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
        if !seen.insert(id) {
            continue;
        }
        bots.push(projected);
        if bots.len() == MAX_BOTS {
            break;
        }
    }
    let mut state = Object::new();
    state.insert("version", Value::Number(1.0));
    state.insert("bots", Value::Array(bots));
    Value::Object(state)
}

fn bot_identity_revision(bot: &Value) -> String {
    let json = aiden_json::to_string(bot);
    let digest = Sha256::digest(json.as_bytes());
    format!("botrev_{}", URL_SAFE_NO_PAD.encode(digest))
}

fn bot_for_renderer(stored: &Value) -> Option<BotDefinition> {
    let revision = bot_identity_revision(stored);
    let mut object = stored.as_object()?.clone();
    object.remove("archivedAt");
    object.remove("selfWakeUpGeneration");
    let get_str = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
    let avatar = object.get("avatar").and_then(parse_bot_avatar_appearance).unwrap_or_default();
    let thinking_level = match object.get("thinkingLevel").and_then(Value::as_str) {
        Some(value) => BotRoutineThinkingLevel::parse(value),
        None => None,
    };
    Some(BotDefinition {
        id: get_str("id")?,
        revision,
        name: get_str("name")?,
        description: get_str("description"),
        instructions: get_str("instructions")?,
        avatar,
        chat_activity: object.get("chatActivity").and_then(parse_bot_chat_activity),
        interruptions: object.get("interruptions").and_then(|v| parse_bot_interruptions(v).ok()),
        self_wake_ups: if matches!(object.get("selfWakeUps"), Some(Value::Bool(false))) { Some(false) } else { None },
        accepts_bot_messages: if matches!(object.get("acceptsBotMessages"), Some(Value::Bool(false))) {
            Some(false)
        } else {
            None
        },
        messages_other_bots: if matches!(object.get("messagesOtherBots"), Some(Value::Bool(false))) {
            Some(false)
        } else {
            None
        },
        thinking_level,
        created_at: object.get("createdAt").and_then(Value::as_i64)?,
        updated_at: object.get("updatedAt").and_then(Value::as_i64)?,
    })
}

struct NormalizedInput {
    name: String,
    description: Option<String>,
    instructions: String,
    avatar: BotAvatarAppearance,
}

fn normalize_input(input: &Value) -> Result<NormalizedInput, BotStoreError> {
    let object = input.as_object().ok_or(BotStoreError::InvalidName)?;
    let name =
        object.get("name").and_then(|v| clean_text_value(v, BOT_NAME_CHARS, true)).ok_or(BotStoreError::InvalidName)?;
    let raw_description = object.get("description");
    let description = match raw_description {
        None => None,
        Some(value) => clean_text_value(value, BOT_DESCRIPTION_CHARS, false),
    };
    if let Some(raw) = raw_description
        && let Some(js) = raw.as_js_string()
        && !js.as_str().trim().is_empty()
        && description.is_none()
    {
        return Err(BotStoreError::DescriptionTooLong);
    }
    let instructions = object
        .get("instructions")
        .and_then(|v| clean_text_value(v, BOT_INSTRUCTIONS_CHARS, true))
        .ok_or(BotStoreError::InvalidInstructions)?;
    let avatar = object.get("avatar").and_then(parse_bot_avatar_appearance).ok_or(BotStoreError::InvalidAvatar)?;
    Ok(NormalizedInput { name, description, instructions, avatar })
}

fn build_stored_bot(id: &str, input: &NormalizedInput, timestamp: i64) -> Value {
    let mut bot = Object::new();
    bot.insert("id", Value::String(JsString::from(id)));
    bot.insert("name", Value::String(JsString::from(input.name.as_str())));
    if let Some(description) = &input.description {
        bot.insert("description", Value::String(JsString::from(description.as_str())));
    }
    bot.insert("instructions", Value::String(JsString::from(input.instructions.as_str())));
    bot.insert("avatar", bot_avatar_value(&input.avatar));
    bot.insert("createdAt", Value::Number(timestamp as f64));
    bot.insert("updatedAt", Value::Number(timestamp as f64));
    Value::Object(bot)
}

fn optional_string_field<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

impl BotStore {
    /// Create the store from options.
    pub fn new(options: BotStoreOptions) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            options.now.unwrap_or_else(|| Arc::new(|| SystemClock::new().now_ms()));
        let ids = options.ids.unwrap_or_else(|| Arc::new(RandomIds));
        let store_options = DataStoreOptions::<Value> {
            max_bytes: Some(2 * 1024 * 1024),
            file_mode: Some(0o600),
            preserve_corrupt_file: true,
            normalize: Some(Arc::new(normalize_state)),
            is_safe: Some(Arc::new(is_safe_bot_state)),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        };
        let store = DataStore::new(BOT_STORE_FILE, empty_state(), options.root, store_options);
        Self { store, now, ids, queue: Mutex::new(()) }
    }

    /// A store rooted at one fixed path.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::new(BotStoreOptions::new(move || root.clone()))
    }

    fn lock_queue(&self) -> std::sync::MutexGuard<'_, ()> {
        self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn load_bot_state(&self) -> Result<Value, BotStoreError> {
        let state = self.store.load()?;
        if self.store.loaded_from_corrupt_file()? {
            return Err(BotStoreError::Corrupt);
        }
        if self.store.loaded_from_unsafe_file()? {
            return Err(BotStoreError::UnsupportedVersion);
        }
        Ok(state)
    }

    fn live_bots(&self, state: &Value) -> Vec<Value> {
        state
            .get("bots")
            .and_then(Value::as_array)
            .map(|bots| bots.iter().filter(|bot| bot.get("archivedAt").is_none()).cloned().collect())
            .unwrap_or_default()
    }

    /// Live Bots, newest first. Legacy archived records never appear.
    pub fn list(&self) -> Result<Vec<BotDefinition>, BotStoreError> {
        let _guard = self.lock_queue();
        let state = self.load_bot_state()?;
        let mut bots = self.live_bots(&state);
        bots.sort_by(|a, b| {
            let a = a.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
            let b = b.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
            b.cmp(&a)
        });
        Ok(bots.iter().filter_map(bot_for_renderer).collect())
    }

    /// One live Bot by id.
    pub fn get(&self, id: &str) -> Result<Option<BotDefinition>, BotStoreError> {
        let _guard = self.lock_queue();
        let state = self.load_bot_state()?;
        let bots = self.live_bots(&state);
        let Some(stored) = bots.iter().find(|bot| bot.get("id").and_then(Value::as_str) == Some(id)) else {
            return Ok(None);
        };
        Ok(bot_for_renderer(stored))
    }

    /// The wake-up generation of a live Bot: `None` when off or missing.
    pub fn wake_up_generation(&self, id: &str) -> Result<Option<String>, BotStoreError> {
        let _guard = self.lock_queue();
        let state = self.load_bot_state()?;
        let bots = self.live_bots(&state);
        let Some(bot) = bots.iter().find(|bot| bot.get("id").and_then(Value::as_str) == Some(id)) else {
            return Ok(None);
        };
        if matches!(bot.get("selfWakeUps"), Some(Value::Bool(false))) {
            return Ok(None);
        }
        let generation = bot
            .as_object()
            .map(|object| optional_string_field(object, "selfWakeUpGeneration").unwrap_or("").to_owned())
            .unwrap_or_default();
        Ok(Some(generation))
    }

    /// Create a Bot with a random UUID id.
    pub fn create(&self, input: &BotCreateInput) -> Result<BotDefinition, BotStoreError> {
        let id = self.ids.uuid();
        let value = aiden_json::to_value(input).map_err(|e| BotStoreError::Store(e.to_string()))?;
        self.create_value_with_id(&id, &value)
    }

    /// `createWithId`: commit a bounded, pre-minted identity exactly once.
    pub fn create_with_id(&self, id: &str, input: &BotCreateInput) -> Result<BotDefinition, BotStoreError> {
        let value = aiden_json::to_value(input).map_err(|e| BotStoreError::Store(e.to_string()))?;
        self.create_value_with_id(id, &value)
    }

    /// Dynamic-input `createWithId` (matches TS accepting renderer-shaped records).
    pub fn create_value_with_id(&self, id: &str, input: &Value) -> Result<BotDefinition, BotStoreError> {
        let _guard = self.lock_queue();
        if !valid_bot_id(id) {
            return Err(BotStoreError::InvalidBotId);
        }
        let normalized = normalize_input(input)?;
        let timestamp = next_identity_timestamp(-1, &*self.now)?;
        let bot = build_stored_bot(id, &normalized, timestamp);
        let state = self.load_bot_state()?;
        {
            let bots = state.get("bots").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            if bots.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(id)) {
                return Err(BotStoreError::AlreadyExists);
            }
            if bots.len() >= MAX_BOTS {
                return Err(BotStoreError::TooManyBots);
            }
        }
        let mut result = None;
        self.store
            .mutate(|draft| {
                let bots = draft
                    .as_object_mut()
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?
                    .get_mut("bots")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?;
                if bots.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(id)) {
                    return Err(aiden_fs::StoreError::other(BotStoreError::AlreadyExists.to_string()));
                }
                if bots.len() >= MAX_BOTS {
                    return Err(aiden_fs::StoreError::other(BotStoreError::TooManyBots.to_string()));
                }
                bots.push(bot.clone());
                result = bot_for_renderer(&bot);
                Ok(())
            })
            .map_err(|error| match error.to_string() {
                message if message == BotStoreError::AlreadyExists.to_string() => BotStoreError::AlreadyExists,
                message if message == BotStoreError::TooManyBots.to_string() => BotStoreError::TooManyBots,
                _ => BotStoreError::from(error),
            })?;
        result.ok_or_else(|| BotStoreError::Store("Bot identity projection failed.".to_owned()))
    }

    /// Create a Bot with an explicit id through the dynamic input shape.
    pub fn create_value(&self, input: &Value) -> Result<BotDefinition, BotStoreError> {
        let id = self.ids.uuid();
        self.create_value_with_id(&id, input)
    }

    /// Update a Bot's identity and settings with optimistic concurrency.
    pub fn update(&self, input: &BotUpdateInput) -> Result<BotDefinition, BotStoreError> {
        let value = aiden_json::to_value(input).map_err(|e| BotStoreError::Store(e.to_string()))?;
        self.update_value(&value)
    }

    /// Dynamic-input `update` (matches TS accepting renderer-shaped records).
    pub fn update_value(&self, input: &Value) -> Result<BotDefinition, BotStoreError> {
        let _guard = self.lock_queue();
        let object = input.as_object().ok_or(BotStoreError::InvalidName)?;
        let normalized = normalize_input(input)?;
        let id = object.get("id").and_then(Value::as_str).ok_or(BotStoreError::InvalidBotId)?.to_owned();
        let expected_revision =
            object.get("expectedRevision").and_then(Value::as_str).ok_or(BotStoreError::InvalidBotId)?.to_owned();
        let chat_activity = match object.get("chatActivity") {
            None => None,
            Some(value) => Some(parse_bot_chat_activity(value).ok_or(BotStoreError::InvalidChatActivity)?),
        };
        let interruptions = match object.get("interruptions") {
            None => None,
            Some(value) => Some(parse_bot_interruptions(value).map_err(|_| BotStoreError::InvalidInterruptions)?),
        };
        let thinking_input = match object.get("thinkingLevel") {
            None => None,
            Some(value) => {
                let level = value
                    .as_str()
                    .and_then(BotRoutineThinkingLevel::parse)
                    .ok_or(BotStoreError::InvalidThinkingLevel)?;
                Some(level)
            }
        };
        let state = self.load_bot_state()?;
        let bots = state.get("bots").and_then(Value::as_array).cloned().unwrap_or_default();
        let Some(index) = bots.iter().position(|bot| bot.get("id").and_then(Value::as_str) == Some(id.as_str())) else {
            return Err(BotStoreError::Unavailable);
        };
        let existing = &bots[index];
        if existing.get("archivedAt").is_some() {
            return Err(BotStoreError::Unavailable);
        }
        let current_revision = bot_identity_revision(existing);
        if current_revision != expected_revision {
            return Err(BotStoreError::RevisionConflict { current_revision });
        }
        let existing_object = existing.as_object().ok_or(BotStoreError::Unavailable)?;

        let kept_chat_activity = match chat_activity {
            Some(activity) => Some(activity),
            None => existing_object.get("chatActivity").and_then(parse_bot_chat_activity),
        };
        let kept_interruptions = match interruptions {
            Some(interruptions) => Some(interruptions),
            None => existing_object.get("interruptions").and_then(|v| parse_bot_interruptions(v).ok()),
        };
        let existing_self_wake_ups_off = matches!(existing_object.get("selfWakeUps"), Some(Value::Bool(false)));
        let self_wake_ups_off = match object.get("selfWakeUps").and_then(Value::as_bool) {
            None => existing_self_wake_ups_off,
            Some(value) => !value,
        };
        let generation = if existing_self_wake_ups_off && !self_wake_ups_off {
            Some(self.ids.uuid())
        } else {
            existing_object.get("selfWakeUpGeneration").and_then(Value::as_str).map(str::to_owned)
        };
        let off_flag = |key: &str| -> bool {
            match object.get(key).and_then(Value::as_bool) {
                None => matches!(existing_object.get(key), Some(Value::Bool(false))),
                Some(value) => !value,
            }
        };
        let accepts_off = off_flag("acceptsBotMessages");
        let messages_other_off = off_flag("messagesOtherBots");
        let thinking_level = match thinking_input {
            Some(level) => (level != BotRoutineThinkingLevel::Off).then_some(level),
            None => stored_thinking_level(existing_object.get("thinkingLevel")),
        };
        let created_at = existing_object.get("createdAt").and_then(Value::as_i64).ok_or(BotStoreError::Unavailable)?;
        let previous_updated_at =
            existing_object.get("updatedAt").and_then(Value::as_i64).ok_or(BotStoreError::Unavailable)?;
        let updated_at = next_identity_timestamp(previous_updated_at, &*self.now)?;

        let mut updated = Object::new();
        updated.insert("id", Value::String(JsString::from(id.as_str())));
        updated.insert("name", Value::String(JsString::from(normalized.name.as_str())));
        if let Some(description) = &normalized.description {
            updated.insert("description", Value::String(JsString::from(description.as_str())));
        }
        updated.insert("instructions", Value::String(JsString::from(normalized.instructions.as_str())));
        updated.insert("avatar", bot_avatar_value(&normalized.avatar));
        updated.insert("createdAt", Value::Number(created_at as f64));
        updated.insert("updatedAt", Value::Number(updated_at as f64));
        if let Some(activity) = kept_chat_activity {
            updated.insert("chatActivity", bot_chat_activity_value(&activity));
        }
        if let Some(interruptions) = kept_interruptions {
            updated.insert("interruptions", bot_interruptions_value(&interruptions));
        }
        if self_wake_ups_off {
            updated.insert("selfWakeUps", Value::Bool(false));
        }
        if accepts_off {
            updated.insert("acceptsBotMessages", Value::Bool(false));
        }
        if messages_other_off {
            updated.insert("messagesOtherBots", Value::Bool(false));
        }
        if let Some(level) = thinking_level {
            updated.insert("thinkingLevel", Value::String(JsString::from(level.as_str())));
        }
        if let Some(generation) = generation {
            updated.insert("selfWakeUpGeneration", Value::String(JsString::from(generation)));
        }
        let updated_value = Value::Object(updated);
        let mut result = None;
        self.store
            .mutate(|draft| {
                let bots = draft
                    .as_object_mut()
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?
                    .get_mut("bots")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?;
                let slot = bots
                    .get_mut(index)
                    .ok_or_else(|| aiden_fs::StoreError::other(BotStoreError::Unavailable.to_string()))?;
                *slot = updated_value.clone();
                result = bot_for_renderer(&updated_value);
                Ok(())
            })
            .map_err(BotStoreError::from)?;
        result.ok_or_else(|| BotStoreError::Store("Bot identity projection failed.".to_owned()))
    }

    /// Every stored record id, including legacy archived ones.
    pub fn stored_ids(&self) -> Result<Vec<String>, BotStoreError> {
        let _guard = self.lock_queue();
        let state = self.load_bot_state()?;
        Ok(state
            .get("bots")
            .and_then(Value::as_array)
            .map(|bots| {
                bots.iter().filter_map(|bot| bot.get("id").and_then(Value::as_str).map(str::to_owned)).collect()
            })
            .unwrap_or_default())
    }

    /// Ids of records an older release archived (startup erases them as deleted Bots).
    pub fn legacy_archived_ids(&self) -> Result<Vec<String>, BotStoreError> {
        let _guard = self.lock_queue();
        let state = self.load_bot_state()?;
        Ok(state
            .get("bots")
            .and_then(Value::as_array)
            .map(|bots| {
                bots.iter()
                    .filter(|bot| bot.get("archivedAt").is_some())
                    .filter_map(|bot| bot.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Hard-delete a Bot record. Idempotent: `false` when the record was already gone.
    pub fn delete(&self, id: &str) -> Result<bool, BotStoreError> {
        let _guard = self.lock_queue();
        if !valid_bot_id(id) {
            return Err(BotStoreError::InvalidBotId);
        }
        let state = self.load_bot_state()?;
        let exists = state
            .get("bots")
            .and_then(Value::as_array)
            .is_some_and(|bots| bots.iter().any(|bot| bot.get("id").and_then(Value::as_str) == Some(id)));
        if !exists {
            return Ok(false);
        }
        let mut changed = false;
        self.store
            .mutate(|draft| {
                let bots = draft
                    .as_object_mut()
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?
                    .get_mut("bots")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| aiden_fs::StoreError::other("Bot identity state is unreadable."))?;
                let before = bots.len();
                bots.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(id));
                changed = bots.len() != before;
                Ok(())
            })
            .map_err(BotStoreError::from)?;
        Ok(changed)
    }
}
