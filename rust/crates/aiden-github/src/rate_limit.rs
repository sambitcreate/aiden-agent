//! Per `(host, credential)` pause after GitHub reports a rate limit.
//!
//! Port of `main/services/github/github-rate-limit.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_core::{Clock, SystemClock};

const BASE_BACKOFF_MS: i64 = 60_000;
const MAX_BACKOFF_MS: i64 = 15 * 60_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitLease {
    pub scope: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Default)]
struct ScopeState {
    paused_until: i64,
    generation: u64,
    strikes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateLimitCheck {
    Ok(RateLimitLease),
    Paused { retry_at: i64 },
}

pub struct GitHubRateLimitGovernor {
    clock: Arc<dyn Clock>,
    scopes: Mutex<HashMap<String, ScopeState>>,
}

fn lock(m: &Mutex<HashMap<String, ScopeState>>) -> MutexGuard<'_, HashMap<String, ScopeState>> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl GitHubRateLimitGovernor {
    pub fn new(clock: Option<Arc<dyn Clock>>) -> Self {
        Self { clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())), scopes: Mutex::new(HashMap::new()) }
    }

    pub fn check(&self, scope: &str) -> RateLimitCheck {
        let mut guard = lock(&self.scopes);
        let state = guard.entry(scope.to_owned()).or_default();
        if state.paused_until > self.clock.now_ms() {
            return RateLimitCheck::Paused { retry_at: state.paused_until };
        }
        RateLimitCheck::Ok(RateLimitLease { scope: scope.to_owned(), generation: state.generation })
    }

    pub fn record_rate_limit(&self, scope: &str, retry_at: Option<i64>) -> i64 {
        let mut guard = lock(&self.scopes);
        let state = guard.entry(scope.to_owned()).or_default();
        let now = self.clock.now_ms();
        state.strikes = state.strikes.saturating_add(1);
        state.generation = state.generation.saturating_add(1);
        let until = match retry_at {
            Some(ts) if ts > now => ts,
            _ => {
                let shift = (state.strikes.saturating_sub(1)).min(10);
                let backoff = BASE_BACKOFF_MS.saturating_mul(1i64 << shift).min(MAX_BACKOFF_MS);
                now + backoff
            }
        };
        state.paused_until = state.paused_until.max(until);
        state.paused_until
    }

    pub fn record_success(&self, lease: &RateLimitLease) {
        let mut guard = lock(&self.scopes);
        let Some(state) = guard.get_mut(&lease.scope) else {
            return;
        };
        if lease.generation != state.generation {
            return;
        }
        state.strikes = 0;
        state.paused_until = 0;
    }

    pub fn paused_until(&self, scope: &str) -> Option<i64> {
        let guard = lock(&self.scopes);
        let until = guard.get(scope).map_or(0, |s| s.paused_until);
        (until > self.clock.now_ms()).then_some(until)
    }

    pub fn active_pauses(&self) -> Vec<(String, i64)> {
        let now = self.clock.now_ms();
        let guard = lock(&self.scopes);
        guard.iter().filter(|(_, s)| s.paused_until > now).map(|(k, s)| (k.clone(), s.paused_until)).collect()
    }
}
