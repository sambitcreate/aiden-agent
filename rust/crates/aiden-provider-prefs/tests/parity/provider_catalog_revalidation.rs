//! port-of: renderer/lib/provider-catalog-revalidation.test.ts

use aiden_provider_prefs::catalog_revalidation::{CatalogRevalidation, IntervalScheduler};

#[derive(Default)]
struct FakeTimer {
    interval: Option<u64>,
    cleared: bool,
}

impl IntervalScheduler for FakeTimer {
    type Handle = u32;

    fn set_interval(&mut self, ms: u64) -> u32 {
        self.interval = Some(ms);
        1
    }

    fn clear_interval(&mut self, _: u32) {
        self.cleared = true;
    }
}

/// ts: each tick revalidates the lists and hands the new providers on; nothing runs before the first tick
#[test]
fn each_tick_revalidates_the_lists_and_hands_the_new_providers_on_nothing_runs_before_the_first_tick() {
    let mut timer = FakeTimer::default();
    let mut seen: Vec<Vec<String>> = Vec::new();
    let mut calls = 0;
    let mut revalidation = CatalogRevalidation::start(&mut timer);
    // Shorter than main's 4-hour freshness window.
    assert!(timer.interval.unwrap() < 4 * 60 * 60 * 1000);
    assert_eq!(calls, 0, "the launch refresh already ran; the timer waits a full interval");
    for _ in 0..2 {
        if revalidation.tick() {
            calls += 1;
            let result: Result<Vec<String>, ()> = Ok(vec![format!("list-{calls}")]);
            if let Some(providers) = revalidation.complete(result) {
                seen.push(providers);
            }
        }
    }
    assert_eq!(seen, [vec!["list-1".to_owned()], vec!["list-2".to_owned()]]);
}

/// ts: a slow refresh is not stacked, a failed one is quiet, and stopping drops a late answer
#[test]
fn a_slow_refresh_is_not_stacked_a_failed_one_is_quiet_and_stopping_drops_a_late_answer() {
    let mut timer = FakeTimer::default();
    let mut seen: Vec<String> = Vec::new();
    let mut calls = 0;
    let mut revalidation = CatalogRevalidation::start(&mut timer);
    if revalidation.tick() {
        calls += 1;
        if let Some(p) = revalidation.complete(Err::<String, _>("offline")) {
            seen.push(p);
        }
    }
    assert!(seen.is_empty(), "a failure changes nothing");
    // The second refresh stays in flight across the next tick.
    if revalidation.tick() {
        calls += 1;
    }
    if revalidation.tick() {
        calls += 1;
    }
    assert_eq!(calls, 2, "the second tick waits for the refresh in flight");
    revalidation.stop(&mut timer);
    if let Some(p) = revalidation.complete(Ok::<_, ()>("late".to_owned())) {
        seen.push(p);
    }
    assert!(seen.is_empty());
    assert!(timer.cleared);
}
