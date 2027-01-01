//! Helper implementations and operation reconciliation extracted from [`crate::manager`] to keep
//! `manager.rs` concise and within hygiene line ceilings.

use std::sync::Arc;

use aiden_json::{Object, Value};
use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::manager::ConnectionStateLookup;
use crate::operation::{
    PEER_BOT_SESSION_MUTATIONS, PEER_CHAT_MUTATIONS, PEER_RUN_OPERATIONS, is_known_operation_set,
    peer_operation_request, peer_operation_result,
};
use crate::registry::{PeerHostRegistry, PeerRegistryError, PeerRegistryRequestOptions, PeerRegistryResponse};
use crate::route_policy::PeerRoutePolicy;
use crate::run_subscriptions::PeerRunTimers;
use crate::transport::{PeerRequest, PeerTransportErrorCode};
use crate::types::{
    PeerBlockedReason, PeerHostEventLoopStall, PeerHostView, PeerOperationError, PeerOperationOutcome, PeerRunState,
};

/// A feed or run stream that waits to be woken, at the latest when its timer fires.
pub(crate) struct StreamWaiter {
    pub timer: Option<u64>,
    pub tx: oneshot::Sender<()>,
}

impl StreamWaiter {
    /// Ends the wait: the stream goes on.
    pub fn finish(self, timers: &dyn PeerRunTimers) {
        if let Some(timer) = self.timer {
            timers.clear(timer);
        }
        self.tx.send(()).ok();
    }
}

/// Registry surface driven by [`crate::manager::PeerHostManager`] (`PeerManagerRegistry`).
#[async_trait]
pub trait PeerManagerRegistry: Send + Sync {
    /// Lists current paired host views.
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError>;
    /// Verifies and connects to one enabled host.
    async fn connect(&self, id: &str, signal: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError>;
    /// The pause a host reported during its last `connect`, handed out once.
    fn take_event_loop_stall(&self, _id: &str) -> Option<PeerHostEventLoopStall> {
        None
    }
    /// How far a host's clock is ahead of this one's, as far as it told.
    fn clock_ahead_ms(&self, _id: &str) -> i64 {
        0
    }
    /// Whether this registry supports non-disruptive `probe`.
    fn has_probe(&self) -> bool {
        false
    }
    /// Verifies a live host without replacing its feed or run streams.
    async fn probe(&self, _id: &str, _signal: Option<CancellationToken>) -> Result<(), PeerRegistryError> {
        Ok(())
    }
    /// Whether this registry supports `prefer_reachable_route`.
    fn has_prefer_reachable_route(&self) -> bool {
        false
    }
    /// Checks if a better LAN route is reachable for a host currently on Tailscale.
    async fn prefer_reachable_route(&self, _id: &str, _signal: Option<CancellationToken>) -> bool {
        false
    }
    /// [`Self::prefer_reachable_route`] with explicit `count_unreachable` (`false` for wake probes).
    async fn prefer_reachable_route_with_options(
        &self,
        id: &str,
        signal: Option<CancellationToken>,
        _count_unreachable: bool,
    ) -> bool {
        self.prefer_reachable_route(id, signal).await
    }
    /// Shared route policy owned by the registry, if available.
    fn route_policy(&self) -> Option<Arc<PeerRoutePolicy>> {
        None
    }
    /// Executes one authenticated request or SSE stream.
    async fn request(
        &self,
        id: &str,
        input: PeerRequest,
        on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError>;
    /// Enables or disables a paired host.
    async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), PeerRegistryError>;
    /// Removes a paired host.
    async fn remove(&self, id: &str) -> Result<(), PeerRegistryError>;
    /// Registers a change listener.
    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> u64;
    /// Unregisters a change listener.
    fn off_changed(&self, listener_id: u64);
    /// Attaches the supervisor's coarse connection-state override.
    fn attach_connection_state(&self, state: ConnectionStateLookup);
}

#[async_trait]
impl PeerManagerRegistry for PeerHostRegistry {
    async fn list(&self) -> Result<Vec<PeerHostView>, PeerRegistryError> {
        PeerHostRegistry::list(self).await
    }

    async fn connect(&self, id: &str, signal: Option<CancellationToken>) -> Result<PeerHostView, PeerRegistryError> {
        PeerHostRegistry::connect(self, id, signal).await
    }

    fn take_event_loop_stall(&self, id: &str) -> Option<PeerHostEventLoopStall> {
        PeerHostRegistry::take_event_loop_stall(self, id)
    }

    fn clock_ahead_ms(&self, id: &str) -> i64 {
        PeerHostRegistry::clock_ahead_ms(self, id)
    }

    fn has_probe(&self) -> bool {
        true
    }

    async fn probe(&self, id: &str, signal: Option<CancellationToken>) -> Result<(), PeerRegistryError> {
        PeerHostRegistry::probe(self, id, signal).await
    }

    fn has_prefer_reachable_route(&self) -> bool {
        true
    }

    async fn prefer_reachable_route(&self, id: &str, signal: Option<CancellationToken>) -> bool {
        PeerHostRegistry::prefer_reachable_route(self, id, signal).await
    }

    async fn prefer_reachable_route_with_options(
        &self,
        id: &str,
        signal: Option<CancellationToken>,
        count_unreachable: bool,
    ) -> bool {
        PeerHostRegistry::prefer_reachable_route_with_options(self, id, signal, count_unreachable).await
    }

    fn route_policy(&self) -> Option<Arc<PeerRoutePolicy>> {
        Some(PeerHostRegistry::route_policy(self))
    }

    async fn request(
        &self,
        id: &str,
        input: PeerRequest,
        on_frame: Option<Box<dyn for<'a> FnMut(&'a str) + Send + 'static>>,
        options: PeerRegistryRequestOptions,
    ) -> Result<PeerRegistryResponse, PeerRegistryError> {
        PeerHostRegistry::request(self, id, input, on_frame, options).await
    }

    async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), PeerRegistryError> {
        PeerHostRegistry::set_enabled(self, id, enabled).await
    }

    async fn remove(&self, id: &str) -> Result<(), PeerRegistryError> {
        PeerHostRegistry::remove(self, id).await
    }

    fn on_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> u64 {
        PeerHostRegistry::on_changed(self, listener)
    }

    fn off_changed(&self, listener_id: u64) {
        PeerHostRegistry::off_changed(self, listener_id)
    }

    fn attach_connection_state(&self, state: ConnectionStateLookup) {
        PeerHostRegistry::attach_connection_state(self, state)
    }
}

pub(crate) fn invalid_request_outcome(message: String) -> PeerOperationOutcome {
    PeerOperationOutcome::err(PeerOperationError {
        code: "invalid_request".to_owned(),
        message,
        status: None,
        remote_code: None,
        retryable: None,
        details: None,
        reconciled: None,
    })
}

pub(crate) fn default_now_ms() -> i64 {
    crate::system_now_ms()
}

pub fn default_random() -> f64 {
    let bytes = *uuid::Uuid::new_v4().as_bytes();
    let v = u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]) >> 11;
    (v as f64) / ((1u64 << 53) as f64)
}

pub(crate) fn blocked_code(reason: PeerBlockedReason) -> PeerTransportErrorCode {
    match reason {
        PeerBlockedReason::Auth => PeerTransportErrorCode::AuthenticationRequired,
        PeerBlockedReason::IdentityChanged => PeerTransportErrorCode::IdentityChanged,
        PeerBlockedReason::Protocol => PeerTransportErrorCode::UnsupportedProtocol,
    }
}

pub(crate) fn answered(err: &PeerRegistryError, status: Option<u16>) -> bool {
    let PeerRegistryError::Transport(te) = err else {
        return false;
    };
    if te.code != PeerTransportErrorCode::RequestFailed {
        return false;
    }
    match (te.status, status) {
        (Some(actual), Some(expected)) => actual == expected,
        (Some(actual), None) => (400..500).contains(&actual),
        _ => false,
    }
}

pub(crate) fn operation_error(err: &PeerRegistryError) -> PeerOperationError {
    match err {
        PeerRegistryError::Transport(te) => PeerOperationError {
            code: te.code.as_str().to_owned(),
            message: te.message.clone(),
            status: te.status,
            remote_code: te.remote.as_ref().map(|r| r.code.clone()),
            retryable: te.remote.as_ref().map(|r| r.retryable),
            details: te.remote.as_ref().and_then(|r| r.details.clone()),
            reconciled: None,
        },
        PeerRegistryError::Pairing(pe) => PeerOperationError {
            code: "failed".to_owned(),
            message: pe.to_string(),
            status: None,
            remote_code: None,
            retryable: None,
            details: None,
            reconciled: None,
        },
        PeerRegistryError::Message(msg) => PeerOperationError {
            code: "failed".to_owned(),
            message: msg.clone(),
            status: None,
            remote_code: None,
            retryable: None,
            details: None,
            reconciled: None,
        },
    }
}

pub(crate) fn unavailable_reason_for_state(state: Option<&crate::types::PeerSupervisorState>) -> Option<String> {
    match state {
        None => Some("This device is disabled or unavailable.".to_owned()),
        Some(crate::types::PeerSupervisorState::Blocked { reason }) => {
            Some(crate::transport::PeerTransportError::new(blocked_code(*reason), None, None, None, None, None).message)
        }
        Some(crate::types::PeerSupervisorState::Backoff { .. }) => Some(
            crate::transport::PeerTransportError::new(
                PeerTransportErrorCode::Unavailable,
                None,
                None,
                None,
                None,
                None,
            )
            .message,
        ),
        _ => None,
    }
}

pub(crate) fn shares(view: &PeerHostView, capability: &str, feature: &str) -> bool {
    view.capabilities.iter().any(|c| c == capability) && view.features.iter().any(|f| f == feature)
}

/// `sharesBotSessions`: the host's Bots keep durable sessions and this device may read them.
pub(crate) fn shares_bot_sessions(view: &PeerHostView) -> bool {
    shares(view, "bot:read", "bot-durable-session-v1") && view.capabilities.iter().any(|c| c == "chat:read")
}

pub(crate) fn linked_token(parent: &CancellationToken) -> (CancellationToken, Option<tokio::task::JoinHandle<()>>) {
    let child = CancellationToken::new();
    if parent.is_cancelled() {
        child.cancel();
        (child, None)
    } else {
        let p = parent.clone();
        let c = child.clone();
        let h = tokio::spawn(async move {
            p.cancelled().await;
            c.cancel();
        });
        (child, Some(h))
    }
}

pub(crate) async fn reconcile_peer_operation(
    registry: &Arc<dyn PeerManagerRegistry>,
    host_id: &str,
    operation: &Value,
    cached_run: impl FnOnce(&str) -> Option<PeerRunState>,
) -> Option<Value> {
    let obj = operation.as_object()?;
    let name = obj.get("operation").and_then(Value::as_str)?;
    let resource_id = obj.get("resourceId").and_then(Value::as_str)?;
    if is_known_operation_set(PEER_RUN_OPERATIONS, name) {
        let run = cached_run(resource_id)?;
        let mut out = Object::new();
        out.insert("run".to_owned(), aiden_json::to_value(&run).ok()?);
        return Some(Value::Object(out));
    }
    if is_known_operation_set(PEER_BOT_SESSION_MUTATIONS, name) {
        let mut read = Object::new();
        read.insert("operation".to_owned(), Value::from("botSession"));
        read.insert("resourceId".to_owned(), Value::from(resource_id));
        let read_val = Value::Object(read);
        let req = peer_operation_request(&read_val).ok()?;
        return match registry.request(host_id, req, None, PeerRegistryRequestOptions::default()).await {
            Ok(PeerRegistryResponse::Json(raw)) => {
                let parsed = peer_operation_result(&read_val, Some(raw)).ok()?.unwrap_or(Value::Null);
                let mut out = Object::new();
                out.insert("session".to_owned(), parsed);
                Some(Value::Object(out))
            }
            Err(err) if answered(&err, Some(404)) => {
                let mut out = Object::new();
                out.insert("session".to_owned(), Value::Null);
                Some(Value::Object(out))
            }
            _ => None,
        };
    }
    if !is_known_operation_set(PEER_CHAT_MUTATIONS, name) {
        return None;
    }
    let mut read = Object::new();
    read.insert("operation".to_owned(), Value::from("chat"));
    read.insert("resourceId".to_owned(), Value::from(resource_id));
    let read_val = Value::Object(read);
    let req = peer_operation_request(&read_val).ok()?;
    match registry.request(host_id, req, None, PeerRegistryRequestOptions::default()).await {
        Ok(PeerRegistryResponse::Json(raw)) => {
            let parsed = peer_operation_result(&read_val, Some(raw)).ok()?.unwrap_or(Value::Null);
            let mut out = Object::new();
            out.insert("chat".to_owned(), parsed);
            Some(Value::Object(out))
        }
        Err(err) if answered(&err, Some(404)) => {
            let mut out = Object::new();
            out.insert("chat".to_owned(), Value::Null);
            Some(Value::Object(out))
        }
        _ => None,
    }
}
