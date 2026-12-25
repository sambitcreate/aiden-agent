//! rust-only: a Mac paired to the desktop-hosted Remote earns `host:events` (TS
//! `aiden-remote-service.ts`: "Desktop pairing earns host-wide run authority only where it is
//! served") and reads this desktop's live host feed (`GET /host/events`, as `aiden serve` serves
//! it): the snapshot announces the desktop's workspaces and chats, a phone-side change reaches
//! the open feed, and revoking the Mac closes it. A phone's New worktree (`chat:new-worktree`)
//! goes through the window's first-message coordinator and moves the empty chat into a new
//! managed worktree of the chat's Git workspace. A paired Mac holding `runs:control` answers the
//! window's own run's question with host authority (TS `answerQuestionnaireAsHost`).
//!
//! The listener binds `127.0.0.1` only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`) and the client trusts it
//! with curl's `-k`: the test never leaves loopback and never touches the real Keychain.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value, json};

use crate::managed_worktree::setup_hooks::{hook_log, logging, runs, save_setup_hook};

const API: &str = "/api/aiden/v1";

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

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Remote Access on (loopback only), then one pairing exchange as `device_type`.
fn launch_and_pair(device_type: &str) -> (AppHarness, u32, Value) {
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
    exchange.insert("deviceName", "Test Mac".into());
    exchange.insert("deviceType", device_type.into());
    exchange.insert("clientVersion", "1.0".into());
    exchange.insert("acceptsProgressCapabilities", true.into());
    let (status, paired) = request(
        &format!("https://127.0.0.1:{port}{API}/pairing/exchange"),
        "POST",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(&aiden_json::to_string(&Value::Object(exchange))),
    );
    let paired: Value = aiden_json::parse(paired.trim()).expect("pairing exchange JSON");
    assert_eq!(status, 200, "pairing exchange: {paired:?}");
    (app, port, paired)
}

/// Opens `/host/events` and forwards each line on a channel until the stream ends.
fn open_feed(port: u32, credential: &str) -> (std::process::Child, mpsc::Receiver<String>) {
    let mut child = Command::new("curl")
        .args([
            "-s",
            "-N",
            "-k",
            "--max-time",
            "60",
            "-H",
            &format!("authorization: Bearer {credential}"),
            "-H",
            "aiden-protocol-version: 1",
            "-H",
            "accept: text/event-stream",
            &format!("https://127.0.0.1:{port}{API}/host/events"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("curl runs");
    let stdout = child.stdout.take().expect("curl stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    (child, receiver)
}

/// A wall-clock deadline `secs` from now: the feed is a real `curl` process over loopback.
#[allow(clippy::disallowed_methods, reason = "a real child process's stream needs a wall-clock limit")]
fn deadline_in(secs: u64) -> std::time::Instant {
    std::time::Instant::now() + Duration::from_secs(secs)
}

/// What is left of `deadline` on the wall clock.
#[allow(clippy::disallowed_methods, reason = "a real child process's stream needs a wall-clock limit")]
fn remaining(deadline: std::time::Instant) -> Duration {
    deadline.saturating_duration_since(std::time::Instant::now())
}

/// Reads lines until one contains `needle`; `None` when the stream ended first or 20 s passed.
fn read_until(lines: &mpsc::Receiver<String>, seen: &mut String, needle: &str) -> Option<()> {
    let deadline = deadline_in(20);
    while !seen.contains(needle) {
        let remaining = remaining(deadline);
        let line = lines.recv_timeout(remaining).ok()?;
        seen.push_str(&line);
        seen.push('\n');
    }
    Some(())
}

#[test]
fn a_paired_mac_reads_the_desktop_host_feed_until_it_is_revoked() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, paired) = launch_and_pair("mac");
    let credential = text(&paired, "credential").to_owned();
    let device_id = text(&paired, "deviceId").to_owned();
    let granted = aiden_json::to_string(paired.get("capabilities").unwrap_or(&Value::Null));
    assert!(granted.contains("\"host:events\""), "a Mac earns host:events where the feed is served: {granted}");
    // The desktop host clones over Remote (TS `clone: workspaceIntakeService.clone`) and says so
    // to desktops only.
    let (status, server) = get(port, "/server", &credential);
    assert_eq!(status, 200, "server: {server:?}");
    let features = aiden_json::to_string(server.get("features").unwrap_or(&Value::Null));
    assert!(features.contains("\"workspace-clone-v1\""), "a desktop hears workspace-clone-v1: {features}");

    let (mut child, lines) = open_feed(port, &credential);
    let mut seen = String::new();
    read_until(&lines, &mut seen, "Aiden E2E workspace").expect("the snapshot announces the desktop's workspace");
    assert!(seen.contains("id: "), "frames carry an <epoch>:<sequence> cursor: {seen}");

    // A chat created over Remote reaches the open feed (chat index → invalidate).
    let (status, workspaces) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200, "workspaces: {workspaces:?}");
    let workspace_id = workspaces
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .map(|workspace| text(workspace, "id").to_owned())
        .expect("the seeded workspace is listed");
    let (status, created) =
        post(port, "/chats", &credential, "chat-create-key-feed01", &json!({"workspaceId": workspace_id.as_str()}));
    assert_eq!(status, 201, "create chat: {created:?}");
    let chat_id = text(&created, "id").to_owned();
    read_until(&lines, &mut seen, &chat_id).expect("the new chat reaches the live feed");

    app.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("the app started").runtime;
        state.services.remote.revoke_device(runtime, &device_id).expect("revocation commits");
    });
    // Revocation closes the subscription: the stream ends well before curl's own limit.
    let deadline = deadline_in(20);
    loop {
        match lines.recv_timeout(remaining(deadline)) {
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("revoking the Mac did not close its host feed"),
        }
    }
    child.kill().ok();
    child.wait().ok();
}

#[test]
fn a_phone_is_never_granted_the_desktop_host_feed() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (_app, port, paired) = launch_and_pair("iphone");
    let granted = aiden_json::to_string(paired.get("capabilities").unwrap_or(&Value::Null));
    assert!(!granted.contains("\"host:events\""), "phones never earn host:events: {granted}");
    let (status, server) = get(port, "/server", text(&paired, "credential"));
    assert_eq!(status, 200, "server: {server:?}");
    let features = aiden_json::to_string(server.get("features").unwrap_or(&Value::Null));
    assert!(!features.contains("workspace-clone-v1"), "phones never hear workspace-clone-v1: {features}");
    let (status, refused) = get(port, "/host/events", text(&paired, "credential"));
    assert_eq!(status, 403, "a phone cannot open the host feed: {refused:?}");
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Aiden E2E")
        .env("GIT_AUTHOR_EMAIL", "e2e@example.invalid")
        .env("GIT_COMMITTER_NAME", "Aiden E2E")
        .env("GIT_COMMITTER_EMAIL", "e2e@example.invalid")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_phone_moves_its_empty_chat_into_a_new_worktree_of_the_desktop_workspace() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (app, port, paired) = launch_and_pair("iphone");
    let credential = text(&paired, "credential").to_owned();
    let repository = app.workspace_dir().to_path_buf();
    git(&repository, &["init", "-q", "-b", "main"]);
    git(&repository, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    let log = hook_log(&app);
    save_setup_hook(&app, &logging(&log, "true"), false);

    let (status, server) = get(port, "/server", &credential);
    assert_eq!(status, 200, "server: {server:?}");
    let offered = aiden_json::to_string(server.get("serverCapabilities").unwrap_or(&Value::Null));
    assert!(offered.contains("\"chat:new-worktree\""), "the desktop offers New worktree: {offered}");
    let (status, negotiated) = post(
        port,
        "/device/capabilities",
        &credential,
        "negotiate-key-000001",
        &json!({"accepts": ["chat:new-worktree"]}),
    );
    assert_eq!(status, 200, "negotiate: {negotiated:?}");

    let (status, workspaces) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200, "workspaces: {workspaces:?}");
    let workspace_id = workspaces
        .get("workspaces")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .map(|workspace| text(workspace, "id").to_owned())
        .expect("the seeded workspace is listed");
    let (status, created) =
        post(port, "/chats", &credential, "chat-create-key-wt0001", &json!({"workspaceId": workspace_id.as_str()}));
    assert_eq!(status, 201, "create chat: {created:?}");
    let chat_id = text(&created, "id").to_owned();
    let revision = text(&created, "revision").to_owned();

    let (status, body) = request(
        &format!("https://127.0.0.1:{port}{API}/chats/{chat_id}/worktree"),
        "POST",
        &[
            ("authorization".to_owned(), format!("Bearer {credential}")),
            ("aiden-protocol-version".to_owned(), "1".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("idempotency-key".to_owned(), "new-worktree-key-0001".to_owned()),
            ("if-match".to_owned(), revision),
        ],
        Some(&aiden_json::to_string(&json!({"text": "Fix the login bug"}))),
    );
    let moved: Value = aiden_json::parse(body.trim()).unwrap_or(Value::Null);
    assert_eq!(status, 200, "new worktree: {moved:?}");
    let branch = text(&moved, "branch").to_owned();
    assert!(branch.starts_with("aiden/"), "a branch named from the message: {branch}");
    let told = runs(&log);
    assert_eq!(told.len(), 1, "the person's hooks set it up before the phone hears of it: {told:?}");
    assert_eq!(told[0]["branch"], branch.as_str());
    let moved_workspace = moved.get("chat").map(|chat| text(chat, "workspaceId").to_owned()).unwrap_or_default();
    assert!(!moved_workspace.is_empty() && moved_workspace != workspace_id, "the chat moved: {moved:?}");
    let (status, after) = get(port, "/workspaces", &credential);
    assert_eq!(status, 200);
    assert!(aiden_json::to_string(&after).contains(moved_workspace.as_str()), "the worktree is a saved workspace");
}

#[test]
fn a_paired_mac_answers_the_window_runs_question_with_host_authority() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, paired) = launch_and_pair("mac");
    let credential = text(&paired, "credential").to_owned();
    let granted = aiden_json::to_string(paired.get("capabilities").unwrap_or(&Value::Null));
    assert!(granted.contains("\"runs:control\""), "a Mac earns runs:control: {granted}");
    let mut args = Object::new();
    args.insert(
        "questions",
        json!([{
            "question": "Which format should we use?",
            "header": "Format",
            "options": [
                { "label": "JSON", "description": "Structured JSON output." },
                { "label": "YAML", "description": "Human-friendly YAML." }
            ]
        }]),
    );
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me about the window format".to_owned(),
            calls: vec![ScriptedCall { name: "ask_user_question".to_owned(), arguments: args }],
            final_text: "Thanks, JSON it is.".to_owned(),
        })
        .expect("enqueue ask_user_question scenario");
    app.send("Ask me about the window format");
    app.wait_until("the window run's question", |app| !app.state().turns.pending_questions.is_empty());
    let (prompt_id, run_id) = {
        let state = app.state();
        let prompt = state.turns.pending_questions.values().next().expect("a pending question");
        (prompt.prompt_id.clone(), prompt.stream_id.clone())
    };

    let (status, answered) = post(
        port,
        &format!("/runs/{run_id}/questions/{prompt_id}/respond"),
        &credential,
        "run-question-key-0001",
        &json!({"cancelled": false, "answers": [{"questionIndex": 0, "kind": "option", "answer": "JSON"}]}),
    );
    assert_eq!(status, 200, "host-authority answer: {answered:?}");
    app.wait_until("the window run continued past its question", |_| scenario.state().completed);
    app.wait_until("the window shows the reply", |app| app.has_text("Thanks, JSON it is."));
}
