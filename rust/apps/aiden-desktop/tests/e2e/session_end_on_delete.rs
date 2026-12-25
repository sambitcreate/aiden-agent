//! rust-only (S-final2): `forgetDeletedChat` → `endChatWorkspaceSession` — a chat whose hooks ran
//! in this process gets its SessionEnd hooks when it is deleted, whether the window or a paired
//! phone (`DELETE /chats/{id}` on the desktop-hosted Remote) deletes it. Work a reply left queued
//! (`drainPostTurnSettlement`, #1165) still finds the chat on both paths.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::remote_access::{RemoteBeginPairingResult, RemotePairingTransport};
use aiden_json::{Object, Value};

use crate::remote_window_approval::authenticated;

const API: &str = "/api/aiden/v1";

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace("Aiden SessionEnd workspace")
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app
}

/// A global SessionEnd hook that writes its payload to `marker`.
fn save_session_end_hook(app: &AppHarness, marker: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let saved = rt.block_on(app.state().hooks.save_hook(aiden_hooks::HookProposalInput {
        scope: aiden_hooks::HookScope::Global,
        event: "SessionEnd".to_owned(),
        matcher: None,
        handler: Some(serde_json::json!({ "type": "command", "command": format!("cat > '{}'", marker.display()) })),
        name: Some("Chat ended".to_owned()),
        existing_id: None,
        delete: false,
        origin: aiden_hooks::HookOrigin::Owner,
    }));
    assert!(matches!(saved, aiden_hooks::HookResult::Ok(_)), "the owner's hook saves");
}

/// Runs one turn in a chat with its own `chat_id` (SessionStart bookkeeping is process-wide, and
/// parallel apps hand out the same sequential ids), so the chat's hooks ran in this process.
fn chat_with_a_turn(app: &mut AppHarness, chat_id: &str, prompt: &str) -> String {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create the chats folder");
    let workspace_id = app.state().composer_snap.active_workspace_id.clone().expect("active workspace");
    app.state()
        .services
        .chats
        .create(aiden_chats::NewChat {
            id: Some(chat_id.to_owned()),
            title: Some("Ends on delete".to_owned()),
            workspace_id: Some(workspace_id),
            ..Default::default()
        })
        .expect("create the chat");
    let id = chat_id.to_owned();
    app.h.update(move |s, tx| {
        s.reload_chats();
        aiden_shell::host::SidebarHost::open_chat(s, &id, tx);
    });
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some(chat_id), "the chat is open");
    app.send(prompt);
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.wait_until("the turn settles", |a| a.state().turns.live.is_empty());
    chat_id.to_owned()
}

fn wait_for_session_end(app: &mut AppHarness, marker: &PathBuf, chat_id: &str) {
    app.wait_until("the SessionEnd hook to run", |_| {
        std::fs::read_to_string(marker).is_ok_and(|text| text.contains("SessionEnd"))
    });
    let payload: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(marker).expect("marker")).expect("hook payload JSON");
    assert_eq!(payload["hook_event_name"], "SessionEnd");
    assert_eq!(payload["session_id"], chat_id);
    assert_eq!(payload["reason"], "other");
    assert_eq!(payload["aiden_reason"], "chat_deleted");
}

/// Queues slow after-reply work that records whether it still found the chat.
fn queue_slow_work(app: &AppHarness, chat_id: &str) -> Arc<OnceLock<bool>> {
    let found = Arc::new(OnceLock::new());
    let (seen, chats, id) = (Arc::clone(&found), Arc::clone(&app.state().services.chats), chat_id.to_owned());
    app.state().services.post_turn_settlement.enqueue(
        chat_id,
        "slow-after-reply-work",
        Arc::new(move || {
            let (seen, chats, id) = (Arc::clone(&seen), Arc::clone(&chats), id.clone());
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                seen.set(chats.get(&id).is_ok_and(|chat| chat.is_some())).map_err(|_| "it ran twice".to_owned())
            })
        }),
        aiden_chat_orchestration::PostTurnSettlementTaskOptions::default(),
    );
    found
}

fn chat_is_gone(app: &AppHarness, chat_id: &str) -> bool {
    app.state().services.chats.get(chat_id).expect("read the chat").is_none()
}

#[test]
fn deleting_a_chat_in_the_window_runs_its_session_end_hooks() {
    let mut app = launched();
    let marker = app.workspace_dir().join("session-end.json");
    save_session_end_hook(&app, &marker);
    let chat_id = chat_with_a_turn(&mut app, "session-end-window-delete", "Hello before the window deletes me");
    assert!(!marker.exists(), "nothing ends while the chat lives");

    let found = queue_slow_work(&app, &chat_id);
    let mut deleted = Ok(());
    let id = chat_id.clone();
    app.h.update(|s, _| deleted = aiden_shell::host::SidebarHost::delete_chat(s, &id));
    deleted.expect("the window deletes the chat");
    assert_eq!(found.get(), None, "the window does not wait for the work");
    app.wait_until("the chat is deleted", |a| chat_is_gone(a, &chat_id));
    assert_eq!(found.get(), Some(&true), "the queued work ran first, with the chat still there");
    wait_for_session_end(&mut app, &marker, &chat_id);
}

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

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Remote Access on (loopback only) and a phone paired through a real pairing window.
fn pair(app: &mut AppHarness) -> (u32, String) {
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
    (port, text(&paired, "credential").to_owned())
}

/// The revision a phone names when it deletes the chat.
pub(crate) fn chat_revision(port: u32, credential: &str, chat_id: &str) -> String {
    let auth = authenticated(credential);
    let (status, body) = request(&format!("https://127.0.0.1:{port}{API}/chats/{chat_id}"), "GET", &auth, None);
    assert_eq!(status, 200, "chat read: {body}");
    let chat = aiden_json::parse(body.trim()).expect("chat JSON");
    chat.get("revision")
        .or_else(|| chat.get("chat").and_then(|c| c.get("revision")))
        .map(|r| match r {
            Value::String(s) => s.to_string(),
            other => aiden_json::to_string(other),
        })
        .unwrap_or_else(|| panic!("the chat has a revision: {body}"))
}

/// `DELETE /chats/{id}`.
pub(crate) fn delete_from_phone(port: u32, credential: &str, chat_id: &str, revision: &str) -> (u16, String) {
    let mut headers = authenticated(credential);
    headers.push(("if-match".to_owned(), revision.to_owned()));
    request(&format!("https://127.0.0.1:{port}{API}/chats/{chat_id}"), "DELETE", &headers, None)
}

#[test]
fn deleting_a_chat_from_a_paired_phone_runs_its_session_end_hooks() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut app = launched();
    let marker = app.workspace_dir().join("session-end.json");
    save_session_end_hook(&app, &marker);
    let chat_id = chat_with_a_turn(&mut app, "session-end-phone-delete", "Hello before the phone deletes me");
    let (port, credential) = pair(&mut app);
    let revision = chat_revision(port, &credential, &chat_id);
    let found = queue_slow_work(&app, &chat_id);
    let (status, body) = delete_from_phone(port, &credential, &chat_id, &revision);
    assert_eq!(status, 204, "the phone deletes the chat: {body}");
    assert!(chat_is_gone(&app, &chat_id));
    assert_eq!(found.get(), Some(&true), "the queued work ran first, with the chat still there");
    wait_for_session_end(&mut app, &marker, &chat_id);
}
