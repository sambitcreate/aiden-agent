//! How `aiden serve` runs a due task: the workspace and connection it was approved with, its
//! pre-check, then its script or its model turn (`execution.run` in `packages/cli/src/schedules.ts`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_chat_orchestration::mcp::McpManager;
use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_schedule::chat_delivery::fence_as_data;
use aiden_schedule::codemode::ScheduledCodemodeOutcome;
use aiden_schedule::failure_text::mask_failure_text;
use aiden_schedule::script::{BoundScriptRunOptions, assert_scheduled_script_binding, run_bound_scheduled_script};
use aiden_schedule::service::{ScheduleExecutionPort, ScheduleServiceCore, ScheduleServiceEvents, ScheduledRunTrigger};
use aiden_schedule::store::ScheduleStore;
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::CliCodemodeState;
use super::checks::{CliChecks, assert_task_mcp_servers, unattended_workspace};
use super::provider_fingerprint;
use crate::daemon_turns::{
    ScheduledInferenceOptions, ScheduledInferenceTask, run_scheduled_inference_with_options, shared_cli_mcp_manager,
};
use crate::serve_hosts::CliBotRoutineExecutorFn;
use crate::serve_startup::OutputSink;

pub(crate) struct CliScheduleEvents {
    pub(crate) stderr: OutputSink,
    pub(crate) checks: Arc<CliChecks>,
    pub(crate) rearm: Arc<tokio::sync::Notify>,
}

impl ScheduleServiceEvents for CliScheduleEvents {
    /// A task was saved, switched or removed, whoever asked: its watch starts, stops or changes.
    fn broadcast(&self, payload: Value) {
        if payload.get("removed") == Some(&Value::Bool(true))
            && let Some(task_id) = payload.get("taskId").and_then(Value::as_str)
            && let Err(error) = self.checks.state.remove(task_id)
        {
            self.error_with("Could not remove a deleted task's check state.", &error);
        }
        self.rearm.notify_one();
    }

    fn warn(&self, message: &str) {
        (self.stderr)(&format!("{message}\n"));
    }

    fn error(&self, message: &str) {
        (self.stderr)(&format!("{message}\n"));
    }

    fn error_with(&self, message: &str, cause: &str) {
        (self.stderr)(&format!("{message} {cause}\n"));
    }
}

/// Runs the server's due tasks (`execution` of `createCliScheduler`).
pub(crate) struct CliScheduleExecution {
    agent_dir: PathBuf,
    store: Arc<ScheduleStore>,
    active: Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    bot_routine_executor: Mutex<Option<CliBotRoutineExecutorFn>>,
    pub(crate) mcp: Arc<CliScheduleMcp>,
    pub(crate) checks: Arc<CliChecks>,
    /// Turns a task off when its check says it is finished; set once the service exists.
    pub(crate) service: std::sync::OnceLock<std::sync::Weak<ScheduleServiceCore>>,
    wall_deadline: Mutex<Option<Duration>>,
    env: EnvSnapshot,
    warn: OutputSink,
}

/// The MCP connections scheduled runs and checks share, opened when one first needs them.
pub(crate) struct CliScheduleMcp {
    agent_dir: PathBuf,
    env: EnvSnapshot,
    manager: Mutex<Option<Arc<McpManager>>>,
}

impl CliScheduleMcp {
    pub(crate) fn shared(&self) -> Arc<McpManager> {
        let mut guard = self.manager.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(guard.get_or_insert_with(|| shared_cli_mcp_manager(&self.agent_dir, &self.env)))
    }

    pub(crate) fn disconnect(&self) {
        if let Some(mgr) = self.manager.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // `pool.close()`: a run that still holds the manager cannot connect again.
            mgr.shutdown();
        }
    }
}

impl Drop for CliScheduleMcp {
    fn drop(&mut self) {
        if let Some(mgr) = self.manager.lock().unwrap_or_else(PoisonError::into_inner).take() {
            std::thread::spawn(move || drop(mgr));
        }
    }
}

/// How a run's work ended.
enum CliRunEnd {
    /// The work is done; its result is recorded next.
    Finished,
    /// The pre-check settled the run without the model: it was quiet, or it couldn't answer.
    ByPrecheck { result: ScheduledRunResult, output: String, error: Option<String>, reason: Option<&'static str> },
}

impl CliScheduleExecution {
    pub(crate) fn new(agent_dir: PathBuf, store: Arc<ScheduleStore>, env: EnvSnapshot, warn: OutputSink) -> Self {
        let mcp =
            Arc::new(CliScheduleMcp { agent_dir: agent_dir.clone(), env: env.clone(), manager: Mutex::new(None) });
        let check_mcp = Arc::clone(&mcp);
        let checks = Arc::new(CliChecks {
            agent_dir: agent_dir.clone(),
            env: env.clone(),
            mcp: Arc::new(move || check_mcp.shared()),
            state: CliCodemodeState::open(&agent_dir),
        });
        Self {
            agent_dir,
            store,
            active: Mutex::new(HashMap::new()),
            bot_routine_executor: Mutex::new(None),
            mcp,
            checks,
            service: std::sync::OnceLock::new(),
            wall_deadline: Mutex::new(None),
            env,
            warn,
        }
    }

    /// `markTaskCompleted(id, "done")`, from inside the task's own run.
    async fn complete(&self, task_id: &str) -> Result<(), String> {
        match self.service.get().and_then(std::sync::Weak::upgrade) {
            Some(service) => service.complete_task_of_run(task_id, "done").await,
            None => Ok(()),
        }
    }

    /// The task still names the provider connection it was approved with.
    fn assert_provider_unchanged(&self, task: &ScheduledTask, provider_id: &str, model: &str) -> Result<(), String> {
        let current = provider_fingerprint(&self.agent_dir, &self.env, provider_id, model)?;
        if task.provider_fingerprint.as_deref() != Some(current.as_str()) {
            return Err(
                "The scheduled provider connection changed. Save the task again to approve its current connection."
                    .to_owned(),
            );
        }
        Ok(())
    }

    pub(crate) fn set_bot_routine_executor(&self, executor: CliBotRoutineExecutorFn) {
        *self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner) = Some(executor);
    }

    pub(crate) fn set_wall_deadline(&self, deadline: Duration) {
        *self.wall_deadline.lock().unwrap_or_else(PoisonError::into_inner) = Some(deadline);
    }
}

impl ScheduleExecutionPort for CliScheduleExecution {
    fn run<'life0, 'async_trait>(
        &'life0 self,
        task: ScheduledTask,
        run_id: Option<String>,
        trigger: ScheduledRunTrigger,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ScheduledRun, String>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let started_at = SystemClock::new().now_ms();
            let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
            self.active.lock().unwrap_or_else(PoisonError::into_inner).insert(task.id.clone(), cancel_tx);

            // Durable Bot routines delegate to the attached Bot routine executor.
            if task.bot_id.is_some() {
                let bot_exec = self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let Some(exec) = bot_exec {
                    let cancel_tok = CancellationToken::new();
                    let cancel_tok_c = cancel_tok.clone();
                    let bridge = tokio::spawn(async move {
                        if *cancel_rx.borrow() {
                            cancel_tok_c.cancel();
                            return;
                        }
                        while cancel_rx.changed().await.is_ok() {
                            if *cancel_rx.borrow() {
                                cancel_tok_c.cancel();
                                break;
                            }
                        }
                    });
                    let by_hand = matches!(trigger, ScheduledRunTrigger::Manual { .. });
                    let res = exec(task.clone(), run_id, trigger, cancel_tok).await;
                    bridge.abort();
                    self.active.lock().unwrap_or_else(PoisonError::into_inner).remove(&task.id);
                    return match res {
                        Ok(record) => self.store.record_run(record).await,
                        Err(err) => {
                            let finished_at = SystemClock::new().now_ms();
                            self.store
                                .record_run(ScheduledRun {
                                    id: uuid::Uuid::new_v4().to_string(),
                                    task_id: task.id.clone(),
                                    started_at,
                                    finished_at,
                                    result: ScheduledRunResult::Error,
                                    output: String::new(),
                                    error: Some(err),
                                    chat_id: None,
                                    cancelled: None,
                                    skip_reason: None,
                                    by_hand: by_hand.then_some(true),
                                })
                                .await
                        }
                    };
                }
            }

            let mut output = String::new();
            let mut cancelled_run = false;
            // What a waking pre-check returned, kept once the model has answered.
            let mut precheck: Option<ScheduledCodemodeOutcome> = None;
            let exec_result: Result<CliRunEnd, String> = async {
                let mcp_only_llm = task.mode == ScheduledTaskMode::Llm
                    && task.workspace_id.as_deref().is_none_or(str::is_empty)
                    && task.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty());
                let workspace = if mcp_only_llm {
                    None
                } else {
                    Some(unattended_workspace(&self.agent_dir, task.workspace_id.as_deref())?)
                };
                match task.mode {
                    ScheduledTaskMode::Script => {
                        let Some(workspace) = workspace else {
                            return Err("Register and select a workspace before running a schedule.".to_owned());
                        };
                        if task.permission != ScheduledTaskPermission::Full {
                            return Err("Script schedules require explicit full permission.".to_owned());
                        }
                        let ws_path = PathBuf::from(&workspace.folder_path);
                        assert_scheduled_script_binding(
                            task.script_binding.as_ref(),
                            Some(Some(ws_path.as_path())),
                            task.script.as_deref(),
                        )?;
                        let mut env_map = BTreeMap::new();
                        for (k, v) in self.env.iter() {
                            env_map.insert(k.to_owned(), v.to_owned());
                        }
                        let res = run_bound_scheduled_script(
                            task.script_binding.as_ref(),
                            BoundScriptRunOptions {
                                cwd: ws_path,
                                timeout_ms: Some(300_000),
                                output_limit: None,
                                cancel: Some(cancel_rx),
                                group_probe: None,
                                env: env_map,
                            },
                            None::<fn() -> std::future::Ready<()>>,
                        )
                        .await?;
                        if res.aborted {
                            cancelled_run = true;
                            output = res.stdout;
                            return Err("Scheduled script was cancelled.".to_owned());
                        }
                        if res.exit_code != Some(0) || res.timed_out || res.output_limit_exceeded {
                            let detail = if res.stderr.trim().is_empty() {
                                "cancelled, timed out, or exceeded output budget"
                            } else {
                                res.stderr.trim()
                            };
                            return Err(format!("Scheduled script failed: {detail}"));
                        }
                        output = res.stdout;
                        Ok(CliRunEnd::Finished)
                    }
                    ScheduledTaskMode::Llm => {
                        let mut effective_prompt = task.prompt.clone().unwrap_or_default();
                        let mut found = None;
                        if task.precheck.is_some() {
                            let outcome = tokio::select! {
                                _cancelled = cancel_rx.wait_for(|cancelled| *cancelled) => {
                                    return Err("Scheduled inference cancelled.".to_owned());
                                }
                                outcome = self.checks.run(&task, started_at) => outcome?,
                            };
                            match &outcome {
                                ScheduledCodemodeOutcome::Err { error, unavailable, .. } => {
                                    let (result, output) = if *unavailable {
                                        (ScheduledRunResult::Skipped, error.clone())
                                    } else {
                                        (ScheduledRunResult::Error, String::new())
                                    };
                                    return Ok(CliRunEnd::ByPrecheck {
                                        result,
                                        output,
                                        error: Some(error.clone()),
                                        reason: None,
                                    });
                                }
                                ScheduledCodemodeOutcome::Ok { woke: false, done, .. } => {
                                    self.checks.commit(&task.id, &outcome, SystemClock::new().now_ms())?;
                                    if *done {
                                        self.complete(&task.id).await?;
                                    }
                                    return Ok(CliRunEnd::ByPrecheck {
                                        result: ScheduledRunResult::Silent,
                                        output: String::new(),
                                        error: None,
                                        reason: Some("precheck_silent"),
                                    });
                                }
                                ScheduledCodemodeOutcome::Ok { wake_prompt, .. } => {
                                    found = wake_prompt.as_deref().map(|text| fence_as_data("Pre-check output", text));
                                }
                            }
                            precheck = Some(outcome);
                        } else if let ScheduledRunTrigger::Event { payload, .. } = &trigger
                            && !payload.is_empty()
                        {
                            found = Some(fence_as_data("Trigger event", payload));
                        }
                        if let Some(found) = found {
                            let gap = if effective_prompt.is_empty() { "" } else { "\n\n" };
                            effective_prompt = format!("{effective_prompt}{gap}{found}");
                        }
                        let provider_id = task.provider_id.as_deref().unwrap_or("").trim();
                        let model = task.model.as_deref().unwrap_or("").trim();
                        if provider_id.is_empty() || model.is_empty() {
                            return Err("Select an explicit provider and model for unattended inference.".to_owned());
                        }
                        self.assert_provider_unchanged(&task, provider_id, model)?;
                        if task.mcp_server_ids.as_ref().is_some_and(|ids| !ids.is_empty()) {
                            assert_task_mcp_servers(&self.mcp.shared(), &task, true)?;
                        }
                        let cancel_tok = CancellationToken::new();
                        let cancel_tok_c = cancel_tok.clone();
                        let bridge = tokio::spawn(async move {
                            if *cancel_rx.borrow() {
                                cancel_tok_c.cancel();
                                return;
                            }
                            while cancel_rx.changed().await.is_ok() {
                                if *cancel_rx.borrow() {
                                    cancel_tok_c.cancel();
                                    break;
                                }
                            }
                        });
                        let permission = if workspace.is_none() {
                            "none"
                        } else {
                            match task.permission {
                                ScheduledTaskPermission::Full => "full",
                                ScheduledTaskPermission::ReadOnly => "read-only",
                            }
                        };
                        let inference_task = ScheduledInferenceTask {
                            id: task.id.clone(),
                            prompt: effective_prompt,
                            provider_id: provider_id.to_owned(),
                            model: model.to_owned(),
                            permission: Some(permission.to_owned()),
                            web_search_enabled: task.web_search_enabled,
                            mcp_server_ids: task.mcp_server_ids.clone().unwrap_or_default(),
                        };
                        let wall_deadline = *self.wall_deadline.lock().unwrap_or_else(PoisonError::into_inner);
                        let shared_mcp = (!inference_task.mcp_server_ids.is_empty()).then(|| self.mcp.shared());
                        let opts = ScheduledInferenceOptions { wall_deadline, shared_mcp };
                        let ws_path_buf = workspace.as_ref().map(|w| PathBuf::from(&w.folder_path));
                        let res = run_scheduled_inference_with_options(
                            &self.agent_dir,
                            ws_path_buf.as_deref(),
                            &inference_task,
                            &self.env,
                            cancel_tok,
                            opts,
                            || {
                                // The workspace or connection may change while the run is under way.
                                let still = workspace.as_ref().is_none_or(|started| {
                                    unattended_workspace(&self.agent_dir, Some(&started.id))
                                        .is_ok_and(|current| current.folder_path == started.folder_path)
                                });
                                if !still || self.assert_provider_unchanged(&task, provider_id, model).is_err() {
                                    return Err("The scheduled workspace or provider authority changed.".to_owned());
                                }
                                Ok(())
                            },
                        )
                        .await;
                        bridge.abort();
                        output = res?;
                        Ok(CliRunEnd::Finished)
                    }
                }
            }
            .await;

            // The store masks what it saves; this also covers a run it could not save.
            let exec_result = exec_result.map_err(|error| mask_failure_text(&error));
            self.active.lock().unwrap_or_else(PoisonError::into_inner).remove(&task.id);
            let finished_at = SystemClock::new().now_ms();
            let by_hand = matches!(trigger, ScheduledRunTrigger::Manual { .. });
            let run_id = run_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let answered = matches!(exec_result, Ok(CliRunEnd::Finished));
            let record = match exec_result {
                Ok(CliRunEnd::ByPrecheck { result, output, error, reason }) => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result,
                    output,
                    error,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: reason.map(str::to_owned),
                    by_hand: by_hand.then_some(true),
                },
                Ok(CliRunEnd::Finished) => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Success,
                    output,
                    error: None,
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
                Err(err) if cancelled_run => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Blocked,
                    output,
                    error: Some(err),
                    chat_id: None,
                    cancelled: Some(true),
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
                Err(err) => ScheduledRun {
                    id: run_id,
                    task_id: task.id.clone(),
                    started_at,
                    finished_at,
                    result: ScheduledRunResult::Error,
                    output,
                    error: Some(err),
                    chat_id: None,
                    cancelled: None,
                    skip_reason: None,
                    by_hand: by_hand.then_some(true),
                },
            };
            let recorded = match self.store.record_run(record.clone()).await {
                Ok(recorded) => recorded,
                Err(error) => {
                    (self.warn)(&format!("aiden: failed to record scheduled run for task {}: {error}\n", task.id));
                    ScheduledRun { id: format!("unrecorded-{}-{started_at}", task.id), ..record }
                }
            };
            if let Some(outcome) = precheck.filter(|_| answered) {
                let saved = self.checks.commit(&task.id, &outcome, SystemClock::new().now_ms());
                let done = matches!(outcome, ScheduledCodemodeOutcome::Ok { done: true, .. });
                let completed = if done { self.complete(&task.id).await } else { Ok(()) };
                for error in [saved, completed].into_iter().filter_map(Result::err) {
                    (self.warn)(&format!("Could not save what task {}'s pre-check returned: {error}\n", task.id));
                }
            }
            Ok(recorded)
        })
    }

    fn cancel(&self, task_id: &str) -> bool {
        if let Some(tx) = self.active.lock().unwrap_or_else(PoisonError::into_inner).get(task_id) {
            tx.send(true).ok();
            true
        } else {
            false
        }
    }

    fn cancel_all(&self) {
        for tx in self.active.lock().unwrap_or_else(PoisonError::into_inner).values() {
            tx.send(true).ok();
        }
    }

    fn runs_bot_routines(&self) -> bool {
        self.bot_routine_executor.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }
}
