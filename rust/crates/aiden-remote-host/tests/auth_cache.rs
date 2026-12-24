//! Behavioral + performance verification for B-39 `#1115`:
//! Remote auth digest cache, in-flight scrypt coalescing, salt/digest rotation miss, and immediate
//! revocation invalidation (eviction BEFORE revocation is acknowledged).

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::Value;
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use aiden_remote_host::HostResult;
use aiden_remote_host::state::{
    DeviceType, IssueDeviceInput, StateDependencies, StateHostPolicy, StateRegistry, StateStorage, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use tokio::sync::Notify;

struct MemoryStorage {
    value: Mutex<Value>,
    block_next_save: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl MemoryStorage {
    fn new(initial: Value) -> Self {
        Self { value: Mutex::new(initial), block_next_save: Mutex::new(None) }
    }

    fn pause_next_save(&self) -> (Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.block_next_save.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((Arc::clone(&entered), Arc::clone(&release)));
        (entered, release)
    }
}

impl StateStorage for MemoryStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        let value = self.value.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { Ok(value) })
    }

    fn save(&self, value: Value) -> BoxFut<'_, HostResult<()>> {
        let gate = self.block_next_save.lock().unwrap_or_else(PoisonError::into_inner).take();
        Box::pin(async move {
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            *self.value.lock().unwrap_or_else(PoisonError::into_inner) = value;
            Ok(())
        })
    }
}

struct CountingDeps {
    now: AtomicI64,
    derivations: AtomicUsize,
    real_scrypt: bool,
    derive_delay_ms: u64,
}

impl StateDependencies for CountingDeps {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        OsRandom.bytes(size).map_err(|err| aiden_remote_host::HostError::msg(err.to_string()))
    }

    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        self.derivations.fetch_add(1, Ordering::SeqCst);
        let real_scrypt = self.real_scrypt;
        let delay = self.derive_delay_ms;
        Box::pin(async move {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            if real_scrypt {
                let digest = tokio::task::spawn_blocking(move || {
                    aiden_remote_crypto::derive_credential_digest(&credential, &salt)
                })
                .await
                .map_err(|err| aiden_remote_host::HostError::msg(err.to_string()))?
                .map_err(|err| aiden_remote_host::HostError::msg(err.to_string()))?;
                Ok(digest.to_vec())
            } else {
                use sha2::{Digest as _, Sha256};
                let mut h = Sha256::new();
                h.update(&salt);
                h.update(credential.as_bytes());
                Ok(h.finalize().to_vec())
            }
        })
    }
}

struct AllBotsPolicy;
impl StateHostPolicy for AllBotsPolicy {
    fn bot_capabilities_supported(&self) -> bool {
        true
    }
}

fn new_registry(
    real_scrypt: bool,
    derive_delay_ms: u64,
) -> HostResult<(Arc<StateRegistry>, Arc<MemoryStorage>, Arc<CountingDeps>)> {
    let mut rnd = |n: usize| OsRandom.bytes(n).unwrap_or_else(|_| vec![0u8; n]);
    let initial = create_default_state(&mut rnd, Some("Studio"), None)?.to_value();
    let storage = Arc::new(MemoryStorage::new(initial));
    let deps = Arc::new(CountingDeps {
        now: AtomicI64::new(10_000),
        derivations: AtomicUsize::new(0),
        real_scrypt,
        derive_delay_ms,
    });
    let registry = Arc::new(StateRegistry::new(storage.clone(), deps.clone(), Arc::new(AllBotsPolicy)));
    Ok((registry, storage, deps))
}

#[tokio::test]
async fn caches_verified_credential_coalesces_50_parallel_misses_and_misses_on_salt_rotation() {
    let (registry, _storage, deps) = new_registry(false, 25).unwrap();
    let issued = registry
        .issue_device(IssueDeviceInput {
            name: "iPhone".to_owned(),
            device_type: Some(DeviceType::Mac),
            client_version: "1.0".to_owned(),
            capabilities: Some(vec![Capability::ChatRead]),
            accepts_bot_capabilities: false,
            accepts_progress_capabilities: false,
            authorize_commit: None,
        })
        .await
        .unwrap();
    // Reset counter after issuance derivation.
    deps.derivations.store(0, Ordering::SeqCst);

    // 50 parallel cold-cache requests for the same credential must coalesce into 1 derivation.
    let mut handles = Vec::with_capacity(50);
    for _ in 0..50 {
        let reg = Arc::clone(&registry);
        let cred = issued.credential.clone();
        handles.push(tokio::spawn(async move { reg.authenticate(&cred).await.unwrap().unwrap() }));
    }
    for h in handles {
        let auth = h.await.unwrap();
        assert_eq!(auth.id, issued.device.id);
        assert!(!auth.revoked);
    }
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 1, "50 parallel cold requests must derive once");

    // 20 subsequent sequential requests hit the HMAC cache with 0 extra derivations.
    for _ in 0..20 {
        let auth = registry.authenticate(&issued.credential).await.unwrap().unwrap();
        assert_eq!(auth.id, issued.device.id);
        assert!(!auth.revoked);
    }
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 1, "warm cache must not re-derive");

    // Wrong credential never hits cache.
    let wrong = "Z".repeat(43);
    assert!(registry.authenticate(&wrong).await.unwrap().is_none());

    // Rotating the stored salt invalidates the cached HMAC tag immediately and forces re-derivation.
    let mut doc = registry.snapshot().await.unwrap();
    let new_salt = OsRandom.bytes(32).unwrap();
    let new_digest = deps.derive_credential_digest(issued.credential.clone(), new_salt.clone()).await.unwrap();
    deps.derivations.store(0, Ordering::SeqCst);
    doc.devices[0].credential_salt =
        base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &new_salt);
    doc.devices[0].credential_digest =
        base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &new_digest);
    registry.replace_cached_document_for_test(doc).await;

    let auth_after_rotate = registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert_eq!(auth_after_rotate.id, issued.device.id);
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 1, "salt rotation must miss cache and re-derive");
}

#[tokio::test]
async fn revoking_a_device_takes_effect_at_once_even_before_revocation_save_completes() {
    let (registry, storage, deps) = new_registry(false, 0).unwrap();
    let issued = registry
        .issue_device(IssueDeviceInput {
            name: "iPhone".to_owned(),
            device_type: Some(DeviceType::Mac),
            client_version: "1.0".to_owned(),
            capabilities: Some(vec![Capability::ChatRead]),
            accepts_bot_capabilities: false,
            accepts_progress_capabilities: false,
            authorize_commit: None,
        })
        .await
        .unwrap();

    // Warm the auth cache.
    assert!(!registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
    deps.derivations.store(0, Ordering::SeqCst);
    assert!(!registry.authenticate(&issued.credential).await.unwrap().unwrap().revoked);
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 0, "second auth must hit cache");

    // Pause the storage save inside revoke_device so we observe behavior BEFORE revocation settles.
    let (save_entered, save_release) = storage.pause_next_save();
    let revoke_fut = registry.revoke_device(&issued.device.id);

    // Even BEFORE polling revoke_fut, the synchronous fence + cache eviction MUST already reject!
    assert!(registry.is_device_blocked(&issued.device.id), "fence must be raised synchronously");
    assert!(
        registry.acquire_device_authorization(&issued.device.id, false).is_err(),
        "new authorizations must be refused before revoke_device even completes"
    );

    // Drive revoke_fut up to the paused save: the device must still be blocked there.
    let while_saving = async {
        save_entered.notified().await;
        let blocked = registry.is_device_blocked(&issued.device.id);
        save_release.notify_one();
        blocked
    };
    let (revoked, blocked_while_saving) = tokio::join!(revoke_fut, while_saving);
    assert!(revoked.unwrap());
    assert!(blocked_while_saving, "the device must stay blocked while the revocation is being saved");
    assert!(registry.is_device_blocked(&issued.device.id));

    // After revocation settles, authenticate MUST return revoked=true and NEVER use a stale cache entry.
    let after = registry.authenticate(&issued.credential).await.unwrap().unwrap();
    assert!(after.revoked, "revoked device must immediately report revoked=true");
    assert!(deps.derivations.load(Ordering::SeqCst) >= 1, "revoked device must not receive an unrevoked cache hit");
}

#[tokio::test]
async fn real_scrypt_auth_cache_benchmark_is_measurably_faster_than_cold_derivation() {
    let (registry, _storage, deps) = new_registry(true, 0).unwrap();
    let issued = registry
        .issue_device(IssueDeviceInput {
            name: "Mac".to_owned(),
            device_type: Some(DeviceType::Mac),
            client_version: "1.0".to_owned(),
            capabilities: Some(vec![Capability::ChatRead]),
            accepts_bot_capabilities: false,
            accepts_progress_capabilities: false,
            authorize_commit: None,
        })
        .await
        .unwrap();
    deps.derivations.store(0, Ordering::SeqCst);

    // Cold auth (1 real scrypt derivation).
    let cold_start = tokio::time::Instant::now();
    let cold = registry.authenticate(&issued.credential).await.unwrap().unwrap();
    let cold_us = cold_start.elapsed().as_micros();
    assert!(!cold.revoked);
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 1);

    // Warm auths (20 HMAC cache hits, 0 scrypt derivations).
    let warm_start = tokio::time::Instant::now();
    for _ in 0..20 {
        let warm = registry.authenticate(&issued.credential).await.unwrap().unwrap();
        assert!(!warm.revoked);
    }
    let warm_total_us = warm_start.elapsed().as_micros();
    let warm_avg_us = warm_total_us / 20;
    assert_eq!(deps.derivations.load(Ordering::SeqCst), 1);
    eprintln!("PERF #1115 auth_cache: cold_scrypt={cold_us}us, warm_avg={warm_avg_us}us (20 calls={warm_total_us}us)");
    assert!(warm_total_us < cold_us, "20 warm HMAC hits ({warm_total_us}us) must beat 1 cold scrypt ({cold_us}us)");
}
