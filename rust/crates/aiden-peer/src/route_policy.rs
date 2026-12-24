//! Port of `main/services/peer-route-policy.ts`: route-check exponential backoff,
//! 30 s registry probe floor, and 5-minute failed LAN-switch cooldown.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use crate::routes::{NetworkInterfaceAddress, PeerRouteKind};

/// Reconnect delays after consecutive failures; the last step repeats (`PEER_BACKOFF_STEPS_MS`).
pub const PEER_BACKOFF_STEPS_MS: &[u64] = &[3_000, 4_000, 8_000, 16_000, 30_000];
/// Local retry delays for transient host feed errors (`PEER_FEED_BACKOFF_STEPS_MS`).
pub const PEER_FEED_BACKOFF_STEPS_MS: &[u64] = &[250, 500, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000];
/// Local feed retries allowed before the host supervisor takes over (`PEER_FEED_RETRY_LIMIT`).
pub const PEER_FEED_RETRY_LIMIT: usize = PEER_FEED_BACKOFF_STEPS_MS.len();
/// Each delay varies by up to this fraction either way (`PEER_BACKOFF_JITTER`).
pub const PEER_BACKOFF_JITTER: f64 = 0.2;
/// A connection that lasts this long resets the backoff schedule (`PEER_STABLE_MS`).
pub const PEER_STABLE_MS: u64 = 30_000;
/// Resume, unlock and network changes within this window cause one reconnect (`PEER_WAKE_COALESCE_MS`).
pub const PEER_WAKE_COALESCE_MS: u64 = 500;
/// Maximum random spread before reopening streams recycled by a wake probe (`PEER_RECYCLE_RECONNECT_JITTER_MS`).
pub const PEER_RECYCLE_RECONNECT_JITTER_MS: u64 = 500;

/// Applies bounded symmetric jitter to a positive delay (`peerJitterDelay`).
pub fn peer_jitter_delay(base: u64, random: impl FnOnce() -> f64) -> u64 {
    let factor = 1.0 + (random() * 2.0 - 1.0) * PEER_BACKOFF_JITTER;
    ((base as f64) * factor).round().max(0.0) as u64
}

fn stepped_backoff_delay(steps: &[u64], failures: u32, random: impl FnOnce() -> f64) -> u64 {
    let idx = (failures.max(1) as usize).min(steps.len()).saturating_sub(1);
    peer_jitter_delay(steps[idx], random)
}

/// Computes the jittered host reconnect backoff delay in ms (`peerBackoffDelay`).
pub fn peer_backoff_delay(failures: u32, random: impl FnOnce() -> f64) -> u64 {
    stepped_backoff_delay(PEER_BACKOFF_STEPS_MS, failures, random)
}

/// Computes the jittered local host-feed retry backoff delay in ms (`peerFeedBackoffDelay`).
pub fn peer_feed_backoff_delay(failures: u32, random: impl FnOnce() -> f64) -> u64 {
    stepped_backoff_delay(PEER_FEED_BACKOFF_STEPS_MS, failures, random)
}

/// Spreads immediate wake-probe recycles across sibling streams and hosts (`peerRecycleReconnectDelay`).
pub fn peer_recycle_reconnect_delay(random: impl FnOnce() -> f64) -> u64 {
    let r = random().clamp(0.0, 1.0);
    (r * (PEER_RECYCLE_RECONNECT_JITTER_MS as f64)).round() as u64
}

/// Stable digest of non-internal interface addresses (`peerNetworkFingerprint`).
pub fn peer_network_fingerprint(interfaces: &[(String, Vec<NetworkInterfaceAddress>)]) -> String {
    let mut addrs: Vec<&str> = interfaces
        .iter()
        .flat_map(|(_, entries)| entries.iter())
        .filter(|e| !e.internal)
        .map(|e| e.address.as_str())
        .collect();
    addrs.sort_unstable();
    addrs.join(",")
}

pub(crate) fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Initial interval before checking a saved LAN route while connected over Tailscale (`PEER_ROUTE_CHECK_INITIAL_MS`).
pub const PEER_ROUTE_CHECK_INITIAL_MS: u64 = 60_000;
/// Maximum backoff interval for unreachable LAN route checks (`PEER_ROUTE_CHECK_MAX_MS`, 30 minutes).
pub const PEER_ROUTE_CHECK_MAX_MS: u64 = 30 * 60_000;
/// Cooldown after a LAN switch attempt falls back to Tailscale (`PEER_ROUTE_SWITCH_COOLDOWN_MS`, 5 minutes).
pub const PEER_ROUTE_SWITCH_COOLDOWN_MS: u64 = 5 * 60_000;
/// Minimum floor between preferred-route probes in the registry (`PEER_ROUTE_CHECK_FLOOR_MS`, 30 seconds).
pub const PEER_ROUTE_CHECK_FLOOR_MS: u64 = 30_000;

#[derive(Debug, Clone, Default)]
struct HostRouteState {
    unreachable_count: u32,
    pending_lan_switch: bool,
    cooldown_until: i64,
    last_activity_at: i64,
}

/// Shared route-check backoff and failed-switch cooldown policy (`PeerRoutePolicy`).
///
/// Owned once by [`crate::registry::PeerHostRegistry`]: route probes and connects record outcomes
/// here, while [`crate::manager::PeerHostManager`] reads scheduling delays and resets backoff on
/// wake. Keeping one instance prevents double-counted failures and stale pending-switch cooldowns
/// across a re-pair.
#[derive(Debug, Default)]
pub struct PeerRoutePolicy {
    hosts: Mutex<HashMap<String, HostRouteState>>,
}

impl PeerRoutePolicy {
    /// Creates an empty route policy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HostRouteState>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True when `host_id` is currently suppressed by a failed LAN switch cooldown.
    #[must_use]
    pub fn is_cooling_down(&self, host_id: &str, now_ms: i64) -> bool {
        self.lock().get(host_id).is_some_and(|entry| now_ms < entry.cooldown_until)
    }

    /// True when the manager is allowed to run a LAN preference check now.
    #[must_use]
    pub fn can_check(&self, host_id: &str, now_ms: i64) -> bool {
        !self.is_cooling_down(host_id, now_ms)
    }

    /// True when the registry is allowed to probe LAN now (respects cooldown and 30 s floor).
    #[must_use]
    pub fn can_probe(&self, host_id: &str, now_ms: i64) -> bool {
        let hosts = self.lock();
        let Some(entry) = hosts.get(host_id) else {
            return true;
        };
        if now_ms < entry.cooldown_until {
            return false;
        }
        now_ms.saturating_sub(entry.last_activity_at) >= PEER_ROUTE_CHECK_FLOOR_MS as i64
    }

    /// Delay before the next scheduled LAN route check while connected over Tailscale.
    ///
    /// `jitter` spreads the backoff without ever shortening an active failed-switch cooldown.
    pub fn next_check_delay_ms(&self, host_id: &str, now_ms: i64, jitter: impl FnOnce(u64) -> u64) -> u64 {
        let (failures, cooldown_until) = {
            let hosts = self.lock();
            hosts.get(host_id).map_or((0u32, 0i64), |entry| (entry.unreachable_count, entry.cooldown_until))
        };
        let shift = failures.min(16);
        let raw = PEER_ROUTE_CHECK_INITIAL_MS.saturating_mul(1u64 << shift).min(PEER_ROUTE_CHECK_MAX_MS);
        let backoff = jitter(raw);
        let remaining_cooldown = cooldown_until.saturating_sub(now_ms).max(0) as u64;
        backoff.max(remaining_cooldown)
    }

    /// Records that a LAN probe started at `now_ms`.
    pub fn record_probe_start(&self, host_id: &str, now_ms: i64) {
        self.lock().entry(host_id.to_owned()).or_default().last_activity_at = now_ms;
    }

    /// Records that a scheduled LAN route check found LAN unreachable.
    pub fn record_unreachable(&self, host_id: &str) {
        let mut hosts = self.lock();
        let entry = hosts.entry(host_id.to_owned()).or_default();
        if entry.unreachable_count < 16 {
            entry.unreachable_count += 1;
        }
    }

    /// Records that `prefer_reachable_route` returned `true` and a switch to LAN is starting.
    pub fn record_switch_attempt(&self, host_id: &str) {
        let mut hosts = self.lock();
        let entry = hosts.entry(host_id.to_owned()).or_default();
        entry.pending_lan_switch = true;
        entry.unreachable_count = 0;
    }

    /// Records the route kind a host connected on.
    ///
    /// If a LAN switch was just attempted and the connection landed back on Tailscale, enforces
    /// the 5-minute cooldown before checking LAN again.
    pub fn record_connected_route(&self, host_id: &str, route_kind: Option<PeerRouteKind>, now_ms: i64) {
        let mut hosts = self.lock();
        let entry = hosts.entry(host_id.to_owned()).or_default();
        entry.last_activity_at = now_ms;
        match route_kind {
            Some(PeerRouteKind::Lan) => {
                entry.pending_lan_switch = false;
                entry.unreachable_count = 0;
                entry.cooldown_until = 0;
            }
            Some(PeerRouteKind::Tailscale) if entry.pending_lan_switch => {
                entry.pending_lan_switch = false;
                entry.unreachable_count = 0;
                entry.cooldown_until = now_ms.saturating_add(PEER_ROUTE_SWITCH_COOLDOWN_MS as i64);
            }
            _ => {}
        }
    }

    /// Resets exponential backoff (e.g. on wake/network change) while preserving any active switch cooldown.
    pub fn reset_backoff(&self, host_id: &str) {
        if let Some(entry) = self.lock().get_mut(host_id) {
            entry.unreachable_count = 0;
        }
    }

    /// Clears all policy state for `host_id` (disable/remove/re-pair).
    pub fn clear(&self, host_id: &str) {
        self.lock().remove(host_id);
    }

    /// Clears all policy state across every host.
    pub fn clear_all(&self) {
        self.lock().clear();
    }
}
