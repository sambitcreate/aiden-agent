//! `AidenRemoteService` (`main/services/aiden-remote-service.ts`): the desktop Remote Access
//! manager. It turns Remote Access on and off, binds the LAN HTTPS listener and its loopback
//! companion (the plain-HTTP target Tailscale Serve proxies to) as one port pair, commits the
//! endpoint, advertises it over Bonjour, runs guided phone setup and opens pairing windows.
//!
//! Every effect beyond the listeners is a port: the Bonjour publisher, the Tailscale route
//! controller, the TLS identity loader and the workspace API builder. Production wires
//! [`SystemBonjour`] and [`NoTailscale`] (the Tailscale controller is v0.3); tests use fakes.
//! Operations are serialized like the TS `operationTail`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::HostError;
use aiden_remote_host::pairing::{
    DesktopPairing, PairingDependencies, PairingDevices, PairingService, PairingState, PairingStatus, PairingTransport,
};
use aiden_remote_host::pairing_requests::{
    PairingAdmissionWindow, PairingRequestDecision, PairingRequestDecisionResult, PairingRequestDependencies,
    PairingRequestPrompt, PairingRequestService, PairingRequestTransport as RequestTransport,
    PairingRequestTransportIdentity, PairingRequestTrust,
};
use aiden_remote_host::state::{
    ConnectionMode, IssueDeviceInput, IssuedCredential, StateDocument, StateRegistry, TailscaleOwnership,
};
use aiden_remote_host::streams::StreamService;
use aiden_remote_host::util::BoxFut;
use aiden_remote_tls::{ProbeFailure, TlsEndpointError, classify_tls_endpoint_failure};
use tokio_util::sync::CancellationToken;

use crate::chats::ChatService;
use crate::loopback_ports::{PortRegistration, register_listening_port};
use crate::router::{RequestLog, Router, RouterDeps, RouterExtensions, UsageSource};
use crate::server::{Admit, BindMode, ListenerOptions, RunningServer, SAVED_PORT_WAIT, TlsConfigCell};
use crate::sse::SseTiming;
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};

/// TS `AIDEN_REMOTE_BASE_PATH`.
const BASE_PATH: &str = aiden_remote_proto::BASE_PATH;

/// The status error after Bonjour refused to start.
pub const BONJOUR_START_FAILED: &str = "Local network discovery could not start. Restart Remote Access to try again.";
/// The status error after Bonjour stopped on its own.
pub const BONJOUR_STOPPED: &str = "Local network discovery stopped unexpectedly. Restart Remote Access to try again.";
/// How long a probed Serve certificate pin is reused for connection requests.
const TAILSCALE_PIN_CACHE_MS: i64 = 60_000;

/// Why a Remote Access operation failed.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    /// `AidenRemotePortInUseError`: the saved endpoint is held by something else.
    #[error("Aiden Remote cannot use private port {lan_port}. Stop the other Aiden profile using it, then try again.")]
    PortInUse {
        /// The saved LAN port.
        lan_port: u32,
    },
    /// `AidenRemoteRelocationPreflightError`.
    #[error(
        "Aiden couldn't verify existing Tailscale routes before moving this endpoint. Try again when Tailscale is available."
    )]
    RelocationPreflight,
    /// Anything else, with its safe message.
    #[error("{0}")]
    Failed(String),
    /// `AidenRemoteTlsEndpointError`: a classified Tailscale HTTPS probe failure.
    #[error("{0}")]
    TlsEndpoint(TlsEndpointError),
}

impl AccessError {
    fn msg(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    /// `remote_port_in_use` for an endpoint conflict.
    pub fn code(&self) -> Option<&'static str> {
        matches!(self, Self::PortInUse { .. } | Self::RelocationPreflight).then_some("remote_port_in_use")
    }

    /// The classified TLS endpoint code, when the failure was a probe.
    pub fn tls_code(&self) -> Option<&'static str> {
        match self {
            Self::TlsEndpoint(error) => Some(error.code.as_str()),
            _ => None,
        }
    }
}

impl From<HostError> for AccessError {
    fn from(error: HostError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<TlsEndpointError> for AccessError {
    fn from(error: TlsEndpointError) -> Self {
        Self::TlsEndpoint(error)
    }
}

/// Result of a Remote Access operation.
pub type AccessResult<T> = Result<T, AccessError>;

/// The identity the listeners serve: the rustls configuration plus what pairing pins.
#[derive(Clone)]
pub struct ServedIdentity {
    /// The LAN listener's TLS configuration.
    pub server_config: Arc<rustls::ServerConfig>,
    /// `sha256/<base64>` of the server key.
    pub server_spki_sha256: String,
    /// The private CA certificate DER, base64 (the LAN pairing trust).
    pub ca_certificate_der_base64: String,
}

/// `{ instanceId, displayName, port, hostname? }` for the Bonjour publisher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BonjourInput {
    /// `instanceId`.
    pub instance_id: String,
    /// The computer's display name.
    pub display_name: String,
    /// The LAN port.
    pub port: u16,
    /// The `.local` host name hint, when valid.
    pub hostname: Option<String>,
}

/// Called when a started advertisement stops on its own; the text stays out of the status.
pub type BonjourFailure = Arc<dyn Fn(String) + Send + Sync>;

/// `AidenRemoteBonjourPublisher`.
pub trait BonjourPublisher: Send + Sync {
    /// Starts (or replaces) the advertisement. Fails when it could not start.
    fn start(&self, input: BonjourInput, on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>>;
    /// Stops advertising.
    fn stop(&self);
}

/// The platform publisher: `dns-sd -R` on macOS, in-process mDNS on Linux
/// ([`crate::bonjour::publish`]).
#[derive(Default)]
pub struct SystemBonjour {
    registration: Mutex<Option<crate::bonjour::BonjourRegistration>>,
}

impl BonjourPublisher for SystemBonjour {
    fn start(&self, input: BonjourInput, _on_unexpected_failure: BonjourFailure) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async move {
            self.stop();
            let record = crate::bonjour::BonjourRecord::new(
                &input.instance_id,
                &input.display_name,
                input.port,
                input.hostname.as_deref(),
            );
            let registration = crate::bonjour::publish(&record).map_err(|error| error.to_string())?;
            *self.registration.lock().unwrap_or_else(PoisonError::into_inner) = Some(registration);
            Ok(())
        })
    }

    fn stop(&self) {
        // Dropping the registration stops announcing.
        drop(self.registration.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
}

/// `AidenTailscaleConnectionStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleStatus {
    /// The CLI is installed.
    pub installed: bool,
    /// The tailnet DNS name.
    pub dns_name: Option<String>,
    /// HTTPS certificates are available.
    pub https_available: Option<bool>,
    /// `not_installed`, `not_connected`, `https_unavailable` or `status_unavailable`.
    pub error_code: Option<String>,
    /// Canonical Aiden Serve targets configured on this machine (`target`, loopback port).
    pub serve_targets: Vec<(String, u32)>,
    /// The parsed `tailscale serve status --json` document, when the controller reports it.
    pub serve_status: Option<crate::tailscale::route::TailscaleStatus>,
}

impl TailscaleStatus {
    /// The canonical Aiden Serve targets: the parsed document when available, else the
    /// controller's already-derived list.
    fn canonical_targets(&self) -> Vec<(String, u32)> {
        match &self.serve_status {
            Some(serve) => crate::tailscale::route::aiden_tailscale_canonical_loopback_targets(serve),
            None => self.serve_targets.clone(),
        }
    }
}

/// `AidenTailscaleRouteAssessment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteAssessment {
    /// `available`, `owned`, `other_aiden_live`, `other_aiden_stale`, `unrelated_conflict`,
    /// `funnel_conflict` or `unavailable`.
    pub state: String,
    /// The connection error, if any.
    pub error_code: Option<String>,
}

/// `AidenTailscaleRouteInspection`: one atomic status read and assessment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteInspection {
    /// The connection status.
    pub connection_status: TailscaleStatus,
    /// The route assessment.
    pub assessment: RouteAssessment,
}

/// `AidenTailscaleTakeoverReview`: the main-owned token a confirmed takeover submits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleTakeoverReview {
    /// The one-time token.
    pub token: String,
    /// Wall-clock expiry.
    pub expires_at: i64,
}

/// Persists a confirmed ownership record (TS `commitTailscaleOutcome`).
pub type PersistOwnership = Arc<dyn Fn(TailscaleOwnership) -> BoxFut<'static, Result<(), String>> + Send + Sync>;

/// The Tailscale Serve route controller (`AidenRemoteTailscaleController`). `connect` and
/// `disconnect` change only Aiden's own route; the manager persists the ownership.
pub trait TailscalePort: Send + Sync {
    /// `status()`.
    fn status(&self) -> BoxFut<'_, Result<TailscaleStatus, String>>;
    /// `inspectRoute(target, ownership)`, when the controller offers it.
    fn inspect_route(
        &self,
        _target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<RouteInspection, String>>> {
        None
    }
    /// `assessRoute(target, ownership)`, when the controller offers it.
    fn assess_route(
        &self,
        _target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<RouteAssessment, String>>> {
        None
    }
    /// `connect(target, ownership)`: the ownership now held.
    fn connect(
        &self,
        target: String,
        ownership: Option<TailscaleOwnership>,
    ) -> BoxFut<'_, Result<TailscaleOwnership, String>>;
    /// `disconnect(target, ownership)`.
    fn disconnect(&self, target: String, ownership: TailscaleOwnership) -> BoxFut<'_, Result<(), String>>;
    /// `reviewTakeover(target, ownership)`, when the controller offers it.
    fn review_takeover(
        &self,
        _target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> Option<BoxFut<'_, Result<TailscaleTakeoverReview, String>>> {
        None
    }
    /// `takeOver(target, token, persist)`, when the controller offers it.
    fn take_over(
        &self,
        _target: String,
        _token: String,
        _persist: PersistOwnership,
    ) -> Option<BoxFut<'_, Result<TailscaleOwnership, String>>> {
        None
    }
    /// `reconcilePendingOutcome()`, when the controller offers it.
    fn reconcile_pending_outcome(&self) -> Option<BoxFut<'_, Result<&'static str, String>>> {
        None
    }
}

/// No Tailscale controller: the desktop host serves Local Network only until v0.3 (remote.md
/// section 7). Status reports "not installed" and route changes fail closed.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoTailscale;

impl TailscalePort for NoTailscale {
    fn status(&self) -> BoxFut<'_, Result<TailscaleStatus, String>> {
        Box::pin(async { Ok(TailscaleStatus::default()) })
    }

    fn connect(
        &self,
        _target: String,
        _ownership: Option<TailscaleOwnership>,
    ) -> BoxFut<'_, Result<TailscaleOwnership, String>> {
        Box::pin(async { Err("tailscale_not_installed".to_owned()) })
    }

    fn disconnect(&self, _target: String, _ownership: TailscaleOwnership) -> BoxFut<'_, Result<(), String>> {
        Box::pin(async { Err("tailscale_not_installed".to_owned()) })
    }
}

/// The app services one Remote instance serves (TS `workspaceApi(instanceId)`).
#[derive(Clone, Default)]
pub struct RemoteApi {
    /// Chats.
    pub chats: Option<Arc<ChatService>>,
    /// Streams.
    pub streams: Option<StreamService>,
    /// Workspaces.
    pub workspaces: Option<Arc<dyn WorkspacesPort>>,
    /// Models.
    pub models: Option<Arc<dyn ModelsPort>>,
    /// Usage.
    pub usage: Option<Arc<dyn UsageSource>>,
    /// Settles open API work when the listeners stop.
    pub settle: Option<SettleApi>,
}

/// `RemoteApi::settle`.
pub type SettleApi = Arc<dyn Fn() -> BoxFut<'static, ()> + Send + Sync>;
/// Builds the API for an instance.
pub type WorkspaceApiBuilder = Arc<dyn Fn(String) -> BoxFut<'static, Result<RemoteApi, String>> + Send + Sync>;

/// `memoizeAidenRemoteWorkspaceApi()`: one build per Remote instance shared across listener
/// restarts. A failed build is forgotten, so the next start retries it.
pub fn memoize_workspace_api(build: WorkspaceApiBuilder) -> WorkspaceApiBuilder {
    let current: Arc<tokio::sync::Mutex<Option<(String, RemoteApi)>>> = Arc::default();
    Arc::new(move |instance_id: String| {
        let current = Arc::clone(&current);
        let build = Arc::clone(&build);
        Box::pin(async move {
            let mut slot = current.lock().await;
            if let Some((id, api)) = slot.as_ref()
                && *id == instance_id
            {
                return Ok(api.clone());
            }
            *slot = None;
            let api = build(instance_id.clone()).await?;
            *slot = Some((instance_id, api.clone()));
            Ok(api)
        })
    })
}

/// Which listener a bind hook saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// The LAN HTTPS listener.
    Lan,
    /// The loopback companion Tailscale Serve proxies to.
    Tailscale,
}

/// A test seam awaited after each listener binds (TS `afterListenerBound`).
pub type AfterListenerBound = Arc<dyn Fn(Transport, u16) -> BoxFut<'static, ()> + Send + Sync>;

/// Resolves a public HTTPS endpoint's key pin from its DNS name and port.
pub type ResolveEndpointPin = Arc<dyn Fn(String, u16) -> BoxFut<'static, Result<String, String>> + Send + Sync>;

/// `pairingRequestSettings`: the persisted "Accept connection requests" choice, device
/// issuance/revocation for approved requests, and the two change notifications attached to it.
#[derive(Clone)]
pub struct PairingRequestSettingsPort {
    /// `load()`.
    pub load: Arc<dyn Fn() -> BoxFut<'static, Result<bool, String>> + Send + Sync>,
    /// `save(accept)`.
    pub save: Arc<dyn Fn(bool) -> BoxFut<'static, Result<(), String>> + Send + Sync>,
    /// `revokeDevice(deviceId)`: the runtime revocation, not a bare state write.
    pub revoke_device: Arc<dyn Fn(String) -> BoxFut<'static, Result<bool, String>> + Send + Sync>,
    /// `notifyPairingRequestsChanged`.
    pub notify_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// `notifyPairingChanged`.
    pub notify_pairing_changed: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Device issuance for connection requests: issuance through the registry, revocation through
/// the host's runtime transaction.
struct RequestDevices {
    registry: Arc<StateRegistry>,
    revoke: Arc<dyn Fn(String) -> BoxFut<'static, Result<bool, String>> + Send + Sync>,
}

impl PairingDevices for RequestDevices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, aiden_remote_host::HostResult<IssuedCredential>> {
        Box::pin(self.registry.issue_device(input))
    }

    fn revoke_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, aiden_remote_host::HostResult<bool>> {
        let revoke = Arc::clone(&self.revoke);
        let device_id = device_id.to_owned();
        Box::pin(async move { revoke(device_id).await.map_err(HostError::msg) })
    }
}

/// `AidenRemoteServiceOptions`.
#[derive(Clone)]
pub struct RemoteAccessOptions {
    /// The state registry.
    pub state: Arc<StateRegistry>,
    /// `appVersion`.
    pub app_version: String,
    /// The machine host name (normalized; `<name>.local` is the LAN endpoint).
    pub hostname: String,
    /// `/health?detail=host` platform.
    pub platform: Option<String>,
    /// `/server` `host.platform`.
    pub host_platform: &'static str,
    /// `/server` `host.kind`.
    pub host_kind: &'static str,
    /// Loads the identity the LAN listener serves.
    pub load_identity: Arc<dyn Fn() -> BoxFut<'static, Result<ServedIdentity, String>> + Send + Sync>,
    /// Resolves a public HTTPS endpoint's key pin (Tailscale pairing).
    pub resolve_endpoint_pin: Option<ResolveEndpointPin>,
    /// The Tailscale route controller.
    pub tailscale: Arc<dyn TailscalePort>,
    /// The Bonjour publisher.
    pub bonjour: Arc<dyn BonjourPublisher>,
    /// The API one instance serves (`None`: the shell routes only).
    pub workspace_api: Option<WorkspaceApiBuilder>,
    /// Fresh-endpoint candidates for a preferred port (`None`: the production range).
    pub port_candidates: Option<Arc<dyn Fn(u32) -> Vec<u32> + Send + Sync>>,
    /// See [`AfterListenerBound`].
    pub after_listener_bound: Option<AfterListenerBound>,
    /// Where the LAN listener binds (the wildcard in production).
    pub lan_bind: BindMode,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Randomness.
    pub random: Arc<dyn RandomSource>,
    /// Request log sink.
    pub log: Arc<dyn Fn(&RequestLog) + Send + Sync>,
    /// SSE timing.
    pub sse: SseTiming,
}

/// `AidenRemoteServiceStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessStatus {
    /// Remote Access is turned on.
    pub enabled: bool,
    /// A listener is serving.
    pub running: bool,
    /// The saved connection mode.
    pub connection_mode: ConnectionMode,
    /// The saved LAN port.
    pub lan_port: u32,
    /// The LAN endpoint while it serves.
    pub lan_endpoint: Option<String>,
    /// The tailnet endpoint, when Tailscale reports a DNS name.
    pub tailscale_endpoint: Option<String>,
    /// The `tailscale serve` command Aiden would run.
    pub tailscale_route_preview: Option<String>,
    /// The owned Serve route is live.
    pub tailscale_connected: bool,
    /// Tailscale is installed.
    pub tailscale_installed: bool,
    /// The route state.
    pub tailscale_route_state: String,
    /// The Tailscale error, if any.
    pub tailscale_error_code: Option<String>,
    /// Live paired phones and computers.
    pub paired_device_count: usize,
    /// Approved folders outside Bots.
    pub approved_root_count: usize,
    /// `remote_port_in_use`.
    pub error_code: Option<String>,
    /// A safe error for Settings.
    pub error: Option<String>,
    /// The persisted "Accept connection requests" choice, on hosts that serve requests.
    pub accept_pairing_requests: Option<bool>,
}

impl AccessStatus {
    /// The wire shape (`undefined` fields omitted).
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("enabled", self.enabled.into());
        out.insert("running", self.running.into());
        out.insert("connectionMode", Value::from(self.connection_mode.as_str()));
        out.insert("lanPort", Value::from(i64::from(self.lan_port)));
        let optional = |key: &'static str, value: &Option<String>, out: &mut Object| {
            if let Some(value) = value {
                out.insert(key, Value::from(value.as_str()));
            }
        };
        optional("lanEndpoint", &self.lan_endpoint, &mut out);
        optional("tailscaleEndpoint", &self.tailscale_endpoint, &mut out);
        optional("tailscaleRoutePreview", &self.tailscale_route_preview, &mut out);
        out.insert("tailscaleConnected", self.tailscale_connected.into());
        out.insert("tailscaleInstalled", self.tailscale_installed.into());
        out.insert("tailscaleRouteState", Value::from(self.tailscale_route_state.as_str()));
        optional("tailscaleErrorCode", &self.tailscale_error_code, &mut out);
        out.insert("pairedDeviceCount", Value::from(self.paired_device_count as i64));
        out.insert("approvedRootCount", Value::from(self.approved_root_count as i64));
        if let Some(accept) = self.accept_pairing_requests {
            out.insert("acceptPairingRequests", accept.into());
        }
        optional("errorCode", &self.error_code, &mut out);
        optional("error", &self.error, &mut out);
        Value::Object(out)
    }
}

/// A pairing window opened from this computer, with its QR payload.
#[derive(Debug, Clone, PartialEq)]
pub struct AccessPairing {
    /// The window.
    pub pairing: DesktopPairing,
    /// `pairingQrPayload(bootstrap, transport)`.
    pub qr_payload: String,
}

/// `{ instanceId, enabled, connectionMode }` the person reviewed before guided setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupReview {
    /// `instanceId`.
    pub instance_id: String,
    /// `enabled`.
    pub enabled: bool,
    /// `connectionMode`.
    pub connection_mode: ConnectionMode,
}

impl From<&StateDocument> for SetupReview {
    fn from(state: &StateDocument) -> Self {
        Self { instance_id: state.instance_id.clone(), enabled: state.enabled, connection_mode: state.connection_mode }
    }
}

/// What runs while Remote Access serves.
struct Live {
    lan: RunningServer,
    companion: RunningServer,
    identity: ServedIdentity,
    active: StateDocument,
    _ports: [PortRegistration; 2],
}

#[derive(Default)]
struct Errors {
    last_error: Option<String>,
    last_error_code: Option<&'static str>,
    tailscale_permission_denied: bool,
    /// `(instanceId, port)` of an advertisement that stopped on its own, handled by the next
    /// serialized step.
    bonjour_failed: Option<(String, u16)>,
}

struct Inner {
    options: RemoteAccessOptions,
    /// The operation queue (TS `operationTail`); holds what is serving.
    ops: tokio::sync::Mutex<Option<Live>>,
    /// `settleRemoteApi`: owed from the API's build on, also when no listener follows.
    settle: Mutex<Option<SettleApi>>,
    /// The open pairing service (read without the queue, like TS `pairingStatus()`).
    pairing: Mutex<Option<Arc<PairingService>>>,
    /// The serving connection mode and display name (read by the listeners and router).
    active: Arc<Mutex<Option<(ConnectionMode, String)>>>,
    errors: Mutex<Errors>,
    setup_in_flight: AtomicBool,
    /// The v0.3 router surfaces this host wires (pairing requests, workspaces, files, git,
    /// schedules, host feed, progress); empty keeps the v0.1 router exactly as before.
    extensions: Mutex<RouterExtensions>,
    /// `options.pairingRequestSettings`, when this host serves desktop connection requests.
    pairing_request_settings: Mutex<Option<PairingRequestSettingsPort>>,
    /// The live connection-request service for the current listeners.
    pairing_requests: Mutex<Option<Arc<PairingRequestService>>>,
    /// `acceptPairingRequests`: the persisted choice, loaded once per process.
    accept_pairing_requests: Mutex<Option<bool>>,
    /// `tailscalePinCache`: the last probed Serve certificate pin for connection requests.
    tailscale_pin_cache: Mutex<Option<(String, String, i64)>>,
    /// Reads the host's LAN interface addresses for `/server` peerRoutes (TS
    /// `os.networkInterfaces()`); `None` reads the real interfaces.
    lan_interface_addresses: Mutex<Option<LanInterfaceAddresses>>,
    /// Counts listener pairs this manager built; each pair's router keeps its own number.
    listener_generation: AtomicU64,
    /// The serving listener pair's number (0 while stopped): TS `this.tlsIdentity === tlsIdentity`.
    served_generation: AtomicU64,
}

/// Reads the host's network interfaces as `(name, entries)` (`os.networkInterfaces()`).
pub type LanInterfaceAddresses =
    Arc<dyn Fn() -> Vec<(String, Vec<aiden_remote_host::peer_lan_interfaces::NetworkInterfaceAddress>)> + Send + Sync>;

/// `os.networkInterfaces()` over the real interfaces, in the shape `peerLanInterfaceAddresses`
/// filters (`internal` is a loopback address, `family` is `IPv4`/`IPv6`).
pub fn system_network_interfaces() -> Vec<(String, Vec<aiden_remote_host::peer_lan_interfaces::NetworkInterfaceAddress>)>
{
    let mut out: Vec<(String, Vec<aiden_remote_host::peer_lan_interfaces::NetworkInterfaceAddress>)> = Vec::new();
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        let ip = interface.ip();
        let entry = aiden_remote_host::peer_lan_interfaces::NetworkInterfaceAddress {
            address: ip.to_string(),
            internal: interface.is_loopback(),
            family: if ip.is_ipv4() { "IPv4" } else { "IPv6" }.to_owned(),
        };
        match out.iter_mut().find(|(name, _)| *name == interface.name) {
            Some((_, entries)) => entries.push(entry),
            None => out.push((interface.name.clone(), vec![entry])),
        }
    }
    out
}

/// The desktop Remote Access manager.
#[derive(Clone)]
pub struct RemoteAccessService {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `normalizedHostname(raw)`.
pub fn normalized_hostname(raw: &str) -> String {
    let value = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let bytes = value.as_bytes();
    let valid = bytes.first().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.last().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-');
    if valid { value } else { "localhost".to_owned() }
}

/// `localDnsName(hostname)`.
pub fn local_dns_name(hostname: &str) -> String {
    if hostname.contains('.') { hostname.to_owned() } else { format!("{hostname}.local") }
}

/// `tailscaleLoopbackPort(lanPort)`.
pub const fn tailscale_loopback_port(lan_port: u32) -> u32 {
    if lan_port == 65_535 { 49_221 } else { lan_port + 1 }
}

fn loopback_target(state: &StateDocument) -> String {
    format!("http://127.0.0.1:{}{BASE_PATH}", tailscale_loopback_port(state.lan_port))
}

fn is_live_paired(state: &StateDocument) -> usize {
    state.devices.iter().filter(|device| device.device_type.is_paired() && device.revoked_at.is_none()).count()
}

fn serves_lan(mode: ConnectionMode) -> bool {
    matches!(mode, ConnectionMode::Lan | ConnectionMode::Both)
}

fn serves_tailscale(mode: ConnectionMode) -> bool {
    matches!(mode, ConnectionMode::Tailscale | ConnectionMode::Both)
}

fn address_in_use(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::AddrInUse
}

impl RemoteAccessService {
    /// A stopped manager.
    pub fn new(mut options: RemoteAccessOptions) -> Self {
        options.hostname = normalized_hostname(&options.hostname);
        Self {
            inner: Arc::new(Inner {
                options,
                ops: tokio::sync::Mutex::new(None),
                settle: Mutex::new(None),
                pairing: Mutex::new(None),
                active: Arc::new(Mutex::new(None)),
                errors: Mutex::new(Errors::default()),
                setup_in_flight: AtomicBool::new(false),
                extensions: Mutex::new(RouterExtensions::default()),
                pairing_request_settings: Mutex::new(None),
                pairing_requests: Mutex::new(None),
                accept_pairing_requests: Mutex::new(None),
                tailscale_pin_cache: Mutex::new(None),
                lan_interface_addresses: Mutex::new(None),
                listener_generation: AtomicU64::new(0),
                served_generation: AtomicU64::new(0),
            }),
        }
    }

    /// Wires the v0.3 host surfaces into every router this manager builds, including a live
    /// listener restarted after a settings change. Empty extensions keep the v0.1 router.
    pub fn set_router_extensions(&self, extensions: RouterExtensions) {
        *lock(&self.inner.extensions) = extensions;
    }

    /// Replaces the interface read behind `/server` peerRoutes' LAN `addresses` (tests).
    pub fn with_lan_interface_addresses(&self, read: LanInterfaceAddresses) {
        *lock(&self.inner.lan_interface_addresses) = Some(read);
    }

    /// `options.pairingRequestSettings`: serve `/pairing/requests*` from this host. Turning the
    /// setting off cancels open requests and refuses new ones; stopping Remote Access revokes an
    /// approval nobody collected.
    pub fn with_pairing_requests(&self, settings: PairingRequestSettingsPort) {
        *lock(&self.inner.pairing_request_settings) = Some(settings);
    }

    /// Whether this host serves desktop connection requests at all.
    pub fn serves_pairing_requests(&self) -> bool {
        lock(&self.inner.pairing_request_settings).is_some()
    }

    /// `loadPairingRequestSetting()`: the persisted choice, read once.
    async fn load_pairing_request_setting(&self) -> AccessResult<bool> {
        let settings = lock(&self.inner.pairing_request_settings).clone();
        let Some(settings) = settings else {
            return Ok(true);
        };
        if let Some(accept) = *lock(&self.inner.accept_pairing_requests) {
            return Ok(accept);
        }
        let accept = (settings.load)().await.map_err(AccessError::msg)?;
        *lock(&self.inner.accept_pairing_requests) = Some(accept);
        Ok(accept)
    }

    /// `setAcceptPairingRequests(accept)`: persist, cancel open requests when turned off.
    pub async fn set_accept_pairing_requests(&self, accept: bool) -> AccessResult<()> {
        let settings = lock(&self.inner.pairing_request_settings).clone();
        let Some(settings) = settings else {
            return Err(AccessError::msg("Connection requests are not available on this computer."));
        };
        let _live = self.queue().await;
        (settings.save)(accept).await.map_err(AccessError::msg)?;
        self.sync_accept_pairing_requests(accept);
        if let Some(notify) = &settings.notify_changed {
            notify();
        }
        Ok(())
    }

    /// `listPairingRequests()`: promises waiting for a decision, oldest first.
    pub fn list_pairing_requests(&self) -> Vec<PairingRequestPrompt> {
        // Listing closes a request that is due, and the host then lists again: hold no lock.
        let requests = lock(&self.inner.pairing_requests).clone();
        requests.map_or_else(Vec::new, |requests| requests.list())
    }

    /// Cancel every open connection request (the setting was turned off).
    pub fn cancel_open_pairing_requests(&self) {
        // Each closed request calls the host, which lists again on this thread: hold no lock.
        let requests = lock(&self.inner.pairing_requests).clone();
        if let Some(requests) = requests {
            requests.cancel_open();
        }
    }

    /// Synchronously update the in-memory `accept_pairing_requests` cache after the caller has
    /// persisted the setting (desktop host `remote:setAcceptPairingRequests`), cancelling open
    /// requests when turned off.
    pub fn sync_accept_pairing_requests(&self, accept: bool) {
        *lock(&self.inner.accept_pairing_requests) = Some(accept);
        if !accept {
            self.cancel_open_pairing_requests();
        }
    }

    /// `respondPairingRequest(requestId, decision)`: `None` when it no longer exists.
    pub async fn respond_pairing_request(
        &self,
        request_id: &str,
        decision: PairingRequestDecision,
    ) -> AccessResult<Option<PairingRequestDecisionResult>> {
        let requests = lock(&self.inner.pairing_requests).clone();
        let Some(requests) = requests else {
            return Ok(None);
        };
        requests.respond(request_id, decision).await.map_err(AccessError::from)
    }

    fn state(&self) -> &StateRegistry {
        &self.inner.options.state
    }

    /// Takes the operation queue, first applying a Bonjour failure reported since the last step.
    async fn queue(&self) -> tokio::sync::MutexGuard<'_, Option<Live>> {
        let mut live = self.inner.ops.lock().await;
        let failed = lock(&self.inner.errors).bonjour_failed.take();
        if let Some((instance_id, port)) = failed
            && live
                .as_ref()
                .is_some_and(|live| live.active.instance_id == instance_id && live.active.lan_port == u32::from(port))
        {
            lock(&self.inner.errors).last_error = Some(BONJOUR_STOPPED.to_owned());
            self.stop_listeners(&mut live).await;
        }
        live
    }

    /// `initialize()`: starts the listeners when Remote Access was left on. Disabled startup
    /// loads no identity, binds nothing and advertises nothing.
    pub async fn initialize(&self) -> AccessResult<()> {
        let mut live = self.queue().await;
        let state = self.state().initialize().await?;
        if state.enabled {
            self.start_configured(&mut live, state, false).await?;
        }
        Ok(())
    }

    async fn start_configured(
        &self,
        live: &mut Option<Live>,
        state: StateDocument,
        allow_endpoint_relocation: bool,
    ) -> AccessResult<()> {
        self.stop_listeners(live).await;
        {
            let mut errors = lock(&self.inner.errors);
            errors.last_error = None;
            errors.last_error_code = None;
        }
        match self.start_listeners(live, state, allow_endpoint_relocation).await {
            Ok(()) => Ok(()),
            Err(error) => {
                {
                    let mut errors = lock(&self.inner.errors);
                    if error.code().is_some() {
                        errors.last_error_code = Some("remote_port_in_use");
                        errors.last_error = Some(error.to_string());
                    } else if errors.last_error.is_none() {
                        errors.last_error = Some(error.to_string());
                    }
                }
                self.stop_listeners(live).await;
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn start_listeners(
        &self,
        live: &mut Option<Live>,
        state: StateDocument,
        allow_endpoint_relocation: bool,
    ) -> AccessResult<()> {
        let options = &self.inner.options;
        let identity = (options.load_identity)().await.map_err(AccessError::msg)?;
        let api = match &options.workspace_api {
            Some(build) => build(state.instance_id.clone()).await.map_err(AccessError::msg)?,
            None => RemoteApi::default(),
        };
        lock(&self.inner.settle).clone_from(&api.settle);
        let active = Arc::clone(&self.inner.active);
        *lock(&active) = Some((state.connection_mode, state.display_name.clone()));
        let support = crate::devices::HostSupport {
            stream_replay: api.chats.is_some() && api.streams.is_some(),
            skills: api.chats.as_ref().is_some_and(|chats| chats.supports_skills()),
            questions: api.streams.as_ref().is_some_and(|streams| streams.supports_question_prompts()),
            // TS `botCapabilitiesSupported`: the desktop mounts its Bots before it listens.
            bots: lock(&self.inner.extensions).bots.bots.is_some(),
        };
        // Every pairing-window change cancels open connection requests, exactly like the TS
        // `onStatusChanged` callback, and tells Settings the pairing surface moved.
        let pairing_changed = {
            let weak = Arc::downgrade(&self.inner);
            Arc::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                let settings = lock(&inner.pairing_request_settings).clone();
                RemoteAccessService { inner }.cancel_open_pairing_requests();
                if let Some(notify) = settings.and_then(|settings| settings.notify_pairing_changed) {
                    notify();
                }
            }) as Arc<dyn Fn() + Send + Sync>
        };
        let pairing = {
            let active = Arc::clone(&active);
            let fallback = state.display_name.clone();
            let mut hooks = crate::devices::pairing_hooks(
                support,
                Arc::new(move || lock(&active).as_ref().map_or_else(|| fallback.clone(), |(_, name)| name.clone())),
            );
            hooks.on_status_changed = Arc::clone(&pairing_changed);
            // TS: "Desktop pairing earns host-wide run authority only where it is served"
            // (`hostFeed && hostRuns && chats`), as for connection requests.
            let host_capabilities = api.chats.is_some() && {
                let extensions = lock(&self.inner.extensions);
                (extensions.host_feed.is_some() || extensions.host_feed_live.is_some())
                    && extensions.host_runs.is_some()
            };
            hooks.host_capabilities_supported = Arc::new(move || host_capabilities);
            Arc::new(PairingService::new(
                &state.instance_id,
                Arc::clone(&options.state) as _,
                PairingDependencies { now: Arc::clone(&options.now), random: Arc::clone(&options.random) },
                hooks,
            ))
        };
        let pairing_requests = self.build_pairing_requests(&state, &pairing, support, &api).await?;
        // One router per bound pair: stopping a rolled-back candidate cancels its shutdown token,
        // which must not reach the pair that is kept.
        let generation = self.inner.listener_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let extensions = {
            let mut extensions = lock(&self.inner.extensions).clone();
            extensions.pairing_requests.clone_from(&pairing_requests);
            if extensions.peer_routes.is_none() {
                #[derive(Default)]
                struct PeerRouteCache {
                    route_key: Option<String>,
                    tailnet: Option<(String, i64, Option<aiden_json::Value>)>,
                    refreshing: bool,
                }
                let cache = Arc::new(Mutex::new(PeerRouteCache::default()));
                let weak_inner = Arc::downgrade(&self.inner);
                let served_spki = identity.server_spki_sha256.clone();
                let served_ca = identity.ca_certificate_der_base64.clone();
                let served_identity = identity.clone();
                let active_ref = Arc::clone(&active);
                let instance_id_expected = state.instance_id.clone();
                extensions.peer_routes = Some(Arc::new(move || {
                    let cache = Arc::clone(&cache);
                    let weak_inner = weak_inner.clone();
                    let served_spki = served_spki.clone();
                    let served_ca = served_ca.clone();
                    let served_identity = served_identity.clone();
                    let active_ref = Arc::clone(&active_ref);
                    let instance_id_expected = instance_id_expected.clone();
                    Box::pin(async move {
                        let Some(inner) = weak_inner.upgrade() else {
                            return Ok(Vec::new());
                        };
                        let current = inner
                            .options
                            .state
                            .snapshot()
                            .await
                            .map_err(|e| aiden_remote_host::error::HostError::msg(e.to_string()))?;
                        let mut routes: Vec<aiden_json::Value> = Vec::new();
                        if !current.enabled {
                            return Ok(routes);
                        }
                        let key = aiden_json::to_string(&aiden_json::json!([
                            current.connection_mode.as_str(),
                            current.tailscale_ownership.as_ref().map(|o| (&o.path, &o.target)),
                            current.tailscale_pending_outcome.is_some(),
                            lock(&active_ref).is_some(),
                        ]));
                        {
                            let mut c = lock(&cache);
                            c.route_key = Some(key.clone());
                        }
                        // LAN identity is already local. Optional alternate-route discovery must
                        // never hold up an identity read or a healthy peer's wake probe.
                        if serves_lan(current.connection_mode) {
                            let dns = local_dns_name(&inner.options.hostname);
                            if dns.ends_with(".local") {
                                let mut obj = aiden_json::Object::new();
                                obj.insert("endpoint", format!("https://{dns}:{}{BASE_PATH}", current.lan_port).into());
                                obj.insert("serverSpkiSha256", served_spki.clone().into());
                                if !served_ca.is_empty() {
                                    obj.insert("caCertificateDerBase64", served_ca.clone().into());
                                }
                                let read = lock(&inner.lan_interface_addresses).clone();
                                let interfaces = read.map_or_else(system_network_interfaces, |read| read());
                                let addresses =
                                    aiden_remote_host::peer_lan_interfaces::peer_lan_interface_addresses(&interfaces);
                                obj.insert(
                                    "addresses",
                                    aiden_json::Value::Array(addresses.into_iter().map(Into::into).collect()),
                                );
                                routes.push(aiden_json::Value::Object(obj));
                            }
                        }
                        let now = (inner.options.now)();
                        let should_refresh = {
                            let mut c = lock(&cache);
                            let cached = c.tailnet.as_ref().filter(|(k, _, _)| k == &key);
                            if let Some((_, _, Some(route))) = cached {
                                routes.push(route.clone());
                            }
                            let expired = cached.is_none_or(|(_, exp, _)| *exp <= now);
                            if expired
                                && !c.refreshing
                                && current.tailscale_ownership.is_some()
                                && current.tailscale_pending_outcome.is_none()
                                && serves_tailscale(current.connection_mode)
                            {
                                c.refreshing = true;
                                true
                            } else {
                                false
                            }
                        };
                        if should_refresh {
                            let svc = RemoteAccessService { inner: Arc::clone(&inner) };
                            let cache_bg = Arc::clone(&cache);
                            let key_bg = key.clone();
                            let current_bg = current.clone();
                            let id_bg = served_identity.clone();
                            let exp_inst = instance_id_expected.clone();
                            tokio::spawn(async move {
                                let route = match svc
                                    .transport_endpoint(PairingTransport::Tailscale, &current_bg, &id_bg, true)
                                    .await
                                {
                                    Ok((endpoint, pin)) => {
                                        let is_ts = endpoint
                                            .strip_prefix("https://")
                                            .and_then(|r| r.split(['/', ':']).next())
                                            .is_some_and(|h| h.ends_with(".ts.net"));
                                        if is_ts {
                                            Some(aiden_json::json!({
                                                "endpoint": endpoint,
                                                "serverSpkiSha256": pin,
                                            }))
                                        } else {
                                            None
                                        }
                                    }
                                    Err(_) => None,
                                };
                                let mut c = lock(&cache_bg);
                                // TS `routeKey === key && this.tlsIdentity === tlsIdentity && activeState.instanceId === current.instanceId`.
                                let still_valid = c.route_key.as_deref() == Some(key_bg.as_str())
                                    && svc.inner.served_generation.load(Ordering::SeqCst) == generation
                                    && current_bg.instance_id == exp_inst;
                                if still_valid {
                                    let now_done = (svc.inner.options.now)();
                                    c.tailnet = Some((key_bg, now_done + 30_000, route));
                                }
                                c.refreshing = false;
                            });
                        }
                        Ok(routes)
                    })
                }));
            }
            extensions
        };
        *lock(&self.inner.pairing_requests) = pairing_requests;
        let make_router = || {
            let display = Arc::clone(&active);
            let display_fallback = state.display_name.clone();
            let mode = Arc::clone(&active);
            let mode_fallback = state.connection_mode;
            Arc::new(
                Router::new(RouterDeps {
                    instance_id: state.instance_id.clone(),
                    display_name: Arc::new(move || {
                        lock(&display).as_ref().map_or_else(|| display_fallback.clone(), |(_, name)| name.clone())
                    }),
                    app_version: options.app_version.clone(),
                    platform: options.platform.clone(),
                    host_platform: options.host_platform,
                    host_kind: options.host_kind,
                    connection_mode: Arc::new(move || {
                        lock(&mode).as_ref().map_or(mode_fallback, |(mode, _)| *mode).as_str().to_owned()
                    }),
                    devices: Arc::clone(&options.state) as _,
                    pairing: Some(Arc::clone(&pairing)),
                    chats: api.chats.clone(),
                    streams: api.streams.clone(),
                    workspaces: api.workspaces.clone(),
                    models: api.models.clone(),
                    usage: api.usage.clone(),
                    now: Arc::clone(&options.now),
                    random: Arc::clone(&options.random),
                    log: Arc::clone(&options.log),
                    sse: options.sse,
                    shutdown: CancellationToken::new(),
                })
                .with_extensions(extensions.clone()),
            )
        };

        let may_move_fresh =
            !state.lan_port_committed && is_live_paired(&state) == 0 && state.tailscale_ownership.is_none();
        let may_select_alternate = may_move_fresh || allow_endpoint_relocation;
        let mut reserved: Vec<u32> = Vec::new();
        match options.tailscale.status().await {
            Ok(status) => {
                for (target, port) in status.canonical_targets() {
                    if state.tailscale_ownership.as_ref().is_none_or(|owned| owned.target != target) {
                        reserved.push(port);
                    }
                }
            }
            // A missing or unavailable Tailscale CLI must not prevent LAN-only startup.
            Err(_) if allow_endpoint_relocation => return Err(AccessError::RelocationPreflight),
            Err(_) => {}
        }
        let candidates = if may_select_alternate {
            options.port_candidates.as_ref().map_or_else(
                || {
                    aiden_remote_host::lan_ports::port_candidates_for_range(
                        i64::from(state.lan_port),
                        aiden_remote_host::lan_ports::PRODUCTION_LAN_PORT,
                    )
                },
                |candidates| candidates(state.lan_port),
            )
        } else {
            vec![state.lan_port]
        };
        let lan_admit: Admit = {
            let active = Arc::clone(&active);
            Arc::new(move || lock(&active).as_ref().is_some_and(|(mode, _)| serves_lan(*mode)))
        };
        let companion_admit: Admit = {
            let active = Arc::clone(&active);
            Arc::new(move || lock(&active).as_ref().is_some_and(|(mode, _)| serves_tailscale(*mode)))
        };
        let tls = TlsConfigCell::new(Arc::clone(&identity.server_config));
        let mut selected: Option<(u32, RunningServer, RunningServer, [PortRegistration; 2])> = None;
        for candidate in candidates {
            let valid_fresh_pair = (1..65_535).contains(&candidate) && candidate % 2 == 0;
            let valid_committed_legacy = !may_select_alternate && (1..=65_535).contains(&candidate);
            if !valid_fresh_pair && !valid_committed_legacy {
                continue;
            }
            if reserved.contains(&candidate) || reserved.contains(&tailscale_loopback_port(candidate)) {
                continue;
            }
            let Ok(lan_port) = u16::try_from(candidate) else { continue };
            let Ok(companion_port) = u16::try_from(tailscale_loopback_port(candidate)) else { continue };
            let mut lan_options = ListenerOptions::new(lan_port, tls.current());
            lan_options.tls = tls.clone();
            lan_options.bind = options.lan_bind;
            lan_options.port_wait = if may_select_alternate { Duration::ZERO } else { SAVED_PORT_WAIT };
            lan_options.admit = Some(Arc::clone(&lan_admit));
            let mut companion_options = ListenerOptions::new(companion_port, tls.current());
            (companion_options.bind, companion_options.port_wait) = (BindMode::Loopback, lan_options.port_wait);
            companion_options.plaintext = true;
            companion_options.accept_stripped_base_path = true;
            companion_options.admit = Some(Arc::clone(&companion_admit));
            let router = make_router();
            let attempt = async {
                let listener = crate::server::bind(&lan_options).await?;
                let lan = crate::server::serve(Arc::clone(&router), listener, &lan_options)?;
                let lan_registration = register_listening_port(lan_port);
                let mut partial = Some((lan, lan_registration));
                let companion = async {
                    if let Some(hook) = &options.after_listener_bound {
                        hook(Transport::Lan, lan_port).await;
                    }
                    let listener = crate::server::bind(&companion_options).await?;
                    let companion = crate::server::serve(Arc::clone(&router), listener, &companion_options)?;
                    let registration = register_listening_port(companion_port);
                    if let Some(hook) = &options.after_listener_bound {
                        hook(Transport::Tailscale, companion_port).await;
                    }
                    Ok::<_, std::io::Error>((companion, registration))
                }
                .await;
                match companion {
                    Ok((companion, companion_registration)) => match partial.take() {
                        Some((lan, lan_registration)) => {
                            Ok((lan, companion, [lan_registration, companion_registration]))
                        }
                        None => Err(std::io::Error::other("the LAN listener was not held")),
                    },
                    Err(error) => {
                        // Roll back the partial LAN listener, closing its open connections.
                        if let Some((lan, registration)) = partial.take() {
                            lan.stop(Duration::ZERO).await;
                            drop(registration);
                        }
                        Err(error)
                    }
                }
            };
            match attempt.await {
                Ok((lan, companion, registrations)) => {
                    selected = Some((candidate, lan, companion, registrations));
                    break;
                }
                Err(error) if address_in_use(&error) && may_select_alternate => {}
                Err(error) if address_in_use(&error) => {
                    return Err(AccessError::PortInUse { lan_port: state.lan_port });
                }
                Err(error) => return Err(AccessError::msg(error.to_string())),
            }
        }
        let Some((port, lan, companion, registrations)) = selected else {
            return Err(AccessError::PortInUse { lan_port: state.lan_port });
        };
        if (!state.lan_port_committed || state.lan_port != port)
            && let Err(error) = self.state().commit_lan_port(i64::from(port)).await
        {
            lan.stop(Duration::ZERO).await;
            companion.stop(Duration::ZERO).await;
            return Err(error.into());
        }
        let mut committed = state;
        committed.lan_port = port;
        committed.lan_port_committed = true;
        let advertise = serves_lan(committed.connection_mode);
        let bonjour = BonjourInput {
            instance_id: committed.instance_id.clone(),
            display_name: committed.display_name.clone(),
            port: u16::try_from(port).unwrap_or_default(),
            hostname: self.hostname_hint(),
        };
        *lock(&self.inner.pairing) = Some(pairing);
        self.inner.served_generation.store(generation, Ordering::SeqCst);
        *live = Some(Live { lan, companion, identity, active: committed, _ports: registrations });
        if advertise {
            self.publish_bonjour(bonjour).await?;
        }
        Ok(())
    }

    fn hostname_hint(&self) -> Option<String> {
        crate::bonjour::discovery_hostname_hint(&self.inner.options.hostname)
    }

    /// `new AidenRemotePairingRequestService({...})`: the live connection-request service for
    /// this listener pair, with the persisted setting loaded before the first request can arrive.
    async fn build_pairing_requests(
        &self,
        state: &StateDocument,
        pairing: &Arc<PairingService>,
        support: crate::devices::HostSupport,
        api: &RemoteApi,
    ) -> AccessResult<Option<Arc<PairingRequestService>>> {
        let Some(settings) = lock(&self.inner.pairing_request_settings).clone() else {
            return Ok(None);
        };
        self.load_pairing_request_setting().await?;
        let devices: Arc<dyn PairingDevices> = Arc::new(RequestDevices {
            registry: Arc::clone(&self.inner.options.state),
            revoke: Arc::clone(&settings.revoke_device),
        });
        let weak_accepting = Arc::downgrade(&self.inner);
        let weak_transport = Arc::downgrade(&self.inner);
        let pair = Arc::clone(pairing);
        let display = Arc::clone(&self.inner.active);
        let fallback_name = state.display_name.clone();
        let changed = settings.notify_changed.clone();
        // TS `hostCapabilitiesSupported`: `hostFeed && hostRuns && chats` (either host-feed seam).
        let host_capabilities = api.chats.is_some() && {
            let extensions = lock(&self.inner.extensions);
            (extensions.host_feed.is_some() || extensions.host_feed_live.is_some()) && extensions.host_runs.is_some()
        };
        let progress = support;
        Ok(Some(Arc::new(PairingRequestService::new(PairingRequestDependencies {
            instance_id: state.instance_id.clone(),
            devices,
            accepting: Arc::new(move || {
                weak_accepting.upgrade().is_some_and(|inner| lock(&inner.accept_pairing_requests).unwrap_or(true))
            }),
            admission: Arc::new(move || {
                pair.admission_window().map(|(id, expires_at)| PairingAdmissionWindow { id, expires_at })
            }),
            resolve_transport: Arc::new(move |transport| {
                let service = weak_transport.upgrade().map(|inner| RemoteAccessService { inner });
                Box::pin(async move {
                    let Some(service) = service else {
                        return Err("Aiden Remote is unavailable.".to_owned());
                    };
                    let (endpoint, pin, ca) = service
                        .pairing_request_identity(match transport {
                            RequestTransport::Lan => PairingTransport::Lan,
                            RequestTransport::Tailscale => PairingTransport::Tailscale,
                        })
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok(PairingRequestTransportIdentity {
                        endpoint,
                        server_spki_sha256: pin,
                        trust: ca.map_or(PairingRequestTrust::System, |ca_certificate_der_base64| {
                            PairingRequestTrust::PrivateCa { ca_certificate_der_base64 }
                        }),
                    })
                })
            }),
            display_name: Arc::new(move || {
                lock(&display).as_ref().map_or_else(|| fallback_name.clone(), |(_, name)| name.clone())
            }),
            bot_capabilities_supported: Arc::new(move || support.bots),
            host_capabilities_supported: Arc::new(move || host_capabilities),
            progress_capability_supported: Some(Arc::new(move |capability| progress.offers(capability))),
            on_changed: changed,
            now: Arc::clone(&self.inner.options.now),
            random: Arc::clone(&self.inner.options.random),
            schedule: None,
            poll_timeout_ms: None,
        }))))
    }

    async fn publish_bonjour(&self, input: BonjourInput) -> AccessResult<()> {
        let weak = Arc::downgrade(&self.inner);
        let failed = (input.instance_id.clone(), input.port);
        let on_failure: BonjourFailure = Arc::new(move |_detail: String| {
            // The private detail stays out of the status; the next serialized step stops the
            // transport (TS queues the stop on `operationTail`).
            if let Some(inner) = weak.upgrade() {
                lock(&inner.errors).bonjour_failed = Some(failed.clone());
                let service = RemoteAccessService { inner };
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        drop(service.queue().await);
                    });
                }
            }
        });
        match self.inner.options.bonjour.start(input, on_failure).await {
            Ok(()) => Ok(()),
            Err(error) => {
                lock(&self.inner.errors).last_error = Some(BONJOUR_START_FAILED.to_owned());
                Err(AccessError::msg(error))
            }
        }
    }

    async fn stop_listeners(&self, live: &mut Option<Live>) {
        let requests = lock(&self.inner.pairing_requests).take();
        if let Some(pairing) = lock(&self.inner.pairing).take() {
            // Cancels open connection requests through the pairing-changed hook.
            pairing.close(None);
        }
        *lock(&self.inner.tailscale_pin_cache) = None;
        self.inner.options.bonjour.stop();
        *lock(&self.inner.active) = None;
        self.inner.served_generation.store(0, Ordering::SeqCst);
        if let Some(running) = live.take() {
            running.lan.stop(Duration::ZERO).await;
            running.companion.stop(Duration::ZERO).await;
        }
        let settle = lock(&self.inner.settle).take();
        if let Some(settle) = settle {
            settle().await;
        }
        // Undelivered approvals are revoked: nobody can collect them any more.
        if let Some(requests) = requests {
            requests.close().await;
            if let Some(settings) = lock(&self.inner.pairing_request_settings).as_ref()
                && let Some(notify) = &settings.notify_changed
            {
                notify();
            }
        }
    }

    /// `stopAndSettle()`: releases both listeners and settles the API.
    pub async fn stop_and_settle(&self) {
        let mut live = self.queue().await;
        self.stop_listeners(&mut live).await;
    }

    /// `keepsApplicationAlive()`.
    pub fn keeps_application_alive(&self) -> bool {
        lock(&self.inner.active).is_some()
    }

    /// `setEnabled(enabled)`.
    pub async fn set_enabled(&self, enabled: bool) -> AccessResult<()> {
        let mut live = self.queue().await;
        self.set_enabled_internal(&mut live, enabled).await
    }

    async fn set_enabled_internal(&self, live: &mut Option<Live>, enabled: bool) -> AccessResult<()> {
        let mut current = self.state().snapshot().await?;
        if enabled {
            if !current.enabled || live.is_none() {
                current.enabled = true;
                self.start_configured(live, current, false).await?;
                if let Err(error) = self.state().set_enabled(true).await {
                    self.stop_listeners(live).await;
                    return Err(error.into());
                }
            }
            return Ok(());
        }
        let disconnect = match &current.tailscale_ownership {
            Some(_) => self.disconnect_tailscale_internal(&current).await.err(),
            None => None,
        };
        self.stop_listeners(live).await;
        self.state().set_enabled(false).await?;
        {
            let mut errors = lock(&self.inner.errors);
            errors.last_error = None;
            errors.last_error_code = None;
            errors.tailscale_permission_denied = false;
        }
        disconnect.map_or(Ok(()), Err)
    }

    /// `moveToAvailablePort()`: the explicit recovery for an endpoint another profile holds.
    pub async fn move_to_available_port(&self) -> AccessResult<()> {
        let mut live = self.queue().await;
        let mut current = self.state().snapshot().await?;
        if current.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("Verify the pending Tailscale route update before moving this endpoint."));
        }
        if current.tailscale_ownership.is_some() {
            return Err(AccessError::msg(
                "Disconnect this profile's Tailscale Serve route before moving its endpoint.",
            ));
        }
        if lock(&self.inner.errors).last_error_code != Some("remote_port_in_use") {
            return Err(AccessError::msg("Aiden Remote does not currently need a different port."));
        }
        let was_enabled = current.enabled;
        current.enabled = true;
        self.start_configured(&mut live, current, true).await?;
        if !was_enabled && let Err(error) = self.state().set_enabled(true).await {
            self.stop_listeners(&mut live).await;
            return Err(error.into());
        }
        Ok(())
    }

    /// `setConnectionMode(mode)`.
    pub async fn set_connection_mode(&self, mode: ConnectionMode) -> AccessResult<()> {
        let mut live = self.queue().await;
        self.set_connection_mode_internal(&mut live, mode).await
    }

    async fn set_connection_mode_internal(&self, live: &mut Option<Live>, mode: ConnectionMode) -> AccessResult<()> {
        let current = self.state().snapshot().await?;
        if current.tailscale_ownership.is_some() && mode == ConnectionMode::Lan {
            self.disconnect_tailscale_internal(&current).await?;
        }
        self.state().set_connection_mode(mode).await?;
        if mode == ConnectionMode::Lan {
            lock(&self.inner.errors).tailscale_permission_denied = false;
        }
        if !current.enabled {
            return Ok(());
        }
        let Some(running) = live.as_mut() else {
            let mut next = current;
            next.connection_mode = mode;
            return self.start_configured(live, next, false).await;
        };
        let previously = serves_lan(current.connection_mode);
        let advertise = serves_lan(mode);
        running.active.connection_mode = mode;
        if let Some((active_mode, _)) = lock(&self.inner.active).as_mut() {
            *active_mode = mode;
        }
        // Sockets accepted by a transport that is now inactive are closed at once (TS
        // `destroyConnections`), so a keep-alive client cannot outlive the mode change.
        if mode == ConnectionMode::Tailscale {
            running.lan.disconnect_connections();
        }
        if mode == ConnectionMode::Lan {
            running.companion.disconnect_connections();
        }
        if previously && !advertise {
            self.inner.options.bonjour.stop();
        } else if !previously && advertise {
            let input = BonjourInput {
                instance_id: running.active.instance_id.clone(),
                display_name: running.active.display_name.clone(),
                port: u16::try_from(running.active.lan_port).unwrap_or_default(),
                hostname: self.hostname_hint(),
            };
            if let Err(error) = self.publish_bonjour(input).await {
                self.stop_listeners(live).await;
                return Err(error);
            }
        }
        Ok(())
    }

    /// `setDisplayName(name)`: renames the computer for the authenticated projection and
    /// Bonjour without rotating its identity.
    pub async fn set_display_name(&self, display_name: &str) -> AccessResult<()> {
        let mut live = self.queue().await;
        self.state().set_display_name(display_name).await?;
        let state = self.state().snapshot().await?;
        if let Some((_, name)) = lock(&self.inner.active).as_mut() {
            name.clone_from(&state.display_name);
        }
        if let Some(running) = live.as_mut() {
            running.active.display_name.clone_from(&state.display_name);
            if serves_lan(state.connection_mode) {
                let input = BonjourInput {
                    instance_id: state.instance_id.clone(),
                    display_name: state.display_name.clone(),
                    port: u16::try_from(state.lan_port).unwrap_or_default(),
                    hostname: self.hostname_hint(),
                };
                if let Err(error) = self.publish_bonjour(input).await {
                    self.stop_listeners(&mut live).await;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// `connectTailscale()`: an operator denial becomes a settings latch, not a failure.
    pub async fn connect_tailscale(&self) -> AccessResult<()> {
        let live = self.queue().await;
        match self.connect_tailscale_internal(&live).await {
            Err(AccessError::Failed(message)) if message == "tailscale_permission_denied" => Ok(()),
            other => other,
        }
    }

    async fn connect_tailscale_internal(&self, live: &Option<Live>) -> AccessResult<()> {
        let state = self.state().snapshot().await?;
        if state.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("tailscale_reconciliation_required"));
        }
        if !state.enabled || !serves_tailscale(state.connection_mode) {
            return Err(AccessError::msg("Enable Aiden Remote with Tailscale access before connecting Serve."));
        }
        if live.is_none() {
            return Err(AccessError::msg("Aiden Remote loopback service is not running."));
        }
        let target = loopback_target(&state);
        let mut ownership = state.tailscale_ownership.clone();
        if let Some(owned) = ownership.clone()
            && owned.target != target
        {
            // A pre-acceptance origin-only route: remove only that exact owned route first.
            self.inner.options.tailscale.disconnect(owned.target.clone(), owned).await.map_err(AccessError::msg)?;
            self.state().commit_tailscale_outcome(None).await?;
            ownership = None;
        }
        match self.inner.options.tailscale.connect(target, ownership).await {
            Ok(owned) => {
                self.state().commit_tailscale_outcome(Some(owned)).await?;
                lock(&self.inner.errors).tailscale_permission_denied = false;
                Ok(())
            }
            Err(error) => {
                if error == "tailscale_permission_denied" {
                    lock(&self.inner.errors).tailscale_permission_denied = true;
                }
                Err(AccessError::msg(error))
            }
        }
    }

    async fn disconnect_tailscale_internal(&self, state: &StateDocument) -> AccessResult<()> {
        if state.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("tailscale_reconciliation_required"));
        }
        let Some(owned) = state.tailscale_ownership.clone() else { return Ok(()) };
        self.inner.options.tailscale.disconnect(owned.target.clone(), owned).await.map_err(AccessError::msg)?;
        self.state().commit_tailscale_outcome(None).await?;
        Ok(())
    }

    /// `reviewTailscaleTakeover()`: another Aiden profile's route, reviewed by the main process
    /// only. The review persists nothing; a confirmed takeover records the new ownership.
    pub async fn review_tailscale_takeover(&self) -> AccessResult<TailscaleTakeoverReview> {
        let live = self.queue().await;
        let state = self.state().snapshot().await?;
        if state.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("tailscale_reconciliation_required"));
        }
        if !state.enabled || !serves_tailscale(state.connection_mode) || live.is_none() {
            return Err(AccessError::msg("tailscale_takeover_unavailable"));
        }
        let Some(review) =
            self.inner.options.tailscale.review_takeover(loopback_target(&state), state.tailscale_ownership.clone())
        else {
            return Err(AccessError::msg("tailscale_takeover_unavailable"));
        };
        review.await.map_err(AccessError::msg)
    }

    /// `takeOverTailscale(token)`: the confirmed takeover records the ownership record.
    pub async fn take_over_tailscale(&self, token: &str) -> AccessResult<()> {
        let live = self.queue().await;
        let state = self.state().snapshot().await?;
        if state.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("tailscale_reconciliation_required"));
        }
        if !state.enabled || !serves_tailscale(state.connection_mode) || live.is_none() {
            return Err(AccessError::msg("tailscale_takeover_unavailable"));
        }
        let registry = Arc::clone(&self.inner.options.state);
        let persist: PersistOwnership = Arc::new(move |ownership| {
            let registry = Arc::clone(&registry);
            Box::pin(async move {
                registry.commit_tailscale_outcome(Some(ownership)).await.map_err(|error| error.to_string())
            })
        });
        let Some(taken) = self.inner.options.tailscale.take_over(loopback_target(&state), token.to_owned(), persist)
        else {
            return Err(AccessError::msg("tailscale_takeover_unavailable"));
        };
        taken.await.map_err(AccessError::msg)?;
        Ok(())
    }

    /// `reconcileTailscale()`: resolve a durable unknown outcome through the controller.
    pub async fn reconcile_tailscale(&self) -> AccessResult<()> {
        let live = self.queue().await;
        let state = self.state().snapshot().await?;
        if state.tailscale_pending_outcome.is_none() || !state.enabled || live.is_none() {
            return Err(AccessError::msg("tailscale_reconciliation_unavailable"));
        }
        let Some(reconcile) = self.inner.options.tailscale.reconcile_pending_outcome() else {
            return Err(AccessError::msg("tailscale_reconciliation_unavailable"));
        };
        reconcile.await.map(|_| ()).map_err(AccessError::msg)
    }

    /// `pairingRequestTransportIdentity(transport)`: the address and TLS identity a computer that
    /// connects over `transport` reached, for a connection request's match code and sealed grant.
    /// LAN requests trust Aiden's private CA; Tailscale requests trust the system roots.
    pub async fn pairing_request_identity(
        &self,
        transport: PairingTransport,
    ) -> AccessResult<(String, String, Option<String>)> {
        let state = self.state().snapshot().await?;
        let identity = {
            let live = self.queue().await;
            live.as_ref().map(|running| running.identity.clone())
        };
        let Some(identity) = identity else {
            return Err(AccessError::msg("Aiden Remote is enabled, but its local service is not running."));
        };
        let (endpoint, pin) = self.transport_endpoint(transport, &state, &identity, true).await?;
        let trust = (transport == PairingTransport::Lan).then(|| identity.ca_certificate_der_base64.clone());
        Ok((endpoint, pin, trust))
    }

    /// `pairingAdmissionWindow()`: the live Add-device window a connection request may join.
    pub fn pairing_admission_window(&self) -> Option<(String, i64)> {
        lock(&self.inner.pairing).as_ref().and_then(|pairing| pairing.admission_window())
    }

    /// `disconnectTailscale()`.
    pub async fn disconnect_tailscale(&self) -> AccessResult<()> {
        let _live = self.queue().await;
        let state = self.state().snapshot().await?;
        self.disconnect_tailscale_internal(&state).await
    }

    /// `beginPairing(transport)`.
    pub async fn begin_pairing(&self, transport: PairingTransport) -> AccessResult<AccessPairing> {
        let live = self.queue().await;
        self.begin_pairing_internal(&live, transport).await
    }

    async fn begin_pairing_internal(
        &self,
        live: &Option<Live>,
        transport: PairingTransport,
    ) -> AccessResult<AccessPairing> {
        let state = self.state().snapshot().await?;
        if !state.enabled {
            return Err(AccessError::msg("Enable Aiden Remote before pairing a device."));
        }
        let pairing = lock(&self.inner.pairing).clone();
        let (Some(pairing), Some(running)) = (pairing, live.as_ref()) else {
            return Err(AccessError::msg(
                "Aiden Remote is enabled, but its local service is not running. Check Connection settings before pairing.",
            ));
        };
        let (endpoint, pin) = self.transport_endpoint(transport, &state, &running.identity, false).await?;
        let opened = pairing.begin(&endpoint, &pin, transport)?;
        let qr_payload = match pairing_qr_payload(&opened.bootstrap, transport, &running.identity) {
            Ok(payload) => payload,
            Err(error) => {
                pairing.close(Some(&opened.session_id));
                return Err(error);
            }
        };
        if let Err(error) = pairing.seal_manual_payload(&opened.session_id, &qr_payload) {
            pairing.close(Some(&opened.session_id));
            return Err(error.into());
        }
        Ok(AccessPairing { pairing: opened, qr_payload })
    }

    async fn transport_endpoint(
        &self,
        transport: PairingTransport,
        state: &StateDocument,
        identity: &ServedIdentity,
        cached_tailscale_pin: bool,
    ) -> AccessResult<(String, String)> {
        if transport == PairingTransport::Lan {
            if !serves_lan(state.connection_mode) {
                return Err(AccessError::msg("Local-network access is not enabled."));
            }
            return Ok((
                format!("https://{}:{}{BASE_PATH}", local_dns_name(&self.inner.options.hostname), state.lan_port),
                identity.server_spki_sha256.clone(),
            ));
        }
        if state.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("Verify the previous Tailscale route update before pairing."));
        }
        let Some(owned) = state.tailscale_ownership.clone().filter(|_| serves_tailscale(state.connection_mode)) else {
            return Err(AccessError::msg("Connect the Aiden Tailscale Serve route before pairing."));
        };
        let tailscale = &self.inner.options.tailscale;
        let target = loopback_target(state);
        let inspection = match tailscale.inspect_route(target.clone(), Some(owned.clone())) {
            Some(inspect) => Some(inspect.await.map_err(AccessError::msg)?),
            None => None,
        };
        let status = match &inspection {
            Some(inspection) => inspection.connection_status.clone(),
            None => tailscale.status().await.map_err(AccessError::msg)?,
        };
        let connected = match &inspection {
            Some(inspection) => inspection.assessment.state == "owned" && inspection.assessment.error_code.is_none(),
            None => match tailscale.assess_route(target.clone(), Some(owned.clone())) {
                Some(assess) => {
                    let assessment = assess.await.map_err(AccessError::msg)?;
                    assessment.state == "owned" && assessment.error_code.is_none()
                }
                // Without an assessment, the exact owned route is the plan's no-op.
                None => match (&status.serve_status, status.https_available) {
                    (Some(serve), Some(https)) => crate::tailscale::route::plan_aiden_tailscale_connect(
                        serve,
                        &target,
                        state.tailscale_ownership.as_ref(),
                        https,
                    )
                    .is_ok_and(|plan| plan.action == crate::tailscale::route::RoutePlanAction::Noop),
                    _ => false,
                },
            },
        };
        if !connected {
            return Err(AccessError::msg("The Tailscale route is not privately connected to this Aiden profile."));
        }
        let Some(dns_name) = status.dns_name else {
            return Err(AccessError::msg("Tailscale does not report a stable DNS name."));
        };
        let Some(resolve) = &self.inner.options.resolve_endpoint_pin else {
            return Err(AccessError::msg("tailscale_tls_unavailable"));
        };
        let cached = lock(&self.inner.tailscale_pin_cache).clone();
        if cached_tailscale_pin
            && let Some((cached_name, pin, expires_at)) = cached
            && cached_name == dns_name
            && (self.inner.options.now)() < expires_at
        {
            return Ok((format!("https://{dns_name}{BASE_PATH}"), pin));
        }
        let now = (self.inner.options.now)();
        let pin = resolve(dns_name.clone(), 443)
            .await
            .map_err(|message| classify_tls_endpoint_failure(ProbeFailure::raw("", message)))?;
        *lock(&self.inner.tailscale_pin_cache) = Some((dns_name.clone(), pin.clone(), now + TAILSCALE_PIN_CACHE_MS));
        Ok((format!("https://{dns_name}{BASE_PATH}"), pin))
    }

    /// `setupPairing(transport, expected, isCurrent)`: guided setup enables access and opens one
    /// expiring pairing window in one operation, rolling back only what it introduced.
    #[allow(clippy::too_many_lines)]
    pub async fn setup_pairing(
        &self,
        transport: PairingTransport,
        expected: &SetupReview,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> AccessResult<AccessPairing> {
        if self.inner.setup_in_flight.swap(true, Ordering::SeqCst) {
            return Err(AccessError::msg("Phone setup is already in progress."));
        }
        struct Release<'a>(&'a AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _release = Release(&self.inner.setup_in_flight);
        let mut live = self.queue().await;
        let current = self.state().snapshot().await?;
        let check_owner = || {
            if is_current.as_ref().is_some_and(|current| !current()) {
                Err(AccessError::msg("Phone setup was cancelled. Return to Settings to try again."))
            } else {
                Ok(())
            }
        };
        check_owner()?;
        if current.instance_id != expected.instance_id
            || current.enabled != expected.enabled
            || current.connection_mode != expected.connection_mode
        {
            return Err(AccessError::msg("Phone access changed. Review the setup again before continuing."));
        }
        if current.tailscale_pending_outcome.is_some() {
            return Err(AccessError::msg("tailscale_reconciliation_required"));
        }
        let mode = match (current.connection_mode, transport) {
            (ConnectionMode::Both, _) => ConnectionMode::Both,
            (_, PairingTransport::Lan) => ConnectionMode::Lan,
            (_, PairingTransport::Tailscale) => ConnectionMode::Tailscale,
        };
        // Changing a saved transport can strand existing devices.
        if mode != current.connection_mode && (is_live_paired(&current) > 0 || current.tailscale_ownership.is_some()) {
            return Err(AccessError::msg(
                "This computer already has a saved connection. Use its current method, or review Connection settings before changing it.",
            ));
        }
        if self
            .pairing_status()
            .is_some_and(|status| matches!(status.state, PairingState::AwaitingScan | PairingState::Finishing))
        {
            return Err(AccessError::msg(
                "A phone connection is already open. Finish or close it before adding another device.",
            ));
        }
        if transport == PairingTransport::Tailscale {
            let tailscale = &self.inner.options.tailscale;
            let inspection =
                match tailscale.inspect_route(loopback_target(&current), current.tailscale_ownership.clone()) {
                    Some(inspect) => Some(inspect.await.map_err(AccessError::msg)?),
                    None => None,
                };
            let connection = match &inspection {
                Some(inspection) => inspection.connection_status.clone(),
                None => tailscale.status().await.map_err(AccessError::msg)?,
            };
            check_owner()?;
            if !connection.installed {
                return Err(AccessError::msg("tailscale_not_installed"));
            }
            if let Some(code) = connection.error_code {
                return Err(AccessError::msg(format!("tailscale_{code}")));
            }
            if connection.dns_name.is_none() {
                return Err(AccessError::msg("tailscale_not_connected"));
            }
            if connection.https_available != Some(true) {
                return Err(AccessError::msg("tailscale_https_unavailable"));
            }
            if inspection
                .is_some_and(|inspection| !["available", "owned"].contains(&inspection.assessment.state.as_str()))
            {
                return Err(AccessError::msg(
                    "This phone connection is already in use or needs review. Open Connection settings to resolve it; nothing was replaced.",
                ));
            }
        }
        let mut opened: Option<String> = None;
        let attempt: AccessResult<AccessPairing> = async {
            if mode != current.connection_mode {
                self.set_connection_mode_internal(&mut live, mode).await?;
            }
            check_owner()?;
            self.set_enabled_internal(&mut live, true).await?;
            check_owner()?;
            if transport == PairingTransport::Tailscale {
                self.connect_tailscale_internal(&live).await?;
            }
            check_owner()?;
            let pairing = self.begin_pairing_internal(&live, transport).await?;
            opened = Some(pairing.pairing.session_id.clone());
            check_owner()?;
            Ok(pairing)
        }
        .await;
        let error = match attempt {
            Ok(pairing) => return Ok(pairing),
            Err(error) => error,
        };
        if let Some(session) = &opened
            && let Some(pairing) = lock(&self.inner.pairing).clone()
        {
            pairing.close(Some(session));
        }
        let after = self.state().snapshot().await?;
        // Keep uncertain external results for explicit reconciliation; roll back only the
        // access this attempt introduced.
        if after.tailscale_pending_outcome.is_none() {
            let mut route_cleanup_failed = false;
            let mut local_cleanup_failed = false;
            if current.tailscale_ownership.is_none()
                && after.tailscale_ownership.is_some()
                && self.disconnect_tailscale_internal(&after).await.is_err()
            {
                route_cleanup_failed = true;
            }
            if !current.enabled {
                self.stop_listeners(&mut live).await;
                local_cleanup_failed |= self.state().set_enabled(false).await.is_err();
                if mode != current.connection_mode {
                    local_cleanup_failed |= self.state().set_connection_mode(current.connection_mode).await.is_err();
                }
            } else if mode != current.connection_mode {
                local_cleanup_failed |=
                    self.set_connection_mode_internal(&mut live, current.connection_mode).await.is_err();
            }
            if local_cleanup_failed {
                return Err(AccessError::msg(
                    "Phone setup did not finish and cleanup could not be confirmed. Check Connection settings before trying again.",
                ));
            }
            if route_cleanup_failed {
                return Err(AccessError::msg(if current.enabled {
                    "Phone setup did not finish, and the new Tailscale route could not be removed. Existing local access stayed on; check Connection settings before trying again."
                } else {
                    "Phone setup did not finish. Local access was turned off, but the new Tailscale route could not be removed. Check Connection settings before trying again."
                }));
            }
        }
        Err(error)
    }

    /// `closePairing(sessionId)`.
    pub async fn close_pairing(&self, session_id: &str) -> bool {
        let _live = self.queue().await;
        lock(&self.inner.pairing).clone().is_some_and(|pairing| pairing.close(Some(session_id)))
    }

    /// `pairingStatus()`.
    pub fn pairing_status(&self) -> Option<PairingStatus> {
        lock(&self.inner.pairing).as_ref().and_then(|pairing| pairing.status())
    }

    /// `status()`.
    pub async fn status(&self) -> AccessResult<AccessStatus> {
        let live = self.queue().await;
        let running = live.is_some();
        drop(live);
        let state = self.state().snapshot().await?;
        let tailscale = &self.inner.options.tailscale;
        let target = loopback_target(&state);
        let should_assess = state.tailscale_pending_outcome.is_none() && serves_tailscale(state.connection_mode);
        let inspection = if should_assess {
            match tailscale.inspect_route(target.clone(), state.tailscale_ownership.clone()) {
                Some(inspect) => Some(inspect.await.map_err(AccessError::msg)?),
                None => None,
            }
        } else {
            None
        };
        let connection = match &inspection {
            Some(inspection) => inspection.connection_status.clone(),
            None if state.connection_mode != ConnectionMode::Lan || state.tailscale_ownership.is_some() => {
                tailscale.status().await.map_err(AccessError::msg)?
            }
            None => TailscaleStatus::default(),
        };
        let mut connected = false;
        let mut route_state = "unavailable".to_owned();
        let mut error_code = connection.error_code.clone();
        if state.tailscale_pending_outcome.is_some() {
            route_state = "reconciliation_required".to_owned();
        } else {
            let assessment = match inspection.map(|inspection| inspection.assessment) {
                Some(assessment) => Some(assessment),
                None if should_assess => {
                    match tailscale.assess_route(target.clone(), state.tailscale_ownership.clone()) {
                        Some(assess) => Some(assess.await.map_err(AccessError::msg)?),
                        None => None,
                    }
                }
                None => None,
            };
            if let Some(assessment) = assessment {
                connected = assessment.state == "owned" && assessment.error_code.is_none();
                route_state = assessment.state;
                error_code = assessment.error_code;
            } else if let Some(owned) = &state.tailscale_ownership
                && let Some(serve) = &connection.serve_status
            {
                // No assessment surface: the exact owned route is the plan's no-op, which also
                // requires the HTTPS 443 listener (TS `planAidenTailscaleConnect`).
                connected = crate::tailscale::route::plan_aiden_tailscale_connect(
                    serve,
                    &target,
                    Some(owned),
                    connection.https_available == Some(true),
                )
                .is_ok_and(|plan| plan.action == crate::tailscale::route::RoutePlanAction::Noop);
                route_state = if connected { "owned" } else { "unavailable" }.to_owned();
            } else if let Some(owned) = &state.tailscale_ownership
                && !connection.serve_targets.is_empty()
            {
                connected =
                    connection.serve_targets.iter().any(|(served, _)| *served == owned.target && *served == target);
                route_state = if connected { "owned" } else { "unavailable" }.to_owned();
            } else if connection.installed {
                route_state = "available".to_owned();
            }
        }
        let accept_pairing_requests =
            if self.serves_pairing_requests() { Some(self.load_pairing_request_setting().await?) } else { None };
        let errors = lock(&self.inner.errors);
        let tailscale_error_code = if errors.tailscale_permission_denied && !connected && error_code.is_none() {
            Some("permission_denied".to_owned())
        } else {
            error_code
        };
        Ok(AccessStatus {
            enabled: state.enabled,
            running,
            connection_mode: state.connection_mode,
            lan_port: state.lan_port,
            lan_endpoint: (running && serves_lan(state.connection_mode)).then(|| {
                format!("https://{}:{}{BASE_PATH}", local_dns_name(&self.inner.options.hostname), state.lan_port)
            }),
            tailscale_endpoint: connection.dns_name.as_ref().map(|dns| format!("https://{dns}{BASE_PATH}")),
            tailscale_route_preview: serves_tailscale(state.connection_mode)
                .then(|| format!("tailscale serve --yes --bg --https=443 --set-path={BASE_PATH} {target}")),
            tailscale_connected: connected,
            tailscale_installed: connection.installed,
            tailscale_route_state: route_state,
            tailscale_error_code,
            paired_device_count: is_live_paired(&state),
            approved_root_count: state
                .approved_roots
                .iter()
                .filter(|root| root.get("botsOnly").and_then(Value::as_bool) != Some(true))
                .count(),
            error_code: errors.last_error_code.map(str::to_owned),
            error: errors.last_error.clone(),
            accept_pairing_requests,
        })
    }
}

/// `pairingQrPayload(bootstrap, transport)`: at most 4,096 bytes.
pub fn pairing_qr_payload(
    bootstrap: &Value,
    transport: PairingTransport,
    identity: &ServedIdentity,
) -> AccessResult<String> {
    let trust = match transport {
        PairingTransport::Lan => aiden_json::json!({
            "mode": "private-ca",
            "caCertificateDerBase64": identity.ca_certificate_der_base64.as_str(),
        }),
        PairingTransport::Tailscale => aiden_json::json!({ "mode": "system" }),
    };
    let payload = aiden_json::json!({ "kind": "aiden-pairing-v1", "bootstrap": bootstrap.clone(), "trust": trust });
    let text = aiden_json::to_string(&payload);
    if text.len() > 4_096 {
        return Err(AccessError::msg("Aiden Remote pairing payload is too large."));
    }
    Ok(text)
}
