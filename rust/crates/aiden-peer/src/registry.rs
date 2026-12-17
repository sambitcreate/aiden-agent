//! Port of `main/services/peer-host-registry.ts`: paired peer-host persistence,
//! pinned trust & route management, pairing flows, grant negotiation, and bounded
//! authenticated request admission.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use async_trait::async_trait;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::bootstrap::{
    PeerBootstrapFactory, PeerBootstrapMode, PeerBootstrapOptions, PeerBootstrapRequest,
    create_peer_bootstrap_transport,
};
use crate::discovery::PeerPairingTarget;
use crate::lan_addresses::{PeerLanAddresses, is_ipv4, is_local_mdns_hostname, system_lookup};
use crate::pairing::{
    PEER_MAX_CAPABILITIES, PairingExpectation, PeerPairing, assert_peer_pairing_expiry, decrypt_peer_pairing,
    peer_display_name, peer_record, peer_strings, peer_text,
};
use crate::pairing_client::{
    PeerPairingOutcomeError, PeerPairingRequestInput, peer_pairing_failure, request_peer_pairing,
};
use crate::routes::{PeerRoute, PeerRouteKind, PeerRouteOrigin, parse_peer_routes, peer_route};
use crate::transport::{
    PeerBinary, PeerIdentityErrorSource, PeerRequest, PeerStreamEnd, PeerTransport, PeerTransportError,
    PeerTransportErrorCode, PeerTrust, validate_peer_trust,
};
use crate::types::{
    LOCAL_HOST_ID, MAX_PEER_HOSTS, PeerConnectionState, PeerHostRouteView, PeerHostView, PeerPairingFailure,
    host_identifier,
};

/// `AIDEN_REMOTE_CHAT_TASKS_FEATURE`.
pub const AIDEN_REMOTE_CHAT_TASKS_FEATURE: &str = "chat-tasks-v1";
/// `AIDEN_REMOTE_CHAT_AGENTS_FEATURE`.
pub const AIDEN_REMOTE_CHAT_AGENTS_FEATURE: &str = "chat-agents-v1";
/// `AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE`.
pub const AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE: &str = "chat-question-prompts-v1";
/// `AIDEN_REMOTE_CHAT_SKILLS_FEATURE`.
pub const AIDEN_REMOTE_CHAT_SKILLS_FEATURE: &str = "chat-skills-v1";
/// `AIDEN_REMOTE_HOST_EVENTS_FEATURE`.
pub const AIDEN_REMOTE_HOST_EVENTS_FEATURE: &str = "host-events-v1";
/// `AIDEN_REMOTE_RUN_STREAMS_FEATURE`.
pub const AIDEN_REMOTE_RUN_STREAMS_FEATURE: &str = "run-streams-v1";
/// `AIDEN_REMOTE_RUN_CONTROL_FEATURE`.
pub const AIDEN_REMOTE_RUN_CONTROL_FEATURE: &str = "run-control-v1";
/// `AIDEN_REMOTE_BOT_ACTIVITY_FEATURE`.
pub const AIDEN_REMOTE_BOT_ACTIVITY_FEATURE: &str = "bot-activity-v1";
/// `AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE`.
pub const AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE: &str = "bot-durable-session-v1";

/// Most `/server.features` tokens accepted from a peer (`PEER_MAX_SERVER_FEATURES`).
pub const PEER_MAX_SERVER_FEATURES: usize = 64;
/// Unary request budget per host (`PEER_UNARY_PER_HOST`).
pub const PEER_UNARY_PER_HOST: usize = 8;
/// Unary request budget across all hosts (`PEER_UNARY_TOTAL`).
pub const PEER_UNARY_TOTAL: usize = 32;
/// Stream budget per host (`PEER_STREAMS_PER_HOST`).
pub const PEER_STREAMS_PER_HOST: usize = 17;
/// Stream budget across all hosts (`PEER_STREAMS_TOTAL`).
pub const PEER_STREAMS_TOTAL: usize = 64;

const REPIN_TIMEOUT_MS: u64 = 10_000;

/// Grants a desktop controller asks for after pairing (`NEGOTIATED_GRANTS`).
pub const NEGOTIATED_GRANTS: &[(&str, Option<&str>, bool)] = &[
    ("tasks:read", Some(AIDEN_REMOTE_CHAT_TASKS_FEATURE), false),
    ("agents:read", Some(AIDEN_REMOTE_CHAT_AGENTS_FEATURE), false),
    ("questions:respond", Some(AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE), false),
    ("skills:invoke", Some(AIDEN_REMOTE_CHAT_SKILLS_FEATURE), false),
    ("host:events", Some(AIDEN_REMOTE_HOST_EVENTS_FEATURE), false),
    ("runs:observe", Some(AIDEN_REMOTE_RUN_STREAMS_FEATURE), false),
    ("runs:control", Some(AIDEN_REMOTE_RUN_CONTROL_FEATURE), false),
    ("bot:activity", Some(AIDEN_REMOTE_BOT_ACTIVITY_FEATURE), false),
    ("bot:handoffs", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:handoff-notes", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:handoff-on-mac", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:images", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:cards", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:access-requests", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("bot:plans", Some(AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE), true),
    ("attachments:raw", None, true),
];

/// Request partition (`PeerRequestPartition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRequestPartition {
    /// Short JSON/binary requests.
    Unary,
    /// Long-lived SSE streams.
    Stream,
}

/// Optional options for [`PeerHostRegistry::pair`], `pair_with_request`, `pair_with_setup_code`.
#[derive(Debug, Clone, Default)]
pub struct PeerPairingOptions {
    /// Re-pair this saved host in place, keeping its local name.
    pub replace_host_id: Option<String>,
}

/// Options for [`PeerHostRegistry::request`].
#[derive(Debug, Clone, Default)]
pub struct PeerRegistryRequestOptions {
    /// Partition (`Unary` by default).
    pub partition: Option<PeerRequestPartition>,
    /// Read bounded binary response instead of JSON.
    pub binary: bool,
    /// Require the host's saved `device_id` to match this value before admitting.
    pub credential_identity: Option<String>,
}

/// Result of a [`PeerHostRegistry::request`] call.
#[derive(Debug, Clone, PartialEq)]
pub enum PeerRegistryResponse {
    /// Parsed JSON payload (`Value::Null` on 204).
    Json(Value),
    /// Bounded binary download.
    Binary(PeerBinary),
    /// Clean SSE stream end.
    StreamEnd(PeerStreamEnd),
}

/// Error returned by [`PeerHostRegistry`] operations.
#[derive(Debug, Clone)]
pub enum PeerRegistryError {
    /// Transport/HTTP/TLS/protocol failure.
    Transport(PeerTransportError),
    /// Typed pairing failure outcome.
    Pairing(PeerPairingOutcomeError),
    /// Validation or lifecycle error message.
    Message(String),
}

impl fmt::Display for PeerRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(err) => write!(f, "{err}"),
            Self::Pairing(err) => write!(f, "{err}"),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PeerRegistryError {}

impl From<PeerTransportError> for PeerRegistryError {
    fn from(value: PeerTransportError) -> Self {
        Self::Transport(value)
    }
}

impl From<PeerPairingOutcomeError> for PeerRegistryError {
    fn from(value: PeerPairingOutcomeError) -> Self {
        Self::Pairing(value)
    }
}

impl From<String> for PeerRegistryError {
    fn from(value: String) -> Self {
        Self::Message(value)
    }
}

impl From<&str> for PeerRegistryError {
    fn from(value: &str) -> Self {
        Self::Message(value.to_owned())
    }
}

/// One persisted paired host record (`StoredPeerHost`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPeerHost {
    /// Peer `instanceId`.
    pub id: String,
    /// Display name (host's name or user-renamed local label).
    pub name: String,
    /// Credential `deviceId` minted by the peer.
    pub device_id: String,
    /// 43-character base64url bearer credential.
    pub credential: String,
    /// Whether this Mac actively connects to the peer.
    pub enabled: bool,
    /// Canonical paired endpoint URL.
    pub endpoint: String,
    /// Pinned leaf SPKI fingerprint (`sha256:...`).
    pub server_spki_sha256: String,
    /// Optional private CA DER base64 for LAN routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_certificate_der_base64: Option<String>,
    /// Granted capability tokens.
    pub capabilities: Vec<String>,
    /// Advertised server feature tokens.
    pub features: Vec<String>,
    /// Optional learned/advertised routes (bounded to 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<PeerRoute>>,
    /// User-suppressed learned route ids (bounded to 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed_routes: Option<Vec<String>>,
}

impl StoredPeerHost {
    /// Extracts the primary [`PeerTrust`] anchor.
    pub fn trust(&self) -> PeerTrust {
        PeerTrust {
            endpoint: self.endpoint.clone(),
            server_spki_sha256: self.server_spki_sha256.clone(),
            ca_certificate_der_base64: self.ca_certificate_der_base64.clone(),
        }
    }
}

/// Relay upstream target (`relayTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRelayTarget {
    /// Active route's pinned trust anchor.
    pub trust: PeerTrust,
    /// Paired bearer credential.
    pub credential: String,
}

/// Setup-code pairing input (`pairWithSetupCode`).
#[derive(Debug, Clone)]
pub struct PeerSetupCodeInput {
    /// Target endpoint (`https://.../api/aiden/v1`).
    pub endpoint: String,
    /// One-time setup code shown on the host.
    pub code: String,
    /// Set for a discovered device: payload must name this installation.
    pub instance_id: Option<String>,
}

/// Persistence adapter (`PeerHostStorage`).
#[async_trait]
pub trait PeerHostStorage: Send + Sync {
    /// Loads saved hosts.
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String>;
    /// Persists the host list. `is_current` returns `false` if the write was superseded.
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String>;
    /// Rejects when `save` cannot persist right now, so pairing fails before any exchange.
    async fn assert_writable(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Authenticated peer client surface (`PeerClient`).
#[async_trait]
pub trait PeerClient: Send + Sync {
    /// Performs a JSON request.
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError>;
    /// Opens an SSE stream, calling `on_frame` for each non-comment frame.
    async fn events(
        &self,
        input: PeerRequest,
        on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError>;
    /// Performs a bounded binary download.
    async fn binary(&self, _input: PeerRequest) -> Result<PeerBinary, PeerTransportError> {
        Err(PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None))
    }
}

#[async_trait]
impl PeerClient for PeerTransport {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        PeerTransport::json(self, input).await
    }

    async fn events(
        &self,
        input: PeerRequest,
        mut on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        PeerTransport::events(self, input, move |frame| on_frame(frame)).await
    }

    async fn binary(&self, input: PeerRequest) -> Result<PeerBinary, PeerTransportError> {
        PeerTransport::binary(self, input).await
    }
}

/// Client factory override (for unit/parity tests).
pub type PeerClientFactory = Arc<dyn Fn(&PeerTrust) -> Arc<dyn PeerClient> + Send + Sync>;

/// Async callback returning this installation's `instanceId`.
pub type LocalInstanceIdFn =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// Platform identifier for pairing exchange (`"mac"` or `"linux"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerPlatform {
    /// macOS desktop.
    Mac,
    /// Linux desktop.
    Linux,
}

impl PeerPlatform {
    /// Wire `deviceType` string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Linux => "linux",
        }
    }
}

/// Options for [`PeerHostRegistry::new`].
pub struct PeerHostRegistryOptions {
    /// Storage backend.
    pub storage: Arc<dyn PeerHostStorage>,
    /// Returns the local installation's `instanceId`.
    pub local_instance_id: LocalInstanceIdFn,
    /// Desktop app version string.
    pub client_version: String,
    /// Friendly name of this computer.
    pub device_name: String,
    /// Platform (`mac` or `linux`).
    pub platform: PeerPlatform,
    /// Wall clock in ms (defaults to system UTC millis).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Optional injected client factory (tests).
    pub client: Option<PeerClientFactory>,
    /// Optional bootstrap client factory (defaults to [`create_peer_bootstrap_transport`]).
    pub bootstrap: Option<PeerBootstrapFactory>,
    /// Optional `.local` LAN address book.
    pub lan_addresses: Option<Arc<PeerLanAddresses>>,
    /// Optional change hook.
    pub changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Optional callback invoked when a Tailscale host's renewed key is saved.
    pub repinned: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Optional analytics hook `(event, method)`.
    pub on_analytics: Option<PeerAnalyticsHook>,
}

/// Analytics callback `(event, method)`.
pub type PeerAnalyticsHook = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// SSE frame callback for [`PeerHostRegistry::request`].
pub type PeerFrameCallback = Box<dyn for<'a> FnMut(&'a str) + Send + 'static>;

/// The IPv4 literal an endpoint names, if it names one.
fn endpoint_ipv4(endpoint: &str) -> Option<String> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    is_ipv4(host).then(|| host.to_owned())
}

/// True for a host's canonical LAN endpoint, a `.local` name.
fn is_local_endpoint(endpoint: &str) -> bool {
    Url::parse(endpoint).ok().and_then(|u| u.host_str().map(is_local_mdns_hostname)).unwrap_or(false)
}

/// Saved private-CA `.local` LAN routes resolve over multicast DNS, where a
/// colliding responder or stale address can fail TLS without proving the
/// paired installation changed (`isRetryablePeerLanTrust`).
pub fn is_retryable_peer_lan_trust(trust: &PeerTrust) -> bool {
    is_local_endpoint(&trust.endpoint) && trust.ca_certificate_der_base64.as_deref().is_some_and(|s| !s.is_empty())
}

fn is_retryable_lan_tls_identity_error(err: &PeerTransportError, trust: &PeerTrust) -> bool {
    err.code == PeerTransportErrorCode::IdentityChanged
        && err.identity_source == Some(PeerIdentityErrorSource::Tls)
        && is_retryable_peer_lan_trust(trust)
}

fn route_host(host: &StoredPeerHost, route: &PeerRoute) -> StoredPeerHost {
    let mut out = host.clone();
    out.endpoint = route.endpoint.clone();
    out.server_spki_sha256 = route.server_spki_sha256.clone();
    out.ca_certificate_der_base64 = route.ca_certificate_der_base64.clone();
    out
}

fn stored_peer_name(value: Option<&Value>) -> Result<String, String> {
    let text = value.and_then(Value::as_str).ok_or_else(|| "Invalid peer text.".to_owned())?;
    if text.is_empty() || text.chars().count() > 80 || text.chars().any(char::is_control) {
        return Err("Invalid peer text.".to_owned());
    }
    Ok(text.to_owned())
}

fn failed(message: &str) -> PeerRegistryError {
    PeerRegistryError::Pairing(PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message: message.to_owned() }))
}

fn same_strings(left: &[String], right: &[String]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut a: Vec<&str> = left.iter().map(String::as_str).collect();
    let mut b: Vec<&str> = right.iter().map(String::as_str).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

fn now_ms_default() -> i64 {
    crate::system_now_ms()
}

fn is_valid_credential(text: &str) -> bool {
    text.len() == 43 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Validates a serialized array of stored peer hosts (`parseStoredPeerHosts`).
pub fn parse_stored_peer_hosts(value: &Value) -> Result<Vec<StoredPeerHost>, String> {
    let Some(items) = value.as_array() else {
        return Err("Invalid paired-host registry.".to_owned());
    };
    if items.len() > MAX_PEER_HOSTS {
        return Err("Invalid paired-host registry.".to_owned());
    }
    let mut ids = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let record = peer_record(item)?;
        let id_str = record.get("id").and_then(Value::as_str).ok_or_else(|| "Invalid host identifier.".to_owned())?;
        let id = host_identifier(id_str)?;
        let enabled =
            record.get("enabled").and_then(Value::as_bool).ok_or_else(|| "Invalid paired-host identity.".to_owned())?;
        if ids.contains(&id) || id == LOCAL_HOST_ID {
            return Err("Invalid paired-host identity.".to_owned());
        }
        ids.insert(id.clone());

        let credential = peer_text(record.get("credential"), 43)?;
        if !is_valid_credential(&credential) {
            return Err("Invalid paired-host credential.".to_owned());
        }
        let trust = validate_peer_trust(&PeerTrust {
            endpoint: peer_text(record.get("endpoint"), 2048)?,
            server_spki_sha256: peer_text(record.get("serverSpkiSha256"), 51)?,
            ca_certificate_der_base64: match record.get("caCertificateDerBase64") {
                None | Some(Value::Null) => None,
                Some(v) => Some(peer_text(Some(v), 8192)?),
            },
        })?;
        let name = stored_peer_name(record.get("name"))?;
        let device_id_str =
            record.get("deviceId").and_then(Value::as_str).ok_or_else(|| "Invalid host identifier.".to_owned())?;
        let device_id = host_identifier(device_id_str)?;
        let capabilities = peer_strings(record.get("capabilities"), PEER_MAX_CAPABILITIES)?;
        let features = peer_strings(record.get("features"), PEER_MAX_SERVER_FEATURES)?;
        let routes = match record.get("routes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_peer_routes(v)?),
        };
        let suppressed_routes = match record.get("suppressedRoutes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(peer_strings(Some(v), 2)?),
        };
        out.push(StoredPeerHost {
            id,
            name,
            device_id,
            credential,
            enabled,
            endpoint: trust.endpoint,
            server_spki_sha256: trust.server_spki_sha256,
            ca_certificate_der_base64: trust.ca_certificate_der_base64,
            capabilities,
            features,
            routes,
            suppressed_routes,
        });
    }
    Ok(out)
}

/// Validates an already-typed `Vec<StoredPeerHost>` through the exact same parser rules.
pub fn validate_stored_peer_hosts(hosts: &[StoredPeerHost]) -> Result<Vec<StoredPeerHost>, String> {
    let val = aiden_json::to_value(hosts).map_err(|_| "Invalid paired-host registry.".to_owned())?;
    parse_stored_peer_hosts(&val)
}

type StateOverrideFn = Arc<dyn Fn(&str) -> Option<PeerConnectionState> + Send + Sync>;
type ChangeListener = (u64, Arc<dyn Fn() + Send + Sync>);
type RepinWaiter = watch::Receiver<Option<Option<StoredPeerHost>>>;

struct RegistryState {
    hosts: Option<Vec<StoredPeerHost>>,
    active: HashMap<String, Vec<(u64, CancellationToken)>>,
    streams: HashMap<String, Vec<(u64, CancellationToken)>>,
    next_token_id: u64,
    negotiated: HashSet<String>,
    listeners: Vec<ChangeListener>,
    next_listener_id: u64,
    state_override: Option<StateOverrideFn>,
    states: HashMap<String, PeerConnectionState>,
    active_routes: HashMap<String, PeerRoute>,
    route_switched_at: HashMap<String, i64>,
    epochs: HashMap<String, u64>,
    verified: HashSet<String>,
    pairings: HashMap<String, CancellationToken>,
    repins: HashMap<String, RepinWaiter>,
}

impl RegistryState {
    fn new() -> Self {
        Self {
            hosts: None,
            active: HashMap::new(),
            streams: HashMap::new(),
            next_token_id: 1,
            negotiated: HashSet::new(),
            listeners: Vec::new(),
            next_listener_id: 1,
            state_override: None,
            states: HashMap::new(),
            active_routes: HashMap::new(),
            route_switched_at: HashMap::new(),
            epochs: HashMap::new(),
            verified: HashSet::new(),
            pairings: HashMap::new(),
            repins: HashMap::new(),
        }
    }

    fn clear_verification(&mut self, id: &str) {
        let prefix = format!("{id}:");
        self.verified.retain(|k| !k.starts_with(&prefix));
    }

    fn invalidate(&mut self, id: &str) {
        self.clear_verification(id);
        self.negotiated.remove(id);
        *self.epochs.entry(id.to_owned()).or_insert(0) += 1;
        if let Some(list) = self.active.remove(id) {
            for (_, token) in list {
                token.cancel();
            }
        }
        if let Some(list) = self.streams.remove(id) {
            for (_, token) in list {
                token.cancel();
            }
        }
        self.active_routes.remove(id);
        self.route_switched_at.remove(id);
    }

    fn routes_for(&self, host: &StoredPeerHost) -> Vec<PeerRoute> {
        let advertised_addrs = host
            .routes
            .as_ref()
            .and_then(|rs| rs.iter().find(|r| r.endpoint == host.endpoint))
            .and_then(|r| r.addresses.clone());
        let mut paired = peer_route(&host.trust(), PeerRouteOrigin::Paired).unwrap_or(PeerRoute {
            id: crate::routes::peer_route_id(&host.endpoint),
            kind: PeerRouteKind::Lan,
            origin: PeerRouteOrigin::Paired,
            endpoint: host.endpoint.clone(),
            server_spki_sha256: host.server_spki_sha256.clone(),
            ca_certificate_der_base64: host.ca_certificate_der_base64.clone(),
            addresses: None,
        });
        if advertised_addrs.is_some() {
            paired.addresses = advertised_addrs;
        }
        let suppressed = host.suppressed_routes.as_deref().unwrap_or(&[]);
        let mut routes = Vec::new();
        routes.push(paired.clone());
        if let Some(learned) = &host.routes {
            for r in learned {
                if r.id != paired.id && !suppressed.iter().any(|s| s == &r.id) {
                    routes.push(r.clone());
                }
            }
        }
        routes.sort_by_key(|r| if r.kind == PeerRouteKind::Lan { 0u8 } else { 1u8 });
        routes
    }

    fn view(&self, host: &StoredPeerHost) -> PeerHostView {
        let active = self.active_routes.get(&host.id);
        let state = if host.enabled {
            self.state_override
                .as_ref()
                .and_then(|f| f(&host.id))
                .or_else(|| self.states.get(&host.id).copied())
                .unwrap_or(PeerConnectionState::Disconnected)
        } else {
            PeerConnectionState::Disabled
        };
        let routes = self
            .routes_for(host)
            .into_iter()
            .map(|r| PeerHostRouteView {
                active: active.is_some_and(|a| a.id == r.id),
                id: r.id,
                kind: r.kind,
                origin: r.origin,
            })
            .collect();
        PeerHostView {
            id: host.id.clone(),
            name: host.name.clone(),
            enabled: host.enabled,
            state,
            features: host.features.clone(),
            capabilities: host.capabilities.clone(),
            routes: Some(routes),
            active_route_kind: active.map(|a| a.kind),
            has_suppressed_routes: Some(host.suppressed_routes.as_ref().is_some_and(|s| !s.is_empty())),
        }
    }
}

struct Admitted {
    host: StoredPeerHost,
    epoch: u64,
    token_id: u64,
    token: CancellationToken,
    partition: PeerRequestPartition,
}

struct QueueGuard<'a>(&'a AtomicUsize);
impl Drop for QueueGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct PairingAttempt {
    token: CancellationToken,
    closed: Arc<AtomicBool>,
    _link: Option<tokio::task::JoinHandle<()>>,
}

impl PairingAttempt {
    fn new(signal: Option<CancellationToken>, closed: Arc<AtomicBool>) -> Self {
        let token = CancellationToken::new();
        let link = if let Some(sig) = signal {
            if sig.is_cancelled() {
                token.cancel();
                None
            } else {
                let child = token.clone();
                Some(tokio::spawn(async move {
                    sig.cancelled().await;
                    child.cancel();
                }))
            }
        } else {
            None
        };
        Self { token, closed, _link: link }
    }

    fn current(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && !self.token.is_cancelled()
    }

    fn current_fn(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let token = self.token.clone();
        let closed = self.closed.clone();
        Arc::new(move || !closed.load(Ordering::SeqCst) && !token.is_cancelled())
    }

    fn assert_current(&self) -> Result<(), PeerRegistryError> {
        if !self.current() {
            return Err(PeerRegistryError::Pairing(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled)));
        }
        Ok(())
    }
}

impl Drop for PairingAttempt {
    fn drop(&mut self) {
        if let Some(handle) = self._link.take() {
            handle.abort();
        }
    }
}

/// Manages paired peer hosts, trust anchors, grant negotiation, and request budgets.
pub struct PeerHostRegistry {
    storage: Arc<dyn PeerHostStorage>,
    local_instance_id: LocalInstanceIdFn,
    client_version: String,
    device_name: String,
    platform: PeerPlatform,
    now_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    client_factory: Option<PeerClientFactory>,
    bootstrap_factory: PeerBootstrapFactory,
    lan_addresses: Arc<PeerLanAddresses>,
    changed_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    repinned_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    analytics_hook: Option<PeerAnalyticsHook>,
    ops_lock: tokio::sync::Mutex<()>,
    queued: AtomicUsize,
    closed: Arc<AtomicBool>,
    state: Arc<Mutex<RegistryState>>,
}

impl PeerHostRegistry {
    /// Creates a new registry.
    pub fn new(options: PeerHostRegistryOptions) -> Self {
        Self {
            storage: options.storage,
            local_instance_id: options.local_instance_id,
            client_version: options.client_version,
            device_name: options.device_name,
            platform: options.platform,
            now_fn: options.now.unwrap_or_else(|| Arc::new(now_ms_default)),
            client_factory: options.client,
            bootstrap_factory: options.bootstrap.unwrap_or_else(create_peer_bootstrap_transport),
            lan_addresses: options.lan_addresses.unwrap_or_else(|| Arc::new(PeerLanAddresses::new(system_lookup()))),
            changed_hook: options.changed,
            repinned_hook: options.repinned,
            analytics_hook: options.on_analytics,
            ops_lock: tokio::sync::Mutex::new(()),
            queued: AtomicUsize::new(0),
            closed: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(RegistryState::new())),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, RegistryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now_ms(&self) -> i64 {
        (self.now_fn)()
    }

    fn report_analytics(&self, event: &str, method: &str) {
        if let Some(hook) = &self.analytics_hook {
            hook(event, method);
        }
    }

    async fn locked<T, Fut>(&self, work: impl FnOnce() -> Fut) -> Result<T, PeerRegistryError>
    where
        Fut: std::future::Future<Output = Result<T, PeerRegistryError>>,
    {
        if self.closed.load(Ordering::SeqCst) {
            return Err(PeerRegistryError::Message("Device connections are closed.".to_owned()));
        }
        let prev = self.queued.fetch_add(1, Ordering::SeqCst);
        if prev >= 64 {
            self.queued.fetch_sub(1, Ordering::SeqCst);
            return Err(PeerRegistryError::Message("Too many pending device operations.".to_owned()));
        }
        let _queue_guard = QueueGuard(&self.queued);
        let _op_guard = self.ops_lock.lock().await;
        if self.closed.load(Ordering::SeqCst) {
            return Err(PeerRegistryError::Message("Device connections are closed.".to_owned()));
        }
        work().await
    }

    async fn load_hosts(&self) -> Result<Vec<StoredPeerHost>, PeerRegistryError> {
        if let Some(cached) = self.lock_state().hosts.clone() {
            return Ok(cached);
        }
        let loaded = self.storage.load().await.map_err(PeerRegistryError::Message)?;
        let validated = validate_stored_peer_hosts(&loaded).map_err(PeerRegistryError::Message)?;
        self.lock_state().hosts = Some(validated.clone());
        Ok(validated)
    }

    fn notify(&self) {
        if let Some(hook) = &self.changed_hook {
            hook();
        }
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> =
            self.lock_state().listeners.iter().map(|(_, f)| f.clone()).collect();
        for listener in listeners {
            let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener()));
        }
    }

    /// Observe pairing, enablement, removal and refreshed grants. Returns an unsubscribe handle.
    pub fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> u64 {
        let mut st = self.lock_state();
        let id = st.next_listener_id;
        st.next_listener_id += 1;
        st.listeners.push((id, listener));
        id
    }

    /// Removes a listener registered via [`Self::on_changed`].
    pub fn off_changed(&self, listener_id: u64) {
        self.lock_state().listeners.retain(|(id, _)| *id != listener_id);
    }

    /// Once a supervisor is attached, it owns each enabled host's coarse state.
    pub fn attach_connection_state(&self, state: StateOverrideFn) {
        self.lock_state().state_override = Some(state);
    }

    /// Accesses the `.local` LAN address book used by this registry.
    pub fn lan_addresses(&self) -> &Arc<PeerLanAddresses> {
        &self.lan_addresses
    }

    fn client(&self, trust: &PeerTrust, instance_id: Option<&str>) -> Result<Arc<dyn PeerClient>, PeerRegistryError> {
        if let Some(factory) = &self.client_factory {
            return Ok(factory(trust));
        }
        let transport = if let Some(inst) = instance_id
            && is_local_endpoint(&trust.endpoint)
        {
            PeerTransport::with_lookup(trust.clone(), self.lan_addresses.lookup_for(inst))
        } else {
            PeerTransport::new(trust.clone())
        };
        transport.map(|t| Arc::new(t) as Arc<dyn PeerClient>).map_err(PeerRegistryError::Message)
    }

    /// Remembers a LAN IPv4 address for a paired `.local` host only when `spki` matches its pin.
    pub async fn remember_lan_address(&self, id: &str, address: &str, spki: Option<&str>) {
        let Some(spki) = spki else { return };
        if !is_ipv4(address) {
            return;
        }
        let Ok(hosts) = self.load_hosts().await else { return };
        let Some(host) = hosts.into_iter().find(|h| h.id == id) else {
            return;
        };
        if host.server_spki_sha256 != spki || !is_local_endpoint(&host.endpoint) {
            return;
        }
        self.lan_addresses.remember(id, address);
    }

    /// Main-only binding for encrypted pending delivery records (`credentialIdentity`).
    pub async fn credential_identity(&self, id: &str) -> Result<Option<String>, PeerRegistryError> {
        let hosts = self.load_hosts().await?;
        Ok(hosts.into_iter().find(|h| h.id == id).map(|h| h.device_id))
    }

    /// Lists current paired host views.
    pub async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        self.locked(|| async {
            let hosts = self.load_hosts().await?;
            let st = self.lock_state();
            Ok(hosts.iter().map(|h| st.view(h)).collect())
        })
        .await
    }

    /// Removes a learned route by adding it to `suppressed_routes`.
    pub async fn remove_route(&self, id: &str, route_id: &str) -> Result<(), PeerRegistryError> {
        let id = id.to_owned();
        let route_id = route_id.to_owned();
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            let is_learned = {
                let st = self.lock_state();
                hosts.iter().find(|h| h.id == id).is_some_and(|h| {
                    st.routes_for(h).iter().any(|r| r.id == route_id && r.origin == PeerRouteOrigin::Learned)
                })
            };
            if !is_learned {
                return Err(PeerRegistryError::Message("Only a learned route can be removed.".to_owned()));
            }
            let next: Vec<StoredPeerHost> = hosts
                .into_iter()
                .map(|mut h| {
                    if h.id == id {
                        let mut sup = h.suppressed_routes.unwrap_or_default();
                        if !sup.iter().any(|s| s == &route_id) {
                            sup.push(route_id.clone());
                        }
                        if sup.len() > 2 {
                            let start = sup.len() - 2;
                            sup = sup[start..].to_vec();
                        }
                        h.suppressed_routes = Some(sup);
                    }
                    h
                })
                .collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                if st.active_routes.get(&id).is_some_and(|r| r.id == route_id) {
                    st.invalidate(&id);
                }
            }
            self.notify();
            Ok(())
        })
        .await
    }

    /// Restores any suppressed routes for `id`.
    pub async fn restore_routes(&self, id: &str) -> Result<(), PeerRegistryError> {
        let id = id.to_owned();
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            if !hosts.iter().any(|h| h.id == id) {
                return Err(PeerRegistryError::Message("Unknown paired device.".to_owned()));
            }
            let next: Vec<StoredPeerHost> = hosts
                .into_iter()
                .map(|mut h| {
                    if h.id == id {
                        h.suppressed_routes = Some(Vec::new());
                    }
                    h
                })
                .collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            self.lock_state().hosts = Some(next);
            self.notify();
            Ok(())
        })
        .await
    }

    async fn learn_routes(
        &self,
        id: &str,
        routes: Vec<PeerRoute>,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), PeerRegistryError> {
        let id = id.to_owned();
        self.locked(|| async move {
            if !current() {
                return Ok(());
            }
            let hosts = self.load_hosts().await?;
            let Some(host) = hosts.iter().find(|h| h.id == id) else {
                return Ok(());
            };
            let observed: HashSet<&str> = routes.iter().map(|r| r.id.as_str()).collect();
            let mut merged = routes.clone();
            if let Some(existing) = &host.routes {
                for r in existing {
                    if !observed.contains(r.id.as_str()) {
                        merged.push(r.clone());
                    }
                }
            }
            merged.truncate(2);
            if host.routes.as_ref() == Some(&merged) {
                return Ok(());
            }
            let next: Vec<StoredPeerHost> = hosts
                .into_iter()
                .map(|mut h| {
                    if h.id == id {
                        h.routes = Some(merged.clone());
                    }
                    h
                })
                .collect();
            self.storage.save(next.clone(), Some(current)).await.map_err(PeerRegistryError::Message)?;
            self.lock_state().hosts = Some(next);
            self.notify();
            Ok(())
        })
        .await
    }

    async fn refresh_grants(
        &self,
        id: &str,
        capabilities: Vec<String>,
        features: Vec<String>,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), PeerRegistryError> {
        let unchanged = {
            let st = self.lock_state();
            st.hosts
                .as_ref()
                .and_then(|hs| hs.iter().find(|h| h.id == id))
                .is_none_or(|h| same_strings(&h.capabilities, &capabilities) && same_strings(&h.features, &features))
        };
        if unchanged {
            return Ok(());
        }
        let id = id.to_owned();
        self.locked(|| async move {
            if !current() {
                return Ok(());
            }
            let hosts = self.load_hosts().await?;
            if !hosts.iter().any(|h| h.id == id) {
                return Ok(());
            }
            let next: Vec<StoredPeerHost> = hosts
                .into_iter()
                .map(|mut h| {
                    if h.id == id {
                        h.capabilities = capabilities.clone();
                        h.features = features.clone();
                    }
                    h
                })
                .collect();
            self.storage.save(next.clone(), Some(current)).await.map_err(PeerRegistryError::Message)?;
            self.lock_state().hosts = Some(next);
            self.notify();
            Ok(())
        })
        .await
    }

    async fn verify(
        &self,
        host: &StoredPeerHost,
        client: &Arc<dyn PeerClient>,
        signal: CancellationToken,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), PeerRegistryError> {
        let verification_key = format!(
            "{}:{}:{}:{}",
            host.id,
            host.endpoint,
            host.server_spki_sha256,
            host.ca_certificate_der_base64.as_deref().unwrap_or("system")
        );
        if self.lock_state().verified.contains(&verification_key) {
            return Ok(());
        }
        let raw = client
            .json(PeerRequest {
                path: "/server".to_owned(),
                credential: Some(host.credential.clone()),
                signal: Some(signal.clone()),
                timeout_ms: Some(5_000),
                ..Default::default()
            })
            .await?;
        let server = peer_record(&raw).map_err(PeerRegistryError::Message)?;
        if !current() {
            return Err(PeerRegistryError::Message("Device operation was superseded.".to_owned()));
        }
        if server.get("protocolVersion").and_then(Value::as_i64) != Some(1) {
            return Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::UnsupportedProtocol,
                None,
                None,
                None,
                None,
                None,
            )));
        }
        if server.get("instanceId").and_then(Value::as_str) != Some(host.id.as_str()) {
            return Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::IdentityChanged,
                None,
                None,
                None,
                Some(PeerIdentityErrorSource::Instance),
                Some(false),
            )));
        }
        let capabilities =
            peer_strings(server.get("capabilities"), PEER_MAX_CAPABILITIES).map_err(PeerRegistryError::Message)?;
        let features = match server.get("features") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => peer_strings(Some(v), PEER_MAX_SERVER_FEATURES).map_err(PeerRegistryError::Message)?,
        };
        let advertised = match server.get("serverCapabilities") {
            Some(v) if v.is_array() => {
                Some(peer_strings(Some(v), PEER_MAX_CAPABILITIES).map_err(PeerRegistryError::Message)?)
            }
            _ => None,
        };
        self.refresh_grants(&host.id, capabilities.clone(), features.clone(), current.clone()).await?;
        if features.iter().any(|f| f == "peer-routes-v1")
            && let Some(raw_routes) = server.get("peerRoutes")
            && !raw_routes.is_null()
            && let Ok(hinted) = parse_peer_routes(raw_routes)
        {
            let routes: Vec<PeerRoute> = hinted
                .into_iter()
                .map(|mut r| {
                    if r.endpoint == host.endpoint {
                        r.server_spki_sha256 = host.server_spki_sha256.clone();
                        r.ca_certificate_der_base64 = host.ca_certificate_der_base64.clone();
                    }
                    r
                })
                .collect();
            self.learn_routes(&host.id, routes, current.clone()).await?;
        }
        let already_negotiated = {
            let mut st = self.lock_state();
            st.verified.insert(verification_key);
            !st.negotiated.insert(host.id.clone())
        };
        if already_negotiated {
            return Ok(());
        }
        let mut batch = Vec::new();
        let mut alone = Vec::new();
        for &(grant, feature, own_call) in NEGOTIATED_GRANTS {
            if capabilities.iter().any(|c| c == grant) {
                continue;
            }
            if let Some(feat) = feature
                && !features.iter().any(|f| f == feat)
            {
                continue;
            }
            let allowed_by_advertised = if own_call {
                advertised.as_ref().is_some_and(|adv| adv.iter().any(|a| a == grant))
            } else {
                advertised.as_ref().is_none_or(|adv| adv.iter().any(|a| a == grant))
            };
            if !allowed_by_advertised {
                continue;
            }
            if own_call {
                alone.push(vec![grant.to_owned()]);
            } else {
                batch.push(grant.to_owned());
            }
        }
        let mut calls = Vec::new();
        if !batch.is_empty() {
            calls.push(batch);
        }
        calls.extend(alone);
        for accepts in calls {
            if !current() {
                return Ok(());
            }
            self.request_grants(host, client, accepts, &features, signal.clone(), current.clone()).await?;
        }
        Ok(())
    }

    async fn request_grants(
        &self,
        host: &StoredPeerHost,
        client: &Arc<dyn PeerClient>,
        accepts: Vec<String>,
        features: &[String],
        signal: CancellationToken,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), PeerRegistryError> {
        let mut body = Object::new();
        body.insert("accepts".to_owned(), Value::Array(accepts.into_iter().map(Value::from).collect()));
        match client
            .json(PeerRequest {
                method: Some("POST".to_owned()),
                path: "/device/capabilities".to_owned(),
                credential: Some(host.credential.clone()),
                signal: Some(signal),
                body: Some(Value::Object(body)),
                ..Default::default()
            })
            .await
        {
            Ok(raw) => {
                if let Ok(upgraded) = peer_record(&raw)
                    && let Ok(caps) = peer_strings(upgraded.get("capabilities"), PEER_MAX_CAPABILITIES)
                    && current()
                {
                    let _ignored = self.refresh_grants(&host.id, caps, features.to_vec(), current).await;
                }
                Ok(())
            }
            Err(err) => {
                let answered = err.code == PeerTransportErrorCode::RequestFailed && err.status.unwrap_or(500) < 500;
                if !answered {
                    self.lock_state().negotiated.remove(&host.id);
                }
                if err.code == PeerTransportErrorCode::AuthenticationRequired {
                    self.lock_state().clear_verification(&host.id);
                    return Err(PeerRegistryError::Transport(err));
                }
                Ok(())
            }
        }
    }

    async fn reserve(
        &self,
        instance_id: &str,
        attempt: &PairingAttempt,
        options: &PeerPairingOptions,
        expires_at: Option<&str>,
    ) -> Result<(), PeerRegistryError> {
        let instance_id = instance_id.to_owned();
        let replace_host_id = options.replace_host_id.clone();
        let expires_at = expires_at.map(str::to_owned);
        let token = attempt.token.clone();
        self.locked(|| async move {
            attempt.assert_current()?;
            let hosts = self.load_hosts().await?;
            if self.storage.assert_writable().await.is_err() {
                return Err(failed("Unlock secure storage before pairing devices."));
            }
            let local_id =
                (self.local_instance_id)().await.map_err(|_| failed("This is the current Aiden installation."))?;
            if instance_id == local_id || instance_id == LOCAL_HOST_ID {
                return Err(failed("This is the current Aiden installation."));
            }
            attempt.assert_current()?;
            let replacing = replace_host_id.is_some();
            if replacing && replace_host_id.as_deref() != Some(instance_id.as_str()) {
                return Err(failed("A different device answered. Pair it as a new device."));
            }
            let saved = hosts.iter().any(|h| h.id == instance_id);
            if replacing && !saved {
                return Err(failed("This device is no longer paired."));
            }
            let mut st = self.lock_state();
            if (!replacing && saved) || st.pairings.contains_key(&instance_id) {
                return Err(failed("This device is already paired or pairing."));
            }
            if (!replacing && hosts.len() + st.pairings.len() >= MAX_PEER_HOSTS) || st.pairings.len() >= 2 {
                return Err(failed("The saved or pairing device limit has been reached."));
            }
            if let Some(exp) = &expires_at {
                assert_peer_pairing_expiry(exp, self.now_ms()).map_err(|e| failed(&e))?;
            }
            st.pairings.insert(instance_id, token);
            Ok(())
        })
        .await
    }

    #[allow(clippy::too_many_arguments, reason = "internal pairing finalizer passing verified peer handshake fields")]
    async fn finish(
        &self,
        trust: PeerTrust,
        instance_id: String,
        device_id: String,
        credential: String,
        grants: Vec<String>,
        attempt: &PairingAttempt,
        options: &PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        let client = self.client(&trust, Some(&instance_id))?;
        let raw = client
            .json(PeerRequest {
                path: "/server".to_owned(),
                credential: Some(credential.clone()),
                signal: Some(attempt.token.clone()),
                ..Default::default()
            })
            .await?;
        attempt.assert_current()?;
        let server = peer_record(&raw).map_err(|e| failed(&e))?;
        if server.get("instanceId").and_then(Value::as_str) != Some(instance_id.as_str())
            || server.get("protocolVersion").and_then(Value::as_i64) != Some(1)
        {
            return Err(failed("The paired server identity changed."));
        }
        let server_grants = peer_strings(server.get("capabilities"), PEER_MAX_CAPABILITIES).map_err(|e| failed(&e))?;
        let name = peer_display_name(server.get("name")).map_err(|e| failed(&e))?;
        let features = match server.get("features") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => peer_strings(Some(v), PEER_MAX_SERVER_FEATURES).map_err(|e| failed(&e))?,
        };
        let validated_trust = validate_peer_trust(&trust).map_err(|e| failed(&e))?;
        let paired_candidate = StoredPeerHost {
            id: host_identifier(&instance_id).map_err(|e| failed(&e))?,
            name,
            device_id: host_identifier(&device_id).map_err(|e| failed(&e))?,
            credential,
            enabled: true,
            endpoint: validated_trust.endpoint,
            server_spki_sha256: validated_trust.server_spki_sha256,
            ca_certificate_der_base64: validated_trust.ca_certificate_der_base64,
            capabilities: grants.into_iter().filter(|g| server_grants.iter().any(|sg| sg == g)).collect(),
            features,
            routes: None,
            suppressed_routes: None,
        };
        let paired = validate_stored_peer_hosts(&[paired_candidate])
            .map_err(|e| failed(&e))?
            .into_iter()
            .next()
            .ok_or_else(|| failed("Invalid paired-host registry."))?;

        let replace_host_id = options.replace_host_id.clone();
        let current_fn = attempt.current_fn();
        self.locked(|| async move {
            attempt.assert_current()?;
            let hosts = self.load_hosts().await?;
            let previous = hosts.iter().find(|entry| entry.id == paired.id).cloned();
            let (host, next) = if replace_host_id.is_some() {
                let Some(prev) = previous.as_ref() else {
                    return Err(failed("Paired devices changed during pairing."));
                };
                let mut replaced = paired.clone();
                replaced.name = prev.name.clone();
                let next = hosts.into_iter().map(|e| if e.id == replaced.id { replaced.clone() } else { e }).collect();
                (replaced, next)
            } else {
                if previous.is_some() || hosts.len() >= MAX_PEER_HOSTS {
                    return Err(failed("Paired devices changed during pairing."));
                }
                let mut next = hosts;
                next.push(paired.clone());
                (paired, next)
            };
            self.storage.save(next.clone(), Some(current_fn)).await.map_err(PeerRegistryError::Message)?;
            let view = {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                if previous.is_some() {
                    st.invalidate(&host.id);
                }
                st.states.insert(host.id.clone(), PeerConnectionState::Connected);
                st.view(&host)
            };
            self.notify();
            Ok(view)
        })
        .await
    }

    /// Pairs from a pairing link or decrypted setup code (`pair`).
    pub async fn pair(
        &self,
        pairing: PeerPairing,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        let host = self.exchange_pairing(pairing, signal, options).await?;
        self.report_analytics("peer_mac_paired", "link");
        Ok(host)
    }

    async fn exchange_pairing(
        &self,
        pairing: PeerPairing,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        let attempt = PairingAttempt::new(signal, self.closed.clone());
        self.reserve(&pairing.instance_id, &attempt, &options, Some(&pairing.expires_at)).await?;

        let result = async {
            let trust = pairing.trust.clone();
            let client = self.client(&trust, Some(&pairing.instance_id))?;
            let mut body = Object::new();
            body.insert("secret".to_owned(), Value::from(pairing.secret.clone()));
            body.insert("deviceName".to_owned(), Value::from(self.device_name.clone()));
            body.insert("deviceType".to_owned(), Value::from(self.platform.as_str()));
            body.insert("clientVersion".to_owned(), Value::from(self.client_version.clone()));
            body.insert("acceptsDisplayName".to_owned(), Value::Bool(true));
            body.insert("acceptsBotCapabilities".to_owned(), Value::Bool(true));
            body.insert("acceptsProgressCapabilities".to_owned(), Value::Bool(true));

            let raw = client
                .json(PeerRequest {
                    method: Some("POST".to_owned()),
                    path: "/pairing/exchange".to_owned(),
                    signal: Some(attempt.token.clone()),
                    body: Some(Value::Object(body)),
                    ..Default::default()
                })
                .await?;
            attempt.assert_current()?;
            let exchange = peer_record(&raw).map_err(|e| failed(&e))?;
            if exchange.get("protocolVersion").and_then(Value::as_i64) != Some(1)
                || exchange.get("instanceId").and_then(Value::as_str) != Some(pairing.instance_id.as_str())
                || exchange.get("endpoint").and_then(Value::as_str) != Some(pairing.trust.endpoint.as_str())
                || exchange.get("serverSpkiSha256").and_then(Value::as_str)
                    != Some(pairing.trust.server_spki_sha256.as_str())
            {
                return Err(failed("The pairing identity did not match."));
            }
            let device_id = exchange
                .get("deviceId")
                .and_then(Value::as_str)
                .ok_or_else(|| failed("Invalid host identifier."))?
                .to_owned();
            let credential = peer_text(exchange.get("credential"), 43).map_err(|e| failed(&e))?;
            let grants = peer_strings(exchange.get("capabilities"), PEER_MAX_CAPABILITIES).map_err(|e| failed(&e))?;
            self.finish(trust, pairing.instance_id.clone(), device_id, credential, grants, &attempt, &options).await
        }
        .await;

        self.lock_state().pairings.remove(&pairing.instance_id);
        result
    }

    /// Sends a connection request to a discovered desktop and waits for the person there to allow it.
    pub async fn pair_with_request<FMatch>(
        &self,
        target: PeerPairingTarget,
        on_match_code: FMatch,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerPairingOutcomeError>
    where
        FMatch: FnMut(&str, &str) + Send,
    {
        let attempt = PairingAttempt::new(signal, self.closed.clone());
        let instance_id = match host_identifier(&target.instance_id) {
            Ok(id) => id,
            Err(msg) => {
                return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message: msg }));
            }
        };
        let mut reserved = false;
        let outcome: Result<PeerHostView, PeerRegistryError> = async {
            self.reserve(&instance_id, &attempt, &options, None).await?;
            reserved = true;
            let mode = match target.route {
                PeerRouteKind::Tailscale => PeerBootstrapMode::Webpki,
                PeerRouteKind::Lan => PeerBootstrapMode::Unverified,
            };
            let session = (self.bootstrap_factory)(PeerBootstrapOptions {
                endpoint: target.endpoint.clone(),
                mode,
                ca_pem: None,
            })
            .map_err(|msg| failed(&msg))?;

            let target_endpoint_for_install = target.endpoint.clone();
            let target_route = target.route;
            let instance_id_for_install = instance_id.clone();
            let attempt_ref = &attempt;
            let options_ref = &options;

            let host = request_peer_pairing(PeerPairingRequestInput {
                session,
                instance_id: instance_id.clone(),
                endpoint: (target.route == PeerRouteKind::Tailscale).then(|| target.endpoint.clone()),
                device_name: self.device_name.clone(),
                device_type: self.platform.as_str().to_owned(),
                client_version: self.client_version.clone(),
                signal: attempt.token.clone(),
                now: Some(self.now_fn.clone()),
                sleep: None,
                random: None,
                on_match_code,
                install: move |grant| {
                    Box::pin(async move {
                        attempt_ref.assert_current().map_err(|e| match e {
                            PeerRegistryError::Pairing(p) => p,
                            PeerRegistryError::Transport(t) => PeerPairingOutcomeError::new(peer_pairing_failure(&t)),
                            PeerRegistryError::Message(m) => {
                                PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message: m })
                            }
                        })?;
                        if target_route == PeerRouteKind::Lan
                            && let Some(addr) = endpoint_ipv4(&target_endpoint_for_install)
                        {
                            self.lan_addresses.remember(&instance_id_for_install, &addr);
                        }
                        self.finish(
                            grant.trust,
                            grant.instance_id,
                            grant.device_id,
                            grant.credential,
                            grant.capabilities,
                            attempt_ref,
                            options_ref,
                        )
                        .await
                        .map_err(|e| match e {
                            PeerRegistryError::Pairing(p) => p,
                            PeerRegistryError::Transport(t) => PeerPairingOutcomeError::new(peer_pairing_failure(&t)),
                            PeerRegistryError::Message(m) => {
                                PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message: m })
                            }
                        })
                    })
                },
            })
            .await?;
            self.report_analytics("peer_mac_paired", "discovery");
            Ok(host)
        }
        .await;

        if reserved {
            self.lock_state().pairings.remove(&target.instance_id);
        }
        match outcome {
            Ok(view) => Ok(view),
            Err(err) => {
                if !attempt.current() {
                    return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled));
                }
                match err {
                    PeerRegistryError::Pairing(p) => Err(p),
                    PeerRegistryError::Transport(t) => Err(PeerPairingOutcomeError::new(peer_pairing_failure(&t))),
                    PeerRegistryError::Message(m) => {
                        Err(PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message: m }))
                    }
                }
            }
        }
    }

    /// Fetches the sealed setup payload from an address and opens it with the code shown on the other device.
    pub async fn pair_with_setup_code(
        &self,
        input: PeerSetupCodeInput,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerPairingOutcomeError> {
        let outcome: Result<PeerHostView, PeerRegistryError> = async {
            let session = (self.bootstrap_factory)(PeerBootstrapOptions {
                endpoint: input.endpoint.clone(),
                mode: PeerBootstrapMode::Unverified,
                ca_pem: None,
            })
            .map_err(|m| failed(&m))?;
            let envelope = match session
                .json(PeerBootstrapRequest {
                    method: Some("POST".to_owned()),
                    path: "/pairing/manual-bootstrap".to_owned(),
                    body: Some(Value::Object(Object::new())),
                    signal: signal.clone(),
                    ..Default::default()
                })
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    if err.status == Some(404) {
                        return Err(PeerRegistryError::Pairing(PeerPairingOutcomeError::new(
                            PeerPairingFailure::Unsupported,
                        )));
                    }
                    return Err(PeerRegistryError::Transport(err));
                }
            };
            let expected = match input.instance_id.as_deref() {
                Some(id) => PairingExpectation::InstanceId(id),
                None => PairingExpectation::Endpoint(input.endpoint.as_str()),
            };
            let pairing = decrypt_peer_pairing(&envelope, &input.code, expected, self.now_ms()).map_err(|_| {
                PeerRegistryError::Pairing(PeerPairingOutcomeError::new(PeerPairingFailure::InvalidCode))
            })?;
            if input.instance_id.is_some()
                && let Some(addr) = endpoint_ipv4(&input.endpoint)
            {
                self.lan_addresses.remember(&pairing.instance_id, &addr);
            }
            let host = self.exchange_pairing(pairing, signal.clone(), options).await?;
            self.report_analytics("peer_mac_paired", "code");
            Ok(host)
        }
        .await;

        match outcome {
            Ok(view) => Ok(view),
            Err(err) => {
                if signal.as_ref().is_some_and(CancellationToken::is_cancelled) || self.closed.load(Ordering::SeqCst) {
                    return Err(PeerPairingOutcomeError::new(PeerPairingFailure::Cancelled));
                }
                match err {
                    PeerRegistryError::Pairing(p) => Err(p),
                    PeerRegistryError::Transport(t) => Err(PeerPairingOutcomeError::new(peer_pairing_failure(&t))),
                    PeerRegistryError::Message(m) => Err(PeerRegistryError::new_pairing_failed(m)),
                }
            }
        }
    }

    /// Renames a paired host on this device only.
    pub async fn rename(&self, id: &str, name: &str) -> Result<PeerHostView, PeerRegistryError> {
        let trimmed = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.is_empty() || trimmed.chars().count() > 80 || trimmed.chars().any(char::is_control) {
            return Err(PeerRegistryError::Message("Enter a name of up to 80 characters.".to_owned()));
        }
        let id = id.to_owned();
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            let Some(found) = hosts.iter().find(|h| h.id == id).cloned() else {
                return Err(PeerRegistryError::Message("Unknown paired device.".to_owned()));
            };
            let mut renamed = found;
            renamed.name = trimmed;
            let next: Vec<StoredPeerHost> =
                hosts.into_iter().map(|h| if h.id == id { renamed.clone() } else { h }).collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            let view = {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                st.view(&renamed)
            };
            self.notify();
            Ok(view)
        })
        .await
    }

    /// Enables or disables a paired host.
    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), PeerRegistryError> {
        let id = id.to_owned();
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            if !hosts.iter().any(|h| h.id == id) {
                return Err(PeerRegistryError::Message("Unknown paired device.".to_owned()));
            }
            let next: Vec<StoredPeerHost> = hosts
                .into_iter()
                .map(|mut h| {
                    if h.id == id {
                        h.enabled = enabled;
                    }
                    h
                })
                .collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                st.invalidate(&id);
                st.states.insert(id, PeerConnectionState::Disconnected);
            }
            self.notify();
            Ok(())
        })
        .await
    }

    /// Removes a paired host permanently.
    pub async fn remove(&self, id: &str) -> Result<(), PeerRegistryError> {
        let id = id.to_owned();
        self.locked(|| async move {
            let next: Vec<StoredPeerHost> = self.load_hosts().await?.into_iter().filter(|h| h.id != id).collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                st.invalidate(&id);
                st.states.remove(&id);
                st.epochs.remove(&id);
            }
            self.notify();
            Ok(())
        })
        .await
    }

    /// Verifies one enabled host across its routes (LAN first, then fallback).
    pub async fn connect(
        &self,
        id: &str,
        signal: Option<CancellationToken>,
    ) -> Result<PeerHostView, PeerRegistryError> {
        let stored = self
            .load_hosts()
            .await?
            .into_iter()
            .find(|h| h.id == id)
            .filter(|h| h.enabled)
            .ok_or_else(|| PeerRegistryError::Message("This device is disabled or unavailable.".to_owned()))?;
        let routes = self.lock_state().routes_for(&stored);
        let mut last_error: Option<PeerRegistryError> = None;
        let mut last_error_from_learned = false;
        let mut paired_error: Option<PeerRegistryError> = None;
        let mut connected = false;
        for route in routes {
            if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
                return Err(PeerRegistryError::Message("Device operation was superseded.".to_owned()));
            }
            let mut admitted = self.admit(id, PeerRequestPartition::Unary, None).await?;
            let admitted_device_id = admitted.host.device_id.clone();
            admitted.host = route_host(&admitted.host, &route);
            self.lock_state().clear_verification(id);
            if let Some(addrs) = &route.addresses
                && !addrs.is_empty()
            {
                let refs: Vec<&str> = addrs.iter().map(String::as_str).collect();
                self.lan_addresses.remember_all(id, &refs);
            }
            match self.run(id, admitted, signal.clone(), |_host, _client, _current| async { Ok(()) }).await {
                Ok(()) => {
                    {
                        let mut st = self.lock_state();
                        let resolved_route = st
                            .hosts
                            .as_ref()
                            .and_then(|hs| hs.iter().find(|h| h.id == id))
                            .and_then(|h| st.routes_for(h).into_iter().find(|r| r.id == route.id))
                            .unwrap_or(route);
                        st.active_routes.insert(id.to_owned(), resolved_route);
                        st.route_switched_at.insert(id.to_owned(), self.now_ms());
                    }
                    connected = true;
                    self.notify();
                    break;
                }
                Err(err) => {
                    let _is_transport = matches!(&err, PeerRegistryError::Transport(_));
                    if let PeerRegistryError::Transport(te) = &err {
                        if te.code == PeerTransportErrorCode::IdentityChanged
                            && te.identity_source != Some(PeerIdentityErrorSource::Instance)
                            && route.kind == PeerRouteKind::Lan
                            && (route.origin == PeerRouteOrigin::Learned
                                || route.addresses.as_ref().is_some_and(|a| !a.is_empty()))
                        {
                            self.lan_addresses.forget(id);
                            let id_owned = id.to_owned();
                            let route_id = route.id.clone();
                            let dev_id = admitted_device_id.clone();
                            let _ignored = self
                                .locked(|| async move {
                                    let hosts = self.load_hosts().await?;
                                    let next: Vec<StoredPeerHost> = hosts
                                        .into_iter()
                                        .map(|mut h| {
                                            if h.id == id_owned
                                                && h.device_id == dev_id
                                                && let Some(rs) = &mut h.routes
                                            {
                                                for c in rs.iter_mut() {
                                                    if c.id == route_id {
                                                        c.addresses = Some(Vec::new());
                                                    }
                                                }
                                            }
                                            h
                                        })
                                        .collect();
                                    self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
                                    self.lock_state().hosts = Some(next);
                                    Ok(())
                                })
                                .await;
                        }
                        let terminal_identity = te.code == PeerTransportErrorCode::IdentityChanged
                            && (te.identity_source == Some(PeerIdentityErrorSource::Instance)
                                || (route.origin == PeerRouteOrigin::Paired
                                    && route.addresses.as_ref().is_none_or(Vec::is_empty)
                                    && te.retryable_identity != Some(true)));
                        if te.code == PeerTransportErrorCode::AuthenticationRequired
                            || te.code == PeerTransportErrorCode::UnsupportedProtocol
                            || terminal_identity
                        {
                            return Err(err);
                        }
                    }
                    if route.origin == PeerRouteOrigin::Paired {
                        paired_error = Some(err.clone());
                        last_error_from_learned = false;
                    } else {
                        last_error_from_learned = true;
                    }
                    last_error = Some(err);
                }
            }
        }
        if !connected {
            let fallback_blocked = last_error_from_learned
                && matches!(
                    &last_error,
                    Some(PeerRegistryError::Transport(te))
                        if te.code == PeerTransportErrorCode::IdentityChanged && te.retryable_identity != Some(true)
                );
            return Err(if fallback_blocked && let Some(pe) = paired_error {
                pe
            } else {
                last_error.unwrap_or_else(|| {
                    PeerRegistryError::Transport(PeerTransportError::new(
                        PeerTransportErrorCode::Unavailable,
                        None,
                        None,
                        None,
                        None,
                        None,
                    ))
                })
            });
        }
        let st = self.lock_state();
        let host = st
            .hosts
            .as_ref()
            .and_then(|hs| hs.iter().find(|h| h.id == id))
            .filter(|h| h.enabled)
            .ok_or_else(|| PeerRegistryError::Message("This device is disabled or unavailable.".to_owned()))?;
        Ok(st.view(host))
    }

    /// Bounded identity check that leaves healthy streams and their cursors intact (`probe`).
    pub async fn probe(&self, id: &str, signal: Option<CancellationToken>) -> Result<(), PeerRegistryError> {
        let credential_identity = self.credential_identity(id).await?;
        let resp = self
            .request(
                id,
                PeerRequest {
                    path: "/server".to_owned(),
                    timeout_ms: Some(5_000),
                    signal: signal.clone(),
                    ..Default::default()
                },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await?;
        let raw = match resp {
            PeerRegistryResponse::Json(v) => v,
            _ => {
                return Err(PeerRegistryError::Transport(PeerTransportError::new(
                    PeerTransportErrorCode::InvalidResponse,
                    None,
                    None,
                    None,
                    None,
                    None,
                )));
            }
        };
        let server = peer_record(&raw).map_err(PeerRegistryError::Message)?;
        if server.get("protocolVersion").and_then(Value::as_i64) != Some(1) {
            let mut st = self.lock_state();
            st.states.insert(id.to_owned(), PeerConnectionState::Unavailable);
            st.clear_verification(id);
            return Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::UnsupportedProtocol,
                None,
                None,
                None,
                None,
                None,
            )));
        }
        if server.get("instanceId").and_then(Value::as_str) != Some(id) {
            let mut st = self.lock_state();
            st.states.insert(id.to_owned(), PeerConnectionState::Unavailable);
            st.clear_verification(id);
            return Err(PeerRegistryError::Transport(PeerTransportError::new(
                PeerTransportErrorCode::IdentityChanged,
                None,
                None,
                None,
                Some(PeerIdentityErrorSource::Instance),
                Some(false),
            )));
        }
        let id_owned = id.to_owned();
        let closed_ref = self.closed.clone();
        let state_ref = self.state.clone();
        let sig_clone = signal.clone();
        let cred_clone = credential_identity.clone();
        let current_check: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || {
                !sig_clone.as_ref().is_some_and(CancellationToken::is_cancelled)
                    && !closed_ref.load(Ordering::SeqCst)
                    && state_ref.lock().unwrap_or_else(PoisonError::into_inner).hosts.as_ref().is_some_and(|hs| {
                        hs.iter().any(|h| h.id == id_owned && Some(&h.device_id) == cred_clone.as_ref())
                    })
            });
        let features = match server.get("features") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => peer_strings(Some(v), PEER_MAX_SERVER_FEATURES).map_err(PeerRegistryError::Message)?,
        };
        let caps =
            peer_strings(server.get("capabilities"), PEER_MAX_CAPABILITIES).map_err(PeerRegistryError::Message)?;
        self.refresh_grants(id, caps, features.clone(), current_check.clone()).await?;
        if features.iter().any(|f| f == "peer-routes-v1")
            && let Some(raw_routes) = server.get("peerRoutes")
            && !raw_routes.is_null()
            && let Ok(hinted) = parse_peer_routes(raw_routes)
        {
            self.learn_routes(id, hinted, current_check).await?;
        }
        Ok(())
    }

    /// A fallback checks a better LAN route at most once per 30 seconds; failures do not disturb it.
    pub async fn prefer_reachable_route(&self, id: &str, signal: Option<CancellationToken>) -> bool {
        let now = self.now_ms();
        {
            let st = self.lock_state();
            let Some(active) = st.active_routes.get(id) else {
                return false;
            };
            if active.kind == PeerRouteKind::Lan {
                return false;
            }
            let last = st.route_switched_at.get(id).copied().unwrap_or(0);
            if now - last < 30_000 {
                return false;
            }
        }
        let Ok(hosts) = self.load_hosts().await else {
            return false;
        };
        let Some(host) = hosts.into_iter().find(|h| h.id == id) else {
            return false;
        };
        let preferred = {
            let mut st = self.lock_state();
            let found = st.routes_for(&host).into_iter().find(|r| r.kind == PeerRouteKind::Lan);
            if found.is_some() {
                st.route_switched_at.insert(id.to_owned(), self.now_ms());
            }
            found
        };
        let Some(preferred) = preferred else {
            return false;
        };
        if let Some(addrs) = &preferred.addresses
            && !addrs.is_empty()
        {
            let refs: Vec<&str> = addrs.iter().map(String::as_str).collect();
            self.lan_addresses.remember_all(id, &refs);
        }
        let trust = PeerTrust {
            endpoint: preferred.endpoint.clone(),
            server_spki_sha256: preferred.server_spki_sha256.clone(),
            ca_certificate_der_base64: preferred.ca_certificate_der_base64.clone(),
        };
        let Ok(client) = self.client(&trust, Some(id)) else {
            return false;
        };
        match client
            .json(PeerRequest {
                path: "/server".to_owned(),
                credential: Some(host.credential),
                timeout_ms: Some(3_000),
                signal,
                ..Default::default()
            })
            .await
        {
            Ok(raw) => peer_record(&raw).is_ok_and(|s| {
                s.get("protocolVersion").and_then(Value::as_i64) == Some(1)
                    && s.get("instanceId").and_then(Value::as_str) == Some(id)
            }),
            Err(err) => {
                if preferred.addresses.as_ref().is_some_and(|a| !a.is_empty())
                    && err.code == PeerTransportErrorCode::IdentityChanged
                {
                    self.lan_addresses.forget(id);
                }
                false
            }
        }
    }

    async fn admit(
        &self,
        id: &str,
        partition: PeerRequestPartition,
        credential_identity: Option<&str>,
    ) -> Result<Admitted, PeerRegistryError> {
        let id_validated = host_identifier(id).map_err(PeerRegistryError::Message)?;
        let cred_expected = credential_identity.map(str::to_owned);
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            if self.closed.load(Ordering::SeqCst) {
                return Err(PeerRegistryError::Message("Device connections are closed.".to_owned()));
            }
            let found = hosts
                .into_iter()
                .find(|c| c.id == id_validated)
                .filter(|c| c.enabled)
                .ok_or_else(|| PeerRegistryError::Message("This device is disabled or unavailable.".to_owned()))?;
            if let Some(expected) = &cred_expected
                && found.device_id != *expected
            {
                return Err(PeerRegistryError::Message(
                    "The saved request belongs to an earlier pairing. Its delivery must be checked before sending again.".to_owned(),
                ));
            }
            let mut st = self.lock_state();
            let active_route = st.active_routes.get(&id_validated).cloned();
            let epoch = st.epochs.get(&id_validated).copied().unwrap_or(0);
            let token_id = st.next_token_id;
            st.next_token_id += 1;
            let pool = match partition {
                PeerRequestPartition::Stream => &mut st.streams,
                PeerRequestPartition::Unary => &mut st.active,
            };
            let pending_len = pool.get(&id_validated).map_or(0, Vec::len);
            let total: usize = pool.values().map(Vec::len).sum();
            let full = match partition {
                PeerRequestPartition::Stream => {
                    pending_len >= PEER_STREAMS_PER_HOST || total >= PEER_STREAMS_TOTAL
                }
                PeerRequestPartition::Unary => {
                    pending_len >= PEER_UNARY_PER_HOST || total >= PEER_UNARY_TOTAL
                }
            };
            if full {
                return Err(PeerRegistryError::Message(
                    "Too many pending device operations.".to_owned(),
                ));
            }
            let token = CancellationToken::new();
            pool.entry(id_validated.clone())
                .or_default()
                .push((token_id, token.clone()));
            let host = match active_route {
                Some(r) => route_host(&found, &r),
                None => found,
            };
            Ok(Admitted {
                host,
                epoch,
                token_id,
                token,
                partition,
            })
        })
        .await
    }

    async fn run<T, F, Fut>(
        &self,
        id: &str,
        admitted: Admitted,
        signal: Option<CancellationToken>,
        mut work: F,
    ) -> Result<T, PeerRegistryError>
    where
        F: FnMut(StoredPeerHost, Arc<dyn PeerClient>, Arc<dyn Fn() -> bool + Send + Sync>) -> Fut,
        Fut: std::future::Future<Output = Result<T, PeerRegistryError>>,
    {
        let Admitted { host, epoch, token_id, token, partition } = admitted;
        let link = if let Some(sig) = signal {
            if sig.is_cancelled() {
                token.cancel();
                None
            } else {
                let child = token.clone();
                Some(tokio::spawn(async move {
                    sig.cancelled().await;
                    child.cancel();
                }))
            }
        } else {
            None
        };

        let id_for_current = id.to_owned();
        let closed_for_current = self.closed.clone();
        let token_for_current = token.clone();
        let state_for_current = self.state.clone();
        let current_fn: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
            !closed_for_current.load(Ordering::SeqCst)
                && !token_for_current.is_cancelled()
                && state_for_current
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .epochs
                    .get(&id_for_current)
                    .copied()
                    .unwrap_or(0)
                    == epoch
        });

        let mut attempt = host;
        let mut retried = false;
        let outcome = loop {
            let step_res: Result<T, PeerRegistryError> = async {
                if !current_fn() {
                    return Err(PeerRegistryError::Message("Device operation was superseded.".to_owned()));
                }
                let client = self.client(&attempt.trust(), Some(&attempt.id))?;
                let id_owned = id.to_owned();
                self.verify(&attempt, &client, token.clone(), current_fn.clone()).await?;
                if !current_fn() {
                    return Err(PeerRegistryError::Message("Device operation was superseded.".to_owned()));
                }
                let value = work(attempt.clone(), client, current_fn.clone()).await?;
                if !current_fn() {
                    return Err(PeerRegistryError::Message("Device operation was superseded.".to_owned()));
                }
                self.lock_state().states.insert(id_owned, PeerConnectionState::Connected);
                Ok(value)
            }
            .await;

            match step_res {
                Ok(v) => break Ok(v),
                Err(err) => {
                    let repinnable = !retried
                        && current_fn()
                        && matches!(
                            &err,
                            PeerRegistryError::Transport(te)
                                if te.code == PeerTransportErrorCode::IdentityChanged
                                    && te.identity_source != Some(PeerIdentityErrorSource::Instance)
                        )
                        && attempt.ca_certificate_der_base64.is_none();
                    if repinnable {
                        retried = true;
                        if let Some(repinned) = self.repin(&attempt).await
                            && current_fn()
                        {
                            attempt = repinned;
                            continue;
                        }
                    }
                    break Err(err);
                }
            }
        };

        if let Some(handle) = link {
            handle.abort();
        }
        {
            let mut st = self.lock_state();
            let pool = match partition {
                PeerRequestPartition::Stream => &mut st.streams,
                PeerRequestPartition::Unary => &mut st.active,
            };
            if let Some(list) = pool.get_mut(id) {
                list.retain(|(tid, _)| *tid != token_id);
                if list.is_empty() {
                    pool.remove(id);
                }
            }
        }

        match outcome {
            Ok(v) => Ok(v),
            Err(err) => {
                let final_err = match err {
                    PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::IdentityChanged => {
                        let retryable = is_retryable_lan_tls_identity_error(&te, &attempt.trust());
                        PeerRegistryError::Transport(te.with_retryable_identity(retryable))
                    }
                    other => other,
                };
                let answered = matches!(
                    &final_err,
                    PeerRegistryError::Transport(te)
                        if te.code == PeerTransportErrorCode::RequestFailed
                            && te.status.is_some_and(|s| (400..500).contains(&s))
                );
                if current_fn() {
                    let mut st = self.lock_state();
                    if answered {
                        st.states.insert(id.to_owned(), PeerConnectionState::Connected);
                    } else {
                        st.states.insert(id.to_owned(), PeerConnectionState::Unavailable);
                        st.clear_verification(id);
                    }
                }
                Err(final_err)
            }
        }
    }

    async fn repin(&self, snapshot: &StoredPeerHost) -> Option<StoredPeerHost> {
        let existing_rx = self.lock_state().repins.get(&snapshot.id).cloned();
        if let Some(mut rx) = existing_rx {
            drop(rx.wait_for(|v| v.is_some()).await);
            return rx.borrow().clone().flatten();
        }
        let (tx, rx) = watch::channel::<Option<Option<StoredPeerHost>>>(None);
        self.lock_state().repins.insert(snapshot.id.clone(), rx);
        let result = self.confirm_repin(snapshot).await.ok().flatten();
        let _ignored = tx.send(Some(result.clone()));
        self.lock_state().repins.remove(&snapshot.id);
        result
    }

    async fn confirm_repin(&self, snapshot: &StoredPeerHost) -> Result<Option<StoredPeerHost>, PeerRegistryError> {
        let (stored, route) = {
            let st = self.lock_state();
            let Some(stored) = st.hosts.as_ref().and_then(|hs| hs.iter().find(|h| h.id == snapshot.id)).cloned() else {
                return Ok(None);
            };
            let route = st.routes_for(&stored).into_iter().find(|r| r.endpoint == snapshot.endpoint);
            (stored, route)
        };
        let Some(route) = route else {
            return Ok(None);
        };
        if !stored.enabled || route.ca_certificate_der_base64.is_some() {
            return Ok(None);
        }
        if route.server_spki_sha256 != snapshot.server_spki_sha256 {
            return Ok(Some(route_host(&stored, &route)));
        }
        let session = match (self.bootstrap_factory)(PeerBootstrapOptions {
            endpoint: route.endpoint.clone(),
            mode: PeerBootstrapMode::Webpki,
            ca_pem: None,
        }) {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };
        let raw = match session
            .json(PeerBootstrapRequest {
                path: "/server".to_owned(),
                credential: Some(stored.credential.clone()),
                timeout_ms: Some(REPIN_TIMEOUT_MS),
                ..Default::default()
            })
            .await
        {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };
        let Ok(server) = peer_record(&raw) else {
            return Ok(None);
        };
        let Some(observed) = session.observed_spki() else {
            return Ok(None);
        };
        if server.get("protocolVersion").and_then(Value::as_i64) != Some(1)
            || server.get("instanceId").and_then(Value::as_str) != Some(stored.id.as_str())
            || observed == route.server_spki_sha256
        {
            return Ok(None);
        }
        let stored_id = stored.id.clone();
        let stored_cred = stored.credential.clone();
        let route_id = route.id.clone();
        let route_endpoint = route.endpoint.clone();
        let old_spki = route.server_spki_sha256.clone();

        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            let Some(latest) = hosts.iter().find(|h| h.id == stored_id).cloned() else {
                return Ok(None);
            };
            let latest_route = self.lock_state().routes_for(&latest).into_iter().find(|r| r.id == route_id);
            let Some(latest_route) = latest_route else {
                return Ok(None);
            };
            if !latest.enabled
                || latest_route.ca_certificate_der_base64.is_some()
                || latest.credential != stored_cred
                || latest_route.server_spki_sha256 != old_spki
            {
                return Ok(None);
            }
            let mut updated_route = latest_route;
            updated_route.server_spki_sha256 = observed.clone();
            let mut updated = latest;
            if updated.endpoint == route_endpoint {
                updated.server_spki_sha256 = observed;
            } else if let Some(rs) = &mut updated.routes {
                for c in rs.iter_mut() {
                    if c.id == route_id {
                        *c = updated_route.clone();
                    }
                }
            }
            let next: Vec<StoredPeerHost> =
                hosts.into_iter().map(|h| if h.id == updated.id { updated.clone() } else { h }).collect();
            self.storage.save(next.clone(), None).await.map_err(PeerRegistryError::Message)?;
            {
                let mut st = self.lock_state();
                st.hosts = Some(next);
                st.clear_verification(&updated.id);
                st.active_routes.insert(updated.id.clone(), updated_route.clone());
            }
            if let Some(hook) = &self.repinned_hook {
                let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hook()));
            }
            Ok(Some(route_host(&updated, &updated_route)))
        })
        .await
    }

    /// One authenticated request to an enabled host (`request`).
    pub async fn request(
        &self,
        id: &str,
        input: PeerRequest,
        on_frame: Option<PeerFrameCallback>,
        options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        let partition = options.partition.unwrap_or(PeerRequestPartition::Unary);
        let admitted = self.admit(id, partition, options.credential_identity.as_deref()).await?;
        let token = admitted.token.clone();
        let signal = input.signal.clone();
        let frame_cb: Option<Arc<Mutex<PeerFrameCallback>>> = on_frame.map(|cb| Arc::new(Mutex::new(cb)));
        self.run(id, admitted, signal, move |host, client, current| {
            let mut req = input.clone();
            req.credential = Some(host.credential.clone());
            req.signal = Some(token.clone());
            let binary = options.binary;
            let cb = frame_cb.clone();
            async move {
                if let Some(on_f) = cb {
                    let cur = current.clone();
                    let end = client
                        .events(
                            req,
                            Box::new(move |frame| {
                                if cur() {
                                    (on_f.lock().unwrap_or_else(PoisonError::into_inner))(frame);
                                }
                            }),
                        )
                        .await?;
                    return Ok(PeerRegistryResponse::StreamEnd(end));
                }
                if binary {
                    let bin = client.binary(req).await?;
                    return Ok(PeerRegistryResponse::Binary(bin));
                }
                let val = client.json(req).await?;
                Ok(PeerRegistryResponse::Json(val))
            }
        })
        .await
    }

    /// Pinned trust and credential for an enabled host (`relayTarget`).
    pub async fn relay_target(&self, id: &str) -> Result<Option<PeerRelayTarget>, PeerRegistryError> {
        let id = id.to_owned();
        self.locked(|| async move {
            let hosts = self.load_hosts().await?;
            let Some(found) = hosts.into_iter().find(|h| h.id == id && h.enabled) else {
                return Ok(None);
            };
            let active = self.lock_state().active_routes.get(&id).cloned();
            let trust = match active {
                Some(r) => PeerTrust {
                    endpoint: r.endpoint,
                    server_spki_sha256: r.server_spki_sha256,
                    ca_certificate_der_base64: r.ca_certificate_der_base64,
                },
                None => found.trust(),
            };
            Ok(Some(PeerRelayTarget { trust, credential: found.credential }))
        })
        .await
    }

    /// Shuts down the registry, cancelling all in-flight pairings, unary calls, and streams.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let mut st = self.lock_state();
        for (_, token) in st.pairings.drain() {
            token.cancel();
        }
        let mut ids: HashSet<String> = HashSet::new();
        ids.extend(st.active.keys().cloned());
        ids.extend(st.streams.keys().cloned());
        if let Some(hosts) = &st.hosts {
            ids.extend(hosts.iter().map(|h| h.id.clone()));
        }
        for id in ids {
            st.invalidate(&id);
        }
    }
}

impl PeerRegistryError {
    fn new_pairing_failed(message: String) -> PeerPairingOutcomeError {
        PeerPairingOutcomeError::new(PeerPairingFailure::Failed { message })
    }
}
