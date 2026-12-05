//! One error type for the crate. Messages that TS callers or tests read are kept verbatim.

/// Why a secrets operation failed. Display strings never contain a secret.
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    /// The OS encryption service is unavailable (the `secureStorageUnavailableMessage` copy, plus
    /// any suffix the caller adds).
    #[error("{0}")]
    Unavailable(String),
    /// Electron's `safeStorage.decryptString` failure.
    #[error("Error while decrypting the ciphertext provided to safeStorage.decryptString.")]
    Decrypt,
    /// Electron's `safeStorage.encryptString` failure.
    #[error("Error while encrypting the text provided to safeStorage.encryptString.")]
    Encrypt,
    /// An operation was cancelled through its [`crate::AbortSignal`] (`AbortError`).
    #[error("This operation was aborted")]
    Aborted,
    /// A TS error message, verbatim.
    #[error("{0}")]
    Message(String),
    /// A filesystem failure.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl SecretsError {
    /// A [`SecretsError::Message`].
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// Whether this is `ENOENT`.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    /// Whether this is an `AbortError`.
    pub fn is_abort(&self) -> bool {
        matches!(self, Self::Aborted)
    }
}
