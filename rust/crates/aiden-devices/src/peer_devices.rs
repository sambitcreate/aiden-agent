//! Client side of simulator sharing across paired Aiden desktops.
//! Port of `main/services/devices/peer-devices.ts`.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::android_device_actions::is_emulator_serial;
use crate::shared::{
    DEVICE_ID_PATTERN, DeviceActionInput, DeviceHostStatus, DeviceKind, DevicePlatform, DeviceSettings,
    parse_device_settings,
};

pub const MAX_PEER_SIMULATORS: usize = 256;
pub const PEER_OPEN_TIMEOUT_MS: u64 = 220_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSimulator {
    pub id: String,
    pub name: String,
    pub platform: DevicePlatform,
    pub version: String,
    pub booted: bool,
    pub kind: DeviceKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSimulatorListing {
    pub sharing: bool,
    pub status: DeviceHostStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub devices: Vec<PeerSimulator>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePeerHost {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceHubUpstream {
    pub origin: String,
    pub base_path: String,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerDeviceError {
    #[error("invalid_response")]
    InvalidResponse,
    #[error("request_failed ({status}): {message}")]
    RequestFailed { status: u16, message: String },
    #[error("{0}")]
    Transport(String),
}

impl PeerDeviceError {
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::RequestFailed { status: 400 | 404, .. })
    }
}

pub fn parse_peer_simulator(value: &Value) -> Option<PeerSimulator> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if !DEVICE_ID_PATTERN.is_match(id) {
        return None;
    }
    let name = obj.get("name")?.as_str()?;
    if name.is_empty() || name.chars().count() > 200 {
        return None;
    }
    let version = obj.get("version")?.as_str()?;
    if version.chars().count() > 40 {
        return None;
    }
    let booted = obj.get("booted")?.as_bool()?;
    let platform = DevicePlatform::parse(obj.get("platform")?.as_str()?)?;
    let kind = DeviceKind::parse(obj.get("kind")?.as_str()?)?;
    Some(PeerSimulator {
        id: id.to_string(),
        name: name.to_string(),
        platform,
        version: version.to_string(),
        booted,
        kind,
    })
}

pub fn parse_peer_simulator_listing(value: &Value) -> Result<PeerSimulatorListing, PeerDeviceError> {
    let obj = value.as_object().ok_or(PeerDeviceError::InvalidResponse)?;
    let sharing = obj.get("sharing").and_then(Value::as_bool).ok_or(PeerDeviceError::InvalidResponse)?;
    let devices_arr = obj.get("devices").and_then(Value::as_array).ok_or(PeerDeviceError::InvalidResponse)?;
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .and_then(DeviceHostStatus::parse)
        .ok_or(PeerDeviceError::InvalidResponse)?;
    if devices_arr.len() > MAX_PEER_SIMULATORS {
        return Err(PeerDeviceError::InvalidResponse);
    }
    let mut devices = Vec::with_capacity(devices_arr.len());
    for entry in devices_arr {
        devices.push(parse_peer_simulator(entry).ok_or(PeerDeviceError::InvalidResponse)?);
    }
    let detail = obj
        .get("detail")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(300).collect::<String>())
        .filter(|s| !s.is_empty());
    Ok(PeerSimulatorListing { sharing, status, detail, devices: if sharing { devices } else { Vec::new() } })
}

pub trait PeerRegistryPort {
    fn list_hosts(&self) -> Vec<DevicePeerHost>;
    fn request(
        &mut self,
        host_id: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, PeerDeviceError>;
    fn relay_target(&self, host_id: &str) -> Option<(String, String)>;
    fn fetch_screenshot(
        &mut self,
        upstream: &DeviceHubUpstream,
        route: &str,
        method: &str,
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, String>;
}

pub struct PeerDevices<R: PeerRegistryPort> {
    pub registry: R,
    negotiated: HashSet<String>,
}

impl<R: PeerRegistryPort> PeerDevices<R> {
    pub fn new(registry: R) -> Self {
        Self { registry, negotiated: HashSet::new() }
    }

    pub fn hosts(&self) -> Vec<DevicePeerHost> {
        self.registry.list_hosts().into_iter().filter(|h| h.enabled).collect()
    }

    fn negotiate(&mut self, host_id: &str) -> Result<bool, PeerDeviceError> {
        if self.negotiated.contains(host_id) {
            return Ok(true);
        }
        let resp = match self.registry.request(
            host_id,
            "POST",
            "/device/capabilities",
            Some(json!({ "accepts": ["simulators:control"] })),
        ) {
            Ok(v) => v,
            Err(e) if e.is_unsupported() => return Ok(false),
            Err(e) => return Err(e),
        };
        let granted = resp
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("simulators:control")));
        if granted {
            self.negotiated.insert(host_id.to_string());
        }
        Ok(granted)
    }

    pub fn list(&mut self, host_id: &str) -> Result<Option<PeerSimulatorListing>, PeerDeviceError> {
        if !self.negotiate(host_id)? {
            return Ok(None);
        }
        match self.registry.request(host_id, "GET", "/simulators", None) {
            Ok(val) => Ok(Some(parse_peer_simulator_listing(&val)?)),
            Err(e) if e.is_unsupported() => {
                self.negotiated.remove(host_id);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn open(&mut self, host_id: &str, device_id: &str) -> Result<PeerSimulator, PeerDeviceError> {
        let val = self.registry.request(host_id, "POST", "/simulators/open", Some(json!({ "deviceId": device_id })))?;
        let device = val.get("device").and_then(parse_peer_simulator).ok_or(PeerDeviceError::InvalidResponse)?;
        if device.id != device_id && !(device.platform == DevicePlatform::Android && is_emulator_serial(&device.id)) {
            return Err(PeerDeviceError::InvalidResponse);
        }
        Ok(device)
    }

    pub fn shutdown(&mut self, host_id: &str, device_id: &str) -> Result<(), PeerDeviceError> {
        self.registry.request(host_id, "POST", "/simulators/shutdown", Some(json!({ "deviceId": device_id })))?;
        Ok(())
    }

    pub fn settings(&mut self, host_id: &str, device_id: &str) -> Result<DeviceSettings, PeerDeviceError> {
        let val =
            self.registry.request(host_id, "POST", "/simulators/settings", Some(json!({ "deviceId": device_id })))?;
        parse_device_settings(&val).ok_or(PeerDeviceError::InvalidResponse)
    }

    pub fn action(&mut self, host_id: &str, input: &DeviceActionInput) -> Result<DeviceSettings, PeerDeviceError> {
        let mut body = serde_json::to_value(input).map_err(|_| PeerDeviceError::InvalidResponse)?;
        if let Some(obj) = body.as_object_mut() {
            obj.remove("hostId");
        }
        let val = self.registry.request(host_id, "POST", "/simulators/action", Some(body))?;
        parse_device_settings(&val).ok_or(PeerDeviceError::InvalidResponse)
    }

    pub fn upstream(&self, host_id: &str) -> Option<DeviceHubUpstream> {
        let (endpoint_str, credential) = self.registry.relay_target(host_id)?;
        let endpoint = Url::parse(&endpoint_str).ok()?;
        let mut headers = BTreeMap::new();
        headers.insert("authorization".to_string(), format!("Bearer {credential}"));
        headers.insert("aiden-protocol-version".to_string(), "1".to_string());
        let base_path = format!("{}/simulators/hub", endpoint.path().trim_end_matches('/'));
        Some(DeviceHubUpstream { origin: endpoint.origin().ascii_serialization(), base_path, headers })
    }

    pub fn screenshot(&mut self, host_id: &str, device_id: &str, platform: DevicePlatform) -> Result<Vec<u8>, String> {
        let upstream =
            self.upstream(host_id).ok_or_else(|| "This paired Mac is disabled or unavailable.".to_string())?;
        if platform == DevicePlatform::Android {
            let route = format!("/vendor/serve-emu/api/screenshot?device={device_id}");
            self.registry.fetch_screenshot(&upstream, &route, "GET", None)
        } else {
            let body = serde_json::to_vec(&json!({ "udid": device_id })).unwrap_or_default();
            self.registry.fetch_screenshot(&upstream, "/vendor/serve-sim/api/screenshot", "POST", Some(&body))
        }
    }
}
