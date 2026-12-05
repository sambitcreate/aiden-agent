//! Load (and renew as needed) a TLS identity directory with the Rust implementation, for the TS
//! acceptance script `rust/tools/ts-fixtures/remote-foundation/tls-loader.mjs`.
//!
//! `cargo run -p aiden-remote-tls --example renew_identity -- <dir> [--renew-before-days N] [hostname...]`
//! prints `{"serverSpkiSha256":…,"createdCa":…,"createdServerKey":…,"renewedCa":…,"reissuedLeaf":…}`.

use aiden_core::Clock as _;
use aiden_remote_tls::{RENEW_BEFORE_MS, TlsIdentityOptions, load_or_create_tls_identity_with_changes};

fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(directory) = args.next() else {
        eprintln!("usage: renew_identity <dir> [--renew-before-days N] [hostname...]");
        return std::process::ExitCode::from(2);
    };
    let mut renew_before_ms = RENEW_BEFORE_MS;
    let mut hostnames = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--renew-before-days" {
            let days: i64 = args.next().and_then(|d| d.parse().ok()).unwrap_or(7);
            renew_before_ms = days * 24 * 60 * 60 * 1_000;
        } else {
            hostnames.push(arg);
        }
    }
    let now_ms = aiden_core::SystemClock::new().now_ms();
    let mut options = TlsIdentityOptions::new(std::path::Path::new(&directory), &hostnames, now_ms);
    options.renew_before_ms = renew_before_ms;
    match load_or_create_tls_identity_with_changes(&options) {
        Ok((identity, changes)) => {
            println!(
                "{{\"serverSpkiSha256\":\"{}\",\"createdCa\":{},\"createdServerKey\":{},\"renewedCa\":{},\"reissuedLeaf\":{}}}",
                identity.server_spki_sha256,
                changes.created_ca,
                changes.created_server_key,
                changes.renewed_ca,
                changes.reissued_leaf
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
