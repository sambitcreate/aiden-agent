//! `assertAidenRemoteEndpoint`: the one canonical spelling of a pairing endpoint,
//! `https://<authority>/api/aiden/v1`, with an ASCII-only authority grammar (canonical DNS name,
//! dotted-decimal IPv4 or bracketed IPv6, optional canonical port). The TS function then runs
//! WHATWG `new URL` as a second check; the raw grammar already excludes userinfo, query,
//! fragment, percent escapes and dot segments, so that check can never reject what this
//! grammar accepts and is not repeated here.

use crate::error::{ProtoError, fail};
use crate::limits::{BASE_PATH, MAX_ENDPOINT_PORT, MAX_ENDPOINT_UTF8_BYTES};

const NOT_CANONICAL: &str = "Pairing endpoint must be the canonical HTTPS Aiden v1 URL.";

fn is_canonical_ipv4(value: &str) -> bool {
    let octets: Vec<&str> = value.split('.').collect();
    octets.len() == 4
        && octets.iter().all(|octet| {
            let canonical = *octet == "0"
                || (!octet.is_empty()
                    && octet.len() <= 3
                    && !octet.starts_with('0')
                    && octet.bytes().all(|byte| byte.is_ascii_digit()));
            canonical && octet.parse::<u32>().is_ok_and(|number| number <= 255)
        })
}

fn ipv6_side(value: &str) -> Option<usize> {
    if value.is_empty() {
        return Some(0);
    }
    let groups: Vec<&str> = value.split(':').collect();
    if groups.iter().any(|group| group.is_empty()) {
        return None;
    }
    let mut count = 0;
    for (index, group) in groups.iter().enumerate() {
        if group.contains('.') {
            if index != groups.len() - 1 || !is_canonical_ipv4(group) {
                return None;
            }
            count += 2;
        } else {
            if group.is_empty() || group.len() > 4 || !group.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            count += 1;
        }
    }
    Some(count)
}

fn is_canonical_ipv6(value: &str) -> bool {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.') {
        return false;
    }
    let sides: Vec<&str> = value.split("::").collect();
    match sides.as_slice() {
        [whole] => ipv6_side(whole) == Some(8),
        [left, right] => {
            !left.contains('.')
                && matches!((ipv6_side(left), ipv6_side(right)), (Some(left), Some(right)) if left + right < 8)
        }
        _ => false,
    }
}

fn is_numeric(label: &str) -> bool {
    !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
}

fn is_canonical_dns_host(value: &str) -> bool {
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = value.split('.').collect();
    if labels.iter().any(|label| label.is_empty() || label.len() > 63) {
        return false;
    }
    if labels.iter().all(|label| is_numeric(label)) {
        return is_canonical_ipv4(value);
    }
    if labels.last().is_some_and(|label| is_numeric(label)) {
        return false;
    }
    labels.iter().all(|label| is_dns_label(label))
}

fn is_canonical_port(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 5
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(u8::is_ascii_digit)
        && value.parse::<u32>().is_ok_and(|port| (1..=MAX_ENDPOINT_PORT).contains(&port))
}

/// `isCanonicalAidenAuthority`.
pub fn is_canonical_authority(value: &str) -> bool {
    if value.chars().any(|character| (character as u32) > 0x7f || (character as u32) <= 0x20 || character == '\u{7f}') {
        return false;
    }
    let (host_ok, raw_port) = if let Some(rest) = value.strip_prefix('[') {
        let Some(closing) = value.find(']') else { return false };
        if closing <= 1 || rest.contains('[') || value[closing + 1..].contains(']') {
            return false;
        }
        let suffix = &value[closing + 1..];
        let port = if suffix.is_empty() {
            None
        } else if let Some(port) = suffix.strip_prefix(':') {
            Some(port)
        } else {
            return false;
        };
        (is_canonical_ipv6(&value[1..closing]), port)
    } else {
        if value.contains('[') || value.contains(']') {
            return false;
        }
        match value.find(':') {
            Some(first) if Some(first) != value.rfind(':') => return false,
            Some(first) => (is_canonical_dns_host(&value[..first]), Some(&value[first + 1..])),
            None => (is_canonical_dns_host(value), None),
        }
    };
    host_ok && raw_port.is_none_or(is_canonical_port)
}

/// `assertAidenRemoteEndpoint`.
pub fn assert_endpoint(value: &str) -> Result<(), ProtoError> {
    if value.len() > MAX_ENDPOINT_UTF8_BYTES {
        return fail(format!("Pairing endpoint exceeds {MAX_ENDPOINT_UTF8_BYTES} UTF-8 bytes."));
    }
    let authority = value.strip_prefix("https://").and_then(|rest| rest.strip_suffix(BASE_PATH));
    match authority {
        Some(authority)
            if !authority.is_empty() && !authority.contains(['/', '?', '#']) && is_canonical_authority(authority) =>
        {
            Ok(())
        }
        _ => fail(NOT_CANONICAL),
    }
}

/// The canonical endpoint for an authority (`host`, `host:port` or `[v6]:port`).
pub fn endpoint_for(authority: &str) -> Result<String, ProtoError> {
    let endpoint = format!("https://{authority}{BASE_PATH}");
    assert_endpoint(&endpoint)?;
    Ok(endpoint)
}
