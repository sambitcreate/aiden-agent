//! Shared real-TLS peer test host (port of `main/services/peer-pairing-test-host.ts`).
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::{Value, json};
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use aiden_remote_host::pairing::{PairingDependencies, PairingHooks, PairingService, PairingTransport};
use aiden_remote_host::pairing_requests::{
    PairingAdmissionWindow, PairingRequestDependencies, PairingRequestService, PairingRequestTransport,
    PairingRequestTransportIdentity, PairingRequestTrust,
};
use aiden_remote_host::state::{BotsSupported, StateDependencies, StateRegistry, StateStorage, create_default_state};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_server::devices::{HostSupport, pairing_hooks};
use aiden_remote_server::router::{Request, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::server::{BindMode, ListenerOptions, RunningServer, TlsConfigCell, bind, serve};
use aiden_remote_server::sse::SseTiming;
use aiden_remote_tls::{TlsIdentity, TlsIdentityOptions, load_or_create_tls_identity, parse_certificate_pem};
use base64::Engine as _;
use sha2::Digest as _;
use tempfile::TempDir;

pub fn now_ms() -> i64 {
    aiden_core::Clock::now_ms(&aiden_core::SystemClock::new())
}

pub struct MemoryStateStorage(Mutex<Value>);

impl MemoryStateStorage {
    pub fn new(doc: Value) -> Self {
        Self(Mutex::new(doc))
    }
}

impl StateStorage for MemoryStateStorage {
    fn load(&self) -> BoxFut<'_, HostResult<Value>> {
        let doc = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Box::pin(async move { Ok(doc) })
    }

    fn save(&self, doc: Value) -> BoxFut<'_, HostResult<()>> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = doc;
        Box::pin(async move { Ok(()) })
    }
}

struct FastStateDeps;

impl StateDependencies for FastStateDeps {
    fn now(&self) -> i64 {
        now_ms()
    }

    fn random_bytes(&self, size: usize) -> HostResult<Vec<u8>> {
        let mut out = vec![0u8; size];
        OsRandom.fill(&mut out).map_err(|_| HostError::msg("random failed"))?;
        Ok(out)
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

pub fn memory_state_registry() -> (Arc<StateRegistry>, String) {
    let doc = create_default_state(
        &mut |size| {
            let mut buf = vec![0u8; size];
            OsRandom.fill(&mut buf).unwrap();
            buf
        },
        Some("Studio Mac"),
        None,
    )
    .unwrap();
    let instance_id = doc.instance_id.clone();
    let storage = Arc::new(MemoryStateStorage::new(doc.to_value()));
    let registry = Arc::new(StateRegistry::new(storage, Arc::new(FastStateDeps), Arc::new(BotsSupported)));
    (registry, instance_id)
}

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub line: String,
    pub headers: HashMap<String, String>,
}

#[derive(Default)]
pub struct PeerTestHostOptions {
    pub display_name: Option<String>,
    pub poll_timeout_ms: Option<i64>,
    pub lan_hostname: Option<String>,
    pub extensions: Option<RouterExtensions>,
    pub chats: Option<Arc<aiden_remote_server::chats::ChatService>>,
}

pub struct PeerTestHost {
    pub instance_id: String,
    pub ca_pem: String,
    pub ca_der_base64: String,
    pub lan_endpoint: String,
    pub lan_address_endpoint: String,
    pub tailscale_endpoint: String,
    pub requests: Arc<PairingRequestService>,
    pub pairing: Arc<PairingService>,
    pub devices: Arc<StateRegistry>,
    pub seen: Arc<Mutex<Vec<String>>>,
    pub received: Arc<Mutex<Vec<RecordedRequest>>>,
    accepting: Arc<AtomicBool>,
    available: Arc<AtomicBool>,
    identity: Arc<Mutex<TlsIdentity>>,
    lan_tls: TlsConfigCell,
    ts_tls: TlsConfigCell,
    lan_server: RunningServer,
    ts_server: RunningServer,
    root: TempDir,
    first_dir: std::path::PathBuf,
    hostnames: Vec<String>,
    rotations: AtomicUsize,
}

fn identity_in(directory: &Path, hostnames: &[String], from: Option<&Path>) -> TlsIdentity {
    if let Some(src) = from {
        std::fs::create_dir_all(directory).unwrap();
        for name in ["ca-key.pem", "ca-certificate.pem"] {
            std::fs::copy(src.join(name), directory.join(name)).unwrap();
        }
    }
    load_or_create_tls_identity(&TlsIdentityOptions::new(directory, hostnames, now_ms())).unwrap()
}

impl PeerTestHost {
    pub async fn start(options: PeerTestHostOptions) -> Self {
        let root = tempfile::tempdir().unwrap();
        let first_dir = root.path().join("a");
        let mut hostnames = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        if let Some(h) = &options.lan_hostname {
            hostnames.push(h.clone());
        }
        let initial_identity = identity_in(&first_dir, &hostnames, None);
        let ca_pem = initial_identity.ca_certificate.clone();
        let parsed_ca = parse_certificate_pem(&ca_pem, "ca").unwrap();
        let ca_der_base64 = base64::engine::general_purpose::STANDARD.encode(&parsed_ca.der);
        let identity = Arc::new(Mutex::new(initial_identity.clone()));

        let (devices, instance_id) = memory_state_registry();
        let display_str = options.display_name.unwrap_or_else(|| "Studio Mac".to_owned());
        let display_name: Arc<dyn Fn() -> String + Send + Sync> = {
            let s = display_str.clone();
            Arc::new(move || s.clone())
        };
        let accepting = Arc::new(AtomicBool::new(true));
        let available = Arc::new(AtomicBool::new(true));

        let lan_tls = TlsConfigCell::new(aiden_remote_tls::server_config(&initial_identity).unwrap());
        let ts_tls = TlsConfigCell::new(aiden_remote_tls::server_config(&initial_identity).unwrap());

        let avail_lan = Arc::clone(&available);
        let mut lan_opts = ListenerOptions::new(0, lan_tls.current());
        lan_opts.bind = BindMode::Loopback;
        lan_opts.tls = lan_tls.clone();
        lan_opts.admit = Some(Arc::new(move || avail_lan.load(Ordering::SeqCst)));
        let lan_listener = bind(&lan_opts).await.unwrap();
        let lan_port = lan_listener.local_addr().unwrap().port();

        let avail_ts = Arc::clone(&available);
        let mut ts_opts = ListenerOptions::new(0, ts_tls.current());
        ts_opts.bind = BindMode::Loopback;
        ts_opts.tls = ts_tls.clone();
        ts_opts.accept_stripped_base_path = true;
        ts_opts.admit = Some(Arc::new(move || avail_ts.load(Ordering::SeqCst)));
        let ts_listener = bind(&ts_opts).await.unwrap();
        let ts_port = ts_listener.local_addr().unwrap().port();

        let lan_address_endpoint = format!("https://127.0.0.1:{lan_port}/api/aiden/v1");
        let lan_endpoint = match &options.lan_hostname {
            Some(h) => format!("https://{h}:{lan_port}/api/aiden/v1"),
            None => lan_address_endpoint.clone(),
        };
        let tailscale_endpoint = format!("https://localhost:{ts_port}/api/aiden/v1");

        let lan_ep_for_req = lan_endpoint.clone();
        let ts_ep_for_req = tailscale_endpoint.clone();
        let id_for_req = identity.clone();
        let ca_der_for_req = ca_der_base64.clone();
        let accepting_for_req = accepting.clone();
        let requests = Arc::new(PairingRequestService::new(PairingRequestDependencies {
            instance_id: instance_id.clone(),
            devices: devices.clone(),
            accepting: Arc::new(move || accepting_for_req.load(Ordering::SeqCst)),
            admission: Arc::new(|| {
                Some(PairingAdmissionWindow { id: "test-host-window".to_owned(), expires_at: i64::MAX })
            }),
            resolve_transport: Arc::new(move |transport| {
                let spki = id_for_req.lock().unwrap_or_else(PoisonError::into_inner).server_spki_sha256.clone();
                let lan_ep = lan_ep_for_req.clone();
                let ts_ep = ts_ep_for_req.clone();
                let ca_b64 = ca_der_for_req.clone();
                Box::pin(async move {
                    Ok(match transport {
                        PairingRequestTransport::Lan => PairingRequestTransportIdentity {
                            endpoint: lan_ep,
                            server_spki_sha256: spki,
                            trust: PairingRequestTrust::PrivateCa { ca_certificate_der_base64: ca_b64 },
                        },
                        PairingRequestTransport::Tailscale => PairingRequestTransportIdentity {
                            endpoint: ts_ep,
                            server_spki_sha256: spki,
                            trust: PairingRequestTrust::System,
                        },
                    })
                })
            }),
            display_name: display_name.clone(),
            bot_capabilities_supported: Arc::new(|| true),
            host_capabilities_supported: Arc::new(|| true),
            progress_capability_supported: None,
            on_changed: None,
            now: Arc::new(now_ms),
            random: Arc::new(OsRandom),
            schedule: None,
            poll_timeout_ms: options.poll_timeout_ms,
        }));

        let support = HostSupport { stream_replay: true, bots: true, skills: true, questions: true };
        let mut hooks: PairingHooks = pairing_hooks(support, display_name.clone());
        hooks.bot_capabilities_supported = Arc::new(|| true);
        hooks.host_capabilities_supported = Arc::new(|| true);
        let pairing = Arc::new(PairingService::new(
            &instance_id,
            devices.clone(),
            PairingDependencies { now: Arc::new(now_ms), random: Arc::new(OsRandom) },
            hooks,
        ));

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let received = Arc::new(Mutex::new(Vec::<RecordedRequest>::new()));

        let make_router = |accept_stripped: bool| {
            let mut ext = options.extensions.clone().unwrap_or_default();
            ext.pairing_requests = Some(requests.clone());
            let seen_c = seen.clone();
            let recv_c = received.clone();
            let observer = ext.on_request.take();
            ext.on_request = Some(Arc::new(move |req: &Request| {
                if let Some(observer) = &observer {
                    observer(req);
                }
                let path_no_query = req.target.split('?').next().unwrap_or(&req.target);
                seen_c.lock().unwrap_or_else(PoisonError::into_inner).push(format!("{} {path_no_query}", req.method));
                let mut headers = HashMap::new();
                for name in [
                    "origin",
                    "aiden-protocol-version",
                    "aiden-pairing-secret",
                    "authorization",
                    "content-type",
                    "last-event-id",
                ] {
                    if let Some(v) = req.headers.get(name) {
                        headers.insert(name.to_owned(), v.to_owned());
                    }
                }
                recv_c
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(RecordedRequest { line: format!("{} {}", req.method, req.target), headers });
            }));
            let deps = RouterDeps {
                instance_id: instance_id.clone(),
                display_name: display_name.clone(),
                app_version: "0.60.0".to_owned(),
                platform: Some("mac".to_owned()),
                host_platform: "darwin",
                host_kind: "desktop",
                connection_mode: Arc::new(|| "both".to_owned()),
                devices: devices.clone(),
                pairing: Some(pairing.clone()),
                chats: options.chats.clone(),
                streams: None,
                workspaces: None,
                models: None,
                usage: None,
                now: Arc::new(now_ms),
                random: Arc::new(OsRandom),
                log: Arc::new(|_| {}),
                sse: SseTiming::default(),
                shutdown: tokio_util::sync::CancellationToken::new(),
            };
            let _ = accept_stripped;
            Arc::new(Router::new(deps).with_extensions(ext))
        };

        let lan_server = serve(make_router(false), lan_listener, &lan_opts).unwrap();
        let ts_server = serve(make_router(true), ts_listener, &ts_opts).unwrap();

        Self {
            instance_id,
            ca_pem,
            ca_der_base64,
            lan_endpoint,
            lan_address_endpoint,
            tailscale_endpoint,
            requests,
            pairing,
            devices,
            seen,
            received,
            accepting,
            available,
            identity,
            lan_tls,
            ts_tls,
            lan_server,
            ts_server,
            root,
            first_dir,
            hostnames,
            rotations: AtomicUsize::new(0),
        }
    }

    pub fn server_spki_sha256(&self) -> String {
        self.identity.lock().unwrap_or_else(PoisonError::into_inner).server_spki_sha256.clone()
    }

    pub fn set_accepting(&self, value: bool) {
        self.accepting.store(value, Ordering::SeqCst);
    }

    pub fn set_available(&self, value: bool) {
        self.available.store(value, Ordering::SeqCst);
    }

    pub fn open_setup_code(&self, lan: bool) -> String {
        let endpoint = if lan { &self.lan_endpoint } else { &self.tailscale_endpoint };
        let spki = self.server_spki_sha256();
        let window = self
            .pairing
            .begin(endpoint, &spki, if lan { PairingTransport::Lan } else { PairingTransport::Tailscale })
            .unwrap();
        let trust = if lan {
            json!({ "mode": "private-ca", "caCertificateDerBase64": self.ca_der_base64 })
        } else {
            json!({ "mode": "system" })
        };
        let payload = json!({
            "kind": "aiden-pairing-v1",
            "bootstrap": window.bootstrap,
            "trust": trust,
        });
        let payload_str = aiden_json::to_string(&payload);
        self.pairing.seal_manual_payload(&window.session_id, &payload_str).unwrap();
        window.manual_code
    }

    pub fn drop_connections(&self) {
        self.lan_server.disconnect_connections();
        self.ts_server.disconnect_connections();
    }

    fn swap_identity(&self, next: TlsIdentity) {
        let cfg = aiden_remote_tls::server_config(&next).unwrap();
        *self.identity.lock().unwrap_or_else(PoisonError::into_inner) = next;
        self.lan_tls.replace(cfg.clone());
        self.ts_tls.replace(cfg);
        self.drop_connections();
    }

    pub fn rotate_leaf(&self) {
        let n = self.rotations.fetch_add(1, Ordering::SeqCst) + 1;
        let next = identity_in(&self.root.path().join(format!("leaf-{n}")), &self.hostnames, Some(&self.first_dir));
        self.swap_identity(next);
    }

    pub fn impersonate(&self) {
        let n = self.rotations.fetch_add(1, Ordering::SeqCst) + 1;
        let next = identity_in(&self.root.path().join(format!("other-{n}")), &self.hostnames, None);
        self.swap_identity(next);
    }

    pub async fn close(self) {
        self.requests.close().await;
        self.lan_server.stop(Duration::from_millis(50)).await;
        self.ts_server.stop(Duration::from_millis(50)).await;
    }
}
