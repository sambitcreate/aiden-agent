//! `aiden-remote-pairing-requests.ts` and `aiden-remote-pairing-request-host.ts`: the host side of
//! unauthenticated desktop connection requests (X25519 match code, the person's Allow/Deny, the
//! sealed grant), the device-local "Accept connection requests" setting and the system
//! notification that announces a request by device name only.
//!
//! Requests live only in memory and are bounded by per-source and global rate limits and by an
//! open-request cap. A credential exists only after the person allows the request in the app; it
//! is persisted before the sealed envelope is published, and rolled back when it cannot be
//! delivered.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value};
use aiden_remote_crypto::{
    MatchCodeInput, PAIRING_NONCE_BYTES, PairingRequestEnvelope, PairingRequestKeyPair, RandomSource,
    decode_base64url_exact, encode_base64url, pairing_request_commitment, pairing_request_match_code,
    parse_pairing_request_public_key, seal_pairing_request_envelope,
};
use aiden_remote_proto::tokens::{BOT_CAPABILITIES, HOST_CAPABILITIES, LEGACY_CAPABILITIES, PROGRESS_CAPABILITIES};
use aiden_remote_proto::{Capability, ErrorCode};
use regex::Regex;
use tokio::sync::{Notify, watch};

use crate::error::{HostError, HostResult, ServiceError};
use crate::pairing::PairingDevices;
use crate::state::DeviceType;
use crate::util::{BoxFut, sha256};

/// How long a request may wait for a decision, measured from creation.
pub const PAIRING_REQUEST_TTL_MS: i64 = 2 * 60_000;
/// How long a decided request stays readable so the requester learns the outcome.
pub const PAIRING_REQUEST_RETENTION_MS: i64 = 60_000;
/// Upper bound for one long-poll.
pub const PAIRING_REQUEST_POLL_TIMEOUT_MS: i64 = 25_000;
/// Rate window.
pub const PAIRING_REQUEST_RATE_WINDOW_MS: i64 = 60_000;
/// Attempts per source per window.
pub const PAIRING_REQUESTS_PER_SOURCE: usize = 5;
/// Attempts globally per window.
pub const PAIRING_REQUESTS_GLOBAL: usize = 20;
/// Open requests overall.
pub const MAX_OPEN_PAIRING_REQUESTS: usize = 8;
/// Open requests per source.
pub const MAX_OPEN_PAIRING_REQUESTS_PER_SOURCE: usize = 2;
const MAX_RETAINED_PAIRING_REQUESTS: usize = 64;
const MAX_RATE_LIMIT_SOURCES: usize = 1_024;
const MAX_DEVICE_NAME_CHARACTERS: usize = 80;
const MAX_CLIENT_VERSION_CHARACTERS: usize = 40;

/// `aiden-remote-pairing-requests-v1.json`: its own file so an older build's strict Remote state
/// document keeps loading after a downgrade.
pub const PAIRING_REQUEST_SETTINGS_FILE: &str = "aiden-remote-pairing-requests-v1.json";
const MAX_SETTINGS_BYTES: u64 = 4 * 1_024;

/// Requester transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRequestTransport {
    /// LAN.
    Lan,
    /// Tailscale Serve.
    Tailscale,
}

impl PairingRequestTransport {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
        }
    }
}

/// Requester device type (computers only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRequestDeviceType {
    /// Mac.
    Mac,
    /// Linux.
    Linux,
}

impl PairingRequestDeviceType {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Linux => "linux",
        }
    }
}

/// The states a requester can observe. `approving` is reported as `pending`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRequestState {
    /// Waiting for the person.
    Pending,
    /// Allowed; the sealed grant is ready.
    Approved,
    /// Denied.
    Denied,
    /// The window or request expired.
    Expired,
    /// Cancelled (by the requester, the setting, a window change or a service close).
    Cancelled,
}

impl PairingRequestState {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InternalState {
    Pending,
    Approving,
    Approved,
    Denied,
    Expired,
    Cancelled,
}

impl InternalState {
    fn public(self) -> PairingRequestState {
        match self {
            Self::Pending | Self::Approving => PairingRequestState::Pending,
            Self::Approved => PairingRequestState::Approved,
            Self::Denied => PairingRequestState::Denied,
            Self::Expired => PairingRequestState::Expired,
            Self::Cancelled => PairingRequestState::Cancelled,
        }
    }

    fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Approving)
    }
}

/// TLS trust the requester reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingRequestTrust {
    /// Private CA anchor.
    PrivateCa {
        /// CA certificate DER, base64.
        ca_certificate_der_base64: String,
    },
    /// System roots.
    System,
}

impl PairingRequestTrust {
    fn to_value(&self) -> Value {
        match self {
            Self::PrivateCa { ca_certificate_der_base64 } => aiden_json::json!({
                "mode": "private-ca",
                "caCertificateDerBase64": ca_certificate_der_base64.as_str(),
            }),
            Self::System => aiden_json::json!({ "mode": "system" }),
        }
    }
}

/// The address and TLS identity a requester reached, for the match code and the grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestTransportIdentity {
    /// Public endpoint.
    pub endpoint: String,
    /// SPKI pin.
    pub server_spki_sha256: String,
    /// Trust.
    pub trust: PairingRequestTrust,
}

/// `AidenPairingRequestCreated`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestCreated {
    /// `pairreq_…`.
    pub request_id: String,
    /// The requester's one poll secret.
    pub poll_secret: String,
    /// ISO expiry.
    pub expires_at: String,
    /// Host commitment to its nonce.
    pub host_commitment: String,
}

/// `AidenPairingRequestStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestStatus {
    /// Request id.
    pub request_id: String,
    /// Public state.
    pub state: PairingRequestState,
    /// ISO expiry.
    pub expires_at: String,
    /// The sealed grant on an approved request.
    pub envelope: Option<PairingRequestEnvelope>,
}

/// What the host UI shows for a request awaiting a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestPrompt {
    /// Request id.
    pub request_id: String,
    /// Requester-claimed device name (sanitized).
    pub device_name: String,
    /// Device type.
    pub device_type: PairingRequestDeviceType,
    /// Transport.
    pub transport: PairingRequestTransport,
    /// Six digits.
    pub match_code: String,
    /// ISO expiry.
    pub expires_at: String,
    /// True while an Allow is being committed.
    pub approving: bool,
}

/// `AidenPairingRequestDecisionResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestDecisionResult {
    /// Request id.
    pub request_id: String,
    /// Public state.
    pub state: PairingRequestState,
    /// Set when Allow was chosen but the credential could not be issued.
    pub failed: bool,
}

/// The person's decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRequestDecision {
    /// Allow.
    Allow,
    /// Deny.
    Deny,
}

/// A host-opened Add device window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingAdmissionWindow {
    /// Window identity.
    pub id: String,
    /// Wall-clock expiry.
    pub expires_at: i64,
}

/// `create(body, { source, transport })`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestContext {
    /// Socket address (LAN) or the Tailscale identity.
    pub source: String,
    /// Transport.
    pub transport: PairingRequestTransport,
}

/// A timer seam: returns a cancel function.
pub type PairingRequestSchedule =
    Arc<dyn Fn(i64, Arc<dyn Fn() + Send + Sync>) -> Box<dyn Fn() + Send + Sync> + Send + Sync>;

/// `AidenPairingRequestServiceDependencies`.
#[derive(Clone)]
pub struct PairingRequestDependencies {
    /// This instance.
    pub instance_id: String,
    /// The state registry's device issuance.
    pub devices: Arc<dyn PairingDevices>,
    /// The persisted "Accept connection requests" setting.
    pub accepting: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The current host-opened Add device window, absent when closed.
    pub admission: Arc<dyn Fn() -> Option<PairingAdmissionWindow> + Send + Sync>,
    /// The address and TLS identity of a transport.
    pub resolve_transport: Arc<
        dyn Fn(PairingRequestTransport) -> BoxFut<'static, Result<PairingRequestTransportIdentity, String>>
            + Send
            + Sync,
    >,
    /// The computer's display name.
    pub display_name: Arc<dyn Fn() -> String + Send + Sync>,
    /// `botCapabilitiesSupported`.
    pub bot_capabilities_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `hostCapabilitiesSupported`.
    pub host_capabilities_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Which progress capabilities this host serves; omitted, all of them.
    pub progress_capability_supported: Option<Arc<dyn Fn(Capability) -> bool + Send + Sync>>,
    /// Called whenever the set of prompts or their state may have changed.
    pub on_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Randomness.
    pub random: Arc<dyn RandomSource>,
    /// Timer.
    pub schedule: Option<PairingRequestSchedule>,
    /// Poll timeout override (capped by [`PAIRING_REQUEST_POLL_TIMEOUT_MS`]).
    pub poll_timeout_ms: Option<i64>,
}

struct Record {
    request_id: String,
    admission_id: String,
    secret_digest: [u8; 32],
    source: String,
    transport: PairingRequestTransport,
    identity: PairingRequestTransportIdentity,
    device_name: String,
    device_type: PairingRequestDeviceType,
    client_version: String,
    public_key: String,
    host_nonce: [u8; PAIRING_NONCE_BYTES],
    match_code: Option<String>,
    created_at: i64,
    expires_at: i64,
    expires_at_iso: String,
    state: InternalState,
    envelope: Option<PairingRequestEnvelope>,
    issued_device_id: Option<String>,
    delivered: bool,
    withdrawn: bool,
    notify: Arc<Notify>,
    cancel_timer: Option<Box<dyn Fn() + Send + Sync>>,
}

struct Inner {
    records: BTreeMap<String, Record>,
    source_attempts: HashMap<String, Vec<i64>>,
    global_attempts: Vec<i64>,
    retirements: HashMap<String, Box<dyn Fn() + Send + Sync>>,
    orphaned_device_ids: HashSet<String>,
    closed: bool,
}

fn lock<T>(inner: &Mutex<T>) -> MutexGuard<'_, T> {
    inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn invalid_request(message: &str) -> HostError {
    HostError::service(ErrorCode::InvalidRequest, message, 400)
}

fn not_found() -> HostError {
    HostError::service(ErrorCode::NotFound, "This connection request does not exist or has finished.", 404)
}

fn closed() -> HostError {
    HostError::service(ErrorCode::PairingClosed, "This computer is not accepting connection requests.", 403)
}

fn rate_limited(retry_after_ms: i64) -> HostError {
    let seconds = (retry_after_ms.max(0) + 999) / 1_000;
    HostError::Service(
        ServiceError::new(ErrorCode::RateLimited, "Too many connection requests. Try again shortly.", 429)
            .retryable()
            .detail("retryAfterSeconds", seconds.max(1)),
    )
}

fn digest_secret(secret: &str) -> [u8; 32] {
    sha256(secret.as_bytes())
}

#[allow(clippy::expect_used, reason = "a constant pattern")]
fn name_category_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Co}\p{Cn}]")
            .expect("the pairing-request name category pattern is valid")
    })
}

/// JS `\s` (ECMAScript WhiteSpace + LineTerminator).
fn is_js_space(ch: char) -> bool {
    matches!(
        ch,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `sanitizePairingRequestDeviceName`: collapse whitespace and refuse control, format (including
/// bidirectional overrides and zero-width characters), private-use and separator characters so
/// the host prompt cannot be visually spoofed.
pub fn sanitize_pairing_request_device_name(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let mut normalized = String::new();
    let mut pending_space = false;
    for ch in text.trim_matches(is_js_space).chars() {
        if ch == ' ' || ch == '\t' {
            pending_space = true;
            continue;
        }
        if pending_space {
            normalized.push(' ');
            pending_space = false;
        }
        normalized.push(ch);
    }
    if normalized.is_empty()
        || normalized.chars().count() > MAX_DEVICE_NAME_CHARACTERS
        || name_category_regex().is_match(&normalized)
    {
        return None;
    }
    Some(normalized)
}

struct ParsedCreate {
    device_name: String,
    device_type: PairingRequestDeviceType,
    public_key: String,
    client_version: String,
}

fn parse_create_body(value: Option<&Value>) -> HostResult<ParsedCreate> {
    let Some(record) = value.and_then(Value::as_object) else {
        return Err(invalid_request("Connection request details are invalid."));
    };
    let allowed = ["deviceName", "deviceType", "publicKey", "clientVersion"];
    if record.keys().any(|key| !allowed.contains(&key.as_str()))
        || !record.contains_key("deviceName")
        || !record.contains_key("deviceType")
        || !record.contains_key("publicKey")
    {
        return Err(invalid_request("Connection request details are invalid."));
    }
    let device_type_value = record.get("deviceType").and_then(Value::as_str).unwrap_or_default();
    if matches!(device_type_value, "iphone" | "ipad") {
        // Phones keep the QR and setup-code flow, which proves physical presence.
        return Err(HostError::service(
            ErrorCode::CapabilityDenied,
            "Connection requests are available to computers only.",
            403,
        ));
    }
    let device_type = match device_type_value {
        "mac" => PairingRequestDeviceType::Mac,
        "linux" => PairingRequestDeviceType::Linux,
        _ => return Err(invalid_request("Connection request details are invalid.")),
    };
    let device_name = sanitize_pairing_request_device_name(record.get("deviceName"))
        .ok_or_else(|| invalid_request("The device name is not valid."))?;
    let public_key = record.get("publicKey").and_then(Value::as_str).unwrap_or_default();
    if parse_pairing_request_public_key(public_key).is_none() {
        return Err(invalid_request("The device key is not valid."));
    }
    let mut client_version = "unknown".to_owned();
    if let Some(value) = record.get("clientVersion") {
        let Some(text) = value.as_str() else {
            return Err(invalid_request("Connection request details are invalid."));
        };
        if text.is_empty()
            || text.chars().count() > MAX_CLIENT_VERSION_CHARACTERS
            || !text.bytes().all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err(invalid_request("Connection request details are invalid."));
        }
        client_version = text.to_owned();
    }
    Ok(ParsedCreate { device_name, device_type, public_key: public_key.to_owned(), client_version })
}

fn parse_reveal_body(value: Option<&Value>) -> HostResult<Vec<u8>> {
    let Some(record) = value.and_then(Value::as_object) else {
        return Err(invalid_request("Connection request details are invalid."));
    };
    let keys: Vec<&String> = record.keys().collect();
    if keys.len() != 1 || keys[0] != "requesterNonce" {
        return Err(invalid_request("Connection request details are invalid."));
    }
    let Some(nonce) = record
        .get("requesterNonce")
        .and_then(Value::as_str)
        .and_then(|text| decode_base64url_exact(text, PAIRING_NONCE_BYTES))
    else {
        return Err(invalid_request("The requester nonce is not valid."));
    };
    Ok(nonce)
}

fn is_well_formed_secret(secret: &str) -> bool {
    secret.len() == 43 && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Host side of unauthenticated desktop connection requests.
#[derive(Clone)]
pub struct PairingRequestService {
    dependencies: Arc<PairingRequestDependencies>,
    inner: Arc<Mutex<Inner>>,
    schedule: PairingRequestSchedule,
    poll_timeout_ms: i64,
}

impl PairingRequestService {
    /// `new AidenRemotePairingRequestService(dependencies)`.
    pub fn new(dependencies: PairingRequestDependencies) -> Self {
        let schedule = dependencies.schedule.clone().unwrap_or_else(|| Arc::new(default_schedule));
        let poll_timeout_ms = dependencies
            .poll_timeout_ms
            .unwrap_or(PAIRING_REQUEST_POLL_TIMEOUT_MS)
            .min(PAIRING_REQUEST_POLL_TIMEOUT_MS);
        Self {
            dependencies: Arc::new(dependencies),
            inner: Arc::new(Mutex::new(Inner {
                records: BTreeMap::new(),
                source_attempts: HashMap::new(),
                global_attempts: Vec::new(),
                retirements: HashMap::new(),
                orphaned_device_ids: HashSet::new(),
                closed: false,
            })),
            schedule,
            poll_timeout_ms,
        }
    }

    fn now(&self) -> i64 {
        (self.dependencies.now)()
    }

    fn current_admission(&self) -> Option<PairingAdmissionWindow> {
        let window = (self.dependencies.admission)();
        window.filter(|window| self.now() < window.expires_at)
    }

    /// Whether new requests are admitted right now.
    pub fn accepting(&self) -> bool {
        !lock(&self.inner).closed && (self.dependencies.accepting)() && self.current_admission().is_some()
    }

    /// `create(body, { source, transport })`.
    pub async fn create(&self, body: &Value, context: &PairingRequestContext) -> HostResult<PairingRequestCreated> {
        if !self.accepting() {
            return Err(closed());
        }
        #[allow(
            clippy::expect_used,
            reason = "an invariant held by the surrounding code (constant pattern or checked state)"
        )]
        let admission = self.current_admission().expect("accepting checked the admission window");
        self.admit(&context.source)?;
        let input = parse_create_body(Some(body))?;
        let identity = match (self.dependencies.resolve_transport)(context.transport).await {
            Ok(identity) => identity,
            Err(_) => {
                return Err(HostError::service(
                    ErrorCode::PairingClosed,
                    "This computer cannot accept connection requests on this connection right now.",
                    403,
                ));
            }
        };
        // The transport lookup awaited; the setting or the service may have changed meanwhile.
        if !self.accepting() || self.current_admission().map(|window| window.id) != Some(admission.id.clone()) {
            return Err(closed());
        }
        self.assert_capacity(&context.source)?;

        let now = self.now();
        let request_id = format!("pairreq_{}", encode_base64url(&self.random_bytes(24)?));
        let poll_secret = encode_base64url(&self.random_bytes(32)?);
        let host_nonce: [u8; PAIRING_NONCE_BYTES] = self
            .random_bytes(PAIRING_NONCE_BYTES)?
            .try_into()
            .map_err(|_| HostError::msg("Aiden could not read secure randomness."))?;
        let expires_at = (now + PAIRING_REQUEST_TTL_MS).min(admission.expires_at);
        let host_commitment = pairing_request_commitment(&request_id, &host_nonce[..]).map_err(crypto_error)?;
        let expires_at_iso = iso_millis(expires_at);
        let record = Record {
            request_id: request_id.clone(),
            admission_id: admission.id,
            secret_digest: digest_secret(&poll_secret),
            source: context.source.clone(),
            transport: context.transport,
            identity,
            device_name: input.device_name,
            device_type: input.device_type,
            client_version: input.client_version,
            public_key: input.public_key,
            host_nonce,
            match_code: None,
            created_at: now,
            expires_at,
            expires_at_iso: expires_at_iso.clone(),
            state: InternalState::Pending,
            envelope: None,
            issued_device_id: None,
            delivered: false,
            withdrawn: false,
            notify: Arc::new(Notify::new()),
            cancel_timer: None,
        };
        let expiry_timer = {
            let service = self.clone();
            let request_id = request_id.clone();
            (self.schedule)(expires_at - now, Arc::new(move || service.expire(&request_id)))
        };
        lock(&self.inner).records.insert(request_id.clone(), Record { cancel_timer: Some(expiry_timer), ..record });
        Ok(PairingRequestCreated { request_id, poll_secret, expires_at: expires_at_iso, host_commitment })
    }

    /// One-shot nonce exchange. The prompt appears only now, when both sides derive the match
    /// code.
    pub fn reveal(&self, request_id: &str, secret: Option<&str>, body: &Value) -> HostResult<String> {
        self.authorize(request_id, secret)?;
        let requester_nonce = parse_reveal_body(Some(body))?;
        self.expire_if_due(request_id);
        let mut inner = lock(&self.inner);
        let record = inner.records.get_mut(request_id).ok_or_else(not_found)?;
        if record.match_code.is_some() {
            return Err(HostError::service(
                ErrorCode::PairingAlreadyUsed,
                "This connection request was already started.",
                409,
            ));
        }
        if record.state == InternalState::Expired {
            return Err(HostError::service(ErrorCode::PairingExpired, "This connection request expired.", 403));
        }
        if record.state != InternalState::Pending {
            return Err(closed());
        }
        let match_code = pairing_request_match_code(&MatchCodeInput {
            requester_public_key: &record.public_key,
            server_spki_sha256: &record.identity.server_spki_sha256,
            request_id: &record.request_id,
            requester_nonce: requester_nonce.as_slice().into(),
            host_nonce: record.host_nonce.as_slice().into(),
        })
        .map_err(crypto_error)?;
        record.match_code = Some(match_code);
        let host_nonce = encode_base64url(&record.host_nonce);
        drop(inner);
        self.changed();
        Ok(host_nonce)
    }

    /// Long-poll for the request's state. Returns at once when the request is decided, otherwise
    /// when it changes, after the poll timeout, when a newer poll replaces this one, or when the
    /// abort signal fires.
    pub async fn poll(
        &self,
        request_id: &str,
        secret: Option<&str>,
        mut abort: Option<watch::Receiver<bool>>,
    ) -> HostResult<PairingRequestStatus> {
        let notify = self.authorize(request_id, secret)?;
        let mut aborted = abort.as_ref().is_some_and(|receiver| *receiver.borrow());
        self.expire_if_due(request_id);
        let open = lock(&self.inner).records.get(request_id).is_some_and(|record| record.state.is_open());
        if open && !aborted {
            // One waiter per request: a newer poll answers older ones now.
            notify.notify_waiters();
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let cancel_timeout = (self.schedule)(self.poll_timeout_ms, {
                let notify = notify.clone();
                Arc::new(move || notify.notify_waiters())
            });
            match abort.take() {
                Some(mut receiver) => {
                    tokio::select! {
                        () = &mut notified => {
                            aborted = *receiver.borrow();
                        }
                        changed = receiver.changed() => {
                            aborted = changed.is_err() || *receiver.borrow();
                        }
                    }
                }
                None => notified.await,
            }
            cancel_timeout();
        }
        self.expire_if_due(request_id);
        let (state, expires_at, envelope, delivered) = {
            let mut inner = lock(&self.inner);
            let record = inner.records.get_mut(request_id).ok_or_else(not_found)?;
            let mut envelope = None;
            if record.state == InternalState::Approved
                && let Some(value) = &record.envelope
            {
                envelope = Some(value.clone());
            }
            let delivered = envelope.is_some() && !aborted;
            if delivered {
                record.delivered = true;
            }
            (record.state.public(), record.expires_at_iso.clone(), envelope, delivered)
        };
        let _ = delivered;
        Ok(PairingRequestStatus { request_id: request_id.to_owned(), state, expires_at, envelope })
    }

    /// Requester-side cancel (and withdrawal of an approved request).
    pub async fn cancel(&self, request_id: &str, secret: Option<&str>) -> HostResult<PairingRequestDecisionResult> {
        self.authorize(request_id, secret)?;
        self.expire_if_due(request_id);
        let state = self.state_of(request_id).ok_or_else(not_found)?;
        if state.is_open() {
            self.finish(request_id, InternalState::Cancelled);
        } else if state == InternalState::Approved {
            let device_id =
                lock(&self.inner).records.get(request_id).and_then(|record| record.issued_device_id.clone());
            if let Some(device_id) = device_id {
                if let Some(record) = lock(&self.inner).records.get_mut(request_id) {
                    record.withdrawn = true;
                }
                if (self.dependencies.devices).revoke_device(&device_id).await.is_err() {
                    lock(&self.inner).orphaned_device_ids.insert(device_id);
                    return Err(HostError::service(
                        ErrorCode::InternalError,
                        "Aiden could not withdraw this connection request. Try again.",
                        500,
                    ));
                }
                lock(&self.inner).orphaned_device_ids.remove(&device_id);
            }
            let cancelled = {
                let mut inner = lock(&self.inner);
                match inner.records.get_mut(request_id) {
                    Some(record) if record.state == InternalState::Approved => {
                        record.envelope = None;
                        record.issued_device_id = None;
                        record.state = InternalState::Cancelled;
                        true
                    }
                    _ => false,
                }
            };
            if cancelled {
                self.changed();
            }
        }
        Ok(PairingRequestDecisionResult {
            request_id: request_id.to_owned(),
            state: self.state_of(request_id).map_or(PairingRequestState::Cancelled, InternalState::public),
            failed: false,
        })
    }

    /// Requests awaiting a decision, oldest first, for the host UI.
    pub fn list(&self) -> Vec<PairingRequestPrompt> {
        let now = self.now();
        let ids: Vec<String> = lock(&self.inner).records.keys().cloned().collect();
        for id in ids {
            self.expire_if_due(&id);
        }
        let inner = lock(&self.inner);
        let mut sorted: Vec<(i64, PairingRequestPrompt)> = Vec::new();
        for record in inner.records.values() {
            if !record.state.is_open() || record.match_code.is_none() || now >= record.expires_at {
                continue;
            }
            sorted.push((
                record.created_at,
                PairingRequestPrompt {
                    request_id: record.request_id.clone(),
                    device_name: record.device_name.clone(),
                    device_type: record.device_type,
                    transport: record.transport,
                    match_code: record.match_code.clone().unwrap_or_default(),
                    expires_at: record.expires_at_iso.clone(),
                    approving: record.state == InternalState::Approving,
                },
            ));
        }
        drop(inner);
        sorted.sort_by_key(|(created_at, _)| *created_at);
        sorted.into_iter().map(|(_, prompt)| prompt).collect()
    }

    /// The person's decision from the host UI. A request that is no longer pending is reported
    /// as it stands; a second decision never acts.
    pub async fn respond(
        &self,
        request_id: &str,
        decision: PairingRequestDecision,
    ) -> HostResult<Option<PairingRequestDecisionResult>> {
        if self.state_of(request_id).is_none() {
            return Ok(None);
        }
        self.expire_if_due(request_id);
        let (state, revealed) = {
            let inner = lock(&self.inner);
            let Some(record) = inner.records.get(request_id) else {
                return Ok(None);
            };
            (record.state, record.match_code.is_some())
        };
        if state != InternalState::Pending || !revealed {
            return Ok(Some(PairingRequestDecisionResult {
                request_id: request_id.to_owned(),
                state: state.public(),
                failed: false,
            }));
        }
        if decision == PairingRequestDecision::Deny {
            self.finish(request_id, InternalState::Denied);
            return Ok(Some(PairingRequestDecisionResult {
                request_id: request_id.to_owned(),
                state: PairingRequestState::Denied,
                failed: false,
            }));
        }
        // Claim the request synchronously so a concurrent decision, cancel or expiry observes
        // `approving` and cannot act a second time.
        if let Some(record) = lock(&self.inner).records.get_mut(request_id) {
            record.state = InternalState::Approving;
        }
        self.changed();
        Ok(Some(self.approve(request_id).await))
    }

    /// Cancel every open request (the setting was turned off).
    pub fn cancel_open(&self) {
        let ids: Vec<String> = lock(&self.inner)
            .records
            .values()
            .filter(|record| record.state.is_open())
            .map(|record| record.request_id.clone())
            .collect();
        for id in ids {
            self.finish(&id, InternalState::Cancelled);
        }
    }

    /// Stop admitting requests, cancel open ones and revoke undelivered or withdrawn grants.
    pub async fn close(&self) {
        if lock(&self.inner).closed {
            return;
        }
        lock(&self.inner).closed = true;
        self.cancel_open();
        let mut revocations = Vec::new();
        {
            let inner = lock(&self.inner);
            for record in inner.records.values() {
                if record.state == InternalState::Approved
                    && (!record.delivered || record.withdrawn)
                    && let Some(device_id) = &record.issued_device_id
                {
                    revocations.push(device_id.clone());
                }
                record.notify.notify_waiters();
                if let Some(cancel) = &record.cancel_timer {
                    cancel();
                }
            }
        }
        {
            let mut inner = lock(&self.inner);
            for cancel in inner.retirements.values() {
                cancel();
            }
            inner.retirements.clear();
            inner.records.clear();
            revocations.extend(inner.orphaned_device_ids.iter().cloned());
        }
        for device_id in revocations {
            self.revoke_issued(&device_id).await;
        }
        self.changed();
    }

    async fn approve(&self, request_id: &str) -> PairingRequestDecisionResult {
        let accepts_bot_capabilities = (self.dependencies.bot_capabilities_supported)();
        let (device_name, device_type, client_version) = {
            let inner = lock(&self.inner);
            #[allow(
                clippy::expect_used,
                reason = "an invariant held by the surrounding code (constant pattern or checked state)"
            )]
            let record = inner.records.get(request_id).expect("record exists");
            (record.device_name.clone(), record.device_type, record.client_version.clone())
        };
        let host_capabilities_supported = (self.dependencies.host_capabilities_supported)();
        let progress_supported = self.dependencies.progress_capability_supported.clone();
        let mut capabilities: Vec<Capability> = LEGACY_CAPABILITIES.to_vec();
        if accepts_bot_capabilities {
            capabilities.extend_from_slice(BOT_CAPABILITIES);
        }
        capabilities.extend(
            PROGRESS_CAPABILITIES
                .iter()
                .copied()
                .filter(|capability| progress_supported.as_ref().is_none_or(|supported| supported(*capability))),
        );
        if host_capabilities_supported {
            capabilities.extend_from_slice(HOST_CAPABILITIES);
        }
        let fence = {
            let this = self.clone();
            let request_id = request_id.to_owned();
            move || this.approve_fence(&request_id)
        };
        let issued = (self.dependencies.devices)
            .issue_device(crate::state::IssueDeviceInput {
                name: device_name,
                device_type: Some(match device_type {
                    PairingRequestDeviceType::Mac => DeviceType::Mac,
                    PairingRequestDeviceType::Linux => DeviceType::Linux,
                }),
                client_version,
                capabilities: Some(capabilities),
                accepts_bot_capabilities,
                accepts_progress_capabilities: true,
                authorize_commit: Some(Box::new(fence)),
            })
            .await;
        let issued = match issued {
            Ok(issued) => issued,
            Err(_) => {
                // Nothing durable was written, so there is nothing to roll back.
                if self.state_of(request_id) == Some(InternalState::Approving) {
                    self.finish(request_id, InternalState::Cancelled);
                }
                return self.decision(request_id, true);
            }
        };

        if !self.approve_fence(request_id) {
            // `revokeIssued`: a failed revocation stays orphaned for close() to retry.
            self.revoke_issued(&issued.device.id).await;
            if self.state_of(request_id) == Some(InternalState::Approving) {
                self.finish(request_id, InternalState::Cancelled);
            }
            return self.decision(request_id, false);
        }

        let envelope = {
            let inner = lock(&self.inner);
            #[allow(
                clippy::expect_used,
                reason = "an invariant held by the surrounding code (constant pattern or checked state)"
            )]
            let record = inner.records.get(request_id).expect("record exists");
            let grant = aiden_json::json!({
                "kind": "aiden-pairing-grant-v1",
                "requestId": record.request_id.as_str(),
                "trust": record.identity.trust.to_value(),
                "exchange": {
                    "protocolVersion": 1,
                    "instanceId": self.dependencies.instance_id.as_str(),
                    "deviceId": issued.device.id.as_str(),
                    "credential": issued.credential.as_str(),
                    "capabilities": issued.device.capabilities.iter().map(|c| Value::from(c.as_str())).collect::<Vec<_>>(),
                    "endpoint": record.identity.endpoint.as_str(),
                    "serverSpkiSha256": record.identity.server_spki_sha256.as_str(),
                    "displayName": (self.dependencies.display_name)(),
                },
            });
            let plaintext = aiden_json::to_string(&grant);
            seal_pairing_request_envelope(
                &record.request_id,
                &record.expires_at_iso,
                &record.public_key,
                plaintext.as_bytes(),
                self.dependencies.random.as_ref(),
            )
        };
        let envelope = match envelope {
            Ok(envelope) => envelope,
            Err(_) => {
                // `revokeIssued`: a failed revocation stays orphaned for close() to retry.
                self.revoke_issued(&issued.device.id).await;
                if self.state_of(request_id) == Some(InternalState::Approving) {
                    self.finish(request_id, InternalState::Cancelled);
                }
                return self.decision(request_id, true);
            }
        };

        if !self.approve_fence(request_id) {
            // `revokeIssued`: a failed revocation stays orphaned for close() to retry.
            self.revoke_issued(&issued.device.id).await;
            if self.state_of(request_id) == Some(InternalState::Approving) {
                self.finish(request_id, InternalState::Cancelled);
            }
            return self.decision(request_id, false);
        }
        {
            let mut inner = lock(&self.inner);
            #[allow(
                clippy::expect_used,
                reason = "an invariant held by the surrounding code (constant pattern or checked state)"
            )]
            let record = inner.records.get_mut(request_id).expect("record exists");
            record.issued_device_id = Some(issued.device.id);
            record.envelope = Some(envelope);
        }
        self.finish(request_id, InternalState::Approved);
        self.decision(request_id, false)
    }

    fn approve_fence(&self, request_id: &str) -> bool {
        if !self.accepting() {
            return false;
        }
        let Some(window) = self.current_admission() else {
            return false;
        };
        let inner = lock(&self.inner);
        inner.records.get(request_id).is_some_and(|record| {
            window.id == record.admission_id
                && record.state == InternalState::Approving
                && self.now() < record.expires_at
        })
    }

    fn decision(&self, request_id: &str, failed: bool) -> PairingRequestDecisionResult {
        PairingRequestDecisionResult {
            request_id: request_id.to_owned(),
            state: self.state_of(request_id).map_or(PairingRequestState::Pending, InternalState::public),
            failed,
        }
    }

    fn state_of(&self, request_id: &str) -> Option<InternalState> {
        lock(&self.inner).records.get(request_id).map(|record| record.state)
    }

    fn authorize(&self, request_id: &str, secret: Option<&str>) -> HostResult<Arc<Notify>> {
        let record =
            lock(&self.inner).records.get(request_id).map(|record| (record.secret_digest, record.notify.clone()));
        // Digest both sides so the comparison is constant-time in the secret, and answer an
        // unknown request and a wrong secret identically.
        let well_formed = secret.is_some_and(is_well_formed_secret);
        let presented = digest_secret(if well_formed { secret.unwrap_or_default() } else { "" });
        let expected = record.as_ref().map_or_else(|| digest_secret("\u{0}"), |(digest, _)| *digest);
        let matches = aiden_remote_crypto::constant_time_eq(&presented, &expected);
        match record {
            Some((_, notify)) if well_formed && matches => Ok(notify),
            _ => Err(not_found()),
        }
    }

    fn expire_if_due(&self, request_id: &str) {
        enum Due {
            Nothing,
            Expire,
            Cancel,
        }
        let due = {
            let inner = lock(&self.inner);
            let Some(record) = inner.records.get(request_id) else {
                return;
            };
            if !record.state.is_open() {
                Due::Nothing
            } else if self.now() >= record.expires_at {
                Due::Expire
            } else if !(self.dependencies.accepting)()
                || self.current_admission().map(|window| window.id) != Some(record.admission_id.clone())
            {
                Due::Cancel
            } else {
                Due::Nothing
            }
        };
        match due {
            Due::Nothing => {}
            Due::Expire => self.expire(request_id),
            Due::Cancel => self.finish(request_id, InternalState::Cancelled),
        }
    }

    fn expire(&self, request_id: &str) {
        if !lock(&self.inner).records.get(request_id).is_some_and(|record| record.state.is_open()) {
            return;
        }
        self.finish(request_id, InternalState::Expired);
    }

    fn finish(&self, request_id: &str, state: InternalState) {
        let (notify, previous) = {
            let mut inner = lock(&self.inner);
            let Some(record) = inner.records.get_mut(request_id) else {
                return;
            };
            record.state = state;
            if let Some(cancel) = record.cancel_timer.take() {
                cancel();
            }
            let notify = record.notify.clone();
            let previous = inner.retirements.remove(request_id);
            (notify, previous)
        };
        if let Some(cancel) = previous {
            cancel();
        }
        notify.notify_waiters();
        let retirement = {
            let service = self.clone();
            let request_id = request_id.to_owned();
            (self.schedule)(PAIRING_REQUEST_RETENTION_MS, Arc::new(move || service.retire_and_revoke(&request_id)))
        };
        lock(&self.inner).retirements.insert(request_id.to_owned(), retirement);
        self.changed();
    }

    fn retire_and_revoke(&self, request_id: &str) {
        let abandoned = {
            let mut inner = lock(&self.inner);
            let Some(record) = inner.records.get(request_id) else {
                return;
            };
            let abandoned = if record.state == InternalState::Approved && (!record.delivered || record.withdrawn) {
                record.issued_device_id.clone()
            } else {
                None
            };
            if let Some(cancel) = inner.retirements.remove(request_id) {
                cancel();
            }
            if let Some(record) = inner.records.remove(request_id) {
                if let Some(cancel) = record.cancel_timer {
                    cancel();
                }
                record.notify.notify_waiters();
            }
            abandoned
        };
        if let Some(device_id) = abandoned {
            // Nobody collected this credential before its record retired, or its requester
            // withdrew it: revoke it off the caller's thread.
            let service = self.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move { service.revoke_issued(&device_id).await });
            } else {
                lock(&self.inner).orphaned_device_ids.insert(device_id);
            }
        }
    }

    async fn revoke_issued(&self, device_id: &str) {
        if (self.dependencies.devices).revoke_device(device_id).await.is_ok() {
            lock(&self.inner).orphaned_device_ids.remove(device_id);
        } else {
            lock(&self.inner).orphaned_device_ids.insert(device_id.to_owned());
        }
    }

    fn admit(&self, source: &str) -> HostResult<()> {
        let now = self.now();
        let window_start = now - PAIRING_REQUEST_RATE_WINDOW_MS;
        let mut inner = lock(&self.inner);
        inner.global_attempts.retain(|time| *time > window_start);
        let mut attempts: Vec<i64> = inner
            .source_attempts
            .get(source)
            .map(|times| times.iter().copied().filter(|time| *time > window_start).collect())
            .unwrap_or_default();
        if !inner.source_attempts.contains_key(source) && inner.source_attempts.len() >= MAX_RATE_LIMIT_SOURCES {
            let empty: Vec<String> = inner
                .source_attempts
                .iter()
                .filter(|(_, times)| !times.iter().any(|time| *time > window_start))
                .map(|(key, _)| key.clone())
                .collect();
            for key in empty {
                inner.source_attempts.remove(&key);
            }
            if inner.source_attempts.len() >= MAX_RATE_LIMIT_SOURCES {
                return Err(rate_limited(PAIRING_REQUEST_RATE_WINDOW_MS));
            }
        }
        if attempts.len() >= PAIRING_REQUESTS_PER_SOURCE {
            inner.source_attempts.insert(source.to_owned(), attempts.clone());
            return Err(rate_limited(attempts[0] + PAIRING_REQUEST_RATE_WINDOW_MS - now));
        }
        if inner.global_attempts.len() >= PAIRING_REQUESTS_GLOBAL {
            return Err(rate_limited(inner.global_attempts[0] + PAIRING_REQUEST_RATE_WINDOW_MS - now));
        }
        attempts.push(now);
        inner.source_attempts.insert(source.to_owned(), attempts);
        inner.global_attempts.push(now);
        Ok(())
    }

    fn assert_capacity(&self, source: &str) -> HostResult<()> {
        let now = self.now();
        let inner = lock(&self.inner);
        let open: Vec<&Record> = inner.records.values().filter(|record| record.state.is_open()).collect();
        let soonest = |records: &[&Record]| records.iter().map(|record| record.expires_at).min().unwrap_or(now) - now;
        let from_source: Vec<&Record> = open.iter().copied().filter(|record| record.source == source).collect();
        if from_source.len() >= MAX_OPEN_PAIRING_REQUESTS_PER_SOURCE {
            return Err(rate_limited(soonest(&from_source)));
        }
        if open.len() >= MAX_OPEN_PAIRING_REQUESTS {
            return Err(rate_limited(soonest(&open)));
        }
        if inner.records.len() >= MAX_RETAINED_PAIRING_REQUESTS {
            return Err(rate_limited(PAIRING_REQUEST_RETENTION_MS));
        }
        Ok(())
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        self.dependencies.random.bytes(size).map_err(|_| HostError::msg("Aiden could not read secure randomness."))
    }

    fn changed(&self) {
        if let Some(on_changed) = &self.dependencies.on_changed {
            on_changed();
        }
    }
}

fn crypto_error(error: aiden_remote_crypto::CryptoError) -> HostError {
    HostError::msg(error.to_string())
}

/// JS `new Date(ms).toISOString()`.
pub fn iso_millis(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_owned())
}

fn default_schedule(delay_ms: i64, callback: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Fn() + Send + Sync> {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return Box::new(|| {});
    };
    let task = handle.spawn(async move {
        tokio::time::sleep(Duration::from_millis(u64::try_from(delay_ms.max(0)).unwrap_or(0))).await;
        callback();
    });
    Box::new(move || task.abort())
}

/// `AidenPairingRequestSettingsDocument`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingRequestSettings {
    /// `acceptPairingRequests`.
    pub accept_pairing_requests: bool,
}

#[allow(clippy::derivable_impls, reason = "explicit default documents the off-by-default setting")]
impl Default for PairingRequestSettings {
    fn default() -> Self {
        Self { accept_pairing_requests: false }
    }
}

fn is_settings_document(value: &Value) -> bool {
    let Some(record) = value.as_object() else {
        return false;
    };
    let mut keys: Vec<&String> = record.keys().collect();
    keys.sort();
    keys == ["acceptPairingRequests", "version"]
        && record.get("version").and_then(Value::as_f64) == Some(1.0)
        && record.get("acceptPairingRequests").and_then(Value::as_bool).is_some()
}

fn settings_value(settings: PairingRequestSettings) -> Value {
    aiden_json::json!({ "version": 1, "acceptPairingRequests": settings.accept_pairing_requests })
}

/// `createAidenPairingRequestSettingsStore`: a missing file defaults to off, and a damaged or
/// unfamiliar file also loads off (a damaged "off" never silently turns back on).
pub struct PairingRequestSettingsStore {
    store: DataStore<Value>,
}

impl PairingRequestSettingsStore {
    /// The store over `directory`.
    pub fn new(directory: impl Into<std::path::PathBuf>) -> Self {
        let default = settings_value(PairingRequestSettings::default());
        let options = DataStoreOptions::<Value> {
            max_bytes: Some(MAX_SETTINGS_BYTES),
            file_mode: Some(0o600),
            preserve_corrupt_file: true,
            normalize: Some(Arc::new(|value: &Value| {
                if is_settings_document(value) {
                    value.clone()
                } else {
                    settings_value(PairingRequestSettings::default())
                }
            })),
            is_safe: Some(Arc::new(is_settings_document)),
            ..DataStoreOptions::default()
        };
        Self { store: DataStore::at(PAIRING_REQUEST_SETTINGS_FILE, default, directory.into(), options) }
    }

    /// `load()`.
    pub fn load(&self) -> HostResult<bool> {
        let document = self.store.load().map_err(|error| HostError::msg(error.to_string()))?;
        if self.store.loaded_from_corrupt_file().map_err(|error| HostError::msg(error.to_string()))? {
            return Ok(false);
        }
        Ok(document.get("acceptPairingRequests").and_then(Value::as_bool).unwrap_or(false))
    }

    /// `save(accept)`.
    pub fn save(&self, accept: bool) -> HostResult<()> {
        self.store
            .save(settings_value(PairingRequestSettings { accept_pairing_requests: accept }), &|| true)
            .map_err(|error| HostError::msg(error.to_string()))
    }
}

/// Notification content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestNotificationContent {
    /// Notification title.
    pub title: String,
    /// Notification body.
    pub body: String,
}

/// What the notifier needs from the system (the desktop provides Electron's Notification).
pub trait PairingRequestNotifierSystem: Send + Sync {
    /// Whether notifications are supported.
    fn is_supported(&self) -> bool;
    /// Create a notification, register its click listener and show it.
    #[allow(clippy::result_unit_err, reason = "the notifier only reports whether it showed")]
    fn notify(&self, content: &PairingRequestNotificationContent, click: Arc<dyn Fn() + Send + Sync>)
    -> Result<(), ()>;
}

/// `createAidenPairingRequestNotifier` dependencies.
pub struct PairingRequestNotifierDependencies {
    /// Current prompts.
    pub list: Arc<dyn Fn() -> Vec<PairingRequestPrompt> + Send + Sync>,
    /// Refresh the renderer.
    pub broadcast: Arc<dyn Fn() + Send + Sync>,
    /// The notification system.
    pub system: Arc<dyn PairingRequestNotifierSystem>,
    /// Focus the app when a notification is clicked.
    pub focus_app: Arc<dyn Fn() + Send + Sync>,
    /// "Mac" / "Linux" for the body.
    pub host_noun: String,
    /// Error observer (`delivery` / `focus`).
    #[allow(clippy::type_complexity, reason = "callback seam shape mirrors the TS dependency")]
    pub on_error: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

/// Every change refreshes the renderer; a system notification is shown once per request,
/// carrying the device name only. The match code stays in the app, where it is compared.
pub struct PairingRequestNotifier {
    dependencies: PairingRequestNotifierDependencies,
    announced: Mutex<HashSet<String>>,
}

impl PairingRequestNotifier {
    /// `createAidenPairingRequestNotifier(dependencies)`.
    pub fn new(dependencies: PairingRequestNotifierDependencies) -> Self {
        Self { dependencies, announced: Mutex::new(HashSet::new()) }
    }

    /// The change callback for the request service.
    pub fn notify(&self) {
        (self.dependencies.broadcast)();
        let prompts = (self.dependencies.list)();
        let mut announced = lock(&self.announced);
        let fresh: Vec<&PairingRequestPrompt> =
            prompts.iter().filter(|prompt| !announced.contains(&prompt.request_id)).collect();
        // Forget requests that have closed so the set stays bounded.
        *announced = prompts.iter().map(|prompt| prompt.request_id.clone()).collect();
        for prompt in fresh {
            if !self.dependencies.system.is_supported() {
                return;
            }
            let content = PairingRequestNotificationContent {
                title: "Connection request".to_owned(),
                body: format!(
                    "{} wants to control this {}. Open Aiden to compare the code.",
                    prompt.device_name, self.dependencies.host_noun
                ),
            };
            let focus = self.dependencies.focus_app.clone();
            let on_error = self.dependencies.on_error.clone();
            let click: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| focus()));
                if result.is_err()
                    && let Some(on_error) = &on_error
                {
                    on_error("focus");
                }
            });
            if self.dependencies.system.notify(&content, click).is_err()
                && let Some(on_error) = &self.dependencies.on_error
            {
                on_error("delivery");
            }
        }
    }
}

impl std::fmt::Debug for PairingRequestNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingRequestNotifier")
            .field("host_noun", &self.dependencies.host_noun)
            .finish_non_exhaustive()
    }
}

/// The plaintext a requester reads from an approved envelope after identity checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequestGrant {
    /// `instanceId`.
    pub instance_id: String,
    /// `deviceId`.
    pub device_id: String,
    /// `credential`.
    pub credential: String,
    /// `capabilities`.
    pub capabilities: Vec<String>,
    /// `displayName`.
    pub display_name: String,
    /// `caCertificateDerBase64`.
    pub ca_certificate_der_base64: Option<String>,
}

/// `openPeerPairingRequestGrant`: open the envelope with the requester's key and validate the
/// identity it connected to (`endpoint` / `serverSpkiSha256` when given).
pub fn open_pairing_request_grant(
    envelope: &PairingRequestEnvelope,
    request_id: &str,
    keys: &PairingRequestKeyPair,
    endpoint: Option<&str>,
    server_spki_sha256: Option<&str>,
) -> Result<PairingRequestGrant, String> {
    let plaintext =
        aiden_remote_crypto::open_pairing_request_envelope(envelope, request_id, &keys.public_key, &keys.private_key)
            .map_err(|error| error.to_string())?;
    let text = std::str::from_utf8(&plaintext).map_err(|_| "invalid grant".to_owned())?;
    let value = aiden_json::parse(text).map_err(|_| "invalid grant".to_owned())?;
    let object: &Object = value.as_object().ok_or_else(|| "invalid grant".to_owned())?;
    if object.get("kind").and_then(Value::as_str) != Some("aiden-pairing-grant-v1")
        || object.get("requestId").and_then(Value::as_str) != Some(request_id)
    {
        return Err("invalid grant".to_owned());
    }
    let exchange = object.get("exchange").and_then(Value::as_object).ok_or_else(|| "invalid grant".to_owned())?;
    if let Some(endpoint) = endpoint
        && exchange.get("endpoint").and_then(Value::as_str) != Some(endpoint)
    {
        return Err("this grant is for another endpoint".to_owned());
    }
    if let Some(spki) = server_spki_sha256
        && exchange.get("serverSpkiSha256").and_then(Value::as_str) != Some(spki)
    {
        return Err("this grant is for another server identity".to_owned());
    }
    let display_name = exchange.get("displayName").and_then(Value::as_str).unwrap_or_default().to_owned();
    crate::state::normalize_display_name(&display_name).map_err(|_| "display name".to_owned())?;
    Ok(PairingRequestGrant {
        instance_id: exchange.get("instanceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        device_id: exchange.get("deviceId").and_then(Value::as_str).unwrap_or_default().to_owned(),
        credential: exchange.get("credential").and_then(Value::as_str).unwrap_or_default().to_owned(),
        capabilities: exchange
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|values| values.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        display_name,
        ca_certificate_der_base64: object
            .get("trust")
            .and_then(Value::as_object)
            .and_then(|trust| trust.get("caCertificateDerBase64"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// `generatePairingRequestKeyPair` for a requester/test.
pub fn generate_requester_key_pair(random: &dyn RandomSource) -> HostResult<PairingRequestKeyPair> {
    aiden_remote_crypto::generate_pairing_request_key_pair(random).map_err(crypto_error)
}
