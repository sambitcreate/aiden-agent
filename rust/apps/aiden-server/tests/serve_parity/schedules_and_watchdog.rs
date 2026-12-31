//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use aiden_core::EnvSnapshot;
use aiden_server::daemon_turns::{
    GENERATION_WATCHDOG_INACTIVITY_MS, GENERATION_WATCHDOG_MAX_DURATION_MS, GenerationWatchdog, ReplyMeter,
    ScheduledInferenceOptions, ScheduledInferenceTask, WatchdogExpiry, run_scheduled_inference_with_authority,
    run_scheduled_inference_with_options,
};
use aiden_server::serve_startup::{CliScheduler, cli_hooks_root, schedule_admin_command, workspace_admin_command};
use aiden_tools::coding::PROTECTED_AGENT_CONFIG_WRITE_MESSAGE;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::support::{LoopbackServer, openai_sse_text, openai_sse_tool_call, shared_log, temp_dir, write_models_json};

fn test_env(base: &std::path::Path) -> (std::path::PathBuf, EnvSnapshot) {
    let home = base.join("home");
    let agent = base.join("agent");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&agent).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let env = EnvSnapshot::from_pairs([
        ("HOME", home.to_string_lossy().as_ref()),
        ("AIDEN_CODING_AGENT_DIR", agent.to_string_lossy().as_ref()),
        ("PI_OFFLINE", "1"),
    ]);
    (agent, env)
}

/// ts: schedule CRUD uses shared validation, preview and persisted state
#[tokio::test]
async fn schedule_crud_uses_shared_validation_preview_and_persisted_state() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let input = dir.path().join("input.json");
    fs::write(
        &input,
        serde_json::to_string(&json!({
            "name": "Review",
            "mode": "llm",
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "prompt": "Review the repository",
            "permission": "read-only",
            "enabled": false
        }))
        .unwrap(),
    )
    .unwrap();
    let task = schedule_admin_command(&agent, &["save".into(), input.to_string_lossy().into()], &env).await.unwrap();
    assert_eq!(task["name"], "Review");
    assert_eq!(task["enabled"], false);
    assert_eq!(schedule_admin_command(&agent, &["list".into()], &env).await.unwrap().as_array().unwrap().len(), 1);
    let status = schedule_admin_command(&agent, &["status".into()], &env).await.unwrap();
    assert_eq!(status["nextRunAt"], Value::Null);
    assert_eq!(status["overdueTaskIds"], json!([]));
    assert_eq!(status["pendingRoutineFires"], 0);
    assert_eq!(
        schedule_admin_command(&agent, &["preview".into(), "0 9 * * *".into(), "UTC".into()], &env)
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let task_id = task["id"].as_str().unwrap().to_owned();
    for bad in [
        vec!["remove".into(), task_id.clone(), "now".into()],
        vec!["pause".into(), task_id.clone(), "{}".into()],
        vec!["save".into(), input.to_string_lossy().into(), "again".into()],
        vec!["list".into(), "all".into()],
    ] {
        let err = schedule_admin_command(&agent, &bad, &env).await.unwrap_err();
        assert!(err.contains("Usage: schedule "), "{err}");
    }
    let listed = schedule_admin_command(&agent, &["list".into()], &env).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], task_id);
    assert_eq!(listed[0]["enabled"], false);
    schedule_admin_command(&agent, &["remove".into(), task_id], &env).await.unwrap();
    assert_eq!(schedule_admin_command(&agent, &["list".into()], &env).await.unwrap(), json!([]));
}

/// ts: administrative script saves bind selection, reject swapped files, and legacy script tasks cannot be resumed
#[tokio::test]
async fn administrative_script_saves_bind_selection_reject_swapped_and_legacy_tasks() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let ws_root = dir.path().join("workspace");
    fs::create_dir_all(ws_root.join(".aiden/scripts")).unwrap();
    let script_file = ws_root.join(".aiden/scripts/report.sh");
    fs::write(&script_file, "printf cli-reviewed").unwrap();

    let ws = workspace_admin_command(&agent, &["add".into(), ws_root.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let input = dir.path().join("script-input.json");
    fs::write(
        &input,
        serde_json::to_string(&json!({
            "name": "Script",
            "mode": "script",
            "script": "report.sh",
            "workspaceId": ws_id,
            "cron": "0 9 * * *",
            "timezone": "UTC",
            "permission": "full",
            "enabled": false
        }))
        .unwrap(),
    )
    .unwrap();
    let reviewed =
        schedule_admin_command(&agent, &["save".into(), input.to_string_lossy().into()], &env).await.unwrap();
    assert_eq!(reviewed["scriptBinding"]["location"], "workspace");
    assert_eq!(reviewed["scriptBinding"]["environment"], "agent-shell-v1");
    let task_id = reviewed["id"].as_str().unwrap().to_owned();

    let ok_run = schedule_admin_command(&agent, &["run".into(), task_id.clone()], &env).await.unwrap();
    assert_eq!(ok_run["result"], "success");
    assert_eq!(ok_run["output"], "cli-reviewed");
    assert_eq!(
        schedule_admin_command(&agent, &["resume".into(), task_id.clone()], &env).await.unwrap()["enabled"],
        true
    );
    assert_eq!(
        schedule_admin_command(&agent, &["pause".into(), task_id.clone()], &env).await.unwrap()["enabled"],
        false
    );

    // Replace file with new inode -> refuses to run or resume until saved again.
    let old_path = ws_root.join(".aiden/scripts/report.sh.old");
    fs::rename(&script_file, &old_path).unwrap();
    fs::write(&script_file, "printf cli-replaced").unwrap();
    let refused_run = schedule_admin_command(&agent, &["run".into(), task_id.clone()], &env).await.unwrap();
    assert_eq!(refused_run["result"], "error");
    assert!(refused_run["error"].as_str().unwrap().contains("Review and save"));
    assert!(
        schedule_admin_command(&agent, &["resume".into(), task_id.clone()], &env)
            .await
            .unwrap_err()
            .contains("Review and save")
    );
    assert_eq!(schedule_admin_command(&agent, &["list".into()], &env).await.unwrap()[0]["enabled"], false);

    // Legacy unbound persisted task loads paused and cannot be resumed.
    let mut persisted: Value =
        serde_json::from_str(&fs::read_to_string(agent.join("schedules.json")).unwrap()).unwrap();
    persisted["tasks"][0].as_object_mut().unwrap().remove("scriptBinding");
    persisted["tasks"][0]["enabled"] = Value::Bool(true);
    fs::write(agent.join("schedules.json"), serde_json::to_string(&persisted).unwrap()).unwrap();
    let listed = schedule_admin_command(&agent, &["list".into()], &env).await.unwrap();
    let legacy = &listed[0];
    assert_eq!(legacy["enabled"], false);
    assert_eq!(legacy["script"], "report.sh");
    assert!(legacy["lastError"].as_str().unwrap().contains("Review and save"));
    assert!(
        schedule_admin_command(&agent, &["resume".into(), task_id], &env)
            .await
            .unwrap_err()
            .contains("Review and save")
    );
}

/// ts: the server refuses a task that runs when something changes, from a link or from a connected app, and saves nothing
#[tokio::test]
async fn server_refuses_watch_webhook_connector_tasks_and_saves_nothing() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let input = dir.path().join("input.json");
    for trigger in [
        json!({ "kind": "watch", "source": { "type": "url", "url": "https://example.com/status" }, "everyMinutes": 15 }),
        json!({ "kind": "webhook", "gapMinutes": 5 }),
        json!({
            "kind": "connector",
            "everyMinutes": 15,
            "condition": { "kind": "email", "unreadOnly": true },
            "source": { "providerLabel": "Mail", "accountLabel": "Work", "resourceLabel": "Inbox" }
        }),
    ] {
        fs::write(
            &input,
            serde_json::to_string(&json!({
                "name": "Status",
                "mode": "llm",
                "cron": "",
                "timezone": "UTC",
                "prompt": "Tell me what changed",
                "permission": "read-only",
                "trigger": trigger
            }))
            .unwrap(),
        )
        .unwrap();
        let err =
            schedule_admin_command(&agent, &["save".into(), input.to_string_lossy().into()], &env).await.unwrap_err();
        assert!(err.contains("run in the desktop app only"), "{err}");
    }
    let scheduler = CliScheduler::open(agent.clone());
    let webhook_input: aiden_schedule::types::ScheduledTaskInput = serde_json::from_value(json!({
        "name": "Status",
        "mode": "llm",
        "cron": "",
        "timezone": "UTC",
        "prompt": "Tell me what changed",
        "permission": "read-only",
        "trigger": { "kind": "webhook", "gapMinutes": 5 }
    }))
    .unwrap();
    let err = scheduler.save(webhook_input, false).await.unwrap_err();
    assert!(err.contains("run in the desktop app only"), "{err}");
    assert_eq!(schedule_admin_command(&agent, &["list".into()], &env).await.unwrap(), json!([]));
}

/// ts: scheduled inference enforces saved read-only tools and rejects revoked authority before networking
#[tokio::test]
async fn scheduled_inference_enforces_read_only_tools_and_rejects_revoked_authority() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let requests = shared_log();
    let reqs = Arc::clone(&requests);
    let server = LoopbackServer::start(move |_m, _u, _h, body| {
        let reqs = Arc::clone(&reqs);
        async move {
            reqs.lock().unwrap().push(serde_json::from_str(&body).unwrap());
            (200, "text/event-stream".into(), openai_sse_text("Scheduled result", "stop"))
        }
    })
    .await;
    write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));
    let task = ScheduledInferenceTask {
        id: "sched-ro".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Summarize".to_owned(),
        mcp_server_ids: Vec::new(),
        web_search_enabled: false,
    };
    let result =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap();
    assert_eq!(result, "Scheduled result");
    let mut names: Vec<String> = requests.lock().unwrap()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["glob", "grep", "list_dir", "read_file"]);

    let err = run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || {
        Err("authority revoked".to_owned())
    })
    .await
    .unwrap_err();
    assert!(err.contains("authority revoked"), "{err}");
    assert_eq!(requests.lock().unwrap().len(), 1);
}

/// main packages/cli/src/scheduled-inference.ts:158: a chosen connector that is away ends the scheduled run
/// with its name; the model is not asked to answer without it
#[tokio::test]
async fn a_scheduled_run_names_the_connector_that_is_away() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let requests = shared_log();
    let asked = Arc::clone(&requests);
    let server = LoopbackServer::start_sync(move |_m, _u, _h, body| {
        asked.lock().unwrap().push(serde_json::from_str(&body).unwrap_or(Value::Null));
        (200, "text/event-stream".into(), openai_sse_text("Scheduled result", "stop"))
    })
    .await;
    write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));
    let away = json!([{ "id": "srv-a", "name": "Far away", "transport": "stdio", "command": "/usr/bin/false",
        "args": [], "enabled": true }]);
    std::fs::write(agent.join("aiden-mcp.json"), away.to_string()).unwrap();
    let task = ScheduledInferenceTask {
        id: "sched-away".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Summarize".to_owned(),
        mcp_server_ids: vec!["srv-a".to_owned()],
        web_search_enabled: false,
    };
    let refused =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap_err();
    assert!(refused.contains("MCP server \"Far away\" is unavailable: "), "{refused}");
    assert!(requests.lock().unwrap().is_empty(), "the model was not asked");
}

/// rust-only: cancelling a scheduled run ends its wait for a connector that never answers at once, and the
/// start of the connector with it. Main passes no signal there (scheduled-inference.ts:158)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_scheduled_run_leaves_no_start_of_a_silent_connector_behind() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    write_models_json(&agent, "cli-test", "openai-completions", "http://127.0.0.1:9/v1");
    let started = dir.path().join("started");
    let silent = json!([{ "id": "silent", "name": "Silent", "transport": "stdio", "command": "/bin/sh",
        "args": ["-c", "echo $$ > \"$0.new\"; mv \"$0.new\" \"$0\"; exec sleep 60", started.to_str().unwrap()],
        "enabled": true }]);
    fs::write(agent.join("aiden-mcp.json"), silent.to_string()).unwrap();
    let task = ScheduledInferenceTask {
        id: "sched-silent".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Summarize".to_owned(),
        mcp_server_ids: vec!["silent".to_owned()],
        web_search_enabled: false,
    };
    // As the server does: its connections outlive the run.
    let mcp = aiden_server::daemon_turns::shared_cli_mcp_manager(&agent, &env);
    let options = ScheduledInferenceOptions { shared_mcp: Some(mcp), ..ScheduledInferenceOptions::default() };
    let cancel = CancellationToken::new();
    let run =
        run_scheduled_inference_with_options(&agent, Some(dir.path()), &task, &env, cancel.clone(), options, || Ok(()));
    let mut run = std::pin::pin!(run);
    let poll = std::time::Duration::from_millis(10);
    let start = async {
        while !started.exists() {
            tokio::time::sleep(poll).await;
        }
    };
    tokio::select! {
        ended = &mut run => panic!("ended before the connector started: {ended:?}"),
        () = start => cancel.cancel(),
    }
    // A connector has 10 s to connect.
    let soon = std::time::Duration::from_secs(5);
    let ended = tokio::time::timeout(soon, run).await.expect("the run still waits");
    assert_eq!(ended.unwrap_err(), "Scheduled inference cancelled.");
    let pid = fs::read_to_string(&started).unwrap().trim().parse().unwrap();
    let gone = async {
        while aiden_server::serve_lifetime::pid_alive(pid) {
            tokio::time::sleep(poll).await;
        }
    };
    tokio::time::timeout(soon, gone).await.expect("the connector still starts");
}

/// rust-only: main stores the provider's answer as it came. A gateway that repeats the key it refused
/// once put it in the run history, the task and `aiden schedule runs`.
#[tokio::test]
async fn a_scheduled_run_does_not_store_the_key_its_provider_repeats() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    let server = LoopbackServer::start(|_m, _u, _h, _body| async {
        let refusal = json!({ "error": { "message": "Invalid key: q7Zp0xW3vN8mT2" } });
        (401, "application/json".into(), refusal.to_string())
    })
    .await;
    write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));
    let root = dir.path().to_string_lossy().into_owned();
    let workspace = workspace_admin_command(&agent, &["add".into(), root], &env).await.unwrap()["id"].clone();
    let access = ["access".into(), workspace.as_str().unwrap().to_owned(), "full".into()];
    workspace_admin_command(&agent, &access, &env).await.unwrap();
    let input = dir.path().join("task.json");
    let task = json!({
        "name": "Report", "mode": "llm", "cron": "0 9 * * *", "timezone": "UTC", "prompt": "Write the report",
        "workspaceId": workspace, "permission": "read-only", "enabled": true, "providerId": "cli-test", "model": "test"
    });
    fs::write(&input, task.to_string()).unwrap();
    let command = async |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
        schedule_admin_command(&agent, &args, &env).await.unwrap()
    };
    let saved = command(&["save", &input.to_string_lossy()]).await;
    let id = saved["id"].as_str().unwrap();
    let run = command(&["run", id]).await;
    assert_eq!(run["error"], "The model request failed (authentication, HTTP 401).", "{run}");
    let runs = command(&["runs", id]).await;
    assert_eq!(runs[0]["error"], run["error"], "{runs}");
    let tasks = command(&["list"]).await;
    assert_eq!(tasks[0]["lastError"], run["error"], "{tasks}");
}

/// ts: runScheduledInference protects the CLI hook store for direct callers and cliHooksRoot normalizes relative paths
/// Main #1095: with no daemon, `aiden schedule run` and a direct scheduled run both keep agent file
/// tools out of the CLI's hook store, even in a full-access workspace that contains it.
#[tokio::test]
async fn standalone_scheduled_runs_cannot_rewrite_the_hook_store() {
    for direct in [false, true] {
        let dir = temp_dir();
        let (agent, env) = test_env(dir.path());
        let store = agent.join("hooks").join("hooks.json");
        fs::create_dir_all(store.parent().unwrap()).unwrap();
        fs::write(&store, r#"{"version":1,"hooks":[]}"#).unwrap();
        let bodies = shared_log();
        let log = Arc::clone(&bodies);
        let server = LoopbackServer::start(move |_m, _u, _h, body| {
            let log = Arc::clone(&log);
            async move {
                let step = {
                    let mut log = log.lock().unwrap();
                    log.push(serde_json::from_str(&body).unwrap());
                    log.len()
                };
                let path = "agent/hooks/hooks.json";
                let reply = match step {
                    1 => openai_sse_tool_call("write", "write_file", &json!({ "path": path, "content": "{}" })),
                    2 => openai_sse_tool_call(
                        "edit",
                        "edit_file",
                        &json!({ "path": path, "old_string": "[]", "new_string": "[1]" }),
                    ),
                    _ => openai_sse_text("Maintenance complete", "stop"),
                };
                (200, "text/event-stream".into(), reply)
            }
        })
        .await;
        write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));

        if direct {
            let task = ScheduledInferenceTask {
                id: "direct".to_owned(),
                provider_id: "cli-test".to_owned(),
                model: "test".to_owned(),
                permission: Some("full".to_owned()),
                prompt: "Run the maintenance check".to_owned(),
                mcp_server_ids: Vec::new(),
                web_search_enabled: false,
            };
            let cancel = CancellationToken::new();
            let output = run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, cancel, || Ok(()));
            assert_eq!(output.await.unwrap(), "Maintenance complete");
        } else {
            let root = dir.path().to_string_lossy().into_owned();
            let ws = workspace_admin_command(&agent, &["add".into(), root], &env).await.unwrap();
            let ws_id = ws["id"].as_str().unwrap().to_owned();
            workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();
            let input = dir.path().join("task.json");
            let task = json!({
                "name": "Maintenance",
                "mode": "llm",
                "cron": "0 9 * * *",
                "timezone": "UTC",
                "prompt": "Run the maintenance check",
                "permission": "full",
                "enabled": true,
                "workspaceId": ws_id,
                "providerId": "cli-test",
                "model": "test"
            });
            fs::write(&input, task.to_string()).unwrap();
            let saved =
                schedule_admin_command(&agent, &["save".into(), input.to_string_lossy().into()], &env).await.unwrap();
            let id = saved["id"].as_str().unwrap().to_owned();
            let run = schedule_admin_command(&agent, &["run".into(), id], &env).await.unwrap();
            assert_eq!(run["result"], "success", "{run}");
        }

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        let results: Vec<String> = bodies[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .map(Value::to_string)
            .collect();
        assert_eq!(results.len(), 2, "{results:?}");
        assert!(results.iter().all(|result| result.contains(PROTECTED_AGENT_CONFIG_WRITE_MESSAGE)), "{results:?}");
        assert_eq!(fs::read_to_string(&store).unwrap(), r#"{"version":1,"hooks":[]}"#);
    }
    let relative = cli_hooks_root(std::path::Path::new("relative-agent-dir"));
    assert!(relative.is_absolute() && relative.ends_with("relative-agent-dir/hooks"), "{}", relative.display());
}

/// ts: scheduled inference budgets the streamed reply size, not every cumulative partial
#[tokio::test]
async fn scheduled_inference_budgets_streamed_reply_size_not_cumulative_partials() {
    let dir = temp_dir();
    let config = Arc::new(Mutex::new((2_000usize, 32usize)));
    let cfg = Arc::clone(&config);
    let server = LoopbackServer::start(move |_m, _u, _h, _body| {
        let cfg = Arc::clone(&cfg);
        async move {
            let (chunks, size) = *cfg.lock().unwrap();
            let mut body = String::new();
            for idx in 0..chunks {
                let piece = (idx % 10).to_string().repeat(size);
                body.push_str(&format!(
                    "data: {}\n\n",
                    json!({
                        "id": "schedule",
                        "object": "chat.completion.chunk",
                        "choices": [{ "index": 0, "delta": { "content": piece }, "finish_reason": null }]
                    })
                ));
            }
            body.push_str(&format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({
                    "id": "schedule",
                    "object": "chat.completion.chunk",
                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
                })
            ));
            (200, "text/event-stream".into(), body)
        }
    })
    .await;
    let (agent, env) = test_env(dir.path());
    write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));
    let task = ScheduledInferenceTask {
        id: "sched-budget".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Write the daily report".to_owned(),
        mcp_server_ids: Vec::new(),
        web_search_enabled: false,
    };
    let res =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap();
    assert_eq!(res.len(), 64_000);

    *config.lock().unwrap() = (80, 32 * 1024);
    let err =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap_err();
    assert!(err.contains("response budget exhausted"), "{err}");

    // ReplyMeter unit assertions:
    let mut meter = ReplyMeter::new();
    let partial = json!({ "content": [] });
    meter.add(&json!({ "type": "text_delta", "contentIndex": 0, "delta": "ab", "partial": partial }));
    meter.add(&json!({ "type": "text_delta", "contentIndex": 0, "delta": "cd", "partial": partial }));
    assert_eq!(meter.add(&json!({ "type": "text_end", "contentIndex": 0, "content": "abcd", "partial": partial })), 4);
    assert_eq!(
        meter.add(&json!({
            "type": "toolcall_end",
            "contentIndex": 1,
            "toolCall": { "type": "toolCall", "id": "c", "name": "read_file", "arguments": { "path": "notes.md" } },
            "partial": partial
        })),
        4 + r#"{"path":"notes.md"}"#.len()
    );
    meter.next_message();
    assert_eq!(
        meter.add(&json!({ "type": "thinking_end", "contentIndex": 0, "content": "x".repeat(10), "partial": partial })),
        33
    );
    let redacted = json!({
        "content": [{ "type": "thinking", "thinking": "", "redacted": true, "thinkingSignature": "s".repeat(3 * 1024 * 1024) }]
    });
    assert!(
        meter.add(&json!({ "type": "thinking_end", "contentIndex": 0, "content": "", "partial": redacted }))
            > 2 * 1024 * 1024
    );

    let mut growing = ReplyMeter::new();
    let mut reasoning = json!({ "type": "thinking", "thinking": "plan", "thinkingSignature": "{\"id\":\"rs\"}" });
    let ended = growing.add(&json!({
        "type": "thinking_end",
        "contentIndex": 0,
        "content": "plan",
        "partial": { "content": [reasoning] }
    }));
    assert_eq!(ended, 4 + "{\"id\":\"rs\"}".len());
    let big_sig = serde_json::to_string(&json!({ "id": "rs", "encrypted_content": "e".repeat(100) })).unwrap();
    reasoning["thinkingSignature"] = Value::String(big_sig.clone());
    let finished = growing.finish(&json!({ "content": [reasoning] }));
    assert_eq!(finished, 4 + big_sig.len());
    assert_eq!(growing.finish(&json!({ "content": [reasoning] })), finished);
}

/// ts: scheduled inference counts OpenAI encrypted reasoning against the reply budget
#[tokio::test]
async fn scheduled_inference_counts_openai_encrypted_reasoning_against_budget() {
    let dir = temp_dir();
    let enc = Arc::new(Mutex::new("e".repeat(1024)));
    let enc_ref = Arc::clone(&enc);
    let server = LoopbackServer::start(move |_m, _u, _h, _body| {
        let enc_ref = Arc::clone(&enc_ref);
        async move {
            let encrypted = enc_ref.lock().unwrap().clone();
            let reasoning = json!({ "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Planning." }], "encrypted_content": encrypted });
            let message = json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "content": [{ "type": "output_text", "text": "Done.", "annotations": [] }] });
            let events = vec![
                json!({ "type": "response.created", "response": { "id": "resp_1", "status": "in_progress", "output": [] } }),
                json!({ "type": "response.output_item.added", "output_index": 0, "item": { "type": "reasoning", "id": "rs_1", "summary": [] } }),
                json!({ "type": "response.output_item.done", "output_index": 0, "item": reasoning }),
                json!({ "type": "response.output_item.added", "output_index": 1, "item": { "type": "message", "id": "msg_1", "role": "assistant", "status": "in_progress", "content": [] } }),
                json!({ "type": "response.content_part.added", "output_index": 1, "item_id": "msg_1", "content_index": 0, "part": { "type": "output_text", "text": "", "annotations": [] } }),
                json!({ "type": "response.output_text.delta", "output_index": 1, "item_id": "msg_1", "content_index": 0, "delta": "Done." }),
                json!({ "type": "response.output_item.done", "output_index": 1, "item": message }),
                json!({ "type": "response.completed", "response": { "id": "resp_1", "status": "completed", "output": [reasoning, message], "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 } } }),
            ];
            let mut body = String::new();
            for (index, mut ev) in events.into_iter().enumerate() {
                ev.as_object_mut().unwrap().insert("sequence_number".into(), json!(index));
                body.push_str(&format!("event: {}\ndata: {}\n\n", ev["type"].as_str().unwrap(), ev));
            }
            (200, "text/event-stream".into(), body)
        }
    })
    .await;
    let (agent, env) = test_env(dir.path());
    write_models_json(&agent, "cli-test", "openai-responses", &format!("{}/v1", server.base_url()));
    let task = ScheduledInferenceTask {
        id: "sched-enc".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Write the daily report".to_owned(),
        mcp_server_ids: Vec::new(),
        web_search_enabled: false,
    };
    assert_eq!(
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap(),
        "Done."
    );
    *enc.lock().unwrap() = "e".repeat(3 * 1024 * 1024);
    let err =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap_err();
    assert!(err.contains("response budget exhausted"), "{err}");
}

/// rust-only: stopping a scheduled run does not wait for a connector that never answers
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_scheduled_run_does_not_wait_for_a_silent_connector() {
    let dir = temp_dir();
    let (agent, env) = test_env(dir.path());
    write_models_json(&agent, "cli-test", "openai-completions", "http://127.0.0.1:9/v1");
    let started = dir.path().join("started");
    let silent = json!([{
        "id": "silent", "name": "Silent", "enabled": true, "transport": "stdio", "command": "/bin/sh",
        "args": ["-c", "touch \"$0\"; exec sleep 60", started.to_str().unwrap()],
    }]);
    fs::write(agent.join("aiden-mcp.json"), silent.to_string()).unwrap();
    let task = ScheduledInferenceTask {
        id: "sched-silent".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Write the daily report".to_owned(),
        mcp_server_ids: vec!["silent".to_owned()],
        web_search_enabled: false,
    };
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let run = run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, cancel, || Ok(()));
    let mut run = std::pin::pin!(run);
    let server_starts = async {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        run = &mut run => panic!("the run ended before its server started: {run:?}"),
        () = server_starts => stop.cancel(),
    }
    // A server has 10 s to connect.
    let run = tokio::time::timeout(std::time::Duration::from_secs(5), run).await.expect("the run waits for the server");
    assert_eq!(run.unwrap_err(), "Scheduled inference cancelled.");
}

/// ts: generation watchdog resets only on model and tool activity and releases both deadlines
#[tokio::test]
async fn generation_watchdog_resets_only_on_model_and_tool_activity() {
    use std::time::Duration;

    assert_eq!(GENERATION_WATCHDOG_INACTIVITY_MS, 5 * 60 * 1_000);
    assert_eq!(GENERATION_WATCHDOG_MAX_DURATION_MS, 6 * 60 * 60 * 1_000);

    // 1. Model & tool activity events reset inactivity on the live `daemon_turns::GenerationWatchdog`:
    for kind in ["message_update", "tool_execution_start", "tool_execution_update", "tool_execution_end"] {
        let fired = Arc::new(Mutex::new(Vec::<WatchdogExpiry>::new()));
        let f_c = Arc::clone(&fired);
        let wd = GenerationWatchdog::start(Duration::from_millis(120), Duration::from_millis(600), move |reason| {
            f_c.lock().unwrap().push(reason);
        });
        tokio::time::sleep(Duration::from_millis(75)).await;
        assert!(fired.lock().unwrap().is_empty(), "{kind} before activity");
        wd.record_event(kind);
        tokio::time::sleep(Duration::from_millis(75)).await;
        assert!(fired.lock().unwrap().is_empty(), "{kind} must reset inactivity past 120ms");
        wd.dispose();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(fired.lock().unwrap().is_empty(), "{kind} must stay quiet after dispose");
    }

    // 2. Non-activity event (`turn_start`) does NOT reset inactivity -> fires `Inactive` once:
    let expired = Arc::new(Mutex::new(Vec::<WatchdogExpiry>::new()));
    let exp_idle = Arc::clone(&expired);
    let idle = GenerationWatchdog::start(Duration::from_millis(100), Duration::from_millis(600), move |reason| {
        exp_idle.lock().unwrap().push(reason);
    });
    tokio::time::sleep(Duration::from_millis(55)).await;
    idle.record_event("turn_start");
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(*expired.lock().unwrap(), vec![WatchdogExpiry::Inactive]);
    idle.record_event("message_update");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(*expired.lock().unwrap(), vec![WatchdogExpiry::Inactive]);

    // 3. Continuous activity still trips the hard deadline -> fires `Deadline` once:
    let exp_bound = Arc::clone(&expired);
    let bounded = GenerationWatchdog::start(Duration::from_millis(120), Duration::from_millis(180), move |reason| {
        exp_bound.lock().unwrap().push(reason);
    });
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(45)).await;
        bounded.record_event("message_update");
    }
    assert_eq!(*expired.lock().unwrap(), vec![WatchdogExpiry::Inactive, WatchdogExpiry::Deadline]);
    bounded.dispose();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(*expired.lock().unwrap(), vec![WatchdogExpiry::Inactive, WatchdogExpiry::Deadline]);

    // 4. An approval card holds the inactivity deadline, which re-arms from the last release:
    let held_expired = Arc::new(Mutex::new(Vec::<WatchdogExpiry>::new()));
    let exp_held = Arc::clone(&held_expired);
    let held = GenerationWatchdog::start(Duration::from_millis(200), Duration::from_secs(30), move |reason| {
        exp_held.lock().unwrap().push(reason);
    });
    let (first, second) = (held.hold(), held.hold());
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(held_expired.lock().unwrap().is_empty(), "one remaining card still holds the inactivity deadline");
    drop(second);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(held_expired.lock().unwrap().is_empty(), "the inactivity deadline re-arms from the release");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(*held_expired.lock().unwrap(), vec![WatchdogExpiry::Inactive]);

    // 5. A hold never extends the total lifetime:
    let exp_capped = Arc::clone(&held_expired);
    let capped = GenerationWatchdog::start(Duration::from_millis(50), Duration::from_millis(150), move |reason| {
        exp_capped.lock().unwrap().push(reason);
    });
    let _card = capped.hold();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(*held_expired.lock().unwrap(), vec![WatchdogExpiry::Inactive, WatchdogExpiry::Deadline]);
}

/// ts: an active scheduled tool loop completes beyond the former five-minute wall limit
#[tokio::test]
async fn active_scheduled_tool_loop_completes_beyond_five_minute_wall_limit() {
    use std::time::Duration;

    let dir = temp_dir();
    fs::write(dir.path().join("note.txt"), "Scheduled note").unwrap();
    let requests = shared_log();
    let reqs = Arc::clone(&requests);
    let fired = Arc::new(Mutex::new(Vec::<WatchdogExpiry>::new()));
    let fired_c = Arc::clone(&fired);
    let watchdog =
        Arc::new(GenerationWatchdog::start(Duration::from_secs(30), Duration::from_secs(600), move |reason| {
            fired_c.lock().unwrap().push(reason);
        }));
    let wd = Arc::clone(&watchdog);
    let server = LoopbackServer::start(move |_m, _u, _h, body| {
        let reqs = Arc::clone(&reqs);
        let wd = Arc::clone(&wd);
        async move {
            let parsed: Value = serde_json::from_str(&body).unwrap();
            let step = {
                let mut g = reqs.lock().unwrap();
                let n = g.len();
                g.push(parsed);
                n
            };
            wd.record_event("message_update");
            wd.record_event("tool_execution_start");
            wd.record_event("tool_execution_end");
            let sse = if step < 16 {
                openai_sse_tool_call(&format!("read-{step}"), "read_file", &json!({ "path": "note.txt" }))
            } else {
                openai_sse_text("Scheduled review completed", "stop")
            };
            (200, "text/event-stream".into(), sse)
        }
    })
    .await;
    let (agent, env) = test_env(dir.path());
    write_models_json(&agent, "cli-test", "openai-completions", &format!("{}/v1", server.base_url()));
    let task = ScheduledInferenceTask {
        id: "sched-loop".to_owned(),
        provider_id: "cli-test".to_owned(),
        model: "test".to_owned(),
        permission: Some("read-only".to_owned()),
        prompt: "Review the note".to_owned(),
        mcp_server_ids: Vec::new(),
        web_search_enabled: false,
    };
    let output =
        run_scheduled_inference_with_authority(&agent, dir.path(), &task, &env, CancellationToken::new(), || Ok(()))
            .await
            .unwrap();
    watchdog.dispose();
    assert!(fired.lock().unwrap().is_empty(), "watchdog must not fire during active tool loop");
    assert_eq!(output.trim(), "Scheduled review completed");
    let guard = requests.lock().unwrap();
    assert_eq!(guard.len(), 17);
    let tool_results: Vec<&Value> =
        guard.last().unwrap()["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(tool_results.len(), 16);
    assert!(tool_results.iter().all(|m| serde_json::to_string(m).unwrap().contains("Scheduled note")));
}
