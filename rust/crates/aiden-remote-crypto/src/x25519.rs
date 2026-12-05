//! X25519 key pairs and agreement that refuses low-order peer keys.

use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::b64::{decode_base64url_exact, encode_base64url};
use crate::{CryptoError, RandomSource};

/// Raw X25519 public key length.
pub const X25519_PUBLIC_KEY_BYTES: usize = 32;

/// `AidenPairingRequestKeyPair`: the public key as unpadded base64url (43 characters) and the
/// private key (zeroized on drop).
pub struct PairingRequestKeyPair {
    /// Raw 32-byte X25519 public key, unpadded base64url.
    pub public_key: String,
    /// The private key.
    pub private_key: StaticSecret,
}

impl std::fmt::Debug for PairingRequestKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingRequestKeyPair").field("public_key", &self.public_key).finish_non_exhaustive()
    }
}

/// `generatePairingRequestKeyPair()`.
pub fn generate_pairing_request_key_pair(random: &dyn RandomSource) -> Result<PairingRequestKeyPair, CryptoError> {
    let mut seed = Zeroizing::new([0_u8; 32]);
    random.fill(seed.as_mut())?;
    let private_key = StaticSecret::from(*seed);
    let public_key = encode_base64url(PublicKey::from(&private_key).as_bytes());
    Ok(PairingRequestKeyPair { public_key, private_key })
}

/// `parsePairingRequestPublicKey`: a 32-byte X25519 public key as unpadded canonical base64url,
/// rejecting the all-zero point.
pub fn parse_pairing_request_public_key(value: &str) -> Option<[u8; 32]> {
    if value.len() != 43 {
        return None;
    }
    let bytes = decode_base64url_exact(value, X25519_PUBLIC_KEY_BYTES)?;
    if bytes.iter().all(|b| *b == 0) {
        return None;
    }
    bytes.try_into().ok()
}

/// `x25519SharedSecret`: agreement that refuses low-order peer keys (an all-zero secret).
pub fn x25519_shared_secret(
    private_key: &StaticSecret,
    peer_public_key: &[u8],
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let peer: [u8; 32] = peer_public_key.try_into().map_err(|_| CryptoError::InvalidX25519PublicKey)?;
    let shared = private_key.diffie_hellman(&PublicKey::from(peer));
    let bytes = Zeroizing::new(shared.to_bytes());
    if bytes.iter().all(|b| *b == 0) {
        return Err(CryptoError::X25519AgreementFailed);
    }
    Ok(bytes)
}
