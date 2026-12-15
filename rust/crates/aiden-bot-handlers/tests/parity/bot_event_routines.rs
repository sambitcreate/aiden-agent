//! port-of: main/handlers/bot-event-routines.test.ts

use std::fs;
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_event_routines::{
    BOT_EVENT_ROUTINES_CREATE_CHANNEL, BOT_EVENT_ROUTINES_LIST_CHANNEL, BOT_EVENT_ROUTINES_REMOVE_CHANNEL,
    BOT_EVENT_ROUTINES_UPDATE_CHANNEL, BotEventRoutineHostPort, register_bot_event_routine_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bot_routine_events::store::{
    BotEventRoutineCreateInput, BotEventRoutineStore, BotEventRoutineStoreOptions, create_bot_event_routine_store,
};
use aiden_bot_routine_events::url_watch_authority::{
    BotUrlWatchAuthority, BotUrlWatchAuthorityPersistence, create_bot_url_watch_authority,
};
use aiden_bot_routine_events::util::BoxFuture;
use aiden_json::json;
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

struct InMemoryAuthorityPersistence {
    state: Mutex<Option<String>>,
}

#[async_trait]
impl BotUrlWatchAuthorityPersistence for InMemoryAuthorityPersistence {
    async fn read(&self) -> Result<Option<String>, String> {
        Ok(self.state.lock().unwrap().clone())
    }

    async fn write(
        &self,
        previous: Option<String>,
        next: String,
        _assert_current: Arc<dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync>,
        _is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), String> {
        let mut guard = self.state.lock().unwrap();
        if *guard != previous {
            return Err("Concurrent authority write".to_owned());
        }
        *guard = Some(next);
        Ok(())
    }
}

struct TestEventHost {
    base_link: Option<String>,
}

#[async_trait]
impl BotEventRoutineHostPort for TestEventHost {
    async fn link_for(&self, token: &str) -> IpcResult<Option<String>> {
        Ok(self.base_link.as_ref().map(|base| format!("{base}/hooks/bot-routines/{token}")))
    }

    fn changed(&self, _bot_id: &str) {}
}

struct Fixture {
    dir: TempDir,
    store: BotEventRoutineStore,
    authority: Arc<dyn BotUrlWatchAuthority>,
    registry: BotHandlerRegistry,
}

fn setup() -> Fixture {
    let dir = TempDir::new().unwrap();
    let authority: Arc<dyn BotUrlWatchAuthority> =
        create_bot_url_watch_authority(Arc::new(InMemoryAuthorityPersistence { state: Mutex::new(None) }));
    let root = dir.path().to_path_buf();
    let store = create_bot_event_routine_store(BotEventRoutineStoreOptions {
        profile_dir: Arc::new(move || root.clone()),
        now: None,
        url_watch_authority: Some(authority.clone()),
    });
    let mut registry = BotHandlerRegistry::new();
    register_bot_event_routine_handlers(
        &mut registry,
        store.clone(),
        Arc::new(TestEventHost { base_link: Some("http://mac.local:4567".to_owned()) }),
    );
    Fixture { dir, store, authority, registry }
}

/// ts: creating a link routine returns its link once; listing never shows a token or hash
#[tokio::test]
async fn creating_link_routine_returns_link_once_and_list_hides_token_and_hash() {
    let f = setup();
    let created = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_CREATE_CHANNEL,
            json!({ "botId": "bot-a", "name": "Orders", "prompt": "Summarize.", "trigger": { "kind": "webhook" } }),
        )
        .await
        .unwrap();
    let link = created.get("link").unwrap().as_str().unwrap();
    let token = created.get("token").unwrap().as_str().unwrap();
    assert!(link.starts_with("http://mac.local:4567/hooks/bot-routines/"));
    assert_eq!(token.len(), 43);

    let listed = f.registry.invoke_live(BOT_EVENT_ROUTINES_LIST_CHANNEL, json!({ "botId": "bot-a" })).await.unwrap();
    let listed_str = aiden_json::to_string(&listed);
    assert!(!listed_str.contains(token));
    assert!(!listed_str.contains("tokenHash"));
}

/// ts: unknown fields and malformed ids are rejected before the store runs
#[tokio::test]
async fn unknown_fields_and_malformed_ids_rejected_before_store_runs() {
    let f = setup();
    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_CREATE_CHANNEL,
                json!({ "botId": "bot-a", "name": "x", "prompt": "y", "trigger": { "kind": "webhook" }, "tokenHash": "f".repeat(64) }),
            )
            .await
            .is_err()
    );
    assert!(
        f.registry
            .invoke_live(BOT_EVENT_ROUTINES_REMOVE_CHANNEL, json!({ "botId": "bot-a", "id": "../x" }))
            .await
            .is_err()
    );
    assert!(f.store.list("bot-a").await.unwrap().is_empty());
}

/// ts: a watch is created and edited through IPC; its view shows status but never the saved output
#[tokio::test]
async fn watch_created_and_edited_through_ipc_hides_saved_output() {
    let f = setup();
    let trigger = json!({ "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 30 });
    let created = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_CREATE_CHANNEL,
            json!({ "botId": "bot-a", "name": "Status", "prompt": "Tell me.", "trigger": trigger }),
        )
        .await
        .unwrap();
    assert!(created.get("link").is_none());
    assert_eq!(created.get("routine").unwrap().get("watch").unwrap().get("failures").unwrap(), &json!(0));
    assert!(created.get("routine").unwrap().get("watch").unwrap().get("nextCheckAt").unwrap().as_i64().is_some());
    let routine_id = created.get("routine").unwrap().get("id").unwrap().as_str().unwrap().to_owned();

    f.store
        .mutate(
            "bot-a",
            &routine_id,
            |routine, _all| {
                let mut next = routine;
                let w = next.watch.as_mut().unwrap();
                w.hash = Some("a".repeat(64));
                w.snapshot = Some("secret page body".to_owned());
                w.last_result = Some("baseline".to_owned());
                Box::pin(async move { Ok((Some(next), true)) })
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        f.store.list("bot-a").await.unwrap()[0].watch.as_ref().unwrap().snapshot.as_deref(),
        Some("secret page body")
    );

    let edited = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": routine_id,
                "trigger": { "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 60 }
            }),
        )
        .await
        .unwrap();
    assert_eq!(edited.get("trigger").unwrap().get("everyMinutes").unwrap(), &json!(60));

    let listed = f.registry.invoke_live(BOT_EVENT_ROUTINES_LIST_CHANNEL, json!({ "botId": "bot-a" })).await.unwrap();
    let listed_str = aiden_json::to_string(&listed);
    assert!(!listed_str.contains("secret page body"));
    assert!(!listed_str.contains(&"a".repeat(64)));
    assert!(listed_str.contains(r#""lastResult":"baseline""#));

    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_CREATE_CHANNEL,
                json!({
                    "botId": "bot-a",
                    "name": "x",
                    "prompt": "y",
                    "trigger": { "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 1 }
                }),
            )
            .await
            .is_err()
    );
    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({ "botId": "bot-a", "id": routine_id, "trigger": { "kind": "webhook" } }),
            )
            .await
            .is_err()
    );

    let stale = json!({ "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/old" }, "everyMinutes": 30 });
    let err = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({ "botId": "bot-a", "id": routine_id, "name": "Renamed", "expectedTrigger": stale }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("changed while you were editing"), "unexpected: {err}");

    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({ "botId": "bot-a", "id": routine_id, "expectedTrigger": { "kind": "watch" } }),
            )
            .await
            .is_err()
    );

    let renamed = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": routine_id,
                "name": "Renamed",
                "expectedTrigger": { "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 60 }
            }),
        )
        .await
        .unwrap();
    assert_eq!(renamed.get("name").unwrap(), &json!("Renamed"));
}

/// ts: IPC create and update strip renderer agentProposed flags while enforcing authenticated URL watch authority
#[tokio::test]
async fn ipc_create_and_update_strip_agent_proposed_and_enforce_url_authority() {
    let f = setup();
    let created = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_CREATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "name": "Local status",
                "prompt": "Report.",
                "trigger": { "kind": "watch", "source": { "type": "url", "url": "http://127.0.0.1:8080/health" }, "everyMinutes": 15, "agentProposed": true }
            }),
        )
        .await
        .unwrap();
    let created_id = created.get("routine").unwrap().get("id").unwrap().as_str().unwrap().to_owned();
    let owner_list = f.store.list("bot-a").await.unwrap();
    assert_eq!(owner_list[0].id, created_id);
    assert!(matches!(
        owner_list[0].trigger,
        aiden_bots::routine_trigger::BotRoutineTrigger::Watch { agent_proposed: None, .. }
    ));
    assert!(f.authority.is_owner_approved("bot-a", &created_id, "http://127.0.0.1:8080/health").await);

    let proposed = f
        .store
        .create(
            "bot-a",
            BotEventRoutineCreateInput {
                id: None,
                name: "Bot status".to_owned(),
                prompt: "Report.".to_owned(),
                trigger: serde_json::json!({ "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 15 }),
                enabled: None,
                connector: None,
                source_proposal_id: Some("00000000-0000-4000-8000-000000000010".to_owned()),
            },
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        proposed.routine.trigger,
        aiden_bots::routine_trigger::BotRoutineTrigger::Watch { agent_proposed: Some(true), .. }
    ));
    assert!(!f.authority.is_owner_approved("bot-a", &proposed.routine.id, "https://status.example.com/").await);

    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({
                    "botId": "bot-a",
                    "id": proposed.routine.id,
                    "trigger": { "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 30, "agentProposed": false }
                }),
            )
            .await
            .is_err()
    );

    f.registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": proposed.routine.id,
                "trigger": { "kind": "watch", "source": { "type": "url", "url": "https://status.example.com/" }, "everyMinutes": 30 }
            }),
        )
        .await
        .unwrap();
    let unchanged = f.store.list("bot-a").await.unwrap().into_iter().find(|r| r.id == proposed.routine.id).unwrap();
    assert!(matches!(
        unchanged.trigger,
        aiden_bots::routine_trigger::BotRoutineTrigger::Watch { agent_proposed: Some(true), .. }
    ));
    assert!(!f.authority.is_owner_approved("bot-a", &proposed.routine.id, "https://status.example.com/").await);

    f.registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": proposed.routine.id,
                "trigger": { "kind": "watch", "source": { "type": "url", "url": "http://127.0.0.1:8080/status" }, "everyMinutes": 30 }
            }),
        )
        .await
        .unwrap();
    let root = f.dir.path().to_path_buf();
    let fresh = create_bot_event_routine_store(BotEventRoutineStoreOptions {
        profile_dir: Arc::new(move || root.clone()),
        now: None,
        url_watch_authority: Some(f.authority.clone()),
    });
    let replaced = fresh.list("bot-a").await.unwrap().into_iter().find(|r| r.id == proposed.routine.id).unwrap();
    assert!(matches!(
        replaced.trigger,
        aiden_bots::routine_trigger::BotRoutineTrigger::Watch { agent_proposed: None, .. }
    ));
    assert_eq!(replaced.source_proposal_id.as_deref(), Some("00000000-0000-4000-8000-000000000010"));
    assert!(f.authority.is_owner_approved("bot-a", &proposed.routine.id, "http://127.0.0.1:8080/status").await);
}

/// ts: IPC update allows explicit owner reapproval of an unchanged URL watch while rejecting invalid approveOwnerUrl inputs
#[tokio::test]
async fn ipc_update_allows_explicit_owner_reapproval_and_rejects_invalid_inputs() {
    let f = setup();
    let legacy_id = "00000000-0000-4000-8000-000000000077";
    let legacy_url = "http://127.0.0.1:8080/health";
    let bot_file = f.dir.path().join("bots").join("bot-a").join("event-routines.json");
    fs::create_dir_all(bot_file.parent().unwrap()).unwrap();
    fs::write(
        &bot_file,
        serde_json::to_string(&serde_json::json!([{
            "id": legacy_id,
            "botId": "bot-a",
            "name": "Local health",
            "prompt": "Report.",
            "trigger": { "kind": "watch", "source": { "type": "url", "url": legacy_url }, "everyMinutes": 15 },
            "enabled": true,
            "createdAt": 1000,
            "updatedAt": 1000,
            "seenEventIds": [],
            "watch": { "failures": 0, "nextCheckAt": 1000 }
        }]))
        .unwrap(),
    )
    .unwrap();

    let initial = f.registry.invoke_live(BOT_EVENT_ROUTINES_LIST_CHANNEL, json!({ "botId": "bot-a" })).await.unwrap();
    assert_eq!(initial.as_array().unwrap()[0].get("id").unwrap(), &json!(legacy_id));
    assert_eq!(initial.as_array().unwrap()[0].get("trigger").unwrap().get("agentProposed").unwrap(), &json!(true));
    assert!(!f.authority.is_owner_approved("bot-a", legacy_id, legacy_url).await);

    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({ "botId": "bot-a", "id": legacy_id, "approveOwnerUrl": true }),
            )
            .await
            .is_err()
    );
    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({
                    "botId": "bot-a",
                    "id": legacy_id,
                    "trigger": { "kind": "watch", "source": { "type": "url", "url": legacy_url }, "everyMinutes": 15 },
                    "approveOwnerUrl": false
                }),
            )
            .await
            .is_err()
    );
    assert!(
        f.registry
            .invoke_live(
                BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
                json!({
                    "botId": "bot-a",
                    "id": legacy_id,
                    "trigger": { "kind": "watch", "source": { "type": "script", "script": "check.sh" }, "everyMinutes": 15 },
                    "approveOwnerUrl": true
                }),
            )
            .await
            .is_err()
    );

    let after_cadence = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": legacy_id,
                "trigger": { "kind": "watch", "source": { "type": "url", "url": legacy_url }, "everyMinutes": 30 }
            }),
        )
        .await
        .unwrap();
    assert_eq!(after_cadence.get("trigger").unwrap().get("agentProposed").unwrap(), &json!(true));
    assert!(!f.authority.is_owner_approved("bot-a", legacy_id, legacy_url).await);

    let reapproved = f
        .registry
        .invoke_live(
            BOT_EVENT_ROUTINES_UPDATE_CHANNEL,
            json!({
                "botId": "bot-a",
                "id": legacy_id,
                "trigger": { "kind": "watch", "source": { "type": "url", "url": legacy_url }, "everyMinutes": 30 },
                "approveOwnerUrl": true
            }),
        )
        .await
        .unwrap();
    assert!(reapproved.get("trigger").unwrap().get("agentProposed").is_none());
    assert!(f.authority.is_owner_approved("bot-a", legacy_id, legacy_url).await);

    let root = f.dir.path().to_path_buf();
    let fresh = create_bot_event_routine_store(BotEventRoutineStoreOptions {
        profile_dir: Arc::new(move || root.clone()),
        now: None,
        url_watch_authority: Some(f.authority.clone()),
    });
    let reloaded = fresh.list("bot-a").await.unwrap();
    assert!(matches!(
        reloaded[0].trigger,
        aiden_bots::routine_trigger::BotRoutineTrigger::Watch { agent_proposed: None, .. }
    ));
}
