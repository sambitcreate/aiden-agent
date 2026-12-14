//! Ports of `main/handlers/peer-host-live.ts`, `main/handlers/peer-intents.ts`,
//! `main/handlers/peer-pairing.ts`, and `main/handlers/peer-project-clone.ts`.
//!
//! Document-scoped, cancellation-safe peer handler logic shared between desktop
//! app wiring and parity tests.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Value, json};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::discovery::{PeerDiscovery, PeerPairingTarget};
use crate::intent_store::PeerIntentStore;
use crate::manager::PeerHostManager;
use crate::pairing::{PeerPairing, parse_peer_pairing};
use crate::pairing_client::PeerPairingOutcomeError;
use crate::project_clone::PeerProjectSourceService;
use crate::registry::{PeerHostRegistry, PeerPairingOptions, PeerRegistryError, PeerSetupCodeInput};
use crate::types::{
    PEER_PROJECT_CLONE_FEATURE, PeerDiscoveryState, PeerHostFeedSnapshot, PeerHostStatus, PeerHostView,
    PeerOperationError, PeerOperationOutcome, PeerPairingFailure, PeerPairingProgress, PeerPairingResult,
    PeerProjectFile, PeerProjectSource, PeerRunSubscription, host_identifier, peer_pairing_attempt_id,
};

const INACTIVE_DOC: &str = "The application document changed.";
const API_PATH: &str = "/api/aiden/v1";

/// Renderer document owner surface (`PeerHostLiveOwner` / `PeerPairingOwner`).
pub trait PeerDocumentOwner: Send + Sync {
    /// Stable identifier for one document instance (a reload or navigation produces a new owner).
    fn key(&self) -> &str;
    /// True once the document navigated away or closed.
    fn is_destroyed(&self) -> bool;
    /// Registers a one-shot invalidation callback; returns a detach handle.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send + 'static>) -> Box<dyn FnOnce() + Send + 'static>;
    /// Delivers a pairing-progress notification to this document only.
    fn send_pairing_progress(&self, _payload: PeerPairingProgress) {}
}

/// Validates a clone id (`workspaceCloneId`: `/^[A-Za-z0-9._:-]{8,64}$/`).
pub fn workspace_clone_id(raw: &str) -> Result<String, String> {
    if !(8..=64).contains(&raw.len())
        || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err("Invalid project transfer identifier.".to_owned());
    }
    Ok(raw.to_owned())
}

/// Normalizes an address typed for a setup code to `https://host[:port]/api/aiden/v1`
/// (`peerSetupAddress`).
pub fn peer_setup_address(raw: &str) -> Option<String> {
    if raw.len() > 300 {
        return None;
    }
    let typed = raw.trim();
    let rest = if typed.len() >= 8 && typed[..8].eq_ignore_ascii_case("https://") { &typed[8..] } else { typed };
    if rest.is_empty() {
        return None;
    }
    // Reject any remaining scheme (`http://`, `ftp://`, ...).
    if let Some(scheme_pos) = rest.find("://") {
        let prefix = &rest[..scheme_pos];
        if !prefix.is_empty()
            && prefix.as_bytes()[0].is_ascii_alphabetic()
            && prefix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        {
            return None;
        }
    }
    if rest.chars().any(|c| c.is_whitespace() || matches!(c, '@' | '\\' | '?' | '#')) {
        return None;
    }
    let parsed = url::Url::parse(&format!("https://{rest}")).ok()?;
    let path = parsed.path().trim_end_matches('/');
    if !path.is_empty() && path != API_PATH {
        return None;
    }
    let host_str = parsed.host_str()?;
    let valid_host = if host_str.starts_with('[') && host_str.ends_with(']') {
        let inner = &host_str[1..host_str.len() - 1];
        !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    } else {
        !host_str.is_empty()
            && host_str.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
    };
    if !valid_host {
        return None;
    }
    let host_port = match parsed.port() {
        Some(p) => format!("{host_str}:{p}"),
        None => host_str.to_owned(),
    };
    Some(format!("https://{host_port}{API_PATH}"))
}

// ---------------------------------------------------------------------------
// `main/handlers/peer-host-live.ts`
// ---------------------------------------------------------------------------

/// Supervisor-backed peer live handler dispatcher (`registerPeerHostLiveHandlers`).
pub struct PeerHostLiveHandlers {
    manager: Arc<dyn Fn() -> PeerHostManager + Send + Sync>,
    intents: Option<Arc<dyn Fn() -> Arc<PeerIntentStore> + Send + Sync>>,
    watched: Mutex<HashMap<String, Box<dyn FnOnce() + Send + 'static>>>,
}

impl PeerHostLiveHandlers {
    /// Creates a new live handler set.
    pub fn new(
        manager: Arc<dyn Fn() -> PeerHostManager + Send + Sync>,
        intents: Option<Arc<dyn Fn() -> Arc<PeerIntentStore> + Send + Sync>>,
    ) -> Self {
        Self { manager, intents, watched: Mutex::new(HashMap::new()) }
    }

    fn require_active<'a>(
        &self,
        owner: Option<&'a Arc<dyn PeerDocumentOwner>>,
    ) -> Result<&'a Arc<dyn PeerDocumentOwner>, String> {
        let Some(owner) = owner else {
            return Err("Device actions require an active application document.".to_owned());
        };
        if owner.is_destroyed() {
            return Err(INACTIVE_DOC.to_owned());
        }
        Ok(owner)
    }

    fn watch(&self, owner: &Arc<dyn PeerDocumentOwner>, manager: PeerHostManager) {
        let key = owner.key().to_owned();
        let mut watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        if watched.contains_key(&key) {
            return;
        }
        let key_c = key.clone();
        let detach = owner.on_invalidated(Box::new(move || {
            manager.release_owner(&key_c);
        }));
        watched.insert(key, detach);
    }

    /// `remote:peerHostStatuses`
    pub async fn peer_host_statuses(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
    ) -> Result<Vec<PeerHostStatus>, String> {
        self.require_active(owner)?;
        let mgr = (self.manager)();
        mgr.when_ready().await;
        Ok(mgr.statuses())
    }

    /// `remote:peerHostFeed`
    pub async fn peer_host_feed(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
    ) -> Result<Option<PeerHostFeedSnapshot>, String> {
        self.require_active(owner)?;
        let mgr = (self.manager)();
        mgr.when_ready().await;
        mgr.feed_snapshot(host_id)
    }

    /// `remote:peerCall`
    pub async fn peer_call(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
        operation: &Value,
        saved_intent: bool,
    ) -> Result<PeerOperationOutcome, String> {
        let owner = self.require_active(owner)?;
        let cancel = CancellationToken::new();
        let c_c = cancel.clone();
        let detach = owner.on_invalidated(Box::new(move || c_c.cancel()));
        let res = async {
            let mut credential_identity: Option<String> = None;
            if saved_intent {
                let admission = async {
                    let store = self
                        .intents
                        .as_ref()
                        .ok_or_else(|| "Missing saved request.".to_owned())?();
                    let hid = host_identifier(host_id)?;
                    store.admission_identity(&hid, operation).await
                }
                .await;
                match admission {
                    Ok(id) => credential_identity = Some(id),
                    Err(_) => {
                        return Ok(PeerOperationOutcome::err(PeerOperationError {
                            code: "outcome_unknown".to_owned(),
                            message: "The saved request or its pairing changed. Check delivery on that computer before dismissing it.".to_owned(),
                            status: None,
                            remote_code: None,
                            retryable: None,
                            details: None,
                            reconciled: None,
                        }));
                    }
                }
            }
            if owner.is_destroyed() {
                return Err(INACTIVE_DOC.to_owned());
            }
            let mut outcome = (self.manager)()
                .call(host_id, operation, Some(cancel), credential_identity.clone())
                .await;
            if credential_identity.is_some()
                && let PeerOperationOutcome::Err { ref mut error, .. } = outcome
                && error.remote_code.is_none()
            {
                error.code = "outcome_unknown".to_owned();
            }
            Ok(outcome)
        }
        .await;
        detach();
        res
    }

    /// `remote:peerOperation`
    pub async fn peer_operation(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
        operation: &Value,
    ) -> Result<Value, String> {
        let owner = self.require_active(owner)?;
        let cancel = CancellationToken::new();
        let c_c = cancel.clone();
        let detach = owner.on_invalidated(Box::new(move || c_c.cancel()));
        let outcome = (self.manager)().call(host_id, operation, Some(cancel), None).await;
        detach();
        if owner.is_destroyed() {
            return Err(INACTIVE_DOC.to_owned());
        }
        match outcome {
            PeerOperationOutcome::Ok { value, .. } => Ok(value),
            PeerOperationOutcome::Err { error, .. } => Err(error.message),
        }
    }

    /// `remote:peersSetEnabled`
    pub async fn peers_set_enabled(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
        enabled: &Value,
    ) -> Result<(), String> {
        self.require_active(owner)?;
        let flag = enabled.as_bool().ok_or_else(|| "Invalid connection state.".to_owned())?;
        let id = host_identifier(host_id)?;
        (self.manager)().set_enabled(&id, flag).await.map_err(|e| e.to_string())
    }

    /// `remote:peersRemove`
    pub async fn peers_remove(&self, owner: Option<&Arc<dyn PeerDocumentOwner>>, host_id: &str) -> Result<(), String> {
        self.require_active(owner)?;
        let id = host_identifier(host_id)?;
        (self.manager)().remove(&id).await.map_err(|e| e.to_string())
    }

    /// `remote:peerReconnect`
    pub async fn peer_reconnect(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
    ) -> Result<(), String> {
        self.require_active(owner)?;
        let id = host_identifier(host_id)?;
        (self.manager)().reconnect(&id, false).await
    }

    /// `remote:peerRunSubscribe`
    pub async fn peer_run_subscribe(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
        target: &Value,
        after_sequence: Option<u64>,
    ) -> Result<PeerRunSubscription, String> {
        let owner = self.require_active(owner)?;
        let mgr = (self.manager)();
        self.watch(owner, mgr.clone());
        let sub = mgr.run_subscribe(host_id, target, after_sequence, owner.key()).await?;
        if owner.is_destroyed() {
            mgr.run_unsubscribe(&sub.subscription_id, owner.key());
            return Err(INACTIVE_DOC.to_owned());
        }
        Ok(sub)
    }

    /// `remote:peerRunUnsubscribe`
    pub fn peer_run_unsubscribe(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        subscription_id: &str,
    ) -> Result<bool, String> {
        let owner = self.require_active(owner)?;
        Ok((self.manager)().run_unsubscribe(subscription_id, owner.key()))
    }
}

// ---------------------------------------------------------------------------
// `main/handlers/peer-intents.ts`
// ---------------------------------------------------------------------------

/// Saved-intent IPC handler dispatcher (`registerPeerIntentHandlers`).
pub struct PeerIntentHandlers {
    store: Arc<dyn Fn() -> Arc<PeerIntentStore> + Send + Sync>,
}

impl PeerIntentHandlers {
    /// Creates a new saved-intent handler set.
    pub fn new(store: Arc<dyn Fn() -> Arc<PeerIntentStore> + Send + Sync>) -> Self {
        Self { store }
    }

    /// `remote:peerIntentsList`
    pub async fn list(&self, active: bool, host_id: &str, chat_id: &str) -> Result<Vec<Value>, String> {
        if !active {
            return Err("Inactive document".to_owned());
        }
        let h = host_identifier(host_id)?;
        let c = host_identifier(chat_id)?;
        (self.store)().list(&h, &c).await
    }

    /// `remote:peerIntentsPut`
    pub async fn put(&self, active: bool, value: &Value) -> Result<(), String> {
        if !active {
            return Err("Inactive document".to_owned());
        }
        (self.store)().put(value).await
    }

    /// `remote:peerIntentsRemove`
    pub async fn remove(&self, active: bool, host_id: &str, chat_id: &str, key: &str) -> Result<(), String> {
        if !active {
            return Err("Inactive document".to_owned());
        }
        let h = host_identifier(host_id)?;
        let c = host_identifier(chat_id)?;
        let k = host_identifier(key)?;
        (self.store)().remove(&h, &c, &k).await
    }
}

// ---------------------------------------------------------------------------
// `main/handlers/peer-pairing.ts`
// ---------------------------------------------------------------------------

/// Discovery seam for pairing handlers (`PeerPairingDiscovery`).
#[async_trait]
pub trait PeerPairingDiscovery: Send + Sync {
    fn start(&self);
    fn stop(&self);
    fn refresh(&self);
    fn target(&self, id: &str) -> Option<PeerPairingTarget>;
    async fn state(&self) -> PeerDiscoveryState;
}

#[async_trait]
impl PeerPairingDiscovery for PeerDiscovery {
    fn start(&self) {
        PeerDiscovery::start(self);
    }
    fn stop(&self) {
        PeerDiscovery::stop(self);
    }
    fn refresh(&self) {
        PeerDiscovery::refresh(self);
    }
    fn target(&self, id: &str) -> Option<PeerPairingTarget> {
        PeerDiscovery::target(self, id)
    }
    async fn state(&self) -> PeerDiscoveryState {
        PeerDiscovery::state(self).await
    }
}

/// Registry seam for pairing handlers (`PeerPairingRegistry`).
#[async_trait]
pub trait PeerPairingRegistry: Send + Sync {
    async fn pair(
        &self,
        pairing: PeerPairing,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError>;
    async fn pair_with_request(
        &self,
        target: PeerPairingTarget,
        on_match_code: Box<dyn for<'a, 'b> Fn(&'a str, &'b str) + Send + Sync + 'static>,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError>;
    async fn pair_with_setup_code(
        &self,
        input: PeerSetupCodeInput,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError>;
    async fn rename(&self, id: &str, name: &str) -> Result<PeerHostView, PeerRegistryError>;
}

#[async_trait]
impl PeerPairingRegistry for PeerHostRegistry {
    async fn pair(
        &self,
        pairing: PeerPairing,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        PeerHostRegistry::pair(self, pairing, signal, options).await
    }
    async fn pair_with_request(
        &self,
        target: PeerPairingTarget,
        on_match_code: Box<dyn for<'a, 'b> Fn(&'a str, &'b str) + Send + Sync + 'static>,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        PeerHostRegistry::pair_with_request(self, target, move |c: &str, e: &str| on_match_code(c, e), signal, options)
            .await
            .map_err(PeerRegistryError::Pairing)
    }
    async fn pair_with_setup_code(
        &self,
        input: PeerSetupCodeInput,
        signal: Option<CancellationToken>,
        options: PeerPairingOptions,
    ) -> Result<PeerHostView, PeerRegistryError> {
        PeerHostRegistry::pair_with_setup_code(self, input, signal, options).await.map_err(PeerRegistryError::Pairing)
    }
    async fn rename(&self, id: &str, name: &str) -> Result<PeerHostView, PeerRegistryError> {
        PeerHostRegistry::rename(self, id, name).await
    }
}

struct RunningAttempt {
    owner: String,
    cancel: CancellationToken,
}

/// Callback invoked after re-pairing a host to resume supervision.
pub type ReconnectRepairedFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

type ScannerMap = Arc<Mutex<HashMap<String, Box<dyn FnOnce() + Send + 'static>>>>;
type HostViewsLoader = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Vec<PeerHostView>> + Send>> + Send + Sync>;

/// Pairing IPC handler dispatcher (`registerPeerPairingHandlers`).
pub struct PeerPairingHandlers {
    discovery: Arc<dyn Fn() -> Arc<dyn PeerPairingDiscovery> + Send + Sync>,
    registry: Arc<dyn Fn() -> Arc<dyn PeerPairingRegistry> + Send + Sync>,
    reconnect_repaired: ReconnectRepairedFn,
    scanners: ScannerMap,
    attempts: Arc<Mutex<HashMap<String, RunningAttempt>>>,
}

impl PeerPairingHandlers {
    /// Creates a new pairing handler set.
    pub fn new(
        discovery: Arc<dyn Fn() -> Arc<dyn PeerPairingDiscovery> + Send + Sync>,
        registry: Arc<dyn Fn() -> Arc<dyn PeerPairingRegistry> + Send + Sync>,
        reconnect_repaired: ReconnectRepairedFn,
    ) -> Self {
        Self {
            discovery,
            registry,
            reconnect_repaired,
            scanners: Arc::new(Mutex::new(HashMap::new())),
            attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn require_active<'a>(
        &self,
        owner: Option<&'a Arc<dyn PeerDocumentOwner>>,
    ) -> Result<&'a Arc<dyn PeerDocumentOwner>, String> {
        let Some(owner) = owner else {
            return Err("Pairing requires an active application document.".to_owned());
        };
        if owner.is_destroyed() {
            return Err(INACTIVE_DOC.to_owned());
        }
        Ok(owner)
    }

    fn release_scanner_key(
        scanners: &ScannerMap,
        discovery: &Arc<dyn Fn() -> Arc<dyn PeerPairingDiscovery> + Send + Sync>,
        key: &str,
    ) {
        let (detach, empty) = {
            let mut map = scanners.lock().unwrap_or_else(PoisonError::into_inner);
            let detach = map.remove(key);
            (detach, map.is_empty())
        };
        if let Some(d) = detach {
            d();
            if empty {
                discovery().stop();
            }
        }
    }

    /// `remote:peerDiscoveryStart`
    pub async fn discovery_start(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
    ) -> Result<PeerDiscoveryState, String> {
        let owner = self.require_active(owner)?;
        let key = owner.key().to_owned();
        let already = self.scanners.lock().unwrap_or_else(PoisonError::into_inner).contains_key(&key);
        if !already {
            let scanners = Arc::clone(&self.scanners);
            let disc = Arc::clone(&self.discovery);
            let k = key.clone();
            let detach = owner.on_invalidated(Box::new(move || {
                Self::release_scanner_key(&scanners, &disc, &k);
            }));
            self.scanners.lock().unwrap_or_else(PoisonError::into_inner).insert(key, detach);
        }
        let disc = (self.discovery)();
        disc.start();
        Ok(disc.state().await)
    }

    /// `remote:peerDiscoveryRefresh`
    pub async fn discovery_refresh(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
    ) -> Result<PeerDiscoveryState, String> {
        let owner = self.require_active(owner)?;
        if !self.scanners.lock().unwrap_or_else(PoisonError::into_inner).contains_key(owner.key()) {
            return Err("Device search is not open.".to_owned());
        }
        let disc = (self.discovery)();
        disc.refresh();
        Ok(disc.state().await)
    }

    /// `remote:peerDiscoveryStop`
    pub fn discovery_stop(&self, owner: Option<&Arc<dyn PeerDocumentOwner>>) -> Result<(), String> {
        let owner = self.require_active(owner)?;
        Self::release_scanner_key(&self.scanners, &self.discovery, owner.key());
        Ok(())
    }

    async fn run_attempt<F, Fut>(
        &self,
        owner: &Arc<dyn PeerDocumentOwner>,
        attempt_id: String,
        options: PeerPairingOptions,
        work: F,
    ) -> Result<PeerPairingResult, String>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<PeerHostView, PeerRegistryError>>,
    {
        let cancel = CancellationToken::new();
        {
            let mut map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
            if map.contains_key(&attempt_id) {
                return Err("That pairing attempt is already running.".to_owned());
            }
            map.insert(attempt_id.clone(), RunningAttempt { owner: owner.key().to_owned(), cancel: cancel.clone() });
        }
        let c_c = cancel.clone();
        let detach = owner.on_invalidated(Box::new(move || c_c.cancel()));
        let outcome = work(cancel.clone()).await;
        detach();
        self.attempts.lock().unwrap_or_else(PoisonError::into_inner).remove(&attempt_id);
        match outcome {
            Ok(host) => {
                if options.replace_host_id.is_some() {
                    let _ignored = (self.reconnect_repaired)(host.id.clone()).await;
                }
                Ok(PeerPairingResult::ok(host))
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    return Ok(PeerPairingResult::err(PeerPairingFailure::Cancelled));
                }
                let failure = match err {
                    PeerRegistryError::Pairing(PeerPairingOutcomeError { outcome, .. }) => outcome,
                    _ => PeerPairingFailure::Failed {
                        message: "The other device could not complete pairing.".to_owned(),
                    },
                };
                Ok(PeerPairingResult::err(failure))
            }
        }
    }

    /// `remote:peerPairRequest`
    pub async fn pair_request(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        raw_attempt_id: &str,
        device_id: &str,
        replace_host_id: Option<&str>,
    ) -> Result<PeerPairingResult, String> {
        let owner = self.require_active(owner)?;
        let attempt_id = peer_pairing_attempt_id(raw_attempt_id)?;
        let options = match replace_host_id {
            None => PeerPairingOptions::default(),
            Some(r) => PeerPairingOptions { replace_host_id: Some(host_identifier(r)?) },
        };
        let target_id = host_identifier(device_id)?;
        let Some(target) = (self.discovery)().target(&target_id) else {
            return Ok(PeerPairingResult::err(PeerPairingFailure::Failed {
                message: "That device is no longer listed. Search again.".to_owned(),
            }));
        };
        let owner_c = Arc::clone(owner);
        let aid_c = attempt_id.clone();
        let reg = (self.registry)();
        let opts_c = options.clone();
        self.run_attempt(owner, attempt_id, options, move |cancel| async move {
            reg.pair_with_request(
                target,
                Box::new(move |match_code, expires_at| {
                    if !owner_c.is_destroyed() {
                        owner_c.send_pairing_progress(PeerPairingProgress {
                            attempt_id: aid_c.clone(),
                            match_code: match_code.to_owned(),
                            expires_at: expires_at.to_owned(),
                        });
                    }
                }),
                Some(cancel),
                opts_c,
            )
            .await
        })
        .await
    }

    /// `remote:peerPairSetupCode`
    pub async fn pair_setup_code(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        raw_attempt_id: &str,
        raw_input: &Value,
        replace_host_id: Option<&str>,
    ) -> Result<PeerPairingResult, String> {
        let owner = self.require_active(owner)?;
        let attempt_id = peer_pairing_attempt_id(raw_attempt_id)?;
        let options = match replace_host_id {
            None => PeerPairingOptions::default(),
            Some(r) => PeerPairingOptions { replace_host_id: Some(host_identifier(r)?) },
        };
        let rec = raw_input.as_object().ok_or_else(|| "Invalid setup code request.".to_owned())?;
        let code = rec
            .get("code")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 64)
            .ok_or_else(|| "Invalid setup code.".to_owned())?
            .to_owned();
        let (endpoint, instance_id) = if let Some(dev) = rec.get("deviceId") {
            let dev_id = host_identifier(dev.as_str().unwrap_or_default())?;
            let Some(target) = (self.discovery)().target(&dev_id) else {
                return Ok(PeerPairingResult::err(PeerPairingFailure::Failed {
                    message: "That device is no longer listed. Search again.".to_owned(),
                }));
            };
            (target.endpoint, Some(target.instance_id))
        } else {
            let addr_raw = rec.get("address").and_then(Value::as_str).unwrap_or_default();
            let Some(ep) = peer_setup_address(addr_raw) else {
                return Ok(PeerPairingResult::err(PeerPairingFailure::Failed {
                    message: "Enter the address shown on the other device.".to_owned(),
                }));
            };
            (ep, None)
        };
        let reg = (self.registry)();
        let opts_c = options.clone();
        self.run_attempt(owner, attempt_id, options, move |cancel| async move {
            reg.pair_with_setup_code(PeerSetupCodeInput { endpoint, code, instance_id }, Some(cancel), opts_c).await
        })
        .await
    }

    /// `remote:peerPairLink`
    pub async fn pair_link(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        raw_attempt_id: &str,
        link: &str,
        replace_host_id: Option<&str>,
    ) -> Result<PeerPairingResult, String> {
        let owner = self.require_active(owner)?;
        let attempt_id = peer_pairing_attempt_id(raw_attempt_id)?;
        let options = match replace_host_id {
            None => PeerPairingOptions::default(),
            Some(r) => PeerPairingOptions { replace_host_id: Some(host_identifier(r)?) },
        };
        if link.len() > 8_192 {
            return Ok(PeerPairingResult::err(PeerPairingFailure::Failed {
                message: "That pairing link is not valid or has expired.".to_owned(),
            }));
        }
        let now_ms = crate::system_now_ms();
        let Ok(pairing) = parse_peer_pairing(link.trim(), now_ms) else {
            return Ok(PeerPairingResult::err(PeerPairingFailure::Failed {
                message: "That pairing link is not valid or has expired.".to_owned(),
            }));
        };
        let reg = (self.registry)();
        let opts_c = options.clone();
        self.run_attempt(owner, attempt_id, options, move |cancel| async move {
            reg.pair(pairing, Some(cancel), opts_c).await
        })
        .await
    }

    /// `remote:peerPairCancel`
    pub fn pair_cancel(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        raw_attempt_id: &str,
    ) -> Result<bool, String> {
        let owner = self.require_active(owner)?;
        let aid = peer_pairing_attempt_id(raw_attempt_id)?;
        let map = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(running) = map.get(&aid) else {
            return Ok(false);
        };
        if running.owner != owner.key() {
            return Ok(false);
        }
        running.cancel.cancel();
        Ok(true)
    }

    /// `remote:peersRename`
    pub async fn peers_rename(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        host_id: &str,
        name: &Value,
    ) -> Result<PeerHostView, String> {
        self.require_active(owner)?;
        let s = name
            .as_str()
            .filter(|s| s.len() <= 200)
            .ok_or_else(|| "Enter a name of up to 80 characters.".to_owned())?;
        let id = host_identifier(host_id)?;
        (self.registry)().rename(&id, s).await.map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------------------
// `main/handlers/peer-project-clone.ts`
// ---------------------------------------------------------------------------

/// Project source seam for clone handlers.
#[async_trait]
pub trait PeerProjectCloneSource: Send + Sync {
    async fn preview(&self, workspace_id: &str) -> Result<PeerProjectSource, String>;
    async fn read(
        &self,
        workspace_id: &str,
        selected: &[String],
    ) -> Result<(PeerProjectSource, Vec<PeerProjectFile>), String>;
}

#[async_trait]
impl PeerProjectCloneSource for PeerProjectSourceService {
    async fn preview(&self, workspace_id: &str) -> Result<PeerProjectSource, String> {
        PeerProjectSourceService::preview(self, workspace_id).await
    }
    async fn read(
        &self,
        workspace_id: &str,
        selected: &[String],
    ) -> Result<(PeerProjectSource, Vec<PeerProjectFile>), String> {
        PeerProjectSourceService::read(self, workspace_id, selected).await
    }
}

/// Manager call seam for clone handlers.
#[async_trait]
pub trait PeerCloneCaller: Send + Sync {
    async fn call(&self, host_id: &str, operation: &Value, signal: Option<CancellationToken>) -> PeerOperationOutcome;
}

#[async_trait]
impl PeerCloneCaller for PeerHostManager {
    async fn call(&self, host_id: &str, operation: &Value, signal: Option<CancellationToken>) -> PeerOperationOutcome {
        PeerHostManager::call(self, host_id, operation, signal, None).await
    }
}

/// Project-clone IPC handler dispatcher (`registerPeerProjectCloneHandlers`).
pub struct PeerProjectCloneHandlers {
    source: Arc<dyn PeerProjectCloneSource>,
    hosts: HostViewsLoader,
    caller: Arc<dyn Fn() -> Arc<dyn PeerCloneCaller> + Send + Sync>,
    pending: Arc<Mutex<HashMap<String, RunningAttempt>>>,
}

impl PeerProjectCloneHandlers {
    /// Creates a new project-clone handler set.
    pub fn new(
        source: Arc<dyn PeerProjectCloneSource>,
        hosts: HostViewsLoader,
        caller: Arc<dyn Fn() -> Arc<dyn PeerCloneCaller> + Send + Sync>,
    ) -> Self {
        Self { source, hosts, caller, pending: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn require_active<'a>(
        &self,
        owner: Option<&'a Arc<dyn PeerDocumentOwner>>,
    ) -> Result<&'a Arc<dyn PeerDocumentOwner>, String> {
        let Some(owner) = owner else {
            return Err("Project transfer requires an active application document.".to_owned());
        };
        if owner.is_destroyed() {
            return Err(INACTIVE_DOC.to_owned());
        }
        Ok(owner)
    }

    /// `workspaces:peerClonePreview`
    pub async fn preview(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        workspace_id: &str,
    ) -> Result<PeerProjectSource, String> {
        self.require_active(owner)?;
        let id = host_identifier(workspace_id)?;
        self.source.preview(&id).await
    }

    /// `workspaces:peerCloneCancel`
    pub fn cancel(&self, owner: Option<&Arc<dyn PeerDocumentOwner>>, raw_id: &str) -> Result<bool, String> {
        let owner = self.require_active(owner)?;
        let clone_id = workspace_clone_id(raw_id)?;
        let map = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(req) = map.get(&clone_id) else {
            return Ok(false);
        };
        if req.owner != owner.key() {
            return Ok(false);
        }
        req.cancel.cancel();
        Ok(true)
    }

    /// `workspaces:peerClone`
    pub async fn clone_project(
        &self,
        owner: Option<&Arc<dyn PeerDocumentOwner>>,
        raw: &Value,
    ) -> Result<PeerOperationOutcome, String> {
        let owner = self.require_active(owner)?;
        let input = raw.as_object().ok_or_else(|| "Invalid project transfer.".to_owned())?;
        if input.keys().any(|k| !matches!(k.as_str(), "cloneId" | "hostId" | "workspaceId" | "selection" | "files")) {
            return Err("Invalid project transfer.".to_owned());
        }
        let clone_id = workspace_clone_id(input.get("cloneId").and_then(Value::as_str).unwrap_or_default())?;
        let host_id = host_identifier(input.get("hostId").and_then(Value::as_str).unwrap_or_default())?;
        let workspace_id = host_identifier(input.get("workspaceId").and_then(Value::as_str).unwrap_or_default())?;
        let selection = input
            .get("selection")
            .and_then(Value::as_str)
            .filter(|s| {
                s.len() == 47
                    && s.starts_with("sel_")
                    && s[4..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or_else(|| "Choose a destination folder on the paired computer.".to_owned())?
            .to_owned();
        let files_selected: Vec<String> = match input.get("files") {
            None => Vec::new(),
            Some(Value::Array(arr)) => arr
                .iter()
                .map(|v| v.as_str().ok_or_else(|| "Invalid project transfer.".to_owned()).map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err("Invalid project transfer.".to_owned()),
        };

        let cancel = CancellationToken::new();
        {
            let mut map = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if map.contains_key(&clone_id) {
                return Err("That project transfer is already running.".to_owned());
            }
            map.insert(clone_id.clone(), RunningAttempt { owner: owner.key().to_owned(), cancel: cancel.clone() });
        }
        let c_c = cancel.clone();
        let detach = owner.on_invalidated(Box::new(move || c_c.cancel()));
        let result = async {
            let hosts = (self.hosts)().await;
            if owner.is_destroyed() || cancel.is_cancelled() {
                return Err("Project transfer stopped.".to_owned());
            }
            let host = hosts.into_iter().find(|r| r.id == host_id);
            let eligible = host.is_some_and(|h| {
                h.enabled
                    && h.features.iter().any(|f| f == PEER_PROJECT_CLONE_FEATURE)
                    && h.capabilities.iter().any(|c| c == "workspace:manage")
                    && h.capabilities.iter().any(|c| c == "workspace:browse")
            });
            if !eligible {
                return Err(
                    "Update the paired computer and allow project creation and folder browsing first.".to_owned()
                );
            }
            let (source, files) = self.source.read(&workspace_id, &files_selected).await?;
            if owner.is_destroyed() || cancel.is_cancelled() {
                return Err("Project transfer stopped.".to_owned());
            }
            let file_vals: Vec<Value> =
                files.into_iter().map(|f| json!({ "name": f.name, "content": f.content })).collect();
            let op = json!({
                "operation": "cloneWorkspace",
                "idempotencyKey": format!("project-clone-{clone_id}"),
                "body": {
                    "mode": "clone",
                    "selection": selection,
                    "url": source.url,
                    "files": file_vals,
                },
            });
            Ok((self.caller)().call(&host_id, &op, Some(cancel.clone())).await)
        }
        .await;
        detach();
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(&clone_id);
        result
    }
}
