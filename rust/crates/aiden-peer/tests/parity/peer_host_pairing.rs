//! port-of: main/services/peer-host-pairing.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use aiden_peer::{
    LookupError, LookupFn, LookupOptions, PeerBonjourService, PeerBootstrapClient, PeerBootstrapFactory,
    PeerBootstrapOptions, PeerBootstrapRequest, PeerBootstrapTransport, PeerClient, PeerClientFactory,
    PeerConnectionState, PeerDiscovery, PeerDiscoveryOptions, PeerDiscoveryState, PeerHostRegistry,
    PeerHostRegistryOptions, PeerHostStorage, PeerLanAddresses, PeerPairingFailure, PeerPairingOptions,
    PeerPairingOutcomeError, PeerPairingTarget, PeerPlatform, PeerRegistryError, PeerRegistryRequestOptions,
    PeerRegistryResponse, PeerRequest, PeerRouteKind, PeerSetupCodeInput, PeerStreamEnd, PeerTransport,
    PeerTransportError, PeerTransportErrorCode, PeerTrust, StoredPeerHost, TailscaleRunner, system_lookup,
};
use aiden_remote_host::pairing_requests::PairingRequestDecision;
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

use crate::support::{PeerTestHost, PeerTestHostOptions};

struct MemHostStorage {
    saved: Arc<Mutex<Vec<StoredPeerHost>>>,
    fail_save: bool,
}

#[async_trait]
impl PeerHostStorage for MemHostStorage {
    async fn load(&self) -> Result<Vec<StoredPeerHost>, String> {
        Ok(self.saved.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    async fn save(
        &self,
        hosts: Vec<StoredPeerHost>,
        _is_current: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        if self.fail_save {
            return Err("The disk is full.".to_owned());
        }
        *self.saved.lock().unwrap_or_else(PoisonError::into_inner) = hosts;
        Ok(())
    }
}

struct SpyClient {
    inner: PeerTransport,
    on_server_read: Option<Arc<dyn Fn(Option<String>) + Send + Sync>>,
}

#[async_trait]
impl PeerClient for SpyClient {
    async fn json(&self, input: PeerRequest) -> Result<Value, PeerTransportError> {
        if input.path == "/server"
            && let Some(cb) = &self.on_server_read
        {
            cb(input.credential.clone());
        }
        self.inner.json(input).await
    }

    async fn events(
        &self,
        input: PeerRequest,
        mut on_frame: Box<dyn for<'a> FnMut(&'a str) + Send + 'static>,
    ) -> Result<PeerStreamEnd, PeerTransportError> {
        self.inner.events(input, move |f| on_frame(f)).await
    }
}

struct TestRegistry {
    registry: PeerHostRegistry,
    saved: Arc<Mutex<Vec<StoredPeerHost>>>,
    repinned: Arc<AtomicUsize>,
    analytics: Arc<Mutex<Vec<(String, String)>>>,
}

#[derive(Default)]
struct RegOpts {
    local_instance_id: Option<String>,
    on_server_read: Option<Arc<dyn Fn(Option<String>) + Send + Sync>>,
    fail_save: bool,
}

fn registry_for(host: &PeerTestHost, opts: RegOpts) -> TestRegistry {
    let saved = Arc::new(Mutex::new(Vec::<StoredPeerHost>::new()));
    let repinned = Arc::new(AtomicUsize::new(0));
    let analytics = Arc::new(Mutex::new(Vec::<(String, String)>::new()));

    let ca_der = host.ca_der_base64.clone();
    let on_read = opts.on_server_read.clone();
    let client_factory: PeerClientFactory = Arc::new(move |trust: &PeerTrust| {
        let transport = PeerTransport::new(PeerTrust {
            endpoint: trust.endpoint.clone(),
            server_spki_sha256: trust.server_spki_sha256.clone(),
            ca_certificate_der_base64: Some(trust.ca_certificate_der_base64.clone().unwrap_or_else(|| ca_der.clone())),
        })
        .unwrap();
        Arc::new(SpyClient { inner: transport, on_server_read: on_read.clone() })
    });

    let ca_pem = host.ca_pem.clone();
    let bootstrap_factory: PeerBootstrapFactory = Arc::new(move |mut session: PeerBootstrapOptions| {
        session.ca_pem = Some(ca_pem.clone());
        Ok(Arc::new(PeerBootstrapTransport::new(session)?))
    });

    let local_id = opts.local_instance_id.unwrap_or_else(|| "install_self".to_owned());
    let repinned_c = repinned.clone();
    let analytics_c = analytics.clone();
    let registry = PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemHostStorage { saved: saved.clone(), fail_save: opts.fail_save }),
        local_instance_id: Arc::new(move || {
            let id = local_id.clone();
            Box::pin(async move { Ok(id) })
        }),
        client_version: "0.60.0".to_owned(),
        device_name: "Travel MacBook".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: Some(client_factory),
        bootstrap: Some(bootstrap_factory),
        lan_addresses: None,
        changed: None,
        repinned: Some(Arc::new(move || {
            repinned_c.fetch_add(1, Ordering::SeqCst);
        })),
        on_analytics: Some(Arc::new(move |ev, method| {
            analytics_c.lock().unwrap().push((ev.to_owned(), method.to_owned()));
        })),
    });
    TestRegistry { registry, saved, repinned, analytics }
}

fn answer(
    host: &PeerTestHost,
    decision: PairingRequestDecision,
    codes: Arc<Mutex<Vec<String>>>,
) -> impl FnMut(&str, &str) + Send {
    let requests = host.requests.clone();
    move |code: &str, _exp: &str| {
        codes.lock().unwrap().push(code.to_owned());
        let prompt = requests.list().into_iter().next().expect("the host shows the request once the code exists");
        assert_eq!(prompt.match_code, code, "both screens show the same code");
        assert_eq!(prompt.device_name, "Travel MacBook");
        let reqs = requests.clone();
        let req_id = prompt.request_id;
        tokio::spawn(async move {
            let _ignored = reqs.respond(&req_id, decision).await;
        });
    }
}

fn expect_outcome<T: std::fmt::Debug>(res: Result<T, PeerPairingOutcomeError>) -> PeerPairingFailure {
    res.expect_err("expected pairing to end without a host").outcome
}

async fn eventually(mut check: impl FnMut() -> bool) {
    for _ in 0..150 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(check());
}

async fn host_accepts(host: &PeerTestHost, credential: &str) -> bool {
    let transport = PeerTransport::new(PeerTrust {
        endpoint: host.lan_endpoint.clone(),
        server_spki_sha256: host.server_spki_sha256(),
        ca_certificate_der_base64: Some(host.ca_der_base64.clone()),
    })
    .unwrap();
    match transport
        .json(PeerRequest { path: "/server".to_owned(), credential: Some(credential.to_owned()), ..Default::default() })
        .await
    {
        Ok(_) => true,
        Err(err) if err.code == PeerTransportErrorCode::AuthenticationRequired => false,
        Err(err) => panic!("unexpected error: {err:?}"),
    }
}

fn without_mdns_lookup() -> LookupFn {
    let sys = system_lookup();
    Arc::new(move |hostname: &str, opts: LookupOptions| {
        if aiden_peer::is_local_mdns_hostname(hostname) {
            return Err(LookupError::new("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}")));
        }
        sys(hostname, opts)
    })
}

fn registry_without_mdns(saved: Arc<Mutex<Vec<StoredPeerHost>>>) -> PeerHostRegistry {
    PeerHostRegistry::new(PeerHostRegistryOptions {
        storage: Arc::new(MemHostStorage { saved, fail_save: false }),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_self".to_owned()) })),
        client_version: "0.60.0".to_owned(),
        device_name: "Travel MacBook".to_owned(),
        platform: PeerPlatform::Mac,
        now: None,
        client: None,
        bootstrap: None,
        lan_addresses: Some(Arc::new(PeerLanAddresses::new(without_mdns_lookup()))),
        changed: None,
        repinned: None,
        on_analytics: None,
    })
}

/// ts: an allowed LAN request saves a host pinned to the key the code covered
#[tokio::test]
async fn an_allowed_lan_request_saves_a_host_pinned_to_the_key_the_code_covered() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    let codes = Arc::new(Mutex::new(Vec::new()));
    let view = reg
        .registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, codes.clone()),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    let code = codes.lock().unwrap()[0].clone();
    assert_eq!(code.len(), 6);
    assert!(code.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(view.id, host.instance_id);
    assert_eq!(view.name, "Studio Mac");
    assert_eq!(view.state, PeerConnectionState::Connected);
    let stored = reg.saved.lock().unwrap()[0].clone();
    assert_eq!(stored.endpoint, host.lan_endpoint);
    assert_eq!(stored.server_spki_sha256, host.server_spki_sha256());
    assert_eq!(stored.ca_certificate_der_base64.as_deref(), Some(host.ca_der_base64.as_str()));
    assert!(stored.capabilities.iter().any(|c| c == "server:read"));

    let PeerRegistryResponse::Json(srv) = reg
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    host.close().await;
}

/// ts: an allowed Tailscale request saves system trust for the exact name
#[tokio::test]
async fn an_allowed_tailscale_request_saves_system_trust_for_the_exact_name() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    reg.registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.tailscale_endpoint.clone(),
                route: PeerRouteKind::Tailscale,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    let stored = reg.saved.lock().unwrap()[0].clone();
    assert_eq!(stored.endpoint, host.tailscale_endpoint);
    assert_eq!(stored.ca_certificate_der_base64, None);
    assert_eq!(stored.server_spki_sha256, host.server_spki_sha256());
    host.close().await;
}

/// ts: a denied, closed or self-addressed request saves nothing and says why
#[tokio::test]
async fn a_denied_closed_or_self_addressed_request_saves_nothing_and_says_why() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let target = PeerPairingTarget {
        instance_id: host.instance_id.clone(),
        endpoint: host.lan_endpoint.clone(),
        route: PeerRouteKind::Lan,
    };

    let denied = registry_for(&host, RegOpts::default());
    assert_eq!(
        expect_outcome(
            denied
                .registry
                .pair_with_request(
                    target.clone(),
                    answer(&host, PairingRequestDecision::Deny, Arc::new(Mutex::new(Vec::new()))),
                    None,
                    PeerPairingOptions::default(),
                )
                .await
        ),
        PeerPairingFailure::Denied
    );
    assert!(denied.saved.lock().unwrap().is_empty());

    host.set_accepting(false);
    let closed = registry_for(&host, RegOpts::default());
    assert_eq!(
        expect_outcome(
            closed
                .registry
                .pair_with_request(target.clone(), |_, _| panic!("no code"), None, PeerPairingOptions::default(),)
                .await
        ),
        PeerPairingFailure::Closed
    );
    host.set_accepting(true);

    let self_reg =
        registry_for(&host, RegOpts { local_instance_id: Some(host.instance_id.clone()), ..Default::default() });
    let before = host.seen.lock().unwrap().len();
    let refused = expect_outcome(
        self_reg
            .registry
            .pair_with_request(target, |_, _| panic!("no code"), None, PeerPairingOptions::default())
            .await,
    );
    assert!(matches!(refused, PeerPairingFailure::Failed { .. }));
    assert_eq!(host.seen.lock().unwrap().len(), before);
    host.close().await;
}

/// ts: cancelling while waiting withdraws the request from the other device
#[tokio::test]
async fn cancelling_while_waiting_withdraws_the_request_from_the_other_device() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    let signal = CancellationToken::new();
    let sig_c = signal.clone();
    let res = reg
        .registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            move |_, _| {
                let s = sig_c.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    s.cancel();
                });
            },
            Some(signal),
            PeerPairingOptions::default(),
        )
        .await;
    assert_eq!(expect_outcome(res), PeerPairingFailure::Cancelled);
    eventually(|| host.requests.list().is_empty()).await;
    assert!(host.seen.lock().unwrap().iter().any(|e| e.starts_with("DELETE /api/aiden/v1/pairing/requests/")));
    assert!(reg.saved.lock().unwrap().is_empty());
    host.close().await;
}

/// ts: cancelling while the allowed pairing is being confirmed revokes its credential on the other device
#[tokio::test]
async fn cancelling_while_the_allowed_pairing_is_being_confirmed_revokes_its_credential_on_the_other_device() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let signal = CancellationToken::new();
    let granted: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let granted_c = granted.clone();
    let sig_c = signal.clone();
    let reg = registry_for(
        &host,
        RegOpts {
            on_server_read: Some(Arc::new(move |cred| {
                *granted_c.lock().unwrap() = cred;
                sig_c.cancel();
            })),
            ..Default::default()
        },
    );
    let res = reg
        .registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            Some(signal),
            PeerPairingOptions::default(),
        )
        .await;
    assert_eq!(expect_outcome(res), PeerPairingFailure::Cancelled);
    assert!(reg.saved.lock().unwrap().is_empty());
    assert!(reg.registry.list().await.unwrap().is_empty());
    let cred = granted.lock().unwrap().clone().expect("credential was granted");
    for _ in 0..100 {
        if !host_accepts(&host, &cred).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!host_accepts(&host, &cred).await);
    let active: Vec<_> =
        host.devices.list_devices().await.unwrap().into_iter().filter(|d| d.revoked_at.is_none()).collect();
    assert!(active.is_empty());
    host.close().await;
}

/// ts: a pairing this device cannot save revokes its credential on the other device
#[tokio::test]
async fn a_pairing_this_device_cannot_save_revokes_its_credential_on_the_other_device() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let granted: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let granted_c = granted.clone();
    let reg = registry_for(
        &host,
        RegOpts {
            fail_save: true,
            on_server_read: Some(Arc::new(move |cred| {
                *granted_c.lock().unwrap() = cred;
            })),
            ..Default::default()
        },
    );
    let failure = expect_outcome(
        reg.registry
            .pair_with_request(
                PeerPairingTarget {
                    instance_id: host.instance_id.clone(),
                    endpoint: host.lan_endpoint.clone(),
                    route: PeerRouteKind::Lan,
                },
                answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
                None,
                PeerPairingOptions::default(),
            )
            .await,
    );
    assert!(matches!(failure, PeerPairingFailure::Failed { .. }));
    assert!(reg.saved.lock().unwrap().is_empty());
    assert!(reg.registry.list().await.unwrap().is_empty());
    let cred = granted.lock().unwrap().clone().expect("credential was granted");
    for _ in 0..100 {
        if !host_accepts(&host, &cred).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!host_accepts(&host, &cred).await);

    let working = registry_for(&host, RegOpts::default());
    let view = working
        .registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.state, PeerConnectionState::Connected);
    let active_count =
        host.devices.list_devices().await.unwrap().into_iter().filter(|d| d.revoked_at.is_none()).count();
    assert_eq!(active_count, 1);
    working
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap();
    host.close().await;
}

/// ts: a setup code opens the sealed payload for the typed address and pairs over the pinned exchange
#[tokio::test]
async fn a_setup_code_opens_the_sealed_payload_for_the_typed_address_and_pairs_over_the_pinned_exchange() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    let code = host.open_setup_code(true);

    assert_eq!(
        expect_outcome(
            reg.registry
                .pair_with_setup_code(
                    PeerSetupCodeInput {
                        endpoint: host.lan_endpoint.clone(),
                        code: "ABCD-EFGH-JKMN-PQRS-TVWX-YZ".to_owned(),
                        instance_id: None,
                    },
                    None,
                    PeerPairingOptions::default(),
                )
                .await
        ),
        PeerPairingFailure::InvalidCode
    );
    assert!(reg.saved.lock().unwrap().is_empty());

    let view = reg
        .registry
        .pair_with_setup_code(
            PeerSetupCodeInput { endpoint: host.lan_endpoint.clone(), code: code.clone(), instance_id: None },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.id, host.instance_id);
    assert_eq!(reg.saved.lock().unwrap()[0].ca_certificate_der_base64.as_deref(), Some(host.ca_der_base64.as_str()));

    let again = registry_for(&host, RegOpts::default());
    let err = expect_outcome(
        again
            .registry
            .pair_with_setup_code(
                PeerSetupCodeInput { endpoint: host.lan_endpoint.clone(), code, instance_id: None },
                None,
                PeerPairingOptions::default(),
            )
            .await,
    );
    assert!(matches!(err, PeerPairingFailure::Failed { .. }));
    host.close().await;
}

/// ts: a setup code for a discovered device is bound to its installation, not the address it was found at
#[tokio::test]
async fn a_setup_code_for_a_discovered_device_is_bound_to_its_installation_not_the_address_it_was_found_at() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let code = host.open_setup_code(true);
    let found = host.lan_endpoint.replace("127.0.0.1", "localhost");

    let typed = registry_for(&host, RegOpts::default());
    assert_eq!(
        expect_outcome(
            typed
                .registry
                .pair_with_setup_code(
                    PeerSetupCodeInput { endpoint: found.clone(), code: code.clone(), instance_id: None },
                    None,
                    PeerPairingOptions::default(),
                )
                .await
        ),
        PeerPairingFailure::InvalidCode
    );
    let other = registry_for(&host, RegOpts::default());
    assert_eq!(
        expect_outcome(
            other
                .registry
                .pair_with_setup_code(
                    PeerSetupCodeInput {
                        endpoint: found.clone(),
                        code: code.clone(),
                        instance_id: Some("someone-else".to_owned()),
                    },
                    None,
                    PeerPairingOptions::default(),
                )
                .await
        ),
        PeerPairingFailure::InvalidCode
    );
    assert!(typed.saved.lock().unwrap().is_empty());
    assert!(other.saved.lock().unwrap().is_empty());

    let discovered = registry_for(&host, RegOpts::default());
    let view = discovered
        .registry
        .pair_with_setup_code(
            PeerSetupCodeInput { endpoint: found, code, instance_id: Some(host.instance_id.clone()) },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.id, host.instance_id);
    assert_eq!(discovered.saved.lock().unwrap()[0].endpoint, host.lan_endpoint);
    host.close().await;
}

/// ts: a renewed Tailscale key is re-pinned only after the same installation confirms it
#[tokio::test]
async fn a_renewed_tailscale_key_is_re_pinned_only_after_the_same_installation_confirms_it() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    reg.registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.tailscale_endpoint.clone(),
                route: PeerRouteKind::Tailscale,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    let original = reg.saved.lock().unwrap()[0].server_spki_sha256.clone();

    host.rotate_leaf();
    assert_ne!(host.server_spki_sha256(), original);
    let PeerRegistryResponse::Json(srv) = reg
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    assert_eq!(reg.saved.lock().unwrap()[0].server_spki_sha256, host.server_spki_sha256());
    assert_eq!(reg.repinned.load(Ordering::SeqCst), 1);

    let renewed = reg.saved.lock().unwrap()[0].server_spki_sha256.clone();
    host.impersonate();
    let err = reg
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::IdentityChanged
    ));
    assert_eq!(reg.saved.lock().unwrap()[0].server_spki_sha256, renewed);
    assert_eq!(reg.repinned.load(Ordering::SeqCst), 1);
    host.close().await;
}

/// ts: a LAN host stays strictly pinned and re-pairing replaces its key but keeps its local name
#[tokio::test]
async fn a_lan_host_stays_strictly_pinned_and_re_pairing_replaces_its_key_but_keeps_its_local_name() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let reg = registry_for(&host, RegOpts::default());
    reg.registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    reg.registry.rename(&host.instance_id, "  Studio   upstairs ").await.unwrap();
    let original = reg.saved.lock().unwrap()[0].clone();

    host.rotate_leaf();
    let err = reg
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::IdentityChanged
    ));
    assert_eq!(reg.saved.lock().unwrap()[0].server_spki_sha256, original.server_spki_sha256);
    assert_eq!(reg.repinned.load(Ordering::SeqCst), 0);

    let view = reg
        .registry
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: host.lan_endpoint.clone(),
                code: host.open_setup_code(true),
                instance_id: None,
            },
            None,
            PeerPairingOptions { replace_host_id: Some(host.instance_id.clone()) },
        )
        .await
        .unwrap();
    assert_eq!(view.name, "Studio upstairs");
    assert_eq!(reg.saved.lock().unwrap().len(), 1);
    assert_eq!(reg.saved.lock().unwrap()[0].server_spki_sha256, host.server_spki_sha256());
    assert_ne!(reg.saved.lock().unwrap()[0].credential, original.credential);
    let PeerRegistryResponse::Json(srv) = reg
        .registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    host.close().await;
}

/// ts: names are bounded by Unicode characters, as the host counts them
#[tokio::test]
async fn names_are_bounded_by_unicode_characters_as_the_host_counts_them() {
    let wide = "\u{1F5A5}".repeat(80);
    let host =
        PeerTestHost::start(PeerTestHostOptions { display_name: Some(wide.clone()), ..Default::default() }).await;
    let reg = registry_for(&host, RegOpts::default());
    let view = reg
        .registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.name, wide);
    assert_eq!(reg.saved.lock().unwrap()[0].name, wide);

    let coder = "\u{1F469}\u{200D}\u{1F4BB}";
    let renamed = reg.registry.rename(&host.instance_id, &format!("{coder} desk")).await.unwrap();
    assert_eq!(renamed.name, format!("{coder} desk"));
    let err = reg.registry.rename(&host.instance_id, &"\u{1F5A5}".repeat(81)).await.unwrap_err();
    assert!(err.to_string().contains("up to 80 characters"));
    let names: Vec<String> = reg.registry.list().await.unwrap().into_iter().map(|h| h.name).collect();
    assert_eq!(names, vec![format!("{coder} desk")]);
    host.close().await;
}

/// ts: a LAN host found at its Bonjour address stays reachable under its unresolvable .local name
#[tokio::test]
async fn a_lan_host_found_at_its_bonjour_address_stays_reachable_under_its_unresolvable_local_name() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("studio-mac.local".to_owned()),
        ..Default::default()
    })
    .await;
    assert_ne!(host.lan_endpoint, host.lan_address_endpoint);
    let saved = Arc::new(Mutex::new(Vec::new()));
    let registry = registry_without_mdns(saved.clone());

    let view = registry
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_address_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.state, PeerConnectionState::Connected);
    assert_eq!(saved.lock().unwrap()[0].endpoint, host.lan_endpoint);
    let PeerRegistryResponse::Json(srv) = registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    host.close().await;
}

/// ts: a setup code for a discovered device pairs through the address it was found at
#[tokio::test]
async fn a_setup_code_for_a_discovered_device_pairs_through_the_address_it_was_found_at() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("studio-mac.local".to_owned()),
        ..Default::default()
    })
    .await;
    let saved = Arc::new(Mutex::new(Vec::new()));
    let registry = registry_without_mdns(saved.clone());
    let view = registry
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: host.lan_address_endpoint.clone(),
                code: host.open_setup_code(true),
                instance_id: Some(host.instance_id.clone()),
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(view.id, host.instance_id);
    assert_eq!(saved.lock().unwrap()[0].endpoint, host.lan_endpoint);
    let PeerRegistryResponse::Json(srv) = registry
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    host.close().await;
}

/// ts: after a restart, a paired LAN host is reachable again once discovery reports its address with the pinned key
#[tokio::test]
async fn after_a_restart_a_paired_lan_host_is_reachable_again_once_discovery_reports_its_address_with_the_pinned_key() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("studio-mac.local".to_owned()),
        ..Default::default()
    })
    .await;
    let saved = Arc::new(Mutex::new(Vec::new()));
    registry_without_mdns(saved.clone())
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_address_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();

    let restarted = registry_without_mdns(saved.clone());
    let err = restarted
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::Unavailable
    ));

    let address = url::Url::parse(&host.lan_address_endpoint).unwrap().host_str().unwrap().to_owned();
    let wrong_pin = format!("sha256/{}=", "A".repeat(43));
    restarted.remember_lan_address(&host.instance_id, &address, Some(&wrong_pin)).await;
    restarted.remember_lan_address("someone-else", &address, Some(&host.server_spki_sha256())).await;
    let err = restarted
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::Unavailable
    ));

    let pinned = host.server_spki_sha256();
    restarted.remember_lan_address(&host.instance_id, &address, Some(&pinned)).await;
    let PeerRegistryResponse::Json(srv) = restarted
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));

    host.impersonate();
    let impersonated = registry_without_mdns(saved);
    impersonated.remember_lan_address(&host.instance_id, &address, Some(&pinned)).await;
    let err = impersonated
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PeerRegistryError::Transport(te) if te.code == PeerTransportErrorCode::IdentityChanged
    ));
    host.close().await;
}

struct FailingLocalBootstrap;

#[async_trait]
impl PeerBootstrapClient for FailingLocalBootstrap {
    async fn json(&self, _input: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
        Err(PeerTransportError::new(
            PeerTransportErrorCode::Unavailable,
            None,
            None,
            Some(aiden_peer::PeerConnectionFailure::Dns),
            None,
            None,
        ))
    }

    fn observed_spki(&self) -> Option<String> {
        None
    }
}

/// ts: after a restart, discovery recovers a LAN host's address even when Tailscale reached it first
#[tokio::test]
async fn after_a_restart_discovery_recovers_a_lan_hosts_address_even_when_tailscale_reached_it_first() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        lan_hostname: Some("studio-mac.local".to_owned()),
        ..Default::default()
    })
    .await;
    let saved = Arc::new(Mutex::new(Vec::new()));
    registry_without_mdns(saved.clone())
        .pair_with_request(
            PeerPairingTarget {
                instance_id: host.instance_id.clone(),
                endpoint: host.lan_address_endpoint.clone(),
                route: PeerRouteKind::Lan,
            },
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    let restarted = Arc::new(registry_without_mdns(saved));
    let refused = restarted
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await;
    assert!(
        matches!(&refused, Err(PeerRegistryError::Transport(te)) if te.code == PeerTransportErrorCode::Unavailable),
        "error.code === \"unavailable\""
    );

    let announce_slot: Arc<Mutex<Option<aiden_peer::discovery::BonjourServiceCallback>>> = Arc::new(Mutex::new(None));
    let announce_c = announce_slot.clone();
    let state_slot = Arc::new(Mutex::new(PeerDiscoveryState { scanning: true, devices: Vec::new(), tailscale: None }));
    let state_c = state_slot.clone();
    let reported_count = Arc::new(AtomicUsize::new(0));
    let reported_c = reported_count.clone();
    let restarted_lan = restarted.clone();
    let restarted_paired = restarted.clone();
    let ts_ep = host.tailscale_endpoint.clone();
    let ca_pem = host.ca_pem.clone();

    let ts_runner: TailscaleRunner = Arc::new(|_args: &[&str]| {
        Box::pin(async {
            Ok(aiden_json::to_string(&aiden_json::json!({
                "Peer": { "node": { "DNSName": "studio.tail0.ts.net.", "OS": "macOS", "Online": true } }
            })))
        })
    });
    let discovery = PeerDiscovery::new(PeerDiscoveryOptions {
        tailscale: Arc::new(move || {
            let r = ts_runner.clone();
            Box::pin(async move { Ok(Some(r)) })
        }),
        browse: Arc::new(move |on_service| {
            *announce_c.lock().unwrap() = Some(on_service);
            Ok(Box::new(|| {}))
        }),
        bootstrap: Arc::new(move |opts: PeerBootstrapOptions| {
            let parsed = url::Url::parse(&opts.endpoint).map_err(|e| e.to_string())?;
            let host_name = parsed.host_str().unwrap_or("");
            if host_name.ends_with(".local") {
                return Ok(Arc::new(FailingLocalBootstrap) as Arc<dyn PeerBootstrapClient>);
            }
            let endpoint = if host_name == "studio.tail0.ts.net" { ts_ep.clone() } else { opts.endpoint };
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions {
                endpoint,
                mode: opts.mode,
                ca_pem: Some(ca_pem.clone()),
            })?))
        }),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("install_self".to_owned()) })),
        paired_ids: Arc::new(move || {
            let r = restarted_paired.clone();
            Box::pin(async move { r.list().await.unwrap_or_default().into_iter().map(|e| e.id).collect() })
        }),
        publish: Arc::new(move |next| {
            *state_c.lock().unwrap() = next;
        }),
        lan_address: Some(Arc::new(move |id, addr, spki| {
            let r = restarted_lan.clone();
            let rep = reported_c.clone();
            let id_s = id.to_owned();
            let addr_s = addr.to_owned();
            let spki_s = spki.map(str::to_owned);
            tokio::spawn(async move {
                r.remember_lan_address(&id_s, &addr_s, spki_s.as_deref()).await;
                rep.fetch_add(1, Ordering::SeqCst);
            });
        })),
        tailscale_unavailable: None,
        browse_settle_ms: Some(0),
    });

    discovery.start();
    eventually(|| state_slot.lock().unwrap().devices.first().is_some_and(|d| d.route == PeerRouteKind::Tailscale))
        .await;

    let port = url::Url::parse(&host.lan_address_endpoint).unwrap().port().unwrap();
    if let Some(cb) = announce_slot.lock().unwrap().clone() {
        cb(PeerBonjourService {
            host: Some("studio-mac.local".to_owned()),
            port: Some(u32::from(port)),
            addresses: vec!["127.0.0.1".to_owned()],
            txt: [("instance".to_owned(), host.instance_id.clone())].into_iter().collect(),
        });
    }
    eventually(|| reported_count.load(Ordering::SeqCst) > 0).await;

    let PeerRegistryResponse::Json(srv) = restarted
        .request(
            &host.instance_id,
            PeerRequest { path: "/server".to_owned(), ..Default::default() },
            None,
            PeerRegistryRequestOptions::default(),
        )
        .await
        .unwrap()
    else {
        panic!("expected json");
    };
    assert_eq!(srv.get("instanceId").and_then(Value::as_str), Some(host.instance_id.as_str()));
    eventually(|| !state_slot.lock().unwrap().scanning).await;
    assert_eq!(state_slot.lock().unwrap().devices.len(), 1);
    assert_eq!(discovery.target(&host.instance_id).map(|t| t.route), Some(PeerRouteKind::Tailscale));
    discovery.stop();
    host.close().await;
}

/// ts: pairing a Mac counts once by how it was paired, and a denied request counts nothing
#[tokio::test]
async fn pairing_a_mac_counts_once_by_how_it_was_paired_and_a_denied_request_counts_nothing() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let target = PeerPairingTarget {
        instance_id: host.instance_id.clone(),
        endpoint: host.lan_endpoint.clone(),
        route: PeerRouteKind::Lan,
    };

    let denied = registry_for(&host, RegOpts::default());
    let _ = expect_outcome(
        denied
            .registry
            .pair_with_request(
                target.clone(),
                answer(&host, PairingRequestDecision::Deny, Arc::new(Mutex::new(Vec::new()))),
                None,
                PeerPairingOptions::default(),
            )
            .await,
    );
    assert!(denied.analytics.lock().unwrap().is_empty());

    let disc = registry_for(&host, RegOpts::default());
    disc.registry
        .pair_with_request(
            target,
            answer(&host, PairingRequestDecision::Allow, Arc::new(Mutex::new(Vec::new()))),
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();
    let code_reg = registry_for(&host, RegOpts::default());
    code_reg
        .registry
        .pair_with_setup_code(
            PeerSetupCodeInput {
                endpoint: host.lan_endpoint.clone(),
                code: host.open_setup_code(true),
                instance_id: None,
            },
            None,
            PeerPairingOptions::default(),
        )
        .await
        .unwrap();

    let mut events = disc.analytics.lock().unwrap().clone();
    events.extend(code_reg.analytics.lock().unwrap().clone());
    assert_eq!(
        events,
        vec![("peer_mac_paired".to_owned(), "discovery".to_owned()), ("peer_mac_paired".to_owned(), "code".to_owned()),]
    );
    host.close().await;
}
