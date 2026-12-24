//! Port of `main/services/peer-pairing.ts`: pairing payload parsing, setup-code AES-GCM
//! decryption, and connection-request grant opening.

use aiden_json::{Object, Value};
use aiden_remote_crypto::{
    PairingRequestEnvelope, PairingRequestKeyPair, hkdf_sha256, normalize_manual_pairing_code, open_aes_gcm,
    open_pairing_request_envelope,
};
use base64::Engine as _;

use crate::registry::PEER_MAX_SERVER_FEATURES;
use crate::transport::{PeerTransportError, PeerTransportErrorCode, PeerTrust, validate_peer_trust};
use crate::types::host_identifier;

/// Extracts a JSON object or fails.
pub fn peer_record(value: &Value) -> Result<&Object, String> {
    value.as_object().ok_or_else(|| "Invalid peer response.".to_owned())
}

/// Validates a non-empty bounded string (`peerText`).
pub fn peer_text(value: Option<&Value>, max: usize) -> Result<String, String> {
    let text = value.and_then(Value::as_str).ok_or_else(|| "Invalid peer text.".to_owned())?;
    if text.is_empty() || text.len() > max {
        return Err("Invalid peer text.".to_owned());
    }
    Ok(text.to_owned())
}

/// Validates a host display name: 1–80 Unicode scalar values, no control or format characters.
pub fn peer_display_name(value: Option<&Value>) -> Result<String, String> {
    let text = value.and_then(Value::as_str).ok_or_else(|| "Invalid peer display name.".to_owned())?;
    if text.is_empty() || text.chars().count() > 80 {
        return Err("Invalid peer display name.".to_owned());
    }
    if text.chars().any(is_control_or_format) {
        return Err("Invalid peer display name.".to_owned());
    }
    Ok(text.to_owned())
}

fn is_control_or_format(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

/// Most capability tokens accepted from a peer (`peerStrings`' default), in `capabilities` and
/// `serverCapabilities`. Kept well above the whole vocabulary, so a host that advertises newer
/// capabilities never makes this computer refuse its `/server` answer.
pub const PEER_MAX_CAPABILITIES: usize = 128;

/// Validates an array of up to `max` unique non-empty strings (each <= 80 bytes).
pub fn peer_strings(value: Option<&Value>, max: usize) -> Result<Vec<String>, String> {
    let arr = value.and_then(Value::as_array).ok_or_else(|| "Invalid peer capabilities.".to_owned())?;
    if arr.len() > max {
        return Err("Invalid peer capabilities.".to_owned());
    }
    let mut out = Vec::new();
    for item in arr {
        let s = peer_text(Some(item), 80)?;
        if !out.iter().any(|existing: &String| existing == &s) {
            out.push(s);
        }
    }
    Ok(out)
}

/// What a peer's `/server` answer says this device holds and the host serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PeerServerGrants {
    pub(crate) capabilities: Vec<String>,
    pub(crate) features: Vec<String>,
    /// `serverCapabilities`, when the host lists them.
    pub(crate) advertised: Option<Vec<String>>,
}

/// Reads those lists. A malformed answer is the host's fault (`invalid_response`), never a generic
/// error the app would explain as a network problem.
pub(crate) fn peer_server_grants(server: &Object) -> Result<PeerServerGrants, PeerTransportError> {
    let read = || -> Result<PeerServerGrants, String> {
        let features = server.get("features").filter(|features| !features.is_null());
        let advertised = server.get("serverCapabilities").filter(|advertised| advertised.is_array());
        Ok(PeerServerGrants {
            capabilities: peer_strings(server.get("capabilities"), PEER_MAX_CAPABILITIES)?,
            features: features.map_or(Ok(Vec::new()), |v| peer_strings(Some(v), PEER_MAX_SERVER_FEATURES))?,
            advertised: advertised.map(|v| peer_strings(Some(v), PEER_MAX_CAPABILITIES)).transpose()?,
        })
    };
    read().map_err(|_| invalid_peer_response())
}

/// `new PeerTransportError("invalid_response")`.
pub(crate) fn invalid_peer_response() -> PeerTransportError {
    PeerTransportError::new(PeerTransportErrorCode::InvalidResponse, None, None, None, None, None)
}

/// Parses an ISO-8601 timestamp into epoch milliseconds (supporting `Z` and offsets).
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    let dt = time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    Some((dt.unix_timestamp_nanos() / 1_000_000) as i64)
}

/// Decoded pairing payload (`PeerPairing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPairing {
    pub trust: PeerTrust,
    pub instance_id: String,
    pub secret: String,
    pub expires_at: String,
}

/// Expected binding when decrypting a manual setup code (`expected` in `decryptPeerPairing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingExpectation<'a> {
    /// Exact typed endpoint URL.
    Endpoint(&'a str),
    /// Discovered installation id.
    InstanceId(&'a str),
}

/// Validates pairing expiry allowing [-120s, +420s] clock skew (`assertPeerPairingExpiry`).
pub fn assert_peer_pairing_expiry(expires_at: &str, now_ms: i64) -> Result<(), String> {
    let expiry = parse_iso_ms(expires_at).ok_or_else(|| "Pairing code expired or invalid.".to_owned())?;
    if expiry < now_ms - 120_000 || expiry > now_ms + 420_000 {
        return Err("Pairing code expired or invalid.".to_owned());
    }
    Ok(())
}

/// Parses an `aiden-pairing-v1` JSON payload (`parsePeerPairing`).
pub fn parse_peer_pairing(payload: &str, now_ms: i64) -> Result<PeerPairing, String> {
    if payload.len() > 4096 {
        return Err("Pairing payload is too large.".to_owned());
    }
    let parsed = aiden_remote_proto::strict_json::parse_remote_json(payload, "pairing payload")
        .map_err(|_| "Invalid pairing payload.".to_owned())?;
    let record = peer_record(&parsed)?;
    if record.get("kind").and_then(Value::as_str) != Some("aiden-pairing-v1") {
        return Err("Invalid pairing payload.".to_owned());
    }
    let bootstrap =
        record.get("bootstrap").ok_or_else(|| "Invalid pairing payload.".to_owned()).and_then(peer_record)?;
    let trust = record.get("trust").ok_or_else(|| "Invalid pairing payload.".to_owned()).and_then(peer_record)?;
    let mode = trust.get("mode").and_then(Value::as_str).unwrap_or_default();
    if bootstrap.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
        || (mode != "private-ca" && mode != "system")
    {
        return Err("Unsupported pairing protocol.".to_owned());
    }
    let expires_at = peer_text(bootstrap.get("expiresAt"), 40)?;
    assert_peer_pairing_expiry(&expires_at, now_ms)?;
    let secret = peer_text(bootstrap.get("secret"), 43)?;
    if secret.len() != 43 || !secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err("Invalid pairing secret.".to_owned());
    }
    let ca_certificate_der_base64 =
        if mode == "private-ca" { Some(peer_text(trust.get("caCertificateDerBase64"), 8192)?) } else { None };
    let validated_trust = validate_peer_trust(&PeerTrust {
        endpoint: peer_text(bootstrap.get("endpoint"), 2048)?,
        server_spki_sha256: peer_text(bootstrap.get("serverSpkiSha256"), 51)?,
        ca_certificate_der_base64,
    })?;
    let instance_id = host_identifier(bootstrap.get("instanceId").and_then(Value::as_str).unwrap_or_default())?;
    Ok(PeerPairing { trust: validated_trust, instance_id, secret, expires_at })
}

fn decode_exact_b64url(value: Option<&Value>, length: usize) -> Result<Vec<u8>, String> {
    let text = peer_text(value, 8192)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&text)
        .map_err(|_| "Invalid sealed pairing envelope.".to_owned())?;
    if bytes.len() != length || base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes) != text {
        return Err("Invalid sealed pairing envelope.".to_owned());
    }
    Ok(bytes)
}

/// Decrypts an `aiden-manual-pairing-v1` sealed envelope using the setup code (`decryptPeerPairing`).
pub fn decrypt_peer_pairing(
    value: &Value,
    code: &str,
    expected: PairingExpectation<'_>,
    now_ms: i64,
) -> Result<PeerPairing, String> {
    let envelope = peer_record(value)?;
    if envelope.get("kind").and_then(Value::as_str) != Some("aiden-manual-pairing-v1")
        || envelope.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
    {
        return Err("Invalid sealed pairing envelope.".to_owned());
    }
    let session_id = host_identifier(envelope.get("sessionId").and_then(Value::as_str).unwrap_or_default())?;
    let expires_at = peer_text(envelope.get("expiresAt"), 40)?;
    let kind = "aiden-manual-pairing-v1";
    let normalized = normalize_manual_pairing_code(code).map_err(|_| "Invalid setup code.".to_owned())?;
    let salt = decode_exact_b64url(envelope.get("salt"), 16)?;
    let key = hkdf_sha256(normalized.as_bytes(), &salt, format!("{kind}\n{session_id}").as_bytes(), 32);
    let result = (|| {
        let ct_text = peer_text(envelope.get("ciphertext"), 6000)?;
        let ciphertext = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&ct_text)
            .map_err(|_| "Invalid sealed pairing envelope.".to_owned())?;
        if ciphertext.len() > 4096 {
            return Err("Pairing payload too large.".to_owned());
        }
        let nonce_vec = decode_exact_b64url(envelope.get("nonce"), 12)?;
        let tag_vec = decode_exact_b64url(envelope.get("tag"), 16)?;
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&nonce_vec);
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&tag_vec);
        let aad = format!("{kind}\n{session_id}\n{expires_at}");
        let plaintext = open_aes_gcm(&key, &nonce, &ciphertext, &tag, aad.as_bytes())
            .map_err(|_| "Invalid setup code or corrupted envelope.".to_owned())?;
        let text = String::from_utf8(plaintext).map_err(|_| "Invalid pairing payload.".to_owned())?;
        let pairing = parse_peer_pairing(&text, now_ms)?;
        let expected_ok = match expected {
            PairingExpectation::Endpoint(ep) => pairing.trust.endpoint == ep,
            PairingExpectation::InstanceId(id) => pairing.instance_id == id,
        };
        if !expected_ok || pairing.expires_at != expires_at {
            return Err("Pairing endpoint mismatch.".to_owned());
        }
        Ok(pairing)
    })();
    drop(key);
    result
}

/// Opened credential grant from an approved connection request (`PeerPairingRequestGrant`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPairingRequestGrant {
    pub trust: PeerTrust,
    pub instance_id: String,
    pub device_id: String,
    pub credential: String,
    pub capabilities: Vec<String>,
    pub display_name: Option<String>,
}

/// Opens an approved connection-request envelope and validates the peer identity
/// (`openPeerPairingRequestGrant`).
pub fn open_peer_pairing_request_grant(
    envelope: &Value,
    request_id: &str,
    keys: &PairingRequestKeyPair,
    expected_endpoint: Option<&str>,
    expected_server_spki_sha256: &str,
) -> Result<PeerPairingRequestGrant, String> {
    let parsed_env: PairingRequestEnvelope =
        aiden_json::from_value(envelope.clone()).map_err(|_| "Invalid pairing grant.".to_owned())?;
    let mut plaintext = open_pairing_request_envelope(&parsed_env, request_id, &keys.public_key, &keys.private_key)
        .map_err(|_| "Invalid pairing grant.".to_owned())?;
    let result = (|| {
        let text = std::str::from_utf8(&plaintext).map_err(|_| "Invalid pairing grant.".to_owned())?;
        let value = aiden_remote_proto::strict_json::parse_remote_json(text, "pairing grant")
            .map_err(|_| "Invalid pairing grant.".to_owned())?;
        let grant = peer_record(&value)?;
        let trust = grant.get("trust").ok_or_else(|| "Invalid pairing grant.".to_owned()).and_then(peer_record)?;
        let exchange =
            grant.get("exchange").ok_or_else(|| "Invalid pairing grant.".to_owned()).and_then(peer_record)?;
        let mode = trust.get("mode").and_then(Value::as_str).unwrap_or_default();
        if grant.get("kind").and_then(Value::as_str) != Some("aiden-pairing-grant-v1")
            || grant.get("requestId").and_then(Value::as_str) != Some(request_id)
            || (mode != "private-ca" && mode != "system")
            || exchange.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
        {
            return Err("Invalid pairing grant.".to_owned());
        }
        let credential = peer_text(exchange.get("credential"), 43)?;
        if credential.len() != 43 || !credential.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err("Invalid pairing grant.".to_owned());
        }
        let ca_certificate_der_base64 =
            if mode == "private-ca" { Some(peer_text(trust.get("caCertificateDerBase64"), 8192)?) } else { None };
        let validated = validate_peer_trust(&PeerTrust {
            endpoint: peer_text(exchange.get("endpoint"), 2048)?,
            server_spki_sha256: peer_text(exchange.get("serverSpkiSha256"), 51)?,
            ca_certificate_der_base64,
        })?;
        if expected_endpoint.is_some_and(|ep| validated.endpoint != ep)
            || validated.server_spki_sha256 != expected_server_spki_sha256
        {
            return Err("The pairing identity did not match.".to_owned());
        }
        let display_name = match exchange.get("displayName") {
            None => None,
            Some(v) => Some(peer_display_name(Some(v))?),
        };
        Ok(PeerPairingRequestGrant {
            trust: validated,
            instance_id: host_identifier(exchange.get("instanceId").and_then(Value::as_str).unwrap_or_default())?,
            device_id: host_identifier(exchange.get("deviceId").and_then(Value::as_str).unwrap_or_default())?,
            credential,
            capabilities: peer_strings(exchange.get("capabilities"), PEER_MAX_CAPABILITIES)?,
            display_name,
        })
    })();
    plaintext.fill(0);
    result
}
