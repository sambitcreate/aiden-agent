//! port-of: main/services/aiden-remote-pairing.test.ts

use std::sync::atomic::{AtomicI64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_crypto::{
    CryptoError, ManualPairingBootstrap, RandomSource, encode_base64url, open_manual_pairing_bootstrap,
};
use aiden_remote_host::pairing::{
    PairingDependencies, PairingDevices, PairingHooks, PairingService, PairingState, PairingTransport,
    PhonePairedEvent, PhonePairedSeam, parse_exchange_input,
};
use aiden_remote_host::state::{DeviceProjection, DeviceType, IssueDeviceInput, IssuedCredential};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::tokens::{
    BOT_CAPABILITIES, HOST_CAPABILITIES, LEGACY_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, OPT_IN_CAPABILITIES,
    PROGRESS_CAPABILITIES, SIMULATOR_CAPABILITIES,
};
use aiden_remote_proto::{Capability, ErrorCode};

const ENDPOINT: &str = "https://aiden.example.test/api/aiden/v1";

fn fingerprint() -> String {
    format!("sha256/{}", aiden_remote_crypto::encode_base64(&[4; 32]))
}

/// `Buffer.alloc(size, ++randomCounter)`.
struct CountingRandom(AtomicU8);

impl RandomSource for CountingRandom {
    fn fill(&self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let fill = self.0.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        buf.fill(fill);
        Ok(())
    }
}

#[derive(Default)]
struct Devices {
    issued: AtomicUsize,
    issue_fails: bool,
    accepts_bots: Mutex<Option<bool>>,
    accepts_progress: Mutex<Option<bool>>,
    listed: Vec<DeviceProjection>,
    before_device_list: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

impl PairingDevices for Devices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        Box::pin(async move {
            self.issued.fetch_add(1, Ordering::SeqCst);
            *self.accepts_bots.lock().unwrap() = Some(input.accepts_bot_capabilities);
            *self.accepts_progress.lock().unwrap() = Some(input.accepts_progress_capabilities);
            if self.issue_fails {
                return Err(HostError::msg("disk failed"));
            }
            Ok(IssuedCredential {
                credential: encode_base64url(&[8; 32]),
                device: DeviceProjection {
                    id: "device-1".into(),
                    name: input.name,
                    device_type: input.device_type.unwrap(),
                    client_version: input.client_version,
                    capabilities: input.capabilities.unwrap_or_default(),
                    created_at: 1_000,
                    last_seen_at: 1_000,
                    revoked_at: None,
                },
            })
        })
    }

    fn revoke_device<'a>(&'a self, _device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async { Ok(true) })
    }

    fn list_devices(&self) -> Option<BoxFut<'_, HostResult<Vec<DeviceProjection>>>> {
        let gate = self.before_device_list.lock().unwrap().take();
        let listed = self.listed.clone();
        Some(Box::pin(async move {
            if let Some(gate) = gate {
                let _ignored = gate.await;
            }
            Ok(listed)
        }))
    }
}

struct Pairing {
    service: PairingService,
    devices: Arc<Devices>,
    status_changes: Arc<AtomicUsize>,
    now: Arc<AtomicI64>,
}

impl Pairing {
    fn issued(&self) -> usize {
        self.devices.issued.load(Ordering::SeqCst)
    }

    fn advance(&self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn begin(&self) -> aiden_remote_host::pairing::DesktopPairing {
        self.service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan).unwrap()
    }
}

#[derive(Default)]
struct Options {
    issue_fails: bool,
    bots_unsupported: bool,
    host_supported: bool,
    progress: Option<Arc<dyn Fn(Capability) -> bool + Send + Sync>>,
    devices: Vec<DeviceProjection>,
    before_device_list: Option<tokio::sync::oneshot::Receiver<()>>,
    analytics_seam: Option<Arc<PhonePairedSeam>>,
}

/// The TS `fixture(options)`.
fn fixture(options: Options) -> Pairing {
    let now = Arc::new(AtomicI64::new(1_000));
    let status_changes = Arc::new(AtomicUsize::new(0));
    let devices = Arc::new(Devices {
        issue_fails: options.issue_fails,
        listed: options.devices,
        before_device_list: Mutex::new(options.before_device_list),
        ..Devices::default()
    });
    let mut hooks = PairingHooks {
        on_status_changed: Arc::new({
            let changes = status_changes.clone();
            move || {
                changes.fetch_add(1, Ordering::SeqCst);
            }
        }),
        display_name: Arc::new(|| "Studio Mac".to_owned()),
        bot_capabilities_supported: Arc::new({
            let supported = !options.bots_unsupported;
            move || supported
        }),
        host_capabilities_supported: Arc::new({
            let supported = options.host_supported;
            move || supported
        }),
        analytics_seam: options.analytics_seam,
        ..PairingHooks::default()
    };
    if let Some(progress) = options.progress {
        hooks.progress_capability_supported = progress;
    }
    let deps = PairingDependencies {
        now: Arc::new({
            let now = now.clone();
            move || now.load(Ordering::SeqCst)
        }),
        random: Arc::new(CountingRandom(AtomicU8::new(0))),
    };
    let service = PairingService::new("instance-1", devices.clone(), deps, hooks);
    Pairing { service, devices, status_changes, now }
}

/// The TS `exchange(secret, acceptsDisplayName, acceptsBotCapabilities, acceptsProgressCapabilities)`.
fn exchange(secret: &str, display: bool, bots: bool, progress: bool) -> Value {
    let mut value =
        json!({ "secret": secret, "deviceName": "Sambit’s iPhone", "deviceType": "iphone", "clientVersion": "1.0" });
    let object = value.as_object_mut().unwrap();
    for (flag, key) in
        [(display, "acceptsDisplayName"), (bots, "acceptsBotCapabilities"), (progress, "acceptsProgressCapabilities")]
    {
        if flag {
            object.insert(key, true.into());
        }
    }
    value
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value.as_object_mut().unwrap().insert(key, field);
    value
}

fn secret(opened: &aiden_remote_host::pairing::DesktopPairing) -> String {
    opened.bootstrap.get("secret").unwrap().as_str().unwrap().to_owned()
}

fn capabilities(result: &Value) -> Vec<String> {
    result.get("capabilities").unwrap().as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_owned()).collect()
}

fn names(list: &[Capability]) -> Vec<String> {
    list.iter().map(|c| c.as_str().to_owned()).collect()
}

fn code<T: std::fmt::Debug>(result: Result<T, HostError>) -> ErrorCode {
    result.unwrap_err().code().unwrap()
}

fn invalid_secret() -> String {
    "x".repeat(43)
}

/// ts: Mac and Linux pairing keep the existing grants without implicit host-wide authority
#[tokio::test]
async fn mac_and_linux_pairing_keep_the_existing_grants_without_implicit_host_wide_authority() {
    for device_type in ["mac", "linux"] {
        let pairing = fixture(Options::default());
        let opened = pairing.begin();
        let input = with(exchange(&secret(&opened), true, false, false), "deviceType", device_type.into());
        let result = pairing.service.exchange(&input, "desktop").await.unwrap();
        assert_eq!(capabilities(&result), names(LEGACY_CAPABILITIES));
    }
}

/// ts: host-wide run authority is issued only to desktops that opt into progress on a capable host
#[tokio::test]
async fn host_wide_run_authority_is_issued_only_to_desktops_that_opt_into_progress_on_a_capable_host() {
    async fn grants_for(device_type: &str, progress: bool, host_supported: bool) -> Vec<String> {
        let pairing = fixture(Options { host_supported, ..Options::default() });
        let opened = pairing.begin();
        let input = with(exchange(&secret(&opened), true, true, progress), "deviceType", device_type.into());
        let granted = capabilities(&pairing.service.exchange(&input, "host-grants").await.unwrap());
        names(HOST_CAPABILITIES).into_iter().filter(|c| granted.contains(c)).collect()
    }
    assert_eq!(grants_for("mac", true, true).await, names(HOST_CAPABILITIES));
    assert_eq!(grants_for("linux", true, true).await, names(HOST_CAPABILITIES));
    assert!(grants_for("iphone", true, true).await.is_empty());
    assert!(grants_for("mac", false, true).await.is_empty());
    assert!(grants_for("mac", true, false).await.is_empty());
}

/// ts: pairing opens for exactly five minutes and consumes its 256-bit secret once
#[tokio::test]
async fn pairing_opens_for_exactly_five_minutes_and_consumes_its_256_bit_secret_once() {
    let pairing = fixture(Options::default());
    let opened = pairing.begin();
    let session = opened.session_id.strip_prefix("pairing_").unwrap();
    assert_eq!(session.len(), 32);
    assert!(session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert_eq!(opened.bootstrap.get("expiresAt"), Some(&Value::from("1970-01-01T00:05:01.000Z")));
    assert_eq!(secret(&opened).len(), 43);
    let groups: Vec<&str> = opened.manual_code.split('-').collect();
    assert_eq!(groups.len(), 5);
    assert!(
        groups
            .iter()
            .all(|g| g.len() == 4 && g.chars().all(|c| aiden_remote_crypto::MANUAL_PAIRING_CODE_ALPHABET.contains(c)))
    );
    let result = pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "lan:phone").await.unwrap();
    assert_eq!(result.get("deviceId"), Some(&Value::from("device-1")));
    assert_eq!(result.get("endpoint"), Some(&Value::from(ENDPOINT)));
    assert_eq!(result.get("displayName"), Some(&Value::from("Studio Mac")));
    assert!(capabilities(&result).contains(&"workspace:manage".to_owned()));
    assert_eq!(capabilities(&result), names(LEGACY_CAPABILITIES));
    let status = pairing.service.status().unwrap();
    assert_eq!(
        (status.session_id, status.state, status.device_id),
        (opened.session_id.clone(), PairingState::Finishing, Some("device-1".into()))
    );
    assert_eq!(pairing.status_changes.load(Ordering::SeqCst), 3);
    assert_eq!(
        code(pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "lan:phone").await),
        ErrorCode::PairingAlreadyUsed
    );
    assert_eq!(pairing.issued(), 1);
}

/// ts: manual setup code decrypts the canonical payload without crossing the wire
#[tokio::test]
async fn manual_setup_code_decrypts_the_canonical_payload_without_crossing_the_wire() {
    let pairing = fixture(Options::default());
    let opened = pairing.begin();
    let payload = aiden_json::to_string(
        &json!({ "kind": "aiden-pairing-v1", "bootstrap": opened.bootstrap.clone(), "trust": { "mode": "system" } }),
    );
    pairing.service.seal_manual_payload(&opened.session_id, &payload).unwrap();
    let sealed = pairing.service.manual_bootstrap().unwrap();
    let bootstrap: ManualPairingBootstrap = serde_json::from_str(&aiden_json::to_string(&sealed)).unwrap();
    let plaintext = open_manual_pairing_bootstrap(&bootstrap, &opened.manual_code).unwrap();
    assert_eq!(String::from_utf8(plaintext).unwrap(), payload);
    let code = aiden_remote_crypto::normalize_manual_pairing_code(&opened.manual_code).unwrap();
    let text = aiden_json::to_string(&sealed);
    assert!(!text.contains(&code));
    assert!(!text.contains(&secret(&opened)));
    let bytes = |key: &str, len: usize| {
        aiden_remote_crypto::decode_base64url_exact(sealed.get(key).unwrap().as_str().unwrap(), len).is_some()
    };
    assert!(bytes("salt", 16) && bytes("nonce", 12) && bytes("tag", 16));
}

/// ts: pairing emits additive display metadata only to clients that opt in
#[tokio::test]
async fn pairing_emits_additive_display_metadata_only_to_clients_that_opt_in() {
    let legacy = fixture(Options::default());
    let opened = legacy.begin();
    let result =
        legacy.service.exchange(&exchange(&secret(&opened), false, false, false), "legacy-client").await.unwrap();
    assert!(result.get("displayName").is_none());
    let current = fixture(Options::default());
    let opened = current.begin();
    let result =
        current.service.exchange(&exchange(&secret(&opened), true, false, false), "current-client").await.unwrap();
    assert_eq!(result.get("displayName"), Some(&Value::from("Studio Mac")));
}

/// ts: pairing grants Bot authority only to clients that explicitly accept its vocabulary
#[tokio::test]
async fn pairing_grants_bot_authority_only_to_clients_that_explicitly_accept_its_vocabulary() {
    let legacy = fixture(Options::default());
    let opened = legacy.begin();
    let result =
        legacy.service.exchange(&exchange(&secret(&opened), true, false, false), "legacy-client").await.unwrap();
    assert_eq!(capabilities(&result), names(LEGACY_CAPABILITIES));
    assert_eq!(*legacy.devices.accepts_bots.lock().unwrap(), Some(false));

    let current = fixture(Options::default());
    let opened = current.begin();
    let result =
        current.service.exchange(&exchange(&secret(&opened), true, true, false), "bot-aware-client").await.unwrap();
    assert_eq!(capabilities(&result), names(&[LEGACY_CAPABILITIES, BOT_CAPABILITIES].concat()));
    assert!(!capabilities(&result).contains(&"tasks:read".to_owned()));
    assert_eq!(*current.devices.accepts_bots.lock().unwrap(), Some(true));
    assert_eq!(*current.devices.accepts_progress.lock().unwrap(), Some(false));
}

/// ts: pairing grants progress authority only to clients that explicitly accept its vocabulary
#[tokio::test]
async fn pairing_grants_progress_authority_only_to_clients_that_explicitly_accept_its_vocabulary() {
    let progress = fixture(Options::default());
    let opened = progress.begin();
    let result = progress
        .service
        .exchange(&exchange(&secret(&opened), true, false, true), "progress-aware-client")
        .await
        .unwrap();
    assert_eq!(capabilities(&result), names(&[LEGACY_CAPABILITIES, PROGRESS_CAPABILITIES].concat()));
    assert_eq!(*progress.devices.accepts_progress.lock().unwrap(), Some(true));
    assert_eq!(*progress.devices.accepts_bots.lock().unwrap(), Some(false));

    let full = fixture(Options::default());
    let opened = full.begin();
    let result =
        full.service.exchange(&exchange(&secret(&opened), true, true, true), "fully-aware-client").await.unwrap();
    let expected: Vec<Capability> = Capability::ALL
        .iter()
        .copied()
        .filter(|c| {
            !SIMULATOR_CAPABILITIES.contains(c)
                && !MOBILE_SIMULATOR_CAPABILITIES.contains(c)
                && !HOST_CAPABILITIES.contains(c)
                && !OPT_IN_CAPABILITIES.contains(c)
        })
        .collect();
    assert_eq!(capabilities(&result), names(&expected));
    assert!(!capabilities(&result).contains(&"simulators:control".to_owned()));
}

/// ts: pairing grants only the progress capabilities the host serves
#[tokio::test]
async fn pairing_grants_only_the_progress_capabilities_the_host_serves() {
    let served = Arc::new(Mutex::new(Vec::<Capability>::new()));
    let narrow = fixture(Options {
        progress: Some(Arc::new({
            let served = served.clone();
            move |c| served.lock().unwrap().contains(&c)
        })),
        ..Options::default()
    });
    let granted_progress = |result: &Value| -> Vec<String> {
        let granted = capabilities(result);
        names(PROGRESS_CAPABILITIES).into_iter().filter(|c| granted.contains(c)).collect()
    };
    let opened = narrow.begin();
    let result = narrow.service.exchange(&exchange(&secret(&opened), true, true, true), "cli-host").await.unwrap();
    assert!(granted_progress(&result).is_empty());
    assert_eq!(*narrow.devices.accepts_progress.lock().unwrap(), Some(true));
    served.lock().unwrap().push(Capability::QuestionsRespond);
    let later = narrow.begin();
    let next = narrow.service.exchange(&exchange(&secret(&later), true, true, true), "cli-host-later").await.unwrap();
    assert_eq!(granted_progress(&next), vec!["questions:respond".to_owned()]);
}

/// ts: Linux host policy narrows a Bot-aware pairing request to legacy authority
#[tokio::test]
async fn linux_host_policy_narrows_a_bot_aware_pairing_request_to_legacy_authority() {
    let linux = fixture(Options { bots_unsupported: true, ..Options::default() });
    let opened = linux.begin();
    let result =
        linux.service.exchange(&exchange(&secret(&opened), true, true, false), "linux-bot-aware-client").await.unwrap();
    assert_eq!(capabilities(&result), names(LEGACY_CAPABILITIES));
    assert_eq!(*linux.devices.accepts_bots.lock().unwrap(), Some(false));
}

/// ts: an expired, closed, or invalid pairing window fails with stable safe codes
#[tokio::test]
async fn an_expired_closed_or_invalid_pairing_window_fails_with_stable_safe_codes() {
    let pairing = fixture(Options::default());
    assert_eq!(
        code(pairing.service.exchange(&exchange(&invalid_secret(), true, false, false), "source").await),
        ErrorCode::PairingClosed
    );
    let opened = pairing.begin();
    assert_eq!(
        code(pairing.service.exchange(&exchange(&invalid_secret(), true, false, false), "source").await),
        ErrorCode::AuthenticationRequired
    );
    pairing.advance(5 * 60_000);
    assert_eq!(pairing.service.status().unwrap().state, PairingState::Expired);
    assert_eq!(
        code(pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "source").await),
        ErrorCode::PairingExpired
    );
}

/// ts: pairing persistence failure still burns the one-time secret
#[tokio::test]
async fn pairing_persistence_failure_still_burns_the_one_time_secret() {
    let pairing = fixture(Options { issue_fails: true, ..Options::default() });
    let opened = pairing.begin();
    let error = pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "source").await.unwrap_err();
    assert!(error.to_string().contains("disk failed"));
    assert_eq!(
        code(pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "source").await),
        ErrorCode::PairingAlreadyUsed
    );
    assert_eq!(pairing.issued(), 1);
    assert_eq!(pairing.service.status().unwrap().state, PairingState::Failed);
}

/// ts: pairing close is conditional on the exact main-owned session
#[tokio::test]
async fn pairing_close_is_conditional_on_the_exact_main_owned_session() {
    let pairing = fixture(Options::default());
    let first = pairing.begin();
    let second = pairing.begin();
    assert!(!pairing.service.close(Some(&first.session_id)));
    assert_eq!(pairing.service.status().unwrap().session_id, second.session_id);
    assert!(pairing.service.close(Some(&second.session_id)));
    assert_eq!(pairing.service.status(), None);
}

/// ts: pairing DTOs are exact and per-source attempts are rate limited
#[tokio::test]
async fn pairing_dtos_are_exact_and_per_source_attempts_are_rate_limited() {
    let base = exchange(&invalid_secret(), true, false, false);
    assert_eq!(
        parse_exchange_input(&with(base.clone(), "extra", true.into())).unwrap_err().code(),
        Some(ErrorCode::InvalidRequest)
    );
    assert_eq!(
        parse_exchange_input(&with(base.clone(), "acceptsBotCapabilities", "yes".into())).unwrap_err().code(),
        Some(ErrorCode::InvalidRequest)
    );
    let pairing = fixture(Options::default());
    pairing.begin();
    for _ in 0..10 {
        assert!(pairing.service.exchange(&base, "attacker").await.is_err());
    }
    assert_eq!(code(pairing.service.exchange(&base, "attacker").await), ErrorCode::RateLimited);
}

/// ts: Android pairs as a phone without desktop authority
#[tokio::test]
async fn android_pairs_as_a_phone_without_desktop_authority() {
    let pairing = fixture(Options { host_supported: true, ..Options::default() });
    let opened = pairing.begin();
    let input = with(exchange(&secret(&opened), true, true, true), "deviceType", "android".into());
    let granted = capabilities(&pairing.service.exchange(&input, "android").await.unwrap());
    assert!(!granted.contains(&"host:events".to_owned()));
    assert!(!granted.contains(&"simulators:control".to_owned()));
}

/// ts: valid proof succeeds even after the same source hits the failed-attempt limit
#[tokio::test]
async fn valid_proof_succeeds_even_after_the_same_source_hits_the_failed_attempt_limit() {
    let pairing = fixture(Options::default());
    let opened = pairing.begin();
    let invalid = exchange(&invalid_secret(), true, false, false);
    for _ in 0..10 {
        assert_eq!(code(pairing.service.exchange(&invalid, "shared-source").await), ErrorCode::AuthenticationRequired);
    }
    assert_eq!(code(pairing.service.exchange(&invalid, "shared-source").await), ErrorCode::RateLimited);
    let paired =
        pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "shared-source").await.unwrap();
    assert_eq!(paired.get("deviceId"), Some(&Value::from("device-1")));
    assert_eq!(pairing.issued(), 1);
    assert_eq!(
        code(pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "shared-source").await),
        ErrorCode::RateLimited
    );
    assert_eq!(pairing.issued(), 1);
}

/// ts: valid proof succeeds even after MAX_RATE_LIMIT_SOURCES distinct sources saturate the rate-limit table
#[tokio::test]
async fn valid_proof_succeeds_even_after_max_rate_limit_sources_distinct_sources_saturate_the_rate_limit_table() {
    let pairing = fixture(Options::default());
    let opened = pairing.begin();
    let invalid = exchange(&invalid_secret(), true, false, false);
    for index in 0..1_024 {
        assert_eq!(
            code(pairing.service.exchange(&invalid, &format!("source-{index}")).await),
            ErrorCode::AuthenticationRequired
        );
    }
    assert_eq!(code(pairing.service.exchange(&invalid, "fresh-source").await), ErrorCode::RateLimited);
    let paired =
        pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "fresh-source").await.unwrap();
    assert_eq!(paired.get("deviceId"), Some(&Value::from("device-1")));
    assert_eq!(pairing.issued(), 1);
    assert_eq!(code(pairing.service.exchange(&invalid, "another-source").await), ErrorCode::RateLimited);
}

/// ts: invalid, expired, and consumed proofs remain rate-limited normally
#[tokio::test]
async fn invalid_expired_and_consumed_proofs_remain_rate_limited_normally() {
    let expired = fixture(Options::default());
    let window = expired.begin();
    expired.advance(5 * 60_000);
    let input = exchange(&secret(&window), true, false, false);
    for _ in 0..10 {
        assert_eq!(code(expired.service.exchange(&input, "expired-source").await), ErrorCode::PairingExpired);
    }
    assert_eq!(code(expired.service.exchange(&input, "expired-source").await), ErrorCode::RateLimited);

    let consumed = fixture(Options::default());
    let window = consumed.begin();
    let input = exchange(&secret(&window), true, false, false);
    consumed.service.exchange(&input, "consumed-source").await.unwrap();
    for _ in 0..10 {
        assert_eq!(code(consumed.service.exchange(&input, "consumed-source").await), ErrorCode::PairingAlreadyUsed);
    }
    assert_eq!(code(consumed.service.exchange(&input, "consumed-source").await), ErrorCode::RateLimited);
    assert_eq!(consumed.issued(), 1);

    let malformed = fixture(Options::default());
    malformed.begin();
    let input = json!({ "invalid": true });
    for _ in 0..10 {
        assert_eq!(code(malformed.service.exchange(&input, "malformed-source").await), ErrorCode::InvalidRequest);
    }
    assert_eq!(code(malformed.service.exchange(&input, "malformed-source").await), ErrorCode::RateLimited);
}

/// ts: manual bootstrap follows pairing expiry, replacement, consumption, and exact code grammar
#[tokio::test]
async fn manual_bootstrap_follows_pairing_expiry_replacement_consumption_and_exact_code_grammar() {
    assert_eq!(
        aiden_remote_crypto::normalize_manual_pairing_code("0123-4567-89AB-CDEF-GHJK").unwrap(),
        "0123456789ABCDEFGHJK"
    );
    for invalid in ["0123-4567-89AB-CDEF-GHJI", "0123-4567-89AB-CDEF-GHJＫ", "0123-4567-89AB-CDEF"] {
        assert_eq!(aiden_remote_crypto::normalize_manual_pairing_code(invalid), Err(CryptoError::InvalidManualCode));
    }

    let pairing = fixture(Options::default());
    assert_eq!(code(pairing.service.manual_bootstrap()), ErrorCode::PairingClosed);
    let first = pairing.begin();
    pairing.service.seal_manual_payload(&first.session_id, "first").unwrap();
    let first_ciphertext = pairing.service.manual_bootstrap().unwrap().get("ciphertext").cloned().unwrap();
    let second = pairing.begin();
    pairing.service.seal_manual_payload(&second.session_id, "second").unwrap();
    assert_ne!(pairing.service.manual_bootstrap().unwrap().get("ciphertext"), Some(&first_ciphertext));
    pairing.service.exchange(&exchange(&secret(&second), true, false, false), "phone").await.unwrap();
    assert_eq!(code(pairing.service.manual_bootstrap()), ErrorCode::PairingAlreadyUsed);

    let expiring = fixture(Options::default());
    let window = expiring.begin();
    expiring.service.seal_manual_payload(&window.session_id, "payload").unwrap();
    expiring.advance(5 * 60_000);
    assert_eq!(code(expiring.service.manual_bootstrap()), ErrorCode::PairingExpired);
}

/// Issues one deferred credential behind caller-held channels, honoring the commit fence.
struct DeferredDevices {
    started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    committed: AtomicUsize,
}

impl PairingDevices for DeferredDevices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        let started = self.started.lock().unwrap().take();
        let release = self.release.lock().unwrap().take();
        Box::pin(async move {
            if let Some(started) = started {
                let _ignored = started.send(());
            }
            if let Some(release) = release {
                let _ignored = release.await;
            }
            let authorize = input.authorize_commit.expect("the service always fences the commit");
            if !authorize() {
                return Err(HostError::service(
                    ErrorCode::PairingClosed,
                    "This pairing window was closed before the device was created.",
                    403,
                ));
            }
            self.committed.fetch_add(1, Ordering::SeqCst);
            Ok(IssuedCredential {
                credential: encode_base64url(&[8; 32]),
                device: DeviceProjection {
                    id: "device-race".into(),
                    name: input.name,
                    device_type: input.device_type.unwrap(),
                    client_version: input.client_version,
                    capabilities: input.capabilities.unwrap_or_default(),
                    created_at: 1_000,
                    last_seen_at: 0,
                    revoked_at: None,
                },
            })
        })
    }

    fn revoke_device<'a>(&'a self, _device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async { Ok(true) })
    }
}

/// ts: closing or replacing a consumed window fences deferred credential issuance
#[tokio::test]
async fn closing_or_replacing_a_consumed_window_fences_deferred_credential_issuance() {
    for replace in [false, true] {
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let (release_tx, release) = tokio::sync::oneshot::channel();
        let devices = Arc::new(DeferredDevices {
            started: Mutex::new(Some(started_tx)),
            release: Mutex::new(Some(release)),
            committed: AtomicUsize::new(0),
        });
        let service = Arc::new(PairingService::new(
            "instance-1",
            devices.clone(),
            PairingDependencies { now: Arc::new(|| 1_000), random: Arc::new(CountingRandom(AtomicU8::new(0))) },
            PairingHooks::default(),
        ));
        let opened = service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan).unwrap();
        let pending = tokio::spawn({
            let service = service.clone();
            let input = exchange(&secret(&opened), true, false, false);
            async move { service.exchange(&input, "phone").await }
        });
        started.await.unwrap();
        assert_eq!(service.status().unwrap().state, PairingState::Finishing);
        if replace {
            service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan).unwrap();
        } else {
            assert!(service.close(Some(&opened.session_id)));
        }
        release_tx.send(()).unwrap();
        assert_eq!(code(pending.await.unwrap()), ErrorCode::PairingClosed);
        assert_eq!(devices.committed.load(Ordering::SeqCst), 0);
        if replace {
            assert_ne!(service.status().unwrap().session_id, opened.session_id);
        } else {
            assert!(service.status().is_none());
        }
    }
}

/// Commits the device record, then runs the host's close/replace hook before returning it.
struct CommitDevices {
    on_committed: Arc<dyn Fn() + Send + Sync>,
    revoked: Arc<Mutex<Vec<String>>>,
    revoke_fails: bool,
}

impl PairingDevices for CommitDevices {
    fn issue_device(&self, input: IssueDeviceInput) -> BoxFut<'_, HostResult<IssuedCredential>> {
        Box::pin(async move {
            assert!(input.authorize_commit.expect("the service always fences the commit")());
            (self.on_committed)();
            Ok(IssuedCredential {
                credential: encode_base64url(&[8; 32]),
                device: DeviceProjection {
                    id: "device-late".into(),
                    name: input.name,
                    device_type: input.device_type.unwrap(),
                    client_version: input.client_version,
                    capabilities: input.capabilities.unwrap_or_default(),
                    created_at: 1_000,
                    last_seen_at: 0,
                    revoked_at: None,
                },
            })
        })
    }

    fn revoke_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, HostResult<bool>> {
        self.revoked.lock().unwrap().push(device_id.to_owned());
        let fails = self.revoke_fails;
        Box::pin(async move {
            if fails {
                return Err(HostError::msg("disk failed"));
            }
            Ok(true)
        })
    }
}

/// ts: a window closed while the device record is being written leaves no working device
#[tokio::test]
async fn a_window_closed_while_the_device_record_is_being_written_leaves_no_working_device() {
    for replace in [false, true] {
        let revoked: Arc<Mutex<Vec<String>>> = Arc::default();
        let cell: Arc<std::sync::OnceLock<Arc<PairingService>>> = Arc::default();
        let service = Arc::new(PairingService::new(
            "instance-1",
            Arc::new(CommitDevices {
                on_committed: {
                    let cell = cell.clone();
                    Arc::new(move || {
                        let service = cell.get().expect("service set before exchange");
                        if replace {
                            drop(service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan));
                        } else {
                            let session = service.status().unwrap().session_id;
                            assert!(service.close(Some(&session)));
                        }
                    })
                },
                revoked: revoked.clone(),
                revoke_fails: false,
            }),
            PairingDependencies { now: Arc::new(|| 1_000), random: Arc::new(CountingRandom(AtomicU8::new(0))) },
            PairingHooks::default(),
        ));
        cell.set(service.clone()).map_err(|_| ()).unwrap();
        let opened = service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan).unwrap();
        let input = exchange(&secret(&opened), true, false, false);
        assert_eq!(code(service.exchange(&input, "phone").await), ErrorCode::PairingClosed);
        assert_eq!(revoked.lock().unwrap().as_slice(), ["device-late"]);
    }
}

/// ts: a revocation that fails after a closed window still reports the window as closed
#[tokio::test]
async fn a_revocation_that_fails_after_a_closed_window_still_reports_the_window_as_closed() {
    let cell: Arc<std::sync::OnceLock<Arc<PairingService>>> = Arc::default();
    let service = Arc::new(PairingService::new(
        "instance-1",
        Arc::new(CommitDevices {
            on_committed: {
                let cell = cell.clone();
                Arc::new(move || {
                    let service = cell.get().expect("service set before exchange");
                    let session = service.status().unwrap().session_id;
                    assert!(service.close(Some(&session)));
                })
            },
            revoked: Arc::default(),
            revoke_fails: true,
        }),
        PairingDependencies { now: Arc::new(|| 1_000), random: Arc::new(CountingRandom(AtomicU8::new(0))) },
        PairingHooks::default(),
    ));
    cell.set(service.clone()).map_err(|_| ()).unwrap();
    let opened = service.begin(ENDPOINT, &fingerprint(), PairingTransport::Lan).unwrap();
    let input = exchange(&secret(&opened), true, false, false);
    assert_eq!(code(service.exchange(&input, "phone").await), ErrorCode::PairingClosed);
}

/// ts: a credential issued before bootstrap expiry remains finishing after the scan deadline
#[tokio::test]
async fn a_credential_issued_before_bootstrap_expiry_remains_finishing_after_the_scan_deadline() {
    let pairing = fixture(Options::default());
    let opened = pairing.begin();
    pairing.advance(5 * 60_000 - 1);
    pairing.service.exchange(&exchange(&secret(&opened), true, false, false), "source").await.unwrap();
    pairing.advance(2);
    let status = pairing.service.status().unwrap();
    assert_eq!(status.session_id, opened.session_id);
    assert_eq!(status.state, PairingState::Finishing);
    assert_eq!(status.device_id.as_deref(), Some("device-1"));
}

fn device_entry(id: &str, device_type: DeviceType, revoked_at: Option<i64>) -> DeviceProjection {
    DeviceProjection {
        id: id.into(),
        name: id.into(),
        device_type,
        client_version: "1.0".into(),
        capabilities: Vec::new(),
        created_at: 1_000,
        last_seen_at: 1_000,
        revoked_at,
    }
}

fn capture_phone_paired(seam: &PhonePairedSeam) -> Arc<Mutex<Vec<PhonePairedEvent>>> {
    let sent: Arc<Mutex<Vec<PhonePairedEvent>>> = Arc::default();
    let sink = Arc::clone(&sent);
    seam.set_reporter(Some(Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    })));
    sent
}

/// ts: a paired phone counts once with its route and the phones in use; a desktop or a failed issue does not
#[tokio::test]
async fn a_paired_phone_counts_once_with_its_route_and_the_phones_in_use_a_desktop_or_a_failed_issue_does_not() {
    let seam = Arc::new(PhonePairedSeam::new());
    let sent = capture_phone_paired(&seam);

    let failed = fixture(Options { issue_fails: true, analytics_seam: Some(Arc::clone(&seam)), ..Options::default() });
    let opened = failed.begin();
    assert!(failed.service.exchange(&exchange(&secret(&opened), true, false, false), "phone").await.is_err());

    let desktop = fixture(Options { analytics_seam: Some(Arc::clone(&seam)), ..Options::default() });
    let opened = desktop.begin();
    desktop
        .service
        .exchange(&with(exchange(&secret(&opened), true, false, false), "deviceType", "mac".into()), "desktop")
        .await
        .unwrap();
    seam.settled().await;
    assert!(sent.lock().unwrap().is_empty());

    let phone = fixture(Options {
        devices: vec![
            device_entry("d1", DeviceType::Iphone, None),
            device_entry("d2", DeviceType::Android, None),
            device_entry("d3", DeviceType::Ipad, Some(5)),
            device_entry("d4", DeviceType::Mac, None),
        ],
        analytics_seam: Some(Arc::clone(&seam)),
        ..Options::default()
    });
    let opened = phone.service.begin(ENDPOINT, &fingerprint(), PairingTransport::Tailscale).unwrap();
    phone.service.exchange(&exchange(&secret(&opened), true, false, false), "phone").await.unwrap();
    seam.settled().await;
    assert_eq!(*sent.lock().unwrap(), vec![PhonePairedEvent { transport: "tailscale", device_count: "2-3" }]);
}

/// ts: phone count metadata cannot move an earlier pairing to a new analytics sender
#[tokio::test]
async fn phone_count_metadata_cannot_move_an_earlier_pairing_to_a_new_analytics_sender() {
    let seam = Arc::new(PhonePairedSeam::new());
    let previous = capture_phone_paired(&seam);
    let (release_tx, held_rx) = tokio::sync::oneshot::channel();
    let phone = fixture(Options {
        before_device_list: Some(held_rx),
        analytics_seam: Some(Arc::clone(&seam)),
        ..Options::default()
    });
    let opened = phone.begin();
    phone.service.exchange(&exchange(&secret(&opened), true, false, false), "phone").await.unwrap();
    let current = capture_phone_paired(&seam);
    let _ignored = release_tx.send(());
    seam.settled().await;
    assert!(previous.lock().unwrap().is_empty());
    assert!(current.lock().unwrap().is_empty(), "the earlier pairing cannot be attributed to the replacement sender");
}
