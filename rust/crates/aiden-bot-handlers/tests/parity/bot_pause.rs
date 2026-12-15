//! port-of: main/handlers/bot-pause.test.ts

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use aiden_bot_handlers::bot_memory::BotExistsPort;
use aiden_bot_handlers::bot_pause::{
    BOT_PAUSE_CHANNEL, BOT_UNPAUSE_CHANNEL, BotPauseRuntimePort, register_bot_pause_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bot_runtime::bot_session_service::{BotSessionService, BotSessionServiceOptions, create_bot_session_service};
use aiden_bot_runtime::durable_harness::DurableModelRef;
use aiden_bots::bot_store::{BotStore, BotStoreOptions};
use aiden_bots::pause_store::{BOT_PAUSES_FILE, BotPauseOrigin, BotPauseRecord, BotPauseStore, BotPauseStoreOptions};
use aiden_bots::types::{BotCreateInput, DEFAULT_BOT_AVATAR};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const BOT: &str = "bot:a";

struct StoreBotExists(Arc<BotStore>);

#[async_trait]
impl BotExistsPort for StoreBotExists {
    async fn exists(&self, bot_id: &str) -> IpcResult<bool> {
        self.0.get(bot_id).map(|b| b.is_some()).map_err(|e| e.to_string())
    }
}

struct Fixture {
    _dir: TempDir,
    service: Arc<BotSessionService>,
    registry: BotHandlerRegistry,
    store_root: PathBuf,
    pauses_file: PathBuf,
    model_calls: Arc<AtomicUsize>,
    clock: Arc<AtomicI64>,
}

impl Fixture {
    fn on_disk(&self) -> Option<BotPauseRecord> {
        let root = self.store_root.clone();
        BotPauseStore::new(BotPauseStoreOptions::new(move || root.clone())).get(BOT).unwrap()
    }
}

fn setup() -> Fixture {
    let dir = TempDir::new().unwrap();
    let store_root = dir.path().join("bot-service");
    let model_calls = Arc::new(AtomicUsize::new(0));
    let clock = Arc::new(AtomicI64::new(1_000));

    let calls_for_models = model_calls.clone();
    let clock_for_service = clock.clone();
    let service = Arc::new(
        create_bot_session_service(BotSessionServiceOptions {
            profile_dir: dir.path().to_path_buf(),
            config_dir: None,
            service_dir: Some(store_root.clone()),
            models: Arc::new(move |_| {
                calls_for_models.fetch_add(1, Ordering::SeqCst);
                unreachable!("pause/unpause must never invoke a model provider")
            }),
            build_registry: None,
            resolve_model: Arc::new(|_| {
                Box::pin(async {
                    Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }))
                })
            }),
            known_bot_ids: Some(Arc::new(|| Box::pin(async { Ok(HashSet::from([BOT.to_owned()])) }))),
            after_paused: vec![],
            delete_effects: vec![],
            on_pause_error: None,
            on_deleted: None,
            now: Some(Arc::new(move || clock_for_service.load(Ordering::SeqCst))),
        })
        .unwrap(),
    );

    let bot_store_root = dir.path().join("bot-store");
    let bots = Arc::new(BotStore::new(BotStoreOptions::new(move || bot_store_root.clone())));
    bots.create_with_id(
        BOT,
        &BotCreateInput {
            name: "Ada".to_owned(),
            description: None,
            instructions: "Help.".to_owned(),
            avatar: DEFAULT_BOT_AVATAR,
        },
    )
    .unwrap();

    let mut registry = BotHandlerRegistry::new();
    let svc_port: Arc<dyn BotPauseRuntimePort> = service.clone();
    register_bot_pause_handlers(
        &mut registry,
        Arc::new(move || {
            let svc = svc_port.clone();
            Box::pin(async move { Ok(svc) })
        }),
        Arc::new(StoreBotExists(bots)),
    );

    let pauses_file = store_root.join(BOT_PAUSES_FILE);
    Fixture { _dir: dir, service, registry, store_root, pauses_file, model_calls, clock }
}

/// ts: bots:pause pauses the Bot as the Mac and bots:unpause lifts it
#[tokio::test]
async fn bot_pause_pauses_as_mac_and_unpause_lifts_it() {
    let f = setup();
    assert_eq!(
        f.registry.invoke_live(BOT_PAUSE_CHANNEL, json!(BOT)).await.unwrap(),
        json!({ "kind": "paused", "since": 1_000, "by": "mac" })
    );
    assert_eq!(f.on_disk(), Some(BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }));

    f.clock.store(9_000, Ordering::SeqCst);
    assert_eq!(
        f.registry.invoke_live(BOT_PAUSE_CHANNEL, json!(BOT)).await.unwrap(),
        json!({ "kind": "paused", "since": 1_000, "by": "mac" })
    );

    assert_eq!(f.registry.invoke_live(BOT_UNPAUSE_CHANNEL, json!(BOT)).await.unwrap(), json!({ "kind": "idle" }));
    assert_eq!(f.on_disk(), None);
    assert_eq!(f.registry.invoke_live(BOT_UNPAUSE_CHANNEL, json!(BOT)).await.unwrap(), json!({ "kind": "idle" }));
    assert_eq!(f.model_calls.load(Ordering::SeqCst), 0);
    f.service.shutdown().await.unwrap();
}

/// ts: the renderer cannot choose who paused the Bot
#[tokio::test]
async fn renderer_cannot_choose_who_paused_bot() {
    let f = setup();
    f.registry.invoke_live(BOT_PAUSE_CHANNEL, json!([BOT, "phone"])).await.unwrap();
    assert_eq!(f.on_disk(), Some(BotPauseRecord { since: 1_000, by: BotPauseOrigin::Mac }));
    f.service.shutdown().await.unwrap();
}

/// ts: pausing a Bot that does not exist is refused and leaves nothing behind
#[tokio::test]
async fn pausing_nonexistent_bot_is_refused_and_leaves_nothing_behind() {
    let f = setup();
    let err = f.registry.invoke_live(BOT_PAUSE_CHANNEL, json!("bot:gone")).await.unwrap_err();
    assert!(err.contains("no longer exists"), "unexpected: {err}");
    assert_eq!(
        f.registry.invoke_live(BOT_UNPAUSE_CHANNEL, json!("bot:gone")).await.unwrap(),
        json!({ "kind": "idle" })
    );
    assert!(!f.pauses_file.exists());
    f.service.shutdown().await.unwrap();
}

/// ts: a malformed Bot id is refused before anything is written
#[tokio::test]
async fn malformed_bot_id_is_refused_before_writing() {
    let f = setup();
    for channel in [BOT_PAUSE_CHANNEL, BOT_UNPAUSE_CHANNEL] {
        for bad in [
            Value::Null,
            json!(42),
            json!(""),
            json!(" bot:a"),
            json!("../bot"),
            json!("x".repeat(500)),
            json!({ "botId": BOT }),
        ] {
            let err = f.registry.invoke_live(channel, bad).await.unwrap_err();
            assert!(err.contains("Invalid bot"), "{channel}: unexpected: {err}");
        }
    }
    assert!(!f.pauses_file.exists());
    f.service.shutdown().await.unwrap();
}
