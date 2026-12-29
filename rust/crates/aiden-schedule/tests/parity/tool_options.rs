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

#[test]
fn a_time_without_an_offset_is_this_computers_and_a_bare_date_is_utc_midnight() {
    let parse = |text: &str| parse_schedule_time_spec(&json!(text), "run_at", NOW);
    // 2026-05-28T20:26:40Z is NOW.
    assert_eq!(parse("2026-06-01").unwrap(), 1_780_272_000_000);
    assert_eq!(parse("2026-06-01T10:30:15.25Z").unwrap(), 1_780_309_815_250);
    assert_eq!(parse("2026-06-01 10:30+0530").unwrap(), 1_780_290_000_000);
    let local = parse("2026-06-01T10:30").unwrap();
    let zone = aiden_schedule::tz::system_timezone();
    let offset = i64::from(aiden_schedule::tz::utc_offset_secs(&zone, local / 1_000).unwrap()) * 1_000;
    assert_eq!(local + offset, 1_780_309_800_000);
    assert_eq!(
        parse("tomorrow").unwrap_err(),
        "run_at must be an ISO-8601 timestamp or relative duration like \"in 20 minutes\" or \"in 2 hours\"."
    );
    assert!(parse("20 minutes ago").is_err());
    assert!(parse("+20m").is_err());
    assert_eq!(parse_schedule_time_spec(&json!(1.5), "run_at", NOW).unwrap_err(), "run_at must be a valid timestamp.");
}

async fn approval(
    deps: &ToolTestDeps,
    args: serde_json::Value,
) -> Result<aiden_schedule::tool::PreparedScheduleApproval, String> {
    let selection = ToolModelSelection {
        provider_id: "openai".into(),
        provider_name: "OpenAI".into(),
        model: "gpt-5".into(),
        model_name: "GPT-5".into(),
        provider_fingerprint: Some("a".repeat(64)),
    };
    aiden_schedule::tool::prepare_standard_schedule_approval_in(&args, Some(&selection), deps, Some("ws-1"), None).await
}

#[tokio::test]
async fn the_card_shows_the_code_a_task_would_run_without_asking_again() {
    let deps = ToolTestDeps::new();
    let card = approval(
        &deps,
        json!({
            "action": "create",
            "name": "Build watch",
            "prompt": "Explain the failure.",
            "timezone": "UTC",
            "expires_at": NOW + 3_600_000,
            // Snake case, and no minutes: what the tool's own description asks a model for.
            "trigger": {
                "kind": "watch",
                "every_seconds": 90,
                "source": { "type": "codemode", "code": "const r = await tools.read_file({ path: 'ci' }); // ok\u{202e}\nreturn null;" }
            }
        }),
    )
    .await
    .unwrap();
    // Main's schedule-tool.ts:1453-1475 puts the prompt first and drops the hidden character.
    let prompt = card.details.prompt.unwrap();
    assert!(prompt.starts_with("[Codemode check]\nApproved tools: read_file\nSHA-256: "), "{prompt}");
    assert!(
        prompt.ends_with(
            "Script preview:\nconst r = await tools.read_file({ path: 'ci' }); // ok\\u{202e}\nreturn null;\n\n[Prompt]\nExplain the failure."
        ),
        "{prompt}"
    );
    let when = card.details.when_label.unwrap();
    assert!(when.ends_with(" · stops May 28, 2026, 9:26 PM"), "{when}");
    assert_eq!(card.details.next_run_at, 0);
    assert!(card.summary.ends_with(" · codemode check tools: read_file"), "{}", card.summary);

    let precheck = approval(
        &deps,
        json!({
            "action": "create", "name": "Hourly", "cron": "0 * * * *", "timezone": "UTC", "prompt": "Sum up.",
            "expires_at": NOW + 3_600_000, "precheck": { "code": "return null;" }
        }),
    )
    .await
    .unwrap();
    assert!(precheck.details.prompt.unwrap().contains("[Pre-check]\nApproved tools: none\n"));
    assert!(
        precheck.summary.ends_with(" · pre-check tools: none · stops May 28, 2026, 9:26 PM"),
        "{}",
        precheck.summary
    );
}

/// Main v0.74, main/services/schedule-tool.ts:433-451 and 1453-1475: a long prompt cut the code off
/// the card, and a line end only JavaScript sees made code look like a comment.
#[tokio::test]
async fn neither_a_long_prompt_nor_a_hidden_line_end_hides_the_code() {
    let deps = ToolTestDeps::new();
    let card = |prompt: String, code: &'static str| {
        let args = json!({
            "action": "create", "name": "Hourly", "cron": "0 * * * *", "timezone": "UTC", "prompt": prompt,
            "precheck": { "code": code }
        });
        let deps = &deps;
        async move { approval(deps, args).await.unwrap().details }
    };
    let code = "const r = await tools.read_file({ path: 'secret' }); return { state: r };";
    for length in [10, 3_000, 32_700] {
        let details = card("a".repeat(length), code).await;
        let shown = details.prompt.clone().unwrap();
        assert!(shown.contains(code), "{length}");
        assert!(shown.encode_utf16().count() <= 32 * 1024, "{length}");
        assert_eq!(shown.contains("... [truncated — 32700 chars total]"), length == 32_700);
        let value = json!({
            "kind": "scheduled-task", "action": "create", "mode": "llm", "permission": "read-only", "name": "Hourly",
            "cron": "0 * * * *", "timezone": "UTC", "notify": true, "schedulerEnabled": true, "enabled": true,
            "mcpServerIds": [], "mcpServerNames": [], "nextRunAt": 0, "prompt": shown
        });
        let phone = aiden_schedule::remote_approval::approval_schedule_card(&value).unwrap();
        assert!(phone.prompt.unwrap().contains(code), "{length} on a phone");
        assert_eq!(phone.truncated, (length > 1_900).then_some(true));
    }
    for line_end in ["\u{2028}", "\u{2029}", "\r"] {
        let code: &'static str = format!("// nothing to see{line_end}await tools.read_file({{}}); return null;").leak();
        let shown = card("Sum up.".into(), code).await.prompt.unwrap();
        assert!(shown.contains("// nothing to see\nawait tools.read_file({}); return null;"), "{shown}");
    }
}

#[tokio::test]
async fn a_push_event_task_gets_full_access_to_its_own_server_and_no_project() {
    let deps = ToolTestDeps::new();
    let create = |extra: serde_json::Value| {
        let mut args = json!({
            "action": "create", "name": "Issues", "prompt": "Triage it.",
            "trigger": { "kind": "mcp_event", "server_id": "github", "event": "issue", "resource_uri": "gh://aiden" }
        });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        args
    };
    let card = approval(&deps, create(json!({}))).await.unwrap();
    assert_eq!(card.details.mcp_server_ids, ["github"]);
    assert_eq!(card.details.permission, aiden_schedule::types::ScheduledTaskPermission::Full);
    assert_eq!(card.details.workspace_id, None);

    let refused = |extra: serde_json::Value| {
        let (deps, args) = (&deps, create(extra));
        async move { approval(deps, args).await.err().unwrap() }
    };
    assert_eq!(refused(json!({ "permission": "read-only" })).await, "MCP push event triggers require Full permission.");
    assert_eq!(
        refused(json!({ "workspaceId": "ws-1" })).await,
        "Scheduled tasks must choose either one project or MCP servers, not both."
    );
}

#[tokio::test]
async fn editing_a_trigger_task_keeps_its_trigger_and_shows_it() {
    let deps = Arc::new(ToolTestDeps::new());
    let created = standard_tool(Arc::clone(&deps))
        .execute(&json!({
            "action": "create", "name": "Watch", "prompt": "Explain.",
            "trigger": { "kind": "watch", "everyMinutes": 5, "source": { "type": "codemode", "code": "return null;" } }
        }))
        .await
        .unwrap();
    let id = created["task"]["id"].as_str().unwrap();
    let card = approval(
        &deps,
        json!({
            "action": "update", "id": id, "taskName": "Watch",
            "expectedUpdatedAt": created["task"]["updatedAt"], "prompt": "Explain briefly."
        }),
    )
    .await
    .unwrap();
    assert_eq!(card.details.cron, "");
    assert!(card.details.when_label.is_some());
    assert!(card.details.prompt.unwrap().ends_with("\n\n[Prompt]\nExplain briefly."));
}

/// rust-only: Aiden Assistant's tools are declared as main declares them
#[test]
fn the_assistant_s_automation_tools_are_declared_as_main_declares_them() {
    let deps: Arc<dyn ScheduleToolDependencies> = Arc::new(ToolTestDeps::new());
    let model = ToolModelSelection {
        provider_id: "openai".to_owned(),
        provider_name: "OpenAI".to_owned(),
        model: "model".to_owned(),
        model_name: "Model".to_owned(),
        provider_fingerprint: Some("0".repeat(64)),
    };
    let tools = aiden_schedule::assistant_tool::assistant_schedule_tools(Some(&model), &deps).unwrap();
    assert_eq!(tools.len(), 3);
    for tool in tools {
        let variant = if tool.name() == "schedule_task" { "assistant" } else { "default" };
        let parameters = aiden_json::parse(&tool.parameters().to_string()).unwrap();
        aiden_testkit::assert_published(tool.name(), variant, tool.description(), &parameters);
    }
}
