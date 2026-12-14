//! port-of: main/services/peer-discovery.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use aiden_peer::{
    PEER_PROBE_CONCURRENCY, PEER_PROBE_TIMEOUT_MS, PEER_TAILSCALE_STATUS_MAX_BYTES, PeerBonjourBrowse,
    PeerBonjourService, PeerBootstrapClient, PeerBootstrapFactory, PeerBootstrapMode, PeerBootstrapOptions,
    PeerBootstrapRequest, PeerBootstrapTransport, PeerDiscoveredDevice, PeerDiscovery, PeerDiscoveryOptions,
    PeerDiscoveryState, PeerDiscoveryTailscaleWarning, PeerPairingTarget, PeerRouteKind, PeerTransportError,
    PeerTransportErrorCode, TailscaleRunError, TailscaleRunner, TailscaleStatusReadFailure,
    create_peer_discovery_tailscale_runner, parse_tailscale_peer_names,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tokio::sync::{Notify, oneshot};

use crate::support::{PeerTestHost, PeerTestHostOptions};

fn tailscale_status(peers: &[Value]) -> String {
    let mut map = aiden_json::Object::new();
    for (idx, p) in peers.iter().enumerate() {
        map.insert(format!("nodekey:{idx}"), p.clone());
    }
    aiden_json::to_string(&json!({
        "Self": { "DNSName": "this-mac.tail0.ts.net.", "OS": "macOS", "Online": true },
        "Peer": Value::Object(map),
    }))
}

struct Publications {
    states: Mutex<Vec<PeerDiscoveryState>>,
    notify: Notify,
}

impl Publications {
    fn new() -> Arc<Self> {
        Arc::new(Self { states: Mutex::new(Vec::new()), notify: Notify::new() })
    }

    fn publish_fn(self: &Arc<Self>) -> Arc<dyn Fn(PeerDiscoveryState) + Send + Sync> {
        let me = Arc::clone(self);
        Arc::new(move |state: PeerDiscoveryState| {
            me.states.lock().unwrap_or_else(PoisonError::into_inner).push(state);
            me.notify.notify_waiters();
        })
    }

    async fn until(&self, pred: impl Fn(&PeerDiscoveryState) -> bool) -> PeerDiscoveryState {
        loop {
            let notified = self.notify.notified();
            {
                let states = self.states.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(last) = states.last()
                    && pred(last)
                {
                    return last.clone();
                }
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), notified)
                .await
                .expect("timed out waiting for discovery state");
        }
    }

    fn all(&self) -> Vec<PeerDiscoveryState> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

fn default_options(
    bootstrap: PeerBootstrapFactory,
    publish: Arc<dyn Fn(PeerDiscoveryState) + Send + Sync>,
) -> PeerDiscoveryOptions {
    PeerDiscoveryOptions {
        tailscale: Arc::new(|| Box::pin(async { Ok(None) })),
        bootstrap,
        browse: Arc::new(|_| Ok(Box::new(|| {}))),
        local_instance_id: Arc::new(|| Box::pin(async { Ok("this-installation".to_owned()) })),
        paired_ids: Arc::new(|| Box::pin(async { Vec::new() })),
        publish,
        lan_address: None,
        browse_settle_ms: Some(0),
        tailscale_unavailable: None,
    }
}

fn settled(state: &PeerDiscoveryState) -> bool {
    !state.scanning
}

fn no_probe_bootstrap() -> PeerBootstrapFactory {
    Arc::new(|_| panic!("no probe expected"))
}

struct PendingProbe {
    #[allow(dead_code)]
    endpoint: String,
    request: PeerBootstrapRequest,
    tx: Mutex<Option<oneshot::Sender<Result<Value, PeerTransportError>>>>,
}

impl PendingProbe {
    fn answer(&self, value: Value) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ignored = tx.send(Ok(value));
        }
    }
    fn fail(&self, err: PeerTransportError) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ignored = tx.send(Err(err));
        }
    }
}

struct HeldProbes {
    pending: Mutex<Vec<Arc<PendingProbe>>>,
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    notify: Notify,
}

impl HeldProbes {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            notify: Notify::new(),
        })
    }

    fn factory(self: &Arc<Self>) -> PeerBootstrapFactory {
        let held = Arc::clone(self);
        Arc::new(move |opts: PeerBootstrapOptions| {
            Ok(Arc::new(HeldClient { endpoint: opts.endpoint, held: Arc::clone(&held) }))
        })
    }

    async fn wait_len(&self, n: usize) {
        loop {
            let notified = self.notify.notified();
            if self.pending.lock().unwrap_or_else(PoisonError::into_inner).len() >= n {
                return;
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), notified)
                .await
                .expect("timed out waiting for held probes");
        }
    }

    fn get(&self, idx: usize) -> Option<Arc<PendingProbe>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).get(idx).cloned()
    }

    fn len(&self) -> usize {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

struct HeldClient {
    endpoint: String,
    held: Arc<HeldProbes>,
}

#[async_trait]
impl PeerBootstrapClient for HeldClient {
    fn observed_spki(&self) -> Option<String> {
        None
    }
    async fn json(&self, request: PeerBootstrapRequest) -> Result<Value, PeerTransportError> {
        let cur = self.held.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.held.peak.fetch_max(cur, Ordering::SeqCst);
        let cancel = request.signal.clone();
        let (tx, rx) = oneshot::channel();
        let entry = Arc::new(PendingProbe { endpoint: self.endpoint.clone(), request, tx: Mutex::new(Some(tx)) });
        self.held.pending.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
        self.held.notify.notify_waiters();
        let res = match cancel {
            Some(token) => tokio::select! {
                _ = token.cancelled() => Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None)),
                r = rx => r.unwrap_or_else(|_| Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))),
            },
            None => rx.await.unwrap_or_else(|_| {
                Err(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
            }),
        };
        self.held.in_flight.fetch_sub(1, Ordering::SeqCst);
        res
    }
}

fn health_value(instance_id: &str, extra: Value) -> Value {
    let mut base = json!({
        "ok": true,
        "protocolVersion": 1,
        "instanceId": instance_id,
        "displayName": format!("Desktop {instance_id}"),
        "contractRevision": 20,
        "pairingRequests": false,
    });
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

/// ts: only online desktop peers from tailscale status become candidates
#[test]
fn only_online_desktop_peers_from_tailscale_status_become_candidates() {
    let names = parse_tailscale_peer_names(&tailscale_status(&[
        json!({ "DNSName": "Studio.tail0.ts.net.", "OS": "macOS", "Online": true }),
        json!({ "DNSName": "build-box.tail0.ts.net.", "OS": "linux", "Online": true }),
        json!({ "DNSName": "asleep.tail0.ts.net.", "OS": "macOS", "Online": false }),
        json!({ "DNSName": "phone.tail0.ts.net.", "OS": "iOS", "Online": true }),
        json!({ "DNSName": "gaming.tail0.ts.net.", "OS": "windows", "Online": true }),
        json!({ "DNSName": "bare-name", "OS": "linux", "Online": true }),
        json!({ "DNSName": "studio.tail0.ts.net", "OS": "macOS", "Online": true }),
        json!({ "OS": "linux", "Online": true }),
    ]));
    assert_eq!(names, vec!["studio.tail0.ts.net", "build-box.tail0.ts.net"]);
    assert_eq!(parse_tailscale_peer_names("not json"), Vec::<String>::new());
    assert_eq!(
        parse_tailscale_peer_names(&aiden_json::to_string(&json!({ "Self": { "Online": true } }))),
        Vec::<String>::new()
    );
    assert_eq!(parse_tailscale_peer_names(&aiden_json::to_string(&json!({ "Peer": [] }))), Vec::<String>::new());
    assert_eq!(parse_tailscale_peer_names(&" ".repeat(PEER_TAILSCALE_STATUS_MAX_BYTES + 1)), Vec::<String>::new(),);
}

/// ts: a busy tailnet's full status still yields its desktop candidates
#[test]
fn a_busy_tailnets_full_status_still_yields_its_desktop_candidates() {
    let mut peers: Vec<Value> = (0..1_000)
        .map(|index| {
            json!({
                "DNSName": format!("laptop-{index}.tail0.ts.net."),
                "OS": "macOS",
                "Online": false,
                "Tags": [format!("tag:{}", "x".repeat(400))],
            })
        })
        .collect();
    peers.push(json!({ "DNSName": "studio.tail0.ts.net.", "OS": "macOS", "Online": true }));
    let serialized = tailscale_status(&peers);
    assert!(serialized.len() > 256 * 1_024);
    assert_eq!(parse_tailscale_peer_names(&serialized), vec!["studio.tail0.ts.net"]);
}

/// ts: the discovery runner reads a peer inventory past the Serve status bound and stays bounded
#[tokio::test]
async fn the_discovery_runner_reads_a_peer_inventory_past_the_serve_status_bound_and_stays_bounded() {
    let runner = create_peer_discovery_tailscale_runner("python3".to_owned(), Some(10_000));
    let one_mib = format!("import sys; sys.stdout.write('x' * {})", 1_024 * 1_024);
    let out = runner(&["-c", &one_mib]).await.unwrap();
    assert_eq!(out.len(), 1_024 * 1_024);
    let over = format!("import sys; sys.stdout.write('x' * {})", PEER_TAILSCALE_STATUS_MAX_BYTES + 1);
    let err = runner(&["-c", &over]).await.unwrap_err();
    assert!(matches!(err, TailscaleRunError::MaxBuffer), "expected MaxBuffer, got {err:?}");
}

/// ts: an oversized or unreadable tailnet status is reported rather than silently empty
#[tokio::test]
async fn an_oversized_or_unreadable_tailnet_status_is_reported_rather_than_silently_empty() {
    let cases: Vec<(Option<TailscaleRunner>, Vec<&str>)> = vec![
        (Some(Arc::new(|_| Box::pin(async { Err(TailscaleRunError::MaxBuffer) }))), vec!["invalid-response"]),
        (
            Some(Arc::new(|_| Box::pin(async { Ok(" ".repeat(PEER_TAILSCALE_STATUS_MAX_BYTES + 1)) }))),
            vec!["invalid-response"],
        ),
        (Some(Arc::new(|_| Box::pin(async { Ok("not json".to_owned()) }))), vec!["invalid-response"]),
        (Some(Arc::new(|_| Box::pin(async { Err(TailscaleRunError::TimedOut) }))), vec!["timed-out"]),
        (None, vec![]),
    ];

    for (runner, expected) in cases {
        let seen = Publications::new();
        let reported: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let reported_c = Arc::clone(&reported);
        let mut opts = default_options(no_probe_bootstrap(), seen.publish_fn());
        opts.tailscale = Arc::new(move || {
            let r = runner.clone();
            Box::pin(async move { Ok(r) })
        });
        opts.tailscale_unavailable = Some(Arc::new(move |cat: TailscaleStatusReadFailure| {
            reported_c.lock().unwrap_or_else(PoisonError::into_inner).push(cat.as_str().to_owned());
        }));
        let subject = PeerDiscovery::new(opts);
        subject.start();
        let state = seen.until(settled).await;
        assert_eq!(state.scanning, false);
        assert_eq!(state.devices, Vec::<PeerDiscoveredDevice>::new());
        if let Some(reason) = expected.first() {
            assert_eq!(
                state.tailscale,
                Some(PeerDiscoveryTailscaleWarning { status: "unavailable".to_owned(), reason: (*reason).to_owned() }),
            );
        } else {
            assert_eq!(state.tailscale, None);
        }
        assert_eq!(
            *reported.lock().unwrap_or_else(PoisonError::into_inner),
            expected.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        );
        subject.stop();
    }
}

/// ts: a failed Tailscale scan publishes its reason and refresh clears it
#[tokio::test]
async fn a_failed_tailscale_scan_publishes_its_reason_and_refresh_clears_it() {
    let seen = Publications::new();
    let fail = Arc::new(AtomicBool::new(true));
    let fail_c = Arc::clone(&fail);
    let mut opts = default_options(no_probe_bootstrap(), seen.publish_fn());
    opts.tailscale = Arc::new(move || {
        let f = Arc::clone(&fail_c);
        Box::pin(async move {
            let runner: TailscaleRunner = Arc::new(move |_| {
                let is_fail = f.load(Ordering::SeqCst);
                Box::pin(async move {
                    if is_fail {
                        Err(TailscaleRunError::CommandFailed("offline".to_owned()))
                    } else {
                        Ok(tailscale_status(&[]))
                    }
                })
            });
            Ok(Some(runner))
        })
    });
    let subject = PeerDiscovery::new(opts);
    subject.start();
    let st = seen.until(settled).await;
    assert_eq!(st.tailscale.as_ref().map(|t| t.reason.as_str()), Some("command-failed"));
    fail.store(false, Ordering::SeqCst);
    subject.refresh();
    let cleared = seen.until(|s| settled(s) && s.tailscale.is_none()).await;
    assert_eq!(cleared, PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: None });
    subject.stop();
}

/// ts: failure to create the Tailscale runner is visible as a command failure
#[tokio::test]
async fn failure_to_create_the_tailscale_runner_is_visible_as_a_command_failure() {
    let seen = Publications::new();
    let mut opts = default_options(no_probe_bootstrap(), seen.publish_fn());
    opts.tailscale = Arc::new(|| Box::pin(async { Err("runner unavailable".to_owned()) }));
    let subject = PeerDiscovery::new(opts);
    subject.start();
    let st = seen.until(settled).await;
    assert_eq!(st.tailscale.as_ref().map(|t| t.reason.as_str()), Some("command-failed"));
    subject.stop();
}

/// ts: a desktop reachable over Tailscale and the LAN is listed once, by Tailscale
#[tokio::test]
async fn a_desktop_reachable_over_tailscale_and_the_lan_is_listed_once_by_tailscale() {
    let host = PeerTestHost::start(PeerTestHostOptions {
        display_name: Some("Studio\u{0007} Mac".to_owned()),
        ..Default::default()
    })
    .await;
    let probes: Arc<Mutex<Vec<PeerBootstrapOptions>>> = Arc::new(Mutex::new(Vec::new()));
    let announced: Arc<Mutex<Vec<Arc<dyn Fn(PeerBonjourService) + Send + Sync>>>> = Arc::new(Mutex::new(Vec::new()));
    let browsing = Arc::new(AtomicBool::new(false));
    let seen = Publications::new();

    let probes_c = Arc::clone(&probes);
    let ts_ep = host.tailscale_endpoint.clone();
    let lan_ep = host.lan_endpoint.clone();
    let ca_pem = host.ca_pem.clone();
    let announced_c = Arc::clone(&announced);
    let browsing_c = Arc::clone(&browsing);

    let mut opts = default_options(
        Arc::new(move |o: PeerBootstrapOptions| {
            probes_c.lock().unwrap_or_else(PoisonError::into_inner).push(o.clone());
            let endpoint =
                if o.endpoint.starts_with("https://studio.tail0.ts.net/") { ts_ep.clone() } else { lan_ep.clone() };
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions {
                endpoint,
                mode: o.mode,
                ca_pem: Some(ca_pem.clone()),
            })?))
        }),
        seen.publish_fn(),
    );
    opts.tailscale = Arc::new(|| {
        Box::pin(async {
            let runner: TailscaleRunner = Arc::new(|args| {
                assert_eq!(args, &["status", "--json"]);
                Box::pin(async {
                    Ok(tailscale_status(&[json!({ "DNSName": "studio.tail0.ts.net.", "OS": "macOS", "Online": true })]))
                })
            });
            Ok(Some(runner))
        })
    });
    opts.browse = Arc::new(move |on_service| {
        browsing_c.store(true, Ordering::SeqCst);
        announced_c.lock().unwrap_or_else(PoisonError::into_inner).push(on_service);
        let b = Arc::clone(&browsing_c);
        Ok(Box::new(move || b.store(false, Ordering::SeqCst)))
    });

    let subject = PeerDiscovery::new(opts);
    subject.start();
    assert_eq!(browsing.load(Ordering::SeqCst), true);
    let cb = announced.lock().unwrap_or_else(PoisonError::into_inner)[0].clone();
    let mut txt = HashMap::new();
    txt.insert("v".to_owned(), "1".to_owned());
    txt.insert("instance".to_owned(), host.instance_id.clone());
    cb(PeerBonjourService {
        host: Some("Studio.local.".to_owned()),
        port: Some(7319),
        addresses: vec!["fe80::1".to_owned(), "192.168.1.20".to_owned()],
        txt,
    });
    let state = seen
        .until(|next| settled(next) && next.devices.first().is_some_and(|d| d.route == PeerRouteKind::Tailscale))
        .await;
    assert_eq!(
        state.devices,
        vec![PeerDiscoveredDevice {
            id: host.instance_id.clone(),
            name: "Studio Mac".to_owned(),
            platform: Some("mac".to_owned()),
            route: PeerRouteKind::Tailscale,
            pairing_requests: true,
            paired: false,
        }]
    );
    assert_eq!(
        subject.target(&host.instance_id),
        Some(PeerPairingTarget {
            instance_id: host.instance_id.clone(),
            endpoint: "https://studio.tail0.ts.net/api/aiden/v1".to_owned(),
            route: PeerRouteKind::Tailscale,
        })
    );
    assert!(
        seen.all().iter().all(|p| !serde_json::to_string(p).unwrap().contains("https://")),
        "addresses stay in the main process"
    );
    {
        let recorded = probes.lock().unwrap_or_else(PoisonError::into_inner);
        let ts_probe = recorded.iter().find(|p| p.endpoint.contains("tail0")).unwrap();
        assert_eq!(ts_probe.mode, PeerBootstrapMode::Webpki);
        for p in recorded.iter().filter(|p| !p.endpoint.contains("tail0")) {
            assert_eq!(p.mode, PeerBootstrapMode::Unverified);
        }
    }

    subject.stop();
    assert_eq!(browsing.load(Ordering::SeqCst), false);
    let after = seen.until(|s| s.devices.is_empty()).await;
    assert_eq!(after, PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: None });
    assert_eq!(subject.target(&host.instance_id), None);
    host.close().await;
}

/// ts: this installation is never offered and saved devices are marked paired
#[tokio::test]
async fn this_installation_is_never_offered_and_saved_devices_are_marked_paired() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let port = url::Url::parse(&host.lan_endpoint).unwrap().port().unwrap() as u32;
    let lan_service = move || PeerBonjourService {
        host: Some("studio.local".to_owned()),
        port: Some(port),
        addresses: vec!["127.0.0.1".to_owned()],
        txt: HashMap::new(),
    };

    let self_seen = Publications::new();
    let self_id = host.instance_id.clone();
    let mut self_opts = default_options(
        Arc::new(|o: PeerBootstrapOptions| {
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions {
                endpoint: o.endpoint.replace("studio.local", "127.0.0.1"),
                ..o
            })?))
        }),
        self_seen.publish_fn(),
    );
    self_opts.local_instance_id = Arc::new(move || {
        let id = self_id.clone();
        Box::pin(async move { Ok(id) })
    });
    self_opts.browse = Arc::new(move |on_service| {
        on_service(lan_service());
        Ok(Box::new(|| {}))
    });
    let as_self = PeerDiscovery::new(self_opts);
    as_self.start();
    let alone = self_seen.until(settled).await;
    assert_eq!(alone.devices, Vec::<PeerDiscoveredDevice>::new());
    assert!(host.seen.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|r| r == "GET /api/aiden/v1/health"));
    as_self.stop();

    let other_seen = Publications::new();
    let paired_id = host.instance_id.clone();
    let mut peer_opts = default_options(
        Arc::new(|o: PeerBootstrapOptions| {
            Ok(Arc::new(PeerBootstrapTransport::new(PeerBootstrapOptions {
                endpoint: o.endpoint.replace("studio.local", "127.0.0.1"),
                ..o
            })?))
        }),
        other_seen.publish_fn(),
    );
    peer_opts.paired_ids = Arc::new(move || {
        let id = paired_id.clone();
        Box::pin(async move { vec![id] })
    });
    peer_opts.browse = Arc::new(move |on_service| {
        on_service(lan_service());
        Ok(Box::new(|| {}))
    });
    let as_peer = PeerDiscovery::new(peer_opts);
    as_peer.start();
    let listed = other_seen.until(|s| settled(s) && s.devices.len() == 1).await;
    assert_eq!(listed.devices[0].route, PeerRouteKind::Lan);
    assert_eq!(listed.devices[0].paired, true);
    assert_eq!(
        as_peer.target(&host.instance_id).map(|t| t.endpoint),
        Some(format!("https://studio.local:{port}/api/aiden/v1"))
    );
    as_peer.stop();
    host.close().await;
}

/// ts: health probes are bounded, time-limited and skip non-Aiden answers
#[tokio::test]
async fn health_probes_are_bounded_time_limited_and_skip_non_aiden_answers() {
    let held = HeldProbes::new();
    let seen = Publications::new();
    let peers: Vec<Value> = (0..10)
        .map(|i| {
            json!({
                "DNSName": format!("desk-{i}.tail0.ts.net."),
                "OS": if i % 2 == 1 { "linux" } else { "macOS" },
                "Online": true,
            })
        })
        .collect();
    let status_json = tailscale_status(&peers);
    let mut opts = default_options(held.factory(), seen.publish_fn());
    opts.tailscale = Arc::new(move || {
        let s = status_json.clone();
        Box::pin(async move {
            let runner: TailscaleRunner = Arc::new(move |_| {
                let s2 = s.clone();
                Box::pin(async move { Ok(s2) })
            });
            Ok(Some(runner))
        })
    });
    let subject = PeerDiscovery::new(opts);
    subject.start();
    held.wait_len(PEER_PROBE_CONCURRENCY).await;
    for i in 0..PEER_PROBE_CONCURRENCY {
        let probe = held.get(i).unwrap();
        assert_eq!(probe.request.path, "/health?detail=host");
        assert_eq!(probe.request.timeout_ms, Some(PEER_PROBE_TIMEOUT_MS));
        assert_eq!(probe.request.method.as_deref().unwrap_or("GET"), "GET");
        assert_eq!(probe.request.credential, None);
    }

    let answers: Vec<Option<Value>> = vec![
        Some(health_value("desk-a", json!({ "pairingRequests": true, "platform": "linux" }))),
        Some(json!({ "ok": true, "protocolVersion": 2, "instanceId": "desk-b" })),
        Some(json!({ "ok": true, "protocolVersion": 1 })),
        Some(json!("<html>router login</html>")),
        Some(health_value("desk-c", json!({}))),
        Some(health_value("desk-a", json!({}))),
        Some(health_value("desk-d", json!({ "contractRevision": 19, "pairingRequests": true }))),
    ];
    for idx in 0..peers.len() {
        held.wait_len(idx + 1).await;
        let probe = held.get(idx).unwrap();
        match answers.get(idx).and_then(|o| o.clone()) {
            Some(val) => probe.answer(val),
            None => {
                probe.fail(PeerTransportError::new(PeerTransportErrorCode::Unavailable, None, None, None, None, None))
            }
        }
    }
    let state = seen.until(settled).await;
    assert_eq!(held.peak(), PEER_PROBE_CONCURRENCY);
    let summary: Vec<(String, bool, Option<String>)> =
        state.devices.iter().map(|d| (d.id.clone(), d.pairing_requests, d.platform.clone())).collect();
    assert_eq!(
        summary,
        vec![
            ("desk-a".to_owned(), true, Some("linux".to_owned())),
            ("desk-c".to_owned(), false, None),
            ("desk-d".to_owned(), false, None),
        ]
    );
    subject.stop();
}

/// ts: stopping ends the scan: probes abort, the browse closes and late answers are ignored
#[tokio::test]
async fn stopping_ends_the_scan_probes_abort_the_browse_closes_and_late_answers_are_ignored() {
    let held = HeldProbes::new();
    let seen = Publications::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let browses = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let announce: Arc<Mutex<Option<Arc<dyn Fn(PeerBonjourService) + Send + Sync>>>> = Arc::new(Mutex::new(None));

    let runs_c = Arc::clone(&runs);
    let browses_c = Arc::clone(&browses);
    let closed_c = Arc::clone(&closed);
    let announce_c = Arc::clone(&announce);

    let mut opts = default_options(held.factory(), seen.publish_fn());
    opts.tailscale = Arc::new(move || {
        let r = Arc::clone(&runs_c);
        Box::pin(async move {
            let runner: TailscaleRunner = Arc::new(move |_| {
                r.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(tailscale_status(&[json!({ "DNSName": "studio.tail0.ts.net.", "OS": "macOS", "Online": true })]))
                })
            });
            Ok(Some(runner))
        })
    });
    let browse: PeerBonjourBrowse = Arc::new(move |on_service| {
        browses_c.fetch_add(1, Ordering::SeqCst);
        *announce_c.lock().unwrap_or_else(PoisonError::into_inner) = Some(on_service);
        let c = Arc::clone(&closed_c);
        Ok(Box::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }))
    });
    opts.browse = browse;

    let subject = PeerDiscovery::new(opts);
    subject.start();
    subject.start();
    held.wait_len(1).await;
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let in_flight = held.get(0).unwrap();
    subject.stop();
    assert_eq!(in_flight.request.signal.as_ref().map(|s| s.is_cancelled()), Some(true));
    assert_eq!(closed.load(Ordering::SeqCst), 1);
    let cb = announce.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap();
    let mut txt = HashMap::new();
    txt.insert("instance".to_owned(), "late".to_owned());
    cb(PeerBonjourService { host: Some("late.local".to_owned()), port: Some(7319), addresses: Vec::new(), txt });
    assert_eq!(held.len(), 1);
    let after = seen.until(settled).await;
    assert_eq!(after, PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: None });

    subject.refresh();
    assert_eq!(browses.load(Ordering::SeqCst), 2);
    held.wait_len(2).await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    held.get(1).unwrap().answer(health_value("studio", json!({})));
    let found = seen.until(|s| settled(s) && s.devices.len() == 1).await;
    assert_eq!(found.devices[0].id, "studio");
    subject.stop();
}

/// ts: without Tailscale or Bonjour the scan still finishes empty
#[tokio::test]
async fn without_tailscale_or_bonjour_the_scan_still_finishes_empty() {
    let seen = Publications::new();
    let mut opts = default_options(no_probe_bootstrap(), seen.publish_fn());
    opts.browse = Arc::new(|_| Err("multicast is unavailable".to_owned()));
    let subject = PeerDiscovery::new(opts);
    subject.start();
    let st = seen.until(settled).await;
    assert_eq!(st, PeerDiscoveryState { scanning: false, devices: Vec::new(), tailscale: None });
    subject.stop();
}

/// ts: a LAN service whose .local name fails is probed at its IPv4 address
#[tokio::test]
async fn a_lan_service_whose_local_name_fails_is_probed_at_its_ipv4_address() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let port = url::Url::parse(&host.lan_endpoint).unwrap().port().unwrap() as u32;
    let seen = Publications::new();
    let reported: Arc<Mutex<Vec<(String, String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
    let reported_c = Arc::clone(&reported);
    let mut opts = default_options(
        Arc::new(|o: PeerBootstrapOptions| Ok(Arc::new(PeerBootstrapTransport::new(o)?))),
        seen.publish_fn(),
    );
    opts.browse = Arc::new(move |on_service| {
        on_service(PeerBonjourService {
            host: Some("unresolvable.invalid".to_owned()),
            port: Some(port),
            addresses: vec!["::1".to_owned(), "127.0.0.1".to_owned()],
            txt: HashMap::new(),
        });
        Ok(Box::new(|| {}))
    });
    opts.lan_address = Some(Arc::new(move |id, addr, spki| {
        reported_c.lock().unwrap_or_else(PoisonError::into_inner).push((
            id.to_owned(),
            addr.to_owned(),
            spki.map(str::to_owned),
        ));
    }));
    let subject = PeerDiscovery::new(opts);
    subject.start();
    let st = seen.until(|s| settled(s) && s.devices.len() == 1).await;
    assert_eq!(st.devices[0].id, host.instance_id);
    assert_eq!(subject.target(&host.instance_id).map(|t| t.endpoint), Some(host.lan_endpoint.clone()));
    assert_eq!(
        *reported.lock().unwrap_or_else(PoisonError::into_inner),
        vec![(host.instance_id.clone(), "127.0.0.1".to_owned(), Some(host.server_spki_sha256()))],
    );
    subject.stop();
    host.close().await;
}
