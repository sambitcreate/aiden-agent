//! port-of: main/services/aiden-remote-bot-routine-models.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::state::{AuthenticatedDevice, DeviceType};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::BOT_ROUTINE_MODELS_CONTRACT_REVISION;
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::bots::{RemoteBotRequestLifetime, RemoteBotRoutineModelsHost, RemoteBotsExtensions};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::router::{Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::support::{App, CountingRandom, token};

const BASE: &str = "/bots/bot_model/routine-models/routine_model";

struct ToggleDevices {
    caps: Vec<Capability>,
    negotiated: bool,
    allowed: AtomicBool,
}

impl Devices for ToggleDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        let ok = credential == token();
        let caps = self.caps.clone();
        let negotiated = self.negotiated;
        Box::pin(async move {
            if !ok {
                return Ok(None);
            }
            Ok(Some(AuthenticatedDevice {
                id: "phone_model".to_owned(),
                name: "iPhone".to_owned(),
                device_type: DeviceType::Iphone,
                capabilities: caps,
                accepts_bot_capabilities: negotiated,
                accepts_progress_capabilities: false,
                revoked: false,
            }))
        })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if !self.allowed.load(Ordering::SeqCst) {
            return Err(HostError::service(ErrorCode::CredentialRevoked, "Device revoked.", 403));
        }
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, _id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        let n = name.to_owned();
        Box::pin(async move { Ok(Some(n)) })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        _id: &'a str,
        _accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        let caps = self.caps.clone();
        Box::pin(async move { Ok(Some(caps)) })
    }
}

struct FakeRoutineModels {
    settings: Mutex<Value>,
    effects: AtomicUsize,
    receipts: Mutex<HashSet<String>>,
    before_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    after_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl FakeRoutineModels {
    fn new() -> Self {
        Self {
            settings: Mutex::new(json!({
                "botId": "bot_model",
                "routineId": "routine_model",
                "revision": "v1",
                "selection": { "mode": "inherit" },
                "updatedAt": 1,
            })),
            effects: AtomicUsize::new(0),
            receipts: Mutex::new(HashSet::new()),
            before_gate: Mutex::new(None),
            after_gate: Mutex::new(None),
        }
    }
}

impl RemoteBotRoutineModelsHost for FakeRoutineModels {
    fn list_routines(&self, bot_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let bid = bot_id.to_owned();
        Box::pin(async move {
            Ok(
                json!({ "botId": bid, "routines": [{ "id": "routine_model", "name": "Morning review", "kind": "scheduled" }] }),
            )
        })
    }
    fn resume_status(&self, _bot_id: &str) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Ok(json!({ "requiresUnknownCostAcknowledgement": false })) })
    }
    fn read(&self, _bot_id: &str, _routine_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let s = self.settings.lock().unwrap().clone();
        Box::pin(async move { Ok(s) })
    }
    fn catalog(&self, _bot_id: &str, _routine_id: &str) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Ok(json!({ "revision": "catalog1", "providers": [] })) })
    }
    fn read_runs(&self, _bot_id: &str, _routine_id: &str) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Ok(json!([])) })
    }
    fn save<'a>(
        &'a self,
        body: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let before = self.before_gate.lock().unwrap().take();
            if let Some((entered, release)) = before {
                entered.notify_one();
                release.notified().await;
            }
            lifetime.assert_current().await?;
            let mid = body.get("mutationId").and_then(Value::as_str).unwrap_or("").to_owned();
            let replayed = !self.receipts.lock().unwrap().insert(mid.clone());
            if !replayed {
                self.effects.fetch_add(1, Ordering::SeqCst);
                let mut s = self.settings.lock().unwrap();
                s.as_object_mut().unwrap().insert("revision", "v2".into());
                s.as_object_mut().unwrap().insert("selection", body.get("selection").unwrap().clone());
                s.as_object_mut().unwrap().insert("lastMutationId", mid.clone().into());
            }
            let after = self.after_gate.lock().unwrap().take();
            if let Some((entered, release)) = after {
                entered.notify_one();
                release.notified().await;
            }
            let current = self.settings.lock().unwrap().clone();
            Ok(json!({ "ok": true, "mutationId": mid, "replayed": replayed, "settings": current }))
        })
    }
}

fn all_caps() -> Vec<Capability> {
    vec![
        Capability::ServerRead,
        Capability::BotRead,
        Capability::BotWrite,
        Capability::ChatRead,
        Capability::BotRoutineModels,
    ]
}

fn make_router(devices: Arc<ToggleDevices>, port: Option<Arc<dyn RemoteBotRoutineModelsHost>>) -> Router {
    Router::new(RouterDeps {
        instance_id: "routine-model-test".to_owned(),
        display_name: Arc::new(|| "Host".to_owned()),
        app_version: "0.63.0".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices,
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 10_000),
        random: Arc::new(CountingRandom::default()),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    })
    .with_extensions(RouterExtensions {
        bots: RemoteBotsExtensions { routine_models: port, ..Default::default() },
        ..RouterExtensions::default()
    })
}

fn save_body(id: &str) -> Value {
    json!({
        "botId": "bot_model",
        "routineId": "routine_model",
        "mutationId": id,
        "expectedRevision": "v1",
        "catalogRevision": "catalog1",
        "selection": { "mode": "inherit" },
    })
}

/// ts: routine model routes require complete wiring, negotiation and current read/write grants
#[tokio::test]
async fn routine_model_routes_require_complete_wiring_negotiation_and_current_read_write_grants() {
    let fake = Arc::new(FakeRoutineModels::new());
    let port: Arc<dyn RemoteBotRoutineModelsHost> = fake.clone();
    for (p, negotiated, advertised) in
        [(Some(Arc::clone(&port)), true, true), (None, true, false), (Some(Arc::clone(&port)), false, false)]
    {
        let dev = Arc::new(ToggleDevices { caps: all_caps(), negotiated, allowed: AtomicBool::new(true) });
        let r = make_router(dev, p);
        let info = r.handle(App::authed("GET", "/server")).await.json().unwrap();
        let has = info
            .get("serverCapabilities")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|c| c.as_str() == Some("bot:routine-models")));
        assert_eq!(has, advertised);
    }

    let reader_dev = Arc::new(ToggleDevices {
        caps: vec![Capability::BotRead, Capability::ChatRead, Capability::BotRoutineModels],
        negotiated: true,
        allowed: AtomicBool::new(true),
    });
    let reader = make_router(reader_dev, Some(Arc::clone(&port)));
    assert_eq!(reader.handle(App::authed("GET", BASE)).await.status, 200);
    assert_eq!(reader.handle(App::authed("GET", &format!("{BASE}/runs"))).await.status, 200);
    assert_eq!(reader.handle(App::authed("GET", "/bots/bot_model/routine-models")).await.status, 200);
    assert_eq!(reader.handle(App::authed("GET", "/bots/bot_model/routine-resume-status")).await.status, 403);
    assert_eq!(reader.handle(App::authed("GET", &format!("{BASE}/catalog"))).await.status, 403);
    assert_eq!(
        reader.handle(App::authed("POST", BASE).json(&save_body("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e01"))).await.status,
        403
    );

    let hidden_dev = Arc::new(ToggleDevices {
        caps: vec![Capability::BotRead, Capability::BotWrite, Capability::BotRoutineModels],
        negotiated: true,
        allowed: AtomicBool::new(true),
    });
    let hidden = make_router(hidden_dev, Some(port));
    assert_eq!(hidden.handle(App::authed("GET", BASE)).await.status, 403);
    assert_eq!(fake.effects.load(Ordering::SeqCst), 0);
}

/// ts: a phone cannot author a grant or redirect its model save to another routine
#[tokio::test]
async fn a_phone_cannot_author_a_grant_or_redirect_its_model_save_to_another_routine() {
    let f = Arc::new(FakeRoutineModels::new());
    let dev = Arc::new(ToggleDevices { caps: all_caps(), negotiated: true, allowed: AtomicBool::new(true) });
    let r = make_router(dev, Some(Arc::clone(&f) as Arc<dyn RemoteBotRoutineModelsHost>));

    let mut forged = save_body("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e01");
    forged.as_object_mut().unwrap().insert("grant", json!({ "exactFingerprint": "forged" }));
    assert_eq!(r.handle(App::authed("POST", BASE).json(&forged)).await.status, 400);

    let mut other = save_body("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e02");
    other.as_object_mut().unwrap().insert("routineId", "other".into());
    assert_eq!(r.handle(App::authed("POST", BASE).json(&other)).await.status, 400);

    assert_eq!(r.handle(App::authed("GET", &format!("{BASE}?provider=other"))).await.status, 400);
    assert_eq!(f.effects.load(Ordering::SeqCst), 0);
}

/// ts: device revocation before grant publication prevents a late save
#[tokio::test]
async fn device_revocation_before_grant_publication_prevents_a_late_save() {
    let f = Arc::new(FakeRoutineModels::new());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.before_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let dev = Arc::new(ToggleDevices { caps: all_caps(), negotiated: true, allowed: AtomicBool::new(true) });
    let r = Arc::new(make_router(Arc::clone(&dev), Some(Arc::clone(&f) as Arc<dyn RemoteBotRoutineModelsHost>)));

    let r1 = Arc::clone(&r);
    let t = tokio::spawn(async move {
        r1.handle(App::authed("POST", BASE).json(&save_body("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e03"))).await
    });
    entered.notified().await;
    dev.allowed.store(false, Ordering::SeqCst);
    release.notify_one();
    assert_ne!(t.await.unwrap().status, 200);
    assert_eq!(f.effects.load(Ordering::SeqCst), 0);
}

/// ts: disconnect after publication retains one accepted grant and replays its same identity
#[tokio::test]
async fn disconnect_after_publication_retains_one_accepted_grant_and_replays_its_same_identity() {
    let f = Arc::new(FakeRoutineModels::new());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *f.after_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let dev = Arc::new(ToggleDevices { caps: all_caps(), negotiated: true, allowed: AtomicBool::new(true) });
    let r = Arc::new(make_router(dev, Some(Arc::clone(&f) as Arc<dyn RemoteBotRoutineModelsHost>)));

    let input = save_body("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e04");
    let r1 = Arc::clone(&r);
    let in1 = input.clone();
    let aborted = Arc::new(AtomicBool::new(false));
    let gone = aborted.clone();
    let request = App::authed("POST", BASE).json(&in1).with_aborted(Arc::new(move || gone.load(Ordering::SeqCst)));
    let t = tokio::spawn(async move { r1.handle(request).await });
    entered.notified().await;
    aborted.store(true, Ordering::SeqCst);
    release.notify_one();
    let _ = t.await.unwrap();

    let resp = r.handle(App::authed("POST", BASE).json(&input)).await;
    assert_eq!(resp.status, 200);
    let result = resp.json().unwrap();
    assert_eq!(result.get("mutationId").and_then(Value::as_str), Some("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e04"));
    assert_eq!(result.get("replayed").and_then(Value::as_bool), Some(true));
    assert_eq!(f.effects.load(Ordering::SeqCst), 1);
    let current = r.handle(App::authed("GET", BASE)).await.json().unwrap();
    assert_eq!(current.get("lastMutationId").and_then(Value::as_str), Some("6f1e7c52-8a0b-4d43-9c1e-0b8f3a2d4e04"));
}

/// ts: normative model settings, fallback and run evidence satisfy their closed wire schemas
#[test]
fn normative_model_settings_fallback_and_run_evidence_satisfy_their_closed_wire_schemas() {
    let fixture: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-routine-models.json"))
            .unwrap();
    assert_eq!(fixture["contractRevision"].as_u64(), Some(u64::from(BOT_ROUTINE_MODELS_CONTRACT_REVISION)));
    let spec: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    for (key, name) in [
        ("settings", "BotRoutineModelSettings"),
        ("inherit", "BotRoutineModelSettings"),
        ("save", "BotRoutineModelSave"),
        ("catalog", "BotRoutineModelCatalog"),
        ("result", "BotRoutineModelResult"),
        ("conflict", "BotRoutineModelResult"),
        ("runs", "BotRoutineModelRuns"),
        ("resumeStatus", "BotExecutionResumeStatus"),
        ("resume", "BotResumeRequest"),
        ("directory", "BotRoutineModelDirectory"),
    ] {
        let root = serde_json::json!({ "$ref": format!("#/components/schemas/{name}"), "components": spec["components"].clone() });
        let v = jsonschema::validator_for(&root).unwrap();
        assert!(v.is_valid(&fixture[key]), "{key} failed {name}");
    }
    let save_v = jsonschema::validator_for(&serde_json::json!({ "$ref": "#/components/schemas/BotRoutineModelSave", "components": spec["components"].clone() })).unwrap();
    let mut bad_save = fixture["save"].clone();
    bad_save.as_object_mut().unwrap().insert("privateBinding".to_owned(), serde_json::json!({ "provider": "forged" }));
    assert!(!save_v.is_valid(&bad_save));
    let validator = |name: &str| {
        jsonschema::validator_for(
            &serde_json::json!({ "$ref": format!("#/components/schemas/{name}"), "components": spec["components"].clone() }),
        )
        .unwrap()
    };
    let without = |value: &serde_json::Value, key: &str| {
        let mut value = value.clone();
        value.as_object_mut().unwrap().remove(key).unwrap();
        value
    };
    let resume = validator("BotResumeRequest");
    assert!(!resume.is_valid(&without(&fixture["resume"], "expectedCostReceiptId")));
    let mut leaked = fixture["resume"].clone();
    leaked["expectedCostReceiptId"] = "private-dispatch-id".into();
    assert!(!resume.is_valid(&leaked));
    let status = validator("BotExecutionResumeStatus");
    assert!(!status.is_valid(&without(&fixture["resumeStatus"], "costReceiptId")));
    assert!(!status.is_valid(&serde_json::json!({
        "requiresUnknownCostAcknowledgement": false, "costReceiptId": fixture["resumeStatus"]["costReceiptId"].clone(),
    })));
    let mut untimed = fixture["runs"].clone();
    untimed[0].as_object_mut().unwrap().remove("timezone").unwrap();
    assert!(!validator("BotRoutineModelRuns").is_valid(&untimed));
    assert_eq!(fixture["runs"][0]["submissionId"].as_str(), Some("9007199254740993"));
}
