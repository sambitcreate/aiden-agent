//! Which Bot each template and the silent first Bot made (`main/services/bot-creation-keys.ts`): repeating
//! a creation opens the Bot it already made. The desktop app and `aiden serve` keep the same file.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use aiden_bots::bot_store::BotStore;
use aiden_fs::{DataStore, DataStoreOptions};
use serde::{Deserialize, Serialize};

use crate::bot_starter::{BOT_FIRST_BOT_KEY, BOT_PRESETS, BotStarterBot, bot_preset_idempotency_key};

const BOT_CREATION_KEYS_FILE: &str = "bot-creation-keys.json";
const MAX_BOT_ID_CHARS: usize = 160;
const MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CreationKeys {
    version: u32,
    /// Creation key → Bot id.
    keys: BTreeMap<String, String>,
}

impl CreationKeys {
    fn empty() -> Self {
        Self { version: 1, keys: BTreeMap::new() }
    }

    fn parse(value: &aiden_json::Value) -> Option<Self> {
        let state: Self = serde_json::from_value(serde_json::Value::from(value)).ok()?;
        let valid = state.version == 1
            && state
                .keys
                .iter()
                .all(|(key, id)| valid_key(key) && !id.is_empty() && id.encode_utf16().count() <= MAX_BOT_ID_CHARS);
        valid.then_some(state)
    }
}

/// `preset:<id>` or `first-bot`.
fn valid_key(key: &str) -> bool {
    if key == BOT_FIRST_BOT_KEY {
        return true;
    }
    let Some(id) = key.strip_prefix("preset:") else { return false };
    let mut chars = id.bytes();
    chars.next().is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && id.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// Which Bot each creation key made.
pub struct BotCreationKeyStore {
    store: DataStore<CreationKeys>,
}

impl BotCreationKeyStore {
    pub fn at(root: &Path) -> Self {
        let root = root.to_path_buf();
        let options = DataStoreOptions::<CreationKeys> {
            max_bytes: Some(MAX_BYTES),
            file_mode: Some(0o600),
            compact: true,
            normalize: Some(Arc::new(|value| CreationKeys::parse(value).unwrap_or_else(CreationKeys::empty))),
            is_safe: Some(Arc::new(|value| CreationKeys::parse(value).is_some())),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..DataStoreOptions::default()
        };
        Self {
            store: DataStore::new(
                BOT_CREATION_KEYS_FILE,
                CreationKeys::empty(),
                Arc::new(move || root.clone()),
                options,
            ),
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.store.load().map_err(|e| e.to_string())?.keys.get(key).cloned())
    }

    pub fn set(&self, key: &str, bot_id: &str) -> Result<(), String> {
        if !valid_key(key) {
            return Err("That creation key isn't valid.".to_owned());
        }
        self.store
            .mutate(|draft| {
                draft.keys.insert(key.to_owned(), bot_id.to_owned());
                Ok(())
            })
            .map_err(|e| e.to_string())
    }

    pub fn forget(&self, key: &str) -> Result<(), String> {
        self.store
            .mutate(|draft| {
                draft.keys.remove(key);
                Ok(())
            })
            .map_err(|e| e.to_string())
    }
}

/// The Bot `key` made, while it still exists.
pub fn find_bot_by_creation_key(
    keys: &BotCreationKeyStore,
    bots: &BotStore,
    key: &str,
) -> Result<Option<BotStarterBot>, String> {
    let Some(bot_id) = keys.get(key)? else { return Ok(None) };
    if let Some(bot) = bots.get(&bot_id).map_err(|e| e.to_string())? {
        return Ok(Some(BotStarterBot { id: bot.id, name: bot.name, instructions: bot.instructions }));
    }
    // A deleted Bot's key is free again.
    keys.forget(key)?;
    Ok(None)
}

/// The Bots made from Templates that still exist, by preset id.
pub fn preset_bots(keys: &BotCreationKeyStore, bots: &BotStore) -> BTreeMap<String, String> {
    BOT_PRESETS
        .iter()
        .filter_map(|preset| {
            let key = bot_preset_idempotency_key(preset.id);
            let id = keys.get(&key).ok().flatten()?;
            let exists = bots.get(&id).ok().flatten().is_some();
            exists.then(|| (preset.id.to_owned(), id))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_keys_survive_a_restart_and_refuse_unknown_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = BotCreationKeyStore::at(dir.path());
        store.set("preset:meal-planner", "bot:1").expect("saved");
        assert!(store.set("preset:../x", "bot:2").is_err());

        let reopened = BotCreationKeyStore::at(dir.path());
        assert_eq!(reopened.get("preset:meal-planner").expect("read").as_deref(), Some("bot:1"));
        reopened.forget("preset:meal-planner").expect("forgotten");
        assert_eq!(reopened.get("preset:meal-planner").expect("read"), None);
    }
}
