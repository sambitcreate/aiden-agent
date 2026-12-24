//! Desktop-hosted Remote Access (`RemoteAccessService` over the desktop profile):
//! - Starts at launch ONLY if `<userData>/aiden-remote-v1.json` already exists with `enabled: true`
//!   (never touches disk, binds a port, or advertises Bonjour when disabled).
//! - Turns on/off, runs guided phone setup (`setup_pairing`), opens/closes pairing windows,
//!   updates display name / connection mode, revokes devices, and moves ports on collision.
//! - Keeps the app alive across main-window close while serving (`keeps_application_alive()`).
//! - Stops listeners and Bonjour cleanly on quit (`stop_and_settle()`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_core::{Clock, Platform};
use aiden_feature_settings::remote_access::{
    RemoteApprovedRootView, RemoteBeginPairingResult, RemoteConnectionMode, RemoteDeviceView,
    RemotePairingBootstrapView, RemotePairingStatusState, RemotePairingStatusView, RemotePairingTransport,
    RemoteSettingsSnapshot, RemoteSetupReview, RemoteStatusView, RemoteTakeoverReview,
};
use aiden_json::Object;
use aiden_live::live_session_bus::BoxFuture;
use aiden_live::remote_live_voice::AidenRemoteLiveVoiceService;
use aiden_live::remote_live_voice_desktop::{
    DesktopLiveVoiceDeps, SavedGoogleCredential, create_desktop_live_voice_service,
};
use aiden_profile::{HostProbe, RealHost, RuntimeProfileId};
use aiden_remote_crypto::{OsRandom, RandomSource};
use aiden_remote_host::approved_roots::{AddFolderOptions, ApprovedRootService, ApprovedRootStore};
use aiden_remote_host::handles::{SystemFilesystem, now_millis};
use aiden_remote_host::lan_hostname::{LanHostnames, LanPlatform, lan_hostnames};
use aiden_remote_host::lan_ports::default_lan_port;
use aiden_remote_host::pairing::{PairingState, PairingTransport};
use aiden_remote_host::pairing_requests::{
    PairingRequestDecision, PairingRequestNotifier, PairingRequestNotifierDependencies, PairingRequestSettingsStore,
};
use aiden_remote_host::state::{
    ConnectionMode, DataStoreStateStorage, StateDocument, StateRegistry, SystemStateDependencies, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::{
    AccessStatus, BonjourFailure, BonjourInput, BonjourPublisher, RemoteAccessOptions, RemoteAccessService,
    ServedIdentity, SetupReview, SystemBonjour,
};
use aiden_remote_server::push::{PushSender, RelaySender};
use aiden_remote_server::router::{RequestLog, RouterExtensions};
use aiden_remote_server::server::BindMode;
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity};
use base64::Engine as _;

const IDENTITY_DIR: &str = "aiden-remote-identity";
const STATE_FILE: &str = "aiden-remote-v1.json";

/// No-op Bonjour publisher for loopback/test runs (never spawns `dns-sd` or sends mDNS).
struct NoopBonjour;

impl BonjourPublisher for NoopBonjour {
    fn start(&self, _input: BonjourInput, _on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn stop(&self) {}
}

/// Configuration captured from the desktop app's launch environment.
#[derive(Clone)]
pub struct DesktopRemoteConfig {
    pub user_data: PathBuf,
    pub app_version: String,
    pub platform: Platform,
    pub clock: Arc<dyn Clock>,
    /// The runtime profile (its default LAN port: production and development never collide).
    pub profile: RuntimeProfileId,
    /// When `true` (e.g. `AIDEN_REMOTE_LOOPBACK_ONLY=1` in tests), binds `127.0.0.1` only and
    /// skips system Bonjour (`dns-sd`).
    pub loopback_only: bool,
    /// Where request outcomes go (`writeRemoteLog`): the health aggregate and, in production,
    /// the journal's failed/slow request events. `None` records nothing.
    pub diagnostics: Option<RemoteDiagnostics>,
}

/// The desktop's diagnostics sinks for Remote requests.
#[derive(Clone)]
pub struct RemoteDiagnostics {
    /// The diagnostics journal.
    pub journal: Arc<aiden_analytics::diagnostic_journal::Journal>,
    /// The 90-day health counters.
    pub health: Arc<aiden_analytics::diagnostic_health::DiagnosticHealth>,
    /// `currentRuntimeProfile().id === "production"`.
    pub production: bool,
}

/// `remoteRouteCategory`: the coarse, content-free bucket a route label falls in.
fn remote_route_category(route: &str) -> &'static str {
    let lower = route.to_lowercase();
    if route == "health" {
        "health"
    } else if route.starts_with("pairing") {
        "pairing"
    } else if route.starts_with("bot") {
        if route == "botFiles" { "files" } else { "bots" }
    } else if lower.contains("workspace") {
        "workspaces"
    } else if lower.contains("file") || lower.contains("attachment") {
        "files"
    } else if lower.contains("git") {
        "git"
    } else if lower.contains("schedule") {
        "schedules"
    } else if lower.contains("usage") {
        "usage"
    } else if lower.contains("speech") {
        "speech"
    } else if ["chat", "turn", "stream", "approval", "model"].iter().any(|needle| lower.contains(needle)) {
        "chats"
    } else {
        "unknown"
    }
}

/// `writeRemoteLog`'s request branch: every request counts in the health aggregate; in
/// production a failed (4xx/5xx) or slow (>= 2 s) request also writes one content-free journal
/// event. Nothing here names a chat, a path or a device.
pub fn record_remote_request(diagnostics: &RemoteDiagnostics, entry: &RequestLog, now_ms: i64) {
    use aiden_analytics::diagnostic_contract::{Area, EventInput, Level, Outcome};
    let status = i64::from(entry.status);
    let latency_ms = entry.latency_ms.max(0);
    diagnostics.health.record_remote_request_health(status as f64, latency_ms as f64, now_ms);
    if !diagnostics.production || !(status >= 400 || latency_ms >= 2_000) {
        return;
    }
    let level = if status >= 500 {
        Level::Error
    } else if status >= 400 {
        Level::Warn
    } else {
        Level::Info
    };
    let event = if status >= 400 { "remote-request-failed" } else { "remote-request-slow" };
    let mut input = EventInput::new(level, Area::Remote, event).outcome(if status >= 500 {
        Outcome::Failed
    } else {
        Outcome::Degraded
    });
    if status >= 500 {
        input.code = Some("internal-error");
    }
    let mut fields = aiden_json::Object::new();
    fields.insert("routeCategory", aiden_json::Value::from(remote_route_category(entry.route)));
    fields.insert("method", aiden_json::Value::from(entry.method.as_str()));
    if let Some(route_path) = &entry.route_path {
        fields.insert("route", aiden_json::Value::from(route_path.as_str()));
    }
    fields.insert(
        "statusClass",
        aiden_json::Value::from(if status >= 500 {
            "5xx"
        } else if status >= 400 {
            "4xx"
        } else {
            "2xx"
        }),
    );
    fields.insert(
        "latencyBucket",
        aiden_json::Value::from(if latency_ms >= 10_000 {
            "10s-plus"
        } else if latency_ms >= 5_000 {
            "5s-plus"
        } else {
            "2s-plus"
        }),
    );
    fields.insert("remoteCode", entry.error_code.as_deref().map_or(aiden_json::Value::Null, aiden_json::Value::from));
    diagnostics.journal.write_event(input.fields(fields));
}

/// NOTE Fix-H1-live: what the desktop's Live voice relay reads when the Remote server starts.
#[derive(Clone)]
struct DesktopLiveVoiceConfig {
    environment: std::collections::HashMap<String, String>,
    settings: Arc<dyn Fn() -> BoxFuture<Option<Object>> + Send + Sync>,
    credential: Arc<dyn Fn() -> BoxFuture<SavedGoogleCredential> + Send + Sync>,
}

/// Lazily initialized desktop Remote Access host.
pub struct DesktopRemoteHost {
    config: DesktopRemoteConfig,
    inner: Mutex<Option<InitializedRemote>>,
    cached: Mutex<Option<RemoteSettingsSnapshot>>,
    /// The device-local "Accept connection requests" choice (its own file, never the state doc).
    pairing_settings: Arc<PairingRequestSettingsStore>,
    accepting_pairing_requests: Arc<Mutex<Option<bool>>>,
    /// The desktop's chats/streams/models/workspaces/usage API, attached by `App::start` once the
    /// generation service has started. `None` until then (only the shell routes would build).
    runtime: Mutex<Option<Arc<crate::remote_api::DesktopRemoteRuntime>>>,
    /// The same runtime handle for closures built before `attach_runtime` (connection-request
    /// revocation runs the desktop's runtime transaction, like TS `pairingRequestSettings`).
    runtime_cell: Arc<Mutex<Option<Arc<crate::remote_api::DesktopRemoteRuntime>>>>,
    /// NOTE R-sched-B: the memoized workspace API the Remote listener serves, shared with the
    /// MCP server's tools (TS `remoteWorkspaceApi`), and the MCP host stopped on quit.
    mcp_api: Mutex<Option<aiden_remote_server::access::WorkspaceApiBuilder>>,
    mcp_host: Mutex<Option<Arc<aiden_mcp_server::AidenMcpHost>>>,
    /// NOTE Fix-H1-live: the phone Live voice relay configuration and active relay.
    live_voice_config: Mutex<Option<DesktopLiveVoiceConfig>>,
    live_voice: Arc<Mutex<Option<Arc<AidenRemoteLiveVoiceService>>>>,
    /// NOTE Review-H1-speech-2: the paired-phone `/speech*` service.
    speech: Mutex<Option<Arc<aiden_remote_server::speech::AidenRemoteSpeechServiceCore>>>,
    /// NOTE H2B-speech: the paired-phone `/read-aloud*` adapter over the desktop TTS service.
    read_aloud: Arc<Mutex<Option<Arc<aiden_tts::remote_tts::AidenRemoteTtsService>>>>,
    /// NOTE H2H-desktop-bots-mount: Remote Access Bot routes (`RouterExtensions.bots.*`).
    bots: Arc<Mutex<Option<aiden_remote_server::bots::RemoteBotsExtensions>>>,
    /// Settings panels and App Proposal cards for paired phones.
    app_cards: Mutex<Option<crate::app_proposals::RemoteCards>>,
    /// Shared one-use Remote attachment store used across workspace chats and Bot sessions so
    /// capacity caps and device revocation apply uniformly.
    attachments: Arc<aiden_remote_host::attachments::AttachmentStore>,
    push_sender: OnceLock<Arc<dyn PushSender>>,
}

/// NOTE R-sched-B: what the MCP server needs from the Remote runtime (`createRuntime`'s `state`,
/// `remoteWorkspaceApi` and `revokeDevice`).
pub struct McpRemoteParts {
    pub registry: Arc<StateRegistry>,
    pub workspace_api: Option<aiden_remote_server::access::WorkspaceApiBuilder>,
    pub runtime: Option<Arc<crate::remote_api::DesktopRemoteRuntime>>,
}

struct InitializedRemote {
    registry: Arc<StateRegistry>,
    service: Arc<RemoteAccessService>,
    tailscale: Arc<aiden_remote_server::tailscale::TailscaleController>,
}

impl DesktopRemoteHost {
    /// Creates the host handle without touching disk or binding any port.
    pub fn new(config: DesktopRemoteConfig) -> Self {
        let pairing_settings = Arc::new(PairingRequestSettingsStore::new(&config.user_data));
        let att_clock = Arc::clone(&config.clock);
        let attachments = Arc::new(aiden_remote_host::attachments::AttachmentStore::new(
            aiden_remote_host::attachments::AttachmentStoreOptions {
                now: Some(Arc::new(move || att_clock.now_ms())),
                ..aiden_remote_host::attachments::AttachmentStoreOptions::default()
            },
        ));
        Self {
            config,
            inner: Mutex::new(None),
            cached: Mutex::new(None),
            pairing_settings,
            accepting_pairing_requests: Arc::new(Mutex::new(None)),
            runtime: Mutex::new(None),
            runtime_cell: Arc::new(Mutex::new(None)),
            mcp_api: Mutex::new(None),
            mcp_host: Mutex::new(None),
            live_voice_config: Mutex::new(None),
            live_voice: Arc::default(),
            speech: Mutex::new(None),
            read_aloud: Arc::default(),
            bots: Arc::default(),
            app_cards: Mutex::default(),
            attachments,
            push_sender: OnceLock::new(),
        }
    }

    /// Returns the shared Remote attachment store so Bot sessions and workspace chats share
    /// capacity limits and device revocation cleanup.
    pub fn attachment_store(&self) -> Arc<aiden_remote_host::attachments::AttachmentStore> {
        Arc::clone(&self.attachments)
    }

    /// NOTE Fix-H1-live: supplies the settings/credential readers and launch environment the
    /// phone Live voice relay (`/live*`, revision 72) uses when the Remote server starts.
    pub fn configure_live_voice(
        &self,
        environment: std::collections::HashMap<String, String>,
        settings: Arc<dyn Fn() -> BoxFuture<Option<Object>> + Send + Sync>,
        credential: Arc<dyn Fn() -> BoxFuture<SavedGoogleCredential> + Send + Sync>,
    ) {
        *self.live_voice_config.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(DesktopLiveVoiceConfig { environment, settings, credential });
    }

    /// NOTE Review-H1-speech-2: supplies the paired-phone `/speech*` service mounted when the
    /// Remote server starts.
    pub fn configure_speech(&self, speech: Arc<aiden_remote_server::speech::AidenRemoteSpeechServiceCore>) {
        *self.speech.lock().unwrap_or_else(PoisonError::into_inner) = Some(speech);
    }

    /// NOTE H2B-speech: supplies the paired-phone `/read-aloud*` adapter mounted when the Remote
    /// server starts. Its Bot authorizer answers at once (a policy that cannot answer denies).
    pub fn configure_read_aloud(&self, read_aloud: Arc<aiden_tts::remote_tts::AidenRemoteTtsService>) {
        *self.read_aloud.lock().unwrap_or_else(PoisonError::into_inner) = Some(read_aloud);
    }

    /// NOTE H2H-desktop-bots-mount: supplies the Remote Access Bot extensions mounted on
    /// `RouterExtensions.bots.*` when the Remote server starts.
    pub fn configure_bots(&self, bots: aiden_remote_server::bots::RemoteBotsExtensions) {
        *self.bots.lock().unwrap_or_else(PoisonError::into_inner) = Some(bots);
    }

    /// Supplies the settings panels and App Proposal cards mounted when the Remote server starts.
    pub fn configure_app_cards(&self, cards: crate::app_proposals::RemoteCards) {
        *self.app_cards.lock().unwrap_or_else(PoisonError::into_inner) = Some(cards);
    }

    /// The Bots service paired devices use, where Bots are available.
    pub fn bots_host(&self) -> Option<Arc<dyn aiden_remote_server::bots::RemoteBotsHost>> {
        self.bots.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|bots| bots.bots.clone())
    }

    /// `recheckPhoneLiveVoiceCalls`: ends calls the computer can no longer hold.
    pub fn recheck_live_voice(&self) {
        let relay = self.live_voice.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let Some(relay) = relay else { return };
        let spawned = std::thread::Builder::new().name("aiden-live-recheck".to_owned()).spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                runtime.block_on(relay.recheck_availability());
            }
        });
        drop(spawned);
    }

    /// NOTE R-sched-B: the state registry, workspace API and runtime the MCP server shares with
    /// Remote Access (builds the Remote registry on first use, never a listener).
    pub fn mcp_parts(&self, runtime: &tokio::runtime::Runtime) -> Result<McpRemoteParts, String> {
        let init = self.ensure_initialized(runtime)?;
        Ok(McpRemoteParts {
            registry: init.registry,
            workspace_api: self.mcp_api.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            runtime: self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        })
    }

    /// NOTE R-sched-B: the MCP host [`Self::stop_and_settle`] stops on quit (TS
    /// `stopAidenRemoteServiceAndSettle` stops `runtime.mcp` first).
    pub fn set_mcp_host(&self, host: Arc<aiden_mcp_server::AidenMcpHost>) {
        *self.mcp_host.lock().unwrap_or_else(PoisonError::into_inner) = Some(host);
    }

    /// Where this host's request outcomes are journalled, when diagnostics are on.
    pub fn diagnostics(&self) -> Option<&RemoteDiagnostics> {
        self.config.diagnostics.as_ref()
    }

    /// NOTE R-peers: loopback-only builds (tests) bind 127.0.0.1 and never browse or read Tailscale.
    pub fn loopback_only(&self) -> bool {
        self.config.loopback_only
    }

    /// The persisted "Accept connection requests" choice (first run: off).
    pub fn accepting_pairing_requests(&self) -> bool {
        let mut cached = self.accepting_pairing_requests.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = *cached {
            return value;
        }
        let value = self.pairing_settings.load().unwrap_or(false);
        *cached = Some(value);
        value
    }

    /// `remote:setAcceptPairingRequests`: persist, update the live service cache, and cancel open requests when turned off.
    pub fn set_accept_pairing_requests(&self, accept: bool) -> Result<(), String> {
        self.pairing_settings.save(accept).map_err(|error| error.to_string())?;
        *self.accepting_pairing_requests.lock().unwrap_or_else(PoisonError::into_inner) = Some(accept);
        if let Some(init) = self.inner.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            init.service.sync_accept_pairing_requests(accept);
        }
        Ok(())
    }

    /// Pending connection requests for the app-wide approval sheet.
    pub fn pairing_request_prompts(&self) -> Vec<aiden_feature_settings::remote_access::RemotePairingRequestPrompt> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(init) = guard.as_ref() else {
            return Vec::new();
        };
        init.service
            .list_pairing_requests()
            .into_iter()
            .map(|prompt| aiden_feature_settings::remote_access::RemotePairingRequestPrompt {
                request_id: prompt.request_id,
                device_name: prompt.device_name,
                device_type: prompt.device_type.as_str().to_owned(),
                transport: prompt.transport.as_str().to_owned(),
                match_code: prompt.match_code,
                expires_at: prompt.expires_at,
                approving: prompt.approving,
            })
            .collect()
    }

    /// `remote:respondPairingRequest`.
    pub fn respond_pairing_request(
        &self,
        runtime: &tokio::runtime::Runtime,
        request_id: &str,
        decision: bool,
    ) -> Result<Option<aiden_remote_host::pairing_requests::PairingRequestDecisionResult>, String> {
        let service = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|init| Arc::clone(&init.service))
        };
        let Some(service) = service else {
            return Ok(None);
        };
        runtime
            .block_on(service.respond_pairing_request(
                request_id,
                if decision { PairingRequestDecision::Allow } else { PairingRequestDecision::Deny },
            ))
            .map_err(|error| error.to_string())
    }

    /// `remote:tailscaleConnect`.
    pub fn connect_tailscale(&self, runtime: &tokio::runtime::Runtime) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.connect_tailscale()).map_err(|error| error.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    /// `remote:tailscaleDisconnect`.
    pub fn disconnect_tailscale(&self, runtime: &tokio::runtime::Runtime) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.disconnect_tailscale()).map_err(|error| error.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    /// `remote:tailscaleReviewTakeover`.
    pub fn review_tailscale_takeover(&self, runtime: &tokio::runtime::Runtime) -> Result<RemoteTakeoverReview, String> {
        let init = self.ensure_initialized(runtime)?;
        let doc = runtime.block_on(init.registry.snapshot()).map_err(|error| error.to_string())?;
        let target = tailscale_target(&doc);
        let review = runtime.block_on(init.tailscale.review_takeover(&target, doc.tailscale_ownership.as_ref()))?;
        Ok(RemoteTakeoverReview { token: review.token, expires_at: review.expires_at })
    }

    /// `remote:tailscaleTakeOver`.
    pub fn take_over_tailscale(
        &self,
        runtime: &tokio::runtime::Runtime,
        token: &str,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        let doc = runtime.block_on(init.registry.snapshot()).map_err(|error| error.to_string())?;
        let target = tailscale_target(&doc);
        let registry = Arc::clone(&init.registry);
        let persist: Arc<
            dyn Fn(
                    aiden_remote_host::state::TailscaleOwnership,
                ) -> aiden_remote_host::util::BoxFut<'static, Result<(), String>>
                + Send
                + Sync,
        > = Arc::new(move |ownership| {
            let registry = Arc::clone(&registry);
            Box::pin(async move {
                registry.commit_tailscale_outcome(Some(ownership)).await.map_err(|error| error.to_string())
            })
        });
        runtime.block_on(init.tailscale.take_over(&target, token, persist))?;
        Ok(self.refresh_cached(runtime))
    }

    /// `remote:tailscaleReconcile`.
    pub fn reconcile_tailscale(&self, runtime: &tokio::runtime::Runtime) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.tailscale.reconcile_pending_outcome())?;
        Ok(self.refresh_cached(runtime))
    }

    /// Attaches the desktop's workspace API (built from its own stores and generation service).
    /// Runs before [`Self::start_if_enabled`], so a persisted `enabled:true` host serves chats,
    /// streams, workspaces, models and usage from its first listener.
    pub fn attach_runtime(&self, runtime: Arc<crate::remote_api::DesktopRemoteRuntime>) {
        *self.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&runtime));
        *self.runtime_cell.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
    }

    /// Lets go of what `App::start` attached (`crate::quit`), after [`Self::stop_and_settle`].
    pub fn detach(&self) {
        fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
            slot.lock().unwrap_or_else(PoisonError::into_inner).take()
        }
        if let Some(runtime) = take(&self.runtime) {
            runtime.detach();
        }
        drop(take(&self.runtime_cell));
        drop((take(&self.inner), take(&self.mcp_api), take(&self.mcp_host)));
        drop((take(&self.live_voice_config), take(&self.speech), take(&self.bots), take(&self.app_cards)));
    }

    /// Whether `stream_id` is a paired phone's live run on this desktop: the window shows it, may
    /// stop it with host authority, and leaves its approvals and questions to the phone.
    pub fn is_phone_stream(&self, stream_id: &str) -> bool {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.is_some_and(|runtime| runtime.mirror().is_phone_stream(stream_id))
    }

    /// The window's Stop on a paired phone's run: the same cancellation the phone's own cancel
    /// reaches, without a device credential (`runs:stopLocal` → `llmClient.cancel`).
    pub fn cancel_phone_stream(&self, stream_id: &str) -> bool {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.is_some_and(|runtime| runtime.cancel_phone_stream(stream_id))
    }

    /// Answers a paired phone's pending approval from the desktop window through
    /// `StreamService::respond_approval_from_host` (enforcing TS's chat-id match, expiry check,
    /// and scope narrowing), falling back to `decideOwedTurnApproval`.
    pub fn respond_approval_from_host(
        &self,
        chat_id: &str,
        approval_id: &str,
        decision: aiden_remote_proto::dto::ApprovalDecision,
        scope: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.is_some_and(|runtime| runtime.respond_approval_from_host(chat_id, approval_id, decision, scope))
    }

    /// `remote:getPendingApproval(chatId)`: live phone stream approval first, then owed-turn card.
    pub fn pending_approval_for_chat(&self, chat_id: &str) -> Option<aiden_remote_host::streams::PendingApproval> {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.and_then(|runtime| runtime.pending_approval_for_chat(chat_id))
    }

    /// `remote:getPendingQuestion(chatId)`: live phone stream question first, then owed-turn card.
    pub fn pending_question_for_chat(&self, chat_id: &str) -> Option<aiden_remote_host::streams::PendingQuestion> {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.and_then(|runtime| runtime.pending_question_for_chat(chat_id))
    }

    /// `remote:respondQuestionFromHost(chatId, promptId, response)`: live phone stream first,
    /// falling back to `answerOwedTurnQuestion`.
    pub fn respond_question_from_host(&self, chat_id: &str, prompt_id: &str, response: &aiden_json::Value) -> bool {
        let runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        runtime.is_some_and(|runtime| runtime.respond_question_from_host(chat_id, prompt_id, response))
    }

    /// What sends paired phones' alerts, for the life of the app.
    pub fn push_sender(&self, env: &aiden_core::EnvSnapshot) -> Arc<dyn PushSender> {
        Arc::clone(self.push_sender.get_or_init(|| Arc::new(RelaySender::from_env(env))))
    }

    #[cfg(test)]
    pub(crate) fn set_push_sender_for_test(&self, sender: Arc<dyn PushSender>) {
        assert!(self.push_sender.set(sender).is_ok(), "set before the app starts");
    }

    #[cfg(test)]
    pub(crate) fn runtime_for_test(&self) -> Option<Arc<crate::remote_api::DesktopRemoteRuntime>> {
        self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Starts the Remote Access service ONLY when `<userData>/aiden-remote-v1.json` already
    /// exists on disk with `"enabled": true`. Otherwise leaves disk and network completely
    /// untouched.
    pub fn start_if_enabled(&self, runtime: &tokio::runtime::Runtime) {
        if !persisted_enabled(&self.config.user_data) {
            return;
        }
        if let Ok(init) = self.ensure_initialized(runtime) {
            let service = Arc::clone(&init.service);
            drop(runtime.block_on(service.initialize()));
            self.refresh_cached(runtime);
        }
    }

    /// Whether Remote Access is currently keeping the desktop application alive across window
    /// close (TS `AidenRemoteService.keepsApplicationAlive()`).
    pub fn keeps_application_alive(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().is_some_and(|init| init.service.keeps_application_alive())
    }

    /// Stops listeners and Bonjour cleanly on quit.
    pub fn stop_and_settle(&self, runtime: &tokio::runtime::Handle) {
        // NOTE R-sched-B: the MCP server stops first, as TS `stopAidenRemoteServiceAndSettle`.
        let mcp = self.mcp_host.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(mcp) = mcp {
            runtime.block_on(mcp.stop());
        }
        let service = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|init| Arc::clone(&init.service))
        };
        if let Some(relay) = self.live_voice.lock().unwrap_or_else(PoisonError::into_inner).take() {
            relay.close();
        }
        if let Some(read_aloud) = self.read_aloud.lock().unwrap_or_else(PoisonError::into_inner).take() {
            read_aloud.close();
        }
        if let Some(api) = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            api.close_inbox_hints();
            api.suspend_push();
        }
        if let Some(service) = service {
            runtime.block_on(service.stop_and_settle());
        }
    }

    /// Re-reads the state document and status for the next [`Self::snapshot`] (the Settings
    /// page's live poll). Reads a profile that has a state file even while Remote Access is off
    /// (its devices and name still show); never starts a listener and never creates the file.
    pub fn refresh(&self, runtime: &tokio::runtime::Runtime) {
        let initialized = self.inner.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        if !initialized {
            if !self.config.user_data.join(STATE_FILE).exists() {
                return;
            }
            if self.ensure_initialized(runtime).is_err() {
                return;
            }
        }
        self.refresh_cached(runtime);
    }

    /// Current snapshot for Settings → Connections → Remote Access. Does not touch disk when
    /// Remote Access has never been enabled.
    pub fn snapshot(&self, runtime: Option<&tokio::runtime::Runtime>) -> RemoteSettingsSnapshot {
        if let Some(snap) = self.cached.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            return self.apply_local_settings(snap);
        }
        if let Some(rt) = runtime
            && self.inner.lock().unwrap_or_else(PoisonError::into_inner).is_some()
        {
            self.refresh_cached(rt);
            if let Some(snap) = self.cached.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                return self.apply_local_settings(snap);
            }
        }
        self.apply_local_settings(default_disabled_snapshot(self.config.profile))
    }

    /// Fields the desktop owns outside the strict Remote state document.
    fn apply_local_settings(&self, mut snapshot: RemoteSettingsSnapshot) -> RemoteSettingsSnapshot {
        snapshot.status.accept_pairing_requests = Some(self.accepting_pairing_requests());
        snapshot
    }

    pub fn set_enabled(
        &self,
        runtime: &tokio::runtime::Runtime,
        enabled: bool,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        let read_aloud = self.read_aloud.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if !enabled {
            // TS `settle`: nothing keeps speaking or calling for phones that can't reach this host.
            if let Some(read_aloud) = &read_aloud {
                read_aloud.suspend();
            }
            if let Some(relay) = self.live_voice.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                relay.end_all();
            }
            if let Some(api) = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                api.disconnect_inbox_hints();
                api.suspend_push();
            }
        }
        let applied = runtime.block_on(init.service.set_enabled(enabled)).map_err(|e| e.to_string());
        if enabled || applied.is_err() {
            if let Some(read_aloud) = &read_aloud {
                read_aloud.resume();
            }
            if let Some(api) = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                api.resume_push();
            }
        }
        applied?;
        Ok(self.refresh_cached(runtime))
    }

    /// `remote:addApprovedRoot`: approve `folder` for paired devices and refresh the snapshot.
    pub fn add_approved_root(
        &self,
        runtime: &tokio::runtime::Runtime,
        folder: &std::path::Path,
        home: &std::path::Path,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        let store: Arc<dyn ApprovedRootStore> = init.registry.clone();
        let home = home.to_string_lossy().into_owned();
        let service = ApprovedRootService::new(
            store,
            Arc::new(SystemFilesystem),
            Arc::new(now_millis),
            Arc::new(OsRandom),
            Arc::new(move || home.clone()),
        );
        runtime
            .block_on(service.add_local_folder(&folder.to_string_lossy(), AddFolderOptions::default()))
            .map_err(|error| error.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    /// `remote:removeApprovedRoot`.
    pub fn remove_approved_root(
        &self,
        runtime: &tokio::runtime::Runtime,
        root_id: &str,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        let store: Arc<dyn ApprovedRootStore> = init.registry.clone();
        let service = ApprovedRootService::new(
            store,
            Arc::new(SystemFilesystem),
            Arc::new(now_millis),
            Arc::new(OsRandom),
            Arc::new(String::new),
        );
        runtime.block_on(service.remove_local_root(root_id, None)).map_err(|error| error.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    pub fn set_display_name(
        &self,
        runtime: &tokio::runtime::Runtime,
        name: &str,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.set_display_name(name)).map_err(|e| e.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    pub fn set_connection_mode(
        &self,
        runtime: &tokio::runtime::Runtime,
        mode: RemoteConnectionMode,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.set_connection_mode(to_host_mode(mode))).map_err(|e| e.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    pub fn revoke_device(
        &self,
        runtime: &tokio::runtime::Runtime,
        device_id: &str,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        // The runtime revocation transaction, not just the state write: the device's live
        // streams stop, its pending approvals and questions are denied and its uploads go.
        let api = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        // Before the state write and after it, as TS: a session admitted in between ends too.
        end_device_media(&self.read_aloud, &self.live_voice, device_id);
        let revoked = match api {
            Some(api) => runtime.block_on(api.revoke_device(&init.registry, device_id)).map(drop),
            None => runtime.block_on(init.registry.revoke_device(device_id)).map(drop).map_err(|e| e.to_string()),
        };
        end_device_media(&self.read_aloud, &self.live_voice, device_id);
        revoked?;
        Ok(self.refresh_cached(runtime))
    }

    pub fn move_to_available_port(&self, runtime: &tokio::runtime::Runtime) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.move_to_available_port()).map_err(|e| e.to_string())?;
        Ok(self.refresh_cached(runtime))
    }

    pub fn begin_pairing(
        &self,
        runtime: &tokio::runtime::Runtime,
        transport: RemotePairingTransport,
    ) -> Result<RemoteBeginPairingResult, String> {
        let init = self.ensure_initialized(runtime)?;
        let pairing =
            runtime.block_on(init.service.begin_pairing(to_host_transport(transport))).map_err(|e| e.to_string())?;
        self.refresh_cached(runtime);
        Ok(RemoteBeginPairingResult::Bootstrap(to_bootstrap_view(pairing)))
    }

    pub fn setup_pairing(
        &self,
        runtime: &tokio::runtime::Runtime,
        transport: RemotePairingTransport,
        review: &RemoteSetupReview,
    ) -> Result<RemoteBeginPairingResult, String> {
        let init = self.ensure_initialized(runtime)?;
        // If the UI reviewed against the pre-init placeholder snapshot (before aiden-remote-v1.json
        // existed), align the review's instance_id with the freshly created state document.
        let doc = runtime.block_on(init.registry.snapshot()).map_err(|e| e.to_string())?;
        let instance_id = if review.instance_id.is_empty() || review.instance_id == "pending" {
            doc.instance_id
        } else {
            review.instance_id.clone()
        };
        let host_review =
            SetupReview { instance_id, enabled: review.enabled, connection_mode: to_host_mode(review.connection_mode) };
        let pairing = runtime
            .block_on(init.service.setup_pairing(to_host_transport(transport), &host_review, None))
            .map_err(|e| e.to_string())?;
        self.refresh_cached(runtime);
        Ok(RemoteBeginPairingResult::Bootstrap(to_bootstrap_view(pairing)))
    }

    pub fn close_pairing(&self, runtime: &tokio::runtime::Runtime, session_id: &str) -> Result<bool, String> {
        let service = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|init| Arc::clone(&init.service))
        };
        let Some(service) = service else {
            return Ok(false);
        };
        let closed = runtime.block_on(service.close_pairing(session_id));
        self.refresh_cached(runtime);
        Ok(closed)
    }

    fn refresh_cached(&self, runtime: &tokio::runtime::Runtime) -> RemoteSettingsSnapshot {
        let pair = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|init| (Arc::clone(&init.registry), Arc::clone(&init.service)))
        };
        let Some((registry, service)) = pair else {
            return default_disabled_snapshot(self.config.profile);
        };
        let snap = runtime.block_on(async move {
            let doc = registry.snapshot().await.ok()?;
            let status = service.status().await.ok()?;
            let pairing = service.pairing_status().map(|p| RemotePairingStatusView {
                session_id: p.session_id,
                state: match p.state {
                    PairingState::AwaitingScan => RemotePairingStatusState::AwaitingScan,
                    PairingState::Finishing => RemotePairingStatusState::Finishing,
                    PairingState::Failed => RemotePairingStatusState::Failed,
                    PairingState::Expired => RemotePairingStatusState::Expired,
                },
                device_id: p.device_id,
            });
            Some(project_snapshot(doc, status, pairing))
        });
        let result = snap.unwrap_or_else(|| default_disabled_snapshot(self.config.profile));
        let result = self.apply_local_settings(result);
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = Some(result.clone());
        result
    }

    fn ensure_initialized(&self, runtime: &tokio::runtime::Runtime) -> Result<InitializedRemote, String> {
        let runtime_handle = runtime.handle().clone();
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ref init) = *guard {
            return Ok(InitializedRemote {
                registry: Arc::clone(&init.registry),
                service: Arc::clone(&init.service),
                tailscale: Arc::clone(&init.tailscale),
            });
        }
        let random: Arc<dyn RandomSource> = Arc::new(OsRandom);
        let default_port = default_lan_port(self.config.profile);
        // `aidenRemoteLanHostnames` + `computerDisplayName` (the same names `aiden-server` uses):
        // phones connect to `<LocalHostName>.local` and the certificate covers it. A loopback-only
        // (test) host serves `localhost` and never asks the system for its names.
        let unix_name = RealHost.hostname();
        let names = if self.config.loopback_only {
            LanHostnames {
                endpoint: "127.0.0.1".to_owned(),
                certificate: vec!["localhost".to_owned(), "127.0.0.1".to_owned()],
            }
        } else {
            let platform =
                if self.config.platform == Platform::MacOs { LanPlatform::Darwin } else { LanPlatform::Other };
            let reader = || -> BoxFut<'static, Result<String, String>> {
                Box::pin(async {
                    let output = std::process::Command::new("/usr/sbin/scutil")
                        .args(["--get", "LocalHostName"])
                        .output()
                        .map_err(|e| e.to_string())?;
                    String::from_utf8(output.stdout).map_err(|e| e.to_string())
                })
            };
            runtime.block_on(lan_hostnames(platform, &unix_name, &reader))
        };
        let computer_name = unix_name.trim_end_matches(".local").to_owned();
        let default_doc = create_default_state(
            &mut |size| random.bytes(size).unwrap_or_else(|_| vec![0; size]),
            Some(&computer_name),
            Some(default_port),
        )
        .map_err(|e| e.to_string())?;
        let storage = Arc::new(DataStoreStateStorage::production(&self.config.user_data, &default_doc, &computer_name));
        let deps =
            Arc::new(SystemStateDependencies { clock: Arc::clone(&self.config.clock), random: Arc::clone(&random) });
        let bots = crate::bots::handlers::desktop_bot_platform_capabilities(self.config.platform).bots;
        let policy = Arc::new(aiden_remote_server::devices::HostBots { supported: bots });
        let registry = Arc::new(StateRegistry::new(storage, deps, policy));

        let user_data = self.config.user_data.clone();
        let certificate_hostnames = names.certificate.clone();
        let id_clock = Arc::clone(&self.config.clock);
        let load_identity = Arc::new(move || {
            let dir = user_data.join(IDENTITY_DIR);
            let now = id_clock.now_ms();
            let hostnames = certificate_hostnames.clone();
            Box::pin(async move {
                let identity = load_or_create_tls_identity(&TlsIdentityOptions::new(&dir, &hostnames, now))
                    .map_err(|e| e.to_string())?;
                let body: String =
                    identity.ca_certificate.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
                let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|e| e.to_string())?;
                Ok(ServedIdentity {
                    server_config: aiden_remote_tls::server_config(&identity).map_err(|e| e.to_string())?,
                    server_spki_sha256: identity.server_spki_sha256.clone(),
                    ca_certificate_der_base64: base64::engine::general_purpose::STANDARD.encode(der),
                })
            }) as BoxFut<'static, Result<ServedIdentity, String>>
        });

        let bonjour: Arc<dyn BonjourPublisher> =
            if self.config.loopback_only { Arc::new(NoopBonjour) } else { Arc::new(SystemBonjour::default()) };
        let (platform_str, host_platform) = match self.config.platform {
            Platform::MacOs => (Some("darwin".to_owned()), "macos"),
            Platform::Linux | Platform::Other => (Some("linux".to_owned()), "linux"),
        };
        // The desktop's own chats, streams, workspaces, models, usage and turn runner (built
        // once per Remote instance and shared across listener restarts).
        let workspace_api = self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .map(|runtime| runtime.workspace_api(Arc::clone(&registry)));
        // NOTE R-sched-B: the MCP tools read the same memoized API.
        *self.mcp_api.lock().unwrap_or_else(PoisonError::into_inner) = workspace_api.clone();
        let clock = Arc::clone(&self.config.clock);
        let tailscale =
            aiden_remote_server::tailscale::TailscaleController::new(
                aiden_remote_server::tailscale::SystemTailscaleRunner::detect(
                    if self.config.platform == Platform::MacOs { "darwin" } else { "linux" },
                ),
                aiden_remote_server::tailscale::ControllerOptions {
                    now: {
                        let clock = Arc::clone(&self.config.clock);
                        Arc::new(move || clock.now_ms())
                    },
                    monotonic_now: {
                        let clock = Arc::clone(&self.config.clock);
                        Arc::new(move || clock.now_ms())
                    },
                    outcome_store: Some(Arc::new(RegistryOutcomeStore { registry: Arc::clone(&registry) })),
                    ..Default::default()
                },
            );
        let tailscale_port: Arc<dyn aiden_remote_server::access::TailscalePort> = Arc::new(Arc::clone(&tailscale));
        let service = Arc::new(RemoteAccessService::new(RemoteAccessOptions {
            state: Arc::clone(&registry),
            app_version: self.config.app_version.clone(),
            hostname: names.endpoint.clone(),
            platform: platform_str,
            host_platform,
            host_kind: "desktop",
            load_identity,
            resolve_endpoint_pin: None,
            tailscale: tailscale_port,
            bonjour,
            workspace_api,
            port_candidates: None,
            after_listener_bound: None,
            lan_bind: if self.config.loopback_only { BindMode::Loopback } else { BindMode::Wildcard },
            now: Arc::new(move || clock.now_ms()),
            random,
            log: match self.config.diagnostics.clone() {
                Some(diagnostics) => {
                    let clock = Arc::clone(&self.config.clock);
                    Arc::new(move |entry: &RequestLog| record_remote_request(&diagnostics, entry, clock.now_ms()))
                }
                None => Arc::new(|_: &RequestLog| {}),
            },
            sse: SseTiming::default(),
        }));
        // Desktop connection requests: their own device-local setting lives in
        // `pairingRequestSettings`, and the service owns the request lifecycle (TS
        // `new AidenRemotePairingRequestService`), including revocation through the desktop's
        // runtime transaction.
        let instance_id =
            runtime.block_on(registry.snapshot()).map(|doc| doc.instance_id).unwrap_or_else(|_| names.endpoint.clone());
        let remote_instance_id = instance_id.clone();
        // The pairing-request notifier needs the live service: fill this slot once both exist.
        let notifier_slot: Arc<Mutex<Option<Arc<PairingRequestNotifier>>>> = Arc::new(Mutex::new(None));
        let changed_slot = Arc::clone(&notifier_slot);
        let settings_store = Arc::clone(&self.pairing_settings);
        // NOTE R-hooksgoals: compile fix (E0382), the save closure owns its own handle.
        let save_settings_store = Arc::clone(&self.pairing_settings);
        let revoke_registry = Arc::clone(&registry);
        let revoke_api = Arc::clone(&self.runtime_cell);
        let (revoke_read_aloud, revoke_live_voice) = (Arc::clone(&self.read_aloud), Arc::clone(&self.live_voice));
        let revoke_attachments = Arc::clone(&self.attachments);
        service.with_pairing_requests(aiden_remote_server::access::PairingRequestSettingsPort {
            load: Arc::new(move || {
                let store = Arc::clone(&settings_store);
                Box::pin(async move { store.load().map_err(|error| error.to_string()) })
            }),
            save: Arc::new(move |accept: bool| {
                let store = Arc::clone(&save_settings_store);
                Box::pin(async move { store.save(accept).map_err(|error| error.to_string()) })
            }),
            revoke_device: Arc::new(move |device_id: String| {
                let registry = Arc::clone(&revoke_registry);
                let api = revoke_api.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let (read_aloud, live_voice) = (Arc::clone(&revoke_read_aloud), Arc::clone(&revoke_live_voice));
                let attachments = Arc::clone(&revoke_attachments);
                Box::pin(async move {
                    end_device_media(&read_aloud, &live_voice, &device_id);
                    attachments.revoke_device(&device_id);
                    let revoked = match api {
                        Some(api) => api.revoke_device(&registry, &device_id).await,
                        None => registry.revoke_device(&device_id).await.map_err(|error| error.to_string()),
                    };
                    end_device_media(&read_aloud, &live_voice, &device_id);
                    attachments.revoke_device(&device_id);
                    revoked
                })
            }),
            notify_changed: Some(Arc::new(move || {
                let notifier = changed_slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(notifier) = notifier {
                    notifier.notify();
                }
            })),
            notify_pairing_changed: None,
        });
        // Serve `/pairing/requests*`, the workspace CRUD/browser and the workspace read
        // projection (with cached Git summaries) from this desktop host.
        let desktop_runtime = self.runtime.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let remote_workspaces = desktop_runtime.as_ref().map(|runtime| {
            runtime.remote_workspaces(remote_instance_id.clone(), Arc::clone(&registry), runtime_handle.clone())
        });
        let mut extensions = RouterExtensions::default();
        if let Some(workspaces) = remote_workspaces {
            extensions.workspaces = Some(workspaces.management());
            extensions.workspace_read = Some(workspaces.reads());
            extensions.workspace_browser = Some(workspaces.browser());
            extensions.files = Some(workspaces.files());
            extensions.git = Some(workspaces.git());
        }
        // `/runs/*` over this host's run journal, and the progress channel over its durable task
        // state. Both are built once per runtime and share the lifecycle `RunRecorders` feeds.
        if let Some(runtime) = &desktop_runtime {
            extensions.host_runs = Some(runtime.host_run_service());
            // `GET /host/events`: the live host feed, as `aiden serve` serves it.
            extensions.host_feed_live = Some(runtime.host_feed());
            // `GET /inbox/events`: what changed, for paired phones (contract revision 74).
            extensions.inbox_hints = Some(runtime.inbox_hints(runtime_handle.clone()));
            // `/device/push*`: alerts while the phone app is closed (contract revision 76).
            extensions.push = Some(runtime.push(registry.clone(), &remote_instance_id, runtime_handle.clone()));
            extensions.progress = vec![aiden_remote_proto::Capability::TasksRead];
            let progress = runtime.chat_progress_service(Arc::clone(&registry), remote_instance_id.clone());
            extensions.progress_port =
                Some(Arc::new(aiden_remote_server::progress_events_sse::ServiceProgressPort { service: progress }));
            // `/memory/settings` and `POST /providers`, as the TS desktop host serves them.
            extensions.memory_settings = Some(runtime.memory_settings());
            // NOTE R-remote/F5: `/scheduled-tasks*` and `/server/keep-awake`.
            extensions.schedules = Some(runtime.schedules());
            extensions.providers = runtime.provider_creation();
            // NOTE O-peers5: a desktop host serves the whole legacy vocabulary (TS pairing issues
            // `AIDEN_REMOTE_LEGACY_CAPABILITIES`: workspace browse/manage, files, Git, schedules,
            // all wired above), so a paired Mac may browse folders and clone projects here.
            extensions.all_legacy_capabilities = true;
        }
        // NOTE G-agent: `/workspaces/:id/artifacts*` saved pages (contract revision 71).
        extensions.workspace_artifacts =
            Some(Arc::new(aiden_remote_server::workspace_artifacts::AidenRemoteWorkspaceArtifactService::from_store(
                Arc::new(aiden_artifacts::store::WorkspaceArtifactStore::new(
                    aiden_artifacts::store::WorkspaceArtifactStoreOptions::new(self.config.user_data.clone()),
                )),
                None,
            )));
        // NOTE Fix-H1-live: Revision 72 phone Live voice calls over the computer's own key.
        if let Some(config) = self.live_voice_config.lock().unwrap_or_else(PoisonError::into_inner).clone()
            && let Some(relay) = create_desktop_live_voice_service(DesktopLiveVoiceDeps {
                environment: config.environment,
                settings: config.settings,
                credential: config.credential,
                connector: None,
            })
        {
            let relay = Arc::new(relay);
            extensions.live_voice = Some(Arc::clone(&relay));
            *self.live_voice.lock().unwrap_or_else(PoisonError::into_inner) = Some(relay);
        }
        extensions.speech = self.speech.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(bots) = self.bots.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            extensions.bots = bots;
        }
        if let Some(cards) = self.app_cards.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            cards.mount(&mut extensions);
        }
        let read_aloud = self.read_aloud.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(read_aloud) = &read_aloud {
            // TS `idleTimer`: a phone that went quiet stops holding synthesis.
            let read_aloud = Arc::downgrade(read_aloud);
            runtime_handle.spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
                loop {
                    tick.tick().await;
                    let Some(read_aloud) = read_aloud.upgrade() else { return };
                    read_aloud.reclaim_idle();
                }
            });
        }
        extensions.read_aloud =
            read_aloud.map(|read_aloud| read_aloud as Arc<dyn aiden_remote_server::read_aloud::RemoteReadAloudHost>);
        service.set_router_extensions(extensions);
        // System notifications for connection requests: the same title/body the Electron app
        // shows, delivered through the platform backend.
        // The service holds the notifier, so an owning reference back would keep both forever.
        let service_prompts = Arc::downgrade(&service);
        let notifier = Arc::new(PairingRequestNotifier::new(PairingRequestNotifierDependencies {
            list: Arc::new(move || {
                service_prompts.upgrade().map(|service| service.list_pairing_requests()).unwrap_or_default()
            }),
            broadcast: Arc::new(|| {}),
            // Only a test binds loopback alone.
            system: if self.config.loopback_only {
                Arc::new(crate::notifications::NoNotifications)
            } else {
                Arc::new(crate::notifications::SystemNotifications::new())
            },
            focus_app: Arc::new(|| {}),
            host_noun: if self.config.platform == Platform::MacOs { "Mac" } else { "Linux" }.to_owned(),
            on_error: Some(Arc::new(|stage: &str| {
                eprintln!("Aiden Remote pairing-request notification failed: {stage}");
            })),
        }));
        *notifier_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(notifier);
        let init = InitializedRemote { registry: Arc::clone(&registry), service: Arc::clone(&service), tailscale };
        *guard = Some(InitializedRemote {
            registry: Arc::clone(&init.registry),
            service: Arc::clone(&init.service),
            tailscale: Arc::clone(&init.tailscale),
        });
        Ok(init)
    }
}

/// Ends an unpaired phone's Read Aloud sessions, retained audio and Live call.
fn end_device_media(
    read_aloud: &Mutex<Option<Arc<aiden_tts::remote_tts::AidenRemoteTtsService>>>,
    live_voice: &Mutex<Option<Arc<AidenRemoteLiveVoiceService>>>,
    device_id: &str,
) {
    let read_aloud = read_aloud.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(read_aloud) = read_aloud {
        read_aloud.revoke_device(device_id);
    }
    let live_voice = live_voice.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(live_voice) = live_voice {
        live_voice.revoke_device(device_id);
    }
}

/// `tailscaleLoopbackTarget(lanPort)`.
fn tailscale_target(state: &StateDocument) -> String {
    format!("http://127.0.0.1:{}/api/aiden/v1", aiden_remote_server::access::tailscale_loopback_port(state.lan_port))
}

/// The durable pending-outcome record in `aiden-remote-v1.json`.
struct RegistryOutcomeStore {
    registry: Arc<StateRegistry>,
}

impl aiden_remote_server::tailscale::TailscaleOutcomeStore for RegistryOutcomeStore {
    fn begin(
        &self,
        outcome: aiden_remote_server::tailscale::PendingRouteOutcome,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            let value = aiden_json::json!({
                "operation": outcome.operation.as_str(),
                "target": outcome.target.as_str(),
                "beforeFingerprint": outcome.before_fingerprint.as_str(),
                "preservedFingerprint": outcome.preserved_fingerprint.as_str(),
                "normalizeListenerScaffolding": outcome.normalize_listener_scaffolding,
                "createdAt": outcome.created_at,
            });
            let mut value = value;
            if let Some(previous) = outcome.previous_target
                && let Some(object) = value.as_object_mut()
            {
                object.insert("previousTarget", previous.into());
            }
            self.registry.begin_tailscale_pending_outcome(&value).await.map_err(|error| error.to_string())
        })
    }

    fn snapshot(
        &self,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<Option<aiden_remote_server::tailscale::PendingRouteOutcome>, String>>
    {
        Box::pin(async move {
            let doc = self.registry.snapshot().await.map_err(|error| error.to_string())?;
            let Some(pending) = doc.tailscale_pending_outcome else {
                return Ok(None);
            };
            let text = |key: &str| pending.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
            let Some(operation) = text("operation") else {
                return Ok(None);
            };
            Ok(Some(aiden_remote_server::tailscale::PendingRouteOutcome {
                operation,
                target: text("target").unwrap_or_default(),
                previous_target: text("previousTarget"),
                before_fingerprint: text("beforeFingerprint").unwrap_or_default(),
                preserved_fingerprint: text("preservedFingerprint").unwrap_or_default(),
                normalize_listener_scaffolding: pending
                    .get("normalizeListenerScaffolding")
                    .and_then(aiden_json::Value::as_bool)
                    == Some(true),
                created_at: pending.get("createdAt").and_then(aiden_json::Value::as_i64).unwrap_or(0),
            }))
        })
    }

    fn commit(
        &self,
        ownership: Option<aiden_remote_host::state::TailscaleOwnership>,
    ) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>> {
        Box::pin(
            async move { self.registry.commit_tailscale_outcome(ownership).await.map_err(|error| error.to_string()) },
        )
    }

    fn clear(&self) -> aiden_remote_host::util::BoxFut<'_, Result<(), String>> {
        Box::pin(
            async move { self.registry.clear_tailscale_pending_outcome().await.map_err(|error| error.to_string()) },
        )
    }
}

/// `hostName: async () => (await state.snapshot()).displayName` for callers off the remote
/// runtime: the saved display name, or `FALLBACK_AIDEN_REMOTE_DISPLAY_NAME` when no state exists
/// yet or the saved name is unreadable.
pub(crate) fn persisted_display_name(user_data: &std::path::Path) -> String {
    use aiden_remote_host::state::document::{FALLBACK_DISPLAY_NAME, normalize_display_name_value};
    std::fs::read_to_string(user_data.join(STATE_FILE))
        .ok()
        .and_then(|raw| aiden_json::parse(&raw).ok())
        .and_then(|doc| doc.get("displayName").and_then(|name| normalize_display_name_value(name).ok()))
        .unwrap_or_else(|| FALLBACK_DISPLAY_NAME.to_owned())
}

fn persisted_enabled(user_data: &std::path::Path) -> bool {
    let path = user_data.join(STATE_FILE);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(val) = aiden_json::parse(&raw) else {
        return false;
    };
    val.get("enabled").and_then(aiden_json::Value::as_bool) == Some(true)
}

fn default_disabled_snapshot(profile: RuntimeProfileId) -> RemoteSettingsSnapshot {
    RemoteSettingsSnapshot {
        instance_id: "pending".to_owned(),
        display_name: "Aiden Agent".to_owned(),
        status: RemoteStatusView {
            enabled: false,
            running: false,
            connection_mode: RemoteConnectionMode::Lan,
            lan_port: default_lan_port(profile),
            ..RemoteStatusView::default()
        },
        devices: vec![],
        approved_roots: vec![],
        pairing: None,
    }
}

fn to_host_mode(mode: RemoteConnectionMode) -> ConnectionMode {
    match mode {
        RemoteConnectionMode::Lan => ConnectionMode::Lan,
        RemoteConnectionMode::Tailscale => ConnectionMode::Tailscale,
        RemoteConnectionMode::Both => ConnectionMode::Both,
    }
}

fn from_host_mode(mode: ConnectionMode) -> RemoteConnectionMode {
    match mode {
        ConnectionMode::Lan => RemoteConnectionMode::Lan,
        ConnectionMode::Tailscale => RemoteConnectionMode::Tailscale,
        ConnectionMode::Both => RemoteConnectionMode::Both,
    }
}

fn to_host_transport(transport: RemotePairingTransport) -> PairingTransport {
    match transport {
        RemotePairingTransport::Lan => PairingTransport::Lan,
        RemotePairingTransport::Tailscale => PairingTransport::Tailscale,
    }
}

fn to_bootstrap_view(pairing: aiden_remote_server::access::AccessPairing) -> RemotePairingBootstrapView {
    let b = &pairing.pairing.bootstrap;
    let str_field = |k: &str| b.get(k).and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned();
    RemotePairingBootstrapView {
        pairing_session_id: pairing.pairing.session_id,
        protocol_version: b.get("protocolVersion").and_then(aiden_json::Value::as_i64).unwrap_or(1) as u32,
        instance_id: str_field("instanceId"),
        endpoint: str_field("endpoint"),
        server_spki_sha256: str_field("serverSpkiSha256"),
        secret: str_field("secret"),
        expires_at: str_field("expiresAt"),
        qr_payload: pairing.qr_payload,
        manual_code: pairing.pairing.manual_code,
    }
}

fn project_snapshot(
    doc: StateDocument,
    status: AccessStatus,
    pairing: Option<RemotePairingStatusView>,
) -> RemoteSettingsSnapshot {
    let devices = doc
        .devices
        .into_iter()
        .map(|d| RemoteDeviceView {
            id: d.id,
            name: d.name,
            device_type: d.device_type.as_str().to_owned(),
            client_version: d.client_version,
            capabilities: d.capabilities.into_iter().map(|c| c.as_str().to_owned()).collect(),
            created_at: d.created_at,
            last_seen_at: d.last_seen_at,
            revoked_at: d.revoked_at,
        })
        .collect();
    let approved_roots = doc
        .approved_roots
        .into_iter()
        .map(|r| RemoteApprovedRootView {
            id: r.get("id").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned(),
            label: r.get("label").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned(),
            folder_path: r.get("folderPath").and_then(aiden_json::Value::as_str).unwrap_or_default().to_owned(),
            created_at: r.get("createdAt").and_then(aiden_json::Value::as_i64).unwrap_or(0),
        })
        .collect();
    RemoteSettingsSnapshot {
        instance_id: doc.instance_id,
        display_name: doc.display_name,
        status: RemoteStatusView {
            enabled: status.enabled,
            running: status.running,
            connection_mode: from_host_mode(status.connection_mode),
            lan_port: status.lan_port,
            lan_endpoint: status.lan_endpoint,
            tailscale_endpoint: status.tailscale_endpoint,
            tailscale_route_preview: status.tailscale_route_preview,
            tailscale_connected: status.tailscale_connected,
            tailscale_installed: status.tailscale_installed,
            tailscale_route_state: status.tailscale_route_state,
            tailscale_error_code: status.tailscale_error_code,
            paired_device_count: status.paired_device_count,
            approved_root_count: status.approved_root_count,
            accept_pairing_requests: None,
            error_code: status.error_code,
            error: status.error,
        },
        devices,
        approved_roots,
        pairing,
    }
}

/// The Settings → Remote Access page's live poll (`App::poll`): while the page is on screen it
/// re-reads `remote:get` every `AIDEN_REMOTE_LIVE_POLL_MS`, so a phone that finishes pairing
/// closes the QR dialog and appears in the device list.
pub fn tick(s: &mut crate::app::App, tx: &mut rune::Tx, now: i64) -> bool {
    let mut changed = false;
    // The app-wide connection-request sheet: stamp only the currently shown request once and arm
    // Allow one second later (a fresh, deliberate press), ticking the countdown while any is open.
    // Also reset focus back to Deny whenever a new request replaces the one on screen.
    aiden_feature_settings::remote_access::sync_pairing_request_sheet(s, tx);
    let prompts = s.services.remote.pairing_request_prompts();
    if !prompts.is_empty() {
        let ui = &mut s.settings_ui.remote;
        ui.pairing_request_seen.retain(|(id, _)| prompts.iter().any(|prompt| &prompt.request_id == id));
        ui.pairing_request_armed.retain(|id| prompts.iter().any(|prompt| &prompt.request_id == id));
        ui.pairing_request_answered.retain(|id| prompts.iter().any(|prompt| &prompt.request_id == id));
        s.periodic_wakes.ask(tx, "remote-pairing-requests", std::time::Duration::from_millis(500));
        changed = true;
    } else {
        let ui = &mut s.settings_ui.remote;
        if !ui.pairing_request_seen.is_empty() || !ui.pairing_request_armed.is_empty() {
            ui.pairing_request_seen.clear();
            ui.pairing_request_armed.clear();
            ui.pairing_request_answered.clear();
            ui.pairing_request_pending = None;
        }
    }
    let on_page = matches!(s.route(), aiden_shell_core::route::Route::Settings { .. })
        && s.settings_ui.section == aiden_settings_core::SettingsSection::RemoteAccess;
    if !on_page && !s.settings_ui.remote.live_poll_mounted {
        return changed;
    }
    let now_ms = u64::try_from(now).unwrap_or(0);
    let (fetched, due) = aiden_feature_settings::remote_access::tick_live_poll(s, on_page, now_ms, tx);
    if let Some(due) = due {
        tx.wake_after(std::time::Duration::from_millis(due.saturating_sub(now_ms).clamp(1, 1_000)));
    }
    changed || fetched
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_analytics::diagnostic_health::{DiagnosticHealth, HealthOptions};
    use aiden_analytics::diagnostic_journal::{Journal, JournalOptions, JournalProfile};
    use aiden_core::FakeClock;

    fn entry(route: &'static str, status: u16, latency_ms: i64) -> RequestLog {
        RequestLog {
            request_id: "req_1".to_owned(),
            route,
            method: "GET".to_owned(),
            route_path: Some("/chats/:chatId".to_owned()),
            status,
            latency_ms,
            device_id_suffix: Some("abcdefgh".to_owned()),
            error_code: None,
        }
    }

    #[test]
    fn remote_requests_feed_the_health_aggregate_and_production_failures_reach_the_journal() {
        let root = aiden_testkit::TempRoot::new();
        let now = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(now));
        let journal = Arc::new(Journal::open(JournalOptions::new(
            root.path().join("logs/aiden.log"),
            JournalProfile::Production,
            Arc::clone(&clock),
        )));
        let health = Arc::new(DiagnosticHealth::open(HealthOptions::new(
            root.path().join("logs/diagnostic-health.json"),
            clock,
        )));
        let diagnostics =
            RemoteDiagnostics { journal: Arc::clone(&journal), health: Arc::clone(&health), production: true };
        record_remote_request(&diagnostics, &entry("chatsList", 200, 12), now);
        record_remote_request(&diagnostics, &entry("chatsList", 503, 40), now);
        record_remote_request(&diagnostics, &entry("botFiles", 200, 2_500), now);

        let remote = health.snapshot().get("days").and_then(aiden_json::Value::as_array).and_then(|days| {
            days[0].get("counts").and_then(aiden_json::Value::as_array).and_then(|counts| counts.first().cloned())
        });
        let remote = remote.expect("a remote count");
        assert_eq!(remote.get("success2xx"), Some(&aiden_json::Value::from(2)));
        assert_eq!(remote.get("serverError5xx"), Some(&aiden_json::Value::from(1)));
        assert_eq!(remote.get("slow"), Some(&aiden_json::Value::from(1)));

        assert!(journal.flush(None));
        let log = std::fs::read_to_string(root.path().join("logs/aiden.log")).unwrap();
        let lines: Vec<&str> = log.lines().filter(|line| line.contains("\"area\":\"remote\"")).collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(lines[0].contains("\"remote-request-failed\"") && lines[0].contains("\"statusClass\":\"5xx\""));
        assert!(lines[0].contains("\"routeCategory\":\"chats\""), "{}", lines[0]);
        assert!(lines[1].contains("\"remote-request-slow\"") && lines[1].contains("\"routeCategory\":\"files\""));
        assert!(!log.contains("abcdefgh"), "no device suffix reaches the journal");
    }

    #[test]
    fn development_remote_requests_count_without_journal_events() {
        let root = aiden_testkit::TempRoot::new();
        let now = aiden_analytics::diagnostic_contract::ms_from_iso("2026-08-27T12:00:00.000Z").unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(now));
        let journal = Arc::new(Journal::open(JournalOptions::new(
            root.path().join("logs/aiden-dev.log"),
            JournalProfile::Development,
            Arc::clone(&clock),
        )));
        let health = Arc::new(DiagnosticHealth::open(HealthOptions::new(
            root.path().join("logs/diagnostic-health.json"),
            clock,
        )));
        let diagnostics =
            RemoteDiagnostics { journal: Arc::clone(&journal), health: Arc::clone(&health), production: false };
        record_remote_request(&diagnostics, &entry("chatsList", 404, 3_000), now);
        assert!(journal.flush(None));
        assert!(
            !std::fs::read_to_string(root.path().join("logs/aiden-dev.log"))
                .unwrap_or_default()
                .contains("\"area\":\"remote\""),
            "development writes no remote request events"
        );
        assert_eq!(health.snapshot().get("days").and_then(aiden_json::Value::as_array).map(Vec::len), Some(1));
    }

    #[test]
    fn route_categories_match_the_ts_buckets() {
        for (route, category) in [
            ("health", "health"),
            ("pairingStart", "pairing"),
            ("botFiles", "files"),
            ("botsList", "bots"),
            ("workspaceFiles", "workspaces"),
            ("attachmentUpload", "files"),
            ("gitStatus", "git"),
            ("schedulesList", "schedules"),
            ("usageSummary", "usage"),
            ("speechTranscribe", "speech"),
            ("approvalRespond", "chats"),
            ("unknown", "unknown"),
        ] {
            assert_eq!(remote_route_category(route), category, "{route}");
        }
    }
}
