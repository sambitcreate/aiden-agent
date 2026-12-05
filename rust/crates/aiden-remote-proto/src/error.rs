//! The crate's one error: the TS `Error` message, verbatim, so callers and tests compare the
//! same words the TS parsers throw.

/// A contract violation, carrying the TS parser's message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ProtoError(pub String);

impl ProtoError {
    /// Build from any message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The message.
    pub fn message(&self) -> &str {
        &self.0
    }
}

/// Shorthand for an `Err(ProtoError)`.
pub(crate) fn fail<T>(message: impl Into<String>) -> Result<T, ProtoError> {
    Err(ProtoError::new(message))
}
