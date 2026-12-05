//! HKDF-SHA256 and AES-256-GCM with a detached 16-byte tag (`hkdfSha256`, `sealAesGcm`,
//! `openAesGcm`).

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::CryptoError;

/// AES-GCM nonce length.
pub const AES_GCM_NONCE_BYTES: usize = 12;
/// AES-GCM tag length.
pub const AES_GCM_TAG_BYTES: usize = 16;

/// `hkdfSync("sha256", ikm, salt, info, length)`.
pub fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], length: usize) -> Zeroizing<Vec<u8>> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut okm = Zeroizing::new(vec![0_u8; length]);
    // Lengths up to 255 * 32 bytes always expand; every caller asks for 32.
    if hkdf.expand(info, &mut okm).is_err() {
        okm.clear();
    }
    okm
}

/// AES-256-GCM output with the tag split off, as Node's `cipher.getAuthTag()` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// Ciphertext, the same length as the plaintext.
    pub ciphertext: Vec<u8>,
    /// 16-byte authentication tag.
    pub tag: Vec<u8>,
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, CryptoError> {
    Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::InvalidAesGcmKeyMaterial)
}

/// `sealAesGcm(key, nonce, plaintext, additionalData)`.
pub fn seal_aes_gcm(key: &[u8], nonce: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Sealed, CryptoError> {
    if key.len() != 32 || nonce.len() != AES_GCM_NONCE_BYTES {
        return Err(CryptoError::InvalidAesGcmKeyMaterial);
    }
    let nonce = Nonce::try_from(nonce).map_err(|_| CryptoError::InvalidAesGcmKeyMaterial)?;
    let mut out = cipher(key)?
        .encrypt(&nonce, Payload { msg: plaintext, aad })
        .map_err(|_| CryptoError::InvalidAesGcmKeyMaterial)?;
    let tag = out.split_off(out.len() - AES_GCM_TAG_BYTES);
    Ok(Sealed { ciphertext: out, tag })
}

/// `openAesGcm(key, nonce, ciphertext, tag, additionalData)`: fails on any authentication
/// failure and never returns unauthenticated bytes.
pub fn open_aes_gcm(
    key: &[u8],
    nonce: &[u8],
    ciphertext: &[u8],
    tag: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if key.len() != 32 || nonce.len() != AES_GCM_NONCE_BYTES || tag.len() != AES_GCM_TAG_BYTES {
        return Err(CryptoError::InvalidAesGcmKeyMaterial);
    }
    let nonce = Nonce::try_from(nonce).map_err(|_| CryptoError::InvalidAesGcmKeyMaterial)?;
    let mut combined = Vec::with_capacity(ciphertext.len() + tag.len());
    combined.extend_from_slice(ciphertext);
    combined.extend_from_slice(tag);
    cipher(key)?.decrypt(&nonce, Payload { msg: &combined, aad }).map_err(|_| CryptoError::Authentication)
}
