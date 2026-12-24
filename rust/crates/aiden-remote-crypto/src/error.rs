//! One error type; messages are the TS `Error` messages, so logs and tests read the same.

/// Why a sealing, opening or derivation step refused its input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// `"Invalid AES-GCM key material."`
    #[error("Invalid AES-GCM key material.")]
    InvalidAesGcmKeyMaterial,
    /// AES-GCM authentication failed (wrong key, nonce, tag, ciphertext or additional data).
    #[error("Unsupported state or unable to authenticate data")]
    Authentication,
    /// `"Invalid server SPKI fingerprint."`
    #[error("Invalid server SPKI fingerprint.")]
    InvalidSpkiFingerprint,
    /// `"Invalid X25519 public key."`
    #[error("Invalid X25519 public key.")]
    InvalidX25519PublicKey,
    /// `"X25519 key agreement failed."` (including low-order peer keys).
    #[error("X25519 key agreement failed.")]
    X25519AgreementFailed,
    /// `"Invalid pairing request id."`
    #[error("Invalid pairing request id.")]
    InvalidPairingRequestId,
    /// `"Invalid <name>."` for a nonce (`host nonce`, `requester nonce`).
    #[error("Invalid {0}.")]
    InvalidNonce(&'static str),
    /// `"Invalid requester public key."`
    #[error("Invalid requester public key.")]
    InvalidRequesterPublicKey,
    /// `"Pairing grant payload is too large."` (also empty grants).
    #[error("Pairing grant payload is too large.")]
    GrantPayloadSize,
    /// `"Invalid sealed pairing grant."`
    #[error("Invalid sealed pairing grant.")]
    InvalidSealedGrant,
    /// `"Manual pairing code generation failed."`
    #[error("Manual pairing code generation failed.")]
    ManualCodeGeneration,
    /// `"The manual pairing code is invalid."` (`invalid_request`, HTTP 400 in TS).
    #[error("The manual pairing code is invalid.")]
    InvalidManualCode,
    /// `"Aiden Remote pairing payload is too large."` (also empty payloads).
    #[error("Aiden Remote pairing payload is too large.")]
    ManualPayloadSize,
    /// `"Invalid sealed pairing envelope."`
    #[error("Invalid sealed pairing envelope.")]
    InvalidManualEnvelope,
    /// `"Aiden Remote credential derivation failed."`
    #[error("Aiden Remote credential derivation failed.")]
    CredentialDerivation,
    /// `"Push preview key must be 32 bytes."`
    #[error("Push preview key must be 32 bytes.")]
    InvalidPushPreviewKey,
    /// `"Push preview plaintext exceeds 2048 bytes."`
    #[error("Push preview plaintext exceeds 2048 bytes.")]
    PushPreviewSize,
    /// The operating system's random source failed.
    #[error("The system random source is unavailable.")]
    Random,
}
