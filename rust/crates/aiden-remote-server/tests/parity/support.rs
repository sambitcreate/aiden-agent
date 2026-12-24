//! Shared fixtures: the TS router fixture (`fixture(options)` in `aiden-remote-router.test.ts`)
//! over the real router, chat service, stream service and chat store, with a recording device
//! registry and turn runner in place of the TS fakes.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chats::store::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
use aiden_json::{Object, Value, json};
use aiden_remote_crypto::{CryptoError, RandomSource};
use aiden_remote_host::pairing::{PairingDependencies, PairingService, PairingTransport};
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::state::{
    AuthenticatedDevice, BotsSupported, DeviceType, IssueDeviceInput, IssuedCredential, StateDependencies,
    StateRegistry, StateStorage, create_default_state,
};
use aiden_remote_host::streams::{StreamOptions, StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult, app_proposals::CardAuthority};
use aiden_remote_proto::Capability;
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_server::chats::{ChatService, ChatServiceDeps, TurnRefusal, TurnRunner, TurnStart};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::http::Reply;
use aiden_remote_server::router::{Request, RequestLog, Router, RouterDeps, UsageSource};
use aiden_remote_server::sse::SseTiming;
use sha2::Digest;
use tokio_util::sync::CancellationToken;

/// The fixture's credential.
pub fn token() -> String {
    "a".repeat(43)
}

/// `Bearer aaaa…`.
pub fn bearer() -> String {
    format!("Bearer {}", token())
}

/// A pin that passes `isSpkiPin` (router tests that never handshake).
pub fn fake_pin() -> String {
    format!("sha256/{}=", "A".repeat(43))
}

/// Recorded side effects, as the TS fixture's `calls`.
pub type Calls = Arc<Mutex<Vec<String>>>;

/// Recorded calls with a prefix.
pub fn calls_with(calls: &Calls, prefix: &str) -> Vec<String> {
    calls.lock().unwrap().iter().filter(|c| c.starts_with(prefix)).cloned().collect()
}

/// `options.authenticate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// A live device.
    Valid,
    /// A revoked credential.
    Revoked,
    /// A device with no grants.
    Denied,
    /// An unknown credential.
    Invalid,
}

/// Deterministic randomness (a counter fill).
pub struct CountingRandom(AtomicU64);

impl Default for CountingRandom {
    fn default() -> Self {
        Self(AtomicU64::new(1))
    }
}

impl RandomSource for CountingRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        for (index, byte) in buf.iter_mut().enumerate() {
            *byte = (seed as u8).wrapping_mul(31).wrapping_add(index as u8);
        }
        Ok(())
    }
}

/// The TS fixture's `devices`.
pub struct FakeDevices {
    pub auth: Auth,
    pub device_id: String,
    pub device_type: DeviceType,
    pub capabilities: Vec<Capability>,
    pub accepts_bot: bool,
    pub accepts_progress: bool,
    pub blocked: AtomicBool,
    pub calls: Calls,
}

impl Devices for FakeDevices {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        Box::pin(async move {
            if credential != token() || self.auth == Auth::Invalid {
                return Ok(None);
            }
            Ok(Some(AuthenticatedDevice {
                id: self.device_id.clone(),
                name: "iPhone".to_owned(),
                device_type: self.device_type,
                capabilities: if self.auth == Auth::Denied { Vec::new() } else { self.capabilities.clone() },
                accepts_bot_capabilities: self.accepts_bot,
                accepts_progress_capabilities: self.accepts_progress,
                revoked: self.auth == Auth::Revoked,
            }))
        })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if self.blocked.load(Ordering::SeqCst) {
            return Err(HostError::service(
                aiden_remote_proto::ErrorCode::CredentialRevoked,
                "This device was revoked in Aiden Settings.",
                403,
            ));
        }
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, device_id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!("device-identity:{device_id}:{name}"));
            Ok(Some(name.to_owned()))
        })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        device_id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!("device-capabilities:{device_id}:{}", accepts.join(",")));
            if self.auth == Auth::Revoked {
                return Ok(None);
            }
            let mut out = self.capabilities.clone();
            out.extend(accepts.iter().filter_map(|a| Capability::parse(a)));
            Ok(Some(out))
        })
    }
}

/// The TS fixture's model catalog: one provider with `model-1`, plus the custom pair the context
/// meter prices (revision 41).
pub struct FakeModels;

impl ModelsPort for FakeModels {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [
                {
                    "id": "provider-1",
                    "label": "Provider",
                    "models": [{"id": "model-1", "label": "Model 1", "supportsImages": false}],
                },
                {
                    "id": "custom:local",
                    "label": "Local",
                    "models": [{"id": "org/model-large:free", "label": "Large", "supportsImages": false}],
                },
            ],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

/// One projected workspace, `workspace-1`.
pub struct FakeWorkspaces;

impl WorkspacesPort for FakeWorkspaces {
    fn list(&self) -> HostResult<Vec<Value>> {
        Ok(vec![json!({
            "id": "workspace-1",
            "name": "Aiden Agent",
            "permission": "ask",
            "memoryEnabled": true,
            "hasFolder": true,
            "isManagedWorktree": false,
            "createdAt": "1970-01-01T00:00:01.000Z",
            "updatedAt": "1970-01-01T00:00:01.000Z",
            "revision": format!("rev_{}", "w".repeat(43)).as_str(),
        })])
    }
}

/// The TS fixture's usage summary (`totals.requests` 12).
pub struct FakeUsage(pub Calls);

impl UsageSource for FakeUsage {
    fn summary(&self, range: &str) -> HostResult<Value> {
        self.0.lock().unwrap().push(format!("usage:{range}"));
        Ok(json!({
            "range": range,
            "generatedAt": "1970-01-01T00:00:05.000Z",
            "totals": {"requests": 12, "inputTokens": 100, "outputTokens": 50, "cachedTokens": 0},
            "providers": [],
            "daily": [],
        }))
    }
}

/// The TS fixture's turn runner: records each call and keeps each stream's owner so a test can
/// publish run events through it. Cancel and approval calls record the owner document the
/// stream service routes them through ([`owner_document`]), which names the device and stream.
#[derive(Default)]
pub struct FakeTurns {
    pub calls: Calls,
    pub owners: Mutex<HashMap<String, StreamOwner>>,
    pub busy: AtomicBool,
    pub refuse: AtomicBool,
    /// Milliseconds `start` waits before it records the call (a slow runner start).
    pub start_delay_ms: AtomicU64,
}

impl FakeTurns {
    /// The owner of `stream_id`.
    pub fn owner(&self, stream_id: &str) -> StreamOwner {
        self.owners.lock().unwrap().get(stream_id).cloned().expect("a started stream")
    }

    /// The only started stream.
    pub fn only_stream(&self) -> String {
        let owners = self.owners.lock().unwrap();
        assert_eq!(owners.len(), 1, "one started stream");
        owners.keys().next().cloned().unwrap_or_default()
    }
}

impl TurnRunner for FakeTurns {
    fn is_busy(&self, _chat_id: &str) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>> {
        Box::pin(async move {
            let delay = self.start_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            self.calls.lock().unwrap().push(format!("turn:{}:{}", start.chat_id, start.text));
            if self.refuse.load(Ordering::SeqCst) {
                return Err(TurnRefusal::Failed("Aiden could not start this turn.".to_owned()));
            }
            self.owners.lock().unwrap().insert(start.stream_id.clone(), start.owner);
            Ok(())
        })
    }

    fn start_bot(&self, start: TurnStart, _bot_audience_id: String) -> BoxFut<'_, Result<(), TurnRefusal>> {
        self.start(start)
    }

    fn cancel(&self, stream_id: &str, owner: &str) -> bool {
        self.calls.lock().unwrap().push(format!("cancel:{owner}:{stream_id}"));
        true
    }

    fn approve(
        &self,
        approval_id: &str,
        decision: ApprovalDecision,
        owner: &str,
        scope: Option<ApprovalScope>,
    ) -> bool {
        let decision = match decision {
            ApprovalDecision::Allow => "allow",
            ApprovalDecision::Deny => "deny",
        };
        let scope = match scope {
            Some(ApprovalScope::Once) => ":once",
            Some(ApprovalScope::Chat) => ":chat",
            Some(ApprovalScope::Always) => ":always",
            None => "",
        };
        self.calls.lock().unwrap().push(format!("approval:{owner}:{approval_id}:{decision}{scope}"));
        true
    }
}

/// `fixture(options)`.
pub struct Options {
    pub auth: Auth,
    pub capabilities: Vec<&'static str>,
    pub device_id: String,
    pub device_type: DeviceType,
    pub accepts_bot: bool,
    pub accepts_progress: bool,
    /// `false` leaves the chat surface (chats, streams, workspaces, models) unwired.
    pub chats: bool,
    /// Transcript messages to seed in `chat-1` beyond the first exchange.
    pub extra_messages: usize,
    /// `/server` `host.platform`.
    pub host_platform: &'static str,
    /// `/server` `host.kind`.
    pub host_kind: &'static str,
    /// Replaces the fixture's stream service (`streamsOverride`).
    pub streams: Option<StreamService>,
    /// Approval expiry lifetime override (TS fake uses 60 s).
    pub approval_lifetime_ms: Option<i64>,
    /// Approval `canAllow` override (TS fake defaults to `false`).
    pub approval_can_allow: Option<bool>,
    /// Wires the shared read-marker store (`chat-read-state-v1`).
    pub read_markers: bool,
    /// Wires stream input admission (`POST /streams/{id}/inputs`).
    pub submit_input: bool,
    /// Wires a shared Inbox triage store (`chat-triage-v1`, `POST /chats/{id}/triage`).
    pub triage: Option<Arc<aiden_chats::ChatTriageStore>>,
    /// Puts the chat store behind a [`ClassificationGate`] the test can make fail (TS
    /// `chatClassification`).
    pub classification_gate: bool,
    /// Wires chat forks (TS `forks: "plain" | "summary"`).
    pub forks: Option<ForkMode>,
    /// Wires the host question responder (TS fixture default; `questionsAvailable: false` unwires
    /// it). Records `question:{ownerDocument}:{promptId}:{cancelled}`.
    pub questions: bool,
    /// Wires the v0.3 host surfaces the TS fixture installs by default (workspaces CRUD and the
    /// folder browser, files, Git, schedules, chat progress).
    pub v3: bool,
    /// `agentInterruptAvailable` (default true while `v3`).
    pub agent_interrupt: bool,
    /// Wires the chat skill catalog (`skillsAvailable`, default wired in the TS fixture).
    pub skills: bool,
    /// Wires the host feed (`hostFeed`).
    pub host_feed: bool,
    /// Wires provider creation (`providers`).
    pub providers: bool,
    /// Wires approval mode and rules (`approvalSettings`).
    pub approval_settings: bool,
    /// The chat service saves a phone's Agent Slider selection (`agentSlider`).
    pub agent_slider: bool,
    /// Wires the chat progress projections (`progressAvailable`, default true in the TS fixture).
    pub progress: bool,
    /// The host can continue a chat whose folder is gone (`continueInNewChat`).
    pub continue_in_new_chat: bool,
    /// The host makes worktrees for phones' first messages (`newWorktrees`).
    pub new_worktrees: bool,
    /// Seeds `chat-1` with no messages (a fresh chat).
    pub empty_chat: bool,
    /// Wires the host's context-pressure projection (`contextPressure`).
    pub context_pressure: bool,
    /// Wires the host's background jobs (`backgroundJobs`).
    pub background_jobs: bool,
    /// Wires chat UI panels (`appControls`).
    pub app_controls: Option<Arc<FakeAppControls>>,
    /// Extra opt-in grants this host serves (e.g. schedule cards, approval cards, raw uploads).
    pub opt_ins: Vec<&'static str>,
    /// Wires host runs (`hostRuns`): `RecordingHostRuns::fixture` for the TS `hostRuns: true` fake,
    /// or a real `HostRunService` (TS `hostRuns: service`). Needs `v3`.
    pub host_runs: Option<Arc<dyn aiden_remote_host::ports::HostRunsPort>>,
    /// A real host feed service (TS `hostFeed: new AidenRemoteHostFeedService(...)`). Needs `v3`.
    pub host_feed_live: Option<Arc<aiden_remote_host::host_feed::HostFeedService>>,
    /// Replaces the fixture's schedule fake (TS `keepAwake: keepAwakeOf(service)`). Needs `v3`.
    pub schedules: Option<Arc<dyn aiden_remote_host::ports::SchedulesPort>>,
    /// Wires desktop-only `/server` peer route hints (`peerRoutes`).
    pub peer_routes: Option<aiden_remote_server::router::PeerRoutesFn>,
    /// Contract revision 71: workspace saved pages (`workspaceArtifacts`).
    pub workspace_artifacts: Option<Arc<aiden_remote_server::workspace_artifacts::AidenRemoteWorkspaceArtifactService>>,
    /// Remote Read Aloud playback host (`readAloud`).
    pub read_aloud: Option<Arc<dyn aiden_remote_server::read_aloud::RemoteReadAloudHost>>,
    /// `botChat`: `chat-1` is retained by `bot-1`, under these Bot options.
    pub bot_chat: Option<aiden_remote_server::chats::ChatBots>,
    /// Puts a wrapper around the chat store (call recording).
    pub backend: Option<WrapBackend>,
    /// Adds chat-service options the named fields do not cover.
    pub wire_chats: Option<Box<dyn FnOnce(ChatService) -> ChatService>>,
    /// Adds router dependencies the named fields do not cover.
    pub extend: Option<Box<dyn FnOnce(&mut aiden_remote_server::router::RouterExtensions)>>,
}

/// `Options::backend`.
pub type WrapBackend = Box<
    dyn FnOnce(Arc<dyn aiden_remote_server::chats::ChatBackend>) -> Arc<dyn aiden_remote_server::chats::ChatBackend>,
>;

/// The TS fixture's `forks` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkMode {
    /// `chat-fork-v1` only.
    Plain,
    /// `chat-fork-v1` and `chat-fork-summary-v1`; the seeded chat carries a failed fork summary.
    Summary,
}

/// The real store-backed fork service behind a recorder (`chat-fork:` calls), optionally
/// claiming summary support.
pub struct RecordingForks {
    pub inner: aiden_remote_server::chats::StoreForks,
    pub summaries: bool,
    pub calls: Calls,
}

impl aiden_remote_server::chats::ChatForks for RecordingForks {
    fn supports_summaries(&self) -> bool {
        self.summaries
    }

    fn supports_continue(&self) -> bool {
        self.inner.supports_continue()
    }

    fn fork(
        &self,
        request: &aiden_remote_server::chats::ForkRequest,
        caller: &dyn aiden_remote_server::chats::ForkCaller,
    ) -> Result<Object, aiden_remote_server::chats::ForkFailure> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("chat-fork:{}:{}:{}", request.chat_id, request.message_id, request.position));
        self.inner.fork(request, caller)
    }
}

/// Fork-summary actions that record `fork-summary-<action>:<chat>` and return the chat.
pub struct RecordingSummaries {
    pub store: Arc<dyn aiden_remote_server::chats::ChatBackend>,
    pub calls: Calls,
}

impl RecordingSummaries {
    fn settle(&self, action: &str, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.calls.lock().unwrap().push(format!("fork-summary-{action}:{chat_id}"));
        self.store
            .get(chat_id)
            .map_err(aiden_remote_server::chats::ForkSummaryFailure::Other)?
            .ok_or_else(|| aiden_remote_server::chats::ForkSummaryFailure::State("The summary moved on.".to_owned()))
    }
}

impl aiden_remote_server::chats::ForkSummaryActions for RecordingSummaries {
    fn retry(&self, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.settle("retry", chat_id)
    }

    fn skip(&self, chat_id: &str) -> Result<Object, aiden_remote_server::chats::ForkSummaryFailure> {
        self.settle("skip", chat_id)
    }

    fn cancel(&self, chat_id: &str) -> bool {
        self.calls.lock().unwrap().push(format!("fork-summary-cancel:{chat_id}"));
        true
    }
}

/// A chat store whose reads show the listed chats as forks with a failed summary (the TS
/// fixture's summarized chat), delegating everything else.
pub struct SummarizedForkStore {
    pub inner: Arc<dyn aiden_remote_server::chats::ChatBackend>,
    pub summarized: String,
}

impl aiden_remote_server::chats::ChatBackend for SummarizedForkStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.inner.list_summary_metadata()
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.inner.list_all()
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        self.inner.list_regular(workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        let mut chat = self.inner.get(chat_id)?;
        if chat_id == self.summarized
            && let Some(chat) = chat.as_mut()
        {
            chat.insert(
                "forkedFrom",
                json!({
                    "chatId": "chat-source",
                    "messageId": "message-source-1",
                    "position": "after",
                    "at": 1_000.0,
                    "summary": {"state": "failed", "afterMessageId": "message-assistant-1"},
                }),
            );
        }
        Ok(chat)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        self.inner.create(workspace_id, provider_id, model)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        self.inner.append(chat_id, message, provider_id, model)
    }
}

/// How [`ClassifyingStore`] answers chat classification (`list_all`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classification {
    /// The real store answers.
    Store,
    /// The chat is not in the index.
    Missing,
    /// The index cannot be read.
    Error,
}

/// The switch a test flips; it also records transcript reads (`chat-get:`).
pub struct ClassificationGate {
    pub mode: Mutex<Classification>,
    pub calls: Calls,
}

/// A chat store whose classification can be made to miss or fail, delegating everything else.
pub struct ClassifyingStore {
    pub inner: Arc<ChatStore>,
    pub gate: Arc<ClassificationGate>,
}

impl aiden_remote_server::chats::ChatBackend for ClassifyingStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        aiden_remote_server::chats::ChatBackend::list_summary_metadata(self.inner.as_ref())
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        match *self.gate.mode.lock().unwrap() {
            Classification::Store => aiden_remote_server::chats::ChatBackend::list_all(self.inner.as_ref()),
            Classification::Missing => Ok(Vec::new()),
            Classification::Error => Err(HostError::msg("chat index unavailable")),
        }
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        aiden_remote_server::chats::ChatBackend::list_regular(self.inner.as_ref(), workspace_id)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        if *self.gate.mode.lock().unwrap() != Classification::Store {
            self.gate.calls.lock().unwrap().push(format!("chat-get:{chat_id}"));
        }
        aiden_remote_server::chats::ChatBackend::get(self.inner.as_ref(), chat_id)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        aiden_remote_server::chats::ChatBackend::create(self.inner.as_ref(), workspace_id, provider_id, model)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        aiden_remote_server::chats::ChatBackend::append(self.inner.as_ref(), chat_id, message, provider_id, model)
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            auth: Auth::Valid,
            capabilities: vec!["server:read"],
            device_id: "device-authorized-12345678".to_owned(),
            device_type: DeviceType::Iphone,
            accepts_bot: false,
            accepts_progress: false,
            chats: true,
            extra_messages: 0,
            host_platform: "darwin",
            host_kind: "desktop",
            streams: None,
            approval_lifetime_ms: None,
            approval_can_allow: None,
            read_markers: false,
            submit_input: false,
            triage: None,
            classification_gate: false,
            forks: None,
            questions: false,
            v3: false,
            agent_interrupt: true,
            skills: false,
            host_feed: false,
            providers: false,
            approval_settings: false,
            agent_slider: false,
            progress: true,
            continue_in_new_chat: false,
            new_worktrees: false,
            empty_chat: false,
            context_pressure: false,
            background_jobs: false,
            app_controls: None,
            opt_ins: Vec::new(),
            host_runs: None,
            host_feed_live: None,
            schedules: None,
            peer_routes: None,
            workspace_artifacts: None,
            read_aloud: None,
            bot_chat: None,
            backend: None,
            wire_chats: None,
            extend: None,
        }
    }
}

/// The TS fixture's `appControls`: a memory panel whose owner consent a test can flip.
pub struct FakeAppControls {
    pub enabled: AtomicBool,
    pub reads: AtomicU64,
    pub writes: AtomicU64,
}

impl Default for FakeAppControls {
    fn default() -> Self {
        Self { enabled: AtomicBool::new(false), reads: AtomicU64::new(0), writes: AtomicU64::new(0) }
    }
}

impl aiden_remote_host::ports::AppControlsPort for FakeAppControls {
    fn enabled(&self) -> aiden_remote_host::util::BoxFut<'_, bool> {
        let enabled = self.enabled.load(Ordering::SeqCst);
        Box::pin(async move { enabled })
    }

    fn get(&self, _authority: &CardAuthority, _chat_id: &str, _panel_id: &str) -> HostResult<Value> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"version": 1, "title": "Memory", "target": "Paired computer", "policy": "safe", "rows": []}))
    }

    fn apply<'a>(
        &'a self,
        _authority: &'a CardAuthority,
        _chat_id: &'a str,
        _panel_id: &'a str,
        _body: &'a Value,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(HostError::msg("unexpected write")) })
    }
}

impl Options {
    /// A fixture whose device holds `capabilities`.
    pub fn with(capabilities: &[&'static str]) -> Self {
        Self { capabilities: capabilities.to_vec(), ..Self::default() }
    }
}

/// The fixture's workspace projection.
pub fn fixture_workspace() -> Value {
    json!({
        "id": "workspace-1",
        "name": "Aiden Agent",
        "permission": "ask",
        "memoryEnabled": true,
        "hasFolder": true,
        "isManagedWorktree": false,
        "createdAt": "1970-01-01T00:00:01.000Z",
        "updatedAt": "1970-01-01T00:00:01.000Z",
        "revision": format!("rev_{}", "w".repeat(43)).as_str(),
    })
}

/// The TS fixture's workspace management, browser, files, Git, schedules and progress fakes.
pub struct V3Host {
    pub calls: Calls,
    pub agent_interrupt: bool,
}

impl aiden_remote_host::ports::WorkspaceManagementPort for V3Host {
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        _body: &'a Value,
        _aborted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("create:{device_id}:{key}"));
        Box::pin(async move { Ok(fixture_workspace()) })
    }

    fn update(&self, workspace_id: &str, revision: &str, _body: &Value) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("update:{workspace_id}:{revision}"));
        let mut workspace = fixture_workspace();
        workspace.as_object_mut().unwrap().insert("id".to_owned(), Value::from(workspace_id));
        Ok(workspace)
    }

    fn remove(&self, workspace_id: &str, revision: &str) -> HostResult<()> {
        self.calls.lock().unwrap().push(format!("remove:{workspace_id}:{revision}"));
        Ok(())
    }
}

impl aiden_remote_host::ports::WorkspaceBrowserPort for V3Host {
    fn list_roots(&self, device_id: &str) -> HostResult<Value> {
        Ok(json!({
            "roots": [{
                "id": "root-1",
                "label": "Projects",
                "location": format!("loc_{}", "l".repeat(43)).as_str(),
                "policyRevision": "policy-1",
            }],
            "deviceId": device_id,
        }))
    }

    fn list_children(&self, device_id: &str, location: &str, cursor: Option<&str>) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("children:{device_id}:{location}:{}", cursor.unwrap_or("")));
        Ok(json!({ "rootId": "root-1", "label": "Projects", "breadcrumbs": [], "entries": [] }))
    }

    fn create_selection(&self, device_id: &str, location: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("selection:{device_id}:{location}"));
        Ok(json!({
            "selection": format!("sel_{}", "s".repeat(43)).as_str(),
            "displayName": "Projects",
            "expiresAt": "1970-01-01T00:01:00.000Z",
        }))
    }
}

impl aiden_remote_host::ports::FilesPort for V3Host {
    fn list(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("files:{device_id}:{workspace_id}"));
        Ok(json!({ "entries": [{ "id": format!("file_{}", "f".repeat(43)).as_str(), "name": "Sources" }] }))
    }

    fn children(
        &self,
        device_id: &str,
        workspace_id: &str,
        directory: Option<&str>,
        cursor: Option<&str>,
    ) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!(
            "file-page:{device_id}:{workspace_id}:{}:{}",
            directory.unwrap_or(""),
            cursor.unwrap_or("")
        ));
        Ok(json!({
            "workspaceId": workspace_id,
            "entries": [],
            "hasMore": false,
        }))
    }

    fn read(&self, device_id: &str, workspace_id: &str, file_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("file-read:{device_id}:{workspace_id}:{file_id}"));
        Ok(json!({ "displayPath": "Sources/App.swift" }))
    }

    fn write(&self, device_id: &str, workspace_id: &str, file_id: &str, _body: &Value) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("file-write:{device_id}:{workspace_id}:{file_id}"));
        Ok(json!({ "version": "b".repeat(64) }))
    }
}

impl aiden_remote_host::ports::GitPort for V3Host {
    fn review(&self, device_id: &str, workspace_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("git-review:{device_id}:{workspace_id}"));
        Ok(json!({ "result": { "kind": "review" } }))
    }

    fn worktrees(&self, _device_id: &str, _workspace_id: &str) -> HostResult<Value> {
        Ok(json!({ "worktrees": [] }))
    }

    fn create_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        _body: &'a Value,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("git-worktree-create:{device_id}:{workspace_id}:{key}"));
        Box::pin(async move { Ok(json!({ "result": { "kind": "worktree" } })) })
    }

    fn delete_managed_worktree<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        revision: &'a str,
        key: &'a str,
        _body: &'a Value,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("git-worktree-delete:{device_id}:{workspace_id}:{revision}:{key}"));
        Box::pin(async move { Ok(json!({ "result": { "kind": "removed" } })) })
    }

    fn diff(&self, device_id: &str, workspace_id: &str, _body: &Value) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("git-diff:{device_id}:{workspace_id}"));
        Ok(json!({ "result": { "kind": "diff" } }))
    }

    fn commit<'a>(
        &'a self,
        device_id: &'a str,
        workspace_id: &'a str,
        key: &'a str,
        _body: &'a Value,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("git-commit:{device_id}:{workspace_id}:{key}"));
        Box::pin(async move { Ok(json!({ "result": { "kind": "commit" } })) })
    }
}

impl aiden_remote_host::ports::SchedulesPort for V3Host {
    fn list(&self, device_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("schedule-list:{device_id}"));
        Ok(json!({ "tasks": [] }))
    }

    fn scripts(&self, device_id: &str, workspace_id: Option<&str>) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("schedule-scripts:{device_id}:{}", workspace_id.unwrap_or("")));
        Ok(
            json!({ "scripts": [{ "id": format!("script_{}", "s".repeat(43)).as_str(), "name": "Check", "fileName": "check.sh" }] }),
        )
    }

    fn mcp_servers(&self) -> HostResult<Value> {
        Ok(json!({ "servers": [{ "id": "mcp-1", "name": "GitHub" }] }))
    }

    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        _body: &'a Value,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("schedule-create:{device_id}:{key}"));
        Box::pin(async move { Ok(json!({ "id": "task-1", "revision": "rev-task-1" })) })
    }

    fn action<'a>(
        &'a self,
        device_id: &'a str,
        task_id: &'a str,
        action: &'a str,
        revision: &'a str,
        key: &'a str,
        _body: Option<&'a Value>,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<aiden_remote_host::ports::ActionOutcome>> {
        self.calls.lock().unwrap().push(format!("schedule-{action}:{device_id}:{task_id}:{revision}:{key}"));
        Box::pin(async move {
            Ok(if action == "run" {
                aiden_remote_host::ports::ActionOutcome::Body(json!({ "runId": "run-1" }))
            } else {
                aiden_remote_host::ports::ActionOutcome::Body(json!({ "id": task_id }))
            })
        })
    }

    fn runs(&self, task_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("schedule-runs:{task_id}"));
        Ok(json!({ "runs": [] }))
    }

    fn notifications(&self, since: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("schedule-notifications:{since}"));
        Ok(json!({ "notifications": [], "now": 2_000 }))
    }
}

/// The TS background-job views, already ordered running first and newest first.
fn background_job_views(stopped_job: Option<&str>) -> Value {
    let view = |id: &str, command: &str, state: &str, ports: Value, extra: Value| -> Value {
        let mut job = json!({
            "id": id,
            "chatId": "chat-1",
            "workspaceId": "workspace-1",
            "command": command,
            "state": state,
            "startedAt": 1_787_166_000_000.0,
            "outputBytes": 10,
            "ports": ports,
        });
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                job.as_object_mut().unwrap().insert(key.clone(), value.clone());
            }
        }
        job
    };
    let mut jobs = vec![
        view("job_5e6f7a8b", "node api.js &", "running", json!([3000]), json!({"fromCommand": true})),
        view("job_1a2b3c4d", "npm run dev", "running", json!([5173]), json!({"label": "Run the dev server"})),
        view("job_00000001", "npm run build", "failed", json!([]), json!({"exitCode": 1})),
    ];
    if let Some(stopped) = stopped_job
        && let Some(job) = jobs.iter_mut().find(|job| job.get("id").and_then(Value::as_str) == Some(stopped))
    {
        job.as_object_mut().unwrap().insert("state".to_owned(), Value::from("stopped"));
        job.as_object_mut().unwrap().insert("endReason".to_owned(), Value::from("person"));
        job.as_object_mut().unwrap().insert("ports".to_owned(), json!([]));
    }
    json!({ "jobs": jobs })
}

impl aiden_remote_host::ports::BackgroundJobsPort for V3Host {
    fn list(&self, chat_id: &str) -> HostResult<Value> {
        self.calls.lock().unwrap().push(format!("jobs-list:{chat_id}"));
        Ok(background_job_views(None))
    }

    fn stop<'a>(&'a self, chat_id: &'a str, job_id: &'a str) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        let known = matches!(job_id, "job_1a2b3c4d" | "job_5e6f7a8b" | "job_00000001");
        if known {
            self.calls.lock().unwrap().push(format!("job-stop:{chat_id}:{job_id}"));
        }
        Box::pin(async move {
            if !known {
                return Err(HostError::service(
                    aiden_remote_proto::ErrorCode::NotFound,
                    "This job is no longer available.",
                    404,
                ));
            }
            Ok(background_job_views(Some(job_id)))
        })
    }
}

impl aiden_remote_host::ports::ApprovalSettingsPort for V3Host {
    fn mode(&self) -> aiden_remote_host::util::BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-mode".to_owned());
        Box::pin(async { Ok(json!({"mode": "ask", "autoAvailable": true})) })
    }

    fn set_mode<'a>(&'a self, _body: &'a Value) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-set-mode".to_owned());
        Box::pin(async { Ok(json!({"mode": "never", "autoAvailable": true})) })
    }

    fn rules(&self) -> aiden_remote_host::util::BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-rules".to_owned());
        Box::pin(async { Ok(json!({"rows": []})) })
    }

    fn add_rule<'a>(&'a self, _body: &'a Value) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-add".to_owned());
        Box::pin(async { Ok(json!({"rows": []})) })
    }

    fn picker(&self) -> aiden_remote_host::util::BoxFut<'_, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-picker".to_owned());
        Box::pin(async { Ok(json!({"options": []})) })
    }

    fn change_rule<'a>(&'a self, _body: &'a Value) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-change".to_owned());
        Box::pin(async { Ok(json!({"rows": []})) })
    }

    fn remove_rule<'a>(&'a self, _body: &'a Value) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push("approvals-remove".to_owned());
        Box::pin(async { Ok(json!({"rows": []})) })
    }
}

impl aiden_remote_host::ports::HostFeedPort for V3Host {
    fn open(&self, device_id: &str, _bot_handoffs: bool, cursor: Option<&str>) -> HostResult<Vec<(u64, Value)>> {
        self.calls.lock().unwrap().push(format!("host-feed:{device_id}:{}", cursor.unwrap_or("")));
        Ok(Vec::new())
    }
}

impl aiden_remote_host::ports::ProvidersPort for V3Host {
    fn create<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        _body: &'a Value,
        _admitted: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Value>> {
        self.calls.lock().unwrap().push(format!("provider-create:{device_id}:{key}"));
        Box::pin(async move { Ok(json!({"id": "custom:remote-test", "label": "Private", "models": ["vision"]})) })
    }
}

impl aiden_remote_host::ports::ChatProgressPort for V3Host {
    fn task_snapshot<'a>(
        &'a self,
        _device_id: &'a str,
        chat_id: &'a str,
    ) -> aiden_remote_host::util::BoxFut<'a, HostResult<Option<Value>>> {
        self.calls.lock().unwrap().push(format!("task-snapshot:{chat_id}"));
        Box::pin(async move {
            Ok(Some(json!({
                "version": 1,
                "chatId": chat_id,
                "availability": "ready",
                "epoch": "epoch_fixture_01",
                "revision": 3,
                "updatedAt": "1970-01-01T00:00:04.000Z",
                "tasks": [],
            })))
        })
    }

    fn agent_roster(&self, _device_id: &str, chat_id: &str, turn_id: Option<&str>) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("agent-roster:{chat_id}:{}", turn_id.unwrap_or("")));
        let mut roster = json!({
            "version": 1,
            "chatId": chat_id,
            "availability": "ready",
            "epoch": "epoch_fixture_01",
            "revision": 2,
            "updatedAt": "1970-01-01T00:00:04.000Z",
            "agents": [],
        });
        if let Some(turn_id) = turn_id {
            roster.as_object_mut().unwrap().insert("turnId".to_owned(), Value::from(turn_id));
        }
        Ok(Some(roster))
    }

    fn events(
        &self,
        _device_id: &str,
        chat_id: &str,
        after: u64,
        grants: &[aiden_remote_proto::Capability],
    ) -> HostResult<Vec<(u64, Value)>> {
        let grants: Vec<&str> = grants.iter().map(|c| c.as_str()).collect();
        self.calls.lock().unwrap().push(format!("progress-events:{chat_id}:{after}:{}", grants.join(",")));
        Ok(Vec::new())
    }

    fn interrupt_agent(&self, device_id: &str, chat_id: &str, agent_id: &str) -> HostResult<Option<Value>> {
        if !self.agent_interrupt {
            return Ok(None);
        }
        self.calls.lock().unwrap().push(format!("agent-interrupt:{device_id}:{chat_id}:{agent_id}"));
        Ok(Some(agent_roster_value(chat_id, 5)))
    }

    fn steer_agent(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        instruction: &str,
    ) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("agent-steer:{device_id}:{chat_id}:{agent_id}:{instruction}"));
        Ok(Some(agent_roster_value(chat_id, 6)))
    }

    fn retry_agent(&self, device_id: &str, chat_id: &str, agent_id: &str) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("agent-retry:{device_id}:{chat_id}:{agent_id}"));
        Ok(Some(agent_roster_value(chat_id, 7)))
    }

    fn detach_agent(&self, device_id: &str, chat_id: &str, agent_id: &str) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("agent-detach:{device_id}:{chat_id}:{agent_id}"));
        Ok(Some(agent_roster_value(chat_id, 8)))
    }

    fn discard_agent_worktree(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        confirmed: bool,
    ) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("agent-discard:{device_id}:{chat_id}:{agent_id}:{confirmed}"));
        Ok(Some(agent_roster_value(chat_id, 9)))
    }

    fn answer_agent_question(
        &self,
        device_id: &str,
        chat_id: &str,
        agent_id: &str,
        question_id: &str,
        reply: &Value,
    ) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!(
            "agent-question-answer:{device_id}:{chat_id}:{agent_id}:{question_id}:{}",
            reply.as_str().unwrap_or_default()
        ));
        Ok(Some(agent_roster_value(chat_id, 10)))
    }

    fn resume_workflow(&self, device_id: &str, chat_id: &str, workflow_id: &str) -> HostResult<Option<Value>> {
        self.calls.lock().unwrap().push(format!("workflow-resume:{device_id}:{chat_id}:{workflow_id}"));
        Ok(Some(agent_roster_value(chat_id, 11)))
    }
}

/// The roster shape the agent-control fixtures return.
fn agent_roster_value(chat_id: &str, revision: i64) -> Value {
    json!({
        "version": 1,
        "chatId": chat_id,
        "availability": "ready",
        "epoch": "epoch_fixture_01",
        "revision": revision,
        "updatedAt": "1970-01-01T00:00:04.000Z",
        "agents": [],
    })
}

/// The TS fixture's `chatSkills`: one workspace skill, `review-code`.
pub fn skills_fixture() -> aiden_remote_server::chats::ChatSkills {
    use aiden_shared::skill_provenance::SkillInvocationError;
    use aiden_skills::{RegisteredSkill, ResolveFreshSkill, SkillCatalogEntry, SkillRegistryCandidate, SkillSource};

    struct Resolver;
    #[async_trait::async_trait]
    impl ResolveFreshSkill for Resolver {
        async fn resolve_fresh(
            &self,
            _workspace_id: &str,
            _invocation_id: &str,
        ) -> Result<RegisteredSkill, SkillInvocationError> {
            Ok(RegisteredSkill {
                candidate: SkillRegistryCandidate::new(
                    "skill:review",
                    "review-code",
                    "Review changes.",
                    "Review the diff carefully.",
                    SkillSource::Workspace,
                    true,
                ),
                available: true,
                unavailable_reason: None,
                workspace_off: false,
                invocation_id: format!("sk1_{}", "a".repeat(43)),
                tool_key: "skill_review_code".to_owned(),
            })
        }
    }

    aiden_remote_server::chats::ChatSkills {
        device_supports: Some(Arc::new(|_device: &str| Box::pin(async { true }))),
        catalog: Some(Arc::new(|_workspace: &str| {
            Box::pin(async {
                Ok(vec![SkillCatalogEntry {
                    invocation_id: format!("sk1_{}", "a".repeat(43)),
                    name: "review-code".to_owned(),
                    description: "Review changes.".to_owned(),
                    source: SkillSource::Workspace,
                    available: true,
                    unavailable_reason: None,
                }])
            })
        })),
        resolve: Some(Arc::new(Resolver)),
        ..Default::default()
    }
}

/// The v0.3 router extensions the TS fixture installs by default.
pub fn v3_extensions(
    calls: Calls,
    agent_interrupt: bool,
    skills: bool,
    host_feed: bool,
    providers: bool,
    approval_settings: bool,
    _agent_slider: bool,
    progress: bool,
    background_jobs: bool,
    app_controls: Option<Arc<FakeAppControls>>,
    extra_opt_ins: &[&'static str],
) -> aiden_remote_server::router::RouterExtensions {
    let host = Arc::new(V3Host { calls, agent_interrupt });
    let app_controls_enabled = app_controls.as_ref().is_some_and(|controls| controls.enabled.load(Ordering::SeqCst));
    let features = aiden_remote_server::router::ServerFeatureSupport {
        chat_summaries: true,
        triage: true,
        inbox_signals: true,
        app_controls_enabled,
        tasks: progress,
        agents: progress,
        agent_interrupt: progress && agent_interrupt,
        messages_window: true,
        visuals: true,
        skills,
        host_events: host_feed,
        providers,
        ..Default::default()
    };
    aiden_remote_server::router::RouterExtensions {
        features: Some(features),
        all_legacy_capabilities: true,
        progress: if progress {
            vec![
                aiden_remote_proto::Capability::TasksRead,
                aiden_remote_proto::Capability::AgentsRead,
                aiden_remote_proto::Capability::AgentsWorktrees,
                aiden_remote_proto::Capability::AgentsBackgroundV1,
                aiden_remote_proto::Capability::AgentsControlV1,
                aiden_remote_proto::Capability::AgentsQuestionsV1,
                aiden_remote_proto::Capability::AgentsAcceptanceV1,
                aiden_remote_proto::Capability::AgentsCustomV1,
                aiden_remote_proto::Capability::AgentsUsageV1,
                aiden_remote_proto::Capability::AgentsWatchdogV1,
                aiden_remote_proto::Capability::AgentsWorkflowsV1,
                aiden_remote_proto::Capability::AgentsWorkflowResumeV1,
            ]
        } else {
            Vec::new()
        },
        workspaces: Some(host.clone()),
        workspace_browser: Some(host.clone()),
        files: Some(host.clone()),
        git: Some(host.clone()),
        schedules: Some(host.clone()),
        host_feed: host_feed.then(|| host.clone() as Arc<dyn aiden_remote_host::ports::HostFeedPort>),
        providers: providers.then(|| host.clone() as Arc<dyn aiden_remote_host::ports::ProvidersPort>),
        approval_settings: approval_settings
            .then(|| host.clone() as Arc<dyn aiden_remote_host::ports::ApprovalSettingsPort>),
        opt_ins: extra_opt_ins
            .iter()
            .filter_map(|token| aiden_remote_proto::Capability::parse(token))
            .chain(approval_settings.then_some(aiden_remote_proto::Capability::ApprovalsSettings))
            .collect(),
        background_jobs: background_jobs.then(|| host.clone() as Arc<dyn aiden_remote_host::ports::BackgroundJobsPort>),
        app_controls: app_controls.map(|controls| controls as Arc<dyn aiden_remote_host::ports::AppControlsPort>),
        app_controls_enabled,
        progress_port: progress.then_some(host as Arc<dyn aiden_remote_host::ports::ChatProgressPort>),
        ..Default::default()
    }
}

/// The running fixture.
pub struct App {
    pub router: Arc<Router>,
    pub devices: Arc<FakeDevices>,
    pub calls: Calls,
    pub logs: Arc<Mutex<Vec<RequestLog>>>,
    pub store: Arc<ChatStore>,
    pub chat_id: String,
    pub streams: Option<StreamService>,
    pub turns: Arc<FakeTurns>,
    pub pairing: Arc<PairingService>,
    pub now: Arc<AtomicI64>,
    /// Set by `Options::classification_gate`.
    pub classification: Option<Arc<ClassificationGate>>,
    pub _dir: tempfile::TempDir,
}

/// Seeds `chat-1`'s transcript: one exchange plus `extra` filler messages.
pub fn seed_chat(store: &ChatStore, workspace: &str, extra: usize) -> String {
    seed_chat_of(store, workspace, extra, None)
}

/// [`seed_chat`], retained by `bot` when one is named.
pub fn seed_chat_of(store: &ChatStore, workspace: &str, extra: usize, bot: Option<&str>) -> String {
    let chat = store
        .create(NewChat {
            bot_id: bot.map(str::to_owned),
            // The TS fixture's chat id; the real store keeps it.
            id: Some("chat-1".to_owned()),
            workspace_id: Some(workspace.to_owned()),
            provider_id: Some("provider-1".to_owned()),
            model: Some("model-1".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let meta = || AppendMeta { auto_title: false, ..Default::default() };
    store
        .append_message(
            &id,
            &json!({"id": "message-user-1", "role": "user", "content": "Hello", "createdAt": 1_000.0}),
            meta(),
        )
        .unwrap();
    store
        .append_message(
            &id,
            &json!({"id": "message-assistant-1", "role": "assistant", "content": "Hi there.", "createdAt": 2_000.0}),
            meta(),
        )
        .unwrap();
    for index in 0..extra {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        let text = format!("Message {index}: {}", "The Remote transcript repeats this sentence. ".repeat(4));
        store
            .append_message(
                &id,
                &json!({"id": format!("message-fill-{index}").as_str(), "role": role, "content": text.as_str(), "createdAt": 3_000.0 + index as f64}),
                meta(),
            )
            .unwrap();
    }
    id
}

/// A state registry over memory (pairing needs one).
pub fn memory_registry(now: Arc<AtomicI64>) -> Arc<StateRegistry> {
    let storage = Arc::new(MemStorage::default());
    *storage.stored.lock().unwrap() =
        create_default_state(&mut |size| vec![7; size], Some("Studio Mac"), Some(49_220)).unwrap().to_value();
    Arc::new(StateRegistry::new(
        storage,
        Arc::new(TestDeps { now, counter: AtomicU64::new(1) }),
        Arc::new(BotsSupported),
    ))
}

impl App {
    /// `await fixture(options)`.
    pub async fn new(mut options: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("chats")).unwrap();
        let now = Arc::new(AtomicI64::new(5_000));
        let calls: Calls = Arc::default();
        let logs: Arc<Mutex<Vec<RequestLog>>> = Arc::default();
        let clock = Arc::new(aiden_core::FakeClock::new(5_000));
        let ids = Arc::new(aiden_core::SequentialIds::new(1, 1));
        let store = Arc::new(ChatStore::new(
            dir.path().join("chats"),
            ChatStoreOptions { clock: Some(clock), ids: Some(ids), ..ChatStoreOptions::default() },
        ));
        let chat_id = if options.empty_chat {
            let chat = store
                .create(NewChat {
                    id: Some("chat-1".to_owned()),
                    workspace_id: Some("workspace-1".to_owned()),
                    provider_id: Some("provider-1".to_owned()),
                    model: Some("model-1".to_owned()),
                    ..Default::default()
                })
                .unwrap();
            chat.get("id").and_then(Value::as_str).unwrap().to_owned()
        } else {
            seed_chat_of(&store, "workspace-1", options.extra_messages, options.bot_chat.is_some().then_some("bot-1"))
        };
        let devices = Arc::new(FakeDevices {
            auth: options.auth,
            device_id: options.device_id.clone(),
            device_type: options.device_type,
            capabilities: options.capabilities.iter().map(|c| Capability::parse(c).unwrap()).collect(),
            accepts_bot: options.accepts_bot,
            accepts_progress: options.accepts_progress,
            blocked: AtomicBool::new(false),
            calls: calls.clone(),
        });
        let now_fn = {
            let now = now.clone();
            Arc::new(move || now.load(Ordering::SeqCst)) as Arc<dyn Fn() -> i64 + Send + Sync>
        };
        let random: Arc<dyn RandomSource> = Arc::new(CountingRandom::default());
        let turns = Arc::new(FakeTurns { calls: calls.clone(), ..FakeTurns::default() });
        let (cancel_turns, approve_turns) = (turns.clone(), turns.clone());
        let streams = options.streams.clone().unwrap_or_else(|| {
            let mut stream_options = StreamOptions::new(
                now_fn.clone(),
                Arc::new(move |stream, owner| cancel_turns.cancel(stream, owner)),
                Arc::new(move |approval, decision, owner, scope| {
                    approve_turns.approve(approval, decision, owner, scope)
                }),
            );
            stream_options.approval_lifetime_ms = options.approval_lifetime_ms;
            if options.submit_input {
                let calls = calls.clone();
                stream_options.submit_input = Some(Arc::new(move |input| {
                    let calls = calls.clone();
                    Box::pin(async move {
                        calls.lock().unwrap().push(format!(
                            "input:{}:{}:{}",
                            input.owner_document_id,
                            input.stream_id,
                            input.mode.as_str()
                        ));
                        Ok(aiden_remote_host::streams::InputAdmission {
                            admitted: true,
                            queue: Some(aiden_remote_proto::dto::StreamInputQueue::Steer),
                            reason: None,
                            committed: true,
                            message_id: Some(format!("message-input-{}", input.stream_id)),
                        })
                    })
                }));
            }
            if options.questions {
                let calls = calls.clone();
                stream_options.respond_question = Some(Arc::new(move |prompt_id, response, owner| {
                    calls.lock().unwrap().push(format!("question:{owner}:{prompt_id}:{}", response.cancelled));
                    true
                }));
            }
            if let Some(can_allow) = options.approval_can_allow {
                stream_options.approval_can_allow = Some(Arc::new(move |_, _| can_allow));
            }
            StreamService::new(stream_options).unwrap()
        });
        let uuid_counter = Arc::new(AtomicU64::new(0));
        let classification = options
            .classification_gate
            .then(|| Arc::new(ClassificationGate { mode: Mutex::new(Classification::Store), calls: calls.clone() }));
        let backend: Arc<dyn aiden_remote_server::chats::ChatBackend> = match &classification {
            Some(gate) => Arc::new(ClassifyingStore { inner: store.clone(), gate: gate.clone() }),
            None => store.clone(),
        };
        let backend: Arc<dyn aiden_remote_server::chats::ChatBackend> = if options.forks == Some(ForkMode::Summary) {
            Arc::new(SummarizedForkStore { inner: backend, summarized: chat_id.clone() })
        } else {
            backend
        };
        let backend = match options.backend.take() {
            Some(wrap) => wrap(backend),
            None => backend,
        };
        let (bot_chat, wire_chats, extend) =
            (options.bot_chat.take(), options.wire_chats.take(), options.extend.take());
        let chats = options.chats.then(|| {
            let service = ChatService::new(ChatServiceDeps {
                store: backend.clone(),
                streams: streams.clone(),
                models: Arc::new(FakeModels),
                turns: turns.clone(),
                now: now_fn.clone(),
                random: random.clone(),
                uuid: Arc::new(move || format!("{:08}", uuid_counter.fetch_add(1, Ordering::SeqCst) + 1)),
            })
            .unwrap();
            let service = if options.skills { service.with_skills(skills_fixture()) } else { service };
            let service = match bot_chat {
                Some(bots) => service.with_bots(bots),
                None => service,
            };
            let service = match wire_chats {
                Some(wire) => wire(service),
                None => service,
            };
            let service = if options.continue_in_new_chat {
                let held = options.capabilities.contains(&"chat:continue-in-new-chat");
                service.with_continue_in_new_chat(Arc::new(move |_device: &str| Box::pin(async move { held })))
            } else {
                service
            };
            let service = if options.context_pressure {
                let recorded = calls.clone();
                service.with_context_pressure(aiden_remote_server::chats::ContextPressureSource {
                    project: Arc::new(move |chat_id, selection| {
                        let recorded = recorded.clone();
                        let chat_id = chat_id.to_owned();
                        Box::pin(async move {
                            recorded.lock().unwrap().push(match selection {
                                Some((provider, model)) => format!("context-pressure:{chat_id}:{provider}/{model}"),
                                None => format!("context-pressure:{chat_id}:chat-model"),
                            });
                            Some(
                                json!({
                                    "contextTokens": 9_000,
                                    "contextWindow": 128_000,
                                    "inputBudgetTokens": 100_000,
                                    "reservedTokens": 28_000,
                                    "percentOfWindow": 7,
                                    "percentOfUsableInput": 9,
                                    "shouldCompact": false,
                                    "messageTokens": 3_000,
                                    "staticTokens": 6_000,
                                    "source": "estimated",
                                    "computedAt": 1_787_166_120_000.0,
                                })
                                .as_object()
                                .cloned()
                                .unwrap_or_default(),
                            )
                        })
                    }),
                })
            } else {
                service
            };
            let service = if options.agent_slider {
                service.with_agent_slider(aiden_remote_server::chats::AgentSlider {
                    device_supports: Arc::new(|_| true),
                    host_has: Some(Arc::new(|| true)),
                })
            } else {
                service
            };
            let service = if options.new_worktrees {
                let recorded = calls.clone();
                service.with_new_worktrees(aiden_remote_server::chats::NewWorktrees {
                    create: Arc::new(move |device_id, workspace_id, text, chat_id| {
                        let recorded = recorded.clone();
                        let value = format!("chat-new-worktree:{device_id}:{workspace_id}:{text}:{chat_id}");
                        Box::pin(async move {
                            recorded.lock().unwrap().push(value);
                            Ok(aiden_remote_server::chats::NewWorktree {
                                workspace_id: "workspace-worktree".to_owned(),
                                branch: "aiden/fix-the-login-bug".to_owned(),
                            })
                        })
                    }),
                    discard: None,
                    worktree_branch: Arc::new(|_, _| Box::pin(async { None })),
                })
            } else {
                service
            };
            let service = match options.forks {
                None => service,
                Some(mode) => service.with_forks(aiden_remote_server::chats::ForkDeps {
                    service: Arc::new(RecordingForks {
                        inner: {
                            let forks = aiden_remote_server::chats::StoreForks::new(
                                store.clone(),
                                Arc::new(|_| true),
                                Arc::new(|_| true),
                            );
                            if options.continue_in_new_chat {
                                forks.with_continue(Arc::new(|workspace_id| workspace_id == "workspace-1"))
                            } else {
                                forks
                            }
                        },
                        summaries: mode == ForkMode::Summary,
                        calls: calls.clone(),
                    }),
                    admit_workspace: Arc::new(|_| aiden_remote_server::chats::WorkspaceAdmission {
                        is_aborted: Box::new(|| false),
                        release: Box::new(|| {}),
                    }),
                    summaries: (mode == ForkMode::Summary).then(|| {
                        Arc::new(RecordingSummaries { store: backend.clone(), calls: calls.clone() })
                            as Arc<dyn aiden_remote_server::chats::ForkSummaryActions>
                    }),
                }),
            };
            if options.read_markers || options.triage.is_some() {
                let markers = options.read_markers.then(|| {
                    Arc::new(aiden_chats::ChatReadMarkerStore::new(
                        dir.path(),
                        Some(Arc::new(aiden_core::FakeClock::new(5_000))),
                        None,
                    )) as Arc<dyn aiden_remote_server::chats::SummaryMarkers>
                });
                Arc::new(service.with_summary_sources(aiden_remote_server::chats::SummarySources {
                    title_pending: Arc::new(|_| false),
                    active: Arc::new(std::collections::HashSet::new),
                    approvals: Arc::new(std::collections::HashSet::new),
                    inputs: Arc::new(std::collections::HashSet::new),
                    run_times: Arc::new(|_| None),
                    markers,
                    triage:
                        options.triage.clone().map(|store| store as Arc<dyn aiden_remote_server::chats::SummaryTriage>),
                }))
            } else {
                Arc::new(service)
            }
        });
        let registry = memory_registry(now.clone());
        let pairing = Arc::new(PairingService::new(
            "instance-1",
            registry,
            PairingDependencies { now: now_fn.clone(), random: random.clone() },
            aiden_remote_server::devices::pairing_hooks(
                aiden_remote_server::devices::HostSupport {
                    stream_replay: options.chats,
                    bots: false,
                    skills: false,
                    questions: options.chats && options.questions,
                },
                Arc::new(|| "Studio Mac".to_owned()),
            ),
        ));
        let log_sink = logs.clone();
        let mut router = Router::new(RouterDeps {
            instance_id: "instance-1".to_owned(),
            display_name: Arc::new(|| "Studio Mac".to_owned()),
            app_version: "0.30.0".to_owned(),
            platform: Some("mac".to_owned()),
            host_platform: options.host_platform,
            host_kind: options.host_kind,
            connection_mode: Arc::new(|| "lan".to_owned()),
            devices: devices.clone(),
            pairing: Some(pairing.clone()),
            chats,
            streams: options.chats.then(|| streams.clone()),
            workspaces: options.chats.then(|| Arc::new(FakeWorkspaces) as Arc<dyn WorkspacesPort>),
            models: options.chats.then(|| Arc::new(FakeModels) as Arc<dyn ModelsPort>),
            usage: Some(Arc::new(FakeUsage(calls.clone()))),
            now: now_fn,
            random,
            log: Arc::new(move |entry: &RequestLog| log_sink.lock().unwrap().push(entry.clone())),
            sse: SseTiming::default(),
            shutdown: CancellationToken::new(),
        });
        if options.v3 {
            let mut extensions = v3_extensions(
                calls.clone(),
                options.agent_interrupt,
                options.skills,
                options.host_feed,
                options.providers,
                options.approval_settings,
                options.agent_slider,
                options.progress,
                options.background_jobs,
                options.app_controls.clone(),
                &options.opt_ins,
            );
            extensions.host_runs = options.host_runs.clone();
            extensions.host_feed_live = options.host_feed_live.clone();
            extensions.peer_routes = options.peer_routes.clone();
            extensions.workspace_artifacts = options.workspace_artifacts.clone();
            extensions.read_aloud = options.read_aloud.clone();
            if let Some(schedules) = options.schedules.clone() {
                extensions.schedules = Some(schedules);
            }
            if let Some(extend) = extend {
                extend(&mut extensions);
            }
            router = router.with_extensions(extensions);
        } else if extend.is_some()
            || options.peer_routes.is_some()
            || options.workspace_artifacts.is_some()
            || options.read_aloud.is_some()
        {
            let mut extensions = aiden_remote_server::router::RouterExtensions {
                peer_routes: options.peer_routes.clone(),
                workspace_artifacts: options.workspace_artifacts.clone(),
                read_aloud: options.read_aloud.clone(),
                ..aiden_remote_server::router::RouterExtensions::default()
            };
            if let Some(extend) = extend {
                extend(&mut extensions);
            }
            router = router.with_extensions(extensions);
        }
        let router = Arc::new(router);
        Self {
            router,
            devices,
            calls,
            logs,
            store,
            chat_id,
            streams: options.chats.then_some(streams),
            turns,
            pairing,
            now,
            classification,
            _dir: dir,
        }
    }

    /// An authenticated request.
    pub fn authed(method: &str, target: &str) -> Request {
        Request::new(method, &format!("/api/aiden/v1{target}"))
            .header("authorization", &bearer())
            .header("aiden-protocol-version", "1")
    }

    /// An anonymous request.
    pub fn anon(method: &str, target: &str) -> Request {
        Request::new(method, &format!("/api/aiden/v1{target}"))
    }

    /// Handles `request`.
    pub async fn send(&self, request: Request) -> Reply {
        self.router.handle(request).await
    }

    /// An authenticated GET.
    pub async fn get(&self, target: &str) -> Reply {
        self.send(Self::authed("GET", target)).await
    }

    /// The last request log.
    pub fn last_log(&self) -> RequestLog {
        self.logs.lock().unwrap().last().cloned().expect("a request log")
    }

    /// Opens a pairing window with a sealed manual payload.
    pub fn open_pairing(&self) -> aiden_remote_host::pairing::DesktopPairing {
        let pairing = self
            .pairing
            .begin("https://aiden-test.local:49220/api/aiden/v1", &fake_pin(), PairingTransport::Lan)
            .unwrap();
        let payload =
            aiden_json::to_string(&json!({"kind": "aiden-pairing-v1", "bootstrap": pairing.bootstrap.clone()}));
        self.pairing.seal_manual_payload(&pairing.session_id, &payload).unwrap();
        pairing
    }

    /// Starts a turn on the seeded chat and returns its stream id.
    pub async fn start_turn(&self, key: &str) -> String {
        let reply = self
            .send(
                Self::authed("POST", &format!("/chats/{}/turns", self.chat_id))
                    .header("idempotency-key", key)
                    .json(&json!({"text": "Hello"})),
            )
            .await;
        assert_eq!(reply.status, 202, "{:?}", reply.json());
        reply.json().unwrap().get("streamId").and_then(Value::as_str).unwrap().to_owned()
    }
}

/// The owner document id the stream service passes for `device`'s `stream` (TS records the
/// device id; the Rust runner receives the device-and-stream document that resolves to it).
pub fn owner_document(device: &str, stream: &str) -> String {
    aiden_remote_host::streams::service::remote_owner_document_id(device, stream)
}

/// The fixture's device id.
pub const DEVICE: &str = "device-authorized-12345678";

/// The error code of an error reply.
pub fn error_code(reply: &Reply) -> String {
    reply
        .json()
        .and_then(|v| v.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default()
}

/// A string field.
pub fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Object keys in order.
pub fn keys(value: &Value) -> Vec<String> {
    value.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

/// Memory state storage.
#[derive(Default)]
pub struct MemStorage {
    pub stored: Mutex<Value>,
}

impl StateStorage for MemStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { Ok(self.stored.lock().unwrap().clone()) })
    }

    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            *self.stored.lock().unwrap() = document;
            Ok(())
        })
    }
}

/// State dependencies with a fast digest (the TS tests' sha256 stand-in for scrypt).
pub struct TestDeps {
    pub now: Arc<AtomicI64>,
    pub counter: AtomicU64,
}

impl StateDependencies for TestDeps {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let seed = self.counter.fetch_add(1, Ordering::SeqCst);
        Ok((0..size).map(|i| (seed as u8).wrapping_mul(17).wrapping_add(i as u8)).collect())
    }

    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut hasher = sha2::Sha256::new();
            hasher.update(credential.as_bytes());
            hasher.update(&salt);
            Ok(hasher.finalize().to_vec())
        })
    }
}

/// `{ name, type, clientVersion }`.
pub fn issue_input(name: &str, device_type: DeviceType) -> IssueDeviceInput {
    IssueDeviceInput {
        name: name.to_owned(),
        device_type: Some(device_type),
        client_version: "1.0".to_owned(),
        ..IssueDeviceInput::default()
    }
}

/// Issues a device straight into the registry.
pub async fn issue(registry: &StateRegistry, name: &str) -> IssuedCredential {
    registry.issue_device(issue_input(name, DeviceType::Iphone)).await.unwrap()
}

/// An object from a value.
pub fn obj(value: &Value) -> Object {
    value.as_object().cloned().unwrap_or_default()
}

/// The TS fixture's `hostRuns: true` fake: `run-1` on `chat-1` is the only run; every effect
/// records `run-*` into `calls` (TS `calls`). Streams come from a real journal holding a finished
/// `run-1`, so an opened stream replays and ends (the TS fake ends the response at once).
pub struct RecordingHostRuns {
    pub calls: Calls,
    pub inner: Arc<aiden_remote_host::host_runs::HostRunService>,
}

impl RecordingHostRuns {
    /// `hostRuns: true`, recording into `calls`.
    pub fn fixture(calls: Calls) -> Arc<dyn aiden_remote_host::ports::HostRunsPort> {
        use aiden_remote_host::host_runs::{
            AskOutcome, HostRunControls, HostRunOptions, HostRunOrigin, HostRunRegistry, HostRunService,
            HostRunServiceOptions, InputAdmission,
        };
        let mut options = HostRunOptions::new(Arc::new(|| 1_000.0));
        options.epoch = Some("epoch-router".to_owned());
        options.delta_coalesce_ms = 0.0;
        let registry = Arc::new(HostRunRegistry::new(options));
        registry.begin("run-1", "chat-1", HostRunOrigin::Renderer);
        // Enough events that a phone may resume from sequence 4.
        for index in 0..8 {
            registry.publish("run-1", "chat:delta", &json!({"delta": format!("part {index} ")}));
        }
        registry.publish("run-1", "chat:done", &json!({}));
        let inner = Arc::new(HostRunService::new(HostRunServiceOptions {
            registry,
            controls: HostRunControls {
                cancel: Arc::new(|_| false),
                approve: Arc::new(|_, _, _, _, _| false),
                answer: Arc::new(|_, _, _, _| AskOutcome::Rejected),
                admit_input: Arc::new(|_, _, _, _| {
                    Box::pin(async { Err(aiden_remote_host::ports::unavailable()) })
                        as BoxFut<'static, HostResult<InputAdmission>>
                }),
            },
            now: Arc::new(|| 1_000.0),
            idempotency_ttl_ms: 600_000.0,
        }));
        Arc::new(Self { calls, inner })
    }
}

impl aiden_remote_host::ports::HostRunsPort for RecordingHostRuns {
    fn epoch(&self) -> String {
        self.inner.registry().epoch().to_owned()
    }

    fn chat_id_for_run(&self, run_id: &str) -> HostResult<String> {
        if run_id != "run-1" {
            return Err(HostError::Service(aiden_remote_host::ServiceError::new(
                aiden_remote_proto::ErrorCode::RunGone,
                "This run is no longer available.",
                404,
            )));
        }
        Ok("chat-1".to_owned())
    }

    fn current_run_id(&self, _chat_id: &str) -> HostResult<String> {
        Ok("run-1".to_owned())
    }

    fn open_events(
        &self,
        device: &aiden_remote_host::host_runs::RunDevice,
        run_id: &str,
        after: u64,
        checkpoint: bool,
    ) -> HostResult<aiden_remote_host::host_runs::HostRunCursor> {
        self.calls.lock().unwrap().push(format!(
            "run-events:{}:{run_id}:{after}{}",
            device.id,
            if checkpoint { ":checkpoint" } else { "" }
        ));
        aiden_remote_host::ports::HostRunsPort::open_events(&*self.inner, device, run_id, after, checkpoint)
    }

    fn cancel<'a>(
        &'a self,
        device_id: &'a str,
        run_id: &'a str,
        key: &'a str,
        access: aiden_remote_host::host_runs::RunChatAccess,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            access("chat-1").await?;
            self.calls.lock().unwrap().push(format!("run-cancel:{device_id}:{run_id}:{key}"));
            Ok(json!({"runId": run_id, "chatId": "chat-1", "state": "cancelled", "cancelRequested": true}))
        })
    }

    fn respond_approval<'a>(
        &'a self,
        device: &'a aiden_remote_host::host_runs::RunDevice,
        run_id: &'a str,
        approval_id: &'a str,
        _body: &'a Value,
        key: &'a str,
        access: aiden_remote_host::host_runs::RunChatAccess,
        _phone_scoped: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            access("chat-1").await?;
            self.calls.lock().unwrap().push(format!("run-approval:{}:{run_id}:{approval_id}:{key}", device.id));
            Ok(json!({
                "runId": run_id,
                "approvalId": approval_id,
                "decision": "deny",
                "resolvedAt": "1970-01-01T00:00:01.000Z",
            }))
        })
    }
}

/// One of the shared Remote v1 fixtures (`protocol/aiden-remote/v1/fixtures/`).
pub fn fixture_file(name: &str) -> Value {
    aiden_json::parse(&aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/fixtures/{name}"))).unwrap()
}
