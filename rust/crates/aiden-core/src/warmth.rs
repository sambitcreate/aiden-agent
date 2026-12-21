//! Pure warmth & idle-reaping state machine shared by MCP connections and ACP runtimes (`W4-3`).
//!
//! Tracks per-key activity, cold/idle thresholds, exponential ping-pong cooldown backoff when an
//! evicted server/session is rapidly re-used, one-per-sweep eviction throttling, and explicit
//! [`SweepPhase`] descriptors so idle subsystems arm **zero wake timers** when nothing is live.

use std::collections::BTreeMap;

/// Default periodic sweep cadence while at least one evictable resource is live (`20 s`).
pub const SWEEP_CADENCE_MS: i64 = 20_000;
/// Idle duration after which a resource transitions from [`Warmth::Hot`] to [`Warmth::Cold`] (`45 s`).
pub const COLD_TIMEOUT_MS: i64 = 45_000;
/// Idle duration after which an unbusy, unshielded resource becomes eligible for eviction (`10 min`).
pub const IDLE_TIMEOUT_MS: i64 = 10 * 60_000;
/// Initial ping-pong cooldown applied when a recently evicted resource is re-used (`15 s`).
pub const PING_PONG_COOLDOWN_INITIAL_MS: i64 = 15_000;
/// Maximum ping-pong cooldown after exponential doubling (`15s -> 30s -> 60s -> ... -> 960s`).
pub const PING_PONG_COOLDOWN_MAX_MS: i64 = 960_000;
/// Maximum resources evicted in a single sweep tick (`1`), preventing close storms.
pub const MAX_EVICT_PER_SWEEP: usize = 1;

/// Bound on remembered recently-evicted keys for ping-pong detection.
const MAX_EVICTION_HISTORY: usize = 256;

/// Tunable policy parameters for [`WarmthTracker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarmthConfig {
    pub sweep_cadence_ms: i64,
    pub cold_timeout_ms: i64,
    pub idle_timeout_ms: i64,
    pub ping_pong_initial_ms: i64,
    pub ping_pong_max_ms: i64,
    pub max_evict_per_sweep: usize,
}

impl Default for WarmthConfig {
    fn default() -> Self {
        Self {
            sweep_cadence_ms: SWEEP_CADENCE_MS,
            cold_timeout_ms: COLD_TIMEOUT_MS,
            idle_timeout_ms: IDLE_TIMEOUT_MS,
            ping_pong_initial_ms: PING_PONG_COOLDOWN_INITIAL_MS,
            ping_pong_max_ms: PING_PONG_COOLDOWN_MAX_MS,
            max_evict_per_sweep: MAX_EVICT_PER_SWEEP,
        }
    }
}

/// Temperature of a live tracked resource at a given timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warmth {
    /// Actively busy or used within `cold_timeout_ms` (`45 s`).
    Hot,
    /// Idle for at least `cold_timeout_ms` (`45 s`), or currently protected by a ping-pong cooldown.
    Cold,
    /// Idle past `idle_timeout_ms` (`10 min` by default) and past any ping-pong cooldown.
    Evictable,
}

/// Next-sweep scheduling descriptor returned by [`WarmthTracker::phase`] and
/// [`WarmthTracker::sweep`]. Callers arm a timer **only** when non-`Idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepPhase {
    /// No live idle resources exist — disarm any sweep timer (zero idle wakeups).
    Idle,
    /// At least one live idle resource exists; run the next sweep at `next_sweep_at_ms`.
    Scheduled { next_sweep_at_ms: i64 },
    /// Live idle resources are all currently shielded by ping-pong cooldowns until `until_ms`.
    Cooldown { until_ms: i64 },
}

#[derive(Debug, Clone, Copy)]
struct LiveEntry {
    last_used_ms: i64,
    busy: bool,
    cooldown_ms: i64,
    shield_until_ms: i64,
}

#[derive(Debug, Clone, Copy)]
struct EvictedHistory {
    evicted_at_ms: i64,
    cooldown_ms: i64,
}

/// Result of one [`WarmthTracker::sweep`] step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepOutcome {
    /// At most [`WarmthConfig::max_evict_per_sweep`] keys to close now (oldest idle first).
    pub evict: Vec<String>,
    /// Scheduling phase to apply after processing `evict`.
    pub next_phase: SweepPhase,
}

/// Pure, clock-injected warmth and idle-reaping tracker for MCP servers and ACP sessions.
#[derive(Debug, Clone)]
pub struct WarmthTracker {
    config: WarmthConfig,
    live: BTreeMap<String, LiveEntry>,
    evicted: BTreeMap<String, EvictedHistory>,
    last_sweep_ms: Option<i64>,
}

impl Default for WarmthTracker {
    fn default() -> Self {
        Self::new(WarmthConfig::default())
    }
}

impl WarmthTracker {
    /// Creates a new tracker with `config`.
    #[must_use]
    pub fn new(config: WarmthConfig) -> Self {
        Self { config, live: BTreeMap::new(), evicted: BTreeMap::new(), last_sweep_ms: None }
    }

    /// Returns the active configuration.
    #[must_use]
    pub const fn config(&self) -> WarmthConfig {
        self.config
    }

    /// Number of currently live tracked keys.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    /// Records usage or activation of `key` at `now_ms`.
    ///
    /// If `key` was recently evicted and reactivated within its ping-pong window
    /// (`cooldown.max(ping_pong_initial_ms)`), its cooldown doubles (`15s -> 30s -> ... -> 960s`)
    /// and shields the resource from premature re-eviction until `now_ms + cooldown_ms`.
    pub fn record_use(&mut self, key: &str, now_ms: i64) -> SweepPhase {
        if let Some(entry) = self.live.get_mut(key) {
            entry.last_used_ms = now_ms;
            return self.phase(now_ms);
        }
        let (cooldown_ms, shield_until_ms) = match self.evicted.remove(key) {
            Some(prev) => {
                let elapsed = now_ms.saturating_sub(prev.evicted_at_ms);
                let window = prev.cooldown_ms.max(self.config.ping_pong_initial_ms);
                if elapsed <= window {
                    let next = if prev.cooldown_ms <= 0 {
                        self.config.ping_pong_initial_ms
                    } else {
                        prev.cooldown_ms.saturating_mul(2)
                    }
                    .min(self.config.ping_pong_max_ms);
                    (next, now_ms.saturating_add(next))
                } else {
                    (0, 0)
                }
            }
            None => (0, 0),
        };
        self.live.insert(key.to_owned(), LiveEntry { last_used_ms: now_ms, busy: false, cooldown_ms, shield_until_ms });
        self.phase(now_ms)
    }

    /// Marks `key` busy (in-flight tool/turn — never evicted) or idle again at `now_ms`.
    pub fn set_busy(&mut self, key: &str, busy: bool, now_ms: i64) -> SweepPhase {
        if !self.live.contains_key(key) {
            self.record_use(key, now_ms);
        }
        if let Some(entry) = self.live.get_mut(key) {
            entry.busy = busy;
            entry.last_used_ms = now_ms;
        }
        self.phase(now_ms)
    }

    /// Restores a key whose eviction was aborted after a busy race (re-inserts it into `live` as
    /// busy with its prior cooldown intact, without recording a ping-pong penalty).
    pub fn cancel_eviction_and_mark_busy(&mut self, key: &str, now_ms: i64) -> SweepPhase {
        let prev_cooldown = self.evicted.remove(key).map_or(0, |h| h.cooldown_ms);
        self.live.insert(
            key.to_owned(),
            LiveEntry { last_used_ms: now_ms, busy: true, cooldown_ms: prev_cooldown, shield_until_ms: 0 },
        );
        self.phase(now_ms)
    }

    /// Removes `key` after an explicit disconnect or shutdown (does not trigger ping-pong backoff).
    pub fn remove(&mut self, key: &str, now_ms: i64) -> SweepPhase {
        self.live.remove(key);
        if self.live.is_empty() {
            self.last_sweep_ms = None;
        }
        self.phase(now_ms)
    }

    /// Forgets all live and historical state for `key` (e.g., server removed from config).
    pub fn forget(&mut self, key: &str) {
        self.live.remove(key);
        self.evicted.remove(key);
        if self.live.is_empty() {
            self.last_sweep_ms = None;
        }
    }

    /// Clears all live entries (shutdown/reset).
    pub fn clear_live(&mut self) {
        self.live.clear();
        self.last_sweep_ms = None;
    }

    /// Returns the current [`Warmth`] classification of `key`, or `None` if not live.
    #[must_use]
    pub fn warmth(&self, key: &str, now_ms: i64) -> Option<Warmth> {
        let entry = self.live.get(key)?;
        if entry.busy {
            return Some(Warmth::Hot);
        }
        let idle = now_ms.saturating_sub(entry.last_used_ms);
        if idle >= self.config.idle_timeout_ms && now_ms >= entry.shield_until_ms {
            Some(Warmth::Evictable)
        } else if idle >= self.config.cold_timeout_ms {
            Some(Warmth::Cold)
        } else {
            Some(Warmth::Hot)
        }
    }

    /// Returns the active ping-pong cooldown in milliseconds for `key` (`0` if none).
    #[must_use]
    pub fn cooldown_ms(&self, key: &str) -> i64 {
        self.live.get(key).map(|e| e.cooldown_ms).or_else(|| self.evicted.get(key).map(|h| h.cooldown_ms)).unwrap_or(0)
    }

    /// Computes the current [`SweepPhase`] without mutating state. Returns [`SweepPhase::Idle`]
    /// whenever there are zero idle live entries so callers arm zero wake timers.
    #[must_use]
    pub fn phase(&self, now_ms: i64) -> SweepPhase {
        let mut any_idle = false;
        let mut earliest_due: Option<i64> = None;
        let mut earliest_unshielded_cooldown: Option<i64> = None;
        let mut any_unshielded = false;

        for entry in self.live.values() {
            if entry.busy {
                continue;
            }
            any_idle = true;
            let idle_due = entry.last_used_ms.saturating_add(self.config.idle_timeout_ms);
            let effective_due = idle_due.max(entry.shield_until_ms);
            earliest_due = Some(earliest_due.map_or(effective_due, |cur| cur.min(effective_due)));
            if now_ms < entry.shield_until_ms {
                earliest_unshielded_cooldown = Some(
                    earliest_unshielded_cooldown.map_or(entry.shield_until_ms, |cur| cur.min(entry.shield_until_ms)),
                );
            } else {
                any_unshielded = true;
            }
        }

        if !any_idle {
            return SweepPhase::Idle;
        }
        if !any_unshielded && let Some(until_ms) = earliest_unshielded_cooldown {
            return SweepPhase::Cooldown { until_ms };
        }
        let cadence_due = self.last_sweep_ms.map_or(now_ms.saturating_add(self.config.sweep_cadence_ms), |last| {
            last.saturating_add(self.config.sweep_cadence_ms)
        });
        let due = earliest_due.unwrap_or(cadence_due);
        let next_sweep_at_ms = due.max(cadence_due).max(now_ms);
        SweepPhase::Scheduled { next_sweep_at_ms }
    }

    /// Runs a sweep at `now_ms`.
    ///
    /// Respects [`WarmthConfig::sweep_cadence_ms`] (`20 s` between sweeps) and evicts at most
    /// [`WarmthConfig::max_evict_per_sweep`] (`1`) oldest eligible resource per sweep, recording
    /// eviction history for ping-pong backoff detection.
    pub fn sweep(&mut self, now_ms: i64) -> SweepOutcome {
        if let Some(last) = self.last_sweep_ms
            && now_ms.saturating_sub(last) < self.config.sweep_cadence_ms
        {
            return SweepOutcome { evict: Vec::new(), next_phase: self.phase(now_ms) };
        }
        self.last_sweep_ms = Some(now_ms);

        let limit = self.config.max_evict_per_sweep;
        let mut evict = Vec::new();
        while evict.len() < limit {
            let victim = self
                .live
                .iter()
                .filter(|(_, e)| {
                    !e.busy
                        && now_ms.saturating_sub(e.last_used_ms) >= self.config.idle_timeout_ms
                        && now_ms >= e.shield_until_ms
                })
                .min_by_key(|(k, e)| (e.last_used_ms, k.as_str()))
                .map(|(k, _)| k.clone());
            let Some(key) = victim else {
                break;
            };
            if let Some(removed) = self.live.remove(&key) {
                self.record_eviction_history(key.clone(), now_ms, removed.cooldown_ms);
                evict.push(key);
            }
        }
        if self.live.is_empty() {
            self.last_sweep_ms = None;
        }
        let next_phase = self.phase(now_ms);
        SweepOutcome { evict, next_phase }
    }

    fn record_eviction_history(&mut self, key: String, evicted_at_ms: i64, cooldown_ms: i64) {
        if self.evicted.len() >= MAX_EVICTION_HISTORY
            && let Some(oldest_key) = self.evicted.iter().min_by_key(|(_, h)| h.evicted_at_ms).map(|(k, _)| k.clone())
        {
            self.evicted.remove(&oldest_key);
        }
        self.evicted.insert(key, EvictedHistory { evicted_at_ms, cooldown_ms });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Clock, FakeClock};

    #[test]
    fn idle_tracker_returns_idle_phase_with_zero_wake_timers() {
        let clock = FakeClock::new(10_000);
        let mut tracker = WarmthTracker::default();
        assert_eq!(tracker.phase(clock.now_ms()), SweepPhase::Idle);

        tracker.set_busy("mcp-1", true, clock.now_ms());
        assert_eq!(tracker.warmth("mcp-1", clock.now_ms()), Some(Warmth::Hot));
        assert_eq!(tracker.phase(clock.now_ms()), SweepPhase::Idle, "busy entries need no idle sweep wake");

        tracker.set_busy("mcp-1", false, clock.now_ms());
        assert!(matches!(tracker.phase(clock.now_ms()), SweepPhase::Scheduled { .. }));

        let phase = tracker.remove("mcp-1", clock.now_ms());
        assert_eq!(phase, SweepPhase::Idle);
    }

    #[test]
    fn cancelling_raced_eviction_restores_busy_live_entry_without_ping_pong_penalty() {
        let clock = FakeClock::new(0);
        let mut tracker = WarmthTracker::default();
        tracker.record_use("acp-1", clock.now_ms());
        clock.advance(IDLE_TIMEOUT_MS as u64);
        assert_eq!(tracker.sweep(clock.now_ms()).evict, vec!["acp-1".to_owned()]);

        let phase = tracker.cancel_eviction_and_mark_busy("acp-1", clock.now_ms());
        assert_eq!(phase, SweepPhase::Idle);
        assert_eq!(tracker.warmth("acp-1", clock.now_ms()), Some(Warmth::Hot));
        assert_eq!(tracker.cooldown_ms("acp-1"), 0);
    }

    #[test]
    fn transitions_hot_to_cold_to_evictable_and_evicts_at_most_one_per_sweep() {
        let clock = FakeClock::new(0);
        let mut tracker = WarmthTracker::default();
        tracker.record_use("a", clock.now_ms());
        clock.advance(1_000);
        tracker.record_use("b", clock.now_ms());

        clock.advance(COLD_TIMEOUT_MS as u64);
        assert_eq!(tracker.warmth("a", clock.now_ms()), Some(Warmth::Cold));
        assert_eq!(tracker.warmth("b", clock.now_ms()), Some(Warmth::Cold));

        // Both cross the 10-minute idle threshold, yet MAX_EVICT_PER_SWEEP == 1 evicts only `a`.
        clock.advance(IDLE_TIMEOUT_MS as u64);
        let first = tracker.sweep(clock.now_ms());
        assert_eq!(first.evict, vec!["a".to_owned()]);
        assert!(matches!(first.next_phase, SweepPhase::Scheduled { .. }));

        // Sweeping again before the 20s cadence elapses is a no-op.
        clock.advance((SWEEP_CADENCE_MS - 1) as u64);
        let too_soon = tracker.sweep(clock.now_ms());
        assert!(too_soon.evict.is_empty());

        // After the 20s cadence, `b` is evicted and the phase returns to Idle (zero timers).
        clock.advance(1);
        let second = tracker.sweep(clock.now_ms());
        assert_eq!(second.evict, vec!["b".to_owned()]);
        assert_eq!(second.next_phase, SweepPhase::Idle);
    }

    #[test]
    fn ping_pong_cooldown_doubles_from_15s_up_to_960s_and_shields_eviction() {
        let clock = FakeClock::new(1_000);
        let mut tracker = WarmthTracker::new(WarmthConfig {
            idle_timeout_ms: 10_000,
            sweep_cadence_ms: 1_000,
            ..WarmthConfig::default()
        });
        tracker.record_use("srv", clock.now_ms());

        let expected_ladder = [15_000, 30_000, 60_000, 120_000, 240_000, 480_000, 960_000, 960_000];
        for expected_cooldown in expected_ladder {
            // Advance past both idle timeout and any active shield so the resource is evicted.
            let wait = (expected_cooldown.max(tracker.cooldown_ms("srv")) + 10_000) as u64;
            clock.advance(wait);
            let evicted = tracker.sweep(clock.now_ms());
            assert_eq!(evicted.evict, vec!["srv".to_owned()]);

            // Immediately re-use within the ping-pong window -> cooldown doubles!
            clock.advance(5_000);
            let phase = tracker.record_use("srv", clock.now_ms());
            assert_eq!(tracker.cooldown_ms("srv"), expected_cooldown);
            assert_eq!(phase, SweepPhase::Cooldown { until_ms: clock.now_ms() + expected_cooldown });

            // Even after idle_timeout_ms passes, the shield blocks premature re-eviction.
            clock.advance(10_000);
            let shielded = tracker.sweep(clock.now_ms());
            assert!(shielded.evict.is_empty(), "cooldown {expected_cooldown}ms must shield against eviction");
        }
    }
}
