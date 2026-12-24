//! port-of: packages/cli/tests/workspace-folder-missing.test.mjs

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::types::BotCreateInput;
use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::streams::Pull;
use aiden_remote_server::chats::{TurnRefusal, TurnStart};
use aiden_schedule::types::{ScheduledRunResult, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission};
use aiden_server::serve_hosts::{
    CLI_BOT_OWNER_AUDIENCE_ID, SERVER_WORKSPACE_FOLDER_REFUSAL, UNATTENDED_FULL_ACCESS_REQUIRED, cli_workspace_add,
    cli_workspace_set_access, load_cli_workspaces,
};
use aiden_server::serve_startup::CliScheduler;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, enqueue_text, fake_provider, issue_input, start_host, wait_until,
    write_json,
};

fn cap_strings(value: &Value, field: &str) -> Vec<String> {
    value
        .get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// ts: a phone's turn in a chat whose folder is gone is refused with the Remote missing-folder error, and the same key runs once the folder is back
#[tokio::test(flavor = "multi_thread")]
async fn a_phones_turn_in_a_chat_whose_folder_is_gone_is_refused_with_the_remote_missing_folder_error_and_the_same_key_runs_once_the_folder_is_back()
 {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Hello", "Answer");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let mut issue = issue_input("Phone", DeviceType::Iphone, "test");
    issue.accepts_progress_capabilities = true;
    let issued = host.registry().issue_device(issue).await.unwrap();
    let cred = issued.credential;

    let created = client
        .post(
            "/api/aiden/v1/chats",
            &cred,
            "create-missing-folder-01",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    std::fs::remove_dir_all(&fixture.workspace).unwrap();
    let refused = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &cred,
            "turn-missing-folder-0001",
            &json!({ "text": "Hello" }),
        )
        .await;
    assert_eq!(refused.status, 409);
    let refused_json = refused.json();
    let err_obj = refused_json.get("error").unwrap();
    assert_eq!(err_obj.get("code").and_then(Value::as_str), Some("workspace_unavailable"));
    assert_eq!(err_obj.get("message").and_then(Value::as_str), Some(SERVER_WORKSPACE_FOLDER_REFUSAL));
    let folder_str = fixture.workspace.to_string_lossy();
    assert!(!err_obj.get("message").and_then(Value::as_str).unwrap().contains(folder_str.as_ref()));
    assert_eq!(provider.requests().len(), 0, "no provider request was made");
    let chat_after_refusal = client.get(&format!("/api/aiden/v1/chats/{chat_id}"), &cred, &[]).await.json();
    assert_eq!(
        chat_after_refusal.get("messages").and_then(Value::as_array).unwrap().len(),
        0,
        "refused message was not kept"
    );

    std::fs::create_dir_all(&fixture.workspace).unwrap();
    let accepted = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &cred,
            "turn-missing-folder-0001",
            &json!({ "text": "Hello" }),
        )
        .await;
    assert_eq!(accepted.status, 202);

    let messages = wait_until(
        "reply after folder restored",
        || async {
            client
                .get(&format!("/api/aiden/v1/chats/{chat_id}"), &cred, &[])
                .await
                .json()
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        },
        |msgs| msgs.len() >= 2,
    )
    .await;
    assert_eq!(provider.requests().len(), 1);
    let pairs: Vec<_> = messages
        .iter()
        .map(|m| (m.get("role").and_then(Value::as_str).unwrap(), m.get("text").and_then(Value::as_str).unwrap()))
        .collect();
    assert_eq!(pairs, vec![("user", "Hello"), ("assistant", "Answer")]);
    host.stop().await;
}

/// ts: a phone that negotiated it continues a chat whose folder is gone in a new chat in another workspace, and the original stays as it is
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_negotiated_it_continues_a_chat_whose_folder_is_gone_in_a_new_chat_in_another_workspace_and_the_original_stays_as_it_is()
 {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Hello", "Answer");
    enqueue_text(&provider, "Go on", "Answer");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let other_folder = fixture.root.path().join("other");
    std::fs::create_dir_all(&other_folder).unwrap();
    let other_id = "ws-other-test";
    fixture.add_workspace(other_id, "other", &other_folder, "ask");

    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let mut issue = issue_input("Phone", DeviceType::Android, "test");
    issue.accepts_progress_capabilities = true;
    let issued = host.registry().issue_device(issue).await.unwrap();
    let cred = issued.credential;

    let server_body = client.get("/api/aiden/v1/server", &cred, &[]).await.json();
    let offered = cap_strings(&server_body, "serverCapabilities");
    assert!(offered.iter().any(|c| c == "chat:continue-in-new-chat"));
    assert!(!offered.iter().any(|c| c == "chat:agent-slider"));

    let negotiated = client
        .post(
            "/api/aiden/v1/device/capabilities",
            &cred,
            "neg-continue-0001",
            &json!({ "accepts": ["chat:continue-in-new-chat"] }),
        )
        .await;
    assert_eq!(negotiated.status, 200);

    let created = client
        .post(
            "/api/aiden/v1/chats",
            &cred,
            "create-continue-0001",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    let first_turn = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &cred,
            "turn-continue-00000001",
            &json!({ "text": "Hello" }),
        )
        .await;
    assert_eq!(first_turn.status, 202);
    wait_until(
        "first turn settled",
        || async {
            client
                .get(&format!("/api/aiden/v1/chats/{chat_id}"), &cred, &[])
                .await
                .json()
                .get("messages")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        },
        |len| *len >= 2,
    )
    .await;

    std::fs::remove_dir_all(&fixture.workspace).unwrap();
    let refused = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &cred,
            "turn-continue-00000002",
            &json!({ "text": "Still there?" }),
        )
        .await;
    assert_eq!(refused.status, 409);
    let refused_json = refused.json();
    let err_obj = refused_json.get("error").unwrap();
    assert_eq!(err_obj.get("code").and_then(Value::as_str), Some("workspace_unavailable"));
    assert_eq!(err_obj.get("message").and_then(Value::as_str), Some(SERVER_WORKSPACE_FOLDER_REFUSAL));
    let details = err_obj.get("details").unwrap();
    assert_eq!(details.get("reason").and_then(Value::as_str), Some("folder_missing"));
    assert_eq!(details.get("canContinueInNewChat").and_then(Value::as_bool), Some(true));
    assert!(!aiden_json::to_string(&refused_json).contains(fixture.root.path().to_string_lossy().as_ref()));

    let before = client.get(&format!("/api/aiden/v1/chats/{chat_id}"), &cred, &[]).await.json();
    let rev = before.get("revision").and_then(Value::as_str).unwrap().to_owned();
    let auth = format!("Bearer {cred}");
    let fork_body = aiden_json::to_string(&json!({ "continueIn": { "workspaceId": other_id } }));
    let forked = client
        .send(
            "POST",
            &format!("/api/aiden/v1/chats/{chat_id}/fork"),
            &[
                ("authorization", auth.as_str()),
                ("aiden-protocol-version", "1"),
                ("content-type", "application/json"),
                ("idempotency-key", "continue-fork-00000001"),
                ("if-match", rev.as_str()),
            ],
            Some(fork_body.as_bytes()),
        )
        .await;
    assert_eq!(forked.status, 201);
    let forked_json = forked.json();
    assert!(!aiden_json::to_string(&forked_json).contains(fixture.root.path().to_string_lossy().as_ref()));
    let forked_chat = forked_json.get("chat").unwrap();
    let new_id = forked_chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    assert_ne!(new_id, chat_id);
    assert_eq!(forked_chat.get("workspaceId").and_then(Value::as_str), Some(other_id));
    assert_eq!(
        forked_chat.get("forkedFrom").and_then(|f| f.get("chatId")).and_then(Value::as_str),
        Some(chat_id.as_str())
    );
    let forked_pairs: Vec<_> = forked_chat
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|m| (m.get("role").and_then(Value::as_str).unwrap(), m.get("text").and_then(Value::as_str).unwrap()))
        .collect();
    assert_eq!(forked_pairs, vec![("user", "Hello"), ("assistant", "Answer")]);

    let after = client.get(&format!("/api/aiden/v1/chats/{chat_id}"), &cred, &[]).await.json();
    assert_eq!(after.get("messages"), before.get("messages"));
    assert_eq!(after.get("workspaceId").and_then(Value::as_str), Some(WORKSPACE_ID));

    // The new chat works where its folder is.
    let next = client
        .post(
            &format!("/api/aiden/v1/chats/{new_id}/turns"),
            &cred,
            "turn-continue-00000003",
            &json!({ "text": "Go on" }),
        )
        .await;
    assert_eq!(next.status, 202);
    wait_until("second provider request", || async { provider.requests().len() }, |count| *count >= 2).await;
    host.stop().await;
}

/// ts: a turn that reaches the daemon after its folder is gone ends with the missing-folder error before any provider request
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_reaches_the_daemon_after_its_folder_is_gone_ends_with_the_missing_folder_error_before_any_provider_request()
 {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, _client) = start_host(&fixture, false, EnvSnapshot::default()).await;

    let chat = host
        .chat_store
        .create(aiden_chats::store::NewChat {
            id: Some("gone".to_owned()),
            title: Some("Gone".to_owned()),
            workspace_id: Some(WORKSPACE_ID.to_owned()),
            ..Default::default()
        })
        .unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    host.chat_store
        .append_message(
            &chat_id,
            &json!({ "id": "u1", "role": "user", "content": "Hello", "createdAt": 1.0 }),
            aiden_chats::store::AppendMeta::default(),
        )
        .unwrap();

    // Folder vanishes after the user message is stored and before daemon TurnRunner::start runs.
    std::fs::remove_dir_all(&fixture.workspace).unwrap();
    let owner = host.streams().create("dev-gone-1", "stream-gone-1", &chat_id, "turn-gone-1").unwrap();
    let mut cursor = host.streams().open_events("dev-gone-1", "stream-gone-1", 0, false).unwrap();
    let refusal = host
        .turn_runner()
        .start(TurnStart {
            device_id: "dev-gone-1".to_owned(),
            chat_id: chat_id.clone(),
            stream_id: "stream-gone-1".to_owned(),
            turn_id: "turn-gone-1".to_owned(),
            text: "Hello".to_owned(),
            message_id: "u1".to_owned(),
            provider_id: LM_STUDIO_PROVIDER_ID.to_owned(),
            model_id: E2E_MODEL_ID.to_owned(),
            thinking_level: None,
            owner,
            attachments: Vec::new(),
            skill: None,
            question_prompts_unavailable: false,
            approvals_unavailable: false,
            inline_visuals: None,
            lead_chat_turn: false,
            exclude_tool_names: BTreeSet::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(refusal, TurnRefusal::Failed(SERVER_WORKSPACE_FOLDER_REFUSAL.to_owned()));

    let mut frames_text = String::new();
    while let Pull::Frames(frames) = cursor.pull() {
        if frames.is_empty() {
            break;
        }
        for f in frames {
            frames_text.push_str(&f);
        }
    }
    assert!(
        frames_text.contains("event: error") && frames_text.contains("\"type\":\"error\""),
        "stream should receive terminal error event: {frames_text}"
    );
    assert!(!frames_text.contains("chat:done") && !frames_text.contains("\"type\":\"done\""));
    assert_eq!(provider.requests().len(), 0, "no provider request was made");

    let stored = host.chat_store.get(&chat_id).unwrap().unwrap();
    let roles: Vec<_> = stored
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|m| m.get("role").and_then(Value::as_str).unwrap())
        .collect();
    assert_eq!(roles, vec!["user"]);
    assert!(!host.chats.admission.is_admitted(&chat_id), "the chat is free once the folder is back");
    host.stop().await;
}

/// ts: a scheduled run in a workspace whose folder is gone records the missing-folder error, not a raw ENOENT
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_run_in_a_workspace_whose_folder_is_gone_records_the_missing_folder_error_not_a_raw_enoent() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let folder = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(folder.join(".aiden/scripts")).unwrap();
    std::fs::write(folder.join(".aiden/scripts/true.sh"), "printf ok").unwrap();

    let ws = cli_workspace_add(&agent_dir, &folder, "full").unwrap();
    let scheduler = CliScheduler::open(agent_dir);
    let task = scheduler
        .save(
            ScheduledTaskInput {
                name: "Nightly".to_owned(),
                mode: Some(ScheduledTaskMode::Script),
                script: Some("true.sh".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(ws.id.clone()),
                ..ScheduledTaskInput::default()
            },
            true,
        )
        .await
        .unwrap();

    std::fs::remove_dir_all(&folder).unwrap();
    let run = scheduler.run_now(&task.id, Some("missing-folder-run")).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert_eq!(
        run.error.as_deref(),
        Some(
            "The folder for \u{201C}project\u{201D} is missing. It may have been moved, renamed or deleted, or its drive isn't connected. Put it back, or start the chat in another workspace."
        )
    );
    scheduler.stop_and_settle().await;
}

/// ts: a schedule whose workspace was set to No Access and whose folder is gone after a restart is refused for its access, without the server's path
#[tokio::test(flavor = "multi_thread")]
async fn a_schedule_whose_workspace_was_set_to_no_access_and_whose_folder_is_gone_after_a_restart_is_refused_for_its_access_without_the_servers_path()
 {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let folder = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(folder.join(".aiden/scripts")).unwrap();
    std::fs::write(folder.join(".aiden/scripts/true.sh"), "printf ok").unwrap();

    let ws = cli_workspace_add(&agent_dir, &folder, "full").unwrap();
    let first = CliScheduler::open(agent_dir.clone());
    let task = first
        .save(
            ScheduledTaskInput {
                name: "Nightly".to_owned(),
                mode: Some(ScheduledTaskMode::Script),
                script: Some("true.sh".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(ws.id.clone()),
                ..ScheduledTaskInput::default()
            },
            true,
        )
        .await
        .unwrap();
    first.stop_and_settle().await;

    cli_workspace_set_access(&agent_dir, &ws.id, "none").unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let restarted = CliScheduler::open(agent_dir);
    let run = restarted.run_now(&task.id, Some("no-access-missing-run")).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Error);
    assert_eq!(run.error.as_deref(), Some(UNATTENDED_FULL_ACCESS_REQUIRED));
    assert!(!run.error.as_deref().unwrap().contains(dir.path().to_string_lossy().as_ref()));
    restarted.stop_and_settle().await;
}

/// Unified workspace store hardening (Findings #8 & #9):
/// - Corrupt `workspaces.json` returns `Err` instead of silently returning `[]`
/// - Unknown fields (`scratch`, `memoryEnabled`) are preserved across access updates
/// - Invalid access tiers are rejected
/// - Setting No Access via `cli_workspace_set_access` is immediately honored by `CliRemoteServeHost`
#[tokio::test(flavor = "multi_thread")]
async fn unified_workspace_store_preserves_unknown_fields_fails_closed_on_corrupt_json_and_shares_access_with_host() {
    let dir = tempfile::tempdir().unwrap();
    let agent_dir = dir.path().join("agent");
    let folder = dir.path().join("project");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::create_dir_all(&folder).unwrap();

    // Corrupt workspaces.json fails closed instead of returning empty vec.
    std::fs::write(agent_dir.join("workspaces.json"), "{corrupt").unwrap();
    assert!(load_cli_workspaces(&agent_dir).is_err());

    // Preserve unknown fields (`scratch`, `memoryEnabled`) across access changes.
    std::fs::write(
        agent_dir.join("workspaces.json"),
        serde_json::json!([{
            "id": "ws-preserve",
            "name": "Preserve",
            "folderPath": folder.to_string_lossy(),
            "access": "ask",
            "createdAt": 100,
            "updatedAt": 100,
            "memoryEnabled": true,
            "scratch": { "tag": "keep-me" }
        }])
        .to_string(),
    )
    .unwrap();
    assert!(cli_workspace_set_access(&agent_dir, "ws-preserve", "bogus").is_err());
    cli_workspace_set_access(&agent_dir, "ws-preserve", "full").unwrap();
    let raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(agent_dir.join("workspaces.json")).unwrap()).unwrap();
    assert_eq!(raw[0]["access"], "full");
    assert_eq!(raw[0]["memoryEnabled"], true);
    assert_eq!(raw[0]["scratch"]["tag"], "keep-me");
}

/// Real scheduled LLM execution, save-time guards, and live cancellation (Findings #6 & #12).
#[tokio::test(flavor = "multi_thread")]
async fn scheduled_llm_task_executes_real_provider_turn_enforces_save_guards_and_cancels_running_script() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Summarize repo status", "All checks green.");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    cli_workspace_set_access(&fixture.agent_dir, WORKSPACE_ID, "full").unwrap();
    let (host, _client) = start_host(&fixture, false, EnvSnapshot::default()).await;

    // Enabled LLM schedule without provider+model is refused on save.
    let missing_model = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Missing model".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Hello".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await;
    assert!(missing_model.is_err());

    // Script schedule with `bind_from_disk: false` and no binding is refused on save.
    let unbound_script = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Unbound script".to_owned(),
                mode: Some(ScheduledTaskMode::Script),
                script: Some("missing.sh".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await;
    assert!(unbound_script.is_err());

    // Valid LLM schedule executes a real turn against FakeProvider and records the response.
    let task = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Status digest".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Summarize repo status".to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    assert!(task.provider_fingerprint.is_some());

    let run = host.scheduler.run_now(&task.id, Some("llm-run-1")).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "error: {:?}", run.error);
    assert!(run.output.contains("All checks green."), "output: {}", run.output);
    assert_eq!(provider.requests().len(), 1);

    // Changing workspace to No Access via `cli_workspace_set_access` is immediately honored by the
    // shared scheduler (no separate store!) (Finding #8).
    cli_workspace_set_access(&fixture.agent_dir, WORKSPACE_ID, "none").unwrap();
    let refused_run = host.scheduler.run_now(&task.id, Some("llm-run-2")).await.unwrap();
    assert_eq!(refused_run.result, ScheduledRunResult::Error);
    assert_eq!(refused_run.error.as_deref(), Some(UNATTENDED_FULL_ACCESS_REQUIRED));

    // Re-grant full access and verify `cancel_running` cancels an active script run (Finding #6).
    cli_workspace_set_access(&fixture.agent_dir, WORKSPACE_ID, "full").unwrap();
    std::fs::create_dir_all(fixture.workspace.join(".aiden/scripts")).unwrap();
    std::fs::write(fixture.workspace.join(".aiden/scripts/slow.sh"), "sleep 10\necho done").unwrap();
    let slow = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Slow script".to_owned(),
                mode: Some(ScheduledTaskMode::Script),
                script: Some("slow.sh".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            true,
        )
        .await
        .unwrap();
    let sched_clone = Arc::clone(&host.scheduler);
    let slow_id = slow.id.clone();
    let runner_handle = tokio::spawn(async move { sched_clone.run_now(&slow_id, Some("slow-run-1")).await });
    wait_until("slow script running", || async { host.scheduler.service.try_is_running(&slow.id) }, |r| *r).await;
    assert!(host.scheduler.cancel_running(&slow.id));
    let cancelled_run = runner_handle.await.unwrap().unwrap();
    assert_eq!(cancelled_run.result, ScheduledRunResult::Blocked);
    assert_eq!(cancelled_run.cancelled, Some(true));

    let _ = Arc::new(SystemClock::new()) as Arc<dyn Clock>;
    host.stop().await;
}

/// Minor 8: `FolderCheckedTurns::start` refuses a turn when `workspaces.json` is damaged instead
/// of silently dropping the sync error and reusing stale permissions.
#[tokio::test(flavor = "multi_thread")]
async fn folder_checked_turns_refuses_turn_on_damaged_workspaces_json() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Should not run", "Unexpected");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let device = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let created = client
        .post(
            "/api/aiden/v1/chats",
            &device.credential,
            "create-damaged-ws-0001",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    // Corrupt `workspaces.json` after the host has opened and synced valid permissions.
    std::fs::write(fixture.agent_dir.join("workspaces.json"), "{not-valid-json").unwrap();

    let owner = host.streams().create(&device.device.id, "stream-damaged-ws", &chat_id, "turn-damaged-ws").unwrap();
    let mut cursor = host.streams().open_events(&device.device.id, "stream-damaged-ws", 0, false).unwrap();
    let err = host
        .turn_runner()
        .start(TurnStart {
            device_id: device.device.id.clone(),
            chat_id: chat_id.clone(),
            stream_id: "stream-damaged-ws".to_owned(),
            turn_id: "turn-damaged-ws".to_owned(),
            text: "Should not run".to_owned(),
            message_id: "msg-damaged-ws".to_owned(),
            provider_id: LM_STUDIO_PROVIDER_ID.to_owned(),
            model_id: E2E_MODEL_ID.to_owned(),
            thinking_level: None,
            owner,
            attachments: Vec::new(),
            skill: None,
            question_prompts_unavailable: false,
            approvals_unavailable: false,
            inline_visuals: None,
            lead_chat_turn: false,
            exclude_tool_names: BTreeSet::new(),
        })
        .await
        .expect_err("damaged workspaces.json must refuse the turn");
    match err {
        TurnRefusal::Failed(msg) => {
            assert!(msg.contains("workspace configuration"), "unexpected refusal: {msg}");
        }
        other => panic!("expected TurnRefusal::Failed, got {other:?}"),
    }
    let mut frames_text = String::new();
    while let Pull::Frames(frames) = cursor.pull() {
        if frames.is_empty() {
            break;
        }
        for f in frames {
            frames_text.push_str(&f);
        }
    }
    assert!(
        frames_text.contains("event: error") && frames_text.contains("\"type\":\"error\""),
        "FolderCheckedTurns must emit chat:error on damaged workspaces.json: {frames_text}"
    );
    assert!(provider.requests().is_empty(), "provider must not be contacted on damaged workspaces.json");
    host.stop().await;
}

/// Starts a tiny loopback Anthropic Messages HTTP server that triggers one failing `read_file`
/// tool call on turn 1 and records turn 2's request body so we can verify `is_error: true` on the
/// wire!
async fn start_anthropic_tool_error_stub() -> (String, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);
    let turn = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let cap = Arc::clone(&cap_clone);
            let turn = Arc::clone(&turn);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = sock.read(&mut tmp).await else { return };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                        for line in hdr.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end + content_len
                    {
                        break;
                    }
                }
                let body_bytes = header_end.map_or(&[][..], |end| &buf[end..buf.len().min(end + content_len)]);
                if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(body_bytes) {
                    cap.lock().unwrap().push(parsed);
                }
                let idx = turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let sse = if idx == 0 {
                    concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-test\",\"stop_reason\":null,\"usage\":{\"input_tokens\":12,\"output_tokens\":4}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_missing_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"does-not-exist.txt\\\"}\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":8}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n"
                    )
                } else {
                    concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-test\",\"stop_reason\":null,\"usage\":{\"input_tokens\":20,\"output_tokens\":6}}}\n\n",
                        "event: content_block_start\n",
                        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Observed tool error.\"}}\n\n",
                        "event: content_block_stop\n",
                        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":6}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n"
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(sock.write_all(resp.as_bytes()).await);
            });
        }
    });
    (format!("http://{addr}"), captured)
}

/// M-3: `run_cli_scheduled_inference` parity with `scheduled-inference.ts`:
/// 1. Full-permission task receives write tools and writes a file to the workspace
/// 2. Selected MCP servers expose live tools (and off/unavailable MCP servers fail cleanly)
/// 3. `webSearchEnabled` attaches `web_search` when enabled and fails cleanly when unavailable
/// 4. Workspace & global `AGENTS.md` load into the system prompt and usage is recorded to `usage.json`
/// 5. Wall execution deadline cleanly cancels slow turns with the 6-hour limit error
/// 6. Failed tool calls return `is_error: true`
#[tokio::test(flavor = "multi_thread")]
async fn scheduled_inference_full_permission_writes_files_reports_tool_errors_loads_agents_md_records_usage_and_checks_web_search_and_mcp()
 {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let mut write_args = Object::new();
    write_args.insert("path", Value::from("scheduled-output.txt"));
    write_args.insert("content", Value::from("written-by-full-schedule\n"));
    provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Write file in workspace".to_owned(),
            calls: vec![ScriptedCall { name: "write_file".to_owned(), arguments: write_args }],
            final_text: "Wrote scheduled file.".to_owned(),
        })
        .unwrap();
    let mut mcp_args = Object::new();
    mcp_args.insert("ping", Value::from("hi"));
    provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Call live MCP server".to_owned(),
            calls: vec![ScriptedCall { name: "demo__ping_mcp".to_owned(), arguments: mcp_args }],
            final_text: "Called MCP cleanly.".to_owned(),
        })
        .unwrap();
    enqueue_text(&provider, "Slow wall deadline task", "Too late");

    let fixture = ServeFixture::new(Some(&provider.base_url()));
    cli_workspace_set_access(&fixture.agent_dir, WORKSPACE_ID, "full").unwrap();

    // Write both global and workspace AGENTS.md instructions.
    std::fs::write(fixture.agent_dir.join("AGENTS.md"), "GLOBAL-SCHEDULE-SENTINEL-RULE").unwrap();
    std::fs::write(fixture.workspace.join("AGENTS.md"), "WORKSPACE-SCHEDULE-SENTINEL-RULE").unwrap();

    // Install a tiny real stdio MCP server script that advertises `ping_mcp` and returns `pong-from-mcp`.
    let mcp_script = fixture.root.path().join("fake-mcp.sh");
    std::fs::write(
        &mcp_script,
        concat!(
            "#!/bin/sh\n",
            "while IFS= read -r line; do\n",
            "  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n",
            "  case \"$line\" in\n",
            "    *'\"method\":\"initialize\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"demo\",\"version\":\"1.0\"}}}\\n' \"$id\"\n",
            "      ;;\n",
            "    *'\"method\":\"tools/list\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"tools\":[{\"name\":\"ping_mcp\",\"description\":\"Ping test tool\",\"inputSchema\":{\"type\":\"object\",\"properties\":{}}}]}}\\n' \"$id\"\n",
            "      ;;\n",
            "    *'\"method\":\"tools/call\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"pong-from-mcp\"}]}}\\n' \"$id\"\n",
            "      ;;\n",
            "  esac\n",
            "done\n",
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&mcp_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    write_json(
        &fixture.agent_dir.join("aiden-mcp.json"),
        &json!({
            "mcpServers": [{
                "id": "demo",
                "name": "demo",
                "enabled": true,
                "command": mcp_script.to_string_lossy().as_ref(),
                "args": []
            }]
        }),
    );

    let (host, _client) = start_host(&fixture, true, EnvSnapshot::default()).await;

    // 1 + 3 (enabled) + 4: Full-permission workspace task with webSearchEnabled + AGENTS.md + usage.
    let task = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Full write + web + AGENTS".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Write file in workspace".to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                web_search_enabled: Some(true),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    let run = host.scheduler.run_now(&task.id, Some("m3-full-run")).await.unwrap();
    assert_eq!(run.result, ScheduledRunResult::Success, "error: {:?}", run.error);
    assert!(run.output.contains("Wrote scheduled file."), "output: {}", run.output);

    // Verify full-permission `write_file` actually wrote to disk.
    let written = std::fs::read_to_string(fixture.workspace.join("scheduled-output.txt")).unwrap();
    assert_eq!(written, "written-by-full-schedule\n");

    // Verify declared tools included `write_file` & `web_search`, and system prompt included both
    // global and workspace AGENTS.md!
    let reqs = provider.requests();
    assert!(!reqs.is_empty());
    let first_body = &reqs[0].body;
    let tool_names: Vec<String> = first_body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert!(tool_names.iter().any(|n| n == "write_file"), "expected write_file in {tool_names:?}");
    assert!(tool_names.iter().any(|n| n == "web_search"), "expected web_search in {tool_names:?}");
    let system_text: String = first_body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("system"))
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(system_text.contains("GLOBAL-SCHEDULE-SENTINEL-RULE"), "missing global AGENTS.md: {system_text}");
    assert!(system_text.contains("WORKSPACE-SCHEDULE-SENTINEL-RULE"), "missing workspace AGENTS.md: {system_text}");

    // 2: Selected MCP server task (no workspace, per project-vs-MCP boundary) exposes live MCP tool
    // and delivers its execution output (`pong-from-mcp`) to the model.
    let mcp_task = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Live MCP schedule".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Call live MCP server".to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::Full),
                enabled: Some(true),
                workspace_id: None,
                mcp_server_ids: Some(vec!["demo".to_owned()]),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    let req_count_before_mcp = provider.requests().len();
    let mcp_run = host.scheduler.run_now(&mcp_task.id, Some("m3-mcp-run")).await.unwrap();
    assert_eq!(mcp_run.result, ScheduledRunResult::Success, "error: {:?}", mcp_run.error);
    assert!(mcp_run.output.contains("Called MCP cleanly."), "output: {}", mcp_run.output);
    let mcp_reqs = provider.requests();
    let mcp_first_tools: Vec<String> = mcp_reqs[req_count_before_mcp]
        .body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("function").and_then(|f| f.get("name")).and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert!(mcp_first_tools.iter().any(|n| n == "demo__ping_mcp"), "expected live MCP tool in {mcp_first_tools:?}");
    let saw_mcp_result = mcp_reqs[req_count_before_mcp..].iter().any(|r| {
        r.body.get("messages").and_then(Value::as_array).into_iter().flatten().any(|m| {
            m.get("role").and_then(Value::as_str) == Some("tool")
                && m.get("content").and_then(Value::as_str).is_some_and(|c| c.contains("pong-from-mcp"))
        })
    });
    assert!(saw_mcp_result, "model must receive live MCP tool output");

    // Verify usage was persisted in `<agent_dir>/usage.json` under source `scheduled`.
    let usage_raw = std::fs::read_to_string(fixture.agent_dir.join("usage.json")).expect("usage.json should exist");
    assert!(usage_raw.contains("\"scheduled\""), "usage.json must record scheduled source: {usage_raw}");

    // 3 (unavailable): disabling web search causes `webSearchEnabled: true` task to fail cleanly.
    write_json(&fixture.agent_dir.join("web-search.json"), &json!({ "enabled": false }));
    let ws_fail = host.scheduler.run_now(&task.id, Some("m3-web-off")).await.unwrap();
    assert_eq!(ws_fail.result, ScheduledRunResult::Error);
    assert_eq!(ws_fail.error.as_deref(), Some("Scheduled Web Search is unavailable."));
    drop(std::fs::remove_file(fixture.agent_dir.join("web-search.json")));

    // 4 (unavailable): an approved server since kept for one workspace, or hidden from the model, stops
    // its task before the prompt is sent.
    let sent = provider.requests().len();
    for (key, value) in [("allowedWorkspaceIds", json!([WORKSPACE_ID])), ("exposure", json!("hidden"))] {
        let mut server = json!({ "id": "demo", "name": "demo", "enabled": true, "args": [] });
        let fields = server.as_object_mut().unwrap();
        fields.insert("command", mcp_script.to_string_lossy().as_ref().into());
        fields.insert(key, value);
        write_json(&fixture.agent_dir.join("aiden-mcp.json"), &json!({ "mcpServers": [server] }));
        let refused = host.scheduler.run_now(&mcp_task.id, Some(&format!("m3-mcp-{key}"))).await.unwrap();
        assert_eq!(refused.result, ScheduledRunResult::Error, "{key}");
        assert_eq!(refused.error.as_deref(), Some("An approved scheduled MCP connection is unavailable."), "{key}");
    }
    assert_eq!(provider.requests().len(), sent, "nothing was sent");

    // 5: Wall deadline enforcement cancels slow turns with the documented six-hour limit error.
    let slow_task = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Deadline test".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Slow wall deadline task".to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    provider.hold_completions();
    host.scheduler.set_wall_deadline_for_test(Duration::from_millis(120));
    let timed_out_run = host.scheduler.run_now(&slow_task.id, Some("m3-deadline")).await.unwrap();
    provider.release_completions();
    assert_eq!(timed_out_run.result, ScheduledRunResult::Error);
    assert_eq!(timed_out_run.error.as_deref(), Some("Scheduled inference reached its six-hour limit."));
    host.stop().await;

    // 6: Failed tool execution returns `is_error: true` on the wire (verified via Anthropic Messages API).
    let (anth_url, anth_requests) = start_anthropic_tool_error_stub().await;
    let anth_fixture = ServeFixture::new(None);
    write_json(
        &anth_fixture.agent_dir.join("models.json"),
        &json!({
            "providers": {
                "custom:anthropic-test": {
                    "api": "anthropic-messages",
                    "baseUrl": anth_url,
                    "apiKey": "test-anth-key",
                    "models": [{
                        "id": "claude-test",
                        "name": "Anthropic Stub",
                        "api": "anthropic-messages",
                        "contextWindow": 32000,
                        "maxTokens": 4096
                    }]
                }
            }
        }),
    );
    cli_workspace_set_access(&anth_fixture.agent_dir, WORKSPACE_ID, "full").unwrap();
    let (anth_host, _) = start_host(&anth_fixture, true, EnvSnapshot::default()).await;
    let err_task = anth_host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Tool error check".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Try reading missing file".to_owned()),
                provider_id: Some("custom:anthropic-test".to_owned()),
                model: Some("claude-test".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    let err_run = anth_host.scheduler.run_now(&err_task.id, Some("m3-tool-err")).await.unwrap();
    assert_eq!(err_run.result, ScheduledRunResult::Success, "error: {:?}", err_run.error);
    assert!(err_run.output.contains("Observed tool error."));
    {
        let captured = anth_requests.lock().unwrap();
        assert_eq!(captured.len(), 2, "expected 2 turns (tool_use + final text)");
        let second_msgs = captured[1]["messages"].as_array().unwrap();
        let tool_result_block = second_msgs
            .iter()
            .filter_map(|m| m["content"].as_array())
            .flatten()
            .find(|b| b["type"].as_str() == Some("tool_result"))
            .expect("second turn must contain tool_result block");
        assert_eq!(
            tool_result_block["is_error"].as_bool(),
            Some(true),
            "failed tool execution must set is_error: true, got: {tool_result_block}"
        );
    }
    anth_host.stop().await;
}

/// M-4: `CliRemoteServeHost::start` starts `CliSchedulerHost` so a due scheduled task fires
/// automatically on startup, and wires the live Bot routine executor onto the scheduler.
#[tokio::test(flavor = "multi_thread")]
async fn serve_host_starts_scheduler_firing_due_task_and_wires_bot_routine_executor() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Run due startup task", "Due task fired on start!");
    provider
        .answer_tool_free_completions("Check inbox for Bot routine", "Bot routine executed cleanly!", None)
        .unwrap();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    cli_workspace_set_access(&fixture.agent_dir, WORKSPACE_ID, "full").unwrap();

    // Seed a scheduled LLM task that is ALREADY DUE (nextRunAt in the past) before host starts!
    let pre_scheduler = CliScheduler::open(fixture.agent_dir.clone());
    let due_task = pre_scheduler
        .save(
            ScheduledTaskInput {
                name: "Due on start".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Run due startup task".to_owned()),
                provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                model: Some(E2E_MODEL_ID.to_owned()),
                cron: "* * * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                enabled: Some(true),
                workspace_id: Some(WORKSPACE_ID.to_owned()),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    pre_scheduler.stop_and_settle().await;

    // Rewrite `schedules.json` so `nextRunAt` is in the past (due right when `host.start()` runs).
    let schedules_path = fixture.agent_dir.join("schedules.json");
    let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&schedules_path).unwrap()).unwrap();
    let past_ms = SystemClock::new().now_ms() - 5_000;
    let items = if let Some(arr) = doc.as_array_mut() { arr } else { doc["tasks"].as_array_mut().unwrap() };
    for item in items {
        if item["id"].as_str() == Some(due_task.id.as_str()) {
            item["nextRunAt"] = serde_json::json!(past_ms);
        }
    }
    std::fs::write(&schedules_path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

    // Start `CliRemoteServeHost` — its `start()` must start `CliSchedulerHost` and fire the due task!
    let (host, _) = start_host(&fixture, true, EnvSnapshot::default()).await;
    let fired = wait_until(
        "due scheduled task fired on CliRemoteServeHost::start",
        || async { host.scheduler.store.runs(&due_task.id, 5).await },
        |runs| runs.iter().any(|r| r.result == ScheduledRunResult::Success),
    )
    .await;
    assert!(
        fired.iter().any(|r| r.output.contains("Due task fired on start!")),
        "expected due task output, got: {fired:?}"
    );

    // Also verify the live Bot routine executor is attached to `host.scheduler` (M-4).
    let bot = {
        let app = host.bot_application.clone();
        let cap_store = Arc::clone(&host.bot_capability_store);
        tokio::task::spawn_blocking(move || {
            app.initialize().unwrap();
            let ack = serde_json::json!({
                "version": aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION,
                "decision": "continue_full",
                "confirmedForeground": true,
            });
            cap_store.acknowledge_notice(CLI_BOT_OWNER_AUDIENCE_ID, &ack, None, false).unwrap();
            app.create_bot(CreateBotApplicationInput {
                audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                bot_id: None,
                bot: BotCreateInput {
                    name: "Routine Bot".to_owned(),
                    instructions: "Summarize alerts concisely.".to_owned(),
                    description: None,
                    avatar: aiden_bots::types::BotAvatarAppearance::default(),
                },
                access: None,
                grant_full_web_search: false,
                preset_id: None,
                source: None,
            })
            .unwrap()
        })
        .await
        .unwrap()
    };
    let bot_task = host
        .scheduler
        .save(
            ScheduledTaskInput {
                name: "Bot routine".to_owned(),
                mode: Some(ScheduledTaskMode::Llm),
                prompt: Some("Check inbox for Bot routine".to_owned()),
                cron: "0 9 * * *".to_owned(),
                timezone: Some("UTC".to_owned()),
                permission: Some(ScheduledTaskPermission::ReadOnly),
                enabled: Some(true),
                bot_id: Some(bot.id.clone()),
                routine_schedule: Some(aiden_schedule::types::BotRoutineSchedule::Daily { time: "09:00".to_owned() }),
                ..ScheduledTaskInput::default()
            },
            false,
        )
        .await
        .unwrap();
    let bot_run = host.scheduler.run_now(&bot_task.id, Some("bot-routine-run-1")).await.unwrap();
    assert_eq!(bot_run.result, ScheduledRunResult::Success, "error: {:?}", bot_run.error);
    assert!(bot_run.output.contains("Bot routine executed cleanly!"), "output: {}", bot_run.output);
    let saw_bot_identity = provider.requests().iter().any(|r| {
        let raw = aiden_json::to_string(&r.body);
        raw.contains("Routine Bot")
            && raw.contains("Summarize alerts concisely.")
            && raw.contains("Check inbox for Bot routine")
    });
    assert!(saw_bot_identity, "Bot routine execution must include Bot identity and prompt");

    host.stop().await;
}
