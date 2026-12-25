//! HTTP router parity tests for `?includeTriggers=1` and `POST /scheduled-tasks/{taskId}/test-check`
//! (B-21, PR #1084).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::ports::SchedulesPort;
use aiden_remote_server::schedules::ScheduleServicePort;
use aiden_schedule::application::AppTestCodemodeInput;
use aiden_schedule::remote_schedules::{
    AidenRemoteScheduleService, PreparedScriptSelection, RemoteMcpServerItem, RemoteScheduleAppPort,
    ResolvedRemoteModel, RevisionedSettings,
};
use aiden_schedule::trigger::{ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{
    ScheduledCodemodeBinding, ScheduledRun, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskSettings,
};
use async_trait::async_trait;

use crate::support::{App, Options};

const NOW: i64 = 1_780_000_000_000;

pub struct TriggerRouterApp {
    tasks: Mutex<HashMap<String, ScheduledTask>>,
    settings: Mutex<ScheduledTaskSettings>,
}

impl TriggerRouterApp {
    pub fn new(tasks: Vec<ScheduledTask>) -> Arc<Self> {
        Arc::new(Self {
            tasks: Mutex::new(tasks.into_iter().map(|t| (t.id.clone(), t)).collect()),
            settings: Mutex::new(ScheduledTaskSettings::default()),
        })
    }
}

#[async_trait]
impl RemoteScheduleAppPort for TriggerRouterApp {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.tasks.lock().unwrap().values().cloned().collect())
    }
    async fn get(&self, id: &str) -> Result<ScheduledTask, String> {
        self.tasks.lock().unwrap().get(id).cloned().ok_or_else(|| "Task not found.".to_owned())
    }
    async fn save(&self, _input: ScheduledTaskInput, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        Err("unused".into())
    }
    async fn remove(&self, _id: &str, _rev: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    async fn pause(&self, id: &str, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        let mut guard = self.tasks.lock().unwrap();
        let t = guard.get_mut(id).ok_or("not found")?;
        t.enabled = false;
        Ok(t.clone())
    }
    async fn resume(&self, id: &str, _rev: Option<&str>) -> Result<ScheduledTask, String> {
        let mut guard = self.tasks.lock().unwrap();
        let t = guard.get_mut(id).ok_or("not found")?;
        t.enabled = true;
        Ok(t.clone())
    }
    async fn run_now(&self, _id: &str, _run_id: &str, _rev: Option<&str>) -> Result<(), String> {
        Ok(())
    }
    async fn runs(&self, _task_id: &str) -> Result<Vec<ScheduledRun>, String> {
        Ok(Vec::new())
    }
    fn preview(&self, _cron: &str, _tz: &str, _count: usize) -> Result<Vec<i64>, String> {
        Ok(Vec::new())
    }
    async fn scripts(&self, _ws: Option<&str>) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn prepare_script(&self, _script: &str, _ws: Option<&str>) -> Result<PreparedScriptSelection, String> {
        Err("unused".into())
    }
    fn existing_script_selection(&self, _task: &ScheduledTask) -> PreparedScriptSelection {
        PreparedScriptSelection { selection: "s1".into(), label: "s1".into() }
    }
    async fn mcp_servers(&self) -> Result<Vec<RemoteMcpServerItem>, String> {
        Ok(Vec::new())
    }
    async fn settings(&self) -> Result<RevisionedSettings, String> {
        let value = self.settings.lock().unwrap().clone();
        Ok(RevisionedSettings { revision: "rev-1".into(), value })
    }
    async fn update_settings(
        &self,
        _expected: &str,
        _patch: serde_json::Map<String, serde_json::Value>,
        _keep_awake: bool,
    ) -> Result<RevisionedSettings, String> {
        self.settings().await
    }
    fn is_running(&self, _id: &str) -> bool {
        false
    }
    async fn resolve_model(
        &self,
        _provider_id: Option<&str>,
        _model: Option<&str>,
    ) -> Result<ResolvedRemoteModel, String> {
        Ok(ResolvedRemoteModel { provider_id: "p".into(), model_id: "m".into() })
    }
    fn supports_test_check(&self) -> bool {
        true
    }
    async fn test_codemode(&self, _input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        Ok(ScheduledTaskCodemodeTestResult {
            ok: true,
            would_wake: true,
            wake_prompt: Some("Wake now".into()),
            wake_summary: Some("One new alert".into()),
            next_state: Some(serde_json::json!({ "seen": 1 })),
            done: Some(false),
            logs: vec!["ran".into()],
            tool_calls: vec![],
            approved_tools: vec![],
            digest: Some("b".repeat(64)),
            duration_ms: 8,
            error: None,
        })
    }
}

#[tokio::test]
async fn router_supports_include_triggers_query_and_post_test_check_route() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let cm_task = ScheduledTask {
        id: "cm-1".into(),
        name: "Codemode".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: String::new(),
        timezone: "UTC".into(),
        prompt: Some("Check.".into()),
        trigger: Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { code: "return null;".into(), args: None },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        }),
        codemode_binding: Some(ScheduledCodemodeBinding {
            digest: "b".repeat(64),
            approved_tools: vec![],
            approved_at: NOW,
        }),
        created_at: NOW,
        updated_at: NOW,
        ..ScheduledTask::default()
    };
    let cron_task = ScheduledTask {
        id: "cron-1".into(),
        name: "Cron".into(),
        enabled: true,
        mode: ScheduledTaskMode::Llm,
        cron: "0 9 * * *".into(),
        timezone: "UTC".into(),
        prompt: Some("Daily.".into()),
        created_at: NOW,
        updated_at: NOW,
        ..ScheduledTask::default()
    };

    let fake_app = TriggerRouterApp::new(vec![cm_task, cron_task]);
    let clk = Arc::clone(&clock);
    let svc = AidenRemoteScheduleService::new(fake_app, Some(Arc::new(move || clk.load(Ordering::SeqCst))), None);
    let port: Arc<dyn SchedulesPort> = Arc::new(ScheduleServicePort::new(svc));

    let app =
        App::new(Options { v3: true, schedules: Some(port), ..Options::with(&["schedule:read", "schedule:write"]) })
            .await;

    // 1. Default GET /scheduled-tasks hides trigger tasks (rev-74/75 backward compatibility).
    let legacy = app.get("/scheduled-tasks").await;
    assert_eq!(legacy.status, 200);
    let legacy_tasks = legacy.json().unwrap().get("tasks").and_then(Value::as_array).unwrap().len();
    assert_eq!(legacy_tasks, 1);

    // 2. GET /scheduled-tasks?includeTriggers=1 returns both tasks with triggerLabel.
    let with_triggers = app.get("/scheduled-tasks?includeTriggers=1").await;
    assert_eq!(with_triggers.status, 200);
    let tasks = with_triggers.json().unwrap();
    let arr = tasks.get("tasks").and_then(Value::as_array).unwrap();
    assert_eq!(arr.len(), 2);

    // 3. Invalid includeTriggers query -> 400.
    let bad_query = app.get("/scheduled-tasks?includeTriggers=maybe").await;
    assert_eq!(bad_query.status, 400);

    // 4. GET /scheduled-tasks/cm-1 without query -> 404; with ?includeTriggers=1 -> 200.
    assert_eq!(app.get("/scheduled-tasks/cm-1").await.status, 404);
    let cm_detail = app.get("/scheduled-tasks/cm-1?includeTriggers=1").await;
    assert_eq!(cm_detail.status, 200);
    assert_eq!(
        cm_detail.json().unwrap().get("triggerLabel").and_then(Value::as_str),
        Some("Every 15 min, via JS codemode check")
    );

    // 5. POST /scheduled-tasks/cm-1/test-check -> 200, immediate repeat -> 429 cooldown, cron task -> 400.
    let tested = app.send(App::authed("POST", "/scheduled-tasks/cm-1/test-check").json(&json!({}))).await;
    assert_eq!(tested.status, 200);
    let body = tested.json().unwrap();
    assert_eq!(body.get("wouldWake").and_then(Value::as_bool), Some(true));

    let cooldown = app.send(App::authed("POST", "/scheduled-tasks/cm-1/test-check").json(&json!({}))).await;
    assert_eq!(cooldown.status, 429);

    let wrong_kind = app.send(App::authed("POST", "/scheduled-tasks/cron-1/test-check").json(&json!({}))).await;
    assert_eq!(wrong_kind.status, 400);

    // 6. Without schedule:write capability -> 403 on test-check.
    let read_only = App::new(Options {
        v3: true,
        schedules: Some(Arc::new(ScheduleServicePort::new(AidenRemoteScheduleService::new(
            TriggerRouterApp::new(vec![]),
            None,
            None,
        )))),
        ..Options::with(&["schedule:read"])
    })
    .await;
    let forbidden = read_only.send(App::authed("POST", "/scheduled-tasks/cm-1/test-check").json(&json!({}))).await;
    assert_eq!(forbidden.status, 403);
}
