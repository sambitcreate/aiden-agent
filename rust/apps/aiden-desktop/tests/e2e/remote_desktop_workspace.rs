//! rust-only: a phone paired to the desktop sees the desktop's chats, streams, workspaces, models
//! and usage, and its turn is answered by the fake provider. Its `ask_user_question` prompts are
//! answered on the phone, the open window follows its run live, revoking it stops its run, and a
//! start that fails after handoff saves the failed assistant message once.
//!
//! The listener binds `127.0.0.1` only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`) and the client trusts it
//! with curl's `-k`: the test never leaves loopback and never touches the real Keychain.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, E2E_MODEL_ID, Options, ScriptedCall, ToolScenario};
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

/// An unauthenticated GET (the shell routes).
fn get_unauthenticated(port: u32, path: &str) -> (u16, Value) {
    let (status, body) = request(&format!("https://127.0.0.1:{port}{API}{path}"), "GET", &[], None);
    (status, aiden_json::parse(body.trim()).unwrap_or(Value::Null))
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
fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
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
fn stream_until_end(port: u32, stream: &str, credential: &str) -> String {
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
fn launch_and_pair(accepts_progress: bool) -> (AppHarness, u32, String, String) {
    launch_and_pair_with(accepts_progress, Value::Null)
}

/// [`launch_and_pair`] with `settings` saved before the phone pairs.
fn launch_and_pair_with(accepts_progress: bool, settings: Value) -> (AppHarness, u32, String, String) {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    if !settings.is_null() {
        app.h.update(move |state, _| {
            aiden_feature_settings::SettingsHost::save_settings(state, &settings).expect("the settings are saved");
        });
    }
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
fn create_chat(port: u32, credential: &str) -> String {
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

/// Polls `GET /streams/{id}/question` until the run's questionnaire is pending.
fn pending_question(app: &mut AppHarness, port: u32, stream: &str, credential: &str) -> Value {
    let found = std::cell::RefCell::new(None);
    app.wait_until("the phone's pending question", |_| {
        let (status, body) = get(port, &format!("/streams/{stream}/question"), credential);
        let question = body.get("question").filter(|question| status == 200 && !question.is_null()).cloned();
        let pending = question.is_some();
        *found.borrow_mut() = question;
        pending
    });
    found.into_inner().expect("a pending question")
}

fn message_texts(app: &AppHarness, chat_id: &str) -> Vec<(String, String)> {
    let chat = app.state().services.chats.get(chat_id).expect("chat store reads").expect("the chat exists");
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .map(|message| (text(message, "role").to_owned(), text(message, "content").to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_paired_phone_lists_chats_opens_a_stream_and_gets_an_answer() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();

    // Turn Remote Access on and open one pairing window; the QR payload carries the secret the
    // phone exchanges for its credential.
    let mut port = 0u32;
    let mut secret = String::new();
    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables");
        assert!(enabled.status.enabled && enabled.status.running, "the LAN listener runs");
        port = enabled.status.lan_port;
        let pairing =
            state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("a pairing window opens");
        let RemoteBeginPairingResult::Bootstrap(bootstrap) = pairing else {
            panic!("a loopback host always builds a bootstrap");
        };
        let payload = aiden_json::parse(&bootstrap.qr_payload).expect("the QR payload is JSON");
        secret = payload.get("bootstrap").map(|bootstrap| text(bootstrap, "secret").to_owned()).unwrap_or_default();
        assert!(!secret.is_empty(), "the QR payload carries the pairing secret");
    });

    // Health is the shell route every phone asks first.
    let (status, health) = get_unauthenticated(port, "/health");
    assert_eq!(status, 200, "health");
    assert_eq!(health.get("ok").and_then(Value::as_bool), Some(true));

    // Pairing exchange → device credential.
    let exchange = aiden_json::json!({
        "secret": secret.as_str(),
        "deviceName": "Sambit’s iPhone",
        "deviceType": "iphone",
        "clientVersion": "1.0",
    });
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&exchange)),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    let credential = text(&paired, "credential").to_owned();
    assert!(!credential.is_empty(), "pairing exchange issues a credential");

    // The paired phone sees the profile, not an empty host: workspaces, models and usage.
    let (status, workspaces) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200, "workspaces: {workspaces:?}");
    let workspace_id = workspaces
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .map(|workspace| text(workspace, "id").to_owned())
        .filter(|id| !id.is_empty())
        .expect("the seeded workspace is listed");
    assert!(aiden_json::to_string(&workspaces).contains("Aiden E2E workspace"));
    let folder = app.workspace_dir().to_string_lossy().into_owned();
    assert!(!aiden_json::to_string(&workspaces).contains(&folder), "no folder path leaks");

    let (status, models) = get(port, "/models", &credential);
    assert_eq!(status, 200, "models: {models:?}");
    assert!(aiden_json::to_string(&models).contains(E2E_MODEL_ID), "the configured model is listed");

    let (status, usage) = get(port, "/usage?range=30d", &credential);
    assert_eq!(status, 200, "usage: {usage:?}");

    // A new chat, then a turn answered by the loopback fake provider.
    let (status, created) = post(
        port,
        "/chats",
        &credential,
        "chat-create-key-000001",
        &aiden_json::json!({
            "workspaceId": workspace_id.as_str(),
        }),
    );
    assert_eq!(status, 201, "create chat: {created:?}");
    let chat_id = text(&created, "id").to_owned();
    assert!(!chat_id.is_empty(), "create chat returns an id");

    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000001",
        &aiden_json::json!({"text": "Hello from the phone"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();
    assert!(!stream.is_empty(), "turn start returns a stream");

    // Open the stream and read it to its terminal event.
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the stream ends with done: {events}");
    assert!(!events.contains("\"type\":\"error\""), "the turn did not fail: {events}");
    assert!(events.contains("delta"), "text streamed to the phone: {events}");

    let (status, stream_status) = get(port, &format!("/streams/{stream}"), &credential);
    assert_eq!(status, 200, "stream status: {stream_status:?}");
    assert_eq!(text(&stream_status, "state"), "done");

    // The reply the fake provider produced is saved in the desktop chat store, once.
    let (status, chat) = get(port, &format!("/chats/{chat_id}"), &credential);
    assert_eq!(status, 200, "chat after the turn: {chat:?}");
    let texts: Vec<String> = chat
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| messages.iter().map(|message| text(message, "text").to_owned()).collect())
        .unwrap_or_default();
    assert_eq!(
        texts,
        vec!["Hello from the phone".to_owned(), E2E_ASSISTANT_RESPONSE.to_owned()],
        "one reply, no duplicates"
    );

    let (status, summaries) = get(port, "/chat-summaries?limit=100", &credential);
    assert_eq!(status, 200, "chat summaries: {summaries:?}");
    assert!(aiden_json::to_string(&summaries).contains(&chat_id), "the phone's chat is listed");

    // The desktop window sees the phone's chat once its terminal event refreshes the sidebar.
    app.wait_until("the phone's chat in the desktop sidebar", |app| {
        app.state().sidebar.chats.iter().any(|chat| chat.id == chat_id)
    });

    // rust-only (do no harm, master plan 4.7): hosting and a phone turn write only files the
    // desktop allowlist grants (`README.md`: the known first-run portable-root gap).
    crate::desktop_flows::assert_profile_within_allowlist(&app.paths().clone(), &["README.md"]);
}

/// The phone answers its turn's `ask_user_question` (`questions:respond`); the open desktop
/// window follows the phone's run live and shows the phone's question too (`chat-pane.tsx`
/// `source: "remote"`), dropping it once the phone answers; a later window turn on the same chat
/// asks in the window again.
#[test]
fn a_phone_answers_its_turns_question_and_the_window_follows_the_run() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    let (status, server) = get(port, "/server", &credential);
    assert_eq!(status, 200, "server: {server:?}");
    let server_text = aiden_json::to_string(&server);
    assert!(server_text.contains("chat-question-prompts-v1"), "the desktop offers question prompts: {server_text}");
    assert!(server_text.contains("questions:respond"), "the phone negotiated questions:respond: {server_text}");

    let chat_id = create_chat(port, &credential);
    let scenario = script_question(
        &app,
        "Ask me about the format",
        "Which format should we use?",
        "Using JSON format as requested.",
    );
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000002",
        &json!({"text": "Ask me about the format"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();

    let question = pending_question(&mut app, port, &stream, &credential);
    let prompt_id = text(&question, "promptId").to_owned();
    assert!(aiden_json::to_string(&question).contains("Which format should we use?"), "{question:?}");

    // The window follows the phone's run: the chat is live, its saved message shows, and the
    // phone's pending question shows in the window as well (TS `remote:getPendingQuestion`).
    app.wait_until("the phone's run is live in the window", |app| app.state().turns.live.contains_key(&chat_id));
    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.pump();
    app.wait_until("the phone's message in the window", |app| app.has_text("Ask me about the format"));
    app.wait_until("the phone's question in the window", |app| {
        app.state().turns.pending_questions.get(&chat_id).is_some_and(|prompt| prompt.prompt_id == prompt_id)
    });

    let (status, resolved) = post(
        port,
        &format!("/questions/{prompt_id}/respond"),
        &credential,
        "question-answer-key-0001",
        &json!({"cancelled": false, "answers": [{"questionIndex": 0, "kind": "option", "answer": "JSON"}]}),
    );
    assert_eq!(status, 200, "respond: {resolved:?}");
    assert_eq!(text(&resolved, "promptId"), prompt_id);

    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the stream ends with done: {events}");
    app.wait_until("ask_user_question scenario completed", |_| scenario.state().completed);
    let state = scenario.state();
    assert_eq!(state.error, None);
    let tool_result = state.results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(tool_result.contains("JSON"), "the phone's answer reached the tool: {tool_result}");
    app.wait_until("the phone's answer drops the window's card", |app| {
        !app.state().turns.pending_questions.contains_key(&chat_id)
    });

    // The window shows the saved reply once the run settles, and the live run is gone.
    app.wait_for_reply("Using JSON format as requested.");
    app.wait_until("the phone's run settles in the window", |app| !app.state().turns.live.contains_key(&chat_id));
    let replies = message_texts(&app, &chat_id)
        .into_iter()
        .filter(|(role, content)| role == "assistant" && content == "Using JSON format as requested.")
        .count();
    assert_eq!(replies, 1, "the reply is saved once");

    // A window turn on the same chat afterwards asks in the window, not on the phone.
    let _window = script_question(&app, "Ask me again", "Which region should we deploy to?", "Deploying.");
    app.send("Ask me again");
    app.wait_until("the window's own question card", |app| {
        app.role("heading", "Which region should we deploy to?").is_some()
    });
    app.h.update(|s, _| s.stop());
    app.pump();
}

/// The window's Stop on a phone's live run cancels it through the host-authority path the
/// phone's own Stop uses: the phone's stream ends cancelled, the run frees the chat, and the
/// reply is never saved.
#[test]
fn the_window_stop_cancels_a_phones_live_run() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    let chat_id = create_chat(port, &credential);
    let _scenario = script_question(&app, "Stop this turn", "Which format should we use?", "Never sent.");
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000005",
        &json!({"text": "Stop this turn"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();
    pending_question(&mut app, port, &stream, &credential);
    app.wait_until("the phone's run is live in the window", |app| app.state().turns.live.contains_key(&chat_id));

    // The open window follows the phone's run. Its pending question shows in the window too
    // (`chat-pane.tsx` `source: "remote"`), and the question composer replaces the send/stop
    // control, so the window stops the run with the Stop Reply command, as for its own question.
    let open = chat_id.clone();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.pump();
    app.wait_until("the phone's message in the window", |app| app.has_text("Stop this turn"));
    app.wait_until("the phone's question in the window", |app| {
        app.role("heading", "Which format should we use?").is_some()
    });
    app.h.update(|s, _| s.stop());
    app.pump();

    // The phone's stream ends cancelled: its Stop and the window's reach one cancellation.
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"cancelled\""), "the phone sees the run cancelled: {events}");
    // TS `runs:stopLocal` → `llmClient.cancel(runId, "user_stop")`: the generation stops with host
    // authority and the projection settles it `cancelled { source: "server" }`. It is not the
    // phone's own `POST /streams/{id}/cancel`, so no `reconciling` status precedes it.
    assert!(events.contains("\"source\":\"server\""), "a host stop is a server cancellation: {events}");
    assert!(!events.contains("reconciling"), "the window's stop is not a device cancel: {events}");
    let state = std::cell::RefCell::new(String::new());
    let cancelled = app.try_wait_until(10_000, &|_| {
        let (status, stream_status) = get(port, &format!("/streams/{stream}"), &credential);
        let next = text(&stream_status, "state").to_owned();
        let done = status == 200 && next == "cancelled";
        *state.borrow_mut() = next;
        done
    });
    assert!(cancelled, "the stream state is {}", state.borrow());

    // The cancellation frees the chat, and the phone's reply is never saved.
    app.wait_until("the stopped phone run settles in the window", |app| {
        let state = app.state();
        !state.turns.live.contains_key(&chat_id)
            && !state.services.admission.is_admitted(&chat_id)
            && !state.services.background.as_ref().is_some_and(|background| background.service.is_busy(&chat_id))
    });
    assert!(
        !message_texts(&app, &chat_id).iter().any(|(_, content)| content == "Never sent."),
        "the cancelled run never saved its reply"
    );
}

/// Revoking a phone from Settings runs the runtime revocation: its credential stops working at
/// once and its running turn (waiting on the phone's question) is stopped, not left running.
#[test]
fn revoking_a_phone_stops_its_running_turn_and_its_credential() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, device_id) = launch_and_pair(true);
    let chat_id = create_chat(port, &credential);
    let _scenario = script_question(&app, "Ask me about the format", "Which format should we use?", "Never sent.");
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000003",
        &json!({"text": "Ask me about the format"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();
    pending_question(&mut app, port, &stream, &credential);
    app.wait_until("the phone's run is live in the window", |app| app.state().turns.live.contains_key(&chat_id));

    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        let snapshot = state.services.remote.revoke_device(runtime, &device_id).expect("revocation commits");
        assert!(
            snapshot.devices.iter().any(|device| device.id == device_id && device.revoked_at.is_some()),
            "the device is marked revoked"
        );
    });

    let (status, refused) = get(port, "/server", &credential);
    assert_eq!(status, 403, "a revoked credential is refused at once: {refused:?}");
    assert!(aiden_json::to_string(&refused).contains("credential_revoked"), "{refused:?}");
    app.wait_until("the revoked phone's run stopped", |app| {
        let state = app.state();
        !state.turns.live.contains_key(&chat_id)
            && !state.services.admission.is_admitted(&chat_id)
            && !state.services.background.as_ref().is_some_and(|background| background.service.is_busy(&chat_id))
    });
    assert!(
        !message_texts(&app, &chat_id).iter().any(|(_, content)| content == "Never sent."),
        "the revoked phone's run never continued past its question"
    );
}

/// A phone turn whose generation fails after handoff (the user message is saved) writes the
/// failed initialization assistant message once, ends its stream in error, and leaves the chat
/// free.
#[test]
fn a_phone_turn_that_fails_after_handoff_saves_the_failed_assistant_once() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(false);
    let chat_id = create_chat(port, &credential);
    // The chat's Pi journal cannot open (its store root is a file), so `StartTurn` fails after
    // the admission handed the turn to the generation service.
    let root = app.paths().user_data.join("rust-runs").join("pi-compaction-sessions");
    if root.is_dir() {
        std::fs::remove_dir(&root).expect("the journal store is still empty");
    }
    std::fs::create_dir_all(root.parent().expect("rust-runs")).expect("rust-runs");
    std::fs::write(&root, b"blocked").expect("block the journal store");

    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000004",
        &json!({"text": "This start fails"}),
    );
    assert_eq!(status, 202, "the saved message is still accepted: {start:?}");
    let stream = text(&start, "streamId").to_owned();
    let (status, stream_status) = get(port, &format!("/streams/{stream}"), &credential);
    assert_eq!(status, 200, "stream status: {stream_status:?}");
    assert_eq!(text(&stream_status, "state"), "error", "the stream ends in error");

    let (status, chat) = get(port, &format!("/chats/{chat_id}"), &credential);
    assert_eq!(status, 200, "chat: {chat:?}");
    let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(messages.len(), 2, "the user message and one failed assistant: {messages:?}");
    assert_eq!(text(&messages[0], "role"), "user");
    assert_eq!(text(&messages[1], "role"), "assistant");
    assert_eq!(text(&messages[1], "text"), "", "the failed assistant has no text");
    let saved = app.state().services.chats.get(&chat_id).expect("chat store reads").expect("the chat exists");
    let assistant = saved.get("messages").and_then(Value::as_array).and_then(|list| list.get(1)).cloned();
    assert_eq!(
        assistant.as_ref().and_then(|message| message.get("timeline")).and_then(|timeline| timeline.get("status")),
        Some(&Value::from("failed")),
        "the saved assistant carries the failed timeline: {assistant:?}"
    );
    app.wait_until("the chat is free again", |app| {
        let state = app.state();
        !state.turns.live.contains_key(&chat_id) && !state.services.admission.is_admitted(&chat_id)
    });
}

/// rust-only: a phone's turn works in the folder its chat's workspace has now. Once the workspace
/// has none, the turn has no file tools, instead of those of the folder before it
#[test]
fn a_phones_turn_lets_go_of_a_folder_its_workspace_no_longer_has() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    let chat_id = create_chat(port, &credential);
    let run = |app: &mut AppHarness, prompt: &str, key: &str| {
        let scenario = script_question(app, prompt, "Which format should we use?", "Done.");
        let (status, start) =
            post(port, &format!("/chats/{chat_id}/turns"), &credential, key, &json!({ "text": prompt }));
        assert_eq!(status, 202, "turn start: {start:?}");
        let stream = text(&start, "streamId").to_owned();
        pending_question(app, port, &stream, &credential);
        let folder = app.state().services.tool_folders.lock().unwrap().get(&chat_id).cloned();
        let (status, stopped) =
            post(port, &format!("/streams/{stream}/cancel"), &credential, &format!("{key}-stop"), &json!({}));
        assert!(status < 300, "stop: {stopped:?}");
        app.wait_until("the run to end", |a| {
            let state = a.state();
            !state.turns.live.contains_key(&chat_id)
                && !state.services.admission.is_admitted(&chat_id)
                && !state.services.background.as_ref().is_some_and(|background| background.service.is_busy(&chat_id))
        });
        drop(scenario);
        folder
    };
    let folder = app.workspace_dir().to_path_buf();
    assert_eq!(run(&mut app, "Work in the folder", "turn-start-key-0000011"), Some(folder));

    app.with_app(|s| {
        s.services
            .stores
            .local
            .mutate(|config| {
                for workspace in config
                    .as_object_mut()
                    .and_then(|config| config.get_mut("workspaces"))
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(workspace) = workspace.as_object_mut() {
                        workspace.remove("folderPath");
                    }
                }
                Ok(())
            })
            .expect("save the workspaces");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    assert_eq!(run(&mut app, "Work without one", "turn-start-key-0000012"), None);
    assert!(app.state().services.chat_workspaces.lock().unwrap().get(&chat_id).is_none());
}

/// rust-only (`host-runs.ts` `recordRunBegin` with a remote owner): a phone's run on the
/// desktop-hosted Remote is journaled in the host-run registry the Inbox and Dock badge read, with
/// `origin: "remote"`, and it ends as done when the stream does.
#[test]
fn a_phones_run_is_journaled_as_a_remote_host_run() {
    use aiden_chat_orchestration::host_runs::{HostRunOrigin, HostRunState};
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true);
    let chat_id = create_chat(port, &credential);
    let _scenario = script_question(&app, "Journal this run", "Which format should we use?", "Journaled.");
    let (status, start) = post(
        port,
        &format!("/chats/{chat_id}/turns"),
        &credential,
        "turn-start-key-0000009",
        &json!({"text": "Journal this run"}),
    );
    assert_eq!(status, 202, "turn start: {start:?}");
    let stream = text(&start, "streamId").to_owned();
    let question = pending_question(&mut app, port, &stream, &credential);
    let prompt_id = text(&question, "promptId").to_owned();

    let run = app.state().services.host_runs.current_run_for_chat(&chat_id).expect("the phone's run is journaled");
    assert_eq!(run.run_id, stream, "the run is keyed by the phone's stream");
    assert_eq!(run.origin, HostRunOrigin::Remote, "a paired phone's run is a remote run");
    assert!(!run.state.is_terminal(), "the run is live while the phone answers: {:?}", run.state);
    assert!(
        app.state().live_run_attention(&chat_id).is_some(),
        "liveRunAttention reports the phone's live run for paired devices"
    );
    // The phone's chat list reads the same registry (`activitySnapshot` + `runTimes`): the row is
    // active and carries when the run started.
    fn row_for(value: &Value, id: &str) -> Option<Value> {
        match value {
            Value::Object(object) if object.get("id").and_then(Value::as_str) == Some(id) => Some(value.clone()),
            Value::Object(object) => object.iter().find_map(|(_, v)| row_for(v, id)),
            Value::Array(items) => items.iter().find_map(|v| row_for(v, id)),
            _ => None,
        }
    }
    let (status, summaries) = get(port, "/chat-summaries?limit=100", &credential);
    assert_eq!(status, 200, "chat summaries: {summaries:?}");
    let row = row_for(&summaries, &chat_id).expect("the phone's chat is listed");
    assert_eq!(row.get("activity").and_then(Value::as_str), Some("active"), "the live run shows: {row:?}");
    assert!(row.get("runStartedAt").and_then(Value::as_str).is_some(), "the row says when the run started: {row:?}");

    let (status, _) = post(
        port,
        &format!("/questions/{prompt_id}/respond"),
        &credential,
        "question-answer-key-0009",
        &json!({"cancelled": false, "answers": [{"questionIndex": 0, "kind": "option", "answer": "JSON"}]}),
    );
    assert_eq!(status, 200);
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the stream ends with done: {events}");
    app.wait_until("the phone's run is done in the registry", |app| {
        app.state().services.host_runs.summary(&stream).is_some_and(|run| run.state == HostRunState::Done)
    });
}

/// A workspace a paired phone creates (`POST /workspaces`) reaches the desktop window's sidebar
/// and workspace list, as React's `workspaces:changed` invalidation of both queries does
/// (`renderer/main/root-view.tsx`). The host feed re-reads it too, but the window is the check.
#[test]
fn a_phone_created_workspace_reaches_the_desktop_sidebar() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(false);
    assert!(
        !app.state().workspaces.iter().any(|workspace| workspace.name == "Phone Project"),
        "the workspace does not exist before the phone creates it"
    );

    let (status, created) = post(
        port,
        "/workspaces",
        &credential,
        "workspace-create-key-0001",
        &json!({"mode": "folderless", "name": "Phone Project"}),
    );
    assert_eq!(status, 201, "create: {created:?}");
    let workspace_id = text(&created, "id").to_owned();
    assert!(!workspace_id.is_empty(), "{created:?}");
    assert_eq!(text(&created, "name"), "Phone Project");

    // `notifyChanged: () => broadcast("workspaces:changed")`: the window reloads its workspaces
    // and chat list, so the new workspace is in the sidebar and the composer's picker.
    app.wait_until("the phone's workspace in the window", |app| {
        app.state().workspaces.iter().any(|workspace| workspace.id == workspace_id && workspace.name == "Phone Project")
    });
    app.wait_until("the phone's workspace in the sidebar", |app| {
        app.state().sidebar.workspaces.iter().any(|workspace| workspace.id == workspace_id)
    });
    let (status, listed) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200, "workspaces: {listed:?}");
    assert!(
        listed
            .get("workspaces")
            .and_then(Value::as_array)
            .is_some_and(|workspaces| workspaces.iter().any(|workspace| text(workspace, "id") == workspace_id)),
        "the phone lists the workspace it made: {listed:?}"
    );
}

/// rust-only: a card a phone's turn shows is part of its saved reply (`appPanels`, `llm-client.ts:7528`
/// at main), so the phone reads it, changes the setting on it, and the window shows it too
#[test]
fn a_phone_gets_the_settings_card_its_turn_showed_and_changes_the_setting_on_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) =
        launch_and_pair_with(true, json!({ "appControlPolicy": "safe", "remoteAppControlsEnabled": true }));
    let accepts = json!({ "accepts": ["app-controls:read", "app-controls:respond"] });
    let (status, negotiated) = post(port, "/device/capabilities", &credential, "negotiate-key-panels01", &accepts);
    assert_eq!(status, 200, "negotiate: {negotiated:?}");
    let chat_id = create_chat(port, &credential);
    let call = |name: &str, args: Value| ScriptedCall {
        name: name.to_owned(),
        arguments: args.as_object().cloned().expect("arguments"),
    };
    let prompt = "Show me the skill settings";
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![call("aiden_show_controls", json!({ "topic": "skills" }))],
            final_text: "Here they are.".to_owned(),
        })
        .expect("enqueue the scenario");
    let turns = format!("/chats/{chat_id}/turns");
    let (status, start) = post(port, &turns, &credential, "turn-start-key-0000011", &json!({ "text": prompt }));
    assert_eq!(status, 202, "turn start: {start:?}");
    let events = stream_until_end(port, text(&start, "streamId"), &credential);
    assert!(events.contains("\"type\":\"done\""), "{events}");

    let (status, chat) = get(port, &format!("/chats/{chat_id}"), &credential);
    assert_eq!(status, 200, "{chat:?}");
    let messages = chat.get("messages").and_then(Value::as_array).expect("messages");
    let cards: Vec<&Value> =
        messages.iter().filter_map(|message| message.get("appPanels")?.as_array()).flatten().collect();
    assert_eq!(cards.len(), 1, "{messages:?}");
    assert_eq!(text(cards[0], "topic"), "skills");

    let card = format!("/chats/{chat_id}/controls/{}", text(cards[0], "id"));
    let enabled = |snapshot: &Value| {
        let rows = snapshot.get("rows").and_then(Value::as_array).expect("rows");
        rows.iter().find(|row| text(row, "id") == "skills.enabled").cloned().expect("the skills row")
    };
    let (status, shown) = get(port, &card, &credential);
    assert_eq!(status, 200, "{shown:?}");
    let row = enabled(&shown);
    assert_eq!(row.get("value"), Some(&Value::Bool(true)));
    let off = json!({
        "control": "skills.enabled",
        "value": false,
        "expectedRevision": text(&row, "revision"),
        "operationId": "phone-skills-off",
    });
    let (status, receipt) = post(port, &card, &credential, "controls-key-00000001", &off);
    assert_eq!(status, 200, "{receipt:?}");
    assert_eq!(text(&receipt, "status"), "applied");
    assert_eq!(enabled(&get(port, &card, &credential).1).get("value"), Some(&Value::Bool(false)));

    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &chat_id, tx));
    app.wait_until("the card in the window", |app| app.role("region", "skills controls").is_some());
}
