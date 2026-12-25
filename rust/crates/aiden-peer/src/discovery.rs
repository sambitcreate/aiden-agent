//! Port of `main/services/peer-discovery.ts`: bounded on-demand discovery of other Aiden desktop
//! installations over Tailscale (`tailscale status --json`) and Bonjour (`_aiden-agent._tcp`),
//! only active while the Add device sheet is open.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_json::Value;
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::bootstrap::{PeerBootstrapFactory, PeerBootstrapMode, PeerBootstrapRequest};
use crate::lan_addresses::is_ipv4;
use crate::pairing::peer_record;
use crate::routes::PeerRouteKind;
use crate::types::{PeerDiscoveredDevice, PeerDiscoveryState, PeerDiscoveryTailscaleWarning, host_identifier};

/// Health probes in flight at once across Tailscale and LAN candidates.
pub const PEER_PROBE_CONCURRENCY: usize = 4;
/// Per-candidate health probe timeout (ms).
pub const PEER_PROBE_TIMEOUT_MS: u64 = 3_000;
/// Maximum online tailnet desktops probed per scan.
pub const MAX_TAILSCALE_CANDIDATES: usize = 64;
/// Maximum Bonjour services probed per scan.
pub const MAX_LAN_CANDIDATES: usize = 64;
/// Minimum settle duration while Bonjour announcements arrive (ms).
pub const PEER_BROWSE_SETTLE_MS: u64 = 3_000;
/// Maximum `tailscale status --json` payload size (4 MiB).
pub const PEER_TAILSCALE_STATUS_MAX_BYTES: usize = 4 * 1_024 * 1_024;

const PAIRING_REQUESTS_CONTRACT_REVISION: f64 = 20.0;
const MAX_STATUS_PEERS: usize = 4_096;

/// Tailscale status read failure category (`AidenTailscaleStatusReadFailureCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailscaleStatusReadFailure {
    InvalidResponse,
    TimedOut,
    CommandFailed,
}

impl TailscaleStatusReadFailure {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidResponse => "invalid-response",
            Self::TimedOut => "timed-out",
            Self::CommandFailed => "command-failed",
        }
    }
}

/// One resolved `_aiden-agent._tcp` service (`PeerBonjourService`).
#[derive(Debug, Clone, Default)]
pub struct PeerBonjourService {
    pub host: Option<String>,
    pub port: Option<u32>,
    pub addresses: Vec<String>,
    pub txt: HashMap<String, String>,
}

/// Callback invoked for each discovered Bonjour service.
pub type BonjourServiceCallback = Arc<dyn Fn(PeerBonjourService) + Send + Sync>;
/// Stops an active Bonjour browse.
pub type StopBonjourBrowse = Box<dyn FnOnce() + Send + Sync>;
/// Starts browsing `_aiden-agent._tcp` (`PeerBonjourBrowse`).
pub type PeerBonjourBrowse = Arc<dyn Fn(BonjourServiceCallback) -> Result<StopBonjourBrowse, String> + Send + Sync>;

/// Output/error of running `tailscale status --json`.
#[derive(Debug, Clone)]
pub enum TailscaleRunError {
    TimedOut,
    MaxBuffer,
    CommandFailed(String),
}

/// Pluggable Tailscale CLI runner for discovery.
pub type TailscaleRunner =
    Arc<dyn Fn(&[&str]) -> Pin<Box<dyn Future<Output = Result<String, TailscaleRunError>> + Send>> + Send + Sync>;

/// Where a discovered device would be paired (main-process only, `PeerPairingTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPairingTarget {
    pub instance_id: String,
    pub endpoint: String,
    pub route: PeerRouteKind,
}

/// Normalizes a DNS name (lowercase, strip trailing dot, safe DNS label chars).
pub fn normalize_dns_name(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim().trim_end_matches('.').to_ascii_lowercase();
    if text.is_empty() || text.len() > 253 {
        return None;
    }
    let valid = text.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    valid.then_some(text)
}

fn parse_tailscale_peer_names_strict(serialized: &str) -> Result<Vec<String>, TailscaleStatusReadFailure> {
    if serialized.len() > PEER_TAILSCALE_STATUS_MAX_BYTES {
        return Err(TailscaleStatusReadFailure::InvalidResponse);
    }
    let root: Value = aiden_json::parse(serialized).map_err(|_| TailscaleStatusReadFailure::InvalidResponse)?;
    let obj = root.as_object().ok_or(TailscaleStatusReadFailure::InvalidResponse)?;
    let Some(peers_val) = obj.get("Peer") else {
        return Ok(Vec::new());
    };
    if peers_val.is_null() {
        return Ok(Vec::new());
    }
    let peers = peers_val.as_object().ok_or(TailscaleStatusReadFailure::InvalidResponse)?;
    let mut names: Vec<String> = Vec::new();
    for (_, val) in peers.iter().take(MAX_STATUS_PEERS) {
        let Some(peer) = val.as_object() else { continue };
        if peer.get("Online").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let os = peer.get("OS").and_then(Value::as_str).unwrap_or_default();
        if !matches!(os, "macOS" | "linux") {
            continue;
        }
        let Some(name) = normalize_dns_name(peer.get("DNSName").and_then(Value::as_str)) else {
            continue;
        };
        if !name.contains('.') || names.iter().any(|existing| existing == &name) {
            continue;
        }
        names.push(name);
        if names.len() == MAX_TAILSCALE_CANDIDATES {
            break;
        }
    }
    Ok(names)
}

/// Parses MagicDNS names of online desktop peers from `tailscale status --json`
/// (`parseTailscalePeerNames`). Returns empty on invalid input.
pub fn parse_tailscale_peer_names(serialized: &str) -> Vec<String> {
    parse_tailscale_peer_names_strict(serialized).unwrap_or_default()
}

/// Candidate LAN endpoints for one Bonjour service: `.local` name first, then one IPv4 address
/// (`lanEndpoints`).
pub fn lan_endpoints(service: &PeerBonjourService) -> Vec<String> {
    let Some(port) = service.port.filter(|p| (1..=65_535).contains(p)) else {
        return Vec::new();
    };
    let mut endpoints = Vec::new();
    if let Some(host) = normalize_dns_name(service.host.as_deref()) {
        endpoints.push(format!("https://{host}:{port}/api/aiden/v1"));
    }
    if let Some(ipv4) = service.addresses.iter().take(8).find(|addr| is_ipv4(addr)) {
        endpoints.push(format!("https://{ipv4}:{port}/api/aiden/v1"));
    }
    endpoints
}

type TailscaleLoader =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<TailscaleRunner>, String>> + Send>> + Send + Sync>;
type InstanceIdLoader = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;
type PairedIdsLoader = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Vec<String>> + Send>> + Send + Sync>;
type LanAddressHook = Arc<dyn Fn(&str, &str, Option<&str>) + Send + Sync>;

/// Configuration for [`PeerDiscovery`].
pub struct PeerDiscoveryOptions {
    pub tailscale: TailscaleLoader,
    pub bootstrap: PeerBootstrapFactory,
    pub browse: PeerBonjourBrowse,
    pub local_instance_id: InstanceIdLoader,
    pub paired_ids: PairedIdsLoader,
    pub publish: Arc<dyn Fn(PeerDiscoveryState) + Send + Sync>,
    pub lan_address: Option<LanAddressHook>,
    pub browse_settle_ms: Option<u64>,
    pub tailscale_unavailable: Option<Arc<dyn Fn(TailscaleStatusReadFailure) + Send + Sync>>,
}

#[derive(Clone)]
struct FoundDevice {
    id: String,
    name: String,
    platform: Option<String>,
    route: PeerRouteKind,
    pairing_requests: bool,
    endpoint: String,
}

type ProbeWork = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

struct DiscoverySession {
    id: u64,
    cancel: CancellationToken,
    stop_browse: Option<StopBonjourBrowse>,
    probed: HashSet<String>,
    found: IndexMap<String, FoundDevice>,
    queue: VecDeque<ProbeWork>,
    active: usize,
    lan_services: usize,
    tailscale_scanning: bool,
    tailscale_unavailable: Option<TailscaleStatusReadFailure>,
    settling: bool,
    self_id: Option<String>,
}

struct DiscoveryInner {
    next_session_id: u64,
    emitted: u64,
    session: Option<DiscoverySession>,
}

/// On-demand desktop peer discovery (`PeerDiscovery`).
#[derive(Clone)]
pub struct PeerDiscovery {
    options: Arc<PeerDiscoveryOptions>,
    inner: Arc<Mutex<DiscoveryInner>>,
}

impl PeerDiscovery {
    /// Creates a new discovery coordinator (initially stopped).
    pub fn new(options: PeerDiscoveryOptions) -> Self {
        Self {
            options: Arc::new(options),
            inner: Arc::new(Mutex::new(DiscoveryInner { next_session_id: 1, emitted: 0, session: None })),
        }
    }

    /// True while a scan session is active.
    pub fn running(&self) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).session.is_some()
    }

    /// Starts a scan if one is not already running.
    pub fn start(&self) {
        if self.running() {
            return;
        }
        self.scan();
    }

    /// Stops any active scan and starts a fresh one.
    pub fn refresh(&self) {
        self.stop_inner(false);
        self.scan();
    }

    /// Stops any active scan and publishes idle state.
    pub fn stop(&self) {
        self.stop_inner(true);
    }

    fn stop_inner(&self, publish: bool) {
        let stopped = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.session.take()
        };
        if let Some(mut session) = stopped {
            session.cancel.cancel();
            session.queue.clear();
            if let Some(stop_fn) = session.stop_browse.take() {
                stop_fn();
            }
            if publish {
                self.emit();
            }
        }
    }

    /// Looks up the pairing target for a discovered device id (main-process only).
    pub fn target(&self, id: &str) -> Option<PeerPairingTarget> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let found = inner.session.as_ref()?.found.get(id)?;
        Some(PeerPairingTarget { instance_id: found.id.clone(), endpoint: found.endpoint.clone(), route: found.route })
    }

    /// Computes the current [`PeerDiscoveryState`].
    pub async fn state(&self) -> PeerDiscoveryState {
        let snapshot = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_ref() else {
                return PeerDiscoveryState::default();
            };
            let scanning =
                session.tailscale_scanning || session.settling || session.active > 0 || !session.queue.is_empty();
            let found: Vec<FoundDevice> = session.found.values().cloned().collect();
            let ts = session.tailscale_unavailable;
            (scanning, found, ts)
        };
        let paired_list = (self.options.paired_ids)().await;
        let paired: HashSet<String> = paired_list.into_iter().collect();
        let mut devices: Vec<PeerDiscoveredDevice> = snapshot
            .1
            .into_iter()
            .map(|d| PeerDiscoveredDevice {
                paired: paired.contains(&d.id),
                id: d.id,
                name: d.name,
                platform: d.platform,
                route: d.route,
                pairing_requests: d.pairing_requests,
            })
            .collect();
        devices.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        PeerDiscoveryState {
            scanning: snapshot.0,
            devices,
            tailscale: snapshot.2.map(|reason| PeerDiscoveryTailscaleWarning {
                status: "unavailable".to_owned(),
                reason: reason.as_str().to_owned(),
            }),
        }
    }

    /// Publishes the latest state (older async reads never overwrite newer ones).
    pub fn emit(&self) {
        let seq = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.emitted += 1;
            inner.emitted
        };
        let this = self.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let state = this.state().await;
                let current = this.inner.lock().unwrap_or_else(PoisonError::into_inner).emitted;
                if current == seq {
                    (this.options.publish)(state);
                }
            });
        }
    }

    fn scan(&self) {
        let cancel = CancellationToken::new();
        let session_id = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let id = inner.next_session_id;
            inner.next_session_id += 1;
            inner.session = Some(DiscoverySession {
                id,
                cancel: cancel.clone(),
                stop_browse: None,
                probed: HashSet::new(),
                found: IndexMap::new(),
                queue: VecDeque::new(),
                active: 0,
                lan_services: 0,
                tailscale_scanning: true,
                tailscale_unavailable: None,
                settling: false,
                self_id: None,
            });
            id
        };

        // Start Bonjour browse if available.
        let this_browse = self.clone();
        let browse_res = (self.options.browse)(Arc::new(move |service| {
            this_browse.on_lan_service(session_id, service);
        }));
        if let Ok(stop_fn) = browse_res {
            let settle_ms = self.options.browse_settle_ms.unwrap_or(PEER_BROWSE_SETTLE_MS);
            {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                    session.stop_browse = Some(stop_fn);
                    session.settling = true;
                } else {
                    drop(inner);
                    stop_fn();
                    return;
                }
            }
            let this_settle = self.clone();
            let cancel_settle = cancel.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    tokio::select! {
                        () = cancel_settle.cancelled() => return,
                        () = tokio::time::sleep(Duration::from_millis(settle_ms)) => {}
                    }
                    let changed = {
                        let mut inner = this_settle.inner.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                            session.settling = false;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        this_settle.emit();
                    }
                });
            }
        }

        // Kick off Tailscale scan + local instance id read.
        let this_ts = self.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if let Ok(local_id) = (this_ts.options.local_instance_id)().await {
                    let mut inner = this_ts.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                        session.self_id = Some(local_id);
                    }
                }
                this_ts.scan_tailscale(session_id).await;
                let changed = {
                    let mut inner = this_ts.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                        session.tailscale_scanning = false;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    this_ts.emit();
                }
            });
        }

        self.emit();
    }

    async fn scan_tailscale(&self, session_id: u64) {
        let runner = match (self.options.tailscale)().await {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(_) => {
                self.record_tailscale_failure(session_id, TailscaleStatusReadFailure::CommandFailed);
                return;
            }
        };
        if !self.is_current(session_id) {
            return;
        }
        let serialized = match runner(&["status", "--json"]).await {
            Ok(out) => out,
            Err(TailscaleRunError::TimedOut) => {
                self.record_tailscale_failure(session_id, TailscaleStatusReadFailure::TimedOut);
                return;
            }
            Err(TailscaleRunError::MaxBuffer) => {
                self.record_tailscale_failure(session_id, TailscaleStatusReadFailure::InvalidResponse);
                return;
            }
            Err(TailscaleRunError::CommandFailed(_)) => {
                self.record_tailscale_failure(session_id, TailscaleStatusReadFailure::CommandFailed);
                return;
            }
        };
        if !self.is_current(session_id) {
            return;
        }
        let names = match parse_tailscale_peer_names_strict(&serialized) {
            Ok(n) => n,
            Err(reason) => {
                self.record_tailscale_failure(session_id, reason);
                return;
            }
        };
        for name in names {
            self.enqueue(session_id, format!("https://{name}/api/aiden/v1"), PeerRouteKind::Tailscale);
        }
    }

    fn record_tailscale_failure(&self, session_id: u64, reason: TailscaleStatusReadFailure) {
        let ok = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                session.tailscale_unavailable = Some(reason);
                true
            } else {
                false
            }
        };
        if ok && let Some(cb) = &self.options.tailscale_unavailable {
            let _ignored = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(reason)));
        }
    }

    fn is_current(&self, session_id: u64) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).session.as_ref().is_some_and(|s| s.id == session_id)
    }

    fn on_lan_service(&self, session_id: u64, service: PeerBonjourService) {
        let instance = service.txt.get("instance").and_then(|v| host_identifier(v).ok());
        let endpoints: Vec<String> = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) else {
                return;
            };
            if session.lan_services >= MAX_LAN_CANDIDATES {
                return;
            }
            session.lan_services += 1;
            let eps: Vec<String> =
                lan_endpoints(&service).into_iter().filter(|ep| !session.probed.contains(ep)).collect();
            for ep in &eps {
                session.probed.insert(ep.clone());
            }
            eps
        };
        if endpoints.is_empty() {
            return;
        }
        let this = self.clone();
        self.schedule(
            session_id,
            Box::new(move || {
                Box::pin(async move {
                    if let Some(inst) = &instance {
                        let ts_found = {
                            let inner = this.inner.lock().unwrap_or_else(PoisonError::into_inner);
                            inner
                                .session
                                .as_ref()
                                .filter(|s| s.id == session_id)
                                .and_then(|s| s.found.get(inst))
                                .is_some_and(|d| d.route == PeerRouteKind::Tailscale)
                        };
                        if ts_found {
                            let paired = (this.options.paired_ids)().await;
                            if !paired.iter().any(|p| p == inst) {
                                return;
                            }
                        }
                    }
                    for endpoint in endpoints {
                        if this.probe(session_id, &endpoint, PeerRouteKind::Lan).await {
                            return;
                        }
                    }
                })
            }),
        );
    }

    fn enqueue(&self, session_id: u64, endpoint: String, route: PeerRouteKind) {
        let should_queue = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) else {
                return;
            };
            session.probed.insert(endpoint.clone())
        };
        if !should_queue {
            return;
        }
        let this = self.clone();
        self.schedule(
            session_id,
            Box::new(move || {
                Box::pin(async move {
                    let _ignored = this.probe(session_id, &endpoint, route).await;
                })
            }),
        );
    }

    fn schedule(&self, session_id: u64, work: ProbeWork) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) else {
                return;
            };
            session.queue.push_back(work);
        }
        self.drain(session_id);
        self.emit();
    }

    fn drain(&self, session_id: u64) {
        let mut to_spawn: Vec<ProbeWork> = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) else {
                return;
            };
            while session.active < PEER_PROBE_CONCURRENCY {
                let Some(work) = session.queue.pop_front() else {
                    break;
                };
                session.active += 1;
                to_spawn.push(work);
            }
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            for work in to_spawn {
                let this = self.clone();
                rt.spawn(async move {
                    work().await;
                    let still_current = {
                        let mut inner = this.inner.lock().unwrap_or_else(PoisonError::into_inner);
                        if let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) {
                            session.active = session.active.saturating_sub(1);
                            true
                        } else {
                            false
                        }
                    };
                    if still_current {
                        this.drain(session_id);
                        this.emit();
                    }
                });
            }
        }
    }

    async fn probe(&self, session_id: u64, endpoint: &str, route: PeerRouteKind) -> bool {
        let cancel = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_ref().filter(|s| s.id == session_id) else {
                return false;
            };
            session.cancel.clone()
        };
        let mode = match route {
            PeerRouteKind::Tailscale => PeerBootstrapMode::Webpki,
            PeerRouteKind::Lan => PeerBootstrapMode::Unverified,
        };
        let Ok(client) = (self.options.bootstrap)(crate::bootstrap::PeerBootstrapOptions {
            endpoint: endpoint.to_owned(),
            mode,
            ca_pem: None,
        }) else {
            return false;
        };
        let Ok(resp) = client
            .json(PeerBootstrapRequest {
                method: Some("GET".to_owned()),
                path: "/health?detail=host".to_owned(),
                timeout_ms: Some(PEER_PROBE_TIMEOUT_MS),
                signal: Some(cancel),
                ..PeerBootstrapRequest::default()
            })
            .await
        else {
            return false;
        };
        let Ok(health) = peer_record(&resp) else {
            return false;
        };
        if health.get("ok").and_then(Value::as_bool) != Some(true)
            || health.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
        {
            return false;
        }
        let Ok(id) = host_identifier(health.get("instanceId").and_then(Value::as_str).unwrap_or_default()) else {
            return false;
        };
        let local_id = {
            let cached = self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .session
                .as_ref()
                .filter(|s| s.id == session_id)
                .and_then(|s| s.self_id.clone());
            match cached {
                Some(v) => v,
                None => (self.options.local_instance_id)().await.unwrap_or_default(),
            }
        };
        if !self.is_current(session_id) || id == local_id {
            return true;
        }
        let spki = client.observed_spki();
        if route == PeerRouteKind::Lan
            && let Ok(parsed) = url::Url::parse(endpoint)
            && let Some(host) = parsed.host_str()
            && is_ipv4(host)
            && let Some(cb) = &self.options.lan_address
        {
            cb(&id, host, spki.as_deref());
        }
        let sanitized_name = health
            .get("displayName")
            .and_then(Value::as_str)
            .map(sanitize_discovered_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Aiden computer".to_owned());
        let platform =
            health.get("platform").and_then(Value::as_str).filter(|p| matches!(*p, "mac" | "linux")).map(str::to_owned);
        let pairing_requests = health.get("pairingRequests").and_then(Value::as_bool) == Some(true)
            && health
                .get("contractRevision")
                .and_then(Value::as_f64)
                .is_some_and(|rev| rev >= PAIRING_REQUESTS_CONTRACT_REVISION);

        let updated = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(session) = inner.session.as_mut().filter(|s| s.id == session_id) else {
                return false;
            };
            if let Some(existing) = session.found.get(&id)
                && (existing.route == PeerRouteKind::Tailscale || route == PeerRouteKind::Lan)
            {
                return true;
            }
            session.found.insert(
                id.clone(),
                FoundDevice {
                    id,
                    name: sanitized_name,
                    platform,
                    route,
                    pairing_requests,
                    endpoint: endpoint.to_owned(),
                },
            );
            true
        };
        if updated {
            self.emit();
        }
        true
    }
}

fn sanitize_discovered_name(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        let forbidden = ch.is_control()
            || matches!(
                ch,
                '\u{00ad}'
                    | '\u{061c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
            );
        if forbidden {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out.chars().take(80).collect()
}

/// Builds a bounded subprocess runner for `tailscale status --json`
/// (`createPeerDiscoveryTailscaleRunner`), capped at [`PEER_TAILSCALE_STATUS_MAX_BYTES`].
pub fn create_peer_discovery_tailscale_runner(binary: String, timeout_ms: Option<u64>) -> TailscaleRunner {
    let limit = PEER_TAILSCALE_STATUS_MAX_BYTES;
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(5_000));
    Arc::new(move |args: &[&str]| {
        let bin = binary.clone();
        let owned_args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        Box::pin(async move {
            use tokio::io::AsyncReadExt as _;
            let mut command = tokio::process::Command::new(&bin);
            command
                .args(&owned_args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true);
            let mut child = aiden_core::spawn_lock::with_spawn_lock(|| command.spawn())
                .map_err(|e| TailscaleRunError::CommandFailed(e.to_string()))?;
            let mut stdout =
                child.stdout.take().ok_or_else(|| TailscaleRunError::CommandFailed("missing stdout".to_owned()))?;
            let read_fut = async {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 16_384];
                loop {
                    let n =
                        stdout.read(&mut chunk).await.map_err(|e| TailscaleRunError::CommandFailed(e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    if buf.len().saturating_add(n) > limit {
                        let _ignored = child.kill().await;
                        return Err(TailscaleRunError::MaxBuffer);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let status = child.wait().await.map_err(|e| TailscaleRunError::CommandFailed(e.to_string()))?;
                if !status.success() {
                    return Err(TailscaleRunError::CommandFailed(format!("exit status {status}")));
                }
                String::from_utf8(buf).map_err(|_| TailscaleRunError::CommandFailed("invalid utf-8".to_owned()))
            };
            tokio::time::timeout(timeout, read_fut).await.map_err(|_| TailscaleRunError::TimedOut)?
        })
    })
}
