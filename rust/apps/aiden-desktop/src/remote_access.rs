//! Desktop-hosted Remote Access (`RemoteAccessService` over the desktop profile):
//! - Starts at launch ONLY if `<userData>/aiden-remote-v1.json` already exists with `enabled: true`
//!   (never touches disk, binds a port, or advertises Bonjour when disabled).
//! - Turns on/off, runs guided phone setup (`setup_pairing`), opens/closes pairing windows,
//!   updates display name / connection mode, revokes devices, and moves ports on collision.
//! - Keeps the app alive across main-window close while serving (`keeps_application_alive()`).
//! - Stops listeners and Bonjour cleanly on quit (`stop_and_settle()`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::{Clock, Platform};
use aiden_feature_settings::remote_access::{
    RemoteApprovedRootView, RemoteBeginPairingResult, RemoteConnectionMode, RemoteDeviceView,
    RemotePairingBootstrapView, RemotePairingStatusState, RemotePairingStatusView, RemotePairingTransport,
    RemoteSettingsSnapshot, RemoteSetupReview, RemoteStatusView,
};
use aiden_profile::{HostProbe, RealHost, RuntimeProfileId};
use aiden_remote_crypto::{OsRandom, RandomSource};
use aiden_remote_host::lan_hostname::{LanHostnames, LanPlatform, lan_hostnames};
use aiden_remote_host::lan_ports::default_lan_port;
use aiden_remote_host::pairing::{PairingState, PairingTransport};
use aiden_remote_host::state::{
    ConnectionMode, DataStoreStateStorage, StateDocument, StateRegistry, SystemStateDependencies, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::access::{
    AccessStatus, BonjourFailure, BonjourInput, BonjourPublisher, NoTailscale, RemoteAccessOptions,
    RemoteAccessService, ServedIdentity, SetupReview, SystemBonjour,
};
use aiden_remote_server::router::RequestLog;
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

/// Lazily initialized desktop Remote Access host.
pub struct DesktopRemoteHost {
    config: DesktopRemoteConfig,
    inner: Mutex<Option<InitializedRemote>>,
    cached: Mutex<Option<RemoteSettingsSnapshot>>,
    /// The desktop's chats/streams/models/workspaces/usage API, attached by `App::start` once the
    /// generation service has started. `None` until then (only the shell routes would build).
    runtime: Mutex<Option<Arc<crate::remote_api::DesktopRemoteRuntime>>>,
}

struct InitializedRemote {
    registry: Arc<StateRegistry>,
    service: Arc<RemoteAccessService>,
}

impl DesktopRemoteHost {
    /// Creates the host handle without touching disk or binding any port.
    pub fn new(config: DesktopRemoteConfig) -> Self {
        Self { config, inner: Mutex::new(None), cached: Mutex::new(None), runtime: Mutex::new(None) }
    }

    /// Attaches the desktop's workspace API (built from its own stores and generation service).
    /// Runs before [`Self::start_if_enabled`], so a persisted `enabled:true` host serves chats,
    /// streams, workspaces, models and usage from its first listener.
    pub fn attach_runtime(&self, runtime: Arc<crate::remote_api::DesktopRemoteRuntime>) {
        *self.runtime.lock().unwrap_or_else(PoisonError::into_inner) = Some(runtime);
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
    /// and scope narrowing).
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
    pub fn stop_and_settle(&self, runtime: &tokio::runtime::Runtime) {
        let service = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|init| Arc::clone(&init.service))
        };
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
            return snap;
        }
        if let Some(rt) = runtime
            && self.inner.lock().unwrap_or_else(PoisonError::into_inner).is_some()
        {
            self.refresh_cached(rt);
            if let Some(snap) = self.cached.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                return snap;
            }
        }
        default_disabled_snapshot(self.config.profile)
    }

    pub fn set_enabled(
        &self,
        runtime: &tokio::runtime::Runtime,
        enabled: bool,
    ) -> Result<RemoteSettingsSnapshot, String> {
        let init = self.ensure_initialized(runtime)?;
        runtime.block_on(init.service.set_enabled(enabled)).map_err(|e| e.to_string())?;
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
        match api {
            Some(api) => runtime.block_on(api.revoke_device(&init.registry, device_id)).map(drop)?,
            None => runtime.block_on(init.registry.revoke_device(device_id)).map(drop).map_err(|e| e.to_string())?,
        }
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
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = Some(result.clone());
        result
    }

    fn ensure_initialized(&self, runtime: &tokio::runtime::Runtime) -> Result<InitializedRemote, String> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ref init) = *guard {
            return Ok(InitializedRemote { registry: Arc::clone(&init.registry), service: Arc::clone(&init.service) });
        }
        let random: Arc<dyn RandomSource> = Arc::new(OsRandom);
        let default_port = default_lan_port(self.config.profile);
        // `aidenRemoteLanHostnames` + `computerDisplayName` (the same names `aiden-server` uses):
        // phones connect to `<LocalHostName>.local` and the certificate covers it. A loopback-only
        // (test) host serves `localhost` and never asks the system for its names.
        let unix_name = RealHost.hostname();
        let names = if self.config.loopback_only {
            LanHostnames {
                endpoint: "localhost".to_owned(),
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
        let registry = Arc::new(StateRegistry::new(storage, deps, Arc::new(aiden_remote_server::devices::NoBots)));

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
        let clock = Arc::clone(&self.config.clock);
        let service = Arc::new(RemoteAccessService::new(RemoteAccessOptions {
            state: Arc::clone(&registry),
            app_version: self.config.app_version.clone(),
            hostname: names.endpoint.clone(),
            platform: platform_str,
            host_platform,
            host_kind: "desktop",
            load_identity,
            resolve_endpoint_pin: None,
            tailscale: Arc::new(NoTailscale),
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
        let init = InitializedRemote { registry: Arc::clone(&registry), service: Arc::clone(&service) };
        *guard = Some(InitializedRemote { registry, service });
        Ok(init)
    }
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
    let on_page = matches!(s.route(), aiden_shell_core::route::Route::Settings { .. })
        && s.settings_ui.section == aiden_settings_core::SettingsSection::RemoteAccess;
    if !on_page && !s.settings_ui.remote.live_poll_mounted {
        return false;
    }
    let now_ms = u64::try_from(now).unwrap_or(0);
    let (fetched, due) = aiden_feature_settings::remote_access::tick_live_poll(s, on_page, now_ms);
    if let Some(due) = due {
        tx.wake_after(std::time::Duration::from_millis(due.saturating_sub(now_ms).clamp(1, 1_000)));
    }
    fetched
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
