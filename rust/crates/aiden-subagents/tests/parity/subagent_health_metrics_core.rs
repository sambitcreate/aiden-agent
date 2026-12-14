//! port-of: main/services/subagents/subagent-health-metrics-core.test.ts
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagents::health_metrics::{
    MAX_SUBAGENT_HEALTH_METRICS_DAYS, SubagentHealthMetricsAggregate, SubagentHealthMetricsDatabase,
    SubagentHealthMetricsDay, SubagentHealthMetricsPersistence, SubagentHealthMetricsRecorder,
    SubagentHealthMetricsService, SubagentHealthTerminalState, aggregate_subagent_health_metrics,
    create_empty_subagent_health_metrics, normalize_subagent_health_metrics, subagent_health_metrics_enabled,
};
use aiden_testkit::FakeClock;
use serde_json::{Value, json};

const MAX_SAFE_INT: u64 = (1u64 << 53) - 1;

struct MemoryPersistence {
    stored: Mutex<Value>,
    saves: Mutex<Vec<SubagentHealthMetricsDatabase>>,
    fail_on_attempt: Option<usize>,
    attempts: AtomicUsize,
}

impl MemoryPersistence {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stored: Mutex::new(serde_json::to_value(create_empty_subagent_health_metrics()).unwrap()),
            saves: Mutex::new(Vec::new()),
            fail_on_attempt: None,
            attempts: AtomicUsize::new(0),
        })
    }
    fn failing_on(attempt: usize) -> Arc<Self> {
        Arc::new(Self {
            stored: Mutex::new(serde_json::to_value(create_empty_subagent_health_metrics()).unwrap()),
            saves: Mutex::new(Vec::new()),
            fail_on_attempt: Some(attempt),
            attempts: AtomicUsize::new(0),
        })
    }
}

impl SubagentHealthMetricsPersistence for MemoryPersistence {
    fn load(&self) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let v = self.stored.lock().unwrap().clone();
        Box::pin(async move { Ok(v) })
    }
    fn save(&self, data: SubagentHealthMetricsDatabase) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_on_attempt == Some(attempt) {
            return Box::pin(async { Err("disk unavailable".to_owned()) });
        }
        *self.stored.lock().unwrap() = serde_json::to_value(&data).unwrap();
        self.saves.lock().unwrap().push(data);
        Box::pin(async { Ok(()) })
    }
}

fn utc_ms(year: i32, month: u32, day: u32, hour: u32, min: u32) -> i64 {
    // Howard Hinnant days_from_civil
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    (days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60) * 1000
}

/// ts: normalization keeps only the closed aggregate schema and merges duplicate days
#[test]
fn normalization_keeps_only_the_closed_aggregate_schema_and_merges_duplicate_days() {
    let metrics = normalize_subagent_health_metrics(&json!({
        "version": 1,
        "owner": "private-chat-id",
        "days": [
            {
                "date": "2026-07-28",
                "starts": 2.9,
                "completions": 1,
                "failures": -1,
                "timeouts": null,
                "peakConcurrency": 1,
                "cleanupFailures": 2,
                "task": "private task text"
            },
            {
                "date": "2026-07-28",
                "starts": MAX_SAFE_INT,
                "completions": 3,
                "failures": 2,
                "timeouts": 1,
                "peakConcurrency": 4,
                "cleanupFailures": 1,
                "path": "/private/workspace"
            },
            { "date": "2026-02-30", "starts": 100 },
            "not a day"
        ]
    }));
    assert_eq!(
        metrics,
        SubagentHealthMetricsDatabase {
            version: 1,
            days: vec![SubagentHealthMetricsDay {
                date: "2026-07-28".to_owned(),
                starts: MAX_SAFE_INT,
                completions: 4,
                failures: 2,
                timeouts: 1,
                peak_concurrency: 4,
                cleanup_failures: 3,
            }],
        }
    );
    let serialized = serde_json::to_string(&metrics).unwrap();
    for forbidden in ["private", "workspace", "task", "owner"] {
        assert!(!serialized.contains(forbidden));
    }
    assert_eq!(
        normalize_subagent_health_metrics(&json!({ "version": 2, "days": [] })),
        create_empty_subagent_health_metrics()
    );
}

/// ts: normalization retains only the latest 90 daily buckets
#[test]
fn normalization_retains_only_the_latest_90_daily_buckets() {
    let mut dates = Vec::new();
    let mut y = 2026u32;
    let mut m = 1u32;
    let mut d = 1u32;
    for _ in 0..(MAX_SUBAGENT_HEALTH_METRICS_DAYS + 5) {
        dates.push(format!("{y:04}-{m:02}-{d:02}"));
        let max_d = match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28,
            _ => 30,
        };
        d += 1;
        if d > max_d {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
    }
    let reversed: Vec<Value> = dates.iter().rev().map(|dt| json!({ "date": dt, "starts": 1 })).collect();
    let metrics = normalize_subagent_health_metrics(&json!({ "version": 1, "days": reversed }));
    assert_eq!(metrics.days.len(), MAX_SUBAGENT_HEALTH_METRICS_DAYS);
    assert_eq!(metrics.days[0].date, dates[5]);
    assert_eq!(metrics.days.last().unwrap().date, *dates.last().unwrap());
}

/// ts: packaged-soak aggregation removes daily keys while retaining only safe totals
#[test]
fn packaged_soak_aggregation_removes_daily_keys_while_retaining_only_safe_totals() {
    let aggregate = aggregate_subagent_health_metrics(&SubagentHealthMetricsDatabase {
        version: 1,
        days: vec![
            SubagentHealthMetricsDay {
                date: "2026-07-27".to_owned(),
                starts: 2,
                completions: 1,
                failures: 1,
                timeouts: 0,
                peak_concurrency: 2,
                cleanup_failures: 0,
            },
            SubagentHealthMetricsDay {
                date: "2026-07-28".to_owned(),
                starts: 3,
                completions: 2,
                failures: 0,
                timeouts: 1,
                peak_concurrency: 4,
                cleanup_failures: 1,
            },
        ],
    });
    assert_eq!(
        aggregate,
        SubagentHealthMetricsAggregate {
            starts: 5,
            completions: 3,
            failures: 1,
            timeouts: 1,
            peak_concurrency: 4,
            cleanup_failures: 1,
        }
    );
    let json_str = serde_json::to_string(&aggregate).unwrap();
    assert!(!json_str.contains("2026") && !json_str.contains("date"));
}

/// ts: recorder aggregates actual starts, terminal outcomes, cleanup misses, and peak concurrency
#[tokio::test]
async fn recorder_aggregates_actual_starts_terminal_outcomes_cleanup_misses_and_peak_concurrency() {
    let mem = MemoryPersistence::new();
    let clock = Arc::new(FakeClock::new(utc_ms(2026, 7, 28, 12, 0)));
    let recorder = SubagentHealthMetricsRecorder::new(mem.clone(), clock);

    let (r1, r2, r3, r4, r5, r6, r7) = tokio::join!(
        recorder.record_started(1),
        recorder.record_started(2),
        recorder.record_started(1),
        recorder.record_terminal(SubagentHealthTerminalState::Completed),
        recorder.record_terminal(SubagentHealthTerminalState::Failed),
        recorder.record_terminal(SubagentHealthTerminalState::TimedOut),
        recorder.record_cleanup_failure(),
    );
    r1.unwrap();
    r2.unwrap();
    r3.unwrap();
    r4.unwrap();
    r5.unwrap();
    r6.unwrap();
    r7.unwrap();
    recorder.flush().await;

    assert_eq!(
        recorder.snapshot().await.unwrap(),
        SubagentHealthMetricsDatabase {
            version: 1,
            days: vec![SubagentHealthMetricsDay {
                date: "2026-07-28".to_owned(),
                starts: 3,
                completions: 1,
                failures: 1,
                timeouts: 1,
                peak_concurrency: 2,
                cleanup_failures: 1,
            }],
        }
    );
    assert_eq!(mem.saves.lock().unwrap().len(), 7);
}

/// ts: recorder assigns each event to the local day when it is recorded
#[tokio::test]
async fn recorder_assigns_each_event_to_the_local_day_when_it_is_recorded() {
    let mem = MemoryPersistence::new();
    let clock = Arc::new(FakeClock::new(utc_ms(2026, 7, 28, 23, 59)));
    let recorder = SubagentHealthMetricsRecorder::new(mem, clock.clone());

    recorder.record_started(1).await.unwrap();
    clock.set_now_ms(utc_ms(2026, 7, 29, 0, 1));
    recorder.record_terminal(SubagentHealthTerminalState::Completed).await.unwrap();

    let snap = recorder.snapshot().await.unwrap();
    let rows: Vec<(&str, u64, u64)> = snap.days.iter().map(|d| (d.date.as_str(), d.starts, d.completions)).collect();
    assert_eq!(rows, vec![("2026-07-28", 1, 0), ("2026-07-29", 0, 1)]);
}

/// ts: a failed persistence write does not poison later aggregate mutations
#[tokio::test]
async fn a_failed_persistence_write_does_not_poison_later_aggregate_mutations() {
    let mem = MemoryPersistence::failing_on(1);
    let clock = Arc::new(FakeClock::new(utc_ms(2026, 7, 28, 12, 0)));
    let recorder = SubagentHealthMetricsRecorder::new(mem.clone(), clock);

    let err = recorder.record_started(1).await.unwrap_err();
    assert!(err.contains("disk unavailable"));
    recorder.record_terminal(SubagentHealthTerminalState::Failed).await.unwrap();
    assert_eq!(mem.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        recorder.snapshot().await.unwrap(),
        SubagentHealthMetricsDatabase {
            version: 1,
            days: vec![SubagentHealthMetricsDay {
                date: "2026-07-28".to_owned(),
                starts: 0,
                completions: 0,
                failures: 1,
                timeouts: 0,
                peak_concurrency: 0,
                cleanup_failures: 0,
            }],
        }
    );
}

/// ts: a packaged-soak snapshot fails closed after a later aggregate write is dropped
#[tokio::test]
async fn a_packaged_soak_snapshot_fails_closed_after_a_later_aggregate_write_is_dropped() {
    let mem = MemoryPersistence::failing_on(2);
    let clock = Arc::new(FakeClock::new(utc_ms(2026, 7, 28, 12, 0)));
    let recorder = Arc::new(SubagentHealthMetricsRecorder::new(mem, clock));
    let warnings = Arc::new(AtomicUsize::new(0));
    let w_clone = Arc::clone(&warnings);
    let service = SubagentHealthMetricsService::new(
        Arc::clone(&recorder),
        Arc::new(|| true),
        Arc::new(move |_| {
            w_clone.fetch_add(1, Ordering::SeqCst);
        }),
    );

    service.started(1);
    service.flush().await;
    service.cleanup_failed();
    service.flush().await;

    assert_eq!(warnings.load(Ordering::SeqCst), 1);
    assert_eq!(recorder.snapshot().await.unwrap().days[0].starts, 1);
    assert_eq!(recorder.snapshot().await.unwrap().days[0].cleanup_failures, 0);
    let err = service.snapshot_for_packaged_soak().await.unwrap_err();
    assert!(err.contains("health metrics are incomplete"), "got: {err}");
}

/// ts: health metrics follow the default-on subagent rollout and explicit rollback
#[test]
fn health_metrics_follow_the_default_on_subagent_rollout_and_explicit_rollback() {
    assert!(subagent_health_metrics_enabled(&HashMap::new()));
    assert!(!subagent_health_metrics_enabled(&HashMap::from([("AIDEN_SUBAGENTS_ENABLED".to_owned(), "0".to_owned())])));
    assert!(subagent_health_metrics_enabled(&HashMap::from([("AIDEN_SUBAGENTS_ENABLED".to_owned(), "1".to_owned())])));
}
