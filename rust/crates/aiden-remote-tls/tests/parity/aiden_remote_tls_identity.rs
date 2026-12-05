//! port-of: main/services/aiden-remote-tls-identity.test.ts

use std::path::Path;

use aiden_remote_tls::{
    ProbeFailure, TlsEndpointError, TlsEndpointErrorCode, TlsIdentityOptions, certificate_covers_hostnames,
    classify_tls_endpoint_failure, fetch_tls_server_spki_sha256, key_spki_pin, load_or_create_tls_identity,
    parse_certificate_pem,
};

/// A fixed "now" (2026-12-05T00:00:00.000Z); TS reads the real clock.
const NOW_MS: i64 = 1_796_428_800_000;

fn temporary_directory() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("aiden-remote-tls-").tempdir().unwrap()
}

fn load(directory: &Path, hostnames: &[&str], renew_before_ms: Option<i64>) -> aiden_remote_tls::TlsIdentity {
    let hostnames: Vec<String> = hostnames.iter().map(|h| (*h).to_owned()).collect();
    let mut options = TlsIdentityOptions::new(directory, &hostnames, NOW_MS);
    if let Some(ms) = renew_before_ms {
        options.renew_before_ms = ms;
    }
    load_or_create_tls_identity(&options).unwrap()
}

/// `X509Certificate#checkHost(name)` with wildcards and the subject CN off, as TS calls it.
fn check_host(certificate_pem: &str, hostname: &str) -> bool {
    certificate_covers_hostnames(&parse_certificate_pem(certificate_pem, "server").unwrap(), &[hostname.to_owned()])
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// ts: TLS identity persists one P-256 server key and renews without changing its pin
#[test]
fn tls_identity_persists_one_p_256_server_key_and_renews_without_changing_its_pin() {
    let directory = temporary_directory();
    let first = load(directory.path(), &["Aiden-Studio"], None);
    let restarted = load(directory.path(), &[], None);
    let renewed = load(directory.path(), &[], Some(20 * 365 * 24 * 60 * 60 * 1_000));

    assert_eq!(restarted.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(renewed.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(renewed.private_key, first.private_key);
    assert!(check_host(&first.certificate, "aiden-studio"));
    assert!(check_host(&first.certificate, "aiden-studio.local"));
    let certificate = parse_certificate_pem(&first.certificate, "server").unwrap();
    assert!(certificate.ip_addresses.contains(&"127.0.0.1".parse().unwrap()));
    // `publicKey.asymmetricKeyType === "ec"`: the stored key is a SEC1 EC key whose public half
    // is the certificate's.
    assert!(first.private_key.starts_with("-----BEGIN EC PRIVATE KEY-----"));
    assert_eq!(key_spki_pin(&first.private_key).unwrap(), first.server_spki_sha256);
    let pin = first.server_spki_sha256.strip_prefix("sha256/").unwrap();
    assert!(
        pin.len() == 44
            && pin.ends_with('=')
            && pin[..43].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    );
}

/// ts: TLS identity reissues its certificate for a new LAN name and keeps the pin
#[test]
fn tls_identity_reissues_its_certificate_for_a_new_lan_name_and_keeps_the_pin() {
    let directory = temporary_directory();
    let first = load(directory.path(), &["Mac"], None);
    assert!(!check_host(&first.certificate, "sambits-macbook-max.local"));

    let renamed = load(directory.path(), &["sambits-macbook-max.local", "Mac"], None);
    assert!(check_host(&renamed.certificate, "sambits-macbook-max.local"));
    assert!(check_host(&renamed.certificate, "mac.local"));
    assert_ne!(renamed.certificate, first.certificate);
    assert_eq!(renamed.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(renamed.ca_certificate, first.ca_certificate);

    let restarted = load(directory.path(), &["sambits-macbook-max.local"], None);
    assert_eq!(restarted.certificate, renamed.certificate);
}

/// ts: TLS identity directory and every persisted identity file are owner-only
#[cfg(unix)]
#[test]
fn tls_identity_directory_and_every_persisted_identity_file_are_owner_only() {
    let directory = temporary_directory();
    load(directory.path(), &[], None);
    assert_eq!(mode(directory.path()), 0o700);
    for name in ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"] {
        assert_eq!(mode(&directory.path().join(name)), 0o600, "{name}");
    }
}

/// ts: TLS identity fails closed instead of silently rotating an incomplete identity
#[test]
fn tls_identity_fails_closed_instead_of_silently_rotating_an_incomplete_identity() {
    let directory = temporary_directory();
    std::fs::write(directory.path().join("server-key.pem"), "partial").unwrap();
    let error = load_or_create_tls_identity(&TlsIdentityOptions::new(directory.path(), &[], NOW_MS)).unwrap_err();
    assert!(error.to_string().contains("server identity is incomplete"), "{error}");
}

/// ts: TLS endpoint probe failures classify into stable pairing codes
#[test]
fn tls_endpoint_probe_failures_classify_into_stable_pairing_codes() {
    let timed_out = classify_tls_endpoint_failure(ProbeFailure::raw("", "Aiden Remote TLS endpoint timed out."));
    assert_eq!(timed_out.code, TlsEndpointErrorCode::TimedOut);
    assert!(timed_out.message.contains("did not respond"));

    let refused =
        classify_tls_endpoint_failure(ProbeFailure::raw("ECONNREFUSED", "connect ECONNREFUSED 127.0.0.1:443"));
    assert_eq!(refused.code, TlsEndpointErrorCode::Unreachable);

    let untrusted = classify_tls_endpoint_failure(ProbeFailure::raw(
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
        "unable to verify the first certificate",
    ));
    assert_eq!(untrusted.code, TlsEndpointErrorCode::Untrusted);

    let invalid = classify_tls_endpoint_failure(ProbeFailure::raw("", "Aiden Remote TLS endpoint is invalid."));
    assert_eq!(invalid.code, TlsEndpointErrorCode::InvalidEndpoint);

    let already = TlsEndpointError::new(TlsEndpointErrorCode::TimedOut, "kept");
    assert_eq!(classify_tls_endpoint_failure(ProbeFailure::Classified(already.clone())), already);
}

/// ts: invalid TLS endpoints fail closed without opening a socket
#[test]
fn invalid_tls_endpoints_fail_closed_without_opening_a_socket() {
    assert_eq!(
        fetch_tls_server_spki_sha256("not a host", 443).unwrap_err().code,
        TlsEndpointErrorCode::InvalidEndpoint
    );
    assert_eq!(
        fetch_tls_server_spki_sha256("aiden.tailnet.ts.net", 0).unwrap_err().code,
        TlsEndpointErrorCode::InvalidEndpoint
    );
}
