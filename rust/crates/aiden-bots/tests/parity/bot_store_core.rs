//! port-of: main/services/bot-store-core.test.ts

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::types::{
    BotAvatarAppearance, BotChatActivity, BotChatActivityLevel, BotChatActivityWording, BotCreateInput,
    BotInterruptions, BotQuietHours, BotRoutineThinkingLevel, BotUpdateInput, DEFAULT_BOT_AVATAR, avatar,
    default_bot_interruptions, resolve_bot_chat_activity, resolve_bot_interruptions,
};
use aiden_bots::{BotStore, BotStoreError, BotStoreOptions};
use aiden_json::{Value, json, parse, to_string, to_value};
use tempfile::TempDir;

fn store_at(root: &Path, now: Option<i64>) -> BotStore {
    let root = root.to_path_buf();
    let mut options = BotStoreOptions::new(move || root.clone());
    if let Some(now) = now {
        options = options.with_now(move || now);
    }
    BotStore::new(options)
}

fn fixture() -> (TempDir, BotStore) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let timestamp = Arc::new(AtomicI64::new(100));
    let store = BotStore::new(
        BotStoreOptions::new(move || root.clone()).with_now(move || timestamp.fetch_add(1, Ordering::SeqCst) + 1),
    );
    (dir, store)
}

fn read_bots(root: &Path) -> Value {
    parse(&fs::read_to_string(root.join("bots.json")).unwrap()).unwrap()
}

fn write_bots(root: &Path, value: &Value) {
    fs::write(root.join("bots.json"), to_string(value)).unwrap();
}

fn error_text<T: std::fmt::Debug>(result: Result<T, BotStoreError>) -> String {
    result.unwrap_err().to_string()
}

/// ts: bot store persists create and edit, and delete erases the record
#[test]
fn bot_store_persists_create_and_edit_and_delete_erases_the_record() {
    let (dir, store) = fixture();
    let root = dir.path();
    let created = store
        .create(&BotCreateInput {
            name: "  Reviewer  ".into(),
            description: Some("Checks changes".into()),
            instructions: "Review carefully.".into(),
            avatar: avatar("hex", "sun"),
        })
        .unwrap();
    assert_eq!(created.name, "Reviewer");
    assert_eq!(store.list().unwrap().iter().map(|bot| bot.id.clone()).collect::<Vec<_>>(), vec![created.id.clone()]);
    let updated = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: created.revision.clone(),
            name: "Reviewer".into(),
            description: Some("Finds regressions".into()),
            instructions: "Review carefully and cite evidence.".into(),
            avatar: avatar("orb", "sky"),
            ..BotUpdateInput::new(&created.id, &created.revision, "", "", DEFAULT_BOT_AVATAR)
        })
        .unwrap();
    assert_eq!(updated.avatar, avatar("orb", "sky"));
    assert_eq!(updated.created_at, created.created_at);
    let disk = read_bots(root);
    assert_eq!(disk.get("version").and_then(Value::as_i64), Some(1));
    assert_eq!(disk.get("bots").and_then(Value::as_array).map(Vec::len), Some(1));

    let shaped =
        store.create(&BotCreateInput::new("Shaped", "Keep a full appearance.").avatar(avatar("orb", "aqua"))).unwrap();
    assert_eq!(store.delete(&shaped.id).unwrap(), true);
    assert_eq!(store.get(&shaped.id).unwrap(), None);
    assert_eq!(store.delete(&shaped.id).unwrap(), false);
    assert_eq!(store.list().unwrap().iter().map(|b| b.id.clone()).collect::<Vec<_>>(), vec![created.id.clone()]);
    let after = read_bots(root);
    let ids: Vec<&str> = after
        .get("bots")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|bot| bot.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(ids, vec![created.id.as_str()]);
}

/// ts: legacy archived records are hidden and reported for erase until deleted
#[test]
fn legacy_archived_records_are_hidden_and_reported_for_erase_until_deleted() {
    let (dir, store) = fixture();
    let root = dir.path();
    let live = store.create(&BotCreateInput::new("Live", "Stay.").avatar(avatar("orb", "sky"))).unwrap();
    let mut disk = read_bots(root);
    disk.as_object_mut().unwrap().get_mut("bots").unwrap().as_array_mut().unwrap().push(json!({
        "id": "bot:archived-legacy",
        "name": "Archived",
        "instructions": "Archived by an older release.",
        "avatar": "orbit",
        "createdAt": 1,
        "updatedAt": 2,
        "archivedAt": 3
    }));
    write_bots(root, &disk);
    let reopened = store_at(root, None);
    assert_eq!(reopened.list().unwrap().iter().map(|b| b.id.clone()).collect::<Vec<_>>(), vec![live.id.clone()]);
    assert_eq!(reopened.get("bot:archived-legacy").unwrap(), None);
    let listed = reopened.list().unwrap();
    let first_value = to_value(&listed[0]).unwrap();
    assert_eq!(first_value.as_object().unwrap().contains_key("archivedAt"), false);
    assert_eq!(reopened.legacy_archived_ids().unwrap(), vec!["bot:archived-legacy"]);
    let mut stored = reopened.stored_ids().unwrap();
    stored.sort();
    let mut expected = vec![live.id.clone(), "bot:archived-legacy".to_owned()];
    expected.sort();
    assert_eq!(stored, expected);
    assert_eq!(reopened.delete("bot:archived-legacy").unwrap(), true);
    assert!(reopened.legacy_archived_ids().unwrap().is_empty());
    assert_eq!(reopened.stored_ids().unwrap(), vec![live.id]);
}

/// ts: bot identity revisions cannot repeat when the wall clock is unchanged
#[test]
fn bot_identity_revisions_cannot_repeat_when_the_wall_clock_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_at(dir.path(), Some(100));
    let created = store
        .create(&BotCreateInput::new("ABA guard", "Never reuse an identity revision.").avatar(avatar("wisp", "lilac")))
        .unwrap();
    let edited = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: created.revision.clone(),
            name: "Changed and restored".into(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    let reverted = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: edited.revision.clone(),
            name: created.name.clone(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    assert_eq!(reverted.name, created.name);
    assert_ne!(reverted.revision, created.revision);
    let stale = store.update(&BotUpdateInput {
        id: created.id.clone(),
        expected_revision: created.revision.clone(),
        name: "Stale write".into(),
        description: None,
        instructions: created.instructions.clone(),
        avatar: created.avatar,
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    });
    assert!(error_text(stale).contains("changed on another surface"));
}

/// ts: main-owned creation can commit one pre-minted bounded identity exactly once
#[test]
fn main_owned_creation_can_commit_one_pre_minted_bounded_identity_exactly_once() {
    let (dir, store) = fixture();
    let input = BotCreateInput::new("Managed helper", "Use the main-owned lifecycle.").avatar(avatar("wisp", "lilac"));
    let created = store.create_with_id("bot:managed-1", &input).unwrap();
    assert_eq!(created.id, "bot:managed-1");
    assert_eq!(store.get("bot:managed-1").unwrap().unwrap().name, "Managed helper");
    let again = store.create_with_id("bot:managed-1", &input);
    assert!(error_text(again).contains("already exists"));
    let long_id = "x".repeat(161);
    for id in ["", "../escape", "bot/escape", "\u{212b}", long_id.as_str()] {
        let outcome = store.create_with_id(id, &input);
        assert!(error_text(outcome).contains("Invalid bot id"));
    }
    assert_eq!(store.list().unwrap().len(), 1);
    let _ = dir;
}

/// ts: bot identity text uses Unicode-scalar bounds and rejects unpaired UTF-16
#[test]
fn bot_identity_text_uses_unicode_scalar_bounds_and_rejects_unpaired_utf16() {
    let (_dir, store) = fixture();
    let name = format!("{}😀", "n".repeat(79));
    let created = store
        .create_with_id(
            "bot:unicode",
            &BotCreateInput::new(&name, "Remain well formed.").avatar(avatar("wisp", "lilac")),
        )
        .unwrap();
    assert_eq!(created.name.chars().count(), 80);
    let too_long = store.create_with_id(
        "bot:too-long",
        &BotCreateInput::new(format!("{}😀", "n".repeat(80)), "Remain bounded.").avatar(avatar("wisp", "lilac")),
    );
    assert!(error_text(too_long).contains("name"));
    let surrogate = parse(
        r#"{"name":"private-\ud800-tail","instructions":"Remain well formed.","avatar":{"version":1,"shape":"wisp","color":"lilac"}}"#,
    )
    .unwrap();
    let outcome = store.create_value_with_id("bot:surrogate", &surrogate);
    assert!(error_text(outcome).contains("name"));
}

/// ts: a stored avatar that is not a current recipe reads as the default and is rewritten on edit
#[test]
fn a_stored_avatar_that_is_not_a_current_recipe_reads_as_the_default_and_is_rewritten_on_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_bots(
        root,
        &json!({
            "version": 1,
            "bots": [
                { "id": "bot:old-id", "name": "Old id", "instructions": "x", "avatar": "spark", "avatarAppearance": { "version": 1, "shape": "hex", "color": "sun" }, "createdAt": 1, "updatedAt": 3 },
                { "id": "bot:old-axes", "name": "Old axes", "instructions": "x", "avatar": { "version": 1, "shape": "orb", "color": "sky", "eyes": "dots", "detail": "none" }, "createdAt": 1, "updatedAt": 2 },
                { "id": "bot:current", "name": "Current", "instructions": "x", "avatar": { "version": 1, "shape": "peak", "color": "plum" }, "createdAt": 1, "updatedAt": 1 }
            ]
        }),
    );
    let store = store_at(root, Some(50));
    let bots = store.list().unwrap();
    assert_eq!(
        bots.iter().map(|bot| (bot.id.clone(), bot.avatar)).collect::<Vec<_>>(),
        vec![
            ("bot:old-id".to_owned(), DEFAULT_BOT_AVATAR),
            ("bot:old-axes".to_owned(), DEFAULT_BOT_AVATAR),
            ("bot:current".to_owned(), avatar("peak", "plum")),
        ]
    );
    let old = bots[0].clone();
    let edited = store
        .update(&BotUpdateInput {
            id: old.id.clone(),
            expected_revision: old.revision.clone(),
            name: old.name.clone(),
            description: None,
            instructions: old.instructions.clone(),
            avatar: avatar("drop", "rose"),
            ..BotUpdateInput::new(&old.id, &old.revision, "", "", DEFAULT_BOT_AVATAR)
        })
        .unwrap();
    assert_eq!(edited.avatar, avatar("drop", "rose"));
    let disk = read_bots(root);
    let written = disk
        .get("bots")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|bot| bot.get("id").and_then(Value::as_str) == Some(old.id.as_str()))
        .unwrap();
    let expected_avatar = to_value(&avatar("drop", "rose")).unwrap();
    assert_eq!(written.get("avatar"), Some(&expected_avatar));
    assert_eq!(written.as_object().unwrap().contains_key("avatarAppearance"), false);
    assert!(!root.join("bot-avatar-appearances.json").exists());
}

/// ts: a legacy record with an opening greeting loads, and the next save drops the greeting
#[test]
fn a_legacy_record_with_an_opening_greeting_loads_and_the_next_save_drops_the_greeting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_bots(
        root,
        &json!({
            "version": 1,
            "bots": [
                { "id": "bot:greeter", "name": "Greeter", "instructions": "x", "openingGreeting": "Hi! What should we plan?", "avatar": { "version": 1, "shape": "orb", "color": "sky" }, "createdAt": 1, "updatedAt": 2 },
                { "id": "bot:long", "name": "Long", "instructions": "x", "openingGreeting": ("h".repeat(3000)), "avatar": { "version": 1, "shape": "orb", "color": "sky" }, "createdAt": 1, "updatedAt": 1 }
            ]
        }),
    );
    let store = store_at(root, Some(50));
    let bots = store.list().unwrap();
    assert_eq!(bots.iter().map(|bot| bot.id.clone()).collect::<Vec<_>>(), vec!["bot:greeter", "bot:long"]);
    for bot in &bots {
        let value = to_value(bot).unwrap();
        assert_eq!(value.as_object().unwrap().contains_key("openingGreeting"), false);
    }
    let greeter = bots[0].clone();
    store
        .update(&BotUpdateInput {
            id: greeter.id.clone(),
            expected_revision: greeter.revision.clone(),
            name: greeter.name.clone(),
            description: None,
            instructions: "Plan meals.".into(),
            avatar: greeter.avatar,
            ..BotUpdateInput::new(&greeter.id, &greeter.revision, "", "", DEFAULT_BOT_AVATAR)
        })
        .unwrap();
    let disk = read_bots(root);
    let saved = disk
        .get("bots")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|bot| bot.get("id").and_then(Value::as_str) == Some("bot:greeter"))
        .unwrap();
    assert_eq!(saved.as_object().unwrap().contains_key("openingGreeting"), false);
}

/// ts: bot store rejects unsupported document versions and enforces bounded required fields
#[test]
fn bot_store_rejects_unsupported_document_versions_and_enforces_bounded_required_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let original = r#"{"version":99,"bots":[{"id":"unsafe","name":"","instructions":"x"}]}"#;
    fs::write(root.join("bots.json"), original).unwrap();
    let store = store_at(root, None);
    assert!(error_text(store.list()).contains("unsupported version"));
    assert_eq!(fs::read_to_string(root.join("bots.json")).unwrap(), original);

    let clean = tempfile::tempdir().unwrap();
    let clean_store = store_at(clean.path(), None);
    let empty_name = clean_store.create(&BotCreateInput {
        name: String::new(),
        description: None,
        instructions: "x".into(),
        avatar: avatar("wisp", "lilac"),
    });
    assert!(error_text(empty_name).contains("name"));
    let long_instructions = clean_store.create(&BotCreateInput {
        name: "x".into(),
        description: None,
        instructions: "x".repeat(32_001),
        avatar: avatar("wisp", "lilac"),
    });
    assert!(error_text(long_instructions).contains("instructions"));
    let invalid_avatar = parse(
        r#"{"name":"x","instructions":"x","avatar":{"version":1,"shape":"orb","color":"custom","eyes":"dots","detail":"none"}}"#,
    )
    .unwrap();
    let outcome = clean_store.create_value(&invalid_avatar);
    assert!(error_text(outcome).contains("avatar"));
}

/// ts: a Bot's chat activity is saved with a new revision, and identity edits that leave it out keep it
#[test]
fn a_bots_chat_activity_is_saved_with_a_new_revision_and_identity_edits_keep_it() {
    let (dir, store) = fixture();
    let root = dir.path();
    let created = store.create(&BotCreateInput::new("Planner", "Plan dinners.").avatar(avatar("hex", "sun"))).unwrap();
    assert_eq!(created.chat_activity, None);
    let chosen = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: created.revision.clone(),
            name: created.name.clone(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: Some(BotChatActivity {
                level: BotChatActivityLevel::Summary,
                wording: BotChatActivityWording::Thinking,
            }),
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    assert_eq!(
        chosen.chat_activity,
        Some(BotChatActivity { level: BotChatActivityLevel::Summary, wording: BotChatActivityWording::Thinking })
    );
    assert_ne!(chosen.revision, created.revision);
    let reopened = store_at(root, Some(500)).get(&created.id).unwrap().unwrap();
    assert_eq!(reopened.revision, chosen.revision);
    let renamed = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: chosen.revision.clone(),
            name: "Meal planner".into(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: None,
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    assert_eq!(renamed.name, "Meal planner");
    assert_eq!(renamed.chat_activity, chosen.chat_activity);
    let mut input_value = to_value(&BotUpdateInput {
        id: created.id.clone(),
        expected_revision: renamed.revision.clone(),
        name: renamed.name.clone(),
        description: None,
        instructions: renamed.instructions.clone(),
        avatar: renamed.avatar,
        ..BotUpdateInput::new(&created.id, &renamed.revision, "", "", DEFAULT_BOT_AVATAR)
    })
    .unwrap();
    input_value.as_object_mut().unwrap().insert("chatActivity", json!({"level": "verbose", "wording": "follows"}));
    let bad = store.update_value(&input_value);
    assert!(error_text(bad).contains("chat activity"));
}

/// ts: a stored chat activity that isn't a current choice reads as absent and keeps the Bot
#[test]
fn a_stored_chat_activity_that_is_not_a_current_choice_reads_as_absent_and_keeps_the_bot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bot = |id: &str, chat_activity: Value| {
        json!({
            "id": id,
            "name": id,
            "instructions": "x",
            "avatar": { "version": 1, "shape": "orb", "color": "sky" },
            "createdAt": 1,
            "updatedAt": 1,
            "chatActivity": chat_activity
        })
    };
    write_bots(
        root,
        &json!({
            "version": 1,
            "bots": [
                bot("bot:newer", json!({"level": "verbose", "wording": "follows"})),
                bot("bot:extra", json!({"level": "summary", "wording": "follows", "sound": true})),
                bot("bot:good", json!({"level": "detailed", "wording": "follows"}))
            ]
        }),
    );
    let store = store_at(root, Some(50));
    let bots = store.list().unwrap();
    assert_eq!(bots.len(), 3);
    let by_id: std::collections::HashMap<_, _> = bots.iter().map(|bot| (bot.id.clone(), bot.chat_activity)).collect();
    assert_eq!(by_id.get("bot:newer"), Some(&None));
    assert_eq!(by_id.get("bot:extra"), Some(&None));
    assert_eq!(
        by_id.get("bot:good"),
        Some(&Some(BotChatActivity {
            level: BotChatActivityLevel::Detailed,
            wording: BotChatActivityWording::Follows
        }))
    );
    assert_eq!(
        resolve_bot_chat_activity(None),
        BotChatActivity { level: BotChatActivityLevel::Quiet, wording: BotChatActivityWording::Follows }
    );
}

/// ts: a Bot's interruption setting round-trips, keeps its place after chat activity, and absent reads as the defaults
#[test]
fn a_bots_interruption_setting_round_trips_keeps_its_place_after_chat_activity_and_absent_reads_as_defaults() {
    let (dir, store) = fixture();
    let root = dir.path();
    let created = store.create(&BotCreateInput::new("Planner", "Plan dinners.").avatar(avatar("hex", "sun"))).unwrap();
    assert_eq!(created.interruptions, None);
    assert_eq!(resolve_bot_interruptions(None), default_bot_interruptions());
    let quiet = BotInterruptions {
        quiet_hours: BotQuietHours { enabled: false, start: "21:00".into(), end: "08:00".into() },
        daily_limit: 3,
    };
    let saved = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: created.revision.clone(),
            name: created.name.clone(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: None,
            interruptions: Some(quiet.clone()),
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    assert_eq!(saved.interruptions, Some(quiet.clone()));
    let with_activity = store
        .update(&BotUpdateInput {
            id: created.id.clone(),
            expected_revision: saved.revision.clone(),
            name: created.name.clone(),
            description: None,
            instructions: created.instructions.clone(),
            avatar: created.avatar,
            chat_activity: Some(BotChatActivity {
                level: BotChatActivityLevel::Summary,
                wording: BotChatActivityWording::Thinking,
            }),
            interruptions: None,
            self_wake_ups: None,
            accepts_bot_messages: None,
            messages_other_bots: None,
            thinking_level: None,
        })
        .unwrap();
    assert_eq!(with_activity.interruptions, Some(quiet.clone()));
    let reopened = store_at(root, Some(500)).get(&created.id).unwrap().unwrap();
    assert_eq!(reopened.revision, with_activity.revision);
    let bad = store.update(&BotUpdateInput {
        id: created.id.clone(),
        expected_revision: with_activity.revision.clone(),
        name: created.name.clone(),
        description: None,
        instructions: created.instructions.clone(),
        avatar: created.avatar,
        chat_activity: None,
        interruptions: Some(BotInterruptions { daily_limit: 99, ..quiet }),
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    });
    assert!(error_text(bad).contains("interruption"));
}

/// ts: a Bot's own-wake-ups switch is on by default, stays off once turned off, and an edit that leaves it out keeps it
#[test]
fn a_bots_own_wake_ups_switch_is_on_by_default_stays_off_and_is_kept_when_left_out() {
    let (dir, store) = fixture();
    let root = dir.path();
    let created = store.create(&BotCreateInput::new("Planner", "Plan dinners.").avatar(avatar("hex", "sun"))).unwrap();
    assert_ne!(created.self_wake_ups, Some(false));
    let base =
        BotUpdateInput::new(&created.id, &created.revision, &created.name, &created.instructions, created.avatar);
    let original = store.wake_up_generation(&created.id).unwrap();
    assert_eq!(original.as_deref(), Some(""));
    let off = store.update(&BotUpdateInput { self_wake_ups: Some(false), ..base.clone() }).unwrap();
    assert_eq!(off.self_wake_ups, Some(false));
    let renamed = store
        .update(&BotUpdateInput {
            expected_revision: off.revision.clone(),
            name: "Dinner planner".into(),
            ..base.clone()
        })
        .unwrap();
    assert_eq!(renamed.self_wake_ups, Some(false));
    let reopened = store_at(root, Some(900)).get(&created.id).unwrap().unwrap();
    assert_eq!(reopened.self_wake_ups, Some(false));
    assert_eq!(store_at(root, None).wake_up_generation(&created.id).unwrap(), None);
    assert_eq!(reopened.revision, renamed.revision);
    let on = store
        .update(&BotUpdateInput {
            expected_revision: renamed.revision.clone(),
            self_wake_ups: Some(true),
            ..base.clone()
        })
        .unwrap();
    assert_ne!(on.self_wake_ups, Some(false));
    let new_permission = store_at(root, None).wake_up_generation(&created.id).unwrap();
    assert!(new_permission.as_deref().is_some_and(|value| !value.is_empty()));
    assert_ne!(new_permission, original);
    let saved = store
        .update(&BotUpdateInput { expected_revision: on.revision.clone(), name: "New planner".into(), ..base })
        .unwrap();
    assert_eq!(store.wake_up_generation(&saved.id).unwrap(), new_permission);
    assert_ne!(on.revision, renamed.revision);
}

/// ts: messaging switches store only off and survive unrelated edits
#[test]
fn messaging_switches_store_only_off_and_survive_unrelated_edits() {
    let (dir, store) = fixture();
    let root = dir.path();
    let bot = store.create(&BotCreateInput::new("Ada", "help").avatar(DEFAULT_BOT_AVATAR)).unwrap();
    let base = BotUpdateInput::new(&bot.id, &bot.revision, &bot.name, &bot.instructions, bot.avatar);
    let off = store
        .update(&BotUpdateInput { accepts_bot_messages: Some(false), messages_other_bots: Some(false), ..base.clone() })
        .unwrap();
    let renamed = store
        .update(&BotUpdateInput { expected_revision: off.revision.clone(), name: "New Ada".into(), ..base.clone() })
        .unwrap();
    assert_eq!(renamed.accepts_bot_messages, Some(false));
    assert_eq!(renamed.messages_other_bots, Some(false));
    let on = store
        .update(&BotUpdateInput {
            expected_revision: renamed.revision.clone(),
            accepts_bot_messages: Some(true),
            messages_other_bots: Some(true),
            ..base
        })
        .unwrap();
    let on_value = to_value(&on).unwrap();
    assert_eq!(on_value.as_object().unwrap().contains_key("acceptsBotMessages"), false);
    assert_eq!(on_value.as_object().unwrap().contains_key("messagesOtherBots"), false);
    let stored = store_at(root, None).get(&bot.id).unwrap().unwrap();
    assert_eq!(stored.revision, on.revision);
}

/// ts: a Bot's thinking level is stored only when not off, survives unrelated edits and reloads, and an unknown stored level reads as off
#[test]
fn a_bots_thinking_level_is_stored_only_when_not_off_and_unknown_reads_as_off() {
    let (dir, store) = fixture();
    let root = dir.path();
    let created = store.create(&BotCreateInput::new("Thinker", "Think.").avatar(DEFAULT_BOT_AVATAR)).unwrap();
    assert_eq!(created.thinking_level, None);
    let base =
        BotUpdateInput::new(&created.id, &created.revision, &created.name, &created.instructions, created.avatar);
    let high =
        store.update(&BotUpdateInput { thinking_level: Some(BotRoutineThinkingLevel::High), ..base.clone() }).unwrap();
    assert_eq!(high.thinking_level, Some(BotRoutineThinkingLevel::High));
    assert_ne!(high.revision, created.revision);
    let renamed = store
        .update(&BotUpdateInput {
            expected_revision: high.revision.clone(),
            name: "Deep thinker".into(),
            self_wake_ups: Some(false),
            messages_other_bots: Some(false),
            ..base.clone()
        })
        .unwrap();
    assert_eq!(renamed.thinking_level, Some(BotRoutineThinkingLevel::High));
    let reopened = store_at(root, None).get(&created.id).unwrap().unwrap();
    assert_eq!(reopened.thinking_level, Some(BotRoutineThinkingLevel::High));
    assert_eq!(reopened.revision, renamed.revision);
    let off = store
        .update(&BotUpdateInput {
            expected_revision: renamed.revision.clone(),
            thinking_level: Some(BotRoutineThinkingLevel::Off),
            ..base.clone()
        })
        .unwrap();
    let off_value = to_value(&off).unwrap();
    assert_eq!(off_value.as_object().unwrap().contains_key("thinkingLevel"), false);
    assert_eq!(store_at(root, None).get(&created.id).unwrap().unwrap().revision, off.revision);

    let mut input_value = to_value(&BotUpdateInput { expected_revision: off.revision.clone(), ..base }).unwrap();
    input_value.as_object_mut().unwrap().insert("thinkingLevel", json!("High"));
    let bad = store.update_value(&input_value);
    assert!(error_text(bad).contains("thinking level"));
    assert_eq!(store.get(&created.id).unwrap().unwrap().revision, off.revision);
    let mut stored = read_bots(root);
    stored.as_object_mut().unwrap().get_mut("bots").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("thinkingLevel", json!("ultra"));
    write_bots(root, &stored);
    let unknown = store_at(root, None).get(&created.id).unwrap().unwrap();
    assert_eq!(unknown.thinking_level, None);
}

#[allow(dead_code)]
fn _avatar_is_copy(avatar_value: BotAvatarAppearance) -> BotAvatarAppearance {
    avatar_value
}
