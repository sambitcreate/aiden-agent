//! port-of: main/services/peer-multi-host-acceptance.test.ts
//!
//! Full multi-host acceptance over REAL loopback TLS (`PeerTestHost` + `PeerBootstrapTransport` +
//! `PeerTransport` + `PeerHostRegistry` + `PeerHostManager` + `PeerHostLiveHandlers` +
//! `RemoteHostAdapter` + `RemoteChatSession` + `ChatSessionControl` + `RemoteNewChatControl` +
//! `sidebar_hosts` + `remote_sidebar_rows`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_json::{Object, Value, json};
use aiden_peer::hosts::chat_intent_ledger::ChatIntentLedger;
use aiden_peer::hosts::chat_session_control::{ChatSendExtras, ChatSessionControl, ChatSessionRef};
use aiden_peer::hosts::host_chat_adapter::{
    HostAvailability, HostChatAdapter as _, HostChatApprovalInput, HostChatApprovalResult,
};
use aiden_peer::hosts::host_resources::HostNewChatInput;
use aiden_peer::hosts::remote_chat_session::{RemoteChatSession, RemoteChatSessionOptions};
use aiden_peer::hosts::remote_host_adapter::RemoteHostAdapter;
use aiden_peer::hosts::remote_new_chat::{RemoteNewChatControl, RemoteNewChatMemory};
use aiden_peer::hosts::remote_stream_translator::RemoteRunStatus;
use aiden_peer::hosts::sidebar_remote_groups::{RemoteSidebarRows, SidebarHost, remote_sidebar_rows, sidebar_hosts};
use aiden_peer::{
    PeerBlockedReason, PeerBootstrapOptions, PeerBootstrapTransport, PeerHostManager, PeerHostManagerOptions,
    PeerHostRegistry, PeerHostRegistryOptions, PeerHostStorage, PeerPairingOptions, PeerPlatform, PeerSetupCodeInput,
    PeerSupervisorState, PeerTransport, StoredPeerHost,
};
use aiden_remote_host::host_feed::{HostFeedOptions, HostFeedService, HostFeedSource, HostFeedState};
use aiden_remote_host::host_runs::{
    HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService, HostRunServiceOptions,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_server::router::RouterExtensions;
use aiden_shared::chat_row_state::ChatRowState;
use async_trait::async_trait;

use super::remote_chat_support::{FakeHostEffects, FakeTimers, RendererIpc, host_controls, iso_ms};
use super::support::{PeerTestHost, PeerTestHostOptions};

struct MemStorage(Mutex<Vec<StoredPeerHost>>);

#[async_trait]
impl PeerHostStorage for MemStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.0.lock().unwrap() = hosts;
        Ok(())
    }
}

async fn until(mut check: impl FnMut() -> bool, timers: Option<&FakeTimers>, label: &str) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        if let Some(t) = timers {
            t.advance(1_000);
        }
    }
    panic!("timed out waiting for {label}");
}

/// Mac B's chats, as its store holds them.
#[derive(Default)]
struct StudioChats {
    chats: BTreeMap<String, Object>,
    turns: Vec<(String, String, String)>,
    minted: u64,
}

fn studio_messages(chat_id: &str) -> Value {
    json!([
        { "id": format!("{chat_id}-q"), "role": "user", "content": format!("What is left for {chat_id}?"), "createdAt": 1_100 },
        { "id": format!("{chat_id}-a"), "role": "assistant", "content": format!("Two items for {chat_id}."), "createdAt": 1_200 },
    ])
}

/// Mac B: one project in a repository, two chats, a Bot, and a real run journal.
struct StudioMac {
    runs: Arc<HostRunRegistry>,
    effects: Arc<Mutex<FakeHostEffects>>,
    state: Arc<Mutex<StudioChats>>,
    feed: Arc<HostFeedService>,
    host_runs: Arc<HostRunService>,
}

struct StudioStore {
    state: Arc<Mutex<StudioChats>>,
    feed: std::sync::Weak<HostFeedService>,
}

impl StudioStore {
    fn invalidate(&self) {
        if let Some(feed) = self.feed.upgrade() {
            feed.invalidate();
        }
    }
}

impl aiden_remote_server::chats::ChatBackend for StudioStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.list_all()
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        Ok(self.state.lock().unwrap().chats.values().cloned().collect())
    }
    fn list_regular(&self, _workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        Ok(self.state.lock().unwrap().chats.values().filter(|c| !c.contains_key("botId")).cloned().collect())
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok(self.state.lock().unwrap().chats.get(chat_id).cloned())
    }
    fn create(&self, workspace_id: &str, _provider: Option<&str>, _model: Option<&str>) -> HostResult<Object> {
        let chat = {
            let mut st = self.state.lock().unwrap();
            st.minted += 1;
            let id = format!("chat-new-{}", st.minted);
            let chat = json!({
                "id": id,
                "title": "New chat",
                "workspaceId": workspace_id,
                "createdAt": 5_000 + st.minted,
                "updatedAt": 5_000 + st.minted,
                "messages": [],
            })
            .as_object()
            .cloned()
            .unwrap();
            st.chats.insert(id, chat.clone());
            chat
        };
        self.invalidate();
        Ok(chat)
    }
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        let mut st = self.state.lock().unwrap();
        let chat = st.chats.get_mut(chat_id).ok_or_else(|| HostError::msg("That chat is not available."))?;
        if let Some(Value::Array(messages)) = chat.get_mut("messages") {
            messages.push(message.clone());
        }
        let updated = chat.get("updatedAt").and_then(Value::as_i64).unwrap_or_default() + 1;
        chat.insert("updatedAt", updated.into());
        chat.insert("providerId", provider_id.into());
        chat.insert("model", model.into());
        Ok(chat.clone())
    }
}

/// The generation itself is the stand-in: a turn is recorded and its run begins in B's journal.
struct StudioTurns {
    state: Arc<Mutex<StudioChats>>,
    runs: Arc<HostRunRegistry>,
}

impl aiden_remote_server::chats::TurnRunner for StudioTurns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        false
    }
    fn start(
        &self,
        start: aiden_remote_server::chats::TurnStart,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), aiden_remote_server::chats::TurnRefusal>> {
        self.state.lock().unwrap().turns.push((start.chat_id.clone(), start.text.clone(), start.stream_id.clone()));
        self.runs.begin(&start.stream_id, &start.chat_id, HostRunOrigin::Remote);
        Box::pin(async { Ok(()) })
    }
    fn cancel(&self, _stream_id: &str, _owner: &str) -> bool {
        false
    }
    fn approve(
        &self,
        _id: &str,
        _d: aiden_remote_proto::dto::ApprovalDecision,
        _o: &str,
        _s: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool {
        false
    }
}

struct StudioModels;
impl aiden_remote_host::ports::ModelsPort for StudioModels {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [{ "id": "provider-1", "models": [{ "id": "model-1" }] }],
            "defaults": { "providerId": "provider-1", "modelId": "model-1" },
        }))
    }
}

struct StudioFeedSource(Arc<Mutex<StudioChats>>);

impl HostFeedSource for StudioFeedSource {
    fn read(&self) -> aiden_remote_host::util::BoxFut<'_, HostResult<HostFeedState>> {
        let st = self.0.lock().unwrap();
        let summaries = st
            .chats
            .values()
            .filter(|chat| !chat.contains_key("botId"))
            .map(|chat| {
                let id = chat.get("id").and_then(Value::as_str).unwrap_or_default();
                let created = chat.get("createdAt").and_then(Value::as_i64).unwrap_or_default();
                let updated = chat.get("updatedAt").and_then(Value::as_i64).unwrap_or_default();
                json!({
                    "id": id,
                    "workspaceId": chat.get("workspaceId").cloned().unwrap_or_else(|| "ws-site".into()),
                    "title": chat.get("title").cloned().unwrap_or(Value::Null),
                    "titlePending": false,
                    "createdAt": iso_ms(created),
                    "updatedAt": iso_ms(updated),
                    "revision": format!("rev_{id}_{updated}"),
                    "activity": "idle",
                })
            })
            .collect();
        let bot_chat_ids = st
            .chats
            .values()
            .filter(|chat| chat.contains_key("botId"))
            .filter_map(|chat| chat.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        drop(st);
        Box::pin(async move {
            Ok(HostFeedState {
                summaries,
                bot_chat_ids,
                workspaces: vec![json!({
                    "id": "ws-site",
                    "name": "Site",
                    "createdAt": iso_ms(1_000),
                    "updatedAt": iso_ms(2_000),
                    "repository": { "canonicalKey": "github.com/b/site", "relativePath": "" },
                })],
                bots: vec![json!({ "id": "bot-reviewer", "name": "Reviewer" })],
                handoff_bots: None,
            })
        })
    }
}

impl StudioMac {
    fn new() -> (Self, Arc<aiden_remote_server::chats::ChatService>) {
        let mut run_opts = HostRunOptions::new(Arc::new(|| super::support::now_ms() as f64));
        run_opts.epoch = Some("runs_studio".into());
        let runs = Arc::new(HostRunRegistry::new(run_opts));
        let effects = Arc::new(Mutex::new(FakeHostEffects::default()));
        let mut chats = StudioChats::default();
        for (id, title, updated_at) in [("chat-notes", "Release notes", 4_000), ("chat-bugs", "Bug triage", 3_000)] {
            let chat = json!({
                "id": id,
                "title": title,
                "workspaceId": "ws-site",
                "createdAt": 1_000,
                "updatedAt": updated_at,
                "messages": studio_messages(id),
            });
            chats.chats.insert(id.to_owned(), chat.as_object().cloned().unwrap());
        }
        let state = Arc::new(Mutex::new(chats));
        let host_runs = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry: runs.clone(),
            controls: host_controls(runs.clone(), effects.clone()),
            now: Arc::new(|| super::support::now_ms() as f64),
            idempotency_ttl_ms: 600_000.0,
        }));
        let feed = Arc::new(HostFeedService::new(HostFeedOptions {
            source: Arc::new(StudioFeedSource(state.clone())),
            now: Arc::new(super::support::now_ms),
            heartbeat_ms: Some(3_600_000),
            drain_timeout_ms: None,
            debounce_ms: Some(5),
            max_events: None,
            max_bytes: None,
            snapshot_chunk_bytes: None,
            epoch: None,
            attention_summary: None,
            live_runs: None,
        }));
        let feed_for_runs = feed.clone();
        let off = runs.on_change(Arc::new(move |summary, removed| feed_for_runs.note_run(summary, removed)));
        std::mem::forget(off);
        let streams = aiden_remote_host::streams::StreamService::new(aiden_remote_host::streams::StreamOptions::new(
            Arc::new(super::support::now_ms),
            Arc::new(|_, _| false),
            Arc::new(|_, _, _, _| false),
        ))
        .expect("streams");
        let ids = Arc::new(AtomicU64::new(0));
        let chat_service = Arc::new(
            aiden_remote_server::chats::ChatService::new(aiden_remote_server::chats::ChatServiceDeps {
                store: Arc::new(StudioStore { state: state.clone(), feed: Arc::downgrade(&feed) }),
                streams,
                models: Arc::new(StudioModels),
                turns: Arc::new(StudioTurns { state: state.clone(), runs: runs.clone() }),
                now: Arc::new(super::support::now_ms),
                random: Arc::new(aiden_remote_crypto::OsRandom),
                uuid: Arc::new(move || format!("{:08}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
            })
            .expect("chat service"),
        );
        (Self { runs, effects, state, feed, host_runs }, chat_service)
    }

    /// Persists an assistant reply, as the host does before announcing `done`.
    fn reply(&self, chat_id: &str, content: &str) {
        {
            let mut st = self.state.lock().unwrap();
            let chat = st.chats.get_mut(chat_id).unwrap();
            let count = chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
            if let Some(Value::Array(messages)) = chat.get_mut("messages") {
                messages.push(json!({ "id": format!("reply-{count}"), "role": "assistant", "content": content, "createdAt": 9_500 }));
            }
            let updated = chat.get("updatedAt").and_then(Value::as_i64).unwrap_or_default() + 1;
            chat.insert("updatedAt", updated.into());
        }
        self.feed.invalidate();
    }

    fn turns(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().turns.iter().map(|(c, t, _)| (c.clone(), t.clone())).collect()
    }

    fn workspace_of(&self, chat_id: &str) -> Option<String> {
        self.state.lock().unwrap().chats.get(chat_id)?.get("workspaceId").and_then(Value::as_str).map(str::to_owned)
    }
}

fn approval(id: &str, tool_call: &str) -> Value {
    json!({ "approvalId": id, "summary": "Run the release script", "toolCallId": tool_call, "toolName": "shell" })
}

fn approve(run: &str, id: &str, decision: &str) -> HostChatApprovalInput {
    HostChatApprovalInput {
        saved_intent: None,
        run_id: Some(run.into()),
        approval_id: id.into(),
        decision: decision.into(),
        scope: None,
        form_fill_excluded_orders: None,
        source: None,
        idempotency_key: None,
    }
}

struct StudioBots(Arc<Mutex<StudioChats>>);

/// A Bot route this story never reaches.
fn unused<'a>() -> BoxFut<'a, HostResult<Value>> {
    Box::pin(async { Err(aiden_remote_server::http::endpoint_unavailable()) })
}

impl aiden_remote_server::bots::RemoteBotsHost for StudioBots {
    fn list(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { Ok(json!({ "bots": [], "maxBots": 256 })) })
    }
    fn get<'a>(&'a self, _bot_id: &'a str, _device_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        unused()
    }
    fn create<'a>(&'a self, _device_id: &'a str, _key: &'a str, _body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        unused()
    }
    fn update_identity<'a>(
        &'a self,
        _bot_id: &'a str,
        _revision: &'a str,
        _body: &'a Value,
        _device_id: &'a str,
    ) -> BoxFut<'a, HostResult<Value>> {
        unused()
    }
    fn capability_catalog<'a>(&'a self, _device: &'a str, _bot: Option<&'a str>) -> BoxFut<'a, HostResult<Value>> {
        unused()
    }
    fn update_access<'a>(
        &'a self,
        _device_id: &'a str,
        _bot_id: &'a str,
        _revision: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        unused()
    }
    fn create_chat<'a>(
        &'a self,
        _device_id: &'a str,
        bot_id: &'a str,
        _key: &'a str,
        _body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        let mut st = self.0.lock().unwrap();
        let existing = st
            .chats
            .values()
            .find(|c| c.get("botId").and_then(Value::as_str) == Some(bot_id))
            .and_then(|c| c.get("id").and_then(Value::as_str))
            .map(str::to_owned);
        let chat_id = if let Some(id) = existing {
            id
        } else {
            let id = format!("chat-{bot_id}");
            let chat = json!({
                "id": id,
                "botId": bot_id,
                "title": "Reviewer",
                "workspaceId": "ws-site",
                "createdAt": 5_000,
                "updatedAt": 5_000,
                "messages": [],
            });
            st.chats.insert(id.clone(), chat.as_object().cloned().unwrap());
            id
        };
        let rev = format!("rev_{}", "b".repeat(43));
        let bid = bot_id.to_owned();
        Box::pin(async move {
            Ok(json!({
                "id": chat_id,
                "botId": bid,
                "workspaceId": "ws-site",
                "title": "Reviewer",
                "createdAt": iso_ms(5_000),
                "updatedAt": iso_ms(5_000),
                "revision": rev,
                "messages": [],
            }))
        })
    }
}

/// ts: a Mac paired by setup code finds, follows and controls another Mac's work, and comes back after a dropped link and a new key
#[tokio::test]
async fn a_mac_paired_by_setup_code_finds_follows_and_controls_another_macs_work_and_comes_back_after_a_dropped_link_and_a_new_key()
 {
    let (studio, chat_service) = StudioMac::new();
    let ext = RouterExtensions {
        host_runs: Some(studio.host_runs.clone()),
        host_feed_live: Some(studio.feed.clone()),
        bots: aiden_remote_server::bots::RemoteBotsExtensions {
            bots: Some(Arc::new(StudioBots(studio.state.clone()))),
            ..Default::default()
        },
        ..Default::default()
    };
    let host = PeerTestHost::start(PeerTestHostOptions {
        display_name: Some("Studio Mac".into()),
        extensions: Some(ext),
        chats: Some(chat_service),
        ..Default::default()
    })
    .await;

    let ca_der = host.ca_der_base64.clone();
    let ca_pem = host.ca_pem.clone();
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemStorage(Mutex::new(Vec::new()))),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_travel".to_owned()) })),
        device_name: "Travel MacBook".into(),
        client_version: "0.60.0".into(),
        platform: PeerPlatform::Mac,
        now: None,
        client: Some(Arc::new(move |trust| {
            let mut t = trust.clone();
            if t.ca_certificate_der_base64.is_none() {
                t.ca_certificate_der_base64 = Some(ca_der.clone());
            }
            Arc::new(PeerTransport::new(t).expect("peer transport"))
        })),
        bootstrap: Some(Arc::new(move |mut opts: PeerBootstrapOptions| {
            opts.ca_pem = Some(ca_pem.clone());
            Ok(Arc::new(PeerBootstrapTransport::new(opts)?))
        })),
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }));

    // Pair: the setup code shown on B, typed on this Mac.
    let code = host.open_setup_code(true);
    let paired = registry
        .pair_with_setup_code(
            PeerSetupCodeInput { endpoint: host.lan_endpoint.clone(), code, instance_id: None },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .expect("pair with setup code");
    assert_eq!(paired.id, host.instance_id);

    let timers = FakeTimers::new(1_000_000);
    let timers_c = timers.clone();
    let ipc = RendererIpc::new();
    let manager = PeerHostManager::new(PeerHostManagerOptions {
        registry: registry.clone(),
        broadcast: ipc.broadcast_fn(),
        now: Some(Arc::new(move || timers_c.now.load(Ordering::SeqCst))),
        random: Some(Arc::new(|| 0.5)),
        timers: Some(timers.clone()),
    });
    let transport = ipc.attach(manager.clone());
    let status = || manager.statuses().into_iter().find(|s| s.host_id == paired.id).map(|s| s.state);
    let feed = || manager.feed_snapshot(&paired.id).ok().flatten();
    let sidebar = || async {
        let views = registry.list().await.unwrap();
        let entry: SidebarHost = sidebar_hosts(&views, &manager.statuses()).into_iter().next().expect("host");
        let rows: RemoteSidebarRows = remote_sidebar_rows(&entry, feed().as_ref(), |_, _| false);
        (entry, rows)
    };
    until(|| feed().is_some_and(|f| f.summaries.len() == 2), None, "B's feed").await;

    // The sidebar shows B's project with its repository and both chats inside it, from the feed alone.
    let (first_host, first) = sidebar().await;
    assert_eq!(first_host.availability, HostAvailability::Online);
    assert_eq!(
        first
            .projects
            .iter()
            .map(|p| (p.name.clone(), p.repository.as_ref().map(|r| r.canonical_key.clone()), p.stale))
            .collect::<Vec<_>>(),
        vec![("Site".to_owned(), Some("github.com/b/site".to_owned()), false)]
    );
    let mut chats: Vec<_> =
        first.chats.iter().map(|c| (c.title.clone(), c.project_key == first.projects[0].key, c.row_state)).collect();
    chats.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        chats,
        vec![
            ("Bug triage".to_owned(), true, ChatRowState::Idle),
            ("Release notes".to_owned(), true, ChatRowState::Idle)
        ]
    );
    assert_eq!(
        host.seen.lock().unwrap().iter().filter(|l| l.contains("/messages")).count(),
        0,
        "the sidebar reads no transcript"
    );

    // Open a chat and read its transcript.
    let views = registry.list().await.unwrap();
    let adapter = RemoteHostAdapter::new(&views[0], transport.clone(), None);
    adapter.ready().await;
    let session = RemoteChatSession::new(RemoteChatSessionOptions {
        adapter: adapter.clone(),
        chat_id: "chat-notes".into(),
        cache: None,
        frame: None,
    });
    session.start();
    until(|| session.get_snapshot().transcript.messages.len() == 2, None, "the transcript").await;
    assert_eq!(
        session.get_snapshot().transcript.messages.iter().map(|m| m.content.to_string()).collect::<Vec<_>>(),
        vec!["What is left for chat-notes?", "Two items for chat-notes."]
    );
    let control = ChatSessionControl::new(
        adapter.clone(),
        ChatSessionRef::new(&paired.id, "chat-notes"),
        Arc::new(ChatIntentLedger::default()),
    )
    .unwrap();
    let _detach = control.attach();

    // A run that B started asks for approval; this Mac sees it, the sidebar flags it, and approving reaches B.
    studio.runs.begin("run-1", "chat-notes", HostRunOrigin::Renderer);
    studio.runs.publish("run-1", "chat:delta", &json!({ "delta": "Drafting the notes" }));
    studio.runs.publish("run-1", "chat:approval", &approval("ap-1", "call-1"));
    until(|| session.get_snapshot().run.approvals.len() == 1, None, "the approval").await;
    until(
        || feed().is_some_and(|f| f.runs.iter().any(|r| r.run_id == "run-1" && r.state == "needs_approval")),
        None,
        "the run state in the feed",
    )
    .await;
    let (_, waiting) = sidebar().await;
    assert_eq!(
        waiting.chats.iter().find(|c| c.chat_id == "chat-notes").map(|c| c.row_state),
        Some(ChatRowState::NeedsApproval)
    );
    let approved = control.respond_approval(approve("run-1", "ap-1", "allow")).await.unwrap();
    assert_eq!(approved, Some(HostChatApprovalResult::Applied));
    until(|| session.get_snapshot().run.approvals.is_empty(), None, "the approval to clear").await;

    // A second approval is denied, then the run is stopped.
    studio.runs.publish("run-1", "chat:approval", &approval("ap-2", "call-2"));
    until(|| session.get_snapshot().run.approvals.len() == 1, None, "the second approval").await;
    control.respond_approval(approve("run-1", "ap-2", "deny")).await.unwrap();
    assert!(control.cancel("run-1").await.unwrap());
    assert_eq!(studio.effects.lock().unwrap().approvals, vec!["ap-1:allow", "ap-2:deny"]);
    assert_eq!(studio.effects.lock().unwrap().cancels, vec!["run-1"]);
    until(|| session.get_snapshot().run.status == RemoteRunStatus::Cancelled, None, "the stopped run").await;

    // Continue the chat: the turn runs on B and its reply appears here.
    control.send("Ship the release", ChatSendExtras::default()).await.unwrap();
    assert_eq!(studio.turns(), vec![("chat-notes".to_owned(), "Ship the release".to_owned())]);
    let turn_run = studio.state.lock().unwrap().turns[0].2.clone();
    until(|| session.get_snapshot().run.run_id.as_deref() == Some(turn_run.as_str()), None, "the new turn's run").await;
    studio.reply("chat-notes", "Released.");
    studio.runs.publish(&turn_run, "chat:done", &json!({}));
    until(
        || session.get_snapshot().transcript.messages.last().is_some_and(|m| m.content.as_str() == "Released."),
        None,
        "the reply",
    )
    .await;

    // Start new work on B: a chat in B's project.
    let starter = RemoteNewChatControl::new(
        adapter.clone(),
        Arc::new(ChatIntentLedger::default()),
        Arc::new(RemoteNewChatMemory::default()),
    );
    let _detach_starter = starter.attach();
    let started = starter
        .start(HostNewChatInput { workspace_id: "ws-site".into(), model: None }, "Plan the launch", &[])
        .await
        .unwrap();
    assert_eq!(studio.workspace_of(&started.chat_id).as_deref(), Some("ws-site"));
    assert_eq!(studio.turns().last().cloned(), Some((started.chat_id.clone(), "Plan the launch".to_owned())));
    until(
        || {
            feed().is_some_and(|f| {
                f.summaries.iter().any(|row| row.get("id").and_then(|v| v.as_str()) == Some(started.chat_id.as_str()))
            })
        },
        None,
        "the new chat in the feed",
    )
    .await;
    assert!(sidebar().await.1.chats.iter().any(|c| c.chat_id == started.chat_id), "the new chat is in the sidebar");

    // Open a Bot chat on Mac B: creates one on the first call, reuses it on the second.
    let bot_chat_1 = starter.open_bot_chat("bot-reviewer").await.unwrap();
    let bot_chat_2 = starter.open_bot_chat("bot-reviewer").await.unwrap();
    assert_eq!(bot_chat_1, bot_chat_2);
    assert!(studio.state.lock().unwrap().chats.contains_key(&bot_chat_1));

    // The link drops: the host feed retries locally from its cursor without dropping the supervisor.
    // B's feed runs on other threads, so what the new chats changed must reach this Mac first.
    studio.feed.refresh().await.unwrap();
    let sequence_before = studio.feed.sequence();
    until(|| feed().is_some_and(|f| f.sequence == sequence_before), None, "the feed's last events").await;
    let received_before = host.received.lock().unwrap().len();
    host.drop_connections();
    let feed_resume = || {
        host.received.lock().unwrap()[received_before..]
            .iter()
            .find(|entry| entry.line.starts_with("GET /api/aiden/v1/host/events"))
            .cloned()
    };
    until(|| feed_resume().is_some(), Some(&timers), "the local feed resume").await;
    assert!(matches!(status(), Some(PeerSupervisorState::Connected { .. })));
    let resume = feed_resume().unwrap();
    assert_eq!(
        resume.headers.get("last-event-id").cloned(),
        Some(format!("{}:{sequence_before}", feed().unwrap().epoch.unwrap())),
        "the feed resumes from where it was"
    );
    // B has nothing new to send, and its heartbeat is an hour away: the resumed feed is live at once.
    until(
        || {
            matches!(status(), Some(PeerSupervisorState::Connected { .. }))
                && manager
                    .statuses()
                    .iter()
                    .find(|s| s.host_id == paired.id)
                    .is_some_and(|s| s.feed == aiden_peer::PeerFeedState::Live)
                && feed().is_some_and(|f| !f.stale)
        },
        None,
        "the live feed",
    )
    .await;
    assert!(sidebar().await.1.chats.iter().all(|c| !c.stale), "B's rows are current again");

    // When B becomes genuinely unreachable past the local retry window, the host transitions to
    // backoff, marks its rows stale, and recovers once B answers again (peer-multi-host-acceptance.test.ts:497-524).
    host.set_available(false);
    host.drop_connections();
    until(|| !matches!(status(), Some(PeerSupervisorState::Connected { .. })), Some(&timers), "the dead host drop")
        .await;
    assert!(matches!(status(), Some(PeerSupervisorState::Backoff { .. })), "unreachable host enters backoff");
    let (offline_host, offline) = sidebar().await;
    assert_ne!(offline_host.availability, HostAvailability::Online);
    assert!(offline.chats.iter().all(|c| c.stale), "offline host rows are marked stale");

    host.set_available(true);
    until(
        || {
            matches!(status(), Some(PeerSupervisorState::Connected { .. }))
                && manager
                    .statuses()
                    .iter()
                    .find(|s| s.host_id == paired.id)
                    .is_some_and(|s| s.feed == aiden_peer::PeerFeedState::Live)
                && feed().is_some_and(|f| !f.stale)
        },
        Some(&timers),
        "recovery from dead host",
    )
    .await;
    assert!(sidebar().await.1.chats.iter().all(|c| !c.stale), "B's rows recover after host returns");

    // B renews its key: the pin no longer matches and this Mac blocks rather than trusting it.
    host.rotate_leaf();
    until(|| matches!(status(), Some(PeerSupervisorState::Blocked { .. })), Some(&timers), "the identity block").await;
    assert_eq!(status(), Some(PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged }));
    let (blocked_host, blocked) = sidebar().await;
    assert_eq!(blocked_host.availability, HostAvailability::Blocked);
    assert!(blocked.chats.iter().all(|c| c.stale), "B's rows stay visible but stale");
    let _ignored = manager.reconnect(&paired.id, false).await;
    assert_eq!(
        status(),
        Some(PeerSupervisorState::Blocked { reason: PeerBlockedReason::IdentityChanged }),
        "a plain reconnect cannot clear it"
    );

    // Pairing again with a fresh setup code replaces the trust and supervision resumes.
    let repair_code = host.open_setup_code(true);
    registry
        .pair_with_setup_code(
            PeerSetupCodeInput { endpoint: host.lan_endpoint.clone(), code: repair_code, instance_id: None },
            None,
            PeerPairingOptions { replace_host_id: Some(paired.id.clone()) },
        )
        .await
        .expect("re-pair with fresh setup code");
    let _ignored = manager.reconnect(&paired.id, true).await;
    until(|| matches!(status(), Some(PeerSupervisorState::Connected { .. })), Some(&timers), "the repaired connection")
        .await;
    until(|| feed().is_some_and(|f| !f.stale), None, "the fresh feed").await;
    let (repaired_host, repaired) = sidebar().await;
    assert_eq!(repaired_host.availability, HostAvailability::Online);
    assert!(repaired.chats.iter().any(|c| c.chat_id == "chat-notes" && !c.stale));

    session.dispose();
    adapter.dispose();
    manager.close();
    studio.feed.close();
    host.close().await;
}
