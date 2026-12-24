//! HKDF, AES-256-GCM, X25519, the manual pairing envelope, setup code, SPKI digest, scrypt
//! credential digests and constant-time compare.
//!
//! Ports the pure sealing primitives of `main/services/aiden-remote-sealed-envelope.ts`, the
//! manual pairing construction of `main/services/aiden-remote-pairing.ts` (setup code, HKDF key,
//! sealed `aiden-manual-pairing-v1` bootstrap) and the credential digests of
//! `main/services/aiden-remote-state.ts` (`fastLookupDigest`, scrypt N=32768 r=8 p=1, 32 bytes),
//! and the sealed push previews of `main/services/push/push-seal.ts`.
//! Nothing here touches the network or the file system, so every derivation is pinned by the
//! shared contract vectors (`protocol/aiden-remote/v1/fixtures`).
//!
//! Tier 3 headless crate owned by `w1-remote-foundation` (master plan section 2.2).

#![forbid(unsafe_code)]

mod aead;
mod b64;
mod credentials;
mod envelope;
mod error;
mod manual;
mod push_seal;
mod random;
mod x25519;

pub use aead::{AES_GCM_NONCE_BYTES, AES_GCM_TAG_BYTES, Sealed, hkdf_sha256, open_aes_gcm, seal_aes_gcm};
pub use b64::{decode_base64url_exact, encode_base64, encode_base64url};
pub use credentials::{
    CREDENTIAL_DIGEST_BYTES, constant_time_eq, credential_lookup_digest, derive_credential_digest, spki_pin,
    spki_pin_digest_bytes,
};
pub use envelope::{
    AIDEN_PAIRING_GRANT_KIND, AIDEN_PAIRING_REQUEST_ENVELOPE_KIND, MAX_PAIRING_GRANT_BYTES, MatchCodeInput,
    PAIRING_ENVELOPE_SALT_BYTES, PAIRING_NONCE_BYTES, PairingRequestEnvelope, PairingRequestNonce,
    is_pairing_request_id, open_pairing_request_envelope, open_pairing_request_envelope_value,
    pairing_request_commitment, pairing_request_match_code, seal_pairing_request_envelope,
};
pub use error::CryptoError;
pub use manual::{
    MANUAL_PAIRING_CODE_ALPHABET, MANUAL_PAIRING_CODE_CHARACTERS, MANUAL_PAIRING_KIND, MANUAL_PAIRING_NONCE_BYTES,
    MANUAL_PAIRING_SALT_BYTES, MAX_MANUAL_PAIRING_PAYLOAD_BYTES, ManualPairingBootstrap, ManualPairingKey,
    derive_manual_pairing_key, encode_crockford_base32, format_manual_pairing_code, generate_manual_pairing_code,
    normalize_manual_pairing_code, open_manual_pairing_bootstrap, seal_manual_pairing_bootstrap,
};
pub use push_seal::{
    PUSH_SEAL_KEY_BYTES, PUSH_SEAL_MAX_CHARS, PUSH_SEAL_MAX_PLAINTEXT_BYTES, PushPreview, PushUserInfo,
    open_push_preview, push_pairing_tag, seal_push_preview,
};
pub use random::{OsRandom, RandomSource, SeededRandom};
pub use x25519::{
    PairingRequestKeyPair, X25519_PUBLIC_KEY_BYTES, generate_pairing_request_key_pair,
    parse_pairing_request_public_key, x25519_shared_secret,
};
