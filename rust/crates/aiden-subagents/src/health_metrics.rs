//! Aggregate-only local subagent health metrics
//! (1:1 port of `main/services/subagents/subagent-health-metrics-core.ts`).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_core::Clock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SUBAGENT_HEALTH_METRICS_VERSION: u8 = 1;
pub const MAX_SUBAGENT_HEALTH_METRICS_DAYS: usize = 90;
const MAX_SAFE_INT: u64 = (1u64 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentHealthTerminalState {
    Completed,
    Failed,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHealthMetricsDay {
    pub date: String,
    pub starts: u64,
    pub completions: u64,
    pub failures: u64,
    pub timeouts: u64,
    pub peak_concurrency: u64,
    pub cleanup_failures: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHealthMetricsDatabase {
    pub version: u8,
    pub days: Vec<SubagentHealthMetricsDay>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHealthMetricsAggregate {
    pub starts: u64,
    pub completions: u64,
    pub failures: u64,
    pub timeouts: u64,
    pub peak_concurrency: u64,
    pub cleanup_failures: u64,
}

pub trait SubagentHealthMetricsPersistence: Send + Sync {
    fn load(&self) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
    fn save(&self, data: SubagentHealthMetricsDatabase) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
}

fn non_negative_integer(value: Option<&Value>) -> u64 {
    let Some(v) = value.and_then(Value::as_f64) else {
        return 0;
    };
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    (v.floor() as u64).min(MAX_SAFE_INT)
}

fn sat_inc(v: u64) -> u64 {
    if v >= MAX_SAFE_INT { MAX_SAFE_INT } else { v + 1 }
}

fn sat_add(a: u64, b: u64) -> u64 {
    a.saturating_add(b).min(MAX_SAFE_INT)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn is_valid_date_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(year) = value[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u32>() else {
        return false;
    };
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

/// Howard Hinnant's civil-from-days algorithm (UTC calendar date from epoch ms).
fn utc_date_key(timestamp_ms: i64) -> Result<String, String> {
    if !(-8_640_000_000_000_000..=8_640_000_000_000_000).contains(&timestamp_ms) {
        return Err("Subagent health timestamp is outside the valid date range.".to_owned());
    }
    let days = timestamp_ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    Ok(format!("{year:04}-{m:02}-{d:02}"))
}

fn empty_day(date: String) -> SubagentHealthMetricsDay {
    SubagentHealthMetricsDay {
        date,
        starts: 0,
        completions: 0,
        failures: 0,
        timeouts: 0,
        peak_concurrency: 0,
        cleanup_failures: 0,
    }
}

fn normalize_day(value: &Value) -> Option<SubagentHealthMetricsDay> {
    let obj = value.as_object()?;
    let date = obj.get("date").and_then(Value::as_str)?;
    if !is_valid_date_key(date) {
        return None;
    }
    Some(SubagentHealthMetricsDay {
        date: date.to_owned(),
        starts: non_negative_integer(obj.get("starts")),
        completions: non_negative_integer(obj.get("completions")),
        failures: non_negative_integer(obj.get("failures")),
        timeouts: non_negative_integer(obj.get("timeouts")),
        peak_concurrency: non_negative_integer(obj.get("peakConcurrency")),
        cleanup_failures: non_negative_integer(obj.get("cleanupFailures")),
    })
}

fn bounded_days(mut days: Vec<SubagentHealthMetricsDay>) -> Vec<SubagentHealthMetricsDay> {
    days.sort_by(|a, b| a.date.cmp(&b.date));
    if days.len() > MAX_SUBAGENT_HEALTH_METRICS_DAYS {
        days.split_off(days.len() - MAX_SUBAGENT_HEALTH_METRICS_DAYS)
    } else {
        days
    }
}

pub fn create_empty_subagent_health_metrics() -> SubagentHealthMetricsDatabase {
    SubagentHealthMetricsDatabase { version: SUBAGENT_HEALTH_METRICS_VERSION, days: Vec::new() }
}

pub fn normalize_subagent_health_metrics(value: &Value) -> SubagentHealthMetricsDatabase {
    let Some(obj) = value.as_object() else {
        return create_empty_subagent_health_metrics();
    };
    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(SUBAGENT_HEALTH_METRICS_VERSION)) {
        return create_empty_subagent_health_metrics();
    }
    let Some(raw_days) = obj.get("days").and_then(Value::as_array) else {
        return create_empty_subagent_health_metrics();
    };
    let mut by_date: BTreeMap<String, SubagentHealthMetricsDay> = BTreeMap::new();
    for raw in raw_days {
        let Some(day) = normalize_day(raw) else {
            continue;
        };
        by_date
            .entry(day.date.clone())
            .and_modify(|existing| {
                existing.starts = sat_add(existing.starts, day.starts);
                existing.completions = sat_add(existing.completions, day.completions);
                existing.failures = sat_add(existing.failures, day.failures);
                existing.timeouts = sat_add(existing.timeouts, day.timeouts);
                existing.peak_concurrency = existing.peak_concurrency.max(day.peak_concurrency);
                existing.cleanup_failures = sat_add(existing.cleanup_failures, day.cleanup_failures);
            })
            .or_insert(day);
    }
    SubagentHealthMetricsDatabase {
        version: SUBAGENT_HEALTH_METRICS_VERSION,
        days: bounded_days(by_date.into_values().collect()),
    }
}

pub fn aggregate_subagent_health_metrics(db: &SubagentHealthMetricsDatabase) -> SubagentHealthMetricsAggregate {
    let normalized = serde_json::to_value(db)
        .map(|v| normalize_subagent_health_metrics(&v))
        .unwrap_or_else(|_| create_empty_subagent_health_metrics());
    let mut agg = SubagentHealthMetricsAggregate::default();
    for day in normalized.days {
        agg.starts = sat_add(agg.starts, day.starts);
        agg.completions = sat_add(agg.completions, day.completions);
        agg.failures = sat_add(agg.failures, day.failures);
        agg.timeouts = sat_add(agg.timeouts, day.timeouts);
        agg.peak_concurrency = agg.peak_concurrency.max(day.peak_concurrency);
        agg.cleanup_failures = sat_add(agg.cleanup_failures, day.cleanup_failures);
    }
    agg
}

/// Serialized recorder matching `createSubagentHealthMetricsRecorder`.
pub struct SubagentHealthMetricsRecorder {
    persistence: Arc<dyn SubagentHealthMetricsPersistence>,
    clock: Arc<dyn Clock>,
    state: tokio::sync::Mutex<Option<SubagentHealthMetricsDatabase>>,
}

impl SubagentHealthMetricsRecorder {
    pub fn new(persistence: Arc<dyn SubagentHealthMetricsPersistence>, clock: Arc<dyn Clock>) -> Self {
        Self { persistence, clock, state: tokio::sync::Mutex::new(None) }
    }

    async fn load_locked(
        &self,
        guard: &mut Option<SubagentHealthMetricsDatabase>,
    ) -> Result<SubagentHealthMetricsDatabase, String> {
        if let Some(ref db) = *guard {
            return Ok(db.clone());
        }
        let raw = self.persistence.load().await?;
        let normalized = normalize_subagent_health_metrics(&raw);
        *guard = Some(normalized.clone());
        Ok(normalized)
    }

    async fn mutate<F>(&self, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut SubagentHealthMetricsDay),
    {
        let mut guard = self.state.lock().await;
        let mut db = self.load_locked(&mut guard).await?;
        let date = utc_date_key(self.clock.now_ms())?;
        if let Some(day) = db.days.iter_mut().find(|d| d.date == date) {
            f(day);
        } else {
            let mut day = empty_day(date);
            f(&mut day);
            db.days.push(day);
        }
        db.days = bounded_days(db.days);
        self.persistence.save(db.clone()).await?;
        *guard = Some(db);
        Ok(())
    }

    pub async fn record_started(&self, active_concurrency: u64) -> Result<(), String> {
        let active = active_concurrency.min(MAX_SAFE_INT);
        self.mutate(|day| {
            day.starts = sat_inc(day.starts);
            day.peak_concurrency = day.peak_concurrency.max(active);
        })
        .await
    }

    pub async fn record_terminal(&self, state: SubagentHealthTerminalState) -> Result<(), String> {
        self.mutate(|day| match state {
            SubagentHealthTerminalState::Completed => day.completions = sat_inc(day.completions),
            SubagentHealthTerminalState::Failed => day.failures = sat_inc(day.failures),
            SubagentHealthTerminalState::TimedOut => day.timeouts = sat_inc(day.timeouts),
        })
        .await
    }

    pub async fn record_cleanup_failure(&self) -> Result<(), String> {
        self.mutate(|day| {
            day.cleanup_failures = sat_inc(day.cleanup_failures);
        })
        .await
    }

    pub async fn snapshot(&self) -> Result<SubagentHealthMetricsDatabase, String> {
        let mut guard = self.state.lock().await;
        self.load_locked(&mut guard).await
    }

    pub async fn flush(&self) {
        let _guard = self.state.lock().await;
    }
}

/// Non-blocking aggregate health metrics service (`createSubagentHealthMetricsService`).
pub struct SubagentHealthMetricsService {
    recorder: Arc<SubagentHealthMetricsRecorder>,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    on_persistence_error: Arc<dyn Fn(String) + Send + Sync>,
    persistence_failed: Arc<Mutex<bool>>,
    pending: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl SubagentHealthMetricsService {
    pub fn new(
        recorder: Arc<SubagentHealthMetricsRecorder>,
        enabled: Arc<dyn Fn() -> bool + Send + Sync>,
        on_persistence_error: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            recorder,
            enabled,
            on_persistence_error,
            persistence_failed: Arc::new(Mutex::new(false)),
            pending: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn spawn_record<F>(&self, op: F)
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        if !(self.enabled)() {
            return;
        }
        let failed = Arc::clone(&self.persistence_failed);
        let on_err = Arc::clone(&self.on_persistence_error);
        let handle = tokio::spawn(async move {
            if let Err(err) = op.await {
                *failed.lock().unwrap_or_else(|e| e.into_inner()) = true;
                on_err(err);
            }
        });
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).push(handle);
    }

    pub fn started(&self, active_concurrency: u64) {
        let recorder = Arc::clone(&self.recorder);
        self.spawn_record(async move { recorder.record_started(active_concurrency).await });
    }

    pub fn terminal(&self, state: SubagentHealthTerminalState) {
        let recorder = Arc::clone(&self.recorder);
        self.spawn_record(async move { recorder.record_terminal(state).await });
    }

    pub fn cleanup_failed(&self) {
        let recorder = Arc::clone(&self.recorder);
        self.spawn_record(async move { recorder.record_cleanup_failure().await });
    }

    pub async fn flush(&self) {
        let handles: Vec<_> = {
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *p)
        };
        for h in handles {
            drop(h.await);
        }
        self.recorder.flush().await;
    }

    pub async fn snapshot_for_packaged_soak(&self) -> Result<SubagentHealthMetricsAggregate, String> {
        if !(self.enabled)() {
            return Err("Aggregate subagent health metrics are disabled.".to_owned());
        }
        self.flush().await;
        if *self.persistence_failed.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err("Aggregate subagent health metrics are incomplete.".to_owned());
        }
        let db = self.recorder.snapshot().await?;
        Ok(aggregate_subagent_health_metrics(&db))
    }
}

/// Default-on subagent health metrics rollout flag (`subagentHealthMetricsEnabled`).
pub fn subagent_health_metrics_enabled(env: &std::collections::HashMap<String, String>) -> bool {
    env.get("AIDEN_SUBAGENTS_ENABLED").map(String::as_str) != Some("0")
}
