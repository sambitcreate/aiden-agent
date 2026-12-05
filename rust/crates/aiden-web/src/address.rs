//! Address classification: `isPublicAddress` (web-fetch-transport.ts) and `isPrivateIpAddress`
//! (renderer/shared/scheduled-task-trigger.ts).

use std::net::{Ipv4Addr, Ipv6Addr};

const BLOCKED_V4: [([u8; 4], u32); 15] = [
    ([0, 0, 0, 0], 8),
    ([10, 0, 0, 0], 8),
    ([100, 64, 0, 0], 10),
    ([127, 0, 0, 0], 8),
    ([169, 254, 0, 0], 16),
    ([172, 16, 0, 0], 12),
    ([192, 0, 0, 0], 24),
    ([192, 0, 2, 0], 24),
    ([192, 88, 99, 0], 24),
    ([192, 168, 0, 0], 16),
    ([198, 18, 0, 0], 15),
    ([198, 51, 100, 0], 24),
    ([203, 0, 113, 0], 24),
    ([224, 0, 0, 0], 4),
    ([240, 0, 0, 0], 4),
];

const BLOCKED_V6: [(&str, u32); 12] = [
    ("::", 128),
    ("::1", 128),
    ("64:ff9b::", 96),
    ("64:ff9b:1::", 48),
    ("100::", 64),
    ("2001::", 32),
    ("2001:db8::", 32),
    ("2002::", 16),
    ("fc00::", 7),
    ("fe80::", 10),
    ("fec0::", 10),
    ("ff00::", 8),
];

fn v4_blocked(ip: Ipv4Addr) -> bool {
    let value = u32::from(ip);
    BLOCKED_V4.iter().any(|(net, prefix)| {
        let mask = if *prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
        value & mask == u32::from(Ipv4Addr::from(*net)) & mask
    })
}

fn v6_blocked(ip: Ipv6Addr) -> bool {
    let value = u128::from(ip);
    BLOCKED_V6.iter().any(|(net, prefix)| {
        let Ok(net) = net.parse::<Ipv6Addr>() else { return false };
        let mask = if *prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
        value & mask == u128::from(net) & mask
    })
}

/// Node's `isIP` for IPv4: four dotted decimal parts without leading zeros.
fn parse_v4(address: &str) -> Option<Ipv4Addr> {
    address.parse::<Ipv4Addr>().ok()
}

fn parse_v6(address: &str) -> Option<Ipv6Addr> {
    // Node accepts a zone index (`fe80::1%eth0`); the address part decides.
    let bare = address.split('%').next().unwrap_or(address);
    bare.parse::<Ipv6Addr>().ok()
}

fn embedded_ipv4(address: &str) -> Option<String> {
    let lower = address.to_ascii_lowercase();
    let rest = lower.strip_prefix("::")?;
    let dotted = rest.strip_prefix("ffff:").unwrap_or(rest);
    if dotted.split('.').count() == 4
        && dotted.split('.').all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(dotted.to_owned());
    }
    let hex = rest.strip_prefix("ffff:")?;
    let (high, low) = hex.split_once(':')?;
    let group = |g: &str| {
        ((1..=4).contains(&g.len()) && g.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(g, 16).ok())
            .flatten()
    };
    let (h, l) = (group(high)?, group(low)?);
    Some(format!("{}.{}.{}.{}", h >> 8, h & 255, l >> 8, l & 255))
}

/// `isPublicAddress`: whether an IP literal is a public unicast address.
pub fn is_public_address(address: &str) -> bool {
    if let Some(v4) = parse_v4(address) {
        return !v4_blocked(v4);
    }
    let Some(v6) = parse_v6(address) else { return false };
    if let Some(mapped) = embedded_ipv4(address) {
        return is_public_address(&mapped);
    }
    // Only global unicast (2000::/3) is public.
    let bytes = address.as_bytes();
    let starts_global = matches!(bytes.first(), Some(b'2' | b'3'))
        && address[1..].find(':').is_some_and(|i| i <= 3 && address[1..1 + i].bytes().all(|b| b.is_ascii_hexdigit()));
    if !starts_global {
        return false;
    }
    !v6_blocked(v6)
}

fn private_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 || !parts.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let n: Vec<u32> = parts.iter().map(|p| p.parse::<u32>().unwrap_or(0)).collect();
    let (a, b, c) = (n[0], n[1], n[2]);
    a == 0
        || a == 10
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn ipv4_from_groups(high: &str, low: &str) -> String {
    let h = u32::from_str_radix(high, 16).unwrap_or(0);
    let l = u32::from_str_radix(low, 16).unwrap_or(0);
    format!("{}.{}.{}.{}", h >> 8, h & 255, l >> 8, l & 255)
}

fn hex_group(g: &str) -> bool {
    (1..=4).contains(&g.len()) && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn private_ipv6(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(&format!("http://[{raw}]")) else { return true };
    let Some(host) = url.host_str() else { return true };
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    if ip == "::" || ip == "::1" {
        return true;
    }
    for prefix in ["::ffff:", "64:ff9b::", "::"] {
        if let Some(rest) = ip.strip_prefix(prefix)
            && let Some((high, low)) = rest.split_once(':')
            && hex_group(high)
            && hex_group(low)
        {
            return private_ipv4(&ipv4_from_groups(high, low));
        }
    }
    if ip.starts_with("64:ff9b:1:") {
        return true;
    }
    let first = ip.split(':').next().unwrap_or("");
    let lead = |p: &str, max_extra: usize, second: &[u8]| {
        first.len() > p.len()
            && first.len() <= p.len() + 1 + max_extra
            && first.starts_with(p)
            && second.contains(&first.as_bytes()[p.len()])
            && first.bytes().all(|b| b.is_ascii_hexdigit())
            && ip.len() > first.len()
    };
    lead("f", 2, b"cd")
        || lead("fe", 1, b"89ab")
        || lead("fe", 1, b"cdef")
        || (first.starts_with("ff") && first.len() <= 4 && ip.len() > first.len())
        || ip.starts_with("2001:db8:")
}

/// `isPrivateIpAddress`: this computer, a private or link-local network, or otherwise not public.
pub fn is_private_ip_address(value: &str) -> bool {
    let ip = if value.starts_with('[') && value.ends_with(']') && value.len() >= 2 {
        &value[1..value.len() - 1]
    } else {
        value
    };
    if ip.contains(':') { private_ipv6(ip) } else { private_ipv4(ip) }
}
