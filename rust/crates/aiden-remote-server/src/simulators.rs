//! Serving side of simulator sharing (`/simulators*` and `/simulators/hub/*`) for paired Macs
//! (`simulators:control`) and phones (`simulators:mobile`).
//! Port of `main/services/aiden-remote-simulators.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future as _;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::body::{Body, Bytes, Frame};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

use aiden_devices::device_hub_proxy::{DeviceHubRoute, decide_device_hub_route};
use aiden_devices::device_runtime::device_service_view;
use aiden_devices::shared::{
    DEVICE_ID_PATTERN, DeviceActionInput, DeviceHostStatus, DeviceKind, DevicePlatform, DeviceSettings,
    LOCAL_DEVICE_HOST_ID, parse_device_action_input,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const AIDEN_REMOTE_SIMULATOR_HUB_PREFIX: &str = "/simulators/hub";
pub const MAX_RELAYS_PER_DEVICE: usize = 8;
pub const MOBILE_INPUT_POLICY_CLOSE_CODE: u16 = 1008;
pub const MOBILE_SIMULATOR_REFUSAL: &str =
    "Phones can watch, tap, and shut down shared simulators, but not change their settings.";

/// Accepted binary input tags from phones (`MOBILE_SIMULATOR_INPUT_TAGS`): touch (0x03),
/// button (0x04), orientation (0x07), keyboard mode (0x0d).
pub const MOBILE_SIMULATOR_INPUT_TAGS: &[u8] = &[0x03, 0x04, 0x07, 0x0d];

/// JavaScript's `Number.MAX_SAFE_INTEGER`, the largest 64-bit frame length the TS filter accepts.
const MAX_SAFE_FRAME_LENGTH: u64 = (1 << 53) - 1;

fn is_mobile_hub_http_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/vendor/serve-sim/helper/") else {
        return false;
    };
    let Some((device, leaf)) = rest.split_once('/') else {
        return false;
    };
    !device.is_empty()
        && device.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && matches!(leaf, "stream.mjpeg" | "config" | "health")
}

fn is_mobile_hub_ws_path(path: &str) -> bool {
    path == "/vendor/serve-sim/helper/ws"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AidenRemoteSimulatorAudience {
    Desktop,
    Mobile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteSimulator {
    pub id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub version: String,
    pub booted: bool,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenRemoteSimulatorListing {
    pub sharing: bool,
    pub status: DeviceHostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub devices: Vec<AidenRemoteSimulator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_device_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulatorRouteError {
    pub status: u16,
    pub message: String,
}

impl SimulatorRouteError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }
}

/// Checks a phone's WebSocket input frames (phone -> hub) frame by frame.
/// Only masked binary `[tag][JSON]` frames whose tag is in `MOBILE_SIMULATOR_INPUT_TAGS`,
/// plus ping/pong/close and valid continuations, are accepted. Any other frame triggers a violation.
#[derive(Debug, Default)]
pub struct MobileSimulatorInputFilter {
    pending: Vec<u8>,
    passing: usize,
    in_message: bool,
    violated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MobileFilterResult {
    pub forwarded: Vec<u8>,
    pub violated: bool,
}

enum FrameVerdict {
    More,
    Deny,
    Accept(usize),
}

impl MobileSimulatorInputFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_violated(&self) -> bool {
        self.violated
    }

    pub fn push(&mut self, chunk: &[u8]) -> MobileFilterResult {
        if self.violated {
            return MobileFilterResult { forwarded: Vec::new(), violated: true };
        }
        let mut accepted = Vec::new();
        // A frame whose verdict needed more bytes is only ever held while nothing is passing, so
        // the held bytes and the new chunk read as one buffer. Walk it with an index (never one
        // call per frame) so a chunk of many tiny frames cannot grow the stack.
        let input: std::borrow::Cow<'_, [u8]> = if self.pending.is_empty() {
            std::borrow::Cow::Borrowed(chunk)
        } else {
            let mut combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(chunk);
            std::borrow::Cow::Owned(combined)
        };
        let mut pos = 0usize;
        while pos < input.len() {
            if self.passing > 0 {
                let take = self.passing.min(input.len() - pos);
                accepted.extend_from_slice(&input[pos..pos + take]);
                self.passing -= take;
                pos += take;
                continue;
            }
            let frame = &input[pos..];
            match self.verdict(frame) {
                FrameVerdict::More => {
                    self.pending = frame.to_vec();
                    break;
                }
                FrameVerdict::Deny => {
                    self.violated = true;
                    return MobileFilterResult { forwarded: accepted, violated: true };
                }
                FrameVerdict::Accept(frame_len) => {
                    let take = frame_len.min(frame.len());
                    accepted.extend_from_slice(&frame[..take]);
                    self.passing = frame_len - take;
                    pos += take;
                }
            }
        }
        MobileFilterResult { forwarded: accepted, violated: false }
    }

    fn verdict(&mut self, frame: &[u8]) -> FrameVerdict {
        if frame.len() < 2 {
            return FrameVerdict::More;
        }
        let first = frame[0];
        let second = frame[1];
        let fin = (first & 0x80) != 0;
        let opcode = first & 0x0f;
        // RSV bits must be 0; client frames must be masked.
        if (first & 0x70) != 0 || (second & 0x80) == 0 {
            return FrameVerdict::Deny;
        }
        let mut payload_len = (second & 0x7f) as usize;
        let mut offset = 2usize;
        if payload_len == 126 {
            if frame.len() < 4 {
                return FrameVerdict::More;
            }
            payload_len = u16::from_be_bytes([frame[2], frame[3]]) as usize;
            offset = 4;
        } else if payload_len == 127 {
            if frame.len() < 10 {
                return FrameVerdict::More;
            }
            let long =
                u64::from_be_bytes([frame[2], frame[3], frame[4], frame[5], frame[6], frame[7], frame[8], frame[9]]);
            // TS refuses a length past `Number.MAX_SAFE_INTEGER` (2^53 - 1).
            if long > MAX_SAFE_FRAME_LENGTH {
                return FrameVerdict::Deny;
            }
            let Ok(len) = usize::try_from(long) else {
                return FrameVerdict::Deny;
            };
            payload_len = len;
            offset = 10;
        }
        let header_len = offset + 4;
        if frame.len() < header_len {
            return FrameVerdict::More;
        }
        let frame_len = header_len.saturating_add(payload_len);
        if opcode >= 0x8 {
            return if opcode <= 0xa && fin && payload_len <= 125 {
                FrameVerdict::Accept(frame_len)
            } else {
                FrameVerdict::Deny
            };
        }
        if opcode == 0x0 {
            if !self.in_message {
                return FrameVerdict::Deny;
            }
            self.in_message = !fin;
            return FrameVerdict::Accept(frame_len);
        }
        if opcode != 0x2 || self.in_message || payload_len == 0 {
            return FrameVerdict::Deny;
        }
        if frame.len() < header_len + 1 {
            return FrameVerdict::More;
        }
        let tag = frame[header_len] ^ frame[offset];
        if !MOBILE_SIMULATOR_INPUT_TAGS.contains(&tag) {
            return FrameVerdict::Deny;
        }
        self.in_message = !fin;
        FrameVerdict::Accept(frame_len)
    }
}

pub trait AidenRemoteSimulatorHost {
    fn sharing(&self, audience: AidenRemoteSimulatorAudience) -> bool;
    fn list(
        &mut self,
        audience: AidenRemoteSimulatorAudience,
        chat_id: Option<&str>,
    ) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError>;
    fn open(
        &mut self,
        audience: AidenRemoteSimulatorAudience,
        device_id: &str,
    ) -> Result<AidenRemoteSimulator, SimulatorRouteError>;
    fn shutdown(&mut self, audience: AidenRemoteSimulatorAudience, device_id: &str) -> Result<(), SimulatorRouteError>;
    fn settings(&mut self, device_id: &str) -> Result<DeviceSettings, SimulatorRouteError>;
    fn action(&mut self, input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError>;
    fn listed_device_ids(&self, audience: AidenRemoteSimulatorAudience) -> HashSet<String>;
}

/// Active relay table enforcing `MAX_RELAYS_PER_DEVICE` and per-audience/per-device closure.
#[derive(Debug, Default)]
pub struct SimulatorRelayTracker {
    relays: HashMap<u64, (String, AidenRemoteSimulatorAudience)>,
    next_id: u64,
}

impl SimulatorRelayTracker {
    pub fn open_relay(
        &mut self,
        client_id: &str,
        audience: AidenRemoteSimulatorAudience,
    ) -> Result<u64, SimulatorRouteError> {
        let count = self.relays.values().filter(|(c, _)| c == client_id).count();
        if count >= MAX_RELAYS_PER_DEVICE {
            return Err(SimulatorRouteError::new(429, "Too many simulator streams are open."));
        }
        self.next_id += 1;
        self.relays.insert(self.next_id, (client_id.to_string(), audience));
        Ok(self.next_id)
    }

    pub fn close_relay(&mut self, id: u64) {
        self.relays.remove(&id);
    }

    pub fn close_for_client(&mut self, client_id: &str) -> usize {
        let before = self.relays.len();
        self.relays.retain(|_, (c, _)| c != client_id);
        before - self.relays.len()
    }

    pub fn close_for_audience(&mut self, audience: AidenRemoteSimulatorAudience) -> usize {
        let before = self.relays.len();
        self.relays.retain(|_, (_, a)| *a != audience);
        before - self.relays.len()
    }

    pub fn active_count(&self, client_id: &str) -> usize {
        self.relays.values().filter(|(c, _)| c == client_id).count()
    }

    /// Removes and returns one client's relay ids.
    pub fn take_for_client(&mut self, client_id: &str) -> Vec<u64> {
        let ids: Vec<u64> =
            self.relays.iter().filter(|(_, (client, _))| client == client_id).map(|(id, _)| *id).collect();
        for id in &ids {
            self.relays.remove(id);
        }
        ids
    }

    /// Removes and returns one audience's relay ids.
    pub fn take_for_audience(&mut self, audience: AidenRemoteSimulatorAudience) -> Vec<u64> {
        let ids: Vec<u64> =
            self.relays.iter().filter(|(_, (_, owner))| *owner == audience).map(|(id, _)| *id).collect();
        for id in &ids {
            self.relays.remove(id);
        }
        ids
    }

    /// Removes and returns every relay id.
    pub fn take_all(&mut self) -> Vec<u64> {
        let ids: Vec<u64> = self.relays.keys().copied().collect();
        self.relays.clear();
        ids
    }
}

/// A live relay permit: dropping it frees the device's slot and ends the relay.
#[derive(Debug)]
pub struct RelayPermit {
    registry: Arc<SimulatorRelayRegistry>,
    id: u64,
}

impl RelayPermit {
    /// The tracker's relay id.
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for RelayPermit {
    fn drop(&mut self) {
        self.registry.close_relay(self.id);
    }
}

/// Shared state for the router's live simulator relays: the per-device limit and cancellation.
#[derive(Debug, Default)]
pub struct SimulatorRelayRegistry {
    live: Mutex<LiveRelays>,
}

#[derive(Debug, Default)]
struct LiveRelays {
    tracker: SimulatorRelayTracker,
    tokens: HashMap<u64, CancellationToken>,
}

impl SimulatorRelayRegistry {
    fn live(&self) -> std::sync::MutexGuard<'_, LiveRelays> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a relay for `client_id`, enforcing `MAX_RELAYS_PER_DEVICE`.
    pub fn open(
        self: &Arc<Self>,
        client_id: &str,
        audience: AidenRemoteSimulatorAudience,
    ) -> Result<(RelayPermit, CancellationToken), SimulatorRouteError> {
        let mut live = self.live();
        let id = live.tracker.open_relay(client_id, audience)?;
        let token = CancellationToken::new();
        live.tokens.insert(id, token.clone());
        Ok((RelayPermit { registry: Arc::clone(self), id }, token))
    }

    /// Closes one relay by id.
    pub fn close_relay(&self, id: u64) {
        self.close(|tracker| {
            tracker.close_relay(id);
            vec![id]
        });
    }

    /// Cancels the relays `take` removed from the tracker.
    fn close(&self, take: impl FnOnce(&mut SimulatorRelayTracker) -> Vec<u64>) -> usize {
        let (count, tokens) = {
            let mut live = self.live();
            let ids = take(&mut live.tracker);
            (ids.len(), ids.iter().filter_map(|id| live.tokens.remove(id)).collect::<Vec<_>>())
        };
        // Outside the lock: cancelling wakes tasks that may release their own permit.
        for token in tokens {
            token.cancel();
        }
        count
    }

    /// Closes every relay a revoked device holds.
    pub fn close_for_client(&self, client_id: &str) -> usize {
        self.close(|tracker| tracker.take_for_client(client_id))
    }

    /// Closes the relays one audience holds (its sharing consent turned off).
    pub fn close_for_audience(&self, audience: AidenRemoteSimulatorAudience) -> usize {
        self.close(|tracker| tracker.take_for_audience(audience))
    }

    /// Closes every live relay.
    pub fn close_all(&self) -> usize {
        self.close(SimulatorRelayTracker::take_all)
    }

    /// Relays open for one client right now.
    pub fn active_count(&self, client_id: &str) -> usize {
        self.live().tracker.active_count(client_id)
    }
}

/// Validates and dispatches `/simulators*` JSON routes for both desktop and mobile audiences.
pub fn handle_simulator_route<H: AidenRemoteSimulatorHost>(
    host: Option<&mut H>,
    audience: AidenRemoteSimulatorAudience,
    method: &str,
    path: &str,
    chat_id_query: Option<&str>,
    body: Option<&Value>,
) -> Result<Value, SimulatorRouteError> {
    let Some(host) = host else {
        return Err(SimulatorRouteError::new(404, "Not Found"));
    };

    if !host.sharing(audience) {
        if method == "GET" && path == "/simulators" {
            return Ok(json!({
                "sharing": false,
                "status": "ready",
                "devices": []
            }));
        }
        return Err(SimulatorRouteError::new(404, "Simulator sharing is off on this Mac."));
    }

    match (method, path) {
        ("GET", "/simulators") => {
            let listing = host.list(audience, chat_id_query)?;
            serde_json::to_value(listing)
                .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))
        }
        ("POST", "/simulators/open") => {
            if chat_id_query.is_some() {
                return Err(SimulatorRouteError::new(400, "Invalid request."));
            }
            let device_id = require_listed_device_id(host, audience, body)?;
            let dev = host.open(audience, &device_id)?;
            Ok(json!({ "device": dev }))
        }
        ("POST", "/simulators/shutdown") => {
            if chat_id_query.is_some() {
                return Err(SimulatorRouteError::new(400, "Invalid request."));
            }
            let device_id = require_listed_device_id(host, audience, body)?;
            host.shutdown(audience, &device_id)?;
            Ok(json!({ "ok": true }))
        }
        ("POST", "/simulators/settings") => {
            if audience == AidenRemoteSimulatorAudience::Mobile {
                return Err(SimulatorRouteError::new(403, MOBILE_SIMULATOR_REFUSAL));
            }
            let device_id = require_listed_device_id(host, audience, body)?;
            let settings = host.settings(&device_id)?;
            serde_json::to_value(settings)
                .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))
        }
        ("POST", "/simulators/action") => {
            if audience == AidenRemoteSimulatorAudience::Mobile {
                return Err(SimulatorRouteError::new(403, MOBILE_SIMULATOR_REFUSAL));
            }
            let mut obj = body
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| SimulatorRouteError::new(400, "Invalid action."))?;
            // Actions always target the serving Mac, ignoring any caller-supplied hostId.
            obj.insert("hostId".to_string(), Value::String(LOCAL_DEVICE_HOST_ID.to_string()));
            let parsed = parse_device_action_input(&Value::Object(obj))
                .ok_or_else(|| SimulatorRouteError::new(400, "Unsupported simulator action."))?;
            let listed = host.listed_device_ids(audience);
            if !listed.contains(&parsed.device_id) {
                return Err(SimulatorRouteError::new(404, "That simulator is no longer available."));
            }
            let settings = host.action(parsed)?;
            serde_json::to_value(settings)
                .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))
        }
        _ => Err(SimulatorRouteError::new(404, "Not Found")),
    }
}

fn require_listed_device_id<H: AidenRemoteSimulatorHost>(
    host: &H,
    audience: AidenRemoteSimulatorAudience,
    body: Option<&Value>,
) -> Result<String, SimulatorRouteError> {
    let record = body
        .and_then(Value::as_object)
        .filter(|obj| obj.len() == 1)
        .ok_or_else(|| SimulatorRouteError::new(400, "The simulator request is invalid."))?;
    let device_id = record
        .get("deviceId")
        .and_then(Value::as_str)
        .filter(|s| DEVICE_ID_PATTERN.is_match(s))
        .ok_or_else(|| SimulatorRouteError::new(400, "The simulator request is invalid."))?;
    if !host.listed_device_ids(audience).contains(device_id) {
        return Err(SimulatorRouteError::new(404, "That simulator is no longer available."));
    }
    Ok(device_id.to_string())
}

/// Decides whether a `/simulators/hub/...` relay request is allowed for `audience` and listed devices.
pub fn decide_remote_hub_relay<H: AidenRemoteSimulatorHost>(
    host: Option<&H>,
    audience: AidenRemoteSimulatorAudience,
    method: &str,
    hub_path: &str,
    search_params: &[(String, String)],
    upgrade: bool,
) -> Result<String, SimulatorRouteError> {
    let Some(host) = host else {
        return Err(SimulatorRouteError::new(404, "Not Found"));
    };
    if !host.sharing(audience) {
        return Err(SimulatorRouteError::new(404, "Simulator sharing is off on this Mac."));
    }
    // Stream tuning stays local to the serving Mac (paired Macs can watch & fold, not retune).
    if hub_path == "/vendor/serve-emu/api/stream-mode" || hub_path == "/vendor/serve-emu/api/stream-settings" {
        return Err(SimulatorRouteError::new(404, "Not Found"));
    }
    if audience == AidenRemoteSimulatorAudience::Mobile {
        let allowed = if upgrade { is_mobile_hub_ws_path(hub_path) } else { is_mobile_hub_http_path(hub_path) };
        if !allowed {
            return Err(SimulatorRouteError::new(403, MOBILE_SIMULATOR_REFUSAL));
        }
    }
    let route = decide_device_hub_route(method, hub_path, search_params, upgrade);
    match route {
        DeviceHubRoute::Denied { status, .. } => {
            if status == 405 {
                Err(SimulatorRouteError::new(405, "This method is not allowed on this route."))
            } else {
                Err(SimulatorRouteError::new(404, "This Aiden Remote endpoint does not exist."))
            }
        }
        DeviceHubRoute::Allowed { upstream_path, device_ids, .. } => {
            let listed = host.listed_device_ids(audience);
            for did in &device_ids {
                if !listed.contains(did) {
                    return Err(SimulatorRouteError::new(404, "That simulator is no longer available."));
                }
            }
            Ok(upstream_path)
        }
    }
}

// ---------------------------------------------------------------------------
// Router-facing send/sync relay over the desktop's real DeviceService
// ---------------------------------------------------------------------------

/// A send/sync /simulators* relay for the HTTP router. Implemented over
/// `aiden_devices::device_runtime::DeviceService` in production and over fakes in tests.
pub trait AidenRemoteSimulatorRelay: Send + Sync {
    /// Whether a sharing host exists for `audience` (feature advertisement).
    fn host_available(&self, mobile: bool) -> bool;
    fn sharing(&self, mobile: bool) -> bool;
    fn listed_device_ids(&self, mobile: bool) -> HashSet<String>;
    fn hub_origin(&self, mobile: bool) -> Option<String>;
    fn open_hub(&self, mobile: bool, device_id: &str) -> Result<AidenRemoteSimulator, SimulatorRouteError>;
    fn shutdown_hub(&self, mobile: bool, device_id: &str) -> Result<(), SimulatorRouteError>;
    fn settings_of(&self, device_id: &str) -> Result<DeviceSettings, SimulatorRouteError>;
    fn action_of(&self, mobile: bool, input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError>;
    fn list(&self, mobile: bool, chat_id: Option<&str>) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError>;
    /// The pinned helper versions (hub, agent) a phone's listing carries.
    fn tool_versions(&self) -> Option<(String, String)> {
        None
    }
}

/// Concrete relay backed by the desktop device service.
pub struct DeviceServiceSimulatorRelay {
    pub service: Arc<Mutex<aiden_devices::device_runtime::DeviceService>>,
}

fn map_service_error(error: String) -> SimulatorRouteError {
    if error.contains("Phones")
        || error.contains("Open this device on your Mac")
        || error.contains("Shut this device down on your Mac")
    {
        SimulatorRouteError::new(403, error)
    } else if error.contains("no longer available") {
        SimulatorRouteError::new(404, error)
    } else if error.contains("sharing is off") || error.contains("Simulator sharing is off") {
        SimulatorRouteError::new(404, "Simulator sharing is off on this Mac.")
    } else {
        SimulatorRouteError::new(500, "The simulator request could not be completed.")
    }
}

impl AidenRemoteSimulatorRelay for DeviceServiceSimulatorRelay {
    fn host_available(&self, _mobile: bool) -> bool {
        true
    }
    // Read without waiting for the service, which a desktop job holds for as long as an install or
    // a boot takes: live relays check this, and turning sharing off must end them at once.
    fn sharing(&self, mobile: bool) -> bool {
        device_service_view(&self.service).sharing(mobile)
    }
    fn listed_device_ids(&self, mobile: bool) -> HashSet<String> {
        device_service_view(&self.service).shared_device_ids(mobile)
    }
    fn hub_origin(&self, mobile: bool) -> Option<String> {
        self.service.lock().ok().and_then(|s| s.share_hub_origin(mobile))
    }
    fn open_hub(&self, mobile: bool, device_id: &str) -> Result<AidenRemoteSimulator, SimulatorRouteError> {
        let mut service = self
            .service
            .lock()
            .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))?;
        match service.share_open(mobile, device_id) {
            Ok(device) => Ok(AidenRemoteSimulator {
                id: device.id,
                name: device.name,
                platform: device.platform,
                version: device.version,
                booted: device.booted,
                kind: device.kind,
            }),
            Err(error) => Err(map_service_error(error)),
        }
    }
    fn shutdown_hub(&self, mobile: bool, device_id: &str) -> Result<(), SimulatorRouteError> {
        let mut service = self
            .service
            .lock()
            .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))?;
        service.share_shutdown(mobile, device_id).map_err(map_service_error)
    }
    fn settings_of(&self, device_id: &str) -> Result<DeviceSettings, SimulatorRouteError> {
        let mut service = self
            .service
            .lock()
            .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))?;
        service.share_settings(false, device_id).map_err(map_service_error)
    }
    fn action_of(&self, mobile: bool, input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError> {
        let mut service = self
            .service
            .lock()
            .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))?;
        service.share_action(mobile, input).map_err(map_service_error)
    }
    fn list(&self, mobile: bool, chat_id: Option<&str>) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError> {
        let mut service = self
            .service
            .lock()
            .map_err(|_| SimulatorRouteError::new(500, "The simulator request could not be completed."))?;
        let listing = service.share_listing(mobile, chat_id);
        Ok(AidenRemoteSimulatorListing {
            sharing: listing.sharing,
            status: listing.status,
            detail: listing.detail,
            devices: listing
                .devices
                .into_iter()
                .map(|d| AidenRemoteSimulator {
                    id: d.id,
                    name: d.name,
                    platform: d.platform,
                    version: d.version,
                    booted: d.booted,
                    kind: d.kind,
                })
                .collect(),
            chat_device_ids: listing.chat_device_ids,
        })
    }
    fn tool_versions(&self) -> Option<(String, String)> {
        use aiden_devices::device_toolchain::{AGENT_DEVICE, DEVICE_HUB};
        Some((DEVICE_HUB.version.to_string(), AGENT_DEVICE.version.to_string()))
    }
}

/// The status, headers and body returned by a relayed hub request.
pub type RelayHubReply = (u16, Vec<(String, String)>, Vec<u8>);

/// A validated, bounded upstream request to relay to the device hub.
pub fn relay_hub_request(
    method: &str,
    hub_origin: &str,
    upstream_path: &str,
    body: Option<&[u8]>,
) -> Result<RelayHubReply, String> {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    let rest = hub_origin.strip_prefix("http://").ok_or_else(|| "invalid hub origin".to_string())?;
    let address = rest.trim_end_matches('/').to_string();
    if !address.starts_with("127.0.0.1:") {
        return Err("hub origin must be loopback".to_string());
    }
    let mut stream = TcpStream::connect(&address).map_err(|e| e.to_string())?;
    let timeout = Duration::from_millis(5_000);
    let _ignored = stream.set_read_timeout(Some(timeout));
    let _ignored = stream.set_write_timeout(Some(timeout));
    let body = body.unwrap_or(&[]);
    let mut request = format!(
        "{method} {upstream_path} HTTP/1.1\r\nHost: {address}\r\nOrigin: {hub_origin}\r\nConnection: close\r\n"
    );
    if !body.is_empty() {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| e.to_string())?;
    }
    let mut raw = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut head: Option<HubReplyHead> = None;
    while !head.as_ref().is_some_and(|head| head.complete(&raw)) {
        let read = stream.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() > MAX_RELAYED_REPLY_BYTES {
            return Err("the hub reply is too large".to_string());
        }
        if head.is_none() {
            head = HubReplyHead::parse(&raw)?;
        }
    }
    let head = head.ok_or_else(|| "invalid hub response".to_string())?;
    let payload = &raw[head.body_at..];
    let body = if head.chunked {
        let (body, whole) = aiden_devices::device_runtime::decode_chunked(payload);
        whole.then_some(body)
    } else {
        match head.length {
            Some(length) => payload.get(..length).map(<[u8]>::to_vec),
            None => Some(payload.to_vec()),
        }
    };
    let body = body.ok_or_else(|| "the hub closed the connection early".to_string())?;
    Ok((head.status, head.headers, body))
}

/// The largest hub reply relayed to a paired device: a screenshot of the biggest simulator fits.
const MAX_RELAYED_REPLY_BYTES: usize = 64 * 1024 * 1024;

struct HubReplyHead {
    status: u16,
    /// The headers a paired device may see.
    headers: Vec<(String, String)>,
    chunked: bool,
    length: Option<usize>,
    body_at: usize,
}

impl HubReplyHead {
    /// The head once all of it arrived. An endless reply (MJPEG, server-sent events) is refused at
    /// once: this relay answers with whole bodies only.
    fn parse(raw: &[u8]) -> Result<Option<Self>, String> {
        let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { return Ok(None) };
        let text = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut lines = text.lines();
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse::<u16>().ok())
            .ok_or_else(|| "invalid hub response".to_string())?;
        let mut head = Self { status, headers: Vec::new(), chunked: false, length: None, body_at: split + 4 };
        let mut received = std::collections::BTreeMap::new();
        for line in lines {
            let Some((name, value)) = line.split_once(':') else { continue };
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            match name.as_str() {
                "transfer-encoding" => head.chunked = value.to_ascii_lowercase().contains("chunked"),
                "content-length" => head.length = value.parse().ok(),
                "content-type"
                    if value.starts_with("multipart/x-mixed-replace") || value.starts_with("text/event-stream") =>
                {
                    return Err("hub streams are not relayed".to_string());
                }
                _ => {}
            }
            // The server writes its own length for the body it sends.
            if name != "content-length" {
                received.insert(name, value.to_string());
            }
        }
        head.headers = aiden_devices::device_hub_proxy::filter_hub_response_headers(&received).into_iter().collect();
        Ok(Some(head))
    }

    fn complete(&self, raw: &[u8]) -> bool {
        let body = &raw[self.body_at..];
        if self.chunked {
            return body.ends_with(b"0\r\n\r\n") && aiden_devices::device_runtime::decode_chunked(body).1;
        }
        matches!(self.status, 204 | 304) || self.length.is_some_and(|length| body.len() >= length)
    }
}

/// How long the hub has to accept a relayed request and answer its head.
const HUB_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a live relay is checked against its device's authorization and the sharing consent.
const RELAY_CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// The largest hub response head, chunk-size line or trailer line.
const MAX_HUB_HEAD_BYTES: usize = 64 * 1024;

/// The response body of a relayed hub reply. It ends with an error, so the client sees a broken
/// connection rather than a complete reply, when the hub cuts the reply off or the relay closes.
pub struct SimulatorStreamBody {
    chunks: tokio::sync::mpsc::Receiver<std::io::Result<Bytes>>,
    closed: Pin<Box<WaitForCancellationFutureOwned>>,
    _permit: RelayPermit,
}

impl std::fmt::Debug for SimulatorStreamBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatorStreamBody").finish_non_exhaustive()
    }
}

impl Body for SimulatorStreamBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        // First: frames already read from the hub must not reach a device that lost access.
        if self.closed.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(std::io::ErrorKind::ConnectionAborted.into())));
        }
        self.chunks.poll_recv(cx).map(|chunk| chunk.map(|chunk| chunk.map(Frame::data)))
    }
}

/// A relayed WebSocket upgrade: Hyper upgrades the client, then this pipes bytes to the hub.
pub struct SimulatorUpgrade {
    hub: HubConnection,
    mobile: bool,
    cancel: CancellationToken,
    _permit: RelayPermit,
}

impl std::fmt::Debug for SimulatorUpgrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimulatorUpgrade").field("mobile", &self.mobile).finish_non_exhaustive()
    }
}

/// Ends relay `id` as soon as its device is revoked, `still_shared` turns false or the server
/// stops. The check runs on its own, so a relay stalled on a slow client still ends.
pub fn watch_relay(
    registry: Arc<SimulatorRelayRegistry>,
    id: u64,
    cancel: CancellationToken,
    shutdown: CancellationToken,
    allowed: impl Fn() -> bool + Send + 'static,
) {
    tokio::spawn(async move {
        while allowed() {
            tokio::select! {
                () = cancel.cancelled() => return,
                () = shutdown.cancelled() => break,
                () = tokio::time::sleep(RELAY_CHECK_INTERVAL) => {}
            }
        }
        registry.close_relay(id);
    });
}

/// The hub's reply head and the connection its body follows on.
struct HubConnection {
    stream: tokio::net::TcpStream,
    /// Body bytes that arrived with the head.
    initial: Vec<u8>,
}

struct HubReply {
    status: u16,
    headers: BTreeMap<String, String>,
    connection: HubConnection,
}

fn hub_loopback_address(hub_origin: &str) -> Result<String, String> {
    let address = hub_origin.strip_prefix("http://").unwrap_or_default().trim_end_matches('/');
    let port = address.strip_prefix("127.0.0.1:").and_then(|port| port.parse::<u16>().ok());
    port.map(|port| format!("127.0.0.1:{port}")).ok_or_else(|| "hub origin must be loopback".to_string())
}

/// Sends one request to the hub and reads its reply head.
async fn ask_hub(hub_origin: &str, request: impl FnOnce(&str) -> Vec<u8>) -> Result<HubReply, String> {
    let address = hub_loopback_address(hub_origin)?;
    let exchange = async {
        let mut stream = tokio::net::TcpStream::connect(&address).await?;
        stream.write_all(&request(&address)).await?;
        let mut raw = Vec::new();
        loop {
            if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let initial = raw.split_off(split + 4);
                return Ok((raw, HubConnection { stream, initial }));
            }
            if raw.len() > MAX_HUB_HEAD_BYTES || stream.read_buf(&mut raw).await? == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
            }
        }
    };
    let (head, connection) = tokio::time::timeout(HUB_REPLY_TIMEOUT, exchange)
        .await
        .map_err(|_| "the hub did not respond in time".to_string())?
        .map_err(|error| error.to_string())?;
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| "invalid hub response".to_string())?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    Ok(HubReply { status, headers, connection })
}

/// How a hub reply body ends.
enum BodyLength {
    /// When the hub closes the connection (MJPEG and other endless streams).
    UntilClosed,
    Exactly(u64),
    Chunked(ChunkedDecoder),
}

/// Opens a hub request and pipes its reply (MJPEG, AVCC, SSE or a whole body) into a streaming
/// [`Reply`](crate::http::Reply). The relay stays tracked until the body is dropped or closed.
pub async fn relay_hub_streamed(
    method: &str,
    hub_origin: &str,
    upstream_path: &str,
    body: Option<&[u8]>,
    (permit, cancel): (RelayPermit, CancellationToken),
) -> Result<crate::http::Reply, String> {
    let ask = ask_hub(hub_origin, |address| {
        let mut request = format!(
            "{method} {upstream_path} HTTP/1.1\r\nHost: {address}\r\nOrigin: {hub_origin}\r\nConnection: close\r\n"
        );
        if let Some(body) = body {
            request.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()));
        } else if method == "POST" {
            request.push_str("Content-Length: 0\r\n");
        }
        request.push_str("\r\n");
        [request.as_bytes(), body.unwrap_or_default()].concat()
    });
    let HubReply { status, mut headers, connection } = tokio::select! {
        () = cancel.cancelled() => return Err("the relay closed".to_string()),
        reply = ask => reply?,
    };
    let chunked = headers.remove("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = headers.remove("content-length");
    let length = if method == "HEAD" || matches!(status, 204 | 304) {
        BodyLength::Exactly(0)
    } else if chunked {
        BodyLength::Chunked(ChunkedDecoder::default())
    } else {
        match length {
            Some(length) => BodyLength::Exactly(length.parse().map_err(|_| "invalid hub response".to_string())?),
            None => BodyLength::UntilClosed,
        }
    };
    let (sender, chunks) = tokio::sync::mpsc::channel(16);
    let closed = Box::pin(cancel.clone().cancelled_owned());
    tokio::spawn(async move {
        tokio::select! {
            // Also when the client went away: dropping the body releases its permit.
            () = cancel.cancelled() => {}
            () = pump_hub_body(connection, length, &sender) => {}
        }
    });
    Ok(crate::http::Reply {
        status,
        headers: aiden_devices::device_hub_proxy::filter_hub_response_headers(&headers).into_iter().collect(),
        body: crate::http::ReplyBody::SimulatorStream(SimulatorStreamBody { chunks, closed, _permit: permit }),
    })
}

/// Sends the hub's body to `sender`, ending with an error when the hub cuts it off.
async fn pump_hub_body(
    connection: HubConnection,
    mut length: BodyLength,
    sender: &tokio::sync::mpsc::Sender<std::io::Result<Bytes>>,
) {
    let HubConnection { mut stream, initial: mut received } = connection;
    loop {
        let (chunks, done) = match &mut length {
            BodyLength::UntilClosed => (vec![std::mem::take(&mut received)], false),
            BodyLength::Exactly(left) => {
                received.truncate(usize::try_from(*left).unwrap_or(usize::MAX));
                *left -= received.len() as u64;
                (vec![std::mem::take(&mut received)], *left == 0)
            }
            BodyLength::Chunked(decoder) => match decoder.push(&std::mem::take(&mut received)) {
                Ok(chunks) => (chunks, decoder.done),
                Err(error) => {
                    let _ignored = sender.send(Err(error)).await;
                    return;
                }
            },
        };
        for chunk in chunks.into_iter().filter(|chunk| !chunk.is_empty()) {
            if sender.send(Ok(chunk.into())).await.is_err() {
                return;
            }
        }
        if done {
            return;
        }
        received.reserve(16 * 1024);
        let error = match stream.read_buf(&mut received).await {
            Ok(0) if matches!(length, BodyLength::UntilClosed) => return,
            Ok(0) => std::io::ErrorKind::UnexpectedEof.into(),
            Ok(_) => continue,
            Err(error) => error,
        };
        let _ignored = sender.send(Err(error)).await;
        return;
    }
}

/// Decodes `Transfer-Encoding: chunked` as it arrives.
#[derive(Default)]
struct ChunkedDecoder {
    buffer: Vec<u8>,
    /// Bytes left in the current chunk.
    remaining: usize,
    /// A chunk's data ended: its line break comes next.
    after_chunk: bool,
    /// The last chunk arrived: trailer lines follow, up to an empty one.
    in_trailer: bool,
    done: bool,
}

impl ChunkedDecoder {
    fn push(&mut self, data: &[u8]) -> std::io::Result<Vec<Vec<u8>>> {
        let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        self.buffer.extend_from_slice(data);
        let mut out = Vec::new();
        let mut at = 0;
        while !self.done {
            let rest = &self.buffer[at..];
            if self.remaining > 0 {
                let take = self.remaining.min(rest.len());
                if take == 0 {
                    break;
                }
                out.push(rest[..take].to_vec());
                at += take;
                self.remaining -= take;
                self.after_chunk = self.remaining == 0;
                continue;
            }
            let Some(end) = rest.windows(2).position(|w| w == b"\r\n") else {
                if rest.len() > MAX_HUB_HEAD_BYTES {
                    return Err(invalid());
                }
                break;
            };
            let line = &rest[..end];
            at += end + 2;
            if self.after_chunk {
                if !line.is_empty() {
                    return Err(invalid());
                }
                self.after_chunk = false;
            } else if self.in_trailer {
                self.done = line.is_empty();
            } else {
                let size = line.split(|b| *b == b';').next().unwrap_or_default().trim_ascii();
                let size = std::str::from_utf8(size).ok().filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()));
                self.remaining = size.and_then(|s| usize::from_str_radix(s, 16).ok()).ok_or_else(invalid)?;
                self.in_trailer = self.remaining == 0;
            }
        }
        self.buffer.drain(..at);
        Ok(out)
    }
}

/// The client's WebSocket handshake headers the hub needs.
pub struct HubHandshake {
    pub key: String,
    pub version: String,
    pub protocol: Option<String>,
}

/// Sends the client's WebSocket handshake to the hub. Returns the hub's handshake reply headers
/// and the plan that relays the two sockets.
pub async fn open_hub_upgrade(
    hub_origin: &str,
    upstream_path: &str,
    handshake: &HubHandshake,
    mobile: bool,
    (permit, cancel): (RelayPermit, CancellationToken),
) -> Result<(Vec<(String, String)>, SimulatorUpgrade), String> {
    let HubHandshake { key, version, protocol } = handshake;
    let ask = ask_hub(hub_origin, |address| {
        let protocol = protocol.as_ref().map(|p| format!("Sec-WebSocket-Protocol: {p}\r\n")).unwrap_or_default();
        format!(
            "GET {upstream_path} HTTP/1.1\r\nHost: {address}\r\nOrigin: {hub_origin}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: {version}\r\n{protocol}\r\n"
        )
        .into_bytes()
    });
    let reply = tokio::select! {
        () = cancel.cancelled() => return Err("the relay closed".to_string()),
        reply = ask => reply?,
    };
    if reply.status != 101 {
        return Err("the hub refused the upgrade".to_string());
    }
    let headers = ["upgrade", "connection", "sec-websocket-accept", "sec-websocket-protocol"]
        .iter()
        .filter_map(|name| reply.headers.get(*name).map(|value| ((*name).to_string(), value.clone())))
        .collect();
    Ok((headers, SimulatorUpgrade { hub: reply.connection, mobile, cancel, _permit: permit }))
}

fn websocket_close_frame(code: u16, reason: &str) -> Vec<u8> {
    let payload = [&code.to_be_bytes()[..], reason.as_bytes()].concat();
    [&[0x88, payload.len() as u8][..], &payload].concat()
}

/// Relays an upgraded client WebSocket to the hub socket, applying the phone input filter. Both
/// sockets close when either side ends or the relay is cancelled, even while a write is stalled.
pub async fn serve_simulator_upgrade(upgraded: hyper::upgrade::Upgraded, plan: SimulatorUpgrade) {
    let SimulatorUpgrade { hub, mobile, cancel, _permit } = plan;
    let (mut client_read, mut client_write) = tokio::io::split(TokioIo::new(upgraded));
    let HubConnection { stream, initial } = hub;
    let (mut hub_read, mut hub_write) = stream.into_split();

    let to_client = async {
        client_write.write_all(&initial).await?;
        client_write.flush().await?;
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let read = hub_read.read(&mut buffer).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(());
            }
            client_write.write_all(&buffer[..read]).await?;
            client_write.flush().await?;
        }
    };
    // Whether the phone sent something it may not.
    let to_hub = async {
        let mut filter = mobile.then(MobileSimulatorInputFilter::new);
        let mut buffer = [0u8; 8192];
        loop {
            let read = client_read.read(&mut buffer).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(false);
            }
            let Some(filter) = &mut filter else {
                hub_write.write_all(&buffer[..read]).await?;
                continue;
            };
            let checked = filter.push(&buffer[..read]);
            hub_write.write_all(&checked.forwarded).await?;
            if checked.violated {
                return Ok(true);
            }
        }
    };
    let violated = tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        sent = to_hub => sent.unwrap_or(false),
        _ = to_client => false,
    };
    let goodbye = async {
        if violated {
            client_write.write_all(&websocket_close_frame(MOBILE_INPUT_POLICY_CLOSE_CODE, "Input not allowed")).await?;
        }
        client_write.shutdown().await
    };
    let _ignored = tokio::time::timeout(Duration::from_secs(1), goodbye).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A masked control frame (ping) with an empty payload: FIN + opcode 0x9, MASK bit, zero mask.
    const PING: [u8; 6] = [0x89, 0x80, 0, 0, 0, 0];

    #[test]
    fn a_chunk_of_many_tiny_frames_is_forwarded_without_one_call_per_frame() {
        // 200k frames in one chunk overflowed the stack when each accepted frame recursed.
        let chunk: Vec<u8> = PING.iter().copied().cycle().take(PING.len() * 200_000).collect();
        let mut filter = MobileSimulatorInputFilter::new();
        let result = filter.push(&chunk);
        assert!(!result.violated);
        assert_eq!(result.forwarded, chunk);
    }

    #[test]
    fn a_frame_split_across_chunks_is_held_until_its_verdict_is_known() {
        let mut filter = MobileSimulatorInputFilter::new();
        let first = filter.push(&PING[..1]);
        assert!(first.forwarded.is_empty() && !first.violated);
        let rest = filter.push(&[&PING[1..], &PING[..]].concat());
        assert_eq!(rest.forwarded, [PING, PING].concat());
        assert!(!rest.violated);
    }

    #[test]
    fn a_64_bit_length_past_the_safe_integer_range_is_refused() {
        let mut frame = vec![0x82, 0x80 | 127];
        frame.extend_from_slice(&(1u64 << 53).to_be_bytes());
        frame.extend_from_slice(&[0, 0, 0, 0, 1]);
        let mut filter = MobileSimulatorInputFilter::new();
        assert!(filter.push(&frame).violated);
    }
}
