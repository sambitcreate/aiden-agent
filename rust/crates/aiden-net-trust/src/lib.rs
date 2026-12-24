//! Copied from opencode-rune `crates/net-trust` (MIT, see rust/THIRD_PARTY_NOTICES.md); adapted
//! only in its crate name and the WebSocket client builder (ring provider, master plan 2.3).
//!
//! The certificate check of every HTTPS request and `wss://` socket the app makes: webpki
//! against the union of the roots compiled into the app (Mozilla's, `webpki-root-certs`) and the
//! roots in the operating system's store (`rustls-native-certs`: Windows' ROOT store, macOS'
//! keychain trust settings, the distribution's bundle on Linux).
//!
//! A network that inspects TLS with its own root installed in the system store (a company's)
//! then works, as it does in Desktop's Chromium, where the compiled-in list alone refused it as an
//! unknown issuer. Nothing the compiled-in list accepts is refused (the union contains it), and
//! no revocation is fetched online (as before), so no first connection waits on a revocation
//! server that a network drops.
//!
//! The store is read once per process, on the first agent or socket configured for `https`:
//! never for an agent of a plain `http://` base ([`agent_config_for`]), so the local server's
//! agents at launch read nothing.
//!
//! Every ureq agent starts from [`agent_config`] or [`agent_config_for`]
//! (`scripts/guardrails/net-trust.mjs` fails a `ureq::Agent::config_builder()` or a default agent
//! anywhere else), and a WebSocket's TLS takes [`rustls_client_config`].
//!
//! No agent reads proxy variables (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY`): ureq would read
//! them from the process environment behind the app's `EnvSnapshot`, send provider keys through
//! whatever proxy they name, and break the SSRF-pinned resolver of `aiden-web` (it would answer
//! the proxy lookup with the target's address). Every builder here sets `.proxy(None)`.

#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod bounded_body;

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, OnceLock};

#[cfg(not(target_arch = "wasm32"))]
pub use bounded_body::{BoundedBodyError, read_bounded_body, read_bounded_body_until, read_bounded_text};

/// A ureq agent's configuration that checks certificates against the compiled-in roots and the
/// operating system's; the caller adds its timeouts and the rest. Its first call in the process
/// reads the operating system's store: for an agent that may only ever talk to a plain `http://`
/// base, use [`agent_config_for`].
#[cfg(not(target_arch = "wasm32"))]
pub fn agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder().tls_config(tls_config()).proxy(None)
}

/// [`agent_config`] for an agent whose requests all go to `base`: a plain `http://` base (the
/// local server) has no TLS, so its configuration reads no certificate store.
#[cfg(not(target_arch = "wasm32"))]
pub fn agent_config_for(base: &str) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    if base.starts_with("http://") { ureq::Agent::config_builder().proxy(None) } else { agent_config() }
}

/// A page's requests: the browser checks their certificates itself.
#[cfg(target_arch = "wasm32")]
pub fn agent_config() -> ureq_web::Config {
    ureq_web::Agent::config_builder()
}

/// A page's requests: the browser checks their certificates itself.
#[cfg(target_arch = "wasm32")]
pub fn agent_config_for(_base: &str) -> ureq_web::Config {
    ureq_web::Agent::config_builder()
}

/// A ureq agent's configuration with the compiled-in roots alone: what every request checked
/// with before this crate. Only the updater's fallback takes it ([`is_certificate_refusal`]): a
/// build whose update check failed where the build before it passed could never fetch the build
/// that repairs it.
#[cfg(not(target_arch = "wasm32"))]
pub fn builtin_agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::WebPki).build())
        .proxy(None)
}

/// A page's requests: the browser checks their certificates itself.
#[cfg(target_arch = "wasm32")]
pub fn builtin_agent_config() -> ureq_web::Config {
    ureq_web::Agent::config_builder()
}

/// Whether a request failed in its TLS handshake (the certificate check refused the server, or
/// the handshake itself failed), rather than on the network or in HTTP.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_certificate_refusal(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Rustls(_) => true,
        // ureq's rustls transport reports the handshake as the stream's error, the rustls error inside.
        ureq::Error::Io(io) => io.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()),
        _ => false,
    }
}

/// A page's requests have no TLS of their own.
#[cfg(target_arch = "wasm32")]
pub fn is_certificate_refusal(_: &ureq_web::Error) -> bool {
    false
}

/// ureq's TLS settings: the compiled-in roots and the operating system's.
#[cfg(not(target_arch = "wasm32"))]
pub fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::Specific(roots())).build()
}

/// A rustls client configuration with the same roots, for a WebSocket's own TLS
/// (`tungstenite::Connector::Rustls`). Made once.
#[cfg(not(target_arch = "wasm32"))]
pub fn rustls_client_config() -> Option<Arc<rustls::ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut store = rustls::RootCertStore::empty();
            store.add_parsable_certificates(
                roots().iter().map(|c| rustls::pki_types::CertificateDer::from(c.der()).into_owned()),
            );
            // Aiden adaptation (master plan 2.3): the ring provider explicitly, so no code path
            // depends on a process-default rustls provider.
            let config = rustls::ClientConfig::builder_with_provider(ring_provider().into())
                .with_safe_default_protocol_versions()
                .ok()?;
            Some(Arc::new(config.with_root_certificates(store).with_no_client_auth()))
        })
        .clone()
}

/// The compiled-in roots, then the operating system store's: read once per process. A store that
/// can't be read (or a Linux system without a bundle) leaves the compiled-in roots, as before.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::disallowed_methods,
    reason = "verbatim opencode-rune timing log of the one-time store read (arch-check allowlist)"
)]
fn roots() -> Arc<Vec<ureq::tls::Certificate<'static>>> {
    static ROOTS: OnceLock<Arc<Vec<ureq::tls::Certificate<'static>>>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let builtin = webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned());
            let started = std::time::Instant::now();
            let system = rustls_native_certs::load_native_certs().certs;
            eprintln!(
                "net-trust: read {} roots from the system store in {} us",
                system.len(),
                started.elapsed().as_micros()
            );
            Arc::new(
                builtin.chain(system.iter().map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned())).collect(),
            )
        })
        .clone()
}

/// Compiled-in and operating-system root certificates for rustls verifiers.
#[cfg(not(target_arch = "wasm32"))]
pub fn root_cert_store() -> Arc<rustls::RootCertStore> {
    static STORE: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let mut store = rustls::RootCertStore::empty();
            store.add_parsable_certificates(
                roots().iter().map(|c| rustls::pki_types::CertificateDer::from(c.der()).into_owned()),
            );
            Arc::new(store)
        })
        .clone()
}

/// Aiden adaptation: the one rustls crypto provider of the workspace (master plan 2.3). rustls
/// 0.23.48 deprecated the ring constructor (no post-quantum key exchange); ring stays the choice
/// until the workspace may link aws-lc-rs, so the deprecation is accepted here only.
#[cfg(not(target_arch = "wasm32"))]
#[allow(deprecated, reason = "ring is the workspace's only rustls provider; aws-lc-rs is never linked")]
pub fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
