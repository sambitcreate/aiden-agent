//! port-of: renderer/lib/hosts/local-host-adapter.test.ts
//!
//! `LocalHostAdapter` is the renderer's adapter for chats on this Mac: it forwards the pane's
//! controls over IPC to this Mac's chat APIs and mirrors a phone's run back into the window. The
//! Rust desktop is one process: the open chat's pane calls the window's own services, and a
//! paired phone's turn on this Mac runs through the window's generation sink
//! (`remote_api.rs` `DesktopGenerationSink`), so there is no adapter object. The cases with
//! behaviour a person sees run here through the real desktop-hosted Remote, the way
//! `remote_window_question.rs` does: a phone's approval and question answered in the window
//! settle with host authority (`remote:respondApprovalFromHost` / `respondQuestionFromHost`), an
//! answer the phone gave first is kept, and Stop stops a phone's run only while the window shows
//! that chat. The IPC-forwarding and frame-mirror cases are excluded in the ledger, each with
//! its reason.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};
use base64::Engine as _;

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
pub(super) fn post(port: u32, path: &str, credential: &str, key: &str, body: &Value) -> (u16, Value) {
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
pub(super) fn stream_until_end(port: u32, stream: &str, credential: &str) -> String {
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
pub(super) fn launch_and_pair(accepts_progress: bool, ask: bool) -> (AppHarness, u32, String, String) {
    let mut options = Options::default().with_workspace("Aiden E2E workspace");
    if ask {
        options = options.with_workspace_permission("ask");
    }
    let mut app =
        AppHarness::launch(options.with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"));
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
pub(super) fn create_chat(port: u32, credential: &str) -> String {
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

/// A `run_command` the Ask workspace parks on an approval.
fn command_scenario(prompt: &str, final_text: &str) -> ToolScenario {
    let mut arguments = Object::new();
    arguments.insert("command", Value::from("true"));
    arguments.insert("description", Value::from("Check the build folder"));
    ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![ScriptedCall { name: "run_command".to_owned(), arguments }],
        final_text: final_text.to_owned(),
    }
}

/// Starts a phone turn on `chat_id`; returns its stream id.
pub(super) fn phone_turn(port: u32, credential: &str, chat_id: &str, key: &str, prompt: &str) -> String {
    let (status, start) = post(port, &format!("/chats/{chat_id}/turns"), credential, key, &json!({"text": prompt}));
    assert_eq!(status, 202, "turn start: {start:?}");
    text(&start, "streamId").to_owned()
}

pub(super) fn open_chat(app: &mut AppHarness, chat_id: &str) {
    let open = chat_id.to_owned();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &open, tx));
    app.pump();
}

/// ts: a prompt from a turn this Mac hosts for a phone resolves through the Remote service
#[test]
fn a_phone_turns_approvals_answered_in_the_window_settle_through_the_remote_service() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, true);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);

    // The phone's command waits on an approval; the window shows the card and allows it.
    let allowed =
        app.provider.enqueue_tool_scenario(command_scenario("Check the build", "Checked.")).expect("scenario");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-allow0001", "Check the build");
    app.wait_until("the phone run's approval in the window", |app| app.button("Allow once").is_some());
    app.click_button("Allow once");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run continues to its end: {events}");
    app.wait_until("the allowed command ran", |_| allowed.state().completed);
    let results: String = allowed.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect();
    assert!(!results.contains("denied"), "the window allowed the phone's command: {results}");
    app.wait_until("the card leaves", |app| app.button("Allow once").is_none());

    // A second command is denied from the window; the phone's run gets the refusal.
    let denied = app.provider.enqueue_tool_scenario(command_scenario("Check it again", "Skipped.")).expect("scenario");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-deny00001", "Check it again");
    app.wait_until("the second approval in the window", |app| app.button("Allow once").is_some());
    app.click_button("Deny");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run ends after the refusal: {events}");
    app.wait_until("the denied command settled", |_| denied.state().completed);
    let results: String = denied.state().results.iter().map(|(_, value)| aiden_json::to_string(value)).collect();
    assert!(results.to_lowercase().contains("denied"), "the window denied the phone's command: {results}");
}

/// ts: phone-owned questions use host settlement and preserve an answer from another device
#[test]
fn a_phone_question_answered_on_the_phone_first_keeps_the_phones_answer() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let scenario = script_question(&app, "Pick the format", "Which format should the export use?", "Using YAML.");
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-format001", "Pick the format");
    app.wait_until("the phone's question in the window", |app| {
        app.role("heading", "Which format should the export use?").is_some()
    });
    let prompt = app.state().turns.pending_questions.get(&chat_id).cloned().expect("the window holds the question");

    // The phone answers first; the window's answer, sent before it hears of that, settles nothing.
    let (status, resolved) = post(
        port,
        &format!("/questions/{}/respond", prompt.prompt_id),
        &credential,
        "question-answer-key-0001",
        &json!({"cancelled": false, "answers": [{"questionIndex": 0, "kind": "option", "answer": "YAML"}]}),
    );
    assert_eq!(status, 200, "the phone's answer: {resolved:?}");
    let mut settled = true;
    app.h.update(|s, _| {
        use aiden_composer_core::ask_user_question::{AskUserQuestionAnswer, AskUserQuestionResponse};
        let window_answer = AskUserQuestionResponse {
            prompt_id: prompt.prompt_id.clone(),
            cancelled: false,
            timed_out: false,
            answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "JSON".to_owned() }],
        };
        // The host scope is the chat the window shows (`respondQuestionFromHost(chatId, …)`).
        let answer = aiden_desktop::turns::extensions::response_value(&window_answer);
        settled = s.services.remote.respond_question_from_host(&chat_id, &window_answer.prompt_id, &answer);
    });
    assert!(!settled, "the question was already answered on the phone");

    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run ends: {events}");
    app.wait_until("ask_user_question scenario completed", |_| scenario.state().completed);
    let result = scenario.state().results.first().map(|(_, value)| aiden_json::to_string(value)).unwrap_or_default();
    assert!(result.contains("YAML") && !result.contains("JSON"), "the phone's answer is kept: {result}");
    app.wait_until("the card leaves once settled", |app| {
        !app.state().turns.pending_questions.contains_key(&chat_id)
            && app.role("heading", "Which format should the export use?").is_none()
    });
}

/// ts: Stop uses host authority only for a run this window is watching but does not own
#[test]
fn stop_stops_a_phones_run_only_while_the_window_shows_its_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    let chat_id = create_chat(port, &credential);

    // A phone's run the window is not showing: the window's Stop leaves it running.
    app.provider.hold_completions();
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-stop00001", "Write the long report");
    app.wait_until("the phone's run is live", |app| app.state().turns.live.contains_key(&chat_id));
    assert_ne!(app.state().open_chat_id(), Some(chat_id.as_str()));
    app.h.update(|s, _| s.stop());
    app.pump();
    assert!(app.state().turns.live.contains_key(&chat_id), "an unwatched run is not escalated");
    assert!(app.state().services.remote.is_phone_stream(&stream), "the phone's run is still live");

    // Shown in the window, the same Stop ends it with host authority.
    open_chat(&mut app, &chat_id);
    app.wait_until("the window follows the phone's run", |app| app.button("Stop generating").is_some());
    app.click_button("Stop generating");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"cancelled\""), "the window stopped the phone's run: {events}");
    assert!(events.contains("\"source\":\"server\""), "a host stop, not the phone's own: {events}");
    app.wait_until("the stopped run leaves the window", |app| !app.state().turns.live.contains_key(&chat_id));

    // Once the window leaves the chat, its Stop no longer reaches the phone's next run.
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-stop00002", "Try the report again");
    app.wait_until("the second run is live", |app| app.state().turns.live.contains_key(&chat_id));
    app.h.update(|s, _| s.new_chat(None));
    app.pump();
    app.h.update(|s, _| s.stop());
    app.pump();
    assert!(app.state().services.remote.is_phone_stream(&stream), "leaving the chat drops the authority");
    app.provider.release_completions();
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "the phone's run finishes on its own: {events}");
}

/// rust-only: with Skills off a turn runs on the saved messages. A phone's turn read them without the
/// bytes of their PDFs, and the model got "[Document unavailable]" for each.
#[test]
fn a_phones_turn_with_skills_off_still_has_the_chats_pdf() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, false);
    app.h.update(|state, _| {
        let patch = json!({ "skillsEnabled": false }).as_object().cloned().unwrap();
        state.services.stores.patch_settings(patch).unwrap();
    });
    let chat_id = create_chat(port, &credential);
    let file = aiden_testkit::pdf::pdf(&["Maroon ibex plan"]);
    let document = json!({
        "id": "plan", "name": "plan.pdf", "kind": "document", "mimeType": "application/pdf",
        "size": file.len(), "data": base64::engine::general_purpose::STANDARD.encode(&file),
    });
    let prompt =
        json!({ "id": "with-pdf", "role": "user", "content": "Read this", "createdAt": 10, "attachments": [document] });
    app.state().services.chats.append_message(&chat_id, &prompt, aiden_chats::AppendMeta::default()).unwrap();
    let stream = phone_turn(port, &credential, &chat_id, "turn-start-key-pdf000001", "And what does it say?");
    let events = stream_until_end(port, &stream, &credential);
    assert!(events.contains("\"type\":\"done\""), "{events}");
    let asked = app.provider.requests().into_iter().rfind(|request| request.url.ends_with("/chat/completions"));
    let asked = format!("{:?}", asked.expect("the second turn").body);
    assert!(asked.contains("And what does it say?"), "{asked}");
    assert!(asked.contains("Maroon ibex plan") && !asked.contains("Document unavailable"), "{asked}");
}
