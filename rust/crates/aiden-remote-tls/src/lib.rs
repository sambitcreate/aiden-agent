//! Load Electron's SEC1 CA/leaf identity, renew the leaf with the same key (same SPKI pin) and
//! build the rustls `ServerConfig`.
//!
//! Ports `main/services/aiden-remote-tls-identity.ts`. The identity lives in one owner-only
//! directory (`0700`) as four owner-only files (`0600`): `ca-key.pem`, `ca-certificate.pem`,
//! `server-key.pem` and `server-certificate.pem`. Keys are SEC1 `EC PRIVATE KEY` PEMs on P-256,
//! exactly what Electron's `openssl ecparam -genkey -noout` writes, so the Rust host loads an
//! Electron identity in place and the SPKI pin paired phones hold never changes.
//!
//! The three TS renewal triggers are kept, and each keeps its key:
//! - the leaf is within `renew_before_ms` (7 days) of expiry, or not yet valid;
//! - the leaf no longer covers the current LAN hostnames (a renamed computer);
//! - the CA certificate needs renewal (same rule as the leaf).
//!
//! Certificates are issued with `rcgen` reproducing the openssl profile (subject, SAN,
//! basicConstraints, keyUsage, EKU `serverAuth`, validity). A renewal keeps the subject and
//! authority key identifiers of the certificates it replaces, so clients that build a path by
//! key identifier see the same chain shape as before.
//!
//! Tier 3 headless crate owned by `w1-remote-foundation` (master plan section 2.2).

#![forbid(unsafe_code)]

mod cert;
mod error;
mod identity;
mod probe;
mod server;

pub use cert::{ParsedCertificate, certificate_covers_hostnames, key_spki_pin, parse_certificate_pem, spki_pin_of_der};
pub use error::TlsIdentityError;
pub use identity::{
    CA_CERTIFICATE_DAYS, CERTIFICATE_DAYS, IdentityChanges, IdentityPaths, RENEW_BEFORE_MS, TlsIdentity,
    TlsIdentityOptions, load_or_create_tls_identity, load_or_create_tls_identity_with_changes, validated_hostnames,
};
pub use probe::{
    ProbeFailure, TLS_PROBE_TIMEOUT_MS, TlsEndpointError, TlsEndpointErrorCode, classify_tls_endpoint_failure,
    fetch_tls_server_spki_sha256, validate_tls_endpoint,
};
pub use server::{ring_provider, server_config};
