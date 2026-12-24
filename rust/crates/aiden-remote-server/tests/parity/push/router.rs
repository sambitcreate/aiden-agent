//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The five push routes over the real router, registry and push service, with a recording relay.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::{ChatStore, ChatStoreOptions};
use aiden_json::{Value, json};
use aiden_remote_crypto::OsRandom;
use aiden_remote_host::host_runs::{HostRunState, HostRunSummary};
use aiden_remote_host::ports::HostRunsPort;
use aiden_remote_host::state::{AgentAccess, DeviceType, IssueDeviceInput, StateRegistry};
use aiden_remote_host::streams::{StreamOptions, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{ChatService, ChatServiceDeps};
use aiden_remote_server::http::Reply;
use aiden_remote_server::push::{
    PushChats, PushOutcome, PushRoutes, PushSender, PushService, PushServiceDeps, RelaySendRequest,
};
use aiden_remote_server::router::{Request, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use super::events::summary;
use crate::support::{
    CountingRandom, FakeModels, FakeTurns, error_code, issue_input, memory_registry, seed_chat, text,
};

const NOW: i64 = 1_795_327_700_000;

/// A relay that is set up or not, and what it was asked to send.
#[derive(Default)]
struct Relay {
    configured: AtomicBool,
    sent: Mutex<Vec<(&'static str, String)>>,
}

impl PushSender for Relay {
    fn is_configured(&self) -> bool {
        self.configured.load(Ordering::SeqCst)
    }

    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
        self.sent.lock().unwrap().push((request.kind(), request.token().to_owned()));
        Box::pin(async { PushOutcome::Sent })
    }
}

/// Routes over an empty registry and a relay that is set up.
pub fn configured_routes() -> Arc<PushRoutes> {
    let relay = Relay { configured: AtomicBool::new(true), ..Relay::default() };
    PushRoutes::new(service_over(memory_registry(Arc::new(AtomicI64::new(NOW))), Arc::new(relay)))
}

fn service_over(registry: Arc<StateRegistry>, relay: Arc<Relay>) -> PushService {
    PushService::new(PushServiceDeps {
        registry,
        sender: relay,
        random: Arc::new(OsRandom),
        now: Arc::new(|| NOW),
        instance_id: "inst-push-1".to_owned(),
    })
}

/// `run-99` works on the visible chat until told otherwise; `run-terminal` ended there.
struct Runs {
    chat_id: String,
    working: AtomicBool,
}

impl HostRunsPort for Runs {
    fn epoch(&self) -> String {
        "epoch".to_owned()
    }

    fn chat_id_for_run(&self, run_id: &str) -> HostResult<String> {
        match run_id {
            "run-99" | "run-terminal" => Ok(self.chat_id.clone()),
            "run-hidden" => Ok("chat-hidden".to_owned()),
            _ => Err(HostError::service(ErrorCode::NotFound, "Run not found.", 404)),
        }
    }

    fn is_run_active(&self, run_id: &str) -> bool {
        run_id == "run-99" && self.working.load(Ordering::SeqCst)
    }
}

struct Visible;

impl PushChats for Visible {
    fn visible_title<'a>(&'a self, _: &'a str) -> BoxFut<'a, Option<String>> {
        Box::pin(async { Some("Build fix".to_owned()) })
    }
}

struct Host {
    router: Router,
    registry: Arc<StateRegistry>,
    relay: Arc<Relay>,
    runs: Arc<Runs>,
    service: PushService,
    _dir: tempfile::TempDir,
}

impl Host {
    fn new(configured: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("chats")).unwrap();
        let store = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
        let runs = Arc::new(Runs { chat_id: seed_chat(&store, "workspace-1", 0), working: AtomicBool::new(true) });
        let streams = StreamService::new(StreamOptions::new(
            Arc::new(|| NOW),
            Arc::new(|_, _| false),
            Arc::new(|_, _, _, _| false),
        ))
        .unwrap();
        let chats = ChatService::new(ChatServiceDeps {
            store,
            streams: streams.clone(),
            models: Arc::new(FakeModels),
            turns: Arc::new(FakeTurns::default()),
            now: Arc::new(|| NOW),
            random: Arc::new(CountingRandom::default()),
            uuid: Arc::new(|| "00000001".to_owned()),
        })
        .unwrap();
        let registry = memory_registry(Arc::new(AtomicI64::new(NOW)));
        let relay = Arc::new(Relay { configured: AtomicBool::new(configured), ..Relay::default() });
        let service = service_over(registry.clone(), relay.clone());
        let router = Router::new(RouterDeps {
            instance_id: "inst-push-1".to_owned(),
            display_name: Arc::new(|| "Mac Studio".to_owned()),
            app_version: "0.73.0".to_owned(),
            platform: None,
            host_platform: "darwin",
            host_kind: "desktop",
            connection_mode: Arc::new(|| "lan".to_owned()),
            devices: registry.clone(),
            pairing: None,
            chats: Some(Arc::new(chats)),
            streams: Some(streams),
            workspaces: None,
            models: None,
            usage: None,
            now: Arc::new(|| NOW),
            random: Arc::new(CountingRandom::default()),
            log: Arc::new(|_| {}),
            sse: SseTiming::default(),
            shutdown: CancellationToken::new(),
        })
        .with_extensions(RouterExtensions {
            push: Some(PushRoutes::new(service.clone())),
            host_runs: Some(runs.clone()),
            ..RouterExtensions::default()
        });
        Self { router, registry, relay, runs, service, _dir: dir }
    }

    /// Pairs a phone and returns its credential.
    async fn pair(&self, name: &str, kind: DeviceType) -> String {
        let input = IssueDeviceInput { accepts_progress_capabilities: true, ..issue_input(name, kind) };
        self.registry.issue_device(input).await.unwrap().credential
    }

    async fn send(&self, credential: &str, call: &str, key: Option<&str>, body: Option<&Value>) -> Reply {
        let (method, path) = call.split_once(' ').unwrap();
        let mut request = Request::new(method, &format!("/api/aiden/v1{path}"))
            .header("authorization", &format!("Bearer {credential}"))
            .header("aiden-protocol-version", "1");
        if let Some(key) = key {
            request = request.header("idempotency-key", key);
        }
        self.router.handle(if let Some(body) = body { request.json(body) } else { request }).await
    }

    async fn negotiate(&self, credential: &str, grants: &[&str]) -> u16 {
        self.send(credential, "POST /device/capabilities", None, Some(&json!({ "accepts": grants }))).await.status
    }

    fn sent(&self) -> Vec<(&'static str, String)> {
        self.relay.sent.lock().unwrap().clone()
    }
}

fn registration(token: &str) -> Value {
    json!({
        "platform": "ios",
        "apnsEnvironment": "production",
        "token": token,
        "previewKey": base64::engine::general_purpose::STANDARD.encode([9u8; 32]),
        "preferences": {
            "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
            "scheduledTasks": true, "showMessageText": true
        }
    })
}

fn header<'a>(reply: &'a Reply, name: &str) -> Option<&'a str> {
    reply.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

const PUSH: &str = "PUT /device/push";
const STOP: &str = "DELETE /device/push";
const TEST: &str = "POST /device/push/test";
const FOLLOW: &str = "PUT /device/push/live-activities/run-99";

/// ts: revision 76 push registration routes require push:alerts, Idempotency-Key, and enforce 409 before registration
#[tokio::test]
async fn push_routes_require_the_grant_a_key_and_a_registration() {
    let host = Host::new(true);
    let phone = host.pair("iPhone", DeviceType::Iphone).await;
    let wanted = registration(&"d".repeat(64));
    let live = json!({ "token": "e".repeat(64) });

    assert_eq!(host.send(&phone, PUSH, Some("push-key-00000001"), Some(&wanted)).await.status, 403);
    assert_eq!(host.negotiate(&phone, &["push:alerts", "runs:observe"]).await, 200);

    let mut wire_environment = wanted.clone();
    wire_environment.as_object_mut().unwrap().insert("environment", "production".into());
    assert_eq!(host.send(&phone, PUSH, Some("push-key-00000001b"), Some(&wire_environment)).await.status, 400);
    assert_eq!(host.send(&phone, TEST, Some("push-key-00000002"), None).await.status, 409);
    let refused = host.send(&phone, FOLLOW, Some("push-key-00000002la"), Some(&live)).await;
    assert_eq!((refused.status, &*error_code(&refused)), (409, "push_not_enabled"));

    // Live Activities exist on iOS only.
    let android = host.pair("Pixel", DeviceType::Android).await;
    assert_eq!(host.negotiate(&android, &["push:alerts", "runs:observe"]).await, 200);
    let mut pixel = registration("fcm-token-android-1234567890");
    pixel.as_object_mut().unwrap().insert("platform", "android".into());
    pixel.as_object_mut().unwrap().remove("apnsEnvironment");
    assert_eq!(host.send(&android, PUSH, Some("push-key-android-0001"), Some(&pixel)).await.status, 200);
    let refused = host.send(&android, FOLLOW, Some("push-key-android-0002"), Some(&live)).await;
    assert_eq!((refused.status, &*error_code(&refused)), (400, "invalid_request"));
    assert_eq!(host.send(&android, STOP, Some("push-key-android-0003"), None).await.status, 200);

    assert_eq!(host.send(&phone, PUSH, None, Some(&wanted)).await.status, 400);
    let registered = host.send(&phone, PUSH, Some("push-key-00000003"), Some(&wanted)).await;
    assert_eq!(registered.status, 200);
    let registered = registered.json().unwrap();
    assert_eq!(registered.get("enabled"), Some(&true.into()));
    let pairing = text(&registered, "pairing");
    assert!(pairing.len() == 16 && pairing.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    let replay = host.send(&phone, PUSH, Some("push-key-00000003"), Some(&wanted)).await;
    assert_eq!((replay.status, replay.json().unwrap()), (200, registered));
    let other = registration(&"f".repeat(64));
    assert_eq!(host.send(&phone, PUSH, Some("push-key-00000003"), Some(&other)).await.status, 409);

    // The same key sends one test alert, at once or later.
    let test = || host.send(&phone, TEST, Some("push-key-00000004"), None);
    let (first, second) = tokio::join!(test(), test());
    assert_eq!((first.status, second.status, test().await.status), (202, 202, 202));
    while host.sent().is_empty() {
        tokio::task::yield_now().await;
    }
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert_eq!(host.sent(), [("test", "d".repeat(64))]);

    let hidden = "PUT /device/push/live-activities/run-hidden";
    assert_eq!(host.send(&phone, hidden, Some("push-key-00000005h"), Some(&live)).await.status, 404);
    let ended = "PUT /device/push/live-activities/run-terminal";
    let ended = host.send(&phone, ended, Some("push-key-00000005t"), Some(&live)).await;
    assert_eq!((ended.status, &*error_code(&ended)), (404, "run_gone"));

    let follow = || host.send(&phone, FOLLOW, Some("push-key-00000005"), Some(&live));
    let followed = follow().await;
    assert_eq!(followed.status, 204);
    assert_eq!(header(&followed, "aiden-protocol-version"), Some("1"));
    assert_eq!(header(&followed, "cache-control"), Some("no-store"));
    host.runs.working.store(false, Ordering::SeqCst);
    assert_eq!(follow().await.status, 204, "a retry still gets its first answer");
    host.runs.working.store(true, Ordering::SeqCst);

    // Stopping, then following again and turning push off, both leave no Live Activity behind.
    let finish = async |sequence: f64| {
        host.relay.sent.lock().unwrap().clear();
        let state = if sequence > 2.0 { HostRunState::Done } else { HostRunState::NeedsInput };
        let run = HostRunSummary { run_id: "run-99".to_owned(), state, last_sequence: sequence, ..summary() };
        host.service.note_run_change(&run, false, Arc::new(Visible), &|_| None).await;
        host.sent().into_iter().map(|(kind, _)| kind).collect::<Vec<_>>()
    };
    assert_eq!(finish(1.0).await, ["live_activity"]);
    let unfollow = "DELETE /device/push/live-activities/run-99";
    let unfollowed = host.send(&phone, unfollow, Some("push-key-00000006"), None).await;
    assert_eq!((unfollowed.status, header(&unfollowed, "aiden-protocol-version")), (204, Some("1")));
    assert!(finish(2.0).await.is_empty());

    assert_eq!(host.send(&phone, FOLLOW, Some("push-key-00000006b"), Some(&live)).await.status, 204);
    let stopped = host.send(&phone, STOP, Some("push-key-00000007"), None).await;
    assert_eq!((stopped.status, stopped.json().unwrap()), (200, json!({ "enabled": false })));
    assert!(host.registry.list_push_devices().await.unwrap().is_empty());
    assert_eq!(host.send(&phone, PUSH, Some("push-key-00000008"), Some(&wanted)).await.status, 200);
    assert_eq!(finish(3.0).await, ["completed"]);
}

/// ts: push:alerts is withheld when push relay is unconfigured and refused for agent devices
#[tokio::test]
async fn push_alerts_are_withheld_without_a_relay_and_refused_for_agents() {
    let host = Host::new(false);
    let phone = host.pair("iPhone", DeviceType::Iphone).await;
    let (agent, _) = host.registry.issue_agent_app("MCP App", AgentAccess::Supervised).await.unwrap();
    let offered = async || {
        let info = host.send(&phone, "GET /server", None, None).await.json().unwrap();
        let listed = info.get("serverCapabilities").and_then(Value::as_array).unwrap();
        listed.iter().any(|grant| grant.as_str() == Some("push:alerts"))
    };
    assert!(!offered().await);
    assert_eq!(host.negotiate(&phone, &["push:alerts"]).await, 404);
    host.relay.configured.store(true, Ordering::SeqCst);
    assert!(offered().await);
    assert_eq!(host.negotiate(&agent, &["push:alerts"]).await, 401);

    // A paired computer reads the same alerts in its own app.
    let mac = host.pair("Studio", DeviceType::Mac).await;
    assert_eq!(host.negotiate(&mac, &["push:alerts"]).await, 403);
}
