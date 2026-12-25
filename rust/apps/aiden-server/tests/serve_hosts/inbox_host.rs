//! port-of: packages/cli/tests/inbox-host.test.mjs

use aiden_bots::application_service::{CreateBotApplicationInput, CreateBotChatInput};
use aiden_bots::capability::shared::{BOT_FULL_ACCESS_NOTICE_VERSION, BOT_WEB_SEARCH_CAPABILITY_LABEL};
use aiden_bots::types::{BotAvatarAppearance, BotCreateInput};
use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::{DeviceType, IssueDeviceInput, IssuedCredential};
use aiden_remote_proto::tokens::{Capability, HOST_CAPABILITIES, LEGACY_CAPABILITIES};
use aiden_server::serve_hosts::{CLI_BOT_OWNER_AUDIENCE_ID, CliBackgroundLaunchInput};
use aiden_subagents::authority_v2::{SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
};

use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, TestServeHost, WORKSPACE_ID, enqueue_list_dir_then_text, enqueue_text,
    fake_provider, issue_input, parse_sse_frames, start_host, wait_until, write_json,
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

fn legacy_and_host_caps() -> Vec<Capability> {
    let mut caps = LEGACY_CAPABILITIES.to_vec();
    caps.extend_from_slice(HOST_CAPABILITIES);
    caps
}

/// ts: a Bot-negotiating phone cannot obtain desktop-only connector-watch routes from the CLI
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_negotiating_phone_cannot_obtain_desktop_only_connector_watch_routes_from_the_cli() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let mut issue = issue_input("Watch phone", DeviceType::Iphone, "test");
    issue.accepts_bot_capabilities = true;
    issue.capabilities = Some(vec![Capability::ServerRead, Capability::BotRead, Capability::BotWrite]);
    let issued = host.registry().issue_device(issue).await.unwrap();

    let info = client.get("/api/aiden/v1/server", &issued.credential, &[]).await;
    assert_eq!(info.status, 200);
    let body = info.json();
    let server_caps = cap_strings(&body, "serverCapabilities");
    assert!(server_caps.iter().any(|c| c == "bot:read"), "phone negotiated Bot surface: {server_caps:?}");
    assert!(!server_caps.iter().any(|c| c == "bot:watches"), "{server_caps:?}");
    let watches = client.get("/api/aiden/v1/bots/bot_fixture/watches", &issued.credential, &[]).await;
    assert_eq!(watches.status, 404);

    // Real `aiden-bots` stack serves live Bot list, capability catalog, creation, and disk-persisted
    // rollback anchor + bootstrap marker across restarts (Findings #5 & #7).
    let list_before = client.get("/api/aiden/v1/bots", &issued.credential, &[]).await;
    assert_eq!(list_before.status, 200, "{}", String::from_utf8_lossy(&list_before.decoded()));
    assert_eq!(list_before.json().get("bots").and_then(Value::as_array).unwrap().len(), 0);

    let catalog = client.get("/api/aiden/v1/bot-capabilities", &issued.credential, &[]).await;
    assert_eq!(catalog.status, 200, "{}", String::from_utf8_lossy(&catalog.decoded()));
    let catalog_rev = catalog.json().get("revision").and_then(Value::as_str).unwrap().to_owned();
    assert!(!catalog_rev.is_empty());

    let created = client
        .post(
            "/api/aiden/v1/bots",
            &issued.credential,
            "create-bot-real-0001",
            &json!({
                "name": "CLI Helper Bot",
                "purpose": "Repo checks",
                "instructions": "Help with repo checks.",
                "avatar": { "version": 1, "shape": "orb", "color": "sky" }
            }),
        )
        .await;
    assert_eq!(created.status, 201, "{}", String::from_utf8_lossy(&created.decoded()));
    let bot_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();
    assert!(fixture.agent_dir.join("authority/bot-anchor.json").exists(), "rollback anchor persisted");
    assert!(fixture.agent_dir.join("authority/bot-bootstrap.json").exists(), "bootstrap marker persisted");

    // Restart server and verify the Bot and its authority state survive cleanly.
    host.stop().await;
    let (restarted, client2) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client2 = client2.unwrap();
    let fetched = client2.get(&format!("/api/aiden/v1/bots/{bot_id}"), &issued.credential, &[]).await;
    assert_eq!(fetched.status, 200, "{}", String::from_utf8_lossy(&fetched.decoded()));
    assert_eq!(fetched.json().get("name").and_then(Value::as_str), Some("CLI Helper Bot"));
    restarted.stop().await;
}

/// ts: a desktop paired to aiden serve reads its chats' Inbox state and answers its runs
#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_paired_to_aiden_serve_reads_its_chats_inbox_state_and_answers_its_runs() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_list_dir_then_text(&provider, "List the files", ".", "Listed the folder");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (first, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let mut issue = issue_input("Test Mac", DeviceType::Mac, "test");
    issue.capabilities = Some(legacy_and_host_caps());
    issue.accepts_progress_capabilities = true;
    let issued = host_issue(&first, issue).await;
    let cred = issued.credential;

    let server_body = client.get("/api/aiden/v1/server", &cred, &[]).await.json();
    let features = cap_strings(&server_body, "features");
    for token in [
        "host-events-v1",
        "run-streams-v1",
        "run-control-v1",
        "chat-read-state-v1",
        "chat-triage-v1",
        "inbox-signals-v1",
        "chat-visuals-v1",
    ] {
        assert!(features.iter().any(|f| f == token), "{token} in {features:?}");
    }

    let feed = client.open_sse("/api/aiden/v1/host/events", &cred).await;
    let snapshot = wait_until(
        "snapshot frame",
        || async {
            parse_sse_frames(&feed.text())
                .into_iter()
                .find(|f| f.get("type").and_then(Value::as_str) == Some("snapshot"))
        },
        Option::is_some,
    )
    .await
    .unwrap();
    assert_eq!(snapshot.get("streamId").and_then(Value::as_str), Some("host"));
    assert!(aiden_json::to_string(&snapshot).contains(WORKSPACE_ID));

    let created = client
        .post(
            "/api/aiden/v1/chats",
            &cred,
            "create-inbox-test-0001",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    wait_until(
        "chat.upsert frame",
        || async {
            parse_sse_frames(&feed.text()).into_iter().any(|f| {
                f.get("type").and_then(Value::as_str) == Some("chat.upsert")
                    && aiden_json::to_string(&f).contains(&chat_id)
            })
        },
        |ok| *ok,
    )
    .await;

    let turn = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &cred,
            "turn-inbox-test-00001",
            &json!({ "text": "List the files" }),
        )
        .await;
    assert_eq!(turn.status, 202);

    // The run stops on its folder-listing approval: the row needs the person, and says since when.
    let waiting = wait_until(
        "needs_approval summary row",
        || async {
            let body = client.get("/api/aiden/v1/chat-summaries", &cred, &[]).await.json();
            body.get("summaries")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(&chat_id)))
                .cloned()
        },
        |row| row.as_ref().and_then(|r| r.get("rowState")).and_then(Value::as_str) == Some("needs_approval"),
    )
    .await
    .unwrap();
    assert_eq!(waiting.get("activity").and_then(Value::as_str), Some("active"));
    let attn_since = waiting.get("attentionSince").and_then(Value::as_str).unwrap();
    let run_started = waiting.get("runStartedAt").and_then(Value::as_str).unwrap();
    assert!(attn_since >= run_started, "{waiting:?}");
    assert_eq!(waiting.get("inboxBucket").and_then(Value::as_str), Some("needs_you"));
    assert_eq!(waiting.get("inboxSortAt").and_then(Value::as_str), Some(attn_since));

    let run_state = wait_until(
        "needs_approval run.state frame",
        || async {
            parse_sse_frames(&feed.text()).into_iter().find(|f| {
                f.get("type").and_then(Value::as_str) == Some("run.state")
                    && f.get("payload").and_then(|p| p.get("chatId")).and_then(Value::as_str) == Some(&chat_id)
                    && f.get("payload").and_then(|p| p.get("state")).and_then(Value::as_str) == Some("needs_approval")
            })
        },
        Option::is_some,
    )
    .await
    .unwrap();
    assert_eq!(
        run_state.get("payload").and_then(|p| p.get("attentionSummary")).and_then(Value::as_str),
        Some("List folder: .")
    );

    // The desktop answers the approval through host run control.
    let live_run = first.runs().current_run_for_chat(&chat_id).unwrap();
    assert_eq!(live_run.pending_approval_ids.len(), 1);
    let approval_id = live_run.pending_approval_ids[0].clone();
    let approved = client
        .post(
            &format!("/api/aiden/v1/runs/{}/approvals/{approval_id}/respond", live_run.run_id),
            &cred,
            "approve-inbox-test-001",
            &json!({ "decision": "allow" }),
        )
        .await;
    assert_eq!(approved.status, 200);

    // The finished reply is unread until the desktop reports it viewed the chat.
    let replied = wait_until(
        "unread idle row",
        || async {
            let body = client.get("/api/aiden/v1/chat-summaries", &cred, &[]).await.json();
            body.get("summaries")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(&chat_id)))
                .cloned()
        },
        |row| {
            row.as_ref().is_some_and(|r| {
                r.get("rowState").and_then(Value::as_str) == Some("idle")
                    && r.get("unread").and_then(Value::as_bool) == Some(true)
            })
        },
    )
    .await
    .unwrap();
    let last_asst_at = replied.get("lastAssistantAt").and_then(Value::as_str).unwrap().to_owned();
    assert!(replied.get("attentionSince").is_none());
    assert_eq!(replied.get("inboxBucket").and_then(Value::as_str), Some("updates"));
    assert_eq!(replied.get("inboxSortAt").and_then(Value::as_str), Some(last_asst_at.as_str()));

    let transcript = client.get(&format!("/api/aiden/v1/chats/{chat_id}/messages?limit=1"), &cred, &[]).await.json();
    let latest_id = transcript
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|m| m.get("id"))
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    assert_eq!(replied.get("lastAssistantMessageId").and_then(Value::as_str), Some(latest_id.as_str()));

    let read = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/read"),
            &cred,
            "read-inbox-test-000001",
            &json!({ "throughMessageId": latest_id }),
        )
        .await;
    assert!(read.status == 200 || read.status == 204);
    let seen = client
        .get("/api/aiden/v1/chat-summaries", &cred, &[])
        .await
        .json()
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(&chat_id))
        .unwrap()
        .clone();
    assert_eq!(seen.get("unread").and_then(Value::as_bool), Some(false));
    assert_eq!(seen.get("inboxBucket").and_then(Value::as_str), Some("earlier"));
    assert_eq!(seen.get("inboxSortAt"), seen.get("updatedAt"));

    // Triage: idempotent by key, and a stale revision is refused.
    let pinned = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &cred,
            "triage-inbox-test-0001",
            &json!({ "pinned": true, "ifRevision": 0 }),
        )
        .await;
    assert_eq!(pinned.status, 200);
    let pinned_body = pinned.json();
    assert_eq!(pinned_body.get("revision").and_then(Value::as_f64), Some(1.0));
    let pinned_at = pinned_body.get("pinnedAt").and_then(Value::as_str).unwrap().to_owned();
    let pinned_replay = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &cred,
            "triage-inbox-test-0001",
            &json!({ "pinned": true, "ifRevision": 0 }),
        )
        .await;
    assert_eq!(pinned_replay.status, 200);
    assert_eq!(pinned_replay.json(), pinned_body);

    let stale = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &cred,
            "triage-inbox-test-0002",
            &json!({ "done": true, "ifRevision": 0 }),
        )
        .await;
    assert_eq!(stale.status, 409);
    assert_eq!(
        stale.json().get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("revision_conflict")
    );

    let triaged = client
        .get("/api/aiden/v1/chat-summaries", &cred, &[])
        .await
        .json()
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(&chat_id))
        .unwrap()
        .clone();
    assert_eq!(triaged.get("pinnedAt").and_then(Value::as_str), Some(pinned_at.as_str()));
    assert_eq!(triaged.get("triageRevision").and_then(Value::as_f64), Some(1.0));
    assert!(triaged.get("doneAt").is_none());
    assert_eq!(triaged.get("inboxBucket").and_then(Value::as_str), Some("pinned"));
    assert_eq!(triaged.get("inboxSortAt").and_then(Value::as_str), Some(pinned_at.as_str()));

    wait_until(
        "pinned chat.upsert frame",
        || async {
            parse_sse_frames(&feed.text()).into_iter().any(|f| {
                f.get("type").and_then(Value::as_str) == Some("chat.upsert")
                    && f.get("payload").and_then(|p| p.get("id")).and_then(Value::as_str) == Some(&chat_id)
                    && f.get("payload").and_then(|p| p.get("pinnedAt")).and_then(Value::as_str)
                        == Some(pinned_at.as_str())
            })
        },
        |ok| *ok,
    )
    .await;

    // Read markers and triage live in this data dir and survive a restart.
    drop(feed);
    first.stop().await;
    let (second, client2) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client2 = client2.unwrap();
    let after = client2
        .get("/api/aiden/v1/chat-summaries", &cred, &[])
        .await
        .json()
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(&chat_id))
        .unwrap()
        .clone();
    assert_eq!(after.get("unread").and_then(Value::as_bool), Some(false));
    assert_eq!(after.get("pinnedAt").and_then(Value::as_str), Some(pinned_at.as_str()));
    assert_eq!(after.get("triageRevision").and_then(Value::as_f64), Some(1.0));

    // Done with no newer output outranks the pin, and keeps the pin's time for when it comes back.
    let done = client2
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &cred,
            "triage-inbox-test-0003",
            &json!({ "done": true, "ifRevision": 1 }),
        )
        .await;
    assert_eq!(done.status, 200);
    let done_row = client2
        .get("/api/aiden/v1/chat-summaries", &cred, &[])
        .await
        .json()
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(&chat_id))
        .unwrap()
        .clone();
    assert_eq!(done_row.get("inboxBucket").and_then(Value::as_str), Some("done"));
    assert_eq!(done_row.get("inboxSortAt").and_then(Value::as_str), Some(pinned_at.as_str()));
    second.stop().await;
}

/// ts: a desktop paired before host grants existed picks them up without pairing again; a phone controls foreign runs; revoke closes streams
#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_paired_before_host_grants_existed_picks_them_up_without_pairing_again_a_phone_controls_foreign_runs_revoke_closes_streams()
 {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_list_dir_then_text(&provider, "List the files", ".", "Listed the folder");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let host_grants: Vec<String> = HOST_CAPABILITIES.iter().map(|c| c.as_str().to_owned()).collect();

    // A Mac paired with legacy grants before host grants existed.
    let mut mac_issue = issue_input("Old Mac", DeviceType::Mac, "test");
    mac_issue.capabilities = Some(LEGACY_CAPABILITIES.to_vec());
    mac_issue.accepts_progress_capabilities = true;
    let mac_issued = host.registry().issue_device(mac_issue).await.unwrap();
    let mac_cred = mac_issued.credential.clone();

    let mac_server = client.get("/api/aiden/v1/server", &mac_cred, &[]).await.json();
    let offered = cap_strings(&mac_server, "serverCapabilities");
    let held = cap_strings(&mac_server, "capabilities");
    for grant in &host_grants {
        assert!(offered.contains(grant), "{grant} offered in {offered:?}");
        assert!(!held.contains(grant), "{grant} not yet held");
    }
    let mac_features = cap_strings(&mac_server, "features");
    assert!(!mac_features.iter().any(|f| f == "chat-run-input-v1"));
    assert!(!mac_features.iter().any(|f| f == "chat-question-prompts-v1"));

    let denied_feed = client.get("/api/aiden/v1/host/events", &mac_cred, &[]).await;
    assert_eq!(denied_feed.status, 403);
    assert_eq!(
        denied_feed.json().get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("capability_denied")
    );
    let denied_run = client.get("/api/aiden/v1/runs/run-unknown/events", &mac_cred, &[]).await;
    assert_eq!(denied_run.status, 403);
    assert_eq!(
        denied_run.json().get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("capability_denied")
    );

    // Upgrade via `/device/capabilities`.
    let upgraded = client
        .post(
            "/api/aiden/v1/device/capabilities",
            &mac_cred,
            "upgrade-mac-grants-01",
            &json!({ "accepts": host_grants.iter().map(|s| Value::from(s.as_str())).collect::<Vec<_>>() }),
        )
        .await;
    assert_eq!(upgraded.status, 200);
    let upgraded_caps = cap_strings(&upgraded.json(), "capabilities");
    for grant in &host_grants {
        assert!(upgraded_caps.contains(grant), "{upgraded_caps:?}");
    }
    let feed = client.open_sse("/api/aiden/v1/host/events", &mac_cred).await;
    wait_until(
        "mac snapshot",
        || async {
            parse_sse_frames(&feed.text()).iter().any(|f| f.get("type").and_then(Value::as_str) == Some("snapshot"))
        },
        |ok| *ok,
    )
    .await;

    // A phone hears the phone run subset, read markers and triage, never the host feed or steering.
    let mut phone_issue = issue_input("Test phone", DeviceType::Iphone, "test");
    phone_issue.accepts_progress_capabilities = true;
    let phone_issued = host.registry().issue_device(phone_issue).await.unwrap();
    let phone_cred = phone_issued.credential.clone();
    let phone_server = client.get("/api/aiden/v1/server", &phone_cred, &[]).await.json();
    let phone_features = cap_strings(&phone_server, "features");
    for token in ["phone-run-control-v1", "chat-read-state-v1", "chat-triage-v1"] {
        assert!(phone_features.iter().any(|f| f == token), "{token} in {phone_features:?}");
    }
    for token in ["host-events-v1", "run-control-v1", "chat-run-input-v1", "chat-question-prompts-v1"] {
        assert!(!phone_features.iter().any(|f| f == token), "{token} should not be in {phone_features:?}");
    }
    let phone_offered = cap_strings(&phone_server, "serverCapabilities");
    assert!(phone_offered.iter().any(|c| c == "runs:observe"));
    assert!(phone_offered.iter().any(|c| c == "runs:control"));
    assert!(phone_offered.iter().any(|c| c == "agents:workflows-v1"));
    assert!(!phone_offered.iter().any(|c| c == "agents:workflow-resume-v1"));

    let wf_resume_cap = client
        .post(
            "/api/aiden/v1/device/capabilities",
            &phone_cred,
            "wf-resume-cap-001",
            &json!({ "accepts": ["agents:workflow-resume-v1"] }),
        )
        .await;
    assert_eq!(wf_resume_cap.status, 404);
    // `router.rs` checks device grant `agents:workflow-resume-v1` (403) before calling
    // `progress_port.resume_workflow`, whereas a device holding that grant hits `resume_workflow` -> 404.
    let wf_resume_route = client
        .post("/api/aiden/v1/chats/chat-1/workflows/wf-1/resume", &phone_cred, "resume-grants-test-001", &json!({}))
        .await;
    assert!(matches!(wf_resume_route.status, 403 | 404), "got {}", wf_resume_route.status);
    let mut resume_probe_issue = issue_input("Resume probe", DeviceType::Mac, "test");
    resume_probe_issue.capabilities = Some(vec![
        Capability::ServerRead,
        Capability::ChatRead,
        Capability::AgentsRead,
        Capability::AgentsWorkflowsV1,
        Capability::AgentsWorkflowResumeV1,
    ]);
    assert!(
        host.registry().issue_device(resume_probe_issue).await.is_err(),
        "unoffered agents:workflow-resume-v1 capability must not be grantable at device issuance"
    );

    let phone_upgrade = client
        .post(
            "/api/aiden/v1/device/capabilities",
            &phone_cred,
            "phone-run-upgrade-01",
            &json!({ "accepts": ["runs:observe", "runs:control", "tasks:read", "agents:read"] }),
        )
        .await;
    assert_eq!(phone_upgrade.status, 200);
    assert_eq!(client.get("/api/aiden/v1/host/events", &phone_cred, &[]).await.status, 403);

    // Another device starts a run; it waits on its approval.
    let starter = host.registry().issue_device(issue_input("Starter", DeviceType::Mac, "test")).await.unwrap();
    let created = client
        .post(
            "/api/aiden/v1/chats",
            &starter.credential,
            "create-grants-test-0001",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    // Mounted progress & agent roster routes actually serve 200 instead of 404 (Finding #4).
    let tasks_resp = client.get(&format!("/api/aiden/v1/chats/{chat_id}/tasks"), &phone_cred, &[]).await;
    assert_eq!(tasks_resp.status, 200, "{}", String::from_utf8_lossy(&tasks_resp.decoded()));
    assert_eq!(tasks_resp.json().get("availability").and_then(Value::as_str), Some("unavailable"));
    let agents_resp = client.get(&format!("/api/aiden/v1/chats/{chat_id}/agents"), &phone_cred, &[]).await;
    assert_eq!(agents_resp.status, 200, "{}", String::from_utf8_lossy(&agents_resp.decoded()));
    assert!(agents_resp.json().get("agents").and_then(Value::as_array).is_some());
    let turn = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/turns"),
            &starter.credential,
            "turn-grants-test-00001",
            &json!({ "text": "List the files" }),
        )
        .await;
    assert_eq!(turn.status, 202);

    let run = wait_until(
        "pending approval",
        || async { host.runs().current_run_for_chat(&chat_id) },
        |value| value.as_ref().is_some_and(|r| r.pending_approval_ids.len() == 1),
    )
    .await
    .unwrap();
    let approval_id = run.pending_approval_ids[0].clone();
    let run_stream = client.open_sse(&format!("/api/aiden/v1/runs/{}/events", run.run_id), &mac_cred).await;
    wait_until("run stream frame", || async { !parse_sse_frames(&run_stream.text()).is_empty() }, |ok| *ok).await;

    // This host keeps no remembered approvals: "Always allow" is refused and approval stays pending.
    let always = client
        .post(
            &format!("/api/aiden/v1/runs/{}/approvals/{approval_id}/respond", run.run_id),
            &phone_cred,
            "approve-grants-test-01",
            &json!({ "decision": "allow", "scope": "always" }),
        )
        .await;
    assert_eq!(always.status, 400);
    assert_eq!(host.runs().current_run_for_chat(&chat_id).unwrap().pending_approval_ids, vec![approval_id.clone()]);

    // Revoking the Mac ends its host feed and run stream; the run goes on.
    assert!(host.revoke_device(&mac_issued.device.id).await.unwrap());
    wait_until("revoked Mac streams closed", || async { feed.is_closed() && run_stream.is_closed() }, |closed| *closed)
        .await;
    let after_revoke = client.get("/api/aiden/v1/server", &mac_cred, &[]).await;
    assert_eq!(after_revoke.status, 403);
    assert_eq!(
        after_revoke.json().get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("credential_revoked")
    );

    // The phone allows the run once, though it did not start it.
    let allowed = client
        .post(
            &format!("/api/aiden/v1/runs/{}/approvals/{approval_id}/respond", run.run_id),
            &phone_cred,
            "approve-grants-test-02",
            &json!({ "decision": "allow", "scope": "once" }),
        )
        .await;
    assert_eq!(allowed.status, 200);
    let row = wait_until(
        "unread summary row after phone approval",
        || async {
            let body = client.get("/api/aiden/v1/chat-summaries", &phone_cred, &[]).await.json();
            body.get("summaries")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(&chat_id)))
                .cloned()
        },
        |r| r.as_ref().and_then(|s| s.get("unread")).and_then(Value::as_bool) == Some(true),
    )
    .await
    .unwrap();
    assert_eq!(row.get("unread").and_then(Value::as_bool), Some(true));

    // The phone triages under the chat:write it was paired with; a read-only phone is refused.
    let phone_done = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &phone_cred,
            "phone-triage-test-0001",
            &json!({ "done": true, "ifRevision": 0 }),
        )
        .await;
    assert_eq!(phone_done.status, 200);
    let phone_done_body = phone_done.json();
    assert_eq!(phone_done_body.get("revision").and_then(Value::as_f64), Some(1.0));
    let done_at = phone_done_body.get("doneAt").and_then(Value::as_str).unwrap().to_owned();
    let summaries = client.get("/api/aiden/v1/chat-summaries", &phone_cred, &[]).await.json();
    let summary_done = summaries
        .get("summaries")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(&chat_id))
        .unwrap()
        .get("doneAt")
        .and_then(Value::as_str)
        .map(str::to_owned);
    assert_eq!(summary_done.as_deref(), Some(done_at.as_str()));

    let mut reader_issue = issue_input("Reader", DeviceType::Android, "test");
    reader_issue.capabilities = Some(vec![Capability::ServerRead, Capability::ChatRead]);
    let reader = host.registry().issue_device(reader_issue).await.unwrap();
    let refused = client
        .post(
            &format!("/api/aiden/v1/chats/{chat_id}/triage"),
            &reader.credential,
            "phone-triage-test-0002",
            &json!({ "pinned": true, "ifRevision": 1 }),
        )
        .await;
    assert_eq!(refused.status, 403);
    assert_eq!(
        refused.json().get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
        Some("capability_denied")
    );

    host.stop().await;
}

async fn host_issue(host: &TestServeHost, input: IssueDeviceInput) -> IssuedCredential {
    host.registry().issue_device(input).await.unwrap()
}

/// M-5: `CliRemoteServeHost::open()` wires `notice_poster` onto the real chat store so terminal
/// background subagent notices actually land in the target chat.
#[tokio::test(flavor = "multi_thread")]
async fn serve_host_delivers_background_subagent_notice_to_target_chat() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Audit background notice", "Background audit complete.");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    let device = host_issue(&host, issue_input("Phone", DeviceType::Iphone, "test")).await;
    let created = client
        .post(
            "/api/aiden/v1/chats",
            &device.credential,
            "create-bg-notice-0001",
            &json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID }),
        )
        .await;
    assert_eq!(created.status, 201);
    let chat_id = created.json().get("id").and_then(Value::as_str).unwrap().to_owned();

    let now_ms = SystemClock::new().now_ms();
    let authority = SubagentAuthorityV2 {
        version: 2,
        grant_id: "grant-notice-1".to_owned(),
        generation_id: "gen-notice-1".to_owned(),
        run_id: "run-notice-1".to_owned(),
        parent_run_id: None,
        tree_root_id: "run-notice-1".to_owned(),
        chat_id: chat_id.clone(),
        workspace_id: WORKSPACE_ID.to_owned(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-notice-1".to_owned(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".to_owned(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            deadline_ms: 30_000,
            max_turns: 4,
            max_tool_calls: 8,
            max_output_chars: 16_000,
            max_tokens: 64_000,
            max_launches: 1,
            max_depth: 1,
            max_active: 1,
            max_queued: 1,
            max_network_operations: 1,
        },
        authority_revision: 1,
        expires_at: now_ms + 300_000,
    };
    let snapshot = SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-notice-1".to_owned(),
        child_id: "child-notice-1".to_owned(),
        group_id: "grp-notice-1".to_owned(),
        chat_id: chat_id.clone(),
        workspace_id: WORKSPACE_ID.to_owned(),
        generation_id: "gen-notice-1".to_owned(),
        parent_run_id: None,
        retry_of_run_id: None,
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        role: SubagentRole::Scout,
        label: "Notice Scout".to_owned(),
        task_preview: "Audit background notice".to_owned(),
        provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
        model_id: E2E_MODEL_ID.to_owned(),
        thinking_level: None,
        model_selection: None,
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".to_owned()),
        started_at: now_ms,
        updated_at: now_ms,
        finished_at: None,
        revision: 1,
        authority_revision: 1,
        turns: 0,
        tools: 0,
        tokens: 0,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        usage: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        worktree_summary: None,
        workflow: None,
        can_resume_workflow: None,
    };

    host.background_subagents
        .launch(CliBackgroundLaunchInput {
            authority,
            snapshot,
            task: "Audit background notice".to_owned(),
            group_id: Some("grp-notice-1".to_owned()),
            output_schema: None,
            output_schema_digest: None,
            acceptance: None,
            acceptance_policy_digest: None,
            workspace_root: fixture.workspace.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();

    // Wait for the background run to finish and register its coalesced notice group, then flush
    // the group so we don't wait out the 10-second production coalesce window in the test.
    let notices = host.background_subagents.notices.as_ref().expect("CliRemoteServeHost must wire notice_poster");
    wait_until("background notice group queued", || async { notices.pending_group_count().await }, |n| *n >= 1).await;
    notices.flush_group(&chat_id, "grp-notice-1").await.unwrap();

    // Verify the background notice landed in the target chat in `host.chat_store`!
    let notice_msg = wait_until(
        "background notice posted into target chat",
        || async {
            host.chat_store
                .get(&chat_id)
                .ok()
                .flatten()
                .and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned())
                .unwrap_or_default()
                .into_iter()
                .find(|m| m.get("notice").is_some_and(|n| !n.is_null()))
        },
        Option::is_some,
    )
    .await
    .unwrap();

    assert_eq!(notice_msg.get("role").and_then(Value::as_str), Some("user"));
    assert_eq!(notice_msg.get("notice").and_then(|n| n.get("source")).and_then(Value::as_str), Some("subagent"));
    assert_eq!(notice_msg.get("notice").and_then(|n| n.get("tone")).and_then(Value::as_str), Some("success"));
    assert!(
        notice_msg.get("content").and_then(Value::as_str).unwrap_or("").contains("Background audit complete."),
        "notice text should include child report, got: {notice_msg:?}"
    );
    host.stop().await;
}

/// M-6: Bots capability catalog populates live MCP servers, live skills, and live web-search
/// availability, and `authorize_retained_bot_chat` authorizes valid retained Bot chats for progress
/// routes while denying unauthorized devices and invalid Bot chats.
#[tokio::test(flavor = "multi_thread")]
async fn serve_host_populates_live_bots_catalog_and_authorizes_retained_bot_chat_progress() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));

    // 1. Live MCP server in `<agent_dir>/aiden-mcp.json`.
    let mcp_script = fixture.root.path().join("bot-catalog-mcp.sh");
    std::fs::write(
        &mcp_script,
        concat!(
            "#!/bin/sh\n",
            "while IFS= read -r line; do\n",
            "  id=$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\n",
            "  case \"$line\" in\n",
            "    *'\"method\":\"initialize\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"linear-demo\",\"version\":\"1.0\"}}}\\n' \"$id\"\n",
            "      ;;\n",
            "    *'\"method\":\"tools/list\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"tools\":[{\"name\":\"list_issues\",\"description\":\"List issues\",\"inputSchema\":{\"type\":\"object\",\"properties\":{}}}]}}\\n' \"$id\"\n",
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
        // A list, as `storeFor` keeps it (packages/cli/src/mcp.ts:140-143).
        &json!([{
            "id": "linear-demo",
            "name": "Linear Demo",
            "transport": "stdio",
            "enabled": true,
            "command": mcp_script.to_string_lossy().as_ref(),
            "args": []
        }]),
    );

    // 2. Live global skill in `<agent_dir>/skills/triage-skill/SKILL.md`.
    let skill_dir = fixture.agent_dir.join("skills/triage-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: triage-skill\ndescription: Triage incoming alerts\n---\nAlways prioritize P0 alerts first.\n",
    )
    .unwrap();

    // 3. Web search enabled (fresh default anonymous Exa).
    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();

    // Issue a paired device with BotRead + TasksRead + ChatRead.
    let mut bot_reader_issue = issue_input("Bot Reader Phone", DeviceType::Iphone, "test");
    bot_reader_issue.accepts_bot_capabilities = true;
    bot_reader_issue.accepts_progress_capabilities = true;
    bot_reader_issue.capabilities =
        Some(vec![Capability::ServerRead, Capability::ChatRead, Capability::BotRead, Capability::TasksRead]);
    let bot_reader = host_issue(&host, bot_reader_issue).await;

    // Issue a paired device WITHOUT BotRead (only TasksRead + ChatRead).
    let mut no_bot_issue = issue_input("No Bot Phone", DeviceType::Iphone, "test");
    no_bot_issue.accepts_progress_capabilities = true;
    no_bot_issue.capabilities = Some(vec![Capability::ServerRead, Capability::ChatRead, Capability::TasksRead]);
    let no_bot_reader = host_issue(&host, no_bot_issue).await;

    // Fetch live Bot capability catalog and verify MCP servers, skills, and web search availability!
    let cat_resp = client.get("/api/aiden/v1/bot-capabilities", &bot_reader.credential, &[]).await;
    assert_eq!(cat_resp.status, 200, "catalog response: {}", String::from_utf8_lossy(&cat_resp.decoded()));
    let cat_body = cat_resp.json();
    let catalog = cat_body.get("catalog").unwrap_or(&cat_body);

    let connections = catalog.get("connections").and_then(Value::as_array).expect("connections array");
    assert!(
        connections.iter().any(|c| c.get("label").and_then(Value::as_str) == Some("Linear Demo")),
        "catalog must expose live MCP server from aiden-mcp.json, got: {connections:?}"
    );
    let skills = catalog.get("skills").and_then(Value::as_array).expect("skills array");
    assert!(
        skills.iter().any(|s| s.get("label").and_then(Value::as_str) == Some("triage-skill")),
        "catalog must expose live skill, got: {skills:?}"
    );
    let others = catalog.get("otherCapabilities").and_then(Value::as_array).expect("otherCapabilities array");
    let web_entry = others
        .iter()
        .find(|o| o.get("label").and_then(Value::as_str) == Some(BOT_WEB_SEARCH_CAPABILITY_LABEL))
        .expect("web capability entry");
    assert_eq!(
        web_entry.get("available").and_then(Value::as_bool),
        Some(true),
        "web search should be available by default: {web_entry:?}"
    );

    // Turning off web search in `web-search.json` flips catalog availability to `false`.
    write_json(&fixture.agent_dir.join("web-search.json"), &json!({ "enabled": false }));
    let cat_off = client.get("/api/aiden/v1/bot-capabilities", &bot_reader.credential, &[]).await.json();
    let cat_off_inner = cat_off.get("catalog").unwrap_or(&cat_off);
    let web_off = cat_off_inner
        .get("otherCapabilities")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|o| o.get("label").and_then(Value::as_str) == Some(BOT_WEB_SEARCH_CAPABILITY_LABEL))
        .unwrap();
    assert_eq!(
        web_off.get("available").and_then(Value::as_bool),
        Some(false),
        "web search should reflect disabled web-search.json: {web_off:?}"
    );

    // Create a real Bot + retained Bot chat via `host.bot_application`, then verify
    // `authorize_retained_bot_chat` admits `GET /chats/{botChatId}/tasks` for the Bot-authorized device!
    let (_bot_id, bot_chat_id) = {
        let app = host.bot_application.clone();
        let cap_store = std::sync::Arc::clone(&host.bot_capability_store);
        tokio::task::spawn_blocking(move || {
            app.initialize().unwrap();
            let ack = serde_json::json!({
                "version": BOT_FULL_ACCESS_NOTICE_VERSION,
                "decision": "continue_full",
                "confirmedForeground": true,
            });
            cap_store.acknowledge_notice(CLI_BOT_OWNER_AUDIENCE_ID, &ack, None, false).unwrap();
            let bot = app
                .create_bot(CreateBotApplicationInput {
                    audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                    bot_id: None,
                    bot: BotCreateInput {
                        name: "Progress Bot".to_owned(),
                        instructions: "Track tasks.".to_owned(),
                        description: None,
                        avatar: BotAvatarAppearance::default(),
                    },
                    access: None,
                    grant_full_web_search: false,
                    preset_id: None,
                    source: None,
                })
                .unwrap();
            let chat = app
                .create_chat(&CreateBotChatInput {
                    audience_id: CLI_BOT_OWNER_AUDIENCE_ID.to_owned(),
                    bot_id: bot.id.clone(),
                    provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
                    model: Some(E2E_MODEL_ID.to_owned()),
                    chat_id: None,
                    assert_current: None,
                })
                .unwrap();
            (bot.id, chat.id)
        })
        .await
        .unwrap()
    };

    // Device WITH `bot:read` + `tasks:read` is authorized to read retained Bot chat progress!
    let allowed = client.get(&format!("/api/aiden/v1/chats/{bot_chat_id}/tasks"), &bot_reader.credential, &[]).await;
    assert_eq!(allowed.status, 200, "retained bot chat tasks: {}", String::from_utf8_lossy(&allowed.decoded()));

    // Device WITHOUT `bot:read` is refused (404).
    let denied = client.get(&format!("/api/aiden/v1/chats/{bot_chat_id}/tasks"), &no_bot_reader.credential, &[]).await;
    assert_eq!(denied.status, 404, "device without bot:read must be denied");

    // A chat tagged with a nonexistent Bot is refused (404) even for a device holding `bot:read`.
    let forged = host
        .chat_store
        .create(aiden_chats::store::NewChat {
            id: Some("chat-forged-bot".to_owned()),
            title: Some("Forged".to_owned()),
            bot_id: Some("bot-does-not-exist".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let forged_id = forged.get("id").and_then(Value::as_str).unwrap();
    let forged_resp = client.get(&format!("/api/aiden/v1/chats/{forged_id}/tasks"), &bot_reader.credential, &[]).await;
    assert_eq!(forged_resp.status, 404, "forged bot chat must be denied");

    host.stop().await;
}

/// rust-only: `remote.ts` `listBots` and `botSignals`: a desktop paired to a server lists its Bots
/// in the sidebar, and a Bot's reply reaches the open feed.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_desktop_sees_the_servers_bots_and_hears_when_one_replies() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "What is due today?", "Two invoices are due today.");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (host, _) = start_host(&fixture, false, EnvSnapshot::default()).await;
    host.bots.acknowledge_notice(true).unwrap();
    let bot = host
        .bots
        .create_bot(&serde_json::json!({
            "name": "Ledger",
            "instructions": "Keep the books.",
            "providerId": LM_STUDIO_PROVIDER_ID,
            "model": E2E_MODEL_ID,
        }))
        .await
        .unwrap();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    host.bots.command(&["enable-durable".to_owned()]).await.unwrap();
    host.stop().await;

    let (host, client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let client = client.unwrap();
    let mut issue = issue_input("Test Mac", DeviceType::Mac, "test");
    let mut capabilities = legacy_and_host_caps();
    capabilities.push(Capability::BotRead);
    issue.capabilities = Some(capabilities);
    issue.accepts_bot_capabilities = true;
    issue.accepts_progress_capabilities = true;
    let mac = host_issue(&host, issue).await;
    let feed = client.open_sse("/api/aiden/v1/host/events", &mac.credential).await;
    wait_until(
        "the Bot in the feed's snapshot",
        || async {
            parse_sse_frames(&feed.text()).into_iter().any(|frame| {
                let bots = frame.get("payload").and_then(|payload| payload.get("bots")).and_then(Value::as_array);
                frame.get("type").and_then(Value::as_str) == Some("snapshot")
                    && bots.is_some_and(|bots| {
                        bots.iter().any(|bot| {
                            bot.get("id").and_then(Value::as_str) == Some(&bot_id)
                                && bot.get("name").and_then(Value::as_str) == Some("Ledger")
                                && bot.get("lastReplyAt").is_none()
                        })
                    })
            })
        },
        |found| *found,
    )
    .await;

    let message = fixture.agent_dir.join("message.json");
    write_json(&message, &json!({ "text": "What is due today?", "requestId": "11111111-2222-4333-8444-555555555555" }));
    let send = ["send".to_owned(), bot_id.clone(), message.to_string_lossy().into_owned()];
    host.bots.command(&send).await.unwrap();
    wait_until(
        "the Bot's reply in the feed",
        || async {
            parse_sse_frames(&feed.text()).into_iter().any(|frame| {
                let bot = aiden_json::to_string(&frame);
                frame.get("type").and_then(Value::as_str) == Some("bot.upsert")
                    && bot.contains(&bot_id)
                    && bot.contains("Two invoices are due today.")
                    && bot.contains("lastReplyAt")
            })
        },
        |found| *found,
    )
    .await;
    drop(feed);
    host.stop().await;
}
