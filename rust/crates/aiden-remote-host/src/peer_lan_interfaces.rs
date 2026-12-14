//! `peerLanInterfaceAddresses` and `privatePeerAddress` (`main/services/peer-routes.ts`): the
//! RFC1918 IPv4 hints a host advertises with its `.local` peer route. Shared by the host
//! (`/server` peerRoutes) and the peer client (`aiden-peer` re-exports them).

use std::net::Ipv4Addr;

/// Only RFC1918 private IPv4 hints are accepted (`10/8`, `172.16/12`, `192.168/16`).
pub fn private_peer_address(address: &str) -> bool {
    let Ok(ip) = address.parse::<Ipv4Addr>() else {
        return false;
    };
    let [a, b, ..] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

/// One network interface entry (for `peer_lan_interface_addresses`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfaceAddress {
    /// Address string.
    pub address: String,
    /// Whether this is an internal/loopback interface.
    pub internal: bool,
    /// `"IPv4"` or `"IPv6"`.
    pub family: String,
}

fn is_virtual_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let is_digits_suffix =
        |prefix: &str| lower.strip_prefix(prefix).is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()));
    is_digits_suffix("lo")
        || is_digits_suffix("utun")
        || is_digits_suffix("tun")
        || is_digits_suffix("tap")
        || lower.starts_with("bridge")
        || lower.starts_with("br-")
        || lower.starts_with("docker")
        || lower.starts_with("veth")
        || lower.starts_with("vbox")
        || lower.starts_with("vmnet")
        || lower.starts_with("tailscale")
        || lower.starts_with("zt")
}

/// Filters host network interfaces to at most 8 deduplicated private IPv4 LAN addresses.
pub fn peer_lan_interface_addresses(interfaces: &[(String, Vec<NetworkInterfaceAddress>)]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, entries) in interfaces {
        if is_virtual_interface_name(name) {
            continue;
        }
        for entry in entries {
            if !entry.internal
                && entry.family == "IPv4"
                && private_peer_address(&entry.address)
                && !out.iter().any(|existing| existing == &entry.address)
            {
                out.push(entry.address.clone());
                if out.len() == 8 {
                    return out;
                }
            }
        }
    }
    out
}
