//! port-of: main/services/aiden-remote-bot-watches.test.ts

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::connector_service::{
    BotConnectorWatchService, BotConnectorWatchServicePorts, ConnectorDiscoveryOutput,
    create_bot_connector_watch_service,
};
use aiden_bot_routine_events::connector_source_admission::BotConnectorSourceAdmission;
use aiden_bot_routine_events::connector_types::BotConnectorWatchBinding;
use aiden_bot_routine_events::connector_watch_startup::electron_connector_watch_remote_ports;
use aiden_bot_routine_events::dispatcher::{BotRoutineEvent, BotRoutineEventOutcome, EventEmitPort};
use aiden_bot_routine_events::runtime_scope::CheckFn;
use aiden_bot_routine_events::store::{
    BotEventRoutineStore, BotEventRoutineStoreOptions, BotWatchState, create_bot_event_routine_store,
};
use aiden_bot_routine_events::util::{AbortSignal, BoxFuture};
use aiden_json::{Value, json};
use aiden_profile::capabilities::host_platform_capabilities;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::BOT_WATCHES_CONTRACT_REVISION;
use aiden_remote_server::bots::{
    BotWatchError, BotWatchErrorCode, BotWatchResult, RemoteBotRequestLifetime, RemoteBotWatchesHost,
    RemoteBotsExtensions,
};
use aiden_remote_server::router::Router;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::aiden_remote_simulators::serve_plain;
use crate::bots_fixture::{Barrier, LiveDevice, advertised, bare_router, call};
use crate::support::token;

const PATH: &str = "/bots/bot_fixture/watches";
const ALL: [&str; 4] = ["server:read", "bot:read", "bot:write", "bot:watches"];

fn watches_fixture() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-watches.json")).unwrap()
}

fn at<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |value, key| match key.parse::<usize>() {
        Ok(index) => &value.as_array().unwrap()[index],
        Err(_) => value.get(key).unwrap_or(&Value::Null),
    })
}

/// The TS `watches` literal: fixture answers, a gated Calendar and a watch that always moved on.
struct FixtureWatches {
    fixture: Value,
    calls: AtomicUsize,
}

impl FixtureWatches {
    fn new() -> Arc<Self> {
        Arc::new(Self { fixture: watches_fixture(), calls: AtomicUsize::new(0) })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn answer(&self, key: &str) -> BoxFut<'_, BotWatchResult> {
        let value = self.fixture.get(key).unwrap().clone();
        Box::pin(async move { Ok(value) })
    }
}

impl RemoteBotWatchesHost for FixtureWatches {
    fn list<'a>(&'a self, _bot_id: &'a str) -> BoxFut<'a, BotWatchResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer("list")
    }
    fn discover_sources<'a>(
        &'a self,
        _bot_id: &'a str,
        _lifetime: Arc<dyn RemoteBotRequestLifetime>,
    ) -> BoxFut<'a, BotWatchResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer("sources")
    }
    fn create<'a>(&'a self, input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if at(input, &["condition", "kind"]).as_str() != Some("email") {
                return Err(BotWatchError::Watch {
                    code: BotWatchErrorCode::InvalidRequest,
                    message: "Calendar is gated.".to_owned(),
                    current_revision: None,
                });
            }
            let mut watch = self.fixture.get("watch").unwrap().clone();
            let fields = watch.as_object_mut().unwrap();
            fields.insert("id", at(input, &["mutationId"]).clone());
            fields.insert("botId", at(input, &["botId"]).clone());
            Ok(watch)
        })
    }
    fn update<'a>(&'a self, _input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        Box::pin(async move {
            Err(BotWatchError::Watch {
                code: BotWatchErrorCode::RevisionConflict,
                message: "Refresh this watch.".to_owned(),
                current_revision: at(&self.fixture, &["watch", "revision"]).as_str().map(str::to_owned),
            })
        })
    }
    fn set_enabled<'a>(&'a self, _input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        self.answer("watch")
    }
    fn remove<'a>(&'a self, _input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        self.answer("removal")
    }
    fn test_check<'a>(&'a self, _input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        self.answer("test")
    }
    fn run_now<'a>(&'a self, _input: &'a Value) -> BoxFut<'a, BotWatchResult> {
        self.answer("run")
    }
}

fn host(watches: Option<Arc<FixtureWatches>>, capabilities: &[&str], accepted: bool) -> Router {
    let device = LiveDevice::new("device-test", capabilities);
    device.accepts_bot.store(accepted, Ordering::SeqCst);
    let watches = watches.map(|watches| watches as Arc<dyn RemoteBotWatchesHost>);
    bare_router(device, RemoteBotsExtensions { watches, ..Default::default() })
}

/// ts: Electron watch routes are available on Mac and Linux Bots hosts without loading them on unsupported hosts
#[tokio::test]
async fn electron_watch_routes_are_available_on_mac_and_linux_bots_hosts_without_loading_them_on_unsupported_hosts() {
    let hosts = [("darwin", "arm64"), ("linux", "x64"), ("linux", "arm64"), ("win32", "x64")];
    let supported = hosts.map(|(platform, arch)| host_platform_capabilities(platform, arch).bots);
    assert_eq!(supported, [true, true, true, false]);
    for bots in supported.into_iter().chain([false]) {
        let (watches, loads) = (FixtureWatches::new(), AtomicUsize::new(0));
        let ports = electron_connector_watch_remote_ports(bots, || {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(watches.clone())
        });
        let router = host(ports.unwrap(), &ALL, true);
        assert_eq!(advertised(&router).await.contains("bot:watches"), bots);
        assert_eq!(loads.load(Ordering::SeqCst), usize::from(bots));
        assert_eq!(watches.calls(), 0, "loading route ports and negotiating never discovers or reads a source");
        let reply = call(&router, "GET", PATH, None).await;
        assert_eq!(reply.status, if bots { 200 } else { 404 });
        assert_eq!(watches.calls(), usize::from(bots));
    }
}

/// ts: new watch capability is advertised only with complete host routes and a Bot-negotiating device
#[tokio::test]
async fn new_watch_capability_is_advertised_only_with_complete_host_routes_and_a_bot_negotiating_device() {
    assert_eq!(
        Some(f64::from(BOT_WATCHES_CONTRACT_REVISION)),
        watches_fixture().get("contractRevision").and_then(Value::as_f64)
    );
    for (wired, accepted) in [(true, true), (false, true), (true, false)] {
        let router = host(wired.then(FixtureWatches::new), &ALL, accepted);
        assert_eq!(advertised(&router).await.contains("bot:watches"), wired && accepted);
    }
}

/// ts: watch routes require both negotiated watch visibility and existing read/write grants before source calls
#[tokio::test]
async fn watch_routes_require_both_negotiated_watch_visibility_and_existing_read_write_grants_before_source_calls() {
    let watches = FixtureWatches::new();
    let old = host(Some(watches.clone()), &["bot:read", "bot:write"], true);
    assert_eq!(call(&old, "GET", PATH, None).await.status, 403);
    assert_eq!(watches.calls(), 0);

    let watches = FixtureWatches::new();
    let read = host(Some(watches.clone()), &["bot:read", "bot:watches"], true);
    assert_eq!(call(&read, "GET", PATH, None).await.status, 200);
    assert_eq!(call(&read, "POST", &format!("{PATH}/sources"), Some(&json!({}))).await.status, 403);
    assert_eq!(watches.calls(), 1);

    let withheld = host(None, &ALL, true);
    assert_eq!(call(&withheld, "GET", PATH, None).await.status, 404);
}

/// ts: source discovery is explicit, wire bodies cannot smuggle raw operations or another Bot, and conflicts are definitive
#[tokio::test]
async fn source_discovery_is_explicit_wire_bodies_cannot_smuggle_raw_operations_or_another_bot_and_conflicts_are_definitive()
 {
    let fixture = watches_fixture();
    let watches = FixtureWatches::new();
    let router = host(Some(watches.clone()), &ALL, true);
    assert_eq!(&call(&router, "GET", PATH, None).await.json().unwrap(), at(&fixture, &["list"]));
    let sources = call(&router, "POST", &format!("{PATH}/sources"), Some(&json!({}))).await;
    assert_eq!(&sources.json().unwrap(), at(&fixture, &["sources"]));

    let before = watches.calls();
    let valid = json!({
        "mutationId": at(&fixture, &["watch", "id"]).clone(),
        "sourceChoiceId": at(&fixture, &["sources", "choices", "0", "id"]).clone(),
        "name": "Test", "prompt": "Tell me.", "condition": {"kind": "email", "unreadOnly": false}, "everyMinutes": 15,
    });
    for extra in [json!({"tool": "MULTI_EXECUTE", "arguments": {}}), json!({"botId": "another-bot"})] {
        let mut body = valid.clone();
        for (key, value) in extra.as_object().unwrap() {
            body.as_object_mut().unwrap().insert(key.clone(), value.clone());
        }
        assert_eq!(call(&router, "POST", PATH, Some(&body)).await.status, 400);
    }
    assert_eq!(watches.calls(), before, "invalid raw operations never reach the connector service");

    let id = at(&fixture, &["watch", "id"]).as_str().unwrap();
    let change = json!({
        "expectedRevision": "1", "mutationId": id, "name": "Test", "prompt": "Tell me.",
        "condition": {"kind": "email", "unreadOnly": false}, "everyMinutes": 15,
    });
    let conflict = call(&router, "PATCH", &format!("{PATH}/{id}"), Some(&change)).await;
    assert_eq!(conflict.status, 409);
    let body = conflict.json().unwrap();
    assert_eq!(at(&body, &["error", "code"]).as_str(), Some("revision_conflict"));
    assert_eq!(at(&body, &["error", "details", "currentRevision"]), at(&fixture, &["watch", "revision"]));
    assert!(at(&body, &["error", "requestId"]).as_str().is_some());
}

/// ts: shared synthetic watch fixtures satisfy the actual closed OpenAPI response contracts
#[test]
fn shared_synthetic_watch_fixtures_satisfy_the_actual_closed_openapi_response_contracts() {
    let fixture: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-watches.json")).unwrap();
    let spec: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    for (key, name) in [
        ("list", "BotConnectorWatchList"),
        ("sources", "BotConnectorWatchSourceList"),
        ("watch", "BotConnectorWatch"),
        ("test", "BotConnectorWatchTestResult"),
        ("removal", "BotConnectorWatchRemoval"),
        ("run", "BotConnectorWatchRunResult"),
    ] {
        let root = serde_json::json!({ "$ref": format!("#/components/schemas/{name}"), "components": spec["components"].clone() });
        let v = jsonschema::validator_for(&root).unwrap();
        assert!(v.is_valid(&fixture[key]), "{key} failed {name}");
    }
    let watch_v = jsonschema::validator_for(&serde_json::json!({ "$ref": "#/components/schemas/BotConnectorWatch", "components": spec["components"].clone() })).unwrap();
    let mut leaked = fixture["watch"].clone();
    leaked.as_object_mut().unwrap().insert("binding".to_owned(), serde_json::json!({ "account": "private" }));
    assert!(!watch_v.is_valid(&leaked));
}

/// ts: Remote watch requests admit the full UTF-16 prompt contract in UTF-8 and escaped JSON
#[tokio::test]
async fn remote_watch_requests_admit_the_full_utf16_prompt_contract_in_utf8_and_escaped_json() {
    let fixture = watches_fixture();
    let watches = FixtureWatches::new();
    let router = host(Some(watches.clone()), &ALL, true);
    let id = at(&fixture, &["watch", "id"]).as_str().unwrap();
    for prompt in ["界".repeat(22_000), "\u{0001}".repeat(32_768)] {
        let body = json!({
            "mutationId": id, "sourceChoiceId": at(&fixture, &["sources", "choices", "0", "id"]).clone(),
            "name": "Project", "prompt": prompt, "condition": {"kind": "email", "unreadOnly": false}, "everyMinutes": 15,
        });
        let reply = call(&router, "POST", PATH, Some(&body)).await;
        assert_eq!(reply.status, 201);
        assert_eq!(reply.json().unwrap().get("id").and_then(Value::as_str), Some(id));
    }
    assert_eq!(watches.calls(), 2);
}

const TEST_PATH: &str = "/bots/bot_test/watches";

struct Queued;

#[async_trait::async_trait]
impl EventEmitPort for Queued {
    async fn emit(&self, _: &str, _: &str, _: BotRoutineEvent) -> Result<BotRoutineEventOutcome, String> {
        Ok(BotRoutineEventOutcome::Queued)
    }
}

fn event_store(root: &Path) -> BotEventRoutineStore {
    let root = root.to_path_buf();
    create_bot_event_routine_store(BotEventRoutineStoreOptions {
        profile_dir: Arc::new(move || root.clone()),
        now: None,
        url_watch_authority: None,
    })
}

type Discovered = BoxFuture<
    'static,
    Result<ConnectorDiscoveryOutput, aiden_bot_routine_events::connector_service::BotConnectorWatchError>,
>;

/// The TS `createBotConnectorWatchService({ ... })`: a known, running Bot whose config writes
/// never read the source.
fn watch_service(
    store: BotEventRoutineStore,
    discover: impl Fn(AbortSignal, CheckFn) -> Discovered + Send + Sync + 'static,
) -> Arc<BotConnectorWatchService> {
    Arc::new(create_bot_connector_watch_service(BotConnectorWatchServicePorts {
        store,
        supported: Arc::new(|| true),
        mail_available: None,
        calendar_available: None,
        known_bot: Arc::new(|_| Box::pin(async { Ok(true) })),
        discover: Arc::new(move |_, signal, current| discover(signal, current)),
        with_port: Arc::new(|_, _, _, _| panic!("a config write must not read Mail")),
        with_calendar_port: None,
        authorize: Arc::new(|_, _, _| Box::pin(async { Ok(BotConnectorSourceAdmission::new(AbortSignal::new())) })),
        dispatcher: Arc::new(Queued),
        changed: Arc::new(|_| {}),
        is_paused: Arc::new(|_| Box::pin(async { Ok(false) })),
        now: Arc::new(|| 1_793_718_000_000),
        retain_source: None,
        with_bot_mutation: None,
    }))
}

fn mail_binding() -> BotConnectorWatchBinding {
    let tool = |name: &str| {
        serde_json::json!({
            "name": name, "toolId": name, "effect": "read", "inputSchemaFingerprint": "input",
            "outputSchemaFingerprint": "output", "effectFingerprint": "read", "exactFingerprint": name,
        })
    };
    serde_json::from_value(serde_json::json!({
        "adapter": "imcp-mail-v1", "serverId": "synthetic-imcp", "account": "synthetic-account",
        "mailbox": "synthetic-inbox",
        "connection": {
            "sourceId": "synthetic-imcp", "connectionFingerprint": "connection", "toolsetFingerprint": "toolset",
            "exactFingerprint": "exact", "tools": [],
        },
        "tools": [tool("mail_mailboxes_list"), tool("mail_messages_search")],
        "labels": { "providerLabel": "Mail", "accountLabel": "person@example.test", "resourceLabel": "Inbox" },
    }))
    .unwrap()
}

/// Rewrites every saved watch of the Bot the way `store.mutate` does in TypeScript.
async fn rewrite(
    store: &BotEventRoutineStore,
    change: impl Fn(&mut aiden_bot_routine_events::store::BotEventRoutine) + Copy + Send + 'static,
) {
    for row in store.list("bot_test").await.unwrap() {
        let changed = store
            .mutate(
                "bot_test",
                &row.id,
                move |mut fresh, _| {
                    change(&mut fresh);
                    Box::pin(async move { Ok((Some(fresh), ())) })
                },
                None,
            )
            .await;
        changed.unwrap().expect("the watch is still saved");
    }
}

/// ts: real watch creation refuses aggregate CJK/escaped prompt overflow before accepted GET responses hit the Remote limit
#[tokio::test]
async fn real_watch_creation_refuses_aggregate_prompt_overflow_before_accepted_get_responses_hit_the_remote_limit() {
    let root = tempfile::tempdir().unwrap();
    let store = event_store(root.path());
    let watches = watch_service(store.clone(), |_, _| {
        Box::pin(async {
            Ok(ConnectorDiscoveryOutput { bindings: vec![mail_binding()], unavailable_reasons: Vec::new() })
        })
    });
    let device = LiveDevice::new("device-test", &ALL);
    let router = bare_router(device, RemoteBotsExtensions { watches: Some(watches), ..Default::default() });
    let sources = call(&router, "POST", &format!("{TEST_PATH}/sources"), Some(&json!({}))).await.json().unwrap();
    let choice = at(&sources, &["choices", "0", "id"]).clone();
    let (cjk, control) = ("界".repeat(32_768), "\u{0001}".repeat(32_768));
    let create = |index: usize| {
        let body = json!({
            "mutationId": uuid::Uuid::new_v4().to_string(), "sourceChoiceId": choice.clone(),
            "name": format!("Project {index}"), "prompt": if index % 2 == 1 { &*control } else { &*cjk },
            "condition": {"kind": "email", "unreadOnly": false}, "everyMinutes": 15,
        });
        let router = &router;
        async move { call(router, "POST", TEST_PATH, Some(&body)).await }
    };
    let mut replies = vec![create(0).await, create(1).await];
    replies.extend(futures_util::future::join_all((2..16).map(create)).await);
    let accepted = replies.iter().filter(|reply| reply.status == 201).count();
    assert!((2..16).contains(&accepted), "{accepted}");
    for reply in replies.iter().filter(|reply| reply.status != 201) {
        assert_eq!(reply.status, 400);
        let body = reply.json().unwrap();
        assert_eq!(at(&body, &["error", "code"]).as_str(), Some("invalid_request"));
        assert!(at(&body, &["error", "message"]).as_str().unwrap().contains("Shorten"));
    }

    let listed = call(&router, "GET", TEST_PATH, None).await;
    let text = listed.body_bytes();
    assert_eq!(listed.status, 200);
    assert!(text.len() <= 900 * 1024);
    let list = listed.json().unwrap();
    let rows = at(&list, &["watches"]).as_array().unwrap();
    assert_eq!(rows.len(), accepted);
    for prompt in [&cjk, &control] {
        assert!(rows.iter().any(|row| at(row, &["prompt"]).as_str() == Some(prompt)));
    }
    assert!(text.len() > 850 * 1024, "the accepted list is close to the configuration cap");

    rewrite(&store, |fresh| {
        fresh.last_run_at = Some(1_793_718_000_000);
        let watch: &mut BotWatchState = fresh.watch.as_mut().unwrap();
        watch.last_check_at = Some(1_793_718_000_000);
        watch.next_check_at = Some(1_793_718_900_000);
        watch.last_result = Some("error".to_owned());
        watch.last_error = Some("\u{0001}".repeat(200));
    })
    .await;
    let health = call(&router, "GET", TEST_PATH, None).await;
    let health_text = health.body_bytes();
    assert_eq!(health.status, 200);
    assert!(health_text.len() > text.len());
    assert!(health_text.len() < 1_048_576);
    assert_eq!(at(&health.json().unwrap(), &["watches"]).as_array().unwrap().len(), accepted);

    rewrite(&store, |fresh| fresh.prompt = "\u{0001}".repeat(32_768)).await;
    let oversized = call(&router, "GET", TEST_PATH, None).await;
    assert_eq!(oversized.status, 403);
    let error = oversized.json().unwrap();
    assert_eq!(at(&error, &["error", "code"]).as_str(), Some("capability_denied"));
    let message = at(&error, &["error", "message"]).as_str().unwrap();
    assert!(message.contains("backup") || message.contains("support"), "{message}");
}

/// ts: real HTTP source discovery stops metadata and publication after revocation, capability loss or disconnect
#[tokio::test]
async fn real_http_source_discovery_stops_metadata_and_publication_after_revocation_capability_loss_or_disconnect() {
    for change in ["revoked", "capability", "disconnect"] {
        let root = tempfile::tempdir().unwrap();
        let (held, finished) = (Barrier::default(), Arc::new(tokio::sync::Notify::new()));
        let (metadata, published) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let discovery: Arc<Mutex<Option<AbortSignal>>> = Arc::default();
        let watches = {
            let (held, finished, discovery) = (held.clone(), finished.clone(), discovery.clone());
            let (metadata, published) = (metadata.clone(), published.clone());
            watch_service(event_store(root.path()), move |signal, current| {
                *discovery.lock().unwrap() = Some(signal);
                let (held, finished) = (held.clone(), finished.clone());
                let (metadata, published) = (metadata.clone(), published.clone());
                Box::pin(async move {
                    let found = async {
                        current().await?;
                        metadata.fetch_add(1, Ordering::SeqCst);
                        held.block().await;
                        current().await?;
                        metadata.fetch_add(1, Ordering::SeqCst);
                        published.fetch_add(1, Ordering::SeqCst);
                        Ok(ConnectorDiscoveryOutput { bindings: Vec::new(), unavailable_reasons: Vec::new() })
                    };
                    let found = found.await;
                    finished.notify_one();
                    found
                })
            })
        };
        let device = LiveDevice::new("device-test", &["bot:read", "bot:write", "bot:watches"]);
        let router = bare_router(device.clone(), RemoteBotsExtensions { watches: Some(watches), ..Default::default() });
        let server = serve_plain(router).await;
        let mut client = tokio::net::TcpStream::connect(server.local_addr).await.unwrap();
        let request = format!(
            "POST /api/aiden/v1{TEST_PATH}/sources HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
             Authorization: Bearer {}\r\nAiden-Protocol-Version: 1\r\nContent-Type: application/json\r\n\
             Content-Length: 2\r\n\r\n{{}}",
            token()
        );
        client.write_all(request.as_bytes()).await.unwrap();
        held.entered().await;
        let signal = discovery.lock().unwrap().clone().unwrap();
        let client = match change {
            "revoked" => {
                device.revoked.store(true, Ordering::SeqCst);
                Some(client)
            }
            "capability" => {
                device.set(&["bot:read", "bot:watches"]);
                Some(client)
            }
            _ => {
                drop(client);
                let aborted = signal.cancelled();
                tokio::time::timeout(std::time::Duration::from_secs(10), aborted).await.expect("the signal fires");
                None
            }
        };
        held.release();
        tokio::time::timeout(std::time::Duration::from_secs(10), finished.notified()).await.expect("it unwinds");
        match client {
            Some(mut client) => {
                let mut reply = Vec::new();
                client.read_to_end(&mut reply).await.unwrap();
                assert!(reply.starts_with(b"HTTP/1.1 403 "), "{change}: {}", String::from_utf8_lossy(&reply));
            }
            None => assert!(signal.is_aborted()),
        }
        assert_eq!(metadata.load(Ordering::SeqCst), 1, "{change}");
        assert_eq!(published.load(Ordering::SeqCst), 0, "{change}");
    }
}
