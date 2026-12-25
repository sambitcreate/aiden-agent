//! port-of: main/services/aiden-remote-schedules.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use aiden_schedule::{
    AidenRemoteScheduleService, PreparedScriptSelection, RemoteKeepAwakeHost, RemoteMcpServerItem,
    RemoteScheduleAppPort, ResolvedRemoteModel, RevisionedSettings, ScheduledMcpServerBinding, ScheduledRun,
    ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskSettings, ScheduledTaskTrigger, ScheduledTaskWatchSource, remote_keep_awake_revision,
    remote_scheduled_settings_revision, scheduled_task_revision,
};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

struct FakeRemoteApp {
    clock: StdMutex<i64>,
    tasks: StdMutex<HashMap<String, ScheduledTask>>,
    histories: StdMutex<HashMap<String, Vec<ScheduledRun>>>,
    settings: StdMutex<ScheduledTaskSettings>,
    scripts: StdMutex<Vec<String>>,
    fail_script: StdMutex<Option<String>>,
    run_starts: AtomicUsize,
}

impl FakeRemoteApp {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            clock: StdMutex::new(100),
            tasks: StdMutex::new(HashMap::new()),
            histories: StdMutex::new(HashMap::new()),
            settings: StdMutex::new(ScheduledTaskSettings {
                enabled: true,
                default_mode: ScheduledTaskMode::Llm,
                default_permission: ScheduledTaskPermission::ReadOnly,
                default_mcp_enabled: false,
                default_notify: true,
                default_timezone: "UTC".to_owned(),
                keep_awake_while_working: false,
                chat_check_backs: true,
                ..ScheduledTaskSettings::default()
            }),
            scripts: StdMutex::new(vec!["safe.sh".to_owned()]),
            fail_script: StdMutex::new(None),
            run_starts: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl RemoteScheduleAppPort for FakeRemoteApp {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.tasks.lock().unwrap().values().cloned().collect())
    }
    async fn get(&self, id: &str) -> Result<ScheduledTask, String> {
        self.tasks.lock().unwrap().get(id).cloned().ok_or_else(|| format!("Scheduled task {id} not found."))
    }
    async fn save(&self, input: ScheduledTaskInput, expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let mut tasks = self.tasks.lock().unwrap();
        let existing = input.id.as_deref().and_then(|id| tasks.get(id)).cloned();
        if let Some(exp) = expected_revision {
            let matches = existing.as_ref().is_some_and(|e| scheduled_task_revision(e) == exp);
            if !matches {
                return Err("This automation changed.".to_owned());
            }
        }
        let mut clock = self.clock.lock().unwrap();
        *clock += 1;
        let updated_at = *clock;
        let id = existing.as_ref().map(|e| e.id.clone()).unwrap_or_else(|| format!("task-{}", tasks.len() + 1));
        let task = ScheduledTask {
            id: id.clone(),
            name: input.name,
            enabled: true,
            mode: input.mode.unwrap_or(ScheduledTaskMode::Llm),
            cron: input.cron,
            timezone: input.timezone.unwrap_or_else(|| "UTC".to_owned()),
            next_run_at: None,
            last_run_at: None,
            workspace_id: input.workspace_id,
            provider_id: input.provider_id,
            model: input.model,
            provider_fingerprint: Some("private-provider-fingerprint".to_owned()),
            prompt: input.prompt,
            script: input.script,
            script_binding: None,
            permission: input.permission.unwrap_or(ScheduledTaskPermission::ReadOnly),
            mcp_server_ids: input.mcp_server_ids,
            mcp_server_bindings: Some(vec![ScheduledMcpServerBinding {
                id: "mcp-1".to_owned(),
                fingerprint: "private-mcp-fingerprint".to_owned(),
            }]),
            execution_profile: None,
            web_search_enabled: false,
            chat_id: Some("private-chat".to_owned()),
            origin_chat_id: existing.as_ref().and_then(|e| e.origin_chat_id.clone()),
            trigger: None,
            bot_id: None,
            routine_schedule: None,
            pending_routine_fires: None,
            enabled_at: None,
            source_proposal_id: None,
            wake_up: None,
            notify: input.notify.unwrap_or(true),
            last_result: None,
            last_error: None,
            failure_paused_at: None,
            created_at: existing.as_ref().map_or(updated_at, |e| e.created_at),
            updated_at,
            ..ScheduledTask::default()
        };
        tasks.insert(id, task.clone());
        Ok(task)
    }
    async fn remove(&self, id: &str, _expected_revision: Option<&str>) -> Result<(), String> {
        self.tasks.lock().unwrap().remove(id);
        Ok(())
    }
    async fn pause(&self, id: &str, _expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks.get_mut(id).ok_or_else(|| format!("Scheduled task {id} not found."))?;
        task.enabled = false;
        *self.clock.lock().unwrap() += 1;
        task.updated_at = *self.clock.lock().unwrap();
        Ok(task.clone())
    }
    async fn resume(&self, id: &str, _expected_revision: Option<&str>) -> Result<ScheduledTask, String> {
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks.get_mut(id).ok_or_else(|| format!("Scheduled task {id} not found."))?;
        task.enabled = true;
        *self.clock.lock().unwrap() += 1;
        task.updated_at = *self.clock.lock().unwrap();
        Ok(task.clone())
    }
    async fn run_now(&self, id: &str, run_id: &str, expected_revision: Option<&str>) -> Result<(), String> {
        let task = self.get(id).await?;
        if expected_revision != Some(scheduled_task_revision(&task).as_str()) {
            return Err("This automation changed.".to_owned());
        }
        self.run_starts.fetch_add(1, Ordering::SeqCst);
        let run = ScheduledRun {
            id: run_id.to_owned(),
            task_id: id.to_owned(),
            started_at: 1,
            finished_at: 2,
            result: ScheduledRunResult::Success,
            output: "read /Users/private/project and token_secretvalue123456".to_owned(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        };
        self.histories.lock().unwrap().insert(id.to_owned(), vec![run]);
        Ok(())
    }
    async fn runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String> {
        Ok(self.histories.lock().unwrap().get(id).cloned().unwrap_or_default())
    }
    fn preview(&self, _cron: &str, _timezone: &str, count: usize) -> Result<Vec<i64>, String> {
        Ok((0..count).map(|i| 1_000 + i as i64).collect())
    }
    async fn scripts(&self, _workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        Ok(self.scripts.lock().unwrap().clone())
    }
    async fn prepare_script(
        &self,
        script: &str,
        _workspace_id: Option<&str>,
    ) -> Result<PreparedScriptSelection, String> {
        if self.fail_script.lock().unwrap().as_deref() == Some(script) {
            return Err("missing".to_owned());
        }
        Ok(PreparedScriptSelection {
            selection: format!("sel-{script}"),
            label: format!("{script} · Global .aiden/scripts"),
        })
    }
    fn existing_script_selection(&self, _task: &ScheduledTask) -> PreparedScriptSelection {
        PreparedScriptSelection { selection: "existing-script".to_owned(), label: "Existing".to_owned() }
    }
    async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, String> {
        Ok(vec![RemoteMcpServerItem { id: "mcp-1".to_owned(), name: "GitHub".to_owned() }])
    }
    async fn settings(&self) -> Result<RevisionedSettings, String> {
        let val = self.settings.lock().unwrap().clone();
        Ok(RevisionedSettings { revision: remote_scheduled_settings_revision(&val), value: val })
    }
    async fn update_settings(
        &self,
        expected_revision: &str,
        patch: Map<String, Value>,
        keep_awake_rev: bool,
    ) -> Result<RevisionedSettings, String> {
        let mut s = self.settings.lock().unwrap();
        let current_rev =
            if keep_awake_rev { remote_keep_awake_revision(&s) } else { remote_scheduled_settings_revision(&s) };
        if current_rev != expected_revision {
            return Err("Scheduled-task settings changed.".to_owned());
        }
        if let Some(v) = patch.get("enabled").and_then(Value::as_bool) {
            s.enabled = v;
        }
        if let Some(v) = patch.get("keepAwakeWhileWorking").and_then(Value::as_bool) {
            s.keep_awake_while_working = v;
        }
        if let Some(v) = patch.get("defaultNotify").and_then(Value::as_bool) {
            s.default_notify = v;
        }
        let next = s.clone();
        let next_rev =
            if keep_awake_rev { remote_keep_awake_revision(&next) } else { remote_scheduled_settings_revision(&next) };
        Ok(RevisionedSettings { revision: next_rev, value: next })
    }
    fn is_running(&self, _id: &str) -> bool {
        false
    }
    async fn resolve_model(
        &self,
        _provider_id: Option<&str>,
        _model_id: Option<&str>,
    ) -> Result<ResolvedRemoteModel, String> {
        Ok(ResolvedRemoteModel { provider_id: "provider-1".to_owned(), model_id: "model-1".to_owned() })
    }
}

fn llm_mutation() -> Value {
    json!({
        "name": "Morning review",
        "schedule": "0 8 * * *",
        "timezone": "UTC",
        "mode": "llm",
        "permission": "read-only",
        "prompt": "Summarize the workspace",
        "confirmedForeground": true
    })
}

/// ts: scheduled-task projections omit runtime authority and script selections are opaque and device bound
#[tokio::test]
async fn projections_omit_runtime_authority_and_scripts_are_device_bound() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    let wire = serde_json::to_string(&created).unwrap();
    assert!(!wire.contains("fingerprint"));
    assert!(!wire.contains("private-chat"));
    assert!(!wire.contains("/Users/"));
    assert_eq!(created.provider_id.as_deref(), Some("provider-1"));

    let inv = svc.scripts("device-1", Some("workspace-1")).await.unwrap();
    assert!(inv[0].id.starts_with("script_"));
    let err = svc
        .create(
            "device-2",
            "script-key-123456",
            &json!({
                "name": "Script", "schedule": "0 9 * * *", "timezone": "UTC", "mode": "script",
                "permission": "full", "scriptId": inv[0].id, "workspaceId": "workspace-1",
                "confirmedForeground": true
            }),
        )
        .await
        .unwrap_err();
    assert!(err.message.contains("another device"));

    let script = svc
        .create(
            "device-1",
            "script-key-654321",
            &json!({
                "name": "Script", "schedule": "0 9 * * *", "timezone": "UTC", "mode": "script",
                "permission": "full", "scriptId": inv[0].id, "workspaceId": "workspace-1",
                "confirmedForeground": true
            }),
        )
        .await
        .unwrap();
    assert!(script.script_id.is_some());
    let script_wire = serde_json::to_string(&script).unwrap();
    assert!(!script_wire.contains("safe.sh"));
    assert_eq!(svc.mcp_servers().await.unwrap()[0].name, "GitHub");
}

/// ts: remote script inventory isolates invalid or failing entries instead of failing the whole list
#[tokio::test]
async fn script_inventory_isolates_invalid_and_failing_entries() {
    let app = FakeRemoteApp::new();
    *app.scripts.lock().unwrap() =
        vec!["good.sh".to_owned(), " padded.sh".to_owned(), ".hidden.sh".to_owned(), "broken.sh".to_owned()];
    *app.fail_script.lock().unwrap() = Some("broken.sh".to_owned());
    let svc = AidenRemoteScheduleService::new(app, Some(Arc::new(|| 100)), None);
    let inv = svc.scripts("device-1", Some("workspace-1")).await.unwrap();
    assert_eq!(inv.len(), 1);
    assert_eq!(inv[0].name, "good.sh · Global .aiden/scripts");
}

/// rust-only: a script choice lives ten minutes in memory, so main answers a later retry of a
/// create that worked with "expired" (`main/services/aiden-remote-schedules.ts:723` reads the body
/// before the recorded request). The retry gets the task it made.
#[tokio::test]
async fn a_retried_script_task_is_answered_after_its_script_choice_expired() {
    let app = FakeRemoteApp::new();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(100));
    let clock = Arc::clone(&now);
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(move || clock.load(Ordering::SeqCst))), None);
    let script = svc.scripts("device-1", None).await.unwrap().remove(0);
    let body = json!({
        "name": "Clean up", "schedule": "0 8 * * *", "timezone": "UTC", "mode": "script", "permission": "full",
        "scriptId": script.id, "confirmedForeground": true,
    });
    let created = svc.create("device-1", "script-key-123456", &body).await.unwrap();
    now.fetch_add(24 * 60 * 60 * 1_000, Ordering::SeqCst);
    let again = svc.create("device-1", "script-key-123456", &body).await.unwrap();
    assert_eq!(again.id, created.id);
    assert_eq!(app.tasks.lock().unwrap().len(), 1);
    let expired = svc.create("device-1", "script-key-654321", &body).await.unwrap_err();
    assert_eq!(expired.code, "handle_expired", "a new request still needs a current choice");
}

/// ts: scheduled task run retries reuse one accepted run and history is bounded and redacted
#[tokio::test]
async fn run_retries_reuse_accepted_run_and_history_is_redacted() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    assert!(svc.run("device-1", &created.id, "revision:stale", "stale-run-key-1234").await.is_err());
    assert_eq!(app.run_starts.load(Ordering::SeqCst), 0);

    let first = svc.run("device-1", &created.id, &created.revision, "run-key-12345678").await.unwrap();
    let replay = svc.run("device-1", &created.id, &created.revision, "run-key-12345678").await.unwrap();
    assert_eq!(first, replay);
    assert_eq!(app.run_starts.load(Ordering::SeqCst), 1);

    let mut updated_body = llm_mutation();
    updated_body["name"] = json!("Updated morning review");
    let updated = svc.update("device-1", &created.id, &created.revision, &updated_body).await.unwrap();
    let conflict = svc.run("device-1", &created.id, &updated.revision, "run-key-12345678").await.unwrap_err();
    assert_eq!(conflict.code, "idempotency_conflict");
    assert_eq!(conflict.status, 409);

    let history = svc.runs(&created.id).await.unwrap();
    assert_eq!(history[0].id, first.run_id);
    let summary = history[0].summary.as_deref().unwrap();
    assert!(summary.contains("[local path]"));
    assert!(!summary.contains("secretvalue"));
    assert!(!summary.contains("/Users/"));
}

/// ts: accepted execution remains scheduler-owned after the remote caller disconnects
#[tokio::test]
async fn accepted_execution_remains_scheduler_owned() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    let accepted = svc.run("device-1", &created.id, &created.revision, "disconnect-key-1234").await.unwrap();
    assert_eq!(accepted.status, "accepted");
    assert_eq!(svc.runs(&created.id).await.unwrap()[0].id, accepted.run_id);
}

/// ts: scheduled notifications aggregate completed runs across tasks since a cursor
#[tokio::test]
async fn notifications_aggregate_runs_since_cursor() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let first = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    let mut second_body = llm_mutation();
    second_body["name"] = json!("Evening sweep");
    let second = svc.create("device-1", "create-key-654321", &second_body).await.unwrap();
    svc.run("device-1", &first.id, &first.revision, "run-key-12345678").await.unwrap();
    svc.run("device-1", &second.id, &second.revision, "run-key-87654321").await.unwrap();

    let (all, _now) = svc.notifications(None).await.unwrap();
    assert_eq!(all.len(), 2);
    let (boundary, _) = svc.notifications(Some(2)).await.unwrap();
    assert_eq!(boundary.len(), 2);
    let (filtered, _) = svc.notifications(Some(3)).await.unwrap();
    assert_eq!(filtered.len(), 0);
}

/// ts: scheduled task mutations require foreground confirmation and stale edits fail explicitly
#[tokio::test]
async fn mutations_require_foreground_confirmation_and_stale_edits_fail() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let mut unconfirmed = llm_mutation();
    unconfirmed["confirmedForeground"] = json!(false);
    assert!(
        svc.create("device-1", "create-key-123456", &unconfirmed)
            .await
            .unwrap_err()
            .message
            .contains("foreground review")
    );

    let created = svc.create("device-1", "create-key-654321", &llm_mutation()).await.unwrap();
    assert!(
        svc.update("device-1", &created.id, "rev_stale", &llm_mutation())
            .await
            .unwrap_err()
            .message
            .contains("changed")
    );

    let (rev, _) = svc.settings().await.unwrap();
    assert!(
        svc.update_settings(&rev, &json!({ "confirmedForeground": true, "defaultMode": "garbage" })).await.is_err()
    );
}

/// ts: a phone edit keeps the chat a task posts into, and the phone never sees which chat it is
#[tokio::test]
async fn phone_edit_keeps_origin_chat_and_never_exposes_it() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    app.tasks.lock().unwrap().get_mut(&created.id).unwrap().origin_chat_id = Some("chat-origin".to_owned());

    let mut edit = llm_mutation();
    edit["name"] = json!("Renamed from phone");
    let updated = svc.update("device-1", &created.id, &created.revision, &edit).await.unwrap();
    assert!(!serde_json::to_string(&updated).unwrap().contains("chat-origin"));
    assert_eq!(app.tasks.lock().unwrap().get(&created.id).unwrap().origin_chat_id.as_deref(), Some("chat-origin"));
}

/// ts: phones read and write only the scheduled-task settings the Remote contract names
#[tokio::test]
async fn phones_read_and_write_only_remote_settings() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app, Some(Arc::new(|| 100)), None);
    let (rev, view) = svc.settings().await.unwrap();
    let wire = serde_json::to_value(&view).unwrap();
    assert!(wire.get("chatCheckBacks").is_none());
    assert!(wire.get("keepAwakeWhileWorking").is_none());

    let (_rev2, next) =
        svc.update_settings(&rev, &json!({ "confirmedForeground": true, "defaultNotify": false })).await.unwrap();
    assert!(!next.default_notify);
}

/// ts: phones never see or change the desktop-only keep-awake setting
#[tokio::test]
async fn phones_never_see_keep_awake_when_absent_and_use_endpoint_when_present() {
    let app = FakeRemoteApp::new();
    let svc_none = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    assert!(!svc_none.supports_keep_awake());
    assert_eq!(svc_none.keep_awake().await.unwrap_err().status, 404);

    let svc_ka = AidenRemoteScheduleService::new(
        app,
        Some(Arc::new(|| 100)),
        Some(RemoteKeepAwakeHost { supported: true, holding: Some(Arc::new(|| false)), apply: None }),
    );
    let ka = svc_ka.keep_awake().await.unwrap();
    assert!(ka.supported);
    let updated =
        svc_ka.update_keep_awake(&ka.revision, &json!({ "confirmedForeground": true, "enabled": true })).await.unwrap();
    assert!(updated.enabled);
}

/// ts: a run skipped because its chat was busy or over its hourly share never notifies a phone
#[tokio::test]
async fn skipped_or_silent_run_never_notifies_phone() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    app.histories.lock().unwrap().insert(
        created.id.clone(),
        vec![
            ScheduledRun {
                id: "r-skip".to_owned(),
                task_id: created.id.clone(),
                started_at: 1,
                finished_at: 2,
                result: ScheduledRunResult::Skipped,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: Some("busy".to_owned()),
                by_hand: None,
            },
            ScheduledRun {
                id: "r-silent".to_owned(),
                task_id: created.id.clone(),
                started_at: 3,
                finished_at: 4,
                result: ScheduledRunResult::Silent,
                output: String::new(),
                error: None,
                chat_id: None,
                cancelled: None,
                skip_reason: None,
                by_hand: None,
            },
        ],
    );
    let (notifs, _) = svc.notifications(None).await.unwrap();
    assert!(notifs.is_empty());
}

/// ts: a desktop-only toggle doesn't make a phone's settings edit fail as changed
#[tokio::test]
async fn desktop_only_toggle_does_not_invalidate_phone_revision() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let (rev, _) = svc.settings().await.unwrap();
    // Flip desktop-only fields directly in the store.
    app.settings.lock().unwrap().chat_check_backs = false;
    app.settings.lock().unwrap().keep_awake_while_working = true;
    // Phone's earlier revision still succeeds!
    let (_rev2, next) =
        svc.update_settings(&rev, &json!({ "confirmedForeground": true, "enabled": false })).await.unwrap();
    assert!(!next.enabled);
}

/// ts: phones never see a task that runs when something changes, its runs, or a way to change or run it
#[tokio::test]
async fn phones_never_see_trigger_tasks() {
    let app = FakeRemoteApp::new();
    let svc = AidenRemoteScheduleService::new(app.clone(), Some(Arc::new(|| 100)), None);
    let created = svc.create("device-1", "create-key-123456", &llm_mutation()).await.unwrap();
    app.tasks.lock().unwrap().get_mut(&created.id).unwrap().trigger = Some(ScheduledTaskTrigger::Watch {
        source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".to_owned() },
        every_minutes: 15,
        every_seconds: None,
        agent_proposed: None,
    });
    assert!(svc.list("device-1").await.unwrap().is_empty());
    assert_eq!(svc.get("device-1", &created.id).await.unwrap_err().status, 404);
    assert_eq!(svc.runs(&created.id).await.unwrap_err().status, 404);
    assert_eq!(svc.run("device-1", &created.id, &created.revision, "run-key-12345678").await.unwrap_err().status, 404);
}
