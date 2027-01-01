//! rust-only: a paired phone approves the approval request of a run the desktop window started
//! (`POST /runs/{runId}/approvals/{approvalId}/respond`, TS `approveAsHost` behind
//! `AidenRemoteHostRunService`). The window's run continues, its card leaves, and the answer is
//! journaled like the window's own.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::process::Command;

use aiden_chat_orchestration::host_runs::HostRunState;
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value};

const API: &str = "/api/aiden/v1";
const PROMPT: &str = "Clean up the build folder";
const FINAL: &str = "Cleaned the build folder.";

/// One request; returns the HTTP status and the body.
fn request(url: &str, method: &str, headers: &[(String, String)], body: Option<&str>) -> (u16, String) {
    let mut command = Command::new("curl");
    command.args(["-s", "-k", "--max-time", "30", "-X", method, "-w", "\n%{http_code}"]);
    for (name, value) in headers {
        command.arg("-H").arg(format!("{name}: {value}"));
    }
    if let Some(body) = body {
        command.args(["--data-binary", body]);
    }
    command.arg(url);
    let output = command.output().expect("curl runs");
    assert!(output.status.success(), "curl {method} {url} failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').expect("curl writes the status last");
    (status.trim().parse().expect("numeric status"), body.to_owned())
}

pub(crate) fn authenticated(credential: &str) -> Vec<(String, String)> {
    vec![
        ("authorization".to_owned(), format!("Bearer {credential}")),
        ("aiden-protocol-version".to_owned(), "1".to_owned()),
    ]
}

pub(crate) fn get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "GET", &authenticated(credential), None);
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

pub(crate) fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
    let mut headers = authenticated(credential);
    headers.push(("content-type".to_owned(), "application/json".to_owned()));
    if !key.is_empty() {
        headers.push(("idempotency-key".to_owned(), key.to_owned()));
    }
    let (status, text) =
        request(&format!("https://127.0.0.1:{port}{API}{path}"), "POST", &headers, Some(&aiden_json::to_string(body)));
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The desktop with an Ask workspace, Remote Access on (loopback only) and a paired phone.
pub(crate) fn launch_and_pair() -> (AppHarness, u32, String) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_workspace_permission("ask")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    pair(app)
}

/// Turns Remote Access on and pairs a test phone that may control runs.
pub(crate) fn pair(mut app: AppHarness) -> (AppHarness, u32, String) {
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload.get("bootstrap").map(|bootstrap| text(bootstrap, "secret").to_owned()).unwrap_or_default();
    });
    let mut exchange = Object::new();
    exchange.insert("secret", secret.as_str().into());
    exchange.insert("deviceName", "Test phone".into());
    exchange.insert("deviceType", "iphone".into());
    exchange.insert("clientVersion", "1.0".into());
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = text(&paired, "credential").to_owned();
    // A phone earns the run controls through `/device/capabilities` (runs:* only).
    let (status, negotiated) = post(
        port,
        "/device/capabilities",
        &credential,
        "negotiate-key-runs0001",
        &aiden_json::json!({"accepts": ["runs:control", "runs:observe"]}),
    );
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
    (app, port, credential)
}

/// A `run_command` the Ask workspace parks on an approval.
fn command_scenario(prompt: &str, final_text: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("sleep 0.2"));
    arguments.insert("description", Value::from("Clean the build folder"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
        final_text: final_text.to_owned(),
    }
}

fn chat_texts(app: &AppHarness, chat_id: &str) -> Vec<String> {
    app.state()
        .services
        .chats
        .get(chat_id)
        .expect("the chat store reads")
        .and_then(|chat| chat.get("messages").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|message| message.get("content").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

// a paired phone approves a run the desktop window started
#[test]
fn a_paired_phone_approves_the_windows_run_and_it_continues() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential) = launch_and_pair();
    let run = app.provider.enqueue_tool_scenario(command_scenario(PROMPT, FINAL)).expect("scenario");
    app.send(PROMPT);
    app.wait_until("the window's approval card", |app| app.button("Allow once").is_some());
    let chat_id = app.state().open_chat_id().map(str::to_owned).expect("the running chat");

    // The Remote journal has the window run and its pending approval.
    let summary = app
        .state()
        .services
        .host_runs
        .list()
        .into_iter()
        .find(|run| run.chat_id == chat_id && !run.pending_approval_ids.is_empty())
        .expect("the window run waits on its approval");
    assert_eq!(summary.state, HostRunState::NeedsApproval);
    let run_id = summary.run_id.clone();
    let approval_id = summary.pending_approval_ids[0].clone();

    // The phone is told the chat needs an approval.
    let (status, summaries) = get(port, "/chat-summaries?limit=100", &credential);
    assert_eq!(status, 200, "chat summaries: {summaries:?}");
    let row = summaries
        .get("summaries")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|row| text(row, "id") == chat_id))
        .expect("the window's chat is listed for the phone");
    assert_eq!(row.get("rowState").and_then(Value::as_str), Some("needs_approval"), "{row:?}");

    // The phone's answer goes through the run controls (`approveAsHost`).
    let (status, answered) = post(
        port,
        &format!("/runs/{run_id}/approvals/{approval_id}/respond"),
        &credential,
        "approval-answer-key-0001",
        &aiden_json::json!({"decision": "allow"}),
    );
    assert_eq!(status, 200, "respond: {answered:?}");
    assert_eq!(text(&answered, "decision"), "allow");
    assert_eq!(text(&answered, "approvalId"), approval_id);

    app.wait_until("the window's run continues after the phone's answer", |_| run.state().completed);
    assert!(run.state().error.is_none(), "{:?}", run.state().error);
    let results: String = run.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect();
    assert!(!results.contains("denied"), "the phone allowed the command: {results}");
    app.wait_until("the window's card leaves", |app| app.button("Allow once").is_none());
    app.wait_until("the reply lands in the chat", |app| chat_texts(app, &chat_id).iter().any(|text| text == FINAL));

    // The approval is settled: another answer with a fresh key finds no live card.
    let (status, lost) = post(
        port,
        &format!("/runs/{run_id}/approvals/{approval_id}/respond"),
        &credential,
        "approval-answer-key-0002",
        &aiden_json::json!({"decision": "allow"}),
    );
    assert_eq!(status, 409, "the card is gone: {lost:?}");
}
