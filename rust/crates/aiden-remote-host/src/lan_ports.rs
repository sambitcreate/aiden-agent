//! `aiden-remote-ports.ts`: per-profile LAN listener port ranges.

use std::net::{Ipv4Addr, TcpListener};

use aiden_profile::RuntimeProfileId;

/// `AIDEN_REMOTE_PRODUCTION_LAN_PORT`.
pub const PRODUCTION_LAN_PORT: u32 = 49_220;
/// `AIDEN_REMOTE_DEVELOPMENT_LAN_PORT`.
pub const DEVELOPMENT_LAN_PORT: u32 = 50_220;
/// `AIDEN_REMOTE_PORT_PAIR_CANDIDATE_COUNT`.
pub const PORT_PAIR_CANDIDATE_COUNT: u32 = 64;

const fn last_lan_port(first: u32) -> u32 {
    first + (PORT_PAIR_CANDIDATE_COUNT - 1) * 2
}

/// `aidenRemoteDefaultLanPort`.
pub const fn default_lan_port(profile: RuntimeProfileId) -> u32 {
    match profile {
        RuntimeProfileId::Development => DEVELOPMENT_LAN_PORT,
        RuntimeProfileId::Production => PRODUCTION_LAN_PORT,
    }
}

/// `isAidenRemoteReservedLanPort`.
pub fn is_reserved_lan_port(port: i64, profile: RuntimeProfileId) -> bool {
    let first = i64::from(default_lan_port(profile));
    port >= first && port <= i64::from(last_lan_port(default_lan_port(profile)))
}

/// `aidenRemotePortCandidatesForRange`.
pub fn port_candidates_for_range(preferred: i64, first_dynamic: u32) -> Vec<u32> {
    let mut values: Vec<u32> = Vec::new();
    let mut add = |port: i64| {
        if port > 0
            && port < 65_535
            && port % 2 == 0
            && let Ok(port) = u32::try_from(port)
            && !values.contains(&port)
        {
            values.push(port);
        }
    };
    add(preferred);
    for index in 0..PORT_PAIR_CANDIDATE_COUNT {
        add(i64::from(first_dynamic + index * 2));
    }
    values.truncate(PORT_PAIR_CANDIDATE_COUNT as usize);
    values
}

/// `aidenRemotePortCandidatesForProfile(profile, preferredPort?)`.
pub fn port_candidates_for_profile(profile: RuntimeProfileId, preferred: Option<i64>) -> Vec<u32> {
    let preferred = preferred.unwrap_or_else(|| i64::from(default_lan_port(profile)));
    let other = match profile {
        RuntimeProfileId::Development => RuntimeProfileId::Production,
        RuntimeProfileId::Production => RuntimeProfileId::Development,
    };
    let safe = if is_reserved_lan_port(preferred, other) { i64::from(default_lan_port(profile)) } else { preferred };
    port_candidates_for_range(safe, default_lan_port(profile))
}

/// A free even loopback port, held until the listener drops. Remote needs an even port, but Linux
/// answers port 0 with odd ones until they run out, so there the port below an odd one is tried.
pub fn hold_even_loopback_port() -> Option<(TcpListener, u32)> {
    let mut held = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind((Ipv4Addr::LOCALHOST, 0))).ok()?;
    let mut port = held.local_addr().ok()?.port();
    if cfg!(target_os = "linux") && !port.is_multiple_of(2) {
        port -= 1;
        held = aiden_core::spawn_lock::with_spawn_lock(|| TcpListener::bind((Ipv4Addr::LOCALHOST, port))).ok()?;
    }
    (port.is_multiple_of(2) && (1024..65_534).contains(&port)).then(|| (held, u32::from(port)))
}
