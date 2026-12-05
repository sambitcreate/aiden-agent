//! Pairing requests (revision 20): host commitment, six-digit match code and the X25519 +
//! HKDF + AES-GCM sealed grant envelope (`aiden-pairing-request-v1`).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::StaticSecret;

use crate::aead::{AES_GCM_NONCE_BYTES, AES_GCM_TAG_BYTES, hkdf_sha256, open_aes_gcm, seal_aes_gcm};
use crate::b64::{decode_base64url_canonical, decode_base64url_exact, encode_base64url};
use crate::credentials::spki_pin_digest_bytes;
use crate::x25519::{generate_pairing_request_key_pair, parse_pairing_request_public_key, x25519_shared_secret};
use crate::{CryptoError, RandomSource};

/// `AIDEN_PAIRING_REQUEST_ENVELOPE_KIND`.
pub const AIDEN_PAIRING_REQUEST_ENVELOPE_KIND: &str = "aiden-pairing-request-v1";
/// `AIDEN_PAIRING_GRANT_KIND`.
pub const AIDEN_PAIRING_GRANT_KIND: &str = "aiden-pairing-grant-v1";
const MATCH_CODE_LABEL: &str = "aiden-pairing-match-v1";
const COMMITMENT_LABEL: &str = "aiden-pairing-commit-v1";

/// Salt length of the sealed grant's HKDF.
pub const PAIRING_ENVELOPE_SALT_BYTES: usize = 16;
/// Host and requester nonce length.
pub const PAIRING_NONCE_BYTES: usize = 32;
/// Upper bound on a sealed pairing-request grant's plaintext.
pub const MAX_PAIRING_GRANT_BYTES: usize = 8_192;

/// `AIDEN_PAIRING_REQUEST_ID_PATTERN`: `pairreq_` plus 32 base64url characters.
pub fn is_pairing_request_id(value: &str) -> bool {
    value.len() == 40
        && value.starts_with("pairreq_")
        && value.bytes().skip(8).all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn require_request_id(request_id: &str) -> Result<&[u8], CryptoError> {
    if is_pairing_request_id(request_id) {
        Ok(request_id.as_bytes())
    } else {
        Err(CryptoError::InvalidPairingRequestId)
    }
}

/// A nonce given either as raw bytes or as its base64url text (`Buffer | string` in TS).
#[derive(Debug, Clone, Copy)]
pub enum PairingRequestNonce<'a> {
    /// Raw bytes.
    Bytes(&'a [u8]),
    /// Unpadded canonical base64url.
    Base64Url(&'a str),
}

impl<'a> From<&'a str> for PairingRequestNonce<'a> {
    fn from(value: &'a str) -> Self {
        Self::Base64Url(value)
    }
}

impl<'a> From<&'a [u8]> for PairingRequestNonce<'a> {
    fn from(value: &'a [u8]) -> Self {
        Self::Bytes(value)
    }
}

fn require_nonce(value: PairingRequestNonce<'_>, name: &'static str) -> Result<Vec<u8>, CryptoError> {
    let bytes = match value {
        PairingRequestNonce::Bytes(bytes) => Some(bytes.to_vec()),
        PairingRequestNonce::Base64Url(text) => decode_base64url_exact(text, PAIRING_NONCE_BYTES),
    };
    match bytes {
        Some(bytes) if bytes.len() == PAIRING_NONCE_BYTES => Ok(bytes),
        _ => Err(CryptoError::InvalidNonce(name)),
    }
}

/// `pairingRequestCommitment`: base64url of
/// SHA-256("aiden-pairing-commit-v1" ‖ 0x00 ‖ requestId ‖ hostNonce).
pub fn pairing_request_commitment<'a>(
    request_id: &str,
    host_nonce: impl Into<PairingRequestNonce<'a>>,
) -> Result<String, CryptoError> {
    let request_id = require_request_id(request_id)?;
    let host_nonce = require_nonce(host_nonce.into(), "host nonce")?;
    let mut hasher = Sha256::new();
    hasher.update(COMMITMENT_LABEL.as_bytes());
    hasher.update([0_u8]);
    hasher.update(request_id);
    hasher.update(&host_nonce);
    Ok(encode_base64url(&hasher.finalize()))
}

/// Inputs of [`pairing_request_match_code`].
#[derive(Debug, Clone, Copy)]
pub struct MatchCodeInput<'a> {
    /// Requester X25519 public key, base64url.
    pub requester_public_key: &'a str,
    /// The TLS pin the requester connected to (`sha256/<base64>`).
    pub server_spki_sha256: &'a str,
    /// `pairreq_…` id.
    pub request_id: &'a str,
    /// Requester nonce.
    pub requester_nonce: PairingRequestNonce<'a>,
    /// Host nonce.
    pub host_nonce: PairingRequestNonce<'a>,
}

/// `pairingRequestMatchCode`: the six-digit comparison code both screens show.
pub fn pairing_request_match_code(input: &MatchCodeInput<'_>) -> Result<String, CryptoError> {
    let public_key =
        parse_pairing_request_public_key(input.requester_public_key).ok_or(CryptoError::InvalidRequesterPublicKey)?;
    let spki = spki_pin_digest_bytes(input.server_spki_sha256)?;
    let request_id = require_request_id(input.request_id)?;
    let requester_nonce = require_nonce(input.requester_nonce, "requester nonce")?;
    let host_nonce = require_nonce(input.host_nonce, "host nonce")?;
    let mut hasher = Sha256::new();
    hasher.update(MATCH_CODE_LABEL.as_bytes());
    hasher.update([0_u8]);
    hasher.update(public_key);
    hasher.update(spki);
    hasher.update(request_id);
    hasher.update(&requester_nonce);
    hasher.update(&host_nonce);
    let digest = hasher.finalize();
    let mut head = [0_u8; 8];
    head.copy_from_slice(&digest[..8]);
    Ok(format!("{:06}", u64::from_be_bytes(head) % 1_000_000))
}

/// `AidenPairingRequestEnvelope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingRequestEnvelope {
    /// Always [`AIDEN_PAIRING_REQUEST_ENVELOPE_KIND`].
    pub kind: String,
    /// Always 1.
    pub protocol_version: u8,
    /// `pairreq_…`.
    pub request_id: String,
    /// ISO timestamp, bound as additional data.
    pub expires_at: String,
    /// The host's ephemeral X25519 public key, base64url.
    pub host_public_key: String,
    /// HKDF salt, base64url.
    pub salt: String,
    /// AES-GCM nonce, base64url.
    pub nonce: String,
    /// Ciphertext, base64url.
    pub ciphertext: String,
    /// AES-GCM tag, base64url.
    pub tag: String,
}

fn envelope_info(request_id: &str, requester_public_key: &str, host_public_key: &str) -> String {
    format!("{AIDEN_PAIRING_REQUEST_ENVELOPE_KIND}\n{request_id}\n{requester_public_key}\n{host_public_key}")
}

fn envelope_additional_data(request_id: &str, expires_at: &str) -> String {
    format!("{AIDEN_PAIRING_REQUEST_ENVELOPE_KIND}\n{request_id}\n{expires_at}")
}

/// `sealPairingRequestEnvelope`: seal `plaintext` to the requester's X25519 key under a fresh
/// host ephemeral key.
pub fn seal_pairing_request_envelope(
    request_id: &str,
    expires_at: &str,
    requester_public_key: &str,
    plaintext: &[u8],
    random: &dyn RandomSource,
) -> Result<PairingRequestEnvelope, CryptoError> {
    require_request_id(request_id)?;
    let requester_key =
        parse_pairing_request_public_key(requester_public_key).ok_or(CryptoError::InvalidRequesterPublicKey)?;
    if plaintext.is_empty() || plaintext.len() > MAX_PAIRING_GRANT_BYTES {
        return Err(CryptoError::GrantPayloadSize);
    }
    let ephemeral = generate_pairing_request_key_pair(random)?;
    let shared = x25519_shared_secret(&ephemeral.private_key, &requester_key)?;
    let salt = random.bytes(PAIRING_ENVELOPE_SALT_BYTES)?;
    let nonce = random.bytes(AES_GCM_NONCE_BYTES)?;
    let key = hkdf_sha256(
        shared.as_ref(),
        &salt,
        envelope_info(request_id, requester_public_key, &ephemeral.public_key).as_bytes(),
        32,
    );
    drop(shared);
    let sealed = seal_aes_gcm(&key, &nonce, plaintext, envelope_additional_data(request_id, expires_at).as_bytes())?;
    Ok(PairingRequestEnvelope {
        kind: AIDEN_PAIRING_REQUEST_ENVELOPE_KIND.to_owned(),
        protocol_version: 1,
        request_id: request_id.to_owned(),
        expires_at: expires_at.to_owned(),
        host_public_key: ephemeral.public_key,
        salt: encode_base64url(&salt),
        nonce: encode_base64url(&nonce),
        ciphertext: encode_base64url(&sealed.ciphertext),
        tag: encode_base64url(&sealed.tag),
    })
}

const ENVELOPE_KEYS: [&str; 9] =
    ["kind", "protocolVersion", "requestId", "expiresAt", "hostPublicKey", "salt", "nonce", "ciphertext", "tag"];

/// `openPairingRequestEnvelope` over an untyped JSON value: exactly the nine envelope keys, then
/// the typed checks of [`open_pairing_request_envelope`].
pub fn open_pairing_request_envelope_value(
    value: &serde_json::Value,
    request_id: &str,
    public_key: &str,
    private_key: &StaticSecret,
) -> Result<Vec<u8>, CryptoError> {
    let record = value.as_object().ok_or(CryptoError::InvalidSealedGrant)?;
    if record.len() != ENVELOPE_KEYS.len() || record.keys().any(|key| !ENVELOPE_KEYS.contains(&key.as_str())) {
        return Err(CryptoError::InvalidSealedGrant);
    }
    if record.get("protocolVersion").and_then(serde_json::Value::as_f64) != Some(1.0) {
        return Err(CryptoError::InvalidSealedGrant);
    }
    let text = |key: &str| record.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
    let envelope = PairingRequestEnvelope {
        kind: text("kind").ok_or(CryptoError::InvalidSealedGrant)?,
        protocol_version: 1,
        request_id: text("requestId").ok_or(CryptoError::InvalidSealedGrant)?,
        expires_at: text("expiresAt").ok_or(CryptoError::InvalidSealedGrant)?,
        host_public_key: text("hostPublicKey").ok_or(CryptoError::InvalidSealedGrant)?,
        salt: text("salt").ok_or(CryptoError::InvalidSealedGrant)?,
        nonce: text("nonce").ok_or(CryptoError::InvalidSealedGrant)?,
        ciphertext: text("ciphertext").ok_or(CryptoError::InvalidSealedGrant)?,
        tag: text("tag").ok_or(CryptoError::InvalidSealedGrant)?,
    };
    open_pairing_request_envelope(&envelope, request_id, public_key, private_key)
}

/// `openPairingRequestEnvelope`: authenticate and decrypt with the requester's private key.
/// Fails on any shape, binding or authentication problem with "Invalid sealed pairing grant.".
pub fn open_pairing_request_envelope(
    envelope: &PairingRequestEnvelope,
    request_id: &str,
    public_key: &str,
    private_key: &StaticSecret,
) -> Result<Vec<u8>, CryptoError> {
    let invalid = || CryptoError::InvalidSealedGrant;
    if envelope.kind != AIDEN_PAIRING_REQUEST_ENVELOPE_KIND
        || envelope.protocol_version != 1
        || envelope.request_id != request_id
        || envelope.expires_at.encode_utf16().count() > 40
        || envelope.ciphertext.is_empty()
        || !envelope.ciphertext.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid());
    }
    let host_public_key = parse_pairing_request_public_key(&envelope.host_public_key).ok_or_else(invalid)?;
    let salt = decode_base64url_exact(&envelope.salt, PAIRING_ENVELOPE_SALT_BYTES).ok_or_else(invalid)?;
    let nonce = decode_base64url_exact(&envelope.nonce, AES_GCM_NONCE_BYTES).ok_or_else(invalid)?;
    let tag = decode_base64url_exact(&envelope.tag, AES_GCM_TAG_BYTES).ok_or_else(invalid)?;
    let ciphertext = decode_base64url_canonical(&envelope.ciphertext).ok_or_else(invalid)?;
    if ciphertext.is_empty() || ciphertext.len() > MAX_PAIRING_GRANT_BYTES {
        return Err(invalid());
    }
    let shared = x25519_shared_secret(private_key, &host_public_key)?;
    let key = hkdf_sha256(
        shared.as_ref(),
        &salt,
        envelope_info(request_id, public_key, &envelope.host_public_key).as_bytes(),
        32,
    );
    drop(shared);
    open_aes_gcm(&key, &nonce, &ciphertext, &tag, envelope_additional_data(request_id, &envelope.expires_at).as_bytes())
        .map_err(|_| invalid())
}
