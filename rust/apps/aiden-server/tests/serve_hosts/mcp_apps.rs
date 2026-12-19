//! port-of: packages/cli/tests/mcp-apps.test.mjs

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;

use aiden_core::EnvSnapshot;
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_mcp_server::{AidenMcpAccessLevel, AidenMcpAppProjection, AidenMcpServerProblem, AidenMcpServerStatus};
use aiden_remote_host::state::DeviceType;
use aiden_server::serve_hosts::{
    CLI_APPS_TOKEN_STDERR_WARNING, CLI_MCP_PROVENANCE_FILE, CliAppConnection, cli_aiden_mcp_client_snippets,
    cli_apps_command_via_socket, cli_daemon_control_socket_path, render_app_connection,
};

use crate::support::{
    HOST_ANALYTICS_LOCK as ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, enqueue_text, fake_provider, issue_input,
    mcp_call_tool, mcp_post, mcp_tool_names, start_host, wait_until,
};

/// ts: aiden serve keeps /mcp off until an app is connected, then the app runs a chat until it is disconnected
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_keeps_mcp_off_until_an_app_is_connected_then_the_app_runs_a_chat_until_it_is_disconnected() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Say hello", "Hello from the server");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let (first, _client) = start_host(&fixture, false, EnvSnapshot::default()).await;

    // Control socket exists with private 0o600 permissions, and `cli_apps_command_via_socket`
    // dispatches real IPC commands to the running daemon.
    let sock_path = cli_daemon_control_socket_path(&fixture.agent_dir);
    let sock_mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(sock_mode, 0o600, "control socket must be 0o600");

    // Off by default: no listener, nothing saved, no app.
    let before = cli_apps_command_via_socket(&fixture.agent_dir, &["list"], false).await.unwrap().json;
    assert_eq!(before["server"]["enabled"], false);
    assert_eq!(before["server"]["running"], false);
    assert!(before["server"].get("url").is_none());
    assert_eq!(before["apps"].as_array().unwrap().len(), 0);

    // Connecting an app turns /mcp on and warns on stderr to keep the token out of logs when non-TTY.
    let connected_out = cli_apps_command_via_socket(
        &fixture.agent_dir,
        &["connect", "Claude", "Code", "--access", "supervised"],
        false,
    )
    .await
    .unwrap();
    assert!(connected_out.stderr.contains("token") && connected_out.stderr.contains("keep it out of logs"));
    let connected = connected_out.json;
    assert_eq!(connected["app"]["name"], "Claude Code");
    assert_eq!(connected["app"]["access"], "supervised");
    let token = connected["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 43);
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    assert_eq!(connected["server"]["running"], true);
    let url = connected["server"]["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/mcp"), "{url}");
    assert!(fixture.log_text().contains("Aiden Remote listening"));

    // TTY stdout omits the non-TTY stderr token warning (Finding #36).
    let tty_out = first.apps_with_tty(&["connect", "TTY Client"], true).await.unwrap();
    assert!(
        !tty_out.stderr.contains(CLI_APPS_TOKEN_STDERR_WARNING),
        "TTY stdout must omit stderr token warning: {}",
        tty_out.stderr
    );
    let tty_id = tty_out.json["app"]["id"].as_str().unwrap().to_owned();
    cli_apps_command_via_socket(&fixture.agent_dir, &["revoke", &tty_id], false).await.unwrap();

    // The token is what admits an app; nothing else does.
    assert_eq!(mcp_post(&url, None, "tools/list", serde_json::json!({})).await.unwrap().0, 401);
    let wrong = "x".repeat(43);
    assert_eq!(mcp_post(&url, Some(&wrong), "tools/list", serde_json::json!({})).await.unwrap().0, 401);

    // Supervised can start chats; a Read app sees only the reading tools.
    let supervised_tools = mcp_tool_names(&url, &token).await;
    assert!(supervised_tools.iter().any(|n| n == "aiden_chat_start"), "{supervised_tools:?}");
    let refused = first.apps(&["connect", "Codex", "--access", "admin"]).await.unwrap_err();
    assert!(refused.contains("read or supervised"), "{refused}");
    let reader = first.apps(&["connect", "Codex"]).await.unwrap().json;
    assert_eq!(reader["app"]["access"], "read");
    let reader_token = reader["token"].as_str().unwrap().to_owned();
    let read_tools = mcp_tool_names(&url, &reader_token).await;
    assert!(read_tools.iter().any(|n| n == "aiden_chat_read"), "{read_tools:?}");
    assert!(!read_tools.iter().any(|n| n == "aiden_chat_start"), "{read_tools:?}");
    assert!(read_tools.iter().all(|name| supervised_tools.contains(name)));

    // A chat started by the app runs on the server's model and reads back.
    let workspaces = mcp_call_tool(&url, &token, "aiden_workspace_list", serde_json::json!({})).await;
    assert!(workspaces.to_string().contains(WORKSPACE_ID), "{workspaces}");
    let started = mcp_call_tool(
        &url,
        &token,
        "aiden_chat_start",
        serde_json::json!({
            "clientRequestId": "mcp-apps-test-0001",
            "workspaceId": WORKSPACE_ID,
            "text": "Say hello",
            "providerId": LM_STUDIO_PROVIDER_ID,
            "modelId": E2E_MODEL_ID,
        }),
    )
    .await;
    let chat_id = started["chatId"].as_str().unwrap().to_owned();
    let run_id = started["runId"].as_str().unwrap().to_owned();
    let mut run = serde_json::json!({ "state": "running" });
    for _ in 0..10 {
        if run["state"] != "running" {
            break;
        }
        run = mcp_call_tool(
            &url,
            &token,
            "aiden_chat_wait",
            serde_json::json!({ "chatId": chat_id, "runId": run_id, "timeoutSeconds": 10 }),
        )
        .await;
    }
    assert_eq!(run["state"], "done", "{run}");
    let transcript = mcp_call_tool(&url, &token, "aiden_chat_read", serde_json::json!({ "chatId": chat_id })).await;
    assert!(transcript.to_string().contains("Hello from the server"), "{transcript}");

    // The server notes, on this computer only, which app started the chat.
    let prov_raw = std::fs::read_to_string(fixture.agent_dir.join(CLI_MCP_PROVENANCE_FILE)).unwrap();
    let prov: serde_json::Value = serde_json::from_str(&prov_raw).unwrap();
    let entries: Vec<_> = prov["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["chatId"].as_str().unwrap(), e["appId"].as_str().unwrap(), e["name"].as_str().unwrap()))
        .collect();
    assert_eq!(entries, vec![(chat_id.as_str(), connected["app"]["id"].as_str().unwrap(), "Claude Code")]);

    // Disconnecting ends that token at once; the other app keeps working.
    let app_id = connected["app"]["id"].as_str().unwrap().to_owned();
    let reader_id = reader["app"]["id"].as_str().unwrap().to_owned();
    let revoked = cli_apps_command_via_socket(&fixture.agent_dir, &["revoke", &app_id], false).await.unwrap().json;
    assert_eq!(revoked, serde_json::json!({ "revoked": true }));
    assert_eq!(mcp_post(&url, Some(&token), "tools/list", serde_json::json!({})).await.unwrap().0, 401);
    assert!(!mcp_tool_names(&url, &reader_token).await.is_empty());
    let listed = cli_apps_command_via_socket(&fixture.agent_dir, &["list"], false).await.unwrap().json;
    let apps = listed["apps"].as_array().unwrap();
    assert!(apps.iter().find(|a| a["id"] == app_id).unwrap().get("revokedAt").is_some());
    assert!(apps.iter().find(|a| a["id"] == reader_id).unwrap().get("revokedAt").is_none());

    // Off closes the listener; the saved port comes back with it.
    let off = cli_apps_command_via_socket(&fixture.agent_dir, &["off"], false).await.unwrap().json;
    assert_eq!(off["running"], false);
    assert!(mcp_post(&url, Some(&reader_token), "tools/list", serde_json::json!({})).await.is_err());
    let on = cli_apps_command_via_socket(&fixture.agent_dir, &["on"], false).await.unwrap().json;
    assert_eq!(on["url"], url);
    assert!(!mcp_tool_names(&url, &reader_token).await.is_empty());

    // A restarted server opens the same URL, so a configured app keeps working.
    first.stop().await;
    let (second, _client2) = start_host(&fixture, false, EnvSnapshot::default()).await;
    assert!(fixture.log_text().contains(&format!("Aiden MCP server listening at {url}")));
    assert!(!mcp_tool_names(&url, &reader_token).await.is_empty());
    second.stop().await;
}

/// ts: aiden serve counts a connected app and the chat it starts, and the admin command sends nothing
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_counts_a_connected_app_and_the_chat_it_starts_and_the_admin_command_sends_nothing() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    enqueue_text(&provider, "Say hello", "Hello from the server");
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    std::fs::write(
        fixture.agent_dir.join("aiden-analytics.json"),
        r#"{"enabled":true,"noticeShownAt":"2026-11-01T00:00:00.000Z"}"#,
    )
    .unwrap();
    let env = EnvSnapshot::from_pairs([("AIDEN_ANALYTICS_DEBUG".to_owned(), "1".to_owned())]);
    let (host, _client) = start_host(&fixture, false, env).await;

    let sent = |event: &str| -> Vec<String> {
        let prefix = format!("[analytics debug] {event} ");
        fixture.log_text().lines().filter(|line| line.starts_with(&prefix)).map(str::to_owned).collect()
    };

    let connect_out = host.apps(&["connect", "Claude", "Code", "--access", "supervised"]).await.unwrap();
    assert!(!connect_out.stderr.contains("analytics debug"));
    let connected = connect_out.json;
    let connected_lines =
        wait_until("mcp_app_connected", || async { sent("mcp_app_connected") }, |lines| !lines.is_empty()).await;
    assert!(connected_lines[0].contains(r#""access":"supervised""#), "{}", connected_lines[0]);
    assert!(connected_lines[0].contains(r#""surface":"server""#), "{}", connected_lines[0]);

    let url = connected["server"]["url"].as_str().unwrap().to_owned();
    let token = connected["token"].as_str().unwrap().to_owned();
    let app_id = connected["app"]["id"].as_str().unwrap().to_owned();
    let args = serde_json::json!({
        "clientRequestId": "mcp-apps-analytics-0001",
        "workspaceId": WORKSPACE_ID,
        "text": "Say hello privately",
        "providerId": LM_STUDIO_PROVIDER_ID,
        "modelId": E2E_MODEL_ID,
    });
    let started = mcp_call_tool(&url, &token, "aiden_chat_start", args.clone()).await;
    // Retrying the same request returns the same chat without double-counting.
    assert_eq!(mcp_call_tool(&url, &token, "aiden_chat_start", args).await, started);
    let chat_id = started["chatId"].as_str().unwrap().to_owned();
    let run_id = started["runId"].as_str().unwrap().to_owned();
    let mut run = serde_json::json!({ "state": "running" });
    for _ in 0..10 {
        if run["state"] != "running" {
            break;
        }
        run = mcp_call_tool(
            &url,
            &token,
            "aiden_chat_wait",
            serde_json::json!({ "chatId": chat_id, "runId": run_id, "timeoutSeconds": 10 }),
        )
        .await;
    }
    assert_eq!(run["state"], "done", "{run}");
    wait_until("mcp_chat_started", || async { sent("mcp_chat_started") }, |lines| !lines.is_empty()).await;

    // Disconnecting sends nothing; next connect is counted with access "read".
    host.apps(&["revoke", &app_id]).await.unwrap();
    host.apps(&["connect", "Codex"]).await.unwrap();
    let connects =
        wait_until("2 mcp_app_connected", || async { sent("mcp_app_connected") }, |lines| lines.len() >= 2).await;

    let started_events = sent("mcp_chat_started");
    assert_eq!(started_events.len(), 1);
    assert!(started_events[0].contains(r#""model_choice":"chosen""#), "{}", started_events[0]);
    assert!(connects[1].contains(r#""access":"read""#), "{}", connects[1]);

    // An app's chat is not a person's chat, and a disconnect is not reported.
    for event in ["chat_created", "chat_message_sent", "mcp_app_revoked"] {
        assert!(sent(event).is_empty(), "{event} should not be sent");
    }
    let reports: String =
        fixture.log_text().lines().filter(|line| line.starts_with("[analytics debug] ")).collect::<Vec<_>>().join("\n");
    let workspace_path = fixture.workspace.to_string_lossy().into_owned();
    for secret in [
        "Claude Code",
        "Codex",
        "Say hello",
        token.as_str(),
        app_id.as_str(),
        chat_id.as_str(),
        WORKSPACE_ID,
        workspace_path.as_str(),
        LM_STUDIO_PROVIDER_ID,
    ] {
        assert!(!reports.contains(secret), "analytics leaked secret {secret}: {reports}");
    }
    host.stop().await;
}

/// ts: aiden apps refuses what it cannot do, and never disconnects a phone
#[tokio::test(flavor = "multi_thread")]
async fn aiden_apps_refuses_what_it_cannot_do_and_never_disconnects_a_phone() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    let (host, _client) = start_host(&fixture, false, EnvSnapshot::default()).await;

    let long_ascii = "x".repeat(81);
    let long_emoji = "\u{1F916}".repeat(81);
    let bad_cases: Vec<(Vec<&str>, &str)> = vec![
        (vec!["connect"], "Name the app"),
        (vec!["connect", "Claude", "--access", "admin"], "read or supervised"),
        (vec!["connect", &long_ascii], "at most 80"),
        (vec!["connect", &long_emoji], "at most 80"),
        (vec!["connect", "Claude", "--scope", "user"], "Usage: apps"),
        (vec!["revoke", "dev_unknown"], "No connected app"),
        (vec!["rename"], "Usage: apps"),
    ];
    for (args, expected) in bad_cases {
        let err = host.apps(&args).await.unwrap_err();
        assert!(err.contains(expected), "{args:?}: expected `{expected}` in `{err}`");
    }

    // A refused connect turned nothing on and connected nothing.
    let listed = host.apps(&["list"]).await.unwrap().json;
    assert_eq!(listed["server"]["enabled"], false);
    assert_eq!(listed["server"]["running"], false);
    assert_eq!(listed["apps"].as_array().unwrap().len(), 0);

    // A phone's id is not an app's, so `aiden apps revoke` leaves it paired.
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let err = host.apps(&["revoke", &phone.device.id]).await.unwrap_err();
    assert!(err.contains("No connected app"), "{err}");
    let devices = host.registry().list_devices().await.unwrap();
    assert!(devices.iter().find(|d| d.id == phone.device.id).unwrap().revoked_at.is_none());

    // `aiden apps list` shows only the apps, never the phone; 80 emoji is an 80-character name.
    let app = host.apps(&["connect", "Codex"]).await.unwrap().json;
    let app_url = app["server"]["url"].as_str().unwrap();
    assert!(app_url.starts_with("http://127.0.0.1:") && app_url.ends_with("/mcp"));
    let robots = "\u{1F916}".repeat(80);
    let emoji = host.apps(&["connect", &robots]).await.unwrap().json;
    assert_eq!(emoji["app"]["name"], robots);
    let mut ids: Vec<String> = host.apps(&["list"]).await.unwrap().json["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    let mut expected_ids =
        vec![app["app"]["id"].as_str().unwrap().to_owned(), emoji["app"]["id"].as_str().unwrap().to_owned()];
    expected_ids.sort();
    assert_eq!(ids, expected_ids);
    host.stop().await;
}

/// ts: aiden apps revoke disconnects an app while Bot storage waits for repair
#[tokio::test(flavor = "multi_thread")]
async fn aiden_apps_revoke_disconnects_an_app_while_bot_storage_waits_for_repair() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    let (host, _client) = start_host(&fixture, false, EnvSnapshot::default()).await;
    let app = host.apps(&["connect", "Codex"]).await.unwrap().json;
    let url = app["server"]["url"].as_str().unwrap().to_owned();
    let token = app["token"].as_str().unwrap().to_owned();
    let app_id = app["app"]["id"].as_str().unwrap().to_owned();
    assert_eq!(mcp_post(&url, Some(&token), "tools/list", serde_json::json!({})).await.unwrap().0, 200);

    // A damaged rollback checkpoint leaves Bot access unavailable until repaired.
    std::fs::write(fixture.agent_dir.join("bot-service").join("bot-capability-state-head.json"), "{}").unwrap();
    let bot_err = host.revoke_bot_notice_audience("dev_probe").unwrap_err();
    assert!(bot_err.is_unavailable(), "expected BotCapabilityUnavailableError, got {bot_err:?}");

    assert_eq!(
        cli_apps_command_via_socket(&fixture.agent_dir, &["revoke", &app_id], false).await.unwrap().json,
        serde_json::json!({ "revoked": true })
    );
    assert!(
        fixture.log_text().contains("Bot storage needs repair"),
        "expected Bot-repair warning line in logs: {}",
        fixture.log_text()
    );
    assert_eq!(mcp_post(&url, Some(&token), "tools/list", serde_json::json!({})).await.unwrap().0, 401);
    let listed = cli_apps_command_via_socket(&fixture.agent_dir, &["list"], false).await.unwrap().json;
    assert!(listed["apps"].as_array().unwrap().iter().find(|a| a["id"] == app_id).unwrap().get("revokedAt").is_some());
    host.stop().await;
}

/// Damaged `aiden-analytics.json` must NOT flip analytics to enabled (Findings #11 & #16).
#[tokio::test(flavor = "multi_thread")]
async fn damaged_analytics_state_file_does_not_enable_analytics() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    std::fs::write(fixture.agent_dir.join("aiden-analytics.json"), "{not-valid-json").unwrap();
    let env = EnvSnapshot::from_pairs([("AIDEN_ANALYTICS_DEBUG".to_owned(), "1".to_owned())]);
    let (host, _client) = start_host(&fixture, false, env).await;
    host.apps(&["connect", "Codex"]).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !fixture.log_text().contains("[analytics debug] mcp_app_connected"),
        "damaged analytics state must not emit analytics: {}",
        fixture.log_text()
    );
    host.stop().await;
}

/// ts: two apps set up in one shell profile each connect with their own token
#[test]
fn two_apps_set_up_in_one_shell_profile_each_connect_with_their_own_token() {
    let url = "http://127.0.0.1:49500/mcp";
    let entries = [
        ("device_k3j9qxa1", "Claude Code", "a".repeat(43)),
        ("device_p7qd2mb2", "Claude Code", "b".repeat(43)),
        ("device_zz81aa03", "Codex", "c".repeat(43)),
    ];
    let snippets: Vec<_> =
        entries.iter().map(|(id, name, tok)| cli_aiden_mcp_client_snippets(url, tok, id, name)).collect();
    let mut script = vec![
        r#"claude() { while [ "$1" != --header ]; do shift; done; eval "printf '%s\n' \"$2\""; }"#.to_owned(),
        r#"codex() { while [ "$1" != --bearer-token-env-var ]; do shift; done; eval "printf 'Authorization: Bearer %s\n' \"\$$2\""; }"#.to_owned(),
    ];
    for s in &snippets {
        script.push(s.environment.clone());
    }
    for s in &snippets {
        script.push(s.claude.clone());
        script.push(s.codex.clone());
    }
    let output = Command::new("/bin/sh").args(["-c", &script.join("\n")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let lines: Vec<String> = String::from_utf8(output.stdout).unwrap().trim().lines().map(str::to_owned).collect();
    let expected: Vec<String> = entries
        .iter()
        .flat_map(|(_, _, tok)| [format!("Authorization: Bearer {tok}"), format!("Authorization: Bearer {tok}")])
        .collect();
    assert_eq!(lines, expected);
}

/// ts: aiden serve --no-remote has no /mcp, and aiden apps says how to get it
#[tokio::test(flavor = "multi_thread")]
async fn aiden_serve_no_remote_has_no_mcp_and_aiden_apps_says_how_to_get_it() {
    let _guard = ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    let (host, client) = start_host(&fixture, true, EnvSnapshot::default()).await;
    assert!(client.is_none());
    let err = cli_apps_command_via_socket(&fixture.agent_dir, &["list"], false).await.unwrap_err();
    assert!(err.contains("without --no-remote"), "{err}");
    host.stop().await;
}

/// ts: the Claude Code and Codex commands keep the token out of their config files
#[test]
fn the_claude_code_and_codex_commands_keep_the_token_out_of_their_config_files() {
    let url = "http://127.0.0.1:49500/mcp";
    let token = "t".repeat(43);
    let snippets = cli_aiden_mcp_client_snippets(url, &token, "dev_1", "Claude Code");
    for command in [&snippets.claude, &snippets.codex] {
        assert!(command.contains(url), "{command}");
        assert!(!command.contains(&token), "{command}");
    }
    // A server that could not start gives no commands to copy, only the way to retry.
    let blocked = render_app_connection(&CliAppConnection {
        token: token.clone(),
        app: AidenMcpAppProjection {
            id: "dev_1".to_owned(),
            name: "Claude Code".to_owned(),
            access: AidenMcpAccessLevel::Read,
            created_at: 0,
            last_seen_at: 0,
            revoked_at: None,
        },
        server: AidenMcpServerStatus {
            supported: true,
            enabled: true,
            running: false,
            port: Some(49_500),
            url: None,
            problem: Some(AidenMcpServerProblem::PortInUse),
        },
    });
    assert!(!blocked.contains("claude mcp add"), "{blocked}");
    assert!(blocked.contains("aiden apps on"), "{blocked}");
    assert_eq!(blocked.matches(&token).count(), 1, "the token is shown once");
}
