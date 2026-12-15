//! port-of: main/handlers/bot-peers.test.ts

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_peers::{
    BotPeerEvidenceKind, BotPeerInvocation, BotPeerOwnerPort, register_bot_peer_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner};
use aiden_json::{Value, json};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

fn load_sample() -> Value {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/aiden-remote/v1/fixtures/bot-peers.json");
    let raw = std::fs::read_to_string(&path).expect("bot-peers.json fixture");
    aiden_json::parse(&raw).expect("valid json")
}

struct Barrier {
    entered: Arc<Notify>,
    gate: Arc<Notify>,
}

impl Barrier {
    fn new() -> Self {
        Self { entered: Arc::new(Notify::new()), gate: Arc::new(Notify::new()) }
    }

    async fn wait(&self) {
        self.entered.notify_one();
        self.gate.notified().await;
    }
}

struct FakePeerService {
    settings: Mutex<Value>,
    catalog: Value,
    exchanges: Value,
    detail: Mutex<Value>,
    evidence: Value,
    stop_exchange: Value,
    accepted: Mutex<HashSet<String>>,
    effects: Arc<AtomicUsize>,
    before_pub: Mutex<Option<Arc<Barrier>>>,
    after_pub: Mutex<Option<Arc<Barrier>>>,
}

#[async_trait]
impl BotPeerOwnerPort for FakePeerService {
    async fn settings(&self, _bot_id: &str) -> IpcResult<Value> {
        Ok(self.settings.lock().unwrap().clone())
    }

    async fn catalog(&self, _bot_id: &str) -> IpcResult<Value> {
        Ok(self.catalog.clone())
    }

    async fn mutate(&self, _bot_id: &str, input: Value, lifetime: BotPeerInvocation) -> IpcResult<Value> {
        let before = self.before_pub.lock().unwrap().clone();
        if let Some(b) = before {
            b.wait().await;
        }
        lifetime.assert_current()?;
        let mid = input.get("mutationId").unwrap().as_str().unwrap().to_owned();
        let (replayed, snap) = {
            let mut acc = self.accepted.lock().unwrap();
            let replayed = acc.contains(&mid);
            let mut settings = self.settings.lock().unwrap();
            if !replayed {
                acc.insert(mid.clone());
                self.effects.fetch_add(1, Ordering::SeqCst);
                settings.as_object_mut().unwrap().insert("lastMutationId".to_owned(), json!(mid));
            }
            (replayed, settings.clone())
        };
        let after = self.after_pub.lock().unwrap().clone();
        if let Some(b) = after {
            b.wait().await;
        }
        Ok(json!({ "ok": true, "mutationId": mid, "replayed": replayed, "snapshot": snap }))
    }

    async fn exchanges(&self, _bot_id: &str) -> IpcResult<Value> {
        Ok(self.exchanges.clone())
    }

    async fn exchange(&self, _bot_id: &str, _exchange_id: &str) -> IpcResult<Option<Value>> {
        Ok(Some(self.detail.lock().unwrap().clone()))
    }

    async fn stop(
        &self,
        _bot_id: &str,
        _exchange_id: &str,
        input: Value,
        lifetime: BotPeerInvocation,
    ) -> IpcResult<Value> {
        let before = self.before_pub.lock().unwrap().clone();
        if let Some(b) = before {
            b.wait().await;
        }
        lifetime.assert_current()?;
        self.effects.fetch_add(1, Ordering::SeqCst);
        Ok(json!({
            "ok": true,
            "mutationId": input.get("mutationId").unwrap(),
            "replayed": false,
            "exchange": self.stop_exchange.clone()
        }))
    }

    async fn evidence(
        &self,
        _bot_id: &str,
        _exchange_id: &str,
        _kind: BotPeerEvidenceKind,
    ) -> IpcResult<Option<Value>> {
        Ok(Some(self.evidence.clone()))
    }
}

struct Fixture {
    sample: Value,
    service: Arc<FakePeerService>,
    registry: BotHandlerRegistry,
    effects: Arc<AtomicUsize>,
    loads: Arc<AtomicUsize>,
    before_load: Arc<Mutex<Option<Arc<Barrier>>>>,
}

fn setup() -> Fixture {
    let sample = load_sample();
    let effects = Arc::new(AtomicUsize::new(0));
    let loads = Arc::new(AtomicUsize::new(0));
    let before_load: Arc<Mutex<Option<Arc<Barrier>>>> = Arc::new(Mutex::new(None));
    let service = Arc::new(FakePeerService {
        settings: Mutex::new(sample.get("settings").unwrap().clone()),
        catalog: sample.get("catalog").unwrap().clone(),
        exchanges: sample.get("exchanges").unwrap().clone(),
        detail: Mutex::new(sample.get("detail").unwrap().clone()),
        evidence: sample.get("evidence").unwrap().clone(),
        stop_exchange: sample.get("stopAccepted").unwrap().get("exchange").unwrap().clone(),
        accepted: Mutex::new(HashSet::new()),
        effects: effects.clone(),
        before_pub: Mutex::new(None),
        after_pub: Mutex::new(None),
    });

    let mut registry = BotHandlerRegistry::new();
    let svc_port: Arc<dyn BotPeerOwnerPort> = service.clone();
    let loads_clone = loads.clone();
    let before_load_clone = before_load.clone();
    register_bot_peer_handlers(
        &mut registry,
        Arc::new(move || {
            let svc = svc_port.clone();
            let loads = loads_clone.clone();
            let before_load = before_load_clone.clone();
            Box::pin(async move {
                loads.fetch_add(1, Ordering::SeqCst);
                let before = before_load.lock().unwrap().clone();
                if let Some(b) = before {
                    b.wait().await;
                }
                Ok(svc)
            })
        }),
    );

    Fixture { sample, service, registry, effects, loads, before_load }
}

/// ts: registered owner controls expose closed peer records and reject delegation facts in commands
#[tokio::test]
async fn registered_owner_controls_expose_closed_peer_records_and_reject_delegation_facts() {
    let f = setup();
    let bot_id = f.sample.get("settings").unwrap().get("botId").unwrap().as_str().unwrap();
    let exchange_id = f.sample.get("detail").unwrap().get("id").unwrap().as_str().unwrap();

    assert_eq!(
        &f.registry.invoke_live("bots:peers:settings", json!({ "botId": bot_id })).await.unwrap(),
        f.sample.get("settings").unwrap()
    );
    assert_eq!(
        &f.registry.invoke_live("bots:peers:catalog", json!({ "botId": bot_id })).await.unwrap(),
        f.sample.get("catalog").unwrap()
    );
    assert_eq!(
        &f.registry.invoke_live("bots:peers:exchanges", json!({ "botId": bot_id })).await.unwrap(),
        f.sample.get("exchanges").unwrap()
    );
    assert_eq!(
        &f.registry
            .invoke_live("bots:peers:exchange", json!({ "botId": bot_id, "exchangeId": exchange_id }))
            .await
            .unwrap(),
        f.sample.get("detail").unwrap()
    );
    assert_eq!(
        &f.registry
            .invoke_live("bots:peers:evidence", json!({ "botId": bot_id, "exchangeId": exchange_id, "kind": "source" }))
            .await
            .unwrap(),
        f.sample.get("evidence").unwrap()
    );

    let mut forged_mutate = f.sample.get("approve").unwrap().clone();
    forged_mutate.as_object_mut().unwrap().insert("origin".to_owned(), json!({ "sourceBotId": bot_id }));
    assert!(f.registry.invoke_live("bots:peers:mutate", forged_mutate).await.is_err());

    let mut forged_stop = f.sample.get("stop").unwrap().clone();
    forged_stop.as_object_mut().unwrap().insert("peerGeneration".to_owned(), json!("caller-choice"));
    assert!(f.registry.invoke_live("bots:peers:stop", forged_stop).await.is_err());

    assert!(
        f.registry
            .invoke_live("bots:peers:catalog", json!({ "botId": bot_id, "account": "caller-choice" }))
            .await
            .is_err()
    );
    assert_eq!(f.effects.load(Ordering::SeqCst), 0);
}

/// ts: inactive owner documents cannot load the peer service or publish a later approval
#[tokio::test]
async fn inactive_owner_documents_cannot_load_service_or_publish_approval() {
    let first = setup();
    assert!(
        first
            .registry
            .invoke(
                "bots:peers:mutate",
                RendererDocumentOwner::destroyed(),
                first.sample.get("approve").unwrap().clone()
            )
            .await
            .is_err()
    );
    assert_eq!(first.loads.load(Ordering::SeqCst), 0);

    let second = setup();
    let load = Arc::new(Barrier::new());
    *second.before_load.lock().unwrap() = Some(load.clone());
    let (owner2, ctrl2) = RendererDocumentOwner::controllable();
    let reg2 = second.registry.clone();
    let approve2 = second.sample.get("approve").unwrap().clone();
    let waiting = tokio::spawn(async move { reg2.invoke("bots:peers:mutate", owner2, approve2).await });
    load.entered.notified().await;
    ctrl2.destroy();
    load.gate.notify_one();
    assert!(waiting.await.unwrap().is_err());
    assert_eq!(second.effects.load(Ordering::SeqCst), 0);

    let third = setup();
    let publish = Arc::new(Barrier::new());
    *third.service.before_pub.lock().unwrap() = Some(publish.clone());
    let (owner3, ctrl3) = RendererDocumentOwner::controllable();
    let reg3 = third.registry.clone();
    let approve3 = third.sample.get("approve").unwrap().clone();
    let pending = tokio::spawn(async move { reg3.invoke("bots:peers:mutate", owner3, approve3).await });
    publish.entered.notified().await;
    ctrl3.destroy();
    publish.gate.notify_one();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(third.effects.load(Ordering::SeqCst), 0);
}

/// ts: a lost publication response keeps an accepted pair decision observable to its original retry
#[tokio::test]
async fn lost_publication_response_keeps_accepted_decision_observable_to_retry() {
    let f = setup();
    let published = Arc::new(Barrier::new());
    *f.service.after_pub.lock().unwrap() = Some(published.clone());
    let (owner, ctrl) = RendererDocumentOwner::controllable();
    let reg = f.registry.clone();
    let approve = f.sample.get("approve").unwrap().clone();
    let pending = tokio::spawn(async move { reg.invoke("bots:peers:mutate", owner, approve).await });
    published.entered.notified().await;
    ctrl.destroy();
    published.gate.notify_one();
    assert!(pending.await.unwrap().is_err());
    assert_eq!(f.effects.load(Ordering::SeqCst), 1);

    *f.service.after_pub.lock().unwrap() = None;
    let replay = f.registry.invoke_live("bots:peers:mutate", f.sample.get("approve").unwrap().clone()).await.unwrap();
    assert_eq!(replay.get("ok").unwrap(), &json!(true));
    assert_eq!(replay.get("replayed").unwrap(), &json!(true));
    assert_eq!(replay.get("mutationId").unwrap(), f.sample.get("approve").unwrap().get("mutationId").unwrap());
    assert_eq!(f.effects.load(Ordering::SeqCst), 1);
}

/// ts: late reads and service receipts cannot publish another Bot or exchange
#[tokio::test]
async fn late_reads_and_service_receipts_cannot_publish_another_bot_or_exchange() {
    let f = setup();
    let bot_id = f.sample.get("settings").unwrap().get("botId").unwrap().as_str().unwrap().to_owned();
    let exchange_id = f.sample.get("detail").unwrap().get("id").unwrap().as_str().unwrap().to_owned();

    let read = Arc::new(Barrier::new());
    *f.before_load.lock().unwrap() = Some(read.clone());
    let (owner, ctrl) = RendererDocumentOwner::controllable();
    let reg = f.registry.clone();
    let bid = bot_id.clone();
    let pending = tokio::spawn(async move { reg.invoke("bots:peers:settings", owner, json!({ "botId": bid })).await });
    read.entered.notified().await;
    ctrl.destroy();
    read.gate.notify_one();
    assert!(pending.await.unwrap().is_err());

    *f.before_load.lock().unwrap() = None;
    let mut wrong_settings = f.sample.get("settings").unwrap().clone();
    wrong_settings.as_object_mut().unwrap().insert("botId".to_owned(), json!("other_bot"));
    *f.service.settings.lock().unwrap() = wrong_settings;
    assert!(f.registry.invoke_live("bots:peers:settings", json!({ "botId": bot_id })).await.is_err());

    let mut wrong_detail = f.sample.get("detail").unwrap().clone();
    wrong_detail.as_object_mut().unwrap().insert("id".to_owned(), json!("other_exchange"));
    *f.service.detail.lock().unwrap() = wrong_detail;
    assert!(
        f.registry
            .invoke_live("bots:peers:exchange", json!({ "botId": bot_id, "exchangeId": exchange_id }))
            .await
            .is_err()
    );
    assert!(
        f.registry
            .invoke_live("bots:peers:evidence", json!({ "botId": bot_id, "exchangeId": exchange_id, "kind": "result" }))
            .await
            .is_err()
    );
}
