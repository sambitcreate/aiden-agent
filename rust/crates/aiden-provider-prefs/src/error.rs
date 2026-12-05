//! The error every fallible preference function raises: the TS `Error` message, verbatim.

/// A rejected preference or patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefsError(pub String);

impl PrefsError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for PrefsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PrefsError {}
