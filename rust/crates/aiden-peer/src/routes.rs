//! Port of `main/services/peer-routes.ts`: peer route identity, RFC1918 LAN address filtering,
//! and authenticated `/server.peerRoutes` parsing.

use std::collections::HashSet;

use aiden_json::Value;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::lan_addresses::is_local_mdns_hostname;
use crate::transport::{PeerTrust, validate_peer_trust};

/// Transport kind of a saved or learned peer route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerRouteKind {
    /// Local network (`.local`).
    Lan,
    /// Tailscale (`*.ts.net` or non-`.local`).
    Tailscale,
}

impl PeerRouteKind {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::Tailscale => "tailscale",
        }
    }
}

/// How a route entered the paired-host record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerRouteOrigin {
    /// Explicit route established during pairing.
    Paired,
    /// Route learned from an authenticated `/server` `peerRoutes` advertisement.
    Learned,
}

impl PeerRouteOrigin {
    /// Wire string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paired => "paired",
            Self::Learned => "learned",
        }
    }
}

/// One route to a paired host (`PeerRoute`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRoute {
    /// Stable 24-hex-char SHA-256 prefix of `endpoint`.
    pub id: String,
    /// `lan` or `tailscale`.
    pub kind: PeerRouteKind,
    /// `paired` or `learned`.
    pub origin: PeerRouteOrigin,
    /// Canonical endpoint (`https://.../api/aiden/v1`).
    pub endpoint: String,
    /// `sha256/<base64>` SPKI pin.
    pub server_spki_sha256: String,
    /// Private CA DER in base64 for LAN routes; absent for Tailscale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_certificate_der_base64: Option<String>,
    /// Optional private RFC1918 IPv4 hints for LAN `.local` routes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

impl PeerRoute {
    /// Extracts the underlying [`PeerTrust`].
    pub fn trust(&self) -> PeerTrust {
        PeerTrust {
            endpoint: self.endpoint.clone(),
            server_spki_sha256: self.server_spki_sha256.clone(),
            ca_certificate_der_base64: self.ca_certificate_der_base64.clone(),
        }
    }
}

/// `peerRouteId(endpoint)`: first 24 lowercase hex chars of `SHA-256(endpoint)`.
pub fn peer_route_id(endpoint: &str) -> String {
    let digest = Sha256::digest(endpoint.as_bytes());
    let mut out = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ignored = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Validates `trust` and constructs a [`PeerRoute`] with the given `origin`.
pub fn peer_route(trust: &PeerTrust, origin: PeerRouteOrigin) -> Result<PeerRoute, String> {
    let checked = validate_peer_trust(trust)?;
    let parsed = url::Url::parse(&checked.endpoint).map_err(|_| "Invalid peer endpoint.".to_owned())?;
    let host = parsed.host_str().unwrap_or_default();
    let kind = if is_local_mdns_hostname(host) { PeerRouteKind::Lan } else { PeerRouteKind::Tailscale };
    Ok(PeerRoute {
        id: peer_route_id(&checked.endpoint),
        kind,
        origin,
        endpoint: checked.endpoint,
        server_spki_sha256: checked.server_spki_sha256,
        ca_certificate_der_base64: checked.ca_certificate_der_base64,
        addresses: None,
    })
}

pub use aiden_remote_host::peer_lan_interfaces::{
    NetworkInterfaceAddress, peer_lan_interface_addresses, private_peer_address,
};

/// Parses an authenticated `/server.peerRoutes` array (at most 2 unique routes).
pub fn parse_peer_routes(value: &Value) -> Result<Vec<PeerRoute>, String> {
    let Some(items) = value.as_array() else {
        return Err("Invalid peer routes.".to_owned());
    };
    if items.len() > 2 {
        return Err("Invalid peer routes.".to_owned());
    }
    let mut routes = Vec::with_capacity(items.len());
    let mut ids = HashSet::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            return Err("Invalid peer route.".to_owned());
        };
        let endpoint =
            record.get("endpoint").and_then(Value::as_str).ok_or_else(|| "Invalid peer route.".to_owned())?;
        let spki =
            record.get("serverSpkiSha256").and_then(Value::as_str).ok_or_else(|| "Invalid peer route.".to_owned())?;
        let ca = match record.get("caCertificateDerBase64") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str().to_owned()),
            Some(_) => return Err("Invalid peer route.".to_owned()),
        };
        let trust = PeerTrust {
            endpoint: endpoint.to_owned(),
            server_spki_sha256: spki.to_owned(),
            ca_certificate_der_base64: ca,
        };
        let mut route = peer_route(&trust, PeerRouteOrigin::Learned)?;
        let parsed = url::Url::parse(&route.endpoint).map_err(|_| "Invalid peer route.".to_owned())?;
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let trust_ok = match route.kind {
            PeerRouteKind::Lan => route.ca_certificate_der_base64.is_some(),
            PeerRouteKind::Tailscale => host.ends_with(".ts.net") && route.ca_certificate_der_base64.is_none(),
        };
        if !trust_ok {
            return Err("Invalid peer route trust.".to_owned());
        }
        if let Some(raw_addresses) = record.get("addresses") {
            if route.kind != PeerRouteKind::Lan {
                return Err("Invalid peer route addresses.".to_owned());
            }
            let Some(arr) = raw_addresses.as_array() else {
                return Err("Invalid peer route addresses.".to_owned());
            };
            if arr.len() > 8 {
                return Err("Invalid peer route addresses.".to_owned());
            }
            let mut deduped = Vec::new();
            for entry in arr {
                let Some(addr) = entry.as_str() else {
                    return Err("Invalid peer route addresses.".to_owned());
                };
                if !private_peer_address(addr) {
                    return Err("Invalid peer route addresses.".to_owned());
                }
                if !deduped.iter().any(|existing: &String| existing == addr) {
                    deduped.push(addr.to_owned());
                }
            }
            route.addresses = Some(deduped);
        }
        if !ids.insert(route.id.clone()) {
            return Err("Duplicate peer route.".to_owned());
        }
        routes.push(route);
    }
    Ok(routes)
}
