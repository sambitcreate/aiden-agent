//! `main/services/renderer-crash-recovery.ts`: how often a crashed page may come back by itself.
//! Electron reloads its renderer with it; here the pages that can crash are the browser engine's.

/// Crashes older than this no longer count.
pub const RENDERER_CRASH_WINDOW_MS: i64 = 60_000;
/// Recoveries allowed inside the window before it counts as a crash loop.
pub const MAX_RENDERER_RECOVERIES_PER_WINDOW: usize = 3;
const BASE_RECOVERY_BACKOFF_MS: u64 = 250;
const MAX_RECOVERY_BACKOFF_MS: u64 = 2_000;

/// `RendererRecoveryDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryDecision {
    /// Pass these to the next decision.
    pub recent_crash_times: Vec<i64>,
    pub retry: bool,
    pub attempt: usize,
    pub backoff_ms: u64,
}

/// `decideRendererRecovery`.
#[must_use]
pub fn decide_renderer_recovery(prior_crash_times: &[i64], at_ms: i64) -> RecoveryDecision {
    let mut recent: Vec<i64> = prior_crash_times
        .iter()
        .copied()
        .filter(|at| *at > at_ms - RENDERER_CRASH_WINDOW_MS && *at <= at_ms)
        .chain([at_ms])
        .collect();
    let kept = recent.len().min(MAX_RENDERER_RECOVERIES_PER_WINDOW + 1);
    recent.drain(..recent.len() - kept);
    let attempt = recent.len();
    let retry = attempt <= MAX_RENDERER_RECOVERIES_PER_WINDOW;
    let backoff_ms = if retry { MAX_RECOVERY_BACKOFF_MS.min(BASE_RECOVERY_BACKOFF_MS << (attempt - 1)) } else { 0 };
    RecoveryDecision { recent_crash_times: recent, retry, attempt, backoff_ms }
}
