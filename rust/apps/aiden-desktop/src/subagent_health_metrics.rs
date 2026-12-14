//! Ports main/services/subagents/subagent-health-metrics.ts: the app's aggregate subagent health
//! metrics service (`subagent-health-metrics.json` in the profile folder), and the sink the
//! supervisor reports child starts, terminal outcomes and cleanup failures to (TS llm-client
//! passes `healthMetrics: subagentHealthMetrics` to every `SubagentSupervisor`).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use aiden_core::{Clock, EnvSnapshot};
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_subagents::health_metrics::{
    SubagentHealthMetricsDatabase, SubagentHealthMetricsPersistence, SubagentHealthMetricsRecorder,
    SubagentHealthMetricsService, SubagentHealthTerminalState, create_empty_subagent_health_metrics,
    subagent_health_metrics_enabled,
};
use aiden_subagents::supervisor::SupervisorHealthMetricsSink;
use aiden_subagents::wire::SubagentRunState;
use serde_json::Value;

/// TS `new DataStore<SubagentHealthMetricsDatabase>("subagent-health-metrics.json", empty)`.
pub const SUBAGENT_HEALTH_METRICS_FILE: &str = "subagent-health-metrics.json";

struct DataStorePersistence {
    store: Arc<DataStore<Value>>,
}

impl SubagentHealthMetricsPersistence for DataStorePersistence {
    fn load(&self) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>> {
        let store = Arc::clone(&self.store);
        Box::pin(async move { store.load().map_err(|error| error.to_string()) })
    }

    fn save(&self, data: SubagentHealthMetricsDatabase) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        let store = Arc::clone(&self.store);
        Box::pin(async move {
            let value = serde_json::to_value(&data).map_err(|error| error.to_string())?;
            store.save(value, &|| true).map_err(|error| error.to_string())
        })
    }
}

/// The app's `subagentHealthMetrics` service plus the supervisor sink adapter.
pub struct DesktopSubagentHealthMetrics {
    service: Arc<SubagentHealthMetricsService>,
}

impl DesktopSubagentHealthMetrics {
    /// Opens the service over `<user_data>/subagent-health-metrics.json`; recording is on while
    /// subagents are enabled (TS `subagentHealthMetricsEnabled`).
    pub fn open(user_data: &Path, env: &EnvSnapshot, clock: Arc<dyn Clock>) -> Self {
        let root: PathBuf = user_data.to_path_buf();
        let empty = serde_json::to_value(create_empty_subagent_health_metrics()).unwrap_or(Value::Null);
        let store = Arc::new(DataStore::new(
            SUBAGENT_HEALTH_METRICS_FILE,
            empty,
            Arc::new(move || root.clone()),
            DataStoreOptions::<Value>::default(),
        ));
        let recorder = Arc::new(SubagentHealthMetricsRecorder::new(Arc::new(DataStorePersistence { store }), clock));
        let env_map: std::collections::HashMap<String, String> =
            env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let enabled = subagent_health_metrics_enabled(&env_map);
        let service = Arc::new(SubagentHealthMetricsService::new(
            recorder,
            Arc::new(move || enabled),
            // Health evidence must never block child work or surface runtime context.
            Arc::new(|_error| eprintln!("[subagents] Could not persist aggregate subagent health metrics.")),
        ));
        Self { service }
    }

    /// The service (flush / packaged-soak snapshot).
    pub fn service(&self) -> &Arc<SubagentHealthMetricsService> {
        &self.service
    }

    /// The sink handed to every `SubagentSupervisorConfig::health_metrics`.
    pub fn sink(&self) -> Arc<dyn SupervisorHealthMetricsSink> {
        Arc::new(SupervisorSink { service: Arc::clone(&self.service) })
    }
}

struct SupervisorSink {
    service: Arc<SubagentHealthMetricsService>,
}

impl SupervisorHealthMetricsSink for SupervisorSink {
    fn started(&self, active_concurrency: usize) {
        if tokio::runtime::Handle::try_current().is_ok() {
            self.service.started(active_concurrency as u64);
        }
    }

    fn terminal(&self, state: SubagentRunState) {
        // TS `SubagentHealthTerminalState` is only completed / failed / timed_out.
        let state = match state {
            SubagentRunState::Completed => SubagentHealthTerminalState::Completed,
            SubagentRunState::Failed => SubagentHealthTerminalState::Failed,
            SubagentRunState::TimedOut => SubagentHealthTerminalState::TimedOut,
            _ => return,
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            self.service.terminal(state);
        }
    }

    fn cleanup_failed(&self) {
        if tokio::runtime::Handle::try_current().is_ok() {
            self.service.cleanup_failed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_testkit::FakeClock;

    /// The supervisor sink persists aggregate counts to the profile's metrics file.
    #[tokio::test]
    async fn supervisor_sink_persists_aggregate_counts_to_the_profile_file() {
        let tmp = tempfile::tempdir().unwrap();
        let env = EnvSnapshot::from_pairs(std::iter::empty::<(&str, &str)>());
        let metrics = DesktopSubagentHealthMetrics::open(tmp.path(), &env, Arc::new(FakeClock::new(86_400_000)));
        let sink = metrics.sink();
        sink.started(2);
        sink.terminal(SubagentRunState::Completed);
        sink.terminal(SubagentRunState::Interrupted);
        sink.terminal(SubagentRunState::TimedOut);
        sink.cleanup_failed();
        let aggregate = metrics.service().snapshot_for_packaged_soak().await.unwrap();
        assert_eq!((aggregate.starts, aggregate.completions, aggregate.timeouts, aggregate.failures), (1, 1, 1, 0));
        assert_eq!((aggregate.peak_concurrency, aggregate.cleanup_failures), (2, 1));
        let disk: Value =
            serde_json::from_slice(&std::fs::read(tmp.path().join(SUBAGENT_HEALTH_METRICS_FILE)).unwrap()).unwrap();
        assert_eq!(disk["version"], 1);
        assert_eq!(disk["days"][0]["date"], "1970-01-02");
        assert_eq!(disk["days"][0]["completions"], 1);
    }

    /// `AIDEN_SUBAGENTS_ENABLED=0` turns recording off (TS `subagentHealthMetricsEnabled`).
    #[tokio::test]
    async fn disabled_subagents_record_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let env = EnvSnapshot::from_pairs([("AIDEN_SUBAGENTS_ENABLED", "0")]);
        let metrics = DesktopSubagentHealthMetrics::open(tmp.path(), &env, Arc::new(FakeClock::new(0)));
        metrics.sink().started(1);
        metrics.service().flush().await;
        assert!(!tmp.path().join(SUBAGENT_HEALTH_METRICS_FILE).exists());
    }
}
