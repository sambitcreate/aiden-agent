//! port-of: main/services/peer-lan-addresses.test.ts

use std::collections::HashMap;
use std::sync::Arc;

use aiden_peer::{LookupAddress, LookupError, LookupFn, LookupOptions, MAX_PEER_LAN_ADDRESSES, PeerLanAddresses};
use pretty_assertions::assert_eq;

fn resolver(known: &[(&str, &str)]) -> LookupFn {
    let map: HashMap<String, String> = known.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    Arc::new(move |hostname: &str, _options: LookupOptions| {
        if let Some(addr) = map.get(hostname) {
            Ok(vec![LookupAddress { address: addr.clone(), family: 4 }])
        } else {
            Err(LookupError::new("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}")))
        }
    })
}

/// ts: a .local name the system cannot resolve reaches the address remembered for that installation
#[test]
fn a_local_name_the_system_cannot_resolve_reaches_the_address_remembered_for_that_installation() {
    let book = PeerLanAddresses::new(resolver(&[("known.local", "10.0.0.2"), ("example.com", "93.184.216.34")]));
    book.remember("install_studio", "192.168.1.20");
    let studio = book.lookup_for("install_studio");

    assert_eq!(
        studio("studio-mac.local", LookupOptions::default()),
        Ok(vec![LookupAddress { address: "192.168.1.20".to_owned(), family: 4 }])
    );
    assert_eq!(
        studio("studio-mac.local.", LookupOptions { all: true, family: None }),
        Ok(vec![LookupAddress { address: "192.168.1.20".to_owned(), family: 4 }])
    );
    // The system's answer wins whenever it has one.
    assert_eq!(
        studio("known.local", LookupOptions::default()),
        Ok(vec![LookupAddress { address: "10.0.0.2".to_owned(), family: 4 }])
    );
    // Other names, IPv6-only lookups and other installations are not redirected.
    assert_eq!(studio("studio.example", LookupOptions::default()).unwrap_err().code, "ENOTFOUND");
    assert_eq!(
        studio("studio-mac.local", LookupOptions { all: false, family: Some(6) }).unwrap_err().code,
        "ENOTFOUND"
    );
    let other = book.lookup_for("install_other");
    assert_eq!(other("studio-mac.local", LookupOptions::default()).unwrap_err().code, "ENOTFOUND");
}

/// ts: only IPv4 addresses are kept, the latest per installation, for a bounded number of installations
#[test]
fn only_ipv4_addresses_are_kept_the_latest_per_installation_for_a_bounded_number_of_installations() {
    let book = PeerLanAddresses::new(resolver(&[]));
    book.remember("install_a", "fe80::1");
    book.remember("install_a", "studio-mac.local");
    assert_eq!(book.address("install_a"), None);

    book.remember("install_a", "192.168.1.20");
    book.remember("install_a", "192.168.1.21");
    assert_eq!(book.address("install_a").as_deref(), Some("192.168.1.21"));

    for index in 0..MAX_PEER_LAN_ADDRESSES {
        book.remember(&format!("install_{index}"), "10.0.0.1");
    }
    assert_eq!(book.address("install_a"), None, "the oldest installation is dropped");
    assert_eq!(book.address(&format!("install_{}", MAX_PEER_LAN_ADDRESSES - 1)).as_deref(), Some("10.0.0.1"));
}

/// ts: authenticated interface hints retain all bounded alternatives and can be discarded
#[test]
fn authenticated_interface_hints_retain_all_bounded_alternatives_and_can_be_discarded() {
    let book = PeerLanAddresses::new(resolver(&[]));
    book.remember_all("studio", &["192.168.1.4", "10.1.0.7", "192.168.1.4", "fe80::1"]);
    assert_eq!(
        book.lookup_for("studio")("studio.local", LookupOptions { all: true, family: None }),
        Ok(vec![
            LookupAddress { address: "192.168.1.4".to_owned(), family: 4 },
            LookupAddress { address: "10.1.0.7".to_owned(), family: 4 },
        ])
    );
    book.forget("studio");
    assert_eq!(book.lookup_for("studio")("studio.local", LookupOptions::default()).unwrap_err().code, "ENOTFOUND");
}
