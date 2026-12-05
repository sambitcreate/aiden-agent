//! `loadOrCreateAidenRemoteTlsIdentity`: load the existing identity, renew what needs renewal
//! with the same keys, and create keys only when none exist.

use std::fs;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyIdMethod,
    KeyPair, KeyUsagePurpose, SanType, SerialNumber,
};
use time::OffsetDateTime;

use crate::TlsIdentityError;
use crate::cert::{
    ParsedCertificate, certificate_covers_hostnames, key_spki_pin, needs_renewal, parse_certificate_pem,
    parse_private_key_pem,
};

/// Renew a certificate this long before it expires (7 days).
pub const RENEW_BEFORE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// Leaf validity in days.
pub const CERTIFICATE_DAYS: i64 = 90;
/// CA validity in days.
pub const CA_CERTIFICATE_DAYS: i64 = 3_650;
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const CA_COMMON_NAME: &str = "Aiden Agent Local CA";
const SERVER_COMMON_NAME: &str = "Aiden Agent Local";

/// The four identity files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityPaths {
    /// `ca-key.pem`.
    pub ca_key: PathBuf,
    /// `ca-certificate.pem`.
    pub ca_certificate: PathBuf,
    /// `server-key.pem`.
    pub server_key: PathBuf,
    /// `server-certificate.pem`.
    pub server_certificate: PathBuf,
}

impl IdentityPaths {
    /// The file names TS uses inside `directory`.
    pub fn new(directory: &Path) -> Self {
        Self {
            ca_key: directory.join("ca-key.pem"),
            ca_certificate: directory.join("ca-certificate.pem"),
            server_key: directory.join("server-key.pem"),
            server_certificate: directory.join("server-certificate.pem"),
        }
    }

    fn all(&self) -> [&Path; 4] {
        [&self.ca_key, &self.ca_certificate, &self.server_key, &self.server_certificate]
    }
}

/// `AidenRemoteTlsIdentityOptions`, with the clock made explicit.
#[derive(Debug, Clone)]
pub struct TlsIdentityOptions<'a> {
    /// Absolute identity directory (`<userData>/aiden-remote-identity` on desktop).
    pub directory: &'a Path,
    /// Current LAN hostnames (validated and extended with `.local` forms).
    pub hostnames: &'a [String],
    /// Now, milliseconds since the epoch (from the injected `aiden_core::Clock`).
    pub now_ms: i64,
    /// Renewal window ([`RENEW_BEFORE_MS`] by default).
    pub renew_before_ms: i64,
}

impl<'a> TlsIdentityOptions<'a> {
    /// Options with the default 7-day renewal window.
    pub fn new(directory: &'a Path, hostnames: &'a [String], now_ms: i64) -> Self {
        Self { directory, hostnames, now_ms, renew_before_ms: RENEW_BEFORE_MS }
    }
}

/// `AidenRemoteTlsIdentity`. Its `Debug` never prints the private key.
#[derive(Clone, PartialEq, Eq)]
pub struct TlsIdentity {
    /// Server private key PEM (SEC1), as stored.
    pub private_key: String,
    /// Leaf certificate PEM, as stored.
    pub certificate: String,
    /// `<leaf>\n<ca>\n` (each trimmed).
    pub certificate_chain: String,
    /// CA certificate PEM, as stored.
    pub ca_certificate: String,
    /// `sha256/<base64>` pin of the leaf key.
    pub server_spki_sha256: String,
    /// Leaf `notAfter` as `toISOString()`.
    pub valid_until: String,
}

impl std::fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsIdentity")
            .field("private_key", &"<redacted>")
            .field("certificate", &self.certificate)
            .field("certificate_chain", &self.certificate_chain)
            .field("ca_certificate", &self.ca_certificate)
            .field("server_spki_sha256", &self.server_spki_sha256)
            .field("valid_until", &self.valid_until)
            .finish()
    }
}

/// What a load did, for logs and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdentityChanges {
    /// A new CA key and certificate were created (no CA existed).
    pub created_ca: bool,
    /// A new server key was created (no server key existed).
    pub created_server_key: bool,
    /// The CA certificate was reissued with its existing key.
    pub renewed_ca: bool,
    /// The leaf certificate was (re)issued with the server key.
    pub reissued_leaf: bool,
}

/// TS `validatedHostnames`: `localhost` first, then each valid name lowercased (trailing dot
/// dropped) and, for a bare name, its `.local` form.
pub fn validated_hostnames(values: &[String]) -> Vec<String> {
    let mut result = vec!["localhost".to_owned()];
    let mut push = |value: String| {
        if !result.contains(&value) {
            result.push(value);
        }
    };
    for raw in values {
        let trimmed = raw.trim();
        let value = trimmed.strip_suffix('.').unwrap_or(trimmed).to_lowercase();
        let bytes = value.as_bytes();
        let charset_ok = !bytes.is_empty()
            && bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'.' || *b == b'-');
        if !charset_ok || value.len() > 253 || value.split('.').any(|label| label.is_empty() || label.len() > 63) {
            continue;
        }
        let bare = !value.contains('.');
        push(value.clone());
        if bare {
            push(format!("{value}.local"));
        }
    }
    result
}

/// [`load_or_create_tls_identity_with_changes`] without the change report.
pub fn load_or_create_tls_identity(options: &TlsIdentityOptions<'_>) -> Result<TlsIdentity, TlsIdentityError> {
    load_or_create_tls_identity_with_changes(options).map(|(identity, _)| identity)
}

/// `loadOrCreateAidenRemoteTlsIdentity`.
///
/// One deliberate difference: when the CA had to be created while a server key and
/// certificate already existed, the leaf is reissued under the new CA (keeping the server key
/// and pin) instead of keeping a leaf that no longer chains.
pub fn load_or_create_tls_identity_with_changes(
    options: &TlsIdentityOptions<'_>,
) -> Result<(TlsIdentity, IdentityChanges), TlsIdentityError> {
    if !options.directory.is_absolute() {
        return Err(TlsIdentityError::RelativeDirectory);
    }
    let directory = options.directory;
    fs::create_dir_all(directory).map_err(TlsIdentityError::io("Creating the TLS identity directory"))?;
    set_mode(directory, 0o700)?;
    let paths = IdentityPaths::new(directory);
    let mut changes = IdentityChanges::default();

    let has_ca = pair_complete(&paths.ca_key, &paths.ca_certificate, "certificate authority")?;
    if !has_ca {
        let key = generate_key()?;
        write_owner_only(&paths.ca_key, key.as_bytes())?;
        let ca_key = load_key(&key, "certificate authority")?;
        let certificate = issue_ca_certificate(&ca_key, None, options.now_ms)?;
        write_owner_only(&paths.ca_certificate, certificate.as_bytes())?;
        changes.created_ca = true;
    }

    let has_server = pair_complete(&paths.server_key, &paths.server_certificate, "server")?;
    if !has_server {
        let key = generate_key()?;
        write_owner_only(&paths.server_key, key.as_bytes())?;
        changes.created_server_key = true;
    }

    let ca_key_pem = read(&paths.ca_key)?;
    let mut ca_certificate_pem = read(&paths.ca_certificate)?;
    let server_key_pem = read(&paths.server_key)?;
    let existing_server_certificate = if has_server { Some(read(&paths.server_certificate)?) } else { None };

    let mut ca = parse_certificate_pem(&ca_certificate_pem, "certificate authority")
        .map_err(|_| TlsIdentityError::InvalidCertificateAuthority)?;
    let ca_key_pin = key_spki_pin(&ca_key_pem).map_err(|_| TlsIdentityError::InvalidCertificateAuthority)?;
    if !ca.is_ca || ca_key_pin != ca.spki_pin {
        return Err(TlsIdentityError::InvalidCertificateAuthority);
    }
    let ca_key = load_key(&ca_key_pem, "certificate authority")?;
    if needs_renewal(&ca, options.now_ms, options.renew_before_ms) {
        let certificate = issue_ca_certificate(&ca_key, ca.subject_key_identifier.clone(), options.now_ms)?;
        write_owner_only(&paths.ca_certificate, certificate.as_bytes())?;
        ca_certificate_pem = read(&paths.ca_certificate)?;
        ca = parse_certificate_pem(&ca_certificate_pem, "certificate authority")?;
        changes.renewed_ca = true;
    }

    let server_key_pin = key_spki_pin(&server_key_pem)?;
    let mut leaf: Option<(String, ParsedCertificate)> = existing_server_certificate.and_then(|pem| {
        let parsed = parse_certificate_pem(&pem, "server").ok()?;
        (parsed.spki_pin == server_key_pin).then_some((pem, parsed))
    });
    let hostnames = validated_hostnames(options.hostnames);
    // A renamed computer reissues the certificate for its new name. The server key is kept,
    // so the SPKI pin paired phones hold does not change.
    let reissue = match &leaf {
        None => true,
        Some((_, parsed)) => {
            changes.created_ca
                || needs_renewal(parsed, options.now_ms, options.renew_before_ms)
                || !certificate_covers_hostnames(parsed, &hostnames)
        }
    };
    if reissue {
        let server_key = load_key(&server_key_pem, "server")?;
        let previous_ski = leaf.as_ref().and_then(|(_, parsed)| parsed.subject_key_identifier.clone());
        let certificate = issue_server_certificate(
            &server_key,
            previous_ski,
            &ca_key,
            ca.subject_key_identifier.clone(),
            &hostnames,
            options.now_ms,
        )?;
        write_owner_only(&paths.server_certificate, certificate.as_bytes())?;
        let pem = read(&paths.server_certificate)?;
        let parsed = parse_certificate_pem(&pem, "server")?;
        leaf = Some((pem, parsed));
        changes.reissued_leaf = true;
    }
    let Some((certificate, parsed)) = leaf else {
        return Err(TlsIdentityError::InvalidCertificate("server"));
    };

    for path in paths.all() {
        set_mode(path, 0o600)?;
    }
    let identity = TlsIdentity {
        private_key: server_key_pem,
        certificate_chain: format!("{}\n{}\n", certificate.trim(), ca_certificate_pem.trim()),
        certificate,
        ca_certificate: ca_certificate_pem,
        server_spki_sha256: parsed.spki_pin.clone(),
        valid_until: iso_millis(parsed.valid_to_ms),
    };
    Ok((identity, changes))
}

fn pair_complete(first: &Path, second: &Path, label: &'static str) -> Result<bool, TlsIdentityError> {
    let has_first = exists(first)?;
    let has_second = exists(second)?;
    if has_first != has_second {
        return Err(TlsIdentityError::Incomplete(label));
    }
    Ok(has_first)
}

fn exists(path: &Path) -> Result<bool, TlsIdentityError> {
    path.try_exists().map_err(TlsIdentityError::io(format!("Checking {}", path.display())))
}

fn read(path: &Path) -> Result<String, TlsIdentityError> {
    fs::read_to_string(path).map_err(TlsIdentityError::io(format!("Reading {}", path.display())))
}

/// A new P-256 key as a SEC1 `EC PRIVATE KEY` PEM (what `openssl ecparam -genkey -noout`
/// writes).
fn generate_key() -> Result<String, TlsIdentityError> {
    let pair =
        KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|e| TlsIdentityError::Issue(e.to_string()))?;
    let secret =
        p256::SecretKey::from_pkcs8_der(&pair.serialize_der()).map_err(|_| TlsIdentityError::InvalidKey("new"))?;
    let pem = secret.to_sec1_pem(LineEnding::LF).map_err(|_| TlsIdentityError::InvalidKey("new"))?;
    Ok(pem.to_string())
}

fn load_key(pem: &str, label: &'static str) -> Result<KeyPair, TlsIdentityError> {
    let secret = parse_private_key_pem(pem, label)?;
    let pkcs8 = secret.to_pkcs8_der().map_err(|_| TlsIdentityError::InvalidKey(label))?;
    KeyPair::try_from(pkcs8.as_bytes()).map_err(|_| TlsIdentityError::InvalidKey(label))
}

fn validity(now_ms: i64, days: i64) -> Result<(OffsetDateTime, OffsetDateTime), TlsIdentityError> {
    let to_time = |ms: i64| {
        OffsetDateTime::from_unix_timestamp(ms.div_euclid(1_000))
            .map_err(|_| TlsIdentityError::Issue("the clock is out of range".to_owned()))
    };
    Ok((to_time(now_ms)?, to_time(now_ms + days * DAY_MS)?))
}

/// 16 random bytes, positive (`-set_serial 0x<hex of 16 random bytes>` in TS).
fn serial_number() -> Result<SerialNumber, TlsIdentityError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| TlsIdentityError::Issue("the system random source failed".to_owned()))?;
    bytes[0] &= 0x7f;
    if bytes[0] == 0 {
        bytes[0] = 0x01;
    }
    Ok(SerialNumber::from_slice(&bytes))
}

fn key_identifier(previous: Option<Vec<u8>>) -> KeyIdMethod {
    previous.map_or(KeyIdMethod::Sha256, KeyIdMethod::PreSpecified)
}

fn common_name(name: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, name);
    dn
}

fn ca_params(ca_ski: Option<Vec<u8>>, now_ms: i64) -> Result<CertificateParams, TlsIdentityError> {
    let (not_before, not_after) = validity(now_ms, CA_CERTIFICATE_DAYS)?;
    let mut params = CertificateParams::default();
    params.not_before = not_before;
    params.not_after = not_after;
    params.serial_number = Some(serial_number()?);
    params.distinguished_name = common_name(CA_COMMON_NAME);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.key_identifier_method = key_identifier(ca_ski);
    params.use_authority_key_identifier_extension = true;
    Ok(params)
}

/// `/CN=Aiden Agent Local CA`, 3650 days, `basicConstraints=critical,CA:TRUE,pathlen:0`,
/// `keyUsage=critical,keyCertSign,cRLSign`. A renewal keeps the subject key identifier.
fn issue_ca_certificate(ca_key: &KeyPair, ca_ski: Option<Vec<u8>>, now_ms: i64) -> Result<String, TlsIdentityError> {
    let params = ca_params(ca_ski, now_ms)?;
    let certificate = params.self_signed(ca_key).map_err(|e| TlsIdentityError::Issue(e.to_string()))?;
    Ok(certificate.pem())
}

/// `/CN=Aiden Agent Local`, 90 days, SAN `IP:127.0.0.1,IP:::1,DNS:<names>`,
/// `basicConstraints=critical,CA:FALSE`, `keyUsage=critical,digitalSignature`,
/// `extendedKeyUsage=serverAuth`, signed by the CA.
fn issue_server_certificate(
    server_key: &KeyPair,
    previous_ski: Option<Vec<u8>>,
    ca_key: &KeyPair,
    ca_ski: Option<Vec<u8>>,
    hostnames: &[String],
    now_ms: i64,
) -> Result<String, TlsIdentityError> {
    let (not_before, not_after) = validity(now_ms, CERTIFICATE_DAYS)?;
    let mut params = CertificateParams::default();
    params.not_before = not_before;
    params.not_after = not_after;
    params.serial_number = Some(serial_number()?);
    params.distinguished_name = common_name(SERVER_COMMON_NAME);
    let mut names =
        vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)), SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST))];
    for hostname in hostnames {
        let name = hostname.clone().try_into().map_err(|e: rcgen::Error| TlsIdentityError::Issue(e.to_string()))?;
        names.push(SanType::DnsName(name));
    }
    params.subject_alt_names = names;
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_identifier_method = key_identifier(previous_ski);
    // The authority key identifier names the CA's own subject key identifier; a CA without
    // one (LibreSSL's `req -x509` writes none) gets a leaf without one, as openssl issues it.
    params.use_authority_key_identifier_extension = ca_ski.is_some();
    let issuer = Issuer::new(ca_params(ca_ski, now_ms)?, ca_key);
    let certificate = params.signed_by(server_key, &issuer).map_err(|e| TlsIdentityError::Issue(e.to_string()))?;
    Ok(certificate.pem())
}

/// Write through a temporary sibling and rename, owner-only from the first byte.
fn write_owner_only(path: &Path, contents: &[u8]) -> Result<(), TlsIdentityError> {
    let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or("identity");
    let mut suffix = [0_u8; 12];
    getrandom::fill(&mut suffix).map_err(|_| TlsIdentityError::Issue("the system random source failed".to_owned()))?;
    let suffix: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = path.with_file_name(format!(".{file_name}-{suffix}.tmp"));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _removed = fs::remove_file(&temporary);
    }
    result.map_err(TlsIdentityError::io(format!("Writing {}", path.display())))?;
    set_mode(path, 0o600)
}

fn set_mode(path: &Path, mode: u32) -> Result<(), TlsIdentityError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(TlsIdentityError::io(format!("Securing {}", path.display())))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// `new Date(ms).toISOString()`.
fn iso_millis(ms: i64) -> String {
    let format =
        time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|time| time.format(&format).ok())
        .unwrap_or_default()
}
