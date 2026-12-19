//! `loopback-ports.ts`: Aiden's own listening ports. Every Aiden service that listens registers
//! its port after a successful bind and removes it on close; live app frames may reach any
//! loopback server except these. This module only records.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// A registry of held ports. A port can be held twice (two services racing for a reused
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
        match holders.get(&port).copied() {
            Some(count) if count > 1 => {
                holders.insert(port, count - 1);
            }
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

    /// Every held port (`[...aidenLoopbackPorts]`).
    pub fn ports(&self) -> Vec<u16> {
        self.lock().keys().copied().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u16, usize>> {
        self.holders.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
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
