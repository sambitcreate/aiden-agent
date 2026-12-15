//! port-of: renderer/shared/bot-presets.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use aiden_shared::bots::bot_types::{BOT_LIMITS, BotCreateInput, BotDefinition, is_bot_avatar_appearance};
use aiden_shared::bots::connections::connection_suggestion_for;
use aiden_shared::bots::presets::{
    BOT_PRESETS, BotPresetStore, bot_preset_avatar, bot_preset_create_input, bot_preset_idempotency_key,
    create_bot_preset_creator, get_bot_preset,
};

struct MemoryStore {
    by_key: Mutex<HashMap<String, BotDefinition>>,
    creates: Mutex<Vec<(BotCreateInput, String)>>,
}

impl MemoryStore {
    fn new() -> Arc<Self> {
        Arc::new(Self { by_key: Mutex::new(HashMap::new()), creates: Mutex::new(Vec::new()) })
    }

    fn creates(&self) -> Vec<(BotCreateInput, String)> {
        self.creates.lock().unwrap().clone()
    }
}

impl BotPresetStore for MemoryStore {
    fn find_bot_by_creation_key(&self, key: &str) -> Option<BotDefinition> {
        self.by_key.lock().unwrap().get(key).cloned()
    }

    fn create_bot(&self, input: BotCreateInput, creation_key: &str) -> Result<BotDefinition, String> {
        let mut creates = self.creates.lock().unwrap();
        creates.push((input.clone(), creation_key.to_owned()));
        let bot = BotDefinition {
            id: format!("bot-{}", creates.len()),
            revision: "1".into(),
            name: input.name.clone(),
            description: input.description.clone(),
            instructions: input.instructions.clone(),
            avatar: input.avatar,
            created_at: 1,
            updated_at: 1,
        };
        drop(creates);
        self.by_key.lock().unwrap().insert(creation_key.to_owned(), bot.clone());
        Ok(bot)
    }
}

struct FlakyStore {
    attempts: AtomicUsize,
}

impl BotPresetStore for FlakyStore {
    fn find_bot_by_creation_key(&self, _key: &str) -> Option<BotDefinition> {
        None
    }

    fn create_bot(&self, input: BotCreateInput, _creation_key: &str) -> Result<BotDefinition, String> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt == 1 {
            return Err("disk full".into());
        }
        Ok(BotDefinition {
            id: "bot-1".into(),
            revision: "1".into(),
            name: input.name.clone(),
            description: input.description.clone(),
            instructions: input.instructions.clone(),
            avatar: input.avatar,
            created_at: 1,
            updated_at: 1,
        })
    }
}

/// ts: the four starter Bots are available by id
#[test]
fn the_four_starter_bots_are_available_by_id() {
    let names: Vec<&str> = BOT_PRESETS.iter().map(|preset| preset.name).collect();
    assert_eq!(names, ["Chief of Staff", "Meal Planner", "Inbox Helper", "Researcher"]);
    for preset in BOT_PRESETS {
        let found = get_bot_preset(preset.id).expect("preset by id");
        assert_eq!(found, preset);
    }
    assert_eq!(get_bot_preset("nope"), None);
    assert_eq!(get_bot_preset("__proto__"), None);
}

/// ts: every preset creates a valid Bot whose suggested connections can be set up
#[test]
fn every_preset_creates_a_valid_bot_whose_suggested_connections_can_be_set_up() {
    for preset in BOT_PRESETS {
        let input = bot_preset_create_input(preset);
        assert!(is_bot_avatar_appearance(&input.avatar), "{} avatar", preset.id);
        assert_eq!(input.name, preset.name);
        assert_eq!(input.description.as_deref(), Some(preset.subtitle));
        assert!(input.name.chars().count() <= BOT_LIMITS.name_chars);
        assert!(input.description.as_deref().unwrap_or("").chars().count() <= BOT_LIMITS.description_chars);
        assert!(!input.instructions.trim().is_empty());
        assert!(input.instructions.chars().count() <= 1_200, "{} instructions stay short", preset.id);
        assert!(!preset.suggested_connections.is_empty());
        for plugin_id in preset.suggested_connections {
            assert!(connection_suggestion_for(plugin_id).is_some(), "{} suggests {plugin_id}", preset.id);
        }
    }
}

/// ts: starter characters are distinct so the carousel never shows twins
#[test]
fn starter_characters_are_distinct_so_the_carousel_never_shows_twins() {
    let looks: Vec<String> = BOT_PRESETS
        .iter()
        .map(|preset| {
            let avatar = bot_preset_avatar(preset);
            format!("{}/{}", avatar.shape.as_str(), avatar.color.as_str())
        })
        .collect();
    let unique: HashSet<&str> = looks.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), looks.len());
}

/// ts: preset copy avoids internal jargon
#[test]
fn preset_copy_avoids_internal_jargon() {
    for preset in BOT_PRESETS {
        let copy = [
            preset.name,
            preset.subtitle,
            preset.instructions,
            preset.suggested_routine.as_ref().map_or("", |routine| routine.name),
        ]
        .join(" ")
        .to_lowercase();
        let tokens: Vec<&str> =
            copy.split(|ch: char| !ch.is_alphanumeric()).filter(|token| !token.is_empty()).collect();
        for jargon in ["pi", "provider", "workspace", "capability", "canonical", "mcp"] {
            assert!(!tokens.contains(&jargon), "{} contains {jargon}", preset.id);
        }
    }
}

/// ts: Start Chat twice gives one Bot, and only the first call counts as created
#[test]
fn start_chat_twice_gives_one_bot_and_only_the_first_call_counts_as_created() {
    let store = MemoryStore::new();
    let creator = create_bot_preset_creator(store.clone());
    let first = creator.create("meal-planner", None).unwrap();
    let second = creator.create("meal-planner", None).unwrap();
    assert!(first.created);
    assert!(!second.created);
    assert_eq!(second.bot.id, first.bot.id);
    let creates = store.creates();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].1, "preset:meal-planner");
    assert_eq!(bot_preset_idempotency_key("meal-planner"), "preset:meal-planner");
}

/// ts: concurrent Start Chat taps create one Bot
#[test]
fn concurrent_start_chat_taps_create_one_bot() {
    let store = MemoryStore::new();
    let creator = Arc::new(create_bot_preset_creator(store.clone()));
    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let creator = Arc::clone(&creator);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            creator.create("researcher", None).unwrap()
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|handle| handle.join().unwrap()).collect();
    let creates = store.creates();
    assert_eq!(creates.len(), 1);
    let ids: HashSet<&str> = results.iter().map(|result| result.bot.id.as_str()).collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(results.iter().filter(|result| result.created).count(), 1);
}

/// ts: different presets create different Bots
#[test]
fn different_presets_create_different_bots() {
    let store = MemoryStore::new();
    let creator = Arc::new(create_bot_preset_creator(store.clone()));
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for preset in ["researcher", "inbox-helper"] {
        let creator = Arc::clone(&creator);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            creator.create(preset, None).unwrap()
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    let mut keys: Vec<String> = store.creates().into_iter().map(|(_, key)| key).collect();
    keys.sort();
    assert_eq!(keys, ["preset:inbox-helper", "preset:researcher"]);
}

/// ts: an unknown preset is refused without touching the store
#[test]
fn an_unknown_preset_is_refused_without_touching_the_store() {
    let store = MemoryStore::new();
    let creator = create_bot_preset_creator(store.clone());
    let error = creator.create("nope", None).unwrap_err();
    assert!(error.contains("isn't available"), "{error}");
    assert_eq!(store.creates().len(), 0);
}

/// ts: a failed create can be retried
#[test]
fn a_failed_create_can_be_retried() {
    let store = Arc::new(FlakyStore { attempts: AtomicUsize::new(0) });
    let creator = create_bot_preset_creator(store.clone());
    let error = creator.create("researcher", None).unwrap_err();
    assert!(error.contains("disk full"), "{error}");
    assert!(creator.create("researcher", None).unwrap().created);
}
