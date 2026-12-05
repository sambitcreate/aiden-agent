//! Health, server, pairing and device DTOs.

use serde::{Deserialize, Serialize};

use super::Value;
use crate::tokens::Capability;

/// `GET /health` (`Health`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Health {
    /// Always `true`.
    pub ok: bool,
    /// Always 1.
    pub protocol_version: u8,
}

/// `ServerHost` (revision 71).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerHost {
    /// `darwin`, `linux` or `other`.
    pub platform: String,
    /// `desktop` (the app) or `server` (`aiden serve`).
    pub kind: String,
}

/// `GET /server` (`Server`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// Always 1.
    pub protocol_version: u8,
    /// Host instance.
    pub instance_id: String,
    /// Display name.
    pub name: String,
    /// App version.
    pub app_version: String,
    /// Peer routes (desktop devices only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_routes: Option<Vec<Value>>,
    /// The device's grants.
    pub capabilities: Vec<Capability>,
    /// The device's stored label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// The server inventory, after the additive vocabulary opt-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_capabilities: Option<Vec<Capability>>,
    /// Feature tokens (unknown tokens kept for forward compatibility).
    pub features: Vec<String>,
    /// `lan`, `tailscale` or `both`.
    pub connection_mode: String,
    /// Oldest supported client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_client_version: Option<String>,
    /// Host clock (`iso_millis`).
    pub server_time: String,
    /// Revision 71.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<ServerHost>,
}

/// `PairingBootstrap`: the QR payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingBootstrap {
    /// Always 1.
    pub protocol_version: u8,
    /// Host instance.
    pub instance_id: String,
    /// Canonical `https://<authority>/api/aiden/v1`.
    pub endpoint: String,
    /// `sha256/<base64>` SPKI pin.
    pub server_spki_sha256: String,
    /// 32 random bytes, base64url.
    pub secret: String,
    /// Expiry.
    pub expires_at: String,
}

/// `POST /pairing/exchange` body (`PairingExchangeRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingExchangeRequest {
    /// The bootstrap secret.
    pub secret: String,
    /// 1–80 characters.
    pub device_name: String,
    /// `iphone`, `ipad`, `android`, `mac` or `linux`.
    pub device_type: String,
    /// Client version.
    pub client_version: String,
    /// Opt-in: the response may carry `displayName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_display_name: Option<bool>,
    /// Opt-in: `bot:read`/`bot:write`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_bot_capabilities: Option<bool>,
    /// Opt-in: progress grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_progress_capabilities: Option<bool>,
}

/// `PairingExchangeResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingExchangeResponse {
    /// Always 1.
    pub protocol_version: u8,
    /// Host instance.
    pub instance_id: String,
    /// The new device.
    pub device_id: String,
    /// 32 random bytes, base64url; the host stores only its digests.
    pub credential: String,
    /// The host's display name (only with `acceptsDisplayName`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Granted capabilities.
    pub capabilities: Vec<Capability>,
    /// Canonical endpoint.
    pub endpoint: String,
    /// SPKI pin.
    pub server_spki_sha256: String,
}

/// `PATCH /device/identity` body and response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceIdentity {
    /// 1–80 characters.
    pub name: String,
}

/// `POST /device/capabilities` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceCapabilitiesUpdateRequest {
    /// Negotiable capabilities the device accepts.
    pub accepts: Vec<Capability>,
}

/// `POST /device/capabilities` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceCapabilitiesUpdateResponse {
    /// The device's grants after the update.
    pub capabilities: Vec<Capability>,
}
