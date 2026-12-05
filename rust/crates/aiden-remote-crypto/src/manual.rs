//! Manual pairing: the 100-bit Crockford Base32 setup code (five groups of four) and the
//! HKDF-SHA256 → AES-256-GCM sealed `aiden-manual-pairing-v1` bootstrap.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::aead::{hkdf_sha256, open_aes_gcm, seal_aes_gcm};
use crate::b64::{decode_base64url_canonical, decode_base64url_exact, encode_base64url};
use crate::{CryptoError, RandomSource};

/// Characters in a setup code (without separators).
pub const MANUAL_PAIRING_CODE_CHARACTERS: usize = 20;
/// Crockford Base32 alphabet (no I, L, O, U).
pub const MANUAL_PAIRING_CODE_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Envelope kind.
pub const MANUAL_PAIRING_KIND: &str = "aiden-manual-pairing-v1";
/// HKDF salt length.
pub const MANUAL_PAIRING_SALT_BYTES: usize = 16;
/// AES-GCM nonce length.
pub const MANUAL_PAIRING_NONCE_BYTES: usize = 12;
/// Upper bound on the sealed pairing payload.
pub const MAX_MANUAL_PAIRING_PAYLOAD_BYTES: usize = 4_096;

/// `encodeCrockfordBase32(bytes, characters)`.
pub fn encode_crockford_base32(bytes: &[u8], characters: usize) -> Result<String, CryptoError> {
    let alphabet = MANUAL_PAIRING_CODE_ALPHABET.as_bytes();
    let mut bits = 0_u32;
    let mut value = 0_u32;
    let mut result = String::with_capacity(characters);
    for byte in bytes {
        value = (value << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 && result.len() < characters {
            bits -= 5;
            result.push(char::from(alphabet[((value >> bits) & 31) as usize]));
            value &= (1 << bits) - 1;
        }
    }
    if result.len() < characters && bits > 0 {
        result.push(char::from(alphabet[((value << (5 - bits)) & 31) as usize]));
    }
    if result.len() != characters {
        return Err(CryptoError::ManualCodeGeneration);
    }
    Ok(result)
}

/// A fresh 20-character setup code from 13 random bytes (`begin()` in TS).
pub fn generate_manual_pairing_code(random: &dyn RandomSource) -> Result<String, CryptoError> {
    let bytes = Zeroizing::new(random.bytes(13)?);
    encode_crockford_base32(&bytes, MANUAL_PAIRING_CODE_CHARACTERS)
}

/// `formatAidenManualPairingCode`: groups of four joined by `-`.
pub fn format_manual_pairing_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    if chars.is_empty() {
        return code.to_owned();
    }
    chars.chunks(4).map(|group| group.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

/// `normalizeAidenManualPairingCode`: drop spaces and dashes, uppercase, and require 20
/// alphabet characters.
pub fn normalize_manual_pairing_code(value: &str) -> Result<String, CryptoError> {
    let normalized: String = value.chars().filter(|c| *c != ' ' && *c != '-').collect::<String>().to_uppercase();
    if normalized.chars().count() != MANUAL_PAIRING_CODE_CHARACTERS
        || normalized.chars().any(|c| !MANUAL_PAIRING_CODE_ALPHABET.contains(c))
    {
        return Err(CryptoError::InvalidManualCode);
    }
    Ok(normalized)
}

/// The derived 32-byte manual pairing key (zeroized on drop).
pub type ManualPairingKey = Zeroizing<Vec<u8>>;

/// `deriveManualPairingKey(code, salt, sessionId)`: HKDF-SHA256 over the ASCII code with info
/// `aiden-manual-pairing-v1\n<sessionId>`.
pub fn derive_manual_pairing_key(code: &str, salt: &[u8], session_id: &str) -> ManualPairingKey {
    hkdf_sha256(code.as_bytes(), salt, format!("{MANUAL_PAIRING_KIND}\n{session_id}").as_bytes(), 32)
}

fn additional_data(session_id: &str, expires_at: &str) -> String {
    format!("{MANUAL_PAIRING_KIND}\n{session_id}\n{expires_at}")
}

/// `AidenRemoteManualPairingBootstrap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManualPairingBootstrap {
    /// Always [`MANUAL_PAIRING_KIND`].
    pub kind: String,
    /// Always 1.
    pub protocol_version: u8,
    /// `pairing_…`.
    pub session_id: String,
    /// ISO timestamp, bound as additional data.
    pub expires_at: String,
    /// HKDF salt, base64url.
    pub salt: String,
    /// AES-GCM nonce, base64url.
    pub nonce: String,
    /// Ciphertext, base64url.
    pub ciphertext: String,
    /// AES-GCM tag, base64url.
    pub tag: String,
}

/// `sealManualPayload`: seal the pairing payload JSON under the window's manual key.
pub fn seal_manual_pairing_bootstrap(
    key: &[u8],
    salt: &[u8],
    session_id: &str,
    expires_at: &str,
    payload: &str,
    random: &dyn RandomSource,
) -> Result<ManualPairingBootstrap, CryptoError> {
    let plaintext = payload.as_bytes();
    if plaintext.is_empty() || plaintext.len() > MAX_MANUAL_PAIRING_PAYLOAD_BYTES {
        return Err(CryptoError::ManualPayloadSize);
    }
    let nonce = random.bytes(MANUAL_PAIRING_NONCE_BYTES)?;
    let sealed = seal_aes_gcm(key, &nonce, plaintext, additional_data(session_id, expires_at).as_bytes())?;
    Ok(ManualPairingBootstrap {
        kind: MANUAL_PAIRING_KIND.to_owned(),
        protocol_version: 1,
        session_id: session_id.to_owned(),
        expires_at: expires_at.to_owned(),
        salt: encode_base64url(salt),
        nonce: encode_base64url(&nonce),
        ciphertext: encode_base64url(&sealed.ciphertext),
        tag: encode_base64url(&sealed.tag),
    })
}

/// The client half (`decryptPeerPairing` crypto): normalize the typed code, derive the key and
/// open the bootstrap. Returns the payload bytes; the caller parses and binds them.
pub fn open_manual_pairing_bootstrap(bootstrap: &ManualPairingBootstrap, code: &str) -> Result<Vec<u8>, CryptoError> {
    let invalid = || CryptoError::InvalidManualEnvelope;
    if bootstrap.kind != MANUAL_PAIRING_KIND || bootstrap.protocol_version != 1 {
        return Err(invalid());
    }
    let code = normalize_manual_pairing_code(code)?;
    let salt = decode_base64url_exact(&bootstrap.salt, MANUAL_PAIRING_SALT_BYTES).ok_or_else(invalid)?;
    let key = derive_manual_pairing_key(&code, &salt, &bootstrap.session_id);
    let nonce = decode_base64url_exact(&bootstrap.nonce, MANUAL_PAIRING_NONCE_BYTES).ok_or_else(invalid)?;
    let tag = decode_base64url_exact(&bootstrap.tag, crate::AES_GCM_TAG_BYTES).ok_or_else(invalid)?;
    let ciphertext = decode_base64url_canonical(&bootstrap.ciphertext).ok_or_else(invalid)?;
    if ciphertext.len() > MAX_MANUAL_PAIRING_PAYLOAD_BYTES {
        return Err(CryptoError::ManualPayloadSize);
    }
    open_aes_gcm(
        &key,
        &nonce,
        &ciphertext,
        &tag,
        additional_data(&bootstrap.session_id, &bootstrap.expires_at).as_bytes(),
    )
}
