//! A temp profile served by a real [`Host`] on `127.0.0.1:0`, seeded with the keyless LM Studio
//! provider on the fake provider and one workspace folder.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_fake_provider::{E2E_MODEL_ID, FakeProvider, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_profile::{HostProbe, RuntimeProfileId};
use aiden_remote_host::HostResult;
use aiden_remote_host::state::StateDependencies;
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::push::RelaySender;
use aiden_remote_server::server::{BindMode, RunningServer};
use aiden_server::host::{Host, HostOpenError, HostOptions};
use sha2::Digest as _;

use crate::client::Client;

/// The seeded workspace id.
pub const WORKSPACE_ID: &str = "workspace-e2e";

/// A probe that names a fixed host and treats `alive` pids as running.
pub struct FakeProbe {
    pub alive: Vec<u32>,
}

impl HostProbe for FakeProbe {
    fn hostname(&self) -> String {
        "aiden-test-host".to_owned()
    }
    fn pid(&self) -> u32 {
        1
    }
    fn is_alive(&self, pid: u32) -> bool {
        self.alive.contains(&pid)
    }
}

/// Points Electron's `SingletonLock` at `pid` on the fake host.
pub fn fake_singleton_lock(user_data: &Path, pid: u32) {
    std::os::unix::fs::symlink(format!("aiden-test-host-{pid}"), user_data.join("SingletonLock")).unwrap();
}

/// Fast credential digests (the TS tests' sha256 stand-in for scrypt).
pub struct FastDigest(AtomicU64);

impl StateDependencies for FastDigest {
    fn now(&self) -> i64 {
        aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
    }
    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let seed = self.0.fetch_add(1, Ordering::SeqCst);
        Ok((0..size).map(|i| (seed as u8).wrapping_mul(29).wrapping_add(i as u8)).collect())
    }
    fn derive_credential_digest(&self, credential: String, salt: Vec<u8>) -> BoxFut<'static, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut hasher = sha2::Sha256::new();
            hasher.update(credential.as_bytes());
            hasher.update(&salt);
            Ok(hasher.finalize().to_vec())
        })
    }
}

fn write_json(path: &Path, value: &Value) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{}\n", aiden_json::to_string(value))).unwrap();
}

/// userData, the portable root, home and a workspace folder under one temp folder.
pub struct Profile {
    pub root: tempfile::TempDir,
    pub user_data: PathBuf,
    pub config_dir: PathBuf,
    pub home: PathBuf,
    pub workspace: PathBuf,
}

impl Profile {
    /// A profile whose provider is the fake at `base_url`.
    pub fn new(base_url: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let user_data = root.path().join("userData");
        let config_dir = root.path().join("home/.aiden");
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        for dir in [&user_data, &config_dir, &workspace] {
            std::fs::create_dir_all(dir).unwrap();
        }
        write_json(
            &config_dir.join("config.json"),
            &json!({
                "providers": [{
                    "id": LM_STUDIO_PROVIDER_ID,
                    "kind": "openai",
                    "label": "LM Studio (local)",
                    "baseUrl": base_url,
                    "needsKey": false,
                    "deployment": "local",
                    "defaultModel": E2E_MODEL_ID,
                    "isPreset": false,
                    "isBuiltin": false,
                }],
                "providerIdAliases": {},
                "mcpServers": [],
                "skills": [],
            }),
        );
        // The split layout the config store writes: portable intent above, this machine's
        // discovered models in the local cache (a portable `models` field is never trusted).
        write_json(
            &user_data.join("provider-model-cache.json"),
            &json!({ "byProvider": { LM_STUDIO_PROVIDER_ID: { "models": [E2E_MODEL_ID] } } }),
        );
        write_json(
            &user_data.join("config.json"),
            &json!({
                "workspaces": [{
                    "id": WORKSPACE_ID,
                    "name": "Aiden E2E workspace",
                    "folderPath": workspace.to_string_lossy().as_ref(),
                    "permission": "ask",
                    "createdAt": 1_767_225_600_000.0,
                    "updatedAt": 1_767_225_600_000.0,
                }],
                "seeded": true,
                "aidenDirMigratedAt": 1_767_225_600_000.0,
            }),
        );
        Self { root, user_data, config_dir, home, workspace }
    }

    /// Host options over this profile. `fast_digest: false` uses the production scrypt.
    pub fn options(&self, probe: Arc<dyn HostProbe>, fast_digest: bool) -> HostOptions {
        HostOptions {
            user_data: self.user_data.clone(),
            config_dir: self.config_dir.clone(),
            home: self.home.clone(),
            profile: RuntimeProfileId::Development,
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::RandomIds),
            random: Arc::new(aiden_remote_crypto::OsRandom),
            state_deps: fast_digest.then(|| Arc::new(FastDigest(AtomicU64::new(1))) as Arc<dyn StateDependencies>),
            host_probe: probe,
            endpoint_host: "aiden-test.local".to_owned(),
            certificate_hostnames: vec!["aiden-test".to_owned()],
            computer_name: "Aiden Test".to_owned(),
            app_version: "0.1.0".to_owned(),
            child_env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
            sse: aiden_remote_server::sse::SseTiming::default(),
            log: Arc::new(|_| {}),
            identity_clock: None,
            tls_refresh_interval: aiden_server::host::TLS_REFRESH_INTERVAL,
            port_candidates: None,
            push_sender: Arc::new(RelaySender::from_env(&aiden_core::EnvSnapshot::empty())),
        }
    }

    /// Opens the profile.
    pub async fn open(&self, probe: Arc<dyn HostProbe>, fast_digest: bool) -> Result<Host, HostOpenError> {
        Host::open(self.options(probe, fast_digest)).await
    }
}

/// A served profile.
pub struct Served {
    pub provider: FakeProvider,
    pub profile: Profile,
    pub host: Host,
    pub running: Option<RunningServer>,
    pub client: Client,
}

impl Served {
    /// Seeds, opens and serves a fresh profile.
    pub async fn start() -> Self {
        let provider = FakeProvider::start().unwrap();
        let profile = Profile::new(&provider.base_url());
        Self::start_with(provider, profile, true).await
    }

    /// Opens and serves `profile`.
    pub async fn start_with(provider: FakeProvider, profile: Profile, fast_digest: bool) -> Self {
        let host = profile.open(Arc::new(FakeProbe { alive: Vec::new() }), fast_digest).await.unwrap();
        let running = host.serve(Some(0), BindMode::Loopback).await.unwrap();
        let addr = running.local_addr;
        let client = Client::new(&host.tls.ca_certificate, addr);
        Self { provider, profile, host, running: Some(running), client }
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.running.as_ref().map_or(0, |r| r.local_addr.port())
    }

    /// Stops and drains.
    pub async fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            self.host.stop(running, std::time::Duration::from_secs(5)).await;
        }
    }
}

/// No `null` anywhere: optional fields are omitted, never written as `null`.
pub fn assert_no_nulls(value: &Value, path: &str) {
    match value {
        Value::Null => panic!("{path} is null; optional fields must be omitted"),
        Value::Array(items) => items.iter().enumerate().for_each(|(i, v)| assert_no_nulls(v, &format!("{path}[{i}]"))),
        Value::Object(object) => object.iter().for_each(|(k, v)| assert_no_nulls(v, &format!("{path}.{k}"))),
        _ => {}
    }
}

/// `value` with every object's keys sorted. Key order follows the TS projections, which the
/// DTO field order does not always match (`/server` writes `connectionMode` before `features`).
fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = aiden_json::Object::new();
            for (key, value) in entries {
                out.insert(key.as_str(), sorted(value));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Decodes `value` as contract DTO `T` (unknown fields refused) and re-encodes it: equal
/// values prove every field is known, typed and omitted rather than null.
pub fn shape<T: serde::de::DeserializeOwned + serde::Serialize>(value: &Value, label: &str) {
    assert_no_nulls(value, label);
    let decoded: T = aiden_remote_proto::dto::from_value(value).unwrap_or_else(|e| panic!("{label}: {e}"));
    let encoded = aiden_remote_proto::dto::to_value(&decoded).unwrap();
    assert_eq!(
        aiden_json::to_string(&sorted(&encoded)),
        aiden_json::to_string(&sorted(value)),
        "{label} round-trips through its DTO"
    );
}

/// A string field.
pub fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}
