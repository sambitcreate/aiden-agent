//! port-of: main/handlers/bot-open-work.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bot_handlers::bot_open_work::{
    BOT_OPEN_WORK_EVIDENCE_CHANNEL, BOT_OPEN_WORK_MUTATE_CHANNEL, BOT_OPEN_WORK_SNAPSHOT_CHANNEL,
    BotOpenWorkEvidenceKind, BotOpenWorkOwnerPort, register_bot_open_work_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner};
use aiden_bots::open_work::{
    BotLinkedInput, BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOutcome, BotOpenWorkEvidence,
    BotOpenWorkMutation, BotOpenWorkResult, BotOpenWorkService, BotOpenWorkServiceOptions, BotOpenWorkSnapshot,
    BotOpenWorkStore, BotOpenWorkStoreOptions,
};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

struct CountingExecution {
    inspected: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
}

impl BotLinkedWorkExecutionPort for CountingExecution {
    fn inspect(&self, _bot_id: &str, _input: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String> {
        self.inspected.fetch_add(1, Ordering::SeqCst);
        Ok(BotLinkedWorkInspection::Missing)
    }

    fn stop(
        &self,
        _bot_id: &str,
        _input: BotLinkedInput<'_>,
        _intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        self.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(BotLinkedWorkStopOutcome::NotRunning)
    }
}

/// ts: registered Open work IPC uses exact owner controls, stable replay and no model submission for Add
#[tokio::test]
async fn registered_open_work_ipc_uses_exact_owner_controls_and_stable_replay() {
    let dir = TempDir::new().unwrap();
    let inspected = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(AtomicUsize::new(0));
    let root = dir.path().to_path_buf();
    let store = Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
        profile_dir: Box::new(move || root.clone()),
        bot_exists: Box::new(|_| Ok(true)),
        now: None,
        id: None,
        before_publish: None,
    }));
    let service = Arc::new(BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store,
        peer: None,
        execution: Box::new(CountingExecution { inspected: inspected.clone(), stopped: stopped.clone() }),
        publish: None,
    }));

    let mut registry = BotHandlerRegistry::new();
    let svc_for_factory: Arc<dyn BotOpenWorkOwnerPort> = service.clone();
    register_bot_open_work_handlers(
        &mut registry,
        Arc::new(move || {
            let svc = svc_for_factory.clone();
            Box::pin(async move { Ok(svc) })
        }),
    );
    assert_eq!(registry.channels().len(), 3);

    let before = service.snapshot("bot_test").unwrap();
    let mutation_id = uuid::Uuid::new_v4().to_string();
    let input = json!({
        "botId": "bot_test",
        "mutation": {
            "action": "add",
            "mutationId": mutation_id,
            "expectedRevision": before.revision,
            "title": "Review the brief",
            "note": "Check the assumptions."
        }
    });

    let first = registry.invoke_live(BOT_OPEN_WORK_MUTATE_CHANNEL, input.clone()).await.unwrap();
    assert_eq!(first.get("ok").unwrap(), &json!(true));
    assert_eq!(
        first.get("snapshot").unwrap().get("items").unwrap().as_array().unwrap()[0].get("source").unwrap(),
        &json!({ "kind": "person" })
    );
    assert_eq!(
        first.get("snapshot").unwrap().get("items").unwrap().as_array().unwrap()[0].get("links").unwrap(),
        &json!([])
    );
    assert_eq!(inspected.load(Ordering::SeqCst), 0);
    assert_eq!(stopped.load(Ordering::SeqCst), 0);

    let item_id = first.get("itemId").unwrap().as_str().unwrap().to_owned();
    let replay = registry.invoke_live(BOT_OPEN_WORK_MUTATE_CHANNEL, input.clone()).await.unwrap();
    assert_eq!(replay.get("ok").unwrap(), &json!(true));
    assert_eq!(replay.get("replayed").unwrap(), &json!(true));
    assert_eq!(replay.get("itemId").unwrap(), &json!(item_id));

    assert_eq!(
        registry
            .invoke_live(
                BOT_OPEN_WORK_EVIDENCE_CHANNEL,
                json!({ "botId": "bot_test", "id": item_id, "kind": "source" }),
            )
            .await
            .unwrap(),
        Value::Null
    );

    let err = registry
        .invoke(BOT_OPEN_WORK_SNAPSHOT_CHANNEL, RendererDocumentOwner::destroyed(), json!({ "botId": "bot_test" }))
        .await
        .unwrap_err();
    assert!(err.contains("inactive"), "unexpected: {err}");

    let mut forged = input;
    forged
        .as_object_mut()
        .unwrap()
        .get_mut("mutation")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("source".to_owned(), json!({ "submissionId": "42" }));
    let denied = registry.invoke_live(BOT_OPEN_WORK_MUTATE_CHANNEL, forged).await.unwrap();
    assert_eq!(denied.get("ok").unwrap(), &json!(false));
    assert_eq!(denied.get("code").unwrap(), &json!("invalid"));
    assert_eq!(service.snapshot("bot_test").unwrap().items.len(), 1);
}

struct UnusedOpenWorkPort {
    lookups: Arc<AtomicUsize>,
}

#[async_trait]
impl BotOpenWorkOwnerPort for UnusedOpenWorkPort {
    async fn snapshot(&self, _bot_id: &str) -> IpcResult<BotOpenWorkSnapshot> {
        Err("unused".to_owned())
    }

    async fn mutate_by_person(&self, _bot_id: &str, _mutation: BotOpenWorkMutation) -> IpcResult<BotOpenWorkResult> {
        Err("unused".to_owned())
    }

    async fn evidence(
        &self,
        _bot_id: &str,
        _id: &str,
        _kind: BotOpenWorkEvidenceKind,
    ) -> IpcResult<Option<BotOpenWorkEvidence>> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
}

/// ts: IPC evidence accepts item-owned kind selection and refuses arbitrary source/result identities
#[tokio::test]
async fn ipc_evidence_refuses_arbitrary_identities_and_kinds() {
    let lookups = Arc::new(AtomicUsize::new(0));
    let port: Arc<dyn BotOpenWorkOwnerPort> = Arc::new(UnusedOpenWorkPort { lookups: lookups.clone() });
    let mut registry = BotHandlerRegistry::new();
    register_bot_open_work_handlers(
        &mut registry,
        Arc::new(move || {
            let port = port.clone();
            Box::pin(async move { Ok(port) })
        }),
    );

    let err = registry
        .invoke_live(
            BOT_OPEN_WORK_EVIDENCE_CHANNEL,
            json!({ "botId": "bot_test", "id": "item", "kind": "source", "entryId": "900" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid Open work"), "unexpected: {err}");

    let err = registry
        .invoke_live(
            BOT_OPEN_WORK_EVIDENCE_CHANNEL,
            json!({ "botId": "bot_test", "id": "item", "kind": "arbitrary-url" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("Invalid Open work"), "unexpected: {err}");
    assert_eq!(lookups.load(Ordering::SeqCst), 0);
}
