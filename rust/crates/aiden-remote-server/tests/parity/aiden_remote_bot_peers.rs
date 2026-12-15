//! port-of: main/services/aiden-remote-bot-peers.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::state::{AuthenticatedDevice, DeviceType};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::BOT_PEERS_CONTRACT_REVISION;
use aiden_remote_proto::bot::session::{parse_bot_routine_notification_list, parse_bot_session};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::bots::open_work::{
    project_remote_bot_open_work, project_remote_bot_open_work_result, remote_bot_open_work_mutation_visible,
};
use aiden_remote_server::bots::{
    RemoteBotOpenWorkHost, RemoteBotPeersHost, RemoteBotRequestLifetime, RemoteBotSessionHost, RemoteBotsExtensions,
};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::router::{Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::bots_fixture::{Barrier, Port};
use crate::support::{App, CountingRandom, token};

fn peers_fixture() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-peers.json")).unwrap()
}

fn open_work_fixture() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-open-work.json")).unwrap()
}

struct MutableDevices {
    caps: Mutex<Vec<Capability>>,
    revoked: AtomicBool,
}

impl Devices for MutableDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        let ok = credential == token();
        let revoked = self.revoked.load(Ordering::SeqCst);
        let caps = self.caps.lock().unwrap().clone();
        Box::pin(async move {
            if !ok {
                return Ok(None);
            }
            Ok(Some(AuthenticatedDevice {
                id: "device-peers".to_owned(),
                name: "iPhone".to_owned(),
                device_type: DeviceType::Iphone,
                capabilities: caps,
                accepts_bot_capabilities: true,
                accepts_progress_capabilities: false,
                revoked,
            }))
        })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if self.revoked.load(Ordering::SeqCst) {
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
        let caps = self.caps.lock().unwrap().clone();
        Box::pin(async move { Ok(Some(caps)) })
    }
}

struct FakePeersPort {
    fixture: Value,
    ready: AtomicBool,
    effects: AtomicUsize,
    receipts: Mutex<HashSet<String>>,
    wrong_exchange_id: AtomicBool,
    before_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    after_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl FakePeersPort {
    fn new(fixture: Value) -> Self {
        Self {
            fixture,
            ready: AtomicBool::new(true),
            effects: AtomicUsize::new(0),
            receipts: Mutex::new(HashSet::new()),
            wrong_exchange_id: AtomicBool::new(false),
            before_gate: Mutex::new(None),
            after_gate: Mutex::new(None),
        }
    }
}

impl RemoteBotPeersHost for FakePeersPort {
    fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    fn settings(&self, _bot_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let v = self.fixture.get("settings").unwrap().clone();
        Box::pin(async move { Ok(v) })
    }
    fn catalog(&self, _bot_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let v = self.fixture.get("catalog").unwrap().clone();
        Box::pin(async move { Ok(v) })
    }
    fn exchanges(&self, _bot_id: &str) -> BoxFut<'_, HostResult<Value>> {
        let v = self.fixture.get("exchanges").unwrap().clone();
        Box::pin(async move { Ok(v) })
    }
    fn exchange(&self, _bot_id: &str, _exchange_id: &str) -> BoxFut<'_, HostResult<Option<Value>>> {
        let mut v = self.fixture.get("detail").unwrap().clone();
        if self.wrong_exchange_id.load(Ordering::SeqCst) {
            v.as_object_mut().unwrap().insert("id", "other_exchange".into());
        }
        Box::pin(async move { Ok(Some(v)) })
    }
    fn evidence(&self, _bot_id: &str, _exchange_id: &str, _kind: &str) -> BoxFut<'_, HostResult<Option<Value>>> {
        let v = self.fixture.get("evidence").unwrap().clone();
        Box::pin(async move { Ok(Some(v)) })
    }
    fn mutate<'a>(
        &'a self,
        _bot_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let before = self.before_gate.lock().unwrap().take();
            if let Some((entered, release)) = before {
                entered.notify_one();
                release.notified().await;
            }
            lifetime.assert_current().await?;
            let mid = command.get("mutationId").and_then(Value::as_str).unwrap_or("").to_owned();
            let replayed = !self.receipts.lock().unwrap().insert(mid.clone());
            if !replayed {
                self.effects.fetch_add(1, Ordering::SeqCst);
            }
            let after = self.after_gate.lock().unwrap().take();
            if let Some((entered, release)) = after {
                entered.notify_one();
                release.notified().await;
            }
            Ok(json!({
                "ok": true,
                "mutationId": mid,
                "replayed": replayed,
                "snapshot": self.fixture.get("settings").unwrap().clone(),
            }))
        })
    }
    fn stop<'a>(
        &'a self,
        _bot_id: &'a str,
        _exchange_id: &'a str,
        command: &'a Value,
        lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            lifetime.assert_current().await?;
            let mut v = self.fixture.get("stopAccepted").unwrap().clone();
            v.as_object_mut().unwrap().insert("mutationId", command.get("mutationId").unwrap().clone());
            Ok(v)
        })
    }
}

fn all_caps() -> Vec<Capability> {
    vec![
        Capability::ServerRead,
        Capability::BotRead,
        Capability::BotWrite,
        Capability::ChatRead,
        Capability::BotPeers,
        Capability::BotOpenWork,
    ]
}

fn make_router(
    devices: Arc<MutableDevices>,
    peers: Option<Arc<dyn RemoteBotPeersHost>>,
    open_work: Option<Arc<dyn RemoteBotOpenWorkHost>>,
    sessions: Option<Arc<dyn RemoteBotSessionHost>>,
) -> Router {
    Router::new(RouterDeps {
        instance_id: "peer-contract-test".to_owned(),
        display_name: Arc::new(|| "Host".to_owned()),
        app_version: "0.64.0".to_owned(),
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
        bots: RemoteBotsExtensions { peers, open_work, sessions, ..Default::default() },
        ..RouterExtensions::default()
    })
}

/// ts: peer readiness and grants distinguish owner metadata from conversation content
#[tokio::test]
async fn peer_readiness_and_grants_distinguish_owner_metadata_from_conversation_content() {
    let fixture = peers_fixture();
    assert_eq!(
        f64::from(BOT_PEERS_CONTRACT_REVISION),
        fixture.get("contractRevision").and_then(Value::as_f64).unwrap()
    );
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap();
    let base = format!("/bots/{bot_id}");
    let port = Arc::new(FakePeersPort::new(fixture.clone()));
    let devices = Arc::new(MutableDevices {
        caps: Mutex::new(vec![Capability::ServerRead, Capability::BotRead, Capability::BotPeers]),
        revoked: AtomicBool::new(false),
    });
    let r = make_router(devices, Some(Arc::clone(&port) as Arc<dyn RemoteBotPeersHost>), None, None);

    let info = r.handle(App::authed("GET", "/server")).await.json().unwrap();
    assert!(
        info.get("serverCapabilities")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|c| c.as_str() == Some("bot:peers"))
    );
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peers"))).await.status, 200);
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peers/catalog"))).await.status, 200);
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peer-exchanges"))).await.status, 403);
    assert_eq!(
        r.handle(App::authed("POST", &format!("{base}/peers")).json(fixture.get("approve").unwrap())).await.status,
        403
    );
    assert_eq!(port.effects.load(Ordering::SeqCst), 0);

    port.ready.store(false, Ordering::SeqCst);
    let info2 = r.handle(App::authed("GET", "/server")).await.json().unwrap();
    assert!(
        !info2
            .get("serverCapabilities")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|c| c.as_str() == Some("bot:peers"))
    );
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peers"))).await.status, 404);
}

/// ts: HTTP peer controls bind path resources and reject extra authority fields before effects
#[tokio::test]
async fn http_peer_controls_bind_path_resources_and_reject_extra_authority_fields_before_effects() {
    let fixture = peers_fixture();
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap();
    let base = format!("/bots/{bot_id}");
    let port = Arc::new(FakePeersPort::new(fixture.clone()));
    let devices = Arc::new(MutableDevices { caps: Mutex::new(all_caps()), revoked: AtomicBool::new(false) });
    let r = make_router(devices, Some(Arc::clone(&port) as Arc<dyn RemoteBotPeersHost>), None, None);

    let mut bad1 = fixture.get("approve").unwrap().clone();
    bad1.as_object_mut().unwrap().insert("botId", "other_bot".into());
    assert_eq!(r.handle(App::authed("POST", &format!("{base}/peers")).json(&bad1)).await.status, 400);

    let mut bad2 = fixture.get("approve").unwrap().clone();
    bad2.as_object_mut().unwrap().insert("origin", json!({ "botId": bot_id }));
    assert_eq!(r.handle(App::authed("POST", &format!("{base}/peers")).json(&bad2)).await.status, 400);

    assert_eq!(
        r.handle(App::authed("POST", &format!("{base}/peer-exchanges/other/stop")).json(fixture.get("stop").unwrap()))
            .await
            .status,
        400
    );
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peers/catalog?account=other"))).await.status, 400);
    assert_eq!(port.effects.load(Ordering::SeqCst), 0);

    let ev = r
        .handle(App::authed("GET", &format!("{base}/peer-exchanges/exchange_one/evidence/source")))
        .await
        .json()
        .unwrap();
    assert_eq!(&ev, fixture.get("evidence").unwrap());

    port.wrong_exchange_id.store(true, Ordering::SeqCst);
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/peer-exchanges/exchange_one"))).await.status, 500);
}

/// ts: authorization lost before acceptance prevents effects, while loss after acceptance preserves same-request retry
#[tokio::test]
async fn authorization_lost_before_acceptance_prevents_effects_while_loss_after_acceptance_preserves_same_request_retry()
 {
    let fixture = peers_fixture();
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap().to_owned();
    let base = format!("/bots/{bot_id}");
    let port = Arc::new(FakePeersPort::new(fixture.clone()));
    let devices = Arc::new(MutableDevices { caps: Mutex::new(all_caps()), revoked: AtomicBool::new(false) });
    let r =
        Arc::new(make_router(Arc::clone(&devices), Some(Arc::clone(&port) as Arc<dyn RemoteBotPeersHost>), None, None));

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *port.before_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
    let r1 = Arc::clone(&r);
    let url = format!("{base}/peers");
    let body = fixture.get("approve").unwrap().clone();
    let t1 = tokio::spawn(async move { r1.handle(App::authed("POST", &url).json(&body)).await });
    entered.notified().await;
    devices.caps.lock().unwrap().retain(|c| *c != Capability::BotWrite);
    release.notify_one();
    assert_eq!(t1.await.unwrap().status, 403);
    assert_eq!(port.effects.load(Ordering::SeqCst), 0);

    *devices.caps.lock().unwrap() = all_caps();
    let entered2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());
    *port.after_gate.lock().unwrap() = Some((Arc::clone(&entered2), Arc::clone(&release2)));
    let r2 = Arc::clone(&r);
    let url2 = format!("{base}/peers");
    let body2 = fixture.get("approve").unwrap().clone();
    let t2 = tokio::spawn(async move { r2.handle(App::authed("POST", &url2).json(&body2)).await });
    entered2.notified().await;
    devices.caps.lock().unwrap().retain(|c| *c != Capability::BotPeers);
    release2.notify_one();
    let lost = t2.await.unwrap();
    assert_eq!(lost.status, 409);
    assert_eq!(
        lost.json().unwrap().get("error").unwrap().get("code").and_then(Value::as_str),
        Some("idempotency_in_flight")
    );
    assert_eq!(port.effects.load(Ordering::SeqCst), 1);

    *devices.caps.lock().unwrap() = all_caps();
    let replay = r
        .handle(App::authed("POST", &format!("{base}/peers")).json(fixture.get("approve").unwrap()))
        .await
        .json()
        .unwrap();
    assert_eq!(replay.get("replayed").and_then(Value::as_bool), Some(true));
    assert_eq!(replay.get("mutationId"), fixture.get("approve").unwrap().get("mutationId"));
    assert_eq!(port.effects.load(Ordering::SeqCst), 1);
}

/// ts: non-peer clients receive closed Open work shapes and cannot guess hidden peer mutations or evidence
#[tokio::test]
async fn non_peer_clients_receive_closed_open_work_shapes_and_cannot_guess_hidden_peer_mutations_or_evidence() {
    let fixture = peers_fixture();
    let open = open_work_fixture();
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap();
    let base = format!("/bots/{bot_id}");
    let mut visible = open.get("item").unwrap().clone();
    visible.as_object_mut().unwrap().get_mut("links").unwrap().as_array_mut().unwrap().push(json!({
        "kind": "peer", "exchangeId": "exchange_one", "peerBotId": "bot_researcher"
    }));
    let mut hidden = visible.clone();
    hidden.as_object_mut().unwrap().insert("id", "peer_work".into());
    hidden.as_object_mut().unwrap().insert(
        "source",
        json!({
            "kind": "peer", "exchangeId": "exchange_one", "role": "incoming", "peerBotId": "bot_researcher"
        }),
    );
    let snap = json!({
        "botId": bot_id,
        "revision": "work_latest",
        "items": [visible.clone(), hidden.clone()],
        "undo": [{ "mutationId": fixture.get("approve").unwrap().get("mutationId").unwrap(), "itemId": "peer_work", "expectedRevision": hidden.get("revision").unwrap(), "expiresAt": 999999 }],
    });
    let projected = project_remote_bot_open_work(&snap, false);
    let items = projected.get("items").and_then(Value::as_array).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].get("id"), visible.get("id"));
    let links = |item: &Value| item.get("links").and_then(Value::as_array).cloned().unwrap();
    let peer = |link: &Value| link.get("kind").and_then(Value::as_str) == Some("peer");
    assert!(!links(&items[0]).iter().any(peer));
    // The projection never edits the host's own snapshot.
    assert_eq!(snap.get("items").and_then(Value::as_array).unwrap().len(), 2);
    assert!(links(&snap.get("items").and_then(Value::as_array).unwrap()[0]).iter().any(peer));
    assert_eq!(projected.get("undo").and_then(Value::as_array).unwrap().len(), 0);
    assert!(!remote_bot_open_work_mutation_visible(
        &snap,
        &json!({
            "action": "undo", "mutationId": fixture.get("stop").unwrap().get("mutationId").unwrap(),
            "expectedRevision": hidden.get("revision").unwrap(),
            "undoOf": fixture.get("approve").unwrap().get("mutationId").unwrap(),
        })
    ));
    assert_eq!(
        project_remote_bot_open_work_result(
            &json!({ "ok": false, "code": "stale", "error": "Changed", "snapshot": snap.clone() }),
            false
        ),
        json!({ "ok": false, "code": "stale", "error": "Changed", "snapshot": projected.clone() })
    );

    struct StaticOpenWork {
        snap: Value,
        effects: AtomicUsize,
        reads: AtomicUsize,
    }
    impl RemoteBotOpenWorkHost for StaticOpenWork {
        fn snapshot(&self, _: &str) -> BoxFut<'_, HostResult<Value>> {
            let s = self.snap.clone();
            Box::pin(async move { Ok(s) })
        }
        fn mutate_by_person<'a>(&'a self, _: &'a str, _: &'a Value) -> BoxFut<'a, HostResult<Value>> {
            self.effects.fetch_add(1, Ordering::SeqCst);
            let s = self.snap.clone();
            Box::pin(async move { Ok(json!({ "ok": true, "mutationId": "unused", "replayed": false, "snapshot": s })) })
        }
        fn evidence(&self, _: &str, _: &str, _: &str) -> BoxFut<'_, HostResult<Option<Value>>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        }
    }
    let ow = Arc::new(StaticOpenWork { snap, effects: AtomicUsize::new(0), reads: AtomicUsize::new(0) });
    let mut caps = all_caps();
    caps.retain(|c| *c != Capability::BotPeers);
    let devices = Arc::new(MutableDevices { caps: Mutex::new(caps), revoked: AtomicBool::new(false) });
    let peers: Arc<dyn RemoteBotPeersHost> = Arc::new(FakePeersPort::new(fixture.clone()));
    let r = make_router(devices, Some(peers), Some(Arc::clone(&ow) as Arc<dyn RemoteBotOpenWorkHost>), None);

    assert_eq!(r.handle(App::authed("GET", &format!("{base}/open-work"))).await.json().unwrap(), projected);
    assert_eq!(
        r.handle(App::authed("POST", &format!("{base}/open-work")).json(&json!({
            "action": "stop", "mutationId": fixture.get("stop").unwrap().get("mutationId").unwrap(),
            "id": "peer_work", "expectedRevision": hidden.get("revision").unwrap()
        })))
        .await
        .status,
        404
    );
    assert_eq!(r.handle(App::authed("GET", &format!("{base}/open-work/peer_work/evidence/source"))).await.status, 404);
    assert_eq!(ow.effects.load(Ordering::SeqCst), 0);
    assert_eq!(ow.reads.load(Ordering::SeqCst), 0);
}

/// The TS `{ session, routineNotificationFeed }` literal, held at a barrier.
fn held_sessions(session: Value, feed: Value) -> (Arc<Port>, Barrier) {
    let port =
        Port::new(&["proactive"], move |name, _| Ok(if name == "session" { session.clone() } else { feed.clone() }));
    let hold = Barrier::default();
    *port.gate.lock().unwrap() = Some(hold.clone());
    (port, hold)
}

/// ts: peer session and notification reads recheck current opt-in before publishing a late result
#[tokio::test]
async fn peer_session_and_notification_reads_recheck_current_opt_in_before_publishing_a_late_result() {
    let fixture = peers_fixture();
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap();
    let base = format!("/bots/{bot_id}");
    for kind in ["session", "feed"] {
        let session = json!({
            "botId": bot_id, "epoch": "e1", "seq": 1, "state": "idle", "interrupted": false,
            "entries": [fixture.get("peerEntry").unwrap().clone()], "hasOlder": false, "question": null, "approval": null
        });
        let feed = json!({
            "notifications": [fixture.get("peerNotification").unwrap().clone()],
            "now": fixture.get("peerNotification").unwrap().get("finishedAt").unwrap().clone(),
        });
        let (sh, hold) = held_sessions(session, feed);
        let devices = Arc::new(MutableDevices { caps: Mutex::new(all_caps()), revoked: AtomicBool::new(false) });
        let peers: Arc<dyn RemoteBotPeersHost> = Arc::new(FakePeersPort::new(fixture.clone()));
        let r = Arc::new(make_router(Arc::clone(&devices), Some(peers), None, Some(sh)));
        let path = if kind == "session" { format!("{base}/session") } else { "/bots/routine-notifications".to_owned() };
        let r1 = Arc::clone(&r);
        let t = tokio::spawn(async move { r1.handle(App::authed("GET", &path)).await });
        hold.entered().await;
        devices.caps.lock().unwrap().retain(|c| *c != Capability::BotPeers);
        hold.release();
        let resp = t.await.unwrap();
        assert_eq!(resp.status, 200);
        let body = resp.json().unwrap();
        let arr = if kind == "session" {
            body.get("entries").and_then(Value::as_array).unwrap()
        } else {
            body.get("notifications").and_then(Value::as_array).unwrap()
        };
        assert!(arr.is_empty());
    }
}

/// ts: held Bot reads refuse projections whose separate grants were removed before publication
#[tokio::test]
async fn held_bot_reads_refuse_projections_whose_separate_grants_were_removed_before_publication() {
    let fixture = peers_fixture();
    let bot_id = fixture.get("settings").unwrap().get("botId").and_then(Value::as_str).unwrap();
    let base = format!("/bots/{bot_id}");
    let cases = [
        ("session", Capability::BotAccessRequests),
        ("session", Capability::BotPlans),
        ("session", Capability::BotAllowed),
        ("feed", Capability::BotAccessRequests),
        ("feed", Capability::BotMessaging),
    ];
    for (kind, cap) in cases {
        let session = json!({
            "botId": bot_id, "epoch": "e1", "seq": 1, "state": "idle", "interrupted": false,
            "entries": [], "hasOlder": false, "question": null, "approval": null
        });
        let feed = json!({
            "notifications": [],
            "now": fixture.get("peerNotification").unwrap().get("finishedAt").unwrap().clone(),
        });
        let (sh, hold) = held_sessions(session, feed);
        let mut caps = all_caps();
        caps.push(cap);
        let devices = Arc::new(MutableDevices { caps: Mutex::new(caps), revoked: AtomicBool::new(false) });
        let peers: Arc<dyn RemoteBotPeersHost> = Arc::new(FakePeersPort::new(fixture.clone()));
        let r = Arc::new(make_router(Arc::clone(&devices), Some(peers), None, Some(sh)));
        let path = if kind == "session" { format!("{base}/session") } else { "/bots/routine-notifications".to_owned() };
        let r1 = Arc::clone(&r);
        let t = tokio::spawn(async move { r1.handle(App::authed("GET", &path)).await });
        hold.entered().await;
        *devices.caps.lock().unwrap() = all_caps();
        hold.release();
        let resp = t.await.unwrap();
        assert_eq!(resp.status, 403);
        assert_eq!(
            resp.json().unwrap().get("error").unwrap().get("code").and_then(Value::as_str),
            Some("capability_denied")
        );
    }
}

/// ts: normative peer schemas are closed and restrict final markers, notification kinds and large evidence IDs
#[test]
fn normative_peer_schemas_are_closed_and_restrict_final_markers_notification_kinds_and_large_evidence_ids() {
    let fixture = peers_fixture();
    let spec: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    for (key, schema) in [
        ("settings", "BotPeerSettings"),
        ("catalog", "BotPeerCatalog"),
        ("approve", "BotPeerMutation"),
        ("describe", "BotPeerMutation"),
        ("revoke", "BotPeerMutation"),
        ("accepted", "BotPeerMutationResult"),
        ("conflict", "BotPeerMutationResult"),
        ("exchanges", "BotPeerExchangeList"),
        ("detail", "BotPeerExchangeDetail"),
        ("waiting", "BotPeerExchangeDetail"),
        ("stop", "BotPeerStopMutation"),
        ("stopAccepted", "BotPeerStopResult"),
        ("stopped", "BotPeerStopResult"),
        ("evidence", "BotPeerEvidence"),
        ("peerEntry", "BotSessionEntry"),
        ("peerFinalEntry", "BotSessionEntry"),
    ] {
        let root = serde_json::json!({ "$ref": format!("#/components/schemas/{schema}"), "components": spec["components"].clone() });
        let v = jsonschema::validator_for(&root).unwrap();
        let val: serde_json::Value = serde_json::from_str(&aiden_json::to_string(fixture.get(key).unwrap())).unwrap();
        assert!(v.is_valid(&val), "{key} failed {schema}");
        let mut with_extra = val;
        with_extra.as_object_mut().unwrap().insert("privateAuthority".to_owned(), serde_json::json!("caller choice"));
        assert!(!v.is_valid(&with_extra), "{key} must reject privateAuthority");
    }
    let feed = json!({
        "notifications": [fixture.get("peerNotification").unwrap().clone()],
        "now": fixture.get("peerNotification").unwrap().get("finishedAt").unwrap().clone(),
    });
    let validator = |schema: &str| {
        jsonschema::validator_for(
            &serde_json::json!({ "$ref": format!("#/components/schemas/{schema}"), "components": spec["components"].clone() }),
        )
        .unwrap()
    };
    let wire = |value: &Value| -> serde_json::Value { serde_json::from_str(&aiden_json::to_string(value)).unwrap() };
    let mut unfinished = wire(fixture.get("peerEntry").unwrap());
    unfinished["final"] = true.into();
    assert!(!validator("BotSessionEntry").is_valid(&unfinished));
    let feed_schema = validator("BotRoutineNotificationList");
    assert!(feed_schema.is_valid(&wire(&feed)));
    let mut forged = wire(&feed);
    forged["notifications"][0]["routineId"] = "fake_routine".into();
    assert!(!feed_schema.is_valid(&forged));
    assert_eq!(parse_bot_routine_notification_list(&feed).unwrap(), feed);
    let mut bad_notif = fixture.get("peerNotification").unwrap().clone();
    bad_notif.as_object_mut().unwrap().insert("status", "succeeded".into());
    assert!(
        parse_bot_routine_notification_list(&json!({
            "notifications": [bad_notif],
            "now": fixture.get("peerNotification").unwrap().get("finishedAt").unwrap().clone(),
        }))
        .is_err()
    );

    let session = json!({
        "botId": fixture.get("settings").unwrap().get("botId").unwrap(),
        "epoch": "peer_epoch", "seq": 1, "state": "idle", "interrupted": false,
        "entries": [fixture.get("peerEntry").unwrap().clone(), fixture.get("peerFinalEntry").unwrap().clone()],
        "hasOlder": false, "question": null, "approval": null,
    });
    assert_eq!(parse_bot_session(&session).unwrap().get("entries"), session.get("entries"));
    let mut bad_entry = fixture.get("peerEntry").unwrap().clone();
    bad_entry.as_object_mut().unwrap().insert("final", true.into());
    let mut bad_session = session;
    bad_session.as_object_mut().unwrap().insert("entries", json!([bad_entry]));
    assert!(parse_bot_session(&bad_session).is_err());
}
