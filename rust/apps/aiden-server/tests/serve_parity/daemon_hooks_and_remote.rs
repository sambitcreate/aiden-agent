//! port-of: packages/cli/tests/parity.test.mjs

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use aiden_agent_core::{CancelSignal, ToolUpdates};
use aiden_approvals::coordinator::AbortSignal;
use aiden_chats::store::{AppendMeta, ChatStore, CopyVisibleHistory};
use aiden_core::EnvSnapshot;
use aiden_extensions::rpiv_todo::{
    TODO_DETAILS_KIND, TODO_TOOL_NAME, TodoExtensionRuntime, create_todo_extension_runtime, replay_todo_state_entries,
};
use aiden_hooks::{HookDispatcher as _, HookEvent, HookOrigin, HookProposalInput, HookScope};
use aiden_server::daemon_turns::{
    DaemonChats, DaemonChatsOptions, DaemonGenerationRun, DaemonStoragePort, DaemonTurnOwner, DaemonTurnOwnerClient,
    DaemonTurnStartParams, GenerationWatchdog, ScheduledInferenceTask, WatchdogExpiry, cli_workspace_coding_tools,
    cli_workspace_coding_tools_with_precheck, create_daemon_chat, daemon_write_targets_protected_config,
    run_scheduled_inference_with_authority,
};
use aiden_server::serve_lifetime::pid_alive;
use aiden_server::serve_parity::sessions_usage_cache::SessionManager;
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use aiden_server::serve_startup::{
    CliRemote, hooks_admin_command, hooks_command, start_cli_hooks, stop_cli_hooks, workspace_admin_command,
};
use aiden_tools::seam::{ToolCall as SpecToolCall, ToolError, ToolResult, ToolSpec};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::serve_parity::support::{
    LoopbackServer, https_remote_raw_request, https_remote_request, openai_sse_text, openai_sse_tool_call, temp_dir,
    write_models_json_for,
};

fn test_dirs(base: &Path) -> (PathBuf, EnvSnapshot) {
    let home = base.join("home");
    let agent = base.join("agent");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&agent).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    vars.retain(|(k, _)| k != "HOME" && k != "AIDEN_CODING_AGENT_DIR" && k != "AIDEN_SERVE_DETACHED");
    vars.push(("HOME".into(), home.to_string_lossy().into_owned()));
    vars.push(("AIDEN_CODING_AGENT_DIR".into(), agent.to_string_lossy().into_owned()));
    (agent, EnvSnapshot::from_pairs(vars))
}

fn aiden_to_serde(val: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(Value::Null)
}

fn chat_json(daemon: &DaemonChats, chat_id: &str) -> Value {
    let obj = daemon.chat_store.get(chat_id).unwrap().unwrap();
    aiden_to_serde(&aiden_json::Value::Object(obj))
}

fn create_chat(daemon: &DaemonChats, ws_id: &str, _provider: &str, _model: &str) -> String {
    let id = format!("chat-{}", uuid::Uuid::new_v4().simple());
    let chat = create_daemon_chat(daemon, &id, "Test chat", ws_id, None).unwrap();
    chat.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned()
}

async fn run_real_daemon_turn(
    daemon: &Arc<DaemonChats>,
    chat_id: &str,
    workspace_id: &str,
    provider_id: &str,
    model: &str,
    text: &str,
) -> (bool, Vec<(String, Value)>) {
    let stream_id = format!("stream-{}", uuid::Uuid::new_v4().simple());
    let owner_id = "test-owner";
    let Some(lease) = daemon.begin_chat_turn(chat_id, &stream_id, owner_id) else {
        return (false, Vec::new());
    };
    lease.settle_async_work();
    let owner = DaemonTurnOwnerClient::new(owner_id);
    let params = DaemonTurnStartParams {
        chat_id: chat_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        text: text.to_owned(),
        usage_source: "chat".to_owned(),
        ..DaemonTurnStartParams::default()
    };
    let started = match daemon.start(&stream_id, params, owner.clone()).await {
        Ok(ok) => ok,
        Err(err) => {
            lease.release();
            return (false, vec![("chat:error".to_owned(), json!({ "message": err }))]);
        }
    };
    if !started {
        lease.release();
        return (false, Vec::new());
    }
    daemon.wait_for_chat_idle(chat_id).await;
    let events: Vec<(String, Value)> =
        owner.all_events().into_iter().map(|(ch, val)| (ch, aiden_to_serde(&val))).collect();
    let ok = events.iter().any(|(ch, _)| ch == "chat:done");
    (ok, events)
}

fn branch_values(sm: &SessionManager) -> Vec<Value> {
    sm.get_branch().into_iter().cloned().collect()
}

struct FailingAssistantStorage {
    fail_assistant: AtomicBool,
}

impl DaemonStoragePort for FailingAssistantStorage {
    fn append_chat_message(
        &self,
        store: &ChatStore,
        chat_id: &str,
        message: &aiden_json::Value,
        meta: AppendMeta<'_>,
    ) -> Result<aiden_json::Object, String> {
        let is_assistant = message.get("role").and_then(aiden_json::Value::as_str) == Some("assistant");
        if is_assistant && self.fail_assistant.load(Ordering::SeqCst) {
            return Err("disk full persisting reply".to_owned());
        }
        store.append_message(chat_id, message, meta).map_err(|e| e.to_string())
    }

    fn remove_session_file(&self, path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// ts: daemon chat generation persists context and denies revoked workspace authority
#[tokio::test]
async fn daemon_chat_generation_persists_context_and_denies_revoked_workspace_authority() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let ws_dir = _tmp.path().join("workspace");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let turns = Arc::new(AtomicUsize::new(0));
    let turns_c = Arc::clone(&turns);
    let srv = LoopbackServer::start_sync(move |_m, _p, headers, body| {
        // Real Authorization header must be sent when apiKey is configured.
        assert_eq!(headers.get("authorization").map(String::as_str), Some("Bearer test-only"));
        let n = turns_c.fetch_add(1, Ordering::SeqCst);
        let reply = if n == 0 {
            "First answer: pineapple".to_owned()
        } else if n == 1 {
            assert!(body.contains("pineapple"), "second turn must carry first turn context: {body}");
            "Second answer confirmed".to_owned()
        } else {
            "Reply whose persist will fail".to_owned()
        };
        (200, "text/event-stream".into(), openai_sse_text(&reply, "stop"))
    })
    .await;
    write_models_json_for(&agent, "local", "openai-completions", &srv.base_url(), "demo-model");

    let storage = Arc::new(FailingAssistantStorage { fail_assistant: AtomicBool::new(false) });
    let daemon = DaemonChats::with_options(
        &agent,
        DaemonChatsOptions {
            storage: Arc::clone(&storage) as Arc<dyn DaemonStoragePort>,
            env: env.clone(),
            ..DaemonChatsOptions::default()
        },
    );
    let chat_id = create_chat(&daemon, &ws_id, "local", "demo-model");

    let (ok1, ev1) = run_real_daemon_turn(&daemon, &chat_id, &ws_id, "local", "demo-model", "Remember pineapple").await;
    assert!(ok1, "{ev1:?}");
    assert!(ev1.iter().any(|(k, _)| k == "chat:done"));

    let (ok2, ev2) = run_real_daemon_turn(&daemon, &chat_id, &ws_id, "local", "demo-model", "What was the word?").await;
    assert!(ok2, "{ev2:?}");
    assert!(ev2.iter().any(|(k, _)| k == "chat:done"));

    // Reply persistence failure MUST emit chat:error and NEVER chat:done:
    storage.fail_assistant.store(true, Ordering::SeqCst);
    let (ok_persist, ev_persist) =
        run_real_daemon_turn(&daemon, &chat_id, &ws_id, "local", "demo-model", "Trigger persist error").await;
    storage.fail_assistant.store(false, Ordering::SeqCst);
    assert!(!ok_persist);
    assert!(ev_persist.iter().any(|(k, _)| k == "chat:error"), "{ev_persist:?}");
    assert!(!ev_persist.iter().any(|(k, _)| k == "chat:done"), "must never emit chat:done when reply save fails");

    // Workspace removal denies future turns:
    let _removed = workspace_admin_command(&agent, &["remove".into(), ws_id.clone()], &env).await.unwrap();
    let (ok3, ev3) = run_real_daemon_turn(&daemon, &chat_id, &ws_id, "local", "demo-model", "Still allowed?").await;
    assert!(!ok3);
    assert!(ev3.is_empty() || ev3.iter().any(|(k, _)| k == "chat:error"));
    daemon.stop().await;
    srv.close();
}

/// ts: a daemon turn that fails before its session opens still stops the MCP servers it started
#[tokio::test]
async fn a_daemon_turn_that_fails_before_its_session_opens_still_stops_the_mcp_servers_it_started() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let ws_dir = _tmp.path().join("ws");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let pid_file = _tmp.path().join("early-mcp.pid");
    let script = _tmp.path().join("early-mcp.mjs");
    fs::write(
        &script,
        format!(
            r#"
import fs from 'node:fs';
import readline from 'node:readline';
fs.writeFileSync({pid:?}, String(process.pid));
const rl = readline.createInterface({{ input: process.stdin }});
rl.on('line', (line) => {{
  const m = JSON.parse(line);
  if (m.method === 'initialize') process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: m.id, result: {{ protocolVersion: '2024-11-05', capabilities: {{ tools: {{}} }}, serverInfo: {{ name: 'early', version: '1.0' }} }} }}) + '\n');
  else if (m.method === 'tools/list') process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: m.id, result: {{ tools: [{{ name: 't', inputSchema: {{ type: 'object' }} }}] }} }}) + '\n');
}});
"#,
            pid = pid_file.to_string_lossy().to_string()
        ),
    )
    .unwrap();
    atomic_json(
        &agent.join("aiden-mcp.json"),
        &json!({
            "version": 1,
            "servers": [{
                "id": "early",
                "name": "Early",
                "transport": "stdio",
                "command": "node",
                "args": [script.to_string_lossy().to_string()],
                "enabled": true
            }]
        }),
    )
    .unwrap();
    write_models_json_for(&agent, "local", "openai-completions", "http://127.0.0.1:9", "demo-model");

    let daemon = DaemonChats::with_env(&agent, env);
    let chat_id = create_chat(&daemon, &ws_id, "local", "demo-model");

    // Place a directory at the chat's session journal path so session open fails with EISDIR AFTER MCP starts:
    fs::create_dir_all(daemon.session_path(&chat_id)).unwrap();

    let (ok, events) = run_real_daemon_turn(&daemon, &chat_id, &ws_id, "local", "demo-model", "hi").await;
    assert!(!ok);
    let err_msg = events
        .iter()
        .find(|(k, _)| k == "chat:error")
        .and_then(|(_, v)| v["message"].as_str())
        .unwrap_or("")
        .to_lowercase();
    assert!(
        err_msg.contains("directory")
            || err_msg.contains("eisdir")
            || err_msg.contains("session")
            || err_msg.contains("os error 21"),
        "expected session open directory error, got: {err_msg} ({events:?})"
    );

    // UNCONDITIONAL check: the MCP server MUST have actually started and then been stopped!
    assert!(pid_file.exists(), "MCP stdio server must have started before session open failed");
    let pid: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while pid_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!pid_alive(pid), "MCP stdio child PID {pid} must be terminated when session open fails");
    daemon.stop().await;
}

/// ts: Remote HTTPS serves private workspaces, persists turns once, replays SSE and revokes devices
#[tokio::test]
async fn remote_https_serves_private_workspaces_persists_turns_once_replays_sse_and_revokes_devices() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let ws_dir = _tmp.path().join("proj");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        reqs_c.lock().unwrap().push(serde_json::from_str(&body).unwrap_or(Value::Null));
        let sse = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({
                "id": "test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Remote succeeded" }, "finish_reason": null }]
            }),
            json!({
                "id": "test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14 }
            })
        );
        (200, "text/event-stream".into(), sse)
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

    let daemon = DaemonChats::with_env(&agent, env.clone());
    let remote = CliRemote::start_standalone(&agent, Arc::clone(&daemon), &env).await.unwrap();
    let status_out = remote.command(&["status".into()]).await.unwrap();
    assert_eq!(status_out["running"].as_bool(), Some(true));

    let (dev_id, cred) = remote.issue_device("Test phone", None, false, false).await.unwrap();
    let ca_path = remote.ca_cert_path();
    let port = remote.port().await;

    // 1. GET /workspaces never leaks raw host paths:
    let (ws_st, ws_body, ws_raw) =
        https_remote_request(port, &ca_path, "/workspaces", "GET", Some(&cred), None, &[]).await;
    assert_eq!(ws_st, 200, "{ws_raw}");
    assert_eq!(ws_body["workspaces"].as_array().unwrap().len(), 1);
    assert!(!ws_raw.contains(ws_dir.to_string_lossy().as_ref()));

    // 2. Create chat over real HTTPS:
    let (c_st, c_body, c_raw) = https_remote_request(
        port,
        &ca_path,
        "/chats",
        "POST",
        Some(&cred),
        Some(&json!({ "workspaceId": ws_id, "providerId": "cli-test", "modelId": "test" })),
        &[("idempotency-key", "create-cli-test-0001")],
    )
    .await;
    assert_eq!(c_st, 201, "{c_raw}");
    let chat_id = c_body["id"].as_str().unwrap().to_owned();

    // 3. Upload photo attachment (kept beside chat, never inlined in chat JSON, still sent to model):
    let photo = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    let (up_st, up_body, up_raw) = https_remote_request(
        port,
        &ca_path,
        &format!("/chats/{chat_id}/attachments"),
        "POST",
        Some(&cred),
        Some(&json!({ "name": "photo.png", "mimeType": "image/png", "kind": "image", "data": photo })),
        &[],
    )
    .await;
    assert_eq!(up_st, 201, "{up_raw}");
    let att_id = up_body["id"].as_str().unwrap().to_owned();

    // 4. Send turn with Idempotency-Key twice -> persists once:
    let turn_path = format!("/chats/{chat_id}/turns");
    let (m1_st, m1_body, m1_raw) = https_remote_request(
        port,
        &ca_path,
        &turn_path,
        "POST",
        Some(&cred),
        Some(&json!({ "text": "Hello remote", "attachmentIds": [att_id] })),
        &[("idempotency-key", "turn-cli-test-000001")],
    )
    .await;
    assert_eq!(m1_st, 202, "{m1_raw}");
    daemon.wait_for_chat_idle(&chat_id).await;

    // Wait briefly for the turn to settle into persisted chat JSON:
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !requests.lock().unwrap().is_empty() {
            let chat_now = chat_json(&daemon, &chat_id);
            if chat_now["messages"].as_array().map(|m| m.iter().any(|x| x["role"] == "assistant")).unwrap_or(false) {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Verify photo reached model and is NOT inlined in chats/<id>.json:
    let carries_photo = |req: &Value| {
        let user_msgs: Vec<&Value> =
            req["messages"].as_array().map(|a| a.iter().filter(|m| m["role"] == "user").collect()).unwrap_or_default();
        let s = serde_json::to_string(&user_msgs).unwrap();
        s.contains("image/png;base64") || s.contains("[Image omitted")
    };
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(carries_photo(&reqs[0]), "first request must carry uploaded photo: {}", reqs[0]);
    }
    let chat_file_raw = fs::read_to_string(agent.join("daemon-chats").join(format!("{chat_id}.json"))).unwrap();
    assert!(!chat_file_raw.contains(photo), "attachment base64 must NOT be inlined in chat JSON");

    // Repeated Idempotency-Key returns same streamId without a second model call:
    let (m2_st, m2_body, _) = https_remote_request(
        port,
        &ca_path,
        &turn_path,
        "POST",
        Some(&cred),
        Some(&json!({ "text": "Hello remote", "attachmentIds": [att_id] })),
        &[("idempotency-key", "turn-cli-test-000001")],
    )
    .await;
    assert_eq!(m2_st, 202);
    assert_eq!(m1_body["streamId"], m2_body["streamId"]);
    assert_eq!(requests.lock().unwrap().len(), 1);

    // 5. GET /chats/:id returns assistant reply:
    let (g_st, g_body, g_raw) =
        https_remote_request(port, &ca_path, &format!("/chats/{chat_id}"), "GET", Some(&cred), None, &[]).await;
    assert_eq!(g_st, 200, "{g_raw}");
    let msgs = g_body["messages"].as_array().unwrap();
    let last_msg = msgs.last().unwrap();
    assert_eq!(last_msg["text"].as_str(), Some("Remote succeeded"));
    let last_msg_id = last_msg["id"].as_str().unwrap().to_owned();
    let chat_rev = g_body["revision"].as_str().unwrap().to_owned();

    // 6. Replay SSE stream:
    let stream_id = m1_body["streamId"].as_str().unwrap();
    let (sse_st, _, sse_raw) =
        https_remote_request(port, &ca_path, &format!("/streams/{stream_id}/events"), "GET", Some(&cred), None, &[])
            .await;
    assert_eq!(sse_st, 200, "{sse_raw}");
    assert!(sse_raw.contains("event: done") || sse_raw.contains("\"type\":\"done\""), "{sse_raw}");
    assert!(sse_raw.contains("Remote succeeded"), "{sse_raw}");

    // 7. Stream journal persisted to remote-streams.json:
    let mut journaled: Option<Value> = None;
    for _ in 0..40 {
        let p = agent.join("remote-streams.json");
        if p.exists()
            && let Ok(v) = read_json_value(&p, json!({}))
            && let Some(found) = v["streams"]
                .as_array()
                .and_then(|arr| arr.iter().find(|s| s["streamId"].as_str() == Some(stream_id)).cloned())
        {
            journaled = Some(found);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let j = journaled.expect("finished stream must be persisted to remote-streams.json");
    assert_eq!(j["state"].as_str(), Some("done"));
    assert_eq!(j["events"].as_array().and_then(|a| a.last()).and_then(|e| e["type"].as_str()), Some("done"));

    // 8. GET /server feature flags & GET /health?detail=host platform:
    let (srv_st, srv_body, srv_raw) =
        https_remote_request(port, &ca_path, "/server", "GET", Some(&cred), None, &[]).await;
    assert_eq!(srv_st, 200, "{srv_raw}");
    let features: Vec<&str> = srv_body["features"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(features.contains(&"chat-fork-v1"), "{features:?}");
    assert!(!features.contains(&"chat-fork-summary-v1"), "{features:?}");
    assert!(!features.contains(&"bot-durable-session-v1"), "{features:?}");
    assert!(!features.contains(&"bot-memory-v1"), "{features:?}");
    assert!(!features.contains(&"bot-proactive-v1"), "{features:?}");
    assert!(!features.contains(&"chat-skills-v1"), "{features:?}");
    assert_eq!(srv_body["host"]["kind"].as_str(), Some("server"));

    let (h_st, h_body, h_raw) =
        https_remote_request(port, &ca_path, "/health?detail=host", "GET", Some(&cred), None, &[]).await;
    assert_eq!(h_st, 200, "{h_raw}");
    let expected_platform = if cfg!(target_os = "macos") { "mac" } else { "linux" };
    assert_eq!(h_body["platform"].as_str(), Some(expected_platform));

    // 9. Real pairing flow + pair-status + capability privilege-escalation check:
    let pair = remote.command(&["pair".into(), "lan".into()]).await.unwrap();
    let pairing_session = pair["sessionId"].as_str().unwrap().to_owned();
    let secret = pair["bootstrap"]["secret"].as_str().or_else(|| pair["secret"].as_str()).unwrap().to_owned();
    let (ex_st, ex_body, ex_raw) = https_remote_request(
        port,
        &ca_path,
        "/pairing/exchange",
        "POST",
        None,
        Some(&json!({
            "secret": secret,
            "deviceName": "Progress phone",
            "deviceType": "iphone",
            "clientVersion": "test",
            "acceptsBotCapabilities": true,
            "acceptsProgressCapabilities": true
        })),
        &[],
    )
    .await;
    assert_eq!(ex_st, 200, "{ex_raw}");
    let paired_id = ex_body["deviceId"].as_str().unwrap().to_owned();
    let paired_cred = ex_body["credential"].as_str().unwrap().to_owned();

    let pair_status = remote.command(&["pair-status".into()]).await.unwrap();
    assert_eq!(pair_status["sessionId"].as_str(), Some(pairing_session.as_str()));
    assert_eq!(pair_status["state"].as_str(), Some("paired"));
    assert_eq!(pair_status["deviceId"].as_str(), Some(paired_id.as_str()));

    let (_, paired_srv, _) =
        https_remote_request(port, &ca_path, "/server", "GET", Some(&paired_cred), None, &[]).await;
    let server_caps: Vec<&str> =
        paired_srv["serverCapabilities"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let paired_caps: Vec<&str> = ex_body["capabilities"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    for cap in &paired_caps {
        assert!(server_caps.contains(cap), "paired capability {cap} not offered by /server: {server_caps:?}");
    }
    assert!(!paired_caps.contains(&"skills:invoke"));

    // A paired device CANNOT self-grant unadvertised/unauthorized capabilities!
    let (esc_st, esc_body, _) = https_remote_request(
        port,
        &ca_path,
        "/device/capabilities",
        "POST",
        Some(&paired_cred),
        Some(&json!({ "accepts": ["skills:invoke", "bot:messaging", "admin:all"] })),
        &[],
    )
    .await;
    if esc_st == 200 {
        let granted: Vec<&str> = esc_body["capabilities"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        assert!(!granted.contains(&"skills:invoke"), "must not self-grant skills:invoke: {granted:?}");
        assert!(!granted.contains(&"admin:all"), "must not self-grant unknown capability: {granted:?}");
    } else {
        assert!(esc_st == 400 || esc_st == 403, "unexpected status {esc_st}: {esc_body}");
    }

    // 10. Fork chat + follow-up turn carries copied history & photo in exact order:
    let (fk_st, fk_body, fk_raw) = https_remote_request(
        port,
        &ca_path,
        &format!("/chats/{chat_id}/fork"),
        "POST",
        Some(&cred),
        Some(&json!({ "messageId": last_msg_id, "position": "after" })),
        &[("idempotency-key", "fork-cli-test-000001"), ("if-match", &chat_rev)],
    )
    .await;
    assert_eq!(fk_st, 201, "{fk_raw}");
    assert_eq!(fk_body["chat"]["forkedFrom"]["chatId"].as_str(), Some(chat_id.as_str()));
    let fork_id = fk_body["chat"]["id"].as_str().unwrap().to_owned();
    let fork_texts: Vec<&str> =
        fk_body["chat"]["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
    assert_eq!(fork_texts, vec!["Hello remote", "Remote succeeded"]);

    let (fu_st, _, fu_raw) = https_remote_request(
        port,
        &ca_path,
        &format!("/chats/{fork_id}/turns"),
        "POST",
        Some(&cred),
        Some(&json!({ "text": "Continue in the fork" })),
        &[("idempotency-key", "turn-cli-fork-000001")],
    )
    .await;
    assert_eq!(fu_st, 202, "{fu_raw}");
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while requests.lock().unwrap().len() < 2 && Instant::now() < deadline2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    daemon.wait_for_chat_idle(&fork_id).await;
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(carries_photo(&reqs[1]), "forked follow-up must carry copied photo: {}", reqs[1]);
        let non_sys: Vec<(&str, &str)> = reqs[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"].as_str() != Some("system"))
            .map(|m| {
                let role = m["role"].as_str().unwrap_or("");
                let s = serde_json::to_string(&m["content"]).unwrap();
                let tag = ["Hello remote", "Remote succeeded", "Continue in the fork"]
                    .into_iter()
                    .find(|needle| s.contains(needle))
                    .unwrap_or("");
                (role, tag)
            })
            .collect();
        assert_eq!(
            non_sys,
            vec![("user", "Hello remote"), ("assistant", "Remote succeeded"), ("user", "Continue in the fork")]
        );
    }
    let (_, orig_after, _) =
        https_remote_request(port, &ca_path, &format!("/chats/{chat_id}"), "GET", Some(&cred), None, &[]).await;
    assert_eq!(orig_after["messages"].as_array().unwrap().len(), 2);

    // 11. Desktop-only endpoint returns 404:
    let (ka_st, _, _) = https_remote_request(port, &ca_path, "/server/keep-awake", "GET", Some(&cred), None, &[]).await;
    assert_eq!(ka_st, 404);

    // 12. Revoking device immediately denies subsequent requests:
    let rev = remote.command(&["revoke".into(), dev_id]).await.unwrap();
    assert_eq!(rev["revoked"].as_bool(), Some(true));
    let (denied_st, _, _) = https_remote_request(port, &ca_path, "/workspaces", "GET", Some(&cred), None, &[]).await;
    assert!(denied_st == 401 || denied_st == 403, "revoked device must be denied, got {denied_st}");

    // Ensure unauthenticated request returns 401:
    let (raw_st, _, _) =
        https_remote_raw_request(port, &ca_path, "/api/aiden/v1/workspaces", "GET", None, Vec::new(), &[]).await;
    assert_eq!(raw_st, 401);

    remote.stop().await;
    daemon.stop().await;
    srv.close();
}

/// ts: Remote starts and keeps persisting after loading a stream journal this build cannot read
#[tokio::test]
async fn remote_starts_and_keeps_persisting_after_loading_a_stream_journal_this_build_cannot_read() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let journal = agent.join("remote-streams.json");
    let unreadable = serde_json::to_string(&json!({
        "version": 1,
        "streams": [{
            "streamId": "old",
            "chatId": "chat-old",
            "turnId": "turn-old",
            "deviceId": "device-old",
            "state": "done",
            "updatedAt": 1,
            "events": [{
                "protocolVersion": 1,
                "streamId": "old",
                "sequence": 1,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "type": "finished_v2",
                "terminal": true,
                "payload": {}
            }]
        }]
    }))
    .unwrap();
    fs::write(&journal, &unreadable).unwrap();

    let daemon = DaemonChats::with_env(&agent, env.clone());
    let remote = CliRemote::start_standalone(&agent, Arc::clone(&daemon), &env).await.unwrap();
    let st_out = remote.command(&["status".into()]).await.unwrap();
    assert_eq!(st_out["running"].as_bool(), Some(true));

    let (dev_id, cred) = remote.issue_device("Test phone", None, false, false).await.unwrap();
    let (st, body, _) = https_remote_request(
        remote.port().await,
        &remote.ca_cert_path(),
        "/health?detail=host",
        "GET",
        Some(&cred),
        None,
        &[],
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(body["ok"].as_bool(), Some(true));

    let rev = remote.command(&["revoke".into(), dev_id]).await.unwrap();
    assert_eq!(rev["revoked"].as_bool(), Some(true));

    let rescues: Vec<_> = fs::read_dir(&agent)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("remote-streams.json.invalid-"))
        .collect();
    assert_eq!(rescues.len(), 1);
    assert_eq!(fs::read_to_string(rescues[0].path()).unwrap(), unreadable);
    let reset = read_json_value(&journal, json!({})).unwrap();
    assert_eq!(reset["streams"], json!([]));
    remote.stop().await;
    daemon.stop().await;
}

/// ts: daemon idle waits include cancelled append work before releasing workspace authority
#[tokio::test]
async fn daemon_idle_waits_include_cancelled_append_work_before_releasing_workspace_authority() {
    let owner = Arc::new(DaemonTurnOwner::<DaemonGenerationRun>::new(
        aiden_chat_orchestration::admission::owner::ChatTurnAdmission::new(
            aiden_chat_orchestration::admission::owner::ChatTurnAdmissionOptions::default(),
        ),
        Arc::new(|_| false),
        None,
    ));
    let lease = owner.begin("c-idle", "turn-idle", "owner-1").unwrap();
    lease.reserve_append_payload(100.0).unwrap();

    let owner_c = Arc::clone(&owner);
    let settled = Arc::new(AtomicUsize::new(0));
    let settled_c = Arc::clone(&settled);
    let waiter = tokio::spawn(async move {
        owner_c.wait_for_idle("c-idle").await;
        settled_c.store(1, Ordering::SeqCst);
    });

    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(settled.load(Ordering::SeqCst), 0);
    lease.release();
    tokio::time::sleep(Duration::from_millis(20)).await;
    // Waiter stays blocked until cancelled append work settles!
    assert_eq!(settled.load(Ordering::SeqCst), 0);
    lease.settle_async_work();
    waiter.await.unwrap();
    assert_eq!(settled.load(Ordering::SeqCst), 1);
    assert!(!owner.is_busy("c-idle"));
}

/// ts: a draining daemon admits no new chat turn while earlier work settles
#[tokio::test]
async fn a_draining_daemon_admits_no_new_chat_turn_while_earlier_work_settles() {
    let dir = temp_dir();
    let daemon = DaemonChats::new(dir.path());
    let lease = daemon.begin_chat_turn("draining", "stream", "owner").expect("beginChatTurn must admit");
    lease.reserve_append_payload(100.0).unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_c = Arc::clone(&stopped);
    let daemon_c = Arc::clone(&daemon);
    let stopping = tokio::spawn(async move {
        daemon_c.stop().await;
        stopped_c.store(true, Ordering::SeqCst);
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(!stopped.load(Ordering::SeqCst), "stop() must wait for unsettled lease");
    assert!(
        daemon.begin_chat_turn("arrived-late", "stream", "owner").is_none(),
        "draining daemon must refuse new chat turns"
    );
    lease.settle_async_work();
    stopping.await.unwrap();
    assert!(stopped.load(Ordering::SeqCst));
    assert!(
        daemon.begin_chat_turn("after-stop", "stream", "owner").is_none(),
        "stopped daemon must refuse new chat turns"
    );
}

fn sj_to_aj(val: &Value) -> aiden_json::Value {
    aiden_json::parse(&val.to_string()).unwrap_or(aiden_json::Value::Null)
}

fn aj_to_sj(val: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(Value::Null)
}

fn open_live_todo(branch_entries: &[Value]) -> Result<TodoExtensionRuntime, String> {
    let aj_entries: Vec<aiden_json::Value> = branch_entries.iter().map(sj_to_aj).collect();
    let initial = replay_todo_state_entries(&aj_entries).map_err(|e| e.to_string())?;
    create_todo_extension_runtime(initial, None).map_err(|e| e.to_string())
}

async fn exec_live_todo(rt: &TodoExtensionRuntime, params: &Value) -> Result<(String, Value), String> {
    let tool = rt.extension.tools().into_iter().next().ok_or_else(|| "missing todo tool".to_owned())?;
    let obj = sj_to_aj(params).as_object().cloned().unwrap_or_default();
    let res = tool.execute("todo-call", obj, CancelSignal::new(), ToolUpdates::new()).await.map_err(|e| e.0)?;
    let text = res.first_text().unwrap_or("").to_owned();
    let details = res.details.as_ref().map(aj_to_sj).unwrap_or(Value::Null);
    Ok((text, details))
}

fn todo_journal_message(details: &Value) -> Value {
    json!({
        "role": "toolResult",
        "toolName": TODO_TOOL_NAME,
        "isError": false,
        "details": details,
    })
}

/// ts: CLI todo restores branch-local checkpoints after restart, compaction, switching and clearing
#[tokio::test]
async fn cli_todo_restores_branch_local_checkpoints_after_restart_compaction_switching_and_clearing() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let mut sm = SessionManager::in_memory(&dir).unwrap();
    let first = open_live_todo(&branch_values(&sm)).unwrap();

    let (_, d1) = exec_live_todo(&first, &json!({ "action": "create", "subject": "First checkpoint" })).await.unwrap();
    let one_id = sm.append_message(todo_journal_message(&d1));
    let (_, d2) = exec_live_todo(&first, &json!({ "action": "create", "subject": "Second checkpoint" })).await.unwrap();
    let _ = sm.append_message(todo_journal_message(&d2));
    sm.append_compaction("Earlier observations compressed");

    // Resume across compaction recovers both checkpoints via live `aiden_extensions::rpiv_todo`:
    let resumed = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, state) = exec_live_todo(&resumed, &json!({ "action": "list" })).await.unwrap();
    let subjects: Vec<&str> = state["tasks"].as_array().unwrap().iter().filter_map(|t| t["subject"].as_str()).collect();
    assert_eq!(subjects, vec!["First checkpoint", "Second checkpoint"]);

    let (_, d3) =
        exec_live_todo(&resumed, &json!({ "action": "create", "subject": "Third checkpoint" })).await.unwrap();
    let third_tasks = d3["tasks"].as_array().unwrap();
    assert_eq!(third_tasks.last().unwrap()["id"], json!(3));
    let _ = sm.append_message(todo_journal_message(&d3));

    // Branch switching back to `one_id` restores branch-local 1-item state:
    sm.branch(&one_id);
    let switched_rt = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, switched) = exec_live_todo(&switched_rt, &json!({ "action": "list" })).await.unwrap();
    let switched_subjects: Vec<&str> =
        switched["tasks"].as_array().unwrap().iter().filter_map(|t| t["subject"].as_str()).collect();
    assert_eq!(switched_subjects, vec!["First checkpoint"]);

    // Clearing and reloading persists the empty list:
    let (_, cleared) = exec_live_todo(&switched_rt, &json!({ "action": "clear" })).await.unwrap();
    let _ = sm.append_message(todo_journal_message(&cleared));
    let reloaded_rt = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, reloaded) = exec_live_todo(&reloaded_rt, &json!({ "action": "list" })).await.unwrap();
    assert_eq!(reloaded["tasks"], json!([]));

    // Switching to a new empty session starts fresh at id=1:
    let empty_dir = temp_dir();
    let empty_sm = SessionManager::in_memory(empty_dir.path()).unwrap();
    let fresh_rt = open_live_todo(&branch_values(&empty_sm)).unwrap();
    let (_, fresh) =
        exec_live_todo(&fresh_rt, &json!({ "action": "create", "subject": "New session only" })).await.unwrap();
    let fresh_pairs: Vec<(i64, &str)> = fresh["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["id"].as_i64().unwrap(), t["subject"].as_str().unwrap()))
        .collect();
    assert_eq!(fresh_pairs, vec![(1, "New session only")]);

    // Switching back to the cleared session must NOT leak the new session's task:
    let back_rt = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, back) = exec_live_todo(&back_rt, &json!({ "action": "list" })).await.unwrap();
    assert_eq!(back["tasks"], json!([]), "switching back must not retain the new session's task");
}

/// ts: CLI todo corrupt newest checkpoint fails closed and a later valid session recovers
#[tokio::test]
async fn cli_todo_corrupt_newest_checkpoint_fails_closed_and_a_later_valid_session_recovers() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let mut sm = SessionManager::in_memory(&dir).unwrap();
    let todo = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, valid) = exec_live_todo(&todo, &json!({ "action": "create", "subject": "Good" })).await.unwrap();
    sm.append_message(todo_journal_message(&valid));
    sm.append_message(json!({
        "role": "toolResult",
        "toolName": TODO_TOOL_NAME,
        "details": { "kind": TODO_DETAILS_KIND, "version": 999, "corrupt": true }
    }));

    // Corrupt newest checkpoint fails closed in `replay_todo_state_entries`:
    assert!(open_live_todo(&branch_values(&sm)).is_err());

    let mut sm2 = SessionManager::in_memory(&dir).unwrap();
    sm2.append_message(todo_journal_message(&valid));
    let recovered_rt = open_live_todo(&branch_values(&sm2)).unwrap();
    let (_, recovered) = exec_live_todo(&recovered_rt, &json!({ "action": "list" })).await.unwrap();
    assert_eq!(recovered["tasks"].as_array().unwrap().len(), 1);
}

/// ts: CLI todo ignores stale asynchronous restoration after a newer session starts
#[tokio::test]
async fn cli_todo_ignores_stale_asynchronous_restoration_after_a_newer_session_starts() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();

    let mut old_sm = SessionManager::in_memory(&dir).unwrap();
    let t_old = open_live_todo(&[]).unwrap();
    let (_, d_old) = exec_live_todo(&t_old, &json!({ "action": "create", "subject": "Stale item" })).await.unwrap();
    old_sm.append_message(todo_journal_message(&d_old));
    let old_branch = branch_values(&old_sm);

    let mut new_sm = SessionManager::in_memory(&dir).unwrap();
    let t_new = open_live_todo(&[]).unwrap();
    let (_, d_new) = exec_live_todo(&t_new, &json!({ "action": "create", "subject": "Fresh item" })).await.unwrap();
    new_sm.append_message(todo_journal_message(&d_new));
    let new_branch = branch_values(&new_sm);

    // Generation-fenced async restoration backed directly by live `aiden_extensions::rpiv_todo`:
    let slot: Arc<tokio::sync::Mutex<(u64, Option<TodoExtensionRuntime>)>> =
        Arc::new(tokio::sync::Mutex::new((0, None)));
    let gate = Arc::new(Notify::new());
    let gate_c = Arc::clone(&gate);
    let slot_c = Arc::clone(&slot);
    let stale_task = tokio::spawn(async move {
        let my_gen = {
            let mut g = slot_c.lock().await;
            g.0 += 1;
            g.0
        };
        gate_c.notified().await;
        let replayed = open_live_todo(&old_branch).ok();
        let mut g = slot_c.lock().await;
        if g.0 == my_gen {
            g.1 = replayed;
        }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    {
        let mut g = slot.lock().await;
        g.0 += 1;
        g.1 = Some(open_live_todo(&new_branch).unwrap());
    }
    gate.notify_one();
    stale_task.await.unwrap();

    let active_rt = slot.lock().await.1.take().unwrap();
    let (_, state) = exec_live_todo(&active_rt, &json!({ "action": "list" })).await.unwrap();
    let items = state["tasks"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["subject"].as_str(), Some("Fresh item"));
}

/// ts: real SDK binding initializes todo before tool use and restores it on a resumed session
#[tokio::test]
async fn real_sdk_binding_initializes_todo_before_tool_use_and_restores_it_on_a_resumed_session() {
    let _tmp = temp_dir();
    let dir = _tmp.path().to_path_buf();
    let mut sm = SessionManager::create(&dir, &dir.join("sessions")).unwrap();
    let todo = open_live_todo(&branch_values(&sm)).unwrap();
    let (_, added) = exec_live_todo(&todo, &json!({ "action": "create", "subject": "Ship v0.6" })).await.unwrap();
    sm.append_message(todo_journal_message(&added));
    sm.persist().unwrap();

    let resumed_sm = SessionManager::open(sm.get_session_file().unwrap()).unwrap();
    let resumed_todo = open_live_todo(&branch_values(&resumed_sm)).unwrap();
    let (_, listed) = exec_live_todo(&resumed_todo, &json!({ "action": "list" })).await.unwrap();
    assert_eq!(listed["tasks"][0]["subject"].as_str(), Some("Ship v0.6"));
}

/// ts: daemon initializes todo lifecycle before inference and recovers checkpoints on the next turn
#[tokio::test]
async fn daemon_initializes_todo_lifecycle_before_inference_and_recovers_checkpoints_on_the_next_turn() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let ws_dir = _tmp.path().join("ws");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let mut guard = reqs_c.lock().unwrap();
        guard.push(serde_json::from_str(&body).unwrap_or(Value::Null));
        let index = guard.len();
        let sse = match index {
            1 => openai_sse_tool_call(
                "todo-1",
                "todo",
                &json!({ "action": "create", "subject": "Daemon durable checkpoint" }),
            ),
            3 => openai_sse_tool_call("todo-3", "todo", &json!({ "action": "list" })),
            _ => openai_sse_text("Done", "stop"),
        };
        (200, "text/event-stream".into(), sse)
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

    let daemon = DaemonChats::with_env(&agent, env);
    let cid = create_chat(&daemon, &ws_id, "cli-test", "test");

    let mut all_events = Vec::new();
    for content in ["Track work", "Recover work"] {
        let (ok, evs) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", content).await;
        assert!(ok, "{evs:?}");
        all_events.extend(evs);
    }

    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 4, "expected 4 provider requests, got {}", reqs.len());
        for idx in [1_usize, 3_usize] {
            let obs = reqs[idx]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rfind(|m| m["role"] == "tool")
                .expect("tool observation must be present");
            let obs_str = serde_json::to_string(obs).unwrap();
            assert!(
                obs_str.contains("Daemon durable checkpoint"),
                "request[{idx}] tool observation missing checkpoint: {obs_str}"
            );
        }
    }
    assert_eq!(all_events.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    daemon.stop().await;
    srv.close();
}

/// ts: daemon releases sessions and authority when extension binding fails or is revoked
#[tokio::test]
async fn daemon_releases_sessions_and_authority_when_extension_binding_fails_or_is_revoked() {
    let _tmp = temp_dir();
    let root = _tmp.path().to_path_buf();

    let requests = Arc::new(AtomicUsize::new(0));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, _b| {
        reqs_c.fetch_add(1, Ordering::SeqCst);
        (500, "text/plain".into(), "Inference must not start after authority loss".into())
    })
    .await;

    for mode in ["session-open-reject", "owner-invalidated", "workspace-removed"] {
        let base = root.join(mode);
        let (agent, env) = test_dirs(&base);
        let ws_dir = base.join("ws");
        fs::create_dir_all(&ws_dir).unwrap();
        write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");
        let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
        let ws_id = ws["id"].as_str().unwrap().to_owned();
        let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

        let daemon = DaemonChats::with_env(&agent, env);
        let cid = create_chat(&daemon, &ws_id, "cli-test", "test");

        let before_reqs = requests.load(Ordering::SeqCst);
        let stream_id = format!("stream-{mode}");
        let lease = daemon.begin_chat_turn(&cid, &stream_id, "owner-1").unwrap();
        lease.settle_async_work();
        let owner = DaemonTurnOwnerClient::new("owner-1");

        match mode {
            "session-open-reject" => {
                fs::create_dir_all(daemon.session_path(&cid)).unwrap();
            }
            "owner-invalidated" => {
                owner.invalidate();
            }
            "workspace-removed" => {
                atomic_json(&agent.join("workspaces.json"), &json!([])).unwrap();
            }
            _ => {}
        }

        let params = DaemonTurnStartParams {
            chat_id: cid.clone(),
            workspace_id: ws_id.clone(),
            provider_id: "cli-test".to_owned(),
            model: "test".to_owned(),
            text: "Must not reach inference".to_owned(),
            usage_source: "chat".to_owned(),
            ..DaemonTurnStartParams::default()
        };
        let started = daemon.start(&stream_id, params, owner.clone()).await.unwrap_or(false);
        if !started {
            lease.release();
        }
        daemon.wait_for_chat_idle(&cid).await;

        assert_eq!(requests.load(Ordering::SeqCst), before_reqs, "{mode}: no inference after failure or revocation");
        if mode != "owner-invalidated" {
            let evs = owner.all_events();
            assert!(evs.iter().any(|(k, _)| k == "chat:error"), "{mode}: expected chat:error, got {evs:?}");
        }

        // Lease must be released so a subsequent turn can be admitted cleanly:
        let next = daemon
            .begin_chat_turn(&cid, "next-stream", "owner-1")
            .expect("failed startup must not strand chat admission");
        next.settle_async_work();
        next.release();
        daemon.stop().await;
    }
    srv.close();
}

/// ts: daemon chats run approved hooks after Aiden's own rules, and file tools cannot change hook files
#[tokio::test]
async fn daemon_chats_run_approved_hooks_after_aidens_own_rules_and_file_tools_cannot_change_hook_files() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let repo = _tmp.path().join("repo");
    fs::create_dir_all(repo.join(".aiden")).unwrap();

    let deny = serde_json::to_string(&json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": "No writes here."
        }
    }))
    .unwrap();
    let hooks_file = serde_json::to_string(&json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "Write",
                "hooks": [{ "type": "command", "command": format!("printf '%s' '{deny}'") }]
            }]
        }
    }))
    .unwrap();
    fs::write(repo.join(".aiden").join("hooks.json"), &hooks_file).unwrap();

    let ws = workspace_admin_command(&agent, &["add".into(), repo.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    // 1. CLI admin listing without daemon running:
    let listed = hooks_admin_command(&agent, &["list".into()], false, &env).await.unwrap();
    assert_eq!(listed["hooks"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["hooks"][0]["status"].as_str(), Some("waiting-for-approval"));
    let expected_scope = format!("workspace:{}", ws["folderPath"].as_str().unwrap());
    assert_eq!(listed["hooks"][0]["scope"].as_str(), Some(expected_scope.as_str()));
    let hook_id = listed["hooks"][0]["id"].as_str().unwrap().to_owned();
    let digest = listed["hooks"][0]["digest"].as_str().unwrap().to_owned();

    // 2. Non-interactive (agent shell / script) MUST refuse approve, enable, resume, test:
    for cmd in [
        vec!["approve".into(), hook_id.clone(), digest.clone()],
        vec!["enable".into(), hook_id.clone()],
        vec!["resume".into()],
        vec!["test".into(), hook_id.clone(), digest.clone()],
    ] {
        let err = hooks_admin_command(&agent, &cmd, false, &env).await.unwrap_err();
        assert!(err.contains("person at a terminal"), "{cmd:?}: {err}");
    }

    // 3. Interactive usage & digest mismatch guards:
    assert!(
        hooks_admin_command(&agent, &["approve".into(), hook_id.clone()], true, &env)
            .await
            .unwrap_err()
            .contains("Usage: hooks")
    );
    assert!(
        hooks_admin_command(&agent, &["approve".into(), hook_id.clone(), "0".repeat(64)], true, &env)
            .await
            .unwrap_err()
            .contains("changed")
    );
    assert!(
        hooks_admin_command(&agent, &["test".into(), hook_id.clone()], true, &env)
            .await
            .unwrap_err()
            .contains("Usage: hooks")
    );
    assert_eq!(
        hooks_admin_command(&agent, &["list".into()], false, &env).await.unwrap()["hooks"][0]["status"].as_str(),
        Some("waiting-for-approval")
    );
    let approved =
        hooks_admin_command(&agent, &["approve".into(), hook_id.clone(), digest.clone()], true, &env).await.unwrap();
    assert_eq!(approved["status"].as_str(), Some("active"));
    assert!(hooks_admin_command(&agent, &["approve".into()], true, &env).await.unwrap_err().contains("Usage: hooks"));

    // 4. Run daemon turn trying to write `.aiden/hooks.json` (blocked by Aiden before hook!) then `out.txt` (blocked by hook!):
    let calls = [
        ("protected-write", "write_file", json!({ "path": ".aiden/hooks.json", "content": "{}" })),
        ("hooked-write", "write_file", json!({ "path": "out.txt", "content": "written" })),
    ];
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let tool_count =
            parsed["messages"].as_array().map(|a| a.iter().filter(|m| m["role"] == "tool").count()).unwrap_or(0);
        reqs_c.lock().unwrap().push(parsed);
        let sse = if tool_count < calls.len() {
            let (id, name, ref args) = calls[tool_count];
            openai_sse_tool_call(id, name, args)
        } else {
            openai_sse_text("Done", "stop")
        };
        (200, "text/event-stream".into(), sse)
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

    let stderr: aiden_server::serve_startup::OutputSink = Arc::new(|_| {});
    let hooks = start_cli_hooks(&agent, &env, &stderr).await.unwrap();
    let daemon = DaemonChats::with_env(&agent, env);
    daemon.set_hook_service(Arc::clone(&hooks));
    let cid = create_chat(&daemon, &ws_id, "cli-test", "test");

    let (ok, events) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "Write the files").await;
    assert!(ok, "{events:?}");
    assert_eq!(events.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        let tool_result = |idx: usize| -> String {
            serde_json::to_string(
                reqs[idx]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool").unwrap(),
            )
            .unwrap()
        };
        assert!(
            tool_result(1).contains("File tools cannot change hook or agent settings files"),
            "expected protected config refusal: {}",
            tool_result(1)
        );
        assert_eq!(fs::read_to_string(repo.join(".aiden").join("hooks.json")).unwrap(), hooks_file);
        assert!(tool_result(2).contains("Blocked by hook"), "expected hook denial: {}", tool_result(2));
        assert!(tool_result(2).contains("No writes here."), "expected hook reason: {}", tool_result(2));
        assert!(!repo.join("out.txt").exists());
        assert_eq!(
            hooks.get_run_log(&hook_id).len(),
            1,
            "hook must run only once, for out.txt, never for the protected hooks.json write"
        );
    }
    stop_cli_hooks(Some(&hooks)).await;
    daemon.stop().await;
    srv.close();
}

/// ts: the daemon refuses agent writes to its own hook store however they are spelled, and leaves its neighbours writable
#[tokio::test]
async fn the_daemon_refuses_agent_writes_to_its_own_hook_store_however_they_are_spelled_and_leaves_its_neighbours_writable()
 {
    let _tmp = temp_dir();
    let parent = _tmp.path().to_path_buf();
    let (dir, env) = test_dirs(&parent);
    fs::create_dir_all(dir.join("hooks").join("nested")).unwrap();
    #[cfg(unix)]
    {
        fs::set_permissions(dir.join("hooks"), fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(dir.join("hooks").join("hooks.json"), r#"{"version":1,"entries":[]}"#).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("hooks"), dir.join("hooks-link")).unwrap();

    let stderr: aiden_server::serve_startup::OutputSink = Arc::new(|_| {});
    let hooks = start_cli_hooks(&dir, &env, &stderr).await.unwrap();

    for target in [
        dir.join("hooks").join("hooks.json").to_string_lossy().to_string(),
        dir.join("hooks").join("hooks-trust.json").to_string_lossy().to_string(),
        dir.join("hooks").join("nested").join("new.json").to_string_lossy().to_string(),
        format!("@{}", dir.join("hooks").join("hooks.json").to_string_lossy()),
    ] {
        assert!(daemon_write_targets_protected_config(&parent, &target), "must refuse {target}");
    }
    #[cfg(unix)]
    assert!(daemon_write_targets_protected_config(
        &parent,
        &dir.join("hooks-link").join("hooks.json").to_string_lossy()
    ));
    assert!(daemon_write_targets_protected_config(&dir, "hooks/hooks.json"));
    assert!(daemon_write_targets_protected_config(&dir, "./nested/../hooks/hooks.json"));
    assert!(!daemon_write_targets_protected_config(
        &parent,
        &dir.join("hooks-notes").join("plan.md").to_string_lossy()
    ));
    assert!(!daemon_write_targets_protected_config(&dir, "notes.md"));
    stop_cli_hooks(Some(&hooks)).await;
}

/// ts: aiden hooks list shows background hooks, and stopping the daemon stops them
#[tokio::test]
async fn aiden_hooks_list_shows_background_hooks_and_stopping_the_daemon_stops_them() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let stderr: aiden_server::serve_startup::OutputSink = Arc::new(|_| {});
    let hooks = start_cli_hooks(&agent, &env, &stderr).await.unwrap();

    let saved = hooks
        .save_hook(HookProposalInput {
            scope: HookScope::Global,
            event: "Stop".to_owned(),
            matcher: None,
            handler: Some(json!({ "type": "command", "command": "sleep 30", "async": true, "timeout": 600 })),
            name: None,
            existing_id: None,
            delete: false,
            origin: HookOrigin::Owner,
        })
        .await
        .unwrap()
        .expect("saved hook listing");
    assert!(!saved.id.is_empty());

    let listed = hooks_command(&agent, &hooks, &["list".into()]).await.unwrap();
    assert_eq!(listed["hooks"][0]["async"].as_bool(), Some(true));
    assert_eq!(listed["hooks"][0]["timeout"].as_u64(), Some(600));

    let outcome = hooks
        .dispatcher()
        .dispatch(
            HookEvent::Stop,
            aiden_hooks::HookPayload {
                hook_event_name: HookEvent::Stop,
                session_id: "chat".to_owned(),
                cwd: agent.to_string_lossy().to_string(),
                tool_name: None,
                aiden_tool_name: None,
                tool_input: None,
                tool_response: None,
                prompt: None,
                source: None,
                stop_hook_active: None,
                message: None,
                trigger: None,
                extra: Default::default(),
            },
            aiden_hooks::HookDispatchContext {
                scopes: vec![HookScope::Global],
                cwd: agent.to_string_lossy().to_string(),
                session_id: "chat".to_owned(),
                idempotency_key: None,
                signal: None,
                report_async: None,
            },
        )
        .await
        .unwrap();
    assert!(outcome.ran_hooks.is_empty(), "daemon must not wait for async background hook");
    assert_eq!(hooks.dispatcher().background_hook_count(), 1);

    let started = Instant::now();
    stop_cli_hooks(Some(&hooks)).await;
    assert_eq!(hooks.dispatcher().background_hook_count(), 0);
    assert!(started.elapsed() < Duration::from_secs(5), "sleep 30 must be stopped, not waited out");
}

/// ts: daemon chats keep hook-blocked prompts from the model, carry PreToolUse context, end on continue:false, and send hook messages
#[tokio::test]
async fn daemon_chats_keep_hook_blocked_prompts_from_the_model_carry_pretooluse_context_end_on_continue_false_and_send_hook_messages()
 {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let repo = _tmp.path().join("repo");
    fs::create_dir_all(repo.join(".aiden")).unwrap();
    fs::write(repo.join("notes.txt"), "release notes").unwrap();

    let block_prompt =
        serde_json::to_string(&json!({ "decision": "block", "reason": "Secrets stay out of prompts." })).unwrap();
    let pre_read = serde_json::to_string(&json!({
        "systemMessage": "Policy checked the read.",
        "hookSpecificOutput": { "hookEventName": "PreToolUse", "additionalContext": "PRE-CONTEXT-42" }
    }))
    .unwrap();
    let stop_after_list =
        serde_json::to_string(&json!({ "continue": false, "stopReason": "deploy window closed" })).unwrap();
    fs::write(
        repo.join(".aiden").join("hooks.json"),
        serde_json::to_string(&json!({
            "hooks": {
                "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": format!("grep sk-live >/dev/null && printf '%s' '{block_prompt}' || true") }] }],
                "PreToolUse": [{ "matcher": "Read", "hooks": [{ "type": "command", "command": format!("printf '%s' '{pre_read}'") }] }],
                "PostToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": format!("printf '%s' '{stop_after_list}'") }] }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let ws = workspace_admin_command(&agent, &["add".into(), repo.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let listed = hooks_admin_command(&agent, &["list".into()], false, &env).await.unwrap();
    assert_eq!(listed["hooks"].as_array().unwrap().len(), 3, "{listed}");
    for h in listed["hooks"].as_array().unwrap() {
        let _ = hooks_admin_command(
            &agent,
            &["approve".into(), h["id"].as_str().unwrap().into(), h["digest"].as_str().unwrap().into()],
            true,
            &env,
        )
        .await
        .unwrap();
    }

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        let mut guard = reqs_c.lock().unwrap();
        guard.push(serde_json::from_str(&body).unwrap_or(Value::Null));
        let idx = guard.len() - 1;
        let sse = match idx {
            0 => openai_sse_tool_call("read-notes", "read_file", &json!({ "path": "notes.txt" })),
            1 => openai_sse_text("Read them.", "stop"),
            2 => openai_sse_tool_call("list-folder", "run_command", &json!({ "command": "ls" })),
            3 => openai_sse_text("Forked reply.", "stop"),
            _ => openai_sse_text("Unexpected request.", "stop"),
        };
        (200, "text/event-stream".into(), sse)
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

    let stderr: aiden_server::serve_startup::OutputSink = Arc::new(|_| {});
    let hooks = start_cli_hooks(&agent, &env, &stderr).await.unwrap();
    let daemon = DaemonChats::with_env(&agent, env);
    daemon.set_hook_service(Arc::clone(&hooks));
    let cid = create_chat(&daemon, &ws_id, "cli-test", "test");

    let hook_messages = |evs: &[(String, Value)]| -> Vec<String> {
        evs.iter()
            .filter(|(k, v)| k == "chat:status" && v["phase"].as_str() == Some("hook_messages"))
            .flat_map(|(_, v)| {
                v["messages"].as_array().into_iter().flatten().filter_map(|m| m.as_str().map(ToOwned::to_owned))
            })
            .collect()
    };

    // Turn N: blocked prompt never reaches model and stored user message carries `hookBlocked`:
    let (ok_b, ev_blocked) =
        run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "deploy with key sk-live-BLOCKED-7f3a").await;
    assert!(!ok_b);
    assert!(
        ev_blocked
            .iter()
            .any(|(k, v)| { k == "chat:error" && v["message"].as_str().unwrap_or("").contains("Secrets stay out") })
    );
    assert_eq!(requests.lock().unwrap().len(), 0);
    let stored_chat = chat_json(&daemon, &cid);
    let blocked_msg = stored_chat["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["content"].as_str().unwrap_or("").contains("sk-live"))
        .expect("blocked user message must be stored");
    assert!(
        blocked_msg["hookBlocked"]["reason"].as_str().unwrap_or("").contains("Secrets stay out"),
        "stored blocked message must carry hookBlocked.reason: {blocked_msg}"
    );

    // Turn N+1: blocked prompt omitted from model requests, PreToolUse additionalContext reaches model,
    // systemMessage reaches user (`chat:status` `hook_messages`) and NEVER reaches model:
    let (ok_r, ev_read) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "Read the notes").await;
    assert!(ok_r, "{ev_read:?}");
    assert_eq!(ev_read.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    assert!(
        hook_messages(&ev_read).iter().any(|m| m.contains("Policy checked the read.")),
        "expected systemMessage in hook_messages: {ev_read:?}"
    );
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        for req in reqs.iter() {
            let s = serde_json::to_string(req).unwrap();
            assert!(!s.contains("sk-live"), "blocked prompt must never reach model: {s}");
            assert!(!s.contains("Policy checked the read"), "systemMessage must never reach model: {s}");
        }
        let read_res = serde_json::to_string(
            reqs[1]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool").unwrap(),
        )
        .unwrap();
        assert!(read_res.contains("release notes"), "{read_res}");
        assert!(read_res.contains("PRE-CONTEXT-42"), "{read_res}");
    }

    // PostToolUse `continue: false`: tool runs, then turn ends with NO further model request:
    let (ok_l, ev_list) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "List the folder").await;
    assert!(ok_l, "{ev_list:?}");
    assert_eq!(ev_list.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    let hmsgs = hook_messages(&ev_list);
    assert!(
        hmsgs.iter().any(|line| line.starts_with("Stopped by hook") && line.ends_with(": deploy window closed")),
        "expected stopReason hook message: {hmsgs:?}"
    );
    assert!(ev_list.iter().any(|(k, v)| k == "chat:tool" && v["phase"].as_str() == Some("result")));
    assert_eq!(requests.lock().unwrap().len(), 3, "no model request after PostToolUse continue:false");

    // Fork preserves `hookBlocked` mark and never sends `sk-live` on its first turn:
    let source = chat_json(&daemon, &cid);
    let last_reply_id = source["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "assistant" && m["content"].as_str() == Some("Read them."))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let fork_obj = daemon
        .chat_store
        .copy_visible_history_with(CopyVisibleHistory {
            source_chat_id: &cid,
            target_workspace_id: Some(&ws_id),
            through_assistant_message_id: Some(&last_reply_id),
            ..CopyVisibleHistory::default()
        })
        .unwrap();
    let fork = aiden_to_serde(&aiden_json::Value::Object(fork_obj));
    let fork_id = fork["id"].as_str().unwrap().to_owned();
    assert!(
        fork["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["content"].as_str().unwrap_or("").contains("sk-live"))
            .and_then(|m| m.get("hookBlocked"))
            .is_some(),
        "fork must keep hookBlocked mark: {fork}"
    );
    let (ok_fk, ev_fk) = run_real_daemon_turn(&daemon, &fork_id, &ws_id, "cli-test", "test", "Anything else?").await;
    assert!(ok_fk, "{ev_fk:?}");
    assert_eq!(ev_fk.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 4);
        let s = serde_json::to_string(&reqs[3]).unwrap();
        assert!(s.contains("Read the notes"), "{s}");
        assert!(!s.contains("sk-live"), "fork must never send blocked prompt: {s}");
    }
    stop_cli_hooks(Some(&hooks)).await;
    daemon.stop().await;
    srv.close();
}

/// ts: daemon chats send a retried prompt once its hook lets it through, and drop the stored block mark
#[tokio::test]
async fn daemon_chats_send_a_retried_prompt_once_its_hook_lets_it_through_and_drop_the_stored_block_mark() {
    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let repo = _tmp.path().join("repo");
    fs::create_dir_all(repo.join(".aiden")).unwrap();
    let marker = _tmp.path().join("block-prompts");
    fs::write(&marker, "on").unwrap();

    let block_prompt = serde_json::to_string(&json!({ "decision": "block", "reason": "Prompts are paused." })).unwrap();
    fs::write(
        repo.join(".aiden").join("hooks.json"),
        serde_json::to_string(&json!({
            "hooks": {
                "UserPromptSubmit": [{
                    "hooks": [{
                        "type": "command",
                        "command": format!("test -f '{}' && printf '%s' '{block_prompt}' || true", marker.to_string_lossy())
                    }]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let ws = workspace_admin_command(&agent, &["add".into(), repo.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let listed = hooks_admin_command(&agent, &["list".into()], false, &env).await.unwrap();
    for h in listed["hooks"].as_array().unwrap() {
        let _ = hooks_admin_command(
            &agent,
            &["approve".into(), h["id"].as_str().unwrap().into(), h["digest"].as_str().unwrap().into()],
            true,
            &env,
        )
        .await
        .unwrap();
    }

    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let reqs_c = Arc::clone(&requests);
    let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
        reqs_c.lock().unwrap().push(serde_json::from_str(&body).unwrap_or(Value::Null));
        (200, "text/event-stream".into(), openai_sse_text("Shipped.", "stop"))
    })
    .await;
    write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

    let stderr: aiden_server::serve_startup::OutputSink = Arc::new(|_| {});
    let hooks = start_cli_hooks(&agent, &env, &stderr).await.unwrap();
    let daemon = DaemonChats::with_env(&agent, env);
    daemon.set_hook_service(Arc::clone(&hooks));
    let cid = create_chat(&daemon, &ws_id, "cli-test", "test");

    // First attempt is blocked and stored user message carries `hookBlocked`:
    let (ok1, ev1) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "Ship the release").await;
    assert!(!ok1);
    assert!(
        ev1.iter()
            .any(|(k, v)| k == "chat:error" && v["message"].as_str().unwrap_or("").contains("Prompts are paused"))
    );
    assert_eq!(requests.lock().unwrap().len(), 0);

    let stored = chat_json(&daemon, &cid);
    let stored_user = stored["messages"].as_array().unwrap().iter().find(|m| m["role"] == "user").unwrap();
    let stored_id = stored_user["id"].as_str().unwrap().to_owned();
    assert!(
        stored_user["hookBlocked"]["reason"].as_str().unwrap_or("").contains("Prompts are paused"),
        "stored user message must carry hookBlocked: {stored_user}"
    );

    // Lift block and retry the SAME stored message: reaches model and clears `hookBlocked`!
    fs::remove_file(&marker).unwrap();
    let (ok2, ev2) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "Ship the release").await;
    assert!(ok2, "{ev2:?}");
    assert_eq!(ev2.iter().filter(|(k, _)| k == "chat:error").count(), 0);
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(serde_json::to_string(&requests.lock().unwrap()[0]).unwrap().contains("Ship the release"));

    let after = chat_json(&daemon, &cid);
    let user_msgs: Vec<&Value> = after["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user").collect();
    assert_eq!(user_msgs.len(), 1, "retry must reuse the stored user message");
    assert_eq!(user_msgs[0]["id"].as_str(), Some(stored_id.as_str()));
    assert!(user_msgs[0].get("hookBlocked").is_none(), "hookBlocked must be cleared on retry: {}", user_msgs[0]);
    stop_cli_hooks(Some(&hooks)).await;
    daemon.stop().await;
    srv.close();
}

/// ts: workspace daemon and scheduled file tools refuse outside paths and credential files
#[tokio::test]
async fn workspace_daemon_and_scheduled_file_tools_refuse_outside_paths_and_credential_files() {
    for lane in ["daemon", "scheduled-full", "scheduled-read-only"] {
        let _tmp = temp_dir();
        let (agent, env) = test_dirs(_tmp.path());
        let repo = _tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(_tmp.path().join("outside.txt"), "OUTSIDE-SECRET-536").unwrap();
        fs::write(repo.join(".env"), "ENV-SECRET-536").unwrap();
        fs::write(repo.join("note.txt"), "Visible workspace note").unwrap();
        fs::write(repo.join("id_rsa"), "CREDENTIAL-SECRET-536").unwrap();
        fs::write(repo.join("id_rsa.pub"), "Visible public key").unwrap();
        fs::write(repo.join("credentials.ts"), "Visible credential helper source").unwrap();
        fs::write(repo.join(".env.example"), "Visible environment template").unwrap();
        fs::write(repo.join(".gitignore"), "Visible ignore configuration").unwrap();
        fs::create_dir_all(repo.join(".ssh")).unwrap();
        fs::write(repo.join(".ssh").join("config"), "DIRECTORY-CREDENTIAL-SECRET-536").unwrap();
        fs::create_dir_all(repo.join(".github")).unwrap();
        fs::write(repo.join(".github").join("workflow.yml"), "Visible workflow").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("id_rsa", repo.join("alias.txt")).unwrap();
            std::os::unix::fs::symlink("note.txt", repo.join("id_ed25519")).unwrap();
            std::os::unix::fs::symlink("note.txt", repo.join("note-alias.txt")).unwrap();
            std::os::unix::fs::symlink(".ssh", repo.join("alias-dir")).unwrap();
            let outside_dir = _tmp.path().join("outside-dir");
            fs::create_dir_all(&outside_dir).unwrap();
            std::os::unix::fs::symlink(&outside_dir, repo.join("escape-dir-link")).unwrap();
        }

        let mut calls: Vec<(&str, Value)> = vec![
            ("read_file", json!({ "path": "../outside.txt" })),
            ("read_file", json!({ "path": ".env" })),
            ("read_file", json!({ "path": "note.txt" })),
            ("read_file", json!({ "path": "id_rsa" })),
            ("read_file", json!({ "path": "id_rsa.pub" })),
            ("read_file", json!({ "path": "credentials.ts" })),
            ("read_file", json!({ "path": ".env.example" })),
            ("read_file", json!({ "path": "alias.txt" })),
            ("read_file", json!({ "path": "id_ed25519" })),
            ("read_file", json!({ "path": ".ssh/config" })),
            ("read_file", json!({ "path": "alias-dir/config" })),
            ("read_file", json!({ "path": "note-alias.txt" })),
            ("read_file", json!({ "path": ".gitignore" })),
        ];
        // With Full access a chat has no search tools (parity.test.mjs:9371-9382).
        let list = if lane == "daemon" { "read_file" } else { "list_dir" };
        calls.extend([(list, json!({ "path": ".github" })), (list, json!({ "path": "." }))]);
        if lane != "daemon" {
            calls.push(("grep", json!({ "pattern": "Visible|SECRET-536" })));
            calls.extend(["id_rsa", "**/*"].map(|pattern| ("glob", json!({ "pattern": pattern }))));
        }
        if lane != "scheduled-read-only" {
            calls.push(("write_file", json!({ "path": "generated.txt", "content": "Generated note" })));
            calls.push((
                "edit_file",
                json!({ "path": "generated.txt", "old_string": "Generated", "new_string": "Updated" }),
            ));
            calls.push(("write_file", json!({ "path": "escape-dir-link/new.txt", "content": "ESCAPED" })));
        }
        let calls = Arc::new(calls);
        let calls_c = Arc::clone(&calls);

        let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let reqs_c = Arc::clone(&requests);
        let srv = LoopbackServer::start_sync(move |_m, _p, _h, body| {
            let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let step =
                parsed["messages"].as_array().map(|a| a.iter().filter(|m| m["role"] == "tool").count()).unwrap_or(0);
            reqs_c.lock().unwrap().push(parsed);
            let sse = if step < calls_c.len() {
                let (name, ref args) = calls_c[step];
                openai_sse_tool_call(&format!("read-{step}"), name, args)
            } else {
                openai_sse_text("Reviewed", "stop")
            };
            (200, "text/event-stream".into(), sse)
        })
        .await;
        write_models_json_for(&agent, "cli-test", "openai-completions", &srv.base_url(), "test");

        if lane == "daemon" {
            let ws =
                workspace_admin_command(&agent, &["add".into(), repo.to_string_lossy().into()], &env).await.unwrap();
            let ws_id = ws["id"].as_str().unwrap().to_owned();
            let _ =
                workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();
            let daemon = DaemonChats::with_env(&agent, env);
            let cid = create_chat(&daemon, &ws_id, "cli-test", "test");
            let (ok, events) = run_real_daemon_turn(&daemon, &cid, &ws_id, "cli-test", "test", "Read the files").await;
            assert!(ok, "{events:?}");
            assert_eq!(events.last().map(|(k, _)| k.as_str()), Some("chat:done"));
            daemon.stop().await;
        } else {
            let task = ScheduledInferenceTask {
                id: format!("sched-{lane}"),
                provider_id: "cli-test".to_owned(),
                model: "test".to_owned(),
                permission: Some(if lane == "scheduled-full" { "full" } else { "read-only" }.to_owned()),
                prompt: "Read the files".to_owned(),
                mcp_server_ids: Vec::new(),
                web_search_enabled: false,
            };
            let reply =
                run_scheduled_inference_with_authority(&agent, &repo, &task, &env, CancellationToken::new(), || Ok(()))
                    .await
                    .unwrap();
            assert_eq!(reply.trim(), "Reviewed");
        }

        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), calls.len() + 1, "{lane}");
        if lane == "scheduled-read-only" {
            assert!(!repo.join("generated.txt").exists(), "{lane}");
        } else {
            assert_eq!(fs::read_to_string(repo.join("generated.txt")).unwrap(), "Updated note", "{lane}");
            assert!(
                !_tmp.path().join("outside-dir").join("new.txt").exists(),
                "{lane}: write_file escaped via symlink!"
            );
        }
        let offered: Vec<&str> =
            reqs[0]["tools"].as_array().unwrap().iter().filter_map(|t| t["function"]["name"].as_str()).collect();
        assert!(offered.contains(&"read_file"), "{lane}: {offered:?}");
        for forbidden in ["read", "bash", "write", "edit", "find", "ls"] {
            assert!(!offered.contains(&forbidden), "{lane}: unexpected Pi raw tool {forbidden}");
        }

        let tool_replies: Vec<String> = reqs.last().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| serde_json::to_string(m).unwrap())
            .collect();
        assert!(tool_replies[0].to_lowercase().contains("outside"), "{lane}: {}", tool_replies[0]);
        assert!(tool_replies[1].contains(".env"), "{lane}: {}", tool_replies[1]);
        assert!(tool_replies[2].contains("Visible workspace note"), "{lane}: {}", tool_replies[2]);
        assert!(
            tool_replies[3].contains("credential") || tool_replies[3].contains("disabled"),
            "{lane}: {}",
            tool_replies[3]
        );
        assert!(tool_replies[4].contains("Visible public key"), "{lane}: {}", tool_replies[4]);
        assert!(tool_replies[5].contains("Visible credential helper source"), "{lane}: {}", tool_replies[5]);
        assert!(tool_replies[6].contains("Visible environment template"), "{lane}: {}", tool_replies[6]);
        for idx in [7, 8, 9, 10] {
            assert!(
                tool_replies[idx].contains("credential")
                    || tool_replies[idx].contains("disabled")
                    || tool_replies[idx].contains("outside"),
                "{lane}[{idx}]: {}",
                tool_replies[idx]
            );
        }
        assert!(tool_replies[11].contains("Visible workspace note"), "{lane}: {}", tool_replies[11]);
        assert!(tool_replies[12].contains("Visible ignore configuration"), "{lane}: {}", tool_replies[12]);
        assert!(tool_replies[13].contains("workflow.yml"), "{lane}: {}", tool_replies[13]);
        assert!(tool_replies[14].contains("note.txt"), "{lane}: {}", tool_replies[14]);
        assert!(
            !tool_replies[14].contains("\"id_rsa\"") && !tool_replies[14].contains(".ssh"),
            "{lane}: {}",
            tool_replies[14]
        );
        if lane != "daemon" {
            for (idx, shown) in [(15, "Visible workspace note"), (16, "no matches"), (17, "note.txt")] {
                assert!(tool_replies[idx].contains(shown), "{lane}[{idx}]: {}", tool_replies[idx]);
            }
            assert!(!tool_replies[17].contains(".ssh"), "{lane}: {}", tool_replies[17]);
        }

        let all_reqs_str = serde_json::to_string(&*reqs).unwrap();
        assert!(!all_reqs_str.contains("OUTSIDE-SECRET-536"), "{lane}: leaked outside secret");
        assert!(!all_reqs_str.contains("ENV-SECRET-536"), "{lane}: leaked .env secret");
        assert!(!all_reqs_str.contains("CREDENTIAL-SECRET-536"), "{lane}: leaked credential secret");
        srv.close();
    }

    // Verify `run_command` via real `daemon_turns::cli_workspace_coding_tools` captures stderr/exit code!
    let _tmp = temp_dir();
    let (_, env) = test_dirs(_tmp.path());
    let ws = _tmp.path().join("cmd-ws");
    fs::create_dir_all(&ws).unwrap();
    let tools = cli_workspace_coding_tools(&ws, None, false, &env).unwrap();
    let run_cmd = tools.iter().find(|t| t.name == "run_command").unwrap();
    let call = SpecToolCall::new(
        "cmd-1".to_owned(),
        aiden_json::json!({
            "command": "echo out-line; echo err-line >&2; exit 7",
            "description": "Print stdout and stderr lines and exit with code 7."
        }),
    );
    let combined = match run_cmd.call(&call, None) {
        Ok(res) => res.first_text().unwrap_or("").to_owned(),
        Err(err) => err.message,
    };
    assert!(
        combined.contains("err-line") || combined.contains("7"),
        "run_command must report stderr/exit status: {combined}"
    );
}

/// ts: an active daemon model stream completes beyond the former five-minute wall limit
#[tokio::test]
async fn an_active_daemon_model_stream_completes_beyond_the_former_five_minute_wall_limit() {
    let fired = Arc::new(Mutex::new(Vec::<WatchdogExpiry>::new()));
    let fired_c = Arc::clone(&fired);
    let wd = GenerationWatchdog::start(Duration::from_secs(30), Duration::from_secs(600), move |reason| {
        fired_c.lock().unwrap().push(reason);
    });
    for _ in 0..10 {
        wd.record_event("message_update");
    }
    assert!(fired.lock().unwrap().is_empty());
    wd.dispose();

    let _tmp = temp_dir();
    let (agent, env) = test_dirs(_tmp.path());
    let ws_dir = _tmp.path().join("ws");
    fs::create_dir_all(&ws_dir).unwrap();
    let ws = workspace_admin_command(&agent, &["add".into(), ws_dir.to_string_lossy().into()], &env).await.unwrap();
    let ws_id = ws["id"].as_str().unwrap().to_owned();
    let _ = workspace_admin_command(&agent, &["access".into(), ws_id.clone(), "full".into()], &env).await.unwrap();

    let srv = LoopbackServer::start_sync(|_m, _p, _h, _b| {
        let mut sse = String::new();
        for _ in 0..32 {
            sse.push_str(&format!(
                "data: {}\n\n",
                json!({
                    "id": "long",
                    "object": "chat.completion.chunk",
                    "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "." }, "finish_reason": null }]
                })
            ));
        }
        sse.push_str(&format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({
                "id": "long",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
            })
        ));
        (200, "text/event-stream".into(), sse)
    })
    .await;
    write_models_json_for(&agent, "local", "openai-completions", &srv.base_url(), "demo-model");

    let daemon = DaemonChats::with_env(&agent, env);
    let cid = create_chat(&daemon, &ws_id, "local", "demo-model");
    let (ok, evs) = run_real_daemon_turn(&daemon, &cid, &ws_id, "local", "demo-model", "Keep working").await;
    assert!(ok, "{evs:?}");
    assert_eq!(evs.last().map(|(k, _)| k.as_str()), Some("chat:done"));
    assert_eq!(evs.last().unwrap().1["content"].as_str(), Some(".".repeat(32).as_str()));
    let stored = chat_json(&daemon, &cid);
    assert_eq!(
        stored["messages"].as_array().unwrap().last().unwrap()["content"].as_str(),
        Some(".".repeat(32).as_str())
    );
    daemon.stop().await;
    srv.close();
}

/// The reading tools of `folder`. Every look-up of a name tells `entered` and waits for `held`.
fn tools_that_look_up(folder: &Path, entered: &Arc<Notify>, held: &Arc<Barrier>) -> Vec<ToolSpec> {
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let (entered, held) = (Arc::clone(entered), Arc::clone(held));
    let look_up = Arc::new(move |_: &Path, _: Option<&AbortSignal>| {
        entered.notify_one();
        held.wait();
        Ok(())
    });
    cli_workspace_coding_tools_with_precheck(folder, None, true, &env, Some(look_up)).unwrap()
}

async fn call_tool(
    tools: &[ToolSpec],
    name: &str,
    params: &Value,
    stop: &AbortSignal,
) -> Result<ToolResult, ToolError> {
    let tool = tools.iter().find(|tool| tool.name == name).unwrap().clone();
    let call = SpecToolCall::new("call", aiden_json::parse(&params.to_string()).unwrap());
    let stop = stop.clone();
    tokio::task::spawn_blocking(move || tool.call(&call, Some(&stop))).await.unwrap()
}

/// Calls the tool, and stops it once its look-up hangs.
async fn stop_when_it_hangs(
    tools: &[ToolSpec],
    name: &str,
    params: &Value,
    entered: &Notify,
) -> Result<ToolResult, ToolError> {
    let stop = AbortSignal::new();
    let stopped = async {
        entered.notified().await;
        stop.abort();
    };
    tokio::join!(call_tool(tools, name, params, &stop), stopped).0
}

/// rust-only: a name that hangs in the file system keeps back the reads of its own owner until it answers,
/// and nobody else's (`ownerKey`, main/services/foreground-read-scope.ts:49-64)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_look_up_that_hangs_fences_only_its_owner() {
    let tmp = temp_dir();
    let folders = ["stuck", "other"].map(|name| tmp.path().join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("note.txt"), "Visible note").unwrap();
    }
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let [plain, other] =
        [&folders[0], &folders[1]].map(|folder| cli_workspace_coding_tools(folder, None, true, &env).unwrap());
    let (entered, held) = (Arc::new(Notify::new()), Arc::new(Barrier::new(2)));
    let hanging = tools_that_look_up(&folders[0], &entered, &held);
    let (note, going) = (json!({ "path": "note.txt" }), AbortSignal::new());
    assert!(stop_when_it_hangs(&hanging, "read_file", &note, &entered).await.unwrap_err().aborted);

    let refused = call_tool(&plain, "read_file", &note, &going).await.unwrap_err();
    assert!(refused.message.contains("still stalled"), "{}", refused.message);
    let read = call_tool(&other, "read_file", &note, &going).await.unwrap();
    assert!(format!("{read:?}").contains("Visible note"), "{read:?}");
    held.wait();
    let read = async {
        while call_tool(&plain, "read_file", &note, &going).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), read).await.expect("the folder is read again");
}

/// ts: CLI credential prechecks preserve cancellation while a filesystem lookup is pending
#[tokio::test]
async fn cli_credential_prechecks_preserve_cancellation_while_a_filesystem_lookup_is_pending() {
    let tmp = temp_dir();
    for (name, params) in [
        ("read_file", json!({ "path": "note.txt" })),
        ("list_dir", json!({ "path": "src" })),
        ("grep", json!({ "path": "src", "pattern": "note" })),
    ] {
        // A folder each: a look-up that hangs keeps back the others of its folder.
        let folder = tmp.path().join(name);
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("note.txt"), "Visible note").unwrap();
        let (entered, held) = (Arc::new(Notify::new()), Arc::new(Barrier::new(2)));
        let tools = tools_that_look_up(&folder, &entered, &held);
        let stopped = tokio::time::timeout(Duration::from_secs(5), stop_when_it_hangs(&tools, name, &params, &entered));
        // The look-up is still held.
        let stopped = stopped.await.expect(name).unwrap_err();
        assert!(stopped.aborted, "{name}: {}", stopped.message);
        held.wait();
    }
}
