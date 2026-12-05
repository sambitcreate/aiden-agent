//! Identity errors; messages are the TS `Error` messages where TS has one.

/// Why the TLS identity could not be loaded, created or renewed.
#[derive(Debug, thiserror::Error)]
pub enum TlsIdentityError {
    /// `"Aiden Remote TLS identity directory must be absolute."`
    #[error("Aiden Remote TLS identity directory must be absolute.")]
    RelativeDirectory,
    /// `"Aiden Remote <label> identity is incomplete; refusing to rotate it implicitly."`
    #[error("Aiden Remote {0} identity is incomplete; refusing to rotate it implicitly.")]
    Incomplete(&'static str),
    /// `"Aiden Remote certificate authority identity is invalid."`
    #[error("Aiden Remote certificate authority identity is invalid.")]
    InvalidCertificateAuthority,
    /// A key file is not a P-256 SEC1 (or PKCS#8) private key.
    #[error("Aiden Remote {0} key is invalid.")]
    InvalidKey(&'static str),
    /// A certificate file is not one PEM X.509 certificate.
    #[error("Aiden Remote {0} certificate is invalid.")]
    InvalidCertificate(&'static str),
    /// Certificate issuance failed.
    #[error("Aiden Remote certificate issuance failed: {0}")]
    Issue(String),
    /// The rustls server configuration refused the identity.
    #[error("Aiden Remote TLS configuration failed: {0}")]
    Tls(String),
    /// A file system operation failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl TlsIdentityError {
    pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }
}
