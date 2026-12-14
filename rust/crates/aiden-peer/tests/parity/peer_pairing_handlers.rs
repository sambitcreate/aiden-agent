//! port-of: main/handlers/peer-pairing.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::json;
use aiden_peer::{
    PeerBootstrapOptions, PeerBootstrapTransport, PeerConnectionState, PeerDiscovery, PeerDiscoveryOptions,
    PeerDiscoveryState, PeerDocumentOwner, PeerHostRegistry, PeerHostRegistryOptions, PeerHostStorage, PeerHostView,
    PeerPairing, PeerPairingDiscovery, PeerPairingFailure, PeerPairingHandlers, PeerPairingOptions,
    PeerPairingProgress, PeerPairingRegistry, PeerPairingResult, PeerPairingTarget, PeerPlatform, PeerRegistryError,
    PeerRouteKind, PeerSetupCodeInput, PeerTransport, PeerTrust, StoredPeerHost, peer_setup_address,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use crate::support::{PeerTestHost, PeerTestHostOptions};

struct FakeDocument {
    key: String,
    received: Mutex<Vec<PeerPairingProgress>>,
    destroyed: AtomicBool,
    next_id: AtomicU64,
    listeners: Arc<Mutex<HashMap<u64, Box<dyn FnOnce() + Send + 'static>>>>,
}

impl FakeDocument {
    fn new(key: &str) -> Arc<Self> {
        Arc::new(Self {
            key: key.to_owned(),
            received: Mutex::new(Vec::new()),
            destroyed: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            listeners: Arc::new(Mutex::new(HashMap::new())),
        })
    }
    fn as_owner(self: &Arc<Self>) -> Arc<dyn PeerDocumentOwner> {
        Arc::clone(self) as Arc<dyn PeerDocumentOwner>
    }
    fn navigate(&self) {
        self.destroyed.store(true, Ordering::SeqCst);
        let cbs: Vec<_> = self.listeners.lock().unwrap().drain().map(|(_, cb)| cb).collect();
        for cb in cbs {
            cb();
        }
    }
}

impl PeerDocumentOwner for FakeDocument {
    fn key(&self) -> &str {
        &self.key
    }
    fn is_destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().insert(id, listener);
        let map = Arc::clone(&self.listeners);
        Box::new(move || {
            map.lock().unwrap().remove(&id);
        })
    }
    fn send_pairing_progress(&self, payload: PeerPairingProgress) {
        self.received.lock().unwrap().push(payload);
    }
}

struct MemStorage(Mutex<Vec<StoredPeerHost>>);
#[async_trait]
impl PeerHostStorage for MemStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        *self.0.lock().unwrap() = hosts;
        Ok(())
    }
}

fn registry_for(host: &PeerTestHost) -> (Arc<PeerHostRegistry>, Arc<MemStorage>) {
    let storage = Arc::new(MemStorage(Mutex::new(Vec::new())));
    let ca_b64 = host.ca_der_base64.clone();
    let ca_pem = host.ca_pem.clone();
    let registry = Arc::new(PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::clone(&storage) as Arc<dyn PeerHostStorage>,
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_self".to_owned()) })),
        client_version: "0.60.0".to_owned(),
        device_name: "Travel MacBook".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: Some(Arc::new(move |trust: &PeerTrust| {
            let ca = trust.ca_certificate_der_base64.clone().or_else(|| Some(ca_b64.clone()));
            Arc::new(
                PeerTransport::new(PeerTrust {
                    endpoint: trust.endpoint.clone(),
                    server_spki_sha256: trust.server_spki_sha256.clone(),
                    ca_certificate_der_base64: ca,
                })
                .unwrap(),
            )
        })),
        bootstrap: Some(Arc::new(move |opts: PeerBootstrapOptions| {
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions { ca_pem: Some(ca_pem.clone()), ..opts })?))
        })),
        lan_addresses: None,
        changed: None,
        repinned: None,
        on_analytics: None,
    }));
    (registry, storage)
}

struct FoundDevices(Vec<PeerPairingTarget>);
#[async_trait]
impl PeerPairingDiscovery for FoundDevices {
    fn start(&self) {}
    fn stop(&self) {}
    fn refresh(&self) {}
    fn target(&self, id: &str) -> Option<PeerPairingTarget> {
        self.0.iter().find(|t| t.instance_id == id).cloned()
    }
    async fn state(&self) -> PeerDiscoveryState {
        PeerDiscoveryState::default()
    }
}

async fn eventually(pred: impl Fn() -> bool) {
    for _ in 0..200 {
        if pred() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(pred(), "eventually timed out");
}

/// ts: typed setup addresses normalize to the endpoint a host seals
#[test]
fn typed_setup_addresses_normalize_to_the_endpoint_a_host_seals() {
    let cases: [(&str, Option<&str>); 12] = [
        ("studio.local:7319", Some("https://studio.local:7319/api/aiden/v1")),
        ("  HTTPS://Studio.tail0.ts.net/ ", Some("https://studio.tail0.ts.net/api/aiden/v1")),
        ("https://studio.tail0.ts.net:443/api/aiden/v1", Some("https://studio.tail0.ts.net/api/aiden/v1")),
        ("192.168.1.20:7319/api/aiden/v1/", Some("https://192.168.1.20:7319/api/aiden/v1")),
        ("http://studio.local:7319", None),
        ("ftp://studio.local", None),
        ("user@studio.local", None),
        ("studio.local/elsewhere", None),
        ("studio.local?x=1", None),
        ("studio local", None),
        ("", None),
        (&"a".repeat(301), None),
    ];
    for (input, expected) in cases {
        assert_eq!(peer_setup_address(input).as_deref(), expected, "input={input}");
    }
}

/// ts: discovery runs only while some document has the sheet open
#[tokio::test]
async fn discovery_runs_only_while_some_document_has_the_sheet_open() {
    let opened = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let status_reads = Arc::new(AtomicUsize::new(0));
    let o_c = Arc::clone(&opened);
    let c_c = Arc::clone(&closed);
    let s_c = Arc::clone(&status_reads);
    let discovery = Arc::new(PeerDiscovery::new(PeerDiscoveryOptions {
        tailscale: Arc::new(move || {
            s_c.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        }),
        bootstrap: Arc::new(|_| panic!("no candidates to probe")),
        browse: Arc::new(move |_| {
            o_c.fetch_add(1, Ordering::SeqCst);
            let c = Arc::clone(&c_c);
            Ok(Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }))
        }),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_self".to_owned()) })),
        paired_ids: Arc::new(|| Box::pin(async { Vec::new() })),
        publish: Arc::new(|_| {}),
        lan_address: None,
        browse_settle_ms: Some(1_000),
        tailscale_unavailable: None,
    }));
    let disc_c = Arc::clone(&discovery);
    let handlers = PeerPairingHandlers::new(
        Arc::new(move || Arc::clone(&disc_c) as Arc<dyn PeerPairingDiscovery>),
        Arc::new(|| panic!("no registry expected")),
        Arc::new(|_| Box::pin(async { Ok(()) })),
    );
    let first = FakeDocument::new("window-1");
    let second = FakeDocument::new("window-2");

    assert!(handlers.discovery_start(None).await.unwrap_err().contains("active application document"));
    assert!(handlers.discovery_refresh(Some(&first.as_owner())).await.unwrap_err().contains("not open"));
    assert_eq!(opened.load(Ordering::SeqCst), 0);

    let st = handlers.discovery_start(Some(&first.as_owner())).await.unwrap();
    assert_eq!(st.scanning, true);
    assert_eq!(st.devices.len(), 0);
    handlers.discovery_start(Some(&second.as_owner())).await.unwrap();
    assert_eq!(opened.load(Ordering::SeqCst), 1);

    handlers.discovery_stop(Some(&first.as_owner())).unwrap();
    assert_eq!(closed.load(Ordering::SeqCst), 0);
    handlers.discovery_refresh(Some(&second.as_owner())).await.unwrap();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(status_reads.load(Ordering::SeqCst), 2);
    assert_eq!((opened.load(Ordering::SeqCst), closed.load(Ordering::SeqCst)), (2, 1));

    second.navigate();
    assert_eq!(closed.load(Ordering::SeqCst), 2);
    assert_eq!(discovery.running(), false);
    assert!(handlers.discovery_start(Some(&second.as_owner())).await.unwrap_err().contains("document changed"));
}

/// ts: a connection request reports its match code to the requesting document only
#[tokio::test]
async fn a_connection_request_reports_its_match_code_to_the_requesting_document_only() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let (registry, storage) = registry_for(&host);
    let reconnected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_c = Arc::clone(&reconnected);
    let target = PeerPairingTarget {
        instance_id: host.instance_id.clone(),
        endpoint: host.lan_endpoint.clone(),
        route: PeerRouteKind::Lan,
    };
    let handlers = Arc::new(PeerPairingHandlers::new(
        Arc::new(move || Arc::new(FoundDevices(vec![target.clone()])) as Arc<dyn PeerPairingDiscovery>),
        Arc::new(move || Arc::clone(&registry) as Arc<dyn PeerPairingRegistry>),
        Arc::new(move |hid| {
            rec_c.lock().unwrap().push(hid);
            Box::pin(async { Ok(()) })
        }),
    ));
    let requester = FakeDocument::new("window-1");
    let bystander = FakeDocument::new("window-2");

    let unknown =
        handlers.pair_request(Some(&requester.as_owner()), "attempt-0001", "gone-device", None).await.unwrap();
    assert_eq!(
        unknown,
        PeerPairingResult::err(PeerPairingFailure::Failed {
            message: "That device is no longer listed. Search again.".to_owned()
        })
    );
    assert_eq!(host.seen.lock().unwrap().len(), 0);

    let h_c = Arc::clone(&handlers);
    let req_owner = requester.as_owner();
    let hid = host.instance_id.clone();
    let pairing = tokio::spawn(async move { h_c.pair_request(Some(&req_owner), "attempt-0002", &hid, None).await });
    eventually(|| requester.received.lock().unwrap().len() == 1).await;
    let progress = requester.received.lock().unwrap()[0].clone();
    assert_eq!(progress.attempt_id, "attempt-0002");
    let prompt = host.requests.list()[0].clone();
    assert_eq!(progress.match_code, prompt.match_code);
    assert_eq!(handlers.pair_cancel(Some(&bystander.as_owner()), "attempt-0002").unwrap(), false);
    host.requests
        .respond(&prompt.request_id, aiden_remote_host::pairing_requests::PairingRequestDecision::Allow)
        .await
        .unwrap();

    let result = pairing.await.unwrap().unwrap();
    match &result {
        PeerPairingResult::Ok { host: h, .. } => assert_eq!(h.id, host.instance_id),
        other => panic!("got {other:?}"),
    }
    let saved = storage.0.lock().unwrap().clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(bystander.received.lock().unwrap().len(), 0);
    assert_eq!(*reconnected.lock().unwrap(), Vec::<String>::new());
    let crossed = format!(
        "{}{}",
        serde_json::to_string(&result).unwrap(),
        serde_json::to_string(&*requester.received.lock().unwrap()).unwrap()
    );
    assert!(!crossed.contains("https://"));
    assert!(!crossed.contains(&saved[0].credential));
    assert!(!crossed.contains(&saved[0].server_spki_sha256));
    host.close().await;
}

/// ts: cancelling, or reloading the requesting document, withdraws the request
#[tokio::test]
async fn cancelling_or_reloading_the_requesting_document_withdraws_the_request() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let (registry, storage) = registry_for(&host);
    let target = PeerPairingTarget {
        instance_id: host.instance_id.clone(),
        endpoint: host.lan_endpoint.clone(),
        route: PeerRouteKind::Lan,
    };
    let handlers = Arc::new(PeerPairingHandlers::new(
        Arc::new(move || Arc::new(FoundDevices(vec![target.clone()])) as Arc<dyn PeerPairingDiscovery>),
        Arc::new(move || Arc::clone(&registry) as Arc<dyn PeerPairingRegistry>),
        Arc::new(|_| Box::pin(async { Ok(()) })),
    ));
    let page = FakeDocument::new("window-1");

    let h1 = Arc::clone(&handlers);
    let o1 = page.as_owner();
    let hid1 = host.instance_id.clone();
    let cancelled = tokio::spawn(async move { h1.pair_request(Some(&o1), "attempt-0001", &hid1, None).await });
    eventually(|| page.received.lock().unwrap().len() == 1).await;
    assert!(
        handlers
            .pair_request(Some(&page.as_owner()), "attempt-0001", &host.instance_id, None)
            .await
            .unwrap_err()
            .contains("already running")
    );
    assert_eq!(handlers.pair_cancel(Some(&page.as_owner()), "attempt-0001").unwrap(), true);
    assert_eq!(cancelled.await.unwrap().unwrap(), PeerPairingResult::err(PeerPairingFailure::Cancelled));
    eventually(|| host.requests.list().is_empty()).await;

    let h2 = Arc::clone(&handlers);
    let o2 = page.as_owner();
    let hid2 = host.instance_id.clone();
    let reloaded = tokio::spawn(async move { h2.pair_request(Some(&o2), "attempt-0002", &hid2, None).await });
    eventually(|| page.received.lock().unwrap().len() == 2).await;
    page.navigate();
    assert_eq!(reloaded.await.unwrap().unwrap(), PeerPairingResult::err(PeerPairingFailure::Cancelled));
    eventually(|| host.requests.list().is_empty()).await;
    assert_eq!(storage.0.lock().unwrap().len(), 0);
    host.close().await;
}

/// ts: a setup code re-pairs a discovered device in place and resumes its supervision
#[tokio::test]
async fn a_setup_code_re_pairs_a_discovered_device_in_place_and_resumes_its_supervision() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let (registry, storage) = registry_for(&host);
    let found = host.lan_endpoint.replace("127.0.0.1", "localhost");
    let reconnected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_c = Arc::clone(&reconnected);
    let reg_c = Arc::clone(&registry);
    let target =
        PeerPairingTarget { instance_id: host.instance_id.clone(), endpoint: found, route: PeerRouteKind::Lan };
    let handlers = PeerPairingHandlers::new(
        Arc::new(move || Arc::new(FoundDevices(vec![target.clone()])) as Arc<dyn PeerPairingDiscovery>),
        Arc::new(move || Arc::clone(&reg_c) as Arc<dyn PeerPairingRegistry>),
        Arc::new(move |hid| {
            rec_c.lock().unwrap().push(hid);
            Box::pin(async { Ok(()) })
        }),
    );
    let page = FakeDocument::new("window-1").as_owner();

    let bad_addr = handlers
        .pair_setup_code(Some(&page), "attempt-0001", &json!({ "address": "http://studio.local", "code": "x" }), None)
        .await
        .unwrap();
    assert_eq!(
        bad_addr,
        PeerPairingResult::err(PeerPairingFailure::Failed {
            message: "Enter the address shown on the other device.".to_owned()
        })
    );
    let first = handlers
        .pair_setup_code(
            Some(&page),
            "attempt-0002",
            &json!({ "deviceId": host.instance_id, "code": host.open_setup_code(true) }),
            None,
        )
        .await
        .unwrap();
    assert!(matches!(first, PeerPairingResult::Ok { .. }), "got {first:?}");
    registry.rename(&host.instance_id, "Studio upstairs").await.unwrap();
    let credential = storage.0.lock().unwrap()[0].credential.clone();

    let code = host.open_setup_code(true);
    let bad_code = handlers
        .pair_setup_code(
            Some(&page),
            "attempt-0003",
            &json!({ "deviceId": host.instance_id, "code": "ABCD-EFGH-JKMN-PQRS-TVWX-YZ" }),
            Some(&host.instance_id),
        )
        .await
        .unwrap();
    assert_eq!(bad_code, PeerPairingResult::err(PeerPairingFailure::InvalidCode));

    let again = handlers
        .pair_setup_code(
            Some(&page),
            "attempt-0004",
            &json!({ "deviceId": host.instance_id, "code": code }),
            Some(&host.instance_id),
        )
        .await
        .unwrap();
    match again {
        PeerPairingResult::Ok { host: h, .. } => assert_eq!(h.name, "Studio upstairs"),
        other => panic!("got {other:?}"),
    }
    assert_ne!(storage.0.lock().unwrap()[0].credential, credential);
    assert_eq!(*reconnected.lock().unwrap(), vec![host.instance_id.clone()]);
    host.close().await;
}

/// ts: pairing links and renames are validated before reaching the registry
#[tokio::test]
async fn pairing_links_and_renames_are_validated_before_reaching_the_registry() {
    struct RenameOnlyRegistry(Mutex<Vec<(String, String)>>);
    #[async_trait]
    impl PeerPairingRegistry for RenameOnlyRegistry {
        async fn pair(
            &self,
            _: PeerPairing,
            _: Option<CancellationToken>,
            _: PeerPairingOptions,
        ) -> Result<PeerHostView, PeerRegistryError> {
            panic!("an invalid link is not paired");
        }
        async fn pair_with_request(
            &self,
            _: PeerPairingTarget,
            _: Box<dyn for<'a, 'b> Fn(&'a str, &'b str) + Send + Sync + 'static>,
            _: Option<CancellationToken>,
            _: PeerPairingOptions,
        ) -> Result<PeerHostView, PeerRegistryError> {
            panic!("unused");
        }
        async fn pair_with_setup_code(
            &self,
            _: PeerSetupCodeInput,
            _: Option<CancellationToken>,
            _: PeerPairingOptions,
        ) -> Result<PeerHostView, PeerRegistryError> {
            panic!("unused");
        }
        async fn rename(&self, id: &str, name: &str) -> Result<PeerHostView, PeerRegistryError> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push((id.to_owned(), name.to_owned()));
            Ok(PeerHostView {
                id: id.to_owned(),
                name: name.to_owned(),
                enabled: true,
                state: PeerConnectionState::Connected,
                features: Vec::new(),
                capabilities: Vec::new(),
                routes: None,
                active_route_kind: None,
                has_suppressed_routes: None,
            })
        }
    }
    let reg = Arc::new(RenameOnlyRegistry(Mutex::new(Vec::new())));
    let reg_c = Arc::clone(&reg);
    let reconnected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_c = Arc::clone(&reconnected);
    let handlers = PeerPairingHandlers::new(
        Arc::new(|| Arc::new(FoundDevices(Vec::new())) as Arc<dyn PeerPairingDiscovery>),
        Arc::new(move || Arc::clone(&reg_c) as Arc<dyn PeerPairingRegistry>),
        Arc::new(move |hid| {
            rec_c.lock().unwrap().push(hid);
            Box::pin(async { Ok(()) })
        }),
    );
    let page = FakeDocument::new("window-1").as_owner();

    assert_eq!(
        handlers.pair_link(Some(&page), "attempt-0001", "aiden://not-a-pairing", None).await.unwrap(),
        PeerPairingResult::err(PeerPairingFailure::Failed {
            message: "That pairing link is not valid or has expired.".to_owned()
        })
    );
    assert!(handlers.pair_link(Some(&page), "short", "x", None).await.unwrap_err().contains("Invalid pairing attempt"));
    assert!(
        handlers.peers_rename(Some(&page), "../host", &json!("Studio")).await.unwrap_err().contains("Invalid host")
    );
    assert!(handlers.peers_rename(Some(&page), "host_a", &json!(7)).await.unwrap_err().contains("up to 80"));
    handlers.peers_rename(Some(&page), "host_a", &json!("Studio")).await.unwrap();
    assert!(
        handlers
            .peers_rename(None, "host_a", &json!("Studio"))
            .await
            .unwrap_err()
            .contains("active application document")
    );
    assert_eq!(*reg.0.lock().unwrap(), vec![("host_a".to_owned(), "Studio".to_owned())]);
    assert_eq!(*reconnected.lock().unwrap(), Vec::<String>::new());
}
