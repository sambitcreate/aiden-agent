//! The rustls server configuration for the LAN listener: leaf + CA chain and the server key,
//! with the ring provider passed explicitly (master plan 2.3), never a process default.

use std::sync::Arc;

use p256::pkcs8::EncodePrivateKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::cert::parse_private_key_pem;
use crate::{TlsIdentity, TlsIdentityError};

/// The workspace's one rustls crypto provider.
pub fn ring_provider() -> rustls::crypto::CryptoProvider {
    aiden_net_trust::ring_provider()
}

fn certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, TlsIdentityError> {
    let mut out = Vec::new();
    let mut rest = pem.as_bytes();
    while let Ok((remaining, block)) = x509_parser::pem::parse_x509_pem(rest) {
        if block.label == "CERTIFICATE" {
            out.push(CertificateDer::from(block.contents));
        }
        if remaining.len() == rest.len() {
            break;
        }
        rest = remaining;
    }
    if out.is_empty() {
        return Err(TlsIdentityError::InvalidCertificate("server"));
    }
    Ok(out)
}

/// `rustls::ServerConfig` serving `identity.certificate_chain` with `identity.private_key`,
/// TLS 1.2 and 1.3 (Node's defaults), no client authentication.
pub fn server_config(identity: &TlsIdentity) -> Result<Arc<rustls::ServerConfig>, TlsIdentityError> {
    let chain = certificates(&identity.certificate_chain)?;
    let secret = parse_private_key_pem(&identity.private_key, "server")?;
    let pkcs8 = secret.to_pkcs8_der().map_err(|_| TlsIdentityError::InvalidKey("server"))?;
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pkcs8.as_bytes().to_vec()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(ring_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsIdentityError::Tls(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| TlsIdentityError::Tls(e.to_string()))?;
    Ok(Arc::new(config))
}
