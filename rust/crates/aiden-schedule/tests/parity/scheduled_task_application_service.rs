//! port-of: main/services/scheduled-task-application-service.test.ts
//!
//! Covers all 9 test cases of `main/services/scheduled-task-application-service.test.ts`, and v0.75's
//! of `testCodemode`; the one with real tools is in the desktop's `tests/e2e/scheduled/checks.rs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_schedule::application::{
    AppMcpServer, AppTestCodemodeInput, AppWorkspaceInfo, LifecycleSaveOptions, ScheduledTaskAppDeps,
    ScheduledTaskApplicationService,
};
use aiden_schedule::mcp_push::{McpPushEventDescriptor, McpPushEventKind};
use aiden_schedule::remote_schedules::{RemoteMcpServerItem, scheduled_settings_revision, scheduled_task_revision};
use aiden_schedule::settings::{ScheduledSettingsPatch, scheduled_settings_patch};
use aiden_schedule::trigger::{ScheduledTaskCodemodeTestResult, ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{
    ScheduledRun, ScheduledRunResult, ScheduledTask, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
    ScheduledTaskSettings,
};
use async_trait::async_trait;
use tempfile::TempDir;

struct MockAppDeps {
    clock: AtomicI64,
    tasks: Mutex<HashMap<String, ScheduledTask>>,
    runs: Mutex<HashMap<String, Vec<ScheduledRun>>>,
    settings: Mutex<ScheduledTaskSettings>,
    stored_keep_awake: Mutex<Option<bool>>,
    saved_options: Mutex<Vec<LifecycleSaveOptions>>,
    check_back_switches: Mutex<Vec<bool>>,
    /// Each checked **Test check**: its project and its connectors.
    tests: Mutex<Vec<(Option<String>, Vec<String>)>>,
    mcp_servers: Vec<AppMcpServer>,
    workspace_root: PathBuf,
    home_dir: PathBuf,
}

impl MockAppDeps {
    fn new(mcp_servers: Vec<AppMcpServer>, workspace_root: PathBuf, home_dir: PathBuf) -> Self {
        Self {
            clock: AtomicI64::new(10),
            tasks: Mutex::new(HashMap::new()),
            runs: Mutex::new(HashMap::new()),
            settings: Mutex::new(ScheduledTaskSettings::default()),
            stored_keep_awake: Mutex::new(None),
            saved_options: Mutex::new(Vec::new()),
            check_back_switches: Mutex::new(Vec::new()),
            tests: Mutex::new(Vec::new()),
            mcp_servers,
            workspace_root,
            home_dir,
        }
    }

    fn tick(&self) -> i64 {
        self.clock.fetch_add(1, Ordering::SeqCst) + 1
    }
}

#[async_trait]
impl ScheduledTaskAppDeps for MockAppDeps {
    async fn list_tasks(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.tasks.lock().unwrap().values().cloned().collect())
    }
    async fn get_task(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        Ok(self.tasks.lock().unwrap().get(id).cloned())
    }
    async fn list_runs(&self, id: &str) -> Result<Vec<ScheduledRun>, String> {
        Ok(self.runs.lock().unwrap().get(id).cloned().unwrap_or_default())
    }
    async fn clear_origin_chat(
        &self,
        id: &str,
        expected_updated_at: Option<i64>,
    ) -> Result<Option<ScheduledTask>, String> {
        let mut tasks = self.tasks.lock().unwrap();
        let Some(existing) = tasks.get(id).cloned() else {
            return Ok(None);
        };
        if let Some(exp) = expected_updated_at
            && existing.updated_at != exp
        {
            return Err("This automation changed.".into());
        }
        if existing.origin_chat_id.is_none() {
            return Ok(None);
        }
        let mut next = existing;
        next.origin_chat_id = None;
        next.updated_at = self.tick();
        tasks.insert(id.to_string(), next.clone());
        Ok(Some(next))
    }
    async fn save_task(
        &self,
        input: ScheduledTaskInput,
        expected_updated_at: Option<i64>,
    ) -> Result<ScheduledTask, String> {
        self.saved_options.lock().unwrap().push(LifecycleSaveOptions { expected_updated_at, run_id: None });
        let mut tasks = self.tasks.lock().unwrap();
        let existing = input.id.as_deref().and_then(|id| tasks.get(id)).cloned();
        if let Some(exp) = expected_updated_at
            && existing.as_ref().map(|t| t.updated_at) != Some(exp)
        {
            return Err("revision".into());
        }
        let now = self.tick();
        let id = existing.as_ref().map(|t| t.id.clone()).unwrap_or_else(|| "task-1".into());
        let task = ScheduledTask {
            id: id.clone(),
            name: input.name,
            enabled: input.enabled.unwrap_or(true),
            mode: input.mode.unwrap_or(ScheduledTaskMode::Llm),
            cron: input.cron,
            timezone: input.timezone.unwrap_or_else(|| "UTC".into()),
            workspace_id: input.workspace_id,
            provider_id: input.provider_id,
            model: input.model,
            prompt: input.prompt,
            script: input.script,
            script_binding: input.script_binding,
            trigger: input.trigger.flatten(),
            precheck: match input.precheck {
                Some(precheck) => precheck,
                None => existing.as_ref().and_then(|task| task.precheck.clone()),
            },
            codemode_binding: input.codemode_binding,
            precheck_binding: input.precheck_binding,
            permission: input.permission.unwrap_or(ScheduledTaskPermission::ReadOnly),
            mcp_server_ids: input.mcp_server_ids,
            notify: input.notify.unwrap_or(true),
            created_at: existing.as_ref().map(|t| t.created_at).unwrap_or(now),
            updated_at: now,
            ..ScheduledTask::default()
        };
        tasks.insert(id, task.clone());
        Ok(task)
    }
    async fn list_mcp_events(&self, server_id: &str) -> Result<Vec<McpPushEventDescriptor>, String> {
        Ok(vec![McpPushEventDescriptor {
            server_id: server_id.to_owned(),
            event: "issue_opened".to_owned(),
            kind: McpPushEventKind::Custom,
            description: None,
            resource_uri: None,
            resource_name: None,
            args_schema: None,
            requires_resource_uri: Some(false),
        }])
    }
    async fn remove_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<(), String> {
        self.saved_options.lock().unwrap().push(LifecycleSaveOptions { expected_updated_at, run_id: None });
        let mut tasks = self.tasks.lock().unwrap();
        if tasks.get(id).map(|t| t.updated_at) != expected_updated_at {
            return Err("revision".into());
        }
        tasks.remove(id);
        Ok(())
    }
    async fn pause_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        self.saved_options.lock().unwrap().push(LifecycleSaveOptions { expected_updated_at, run_id: None });
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks.get(id).cloned().ok_or("not found")?;
        if Some(task.updated_at) != expected_updated_at {
            return Err("revision".into());
        }
        let mut next = task;
        next.enabled = false;
        next.updated_at = self.tick();
        tasks.insert(id.to_string(), next.clone());
        Ok(next)
    }
    async fn resume_task(&self, id: &str, expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks.get(id).cloned().ok_or("not found")?;
        if Some(task.updated_at) != expected_updated_at {
            return Err("revision".into());
        }
        let mut next = task;
        next.enabled = true;
        next.updated_at = self.tick();
        tasks.insert(id.to_string(), next.clone());
        Ok(next)
    }
    async fn run_now(&self, id: &str, options: LifecycleSaveOptions) -> Result<ScheduledRun, String> {
        self.saved_options.lock().unwrap().push(options.clone());
        if let Some(exp) = options.expected_updated_at
            && self.tasks.lock().unwrap().get(id).map(|t| t.updated_at) != Some(exp)
        {
            return Err("revision".into());
        }
        let run = ScheduledRun {
            id: options.run_id.unwrap_or_else(|| "run-local".into()),
            task_id: id.to_string(),
            started_at: 1,
            finished_at: 2,
            result: ScheduledRunResult::Success,
            output: "ok".into(),
            error: None,
            chat_id: None,
            cancelled: None,
            skip_reason: None,
            by_hand: None,
        };
        self.runs.lock().unwrap().insert(id.to_string(), vec![run.clone()]);
        Ok(run)
    }
    async fn set_global_enabled(&self, _enabled: bool) -> Result<(), String> {
        Ok(())
    }
    async fn get_settings(&self) -> Result<ScheduledTaskSettings, String> {
        Ok(self.settings.lock().unwrap().clone())
    }
    async fn apply_settings_patch(&self, patch: ScheduledSettingsPatch) -> Result<ScheduledTaskSettings, String> {
        let mut s = self.settings.lock().unwrap();
        if let Some(v) = patch.scheduled_tasks_enabled {
            s.enabled = v;
        }
        if let Some(v) = patch.scheduled_default_notify {
            s.default_notify = v;
        }
        if let Some(v) = patch.chat_check_backs {
            s.chat_check_backs = v.unwrap_or(true);
        }
        if let Some(ka) = patch.keep_awake_while_working {
            match ka {
                Some(false) => {
                    s.keep_awake_while_working = false;
                    *self.stored_keep_awake.lock().unwrap() = Some(false);
                }
                None | Some(true) => {
                    s.keep_awake_while_working = true;
                    *self.stored_keep_awake.lock().unwrap() = None;
                }
            }
        }
        Ok(s.clone())
    }
    async fn get_workspace(&self, id: &str) -> Option<AppWorkspaceInfo> {
        let permission = match id {
            "workspace-1" => "full",
            "workspace-none" => "none",
            _ => return None,
        };
        Some(AppWorkspaceInfo {
            id: id.to_string(),
            name: "One".into(),
            folder_path: self.workspace_root.clone(),
            permission: permission.into(),
        })
    }
    async fn test_codemode(&self, input: AppTestCodemodeInput) -> Result<ScheduledTaskCodemodeTestResult, String> {
        self.tests.lock().unwrap().push((input.workspace_id, input.mcp_server_ids.unwrap_or_default()));
        Ok(ScheduledTaskCodemodeTestResult {
            ok: true,
            would_wake: false,
            wake_prompt: None,
            wake_summary: None,
            next_state: None,
            done: None,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            approved_tools: Vec::new(),
            digest: None,
            duration_ms: 0,
            error: None,
        })
    }
    async fn list_mcp_servers(&self) -> Vec<AppMcpServer> {
        self.mcp_servers.clone()
    }
    async fn list_scripts(&self, _workspace_id: Option<&str>) -> Result<Vec<String>, String> {
        Ok(vec!["safe.sh".into()])
    }
    fn home_directory(&self) -> Option<PathBuf> {
        Some(self.home_dir.clone())
    }
    fn chat_check_backs_changed(&self, enabled: bool) {
        self.check_back_switches.lock().unwrap().push(enabled);
    }
}

fn llm_input(name: &str) -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: name.into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: "* * * * *".into(),
        timezone: Some("UTC".into()),
        permission: Some(ScheduledTaskPermission::ReadOnly),
        prompt: Some("hello".into()),
        ..ScheduledTaskInput::default()
    }
}

/// ts: shared scheduled-task service validates inventory and carries revisions into lifecycle commits
#[tokio::test]
async fn shared_service_validates_inventory_and_carries_revisions_into_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let scripts = tmp.path().join(".aiden/scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("safe.sh"), "printf safe").unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());

    let bad = ScheduledTaskInput {
        name: "Unsafe".into(),
        mode: Some(ScheduledTaskMode::Script),
        cron: "* * * * *".into(),
        timezone: Some("UTC".into()),
        permission: Some(ScheduledTaskPermission::Full),
        script: Some("raw.sh".into()),
        ..ScheduledTaskInput::default()
    };
    let err = svc.save(bad, None, None).await.unwrap_err();
    assert!(err.contains("inventory"), "{err}");

    let sel = svc.prepare_script("safe.sh", Some("workspace-1")).await.unwrap();
    assert!(sel.label.contains("Workspace"));
    let task = svc
        .save(
            ScheduledTaskInput {
                name: "Safe".into(),
                mode: Some(ScheduledTaskMode::Script),
                cron: "* * * * *".into(),
                timezone: Some("UTC".into()),
                permission: Some(ScheduledTaskPermission::Full),
                script: Some("safe.sh".into()),
                workspace_id: Some("workspace-1".into()),
                ..ScheduledTaskInput::default()
            },
            Some(&sel.selection),
            None,
        )
        .await
        .unwrap();
    let rev = scheduled_task_revision(&task);
    assert!(svc.pause(&task.id, Some("rev_stale")).await.unwrap_err().contains("changed"));
    let paused = svc.pause(&task.id, Some(&rev)).await.unwrap();
    assert!(!paused.enabled);
    assert_eq!(deps.saved_options.lock().unwrap().last().unwrap().expected_updated_at, Some(task.updated_at));
}

/// ts: foreground script consent rejects forged receipts and file replacement for script tasks and script watches
#[tokio::test]
async fn foreground_script_consent_rejects_forged_receipts_and_file_replacement() {
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join(".aiden/scripts/safe.sh");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "printf approved").unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());

    let input = ScheduledTaskInput {
        name: "Safe".into(),
        mode: Some(ScheduledTaskMode::Script),
        cron: "* * * * *".into(),
        permission: Some(ScheduledTaskPermission::Full),
        script: Some("safe.sh".into()),
        workspace_id: Some("workspace-1".into()),
        ..ScheduledTaskInput::default()
    };
    assert!(svc.save(input.clone(), Some("forged"), None).await.unwrap_err().contains("Review and save"));
    let selected = svc.prepare_script("safe.sh", Some("workspace-1")).await.unwrap();
    std::fs::rename(&file, tmp.path().join(".aiden/scripts/safe.sh.old")).unwrap();
    std::fs::write(&file, "printf replaced").unwrap();
    assert!(svc.save(input.clone(), Some(&selected.selection), None).await.unwrap_err().contains("Review and save"));
    assert!(deps.tasks.lock().unwrap().is_empty());

    let reviewed = svc.prepare_script("safe.sh", Some("workspace-1")).await.unwrap();
    let saved = svc.save(input, Some(&reviewed.selection), None).await.unwrap();
    assert_eq!(saved.script.as_deref(), Some("safe.sh"));

    let watch_input = ScheduledTaskInput {
        name: "Watch safe".into(),
        mode: Some(ScheduledTaskMode::Llm),
        cron: String::new(),
        prompt: Some("Report changes".into()),
        permission: Some(ScheduledTaskPermission::Full),
        workspace_id: Some("workspace-1".into()),
        trigger: Some(Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Script { script: "safe.sh".into() },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        })),
        ..ScheduledTaskInput::default()
    };
    assert!(svc.save(watch_input.clone(), Some("forged"), None).await.unwrap_err().contains("Review and save"));
    let ws = svc.prepare_script("safe.sh", Some("workspace-1")).await.unwrap();
    std::fs::rename(&file, tmp.path().join(".aiden/scripts/safe.sh.old2")).unwrap();
    std::fs::write(&file, "printf swapped-watch").unwrap();
    assert!(svc.save(watch_input.clone(), Some(&ws.selection), None).await.unwrap_err().contains("Review and save"));
    let wr = svc.prepare_script("safe.sh", Some("workspace-1")).await.unwrap();
    let saved_watch = svc.save(watch_input, Some(&wr.selection), None).await.unwrap();
    assert_eq!(saved_watch.script_binding.as_ref().map(|b| b.location.as_str()), Some("workspace"));
}

fn patch_json(val: serde_json::Value) -> ScheduledSettingsPatch {
    scheduled_settings_patch(val.as_object().unwrap(), |z| Ok(z.to_string())).unwrap()
}

/// ts: shared scheduled-task service carries a caller-owned run ID, task revision, and revision-checks settings
#[tokio::test]
async fn shared_service_carries_caller_owned_run_id_and_revision_checks_settings() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let task = svc.save(llm_input("Run"), None, None).await.unwrap();
    assert!(svc.run_now(&task.id, None, Some("rev_stale")).await.unwrap_err().contains("changed"));
    svc.run_now(&task.id, Some("run_remote".into()), Some(&scheduled_task_revision(&task))).await.unwrap();
    let last = deps.saved_options.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.run_id.as_deref(), Some("run_remote"));
    assert_eq!(last.expected_updated_at, Some(task.updated_at));

    let current = svc.settings().await.unwrap();
    let patch = patch_json(serde_json::json!({ "enabled": false }));
    assert!(
        svc.update_settings("rev_stale", patch.clone(), scheduled_settings_revision)
            .await
            .unwrap_err()
            .contains("changed")
    );
    let updated = svc.update_settings(&current.revision, patch, scheduled_settings_revision).await.unwrap();
    assert!(!updated.value.enabled);
}

/// ts: concurrent desktop and remote lifecycle edits admit only one revision
#[tokio::test]
async fn concurrent_desktop_and_remote_lifecycle_edits_admit_only_one_revision() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = Arc::new(ScheduledTaskApplicationService::new(deps));
    let task = svc.save(llm_input("Concurrent"), None, None).await.unwrap();
    let rev = scheduled_task_revision(&task);
    let (r1, r2) = tokio::join!(svc.pause(&task.id, Some(&rev)), svc.pause(&task.id, Some(&rev)));
    let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    let err_count = usize::from(r1.is_err()) + usize::from(r2.is_err());
    assert_eq!(ok_count, 1);
    assert_eq!(err_count, 1);
}

/// ts: Use its own chat drops a task's chat binding only on the current revision
#[tokio::test]
async fn use_own_chat_drops_binding_only_on_current_revision() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let task = svc.save(llm_input("Chat task"), None, None).await.unwrap();
    {
        let mut tasks = deps.tasks.lock().unwrap();
        let mut bound = task.clone();
        bound.origin_chat_id = Some("chat-1".into());
        tasks.insert(task.id.clone(), bound);
    }
    let bound = deps.tasks.lock().unwrap().get(&task.id).cloned().unwrap();
    assert!(svc.use_own_chat(&task.id, Some("rev_stale")).await.unwrap_err().contains("changed"));
    assert_eq!(deps.tasks.lock().unwrap().get(&task.id).unwrap().origin_chat_id.as_deref(), Some("chat-1"));
    let moved = svc.use_own_chat(&task.id, Some(&scheduled_task_revision(&bound))).await.unwrap();
    assert_eq!(moved.origin_chat_id, None);
    assert_ne!(scheduled_task_revision(&moved), scheduled_task_revision(&bound));
    let again = svc.use_own_chat(&task.id, Some(&scheduled_task_revision(&moved))).await.unwrap();
    assert_eq!(again.origin_chat_id, None);
}

/// ts: Bot routines stay out of the generic automation surfaces
#[tokio::test]
async fn bot_routines_stay_out_of_generic_automation_surfaces() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let ordinary = svc.save(llm_input("Ordinary"), None, None).await.unwrap();
    let mut routine = ordinary.clone();
    routine.id = "routine-1".into();
    routine.name = "Weekly meal prep".into();
    routine.bot_id = Some("bot-chef".into());
    deps.tasks.lock().unwrap().insert("routine-1".into(), routine);

    let listed: Vec<String> = svc.list().await.unwrap().into_iter().map(|t| t.id).collect();
    assert_eq!(listed, vec![ordinary.id]);
    assert!(svc.get("routine-1").await.unwrap_err().to_ascii_lowercase().contains("not found"));
    assert!(svc.runs("routine-1").await.unwrap_err().to_ascii_lowercase().contains("not found"));
    assert!(svc.pause("routine-1", None).await.unwrap_err().to_ascii_lowercase().contains("not found"));
    assert!(svc.remove("routine-1", None).await.unwrap_err().to_ascii_lowercase().contains("not found"));
    assert!(svc.run_now("routine-1", None, None).await.unwrap_err().to_ascii_lowercase().contains("not found"));
    let mut hijack = llm_input("Hijack");
    hijack.id = Some("routine-1".into());
    assert!(svc.save(hijack, None, None).await.unwrap_err().to_ascii_lowercase().contains("not found"));
    assert_eq!(deps.tasks.lock().unwrap().get("routine-1").unwrap().name, "Weekly meal prep");
}

/// ts: the schedule server picker (desktop and Remote) lists only servers a schedule can use
#[tokio::test]
async fn schedule_server_picker_lists_only_usable_servers() {
    let tmp = TempDir::new().unwrap();
    let servers = vec![
        AppMcpServer { id: "gmail".into(), name: "gmail".into(), enabled: true, hidden: false, ..Default::default() },
        AppMcpServer { id: "off".into(), name: "off".into(), enabled: false, hidden: false, ..Default::default() },
        AppMcpServer { id: "hidden".into(), name: "hidden".into(), enabled: true, hidden: true, ..Default::default() },
        AppMcpServer {
            id: "partial".into(),
            name: "partial".into(),
            enabled: true,
            hidden: false,
            ..Default::default()
        },
    ];
    let deps = Arc::new(MockAppDeps::new(servers, tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps);
    assert_eq!(
        svc.mcp_servers().await,
        vec![
            RemoteMcpServerItem { id: "gmail".into(), name: "gmail".into() },
            RemoteMcpServerItem { id: "partial".into(), name: "partial".into() },
        ]
    );
}

/// rust-only (TS `validateInput` has no test of its own): a schedule is never offered a server kept
/// for some workspaces, and saving a task keeps only servers a schedule may use.
#[tokio::test]
async fn a_schedule_neither_lists_nor_saves_a_server_it_may_not_use() {
    let tmp = TempDir::new().unwrap();
    let server =
        |id: &str| AppMcpServer { id: id.into(), name: format!("{id} app"), enabled: true, ..Default::default() };
    let servers = vec![
        server("gmail"),
        AppMcpServer { enabled: false, ..server("off") },
        AppMcpServer { hidden: true, ..server("hidden") },
        AppMcpServer { allowed_workspace_ids: vec!["workspace-1".into()], ..server("client") },
    ];
    let deps = Arc::new(MockAppDeps::new(servers, tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let listed: Vec<String> = svc.mcp_servers().await.into_iter().map(|server| server.id).collect();
    assert_eq!(listed, ["gmail"]);

    let with = |ids: &[&str]| ScheduledTaskInput {
        permission: Some(ScheduledTaskPermission::Full),
        mcp_server_ids: Some(ids.iter().map(|id| (*id).to_owned()).collect()),
        ..llm_input("Daily")
    };
    for (id, expected) in [
        ("client", "MCP server \"client app\" is restricted to a specific workspace and cannot be used here."),
        ("off", "MCP server \"off app\" is disabled."),
        (
            "hidden",
            "MCP server \"hidden app\" is off for the model. Turn it on in Settings → Skills & Connectors → Connectors or edit this task.",
        ),
        ("gone", "The approved MCP server \"gone\" no longer exists."),
    ] {
        assert_eq!(svc.save(with(&["gmail", id]), None, None).await.unwrap_err(), expected);
    }
    // Naming the server's own workspace does not lend it to the task either.
    let in_workspace = ScheduledTaskInput { workspace_id: Some("workspace-1".into()), ..with(&["client"]) };
    assert_eq!(
        svc.save(in_workspace, None, None).await.unwrap_err(),
        "Scheduled tasks must choose either one project or MCP servers, not both."
    );
    assert!(deps.saved_options.lock().unwrap().is_empty(), "nothing was saved");
    svc.save(with(&["gmail"]), None, None).await.expect("a server any chat may use saves");
}

/// Main v0.74, main/services/scheduled-task-application-service.ts:262-268 and 451-459, and
/// main/services/mcp-selection.ts:28-35: an event trigger may listen to a server kept for its own project.
#[tokio::test]
async fn an_event_trigger_may_use_a_server_kept_for_its_own_project_only() {
    let tmp = TempDir::new().unwrap();
    let kept = |workspace: &str| AppMcpServer {
        id: "tracker".into(),
        name: "Tracker".into(),
        enabled: true,
        allowed_workspace_ids: vec![workspace.into()],
        ..Default::default()
    };
    let refused = "MCP server \"Tracker\" is restricted to a specific workspace and cannot be used here.";
    let event = || ScheduledTaskTrigger::McpEvent {
        server_id: "tracker".into(),
        event: "issue_opened".into(),
        resource_uri: None,
        args: None,
        code: None,
    };
    let input = |workspace: Option<&str>| ScheduledTaskInput {
        cron: String::new(),
        workspace_id: workspace.map(str::to_owned),
        trigger: Some(Some(event())),
        ..llm_input("On an event")
    };
    let service = |workspace: &str| {
        let deps = MockAppDeps::new(vec![kept(workspace)], tmp.path().to_path_buf(), tmp.path().join("home"));
        ScheduledTaskApplicationService::new(Arc::new(deps))
    };
    let elsewhere = service("workspace-2");
    assert_eq!(elsewhere.save(input(Some("workspace-1")), None, None).await.unwrap_err(), refused);
    let own = service("workspace-1");
    assert_eq!(own.save(input(None), None, None).await.unwrap_err(), refused);
    let saved = own.save(input(Some("workspace-1")), None, None).await.expect("its own project may");
    assert_eq!(own.list_mcp_events("tracker").await.unwrap().len(), 1, "a kept server still says what it sends");

    // The stored trigger counts when an edit doesn't name one; taking it away frees the task.
    let moved = ScheduledTaskInput { id: Some(saved.id.clone()), trigger: None, ..input(None) };
    assert_eq!(own.save(moved, None, None).await.unwrap_err(), refused);
    let plain = ScheduledTaskInput { trigger: Some(None), cron: "0 9 * * *".into(), id: Some(saved.id), ..input(None) };
    assert!(own.save(plain, None, None).await.unwrap().trigger.is_none());
}

/// ts: check-backs are on by default, and only a change of the switch reaches follow-through
#[tokio::test]
async fn check_backs_on_by_default_and_only_changes_reach_follow_through() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let initial = svc.settings().await.unwrap();
    assert!(initial.value.chat_check_backs);

    let off = svc
        .update_settings(
            &initial.revision,
            patch_json(serde_json::json!({ "chatCheckBacks": false })),
            scheduled_settings_revision,
        )
        .await
        .unwrap();
    assert!(!off.value.chat_check_backs);
    assert_ne!(off.revision, initial.revision);

    let notify = svc
        .update_settings(
            &off.revision,
            patch_json(serde_json::json!({ "defaultNotify": false })),
            scheduled_settings_revision,
        )
        .await
        .unwrap();
    svc.update_settings(
        &notify.revision,
        patch_json(serde_json::json!({ "chatCheckBacks": false })),
        scheduled_settings_revision,
    )
    .await
    .unwrap();
    assert_eq!(*deps.check_back_switches.lock().unwrap(), vec![false]);

    let latest = svc.settings().await.unwrap();
    svc.update_settings(
        &latest.revision,
        patch_json(serde_json::json!({ "chatCheckBacks": true })),
        scheduled_settings_revision,
    )
    .await
    .unwrap();
    assert_eq!(*deps.check_back_switches.lock().unwrap(), vec![false, true]);
}

/// ts: keep this computer awake is on by default and only an off choice is stored
#[tokio::test]
async fn keep_awake_is_on_by_default_and_only_off_choice_is_stored() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());
    let initial = svc.settings().await.unwrap();
    assert!(initial.value.keep_awake_while_working);

    let off = svc
        .update_settings(
            &initial.revision,
            patch_json(serde_json::json!({ "keepAwakeWhileWorking": false })),
            scheduled_settings_revision,
        )
        .await
        .unwrap();
    assert!(!off.value.keep_awake_while_working);
    assert_eq!(*deps.stored_keep_awake.lock().unwrap(), Some(false));
    assert_ne!(off.revision, initial.revision);

    let on = svc
        .update_settings(
            &off.revision,
            patch_json(serde_json::json!({ "keepAwakeWhileWorking": true })),
            scheduled_settings_revision,
        )
        .await
        .unwrap();
    assert!(on.value.keep_awake_while_working);
    assert_eq!(*deps.stored_keep_awake.lock().unwrap(), None);
}

/// rust-only (TS `scripts` / `prepareScript` / `validateInput` have no test of their own): a
/// workspace with no local access lists no scripts, binds none and runs no task; a missing one is
/// named.
#[tokio::test]
async fn a_workspace_without_local_access_lists_binds_and_runs_no_scripts() {
    let tmp = TempDir::new().unwrap();
    let scripts = tmp.path().join(".aiden/scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("safe.sh"), "printf safe").unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps.clone());

    assert_eq!(svc.scripts(Some("workspace-1")).await.unwrap(), vec!["safe.sh".to_owned()]);
    assert_eq!(
        svc.scripts(Some("workspace-none")).await.unwrap_err(),
        "This workspace does not allow script inventory access."
    );
    assert_eq!(svc.scripts(Some("workspace-gone")).await.unwrap_err(), "Workspace workspace-gone not found.");
    assert_eq!(
        svc.prepare_script("safe.sh", Some("workspace-none")).await.unwrap_err(),
        "Choose an available workspace."
    );
    assert_eq!(
        svc.prepare_script("safe.sh", Some("workspace-gone")).await.unwrap_err(),
        "Choose an available workspace."
    );
    let in_workspace = |id: &str| ScheduledTaskInput { workspace_id: Some(id.into()), ..llm_input("Daily") };
    assert_eq!(
        svc.save(in_workspace("workspace-none"), None, None).await.unwrap_err(),
        "Scheduled tasks require a workspace with local access."
    );
    assert_eq!(
        svc.save(in_workspace("workspace-gone"), None, None).await.unwrap_err(),
        "Workspace workspace-gone not found."
    );
    assert!(deps.saved_options.lock().unwrap().is_empty(), "nothing was saved");
    svc.save(in_workspace("workspace-1"), None, None).await.expect("a workspace with local access saves");
}

/// `scheduled-task-application-service.ts:294-312`: the code a task runs is approved as it is when
/// it is saved, whatever binding the caller sends, and a task without code has none.
#[tokio::test]
async fn saving_approves_the_code_as_it_is_and_ignores_the_callers_binding() {
    use aiden_schedule::codemode::create_scheduled_codemode_binding;
    use aiden_schedule::trigger::ScheduledTaskCodemodePrecheck;
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(deps);
    let forged = create_scheduled_codemode_binding("return { wake: { prompt: 'x' } };", 1).unwrap();
    let code = "return null;";
    let input = ScheduledTaskInput {
        precheck: Some(Some(ScheduledTaskCodemodePrecheck { code: code.to_owned(), args: None })),
        precheck_binding: Some(forged.clone()),
        codemode_binding: Some(forged.clone()),
        ..llm_input("Checked")
    };
    let saved = svc.save(input, None, None).await.unwrap();
    let approved = create_scheduled_codemode_binding(code, 1).unwrap().digest;
    assert_eq!(saved.precheck_binding.as_ref().map(|binding| &binding.digest), Some(&approved));
    assert!(saved.codemode_binding.is_none());

    // An edit that leaves the pre-check alone still approves what is saved.
    let rename = ScheduledTaskInput {
        id: Some(saved.id.clone()),
        precheck_binding: Some(forged.clone()),
        ..llm_input("Renamed")
    };
    let renamed = svc.save(rename, None, None).await.unwrap();
    assert_eq!(renamed.precheck_binding.map(|binding| binding.digest), Some(approved));
    let cleared = ScheduledTaskInput {
        id: Some(saved.id),
        precheck: Some(None),
        precheck_binding: Some(forged),
        ..llm_input("Plain")
    };
    assert!(svc.save(cleared, None, None).await.unwrap().precheck_binding.is_none());
}

fn dry_run(code: &str, workspace: Option<&str>, servers: &[&str], full: bool) -> AppTestCodemodeInput {
    AppTestCodemodeInput {
        code: code.into(),
        args: None,
        state: None,
        event: None,
        workspace_id: workspace.map(Into::into),
        mcp_server_ids: (!servers.is_empty()).then(|| servers.iter().map(|id| (*id).to_owned()).collect()),
        mcp_server_bindings: None,
        permission: if full { ScheduledTaskPermission::Full } else { ScheduledTaskPermission::ReadOnly },
    }
}

/// rust-only: v0.75.0: testCodemode short-circuits zero-tool scripts without touching workspace or MCP callbacks
#[tokio::test]
async fn test_codemode_short_circuits_zero_tool_scripts_without_touching_workspace_or_mcp_callbacks() {
    let tmp = TempDir::new().unwrap();
    let deps = Arc::new(MockAppDeps::new(vec![], tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(Arc::clone(&deps) as _);
    // Neither the project nor the connector exists any more.
    for (workspace, servers, full) in
        [(Some("workspace-gone"), &[][..], false), (None, &["srv-gone"][..], true), (None, &["srv-gone"][..], false)]
    {
        let result = svc.test_codemode(dry_run("return { state: { ok: true } };", workspace, servers, full)).await;
        assert!(result.expect("no tool is needed").ok);
    }
    assert_eq!(*deps.tests.lock().unwrap(), vec![(None, vec![]); 3]);
}

/// rust-only: v0.75.0: testCodemode gates MCP access on Full permission, resolves ordered servers, and verifies bindings
///
/// The bindings are compared where the connectors are (`mcp_tools`, desktop `codemode_tools.rs`).
#[tokio::test]
async fn test_codemode_gates_mcp_access_on_full_permission_resolves_ordered_servers_and_verifies_bindings() {
    let server = |id: &str| AppMcpServer {
        id: id.into(),
        name: id.to_uppercase(),
        enabled: true,
        hidden: false,
        allowed_workspace_ids: Vec::new(),
    };
    let tmp = TempDir::new().unwrap();
    let servers = vec![server("srv-a"), server("srv-b")];
    let deps = Arc::new(MockAppDeps::new(servers, tmp.path().to_path_buf(), tmp.path().join("home")));
    let svc = ScheduledTaskApplicationService::new(Arc::clone(&deps) as _);
    let ping = |workspace, servers: &[&str], full| {
        svc.test_codemode(dry_run("await tools.srv_b_ping({}); return null;", workspace, servers, full))
    };
    ping(None, &["srv-b"], false).await.expect("the script itself hears that its tool is unavailable");
    ping(None, &["srv-b", "srv-a"], true).await.expect("two connectors");
    let ordered = vec!["srv-b".to_owned(), "srv-a".to_owned()];
    assert_eq!(*deps.tests.lock().unwrap(), [(None, vec![]), (None, ordered)]);

    let both = ping(Some("workspace-1"), &["srv-b"], true).await.unwrap_err();
    assert!(both.contains("either one project or MCP servers"), "{both}");
    assert!(ping(None, &["srv-gone"], true).await.unwrap_err().contains("no longer exists"));
    assert!(ping(Some("workspace-gone"), &[], false).await.unwrap_err().contains("not found"));
    assert_eq!(deps.tests.lock().unwrap().len(), 2);
}
