//! port-of: main/services/telegram/telegram-bot-binding-store.test.ts

use std::fs;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_telegram::binding_store::{
    TelegramBotBindingAuthorityPair, TelegramBotBindingInput, TelegramBotBindingRollbackAuthority,
    TelegramBotBindingStore, TelegramBotBindingStoreOptions, TelegramBotBindingStorePort,
    TelegramBotBindingTransitionHooks, telegram_bot_binding_store_unavailable_message,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tempfile::TempDir;

fn make_store(root: &TempDir) -> TelegramBotBindingStore {
    let ts = Arc::new(AtomicI64::new(100));
    let mut opts = TelegramBotBindingStoreOptions::new(root.path().to_path_buf());
    opts.now = Some(Arc::new(move || ts.fetch_add(1, Ordering::SeqCst) + 1));
    TelegramBotBindingStore::new(opts)
}

fn input(
    bot_id: &str,
    profile: &str,
    chat_id: i64,
    thread_id: Option<i64>,
    owner_user_id: i64,
    workspace_id: &str,
) -> TelegramBotBindingInput {
    TelegramBotBindingInput {
        bot_id: bot_id.to_owned(),
        profile: profile.to_owned(),
        chat_id,
        thread_id,
        owner_user_id,
        workspace_id: workspace_id.to_owned(),
        backing_workspace_id: format!("bot-home-{bot_id}"),
    }
}

#[derive(Default)]
struct MemoryAuthority {
    value: Mutex<Option<String>>,
}

impl MemoryAuthority {
    fn clear(&self) {
        *self.value.lock().unwrap() = None;
    }
}

#[async_trait]
impl TelegramBotBindingRollbackAuthority for MemoryAuthority {
    async fn load(&self) -> Result<Option<String>, String> {
        Ok(self.value.lock().unwrap().clone())
    }

    async fn store(&self, value: &str, expected: Option<&str>) -> Result<(), String> {
        let mut guard = self.value.lock().unwrap();
        if guard.as_deref() != expected {
            return Err("authority changed".to_owned());
        }
        *guard = Some(value.to_owned());
        Ok(())
    }
}

/// ts: same owner can bind separate Telegram profiles without backing-chat collisions
#[tokio::test]
async fn same_owner_can_bind_separate_profiles_without_backing_chat_collisions() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    let work = store.bind(input("bot-work", "work", 42, None, 42, "work")).await.unwrap();
    let personal = store.bind(input("bot-personal", "personal", 42, None, 42, "work")).await.unwrap();
    assert_ne!(work.backing_chat_id, personal.backing_chat_id);
    assert_eq!(store.resolve("work", 42, None).await.unwrap().unwrap().bot_id, "bot-work");
    assert_eq!(store.resolve("personal", 42, None).await.unwrap().unwrap().bot_id, "bot-personal");
}

/// ts: an active DM target cannot be bound to two bots
#[tokio::test]
async fn active_dm_target_cannot_be_bound_to_two_bots() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    store.bind(input("first", "default", 7, None, 7, "work")).await.unwrap();
    let err = store.bind(input("second", "default", 7, None, 7, "work")).await.unwrap_err();
    assert!(err.contains("already bound"));
    assert_eq!(store.resolve_exact("default", 7, None).await.unwrap().unwrap().bot_id, "first");
}

/// ts: thread targets are exact and can coexist within one Telegram chat
#[tokio::test]
async fn thread_targets_are_exact_and_can_coexist_within_one_telegram_chat() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    store.bind(input("topic-one", "default", -9, Some(10), 7, "work")).await.unwrap();
    store.bind(input("topic-two", "default", -9, Some(11), 7, "work")).await.unwrap();
    let err = store.bind(input("topic-duplicate", "default", -9, Some(10), 7, "work")).await.unwrap_err();
    assert!(err.contains("already bound"));

    assert_eq!(store.resolve("default", -9, Some(10)).await.unwrap().unwrap().bot_id, "topic-one");
    assert_eq!(store.resolve("default", -9, Some(11)).await.unwrap().unwrap().bot_id, "topic-two");
    assert_eq!(store.resolve("default", -9, None).await.unwrap(), None);
}

/// ts: unbind is soft and rebinding preserves the generated backing chat id
#[tokio::test]
async fn unbind_is_soft_and_rebinding_preserves_backing_chat_id() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    let first = store.bind(input("rebindable", "default", 20, None, 20, "work")).await.unwrap();
    let detached = store.unbind("rebindable").await.unwrap();
    assert!(!detached.enabled);
    assert_eq!(store.get("rebindable", false).await.unwrap(), None);
    assert!(!store.get("rebindable", true).await.unwrap().unwrap().enabled);

    let rebound = store.bind(input("rebindable", "work", 21, None, 20, "work")).await.unwrap();
    assert_eq!(rebound.backing_chat_id, first.backing_chat_id);
    assert_eq!(store.resolve("work", 21, None).await.unwrap().unwrap().bot_id, "rebindable");
    let mut copy = store.get("rebindable", false).await.unwrap().unwrap();
    copy.enabled = false;
    assert!(store.get("rebindable", false).await.unwrap().unwrap().enabled);
    assert_eq!(store.list(true).await.unwrap().len(), 1);
}

/// ts: profile reset disables only that profile's active bot routes
#[tokio::test]
async fn profile_reset_disables_only_that_profiles_active_bot_routes() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    store.bind(input("work-bot", "work", 20, None, 20, "work")).await.unwrap();
    store.bind(input("personal-bot", "personal", 20, None, 20, "work")).await.unwrap();

    assert_eq!(store.unbind_profile("work").await.unwrap(), 1);
    assert_eq!(store.get("work-bot", false).await.unwrap(), None);
    assert!(store.get("personal-bot", false).await.unwrap().unwrap().enabled);
    assert_eq!(store.unbind_profile("work").await.unwrap(), 0);
}

/// ts: bindings survive a new store instance and keep exact projections
#[tokio::test]
async fn bindings_survive_new_store_instance_and_keep_exact_projections() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);
    let created = store.bind(input("persistent", "default", 99, None, 9, "work")).await.unwrap();

    let restarted = TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf()));
    let loaded = restarted.get("persistent", false).await.unwrap().unwrap();
    assert_eq!(loaded, created);

    let disk: Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("telegram-bot-bindings.json")).unwrap()).unwrap();
    assert_eq!(disk["version"], 3);
    assert_eq!(disk["generation"], 1);
    assert_eq!(disk["bindings"].as_array().unwrap().len(), 1);
}

/// ts: malformed or corrupt records fail closed and cannot be replaced by a binding write
#[tokio::test]
async fn malformed_or_corrupt_records_fail_closed_and_cannot_be_replaced() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("telegram-bot-bindings.json");
    let valid = json!({
        "botId": "valid",
        "profile": "default",
        "chatId": 1,
        "ownerUserId": 1,
        "workspaceId": "work",
        "backingWorkspaceId": "bot-home-valid",
        "backingChatId": "telegram-bot-11111111-1111-4111-8111-111111111111",
        "createdAt": 1,
        "updatedAt": 1,
        "enabled": true,
    });
    fs::write(
        &file,
        serde_json::to_string(&json!({
            "version": 2,
            "bindings": [
                valid,
                { "botId": "duplicate", "profile": "default", "chatId": 1, "ownerUserId": 1, "workspaceId": "work", "backingWorkspaceId": "bot-home-valid", "backingChatId": "telegram-bot-11111111-1111-4111-8111-111111111111", "createdAt": 1, "updatedAt": 0, "enabled": true },
                { "botId": "bad profile", "profile": "default", "chatId": 1, "ownerUserId": 1, "workspaceId": "work", "backingWorkspaceId": "bot-home-valid", "backingChatId": "telegram-bot-11111111-1111-4111-8111-111111111111", "createdAt": 1, "updatedAt": 5, "enabled": true },
                { "botId": "bad-thread", "profile": "default", "chatId": 1, "threadId": 0, "ownerUserId": 1, "workspaceId": "work", "backingWorkspaceId": "bot-home-valid", "backingChatId": "telegram-bot-11111111-1111-4111-8111-111111111111", "createdAt": 1, "updatedAt": 6, "enabled": true }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let expected = telegram_bot_binding_store_unavailable_message();
    let store = TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf()));
    assert_eq!(store.list(true).await.unwrap_err(), expected);
    assert_eq!(store.resolve("default", 1, None).await.unwrap_err(), expected);

    let corrupt = "{not-json";
    fs::write(&file, corrupt).unwrap();
    let corrupt_store = TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf()));
    assert!(corrupt_store.list(true).await.unwrap_err().contains("routing data is unavailable"));
    assert!(
        corrupt_store
            .bind(input("after-corruption", "default", 2, None, 2, "work"))
            .await
            .unwrap_err()
            .contains("routing data is unavailable")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), corrupt);
    let rescued: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("telegram-bot-bindings.json.invalid-"))
        .collect();
    assert!(rescued.is_empty());
}

/// ts: future binding state fails closed for reads and cannot be overwritten
#[tokio::test]
async fn future_binding_state_fails_closed_for_reads_and_cannot_be_overwritten() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("telegram-bot-bindings.json");
    let future = serde_json::to_string(&json!({
        "version": 99,
        "bindings": [{ "future": true }],
    }))
    .unwrap();
    fs::write(&file, &future).unwrap();

    let store = TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf()));
    assert!(store.list(true).await.unwrap_err().contains("routing data is unavailable"));
    assert!(store.resolve("default", 8, None).await.unwrap_err().contains("routing data is unavailable"));
    assert!(
        store
            .bind(input("must-not-overwrite", "default", 8, None, 8, "external"))
            .await
            .unwrap_err()
            .contains("routing data is unavailable")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), future);
}

/// ts: v1 enabled and disabled bindings durably migrate without changing backing chats
#[tokio::test]
async fn v1_enabled_and_disabled_bindings_durably_migrate_without_changing_backing_chats() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("telegram-bot-bindings.json");
    let enabled_chat = "telegram-bot-11111111-1111-4111-8111-111111111111";
    let disabled_chat = "telegram-bot-22222222-2222-4222-8222-222222222222";
    let second_chat = "telegram-bot-33333333-3333-4333-8333-333333333333";

    fs::write(
        &file,
        serde_json::to_string(&json!({
            "version": 1,
            "bindings": [
                { "botId": "disabled-v1", "profile": "default", "chatId": 71, "ownerUserId": 7, "workspaceId": "legacy-home-disabled", "backingChatId": disabled_chat, "createdAt": 1, "updatedAt": 2, "enabled": false },
                { "botId": "second-enabled-v1", "profile": "work", "chatId": 72, "ownerUserId": 7, "workspaceId": "legacy-home-second", "backingChatId": second_chat, "createdAt": 1, "updatedAt": 1, "enabled": true },
                { "botId": "enabled-v1", "profile": "default", "chatId": 71, "ownerUserId": 7, "workspaceId": "legacy-home-enabled", "backingChatId": enabled_chat, "createdAt": 1, "updatedAt": 3, "enabled": true },
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let store = TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf()));
    let migrated = store.list(true).await.unwrap();
    let ids: Vec<&str> = migrated.iter().map(|b| b.bot_id.as_str()).collect();
    assert_eq!(ids, vec!["enabled-v1", "disabled-v1", "second-enabled-v1"]);
    assert_eq!(migrated.iter().find(|b| b.bot_id == "enabled-v1").unwrap().backing_workspace_id, "legacy-home-enabled");
    assert_eq!(
        migrated.iter().find(|b| b.bot_id == "disabled-v1").unwrap().backing_workspace_id,
        "legacy-home-disabled"
    );
    assert_eq!(migrated.iter().find(|b| b.bot_id == "enabled-v1").unwrap().backing_chat_id, enabled_chat);
    assert!(!migrated.iter().find(|b| b.bot_id == "disabled-v1").unwrap().enabled);
    assert_eq!(store.resolve("default", 71, None).await.unwrap().unwrap().bot_id, "enabled-v1");
    assert_eq!(store.resolve("work", 72, None).await.unwrap().unwrap().bot_id, "second-enabled-v1");

    let disk: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(disk["version"], 3);
    assert_eq!(disk["generation"], 0);
    assert_eq!(disk["bindings"].as_array().unwrap().len(), 3);
    assert!(disk["bindings"].as_array().unwrap().iter().all(|b| b["backingWorkspaceId"].is_string()));
    let on_disk = disk["bindings"].as_array().unwrap().iter().find(|b| b["botId"] == "enabled-v1").unwrap();
    assert_eq!(on_disk["backingChatId"], enabled_chat);
}

/// ts: protected generation rejects an offline restore of a pre-unbind route
#[tokio::test]
async fn protected_generation_rejects_offline_restore_of_pre_unbind_route() {
    let dir = TempDir::new().unwrap();
    let head = Arc::new(MemoryAuthority::default());
    let bootstrap = Arc::new(MemoryAuthority::default());
    let authority = TelegramBotBindingAuthorityPair { head: head.clone(), bootstrap: bootstrap.clone() };
    let mut opts = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
    opts.authority = Some(authority.clone());
    let first = TelegramBotBindingStore::new(opts);

    let bound = first
        .bind(TelegramBotBindingInput {
            bot_id: "rollback-bot".into(),
            profile: "default".into(),
            chat_id: 81,
            thread_id: None,
            owner_user_id: 81,
            workspace_id: "external".into(),
            backing_workspace_id: "managed-home".into(),
        })
        .await
        .unwrap();
    let file = dir.path().join("telegram-bot-bindings.json");
    let before_unbind = fs::read(&file).unwrap();
    first.unbind(&bound.bot_id).await.unwrap();
    assert_eq!(first.resolve("default", 81, None).await.unwrap(), None);

    fs::write(&file, &before_unbind).unwrap();
    let mut opts2 = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
    opts2.authority = Some(authority);
    let restarted = TelegramBotBindingStore::new(opts2);
    assert_eq!(
        restarted.resolve("default", 81, None).await.unwrap_err(),
        telegram_bot_binding_store_unavailable_message()
    );
    assert!(restarted.list(false).await.unwrap_err().contains("routing data is unavailable"));
    assert_eq!(fs::read(&file).unwrap(), before_unbind);
}

struct CrashHooks {
    target: Mutex<Option<&'static str>>,
}

#[async_trait]
impl TelegramBotBindingTransitionHooks for CrashHooks {
    async fn before_pending(&self) -> Result<(), String> {
        if *self.target.lock().unwrap() == Some("beforePending") {
            return Err("crash:beforePending".to_owned());
        }
        Ok(())
    }
    async fn after_pending(&self) -> Result<(), String> {
        if *self.target.lock().unwrap() == Some("afterPending") {
            return Err("crash:afterPending".to_owned());
        }
        Ok(())
    }
    async fn after_file(&self) -> Result<(), String> {
        if *self.target.lock().unwrap() == Some("afterFile") {
            return Err("crash:afterFile".to_owned());
        }
        Ok(())
    }
    async fn after_commit(&self) -> Result<(), String> {
        if *self.target.lock().unwrap() == Some("afterCommit") {
            return Err("crash:afterCommit".to_owned());
        }
        Ok(())
    }
}

/// ts: protected binding transitions reconcile every crash checkpoint
#[tokio::test]
async fn protected_binding_transitions_reconcile_every_crash_checkpoint() {
    let scenarios = [("beforePending", true), ("afterPending", true), ("afterFile", false), ("afterCommit", false)];
    for (stage, remains_bound) in scenarios {
        let dir = TempDir::new().unwrap();
        let authority = TelegramBotBindingAuthorityPair {
            head: Arc::new(MemoryAuthority::default()),
            bootstrap: Arc::new(MemoryAuthority::default()),
        };
        let hooks = Arc::new(CrashHooks { target: Mutex::new(None) });
        let mut opts = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
        opts.authority = Some(authority.clone());
        opts.transition_hooks = Some(hooks.clone());
        let first = TelegramBotBindingStore::new(opts);

        let bound = first
            .bind(TelegramBotBindingInput {
                bot_id: format!("crash-{stage}"),
                profile: "default".into(),
                chat_id: 91,
                thread_id: None,
                owner_user_id: 91,
                workspace_id: "external".into(),
                backing_workspace_id: "managed-home".into(),
            })
            .await
            .unwrap();

        *hooks.target.lock().unwrap() = Some(stage);
        let err = first.unbind(&bound.bot_id).await.unwrap_err();
        assert!(err.contains(&format!("crash:{stage}")));

        let mut opts2 = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
        opts2.authority = Some(authority);
        let restarted = TelegramBotBindingStore::new(opts2);
        let resolved = restarted.resolve("default", 91, None).await.unwrap();
        assert_eq!(resolved.map(|b| b.bot_id), if remains_bound { Some(bound.bot_id) } else { None });
        restarted.assert_healthy().await.unwrap();
    }
}

/// ts: consumed bootstrap marker rejects anchor loss with an older restored route
#[tokio::test]
async fn consumed_bootstrap_marker_rejects_anchor_loss_with_older_restored_route() {
    let dir = TempDir::new().unwrap();
    let head = Arc::new(MemoryAuthority::default());
    let bootstrap = Arc::new(MemoryAuthority::default());
    let authority = TelegramBotBindingAuthorityPair { head: head.clone(), bootstrap: bootstrap.clone() };
    let mut opts = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
    opts.authority = Some(authority.clone());
    let first = TelegramBotBindingStore::new(opts);

    let bound = first
        .bind(TelegramBotBindingInput {
            bot_id: "anchor-loss".into(),
            profile: "default".into(),
            chat_id: 92,
            thread_id: None,
            owner_user_id: 92,
            workspace_id: "external".into(),
            backing_workspace_id: "managed-home".into(),
        })
        .await
        .unwrap();
    let file = dir.path().join("telegram-bot-bindings.json");
    let before_unbind = fs::read(&file).unwrap();
    first.unbind(&bound.bot_id).await.unwrap();
    head.clear();
    fs::write(&file, &before_unbind).unwrap();

    let mut opts2 = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
    opts2.authority = Some(authority);
    let restarted = TelegramBotBindingStore::new(opts2);
    assert!(restarted.resolve("default", 92, None).await.unwrap_err().contains("routing data is unavailable"));
    assert_eq!(bootstrap.load().await.unwrap().as_deref(), Some("consumed"));
    assert_eq!(head.load().await.unwrap(), None);
}

/// ts: profile, identity, target, and owner fields stay bounded
#[tokio::test]
async fn profile_identity_target_and_owner_fields_stay_bounded() {
    let dir = TempDir::new().unwrap();
    let store = make_store(&dir);

    assert!(store.bind(input(&"x".repeat(161), "default", 1, None, 1, "work")).await.unwrap_err().contains("bot id"));
    assert!(store.bind(input("x", "main", 1, None, 1, "work")).await.unwrap_err().contains("profile"));
    assert!(store.bind(input("x", "default", 0, None, 1, "work")).await.unwrap_err().contains("chat id"));
    assert!(store.bind(input("x", "default", 1, None, 0, "work")).await.unwrap_err().contains("owner"));
    assert!(store.bind(input("x", "default", 1, None, 1, "../escape")).await.unwrap_err().contains("workspace id"));
}

/// An authority whose reads and writes let other tasks run, as the Keychain's do.
#[derive(Default)]
struct YieldingAuthority(MemoryAuthority);

#[async_trait]
impl TelegramBotBindingRollbackAuthority for YieldingAuthority {
    async fn load(&self) -> Result<Option<String>, String> {
        tokio::task::yield_now().await;
        self.0.load().await
    }

    async fn store(&self, value: &str, expected: Option<&str>) -> Result<(), String> {
        tokio::task::yield_now().await;
        self.0.store(value, expected).await
    }
}

/// rust-only: reading routes while a binding is written neither fails nor breaks that write
#[tokio::test]
async fn reads_during_a_write_never_break_the_rollback_anchor() {
    let dir = TempDir::new().unwrap();
    let mut options = TelegramBotBindingStoreOptions::new(dir.path().to_path_buf());
    options.authority = Some(TelegramBotBindingAuthorityPair {
        head: Arc::new(YieldingAuthority::default()),
        bootstrap: Arc::new(YieldingAuthority::default()),
    });
    let store = Arc::new(TelegramBotBindingStore::new(options));
    let writer = tokio::spawn({
        let store = Arc::clone(&store);
        async move {
            for index in 0..20 {
                let bot = format!("bot-{index}");
                store.bind(input(&bot, "default", 100 + index, None, 7, "work")).await.unwrap();
                store.unbind(&bot).await.unwrap();
            }
        }
    });
    while !writer.is_finished() {
        store.resolve("default", 100, None).await.unwrap();
        tokio::task::yield_now().await;
    }
    writer.await.unwrap();
    assert_eq!(store.list(true).await.unwrap().len(), 20);
    assert_eq!(store.list(false).await.unwrap(), []);
}
