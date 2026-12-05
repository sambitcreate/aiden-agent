//! SPKI pins, credential digests (fast SHA-256 lookup + scrypt) and constant-time compare.

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::CryptoError;
use crate::b64::{decode_base64_canonical, encode_base64, encode_base64url};

/// Length of a scrypt credential digest.
pub const CREDENTIAL_DIGEST_BYTES: usize = 32;

/// `sha256/<base64(sha256(SPKI DER))>`: the pin paired clients hold.
pub fn spki_pin(spki_der: &[u8]) -> String {
    format!("sha256/{}", encode_base64(&Sha256::digest(spki_der)))
}

/// `spkiDigestBytes`: the raw 32-byte digest from the `sha256/<base64>` pin form.
pub fn spki_pin_digest_bytes(pin: &str) -> Result<[u8; 32], CryptoError> {
    let encoded = pin.strip_prefix("sha256/").ok_or(CryptoError::InvalidSpkiFingerprint)?;
    // /^sha256\/[A-Za-z0-9+/]{43}=$/
    let body_ok = encoded.len() == 44
        && encoded.ends_with('=')
        && encoded.bytes().take(43).all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !body_ok {
        return Err(CryptoError::InvalidSpkiFingerprint);
    }
    // Node decodes non-canonical trailing bits leniently; the pin is always produced by
    // `spki_pin`, so the canonical form is required here and differs only for forged input.
    let bytes = decode_base64_canonical(encoded).ok_or(CryptoError::InvalidSpkiFingerprint)?;
    bytes.try_into().map_err(|_| CryptoError::InvalidSpkiFingerprint)
}

/// `fastLookupDigest`: base64url SHA-256 of the bearer credential, used to find the device
/// before the expensive scrypt check.
pub fn credential_lookup_digest(credential: &str) -> String {
    encode_base64url(&Sha256::digest(credential.as_bytes()))
}

/// `deriveCredentialDigest`: scrypt(credential, salt, N=32768, r=8, p=1) to 32 bytes.
pub fn derive_credential_digest(credential: &str, salt: &[u8]) -> Result<[u8; CREDENTIAL_DIGEST_BYTES], CryptoError> {
    let params = scrypt::Params::new(15, 8, 1).map_err(|_| CryptoError::CredentialDerivation)?;
    let mut out = [0_u8; CREDENTIAL_DIGEST_BYTES];
    scrypt::scrypt(credential.as_bytes(), salt, &params, &mut out).map_err(|_| CryptoError::CredentialDerivation)?;
    Ok(out)
}

/// `timingSafeEqual` with the length check TS does first (`left.length === right.length`).
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && bool::from(left.ct_eq(right))
}
