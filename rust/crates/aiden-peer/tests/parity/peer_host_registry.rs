//! port-of: main/services/peer-host-registry.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    EncryptedPeerHostStorage, HostResource, LookupAddress, LookupOptions, NetworkInterfaceAddress, PeerBootstrapClient,
    PeerBootstrapOptions, PeerBootstrapRequest, PeerClient, PeerClientFactory, PeerConnectionFailure,
    PeerConnectionState, PeerCredentialCipher, PeerEncryptedDocument, PeerEncryptedDocumentStore, PeerHostRegistry,
    PeerHostRegistryOptions, PeerHostStorage, PeerIdentityErrorSource, PeerLanAddresses, PeerPairing,
    PeerPairingOptions, PeerPairingTarget, PeerPlatform, PeerRegistryError, PeerRegistryRequestOptions,
    PeerRegistryResponse, PeerRelayTarget, PeerRequest, PeerRequestPartition, PeerRoute, PeerRouteKind,
    PeerRouteOrigin, PeerSetupCodeInput, PeerStreamEnd, PeerStreamEndReason, PeerTransportError,
    PeerTransportErrorCode, PeerTrust, StoredPeerHost, host_resource_key, parse_peer_routes, parse_stored_peer_hosts,
    peer_lan_interface_addresses, peer_request_url, peer_route,
};
use aiden_remote_tls::{TlsIdentityOptions, load_or_create_tls_identity};
use async_trait::async_trait;
use base64::Engine as _;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::support::{PeerTestHost, PeerTestHostOptions};

fn base_trust() -> PeerTrust {
    PeerTrust {
        endpoint: "https://server.example/api/aiden/v1".to_owned(),
        server_spki_sha256: format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([0u8; 32])),
        ca_certificate_der_base64: None,
    }
}

fn saved(id: &str) -> StoredPeerHost {
    let t = base_trust();
    StoredPeerHost {
        id: id.to_owned(),
        name: "Same name".to_owned(),
        endpoint: t.endpoint,
        server_spki_sha256: t.server_spki_sha256,
        ca_certificate_der_base64: None,
        device_id: "device_a".to_owned(),
        credential: "a".repeat(43),
        enabled: true,
        capabilities: vec!["chat:read".to_owned()],
        features: Vec::new(),
        routes: None,
        suppressed_routes: None,
    }
}

fn now_ms() -> i64 {
    super::support::now_ms()
}

fn future_iso(delta_ms: i64) -> String {
    let ms = now_ms() + delta_ms;
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

pub(crate) struct MemStorage {
    hosts: Mutex<Vec<StoredPeerHost>>,
    fail_save: Option<String>,
    writes: AtomicUsize,
}

impl MemStorage {
    fn new(hosts: Vec<StoredPeerHost>) -> Arc<Self> {
        Arc::new(Self { hosts: Mutex::new(hosts), fail_save: None, writes: AtomicUsize::new(0) })
    }
    fn failing(hosts: Vec<StoredPeerHost>, msg: &str) -> Arc<Self> {
        Arc::new(Self { hosts: Mutex::new(hosts), fail_save: Some(msg.to_owned()), writes: AtomicUsize::new(0) })
    }
    pub(crate) fn snapshot(&self) -> Vec<StoredPeerHost> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl PeerHostStorage for MemStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.hosts.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        if let Some(err) = &self.fail_save {
            return Err(err.clone());
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        *self.hosts.lock().unwrap_or_else(PoisonError::into_inner) = hosts;
        Ok(())
    }
}

type JsonHandler = Arc<
    dyn Fn(
            PeerRequest,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, PeerTransportError>> + Send>>
        + Send
        + Sync,
>;

struct FnClient {
    json_fn: JsonHandler,
}

#[async_trait]
impl PeerClient for FnClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        (self.json_fn)(input).await
    }
    async fn events(
        &self,
        _input: PeerRequest,
        _on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof })
    }
}

pub(crate) fn default_registry_opts(
    storage: Arc<dyn PeerHostStorage>,
    client: Option<PeerClientFactory>,
) -> PeerHostRegistryOptions {
    PeerHostRegistryOptions {
        storage,
        local_instance_id: Arc::new(|| Box::pin(async { Ok("self".to_owned()) })),
        client_version: "1".to_owned(),
        device_name: "Desktop".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client,
        bootstrap: None,
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }
}

fn make_registry_with_default_server(
    hosts: Vec<StoredPeerHost>,
    json_fn: JsonHandler,
    storage: Option<Arc<dyn PeerHostStorage>>,
) -> PeerHostRegistry {
    let id_by_endpoint: HashMap<String, String> = hosts.iter().map(|h| (h.endpoint.clone(), h.id.clone())).collect();
    let default_id = hosts.first().map(|h| h.id.clone()).unwrap_or_else(|| "host_a".to_owned());
    let storage = storage.unwrap_or_else(|| MemStorage::new(hosts));
    let factory: PeerClientFactory = Arc::new(move |t: &PeerTrust| {
        let host_id = id_by_endpoint.get(&t.endpoint).cloned().unwrap_or_else(|| default_id.clone());
        let inner = Arc::clone(&json_fn);
        Arc::new(FnClient {
            json_fn: Arc::new(move |req: PeerRequest| {
                let id = host_id.clone();
                let f = Arc::clone(&inner);
                Box::pin(async move {
                    if req.path == "/server" {
                        Ok(json!({
                            "protocolVersion": 1,
                            "instanceId": id,
                            "capabilities": ["chat:read"],
                            "features": [],
                        }))
                    } else {
                        f(req).await
                    }
                })
            }),
        })
    });
    PeerHostRegistry::new(default_registry_opts(storage, Some(factory)))
}

/// ts: host identities do not collide and routes cannot escape the fixed API
#[test]
fn host_identities_do_not_collide_and_routes_cannot_escape_the_fixed_api() {
    assert_ne!(
        host_resource_key(&HostResource { host_id: "a".to_owned(), resource_id: "same".to_owned() }),
        host_resource_key(&HostResource { host_id: "b".to_owned(), resource_id: "same".to_owned() }),
    );
    let t = base_trust();
    for path in ["//evil.example", "/../../settings", "/%2e%2e/secret", "/\\evil", "/chats#fragment"] {
        assert!(peer_request_url(&t.endpoint, path).is_err(), "expected error for {path}");
    }
    let url = peer_request_url(&t.endpoint, "/chats?cursor=abc").unwrap();
    assert_eq!(url.origin().ascii_serialization(), "https://server.example");
}

/// ts: disabled peers make no requests; views contain no trust or credential data
#[tokio::test]
async fn disabled_peers_make_no_requests_views_contain_no_trust_or_credential_data() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let mut host = saved("host_a");
    host.enabled = false;
    let store = make_registry_with_default_server(
        vec![host],
        Arc::new(move |_| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(json!({})) })
        }),
        None,
    );
    assert!(
        store
            .request(
                "host_a",
                PeerRequest { path: "/chats".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default()
            )
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let views = store.list().await.unwrap();
    assert_eq!(views.len(), 1);
    let serialized = serde_json::to_value(&views[0]).unwrap();
    let obj = serialized.as_object().unwrap();
    assert!(!obj.contains_key("credential"));
    assert!(!obj.contains_key("endpoint"));
    assert!(!obj.contains_key("serverSpkiSha256"));
    assert!(!obj.contains_key("caCertificateDerBase64"));
    assert!(!obj.contains_key("deviceId"));
    let mut keys: Vec<String> = obj.keys().cloned().collect();
    keys.sort();
    let mut expected = vec![
        "id".to_owned(),
        "name".to_owned(),
        "enabled".to_owned(),
        "state".to_owned(),
        "features".to_owned(),
        "capabilities".to_owned(),
        "routes".to_owned(),
        "hasSuppressedRoutes".to_owned(),
    ];
    expected.sort();
    assert_eq!(keys, expected);
}

/// ts: restored peers verify installation identity before any operation
#[tokio::test]
async fn restored_peers_verify_installation_identity_before_any_operation() {
    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let paths_c = Arc::clone(&paths);
    let factory: PeerClientFactory = Arc::new(move |_| {
        let p = Arc::clone(&paths_c);
        Arc::new(FnClient {
            json_fn: Arc::new(move |req| {
                p.lock().unwrap_or_else(PoisonError::into_inner).push(req.path);
                Box::pin(async {
                    Ok(json!({
                        "protocolVersion": 1,
                        "instanceId": "replacement",
                        "capabilities": [],
                    }))
                })
            }),
        })
    });
    let store = PeerHostRegistry::new(default_registry_opts(MemStorage::new(vec![saved("host_a")]), Some(factory)));
    let err = store
        .request(
            "host_a",
            PeerRequest {
                method: Some("POST".to_owned()),
                path: "/chats".to_owned(),
                body: Some(json!({})),
                ..Default::default()
            },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("identity"), "got: {err}");
    assert_eq!(*paths.lock().unwrap_or_else(PoisonError::into_inner), vec!["/server"]);
    assert_eq!(store.list().await.unwrap()[0].state, PeerConnectionState::Unavailable);
}

/// ts: shutdown during initial storage load prevents network admission
#[tokio::test]
async fn shutdown_during_initial_storage_load_prevents_network_admission() {
    struct HeldStorage {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    #[async_trait]
    impl PeerHostStorage for HeldStorage {
        async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
            self.started.notify_waiters();
            self.release.notified().await;
            Ok(vec![saved("host_a")])
        }
        async fn save(
            &self,
            _: Vec<StoredPeerHost>,
            _: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        ) -> Result<(), String> {
            Ok(())
        }
    }
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let factory: PeerClientFactory = Arc::new(move |_| {
        let c = Arc::clone(&calls_c);
        Arc::new(FnClient {
            json_fn: Arc::new(move |_| {
                c.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(json!({})) })
            }),
        })
    });
    let store = Arc::new(PeerHostRegistry::new(default_registry_opts(
        Arc::new(HeldStorage { started: Arc::clone(&started), release: Arc::clone(&release) }),
        Some(factory),
    )));
    let store_c = Arc::clone(&store);
    let notified = started.notified();
    let req_handle = tokio::spawn(async move {
        store_c
            .request(
                "host_a",
                PeerRequest {
                    method: Some("POST".to_owned()),
                    path: "/chats".to_owned(),
                    body: Some(json!({})),
                    ..Default::default()
                },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
    });
    notified.await;
    store.close();
    release.notify_waiters();
    let err = req_handle.await.unwrap().unwrap_err();
    assert!(err.to_string().to_lowercase().contains("closed"), "got: {err}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// ts: concurrent identity checks retain independent cancellation
#[tokio::test]
async fn concurrent_identity_checks_retain_independent_cancellation() {
    let checks: Arc<Mutex<Vec<oneshot::Sender<Result<Value, PeerTransportError>>>>> = Arc::new(Mutex::new(Vec::new()));
    let checks_notify = Arc::new(Notify::new());
    let checks_c = Arc::clone(&checks);
    let notify_c = Arc::clone(&checks_notify);
    let factory: PeerClientFactory = Arc::new(move |_| {
        let ch = Arc::clone(&checks_c);
        let n = Arc::clone(&notify_c);
        Arc::new(FnClient {
            json_fn: Arc::new(move |req| {
                let ch2 = Arc::clone(&ch);
                let n2 = Arc::clone(&n);
                Box::pin(async move {
                    if req.path == "/server" {
                        let (tx, rx) = oneshot::channel();
                        ch2.lock().unwrap_or_else(PoisonError::into_inner).push(tx);
                        n2.notify_waiters();
                        if let Some(sig) = req.signal {
                            tokio::select! {
                                // TS: `reject(new Error("aborted"))` on the request's own abort signal.
                                _ = sig.cancelled() => Err(PeerTransportError::new(
                                    PeerTransportErrorCode::RequestFailed,
                                    None,
                                    Some(aiden_peer::PeerRemoteError {
                                        code: "aborted".to_owned(),
                                        retryable: false,
                                        message: Some("aborted".to_owned()),
                                        details: None,
                                    }),
                                    None,
                                    None,
                                    None,
                                )),
                                r = rx => r.unwrap_or_else(|_| Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))),
                            }
                        } else {
                            rx.await.unwrap()
                        }
                    } else {
                        Ok(json!({ "ok": true }))
                    }
                })
            }),
        })
    });
    let store =
        Arc::new(PeerHostRegistry::new(default_registry_opts(MemStorage::new(vec![saved("host_a")]), Some(factory))));
    let cancel = CancellationToken::new();
    let s1 = Arc::clone(&store);
    let c1 = cancel.clone();
    let first = tokio::spawn(async move {
        s1.request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), signal: Some(c1), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
    });
    let s2 = Arc::clone(&store);
    let second = tokio::spawn(async move {
        s2.request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
    });
    while checks.lock().unwrap_or_else(PoisonError::into_inner).len() < 2 {
        checks_notify.notified().await;
    }
    assert_eq!(checks.lock().unwrap_or_else(PoisonError::into_inner).len(), 2);
    cancel.cancel();
    let tx2 = checks.lock().unwrap_or_else(PoisonError::into_inner).remove(1);
    let _ignored = tx2.send(Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": [] })));
    let rejected = first.await.unwrap().unwrap_err();
    assert!(rejected.to_string().contains("aborted"), "got: {rejected}");
    let res = second.await.unwrap().unwrap();
    assert_eq!(res, PeerRegistryResponse::Json(json!({ "ok": true })));
}

/// ts: disabling one peer cancels and fences only that peer's late responses
#[tokio::test]
async fn disabling_one_peer_cancels_and_fences_only_that_peers_late_responses() {
    let release = Arc::new(Notify::new());
    let entered = Arc::new(AtomicUsize::new(0));
    let entered_notify = Arc::new(Notify::new());
    let mut host_b = saved("host_b");
    host_b.endpoint = "https://server-b.example/api/aiden/v1".to_owned();
    let r_c = Arc::clone(&release);
    let e_c = Arc::clone(&entered);
    let en_c = Arc::clone(&entered_notify);
    let store = Arc::new(make_registry_with_default_server(
        vec![saved("host_a"), host_b],
        Arc::new(move |_| {
            let r = Arc::clone(&r_c);
            let e = Arc::clone(&e_c);
            let en = Arc::clone(&en_c);
            Box::pin(async move {
                e.fetch_add(1, Ordering::SeqCst);
                en.notify_waiters();
                r.notified().await;
                Ok(json!({ "ok": true }))
            })
        }),
        None,
    ));
    let s1 = Arc::clone(&store);
    let a = tokio::spawn(async move {
        s1.request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
    });
    let s2 = Arc::clone(&store);
    let b = tokio::spawn(async move {
        s2.request(
            "host_b",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
    });
    while entered.load(Ordering::SeqCst) < 2 {
        entered_notify.notified().await;
    }
    store.set_enabled("host_a", false).await.unwrap();
    release.notify_waiters();
    let err_a = a.await.unwrap().unwrap_err();
    assert!(err_a.to_string().to_lowercase().contains("superseded"), "got: {err_a}");
    assert_eq!(b.await.unwrap().unwrap(), PeerRegistryResponse::Json(json!({ "ok": true })));
}

/// ts: failed persistence leaves peer enabled and credentials are never published before storage
#[tokio::test]
async fn failed_persistence_leaves_peer_enabled_and_credentials_are_never_published_before_storage() {
    let storage = MemStorage::failing(vec![saved("host_a")], "disk full");
    let store = make_registry_with_default_server(
        vec![saved("host_a")],
        Arc::new(|_| Box::pin(async { Ok(json!({})) })),
        Some(storage),
    );
    let err = store.set_enabled("host_a", false).await.unwrap_err();
    assert!(err.to_string().contains("disk full"));
    assert_eq!(store.list().await.unwrap()[0].enabled, true);
}

struct MemDocStore {
    doc: Mutex<PeerEncryptedDocument>,
    forbid_save: bool,
}

#[async_trait]
impl PeerEncryptedDocumentStore for MemDocStore {
    async fn load(&self) -> Result<PeerEncryptedDocument, String> {
        Ok(self.doc.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }
    async fn save(
        &self,
        value: PeerEncryptedDocument,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        if self.forbid_save {
            panic!("nothing may reach disk");
        }
        *self.doc.lock().unwrap_or_else(PoisonError::into_inner) = value;
        Ok(())
    }
}

struct XorCipher {
    available: Arc<AtomicBool>,
}

#[async_trait]
impl PeerCredentialCipher for XorCipher {
    async fn is_encryption_available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }
    async fn encrypt_string(&self, plaintext: &str) -> Result<Vec<u8>, String> {
        Ok(plaintext.bytes().map(|b| b ^ 0x55).collect())
    }
    async fn decrypt_string(&self, ciphertext: &[u8]) -> Result<String, String> {
        let plain: Vec<u8> = ciphertext.iter().map(|b| b ^ 0x55).collect();
        String::from_utf8(plain).map_err(|e| e.to_string())
    }
}

/// ts: paired-host encrypted store rejects unavailable encryption and corrupt data
#[tokio::test]
async fn paired_host_encrypted_store_rejects_unavailable_encryption_and_corrupt_data() {
    let doc_store = Arc::new(MemDocStore {
        doc: Mutex::new(PeerEncryptedDocument { version: 1, ciphertext: None }),
        forbid_save: false,
    });
    let available = Arc::new(AtomicBool::new(true));
    let store = EncryptedPeerHostStorage::new(
        ArcDocStore(Arc::clone(&doc_store)),
        XorCipher { available: Arc::clone(&available) },
    );
    store.save(vec![saved("host_a")], None).await.unwrap();
    let doc_json = serde_json::to_string(&*doc_store.doc.lock().unwrap()).unwrap();
    assert!(!doc_json.contains(&saved("host_a").credential));
    assert_eq!(store.load().await.unwrap(), vec![saved("host_a")]);
    available.store(false, Ordering::SeqCst);
    assert!(store.save(Vec::new(), None).await.unwrap_err().contains("secure storage"));
    assert!(store.load().await.unwrap_err().contains("secure storage"));
    available.store(true, Ordering::SeqCst);
    *doc_store.doc.lock().unwrap() = PeerEncryptedDocument { version: 1, ciphertext: Some("AAAA".to_owned()) };
    assert!(store.load().await.is_err());
}

struct ArcDocStore(Arc<MemDocStore>);
#[async_trait]
impl PeerEncryptedDocumentStore for ArcDocStore {
    async fn load(&self) -> Result<PeerEncryptedDocument, String> {
        self.0.load().await
    }
    async fn save(
        &self,
        value: PeerEncryptedDocument,
        is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        self.0.save(value, is_current).await
    }
}

/// ts: pairing into a fresh store that cannot encrypt fails before the host issues a credential
#[tokio::test]
async fn pairing_into_a_fresh_store_that_cannot_encrypt_fails_before_the_host_issues_a_credential() {
    let sent: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sent_c = Arc::clone(&sent);
    let sent_b = Arc::clone(&sent);
    let doc_store = Arc::new(MemDocStore {
        doc: Mutex::new(PeerEncryptedDocument { version: 1, ciphertext: None }),
        forbid_save: true,
    });
    let encrypted = Arc::new(EncryptedPeerHostStorage::new(
        ArcDocStore(doc_store),
        XorCipher { available: Arc::new(AtomicBool::new(false)) },
    ));
    let mut opts = default_registry_opts(
        encrypted,
        Some(Arc::new(move |_| {
            let s = Arc::clone(&sent_c);
            Arc::new(FnClient {
                json_fn: Arc::new(move |req| {
                    s.lock().unwrap().push(req.path);
                    Box::pin(async {
                        Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
                    })
                }),
            })
        })),
    );
    struct FailBootstrap(Arc<Mutex<Vec<String>>>);
    #[async_trait]
    impl PeerBootstrapClient for FailBootstrap {
        fn observed_spki(&self) -> Option<String> {
            None
        }
        async fn json(&self, req: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
            self.0.lock().unwrap().push(req.path);
            panic!("no host request may be sent");
        }
    }
    opts.bootstrap = Some(Arc::new(move |_| Ok(Arc::new(FailBootstrap(Arc::clone(&sent_b))))));
    let store = PeerHostRegistry::new(opts);
    let t = base_trust();
    let err1 = store
        .pair(
            PeerPairing {
                trust: t.clone(),
                instance_id: "other".to_owned(),
                secret: "b".repeat(43),
                expires_at: future_iso(10_000),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err1.to_string().contains("Unlock secure storage"), "got: {err1}");

    let err2 = store
        .pair_with_request(
            PeerPairingTarget {
                instance_id: "other".to_owned(),
                endpoint: t.endpoint,
                route: PeerRouteKind::Tailscale,
            },
            |_, _| panic!("no match code"),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err2.to_string().contains("Unlock secure storage"), "got: {err2}");
    assert_eq!(*sent.lock().unwrap(), Vec::<String>::new());
    assert_eq!(store.list().await.unwrap().len(), 0);
}

/// ts: pairing rejects self before network and authenticates identity before publishing
#[tokio::test]
async fn pairing_rejects_self_before_network_and_authenticates_identity_before_publishing() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let store = make_registry_with_default_server(
        Vec::new(),
        Arc::new(move |_| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(json!({})) })
        }),
        None,
    );
    let t = base_trust();
    let err_self = store
        .pair(
            PeerPairing {
                trust: t.clone(),
                instance_id: "self".to_owned(),
                secret: "b".repeat(43),
                expires_at: future_iso(10_000),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err_self.to_string().contains("current Aiden"), "got: {err_self}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let err_other = store
        .pair(
            PeerPairing {
                trust: t,
                instance_id: "other".to_owned(),
                secret: "b".repeat(43),
                expires_at: future_iso(10_000),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err_other.to_string().contains("identity"), "got: {err_other}");
    assert_eq!(store.list().await.unwrap().len(), 0);
}

/// ts: a stalled pairing does not delay disconnecting another host, and cancellation fences persistence
#[tokio::test]
async fn a_stalled_pairing_does_not_delay_disconnecting_another_host_and_cancellation_fences_persistence() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let s_c = Arc::clone(&started);
    let r_c = Arc::clone(&release);
    let storage = MemStorage::new(vec![saved("host_a")]);
    let store = Arc::new(make_registry_with_default_server(
        vec![saved("host_a")],
        Arc::new(move |_| {
            let s = Arc::clone(&s_c);
            let r = Arc::clone(&r_c);
            Box::pin(async move {
                s.notify_waiters();
                r.notified().await;
                Ok(json!({}))
            })
        }),
        Some(Arc::clone(&storage) as Arc<dyn PeerHostStorage>),
    ));
    let cancel = CancellationToken::new();
    let t = base_trust();
    let store_c = Arc::clone(&store);
    let c_c = cancel.clone();
    let notified = started.notified();
    let pairing = tokio::spawn(async move {
        store_c
            .pair(
                PeerPairing {
                    trust: t,
                    instance_id: "host_b".to_owned(),
                    secret: "b".repeat(43),
                    expires_at: future_iso(10_000),
                },
                Some(c_c),
                PeerPairingOptions::default(),
            )
            .await
    });
    notified.await;
    store.set_enabled("host_a", false).await.unwrap();
    assert_eq!(store.list().await.unwrap()[0].enabled, false);
    cancel.cancel();
    release.notify_waiters();
    let err = pairing.await.unwrap().unwrap_err();
    assert!(err.to_string().to_lowercase().contains("cancelled"), "got: {err}");
    assert_eq!(storage.writes(), 1);
    assert_eq!(store.list().await.unwrap().len(), 1);
}

/// ts: shutdown rejects future operations and cancels pending pairing
#[tokio::test]
async fn shutdown_rejects_future_operations_and_cancels_pending_pairing() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let s_c = Arc::clone(&started);
    let r_c = Arc::clone(&release);
    let store = Arc::new(make_registry_with_default_server(
        Vec::new(),
        Arc::new(move |_| {
            let s = Arc::clone(&s_c);
            let r = Arc::clone(&r_c);
            Box::pin(async move {
                s.notify_waiters();
                r.notified().await;
                Ok(json!({}))
            })
        }),
        None,
    ));
    let t = base_trust();
    let store_c = Arc::clone(&store);
    let notified = started.notified();
    let pairing = tokio::spawn(async move {
        store_c
            .pair(
                PeerPairing {
                    trust: t,
                    instance_id: "other".to_owned(),
                    secret: "b".repeat(43),
                    expires_at: future_iso(10_000),
                },
                None,
                PeerPairingOptions::default(),
            )
            .await
    });
    notified.await;
    store.close();
    release.notify_waiters();
    let err = pairing.await.unwrap().unwrap_err();
    assert!(err.to_string().to_lowercase().contains("cancelled"), "got: {err}");
    let list_err = store.list().await.unwrap_err();
    assert!(list_err.to_string().to_lowercase().contains("closed"), "got: {list_err}");
}

/// ts: an answered client error keeps the peer connected; auth and transport failures do not
#[tokio::test]
async fn an_answered_client_error_keeps_the_peer_connected_auth_and_transport_failures_do_not() {
    let failure: Arc<Mutex<PeerTransportError>> = Arc::new(Mutex::new(PeerTransportError::new(
        PeerTransportErrorCode::RequestFailed,
        Some(404),
        None,
        None,
        None,
        None,
    )));
    let f_c = Arc::clone(&failure);
    let store = make_registry_with_default_server(
        vec![saved("host_a")],
        Arc::new(move |_| {
            let err = f_c.lock().unwrap().clone();
            Box::pin(async move { Err(err) })
        }),
        None,
    );
    let err = store
        .request(
            "host_a",
            PeerRequest { method: Some("GET".to_owned()), path: "/simulators".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PeerRegistryError::Transport(_)));
    assert_eq!(store.list().await.unwrap()[0].state, PeerConnectionState::Connected);

    *failure.lock().unwrap() =
        PeerTransportError::new(PeerTransportErrorCode::AuthenticationRequired, Some(403), None, None, None, None);
    let err = store
        .request(
            "host_a",
            PeerRequest { method: Some("GET".to_owned()), path: "/simulators".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PeerRegistryError::Transport(_)));
    assert_eq!(store.list().await.unwrap()[0].state, PeerConnectionState::Unavailable);

    *failure.lock().unwrap() =
        PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None);
    let err = store
        .request(
            "host_a",
            PeerRequest { method: Some("GET".to_owned()), path: "/simulators".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, PeerRegistryError::Transport(_)));
    assert_eq!(store.list().await.unwrap()[0].state, PeerConnectionState::Unavailable);
}

/// ts: relay targets exist only for enabled hosts and carry pinned trust
#[tokio::test]
async fn relay_targets_exist_only_for_enabled_hosts_and_carry_pinned_trust() {
    let mut b = saved("host_b");
    b.enabled = false;
    let store = make_registry_with_default_server(
        vec![saved("host_a"), b],
        Arc::new(|_| Box::pin(async { panic!("Unexpected request") })),
        None,
    );
    assert_eq!(
        store.relay_target("host_a").await.unwrap(),
        Some(PeerRelayTarget { trust: base_trust(), credential: "a".repeat(43) })
    );
    assert_eq!(store.relay_target("host_b").await.unwrap(), None);
    assert_eq!(store.relay_target("missing").await.unwrap(), None);
}

pub(crate) struct ScriptedHarness {
    pub(crate) store: PeerHostRegistry,
    requests: Arc<Mutex<Vec<(String, String, Option<Value>)>>>,
    pub(crate) storage: Arc<MemStorage>,
}

pub(crate) fn scripted(
    server: Value,
    respond: impl Fn(&PeerRequest) -> Result<Value, PeerTransportError> + Send + Sync + 'static,
) -> ScriptedHarness {
    let requests: Arc<Mutex<Vec<(String, String, Option<Value>)>>> = Arc::new(Mutex::new(Vec::new()));
    let storage = MemStorage::new(vec![saved("host_a")]);
    let reqs_c = Arc::clone(&requests);
    let respond = Arc::new(respond);
    let factory: PeerClientFactory = Arc::new(move |_| {
        let reqs = Arc::clone(&reqs_c);
        let srv = server.clone();
        let resp = Arc::clone(&respond);
        Arc::new(FnClient {
            json_fn: Arc::new(move |req| {
                reqs.lock().unwrap().push((
                    req.method.clone().unwrap_or_else(|| "GET".to_owned()),
                    req.path.clone(),
                    req.body.clone(),
                ));
                let srv = srv.clone();
                let resp = Arc::clone(&resp);
                Box::pin(async move {
                    if req.path == "/server" {
                        let mut obj = srv.as_object().cloned().unwrap_or_default();
                        obj.insert("protocolVersion", json!(1));
                        obj.insert("instanceId", json!("host_a"));
                        return Ok(Value::Object(obj));
                    }
                    resp(&req)
                })
            }),
        })
    });
    let store =
        PeerHostRegistry::new(default_registry_opts(Arc::clone(&storage) as Arc<dyn PeerHostStorage>, Some(factory)));
    ScriptedHarness { store, requests, storage }
}

/// ts: verification persists refreshed grants and negotiates advertised host grants once
#[tokio::test]
async fn verification_persists_refreshed_grants_and_negotiates_advertised_host_grants_once() {
    let h = scripted(
        json!({
            "capabilities": ["chat:read"],
            "features": ["host-events-v1", "run-streams-v1", "chat-tasks-v1"],
            "serverCapabilities": ["chat:read", "host:events", "runs:observe"],
        }),
        |req| {
            if req.path == "/device/capabilities" {
                Ok(json!({ "capabilities": ["chat:read", "host:events", "runs:observe"] }))
            } else {
                Ok(json!({ "ok": true }))
            }
        },
    );
    let changes = Arc::new(AtomicUsize::new(0));
    let changes_c = Arc::clone(&changes);
    h.store.on_changed(Arc::new(move || {
        changes_c.fetch_add(1, Ordering::SeqCst);
    }));
    h.store
        .request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap();
    let cap_reqs: Vec<_> =
        h.requests.lock().unwrap().iter().filter(|(_, p, _)| p == "/device/capabilities").cloned().collect();
    assert_eq!(
        cap_reqs,
        vec![(
            "POST".to_owned(),
            "/device/capabilities".to_owned(),
            Some(json!({ "accepts": ["host:events", "runs:observe"] })),
        )]
    );
    assert_eq!(h.storage.snapshot()[0].capabilities, vec!["chat:read", "host:events", "runs:observe"]);
    assert_eq!(h.storage.snapshot()[0].features, vec!["host-events-v1", "run-streams-v1", "chat-tasks-v1"]);
    assert!(changes.load(Ordering::SeqCst) > 0);
    assert!(h.store.list().await.unwrap()[0].capabilities.contains(&"runs:observe".to_owned()));
    h.store.connect("host_a", None).await.unwrap();
    assert_eq!(h.requests.lock().unwrap().iter().filter(|(_, p, _)| p == "/device/capabilities").count(), 1);
    assert_eq!(h.requests.lock().unwrap().iter().filter(|(_, p, _)| p == "/server").count(), 2);
}

/// ts: a Mac opts into a host's Bot activity frames only when the host serves them
#[tokio::test]
async fn a_mac_opts_into_a_hosts_bot_activity_frames_only_when_the_host_serves_them() {
    let negotiated = |features: Vec<&'static str>| async move {
        let h = scripted(
            json!({
                "capabilities": ["chat:read", "bot:read", "bot:write"],
                "features": features,
                "serverCapabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"],
            }),
            |req| {
                if req.path == "/device/capabilities" {
                    Ok(json!({ "capabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"] }))
                } else {
                    Ok(json!({ "ok": true }))
                }
            },
        );
        h.store
            .request(
                "host_a",
                PeerRequest { path: "/bots".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
            .unwrap();
        let bodies: Vec<Value> = h
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _)| p == "/device/capabilities")
            .filter_map(|(_, _, b)| b.clone())
            .collect();
        bodies
    };
    assert_eq!(
        negotiated(vec!["bot-durable-session-v1", "bot-activity-v1"]).await,
        vec![json!({ "accepts": ["bot:activity"] })]
    );
    assert_eq!(negotiated(vec!["bot-durable-session-v1"]).await, Vec::<Value>::new());
}

/// ts: a Mac asks for a host's Bot hand-offs in a call of its own, after the rest, only when the host lists them
#[tokio::test]
async fn a_mac_asks_for_a_hosts_bot_hand_offs_in_a_call_of_its_own_after_the_rest_only_when_the_host_lists_them() {
    let negotiate = |server_caps: Option<Vec<&'static str>>, refuse: Arc<dyn Fn(&[String]) -> bool + Send + Sync>| async move {
        let held = Arc::new(Mutex::new(vec!["chat:read".to_owned(), "bot:read".to_owned(), "bot:write".to_owned()]));
        let mut server = json!({
            "capabilities": ["chat:read", "bot:read", "bot:write"],
            "features": ["bot-durable-session-v1", "bot-activity-v1"],
        });
        if let Some(sc) = server_caps {
            server.as_object_mut().unwrap().insert("serverCapabilities", json!(sc));
        }
        let held_c = Arc::clone(&held);
        let h = scripted(server, move |req| {
            if req.path != "/device/capabilities" {
                return Ok(json!({ "ok": true }));
            }
            let accepts: Vec<String> = req
                .body
                .as_ref()
                .and_then(|b| b.get("accepts"))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            if refuse(&accepts) {
                return Err(PeerTransportError::new(
                    PeerTransportErrorCode::RequestFailed,
                    Some(400),
                    None,
                    None,
                    None,
                    None,
                ));
            }
            let mut g = held_c.lock().unwrap();
            for cap in accepts {
                if !g.contains(&cap) {
                    g.push(cap);
                }
            }
            Ok(json!({ "capabilities": g.clone() }))
        });
        h.store
            .request(
                "host_a",
                PeerRequest { path: "/bots".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
            .unwrap();
        let bodies: Vec<Value> = h
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _)| p == "/device/capabilities")
            .filter_map(|(_, _, b)| b.clone())
            .collect();
        (bodies, h.storage.snapshot()[0].capabilities.clone())
    };
    let no_refuse: Arc<dyn Fn(&[String]) -> bool + Send + Sync> = Arc::new(|_| false);
    let lists = vec!["chat:read", "bot:read", "bot:write", "bot:activity", "bot:handoffs"];
    let (both_bodies, both_grants) = negotiate(Some(lists.clone()), Arc::clone(&no_refuse)).await;
    assert_eq!(both_bodies, vec![json!({ "accepts": ["bot:activity"] }), json!({ "accepts": ["bot:handoffs"] })]);
    assert!(both_grants.contains(&"bot:activity".to_owned()) && both_grants.contains(&"bot:handoffs".to_owned()));

    let (ref_bodies, ref_grants) =
        negotiate(Some(lists.clone()), Arc::new(|a| a.iter().any(|s| s == "bot:handoffs"))).await;
    assert_eq!(ref_bodies, vec![json!({ "accepts": ["bot:activity"] }), json!({ "accepts": ["bot:handoffs"] })]);
    assert!(ref_grants.contains(&"bot:activity".to_owned()));
    assert!(!ref_grants.contains(&"bot:handoffs".to_owned()));

    assert_eq!(
        negotiate(Some(vec!["chat:read", "bot:read", "bot:write", "bot:activity"]), Arc::clone(&no_refuse)).await.0,
        vec![json!({ "accepts": ["bot:activity"] })]
    );
    assert_eq!(negotiate(None, Arc::clone(&no_refuse)).await.0, vec![json!({ "accepts": ["bot:activity"] })]);
    assert_eq!(
        negotiate(Some(vec!["chat:read", "bot:read", "bot:write", "bot:handoffs"]), Arc::clone(&no_refuse)).await.0,
        vec![json!({ "accepts": ["bot:handoffs"] })]
    );

    let mut with_notes = lists.clone();
    with_notes.push("bot:handoff-notes");
    let (notes_b, notes_g) = negotiate(Some(with_notes), Arc::clone(&no_refuse)).await;
    assert_eq!(
        notes_b,
        vec![
            json!({ "accepts": ["bot:activity"] }),
            json!({ "accepts": ["bot:handoffs"] }),
            json!({ "accepts": ["bot:handoff-notes"] }),
        ]
    );
    assert!(notes_g.contains(&"bot:handoff-notes".to_owned()));

    let mut with_images = lists.clone();
    with_images.push("bot:images");
    let (img_b, img_g) = negotiate(Some(with_images), Arc::clone(&no_refuse)).await;
    assert_eq!(
        img_b,
        vec![
            json!({ "accepts": ["bot:activity"] }),
            json!({ "accepts": ["bot:handoffs"] }),
            json!({ "accepts": ["bot:images"] }),
        ]
    );
    assert!(img_g.contains(&"bot:images".to_owned()));

    let mut with_cards = lists.clone();
    with_cards.extend(["bot:cards", "bot:access-requests", "bot:plans"]);
    let (cards_b, cards_g) =
        negotiate(Some(with_cards), Arc::new(|a| a.iter().any(|s| s == "bot:access-requests"))).await;
    assert_eq!(
        cards_b,
        vec![
            json!({ "accepts": ["bot:activity"] }),
            json!({ "accepts": ["bot:handoffs"] }),
            json!({ "accepts": ["bot:cards"] }),
            json!({ "accepts": ["bot:access-requests"] }),
            json!({ "accepts": ["bot:plans"] }),
        ]
    );
    assert!(cards_g.contains(&"bot:cards".to_owned()) && cards_g.contains(&"bot:plans".to_owned()));
    assert!(!cards_g.contains(&"bot:access-requests".to_owned()));

    let mut with_raw = lists.clone();
    with_raw.push("attachments:raw");
    let (raw_b, raw_g) = negotiate(Some(with_raw), Arc::clone(&no_refuse)).await;
    assert_eq!(
        raw_b,
        vec![
            json!({ "accepts": ["bot:activity"] }),
            json!({ "accepts": ["bot:handoffs"] }),
            json!({ "accepts": ["attachments:raw"] }),
        ]
    );
    assert!(raw_g.contains(&"attachments:raw".to_owned()));
    let none_b = negotiate(None, Arc::clone(&no_refuse)).await.0;
    assert!(!none_b.iter().any(|b| aiden_json::to_string(b).contains("attachments:raw")));
}

/// ts: a lost opt-in answer is asked again on the next reconnect; a refusal is not
#[tokio::test]
async fn a_lost_opt_in_answer_is_asked_again_on_the_next_reconnect_a_refusal_is_not() {
    let attempts = |failure: PeerTransportError| async move {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let h = scripted(
            json!({
                "capabilities": ["chat:read", "bot:read", "bot:write"],
                "features": ["bot-durable-session-v1", "bot-activity-v1"],
                "serverCapabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"],
            }),
            move |req| {
                if req.path != "/device/capabilities" {
                    return Ok(json!({ "ok": true }));
                }
                if calls_c.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(failure.clone());
                }
                Ok(json!({ "capabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"] }))
            },
        );
        h.store
            .request(
                "host_a",
                PeerRequest { path: "/bots".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
            .unwrap();
        h.store.connect("host_a", None).await.unwrap();
        let asked = h.requests.lock().unwrap().iter().filter(|(_, p, _)| p == "/device/capabilities").count();
        let granted = h.store.list().await.unwrap()[0].capabilities.contains(&"bot:activity".to_owned());
        (asked, granted)
    };
    assert_eq!(
        attempts(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)).await,
        (2, true)
    );
    assert_eq!(
        attempts(PeerTransportError::new(PeerTransportErrorCode::RequestFailed, Some(403), None, None, None, None))
            .await,
        (1, false)
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let h = scripted(
        json!({
            "capabilities": ["chat:read", "bot:read", "bot:write"],
            "features": ["bot-durable-session-v1", "bot-activity-v1"],
            "serverCapabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"],
        }),
        move |req| {
            if req.path != "/device/capabilities" {
                return Ok(json!({ "ok": true }));
            }
            if calls_c.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(PeerTransportError::new(
                    PeerTransportErrorCode::AuthenticationRequired,
                    Some(401),
                    None,
                    None,
                    None,
                    None,
                ));
            }
            Ok(json!({ "capabilities": ["chat:read", "bot:read", "bot:write", "bot:activity"] }))
        },
    );
    let err = h
        .store
        .request(
            "host_a",
            PeerRequest { path: "/bots".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, PeerRegistryError::Transport(ref t) if t.code == PeerTransportErrorCode::AuthenticationRequired)
    );
    assert!(!h.requests.lock().unwrap().iter().any(|(_, p, _)| p == "/bots"));
    h.store.connect("host_a", None).await.unwrap();
    assert_eq!(h.requests.lock().unwrap().iter().filter(|(_, p, _)| p == "/device/capabilities").count(), 2);
    assert!(h.store.list().await.unwrap()[0].capabilities.contains(&"bot:activity".to_owned()));
}

/// ts: a malformed route hint is ignored instead of failing the connection
#[tokio::test]
async fn a_malformed_route_hint_is_ignored_instead_of_failing_the_connection() {
    let h = scripted(
        json!({
            "capabilities": ["chat:read"],
            "features": ["peer-routes-v1"],
            "peerRoutes": [{ "endpoint": "not a url" }],
        }),
        |_| Ok(json!({ "ok": true })),
    );
    let res = h
        .store
        .request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res, PeerRegistryResponse::Json(json!({ "ok": true })));
    assert_eq!(h.store.list().await.unwrap()[0].state, PeerConnectionState::Connected);
    h.store.probe("host_a", None).await.unwrap();
    assert_eq!(h.store.list().await.unwrap()[0].state, PeerConnectionState::Connected);
}

/// ts: an older host without negotiation keeps its grants and still serves requests
#[tokio::test]
async fn an_older_host_without_negotiation_keeps_its_grants_and_still_serves_requests() {
    let h = scripted(json!({ "capabilities": ["chat:read"], "features": ["host-events-v1"] }), |req| {
        if req.path == "/device/capabilities" {
            Err(PeerTransportError::new(PeerTransportErrorCode::RequestFailed, Some(404), None, None, None, None))
        } else {
            Ok(json!({ "ok": true }))
        }
    });
    let res = h
        .store
        .request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(res, PeerRegistryResponse::Json(json!({ "ok": true })));
    assert_eq!(h.storage.snapshot()[0].capabilities, vec!["chat:read"]);
    assert_eq!(h.store.list().await.unwrap()[0].state, PeerConnectionState::Connected);
}

/// rust-only: a Mac with Bots grants more than 32 capabilities, and stays connected. Past the list's
/// limit of 128 its answer is refused and the saved grants stay.
#[tokio::test]
async fn a_host_with_a_long_grant_list_connects_up_to_the_limit() {
    let granted = |count: usize| (0..count).map(|n| format!("grant:{n}")).collect::<Vec<_>>();
    for (count, accepted) in [(33, true), (128, true), (129, false)] {
        let h = scripted(json!({ "capabilities": granted(count) }), |_| Ok(json!({ "ok": true })));
        let connected = h.store.connect("host_a", None).await;
        assert_eq!(connected.is_ok(), accepted, "{count} capabilities");
        let kept = if accepted { granted(count) } else { vec!["chat:read".to_owned()] };
        assert_eq!(h.storage.snapshot()[0].capabilities, kept, "{count} capabilities");
    }
}

/// ts: identity and protocol mismatches surface as typed blocking failures
#[tokio::test]
async fn identity_and_protocol_mismatches_surface_as_typed_blocking_failures() {
    for (server, expected) in [
        (
            json!({ "protocolVersion": 1, "instanceId": "replacement", "capabilities": [] }),
            PeerTransportErrorCode::IdentityChanged,
        ),
        (
            json!({ "protocolVersion": 2, "instanceId": "host_a", "capabilities": [] }),
            PeerTransportErrorCode::UnsupportedProtocol,
        ),
    ] {
        let srv = server.clone();
        let store = PeerHostRegistry::new(default_registry_opts(
            MemStorage::new(vec![saved("host_a")]),
            Some(Arc::new(move |_| {
                let s = srv.clone();
                Arc::new(FnClient {
                    json_fn: Arc::new(move |_| {
                        let s = s.clone();
                        Box::pin(async move { Ok(s) })
                    }),
                })
            })),
        ));
        let err = store.connect("host_a", None).await.unwrap_err();
        assert!(matches!(err, PeerRegistryError::Transport(ref t) if t.code == expected), "got: {err:?}");
    }
}

/// ts: streams have their own budget so live runs cannot starve unary operations
#[tokio::test]
async fn streams_have_their_own_budget_so_live_runs_cannot_starve_unary_operations() {
    struct HeldBudgetClient {
        unary_gates: Arc<Mutex<Vec<oneshot::Sender<Result<Value, PeerTransportError>>>>>,
        stream_gates: Arc<Mutex<Vec<oneshot::Sender<Result<PeerStreamEnd, PeerTransportError>>>>>,
    }
    #[async_trait]
    impl PeerClient for HeldBudgetClient {
        async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
            if input.path == "/server" {
                return Ok(json!({ "protocolVersion": 1, "instanceId": "host_a", "capabilities": ["chat:read"] }));
            }
            let (tx, rx) = oneshot::channel();
            self.unary_gates.lock().unwrap().push(tx);
            rx.await.unwrap()
        }
        async fn events(
            &self,
            _input: PeerRequest,
            _on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
        ) -> Result<PeerStreamEnd, PeerTransportError> {
            let (tx, rx) = oneshot::channel();
            self.stream_gates.lock().unwrap().push(tx);
            rx.await.unwrap()
        }
    }
    let unary_gates = Arc::new(Mutex::new(Vec::new()));
    let stream_gates = Arc::new(Mutex::new(Vec::new()));
    let ug_c = Arc::clone(&unary_gates);
    let sg_c = Arc::clone(&stream_gates);
    let store = Arc::new(PeerHostRegistry::new(default_registry_opts(
        MemStorage::new(vec![saved("host_a")]),
        Some(Arc::new(move |_| {
            Arc::new(HeldBudgetClient { unary_gates: Arc::clone(&ug_c), stream_gates: Arc::clone(&sg_c) })
        })),
    )));

    let mut stream_handles = Vec::new();
    for _ in 0..17 {
        let s = Arc::clone(&store);
        stream_handles.push(tokio::spawn(async move {
            s.request(
                "host_a",
                PeerRequest { path: "/host/events".to_owned(), ..Default::default() },
                Some(Box::new(|_| {})),
                PeerRegistryRequestOptions { partition: Some(PeerRequestPartition::Stream), ..Default::default() },
            )
            .await
        }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let extra_stream = store
        .request(
            "host_a",
            PeerRequest { path: "/host/events".to_owned(), ..Default::default() },
            Some(Box::new(|_| {})),
            PeerRegistryRequestOptions { partition: Some(PeerRequestPartition::Stream), ..Default::default() },
        )
        .await
        .unwrap_err();
    assert!(extra_stream.to_string().contains("Too many pending"), "got: {extra_stream}");

    let mut unary_handles = Vec::new();
    for _ in 0..8 {
        let s = Arc::clone(&store);
        unary_handles.push(tokio::spawn(async move {
            s.request(
                "host_a",
                PeerRequest { path: "/chats".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default(),
            )
            .await
        }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let extra_unary = store
        .request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(extra_unary.to_string().contains("Too many pending"), "got: {extra_unary}");

    for tx in stream_gates.lock().unwrap().drain(..) {
        let _ignored = tx.send(Ok(PeerStreamEnd { reason: PeerStreamEndReason::Eof }));
    }
    for tx in unary_gates.lock().unwrap().drain(..) {
        let _ignored = tx.send(Ok(json!({ "ok": true })));
    }
    for h in stream_handles {
        assert_eq!(
            h.await.unwrap().unwrap(),
            PeerRegistryResponse::StreamEnd(PeerStreamEnd { reason: PeerStreamEndReason::Eof })
        );
    }
    for h in unary_handles {
        assert_eq!(h.await.unwrap().unwrap(), PeerRegistryResponse::Json(json!({ "ok": true })));
    }
}

/// ts: authenticated routes bootstrap LAN trust, fail over, suppress removal and restore preference
#[tokio::test]
async fn authenticated_routes_bootstrap_lan_trust_fail_over_suppress_removal_and_restore_preference() {
    let fixture = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("route-fixture.local".to_owned()),
        ..Default::default()
    })
    .await;
    let lan_val = json!({
        "endpoint": fixture.lan_endpoint,
        "serverSpkiSha256": fixture.server_spki_sha256(),
        "caCertificateDerBase64": fixture.ca_der_base64,
        "addresses": ["192.168.1.50"],
    });
    let tailnet_ep = "https://route-fixture.example.ts.net/api/aiden/v1".to_owned();
    let tailnet_val = json!({
        "endpoint": tailnet_ep,
        "serverSpkiSha256": base_trust().server_spki_sha256,
    });
    let now = Arc::new(AtomicI64::new(100_000));
    let mut initial = saved("host_a");
    initial.endpoint = tailnet_ep.clone();
    initial.server_spki_sha256 = base_trust().server_spki_sha256;
    let storage = MemStorage::new(vec![initial]);
    let failed_lan: Arc<Mutex<Option<PeerTransportErrorCode>>> = Arc::new(Mutex::new(None));
    let advertised: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![lan_val.clone(), tailnet_val.clone()]));
    let traffic: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));

    let lan_ep = fixture.lan_endpoint.clone();
    let ca_b64 = fixture.ca_der_base64.clone();
    let fl_c = Arc::clone(&failed_lan);
    let adv_c = Arc::clone(&advertised);
    let tr_c = Arc::clone(&traffic);

    let mut opts = default_registry_opts(
        Arc::clone(&storage) as Arc<dyn PeerHostStorage>,
        Some(Arc::new(move |rt: &PeerTrust| {
            let rt_ep = rt.endpoint.clone();
            let rt_ca = rt.ca_certificate_der_base64.clone();
            let lan_ep = lan_ep.clone();
            let ca_b64 = ca_b64.clone();
            let fl = Arc::clone(&fl_c);
            let adv = Arc::clone(&adv_c);
            let tr = Arc::clone(&tr_c);
            Arc::new(FnClient {
                json_fn: Arc::new(move |req| {
                    tr.lock().unwrap().push((rt_ep.clone(), req.path.clone()));
                    let rt_ep = rt_ep.clone();
                    let rt_ca = rt_ca.clone();
                    let lan_ep = lan_ep.clone();
                    let ca_b64 = ca_b64.clone();
                    let fl = *fl.lock().unwrap();
                    let adv = adv.lock().unwrap().clone();
                    Box::pin(async move {
                        if rt_ep == lan_ep {
                            assert_eq!(rt_ca.as_deref(), Some(ca_b64.as_str()));
                            if let Some(code) = fl {
                                return Err(PeerTransportError::new(code, None, None, None, None, None));
                            }
                        }
                        if req.path == "/server" {
                            return Ok(json!({
                                "protocolVersion": 1,
                                "instanceId": "host_a",
                                "capabilities": ["chat:read"],
                                "features": ["peer-routes-v1"],
                                "peerRoutes": adv,
                            }));
                        }
                        Ok(json!({ "reached": rt_ep }))
                    })
                }),
            })
        })),
    );
    let now_c = Arc::clone(&now);
    opts.now = Some(Arc::new(move || now_c.load(Ordering::SeqCst)));
    let store = PeerHostRegistry::new(opts);

    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    let learned_lan =
        storage.snapshot()[0].routes.as_ref().unwrap().iter().find(|r| r.kind == PeerRouteKind::Lan).unwrap().clone();
    assert_eq!(learned_lan.ca_certificate_der_base64.as_deref(), Some(fixture.ca_der_base64.as_str()));
    assert_eq!(store.prefer_reachable_route("host_a", None).await, false);
    now.fetch_add(30_000, Ordering::SeqCst);
    assert_eq!(store.prefer_reachable_route("host_a", None).await, true);
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Lan));
    assert_eq!(
        store
            .request(
                "host_a",
                PeerRequest { path: "/chats".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default()
            )
            .await
            .unwrap(),
        PeerRegistryResponse::Json(json!({ "reached": fixture.lan_endpoint }))
    );

    *failed_lan.lock().unwrap() = Some(PeerTransportErrorCode::Unavailable);
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    *failed_lan.lock().unwrap() = Some(PeerTransportErrorCode::IdentityChanged);
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    *failed_lan.lock().unwrap() = Some(PeerTransportErrorCode::AuthenticationRequired);
    let before = traffic.lock().unwrap().len();
    let err = store.connect("host_a", None).await.unwrap_err();
    assert!(
        matches!(err, PeerRegistryError::Transport(ref t) if t.code == PeerTransportErrorCode::AuthenticationRequired)
    );
    assert!(!traffic.lock().unwrap()[before..].iter().any(|(ep, _)| ep == &tailnet_ep));

    *failed_lan.lock().unwrap() = None;
    let route_id = peer_route(
        &PeerTrust {
            endpoint: fixture.lan_endpoint.clone(),
            server_spki_sha256: fixture.server_spki_sha256(),
            ca_certificate_der_base64: Some(fixture.ca_der_base64.clone()),
        },
        PeerRouteOrigin::Learned,
    )
    .unwrap()
    .id;
    store.remove_route("host_a", &route_id).await.unwrap();
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    assert!(storage.snapshot()[0].suppressed_routes.as_ref().unwrap().contains(&route_id));
    assert!(!store.list().await.unwrap()[0].routes.as_ref().unwrap().iter().any(|r| r.id == route_id));

    store.restore_routes("host_a").await.unwrap();
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Lan));
    *advertised.lock().unwrap() = vec![tailnet_val.clone()];
    store.connect("host_a", None).await.unwrap();
    assert_eq!(store.list().await.unwrap()[0].routes.as_ref().unwrap().len(), 2);
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Lan));

    store.remove_route("host_a", &route_id).await.unwrap();
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    let listed_json = serde_json::to_string(&store.list().await.unwrap()).unwrap();
    assert!(!listed_json.contains("192.168.1.50"));
    assert!(!listed_json.contains(&fixture.ca_der_base64));
    store.close();
    fixture.close().await;
}

/// ts: route parsing rejects public hints and enforces route-specific trust
#[test]
fn route_parsing_rejects_public_hints_and_enforces_route_specific_trust() {
    let spki = base_trust().server_spki_sha256;
    let route = json!({ "endpoint": "https://route.example.ts.net/api/aiden/v1", "serverSpkiSha256": spki });
    assert_eq!(parse_peer_routes(&json!([route])).unwrap()[0].kind, PeerRouteKind::Tailscale);
    for candidate in [
        json!({ "endpoint": "http://route.example.ts.net/api/aiden/v1", "serverSpkiSha256": spki }),
        json!({ "endpoint": "https://8.8.8.8/api/aiden/v1", "serverSpkiSha256": spki }),
        json!({ "endpoint": "https://route.local/api/aiden/v1", "serverSpkiSha256": spki }),
        json!({ "endpoint": "https://route.example.ts.net/api/aiden/v1", "serverSpkiSha256": spki, "addresses": ["8.8.8.8"] }),
        json!({ "endpoint": "https://attacker.example/api/aiden/v1", "serverSpkiSha256": spki }),
    ] {
        assert!(parse_peer_routes(&json!([candidate])).is_err());
    }
    let injected_val = json!({
        "endpoint": "https://route.example.ts.net/api/aiden/v1",
        "serverSpkiSha256": spki,
        "credential": "not-a-route-field",
        "enabled": false,
    });
    let injected = parse_peer_routes(&json!([injected_val])).unwrap().remove(0);
    let ser = serde_json::to_value(&injected).unwrap();
    assert!(!ser.as_object().unwrap().contains_key("credential"));
    assert!(!ser.as_object().unwrap().contains_key("enabled"));
    assert!(parse_peer_routes(&json!([route, route])).is_err());
}

/// ts: saved retry admission rejects an earlier pairing before sending credentials
#[tokio::test]
async fn saved_retry_admission_rejects_an_earlier_pairing_before_sending_credentials() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_c = Arc::clone(&calls);
    let store = make_registry_with_default_server(
        vec![saved("host_a")],
        Arc::new(move |_| {
            calls_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(json!({})) })
        }),
        None,
    );
    let err = store
        .request(
            "host_a",
            PeerRequest {
                method: Some("POST".to_owned()),
                path: "/chats/chat-1/turns".to_owned(),
                idempotency_key: Some("saved-key-12345678".to_owned()),
                body: Some(json!({ "message": "Once" })),
                ..Default::default()
            },
            None,
            PeerRegistryRequestOptions { credential_identity: Some("old-device".to_owned()), ..Default::default() },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("earlier pairing"), "got: {err}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    store
        .request(
            "host_a",
            PeerRequest { path: "/chats".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions { credential_identity: Some("device_a".to_owned()), ..Default::default() },
        )
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    store.close();
}

/// ts: LAN-paired peers learn system-trusted Tailscale and safely renew only that route's pin
#[tokio::test]
async fn lan_paired_peers_learn_system_trusted_tailscale_and_safely_renew_only_that_routes_pin() {
    let fixture = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("lan-first.local".to_owned()),
        ..Default::default()
    })
    .await;
    let lan_ep = fixture.lan_endpoint.clone();
    let lan_spki = fixture.server_spki_sha256();
    let lan_ca = fixture.ca_der_base64.clone();
    let tailnet_ep = "https://lan-first.example.ts.net/api/aiden/v1".to_owned();
    let tailnet_spki = base_trust().server_spki_sha256;
    let renewed_pin = format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode([9u8; 32]));

    let mut init = saved("host_a");
    init.endpoint = lan_ep.clone();
    init.server_spki_sha256 = lan_spki.clone();
    init.ca_certificate_der_base64 = Some(lan_ca.clone());
    let storage = MemStorage::new(vec![init]);
    let lan_offline = Arc::new(AtomicBool::new(false));
    let renew = Arc::new(AtomicBool::new(false));

    struct RenewBootstrap {
        pin: String,
    }
    #[async_trait]
    impl PeerBootstrapClient for RenewBootstrap {
        fn observed_spki(&self) -> Option<String> {
            Some(self.pin.clone())
        }
        async fn json(&self, _req: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
            Ok(json!({ "protocolVersion": 1, "instanceId": "host_a" }))
        }
    }

    let ts_ep_b = tailnet_ep.clone();
    let rp_b = renewed_pin.clone();
    let lan_ep_c = lan_ep.clone();
    let lan_spki_c = lan_spki.clone();
    let lan_ca_c = lan_ca.clone();
    let ts_ep_c = tailnet_ep.clone();
    let ts_spki_c = tailnet_spki.clone();
    let rp_c = renewed_pin.clone();
    let lo_c = Arc::clone(&lan_offline);
    let rn_c = Arc::clone(&renew);

    let mut opts = default_registry_opts(
        Arc::clone(&storage) as Arc<dyn PeerHostStorage>,
        Some(Arc::new(move |rt: &PeerTrust| {
            let rt = rt.clone();
            let lan_ep = lan_ep_c.clone();
            let lan_spki = lan_spki_c.clone();
            let lan_ca = lan_ca_c.clone();
            let ts_ep = ts_ep_c.clone();
            let ts_spki = ts_spki_c.clone();
            let rp = rp_c.clone();
            let lo = Arc::clone(&lo_c);
            let rn = Arc::clone(&rn_c);
            Arc::new(FnClient {
                json_fn: Arc::new(move |req| {
                    let rt = rt.clone();
                    let lan_ep = lan_ep.clone();
                    let lan_spki = lan_spki.clone();
                    let lan_ca = lan_ca.clone();
                    let ts_ep = ts_ep.clone();
                    let ts_spki = ts_spki.clone();
                    let rp = rp.clone();
                    let is_offline = lo.load(Ordering::SeqCst);
                    let is_renew = rn.load(Ordering::SeqCst);
                    Box::pin(async move {
                        if rt.endpoint == lan_ep && is_offline {
                            return Err(PeerTransportError::new(
                                PeerTransportErrorCode::Unavailable,
                                None,
                                None,
                                None,
                                None,
                                None,
                            ));
                        }
                        if rt.endpoint == ts_ep {
                            assert_eq!(rt.ca_certificate_der_base64, None);
                            if is_renew && rt.server_spki_sha256 != rp {
                                return Err(PeerTransportError::new(
                                    PeerTransportErrorCode::IdentityChanged,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                ));
                            }
                        }
                        if req.path == "/server" {
                            return Ok(json!({
                                "protocolVersion": 1,
                                "instanceId": "host_a",
                                "capabilities": ["chat:read"],
                                "features": ["peer-routes-v1"],
                                "peerRoutes": [
                                    { "endpoint": lan_ep, "serverSpkiSha256": lan_spki, "caCertificateDerBase64": lan_ca },
                                    { "endpoint": ts_ep, "serverSpkiSha256": if is_renew { rp } else { ts_spki } },
                                ],
                            }));
                        }
                        Ok(json!({ "endpoint": rt.endpoint }))
                    })
                }),
            })
        })),
    );
    opts.bootstrap = Some(Arc::new(move |o: PeerBootstrapOptions| {
        assert_eq!(o.endpoint, ts_ep_b);
        assert_eq!(o.mode, aiden_peer::PeerBootstrapMode::Webpki);
        Ok(Arc::new(RenewBootstrap { pin: rp_b.clone() }))
    }));
    let store = PeerHostRegistry::new(opts);

    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Lan));
    lan_offline.store(true, Ordering::SeqCst);
    renew.store(true, Ordering::SeqCst);
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));
    assert_eq!(
        store
            .request(
                "host_a",
                PeerRequest { path: "/chats".to_owned(), ..Default::default() },
                None,
                PeerRegistryRequestOptions::default()
            )
            .await
            .unwrap(),
        PeerRegistryResponse::Json(json!({ "endpoint": tailnet_ep }))
    );
    assert_eq!(store.relay_target("host_a").await.unwrap().unwrap().trust.server_spki_sha256, renewed_pin);
    assert_eq!(storage.snapshot()[0].ca_certificate_der_base64.as_deref(), Some(fixture.ca_der_base64.as_str()));
    let stored_val: Value = aiden_json::parse(&serde_json::to_string(&storage.snapshot()).unwrap()).unwrap();
    let restored = parse_stored_peer_hosts(&stored_val).unwrap();
    let ts_route = restored[0].routes.as_ref().unwrap().iter().find(|r| r.endpoint == tailnet_ep).unwrap();
    assert_eq!(ts_route.server_spki_sha256, renewed_pin);
    store.close();
    fixture.close().await;
}

/// ts: route advertisements exclude loopback, virtual bridges, tunnels and public interfaces
#[test]
fn route_advertisements_exclude_loopback_virtual_bridges_tunnels_and_public_interfaces() {
    let entry = |addr: &str, internal: bool, family: &str| NetworkInterfaceAddress {
        address: addr.to_owned(),
        internal,
        family: family.to_owned(),
    };
    let interfaces = vec![
        ("en0".to_owned(), vec![entry("192.168.1.7", false, "IPv4"), entry("fe80::123", false, "IPv6")]),
        ("eth0".to_owned(), vec![entry("10.1.0.2", false, "IPv4"), entry("192.168.1.7", false, "IPv4")]),
        ("lo0".to_owned(), vec![entry("127.0.0.1", true, "IPv4")]),
        ("bridge100".to_owned(), vec![entry("192.168.64.1", false, "IPv4")]),
        ("docker0".to_owned(), vec![entry("172.17.0.1", false, "IPv4")]),
        ("utun3".to_owned(), vec![entry("10.20.0.4", false, "IPv4")]),
        ("tailscale0".to_owned(), vec![entry("100.64.0.1", false, "IPv4")]),
        ("en1".to_owned(), vec![entry("203.0.113.4", false, "IPv4")]),
    ];
    assert_eq!(peer_lan_interface_addresses(&interfaces), vec!["192.168.1.7", "10.1.0.2"]);
}

/// ts: a paired private-CA .local host marks a real mDNS TLS collision retryable without leaking bytes, then recovers with unchanged trust
#[tokio::test]
async fn a_paired_private_ca_local_host_marks_a_real_mdns_tls_collision_retryable_without_leaking_bytes_then_recovers_with_unchanged_trust()
 {
    let genuine = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("collision-studio.local".to_owned()),
        ..Default::default()
    })
    .await;
    let intruder_dir = tempfile::tempdir().unwrap();
    let intruder_identity = load_or_create_tls_identity(&TlsIdentityOptions::new(
        intruder_dir.path(),
        &["collision-studio.local".to_owned()],
        now_ms(),
    ))
    .unwrap();
    let intruder_tls = tokio_rustls::TlsAcceptor::from(aiden_remote_tls::server_config(&intruder_identity).unwrap());
    let intruder_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let intruder_port = intruder_listener.local_addr().unwrap().port();
    let intruder_decrypted_bytes = Arc::new(AtomicUsize::new(0));
    let idb_c = Arc::clone(&intruder_decrypted_bytes);
    let intruder_task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = intruder_listener.accept().await else { break };
            let acc = intruder_tls.clone();
            let bytes = Arc::clone(&idb_c);
            tokio::spawn(async move {
                if let Ok(mut tls) = acc.accept(tcp).await {
                    let mut buf = [0u8; 1024];
                    if let Ok(n) = tls.read(&mut buf).await {
                        bytes.fetch_add(n, Ordering::SeqCst);
                        drop(
                            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 20\r\nConnection: close\r\n\r\n{\"protocolVersion\":1}")
                                .await,
                        );
                    }
                }
            });
        }
    });

    let genuine_port = url::Url::parse(&genuine.lan_address_endpoint).unwrap().port().unwrap();
    let colliding = Arc::new(AtomicBool::new(false));
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let col_c = Arc::clone(&colliding);
    let proxy_task = tokio::spawn(async move {
        loop {
            let Ok((mut downstream, _)) = proxy_listener.accept().await else { break };
            let target_port = if col_c.load(Ordering::SeqCst) { intruder_port } else { genuine_port };
            tokio::spawn(async move {
                if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", target_port)).await {
                    let _ignored = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
                }
            });
        }
    });

    let lan_addresses = Arc::new(PeerLanAddresses::new(Arc::new(|hostname: &str, _opts: LookupOptions| {
        assert_eq!(hostname, "collision-studio.local");
        Ok(vec![LookupAddress { address: "127.0.0.1".to_owned(), family: 4 }])
    })));
    let storage = MemStorage::new(Vec::new());
    let mut opts = default_registry_opts(Arc::clone(&storage) as Arc<dyn PeerHostStorage>, None);
    opts.local_instance_id = Arc::new(|| Box::pin(async { Ok("install_controller".to_owned()) }));
    opts.device_name = "Travel MacBook".to_owned();
    opts.lan_addresses = Some(Arc::clone(&lan_addresses));
    let store = PeerHostRegistry::new(opts);

    let code = genuine.open_setup_code(true);
    store
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: genuine.lan_address_endpoint.clone(),
                code,
                instance_id: Some(genuine.instance_id.clone()),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    lan_addresses.forget(&genuine.instance_id);
    let canonical_endpoint = format!("https://collision-studio.local:{proxy_port}/api/aiden/v1");
    let mut hosts = storage.snapshot();
    hosts[0].endpoint = canonical_endpoint.clone();
    hosts[0].routes = None;
    let orig_spki = hosts[0].server_spki_sha256.clone();
    let orig_ca = hosts[0].ca_certificate_der_base64.clone();
    storage.save(hosts, None).await.unwrap();

    let mut reloaded_opts = default_registry_opts(Arc::clone(&storage) as Arc<dyn PeerHostStorage>, None);
    reloaded_opts.local_instance_id = Arc::new(|| Box::pin(async { Ok("install_controller".to_owned()) }));
    reloaded_opts.device_name = "Travel MacBook".to_owned();
    reloaded_opts.lan_addresses = Some(Arc::clone(&lan_addresses));
    let reloaded = PeerHostRegistry::new(reloaded_opts);

    colliding.store(true, Ordering::SeqCst);
    let err = reloaded.connect(&genuine.instance_id, None).await.unwrap_err();
    match err {
        PeerRegistryError::Transport(t) => {
            assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
            assert_eq!(t.identity_source, Some(PeerIdentityErrorSource::Tls));
            assert_eq!(t.retryable_identity, Some(true));
            assert_eq!(t.failure, Some(PeerConnectionFailure::Tls));
        }
        other => panic!("expected transport identity_changed error, got {other:?}"),
    }
    assert_eq!(intruder_decrypted_bytes.load(Ordering::SeqCst), 0);
    assert_eq!(storage.snapshot()[0].endpoint, canonical_endpoint);
    assert_eq!(storage.snapshot()[0].server_spki_sha256, orig_spki);
    assert_eq!(storage.snapshot()[0].ca_certificate_der_base64, orig_ca);

    colliding.store(false, Ordering::SeqCst);
    let view = reloaded.connect(&genuine.instance_id, None).await.unwrap();
    assert_eq!(view.state, PeerConnectionState::Connected);
    let srv = reloaded
        .request(
            &genuine.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap();
    match srv {
        PeerRegistryResponse::Json(v) => {
            assert_eq!(v.get("instanceId").and_then(Value::as_str), Some(genuine.instance_id.as_str()))
        }
        other => panic!("expected json, got {other:?}"),
    }

    reloaded.close();
    store.close();
    proxy_task.abort();
    intruder_task.abort();
    genuine.close().await;
}

/// ts: route-aware recovery fails over on paired .local TLS collisions but keeps instance mismatches, revocations and non-eligible routes terminal
#[tokio::test]
async fn route_aware_recovery_fails_over_on_paired_local_tls_collisions_but_keeps_instance_mismatches_revocations_and_non_eligible_routes_terminal()
 {
    let fixture = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("paired-lan.local".to_owned()),
        ..Default::default()
    })
    .await;
    let lan_ep = fixture.lan_endpoint.clone();
    let lan_spki = fixture.server_spki_sha256();
    let lan_ca = fixture.ca_der_base64.clone();
    let tailnet_ep = "https://paired-lan.example.ts.net/api/aiden/v1".to_owned();
    let tailnet_spki = base_trust().server_spki_sha256;

    let mut init = saved("host_a");
    init.endpoint = lan_ep.clone();
    init.server_spki_sha256 = lan_spki.clone();
    init.ca_certificate_der_base64 = Some(lan_ca.clone());
    init.routes = Some(vec![PeerRoute {
        id: "route_tailscale_12345678".to_owned(),
        kind: PeerRouteKind::Tailscale,
        origin: PeerRouteOrigin::Learned,
        endpoint: tailnet_ep.clone(),
        server_spki_sha256: tailnet_spki.clone(),
        ca_certificate_der_base64: None,
        addresses: None,
    }]);
    let storage = MemStorage::new(vec![init]);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LanBeh {
        Ok,
        TlsCollision,
        InstanceMismatch,
        Revoked,
        UnclassifiedIdentity,
    }
    let lan_behavior = Arc::new(Mutex::new(LanBeh::TlsCollision));
    let tailnet_captive = Arc::new(AtomicBool::new(false));
    let server_instance = Arc::new(Mutex::new("host_a".to_owned()));
    let attempted: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    struct TlsFailBootstrap;
    #[async_trait]
    impl PeerBootstrapClient for TlsFailBootstrap {
        fn observed_spki(&self) -> Option<String> {
            None
        }
        async fn json(&self, _: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
            Err(PeerTransportError::new(
                PeerTransportErrorCode::IdentityChanged,
                None,
                None,
                Some(PeerConnectionFailure::Tls),
                Some(PeerIdentityErrorSource::Tls),
                None,
            ))
        }
    }

    let lan_ep_c = lan_ep.clone();
    let ts_ep_c = tailnet_ep.clone();
    let lb_c = Arc::clone(&lan_behavior);
    let tc_c = Arc::clone(&tailnet_captive);
    let si_c = Arc::clone(&server_instance);
    let att_c = Arc::clone(&attempted);

    let mut opts = default_registry_opts(
        Arc::clone(&storage) as Arc<dyn PeerHostStorage>,
        Some(Arc::new(move |rt: &PeerTrust| {
            let ep = rt.endpoint.clone();
            let lan_ep = lan_ep_c.clone();
            let ts_ep = ts_ep_c.clone();
            let lb = Arc::clone(&lb_c);
            let tc = Arc::clone(&tc_c);
            let si = Arc::clone(&si_c);
            let att = Arc::clone(&att_c);
            Arc::new(FnClient {
                json_fn: Arc::new(move |req| {
                    att.lock().unwrap().push(format!("{}{}", ep, req.path));
                    let ep = ep.clone();
                    let lan_ep = lan_ep.clone();
                    let ts_ep = ts_ep.clone();
                    let beh = *lb.lock().unwrap();
                    let cap = tc.load(Ordering::SeqCst);
                    let inst = si.lock().unwrap().clone();
                    Box::pin(async move {
                        if ep == lan_ep {
                            match beh {
                                LanBeh::TlsCollision => {
                                    return Err(PeerTransportError::new(
                                        PeerTransportErrorCode::IdentityChanged,
                                        None,
                                        None,
                                        Some(PeerConnectionFailure::Tls),
                                        Some(PeerIdentityErrorSource::Tls),
                                        None,
                                    ));
                                }
                                LanBeh::Revoked => {
                                    return Err(PeerTransportError::new(
                                        PeerTransportErrorCode::AuthenticationRequired,
                                        Some(401),
                                        None,
                                        None,
                                        None,
                                        None,
                                    ));
                                }
                                LanBeh::UnclassifiedIdentity => {
                                    return Err(PeerTransportError::new(
                                        PeerTransportErrorCode::IdentityChanged,
                                        None,
                                        None,
                                        None,
                                        None,
                                        None,
                                    ));
                                }
                                LanBeh::InstanceMismatch => {
                                    return Ok(
                                        json!({ "protocolVersion": 1, "instanceId": "replacement_host", "capabilities": ["chat:read"], "features": [] }),
                                    );
                                }
                                LanBeh::Ok => {}
                            }
                        }
                        if ep == ts_ep && cap {
                            return Err(PeerTransportError::new(
                                PeerTransportErrorCode::IdentityChanged,
                                None,
                                None,
                                Some(PeerConnectionFailure::Tls),
                                Some(PeerIdentityErrorSource::Tls),
                                None,
                            ));
                        }
                        Ok(json!({
                            "protocolVersion": 1,
                            "instanceId": inst,
                            "capabilities": ["chat:read"],
                            "features": ["peer-routes-v1"],
                        }))
                    })
                }),
            })
        })),
    );
    opts.bootstrap = Some(Arc::new(|_| Ok(Arc::new(TlsFailBootstrap))));
    let store = PeerHostRegistry::new(opts);

    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Tailscale));

    tailnet_captive.store(true, Ordering::SeqCst);
    match store.connect("host_a", None).await.unwrap_err() {
        PeerRegistryError::Transport(t) => {
            assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
            assert_eq!(t.identity_source, Some(PeerIdentityErrorSource::Tls));
            assert_eq!(t.retryable_identity, Some(true));
        }
        other => panic!("got {other:?}"),
    }
    tailnet_captive.store(false, Ordering::SeqCst);

    attempted.lock().unwrap().clear();
    *lan_behavior.lock().unwrap() = LanBeh::InstanceMismatch;
    match store.connect("host_a", None).await.unwrap_err() {
        PeerRegistryError::Transport(t) => {
            assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
            assert_eq!(t.identity_source, Some(PeerIdentityErrorSource::Instance));
            assert_eq!(t.retryable_identity, Some(false));
        }
        other => panic!("got {other:?}"),
    }
    assert_eq!(*attempted.lock().unwrap(), vec![format!("{lan_ep}/server")]);

    attempted.lock().unwrap().clear();
    *lan_behavior.lock().unwrap() = LanBeh::Revoked;
    match store.connect("host_a", None).await.unwrap_err() {
        PeerRegistryError::Transport(t) => assert_eq!(t.code, PeerTransportErrorCode::AuthenticationRequired),
        other => panic!("got {other:?}"),
    }
    assert_eq!(*attempted.lock().unwrap(), vec![format!("{lan_ep}/server")]);

    *lan_behavior.lock().unwrap() = LanBeh::UnclassifiedIdentity;
    match store.connect("host_a", None).await.unwrap_err() {
        PeerRegistryError::Transport(t) => {
            assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
            assert_eq!(t.retryable_identity, Some(false));
        }
        other => panic!("got {other:?}"),
    }

    *lan_behavior.lock().unwrap() = LanBeh::Ok;
    assert_eq!(store.connect("host_a", None).await.unwrap().active_route_kind, Some(PeerRouteKind::Lan));
    *server_instance.lock().unwrap() = "replacement_after_connect".to_owned();
    match store.probe("host_a", None).await.unwrap_err() {
        PeerRegistryError::Transport(t) => {
            assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
            assert_eq!(t.identity_source, Some(PeerIdentityErrorSource::Instance));
            assert_eq!(t.retryable_identity, Some(false));
        }
        other => panic!("got {other:?}"),
    }
    assert_eq!(store.list().await.unwrap()[0].state, PeerConnectionState::Unavailable);

    let mut host_ip = saved("host_ip");
    host_ip.endpoint = "https://127.0.0.1:7319/api/aiden/v1".to_owned();
    host_ip.ca_certificate_der_base64 = Some(lan_ca.clone());
    let mut host_nocert = saved("host_nocert");
    host_nocert.endpoint = "https://nocert.local:7319/api/aiden/v1".to_owned();
    host_nocert.ca_certificate_der_base64 = None;
    let mut host_ts = saved("host_ts");
    host_ts.endpoint = tailnet_ep.clone();
    host_ts.ca_certificate_der_base64 = None;

    for non_eligible in [host_ip, host_nocert, host_ts] {
        let id = non_eligible.id.clone();
        let mut s_opts = default_registry_opts(
            MemStorage::new(vec![non_eligible]),
            Some(Arc::new(|_| {
                Arc::new(FnClient {
                    json_fn: Arc::new(|_| {
                        Box::pin(async {
                            Err(PeerTransportError::new(
                                PeerTransportErrorCode::IdentityChanged,
                                None,
                                None,
                                Some(PeerConnectionFailure::Tls),
                                Some(PeerIdentityErrorSource::Tls),
                                None,
                            ))
                        })
                    }),
                })
            })),
        );
        s_opts.bootstrap = Some(Arc::new(|_| Ok(Arc::new(TlsFailBootstrap))));
        let single = PeerHostRegistry::new(s_opts);
        match single.connect(&id, None).await.unwrap_err() {
            PeerRegistryError::Transport(t) => {
                assert_eq!(t.code, PeerTransportErrorCode::IdentityChanged);
                assert_eq!(t.identity_source, Some(PeerIdentityErrorSource::Tls));
                assert_eq!(t.retryable_identity, Some(false), "host={id}");
            }
            other => panic!("got {other:?}"),
        }
        single.close();
    }

    store.close();
    fixture.close().await;
}
