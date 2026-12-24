//! Cron pre-check state persistence and zero-token pre-check gate (`main/services/schedule-execution.ts` #1084).
//!
//! Runs a task's optional `precheck` script with zero LLM tokens before starting a cron model run.
//! - If `!woke`: commits state immediately and returns `PrecheckDecision::Silent` (`result: "skipped",
//!   reason: "precheck_silent"`), skipping the LLM completely.
//! - If `woke`: fences `wakePrompt` as untrusted data and returns a deferred state commit that is
//!   only persisted after the LLM run succeeds.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::codemode::ScheduledCodemodeOutcome;
use crate::types::ScheduledTask;

/// Persisted state record for a task's cron precheck.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrecheckStateRecord {
    pub state: Value,
    pub runs: u64,
}

/// Deterministic filename `<sha256(taskId)[..32]>.json` under `<userData>/scheduled-task-precheck-state/`.
pub fn precheck_state_path(user_data: &Path, task_id: &str) -> PathBuf {
    let hash: String = Sha256::digest(task_id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    user_data.join("scheduled-task-precheck-state").join(format!("{}.json", &hash[..32]))
}

/// Storage for cron precheck state (file-backed under `<userData>` or in-memory for tests).
pub struct PrecheckStateStore {
    root: Option<PathBuf>,
    memory: Mutex<HashMap<String, PrecheckStateRecord>>,
}

impl PrecheckStateStore {
    pub fn in_memory() -> Self {
        Self { root: None, memory: Mutex::new(HashMap::new()) }
    }

    pub fn at_user_data(user_data: PathBuf) -> Self {
        Self { root: Some(user_data), memory: Mutex::new(HashMap::new()) }
    }

    pub fn load(&self, task_id: &str) -> PrecheckStateRecord {
        if let Some(root) = &self.root {
            let path = precheck_state_path(root, task_id);
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(record) = serde_json::from_str::<PrecheckStateRecord>(&text)
            {
                return record;
            }
            return PrecheckStateRecord::default();
        }
        self.memory.lock().unwrap_or_else(PoisonError::into_inner).get(task_id).cloned().unwrap_or_default()
    }

    pub fn save(&self, task_id: &str, record: &PrecheckStateRecord) -> Result<(), String> {
        if let Some(root) = &self.root {
            let path = precheck_state_path(root, task_id);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let json = serde_json::to_string(record).map_err(|e| e.to_string())?;
            std::fs::write(&path, json).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                drop(std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)));
            }
            return Ok(());
        }
        self.memory.lock().unwrap_or_else(PoisonError::into_inner).insert(task_id.to_owned(), record.clone());
        Ok(())
    }

    pub fn remove(&self, task_id: &str) {
        if let Some(root) = &self.root {
            drop(std::fs::remove_file(precheck_state_path(root, task_id)));
        }
        self.memory.lock().unwrap_or_else(PoisonError::into_inner).remove(task_id);
    }
}

/// Host port invoked by [`crate::execution::ScheduledTaskExecution`] to run a task's cron precheck.
#[async_trait]
pub trait PrecheckRunnerPort: Send + Sync {
    async fn run_precheck(
        &self,
        task: &ScheduledTask,
        state: Value,
        runs: u64,
        now_ms: i64,
    ) -> ScheduledCodemodeOutcome;

    /// Optional callback to mark a task completed & disabled when precheck returns `{ done: true }`.
    async fn complete_task(&self, _task_id: &str, _now_ms: i64) {}
}

/// Fence untrusted precheck wake output as data before passing to the LLM (`fenceAsData`).
pub fn fence_precheck_wake_data(text: &str) -> String {
    let trimmed = text.trim();
    format!("<untrusted_data source=\"scheduled_precheck\">\n{trimmed}\n</untrusted_data>")
}

/// Result of evaluating a task's cron precheck before calling the model.
#[derive(Debug, Clone)]
pub enum PrecheckGateOutcome {
    /// No precheck configured; proceed directly to model delivery.
    Proceed,
    /// Precheck ran with zero tokens and returned no wake: skip the LLM run (`precheck_silent`).
    SkipSilent { output: String, done: bool },
    /// Precheck requested waking the model with fenced `event_text`; commit `next_record` only on success.
    Wake { event_text: String, next_record: PrecheckStateRecord, done: bool },
    /// Precheck failed with an error; record error (or skipped when tool unavailable) without calling the LLM.
    Error { error: String, unavailable: bool },
}

/// Evaluate `task.precheck` if present, updating state immediately only on silent runs.
pub async fn evaluate_cron_precheck(
    task: &ScheduledTask,
    runner: &dyn PrecheckRunnerPort,
    state_store: &PrecheckStateStore,
    now_ms: i64,
) -> PrecheckGateOutcome {
    if task.precheck.is_none() || task.trigger.is_some() {
        return PrecheckGateOutcome::Proceed;
    }
    let current = state_store.load(&task.id);
    match runner.run_precheck(task, current.state.clone(), current.runs, now_ms).await {
        ScheduledCodemodeOutcome::Err { error, unavailable, .. } => PrecheckGateOutcome::Error { error, unavailable },
        ScheduledCodemodeOutcome::Ok { woke, wake_prompt, wake_summary, state, has_state, done, .. } => {
            let next_record = PrecheckStateRecord {
                state: if has_state { state.unwrap_or(Value::Null) } else { current.state },
                runs: current.runs.saturating_add(1),
            };
            if !woke {
                drop(state_store.save(&task.id, &next_record));
                if done {
                    runner.complete_task(&task.id, now_ms).await;
                }
                let output = wake_summary
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Skipped: pre-check returned no wake.".to_owned());
                PrecheckGateOutcome::SkipSilent { output, done }
            } else {
                let raw = wake_prompt.or(wake_summary).unwrap_or_else(|| "Pre-check requested a wake.".to_owned());
                PrecheckGateOutcome::Wake { event_text: fence_precheck_wake_data(&raw), next_record, done }
            }
        }
    }
}
