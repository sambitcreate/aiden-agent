//! Certificate and key inspection: PEM parsing, SPKI pins, validity, hostname coverage and key
//! identifiers.

use base64::Engine as _;
use p256::pkcs8::{DecodePrivateKey, EncodePublicKey};
use sha2::{Digest, Sha256};
use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::prelude::FromDer;

use crate::TlsIdentityError;

/// `sha256/<base64(sha256(SPKI DER))>`.
pub fn spki_pin_of_der(spki_der: &[u8]) -> String {
    format!("sha256/{}", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(spki_der)))
}

/// What the identity code needs from one certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCertificate {
    /// DER bytes.
    pub der: Vec<u8>,
    /// `sha256/<base64>` of the subject public key info (TS `spkiDigest`).
    pub spki_pin: String,
    /// `notBefore`, milliseconds since the epoch.
    pub valid_from_ms: i64,
    /// `notAfter`, milliseconds since the epoch.
    pub valid_to_ms: i64,
    /// basicConstraints `CA:TRUE`.
    pub is_ca: bool,
    /// DNS subjectAltNames, as written.
    pub dns_names: Vec<String>,
    /// IP subjectAltNames.
    pub ip_addresses: Vec<std::net::IpAddr>,
    /// The subjectKeyIdentifier, when present.
    pub subject_key_identifier: Option<Vec<u8>>,
    /// The authorityKeyIdentifier keyIdentifier, when present.
    pub authority_key_identifier: Option<Vec<u8>>,
    /// Subject common name.
    pub common_name: Option<String>,
    /// Issuer common name.
    pub issuer_common_name: Option<String>,
}

/// Parse the first PEM certificate in `pem`.
pub fn parse_certificate_pem(pem: &str, label: &'static str) -> Result<ParsedCertificate, TlsIdentityError> {
    let (_, block) =
        x509_parser::pem::parse_x509_pem(pem.as_bytes()).map_err(|_| TlsIdentityError::InvalidCertificate(label))?;
    if block.label != "CERTIFICATE" {
        return Err(TlsIdentityError::InvalidCertificate(label));
    }
    parse_certificate_der(&block.contents, label)
}

pub(crate) fn parse_certificate_der(der: &[u8], label: &'static str) -> Result<ParsedCertificate, TlsIdentityError> {
    let (_, certificate) = x509_parser::certificate::X509Certificate::from_der(der)
        .map_err(|_| TlsIdentityError::InvalidCertificate(label))?;
    let validity = certificate.validity();
    let mut dns_names = Vec::new();
    let mut ip_addresses = Vec::new();
    let mut subject_key_identifier = None;
    let mut authority_key_identifier = None;
    for extension in certificate.extensions() {
        match extension.parsed_extension() {
            ParsedExtension::SubjectAlternativeName(san) => {
                for name in &san.general_names {
                    match name {
                        GeneralName::DNSName(dns) => dns_names.push((*dns).to_owned()),
                        GeneralName::IPAddress(bytes) => {
                            if let Ok(v4) = <[u8; 4]>::try_from(*bytes) {
                                ip_addresses.push(std::net::IpAddr::from(v4));
                            } else if let Ok(v6) = <[u8; 16]>::try_from(*bytes) {
                                ip_addresses.push(std::net::IpAddr::from(v6));
                            }
                        }
                        _ => {}
                    }
                }
            }
            ParsedExtension::SubjectKeyIdentifier(id) => subject_key_identifier = Some(id.0.to_vec()),
            ParsedExtension::AuthorityKeyIdentifier(aki) => {
                authority_key_identifier = aki.key_identifier.as_ref().map(|id| id.0.to_vec());
            }
            _ => {}
        }
    }
    let common_name = |name: &x509_parser::x509::X509Name<'_>| {
        name.iter_common_name().next().and_then(|cn| cn.as_str().ok()).map(str::to_owned)
    };
    Ok(ParsedCertificate {
        der: der.to_vec(),
        spki_pin: spki_pin_of_der(certificate.public_key().raw),
        valid_from_ms: validity.not_before.timestamp().saturating_mul(1_000),
        valid_to_ms: validity.not_after.timestamp().saturating_mul(1_000),
        is_ca: certificate.is_ca(),
        dns_names,
        ip_addresses,
        subject_key_identifier,
        authority_key_identifier,
        common_name: common_name(certificate.subject()),
        issuer_common_name: common_name(certificate.issuer()),
    })
}

/// A P-256 private key from a SEC1 `EC PRIVATE KEY` PEM (what openssl writes) or a PKCS#8
/// `PRIVATE KEY` PEM.
pub(crate) fn parse_private_key_pem(pem: &str, label: &'static str) -> Result<p256::SecretKey, TlsIdentityError> {
    p256::SecretKey::from_sec1_pem(pem)
        .or_else(|_| p256::SecretKey::from_pkcs8_pem(pem))
        .map_err(|_| TlsIdentityError::InvalidKey(label))
}

/// TS `keySpkiDigest`: the pin of a private key's public half.
pub fn key_spki_pin(private_key_pem: &str) -> Result<String, TlsIdentityError> {
    let key = parse_private_key_pem(private_key_pem, "private")?;
    let spki = key.public_key().to_public_key_der().map_err(|_| TlsIdentityError::InvalidKey("private"))?;
    Ok(spki_pin_of_der(spki.as_bytes()))
}

/// TS `certificateNeedsRenewal`: not yet valid, or within `renew_before_ms` of expiry.
pub(crate) fn needs_renewal(certificate: &ParsedCertificate, now_ms: i64, renew_before_ms: i64) -> bool {
    now_ms < certificate.valid_from_ms || certificate.valid_to_ms - now_ms <= renew_before_ms
}

/// TS `certificateCoversHostnames`: every name is an exact (case-insensitive) DNS
/// subjectAltName, without wildcards and without the subject CN.
pub fn certificate_covers_hostnames(certificate: &ParsedCertificate, hostnames: &[String]) -> bool {
    hostnames.iter().all(|hostname| {
        let wanted = hostname.trim_end_matches('.');
        certificate
            .dns_names
            .iter()
            .any(|name| !name.contains('*') && name.trim_end_matches('.').eq_ignore_ascii_case(wanted))
    })
}
