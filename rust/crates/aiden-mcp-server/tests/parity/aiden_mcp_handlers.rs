//! port-of: main/handlers/aiden-mcp.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use aiden_mcp_server::{
    AidenMcpAppInput, AidenMcpAppProjection, AidenMcpChatProvenanceView, AidenMcpHandlerService, AidenMcpHandlers,
    AidenMcpOwnerDocument, AidenMcpOwnerGuard, AidenMcpServerStatus, AidenMcpStateStore, IssuedAidenMcpApp,
    RegistryMcpStateStore,
};
use aiden_remote_host::HostResult;
use aiden_remote_host::state::{BotsSupported, StateDependencies, StateRegistry, StateStorage, create_default_state};
use aiden_remote_host::util::BoxFut;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Mutex;

struct MemStorage(StdMutex<aiden_json::Value>);

impl StateStorage for MemStorage {
    fn load(&self) -> BoxFut<'_, HostResult<aiden_json::Value>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().clone()) })
    }
    fn save(&self, document: aiden_json::Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            *self.0.lock().unwrap() = document;
            Ok(())
        })
    }
}

struct Deps {
    clock: Arc<AtomicI64>,
    random: AtomicU8,
}

impl StateDependencies for Deps {
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        Ok(vec![self.random.fetch_add(1, Ordering::SeqCst).wrapping_add(1); size])
    }
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut digest = vec![0_u8; 32];
            for (index, byte) in credential.bytes().chain(salt).enumerate() {
                digest[index % 32] = digest[index % 32].wrapping_mul(31).wrapping_add(byte);
            }
            Ok(digest)
        })
    }
}

struct TestOwnerDoc {
    destroyed_after_issue: bool,
    issued: Arc<AtomicBool>,
}

impl AidenMcpOwnerDocument for TestOwnerDoc {
    fn is_destroyed(&self) -> bool {
        self.destroyed_after_issue && self.issued.load(Ordering::SeqCst)
    }
}

struct TestOwnerGuard {
    active: Arc<AtomicBool>,
    destroyed_after_issue: bool,
    issued: Arc<AtomicBool>,
}

impl AidenMcpOwnerGuard for TestOwnerGuard {
    fn owner(&self) -> Result<Box<dyn AidenMcpOwnerDocument>, String> {
        if !self.active.load(Ordering::SeqCst) {
            return Err("Apps using Aiden can be changed only from the active Aiden window.".to_owned());
        }
        Ok(Box::new(TestOwnerDoc {
            destroyed_after_issue: self.destroyed_after_issue,
            issued: Arc::clone(&self.issued),
        }))
    }
}

struct TestService {
    store: RegistryMcpStateStore,
    status: Mutex<AidenMcpServerStatus>,
    issued: Arc<AtomicBool>,
    provenance: HashMap<String, AidenMcpChatProvenanceView>,
}

#[async_trait]
impl AidenMcpHandlerService for TestService {
    async fn status(&self) -> Result<AidenMcpServerStatus, String> {
        Ok(self.status.lock().await.clone())
    }

    async fn set_enabled(&self, enabled: bool) -> Result<AidenMcpServerStatus, String> {
        let mut guard = self.status.lock().await;
        guard.enabled = enabled;
        guard.running = enabled;
        if enabled {
            guard.port = Some(49_400);
            guard.url = Some("http://127.0.0.1:49400/mcp".to_owned());
        } else {
            guard.port = None;
            guard.url = None;
        }
        Ok(guard.clone())
    }

    async fn issue_app(&self, input: AidenMcpAppInput) -> Result<IssuedAidenMcpApp, String> {
        let res = self.store.issue_agent_app(&input.name, input.access).await?;
        self.issued.store(true, Ordering::SeqCst);
        Ok(res)
    }

    async fn list_apps(&self) -> Result<Vec<AidenMcpAppProjection>, String> {
        self.store.list_agent_apps().await
    }

    async fn revoke_app(&self, app_id: &str) -> Result<bool, String> {
        self.store.revoke_device(app_id).await
    }

    async fn chat_provenance(&self, chat_id: &str) -> Result<Option<AidenMcpChatProvenanceView>, String> {
        Ok(self.provenance.get(chat_id).cloned())
    }
}

struct Harness {
    handlers: AidenMcpHandlers<TestOwnerGuard, TestService>,
    registry: Arc<StateRegistry>,
    clock: Arc<AtomicI64>,
    active: Arc<AtomicBool>,
}

impl Harness {
    async fn new(owner_active: bool, destroyed_after_issue: bool) -> Self {
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let initial = create_default_state(&mut |size| vec![7u8; size], None, None).expect("default state").to_value();
        let storage = Arc::new(MemStorage(StdMutex::new(initial)));
        let deps = Arc::new(Deps { clock: Arc::clone(&clock), random: AtomicU8::new(0) });
        let registry = Arc::new(StateRegistry::new(storage, deps, Arc::new(BotsSupported)));
        registry.initialize().await.expect("initialize registry");

        let rev_reg = Arc::clone(&registry);
        let store = RegistryMcpStateStore {
            registry: Arc::clone(&registry),
            revoke: Arc::new(move |id| {
                let rev_reg = Arc::clone(&rev_reg);
                Box::pin(async move { rev_reg.revoke_device(&id).await.map_err(|e| e.to_string()) })
            }),
        };

        let issued = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(owner_active));
        let mut provenance = HashMap::new();
        provenance
            .insert("chat-1".to_owned(), AidenMcpChatProvenanceView { name: "Claude Code".to_owned(), started_at: 42 });
        let service = TestService {
            store,
            status: Mutex::new(AidenMcpServerStatus {
                supported: true,
                enabled: false,
                running: false,
                port: None,
                url: None,
                problem: None,
            }),
            issued: Arc::clone(&issued),
            provenance,
        };
        let owner = TestOwnerGuard { active: Arc::clone(&active), destroyed_after_issue, issued };
        Self { handlers: AidenMcpHandlers::new(owner, service), registry, clock, active }
    }

    fn tick(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    async fn invoke(&self, channel: &str, arg: Value) -> Result<Value, String> {
        self.handlers.invoke(channel, arg).await
    }
}

/// ts: adding an app returns its token once, and nothing else ever carries it
#[tokio::test]
async fn adding_an_app_returns_its_token_once_and_nothing_else_ever_carries_it() {
    let h = Harness::new(true, false).await;
    let added = h
        .invoke("remote:mcpIssueApp", json!({ "name": "  Claude Code  ", "access": "supervised" }))
        .await
        .expect("issue");
    let credential = added["credential"].as_str().expect("credential string");
    assert_eq!(credential.len(), 43);
    assert!(credential.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert_eq!(added["app"]["name"], "Claude Code");
    assert_eq!(added["app"]["access"], "supervised");
    assert_eq!(added["app"]["lastSeenAt"], 0, "a new app has not connected yet");
    assert_eq!(h.invoke("remote:mcpListApps", Value::Null).await.expect("list"), json!([added["app"]]));

    let auth = h.registry.authenticate(credential).await.expect("authenticate");
    assert_eq!(auth.as_ref().map(|d| d.revoked), Some(false), "the issued token works");
    let listed = h.invoke("remote:mcpListApps", Value::Null).await.expect("list after auth");
    assert!(listed[0]["lastSeenAt"].as_i64().unwrap_or(0) > 0, "using the token marks the app as used");

    for (channel, arg) in [
        ("remote:mcpStatus", Value::Null),
        ("remote:mcpListApps", Value::Null),
        ("remote:mcpSetEnabled", json!(true)),
        ("remote:mcpChatProvenance", json!("chat-1")),
    ] {
        let res = h.invoke(channel, arg).await.expect(channel);
        assert!(!res.to_string().contains(credential), "{channel} leaked credential");
    }
}

/// ts: an app needs a name of up to 80 characters and one of the two access levels
#[tokio::test]
async fn an_app_needs_a_name_of_up_to_80_characters_and_one_of_the_two_access_levels() {
    let h = Harness::new(true, false).await;
    for bad in [
        Value::Null,
        json!("Claude Code"),
        json!({ "name": "", "access": "read" }),
        json!({ "name": "   ", "access": "read" }),
        json!({ "name": "x".repeat(81), "access": "read" }),
        json!({ "name": "🤖".repeat(81), "access": "read" }),
        json!({ "name": "Codex", "access": "full" }),
        json!({ "name": "Codex" }),
    ] {
        assert!(h.invoke("remote:mcpIssueApp", bad.clone()).await.is_err(), "expected error for {bad}");
    }
    assert_eq!(h.invoke("remote:mcpListApps", Value::Null).await.expect("list"), json!([]));

    let added =
        h.invoke("remote:mcpIssueApp", json!({ "name": "x".repeat(80), "access": "read" })).await.expect("80 ascii");
    assert_eq!(added["app"]["access"], "read");

    let emoji =
        h.invoke("remote:mcpIssueApp", json!({ "name": "🤖".repeat(80), "access": "read" })).await.expect("80 emoji");
    assert_eq!(emoji["app"]["name"].as_str().unwrap().chars().count(), 80);
}

/// ts: the list shows live apps newest first, and a revoked app's token stops working
#[tokio::test]
async fn the_list_shows_live_apps_newest_first_and_a_revoked_apps_token_stops_working() {
    let h = Harness::new(true, false).await;
    let first = h.invoke("remote:mcpIssueApp", json!({ "name": "Codex", "access": "read" })).await.expect("first");
    h.tick(1_000);
    let second =
        h.invoke("remote:mcpIssueApp", json!({ "name": "Claude Code", "access": "supervised" })).await.expect("second");

    let names: Vec<String> = h
        .invoke("remote:mcpListApps", Value::Null)
        .await
        .expect("list")
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, vec!["Claude Code", "Codex"]);

    let first_id = first["app"]["id"].as_str().unwrap();
    let first_cred = first["credential"].as_str().unwrap();
    let second_id = second["app"]["id"].as_str().unwrap();

    assert_eq!(h.invoke("remote:mcpRevokeApp", json!(first_id)).await.expect("revoke"), json!({ "revoked": true }));
    let auth = h.registry.authenticate(first_cred).await.expect("auth");
    assert_eq!(auth.as_ref().map(|d| d.revoked), Some(true));

    let ids: Vec<String> = h
        .invoke("remote:mcpListApps", Value::Null)
        .await
        .expect("list after revoke")
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![second_id]);

    assert_eq!(
        h.invoke("remote:mcpRevokeApp", json!(first_id)).await.expect("revoke again"),
        json!({ "revoked": false })
    );

    for bad in [
        Value::Null,
        json!(7),
        json!(""),
        json!("chat_1"),
        json!("device_with spaces"),
        json!(format!("device_{}", "a".repeat(130))),
    ] {
        let err = h.invoke("remote:mcpRevokeApp", bad.clone()).await.expect_err(&format!("bad id {bad}"));
        assert!(err.contains("Invalid app identifier"), "unexpected error for {bad}: {err}");
    }
}

/// ts: when the asking window closes while an app is added, the app is taken back
#[tokio::test]
async fn when_the_asking_window_closes_while_an_app_is_added_the_app_is_taken_back() {
    let h = Harness::new(true, true).await;
    let err =
        h.invoke("remote:mcpIssueApp", json!({ "name": "Codex", "access": "read" })).await.expect_err("window closed");
    assert!(err.contains("window that added this app closed"), "unexpected error: {err}");
    assert_eq!(h.invoke("remote:mcpListApps", Value::Null).await.expect("list"), json!([]));
    let live: Vec<_> = h
        .registry
        .list_agent_apps()
        .await
        .expect("registry list")
        .into_iter()
        .filter(|app| app.revoked_at.is_none())
        .collect();
    assert!(live.is_empty());
}

/// ts: only the active Aiden window can use these channels
#[tokio::test]
async fn only_the_active_aiden_window_can_use_these_channels() {
    let h = Harness::new(false, false).await;
    assert_eq!(
        h.handlers.channels(),
        vec![
            "remote:mcpChatProvenance",
            "remote:mcpIssueApp",
            "remote:mcpListApps",
            "remote:mcpRevokeApp",
            "remote:mcpSetEnabled",
            "remote:mcpStatus",
        ]
    );
    for (channel, arg) in [
        ("remote:mcpStatus", Value::Null),
        ("remote:mcpSetEnabled", json!(true)),
        ("remote:mcpIssueApp", json!({ "name": "Codex", "access": "read" })),
        ("remote:mcpChatProvenance", json!("chat-1")),
    ] {
        let err = h.invoke(channel, arg).await.expect_err(channel);
        assert!(err.contains("active Aiden window"), "{channel}: {err}");
    }
    h.active.store(true, Ordering::SeqCst);
    assert_eq!(
        h.invoke("remote:mcpListApps", Value::Null).await.expect("list"),
        json!([]),
        "the refused add left no app behind"
    );
}

/// ts: the switch takes only a boolean and answers with the server's status
#[tokio::test]
async fn the_switch_takes_only_a_boolean_and_answers_with_the_servers_status() {
    let h = Harness::new(true, false).await;
    for bad in [json!("true"), json!(1), Value::Null] {
        let err = h.invoke("remote:mcpSetEnabled", bad.clone()).await.expect_err(&format!("bad {bad}"));
        assert!(err.contains("Invalid MCP server setting"), "bad {bad}: {err}");
    }
    assert_eq!(
        h.invoke("remote:mcpStatus", Value::Null).await.expect("status"),
        json!({ "supported": true, "enabled": false, "running": false })
    );
    let on = h.invoke("remote:mcpSetEnabled", json!(true)).await.expect("enable");
    assert_eq!(on["url"], "http://127.0.0.1:49400/mcp");
}

/// ts: a chat an app started names the app; other chats name none
#[tokio::test]
async fn a_chat_an_app_started_names_the_app_other_chats_name_none() {
    let h = Harness::new(true, false).await;
    assert_eq!(
        h.invoke("remote:mcpChatProvenance", json!("chat-1")).await.expect("chat-1"),
        json!({ "name": "Claude Code", "startedAt": 42 })
    );
    assert_eq!(h.invoke("remote:mcpChatProvenance", json!("chat-2")).await.expect("chat-2"), Value::Null);
    let err = h.invoke("remote:mcpChatProvenance", json!("")).await.expect_err("empty chat id");
    assert!(err.contains("Invalid chat identifier"), "{err}");
}
