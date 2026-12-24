//! Parity tests for `M12` (`schedule_task` tool new options: `run_at`, `expires_at`, `precheck`,
//! codemode watches with `every_seconds`, and `mcp_event` triggers).

use std::sync::{Arc, Mutex};

use aiden_schedule::store::ScheduleStore;
use aiden_schedule::tool::{
    ScheduleTaskTool, ScheduleToolAccess, ScheduleToolDependencies, ToolAppSettings, ToolMcpServer,
    ToolMcpServerDetails, ToolModelSelection, ToolWorkspace,
};
use aiden_schedule::tool_options::parse_schedule_time_spec;
use aiden_schedule::trigger::{ScheduledTaskTrigger, ScheduledTaskWatchSource};
use aiden_schedule::types::{ScheduledRun, ScheduledScriptBinding, ScheduledTask, ScheduledTaskInput};
use async_trait::async_trait;
use serde_json::json;

const NOW: i64 = 1_780_000_000_000;

struct ToolTestDeps {
    store: Arc<ScheduleStore>,
    mcp_servers: Vec<ToolMcpServerDetails>,
    saved: Mutex<Vec<ScheduledTask>>,
}

impl ToolTestDeps {
    fn new() -> Self {
        Self {
            store: Arc::new(ScheduleStore::in_memory(Some(Arc::new(|| NOW)))),
            mcp_servers: vec![ToolMcpServerDetails::new(ToolMcpServer {
                id: "github".into(),
                name: "GitHub".into(),
                transport: "http".into(),
                url: Some("https://mcp.github.example".into()),
                command: None,
                enabled: true,
            })],
            saved: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ScheduleToolDependencies for ToolTestDeps {
    async fn list(&self) -> Result<Vec<ScheduledTask>, String> {
        Ok(self.store.list().await)
    }
    async fn get(&self, id: &str) -> Result<Option<ScheduledTask>, String> {
        Ok(self.store.get(id).await)
    }
    async fn save(
        &self,
        input: ScheduledTaskInput,
        _expected_updated_at: Option<i64>,
    ) -> Result<ScheduledTask, String> {
        let task = self.store.save(&input).await?;
        self.saved.lock().unwrap().push(task.clone());
        Ok(task)
    }
    async fn pause(&self, id: &str, _expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        self.store.set_enabled(id, false).await
    }
    async fn resume(&self, id: &str, _expected_updated_at: Option<i64>) -> Result<ScheduledTask, String> {
        self.store.set_enabled(id, true).await
    }
    async fn remove(&self, id: &str, _expected_updated_at: Option<i64>) -> Result<(), String> {
        self.store.remove(id).await.map(|_| ())
    }
    async fn run_now(&self, _id: &str, _expected_updated_at: Option<i64>) -> Result<ScheduledRun, String> {
        Err("unused".into())
    }
    async fn get_workspace(&self, id: &str) -> Option<ToolWorkspace> {
        (id == "ws-1").then(|| ToolWorkspace {
            id: "ws-1".into(),
            name: "Project".into(),
            folder_path: std::path::PathBuf::from("/tmp/project"),
        })
    }
    async fn list_mcp_servers(&self) -> Vec<ToolMcpServer> {
        self.mcp_servers.iter().map(|d| d.server.clone()).collect()
    }
    async fn list_mcp_server_details(&self) -> Vec<ToolMcpServerDetails> {
        self.mcp_servers.clone()
    }
    async fn validate_script(
        &self,
        _script: &str,
        _workspace_root: Option<&std::path::PathBuf>,
        _existing: Option<&ScheduledScriptBinding>,
    ) -> Result<ScheduledScriptBinding, String> {
        Err("unused".into())
    }
    async fn get_settings(&self) -> ToolAppSettings {
        ToolAppSettings { last_provider_id: Some("openai".into()), last_model: Some("gpt-5".into()) }
    }
    async fn is_scheduling_enabled(&self) -> bool {
        true
    }
    fn now_ms(&self) -> i64 {
        NOW
    }
}

fn standard_tool(deps: Arc<ToolTestDeps>) -> ScheduleTaskTool {
    ScheduleTaskTool::new(
        ScheduleToolAccess::Standard {
            default_workspace_id: Some("ws-1".into()),
            origin_chat_id: None,
            model_selection: Some(ToolModelSelection {
                provider_id: "openai".into(),
                provider_name: "OpenAI".into(),
                model: "gpt-5".into(),
                model_name: "GPT-5".into(),
                provider_fingerprint: Some("sha256:fp".into()),
            }),
        },
        deps,
    )
}

#[test]
fn parse_schedule_time_spec_accepts_epoch_iso_and_relative_durations() {
    assert_eq!(parse_schedule_time_spec(&json!(NOW + 60_000), "run_at", NOW).unwrap(), NOW + 60_000);
    assert_eq!(parse_schedule_time_spec(&json!("in 20 minutes"), "run_at", NOW).unwrap(), NOW + 20 * 60_000);
    assert_eq!(parse_schedule_time_spec(&json!("1 hour and 30 minutes"), "run_at", NOW).unwrap(), NOW + 90 * 60_000);
    assert!(parse_schedule_time_spec(&json!(NOW - 1_000), "run_at", NOW).is_err());
    assert!(parse_schedule_time_spec(&json!("not-a-time"), "run_at", NOW).is_err());
}

#[tokio::test]
async fn schedule_task_tool_creates_one_shot_run_at_precheck_codemode_watch_and_mcp_event() {
    let deps = Arc::new(ToolTestDeps::new());
    let tool = standard_tool(Arc::clone(&deps));

    // 1. One-shot `run_at` task without cron.
    let one_shot = tool
        .execute(&json!({
            "action": "create",
            "name": "Remind me once",
            "run_at": "in 15 minutes",
            "prompt": "Check deployment status."
        }))
        .await
        .expect("one-shot create");
    assert_eq!(one_shot["task"]["runAt"], json!(NOW + 15 * 60_000));

    // 2. Cron task with zero-token `precheck` pins `precheck_binding`.
    let pre = tool
        .execute(&json!({
            "action": "create",
            "name": "Prechecked hourly",
            "cron": "0 * * * *",
            "prompt": "Summarize failures.",
            "expires_at": "in 2 hours",
            "precheck": { "code": "const x = await tools.read_file({ path: 'a.txt' }); return null;" }
        }))
        .await
        .expect("precheck create");
    assert_eq!(pre["task"]["hasPrecheck"], json!(true));
    assert_eq!(pre["task"]["expiresAt"], json!(NOW + 2 * 3_600_000));
    let saved_pre = deps.store.get(pre["task"]["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(saved_pre.precheck_binding.as_ref().unwrap().approved_tools, vec!["read_file"]);

    // 3. Sub-minute codemode watch without `expires_at` is rejected; with `expires_at` succeeds.
    let no_exp = tool
        .execute(&json!({
            "action": "create",
            "name": "Fast watch",
            "prompt": "Notify.",
            "trigger": {
                "kind": "watch",
                "source": { "type": "codemode", "code": "return null;" },
                "everyMinutes": 1,
                "everySeconds": 30
            }
        }))
        .await;
    assert!(no_exp.is_err(), "sub-minute codemode watch must require expires_at");

    let fast = tool
        .execute(&json!({
            "action": "create",
            "name": "Fast watch bounded",
            "prompt": "Notify.",
            "expires_at": "in 1 hour",
            "trigger": {
                "kind": "watch",
                "source": { "type": "codemode", "code": "return null;" },
                "everyMinutes": 1,
                "everySeconds": 30
            }
        }))
        .await
        .expect("bounded codemode watch");
    let saved_fast = deps.store.get(fast["task"]["id"].as_str().unwrap()).await.unwrap();
    assert!(matches!(
        saved_fast.trigger,
        Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Codemode { .. },
            every_seconds: Some(30),
            ..
        })
    ));
    assert!(saved_fast.codemode_binding.is_some());

    // 4. `mcp_event` trigger validates configured MCP server and pins optional codemode filter.
    let push = tool
        .execute(&json!({
            "action": "create",
            "name": "GitHub push trigger",
            "prompt": "Handle PR event.",
            "trigger": {
                "kind": "mcp_event",
                "serverId": "github",
                "event": "notifications/resources/updated",
                "resourceUri": "github://repo/aiden",
                "code": "return { wake: { prompt: 'Updated!' } };"
            }
        }))
        .await
        .expect("mcp_event create");
    let saved_push = deps.store.get(push["task"]["id"].as_str().unwrap()).await.unwrap();
    assert!(matches!(saved_push.trigger, Some(ScheduledTaskTrigger::McpEvent { .. })));
    assert!(saved_push.codemode_binding.is_some());
}
