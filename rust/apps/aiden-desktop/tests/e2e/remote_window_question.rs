//! port-of: renderer/main/chat-transition.test.tsx
//!
//! The chat-transition case about a phone's pending question, through the real desktop-hosted
//! Remote: a paired phone starts a turn whose `ask_user_question` is published to the phone and
//! pushed to the open window (`remote:approval-changed` → `remote:getPendingQuestion`, shown with
//! `source: "remote"`); opening the chat reads nothing from Remote before that push. The window's
//! answer settles the phone's question with host authority (`remote:respondQuestionFromHost`).
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};

const API: &str = "/api/aiden/v1";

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

/// An authenticated GET.
fn get(port: u32, path: &str, credential: &str) -> (u16, Value) {
    let (status, body) = request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "GET",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
        ],
        None,
    );
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
}

/// An authenticated JSON POST with an idempotency key.
pub(crate) fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
    let (status, text) = request(
        &format!("https://127.0.0.1:{port}{API}{path}"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("idempotency-key".to_owned(), key.to_owned()),
        ],
        Some(&aiden_json::to_string(body)),
    );
    (status, aiden_json::parse(text.trim()).unwrap_or(Value::Null))
}

/// Reads the event stream until its terminal event and returns everything it saw.
pub(crate) fn stream_until_end(port: u32, stream: &str, credential: &str) -> String {
    let mut child = Command::new("curl")
        .args([
            "-s",
            "-N",
            "-k",
            "--max-time",
            "30",
            "-H",
            &format!("authorization: Bearer {credential}"),
            "-H",
            "aiden-protocol-version: 1",
            "-H",
            "accept: text/event-stream",
            &format!("https://127.0.0.1:{port}{API}/streams/{stream}/events"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("curl runs");
    let stdout = child.stdout.take().expect("curl stdout");
    let mut text = String::new();
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        text.push_str(&line);
        text.push('\n');
        if text.contains("\"type\":\"done\"")
            || text.contains("\"type\":\"error\"")
            || text.contains("\"type\":\"cancelled\"")
        {
            break;
        }
    }
    child.kill().ok();
    child.wait().ok();
    text
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The desktop with one workspace, onboarded, Remote Access on (loopback only) and a phone paired
/// through a real pairing window. Returns `(port, credential, device id)`.
pub(crate) fn launch_and_pair(accepts_progress: bool) -> (AppHarness, u32, String, String) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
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
    if accepts_progress {
        exchange.insert("acceptsProgressCapabilities", true.into());
    }
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = text(&paired, "credential").to_owned();
    let device_id = text(&paired, "deviceId").to_owned();
    assert!(!credential.is_empty() && !device_id.is_empty(), "pairing issues a device and credential");
    (app, port, credential, device_id)
}

/// A phone-created chat in the seeded workspace.
pub(crate) fn create_chat(port: u32, credential: &str) -> String {
    let (status, workspaces) = get(port, "/workspaces", credential);
    assert_eq!(status, 200, "workspaces: {workspaces:?}");
    let workspace_id = workspaces
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .map(|workspace| text(workspace, "id").to_owned())
        .expect("the seeded workspace is listed");
    let (status, created) =
        post(port, "/chats", credential, "chat-create-key-000002", &json!({"workspaceId": workspace_id.as_str()}));
    assert_eq!(status, 201, "create chat: {created:?}");
    text(&created, "id").to_owned()
}

/// Scripts the fake provider to ask one `ask_user_question` for `prompt`, then answer `reply`.
fn script_question(
    app: &AppHarness,
    prompt: &str,
    question: &str,
    reply: &str,
) -> aiden_fake_provider::ToolScenarioHandle {
    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": question,
            "header": "Format",
            "options": [
                { "label": "JSON", "description": "Structured JSON output." },
                { "label": "YAML", "description": "Human-friendly YAML." }
            ]
        }]),
    );
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: reply.to_owned(),
        })
        .expect("enqueue ask_user_question scenario")
}

/// ts: a chat skips Remote reads until Remote Access is loaded, then shows a pushed phone question
#[test]
fn a_chat_skips_remote_reads_until_remote_access_is_loaded_then_shows_a_pushed_phone_question() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    let chat_id = create_chat(port, &credential);

    // Opening the chat shows no phone question: nothing is pending, and nothing is read.
    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.pump();
    assert!(app.state().services.extensions.remote_pending_question(&chat_id).is_none());
    assert!(app.role("heading", "Which cadence should I use from your phone?").is_none());

    let scenario = script_question(
        &app,
        "Plan the report cadence",
        "Which cadence should I use from your phone?",
        "Weekly it is.",
    );
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-cadence01",
        &json!({"text": "Plan the report cadence"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();

    // The push shows the phone's question in the window.
    app.wait_until("the pushed phone question in the window", |app| {
        app.role("heading", "Which cadence should I use from your phone?").is_some()
    });
    let prompt = app.state().turns.pending_questions.get(&chat_id).cloned().expect("the window holds the question");
    assert_eq!(prompt.stream_id, stream, "the question is the phone run's");

    // Answering it in the window settles the phone's question with host authority.
    app.click_key(&aiden_feature_composer::option_key(0, 0));
    app.pump();
    app.click_button("Submit");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's stream ends with done: {events}");
    app.wait_until("ask_user_question scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    let result = state.results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(result.contains("JSON"), "the window's answer reached the tool: {result}");
    app.wait_until("the card leaves once settled", |app| {
        !app.state().turns.pending_questions.contains_key(&chat_id)
            && app.role("heading", "Which cadence should I use from your phone?").is_none()
    });
}
