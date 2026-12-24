//! A cron task's pre-check: JavaScript that decides, without a model, whether the run is worth one
//! (`main/services/schedule-execution.ts` `loadPrecheckState`, `savePrecheckState` and the pre-check
//! step of `run`).
//!
//! A quiet check keeps its state at once and the run is silent. One that wakes the model keeps its
//! state only when the model's turn really starts, so a run that never got a chat is checked again.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_core::utf16_prefix;
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::chat_delivery::fence_as_data;
use crate::codemode::ScheduledCodemodeOutcome;
use crate::trigger::CODEMODE_MAX_STATE_BYTES;
use crate::types::{ScheduledTask, ScheduledTaskMode};

/// What a pre-check remembers between runs, and how often it ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrecheckStateRecord {
    pub state: Value,
    pub runs: u64,
}

/// `<userData>/scheduled-task-precheck-state/<sha256(taskId)[..32]>.json`.
pub fn precheck_state_path(user_data: &Path, task_id: &str) -> PathBuf {
    let hash: String = Sha256::digest(task_id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    user_data.join("scheduled-task-precheck-state").join(format!("{}.json", &hash[..32]))
}

/// The desktop's pre-check state files.
#[derive(Debug, Clone)]
pub struct PrecheckStateStore {
    user_data: PathBuf,
}

impl PrecheckStateStore {
    pub fn at_user_data(user_data: PathBuf) -> Self {
        Self { user_data }
    }

    /// A missing or unreadable file starts over.
    pub fn load(&self, task_id: &str) -> PrecheckStateRecord {
        let saved: Value = std::fs::read(precheck_state_path(&self.user_data, task_id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        PrecheckStateRecord {
            state: saved.get("state").cloned().unwrap_or_default(),
            runs: saved.get("runs").and_then(Value::as_u64).unwrap_or_default(),
        }
    }

    pub fn save(&self, task_id: &str, record: &PrecheckStateRecord) -> Result<(), String> {
        let text = json!({ "state": record.state, "runs": record.runs }).to_string();
        if text.len() > CODEMODE_MAX_STATE_BYTES + 256 {
            return Err("Pre-check state exceeds the 32 KB limit.".to_owned());
        }
        let file = precheck_state_path(&self.user_data, task_id);
        std::fs::create_dir_all(file.parent().unwrap_or(&self.user_data)).map_err(|error| error.to_string())?;
        write_file_atomic(&file, text.as_bytes(), WriteAtomic::default()).map_err(|error| error.to_string())
    }

    /// A removed task leaves no state behind.
    pub fn remove(&self, task_id: &str) {
        drop(std::fs::remove_file(precheck_state_path(&self.user_data, task_id)));
    }
}

/// What a host does for a task's pre-check.
#[async_trait]
pub trait PrecheckRunnerPort: Send + Sync {
    /// Runs `task.precheck` with the task's own tools (`executeCodemodeCheck`).
    async fn run_precheck(&self, task: &ScheduledTask, saved: &PrecheckStateRecord) -> ScheduledCodemodeOutcome;

    /// The check said it is finished: the task is completed and turned off.
    async fn complete_task(&self, task_id: &str);
}

/// What a finished pre-check means for its run.
#[derive(Debug, Clone, PartialEq)]
pub enum PrecheckGate {
    /// Nothing to report: `record` is kept and no model runs.
    Quiet { record: PrecheckStateRecord, done: bool },
    /// The model runs with `prompt` (the task's own, then what the check reported, fenced as
    /// data); `record` is kept once its turn starts.
    Wake { prompt: String, record: PrecheckStateRecord, done: bool },
    /// The check couldn't run now (`unavailable`: a tool it needs is missing) or it failed.
    Failed { error: String, unavailable: bool },
}

/// Whether a run of `task` starts with its pre-check.
pub fn has_precheck(task: &ScheduledTask) -> bool {
    task.mode == ScheduledTaskMode::Llm && task.precheck.is_some() && task.trigger.is_none()
}

pub fn gate_precheck(
    task: &ScheduledTask,
    saved: &PrecheckStateRecord,
    outcome: ScheduledCodemodeOutcome,
) -> PrecheckGate {
    match outcome {
        ScheduledCodemodeOutcome::Err { error, unavailable, .. } => {
            PrecheckGate::Failed { error: utf16_prefix(&error, 4_096).to_owned(), unavailable }
        }
        ScheduledCodemodeOutcome::Ok { woke, wake_prompt, state, has_state, done, .. } => {
            let record = PrecheckStateRecord {
                state: if has_state { state.unwrap_or_default() } else { saved.state.clone() },
                runs: saved.runs.saturating_add(1),
            };
            if !woke {
                return PrecheckGate::Quiet { record, done };
            }
            let own = task.prompt.as_deref().unwrap_or_default().trim();
            let found = fence_as_data("Pre-check output", wake_prompt.unwrap_or_default().trim());
            let prompt = if own.is_empty() { found } else { format!("{own}\n\n{found}") };
            PrecheckGate::Wake { prompt, record, done }
        }
    }
}

/// Keeps a waking check's state (`pendingPrecheckCommits`).
pub(crate) struct PrecheckCommit {
    pub(crate) runner: Arc<dyn PrecheckRunnerPort>,
    pub(crate) store: PrecheckStateStore,
    pub(crate) task_id: String,
    pub(crate) record: PrecheckStateRecord,
    pub(crate) done: bool,
}

impl PrecheckCommit {
    pub(crate) async fn commit(self) -> Result<(), String> {
        self.store.save(&self.task_id, &self.record)?;
        if self.done {
            self.runner.complete_task(&self.task_id).await;
        }
        Ok(())
    }
}

/// Told once that a run's model turn was admitted to its chat (`commitPrecheckAfterAdmission`); a
/// run that never gets that far drops what it would have kept.
#[derive(Clone, Default)]
pub struct TurnAdmitted {
    commit: Arc<Mutex<Option<PrecheckCommit>>>,
}

impl std::fmt::Debug for TurnAdmitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnAdmitted").finish_non_exhaustive()
    }
}

impl TurnAdmitted {
    pub(crate) fn with(commit: PrecheckCommit) -> Self {
        Self { commit: Arc::new(Mutex::new(Some(commit))) }
    }

    /// `Err` when the check's state couldn't be saved; the turn goes on either way.
    pub async fn confirm(&self) -> Result<(), String> {
        let pending = self.commit.lock().unwrap_or_else(PoisonError::into_inner).take();
        match pending {
            Some(commit) => commit.commit().await,
            None => Ok(()),
        }
    }
}
