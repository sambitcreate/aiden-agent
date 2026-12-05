//! Renewal triggers, key continuity, Electron (openssl) identities and the rustls server
//! configuration. No TS twin: these are the port's own guarantees (remote.md 2.1 rule 8, master
//! plan 8.1(6)) that a phone paired to the Electron build keeps working without re-pairing.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use aiden_core::Clock as _;
use aiden_remote_tls::{
    IdentityChanges, TlsIdentity, TlsIdentityOptions, load_or_create_tls_identity_with_changes, parse_certificate_pem,
    ring_provider, server_config,
};

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
const T0: i64 = 1_796_428_800_000;

fn load_at(
    directory: &Path,
    hostnames: &[&str],
    now_ms: i64,
    renew_before_ms: Option<i64>,
) -> (TlsIdentity, IdentityChanges) {
    let hostnames: Vec<String> = hostnames.iter().map(|h| (*h).to_owned()).collect();
    let mut options = TlsIdentityOptions::new(directory, &hostnames, now_ms);
    if let Some(ms) = renew_before_ms {
        options.renew_before_ms = ms;
    }
    load_or_create_tls_identity_with_changes(&options).unwrap()
}

fn file(directory: &Path, name: &str) -> String {
    std::fs::read_to_string(directory.join(name)).unwrap()
}

fn ski(pem: &str) -> Option<Vec<u8>> {
    parse_certificate_pem(pem, "test").unwrap().subject_key_identifier
}

fn aki(pem: &str) -> Option<Vec<u8>> {
    parse_certificate_pem(pem, "test").unwrap().authority_key_identifier
}

#[test]
fn a_new_identity_is_created_once_and_a_restart_changes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let (first, created) = load_at(directory.path(), &["Mac"], T0, None);
    assert_eq!(
        created,
        IdentityChanges { created_ca: true, created_server_key: true, renewed_ca: false, reissued_leaf: true }
    );
    let files: Vec<String> = ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"]
        .iter()
        .map(|n| file(directory.path(), n))
        .collect();
    let (again, changes) = load_at(directory.path(), &["Mac"], T0 + DAY_MS, None);
    assert_eq!(changes, IdentityChanges::default());
    assert_eq!(again, first);
    let after: Vec<String> = ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"]
        .iter()
        .map(|n| file(directory.path(), n))
        .collect();
    assert_eq!(after, files);
    // The openssl profile: subject names, CA flag, chain shape and key identifiers.
    let ca = parse_certificate_pem(&first.ca_certificate, "ca").unwrap();
    let leaf = parse_certificate_pem(&first.certificate, "leaf").unwrap();
    assert!(ca.is_ca && !leaf.is_ca);
    assert_eq!(ca.common_name.as_deref(), Some("Aiden Agent Local CA"));
    assert_eq!(leaf.common_name.as_deref(), Some("Aiden Agent Local"));
    assert_eq!(leaf.issuer_common_name.as_deref(), Some("Aiden Agent Local CA"));
    assert_eq!(leaf.authority_key_identifier, ca.subject_key_identifier);
    assert_eq!(leaf.valid_to_ms - leaf.valid_from_ms, 90 * DAY_MS);
    assert_eq!(ca.valid_to_ms - ca.valid_from_ms, 3_650 * DAY_MS);
    assert_eq!(leaf.dns_names, ["localhost", "mac", "mac.local"]);
    assert_eq!(first.certificate_chain, format!("{}\n{}\n", first.certificate.trim(), first.ca_certificate.trim()));
}

#[test]
fn leaf_expiry_reissues_the_leaf_with_the_same_key_and_key_identifier() {
    let directory = tempfile::tempdir().unwrap();
    let (first, _) = load_at(directory.path(), &["Mac"], T0, None);
    let server_key = file(directory.path(), "server-key.pem");
    let ca_key = file(directory.path(), "ca-key.pem");
    // Eight days before the 90-day leaf expires: outside the 7-day window, nothing happens.
    let (_, quiet) = load_at(directory.path(), &["Mac"], T0 + 82 * DAY_MS, None);
    assert_eq!(quiet, IdentityChanges::default());
    // Six days before: the leaf is reissued, keeping its key.
    let (renewed, changes) = load_at(directory.path(), &["Mac"], T0 + 84 * DAY_MS, None);
    assert_eq!(changes, IdentityChanges { reissued_leaf: true, ..IdentityChanges::default() });
    assert_ne!(renewed.certificate, first.certificate);
    assert_eq!(renewed.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(file(directory.path(), "server-key.pem"), server_key);
    assert_eq!(file(directory.path(), "ca-key.pem"), ca_key);
    assert_eq!(renewed.ca_certificate, first.ca_certificate);
    assert_eq!(ski(&renewed.certificate), ski(&first.certificate));
    assert_eq!(aki(&renewed.certificate), ski(&renewed.ca_certificate));
}

#[test]
fn hostname_coverage_reissues_the_leaf_and_keeps_the_pin() {
    let directory = tempfile::tempdir().unwrap();
    let (first, _) = load_at(directory.path(), &["Mac"], T0, None);
    let (renamed, changes) = load_at(directory.path(), &["studio"], T0 + DAY_MS, None);
    assert_eq!(changes, IdentityChanges { reissued_leaf: true, ..IdentityChanges::default() });
    assert_eq!(renamed.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(
        parse_certificate_pem(&renamed.certificate, "leaf").unwrap().dns_names,
        ["localhost", "studio", "studio.local"]
    );
}

#[test]
fn ca_expiry_reissues_only_the_ca_certificate_with_the_same_key_and_key_identifier() {
    let directory = tempfile::tempdir().unwrap();
    let (first, _) = load_at(directory.path(), &[], T0, None);
    let ca_key = file(directory.path(), "ca-key.pem");
    // The leaf expired long ago and is reissued; the CA still has 50 days.
    let (middle, changes) = load_at(directory.path(), &[], T0 + 3_600 * DAY_MS, None);
    assert_eq!(changes, IdentityChanges { reissued_leaf: true, ..IdentityChanges::default() });
    // Five days before the CA expires: only the CA certificate is reissued.
    let (renewed, changes) = load_at(directory.path(), &[], T0 + 3_645 * DAY_MS, None);
    assert_eq!(changes, IdentityChanges { renewed_ca: true, ..IdentityChanges::default() });
    assert_ne!(renewed.ca_certificate, first.ca_certificate);
    assert_eq!(file(directory.path(), "ca-key.pem"), ca_key);
    assert_eq!(renewed.certificate, middle.certificate);
    assert_eq!(renewed.server_spki_sha256, first.server_spki_sha256);
    assert_eq!(ski(&renewed.ca_certificate), ski(&first.ca_certificate));
    assert_eq!(aki(&renewed.certificate), ski(&renewed.ca_certificate));
    let renewed_ca = parse_certificate_pem(&renewed.ca_certificate, "ca").unwrap();
    assert_eq!(renewed_ca.spki_pin, parse_certificate_pem(&first.ca_certificate, "ca").unwrap().spki_pin);
    assert_eq!(renewed_ca.valid_from_ms, T0 + 3_645 * DAY_MS);
}

#[test]
fn a_ca_whose_key_does_not_match_its_certificate_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    load_at(directory.path(), &[], T0, None);
    let server_key = file(directory.path(), "server-key.pem");
    std::fs::write(directory.path().join("ca-key.pem"), server_key).unwrap();
    let hostnames: Vec<String> = Vec::new();
    let error = load_or_create_tls_identity_with_changes(&TlsIdentityOptions::new(directory.path(), &hostnames, T0))
        .unwrap_err();
    assert_eq!(error.to_string(), "Aiden Remote certificate authority identity is invalid.");
}

#[test]
fn a_leaf_whose_key_does_not_match_is_reissued_for_the_stored_key() {
    let directory = tempfile::tempdir().unwrap();
    let (first, _) = load_at(directory.path(), &[], T0, None);
    // Another identity's leaf under this directory's key: TS treats it as missing.
    let other = tempfile::tempdir().unwrap();
    let (stranger, _) = load_at(other.path(), &[], T0, None);
    std::fs::write(directory.path().join("server-certificate.pem"), &stranger.certificate).unwrap();
    let (fixed, changes) = load_at(directory.path(), &[], T0, None);
    assert_eq!(changes, IdentityChanges { reissued_leaf: true, ..IdentityChanges::default() });
    assert_eq!(fixed.server_spki_sha256, first.server_spki_sha256);
}

#[test]
fn a_relative_directory_is_refused() {
    let hostnames: Vec<String> = Vec::new();
    let error = load_or_create_tls_identity_with_changes(&TlsIdentityOptions::new(
        Path::new("relative/identity"),
        &hostnames,
        T0,
    ))
    .unwrap_err();
    assert_eq!(error.to_string(), "Aiden Remote TLS identity directory must be absolute.");
}

/// Drive a TLS handshake through memory buffers and return the server's leaf pin.
fn handshake(identity: &TlsIdentity, server_name: &str) -> Result<String, rustls::Error> {
    let server = server_config(identity).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    let (_, ca) = x509_parser::pem::parse_x509_pem(identity.ca_certificate.as_bytes()).unwrap();
    roots.add(rustls::pki_types::CertificateDer::from(ca.contents)).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(ring_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(server_name.to_owned()).unwrap();
    let mut client = rustls::ClientConnection::new(Arc::new(client), name)?;
    let mut server = rustls::ServerConnection::new(server)?;
    for _ in 0..16 {
        let mut buffer = Vec::new();
        client.write_tls(&mut buffer).unwrap();
        server.read_tls(&mut buffer.as_slice()).unwrap();
        server.process_new_packets()?;
        let mut buffer = Vec::new();
        server.write_tls(&mut buffer).unwrap();
        client.read_tls(&mut buffer.as_slice()).unwrap();
        client.process_new_packets()?;
        if !client.is_handshaking() && !server.is_handshaking() {
            break;
        }
    }
    assert!(!client.is_handshaking());
    client.writer().write_all(b"ping").unwrap();
    let mut buffer = Vec::new();
    client.write_tls(&mut buffer).unwrap();
    server.read_tls(&mut buffer.as_slice()).unwrap();
    server.process_new_packets()?;
    let mut received = [0_u8; 4];
    server.reader().read_exact(&mut received).unwrap();
    assert_eq!(&received, b"ping");
    let leaf = client.peer_certificates().unwrap()[0].clone();
    let (_, parsed) =
        <x509_parser::certificate::X509Certificate as x509_parser::prelude::FromDer<_>>::from_der(&leaf).unwrap();
    Ok(aiden_remote_tls::spki_pin_of_der(parsed.public_key().raw))
}

#[test]
fn the_server_config_serves_the_chain_and_a_client_trusting_the_ca_verifies_it_after_renewal() {
    let now = aiden_core::SystemClock::new().now_ms();
    let directory = tempfile::tempdir().unwrap();
    let (first, _) = load_at(directory.path(), &["studio"], now, None);
    assert_eq!(handshake(&first, "studio.local").unwrap(), first.server_spki_sha256);
    assert_eq!(handshake(&first, "localhost").unwrap(), first.server_spki_sha256);
    assert!(handshake(&first, "elsewhere.example").is_err());
    // Renew both certificates (a window longer than the CA's life) and verify again with the
    // renewed CA as the only anchor.
    let (renewed, changes) = load_at(directory.path(), &["studio"], now, Some(3_651 * DAY_MS));
    assert!(changes.renewed_ca && changes.reissued_leaf);
    assert_eq!(handshake(&renewed, "studio.local").unwrap(), first.server_spki_sha256);
}

/// Every distinct openssl on this machine (LibreSSL at /usr/bin on macOS, OpenSSL 3+ elsewhere).
fn openssls() -> Vec<String> {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for candidate in ["/usr/bin/openssl", "/opt/homebrew/bin/openssl", "/usr/local/bin/openssl", "openssl"] {
        let Ok(output) = Command::new(candidate).arg("version").output() else { continue };
        if !output.status.success() || seen.contains(&output.stdout) {
            continue;
        }
        seen.push(output.stdout);
        found.push(candidate.to_owned());
    }
    found
}

fn run(openssl: &str, args: &[&str]) {
    let output = Command::new(openssl).args(args).output().unwrap();
    assert!(output.status.success(), "openssl {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// The exact commands `aiden-remote-tls-identity.ts` runs.
fn electron_identity(openssl: &str, directory: &Path, hostnames: &[&str]) {
    let path = |name: &str| directory.join(name).to_string_lossy().into_owned();
    run(openssl, &["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", &path("ca-key.pem")]);
    run(
        openssl,
        &[
            "req",
            "-x509",
            "-new",
            "-key",
            &path("ca-key.pem"),
            "-sha256",
            "-days",
            "3650",
            "-subj",
            "/CN=Aiden Agent Local CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE,pathlen:0",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-out",
            &path("ca-certificate.pem"),
        ],
    );
    run(openssl, &["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", &path("server-key.pem")]);
    let san = ["IP:127.0.0.1".to_owned(), "IP:::1".to_owned()]
        .into_iter()
        .chain(hostnames.iter().map(|h| format!("DNS:{h}")))
        .collect::<Vec<_>>()
        .join(",");
    std::fs::write(
        directory.join("ext.cnf"),
        format!("[server_ext]\nsubjectAltName={san}\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n"),
    )
    .unwrap();
    run(
        openssl,
        &[
            "req",
            "-new",
            "-key",
            &path("server-key.pem"),
            "-subj",
            "/CN=Aiden Agent Local",
            "-out",
            &path("server.csr"),
        ],
    );
    run(
        openssl,
        &[
            "x509",
            "-req",
            "-in",
            &path("server.csr"),
            "-CA",
            &path("ca-certificate.pem"),
            "-CAkey",
            &path("ca-key.pem"),
            "-set_serial",
            "0x0123456789abcdef0123456789abcdef",
            "-days",
            "90",
            "-sha256",
            "-extfile",
            &path("ext.cnf"),
            "-extensions",
            "server_ext",
            "-out",
            &path("server-certificate.pem"),
        ],
    );
    for scratch in ["ext.cnf", "server.csr"] {
        std::fs::remove_file(directory.join(scratch)).unwrap();
    }
}

#[test]
fn an_electron_openssl_identity_loads_in_place_and_renews_keeping_its_pin() {
    let found = openssls();
    if found.is_empty() {
        eprintln!("skipped: no openssl binary to build an Electron-style identity");
    }
    for openssl in found {
        electron_round_trip(&openssl);
    }
}

fn electron_round_trip(openssl: &str) {
    let directory = tempfile::tempdir().unwrap();
    electron_identity(openssl, directory.path(), &["localhost", "studio", "studio.local"]);
    // Read the clock after openssl stamps `notBefore`: a clock read first can fall a second
    // boundary before it, and the CA would then look not yet valid and be renewed.
    let now = aiden_core::SystemClock::new().now_ms();
    let before: Vec<String> = ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"]
        .iter()
        .map(|n| file(directory.path(), n))
        .collect();
    assert!(before[2].starts_with("-----BEGIN EC PRIVATE KEY-----"));

    let (loaded, changes) = load_at(directory.path(), &["studio"], now, None);
    assert_eq!(changes, IdentityChanges::default(), "an Electron identity loads without any rewrite");
    let after: Vec<String> = ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"]
        .iter()
        .map(|n| file(directory.path(), n))
        .collect();
    assert_eq!(after, before);
    assert_eq!(handshake(&loaded, "studio.local").unwrap(), loaded.server_spki_sha256);
    // Only the leaf (the CA keeps its certificate): a CA without a key identifier gets a leaf
    // without an authority key identifier, and the chain still verifies.
    let (leaf_only, changes) = load_at(directory.path(), &["studio", "bench"], now, None);
    assert_eq!(changes, IdentityChanges { reissued_leaf: true, ..IdentityChanges::default() });
    assert_eq!(leaf_only.ca_certificate, loaded.ca_certificate);
    assert_eq!(aki(&leaf_only.certificate), ski(&loaded.ca_certificate));
    assert_eq!(handshake(&leaf_only, "bench.local").unwrap(), loaded.server_spki_sha256);

    // A renamed computer and an expiring CA: everything reissued by Rust, keys and pin kept,
    // and the openssl-made key identifiers carried over.
    let (renewed, changes) = load_at(directory.path(), &["studio", "workshop"], now, Some(3_651 * DAY_MS));
    assert!(changes.renewed_ca && changes.reissued_leaf && !changes.created_ca && !changes.created_server_key);
    assert_eq!(renewed.server_spki_sha256, loaded.server_spki_sha256);
    assert_eq!(file(directory.path(), "server-key.pem"), before[2]);
    assert_eq!(file(directory.path(), "ca-key.pem"), before[0]);
    // LibreSSL (macOS /usr/bin/openssl) writes no key identifiers; OpenSSL 3 writes both. An
    // identifier that existed is kept; a renewed CA always has one and the leaf names it.
    if let Some(ca_ski) = ski(&loaded.ca_certificate) {
        assert_eq!(ski(&renewed.ca_certificate), Some(ca_ski));
    }
    if let Some(leaf_ski) = ski(&loaded.certificate) {
        assert_eq!(ski(&renewed.certificate), Some(leaf_ski));
    }
    assert!(ski(&renewed.ca_certificate).is_some());
    assert_eq!(aki(&renewed.certificate), ski(&renewed.ca_certificate));
    assert_eq!(handshake(&renewed, "workshop.local").unwrap(), loaded.server_spki_sha256);
}
