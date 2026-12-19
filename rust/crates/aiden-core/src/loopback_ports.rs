//! `main/services/loopback-ports.ts`: Aiden's own listening ports.
//!
//! Live app frames may reach any loopback server except these, so every Aiden service that listens
//! registers its port after a successful bind and removes it on close. This module only records.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// `AidenLoopbackPorts`: the held ports. A port can be held twice (two services racing for a reused
/// daemon), so holders are counted.
#[derive(Debug, Default)]
pub struct LoopbackPorts {
    holders: Mutex<HashMap<u16, usize>>,
}

impl LoopbackPorts {
    /// `add(port)`; `0` is ignored.
    pub fn add(&self, port: u16) {
        if port == 0 {
            return;
        }
        *self.lock().entry(port).or_insert(0) += 1;
    }

    /// `delete(port)`: drops one holder.
    pub fn delete(&self, port: u16) {
        let mut holders = self.lock();
        match holders.get_mut(&port) {
            Some(count) if *count > 1 => *count -= 1,
            Some(_) => {
                holders.remove(&port);
            }
            None => {}
        }
    }

    /// `has(port)`.
    pub fn has(&self, port: u16) -> bool {
        self.lock().contains_key(&port)
    }

    /// `snapshot()`: every held port.
    pub fn ports(&self) -> Vec<u16> {
        self.lock().keys().copied().collect()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u16, usize>> {
        self.holders.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `aidenLoopbackPorts`: the process-wide registry.
pub fn aiden_loopback_ports() -> &'static LoopbackPorts {
    static PORTS: OnceLock<LoopbackPorts> = OnceLock::new();
    PORTS.get_or_init(LoopbackPorts::default)
}

/// `registerListeningPort(server)`: registers `port` and returns a guard that removes it once.
#[must_use = "dropping the registration removes the port at once"]
pub fn register_listening_port(port: u16) -> PortRegistration {
    aiden_loopback_ports().add(port);
    PortRegistration { port }
}

/// Removes its port from [`aiden_loopback_ports`] when dropped.
#[derive(Debug)]
pub struct PortRegistration {
    port: u16,
}

impl Drop for PortRegistration {
    fn drop(&mut self) {
        aiden_loopback_ports().delete(self.port);
    }
}

/// `registerLoopbackUrlPort(read)`: registers the port of a loopback `http:` URL (an updater's
/// local feed proxy). Another scheme or host, or no explicit port, registers nothing.
pub fn register_loopback_url_port(url: &str) -> Option<PortRegistration> {
    loopback_url_port(url).map(register_listening_port)
}

fn loopback_url_port(url: &str) -> Option<u16> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = authority.rsplit_once(':')?;
    let is_loopback = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]";
    if !is_loopback || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // A URL parser drops `http:`'s default port, so `:80` is not an explicit port.
    port.parse().ok().filter(|port| *port != 0 && *port != 80)
}
