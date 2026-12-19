//! `aiden-remote-pairing.ts`: the five-minute pairing window, its one-time 256-bit secret, the
//! sealed manual-code bootstrap, and the per-source attempt budget.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use aiden_json::{Object, Value};
use aiden_remote_crypto::{CryptoError, RandomSource, constant_time_eq, encode_base64url};
use aiden_remote_proto::tokens::{BOT_CAPABILITIES, HOST_CAPABILITIES, LEGACY_CAPABILITIES, PROGRESS_CAPABILITIES};
use aiden_remote_proto::{Capability, ErrorCode};

use crate::error::{HostError, HostResult, ServiceError};
use crate::state::{DeviceProjection, DeviceType, IssueDeviceInput, IssuedCredential, StateRegistry};
use crate::util::{BoxFut, sha256};

/// `PAIRING_WINDOW_MS`.
pub const PAIRING_WINDOW_MS: i64 = 5 * 60_000;
/// `PAIRING_ATTEMPTS_PER_SOURCE`.
pub const PAIRING_ATTEMPTS_PER_SOURCE: usize = 10;
/// `PAIRING_RATE_WINDOW_MS`.
pub const PAIRING_RATE_WINDOW_MS: i64 = 60_000;
/// `MAX_RATE_LIMIT_SOURCES`.
pub const MAX_RATE_LIMIT_SOURCES: usize = 1_024;
const PROTOCOL_VERSION: f64 = 1.0;

/// The device registry the pairing window issues into.
pub trait PairingDevices: Send + Sync {
    /// `issueDevice`.
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>>;
    /// `revokeDevice`.
    fn revoke_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<bool>>;
    /// `listDevices` (optional: only for the paired-phone report).
    fn list_devices(&self) -> Option<BoxFut<'_, HostResult<Vec<DeviceProjection>>>> {
        None
    }
}

impl PairingDevices for StateRegistry {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        Box::pin(StateRegistry::issue_device(self, input))
    }

    fn revoke_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(StateRegistry::revoke_device(self, device_id))
    }

    fn list_devices(&self) -> Option<BoxFut<'_, HostResult<Vec<DeviceProjection>>>> {
        Some(Box::pin(StateRegistry::list_devices(self)))
    }
}

/// A shared registry already behind an `Arc` (the desktop's `Services::remote_state`) can be the
/// pairing service's device registry without moving it out of the app.
impl PairingDevices for Arc<StateRegistry> {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        Box::pin(StateRegistry::issue_device(self.as_ref(), input))
    }

    fn revoke_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(StateRegistry::revoke_device(self.as_ref(), device_id))
    }

    fn list_devices(&self) -> Option<BoxFut<'_, HostResult<Vec<DeviceProjection>>>> {
        Some(Box::pin(StateRegistry::list_devices(self.as_ref())))
    }
}

/// `AidenRemotePairingDependencies`.
#[derive(Clone)]
pub struct PairingDependencies {
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// `randomBytes(size)`.
    pub random: Arc<dyn RandomSource>,
}

/// Buckets a non-negative count the same way `aiden-analytics`'s `countBucket` does.
pub const fn count_bucket(count: usize) -> &'static str {
    match count {
        0 => "0",
        1 => "1",
        2..=3 => "2-3",
        4..=10 => "4-10",
        _ => "11+",
    }
}

/// The `phone_paired` analytics event payload (`transport` + bucketed `device_count`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonePairedEvent {
    /// `"lan"` or `"tailscale"`.
    pub transport: &'static str,
    /// Bucketed active phone count: `"0"`, `"1"`, `"2-3"`, `"4-10"`, or `"11+"`.
    pub device_count: &'static str,
}

/// Host analytics callback for `phone_paired`.
pub type PhonePairedReporter = Arc<dyn Fn(PhonePairedEvent) + Send + Sync>;

struct SeamState {
    reporter: Option<PhonePairedReporter>,
    generation: u64,
}

/// Host-neutral reporting seam for `phone_paired`, mirroring `analytics-report.ts`: captures the
/// active sender before the background device count runs so a replacement sender cannot inherit an
/// earlier pairing.
pub struct PhonePairedSeam {
    state: Mutex<SeamState>,
    generation: AtomicU64,
    in_flight: Mutex<usize>,
    notify: tokio::sync::Notify,
}

impl Default for PhonePairedSeam {
    fn default() -> Self {
        Self::new()
    }
}

impl PhonePairedSeam {
    /// Creates an empty seam with no active reporter.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SeamState { reporter: None, generation: 0 }),
            generation: AtomicU64::new(0),
            in_flight: Mutex::new(0),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Replaces the active reporter (matching `setAnalyticsReporter`).
    pub fn set_reporter(&self, next: Option<PhonePairedReporter>) {
        let mut state = guard(&self.state);
        state.reporter = next;
        state.generation += 1;
        self.generation.store(state.generation, Ordering::SeqCst);
    }

    /// Captures the active sender so a later `set_reporter` drops the delayed event.
    pub fn capture_reporter(self: &Arc<Self>) -> PhonePairedReporter {
        self.capture_if_set().unwrap_or_else(|| Arc::new(|_| {}))
    }

    fn capture_if_set(self: &Arc<Self>) -> Option<PhonePairedReporter> {
        let (current, generation) = {
            let state = guard(&self.state);
            let current = state.reporter.clone()?;
            (current, state.generation)
        };
        let seam = Arc::clone(self);
        Some(Arc::new(move |event| {
            let unchanged = seam.generation.load(Ordering::SeqCst) == generation
                && guard(&seam.state).reporter.as_ref().is_some_and(|now| Arc::ptr_eq(now, &current));
            if !unchanged {
                return;
            }
            let call = std::panic::AssertUnwindSafe(|| current(event));
            let _ignored = std::panic::catch_unwind(call);
        }))
    }

    fn start_in_flight(self: &Arc<Self>) -> InFlightGuard {
        *guard(&self.in_flight) += 1;
        InFlightGuard { seam: Arc::clone(self) }
    }

    /// Waits until every background `phone_paired` report started on this seam has finished.
    pub async fn settled(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *guard(&self.in_flight) == 0 {
                return;
            }
            notified.await;
        }
    }
}

struct InFlightGuard {
    seam: Arc<PhonePairedSeam>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut count = guard(&self.seam.in_flight);
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.seam.notify.notify_waiters();
        }
    }
}

static GLOBAL_PHONE_PAIRED_SEAM: LazyLock<Arc<PhonePairedSeam>> = LazyLock::new(|| Arc::new(PhonePairedSeam::new()));

/// Registers the process-wide `phone_paired` analytics sender.
pub fn set_phone_paired_reporter(next: Option<PhonePairedReporter>) {
    GLOBAL_PHONE_PAIRED_SEAM.set_reporter(next);
}

/// Captures the current process-wide `phone_paired` analytics sender.
pub fn capture_phone_paired_reporter() -> PhonePairedReporter {
    GLOBAL_PHONE_PAIRED_SEAM.capture_reporter()
}

/// Waits until every background `phone_paired` report on the global seam has settled.
pub async fn phone_paired_settled() {
    GLOBAL_PHONE_PAIRED_SEAM.settled().await;
}

/// Host policy hooks and observers.
#[derive(Clone)]
pub struct PairingHooks {
    /// `onStatusChanged`.
    pub on_status_changed: Arc<dyn Fn() + Send + Sync>,
    /// `displayName()`.
    pub display_name: Arc<dyn Fn() -> String + Send + Sync>,
    /// `botCapabilitiesSupported()`.
    pub bot_capabilities_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `hostCapabilitiesSupported()`.
    pub host_capabilities_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    /// `progressCapabilitySupported(capability)`.
    pub progress_capability_supported: Arc<dyn Fn(Capability) -> bool + Send + Sync>,
    /// `phone_paired` report: `(transport, phones in use)`. The analytics registry buckets it.
    pub phone_paired: Option<Arc<dyn Fn(&'static str, usize) + Send + Sync>>,
    /// Optional isolated seam for `phone_paired` reporting; defaults to the process-wide seam.
    pub analytics_seam: Option<Arc<PhonePairedSeam>>,
}

impl Default for PairingHooks {
    fn default() -> Self {
        Self {
            on_status_changed: Arc::new(|| {}),
            display_name: Arc::new(|| "Aiden Agent".to_owned()),
            bot_capabilities_supported: Arc::new(|| true),
            host_capabilities_supported: Arc::new(|| false),
            progress_capability_supported: Arc::new(|_| true),
            phone_paired: None,
            analytics_seam: None,
        }
    }
}

/// `"lan" | "tailscale"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingTransport {
    /// LAN.
    Lan,
    /// Tailscale.
    Tailscale,
}

impl PairingTransport {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
        }
    }
}

/// `AidenRemotePairingWindowStatus.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingState {
    /// `awaiting_scan`.
    AwaitingScan,
    /// `finishing`.
    Finishing,
    /// `failed`.
    Failed,
    /// `expired`.
    Expired,
}

/// `AidenRemotePairingWindowStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingStatus {
    /// Session id.
    pub session_id: String,
    /// State.
    pub state: PairingState,
    /// Issued device, once known.
    pub device_id: Option<String>,
}

/// `AidenRemoteDesktopPairing`.
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopPairing {
    /// Session id.
    pub session_id: String,
    /// `AidenRemotePairingBootstrap` (QR payload).
    pub bootstrap: Value,
    /// `XXXXX-XXXXX-XXXXX-XXXXX`.
    pub manual_code: String,
}

/// `AidenRemotePairingExchangeInput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExchangeInput {
    /// 43-character base64url secret.
    pub secret: String,
    /// Device name.
    pub device_name: String,
    /// Device type (never `agent`).
    pub device_type: DeviceType,
    /// Client version.
    pub client_version: String,
    /// `acceptsDisplayName: true`.
    pub accepts_display_name: bool,
    /// `acceptsBotCapabilities: true`.
    pub accepts_bot_capabilities: bool,
    /// `acceptsProgressCapabilities: true`.
    pub accepts_progress_capabilities: bool,
}

fn invalid_details() -> HostError {
    HostError::service(ErrorCode::InvalidRequest, "Pairing details are invalid.", 400)
}

fn bounded(value: Option<&Value>, maximum: usize) -> Option<String> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.chars().count() <= maximum).then(|| text.to_owned())
}

fn optional_flag(record: &Object, key: &str) -> Result<bool, HostError> {
    match record.get(key) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(invalid_details()),
    }
}

/// `parseAidenRemotePairingExchangeInput(value)`.
pub fn parse_exchange_input(value: &Value) -> Result<ExchangeInput, HostError> {
    const ALLOWED: [&str; 7] = [
        "secret",
        "deviceName",
        "deviceType",
        "clientVersion",
        "acceptsDisplayName",
        "acceptsBotCapabilities",
        "acceptsProgressCapabilities",
    ];
    let record = value.as_object().ok_or_else(invalid_details)?;
    if record.len() < 4
        || record.len() > ALLOWED.len()
        || record.iter().any(|(key, _)| !ALLOWED.contains(&key.as_str()))
    {
        return Err(invalid_details());
    }
    let secret = record.get("secret").and_then(Value::as_str).ok_or_else(invalid_details)?;
    if secret.len() != 43 || !secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(invalid_details());
    }
    let device_name = bounded(record.get("deviceName"), 80).ok_or_else(invalid_details)?;
    let device_type = record
        .get("deviceType")
        .and_then(Value::as_str)
        .and_then(DeviceType::parse)
        .filter(|t| *t != DeviceType::Agent)
        .ok_or_else(invalid_details)?;
    let client_version = bounded(record.get("clientVersion"), 40).ok_or_else(invalid_details)?;
    Ok(ExchangeInput {
        secret: secret.to_owned(),
        device_name,
        device_type,
        client_version,
        accepts_display_name: optional_flag(record, "acceptsDisplayName")?,
        accepts_bot_capabilities: optional_flag(record, "acceptsBotCapabilities")?,
        accepts_progress_capabilities: optional_flag(record, "acceptsProgressCapabilities")?,
    })
}

struct Window {
    session_id: String,
    secret_digest: [u8; 32],
    endpoint: String,
    transport: PairingTransport,
    server_spki_sha256: String,
    expires_at: i64,
    consumed: bool,
    cancelled: bool,
    issued_device_id: Option<String>,
    issuance_failed: bool,
    manual_code_key: aiden_remote_crypto::ManualPairingKey,
    manual_salt: Vec<u8>,
    manual_bootstrap: Option<Value>,
}

impl Window {
    fn erase_manual_key_material(&mut self) {
        self.manual_code_key.iter_mut().for_each(|b| *b = 0);
        self.manual_salt.iter_mut().for_each(|b| *b = 0);
    }
}

type WindowCell = Arc<Mutex<Window>>;

struct Inner {
    window: Option<WindowCell>,
    attempts: HashMap<String, Vec<i64>>,
}

/// `AidenRemotePairingService`.
pub struct PairingService {
    instance_id: String,
    devices: Arc<dyn PairingDevices>,
    deps: PairingDependencies,
    hooks: PairingHooks,
    inner: Arc<Mutex<Inner>>,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn closed() -> HostError {
    HostError::service(ErrorCode::PairingClosed, "Open a new pairing window in Aiden Settings.", 403)
}

fn expired() -> HostError {
    HostError::service(ErrorCode::PairingExpired, "This pairing code expired. Open a new pairing window.", 403)
}

fn already_used() -> HostError {
    HostError::service(ErrorCode::PairingAlreadyUsed, "This pairing code was already used.", 409)
}

fn rate_limited() -> HostError {
    ServiceError::new(ErrorCode::RateLimited, "Too many pairing attempts. Try again shortly.", 429)
        .retryable()
        .detail("retryAfterSeconds", 60)
        .into()
}

fn crypto(error: CryptoError) -> HostError {
    HostError::msg(error.to_string())
}

fn iso(ms: i64) -> String {
    aiden_remote_proto::time::iso_millis(ms).unwrap_or_default()
}

fn is_spki_pin(value: &str) -> bool {
    value.strip_prefix("sha256/").is_some_and(|rest| {
        rest.len() == 44
            && rest.ends_with('=')
            && rest[..43].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    })
}

impl PairingService {
    /// `new AidenRemotePairingService(instanceId, devices, dependencies, …hooks)`.
    pub fn new(
        instance_id: &str,
        devices: Arc<dyn PairingDevices>,
        deps: PairingDependencies,
        hooks: PairingHooks,
    ) -> Self {
        Self {
            instance_id: instance_id.to_owned(),
            devices,
            deps,
            hooks,
            inner: Arc::new(Mutex::new(Inner { window: None, attempts: HashMap::new() })),
        }
    }

    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn random(&self, size: usize) -> HostResult<Vec<u8>> {
        self.deps.random.bytes(size).map_err(crypto)
    }

    fn changed(&self) {
        (self.hooks.on_status_changed)();
    }

    fn current(&self) -> Option<WindowCell> {
        guard(&self.inner).window.clone()
    }

    fn is_current(&self, cell: &WindowCell) -> bool {
        guard(&self.inner).window.as_ref().is_some_and(|w| Arc::ptr_eq(w, cell))
    }

    /// `begin(endpoint, serverSpkiSha256, transport)`.
    pub fn begin(
        &self,
        endpoint: &str,
        server_spki_sha256: &str,
        transport: PairingTransport,
    ) -> HostResult<DesktopPairing> {
        aiden_remote_proto::endpoint::assert_endpoint(endpoint).map_err(|e| HostError::msg(e.to_string()))?;
        if !is_spki_pin(server_spki_sha256) {
            return Err(HostError::msg("Aiden Remote server fingerprint is invalid."));
        }
        if let Some(previous) = self.current() {
            let mut previous = guard(&previous);
            previous.cancelled = true;
            previous.erase_manual_key_material();
        }
        let secret = encode_base64url(&self.random(32)?);
        let manual_code = aiden_remote_crypto::encode_crockford_base32(
            &self.random(13)?,
            aiden_remote_crypto::MANUAL_PAIRING_CODE_CHARACTERS,
        )
        .map_err(crypto)?;
        let session_id = format!("pairing_{}", encode_base64url(&self.random(24)?));
        let expires_at = self.now() + PAIRING_WINDOW_MS;
        let manual_salt = self.random(aiden_remote_crypto::MANUAL_PAIRING_SALT_BYTES)?;
        let manual_code_key = aiden_remote_crypto::derive_manual_pairing_key(&manual_code, &manual_salt, &session_id);
        let window = Window {
            session_id: session_id.clone(),
            secret_digest: sha256(secret.as_bytes()),
            endpoint: endpoint.to_owned(),
            transport,
            server_spki_sha256: server_spki_sha256.to_owned(),
            expires_at,
            consumed: false,
            cancelled: false,
            issued_device_id: None,
            issuance_failed: false,
            manual_code_key,
            manual_salt,
            manual_bootstrap: None,
        };
        guard(&self.inner).window = Some(Arc::new(Mutex::new(window)));
        self.changed();
        let mut bootstrap = Object::new();
        bootstrap.insert("protocolVersion", PROTOCOL_VERSION.into());
        bootstrap.insert("instanceId", self.instance_id.as_str().into());
        bootstrap.insert("endpoint", endpoint.into());
        bootstrap.insert("serverSpkiSha256", server_spki_sha256.into());
        bootstrap.insert("secret", secret.into());
        bootstrap.insert("expiresAt", iso(expires_at).into());
        Ok(DesktopPairing {
            session_id,
            bootstrap: Value::Object(bootstrap),
            manual_code: aiden_remote_crypto::format_manual_pairing_code(&manual_code),
        })
    }

    /// `sealManualPayload(sessionId, payload)`.
    pub fn seal_manual_payload(&self, session_id: &str, payload: &str) -> HostResult<Value> {
        let cell = self
            .current()
            .filter(|w| guard(w).session_id == session_id)
            .ok_or_else(|| HostError::msg("The pairing window changed before its manual payload was prepared."))?;
        let mut window = guard(&cell);
        if window.manual_bootstrap.is_some() {
            return Err(HostError::msg("The manual pairing payload is already prepared."));
        }
        let expires_at = iso(window.expires_at);
        let sealed = aiden_remote_crypto::seal_manual_pairing_bootstrap(
            &window.manual_code_key,
            &window.manual_salt,
            session_id,
            &expires_at,
            payload,
            self.deps.random.as_ref(),
        )
        .map_err(|error| match error {
            CryptoError::ManualPayloadSize => HostError::msg("Aiden Remote pairing payload is too large."),
            other => crypto(other),
        })?;
        let value = aiden_json::json!({
            "kind": sealed.kind,
            "protocolVersion": PROTOCOL_VERSION,
            "sessionId": sealed.session_id,
            "expiresAt": sealed.expires_at,
            "salt": sealed.salt,
            "nonce": sealed.nonce,
            "ciphertext": sealed.ciphertext,
            "tag": sealed.tag,
        });
        window.manual_bootstrap = Some(value.clone());
        window.erase_manual_key_material();
        Ok(value)
    }

    /// `manualBootstrap()`.
    pub fn manual_bootstrap(&self) -> HostResult<Value> {
        let cell = self.current().ok_or_else(closed)?;
        let window = guard(&cell);
        if self.now() >= window.expires_at {
            drop(window);
            self.changed();
            return Err(expired());
        }
        if window.consumed {
            return Err(already_used());
        }
        window.manual_bootstrap.clone().ok_or_else(|| {
            ServiceError::new(
                ErrorCode::PairingClosed,
                "The manual pairing payload is unavailable. Open a new pairing window.",
                503,
            )
            .retryable()
            .into()
        })
    }

    /// `close(sessionId?)`.
    pub fn close(&self, session_id: Option<&str>) -> bool {
        let Some(cell) = self.current() else { return false };
        {
            let mut window = guard(&cell);
            if session_id.is_some_and(|id| id != window.session_id) {
                return false;
            }
            window.cancelled = true;
            window.erase_manual_key_material();
        }
        {
            let mut inner = guard(&self.inner);
            if inner.window.as_ref().is_some_and(|w| Arc::ptr_eq(w, &cell)) {
                inner.window = None;
            }
        }
        self.changed();
        true
    }

    /// `admissionWindow()`: main-owned admission authority.
    pub fn admission_window(&self) -> Option<(String, i64)> {
        let cell = self.current()?;
        if self.status()?.state != PairingState::AwaitingScan {
            return None;
        }
        let window = guard(&cell);
        Some((window.session_id.clone(), window.expires_at))
    }

    /// `status()`.
    pub fn status(&self) -> Option<PairingStatus> {
        let cell = self.current()?;
        let window = guard(&cell);
        let status = |state, device_id: Option<String>| PairingStatus {
            session_id: window.session_id.clone(),
            state,
            device_id,
        };
        Some(if let Some(device) = &window.issued_device_id {
            status(PairingState::Finishing, Some(device.clone()))
        } else if window.issuance_failed {
            status(PairingState::Failed, None)
        } else if window.consumed {
            status(PairingState::Finishing, None)
        } else if self.now() >= window.expires_at {
            status(PairingState::Expired, None)
        } else {
            status(PairingState::AwaitingScan, None)
        })
    }

    fn admit_attempt(&self, source: &str) -> HostResult<()> {
        let now = self.now();
        let cutoff = now - PAIRING_RATE_WINDOW_MS;
        let mut inner = guard(&self.inner);
        inner.attempts.retain(|_, stamps| {
            stamps.retain(|stamp| *stamp > cutoff);
            !stamps.is_empty()
        });
        if !inner.attempts.contains_key(source) && inner.attempts.len() >= MAX_RATE_LIMIT_SOURCES {
            return Err(rate_limited());
        }
        let stamps = inner.attempts.entry(source.to_owned()).or_default();
        if stamps.len() >= PAIRING_ATTEMPTS_PER_SOURCE {
            return Err(rate_limited());
        }
        stamps.push(now);
        Ok(())
    }

    fn capabilities_for(&self, input: &ExchangeInput, accepts_bots: bool) -> Vec<Capability> {
        let mut capabilities = LEGACY_CAPABILITIES.to_vec();
        if accepts_bots {
            capabilities.extend_from_slice(BOT_CAPABILITIES);
        }
        if input.accepts_progress_capabilities {
            capabilities.extend(
                PROGRESS_CAPABILITIES.iter().copied().filter(|c| (self.hooks.progress_capability_supported)(*c)),
            );
            if input.device_type.is_desktop() && (self.hooks.host_capabilities_supported)() {
                capabilities.extend_from_slice(HOST_CAPABILITIES);
            }
        }
        capabilities
    }

    /// `exchange(value, source)`: consumes the window synchronously, then issues the device.
    pub async fn exchange(&self, value: &Value, source: &str) -> HostResult<Value> {
        let input = match parse_exchange_input(value) {
            Ok(input) => input,
            Err(error) => {
                self.admit_attempt(source)?;
                return Err(error);
            }
        };
        let current = self.current();
        let now = self.now();
        let digest = sha256(input.secret.as_bytes());
        let (secret_matches, valid_proof) = current.as_ref().map_or((false, false), |cell| {
            let window = guard(cell);
            let matches = constant_time_eq(&window.secret_digest, &digest);
            (matches, !window.cancelled && !window.consumed && now < window.expires_at && matches)
        });
        // A valid, active proof bypasses the anonymous failure budget.
        if !valid_proof {
            self.admit_attempt(source)?;
        }
        let cell = current.ok_or_else(closed)?;
        {
            let mut window = guard(&cell);
            if window.cancelled {
                return Err(closed());
            }
            if now >= window.expires_at {
                drop(window);
                self.changed();
                return Err(expired());
            }
            if window.consumed {
                return Err(already_used());
            }
            if !secret_matches {
                return Err(HostError::service(
                    ErrorCode::AuthenticationRequired,
                    "The pairing code is not valid.",
                    401,
                ));
            }
            // Consume before any durable work: the secret can never become reusable.
            window.consumed = true;
        }
        self.changed();
        let accepts_bots = input.accepts_bot_capabilities && (self.hooks.bot_capabilities_supported)();
        let authorize = {
            let inner = Arc::clone(&self.inner);
            let cell = Arc::clone(&cell);
            Box::new(move || {
                guard(&inner).window.as_ref().is_some_and(|w| Arc::ptr_eq(w, &cell)) && !guard(&cell).cancelled
            })
        };
        let issued = self
            .devices
            .issue_device(IssueDeviceInput {
                name: input.device_name.clone(),
                device_type: Some(input.device_type),
                client_version: input.client_version.clone(),
                capabilities: Some(self.capabilities_for(&input, accepts_bots)),
                accepts_bot_capabilities: accepts_bots,
                accepts_progress_capabilities: input.accepts_progress_capabilities,
                authorize_commit: Some(authorize),
            })
            .await;
        let still_open = self.is_current(&cell) && !guard(&cell).cancelled;
        let issued = match issued {
            Ok(issued) if still_open => issued,
            Ok(issued) => {
                // The window closed after the record committed: the credential never leaves.
                let _ignored = self.devices.revoke_device(&issued.device.id).await;
                return Err(HostError::service(
                    ErrorCode::PairingClosed,
                    "This pairing window was closed before the device was created.",
                    403,
                ));
            }
            Err(error) => {
                if still_open {
                    guard(&cell).issuance_failed = true;
                    self.changed();
                }
                return Err(error);
            }
        };
        let (endpoint, spki, transport) = {
            let mut window = guard(&cell);
            window.issued_device_id = Some(issued.device.id.clone());
            (window.endpoint.clone(), window.server_spki_sha256.clone(), window.transport)
        };
        self.changed();
        self.report_phone_paired(input.device_type, transport).await;
        let mut response = Object::new();
        response.insert("protocolVersion", PROTOCOL_VERSION.into());
        response.insert("instanceId", self.instance_id.as_str().into());
        response.insert("deviceId", issued.device.id.as_str().into());
        response.insert("credential", issued.credential.as_str().into());
        response.insert(
            "capabilities",
            Value::Array(issued.device.capabilities.iter().map(|c| Value::from(c.as_str())).collect()),
        );
        response.insert("endpoint", endpoint.into());
        response.insert("serverSpkiSha256", spki.into());
        if input.accepts_display_name {
            response.insert("displayName", (self.hooks.display_name)().into());
        }
        Ok(Value::Object(response))
    }

    /// A Mac or Linux client reports its own side; the phone count is read in the background so
    /// pairing never waits on it.
    async fn report_phone_paired(&self, device_type: DeviceType, transport: PairingTransport) {
        if device_type.is_desktop() {
            return;
        }
        let seam = self.hooks.analytics_seam.as_ref().unwrap_or(&GLOBAL_PHONE_PAIRED_SEAM);
        let captured = seam.capture_if_set();
        let hook = self.hooks.phone_paired.clone();
        if captured.is_none() && hook.is_none() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let in_flight = seam.start_in_flight();
        let devices = Arc::clone(&self.devices);
        handle.spawn(async move {
            let _guard = in_flight;
            let phones = match devices.list_devices() {
                Some(listing) => match listing.await {
                    Ok(devices) => {
                        devices.iter().filter(|d| d.revoked_at.is_none() && !d.device_type.is_desktop()).count()
                    }
                    Err(_) => return,
                },
                None => 0,
            };
            if let Some(report) = hook {
                report(transport.as_str(), phones);
            }
            if let Some(report) = captured {
                report(PhonePairedEvent { transport: transport.as_str(), device_count: count_bucket(phones) });
            }
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "TS vector replay")]
mod ts_vectors {
    use std::sync::{Arc, Mutex};

    use aiden_json::{Value, json};
    use aiden_remote_crypto::{CryptoError, RandomSource};

    use super::{PairingDependencies, PairingDevices, PairingHooks, PairingService, PairingTransport};
    use crate::HostResult;
    use crate::state::{IssueDeviceInput, IssuedCredential};
    use crate::util::BoxFut;

    /// Replays the exact `randomBytes` calls the TS service made.
    struct Replay(Mutex<Vec<Vec<u8>>>);

    impl RandomSource for Replay {
        fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
            let next = self.0.lock().unwrap().remove(0);
            assert_eq!(next.len(), buf.len(), "the Rust service asks for the same sizes in the same order");
            buf.copy_from_slice(&next);
            Ok(())
        }
    }

    struct Unused;

    impl PairingDevices for Unused {
        fn issue_device(&self, _input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
            unreachable!("vectors never exchange")
        }

        fn revoke_device<'a>(&'a self, _device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
            unreachable!("vectors never revoke")
        }
    }

    fn hex(value: &str) -> Vec<u8> {
        (0..value.len()).step_by(2).map(|i| u8::from_str_radix(&value[i..i + 2], 16).unwrap()).collect()
    }

    /// The manual pairing window (`begin` + `sealManualPayload`) reproduces the TS bytes for each
    /// recorded random stream (`rust/parity/fixtures/remote-foundation/crypto-vectors.json`).
    #[test]
    fn manual_pairing_window_matches_the_ts_vectors() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../parity/fixtures/remote-foundation/crypto-vectors.json");
        let vectors = aiden_json::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let now = aiden_remote_proto::time::parse_rfc3339("2026-08-21T17:00:00.000Z", "now").unwrap();
        let manual = vectors.get("manual").and_then(Value::as_array).unwrap();
        assert!(!manual.is_empty());
        for vector in manual {
            let calls = vector.get("randomCalls").and_then(Value::as_array).unwrap();
            let random = Replay(Mutex::new(calls.iter().map(|c| hex(c.as_str().unwrap())).collect()));
            let service = PairingService::new(
                "instance_fixture_01",
                Arc::new(Unused),
                PairingDependencies { now: Arc::new(move || now), random: Arc::new(random) },
                PairingHooks::default(),
            );
            let opened = service
                .begin(
                    "https://aiden-fixture.example.test/api/aiden/v1",
                    "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                    PairingTransport::Lan,
                )
                .unwrap();
            assert_eq!(Some(opened.session_id.as_str()), vector.get("sessionId").and_then(Value::as_str));
            assert_eq!(Some(opened.manual_code.as_str()), vector.get("manualCode").and_then(Value::as_str));
            let payload = aiden_json::to_string(
                &json!({ "kind": "aiden-pairing-v1", "bootstrap": opened.bootstrap, "trust": { "mode": "system" } }),
            );
            assert_eq!(Some(payload.as_str()), vector.get("payload").and_then(Value::as_str));
            let sealed = service.seal_manual_payload(&opened.session_id, &payload).unwrap();
            assert_eq!(aiden_json::to_string(&sealed), aiden_json::to_string(vector.get("bootstrap").unwrap()));
        }
    }
}
