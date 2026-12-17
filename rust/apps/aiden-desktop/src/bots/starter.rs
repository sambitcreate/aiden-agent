//! Templates, the silent first Bot and the self-intro (`main/services/bot-runtime/bot-starter-main.ts`
//! and `main/services/bot-creation-keys.ts`): repeating a creation opens the Bot it already made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_bot_runtime::bot_session_service::BotSessionService;
use aiden_bot_runtime::bot_starter::{BotPresetRoutine, BotStarter, BotStarterBot, BotStarterDeps, create_bot_starter};
use aiden_bots::application_service::{BotApplicationService, CreateBotApplicationInput, new_bot_id};
use aiden_bots::bot_store::BotStore;
use aiden_bots::scheduled_routines::BotRoutineCreateInput;
use aiden_fs::{DataStore, DataStoreOptions};
use serde::{Deserialize, Serialize};

use super::routine_events::host_for_profile;
use super::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};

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
    if key == aiden_bot_runtime::bot_starter::BOT_FIRST_BOT_KEY {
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

fn find(keys: &BotCreationKeyStore, bots: &BotStore, key: &str) -> Result<Option<BotStarterBot>, String> {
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
    aiden_bot_runtime::bot_starter::BOT_PRESETS
        .iter()
        .filter_map(|preset| {
            let key = aiden_bot_runtime::bot_starter::bot_preset_idempotency_key(preset.id);
            let id = keys.get(&key).ok().flatten()?;
            let exists = bots.get(&id).ok().flatten().is_some();
            exists.then(|| (preset.id.to_owned(), id))
        })
        .collect()
}

/// The starter and its creation keys, one per app.
#[derive(Clone)]
pub struct SharedBotStarter {
    pub keys: Arc<BotCreationKeyStore>,
    pub starter: BotStarter,
}

/// The one starter of this app: its per-key locks are what stop a tap on the Mac and a tap on a
/// phone from making the same template twice.
pub fn shared_starter(runtime: &DesktopBotRuntime) -> SharedBotStarter {
    runtime
        .starter
        .get_or_init(|| {
            let keys = Arc::new(BotCreationKeyStore::at(&runtime.profile_dir));
            let starter = desktop_bot_starter(
                &runtime.profile_dir,
                Arc::clone(&keys),
                Arc::clone(&runtime.bot_store),
                runtime.app_service.clone(),
                runtime.sessions.clone(),
            );
            SharedBotStarter { keys, starter }
        })
        .clone()
}

/// A template's routine, off until the person turns it on (`addPausedRoutine`).
async fn add_paused_routine(profile_dir: PathBuf, bot_id: String, routine: BotPresetRoutine) -> Result<(), String> {
    let host = host_for_profile(&profile_dir).ok_or("Bot routines are still starting.")?;
    tokio::task::spawn_blocking(move || {
        host.routines()
            .create(BotRoutineCreateInput {
                bot_id,
                name: routine.name,
                schedule: routine.schedule,
                prompt: routine.prompt,
                timezone: None,
                source_proposal_id: None,
                wake_up: None,
                enabled: Some(false),
            })
            .map(drop)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn desktop_bot_starter(
    profile_dir: &Path,
    keys: Arc<BotCreationKeyStore>,
    bots: Arc<BotStore>,
    app_service: BotApplicationService,
    session: BotSessionService,
) -> BotStarter {
    let profile_dir = profile_dir.to_path_buf();
    let reserve = Arc::clone(&keys);
    create_bot_starter(BotStarterDeps {
        find_bot_by_creation_key: Arc::new(move |key| {
            let found = find(&keys, &bots, &key);
            Box::pin(async move { found })
        }),
        mint_bot_id: Arc::new(new_bot_id),
        reserve_creation: Arc::new(move |key, bot_id| {
            let reserved = reserve.set(&key, &bot_id);
            Box::pin(async move { reserved })
        }),
        create_bot: Arc::new(move |bot, access, bot_id, preset_id| {
            let source = if preset_id.is_some() { "template" } else { "onboarding" };
            let created = app_service
                .create_bot(CreateBotApplicationInput {
                    audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                    bot_id: Some(bot_id),
                    bot,
                    preset_id,
                    source: Some(source.to_owned()),
                    access,
                    // Templates and the first Bot say every Bot can search the web.
                    grant_full_web_search: true,
                })
                .map(|bot| BotStarterBot { id: bot.id, name: bot.name, instructions: bot.instructions })
                .map_err(|e| e.to_string());
            Box::pin(async move { created })
        }),
        add_paused_routine: Some(Arc::new(move |bot_id, routine| {
            Box::pin(add_paused_routine(profile_dir.clone(), bot_id, routine))
        })),
        session,
        on_intro_error: Some(Arc::new(|bot_id, error| {
            eprintln!("[bots] Bot {bot_id} could not introduce itself: {error}");
        })),
        on_routine_error: Some(Arc::new(|bot_id, error| {
            eprintln!("[bots] Bot {bot_id}'s template routine could not be added: {error}");
        })),
    })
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
