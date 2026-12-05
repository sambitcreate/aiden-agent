//! port-of: main/services/public-only-fetch.test.ts
//!
//! `fetchBotWatchUrl` wraps the refusal as `{ ok: false, error }`; here the fetch's own
//! [`PublicOnlyError::Refused`] message is asserted. The Bot HTTPS server is a loopback listener
//! that counts TCP connections (the refusal happens before any connection, so TLS never starts).
//! The system-DNS case injects the resolver the test patches into `dns.lookup`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use aiden_web::is_private_ip_address;
use aiden_web::public_only::{PublicOnlyError, PublicOnlyFetch, PublicOnlyFetchSurface};
use aiden_web::transport::Lookup;

use crate::support::{RawServer, Reply, http};

fn resolves_to(addresses: &[&str]) -> Arc<dyn Lookup> {
    let list: Vec<IpAddr> = addresses.iter().map(|a| a.parse().unwrap()).collect();
    Arc::new(move |_: &str| -> std::io::Result<Vec<IpAddr>> { Ok(list.clone()) })
}

fn refused(result: Result<aiden_web::public_only::PublicOnlyResponse, PublicOnlyError>) -> String {
    match result {
        Err(PublicOnlyError::Refused(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// ts: a watch Aiden proposed refuses a name that resolves to this computer or a private network, before connecting
#[test]
fn a_watch_aiden_proposed_refuses_a_name_that_resolves_to_this_computer_or_a_private_network_before_connecting() {
    let server = RawServer::start(|_| Reply::Bytes(http(200, &[], b"status: ok")));
    for addresses in
        [&["127.0.0.1"][..], &["10.1.2.3"], &["93.184.215.14", "192.168.1.20"], &["::ffff:10.0.0.1"], &["fe80::1"]]
    {
        let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Task).with_resolve(resolves_to(addresses));
        assert_eq!(
            refused(fetch.get("https://status.example.com/")),
            "status.example.com points at this computer or a private network, which a watch Aiden proposed can't check. Set it up yourself in the task editor to watch it.",
            "{addresses:?}"
        );
    }
    let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Task).with_resolve(resolves_to(&["93.184.215.14"]));
    // An IP literal is checked without a lookup.
    refused(fetch.get(&format!("https://[::ffff:7f00:1]:{}/", server.port())));
    assert_eq!(server.hits(), 0, "nothing ever reached the private address");
}

/// ts: a watch a Bot proposed refuses loopback and private DNS answers with Bot profile guidance, before connecting
#[test]
fn a_watch_a_bot_proposed_refuses_loopback_and_private_dns_answers_with_bot_profile_guidance_before_connecting() {
    let server = RawServer::start(|_| Reply::Bytes(http(200, &[], b"internal: secret")));
    let port = server.port();
    let message = "internal-corp.example points at this computer or a private network, which requires your approval. Edit it in the Bot's profile and approve this address to watch it.";
    for addresses in [
        &["127.0.0.1"][..],
        &["::1"],
        &["10.1.2.3"],
        &["93.184.215.14", "172.16.0.5"],
        &["::ffff:127.0.0.1"],
        &["fe80::1"],
    ] {
        let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Bot).with_resolve(resolves_to(addresses));
        assert_eq!(
            refused(fetch.get(&format!("https://internal-corp.example:{port}/status"))),
            message,
            "{addresses:?}"
        );
    }
    let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Bot).with_resolve(resolves_to(&["93.184.215.14"]));
    let literal = refused(fetch.get(&format!("https://[fd00::1]:{port}/status")));
    assert!(literal.ends_with("Edit it in the Bot's profile and approve this address to watch it."));
    // The production Bot fetch, with the system resolver answering loopback for this name.
    let system = PublicOnlyFetch::new(PublicOnlyFetchSurface::Bot).with_resolve(Arc::new(
        |host: &str| -> std::io::Result<Vec<IpAddr>> {
            assert_eq!(host, "internal-corp.example");
            Ok(vec!["127.0.0.1".parse().unwrap()])
        },
    ));
    assert_eq!(refused(system.get(&format!("https://internal-corp.example:{port}/status"))), message);
    assert_eq!(server.hits(), 0, "no HTTPS request reached loopback");
    assert_eq!(server.connections.load(std::sync::atomic::Ordering::SeqCst), 0, "no TCP socket opened to loopback");
}

/// ts: the connection goes to the address that was checked, not to a second lookup
#[test]
fn the_connection_goes_to_the_address_that_was_checked_not_to_a_second_lookup() {
    let server = RawServer::start(|_| Reply::Bytes(http(200, &[], b"status: ok")));
    // The resolver is the only way this made-up name reaches the local server; here it counts
    // as public, so the request is allowed and connects there.
    let fetch = PublicOnlyFetch::new(PublicOnlyFetchSurface::Task)
        .with_resolve(resolves_to(&["127.0.0.1"]))
        .with_is_private(Arc::new(|_: &str| false))
        .with_timeout(Duration::from_secs(5));
    let response = fetch.get(&format!("http://watch.example.test:{}/status", server.port())).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.text(), "status: ok");
    assert_eq!(server.hits(), 1);
}

/// ts: resolved addresses are judged like address literals
#[test]
fn resolved_addresses_are_judged_like_address_literals() {
    for address in [
        "127.0.0.1",
        "10.0.0.8",
        "172.20.1.1",
        "192.168.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "198.18.0.1",
        "192.0.0.8",
        "224.0.0.1",
        "255.255.255.255",
        "0.0.0.0",
        "::1",
        "::",
        "::ffff:192.168.1.1",
        "::7f00:1",
        "64:ff9b::a00:1",
        "fd00::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
        "2001:db8::1",
    ] {
        assert!(is_private_ip_address(address), "{address}");
    }
    for address in ["93.184.215.14", "8.8.8.8", "2606:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
        assert!(!is_private_ip_address(address), "{address}");
    }
}
