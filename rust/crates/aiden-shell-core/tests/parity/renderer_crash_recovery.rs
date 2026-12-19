//! port-of: main/services/renderer-crash-recovery.test.ts

use aiden_shell_core::crash_recovery::{
    MAX_RENDERER_RECOVERIES_PER_WINDOW, RENDERER_CRASH_WINDOW_MS, decide_renderer_recovery,
};

/// ts: renderer recovery uses bounded backoff and stops a crash loop
#[test]
fn renderer_recovery_uses_bounded_backoff_and_stops_a_crash_loop() {
    let mut crashes: Vec<i64> = Vec::new();
    for (attempt, backoff_ms) in [(1, 250), (2, 500), (3, 1_000)] {
        let decision = decide_renderer_recovery(&crashes, 1_000 + attempt);
        crashes = decision.recent_crash_times;
        assert!(decision.retry);
        assert_eq!(decision.attempt as i64, attempt);
        assert_eq!(decision.backoff_ms, backoff_ms);
    }
    assert_eq!(crashes.len(), MAX_RENDERER_RECOVERIES_PER_WINDOW);
    let stopped = decide_renderer_recovery(&crashes, 1_010);
    assert!(!stopped.retry);
    assert_eq!(stopped.attempt, MAX_RENDERER_RECOVERIES_PER_WINDOW + 1);
    assert_eq!(stopped.backoff_ms, 0);
}

/// ts: renderer recovery forgets crashes outside the bounded window
#[test]
fn renderer_recovery_forgets_crashes_outside_the_bounded_window() {
    let decision = decide_renderer_recovery(&[1, 2, 3], RENDERER_CRASH_WINDOW_MS + 4);
    assert_eq!(decision.recent_crash_times, [RENDERER_CRASH_WINDOW_MS + 4]);
    assert_eq!(decision.attempt, 1);
}
