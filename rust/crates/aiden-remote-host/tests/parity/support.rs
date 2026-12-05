//! Shared fixtures: the TS tests' deterministic state storage and dependencies.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_remote_host::state::{
    BotsSupported, DeviceType, IssueDeviceInput, IssuedCredential, StateDependencies, StateHostPolicy, StateRegistry,
    StateStorage, create_default_state,
};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use sha2::Digest;

/// `createDefaultAidenRemoteState(() => Buffer.alloc(24, fill), name)` as stored JSON.
pub fn default_doc(fill: u8, name: Option<&str>) -> Value {
    create_default_state(&mut |size| vec![fill; size], name, None).unwrap().to_value()
}

/// Walks `a.0.b` paths.
pub fn at<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.').filter(|key| !key.is_empty()).fold(value, |current, key| match key.parse::<usize>() {
        Ok(index) => &current.as_array().unwrap()[index],
        Err(_) => current.get(key).unwrap_or_else(|| panic!("missing {key} in {path}")),
    })
}

/// Mutable [`at`].
pub fn at_mut<'a>(value: &'a mut Value, path: &str) -> &'a mut Value {
    path.split('.').filter(|key| !key.is_empty()).fold(value, |current, key| match key.parse::<usize>() {
        Ok(index) => &mut current.as_array_mut().unwrap()[index],
        Err(_) => current.as_object_mut().unwrap().get_mut(key).unwrap(),
    })
}

/// The object at a path.
pub fn obj_mut<'a>(value: &'a mut Value, path: &str) -> &'a mut Object {
    at_mut(value, path).as_object_mut().unwrap()
}

/// Pushes capability strings onto a stored device.
pub fn push_caps(document: &mut Value, device: usize, caps: &[&str]) {
    let list = at_mut(document, &format!("devices.{device}.capabilities")).as_array_mut().unwrap();
    list.extend(caps.iter().map(|c| Value::from(*c)));
}

/// Capability strings of a stored device.
pub fn caps(document: &Value, device: usize) -> Vec<String> {
    at(document, &format!("devices.{device}.capabilities"))
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect()
}

#[derive(Default)]
pub struct MemStorage {
    pub stored: Mutex<Value>,
    pub writes: Mutex<Vec<Value>>,
    pub fail_next: AtomicBool,
    /// The next save never completes, so a test can drop the caller mid-write.
    pub hang_next: AtomicBool,
}

impl StateStorage for MemStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move { Ok(self.stored.lock().unwrap().clone()) })
    }

    fn save(&self, document: Value) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            if self.hang_next.swap(false, Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(HostError::msg("disk unavailable"));
            }
            *self.stored.lock().unwrap() = document.clone();
            self.writes.lock().unwrap().push(document);
            Ok(())
        })
    }
}

pub struct TestDeps {
    pub now: AtomicI64,
    pub counter: AtomicU8,
    /// `Some(fill)` uses `Buffer.alloc(size, fill)` for every call.
    pub fixed_fill: Option<u8>,
    pub block_digest: AtomicBool,
    pub gate: tokio::sync::watch::Sender<bool>,
}

impl TestDeps {
    pub fn new(now: i64, fixed_fill: Option<u8>) -> Self {
        Self {
            now: AtomicI64::new(now),
            counter: AtomicU8::new(0),
            fixed_fill,
            block_digest: AtomicBool::new(false),
            gate: tokio::sync::watch::channel(false).0,
        }
    }
}

impl StateDependencies for TestDeps {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let fill = self.fixed_fill.unwrap_or_else(|| self.counter.fetch_add(1, Ordering::SeqCst).wrapping_add(1));
        Ok(vec![fill; size])
    }

    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        let blocked = self.block_digest.load(Ordering::SeqCst);
        let mut gate = self.gate.subscribe();
        Box::pin(async move {
            if blocked {
                while !*gate.borrow() {
                    gate.changed().await.unwrap();
                }
            }
            let mut hasher = sha2::Sha256::new();
            hasher.update(credential.as_bytes());
            hasher.update(&salt);
            Ok(hasher.finalize().to_vec())
        })
    }
}

struct Policy(bool);

impl StateHostPolicy for Policy {
    fn bot_capabilities_supported(&self) -> bool {
        self.0
    }
}

/// The TS `fixture(initial?, botCapabilitiesSupported)`.
pub struct Fixture {
    pub registry: Arc<StateRegistry>,
    pub storage: Arc<MemStorage>,
    pub deps: Arc<TestDeps>,
}

impl Fixture {
    pub fn new(initial: Option<Value>) -> Self {
        Self::with_policy(initial, true)
    }

    pub fn with_policy(initial: Option<Value>, bots: bool) -> Self {
        let storage = Arc::new(MemStorage::default());
        *storage.stored.lock().unwrap() = initial.unwrap_or_else(|| default_doc(7, None));
        Self::from_parts(storage, Arc::new(TestDeps::new(1_000, None)), bots)
    }

    pub fn from_parts(storage: Arc<MemStorage>, deps: Arc<TestDeps>, bots: bool) -> Self {
        let policy: Arc<dyn StateHostPolicy> = if bots { Arc::new(BotsSupported) } else { Arc::new(Policy(false)) };
        let registry = Arc::new(StateRegistry::new(storage.clone(), deps.clone(), policy));
        Self { registry, storage, deps }
    }

    pub fn stored(&self) -> Value {
        self.storage.stored.lock().unwrap().clone()
    }

    pub fn writes(&self) -> usize {
        self.storage.writes.lock().unwrap().len()
    }

    pub fn set_now(&self, now: i64) {
        self.deps.now.store(now, Ordering::SeqCst);
    }

    pub fn fail_next_save(&self) {
        self.storage.fail_next.store(true, Ordering::SeqCst);
    }

    pub async fn issue(&self, name: &str, device_type: DeviceType, version: &str) -> IssuedCredential {
        self.registry.issue_device(input(name, device_type, version)).await.unwrap()
    }
}

/// `{ name, type, clientVersion }`.
pub fn input(name: &str, device_type: DeviceType, version: &str) -> IssueDeviceInput {
    IssueDeviceInput {
        name: name.to_owned(),
        device_type: Some(device_type),
        client_version: version.to_owned(),
        ..IssueDeviceInput::default()
    }
}

/// Parses wire capability names.
pub fn capabilities(names: &[&str]) -> Vec<aiden_remote_proto::Capability> {
    names.iter().map(|n| aiden_remote_proto::Capability::parse(n).unwrap()).collect()
}
