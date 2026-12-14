//! Port of `main/services/peer-lan-addresses.ts`: bounded in-memory `.local` IPv4 fallback
//! resolver book keyed by remote installation id.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, PoisonError};

use indexmap::IndexMap;

/// Installations whose Bonjour address is kept at once (`MAX_PEER_LAN_ADDRESSES`).
pub const MAX_PEER_LAN_ADDRESSES: usize = 64;
const MAX_ADDRESSES_PER_HOST: usize = 8;

/// Options for a host lookup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LookupOptions {
    /// Return every address rather than only the first.
    pub all: bool,
    /// Restrict to IPv4 (`Some(4)`) or IPv6 (`Some(6)`).
    pub family: Option<u8>,
}

/// One resolved address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupAddress {
    /// IPv4 or IPv6 address literal.
    pub address: String,
    /// `4` or `6`.
    pub family: u8,
}

/// A DNS lookup failure with a Node-style error code (`ENOTFOUND`, `EAI_AGAIN`, …).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct LookupError {
    /// Stable OS error code.
    pub code: String,
    /// Human/diagnostic message (never exposed past the transport).
    pub message: String,
}

impl LookupError {
    /// Creates a lookup error.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }
}

/// Pluggable DNS lookup function (`LookupFunction`).
pub type LookupFn = Arc<dyn Fn(&str, LookupOptions) -> Result<Vec<LookupAddress>, LookupError> + Send + Sync>;

/// System resolver backed by `std::net::ToSocketAddrs`.
pub fn system_lookup() -> LookupFn {
    Arc::new(|hostname: &str, options: LookupOptions| {
        use std::net::ToSocketAddrs as _;
        let iter = (hostname, 0u16)
            .to_socket_addrs()
            .map_err(|err| LookupError::new("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}: {err}")))?;
        let mut results = Vec::new();
        for addr in iter {
            let (text, family) = match addr.ip() {
                std::net::IpAddr::V4(v4) => (v4.to_string(), 4u8),
                std::net::IpAddr::V6(v6) => (v6.to_string(), 6u8),
            };
            if options.family.is_some_and(|want| want != family) {
                continue;
            }
            if !results.iter().any(|existing: &LookupAddress| existing.address == text) {
                results.push(LookupAddress { address: text, family });
            }
            if !options.all {
                break;
            }
        }
        if results.is_empty() {
            return Err(LookupError::new("ENOTFOUND", format!("getaddrinfo ENOTFOUND {hostname}")));
        }
        Ok(results)
    })
}

/// Returns true iff `text` is a strict IPv4 address literal.
pub fn is_ipv4(text: &str) -> bool {
    text.parse::<Ipv4Addr>().is_ok()
}

/// Returns true iff `hostname` ends with `.local` or `.local.` (ASCII case-insensitive).
pub fn is_local_mdns_hostname(hostname: &str) -> bool {
    let stripped = hostname.strip_suffix('.').unwrap_or(hostname);
    stripped.len() > ".local".len()
        && stripped.as_bytes()[stripped.len() - ".local".len()..].eq_ignore_ascii_case(b".local")
}

/// Memory-only `.local` IPv4 fallback book (`PeerLanAddresses`).
#[derive(Clone)]
pub struct PeerLanAddresses {
    addresses: Arc<Mutex<IndexMap<String, Vec<String>>>>,
    resolve: LookupFn,
}

impl Default for PeerLanAddresses {
    fn default() -> Self {
        Self::new(system_lookup())
    }
}

impl PeerLanAddresses {
    /// Creates a new book with the given primary resolver.
    pub fn new(resolve: LookupFn) -> Self {
        Self { addresses: Arc::new(Mutex::new(IndexMap::new())), resolve }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, IndexMap<String, Vec<String>>> {
        self.addresses.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers one IPv4 address for `instance_id` (replaces any prior addresses).
    pub fn remember(&self, instance_id: &str, address: &str) {
        self.remember_all(instance_id, &[address]);
    }

    /// Remembers up to 8 deduplicated IPv4 addresses for `instance_id`.
    pub fn remember_all(&self, instance_id: &str, addresses: &[&str]) {
        let mut valid: Vec<String> = Vec::new();
        for addr in addresses {
            if is_ipv4(addr) && !valid.iter().any(|existing| existing == addr) {
                valid.push((*addr).to_owned());
                if valid.len() == MAX_ADDRESSES_PER_HOST {
                    break;
                }
            }
        }
        if valid.is_empty() {
            return;
        }
        let mut map = self.lock();
        map.shift_remove(instance_id);
        map.insert(instance_id.to_owned(), valid);
        while map.len() > MAX_PEER_LAN_ADDRESSES {
            map.shift_remove_index(0);
        }
    }

    /// The primary remembered IPv4 address for `instance_id`.
    pub fn address(&self, instance_id: &str) -> Option<String> {
        self.lock().get(instance_id).and_then(|list| list.first().cloned())
    }

    /// All remembered IPv4 addresses for `instance_id`.
    pub fn addresses(&self, instance_id: &str) -> Vec<String> {
        self.lock().get(instance_id).cloned().unwrap_or_default()
    }

    /// Discards remembered addresses for `instance_id`.
    pub fn forget(&self, instance_id: &str) {
        self.lock().shift_remove(instance_id);
    }

    /// Resolves through the primary resolver first; only when it fails for a `.local` name
    /// (and IPv6-only wasn't requested) falls back to the remembered IPv4 addresses for
    /// `instance_id`.
    pub fn lookup_for(&self, instance_id: &str) -> LookupFn {
        let addresses = Arc::clone(&self.addresses);
        let resolve = Arc::clone(&self.resolve);
        let instance_id = instance_id.to_owned();
        Arc::new(move |hostname: &str, options: LookupOptions| match resolve(hostname, options) {
            Ok(found) => Ok(found),
            Err(error) => {
                let remembered = addresses.lock().unwrap_or_else(PoisonError::into_inner).get(&instance_id).cloned();
                let Some(remembered) = remembered else {
                    return Err(error);
                };
                if options.family == Some(6) || !is_local_mdns_hostname(hostname) {
                    return Err(error);
                }
                if options.all {
                    Ok(remembered.into_iter().map(|address| LookupAddress { address, family: 4 }).collect())
                } else {
                    Ok(vec![LookupAddress { address: remembered[0].clone(), family: 4 }])
                }
            }
        })
    }
}
