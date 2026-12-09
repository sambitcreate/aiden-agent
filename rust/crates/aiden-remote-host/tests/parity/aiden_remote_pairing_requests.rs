//! port-of: main/services/aiden-remote-pairing-requests.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "the parity harness fails loudly")]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_crypto::{
    OsRandom, RandomSource, decode_base64url_exact, pairing_request_commitment, pairing_request_match_code,
};
use aiden_remote_host::pairing::{PairingDependencies, PairingHooks, PairingService, PairingTransport};
use aiden_remote_host::pairing_requests::{
    PairingAdmissionWindow, PairingRequestContext, PairingRequestDecision, PairingRequestDependencies,
    PairingRequestDeviceType, PairingRequestService, PairingRequestState, PairingRequestTransport,
    PairingRequestTransportIdentity, PairingRequestTrust, open_pairing_request_grant,
};
use aiden_remote_host::state::{
    DeviceType, StateHostPolicy, StateRegistry, StateStorage, create_default_state, normalize_display_name,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};

const SPKI: &str = "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
const ENDPOINT: &str = "https://studio.example-tailnet.ts.net/api/aiden/v1";

fn identity() -> PairingRequestTransportIdentity {
    PairingRequestTransportIdentity {
        endpoint: ENDPOINT.to_owned(),
        server_spki_sha256: SPKI.to_owned(),
        trust: PairingRequestTrust::System,
    }
}

struct TestClock {
    current: Mutex<i64>,
    timers: Mutex<Vec<(u64, i64, Arc<dyn Fn() + Send + Sync>)>>,
    next_id: Mutex<u64>,
}

impl TestClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            current: Mutex::new(1_800_000_000_000),
            timers: Mutex::new(Vec::new()),
            next_id: Mutex::new(1),
        })
    }

    fn now(&self) -> i64 {
        *self.current.lock().unwrap()
    }

    fn now_fn(self: &Arc<Self>) -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let clock = self.clone();
        Arc::new(move || clock.now())
    }

    fn schedule(self: &Arc<Self>, delay_ms: i64, callback: Arc<dyn Fn() + Send + Sync>) -> Box<dyn Fn() + Send + Sync> {
        let at = self.now() + delay_ms;
        let mut next_id = self.next_id.lock().unwrap();
        let id = *next_id;
        *next_id += 1;
        self.timers.lock().unwrap().push((id, at, callback));
        let clock = self.clone();
        Box::new(move || clock.timers.lock().unwrap().retain(|(timer_id, _, _)| *timer_id != id))
    }

    fn schedule_fn(self: &Arc<Self>) -> aiden_remote_host::pairing_requests::PairingRequestSchedule {
        let clock = self.clone();
        Arc::new(move |delay_ms, callback| clock.schedule(delay_ms, callback))
    }

    async fn advance(&self, ms: i64) {
        *self.current.lock().unwrap() += ms;
        loop {
            let index = {
                let timers = self.timers.lock().unwrap();
                let now = self.now();
                timers
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, at, _))| *at <= now)
                    .min_by_key(|(_, (_, at, _))| *at)
                    .map(|(index, _)| index)
            };
            let Some(index) = index else { break };
            let callback = {
                let mut timers = self.timers.lock().unwrap();
                timers.remove(index).2
            };
            callback();
        }
        flush().await;
    }
}

async fn flush() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

struct GateStorage {
    stored: Mutex<Value>,
    fail_next: AtomicBool,
    gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

impl StateStorage for GateStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { Ok(self.stored.lock().unwrap().clone()) })
    }

    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            let gate = self.gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                let permit = gate.acquire().await.unwrap();
                permit.forget();
            }
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(HostError::msg("disk unavailable"));
            }
            *self.stored.lock().unwrap() = document;
            Ok(())
        })
    }
}

struct Policy;

impl StateHostPolicy for Policy {
    fn bot_capabilities_supported(&self) -> bool {
        true
    }
}

struct Harness {
    clock: Arc<TestClock>,
    storage: Arc<GateStorage>,
    registry: Arc<StateRegistry>,
    service: PairingRequestService,
    instance_id: String,
}

struct HarnessOptions {
    accepting: Option<Arc<AtomicBool>>,
    window: Option<Arc<Mutex<Option<PairingAdmissionWindow>>>>,
    window_follows_clock: bool,
    resolve: Option<Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>>,
    display_name: Option<Arc<Mutex<String>>>,
    display_name_fn: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    host_capabilities: bool,
    progress: Option<Arc<dyn Fn(Capability) -> bool + Send + Sync>>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            accepting: None,
            window: None,
            window_follows_clock: true,
            resolve: None,
            display_name: None,
            display_name_fn: None,
            host_capabilities: true,
            progress: None,
        }
    }
}

fn harness(options: HarnessOptions) -> Harness {
    harness_with_clock(TestClock::new(), options)
}

fn harness_with_clock(clock: Arc<TestClock>, options: HarnessOptions) -> Harness {
    let mut random = |size: usize| vec![9_u8; size];
    let document = create_default_state(&mut random, None, None).unwrap();
    let instance_id = document.instance_id.clone();
    let storage = Arc::new(GateStorage {
        stored: Mutex::new(document.to_value()),
        fail_next: AtomicBool::new(false),
        gate: Mutex::new(None),
    });
    let deps = Arc::new(crate::support::TestDeps::new(clock.now(), None));
    let registry = Arc::new(StateRegistry::new(storage.clone(), deps, Arc::new(Policy)));
    let accepting = options.accepting.unwrap_or_else(|| Arc::new(AtomicBool::new(true)));
    let window = match options.window {
        Some(window) => window,
        None => Arc::new(Mutex::new(Some(PairingAdmissionWindow {
            id: "test-host-window".to_owned(),
            expires_at: i64::MAX,
        }))),
    };
    let window_follows_clock = options.window_follows_clock;
    let resolve = options.resolve.unwrap_or_else(|| Arc::new(Mutex::new(None)));
    let display_name_fn = options.display_name_fn.unwrap_or_else(|| {
        let display_name = options.display_name.unwrap_or_else(|| Arc::new(Mutex::new("Studio Mac".to_owned())));
        Arc::new(move || display_name.lock().unwrap().clone())
    });
    let devices: Arc<dyn aiden_remote_host::pairing::PairingDevices> = Arc::new(registry.clone());
    let clock_for_window = clock.clone();
    let window_for_admission = window.clone();
    let resolve_for_dependency = resolve.clone();
    let changes_for_dependency = Arc::new(AtomicUsize::new(0));
    let accepting_for_dependency = accepting.clone();
    let host_capabilities = options.host_capabilities;
    let progress = options.progress;
    let service = PairingRequestService::new(PairingRequestDependencies {
        instance_id: instance_id.clone(),
        devices,
        accepting: {
            let accepting = accepting_for_dependency.clone();
            Arc::new(move || accepting.load(Ordering::SeqCst))
        },
        admission: Arc::new(move || {
            let mut window = window_for_admission.lock().unwrap().clone();
            if window_follows_clock
                && let Some(current) = window.as_mut()
                && current.expires_at == i64::MAX
            {
                current.expires_at = clock_for_window.now() + 300_000;
            }
            window
        }),
        resolve_transport: Arc::new(move |transport| {
            let resolve = resolve_for_dependency.clone();
            Box::pin(async move {
                let receiver = resolve.lock().unwrap().take();
                if let Some(receiver) = receiver {
                    let _ = receiver.await;
                }
                let _ = transport;
                Ok::<PairingRequestTransportIdentity, String>(identity())
            })
        }),
        display_name: display_name_fn,
        bot_capabilities_supported: Arc::new(|| true),
        host_capabilities_supported: Arc::new(move || host_capabilities),
        progress_capability_supported: progress,
        on_changed: {
            let changes = changes_for_dependency.clone();
            Some(Arc::new(move || {
                changes.fetch_add(1, Ordering::SeqCst);
            }))
        },
        now: clock.now_fn(),
        random: Arc::new(OsRandom),
        schedule: Some(clock.schedule_fn()),
        poll_timeout_ms: None,
    });
    Harness { clock, storage, registry, service, instance_id }
}

impl Harness {
    fn hold_saves(&self) -> Arc<tokio::sync::Semaphore> {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self.storage.gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    fn fail_next_save(&self) {
        self.storage.fail_next.store(true, Ordering::SeqCst);
    }

    async fn stored(&self) -> aiden_remote_host::state::StateDocument {
        self.registry.snapshot().await.unwrap()
    }

    async fn live_devices(&self) -> usize {
        self.stored().await.devices.iter().filter(|device| device.revoked_at.is_none()).count()
    }
}

const DEFAULT_SOURCE: &str = "100.64.0.20";

fn context(source: &str, transport: PairingRequestTransport) -> PairingRequestContext {
    PairingRequestContext { source: source.to_owned(), transport }
}

fn default_context() -> PairingRequestContext {
    context(DEFAULT_SOURCE, PairingRequestTransport::Tailscale)
}

fn requester_key() -> aiden_remote_crypto::PairingRequestKeyPair {
    aiden_remote_host::pairing_requests::generate_requester_key_pair(&OsRandom).unwrap()
}

fn requester_nonce() -> Vec<u8> {
    OsRandom.bytes(32).unwrap()
}

async fn open(
    service: &PairingRequestService,
    context: PairingRequestContext,
    device_name: &str,
) -> (
    aiden_remote_crypto::PairingRequestKeyPair,
    aiden_remote_host::pairing_requests::PairingRequestCreated,
    Vec<u8>,
    String,
) {
    let keys = requester_key();
    let created = service
        .create(
            &json!({ "deviceName": device_name, "deviceType": "mac", "publicKey": keys.public_key, "clientVersion": "0.52.0" }),
            &context,
        )
        .await
        .unwrap();
    let nonce = requester_nonce();
    let host_nonce = service
        .reveal(&created.request_id, Some(&created.poll_secret), &json!({ "requesterNonce": base64url(&nonce) }))
        .unwrap();
    let host_nonce_bytes = decode_base64url_exact(&host_nonce, 32).unwrap();
    let match_code = pairing_request_match_code(&aiden_remote_crypto::MatchCodeInput {
        requester_public_key: &keys.public_key,
        server_spki_sha256: SPKI,
        request_id: &created.request_id,
        requester_nonce: nonce.as_slice().into(),
        host_nonce: host_nonce_bytes.as_slice().into(),
    })
    .unwrap();
    (keys, created, host_nonce_bytes, match_code)
}

fn base64url(bytes: &[u8]) -> String {
    aiden_remote_crypto::encode_base64url(bytes)
}

fn assert_error(error: HostError, code: ErrorCode, status: Option<u16>) {
    assert_eq!(error.code(), Some(code), "{error}");
    if let Some(status) = status {
        assert_eq!(error.as_service_error().status, status, "{error}");
    }
}

/// ts: a host window is required and renewal cannot admit an in-flight create
#[tokio::test]
async fn a_host_window_is_required_and_renewal_cannot_admit_an_in_flight_create() {
    let window = Arc::new(Mutex::new(None::<PairingAdmissionWindow>));
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let resolve = Arc::new(Mutex::new(Some(receiver)));
    let harness = harness(HarnessOptions {
        window: Some(window.clone()),
        resolve: Some(resolve),
        window_follows_clock: false,
        ..HarnessOptions::default()
    });
    let service = &harness.service;
    assert!(!service.accepting());
    let body = json!({ "deviceName": "Desk", "deviceType": "mac", "publicKey": requester_key().public_key });
    assert_error(service.create(&body, &default_context()).await.unwrap_err(), ErrorCode::PairingClosed, Some(403));
    *window.lock().unwrap() = Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at: i64::MAX });
    let creating = {
        let service = service.clone();
        let body = body.clone();
        tokio::spawn(async move { service.create(&body, &default_context()).await })
    };
    flush().await;
    *window.lock().unwrap() = Some(PairingAdmissionWindow { id: "second".to_owned(), expires_at: i64::MAX });
    let _ = sender.send(());
    assert_error(creating.await.unwrap().unwrap_err(), ErrorCode::PairingClosed, Some(403));
    assert!(service.list().is_empty());
    assert_eq!(harness.live_devices().await, 0);
}

/// ts: host window ${boundary} fences reveal, Allow and pending credential publication
#[tokio::test]
async fn host_window_boundaries_fence_reveal_allow_and_pending_credential_publication() {
    for boundary in ["close", "renew", "expire"] {
        let window =
            Arc::new(Mutex::new(Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at: i64::MAX })));
        let harness = harness(HarnessOptions {
            window: Some(window.clone()),
            window_follows_clock: false,
            ..HarnessOptions::default()
        });
        let service = harness.service.clone();
        let (_keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
        let gate = harness.hold_saves();
        let deciding = {
            let service = service.clone();
            let request_id = created.request_id.clone();
            tokio::spawn(async move { service.respond(&request_id, PairingRequestDecision::Allow).await })
        };
        flush().await;
        if boundary == "expire" {
            // The Add device window expires earlier than this request's own TTL.
            *window.lock().unwrap() = None;
            harness.clock.advance(1).await;
        } else {
            *window.lock().unwrap() = if boundary == "renew" {
                Some(PairingAdmissionWindow { id: "second".to_owned(), expires_at: i64::MAX })
            } else {
                None
            };
        }
        assert!(service.list().is_empty(), "{boundary}");
        gate.add_permits(1_000);
        let decision = deciding.await.unwrap().unwrap().unwrap();
        assert_eq!(decision.state, PairingRequestState::Cancelled, "{boundary}");
        assert_eq!(harness.live_devices().await, 0, "{boundary}");
        let status = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap();
        assert!(status.envelope.is_none(), "{boundary}");
        assert!(
            service
                .reveal(
                    &created.request_id,
                    Some(&created.poll_secret),
                    &json!({ "requesterNonce": base64url(&requester_nonce()) })
                )
                .is_err(),
            "{boundary}"
        );
    }
}

/// rust-only: a credential issued behind a closed host window whose revocation fails is kept as
/// orphaned and revoked again by close(), as TS `revokeIssued` does on every fence path.
#[tokio::test]
async fn a_fenced_grant_whose_revocation_fails_is_revoked_again_on_close() {
    let window = Arc::new(Mutex::new(Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at: i64::MAX })));
    let harness = harness(HarnessOptions {
        window: Some(window.clone()),
        window_follows_clock: false,
        ..HarnessOptions::default()
    });
    let service = harness.service.clone();
    let (_keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    let gate = harness.hold_saves();
    let deciding = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        tokio::spawn(async move { service.respond(&request_id, PairingRequestDecision::Allow).await })
    };
    flush().await;
    *window.lock().unwrap() = None;
    // The device is issued, then the fence refuses it and its revocation hits a failing disk.
    gate.add_permits(1);
    flush().await;
    harness.fail_next_save();
    gate.add_permits(1_000);
    let decision = deciding.await.unwrap().unwrap().unwrap();
    assert_eq!(decision.state, PairingRequestState::Cancelled);
    assert_eq!(harness.live_devices().await, 1, "the failed revocation left the issued device");
    service.close().await;
    assert_eq!(harness.live_devices().await, 0, "close() retries the orphaned revocation");
}

/// ts: the request expires with its host window even during long polling
#[tokio::test]
async fn the_request_expires_with_its_host_window_even_during_long_polling() {
    let window = Arc::new(Mutex::new(Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at: i64::MAX })));
    let harness = harness(HarnessOptions {
        window: Some(window.clone()),
        window_follows_clock: false,
        ..HarnessOptions::default()
    });
    let service = harness.service.clone();
    let expires_at = harness.clock.now() + 100;
    *window.lock().unwrap() = Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at });
    let (_keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    assert_eq!(aiden_remote_host::pairing_requests::iso_millis(expires_at), created.expires_at);
    let polling = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    flush().await;
    harness.clock.advance(100).await;
    assert_eq!(polling.await.unwrap().unwrap().state, PairingRequestState::Expired);
    assert!(service.list().is_empty());
    assert_eq!(
        service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Expired
    );
    assert_eq!(harness.live_devices().await, 0);
}

/// ts: expiry during envelope construction rolls back the credential before publishing a grant
#[tokio::test]
async fn expiry_during_envelope_construction_rolls_back_the_credential_before_publishing_a_grant() {
    let clock = TestClock::new();
    let expires_at = clock.now() + 100;
    let window = Arc::new(Mutex::new(Some(PairingAdmissionWindow { id: "first".to_owned(), expires_at })));
    let display_clock = clock.clone();
    let harness = harness_with_clock(
        clock,
        HarnessOptions {
            window: Some(window),
            window_follows_clock: false,
            display_name_fn: Some(Arc::new(move || {
                // Envelope construction reads the display name; move the clock past the window
                // there, exactly where the TS test advances it.
                *display_clock.current.lock().unwrap() = expires_at;
                "Studio Mac".to_owned()
            })),
            ..HarnessOptions::default()
        },
    );
    let service = harness.service.clone();
    let (_keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    assert_eq!(
        service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Cancelled
    );
    assert_eq!(harness.live_devices().await, 0);
    let status = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap();
    assert_eq!(status.state, PairingRequestState::Cancelled);
    assert!(status.envelope.is_none());
}

/// ts: an allowed request delivers the desktop exchange grants, sealed, and the credential authenticates
#[tokio::test]
async fn an_allowed_request_delivers_the_desktop_exchange_grants_sealed_and_the_credential_authenticates() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (keys, created, host_nonce, match_code) = open(&service, default_context(), "Travel MacBook").await;
    assert_eq!(
        pairing_request_commitment(&created.request_id, host_nonce.as_slice()).unwrap(),
        created.host_commitment
    );
    let prompt = service.list().first().cloned().expect("one prompt");
    assert_eq!(prompt.match_code, match_code);
    assert_eq!(prompt.device_name, "Travel MacBook");
    assert_eq!(prompt.device_type, PairingRequestDeviceType::Mac);

    let waiting = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    let decision = service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap();
    assert_eq!(decision.state, PairingRequestState::Approved);
    let status = waiting.await.unwrap().unwrap();
    assert_eq!(status.state, PairingRequestState::Approved);
    let envelope = status.envelope.expect("approved envelope");

    let grant = open_pairing_request_grant(&envelope, &created.request_id, &keys, Some(ENDPOINT), Some(SPKI)).unwrap();
    assert_eq!(grant.instance_id, harness.instance_id);
    assert_eq!(grant.display_name, "Studio Mac");
    assert_eq!(grant.ca_certificate_der_base64, None);
    let device = harness.registry.authenticate(&grant.credential).await.unwrap().expect("authenticated");
    assert_eq!(device.id, grant.device_id);
    assert_eq!(device.device_type, DeviceType::Mac);
    assert!(!device.revoked);

    // Independent oracle: the grants match a QR exchange by an equivalent desktop.
    let pairing = PairingService::new(
        &harness.instance_id,
        Arc::new(harness.registry.clone()),
        PairingDependencies { now: harness.clock.now_fn(), random: Arc::new(OsRandom) },
        PairingHooks {
            bot_capabilities_supported: Arc::new(|| true),
            host_capabilities_supported: Arc::new(|| true),
            ..PairingHooks::default()
        },
    );
    let bootstrap = pairing.begin(ENDPOINT, SPKI, PairingTransport::Lan).unwrap();
    let secret = bootstrap.bootstrap.get("secret").and_then(Value::as_str).unwrap().to_owned();
    let exchanged = pairing
        .exchange(
            &json!({
                "secret": secret,
                "deviceName": "Other Mac",
                "deviceType": "mac",
                "clientVersion": "0.52.0",
                "acceptsDisplayName": true,
                "acceptsBotCapabilities": true,
                "acceptsProgressCapabilities": true,
            }),
            "10.0.0.2",
        )
        .await
        .unwrap();
    let mut granted = grant.capabilities.clone();
    granted.sort();
    let mut exchanged_caps: Vec<String> = exchanged
        .get("capabilities")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    exchanged_caps.sort();
    assert_eq!(granted, exchanged_caps);
    assert!(grant.capabilities.iter().any(|capability| capability == "host:events"));
    assert!(grant.capabilities.iter().any(|capability| capability == "runs:control"));
    assert_eq!(service.list().len(), 0);
}

/// ts: an allowed request grants only the progress capabilities the host serves, as a QR exchange does
#[tokio::test]
async fn an_allowed_request_grants_only_the_progress_capabilities_the_host_serves_as_a_qr_exchange_does() {
    let served =
        Arc::new(|capability: Capability| matches!(capability, Capability::TasksRead | Capability::AgentsRead));
    let harness = harness(HarnessOptions { progress: Some(served.clone()), ..HarnessOptions::default() });
    let service = harness.service.clone();
    let (keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    let waiting = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap();
    let status = waiting.await.unwrap().unwrap();
    let envelope = status.envelope.expect("approved envelope");
    let grant = open_pairing_request_grant(&envelope, &created.request_id, &keys, Some(ENDPOINT), Some(SPKI)).unwrap();
    for unserved in ["questions:respond", "skills:invoke", "app-controls:read", "app-controls:respond"] {
        assert!(!grant.capabilities.iter().any(|capability| capability == unserved), "{unserved}");
    }
    assert!(grant.capabilities.iter().any(|capability| capability == "tasks:read"));
    assert!(grant.capabilities.iter().any(|capability| capability == "agents:read"));

    let pairing = PairingService::new(
        &harness.instance_id,
        Arc::new(harness.registry.clone()),
        PairingDependencies { now: harness.clock.now_fn(), random: Arc::new(OsRandom) },
        PairingHooks {
            bot_capabilities_supported: Arc::new(|| true),
            host_capabilities_supported: Arc::new(|| true),
            progress_capability_supported: served,
            ..PairingHooks::default()
        },
    );
    let bootstrap = pairing.begin(ENDPOINT, SPKI, PairingTransport::Lan).unwrap();
    let secret = bootstrap.bootstrap.get("secret").and_then(Value::as_str).unwrap().to_owned();
    let exchanged = pairing
        .exchange(
            &json!({
                "secret": secret,
                "deviceName": "Other Mac",
                "deviceType": "mac",
                "clientVersion": "0.52.0",
                "acceptsDisplayName": true,
                "acceptsBotCapabilities": true,
                "acceptsProgressCapabilities": true,
            }),
            "10.0.0.2",
        )
        .await
        .unwrap();
    let mut granted = grant.capabilities.clone();
    granted.sort();
    let mut exchanged_caps: Vec<String> = exchanged
        .get("capabilities")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    exchanged_caps.sort();
    assert_eq!(granted, exchanged_caps);
}

/// ts: the envelope opens only for the requester and only for the identity it connected to
#[tokio::test]
async fn the_envelope_opens_only_for_the_requester_and_only_for_the_identity_it_connected_to() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap();
    let envelope = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap().envelope.unwrap();
    assert!(
        open_pairing_request_grant(&envelope, &created.request_id, &requester_key(), Some(ENDPOINT), Some(SPKI))
            .is_err()
    );
    let stranger_spki = "sha256/BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
    assert!(
        open_pairing_request_grant(&envelope, &created.request_id, &keys, Some(ENDPOINT), Some(stranger_spki)).is_err()
    );
    assert!(
        open_pairing_request_grant(
            &envelope,
            &created.request_id,
            &keys,
            Some("https://evil.example-tailnet.ts.net/api/aiden/v1"),
            Some(SPKI)
        )
        .is_err()
    );
    // The envelope can be fetched again while retained, and still opens.
    let again = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap();
    let grant =
        open_pairing_request_grant(&again.envelope.unwrap(), &created.request_id, &keys, Some(ENDPOINT), Some(SPKI))
            .unwrap();
    assert!(!grant.instance_id.is_empty());
}

/// ts: the requester accepts every host name the host allows and nothing longer
#[tokio::test]
async fn the_requester_accepts_every_host_name_the_host_allows_and_nothing_longer() {
    async fn grant_for(display_name: &str) -> Result<aiden_remote_host::pairing_requests::PairingRequestGrant, String> {
        let harness = harness(HarnessOptions {
            display_name: Some(Arc::new(Mutex::new(display_name.to_owned()))),
            ..HarnessOptions::default()
        });
        let service = harness.service.clone();
        let (keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
        service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap();
        let envelope =
            service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap().envelope.unwrap();
        open_pairing_request_grant(&envelope, &created.request_id, &keys, Some(SPKI).map(|_| ENDPOINT), Some(SPKI))
    }

    // 80 characters by the host's count, but 81 UTF-16 units.
    let longest = normalize_display_name(&format!("{}🚀", "A".repeat(79))).unwrap();
    assert_eq!(longest.encode_utf16().count(), 81);
    assert_eq!(grant_for(&longest).await.unwrap().display_name, longest);

    let too_long = format!("{}🚀", "A".repeat(80));
    assert!(normalize_display_name(&too_long).is_err());
    assert_eq!(grant_for(&too_long).await.unwrap_err(), "display name");
}

/// ts: deny, expiry and requester cancel issue no credential
#[tokio::test]
async fn deny_expiry_and_requester_cancel_issue_no_credential() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();

    let (denied_keys, denied, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    let _ = denied_keys;
    let waiting = {
        let service = service.clone();
        let request_id = denied.request_id.clone();
        let secret = denied.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    let result = service.respond(&denied.request_id, PairingRequestDecision::Deny).await.unwrap().unwrap();
    assert_eq!(result.state, PairingRequestState::Denied);
    let denied_status = waiting.await.unwrap().unwrap();
    assert_eq!(denied_status.state, PairingRequestState::Denied);
    assert!(denied_status.envelope.is_none());
    assert_eq!(
        service.respond(&denied.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Denied
    );

    let (_, cancelled, _nonce, _code) =
        open(&service, context("192.168.1.21", PairingRequestTransport::Lan), "Travel MacBook").await;
    let result = service.cancel(&cancelled.request_id, Some(&cancelled.poll_secret)).await.unwrap();
    assert_eq!(result.state, PairingRequestState::Cancelled);
    assert_eq!(
        service.respond(&cancelled.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Cancelled
    );

    let (_, expired, _nonce, _code) =
        open(&service, context("192.168.1.22", PairingRequestTransport::Lan), "Travel MacBook").await;
    harness.clock.advance(2 * 60_000).await;
    assert!(service.list().is_empty());
    assert_eq!(
        service.poll(&expired.request_id, Some(&expired.poll_secret), None).await.unwrap().state,
        PairingRequestState::Expired
    );
    assert_eq!(
        service.respond(&expired.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Expired
    );
    assert_eq!(harness.stored().await.devices.len(), 0);

    // Decided requests stay readable briefly, then disappear.
    harness.clock.advance(60_000).await;
    assert_error(
        service.poll(&expired.request_id, Some(&expired.poll_secret), None).await.unwrap_err(),
        ErrorCode::NotFound,
        Some(404),
    );
    assert!(service.respond(&expired.request_id, PairingRequestDecision::Allow).await.unwrap().is_none());
}

/// ts: the poll secret is required, checked, and indistinguishable from an unknown request
#[tokio::test]
async fn the_poll_secret_is_required_checked_and_indistinguishable_from_an_unknown_request() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_keys, created, _host_nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;
    let wrong = base64url(&requester_nonce());
    let unknown_id = format!("pairreq_{}", "Q".repeat(32));
    let cases: Vec<(String, Option<String>)> = vec![
        (created.request_id.clone(), Some(wrong)),
        (created.request_id.clone(), None),
        (created.request_id.clone(), Some(format!("{}x", created.poll_secret))),
        (unknown_id, Some(created.poll_secret.clone())),
    ];
    for (id, secret) in cases {
        assert_error(service.poll(&id, secret.as_deref(), None).await.unwrap_err(), ErrorCode::NotFound, Some(404));
        assert_error(service.cancel(&id, secret.as_deref()).await.unwrap_err(), ErrorCode::NotFound, Some(404));
        assert_error(
            service
                .reveal(&id, secret.as_deref(), &json!({ "requesterNonce": base64url(&requester_nonce()) }))
                .unwrap_err(),
            ErrorCode::NotFound,
            Some(404),
        );
    }
    assert_eq!(service.list().len(), 1);
}

/// ts: phones, malformed requests and a closed setting are refused before anything is stored
#[tokio::test]
async fn phones_malformed_requests_and_a_closed_setting_are_refused_before_anything_is_stored() {
    let accepting = Arc::new(AtomicBool::new(true));
    let harness = harness(HarnessOptions { accepting: Some(accepting.clone()), ..HarnessOptions::default() });
    let service = harness.service.clone();
    let public_key = requester_key().public_key;
    for device_type in ["iphone", "ipad"] {
        assert_error(
            service
                .create(
                    &json!({ "deviceName": "Phone", "deviceType": device_type, "publicKey": public_key }),
                    &context("a", PairingRequestTransport::Lan),
                )
                .await
                .unwrap_err(),
            ErrorCode::CapabilityDenied,
            Some(403),
        );
    }
    let malformed: Vec<Value> = vec![
        Value::Null,
        json!({ "deviceName": "Mac", "deviceType": "windows", "publicKey": public_key }),
        json!({ "deviceName": "Mac", "deviceType": "mac", "publicKey": base64url(&[0_u8; 32]) }),
        json!({ "deviceName": "Mac", "deviceType": "mac", "publicKey": public_key, "extra": true }),
        json!({ "deviceName": "Mac\u{202e}gnp.exe", "deviceType": "mac", "publicKey": public_key }),
        json!({ "deviceName": "Mac\nAdmin", "deviceType": "mac", "publicKey": public_key }),
        json!({ "deviceName": "   ", "deviceType": "mac", "publicKey": public_key }),
        json!({ "deviceName": "M".repeat(81), "deviceType": "mac", "publicKey": public_key }),
        json!({ "deviceName": "Mac", "deviceType": "mac", "publicKey": public_key, "clientVersion": "1 0" }),
    ];
    for (index, body) in malformed.iter().enumerate() {
        assert_error(
            service
                .create(body, &context(&format!("malformed-{index}"), PairingRequestTransport::Lan))
                .await
                .unwrap_err(),
            ErrorCode::InvalidRequest,
            Some(400),
        );
    }
    accepting.store(false, Ordering::SeqCst);
    assert!(!service.accepting());
    assert_error(
        service
            .create(
                &json!({ "deviceName": "Mac", "deviceType": "linux", "publicKey": public_key }),
                &context("b", PairingRequestTransport::Lan),
            )
            .await
            .unwrap_err(),
        ErrorCode::PairingClosed,
        Some(403),
    );
    assert!(service.list().is_empty());
}

/// ts: turning the setting off cancels open requests and keeps decided ones
#[tokio::test]
async fn turning_the_setting_off_cancels_open_requests_and_keeps_decided_ones() {
    let accepting = Arc::new(AtomicBool::new(true));
    let harness = harness(HarnessOptions { accepting: Some(accepting.clone()), ..HarnessOptions::default() });
    let service = harness.service.clone();
    let (_, approved, _nonce, _code) =
        open(&service, context("10.0.0.1", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&approved.request_id, PairingRequestDecision::Allow).await.unwrap();
    let (_, pending, _nonce, _code) =
        open(&service, context("10.0.0.2", PairingRequestTransport::Lan), "Travel MacBook").await;
    let waiting = {
        let service = service.clone();
        let request_id = pending.request_id.clone();
        let secret = pending.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    flush().await;
    accepting.store(false, Ordering::SeqCst);
    service.cancel_open();
    assert_eq!(waiting.await.unwrap().unwrap().state, PairingRequestState::Cancelled);
    assert!(service.list().is_empty());
    let status = service.poll(&approved.request_id, Some(&approved.poll_secret), None).await.unwrap();
    assert_eq!(status.state, PairingRequestState::Approved);
    assert_eq!(harness.live_devices().await, 1);
}

/// ts: creation is rate limited per source and globally, and open requests are bounded
#[tokio::test]
async fn creation_is_rate_limited_per_source_and_globally_and_open_requests_are_bounded() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let create = |source: &str| {
        let service = service.clone();
        let source = source.to_owned();
        async move {
            service
                .create(
                    &json!({ "deviceName": "Mac", "deviceType": "mac", "publicKey": requester_key().public_key }),
                    &context(&source, PairingRequestTransport::Lan),
                )
                .await
        }
    };

    // Two open requests per source; a third is refused until one closes.
    let first = create("10.0.0.1").await.unwrap();
    create("10.0.0.1").await.unwrap();
    assert_error(create("10.0.0.1").await.unwrap_err(), ErrorCode::RateLimited, Some(429));
    service.cancel(&first.request_id, Some(&first.poll_secret)).await.unwrap();
    let fourth = create("10.0.0.1").await.unwrap();
    service.cancel(&fourth.request_id, Some(&fourth.poll_secret)).await.unwrap();
    create("10.0.0.1").await.unwrap();
    // Five attempts per source per minute, counting refused ones.
    let error = create("10.0.0.1").await.unwrap_err();
    assert_error(error.clone(), ErrorCode::RateLimited, Some(429));
    let details = error.as_service_error().details.unwrap();
    let retry_after = details.get("retryAfterSeconds").and_then(Value::as_f64).unwrap();
    assert!((1.0..=60.0).contains(&retry_after));
    assert!(error.as_service_error().retryable);

    // At most eight open requests across all sources.
    for index in 2..=7 {
        create(&format!("10.0.0.{index}")).await.unwrap();
    }
    assert_error(create("10.0.0.8").await.unwrap_err(), ErrorCode::RateLimited, Some(429));

    // Twenty attempts per minute across all sources, even from fresh sources.
    for index in 0..20 {
        let _ = create(&format!("10.0.1.{index}")).await;
    }
    assert_error(create("10.0.2.1").await.unwrap_err(), ErrorCode::RateLimited, Some(429));

    // After the window and the TTL, a source may ask again.
    harness.clock.advance(2 * 60_000).await;
    create("10.0.0.1").await.unwrap();
}

/// ts: a failed credential write rolls back to a cancelled request with nothing issued
#[tokio::test]
async fn a_failed_credential_write_rolls_back_to_a_cancelled_request_with_nothing_issued() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_keys, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    harness.fail_next_save();
    let result = service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap();
    assert_eq!(result.state, PairingRequestState::Cancelled);
    assert!(result.failed);
    let status = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap();
    assert_eq!(status.state, PairingRequestState::Cancelled);
    assert!(status.envelope.is_none());
    assert_eq!(harness.stored().await.devices.len(), 0);
}

/// ts: a grant that cannot be sealed revokes the device it just issued
#[tokio::test]
async fn a_grant_that_cannot_be_sealed_revokes_the_device_it_just_issued() {
    let harness = harness(HarnessOptions {
        display_name: Some(Arc::new(Mutex::new("D".repeat(9_000)))),
        ..HarnessOptions::default()
    });
    let service = harness.service.clone();
    let (_keys, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    let result = service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap();
    assert_eq!(result.state, PairingRequestState::Cancelled);
    assert!(result.failed);
    assert_eq!(harness.stored().await.devices.len(), 1);
    assert_eq!(harness.live_devices().await, 0);
    assert!(service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap().envelope.is_none());
}

/// ts: concurrent decisions resolve once
#[tokio::test]
async fn concurrent_decisions_resolve_once() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_keys, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    let allow = service.respond(&created.request_id, PairingRequestDecision::Allow);
    let deny = service.respond(&created.request_id, PairingRequestDecision::Deny);
    let again = service.respond(&created.request_id, PairingRequestDecision::Allow);
    let (allow, deny, again) = tokio::join!(allow, deny, again);
    assert_eq!(allow.unwrap().unwrap().state, PairingRequestState::Approved);
    // The later decisions observed the claimed request and did not act.
    assert_eq!(deny.unwrap().unwrap().state, PairingRequestState::Pending);
    assert_eq!(again.unwrap().unwrap().state, PairingRequestState::Pending);
    assert_eq!(harness.stored().await.devices.len(), 1);
    assert_eq!(
        service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap().state,
        PairingRequestState::Approved
    );
}

/// ts: a cancel that lands while Allow is committing revokes the new device
#[tokio::test]
async fn a_cancel_that_lands_while_allow_is_committing_revokes_the_new_device() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_keys, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    let gate = harness.hold_saves();
    let deciding = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        tokio::spawn(async move { service.respond(&request_id, PairingRequestDecision::Allow).await })
    };
    flush().await;
    assert!(service.list().first().unwrap().approving);
    let cancelled = service.cancel(&created.request_id, Some(&created.poll_secret)).await.unwrap();
    assert_eq!(cancelled.state, PairingRequestState::Cancelled);
    gate.add_permits(1_000);
    assert_eq!(deciding.await.unwrap().unwrap().unwrap().state, PairingRequestState::Cancelled);
    flush().await;
    assert_eq!(harness.live_devices().await, 0);
    assert!(harness.stored().await.devices.len() <= 1);
    assert!(service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap().envelope.is_none());
}

/// ts: an approved grant nobody collected is revoked when it retires or the service closes
#[tokio::test]
async fn an_approved_grant_nobody_collected_is_revoked_when_it_retires_or_the_service_closes() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_, retired, _nonce, _code) =
        open(&service, context("10.0.0.1", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&retired.request_id, PairingRequestDecision::Allow).await.unwrap();
    assert_eq!(harness.live_devices().await, 1);
    harness.clock.advance(60_000).await;
    assert_eq!(harness.live_devices().await, 0);

    let (_, closing, _nonce, _code) =
        open(&service, context("10.0.0.2", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&closing.request_id, PairingRequestDecision::Allow).await.unwrap();
    let (_, collected, _nonce, _code) =
        open(&service, context("10.0.0.3", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&collected.request_id, PairingRequestDecision::Allow).await.unwrap();
    let _ = service.poll(&collected.request_id, Some(&collected.poll_secret), None).await.unwrap();
    assert_eq!(harness.live_devices().await, 2);
    service.close().await;
    // Only the delivered credential survives.
    assert_eq!(harness.live_devices().await, 1);
    assert_error(
        service
            .create(
                &json!({ "deviceName": "Mac", "deviceType": "mac", "publicKey": requester_key().public_key }),
                &context("10.0.0.4", PairingRequestTransport::Lan),
            )
            .await
            .unwrap_err(),
        ErrorCode::PairingClosed,
        Some(403),
    );
}

/// ts: a requester that cancels before or after collecting its grant leaves no working credential
#[tokio::test]
async fn a_requester_that_cancels_before_or_after_collecting_its_grant_leaves_no_working_credential() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap();
    assert_eq!(harness.live_devices().await, 1);
    assert_eq!(
        service.cancel(&created.request_id, Some(&created.poll_secret)).await.unwrap().state,
        PairingRequestState::Cancelled
    );
    assert_eq!(harness.live_devices().await, 0);

    // A requester that collected the envelope but could not install the pairing withdraws it the
    // same way, and the envelope is gone.
    let (_, collected, _nonce, _code) =
        open(&service, context("10.0.0.2", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&collected.request_id, PairingRequestDecision::Allow).await.unwrap();
    assert!(service.poll(&collected.request_id, Some(&collected.poll_secret), None).await.unwrap().envelope.is_some());
    assert_eq!(harness.live_devices().await, 1);
    assert_eq!(
        service.cancel(&collected.request_id, Some(&collected.poll_secret)).await.unwrap().state,
        PairingRequestState::Cancelled
    );
    assert_eq!(harness.live_devices().await, 0);
    let after = service.poll(&collected.request_id, Some(&collected.poll_secret), None).await.unwrap();
    assert_eq!(after.state, PairingRequestState::Cancelled);
    assert!(after.envelope.is_none());
}

/// ts: a withdrawal the host cannot record is refused and can be retried until the credential is revoked
#[tokio::test]
async fn a_withdrawal_the_host_cannot_record_is_refused_and_can_be_retried_until_the_credential_is_revoked() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (keys, created, _nonce, _code) = open(&service, default_context(), "Travel MacBook").await;
    service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap();
    let status = service.poll(&created.request_id, Some(&created.poll_secret), None).await.unwrap();
    let grant =
        open_pairing_request_grant(&status.envelope.unwrap(), &created.request_id, &keys, Some(ENDPOINT), Some(SPKI))
            .unwrap();

    harness.fail_next_save();
    assert_error(
        service.cancel(&created.request_id, Some(&created.poll_secret)).await.unwrap_err(),
        ErrorCode::InternalError,
        Some(500),
    );
    // Nothing claims the withdrawal happened: the credential still works.
    assert_eq!(harness.registry.authenticate(&grant.credential).await.unwrap().unwrap().id, grant.device_id);

    assert_eq!(
        service.cancel(&created.request_id, Some(&created.poll_secret)).await.unwrap().state,
        PairingRequestState::Cancelled
    );
    assert!(harness.registry.authenticate(&grant.credential).await.unwrap().unwrap().revoked);
    assert_eq!(harness.live_devices().await, 0);

    // A withdrawal nobody retries is revoked when its record retires.
    let (_, abandoned, _nonce, _code) =
        open(&service, context("10.0.0.2", PairingRequestTransport::Lan), "Travel MacBook").await;
    service.respond(&abandoned.request_id, PairingRequestDecision::Allow).await.unwrap();
    let _ = service.poll(&abandoned.request_id, Some(&abandoned.poll_secret), None).await.unwrap();
    harness.fail_next_save();
    assert_error(
        service.cancel(&abandoned.request_id, Some(&abandoned.poll_secret)).await.unwrap_err(),
        ErrorCode::InternalError,
        Some(500),
    );
    assert_eq!(harness.live_devices().await, 1);
    harness.clock.advance(60_000).await;
    assert_eq!(harness.live_devices().await, 0);
}

/// ts: the reveal is one-shot and the prompt appears only after it
#[tokio::test]
async fn the_reveal_is_one_shot_and_the_prompt_appears_only_after_it() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let keys = requester_key();
    let created = service
        .create(
            &json!({ "deviceName": "Linux box", "deviceType": "linux", "publicKey": keys.public_key }),
            &default_context(),
        )
        .await
        .unwrap();
    assert!(service.list().is_empty());
    // An unrevealed request cannot be allowed.
    assert_eq!(
        service.respond(&created.request_id, PairingRequestDecision::Allow).await.unwrap().unwrap().state,
        PairingRequestState::Pending
    );
    assert_error(
        service
            .reveal(&created.request_id, Some(&created.poll_secret), &json!({ "requesterNonce": "short" }))
            .unwrap_err(),
        ErrorCode::InvalidRequest,
        Some(400),
    );
    let nonce = json!({ "requesterNonce": base64url(&requester_nonce()) });
    service.reveal(&created.request_id, Some(&created.poll_secret), &nonce).unwrap();
    assert_eq!(service.list().len(), 1);
    assert_error(
        service.reveal(&created.request_id, Some(&created.poll_secret), &nonce).unwrap_err(),
        ErrorCode::PairingAlreadyUsed,
        Some(409),
    );

    let late = service
        .create(
            &json!({ "deviceName": "Linux box", "deviceType": "linux", "publicKey": keys.public_key }),
            &context("10.9.9.9", PairingRequestTransport::Lan),
        )
        .await
        .unwrap();
    harness.clock.advance(2 * 60_000).await;
    assert_error(
        service.reveal(&late.request_id, Some(&late.poll_secret), &nonce).unwrap_err(),
        ErrorCode::PairingExpired,
        Some(403),
    );
}

/// ts: a long-poll ends at its timeout, when replaced by a newer poll, or when aborted
#[tokio::test]
async fn a_long_poll_ends_at_its_timeout_when_replaced_by_a_newer_poll_or_when_aborted() {
    let harness = harness(HarnessOptions::default());
    let service = harness.service.clone();
    let (_keys, created, _nonce, _match_code) = open(&service, default_context(), "Travel MacBook").await;

    let timed = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    flush().await;
    harness.clock.advance(25_000).await;
    assert_eq!(timed.await.unwrap().unwrap().state, PairingRequestState::Pending);

    let older = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    flush().await;
    let newer = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), None).await })
    };
    flush().await;
    assert_eq!(older.await.unwrap().unwrap().state, PairingRequestState::Pending);

    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let aborted = {
        let service = service.clone();
        let request_id = created.request_id.clone();
        let secret = created.poll_secret.clone();
        tokio::spawn(async move { service.poll(&request_id, Some(&secret), Some(abort_rx)).await })
    };
    flush().await;
    assert_eq!(newer.await.unwrap().unwrap().state, PairingRequestState::Pending);
    abort_tx.send(true).unwrap();
    assert_eq!(aborted.await.unwrap().unwrap().state, PairingRequestState::Pending);
}
